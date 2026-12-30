use super::*;

impl Game<'_> {
    /// Block crack progress at `pos` in `dimension` for `breaker` was reported
    /// to the client level (vanilla's `ClientLevel.destroyBlockProgress`):
    /// `progress` `0..=9` sets the visible crack stage; any other value clears
    /// that breaker's crack. Client-side.
    pub(in crate::game) fn native_client_break_progress(
        &mut self,
        dimension: &str,
        breaker: i32,
        pos: BlockPos,
        progress: i32,
    ) {
        self.fire_client_break_progress(dimension, breaker, pos, progress);
    }

    /// Report a server `BlockDestruction` crack update to `client_break_progress`
    /// listeners on a connected client level.
    pub(in crate::game) fn client_break_progress(
        &mut self,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::ClientBreakProgress) {
            return;
        }
        let Some(dimension) = self.remote.as_ref().and_then(|r| r.heard_level.clone()) else {
            return;
        };
        self.native_client_break_progress(
            &dimension,
            breaker,
            BlockPos::new(pos[0], pos[1], pos[2]),
            progress,
        );
    }

    /// Report the local player's dig crack stage (or `-1` on start, stop, or
    /// finished break) to `client_break_progress` listeners.
    pub(in crate::game) fn local_client_break_progress(&mut self, pos: [i32; 3], progress: i32) {
        if !mod_api::__private::listened(mod_api::HookId::ClientBreakProgress) {
            return;
        }
        let Some((dimension, breaker)) = self
            .remote
            .as_ref()
            .and_then(|r| Some((r.heard_level.clone()?, r.entity_id)))
        else {
            return;
        };
        self.native_client_break_progress(
            &dimension,
            breaker,
            BlockPos::new(pos[0], pos[1], pos[2]),
            progress,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::Hit;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::{chunk::Chunk, motion::PlayerMotion};
    use horizon_core::geometry::Vec3;
    use horizon_protocol::{
        connection::Pipe,
        packets::play::{BlockDestruction, Clientbound, SpawnInfo},
    };
    use mod_api::{ClientBreakProgressEvent, ClientHost, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    type Record = (String, i32, BlockPos, i32);
    type Log = Arc<Mutex<Vec<Record>>>;

    struct CrackProbe(Log);
    #[mod_api::__subscriptions]
    impl Hooks for CrackProbe {
        fn client_break_progress(
            &self,
            _: &mut dyn ClientHost,
            event: &mut ClientBreakProgressEvent<'_>,
        ) {
            self.0.lock().unwrap().push((
                event.dimension.to_owned(),
                event.breaker,
                event.pos,
                event.progress,
            ));
        }
    }

    fn overworld() -> SpawnInfo {
        SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            game_type: 0,
            previous_game_type: None,
            flat: true,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        }
    }

    fn with_probe(f: impl FnOnce(&mut Game<'_>, &Log)) {
        let log: Log = Arc::default();
        let mods: mod_api::Mods = vec![ModEntry::new(
            "crack_probe",
            Box::new(CrackProbe(log.clone())),
        )]
        .into();
        with_mods(mods, || {
            with_client_game(|game| {
                let (client, _server) = Pipe::pair();
                game.connect_local(client, "CrackProbe").unwrap();
                game.enter_remote_dimension(
                    &overworld(),
                    false,
                    horizon_client::level_loading::Reason::Other,
                );
                let remote = game.remote.as_mut().unwrap();
                remote.logged_in = true;
                remote.entity_id = 42;
                log.lock().unwrap().clear();
                f(game, &log);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn packet_block_destruction_reports_repeated_stages_and_removals_without_setter_reentry() {
        with_probe(|game, log| {
            let pos = [3, 64, 2];
            for progress in [3_u8, 3, 7, 255] {
                game.apply_packet(Clientbound::BlockDestruction(BlockDestruction {
                    id: 99,
                    pos,
                    progress,
                }))
                .unwrap();
            }
            assert!(!game.destroying.contains_key(&99));
            let expected = [3, 3, 7, 255]
                .into_iter()
                .map(|p| {
                    (
                        "minecraft:overworld".to_owned(),
                        99,
                        BlockPos::new(3, 64, 2),
                        p,
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(*log.lock().unwrap(), expected);

            // A mod's own set_client_break_progress updates the crack map without firing the hook.
            log.lock().unwrap().clear();
            let level = game.native_client_level().unwrap();
            assert!(game.level_set_client_break_progress(level, 99, pos, 5));
            assert!(game.destroying.contains_key(&99));
            assert!(log.lock().unwrap().is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn local_remote_dig_reports_start_tick_stages_stop_and_finished_break() {
        with_probe(|game, log| {
            let pos = [0, 64, 0];
            game.set_mode_id(0);
            let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 3.5)).unwrap();
            // Off the ground a dig takes five times as long.
            player.ground.on_ground = true;
            game.player = Some(player);
            game.world.chunks.insert(
                (0, 0),
                Arc::new(Chunk::with_layout(0, 0, game.world.layout())),
            );
            let dirt = game
                .pack
                .assets
                .registry
                .default_state("minecraft:dirt")
                .unwrap();
            game.world.set(pos[0], pos[1], pos[2], dirt).unwrap();
            game.crosshair
                .block
                .set(crate::game::client_targeting::Pick::Fixed(Some(Hit {
                    pos,
                    face: [0, 1, 0],
                    point: [0.5, 65.0, 0.5],
                    inside: false,
                })));

            // Start digging dirt bare-handed (per-tick progress = 1/15 = 0.0666...):
            // start -> -1, tick 1 -> 0 (0.066), tick 2 -> 1 (0.133), then stop -> -1.
            assert!(game.remote_mining(true));
            assert!(game.remote_mining(false));
            assert!(game.remote_mining(false));
            assert!(game.stop_remote_mining());

            let stages: Vec<i32> = log
                .lock()
                .unwrap()
                .iter()
                .map(|(dim, breaker, block, stage)| {
                    assert_eq!(dim, "minecraft:overworld");
                    assert_eq!(*breaker, 42);
                    assert_eq!(*block, BlockPos::new(0, 64, 0));
                    *stage
                })
                .collect();
            assert_eq!(stages, vec![-1, 0, 1, -1]);

            // Start fresh and dig all the way until dirt breaks; last event is -1.
            log.lock().unwrap().clear();
            assert!(game.remote_mining(true));
            for _ in 0..20 {
                if game.mining.is_none() {
                    break;
                }
                assert!(game.remote_mining(false));
            }
            assert!(game.mining.is_none());
            let finished: Vec<i32> = log.lock().unwrap().iter().map(|r| r.3).collect();
            assert_eq!(finished.first().copied(), Some(-1));
            assert_eq!(finished.last().copied(), Some(-1));
            assert!(finished.len() > 2);
            assert!(
                finished[1..finished.len() - 1]
                    .iter()
                    .all(|&s| (0..=9).contains(&s))
            );
        });
    }
}
