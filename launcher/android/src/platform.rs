//! The event loop, which android-activity feeds, and what GPUI asks of an operating system.

use crate::dispatcher::Dispatcher;
use crate::input::{press, Input};
use crate::java::{self, Told};
use crate::queue::Tasks;
use crate::window::{State, Window};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use anyhow::{anyhow, Result};
use futures::channel::oneshot;
use gpui::{
    px, size, Action, ActivityGuard, AnyWindowHandle, BackgroundExecutor, Bounds, ClipboardItem,
    CursorStyle, DisplayId, DummyKeyboardMapper, ForegroundExecutor, GestureTuning, Keymap, Menu,
    MenuItem, Modifiers, OperatingSystem, PathPromptOptions, Pixels, Platform, PlatformDisplay,
    PlatformGestures, PlatformInfo, PlatformInput, PlatformKeyboardLayout, PlatformKeyboardMapper,
    PlatformTarget, PlatformTextSystem, PlatformWindow, Point, ScrollPhysics, Task, ThermalState,
    WindowAppearance, WindowParams,
};
use gpui_wgpu::{CosmicTextSystem, GpuContext};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long tasks may keep the thread from drawing.
const TASKS: Duration = Duration::from_millis(6);
/// Between two frames that had nothing to draw, for what counts frames.
const IDLE_FRAME: Duration = Duration::from_millis(8);
const DOTS_PER_INCH: f32 = 160.;

type Answer = oneshot::Sender<Result<Option<Vec<PathBuf>>>>;

pub(crate) struct AndroidPlatform {
    app: AndroidApp,
    scale: fn((f32, f32), f32) -> f32,
    tasks: Arc<Tasks>,
    background: BackgroundExecutor,
    foreground: ForegroundExecutor,
    text: Arc<CosmicTextSystem>,
    gpu: GpuContext,
    window: RefCell<Weak<State>>,
    handle: Cell<Option<AnyWindowHandle>>,
    display: Rc<Display>,
    picks: RefCell<HashMap<i64, Answer>>,
    quit: RefCell<Option<Box<dyn FnMut() -> bool>>>,
    done: Cell<bool>,
}

impl AndroidPlatform {
    pub(crate) fn new(app: AndroidApp, scale: fn((f32, f32), f32) -> f32) -> Rc<Self> {
        java::start(&app);
        let (dispatcher, tasks) = Dispatcher::new(app.create_waker());
        let dispatcher = Arc::new(dispatcher);
        let text = Arc::new(CosmicTextSystem::new_without_system_fonts("Roboto"));
        if let Err(why) = text.add_fonts(phone_fonts()) {
            eprintln!("the phone's fonts: {why}");
        }
        Rc::new(Self {
            app,
            scale,
            tasks: tasks,
            background: BackgroundExecutor::new(dispatcher.clone()),
            foreground: ForegroundExecutor::new(dispatcher),
            text,
            gpu: GpuContext::default(),
            window: RefCell::default(),
            handle: Cell::new(None),
            display: Rc::default(),
            picks: RefCell::default(),
            quit: RefCell::default(),
            done: Cell::new(false),
        })
    }

    fn scale_for(&self, (width, height): (i32, i32)) -> f32 {
        let density = self.app.config().density().unwrap_or(320);
        let scale = (self.scale)(
            (width as f32, height as f32),
            density as f32 / DOTS_PER_INCH,
        );
        self.display
            .0
            .set((width as f32 / scale, height as f32 / scale));
        scale
    }

    fn window(&self) -> Option<Rc<State>> {
        self.window.borrow().upgrade()
    }

    /// Waits for Android, for no longer than `wait`, and hears what it says.
    fn poll(&self, wait: Option<Duration>) {
        self.app.poll_events(wait, |event| {
            let PollEvent::Main(event) = event else {
                return;
            };
            let window = self.window();
            match (event, window) {
                (MainEvent::InitWindow { .. }, Some(window)) => {
                    if let Some(native) = self.app.native_window() {
                        let scale = self.scale_for((native.width(), native.height()));
                        if let Err(why) = window.gain_surface(native, scale) {
                            eprintln!("the window can't be drawn on: {why}");
                        }
                    }
                }
                (MainEvent::TerminateWindow { .. }, Some(window)) => window.lose_surface(),
                (MainEvent::RedrawNeeded { .. }, Some(window)) => window.redraw(),
                (MainEvent::GainedFocus, Some(window)) => window.activate(true),
                (MainEvent::LostFocus, Some(window)) => {
                    crate::pad::clear();
                    window.activate(false);
                }
                (MainEvent::Destroy, _) => self.done.set(true),
                _ => {}
            }
        });
    }

    fn run_tasks(&self) -> bool {
        let until = Instant::now() + TASKS;
        loop {
            let Some(task) = self.tasks.next() else {
                return false;
            };
            task.run();
            if Instant::now() > until {
                return true;
            }
        }
    }

    fn read_input(&self, input: &mut Input) {
        let Some(window) = self.window() else { return };
        let mut events = Vec::new();
        for told in java::told() {
            match told {
                Told::Typed(back, text) => {
                    for _ in 0..back {
                        events.push(press("backspace", None, Modifiers::default()));
                    }
                    if !text.is_empty() {
                        // A word such as "home" is no key.
                        let key = if text.chars().count() == 1 {
                            &text
                        } else {
                            "text"
                        };
                        events.push(press(key, Some(&text), Modifiers::default()));
                    }
                }
                Told::Enter => events.push(press("enter", None, Modifiers::default())),
                Told::Placed(x, y) => input.origin = (x, y),
                Told::Picked(id, files) => {
                    if let Some(answer) = self.picks.borrow_mut().remove(&id) {
                        let _ = answer.send(Ok((!files.is_empty()).then_some(files)));
                    }
                }
            }
        }
        if let Ok(mut queue) = self.app.input_events_iter() {
            while queue.next(|event| {
                input.read(&self.app, event, window.scale(), &mut events);
                match event {
                    android_activity::input::InputEvent::KeyEvent(event)
                        if matches!(
                            event.key_code(),
                            android_activity::input::Keycode::VolumeUp
                                | android_activity::input::Keycode::VolumeDown
                        ) =>
                    {
                        InputStatus::Unhandled
                    }
                    _ => InputStatus::Handled,
                }
            }) {}
        }
        for event in events {
            let back = matches!(&event, PlatformInput::KeyDown(k) if k.keystroke.key == "escape");
            let answered = window.input(event);
            // Nothing was open that Back could close.
            if back && !answered {
                java::leave();
            }
        }
    }
}

/// The phone's own fonts, for what the launcher's don't have: other alphabets and emoji. They are
/// mapped, not read, so that only what is used takes memory.
fn phone_fonts() -> Vec<Cow<'static, [u8]>> {
    let mut fonts = Vec::new();
    let Ok(folder) = std::fs::read_dir("/system/fonts") else {
        return fonts;
    };
    for file in folder.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let wanted = (name.starts_with("Noto")
            && !name.contains("Serif")
            && ["-Regular", "Color", "-VF"]
                .iter()
                .any(|w| name.contains(w)))
            || name == "Roboto-Regular.ttf"
            || name == "DroidSansFallback.ttf";
        if let Some(font) = wanted.then(|| map(&file.path())).flatten() {
            fonts.push(Cow::Borrowed(font));
        }
    }
    fonts
}

fn map(path: &Path) -> Option<&'static [u8]> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(path).ok()?;
    let length = usize::try_from(file.metadata().ok()?.len()).ok()?;
    // SAFETY: a new private mapping of a file on the read-only system partition, never unmapped.
    unsafe {
        let at = libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        );
        (at != libc::MAP_FAILED).then(|| std::slice::from_raw_parts(at.cast(), length))
    }
}

impl Platform for AndroidPlatform {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Android,
            target: PlatformTarget::Native,
        }
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.background.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        // A window needs the surface to be there.
        while self.app.native_window().is_none() {
            self.poll(None);
            if self.done.get() {
                return;
            }
        }
        on_finish_launching();
        let mut input = Input::default();
        let mut more = false;
        let mut again = Instant::now();
        while !self.done.get() {
            let window = self.window();
            let wanted = window.as_ref().is_some_and(|w| w.shown() && w.wanted.get());
            let wait = if more {
                Some(Duration::ZERO)
            } else if wanted {
                Some(again.saturating_duration_since(Instant::now()))
            } else {
                None
            };
            self.poll(wait);
            self.read_input(&mut input);
            more = self.run_tasks();
            let Some(window) = self.window().filter(|w| w.shown()) else {
                continue;
            };
            window.measure(|pixels| self.scale_for(pixels));
            // Showing a frame waits for the screen, which paces those that follow it.
            if window.wanted.get() && Instant::now() >= again && !window.frame() {
                again = Instant::now() + IDLE_FRAME;
            }
        }
        if let Some(mut quit) = self.quit.take() {
            quit();
        }
    }

    fn quit(&self) {
        self.done.set(true);
    }

    fn restart(&self, _: Option<PathBuf>, _: Vec<std::ffi::OsString>) {}

    fn activate(&self, _: bool) {}

    fn hide(&self) {
        java::leave();
    }

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![self.display.clone()]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.display.clone())
    }

    fn on_displays_changed(&self, _: Box<dyn FnMut()>) {}

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.handle.get()
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        _: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        if self.window().is_some() {
            return Err(anyhow!("an activity is one window"));
        }
        let native = self.app.native_window().ok_or(anyhow!("no surface"))?;
        let scale = self.scale_for((native.width(), native.height()));
        let state = State::new(native, scale, self.display.clone(), self.gpu.clone())?;
        *self.window.borrow_mut() = Rc::downgrade(&state);
        self.handle.set(Some(handle));
        Ok(Box::new(Window(state)))
    }

    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Dark
    }

    fn open_url(&self, url: &str) {
        java::say("browse", url);
    }

    fn on_open_urls(&self, _: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (answer, chosen) = oneshot::channel();
        let id = java::next();
        self.picks.borrow_mut().insert(id, answer);
        java::pick(id, options.directories && !options.files, options.multiple);
        chosen
    }

    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        // The launcher's folders are shown to other apps, which can take the file from there.
        let (answer, chosen) = oneshot::channel();
        let made = std::fs::create_dir_all(directory);
        let path = directory.join(suggested_name.unwrap_or("horizon"));
        let _ = answer.send(made.map(|()| Some(path)).map_err(Into::into));
        chosen
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, path: &Path) {
        java::say("reveal", &path.to_string_lossy());
    }

    fn open_with_system(&self, path: &Path) {
        java::say("reveal", &path.to_string_lossy());
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        *self.quit.borrow_mut() = Some(callback);
    }

    fn on_reopen(&self, _: Box<dyn FnMut()>) {}

    fn on_system_sleep(&self, _: Box<dyn FnMut()>) {}

    fn on_system_wake(&self, _: Box<dyn FnMut()>) {}

    fn gestures(&self) -> Option<Rc<dyn PlatformGestures>> {
        Some(Rc::new(Gestures))
    }

    fn set_menus(&self, _: Vec<Menu>, _: &Keymap) {}

    fn set_dock_menu(&self, _: Vec<MenuItem>, _: &Keymap) {}

    fn on_app_menu_action(&self, _: Box<dyn FnMut(&dyn Action)>) {}

    fn on_will_open_app_menu(&self, _: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _: Box<dyn FnMut()>) {}

    fn prevent_idle_sleep(&self, _: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Ok(ActivityGuard::noop()))
    }

    fn app_path(&self) -> Result<PathBuf> {
        Ok(std::env::current_exe()?)
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf> {
        Err(anyhow!("{name} isn't part of the app"))
    }

    fn set_cursor_style(&self, _: CursorStyle) {}

    fn hide_cursor_until_mouse_moves(&self) {}

    fn is_cursor_visible(&self) -> bool {
        false
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        java::pasted().map(ClipboardItem::new_string)
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(text) = item.text() {
            java::say("copy", &text);
        }
    }

    fn write_credentials(&self, _: &str, _: &str, _: &[u8]) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("the launcher keeps its own")))
    }

    fn read_credentials(&self, _: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(Layout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _: Box<dyn FnMut()>) {}
}

struct Layout;

impl PlatformKeyboardLayout for Layout {
    fn id(&self) -> &str {
        "us"
    }

    fn name(&self) -> &str {
        "US"
    }
}

/// Lists scroll and stop as Android's own do.
struct Gestures;

impl PlatformGestures for Gestures {
    fn tuning(&self) -> GestureTuning {
        GestureTuning {
            multi_tap_interval: Duration::from_millis(300),
            scroll_physics: ScrollPhysics::android(),
            ..GestureTuning::default()
        }
    }
}

/// The screen, in logical pixels.
#[derive(Debug, Default)]
struct Display(Cell<(f32, f32)>);

impl PlatformDisplay for Display {
    fn id(&self) -> DisplayId {
        DisplayId::new(1)
    }

    fn uuid(&self) -> Result<uuid::Uuid> {
        Ok(uuid::Uuid::from_u128(1))
    }

    fn bounds(&self) -> Bounds<Pixels> {
        let (width, height) = self.0.get();
        Bounds::new(Point::default(), size(px(width), px(height)))
    }

    fn refresh_interval(&self) -> Option<Duration> {
        None
    }
}
