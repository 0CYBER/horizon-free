//! Production singleton installation/removal and id-allocation contracts.
use super::*;
use crate::game::native_entity_refs::tests::{with_client_game, with_game};

#[test]
#[ignore = "daily"]
fn dragon_spawn_appends_and_kill_targets_one_owner() {
    with_game(|game| {
        game.dragon.discard();
        let before = game.next_entity;
        let id = game
            .spawn_dragon_spawned([0.0, 80.0, 0.0], SpawnSite::Plain)
            .unwrap();
        assert_eq!(id, before + 1);
        let second = game
            .spawn_dragon_spawned([1.0, 80.0, 0.0], SpawnSite::Plain)
            .unwrap();
        assert_eq!(second, before + 10);
        assert_eq!(
            game.dragon.iter().map(|d| d.id).collect::<Vec<_>>(),
            [id, second]
        );
        for part in id + 1..=id + 8 {
            assert!(game.dragon_part(part).is_some());
        }
        game.kill_dragon(id);
        assert_eq!(
            game.dragon.iter().map(|d| d.id).collect::<Vec<_>>(),
            [second]
        );
        game.kill_dragon(second);
        assert!(game.dragon.is_none());
    });
}

#[test]
#[ignore = "daily"]
fn dragon_load_appends_state_and_reserves_nine_ids_each() {
    with_game(|game| {
        game.dragon.discard();
        let mut saved = Dragon::new(Vec3::new(2.0, 90.0, 3.0), 25.0, 0);
        saved.health = 73.0;
        let uuid = [17, 0, 0, 3];
        let second_uuid = [17, 0, 0, 4];
        let tag = saved.to_nbt(uuid, None);
        let second_tag = saved.to_nbt(second_uuid, None);
        let before = game.next_entity;
        game.load_dragon(tag, Some(uuid));
        game.load_dragon(second_tag, Some(second_uuid));
        let dragons: Vec<_> = game.dragon.iter().collect();
        assert_eq!(dragons.len(), 2);
        assert_eq!(dragons[0].id, before + 1);
        assert_eq!(dragons[1].id, before + 10);
        assert_eq!(game.next_entity, before + 18);
        assert_eq!(game.persist.uuids.get(&dragons[0].id), Some(&uuid));
        assert_eq!(game.persist.uuids.get(&dragons[1].id), Some(&second_uuid));
        let chunks = game.entity_chunks(&[(0, 0)].into_iter().collect(), false);
        assert_eq!(chunks[0].1.len(), 2);
    });
}

#[test]
#[ignore = "daily"]
fn singleton_fight_dragon_install_reserves_nine_ids() {
    with_game(|game| {
        game.dragon.discard();
        let before = game.next_entity;
        game.create_new_dragon();
        let dragon = game.dragon.as_ref().unwrap();
        assert_eq!(dragon.id, before + 1);
        assert_eq!(game.next_entity, before + 9);
        assert!(dragon.join.is_joined());
        assert_eq!(
            game.fight.dragon_uuid,
            game.persist.uuids.get(&dragon.id).copied()
        );
    });
}

#[test]
#[ignore = "daily"]
fn client_dragons_append_and_remove_independently() {
    with_client_game(|game| {
        game.dragon.discard();
        let before = game.next_entity;
        game.spawn_remote_dragon(420, [1.0, 80.0, 2.0], 45.0);
        game.spawn_remote_dragon(840, [3.0, 90.0, 4.0], 90.0);
        assert_eq!(
            game.dragon.iter().map(|d| d.id).collect::<Vec<_>>(),
            [420, 840]
        );
        assert_eq!(
            game.dragon.get(840).unwrap().position,
            Vec3::new(3.0, 90.0, 4.0)
        );
        assert_eq!(game.next_entity, before);
        game.remove_remote_dragon(420);
        assert_eq!(game.dragon.iter().map(|d| d.id).collect::<Vec<_>>(), [840]);
        game.remove_remote_dragon(840);
        assert!(game.dragon.is_none());
    });
}

#[test]
#[ignore = "daily"]
fn singleton_late_dragon_id_reserves_all_eight_parts_once() {
    with_game(|game| {
        game.dragon.discard();
        assert!(game.dragon.install(Dragon::new(Vec3::ZERO, 0.0, 0)).is_ok());
        let before = game.next_entity;
        game.assign_dragon_and_crystal_ids();
        assert_eq!(game.dragon.as_ref().unwrap().id, before + 1);
        assert_eq!(game.next_entity, before + 9);
        game.assign_dragon_and_crystal_ids();
        assert_eq!(game.next_entity, before + 9);
    });
}

#[test]
#[ignore = "daily"]
fn singleton_lifecycle_commands_unload_and_parked_owners() {
    crate::game::entity::taken_pass_tests::LifecycleFixture {
        seed: |game, entries| {
            if let Some(id) = game.dragon.as_ref().map(|d| d.id) {
                game.remove_remote_dragon(id as i32);
            }
            for &(id, at) in entries {
                game.spawn_remote_dragon(id as i32, at, 0.0);
            }
        },
        ids: |game| game.dragon.as_ref().map(|d| vec![d.id]).unwrap_or_default(),
        target: crate::game::commands::Target::Dragon,
        unloads_with_chunk: true,
        remote: None,
    }
    .run_singleton();
}

#[test]
#[ignore = "daily"]
fn singleton_death_fight_scan_and_resets_discard_owners() {
    with_game(|game| {
        game.spawn_remote_dragon(601, [1.0, 80.0, 1.0], 0.0);
        game.dragon.as_mut().unwrap().death_time = 199;
        game.tick_dragon_death();
        assert!(game.dragon.is_none(), "death completion");
        game.spawn_remote_dragon(602, [1.0, 80.0, 1.0], 0.0);
        let holder = horizon_client::save::uuid_text(game.uuid_for(602));
        game.set_allow_commands(true);
        for command in [
            "scoreboard objectives add points dummy".to_owned(),
            "team add red".to_owned(),
            format!("scoreboard players set {holder} points 5"),
            format!("team join red {holder}"),
        ] {
            assert!(game.run_command(&command), "{command}");
        }
        game.scan_state();
        assert!(game.dragon.is_none(), "fight scan without exit portal");
        let board = &game.score.board;
        assert!(board.score(&holder, "points").is_none(), "its score goes");
        assert!(board.players_team(&holder).is_none(), "its team goes");
        game.spawn_remote_dragon(603, [1.0, 80.0, 1.0], 0.0);
        game.clear_entities();
        assert!(game.dragon.is_none(), "world reset");
        game.spawn_remote_dragon(604, [1.0, 80.0, 1.0], 0.0);
        game.clear_remote_projectiles();
        assert!(game.dragon.is_none(), "remote reset");
        game.spawn_remote_dragon(605, [1.0, 80.0, 1.0], 0.0);
        game.set_allow_commands(true);
        assert!(game.run_command("kill @e[type=minecraft:ender_dragon]"));
        assert!(game.dragon.is_none(), "command selector");
        game.spawn_remote_dragon(606, [1.0, 80.0, 1.0], 0.0);
        game.world.modified.clear();
        game.tick_dragon();
        assert!(
            game.world.modified.contains(&(0, 0)),
            "tick dirties the owner's chunk"
        );
    });
}

#[test]
#[ignore = "daily"]
fn singleton_join_rejection_discards_the_installed_dragon() {
    struct Veto;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Veto {
        fn entity_join_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            if event.kind == "minecraft:ender_dragon" {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("dragon-veto", Box::new(Veto))].into(),
        || {
            with_game(|game| {
                assert!(
                    game.spawn_dragon_spawned([1.0, 80.0, 1.0], SpawnSite::Plain)
                        .is_none()
                );
                assert!(
                    game.dragon.is_none(),
                    "join rejection left its owner installed"
                );
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn singleton_live_owner_is_not_reported_as_departed() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Witness(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Witness {
        fn entity_leave_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::EntityLeaveLevelEvent<'_>,
        ) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let leaves = Arc::new(AtomicUsize::new(0));
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "dragon-leaves",
            Box::new(Witness(leaves.clone())),
        )]
        .into(),
        || {
            with_game(|game| {
                let id = game
                    .spawn_dragon_spawned([1.0, 80.0, 1.0], SpawnSite::Plain)
                    .unwrap();
                game.native_leaves_flush();
                assert_eq!(leaves.load(Ordering::Relaxed), 0);
                game.kill_dragon(id);
                game.native_leaves_flush();
                assert_eq!(leaves.load(Ordering::Relaxed), 1);
            });
        },
    );
}
