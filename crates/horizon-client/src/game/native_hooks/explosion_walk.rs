use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// An explosion described by `explosion` (the same `ExplosionStart`
    /// `explosion_start` hears: dimension, center, radius, fire, interaction,
    /// damage type, source and owner) is about to calculate the block
    /// positions its rays reach (`ServerExplosion.calculateExplodedPositions`),
    /// before `explosion_detonate`, entity damage or any block break.
    /// `blocks` starts empty. To supply the positions instead of vanilla's walk,
    /// fill it and set `handled`: the blast uses exactly those positions, each at
    /// most once and only those inside the level's build height and coordinate
    /// range, as the list `explosion_detonate` hears. Leaving `handled` false
    /// ignores `blocks` and vanilla calculates them. Handling with no positions
    /// makes the blast reach no blocks. The ray walk is skipped, so the level
    /// random does not advance for it and `explosion_resistance` is not asked
    /// (Carpet-style optimized explosions). Server-side.
    pub(in crate::game) fn native_explosion_positions(
        &mut self,
        explosion: &ExplosionStart<'_>,
        blocks: &mut Vec<[i32; 3]>,
        handled: &mut bool,
    ) {
        self.fire_explosion_positions(explosion, blocks, handled);
    }
}
