//! Client block mining debris.
pub trait Hooks {
    /// Before placing a mining crumb on `face` of `state` at `pos`. `*event.material`
    /// starts with `Some((sprite, tint))` as in `ParticleOptions::block`. Change the
    /// atlas sprite (e.g. `block/stone`) and RGB tint or set it to `None` for no crumb.
    /// Later parts see earlier edits. An unknown sprite keeps the original material.
    /// Hidden block particles skip the hook. The hit sound is independent.
    #[hook(
        side = "client",
        contract = "collect",
        out = "material",
        scope = "block",
        key = "state",
        neoforge = "IClientBlockExtensions.addHitEffects",
        target = "horizon_client::game::native_hooks::block_debris::Game<'_>::native_add_hit_effects"
    )]
    fn add_hit_effects(
        state: BlockState,
        pos: BlockPos,
        face: Direction,
        material: &mut Option<(String, u32)>,
    );
}
