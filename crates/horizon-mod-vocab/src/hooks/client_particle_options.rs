//! The `client_particle_options` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A particle is about to be created on this client, where vanilla's
    /// `ParticleEngine.createParticle` runs, after `client_particle_added`
    /// has let it through: `options` is the particle and its parameters,
    /// `position` where it starts and `velocity` its starting velocity in
    /// blocks a tick (or the provider's own input, as `add_particle`'s).
    /// Writing `options.color`, `options.to_color` or `options.scale`
    /// recolours or resizes the particle where its provider reads them
    /// (dust, dust transitions, spells and the like, as a recolour mod
    /// does); the particle's kind and its other parameters are the game's,
    /// whatever a mod writes there, and a non-finite write keeps the game's
    /// value. Later listeners see earlier listeners' writes. It is asked
    /// for every particle the game creates, after the distance and
    /// Particles-setting thinning, so answer fast; a mod's own
    /// `add_particle` is asked too, so spawning from inside the hook asks
    /// again. Particles a mod pushes directly (its controlled particles)
    /// and the vibration signal do not pass through it, and a particle
    /// `client_particle_added` cancelled is not asked here. `context` is
    /// the client's `LoopContext`: no game is at hand inside the particle
    /// engine. Client-side only.
    #[hook(
        side = "client",
        contract = "listen",
        context = "loop",
        neoforge = "none (NeoForge has no createParticle event; mods mixin into ParticleEngine.createParticle)",
        cancellable = false,
        target = "horizon_client_render::particles::hooks::native_client_particle_options"
    )]
    fn client_particle_options();
}
