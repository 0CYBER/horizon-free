//! The `render_weather` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Once a frame before vanilla's rain and snow columns are built around the camera
    /// (`WeatherEffectRenderer.render`), in a level that can have weather.
    ///
    /// Supplies the active `dimension`, the `camera` position, the frame's `partial` tick and the
    /// `rain` level the frame draws (`0.0` when dry). Fired whether or not it is raining and even
    /// when the Horizon Weather option is off, so a mod can draw its own precipitation. Cancel to
    /// skip the columns for this frame; with no listener, or on Continue, they draw as before.
    /// The per-tick splashes and rain sound are `tick_weather_effects`'. Client-side only.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        cancellable = true,
        neoforge = "CustomWeatherEffectRenderer.renderSnowAndRain"
    )]
    fn render_weather();
}
