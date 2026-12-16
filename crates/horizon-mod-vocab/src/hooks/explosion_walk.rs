//! The `explosion_positions` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// An explosion described by `explosion` (the same `ExplosionStart`
    /// `explosion_start` hears: dimension, center, radius, fire, interaction,
    /// damage type, source and owner) is about to calculate the block
    /// positions its rays reach (`ServerExplosion.calculateExplodedPositions`),
    /// before `explosion_detonate`, entity damage or any block break.
    /// `blocks` starts empty. To supply the positions instead of vanilla's walk,
    /// fill it and return `Flow::Cancel`: the blast uses exactly those positions,
    /// each at most once and only those inside the level's build height and
    /// coordinate range, as the list `explosion_detonate` hears. `Flow::Continue`
    /// leaves `blocks` unused and vanilla calculates them. Cancelling with no
    /// positions makes the blast reach no blocks. The ray walk is skipped, so
    /// the level random does not advance for it and `explosion_resistance` is
    /// not asked (Carpet-style optimized explosions). Server-side.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "handled",
        neoforge = "none (NeoForge has no event at the explosion's block ray walk)"
    )]
    fn explosion_positions();
}
