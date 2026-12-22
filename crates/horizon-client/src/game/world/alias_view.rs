//! Where a level's players stand, for a level with a chunk alias (`horizon_core::chunk_alias`):
//! blocks, block entities and their ticks are kept at stored positions, while entities stay
//! wherever they walked. What starts at a stored block and reaches entities acts at the block's
//! alias nearest the nearest player (`LevelAlias::nearest_block`).
use super::Game;

impl Game<'_> {
    /// The level's players (x, z), when the level has a chunk alias: the local player and the
    /// guests in the level. Empty without an alias, so every lookup keeps its position.
    pub(in crate::game) fn alias_viewers(&self) -> Vec<[f64; 2]> {
        if !self.world.chunks.alias().is_some() {
            return Vec::new();
        }
        let mut at: Vec<[f64; 2]> = self
            .player
            .iter()
            .map(|p| [p.position.x, p.position.z])
            .collect();
        if let Some(host) = self.lan.as_ref() {
            at.extend(
                host.hub
                    .guests
                    .simulation_iter()
                    .filter(|g| host.hub.watches(g))
                    .map(|g| [g.position[0], g.position[2]]),
            );
        }
        at
    }
    /// Whether the world border holds block column (`x`, `z`), a stored one, at its alias
    /// nearest the nearest of `viewers` (`alias_viewers`): the border is in played coordinates.
    pub(in crate::game) fn border_holds(&self, viewers: &[[f64; 2]], x: i32, z: i32) -> bool {
        let (x, z) = if viewers.is_empty() {
            (x, z)
        } else {
            self.world.chunks.alias().nearest_block(x, z, viewers)
        };
        self.border.contains(f64::from(x), f64::from(z))
    }
    /// Block `pos` at its alias nearest the nearest of `viewers` (`alias_viewers`).
    pub(in crate::game) fn in_view(
        &self,
        viewers: &[[f64; 2]],
        (x, y, z): (i32, i32, i32),
    ) -> (i32, i32, i32) {
        let (x, z) = self.world.chunks.alias().nearest_block(x, z, viewers);
        (x, y, z)
    }
}
