//! The `big_dripleaf_tilt` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// On an authoritative server, the big dripleaf `state` at `pos` is about to tilt because of
    /// `entity`, once vanilla's own checks passed. `tilt` is the tilt it takes: `unstable` under
    /// an entity standing on a flat, unpowered leaf (`BigDripleafBlock.entityInside`), `full`
    /// when a projectile hits it, even powered or already tilted (`onProjectileHit`; `entity` is
    /// the projectile). Set `cancel` and the leaf stays as it is: no block change, sound, game
    /// event or scheduled tick. A cancelled leaf is asked about again every tick the entity
    /// stands on it, and for each entity on it: answer fast. Compare `entity` with
    /// `player.entity()` to keep a leaf flat under one player. The tilts that follow on the
    /// leaf's own ticks (`partial`, `full`, and back) are not asked.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (NeoForge has no such event)",
        paper = "EntityChangeBlockEvent (for a player PlayerInteractEvent with Action.PHYSICAL, for a mob EntityInteractEvent, first)",
        cancellable = true,
        target = "horizon_client::game::native_hooks::big_dripleaf_tilt::GameLevel<'_>::native_big_dripleaf_tilt"
    )]
    fn big_dripleaf_tilt();
}
