//! The loading screen while the resources load (`Loading`), the window's app before the game
//! takes over (`App`), and the checks a start makes first: missing or damaged prepared files,
//! an unclean last exit, a fullscreen the window system could not show.
use super::*;
#[path = "loading_screen/app_hook.rs"]
pub(in crate::game) mod app_hook;
use app_hook::GameApp;
use horizon_client::{gfx::RendererWindow, graphics::GraphicsApi};

/// The window system ended the event loop with a failure (on Linux, a compositor dropping the
/// connection after a protocol error) while fullscreen was on: the next start opens windowed, so a
/// fullscreen the system can't show doesn't crash every launch (#2904).
pub(super) fn leave_fullscreen_after(
    result: &std::result::Result<(), EventLoopError>,
    settings: &mut Settings,
) {
    if matches!(result, Err(EventLoopError::ExitFailure(_))) && settings.fullscreen {
        settings.fullscreen = false;
        settings.save(&Game::options_path());
        log::warn!(
            "the window system closed the game in fullscreen; the next start opens windowed"
        );
    }
}

pub(super) fn run_event_loop(mut game: Game<'_>) -> Result<()> {
    if game.options.windowless() {
        // Keep normal shutdown hooks and error reporting even on graphics initialization failure.
        if let Err(err) = game.run_headless() {
            game.error = Some(err.into());
        }
        game.shut_down();
        // narrator::start ran for it too (options.txt's narrator setting).
        narrator::stop();
        let result =
            write_report(&game).and_then(|()| game.error.take().map_or(Ok(()), |e| Err(e.boxed())));
        if game.options.is_client_start() {
            game.native_client_stopped();
            game.native_game_shutting_down();
        }
        return result;
    }
    // Before the event loop: AppKit starts napping apps once theirs runs.
    #[cfg(target_os = "macos")]
    app_nap::keep_away();
    let mut app = app_hook::app_for(game);
    let result = EventLoop::new()?.run_app(&mut app);
    game = app.into_game();
    narrator::stop();
    leave_fullscreen_after(&result, &mut game.settings);
    let result = result
        .map_err(Into::into)
        .and_then(|()| write_report(&game))
        .and_then(|()| game.error.take().map_or(Ok(()), |e| Err(e.boxed())));
    if game.options.is_client_start() {
        game.native_client_stopped();
        game.native_game_shutting_down();
    }
    result
}

/// Ends the loop on a loading error, which its caller then reports. ios: `Loading::about_to_wait`
/// ends it, once the player has read the error.
fn stop_for_error(event_loop: &ActiveEventLoop) {
    #[cfg(not(target_os = "ios"))]
    event_loop.exit();
    #[cfg(target_os = "ios")]
    event_loop.set_control_flow(ControlFlow::WaitUntil(
        Instant::now() + std::time::Duration::from_millis(100),
    ));
}

/// Active handoff work, excluding any wait for world tables after the build.
pub(super) struct WorldRendererTime {
    total: Duration,
    renderer: Duration,
}

/// The loading screen's state while the worker loads the resources.
pub(super) struct Loading {
    pub(super) window: Option<Arc<Window>>,
    pub(super) renderer: Option<Renderer>,
    /// Set when the world renderer has replaced the title renderer while the last
    /// world tables are still loading. Its build time goes in the handoff log.
    pub(super) world_renderer_time: Option<WorldRendererTime>,
    /// The boot screen's atlas, until the pack's GUI atlas replaces it.
    pub(super) boot: horizon_client::hud::HudAtlas,
    pub(super) gui: Option<UiResources>,
    pub(super) settings: Settings,
    pub(super) fullscreen: horizon_client::window::FullscreenState,
    pub(super) video_modes: horizon_client::window::VideoModeList,
    pub(super) options: Option<Options>,
    pub(super) vanilla_root: PathBuf,
    pub(super) pack_error: Option<String>,
    pub(super) started: Instant,
    pub(super) panorama_rotation: horizon_client::gfx::panorama::Rotation,
    pub(super) progress: Progress,
    pub(super) receiver: Receiver<LoaderMsg>,
    pub(super) loaded: Option<std::result::Result<Loaded, String>>,
    /// The loader's `Done` arrived: its channel closing afterwards is expected.
    pub(super) delivered: bool,
    pub(super) handle: Option<JoinHandle<()>>,
    pub(super) shown: bool,
    /// When the menu bundle arrived (`set_ui`), and whether a title frame with
    /// it was presented since: the world renderer waits for that frame
    /// (`ready_for_handoff`).
    pub(super) ui_at: Option<Instant>,
    pub(super) title_drawn: bool,
    pub(super) menu: startup_menu::StartupMenu,
    /// How often this start has rebuilt its renderer after a device loss (`recover_device`).
    pub(super) device_recoveries: u8,
    pub(super) error: Option<Box<dyn std::error::Error>>,
    #[cfg(target_os = "ios")]
    pub(super) error_logged: bool,
}
/// How long the handoff waits for the first title frame before building the
/// world renderer anyway (a hidden window may never be asked to redraw).
pub(super) const TITLE_FRAME_WAIT: Duration = Duration::from_secs(1);

/// The API to rebuild the loading screen's renderer with after its device was lost on `lost`
/// (`None`: a software adapter), `recoveries` rebuilds into this start: the same one first, then
/// the next one of `os`, unless the player picked theirs. `None` gives up.
fn api_after_loss(
    recoveries: u8,
    lost: Option<GraphicsApi>,
    picked: GraphicsApi,
    os: &str,
) -> Option<GraphicsApi> {
    match recoveries {
        0 => Some(lost.unwrap_or(picked)),
        1 | 2 if picked == GraphicsApi::Auto => {
            horizon_client::gfx::safe_start::fallback_api_for_hang(lost?, os)
        }
        _ => None,
    }
}

/// `api_after_loss` for `recover_renderer_with_retry`: the API to insist on (`None`: whichever
/// opens, as Auto names none) and its fallback.
fn recovery_apis(
    recoveries: u8,
    lost: Option<GraphicsApi>,
    picked: GraphicsApi,
) -> Result<(Option<GraphicsApi>, GraphicsApi)> {
    let api = api_after_loss(recoveries, lost, picked, std::env::consts::OS)
        .ok_or("the graphics device was lost again after recovery")?;
    // A repeated loss moves on for good: falling back to `picked` would return to the API
    // that keeps losing it.
    let fallback = if recoveries == 0 { picked } else { api };
    Ok(((api != GraphicsApi::Auto).then_some(api), fallback))
}

/// The boot window starts borderless. Check the requested mode even if
/// the driver reset Windows to the desktop before we saw the loss.
fn exclusive_start(settings: &Settings, os: &str) -> bool {
    os == "windows" && settings.fullscreen && settings.file.bool("exclusiveFullscreen")
}

fn leave_exclusive(settings: &mut Settings, os: &str) -> bool {
    if !exclusive_start(settings, os) {
        return false;
    }
    settings.fullscreen = false;
    true
}

// winit buffers WM_SIZE while creating a window and changing fullscreen. By
// delivery the same HWND can already have its final client size. Keep zero
// sizes so minimising still suspends the renderer.
#[cfg(any(windows, test))]
fn windows_loading_size(
    event: winit::dpi::PhysicalSize<u32>,
    client: winit::dpi::PhysicalSize<u32>,
) -> winit::dpi::PhysicalSize<u32> {
    if event.width == 0 || event.height == 0 {
        event
    } else {
        client
    }
}

/// The window the game opens in, `size` in winit's units.
fn create_window(
    event_loop: &ActiveEventLoop,
    size: winit::dpi::Size,
    fullscreen: bool,
    offscreen: bool,
) -> Result<Arc<Window>> {
    let attributes =
        horizon_client::window::with_icon(Window::default_attributes().with_title("Horizon"));
    // Wayland names the window by its app id, which the horizon.desktop entry matches.
    #[cfg(target_os = "linux")]
    let attributes = winit::platform::wayland::WindowAttributesExtWayland::with_name(
        attributes, "horizon", "horizon",
    );
    // `--offscreen` renders into a texture: its window would only show white.
    // iOS: the window is the screen; a requested size larger than it (in points) gives a
    // surface whose top-left corner alone shows.
    let attributes = if cfg!(target_os = "ios") {
        attributes
    } else {
        attributes.with_inner_size(size)
    };
    let attributes = attributes
        .with_fullscreen(fullscreen.then_some(winit::window::Fullscreen::Borderless(None)))
        .with_visible(!offscreen);
    let window = Arc::new(event_loop.create_window(attributes)?);
    horizon_client::window::settle_created_fullscreen(&window, fullscreen);
    #[cfg(windows)]
    if let Some(hwnd) = hwnd(&window) {
        horizon_threads::system_menu::suppress(hwnd);
    }
    Ok(window)
}
impl Loading {
    /// The world renderer is built on the main thread, so building it before
    /// the title is on the screen holds the title back by that build. Wait for
    /// one title frame first, unless a world is waiting to open.
    pub(super) fn ready_for_handoff(&self) -> bool {
        self.title_drawn
            || self.menu.pending.is_some()
            || self.ui_at.is_none_or(|at| at.elapsed() >= TITLE_FRAME_WAIT)
    }
    /// `start_game` joins the world resources before the mods hear `client_setup`, and that join
    /// blocks the event loop, as does the one of the textures' upload. The game takes over only
    /// once both workers are done, so the title keeps answering meanwhile (#21696). A failed
    /// worker is done as well: the join reports it.
    fn world_resources_done(&self) -> bool {
        match &self.loaded {
            Some(Ok(loaded)) => {
                (loaded.rest_loader.as_ref()).is_none_or(|loader| loader.handle.is_finished())
                    && (loaded.renderer_upload.as_ref()).is_none_or(|upload| upload.is_finished())
            }
            _ => true,
        }
    }
    /// Keep the boot/title surface until it can be handed to the next renderer.
    pub(super) fn waiting_for_surface(&self) -> bool {
        cfg!(windows)
            && self
                .renderer
                .as_ref()
                .is_some_and(|r| !r.suspended && r.surface_needs_configure())
    }

    /// The renderer needs the uploaded textures and the core pack. Only `start_game`
    /// needs the remaining world tables (before `client_setup`). With an entry queued,
    /// build the renderer under the loading overlay, then keep drawing and handling
    /// Escape until that worker finishes. Leave a browsable title responsive (#21696).
    fn poll_handoff(&mut self, event_loop: &ActiveEventLoop) -> Result<Option<Loaded>> {
        if self.menu.reload_packs || !self.ready_for_handoff() || self.waiting_for_surface() {
            return Ok(None);
        }
        if !self.world_resources_done() {
            if self.menu.pending.is_none() || self.world_renderer_time.is_some() {
                return Ok(None);
            }
            if let Some(Ok(loaded)) = &self.loaded
                && (loaded.renderer_upload.as_ref()).is_some_and(|upload| !upload.is_finished())
            {
                return Ok(None);
            }
            let Some(mut loaded) = self.loaded.take().transpose()? else {
                return Ok(None);
            };
            self.world_renderer_time = Some(self.build_world_renderer(event_loop, &mut loaded)?);
            self.loaded = Some(Ok(loaded));
            // The worker may have finished during the build. Its join still reports errors.
            if !self.world_resources_done() {
                return Ok(None);
            }
        }
        self.loaded.take().transpose().map_err(Into::into)
    }
    /// The boot sound's volume. The sound is a Horizon extra; a fork without them boots silent.
    pub(super) fn boot_volume(&self) -> f32 {
        if cfg!(feature = "horizon-extras") {
            self.settings.master_volume
        } else {
            0.0
        }
    }
    pub(super) fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[cfg(target_os = "android")]
        if let Some(renderer) = &mut self.renderer {
            match renderer.resume_android_surface() {
                Ok(window) => {
                    window.request_redraw();
                    self.window = Some(window);
                    self.apply_menu_settings();
                }
                Err(error) => {
                    self.error = Some(error);
                    event_loop.exit();
                }
            }
            return;
        }
        // The Window constructor: created fullscreen when options.txt or --fullscreen says so.
        let fullscreen =
            self.settings.fullscreen || self.options.as_ref().is_some_and(|o| o.fullscreen);
        let size = self
            .options
            .as_ref()
            .map_or([1280, 720], |o| o.window_size)
            .map(f64::from);
        self.fullscreen = horizon_client::window::FullscreenState::new(fullscreen);
        let window_step = startup::step("window.create");
        let offscreen = self.options.as_ref().is_some_and(|o| o.offscreen);
        let size = winit::dpi::LogicalSize::new(size[0], size[1]).into();
        let create = || create_window(event_loop, size, fullscreen, offscreen);
        let window = match create() {
            Ok(w) => w,
            Err(e) => {
                self.error = Some(e);
                stop_for_error(event_loop);
                return;
            }
        };
        drop(window_step);
        // The renderer takes seconds to build and winit's window sits white
        // until the first frame presents, so a thread draws the boot animation
        // on the CPU until the wgpu frames carry it on. GDI is unsafe:
        // horizon-threads holds it (this crate forbids unsafe code).
        #[cfg(windows)]
        let paint_target =
            |window: &Arc<Window>| hwnd(window).map(|handle| (handle, window.clone()));
        #[cfg(windows)]
        let paint = Arc::new(std::sync::Mutex::new(paint_target(&window)));
        #[cfg(windows)]
        let mut recreate = || {
            let window = create()?;
            // Wait for any paint on the old HWND before letting it go.
            *paint.lock().unwrap() = paint_target(&window);
            Ok(window)
        };
        #[cfg(windows)]
        let window = {
            let repaint = paint.clone();
            let volume = self.boot_volume();
            let root = self.vanilla_root.clone();
            let device = self.settings.sound_device.clone();
            // An `--offscreen` window is hidden: nothing to paint, and no boot sound from here.
            let painting = move || {
                let mut painter = horizon_client::ui_theme::BootPainter::default();
                loop {
                    {
                        let target = repaint.lock().unwrap();
                        let Some((hwnd, window)) = target.as_ref() else {
                            break;
                        };
                        let [w, h]: [u32; 2] = window.inner_size().into();
                        let logs = if cfg!(feature = "horizon-extras") {
                            horizon_client::logging::recent_lines()
                        } else {
                            Vec::new()
                        };
                        let frame = painter.frame_with_logs([w, h], volume, &root, &device, &logs);
                        horizon_threads::boot_paint::paint(*hwnd, frame, w, h);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(16));
                }
            };
            if !offscreen {
                std::thread::spawn(painting);
            }
            horizon_client::gfx::RendererWindow::startup(window, &mut recreate)
        };
        #[cfg(not(windows))]
        let window = window.into();
        let boot_step = startup::step("renderer.boot");
        let renderer = loading_renderer(
            window,
            offscreen,
            Some(&self.boot),
            None,
            None,
            self.settings.horizon.effective_api(),
            shader_packs::picked_pack_shape(&self.settings).ray_tracing,
            self.settings.horizon.ray_tracing,
        );
        #[cfg(windows)]
        {
            *paint.lock().unwrap() = None;
        }
        match renderer {
            Ok(r) => {
                self.window = r.surface_window().cloned();
                self.renderer = Some(r);
            }
            Err(e) => {
                self.error = Some(e);
                stop_for_error(event_loop);
            }
        }
        drop(boot_step);
    }

    #[cfg(target_os = "android")]
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.take().is_some()
            && let Some(renderer) = &mut self.renderer
        {
            renderer.suspend_android_surface();
        }
        event_loop.set_control_flow(ControlFlow::Wait);
    }

    pub(super) fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        mut event: WindowEvent,
    ) {
        let Some(window) = self.window.as_ref().filter(|w| w.id() == id) else {
            return;
        };
        #[cfg(windows)]
        if let WindowEvent::Resized(size) = &mut event {
            *size = windows_loading_size(*size, window.inner_size());
        }
        if matches!(event, WindowEvent::Focused(false)) {
            horizon_client::window::minimize_on_focus_lost(window);
        }
        follow_keymap(&mut event);
        if let Err(error) = self.menu_event(event_loop, event) {
            self.error = Some(error);
            stop_for_error(event_loop);
        }
    }
    /// A redraw can arrive before about_to_wait gets a chance to rebuild.
    fn needs_recovery(&self) -> bool {
        let Some(renderer) = &self.renderer else {
            return false;
        };
        if renderer.device_lost() || renderer.surface_recovery_failed() {
            return true;
        }
        // Exercise the real recovery path once, after the menu applied Exclusive.
        self.device_recoveries == 0
            && self.gui.is_some()
            && exclusive_start(&self.settings, std::env::consts::OS)
            && std::env::var("HORIZON_TEST_LOSE_DEVICE").as_deref() == Ok("1")
    }

    // WARP still identifies the backend that could not present after Exclusive.
    fn lost_backend(&self, renderer: &Renderer) -> Option<GraphicsApi> {
        if self.menu.left_exclusive || exclusive_start(&self.settings, std::env::consts::OS) {
            renderer.active_backend()
        } else {
            renderer.graphics_api()
        }
    }

    /// Rebuilds the renderer on a new device after its own was lost, as `Game::recover_device`
    /// does once the game runs.
    fn recover_device(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        if !self.needs_recovery() {
            return Ok(());
        }
        // Drop the old surface and device before opening another on this window, and the textures
        // that went there: the handoff makes them again.
        if let Some(Ok(loaded)) = &mut self.loaded {
            loaded.renderer_upload = None;
        }
        self.world_renderer_time = None;
        let lost = self.renderer.take().and_then(|old| self.lost_backend(&old));
        let renderer = self.rebuild_after_loss(event_loop, lost, |loading, window, api| {
            let (atlas, panorama) = match &loading.gui {
                Some(gui) => (&gui.atlas, Some(&gui.panorama)),
                None => (&loading.boot, None),
            };
            loading_renderer(
                window,
                loading.options.as_ref().is_some_and(|o| o.offscreen),
                Some(atlas),
                panorama,
                None,
                api,
                shader_packs::picked_pack_shape(&loading.settings).ray_tracing,
                loading.settings.horizon.ray_tracing,
            )
        })?;
        self.renderer = Some(renderer);
        self.apply_menu_settings();
        // The handoff waits for a frame of the new device.
        self.title_drawn = false;
        self.ui_at = self.gui.is_some().then(Instant::now);
        log::info!("Horizon: graphics device recovered on the loading screen");
        Ok(())
    }

    /// The title and world handoff can both lose the startup device.
    fn rebuild_after_loss(
        &mut self,
        event_loop: &ActiveEventLoop,
        lost: Option<GraphicsApi>,
        build: impl Fn(&Self, RendererWindow<'_>, GraphicsApi) -> Result<Renderer>,
    ) -> Result<Renderer> {
        let old_window = self
            .window
            .clone()
            .ok_or("no window for graphics recovery")?;
        if leave_exclusive(&mut self.settings, std::env::consts::OS) {
            self.settings.save(&Game::options_path());
            self.menu.left_exclusive = true;
            log::warn!("Horizon: leaving exclusive fullscreen after graphics device loss");
            // winit asserts that Windows restored the display mode. On this
            // event-loop thread the call is synchronous, even during a reset.
            if let Err(e) = horizon_client::crash::contain(|| old_window.set_fullscreen(None)) {
                log::warn!(
                    "Horizon: could not restore the display mode ({e}); opening a new window"
                );
            }
        }
        let picked = self.settings.horizon.effective_api().with_env();
        let (preferred, fallback) = recovery_apis(self.device_recoveries, lost, picked)?;
        self.device_recoveries += 1;
        log::warn!(
            "Horizon: rebuilding the loading screen on {} after graphics device loss",
            preferred.unwrap_or(fallback).name()
        );
        let fresh = self.menu.left_exclusive && !self.settings.fullscreen;
        let fullscreen = !fresh && old_window.fullscreen().is_some();
        #[cfg(not(windows))]
        let _ = event_loop;
        let checked = |api, single_backend, failed: &mut Vec<GraphicsApi>| -> Result<Renderer> {
            #[cfg(windows)]
            let mut recreate = || {
                let options = self.options.as_ref().ok_or("loading already finished")?;
                let size = if fresh {
                    let [w, h] = options.window_size.map(f64::from);
                    winit::dpi::LogicalSize::new(w, h).into()
                } else {
                    old_window.inner_size().into()
                };
                create_window(event_loop, size, fullscreen, options.offscreen)
            };
            // A lost swapchain can still own the old HWND (#25592). After
            // Exclusive, start each attempt on a clean window (#31915).
            #[cfg(windows)]
            let mut window = {
                let current = if fresh {
                    recreate()?
                } else {
                    old_window.clone()
                };
                RendererWindow::startup(current, &mut recreate)
            };
            #[cfg(not(windows))]
            let mut window = RendererWindow::from(old_window.clone());
            window.single_backend = single_backend;
            let mut renderer = build(self, window, api)?;
            renderer.set_present_mode(self.settings.vsync, self.settings.horizon.present_mode);
            if cfg!(windows) && (renderer.surface_needs_configure() || renderer.device_lost()) {
                failed.extend(renderer.active_backend());
                return Err("the recovered graphics device cannot present to the window".into());
            }
            Ok(renderer)
        };
        let mut failed = Vec::new();
        let mut result = recover_renderer_with_retry(
            preferred,
            fallback,
            &DEVICE_RECOVERY_RETRY_DELAYS,
            std::thread::sleep,
            Renderer::graphics_api,
            |api| checked(api, false, &mut failed),
        );
        // Auto can open a device that only fails when applying VSync.
        if result.is_err()
            && fresh
            && picked == GraphicsApi::Auto
            && std::env::var_os("WGPU_BACKEND").is_none()
        {
            failed.extend(lost.into_iter().chain(preferred));
            for api in
                horizon_client::gfx::remaining_windows_apis(horizon_system::machine_arch(), &failed)
            {
                result = checked(api, true, &mut failed);
                if result.is_ok() {
                    break;
                }
            }
        }
        let renderer = result?;
        let window = renderer
            .surface_window()
            .cloned()
            .ok_or("loading renderer lost its window")?;
        let replaced = window.id() != old_window.id();
        self.window = Some(window);
        if replaced {
            self.fullscreen = horizon_client::window::FullscreenState::new(fullscreen);
            self.release_menu_input();
        }
        Ok(renderer)
    }

    /// The menu bundle arrived: rebuild the loading screen with the real atlas
    /// and title panorama.
    pub(super) fn set_ui(
        &mut self,
        gui: UiResources,
        root: PathBuf,
        source: horizon_assets::resource_source::ResourceSource,
    ) {
        log::info!(
            "Horizon: loading the title artwork after {} ms",
            self.started.elapsed().as_millis()
        );
        let additional = self
            .options
            .as_ref()
            .map_or_else(Vec::new, |options| pack_finders::data_packs(&options.mods));
        if let Some(options) = &self.options {
            let (dir, native) = (Game::game_dir(), &options.mods.native);
            super::startup_menu::list_menu_mods(&mut self.settings.mods, &dir, native);
        }
        self.menu.set_root(
            root,
            source,
            &self.settings,
            additional.into(),
            &gui.splashes,
        );
        self.gui = Some(gui);
        self.title_drawn = false;
        horizon_client::ui_theme::reset_atlas();
        // Release before applying VSync so the boot renderer keeps the requested
        // mode for its replacement without rebuilding the outgoing swapchain.
        if self.window.is_some()
            && let Some(renderer) = &mut self.renderer
        {
            renderer.release_surface();
        }
        self.apply_menu_settings();
        // Recovery builds the title with the bundle above on the new device.
        if self.needs_recovery() {
            return;
        }
        let Some(window) = self.window.clone() else {
            return;
        };
        let offscreen = self.options.as_ref().is_some_and(|o| o.offscreen);
        let bundle = self.gui.as_ref().expect("the menu bundle was just set");
        let _step = startup::step("renderer.title_artwork");
        match loading_renderer(
            window.into(),
            offscreen,
            Some(&bundle.atlas),
            Some(&bundle.panorama),
            self.renderer.as_ref(),
            self.settings.horizon.effective_api(),
            shader_packs::picked_pack_shape(&self.settings).ray_tracing,
            self.settings.horizon.ray_tracing,
        ) {
            Ok(r) => {
                self.renderer = Some(r);
                // The GPU holds the atlas now, and the world renderer takes it from there: keep
                // this copy compressed, as the game does after its first frame.
                if let Some(gui) = &mut self.gui {
                    gui.atlas.pack_pixels();
                }
            }
            // `recover_device` builds it again, with this bundle, on a new device.
            Err(e) if self.renderer.as_ref().is_some_and(Renderer::device_lost) => {
                log::warn!("Horizon: the title artwork did not load: {e}");
            }
            Err(e) => self.error = Some(e),
        }
        // The title frame's wait starts once its renderer is built.
        self.ui_at = Some(Instant::now());
    }
    /// ios: logs why loading failed and shows it until the player has read it. The process ends with
    /// the loop there, so no caller gets the error.
    #[cfg(target_os = "ios")]
    fn failure_shown(&mut self) -> bool {
        let Some(error) = &self.error else {
            return false;
        };
        let error = error.to_string();
        if !std::mem::replace(&mut self.error_logged, true) {
            log::error!("Horizon: {error}");
            horizon_client::logging::flush();
        }
        crate::entry::failure_shown(&error)
    }
    pub(super) fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // The loop may run once more after exit(): keep the first error, the
        // one that ended loading.
        if self.error.is_some() {
            #[cfg(target_os = "ios")]
            if self.failure_shown() {
                return;
            }
            event_loop.exit();
            return;
        }
        if horizon_threads::stop_requests() > 0 {
            // No world is open yet: nothing to save.
            event_loop.exit();
            return;
        }
        #[cfg(target_os = "android")]
        if self.window.is_none() {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        if let Err(error) = self
            .poll_menu_resources()
            .and_then(|()| self.recover_device(event_loop))
        {
            self.error = Some(error);
            stop_for_error(event_loop);
            return;
        }
        self.poll_menu_realms(event_loop);
        if self.title_drawn
            && self
                .options
                .as_ref()
                .is_some_and(|o| o.benchmark.is_none() && !o.offscreen)
        {
            super::graphics_tuning::ready_at_title(&self.vanilla_root, &self.settings);
        }
        if let Some((redraw, next)) = super::graphics_tuning::title_redraw() {
            if redraw && let Some(w) = &self.window {
                w.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
            return;
        }
        if let Some(w) = &self.window {
            if self.options.as_ref().is_some_and(|o| o.offscreen) {
                self.draw();
            } else {
                w.request_redraw();
            }
        }
        event_loop.set_control_flow(ControlFlow::Poll);
    }
    pub(super) fn draw(&mut self) {
        if self.needs_recovery() {
            return;
        }
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return;
        };
        let mut batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        self.draw_menu(&mut batch);
        self.menu.frame_drawn((batch.width, batch.height));
        let mut frame = loading_frame(&batch);
        frame.yaw = self.panorama_rotation.update(
            self.started.elapsed().as_secs_f32(),
            self.settings.file.double("panoramaScrollSpeed") as f32,
        );
        if let Some(renderer) = &mut self.renderer {
            match renderer.render(&frame) {
                Ok(true) if self.gui.is_some() && self.menu.pending.is_none() => {
                    self.title_drawn = true;
                }
                Ok(_) => {}
                Err(e) => log::warn!("Horizon: loading screen frame failed: {e}"),
            }
        }
        if !self.shown {
            self.shown = true;
            startup::mark("loading_screen.shown");
            log::info!(
                "Horizon: loading screen shown after {} ms",
                self.started.elapsed().as_millis()
            );
        }
    }
    fn build_world_renderer(
        &mut self,
        event_loop: &ActiveEventLoop,
        loaded: &mut Loaded,
    ) -> Result<WorldRendererTime> {
        let setup_at = Instant::now();
        let prepare = startup::quiet_step("handoff.prepare_renderer");
        let options = self.options.as_ref().ok_or("loading already finished")?;
        let gui = self.gui.as_ref().ok_or("missing menu bundle")?;
        // Transfer the atlas with the surface. Any further loading frames use the
        // new renderer, so a phone never holds two copies (#15608, #27765).
        let mut previous = self.renderer.take();
        let atlas = previous.as_mut().and_then(|renderer| {
            renderer.release_surface();
            renderer.hud.atlas_texture.take()
        });
        let atlas = atlas
            .filter(|atlas| (atlas.width(), atlas.height()) == (gui.atlas.width, gui.atlas.height));
        let textures = match loaded.renderer_upload.take() {
            Some(upload) => upload.join(),
            None => loaded.renderer_cpu.take(),
        };
        let prepared = textures
            .unwrap_or_else(|| prepare_renderer_textures(&loaded.pack))
            .with_atlas(atlas);
        drop(prepare);
        let renderer_at = Instant::now();
        let api = self.settings.horizon.effective_api();
        let display = previous
            .as_ref()
            .map(|r| r.display_reading())
            .unwrap_or_default();
        let offscreen = options.offscreen;
        let build = |loading: &Self,
                     window: RendererWindow<'_>,
                     previous: Option<&Renderer>,
                     prepared,
                     api| {
            let settings = &loading.settings;
            build_renderer(
                window,
                offscreen,
                &loaded.pack,
                loading.gui.as_ref().ok_or("missing menu bundle")?,
                previous,
                prepared,
                api,
                settings.vsync,
                &settings.horizon,
                shader_packs::picked_pack_shape(settings),
                display,
                (
                    settings.file.int("textureFiltering"),
                    settings.file.int("maxAnisotropyBit"),
                ),
            )
        };
        let renderer = startup::time("renderer.world", || -> Result<Renderer> {
            let window = self.window.clone().ok_or("window closed")?;
            let lost = match build(self, window.into(), previous.as_ref(), Some(prepared), api) {
                Ok(renderer) if cfg!(windows) && renderer.device_lost() => {
                    self.lost_backend(&renderer)
                }
                Err(e) if previous.as_ref().is_some_and(Renderer::device_lost) => {
                    log::warn!("Horizon: rebuilding the world renderer: {e}");
                    previous.as_ref().and_then(|old| self.lost_backend(old))
                }
                built => return built,
            };
            drop(previous.take());
            self.rebuild_after_loss(event_loop, lost, |loading, window, api| {
                build(loading, window, None, None, api)
            })
        })?;
        log::info!(
            "Horizon: world renderer ready after {} ms",
            self.started.elapsed().as_millis()
        );
        self.renderer = Some(renderer);
        let build_time = renderer_at.elapsed();
        let _release = startup::quiet_step("handoff.release_renderer");
        drop(previous);
        Ok(WorldRendererTime {
            total: setup_at.elapsed(),
            renderer: build_time,
        })
    }

    pub(super) fn finish(
        &mut self,
        event_loop: &ActiveEventLoop,
        mut loaded: Loaded,
    ) -> Result<Option<Box<dyn GameApp<'static>>>> {
        let timing = if let Some(time) = self.world_renderer_time.take() {
            time
        } else {
            self.build_world_renderer(event_loop, &mut loaded)?
        };
        let handoff_at = Instant::now();
        let mut options = self.options.take().ok_or("loading already finished")?;
        options.resources = loaded.root.clone();
        // StartupMenu owns world selection until it can hand it to Game.
        options.world = None;
        options.server = None;
        let gui = self.gui.take().ok_or("missing menu bundle")?;
        let window = self.window.clone().ok_or("window closed")?;
        let renderer = self.renderer.take().ok_or("missing world renderer")?;
        // Audio is created on the main thread, after the core is ready.
        let audio_step = startup::quiet_step("handoff.audio");
        let audio = if !options.execution_role.is_client() {
            Audio::silent(&loaded.pack.source)
        } else {
            let source = &loaded.pack.source;
            Audio::with_registry(
                source,
                loaded
                    .sounds
                    .take()
                    .unwrap_or_else(|| horizon_client::sound_events::SoundRegistry::load(source)),
                &self.settings.sound_device,
                self.settings.directional_audio(),
            )
        };
        drop(audio_step);
        // The menu read its language from the prepared root alone (`set_root`) and
        // `load_resources` skips it on this path: read it again with the mods' layers, in the
        // language picked in the menu.
        let language = startup::quiet_step("handoff.language");
        horizon_client::lang::set(horizon_client::lang::Language::load(
            &[&loaded.pack.source],
            &horizon_client::lang::code(),
        ));
        drop(language);
        let pack_error = loaded.pack_error.or_else(|| self.pack_error.take());
        // The game borrows its shared resources for the process's lifetime,
        // like the single copy an integrated server would share.
        let res: &'static Arc<Resources> = Box::leak(Box::new(loaded.resources));
        let game_at = Instant::now();
        let game_step = startup::step("handoff.start_game");
        let Some(mut game) = start_game(
            res,
            loaded.pack,
            gui,
            options,
            pack_error,
            audio,
            self.vanilla_root.clone(),
            self.started,
            loaded.rest_loader,
            Some(self.settings.clone()),
            loaded.game_cpu,
            std::mem::take(&mut loaded.client_applies),
            loaded.entity_models,
        )?
        else {
            return Ok(None);
        };
        drop(game_step);
        let game_ms = game_at.elapsed().as_millis();
        let menu = startup::quiet_step("handoff.menu");
        game.dynamic_textures
            .set_max_side(renderer.max_texture_side());
        game.renderer = Some(renderer);
        game.apply_first_launch_preset();
        game.resize_state = Some(game.resize_state_of(window.inner_size()));
        game.window = Some(window);
        game.world_renderer_ready = true;
        game.fullscreen = self.fullscreen;
        game.panorama_rotation = self.panorama_rotation;
        self.menu.handoff(&mut game);
        if game.title.is_some() && game.options.benchmark.is_none() && !game.options.offscreen {
            super::graphics_tuning::ready_at_title(&self.vanilla_root, &game.settings);
        }
        drop(menu);
        startup::quiet_time("handoff.apply_settings", || game.apply_settings());
        game.previous = Instant::now();
        // Minecraft.onGameLoadFinished: a start that made it this far is clean.
        game.settings.file.set(
            "startedCleanly",
            horizon_client::options_file::V::Bool(true),
        );
        startup::quiet_time("handoff.save_settings", || {
            game.settings.save(&Game::options_path())
        });
        log::info!(
            "Horizon: startup handoff {} ms (renderer {} ms, start_game {} ms)",
            (handoff_at.elapsed() + timing.total).as_millis(),
            timing.renderer.as_millis(),
            game_ms
        );
        let _app = startup::quiet_step("handoff.build_app");
        Ok(Some(app_hook::app_for(game)))
    }
}

/// The application: the loading screen until the resources are ready, then
/// the game itself, on the same event loop and window.
pub(super) enum App {
    Loading(Box<Loading>),
    Ready(Box<dyn GameApp<'static>>),
}
impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        match self {
            App::Loading(loading) => loading.resumed(event_loop),
            App::Ready(game) => game.resumed(event_loop),
        }
    }
    #[cfg(target_os = "android")]
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        match self {
            App::Loading(loading) => loading.suspended(event_loop),
            App::Ready(game) => game.suspended(event_loop),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        match self {
            App::Loading(loading) => {
                let _resize = if matches!(event, WindowEvent::Resized(_)) {
                    startup::quiet_step("loading.resize")
                } else {
                    None
                };
                loading.window_event(event_loop, id, event);
            }
            App::Ready(game) => game.window_event(event_loop, id, event),
        }
    }
    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if let App::Ready(game) = self {
            game.device_event(event_loop, id, event);
        }
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        enum Step {
            Waiting,
            Ready(Box<dyn GameApp<'static>>),
            Done,
            Failed(Box<dyn std::error::Error>),
        }
        let step = match self {
            App::Ready(game) => {
                game.about_to_wait(event_loop);
                return;
            }
            App::Loading(loading) => {
                loading.about_to_wait(event_loop);
                if loading.error.is_some() {
                    stop_for_error(event_loop);
                    return;
                }
                #[cfg(target_os = "android")]
                if loading.window.is_none() {
                    return;
                }
                match loading.poll_handoff(event_loop) {
                    Ok(None) => Step::Waiting,
                    Err(e) => Step::Failed(e),
                    Ok(Some(loaded)) => match loading.finish(event_loop, loaded) {
                        Ok(Some(game)) => Step::Ready(game),
                        Ok(None) => Step::Done,
                        Err(e) => Step::Failed(e),
                    },
                }
            }
        };
        match step {
            Step::Waiting => {}
            Step::Ready(game) => {
                let _release = startup::quiet_step("handoff.release_loading");
                *self = App::Ready(game);
            }
            Step::Done => event_loop.exit(),
            Step::Failed(e) => {
                if let App::Loading(loading) = self {
                    loading.error = Some(e);
                }
                stop_for_error(event_loop);
            }
        }
    }
    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        if let App::Ready(game) = self {
            game.exiting(event_loop);
        }
    }
}

/// Every launch reads the prepared game files (`horizon-prepare`'s output, whose
/// manifest is `horizon-resources.json`): without them, say where they were
/// looked for and how to get them, before a window or a loader starts. `get` is
/// the page a hook sends the player to (`horizon_hooks::engine::get_the_game`).
pub(super) fn missing_resources(
    root: &std::path::Path,
    get: Option<horizon_hooks::GetTheGame>,
) -> Option<String> {
    let shown = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    if !root.join("horizon-resources.json").is_file() {
        let launcher = get.map_or(String::new(), |get| {
            format!(
                "Horizon is started from its launcher: download it at {} (Download). It needs \
                 your own Minecraft: Java Edition; the launcher signs you in and prepares the \
                 game files.\nDevelopers: ",
                get.address
            )
        });
        return Some(format!(
            "Horizon's prepared game files are missing: no horizon-resources.json in {}\n\
             {launcher}{}, or pass --resources <folder>",
            shown.display(),
            horizon_protocol::registry::PREPARE_COMMAND,
        ));
    }
    damaged_prepared(root).map(|problem| {
        format!(
            "Horizon's prepared game files are damaged: {problem} in {}\n\
             Prepare them again with the launcher, or run: {}",
            shown.display(),
            horizon_protocol::registry::PREPARE_COMMAND,
        )
    })
}

/// Which top-level prepared file a killed preparation or an interrupted copy
/// left unusable. The loader parses these before it can start; naming one
/// beats serde's bare "expected value at line 1 column 1".
pub(super) fn damaged_prepared(root: &std::path::Path) -> Option<String> {
    let manifest = root.join("horizon-resources.json");
    let bytes = std::fs::read(&manifest).ok()?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Some("horizon-resources.json is empty".into());
    }
    if serde_json::from_slice::<serde_json::Value>(&bytes).is_err() {
        return Some("horizon-resources.json is not valid JSON".into());
    }
    if horizon_protocol::registry::Builtin::find(root).is_none() {
        return Some("registries.json is missing".into());
    }
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        if path.extension() != Some(std::ffi::OsStr::new("json")) {
            continue;
        }
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() == 0) {
            return Some(format!("{} is empty", entry.file_name().to_string_lossy()));
        }
    }
    None
}

/// `Minecraft.<init>`'s `gameConfig.display.withSize`: options.txt's overrideWidth and
/// overrideHeight, when both are set, are the window's size whatever the command line asked for.
/// Past 8192 (an agent session's limit too) X11 has no such window.
pub(super) fn window_size(settings: &Settings, asked: [u32; 2]) -> [u32; 2] {
    match ["overrideWidth", "overrideHeight"].map(|key| settings.file.int(key)) {
        [w, h] if w > 0 && h > 0 => [w as u32, h as u32],
        _ => asked,
    }
    .map(|size| size.min(8192))
}

/// `Minecraft.<init>`: `startedCleanly` left false means the previous start
/// died before `onGameLoadFinished`. Vanilla then leaves fullscreen
/// ("resetting fullscreen mode") so a start that died on the display mode can
/// come back; the resource packs are rolled back only when their load fails
/// (`rollbackResourcePacks`), not here. True when the last start was unclean.
pub(super) fn unclean_start_recovery(settings: &mut Settings) -> bool {
    // Vanilla's field defaults true: only an explicit `false` is an unclean
    // start; an options file that never had the key is not one.
    let unclean = matches!(
        settings.file.get("startedCleanly"),
        Some(horizon_client::options_file::V::Bool(false))
    );
    if unclean {
        settings.fullscreen = false;
        settings.file.fullscreen_resolution = None;
        settings.horizon.msaa4x = false;
    }
    unclean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_windows_resizes_follow_the_current_client_area() {
        use winit::dpi::PhysicalSize;
        let initial = PhysicalSize::new(1424, 714);
        let windowed = PhysicalSize::new(1280, 720);
        let fullscreen = PhysicalSize::new(1920, 1080);
        let minimized = PhysicalSize::new(0, 0);
        for current in [fullscreen, windowed] {
            assert_eq!(windows_loading_size(initial, current), current);
            assert_eq!(windows_loading_size(current, current), current);
            assert_eq!(windows_loading_size(minimized, current), minimized);
        }
    }

    #[test]
    fn only_a_windows_exclusive_loss_starts_windowed_next_time() {
        use horizon_client::options_file::OptionsFile;
        let mut settings = Settings::from_file(OptionsFile::parse(
            "fullscreen:true\nexclusiveFullscreen:true\nfullscreenResolution:1920x1080@60:24\n",
        ));
        assert!(!leave_exclusive(&mut settings, "linux"));
        assert!(!leave_exclusive(&mut settings, "macos"));
        assert!(leave_exclusive(&mut settings, "windows"));
        let mut next = Settings::from_file(OptionsFile::parse(&settings.serialize()));
        assert!(!next.fullscreen);
        assert!(next.file.bool("exclusiveFullscreen"));
        assert_eq!(
            next.file.fullscreen_resolution.as_deref(),
            Some("1920x1080@60:24")
        );
        assert!(!leave_exclusive(&mut next, "windows"));
        let mut borderless = Settings::from_file(OptionsFile::parse("fullscreen:true\n"));
        assert!(!leave_exclusive(&mut borderless, "windows"));
        assert!(borderless.fullscreen);
    }

    #[test]
    fn a_device_lost_again_while_loading_moves_to_the_next_api() {
        use GraphicsApi::{Auto, Dx12, OpenGl, Vulkan};
        let windows = |n, lost, picked| api_after_loss(n, Some(lost), picked, "windows");
        assert_eq!(windows(0, Vulkan, Auto), Some(Vulkan));
        assert_eq!(windows(1, Vulkan, Auto), Some(Dx12));
        assert_eq!(windows(2, Dx12, Auto), Some(OpenGl));
        assert_eq!(windows(3, OpenGl, Auto), None);
        assert_eq!(api_after_loss(1, Some(Vulkan), Auto, "linux"), Some(OpenGl));
        // The player's own pick is retried, never replaced.
        assert_eq!(windows(0, Vulkan, Vulkan), Some(Vulkan));
        assert_eq!(windows(1, Vulkan, Vulkan), None);
        // Auto is no API a renderer can match, so the first one that opens is taken.
        assert_eq!(recovery_apis(0, None, Auto).unwrap(), (None, Auto));
        assert_eq!(
            recovery_apis(0, Some(Vulkan), Auto).unwrap(),
            (Some(Vulkan), Auto)
        );
        // The API that keeps losing its device is not the fallback.
        let (preferred, fallback) = recovery_apis(1, Some(Vulkan), Auto).unwrap();
        assert_eq!(preferred, Some(fallback));
        assert_ne!(fallback, Vulkan);
    }

    #[test]
    fn options_txt_overrides_the_window_size_only_with_both_dimensions() {
        use horizon_client::options_file::V::Int;
        let mut settings = Settings::default();
        assert_eq!(window_size(&settings, [1280, 720]), [1280, 720]);
        settings.file.set("overrideWidth", Int(1600));
        assert_eq!(window_size(&settings, [1280, 720]), [1280, 720]);
        settings.file.set("overrideHeight", Int(900));
        assert_eq!(window_size(&settings, [1280, 720]), [1600, 900]);
        settings.file.set("overrideWidth", Int(70_000));
        assert_eq!(window_size(&settings, [1280, 720]), [8192, 900]);
    }

    #[test]
    fn unclean_start_recovery_resets_msaa4x() {
        let mut settings = Settings::default();
        settings.horizon.msaa4x = true;
        // Clean start leaves msaa4x untouched.
        assert!(!unclean_start_recovery(&mut settings));
        assert!(settings.horizon.msaa4x);

        // Unclean start resets msaa4x to false.
        settings.file.set(
            "startedCleanly",
            horizon_client::options_file::V::Bool(false),
        );
        assert!(unclean_start_recovery(&mut settings));
        assert!(!settings.horizon.msaa4x);
    }
}
