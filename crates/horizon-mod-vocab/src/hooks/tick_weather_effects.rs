//! The `tick_weather_effects` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Once per client tick before vanilla's per-tick weather effects run
    /// (`ClientLevel.tickWeatherEffects`): rain splash particles around the
    /// camera, smoke where rain hits lava, magma blocks and lit campfires, and
    /// the ambient rain sound.
    ///
    /// Fired each tick a client level is active, whether or not it is raining
    /// (`rain` is `0.0` when dry) and even when the Horizon Weather option is
    /// off, so a mod can drive its own weather effects. Cancel to skip the
    /// vanilla splash scan, particles and ambient rain sound for this tick
    /// (leaving the rain sound timer unchanged). Frame rain and snow columns
    /// are drawn separately and are not affected. Client-side only.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        cancellable = true,
        neoforge = "CustomWeatherEffectRenderer.tickRain"
    )]
    fn tick_weather_effects();
}
