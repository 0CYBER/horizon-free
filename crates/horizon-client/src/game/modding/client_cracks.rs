//! Client crack state belongs to one level and expires independently of new updates.
use super::Game;

impl Game<'_> {
    pub(in crate::game) fn expire_client_cracks(&mut self) {
        // `ClientLevel.removeBlockBreakingProgress`: only every 20th tick,
        // when the game time is a multiple of 20, entries older than 400
        // ticks are dropped -- so a stale crack can linger up to 19 ticks
        // past 400, as vanilla draws it.
        let now = self.world.game_time;
        if now % 20 != 0 {
            return;
        }
        self.destroying
            .retain(|_, crack| now.saturating_sub(crack.2) <= 400);
    }

    pub(super) fn reset_client_world(&mut self, seed: i64) {
        self.destroying.clear();
        self.native_camera_frame = None;
        self.world = Game::world_for_mods(self.res.facts().air, seed);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "daily"]
    fn client_cracks_clear_expire_and_do_not_cross_worlds() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::with_layout(
                    0,
                    0,
                    game.world.layout(),
                )),
            );
            game.world.set(2, 64, 1, stone).unwrap();
            let t0 = game.world.game_time;
            game.destroy_block_progress(-10, [1, 64, 1], 4);
            game.destroy_block_progress(-11, [2, 64, 1], 9);
            assert_eq!(game.destroying.len(), 2);
            game.destroy_block_progress(-10, [1, 64, 1], -1);
            assert!(!game.destroying.contains_key(&-10));
            assert!(game.destroying.contains_key(&-11));
            // Vanilla sweeps stale cracks only when the game time is a
            // multiple of 20: past 400 ticks old but before that sweep the
            // crack is still drawn, and the tick landing on the multiple
            // drops it (`tickTime` then `removeBlockBreakingProgress`).
            let stale = t0 + 401;
            let sweep = stale + (20 - stale % 20) % 20;
            game.world.game_time = sweep - 1;
            // Still drawn then: the sweep, not an age filter at display
            // time, owns the crack's visible lifetime.
            let camera = glam::DVec3::new(2.5, 64.5, 1.5);
            assert!(
                game.cracks(camera)
                    .iter()
                    .any(|(pos, _)| *pos == [2, 64, 1]),
                "drawn past 400 ticks until the sweep"
            );
            // A Client-role game's `tick()` runs no level since the
            // window/server tick split: land the tick the way
            // `ClientLevel.tick` does, `tickTime` then the sweep.
            game.world.game_time += 1;
            game.expire_client_cracks();
            assert_eq!(
                game.world.game_time, sweep,
                "the tick lands on the sweep multiple"
            );
            assert!(game.destroying.is_empty());
            assert!(game.cracks(camera).is_empty(), "gone once swept");
            game.destroy_block_progress(-11, [2, 64, 1], 3);
            game.reset_client_world(0);
            assert!(game.destroying.is_empty());
        });
    }
}
