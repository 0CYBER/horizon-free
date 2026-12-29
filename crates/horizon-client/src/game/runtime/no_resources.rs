//! A game started without its prepared files (the game build run by hand, not
//! through a launcher): a window that says where to get them
//! (`horizon_client::no_resources`) and quits when it is closed. No loader, no
//! crash report: nothing went wrong in the game.
use super::*;
use horizon_client::no_resources::{Action, NoResources};
use winit::event::MouseButton;

struct Missing {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    gui: UiResources,
    screen: NoResources,
    /// The pointer in physical pixels.
    pointer: (f64, f64),
    api: horizon_client::graphics::GraphicsApi,
    settings: Settings,
    error: Option<Box<dyn std::error::Error>>,
}

/// Shows the screen until the player closes it.
pub(super) fn show(looked_in: &std::path::Path, settings: &Settings) -> Result<()> {
    // The player's language, from the strings compiled in: there are no prepared ones.
    horizon_client::lang::set(horizon_client::lang::Language::load(
        &[],
        &settings.language,
    ));
    let mut app = Missing {
        window: None,
        renderer: None,
        gui: UiResources {
            atlas: HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
                looked_in.to_path_buf(),
            ))?,
            panorama: Arc::new(horizon_client::gfx::panorama::Faces::colour([0; 4])),
            splashes: Arc::from(""),
        },
        screen: NoResources::new(looked_in, horizon_hooks::engine::get_the_game()),
        pointer: (0.0, 0.0),
        api: settings.horizon.effective_api(),
        settings: settings.clone(),
        error: None,
    };

    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

impl Missing {
    fn size(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height])
    }

    /// `f` over a Ui of the window's size, the cursor where the pointer is.
    fn with_ui<R>(
        &self,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        f: impl FnOnce(&mut horizon_client::ui_theme::Ui) -> R,
    ) -> R {
        let mut ui = horizon_client::ui_theme::Ui::new(&self.gui.atlas, batch, cursor);
        let result = f(&mut ui);
        ui.finish();
        result
    }

    fn draw(&mut self) {
        let mut batch = HudBatch::new(self.size(), self.settings.gui_scale_inputs());
        let cursor = Game::gui_metrics(self.size(), self.settings.gui_scale_inputs())
            .project(self.pointer.into());
        self.with_ui(&mut batch, cursor.pixel(), |ui| self.screen.draw(ui));
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        match renderer.render(&loading_frame(&batch)) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => log::warn!("Horizon: frame failed: {e}"),
        }
        // The frame was not shown (the first one often isn't): the glyphs it
        // rasterized never reached the atlas, so draw them again next frame.
        horizon_client::ui_theme::reset_atlas();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn click(&mut self, event_loop: &ActiveEventLoop) {
        let mut batch = HudBatch::new(self.size(), self.settings.gui_scale_inputs());
        let cursor = Game::gui_metrics(self.size(), self.settings.gui_scale_inputs())
            .project(self.pointer.into());
        match self.with_ui(&mut batch, cursor.input(), |ui| self.screen.click(ui)) {
            Some(Action::Open(address)) => packs::open_uri(address),
            Some(Action::Quit) => event_loop.exit(),
            None => {}
        }
    }
}

impl ApplicationHandler for Missing {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[cfg(target_os = "android")]
        let previous_window = if let Some(renderer) = &mut self.renderer {
            match renderer.resume_android_surface() {
                Ok(window) if renderer.device_lost() => {
                    // This screen has no recovery on redraw. Rebuild on the active window.
                    self.renderer = None;
                    Some(window)
                }
                Ok(window) => {
                    window.request_redraw();
                    self.window = Some(window);
                    return;
                }
                Err(error) => {
                    self.error = Some(error);
                    event_loop.exit();
                    return;
                }
            }
        } else {
            None
        };
        let attributes =
            horizon_client::window::with_icon(Window::default_attributes().with_title("Horizon"))
                .with_inner_size(winit::dpi::LogicalSize::new(1040.0, 700.0));
        let create = || -> Result<Arc<Window>> {
            #[cfg(target_os = "android")]
            if let Some(window) = &previous_window {
                return Ok(window.clone());
            }
            Ok(Arc::new(event_loop.create_window(attributes.clone())?))
        };
        let made = create().and_then(|window| {
            #[cfg(windows)]
            let mut create = create;
            #[cfg(windows)]
            let window = horizon_client::gfx::RendererWindow::startup(window, &mut create);
            #[cfg(not(windows))]
            let window = window.into();
            let renderer = loading_renderer(
                window,
                false,
                Some(&self.gui.atlas),
                Some(&self.gui.panorama),
                None,
                self.api,
                false,
                horizon_client::graphics::RayTracingMode::Auto,
            )?;
            Ok((
                renderer
                    .surface_window()
                    .cloned()
                    .ok_or("missing startup window")?,
                renderer,
            ))
        });
        match made {
            Ok((window, renderer)) => {
                window.request_redraw();
                self.window = Some(window);
                self.renderer = Some(renderer);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    #[cfg(target_os = "android")]
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        if self.window.take().is_some()
            && let Some(renderer) = &mut self.renderer
        {
            renderer.suspend_android_surface();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone().filter(|w| w.id() == id) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
                window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x, position.y);
                window.request_redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.click(event_loop),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape) =>
            {
                event_loop.exit()
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if horizon_threads::stop_requests() > 0 {
            event_loop.exit();
            return;
        }
        // Wake now and then for Ctrl+C in the console; redraws come with events.
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(250),
        ));
    }
}
