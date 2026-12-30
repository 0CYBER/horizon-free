//! A falling block's saved identity and visibility during `tick_one_falling`.
#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::{prepare_entity_ticking_neighborhood, with_game};
    use horizon_core::position::ChunkPos;

    #[test]
    #[ignore = "daily"]
    fn falling_block_keeps_its_uuid_across_saves_tracking_and_reload() {
        use horizon_client::{
            entity_nbt,
            lan::{NetConfig, entity::States, playerdata::uuid_ints},
            random_source::repeat_seeds,
        };
        use horizon_core::position::BlockPos;
        use horizon_world::level::LevelEvent;

        // 26.4.1 Mth.createInsecureUUID on the first LegacyRandomSource
        // from the initial seed uniquifier with no clock contribution.
        const UUID: u128 = 0xe96869c4_48d34f4e_9f51a938_3a58c3da;
        with_game(|game| {
            crate::game::lan::host_test_lan(
                game,
                NetConfig {
                    listen: false,
                    announce: false,
                    ..NetConfig::loopback(0, String::new(), 2)
                },
                2,
                true,
            );
            let registry = &game.pack.assets.registry;
            let anvil = registry.default_state("minecraft:anvil").unwrap();
            let chipped = registry.default_state("minecraft:chipped_anvil").unwrap();
            game.level_events.push(LevelEvent::FallingBlock {
                pos: BlockPos::new(4, 80, 4),
                state: anvil,
                hurt_per_distance: None,
            });
            repeat_seeds(0, || game.process_level_events().unwrap());
            let keys = [(0, 0)].into_iter().collect();
            let id = game.falling[0].id;
            let (_, saved) = game.save_falling(0, &keys).unwrap();
            let uuid = entity_nbt::uuid(&saved);
            assert_eq!(uuid, Some(uuid_ints(UUID)));

            let mut states = States::default();
            game.lan_object_states(&mut states, false, 0);
            game.lan_entity_uuids(&mut states);
            let block = states
                .as_slice()
                .iter()
                .find(|e| e.id == id as i32)
                .unwrap();
            assert_eq!(block.uuid, UUID);
            assert_eq!(
                entity_nbt::uuid(&game.save_falling(0, &keys).unwrap().1),
                uuid
            );

            game.falling.remove(0);
            game.forget_entity(id);
            repeat_seeds(1, || game.load_falling(saved, uuid));
            assert_eq!(
                entity_nbt::uuid(&game.save_falling(0, &keys).unwrap().1),
                uuid
            );
            // The restored UUID replaces one drawn from the new stream.
            // With uniquifier 8682522807148014 the next roll is 0.1145344.
            // The original stream's first roll (0.2531949) would miss.
            let mut loaded = game.falling.remove(0);
            game.falling_block_impact(&mut loaded, 5.0);
            assert_eq!(loaded.state, chipped);
        });
    }

    struct Observer;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observer {
        fn entity_tick_listened(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityTickListenedEvent,
        ) {
            event.listened = true;
        }
        fn entity_tick_pre(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::EntityTickPreEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
        fn entity_tick_post(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::EntityTickPostEvent<'_>,
        ) {
        }
    }

    #[test]
    #[ignore = "daily"]
    fn terminal_falling_blocks_balance_residency() {
        crate::game::in_own_process(
            "game::falling_save::tests::terminal_falling_blocks_balance_residency",
            || {
                for listening in [false, true] {
                    let mods: mod_api::Mods = if listening {
                        vec![mod_api::ModEntry::new("observer", Box::new(Observer))]
                    } else {
                        Vec::new()
                    }
                    .into();
                    mod_platform::testing::with_mods(mods, || {
                        with_game(|game| {
                            game.options.dedicated = Some(Vec::new());
                            prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
                            let sand = game
                                .pack
                                .assets
                                .registry
                                .default_state("minecraft:sand")
                                .unwrap();
                            for x in 0..6 {
                                assert!(game.spawn_falling_block(
                                    game.dim.id(),
                                    sand,
                                    [f64::from(x), 70.0, 0.5],
                                    [0.0; 3],
                                    mod_api::Falling::default()
                                ));
                            }
                            game.reset_entity_residency();
                            // An observer activates the same dispatch without writing entity state.
                            let round = game.native_tick_round();
                            assert_eq!(round.listening(), listening);
                            game.native_tick_post_batch(round);
                            // Expired blocks permanently leave the resident list.
                            for _ in 0..6 {
                                game.falling.update(0, |block| {
                                    block.state = horizon_world::registry::BlockStateId(0)
                                });
                                game.tick_one_falling(0, &[]).unwrap();
                            }
                            assert!(game.falling.is_empty());
                            assert_eq!(game.resident_entities.table.get_mut().end_tick(), Ok(()));
                        });
                    });
                }
            },
        );
    }
}
