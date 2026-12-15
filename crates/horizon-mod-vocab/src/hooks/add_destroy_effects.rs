//! Client block break debris.
pub trait Hooks {
    /// Once before the destroy burst for `state` at `pos`, including predicted breaks.
    /// `*event.material` starts with `Some((sprite, tint))` as in `ParticleOptions::block`.
    /// Change the atlas sprite (e.g. `block/stone`) and RGB tint for every crumb or set
    /// it to `None` for no burst. Later parts see earlier edits. An unknown sprite keeps
    /// the original material. Hidden block particles skip the hook. The break sound is
    /// independent.
    #[hook(
        side = "client",
        contract = "collect",
        out = "material",
        scope = "block",
        key = "state",
        neoforge = "IClientBlockExtensions.addDestroyEffects",
        target = "horizon_client::game::native_hooks::block_debris::Game<'_>::native_add_destroy_effects"
    )]
    fn add_destroy_effects(state: BlockState, pos: BlockPos, material: &mut Option<(String, u32)>);
}
