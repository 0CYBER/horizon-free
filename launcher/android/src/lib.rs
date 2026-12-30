//! GPUI on Android: one window on the surface of `LauncherActivity`, a `NativeActivity`, drawn with
//! wgpu as on Linux. GPUI itself turns touches into taps, scrolling and flings.
#![cfg(target_os = "android")]

mod dispatcher;
mod field;
mod input;
mod java;
pub mod pad;
mod platform;
mod queue;
mod window;

pub use android_activity::AndroidApp;
pub use field::Field;
pub use java::{activity, crash, on_opened, working};

/// The application on `app`'s surface. `scale` answers how many of the surface's pixels a logical
/// one is, from the surface's size and the screen's density (1 for 160 dots per inch).
pub fn application(app: AndroidApp, scale: fn((f32, f32), f32) -> f32) -> gpui::Application {
    gpui::Application::with_platform(platform::AndroidPlatform::new(app, scale))
}
