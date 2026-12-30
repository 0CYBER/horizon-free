//! The launcher's window: the activity's surface, which Android takes away when the player leaves
//! and gives back when they return.

use crate::java;
use anyhow::Context as _;
use gpui::{
    px, size, Bounds, Capslock, DevicePixels, DispatchEventResult, GpuSpecs, Modifiers, Pixels,
    PlatformAtlas, PlatformDisplay, PlatformInput, PlatformInputHandler, PlatformWindow, Point,
    PromptButton, PromptLevel, RequestFrameOptions, Scene, Size, TextInputStateChange,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowVisibility,
};
use gpui_wgpu::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
use ndk::native_window::NativeWindow;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// The surface, for wgpu. It keeps the native window alive.
#[derive(Clone, Debug)]
struct Surface(NativeWindow);

impl HasWindowHandle for Surface {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.0.window_handle()
    }
}

impl HasDisplayHandle for Surface {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}

type Slot<F> = RefCell<Option<Box<F>>>;

/// What GPUI asked to be told.
#[derive(Default)]
struct Callbacks {
    frame: Slot<dyn FnMut(RequestFrameOptions)>,
    input: Slot<dyn FnMut(PlatformInput) -> DispatchEventResult>,
    active: Slot<dyn FnMut(bool)>,
    visible: Slot<dyn FnMut(WindowVisibility)>,
    resize: Slot<dyn FnMut(Size<Pixels>, f32)>,
    close: Slot<dyn FnOnce()>,
}

/// Runs what is in `slot`, which may ask for this window again while it runs.
fn run<F: ?Sized, T>(slot: &Slot<F>, call: impl FnOnce(&mut F) -> T) -> Option<T> {
    let mut callback = slot.borrow_mut().take()?;
    let answer = call(&mut callback);
    slot.borrow_mut().get_or_insert(callback);
    Some(answer)
}

pub(crate) struct State {
    renderer: RefCell<WgpuRenderer>,
    gpu: GpuContext,
    surface: RefCell<Option<Surface>>,
    /// In the surface's own pixels.
    size: Cell<(i32, i32)>,
    scale: Cell<f32>,
    active: Cell<bool>,
    handler: RefCell<Option<PlatformInputHandler>>,
    callbacks: Callbacks,
    display: Rc<dyn PlatformDisplay>,
    pointer: Cell<Point<Pixels>>,
    /// GPUI wants a frame.
    pub(crate) wanted: Rc<Cell<bool>>,
    /// The next frame must be drawn, whether or not GPUI has anything new.
    force: Cell<bool>,
    drew: Cell<bool>,
}

fn config((width, height): (i32, i32)) -> WgpuSurfaceConfig {
    WgpuSurfaceConfig {
        size: size(DevicePixels(width), DevicePixels(height)),
        transparent: false,
        preferred_present_mode: None,
    }
}

impl State {
    pub(crate) fn new(
        native: NativeWindow,
        scale: f32,
        display: Rc<dyn PlatformDisplay>,
        gpu: GpuContext,
    ) -> anyhow::Result<Rc<State>> {
        let pixels = (native.width().max(1), native.height().max(1));
        let surface = Surface(native);
        let renderer = WgpuRenderer::new(gpu.clone(), &surface, config(pixels), None)?;
        Ok(Rc::new(State {
            renderer: RefCell::new(renderer),
            gpu,
            surface: RefCell::new(Some(surface)),
            size: Cell::new(pixels),
            scale: Cell::new(scale),
            active: Cell::new(true),
            handler: RefCell::default(),
            callbacks: Callbacks::default(),
            display,
            pointer: Cell::default(),
            wanted: Rc::new(Cell::new(true)),
            force: Cell::new(true),
            drew: Cell::new(false),
        }))
    }

    fn content(&self) -> Size<Pixels> {
        let (width, height) = self.size.get();
        let scale = self.scale.get();
        size(px(width as f32 / scale), px(height as f32 / scale))
    }

    pub(crate) fn scale(&self) -> f32 {
        self.scale.get()
    }

    pub(crate) fn shown(&self) -> bool {
        self.surface.borrow().is_some()
    }

    /// Android takes the surface back as soon as this returns.
    pub(crate) fn lose_surface(&self) {
        self.renderer.borrow_mut().unconfigure_surface();
        *self.surface.borrow_mut() = None;
        run(&self.callbacks.visible, |f| f(WindowVisibility::Hidden));
    }

    pub(crate) fn gain_surface(&self, native: NativeWindow, scale: f32) -> anyhow::Result<()> {
        let pixels = (native.width().max(1), native.height().max(1));
        let surface = Surface(native);
        {
            let gpu = self.gpu.borrow();
            let instance = &gpu.as_ref().context("the GPU is gone")?.instance;
            self.renderer
                .borrow_mut()
                .replace_surface(&surface, config(pixels), instance)?;
        }
        *self.surface.borrow_mut() = Some(surface);
        run(&self.callbacks.visible, |f| f(WindowVisibility::Visible));
        self.resized(pixels, scale);
        self.redraw();
        Ok(())
    }

    pub(crate) fn redraw(&self) {
        self.force.set(true);
        self.wanted.set(true);
    }

    /// The surface's size as Android has it now: it changes when the phone is turned, and when the
    /// keyboard comes.
    pub(crate) fn measure(&self, scale: impl FnOnce((i32, i32)) -> f32) {
        let Some(Surface(native)) = self.surface.borrow().clone() else {
            return;
        };
        let pixels = (native.width().max(1), native.height().max(1));
        if pixels != self.size.get() {
            self.renderer
                .borrow_mut()
                .update_drawable_size(size(DevicePixels(pixels.0), DevicePixels(pixels.1)));
            self.resized(pixels, scale(pixels));
            self.redraw();
        }
    }

    fn resized(&self, pixels: (i32, i32), scale: f32) {
        self.size.set(pixels);
        self.scale.set(scale);
        run(&self.callbacks.resize, |f| f(self.content(), scale));
    }

    pub(crate) fn activate(&self, active: bool) {
        self.active.set(active);
        run(&self.callbacks.active, |f| f(active));
    }

    /// Lets GPUI draw; whether it did.
    pub(crate) fn frame(&self) -> bool {
        self.wanted.set(false);
        self.drew.set(false);
        let force = self.force.replace(false);
        let options = RequestFrameOptions {
            require_presentation: force,
            force_render: force,
            ..RequestFrameOptions::default()
        };
        run(&self.callbacks.frame, |f| f(options));
        self.drew.get()
    }

    /// Whether what was pressed did something.
    pub(crate) fn input(&self, input: PlatformInput) -> bool {
        match &input {
            PlatformInput::MouseMove(moved) => self.pointer.set(moved.position),
            PlatformInput::Touch(touch) => self.pointer.set(touch.position),
            _ => {}
        }
        run(&self.callbacks.input, |f| f(input))
            .is_some_and(|did| !did.propagate || did.default_prevented)
    }

    fn draw(&self, scene: &Scene) {
        let mut renderer = self.renderer.borrow_mut();
        let surface = self.surface.borrow();
        let Some(surface) = surface.as_ref() else {
            return;
        };
        if renderer.device_lost() {
            if let Err(why) = renderer.recover(surface) {
                eprintln!("the GPU can't be used again yet: {why}");
            }
            self.redraw();
            return;
        }
        self.drew.set(renderer.draw(scene));
        if renderer.needs_redraw() {
            self.redraw();
        }
    }
}

pub(crate) struct Window(pub(crate) Rc<State>);

impl Drop for Window {
    fn drop(&mut self) {
        self.0.renderer.borrow_mut().destroy();
        if let Some(close) = self.0.callbacks.close.take() {
            close();
        }
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // The surface comes and goes: no handle can outlive this call.
        Err(HandleError::Unavailable)
    }
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}

impl PlatformWindow for Window {
    fn bounds(&self) -> Bounds<Pixels> {
        Bounds::new(Point::default(), self.0.content())
    }

    fn is_maximized(&self) -> bool {
        true
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Fullscreen(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        self.0.content()
    }

    fn resize(&mut self, _: Size<Pixels>) {}

    fn scale_factor(&self) -> f32 {
        self.0.scale.get()
    }

    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Dark
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.0.display.clone())
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.0.pointer.get()
    }

    fn modifiers(&self) -> Modifiers {
        Modifiers::default()
    }

    fn capslock(&self) -> Capslock {
        Capslock::default()
    }

    fn set_input_handler(&mut self, handler: PlatformInputHandler) {
        *self.0.handler.borrow_mut() = Some(handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.handler.borrow_mut().take()
    }

    fn prompt(
        &self,
        _: PromptLevel,
        _: &str,
        _: Option<&str>,
        _: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        // GPUI draws its own.
        None
    }

    fn activate(&self) {}

    fn is_active(&self) -> bool {
        self.0.active.get()
    }

    fn visibility(&self) -> WindowVisibility {
        if self.0.shown() {
            WindowVisibility::Visible
        } else {
            WindowVisibility::Hidden
        }
    }

    fn is_hovered(&self) -> bool {
        false
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    fn set_title(&mut self, _: &str) {}

    fn set_background_appearance(&self, _: WindowBackgroundAppearance) {}

    fn minimize(&self) {
        java::leave();
    }

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {}

    fn is_fullscreen(&self) -> bool {
        true
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        let wanted = self.0.wanted.clone();
        Some(Rc::new(move || wanted.set(true)))
    }

    fn schedule_frame(&self) {
        self.0.wanted.set(true);
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        *self.0.callbacks.frame.borrow_mut() = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        *self.0.callbacks.input.borrow_mut() = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        *self.0.callbacks.active.borrow_mut() = Some(callback);
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        *self.0.callbacks.visible.borrow_mut() = Some(callback);
    }

    fn on_hover_status_change(&self, _: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        *self.0.callbacks.resize.borrow_mut() = Some(callback);
    }

    fn on_moved(&self, _: Box<dyn FnMut()>) {}

    fn on_display_changed(&self, _: Box<dyn FnMut()>) {}

    fn on_should_close(&self, _: Box<dyn FnMut() -> bool>) {}

    fn on_hit_test_window_control(&self, _: Box<dyn FnMut() -> Option<WindowControlArea>>) {}

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        *self.0.callbacks.close.borrow_mut() = Some(callback);
    }

    fn on_appearance_changed(&self, _: Box<dyn FnMut()>) {}

    fn draw(&self, scene: &Scene) {
        self.0.draw(scene);
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.0.renderer.borrow().sprite_atlas().clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        // A phone's subpixels aren't in rows, and it is turned.
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.0.renderer.borrow().gpu_specs()
    }

    fn update_ime_position(&self, _: Bounds<Pixels>) {}

    fn show_soft_keyboard(&self) {
        java::keyboard(true);
    }

    fn hide_soft_keyboard(&self) {
        java::keyboard(false);
    }

    fn text_input_state_changed(&self, change: TextInputStateChange) {
        match change {
            TextInputStateChange::FocusGained => java::keyboard(true),
            TextInputStateChange::FocusLost => java::keyboard(false),
            TextInputStateChange::SelectionChanged | TextInputStateChange::ContentChanged => {}
        }
    }
}
