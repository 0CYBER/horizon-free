//! The `darkness_scale` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// How strongly darkness dims the lightmap (`LightmapRenderStateExtractor`'s
    /// `darknessEffectScale`): asked as a frame's lightmap is prepared, while the local
    /// player's darkness is drawn. `partial` is the frame's fraction of a tick.
    /// `scale` starts as the Darkness Pulsing option. It sets both the dimming and its pulse:
    /// 0 for neither, 1 for the full effect. A value that is not finite or is outside 0..=1
    /// keeps the option's. Shader packs are given the same dimming and pulse as the lightmap, so
    /// the answer reaches them too. The fog that darkness draws does not ask and is not changed.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (NeoForge has no event for the darkness effect's scale)",
        cancellable = false
    )]
    fn darkness_scale();
}
