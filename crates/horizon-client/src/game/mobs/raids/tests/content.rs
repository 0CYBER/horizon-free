//! A content raider takes part in a real raid, including the event-spawn
//! vetoes, raid file and mob NBT round trip.
use super::*;
use crate::game::{mods, native_entity_refs::tests::with_game_at};
use horizon_client::{chunk::Chunk, entity_nbt, ticket_levels::Sources};
use mod_api::{
    EntityJoinLevelEvent, FinalizeSpawnEvent, Flow, Hooks, Host, HostTransaction, ModEntry,
    ServerHost,
};
use std::sync::Arc;

const GUARD: &str = "guards:guard";
const CENTER: [i32; 3] = [8, 70, 8];

fn with_raid(test: impl FnOnce(&mut Game<'_>, i32)) {
    let scratch = tempfile::tempdir().unwrap();
    let package = scratch.path().join("guards");
    let types = package.join("data/guards/horizon/entity_type");
    std::fs::create_dir_all(&types).unwrap();
    std::fs::write(
        package.join("horizon-mod.toml"),
        r#"id = "guards"
name = "Guard test"
version = "1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#,
    )
    .unwrap();
    for (name, file) in [
        (
            "guard",
            r#"{"template":"minecraft:vindicator","attributes":{"minecraft:max_health":40},"raid_waves":{"2":2,"4":3,"bonus":1}}"#,
        ),
        ("plain", r#"{"template":"minecraft:pillager"}"#),
        (
            "cancel",
            r#"{"template":"minecraft:evoker","raid_waves":{"2":1}}"#,
        ),
        (
            "veto",
            r#"{"template":"minecraft:pillager","raid_waves":{"2":1}}"#,
        ),
        (
            "brewer",
            r#"{"template":"minecraft:witch","raid_waves":{"bonus":1}}"#,
        ),
    ] {
        std::fs::write(types.join(format!("{name}.json")), file).unwrap();
    }
    let selected = horizon_mod_package::selection::SelectedPackage {
        path: package.clone(),
        package: Arc::new(horizon_mod_package::Package::read(&package).unwrap()),
    };
    let sources = mods::ModsState {
        dev: vec![package],
        selected: vec![selected].into(),
        ..Default::default()
    };
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = mods::content_root(&base, &sources).unwrap();
    with_game_at(root.prepared().to_owned(), |game| {
        game.options.dedicated = Some(Vec::new());
        game.world_root = scratch.path().join("world");
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.tickets.update(Some(Sources {
            players: vec![(0, 0)],
            view_distance: 10,
            simulation_distance: 5,
            ..Sources::default()
        }));
        // A village from a claimed workstation.
        let table = game
            .pack
            .assets
            .registry
            .default_state("minecraft:fletching_table")
            .unwrap();
        game.world.set(3, 70, 5, table).unwrap();
        let kind = game.res.mob_types()["minecraft:villager"].clone();
        game.next_entity += 1;
        let mut villager = Mob::new(game.next_entity, kind, Vec3::new(3.5, 70.0, 6.5), 0.0);
        villager.extra.home = Some([3, 70, 5]);
        game.mobs.push(villager);
        assert!(game.raid_command_create(CENTER, 2));
        let id = game.raiding.raids.ids()[0];
        test(game, id);
    });
}

struct Veto {
    vanilla: bool,
}
#[mod_api::__subscriptions]
impl Hooks for Veto {
    fn finalize_spawn(&self, _: &dyn Host, event: &mut FinalizeSpawnEvent<'_>) -> Flow {
        if event.kind.starts_with("guards:") {
            assert_eq!(event.reason, spawn_rules::Reason::Event);
            event.spawn_cancelled = event.kind == "guards:cancel";
        } else if self.vanilla {
            event.spawn_cancelled = true;
        }
        Flow::Continue
    }

    fn entity_join_level(
        &self,
        _: &mut dyn ServerHost,
        event: &mut EntityJoinLevelEvent<'_>,
    ) -> Flow {
        if event.kind == "guards:veto" {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn raid_spawn_wave(&self, host: &mut dyn ServerHost, event: &mut mod_api::RaidSpawnWaveEvent) {
        let level = host.level("minecraft:overworld").unwrap();
        let raid = level.raid(host, event.raid).unwrap();
        // Neither test wave has riders. The listener sees exactly the
        // members and health the server admitted, including vetoes.
        let members = raid.wave_raiders(host, event.wave).unwrap();
        assert_eq!(event.raiders, members.len());
        assert_eq!(raid.total_health(host), raid.living_health(host));
    }
}

#[test]
#[ignore = "daily"]
fn a_content_raider_counts_through_save_removal_and_victory() {
    with_raid(|game, id| {
        let level = game.level(game.dim.id()).unwrap();
        let raid = game.level_raid(level, id).unwrap();
        // Skip the first countdown, letting Raid.tick compose wave two.
        let r = game.raiding.raids.get_mut(id).unwrap();
        r.groups_spawned = 1;
        r.num_groups = 3;
        r.omen_level = 1;
        r.cooldown_ticks = 1;
        r.wave_spawn_pos = Some(CENTER);
        mod_platform::testing::with_mods(
            vec![ModEntry::new("veto", Box::new(Veto { vanilla: false }))].into(),
            || game.tick_raids(),
        );
        let guards: Vec<_> = game
            .raid_members(id)
            .filter(|m| m.kind.id == GUARD)
            .map(|m| m.id)
            .collect();
        assert_eq!(guards.len(), 2);
        let vanilla: Vec<_> = game
            .raid_members(id)
            .filter(|m| m.kind.id.starts_with("minecraft:"))
            .map(|m| m.id)
            .collect();
        assert!(!vanilla.is_empty());
        assert_eq!(
            game.raid_wave_raiders(raid, 2).unwrap().len(),
            vanilla.len() + 2
        );
        // Only pillagers and vindicators in vanilla's second wave. Neither
        // refused content mob, nor the undeclared type, adds health.
        let total = 24.0 * vanilla.len() as f32 + 80.0;
        assert_eq!(game.raid_total_health(raid), Some(total));
        assert_eq!(game.raid_living_health(raid), Some(total));
        assert_eq!(game.raid_bar_progress(raid), Some(1.0));
        assert!(game.entity(guards[0]).unwrap().discard(game));
        assert_eq!(game.raid_total_health(raid), Some(total - 40.0));
        for mob in vanilla {
            assert!(game.kill_mob("minecraft:overworld", mob));
        }
        assert_eq!(game.raid_living_health(raid), Some(40.0));
        assert_eq!(game.raid_bar_progress(raid), Some(40.0 / (total - 40.0)));

        let last = game.raid_members(id).next().unwrap();
        let saved = entity_nbt::mob_to_nbt(last, [1, 2, 3, 4], None, None, |_| None);
        game.save_raids();
        game.raiding = Default::default();
        game.mobs.retain(|m| m.species() == Species::Villager);
        game.next_entity += 1;
        let restored =
            entity_nbt::mob_from_nbt(&saved, game.res.mob_types(), game.next_entity, None).unwrap();
        assert_eq!(restored.kind.id, GUARD);
        let last = restored.id;
        game.mobs.push(restored);
        game.read_raids();
        let r = game.raiding.raids.get_mut(id).unwrap();
        r.cooldown_ticks = 1;
        r.wave_spawn_pos = Some(CENTER);
        for _ in 0..50 {
            game.tick_raids();
        }
        assert_eq!(game.raid_groups_spawned(raid), Some(2));
        assert_eq!(game.raid_status(raid), Some(mod_api::RaidStatus::Ongoing));
        assert_eq!(
            game.raid_wave_raiders(raid, 2),
            Some(vec![game.entity(last).unwrap()])
        );
        assert_eq!(game.raid_total_health(raid), Some(total - 40.0));
        assert_eq!(game.raid_living_health(raid), Some(40.0));
        assert!(game.kill_mob("minecraft:overworld", last));
        assert_eq!(game.raid_bar_progress(raid), Some(0.0));
        game.tick_raids();
        assert_eq!(game.raid_groups_spawned(raid), Some(3));
        let final_wave: Vec<_> = game
            .raid_members(id)
            .map(|m| {
                assert!(m.kind.id.starts_with("minecraft:"));
                m.id
            })
            .collect();
        assert!(!final_wave.is_empty());
        for mob in final_wave {
            assert!(game.kill_mob("minecraft:overworld", mob));
        }
        for _ in 0..50 {
            game.tick_raids();
        }
        assert_eq!(game.raid_status(raid), Some(mod_api::RaidStatus::Victory));
    });
}

#[test]
#[ignore = "daily"]
fn bonus_raiders_use_the_bonus_slot_and_only_spawn_in_ticking_chunks() {
    with_raid(|game, id| {
        // Easy's fourth wave uses the bonus slot.
        game.raiding.raids.get_mut(id).unwrap().num_groups = 3;
        game.spawn_wave(id, CENTER, 1, &[]);
        game.spawn_wave(id, [40, 70, 8], 4, &[]);
        assert_eq!(game.raid_members(id).count(), 0);
        assert_eq!(game.raiding.raids.get(id).unwrap().total_health, 0.0);
        // Refuse the vanilla group, including its leader. The witch still
        // cannot lead and only the two admitted members count toward the bar.
        let r = game.raiding.raids.get_mut(id).unwrap();
        r.groups_spawned = 3;
        r.cooldown_ticks = 1;
        r.wave_spawn_pos = Some(CENTER);
        mod_platform::testing::with_mods(
            vec![ModEntry::new("veto", Box::new(Veto { vanilla: true }))].into(),
            || game.tick_raids(),
        );
        let members: Vec<_> = game.raid_members(id).collect();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].kind.id, "guards:brewer");
        assert_eq!(members[1].kind.id, GUARD);
        let raid = game.raiding.raids.get(id).unwrap();
        assert_eq!(raid.leader(4), Some(members[1].id));
        assert!(raider::wears_ominous_banner(members[1]));
        assert_eq!(raid.total_health, 66.0);
        assert_eq!(raid.bar.progress, 1.0);
        let (witch, leader) = (members[0].id, game.entity(members[1].id).unwrap());
        let aborted: Result<(), ()> = game.transaction(|host, _| {
            assert!(leader.discard(host));
            Err(())
        });
        assert_eq!(aborted, Err(()));
        let raid = game.raiding.raids.get(id).unwrap();
        assert_eq!(raid.leader(4), Some(leader.id()));
        assert_eq!(raid.total_health, 66.0);
        game.transaction(|host, _| {
            assert!(leader.discard(host));
            Ok::<_, ()>(())
        })
        .unwrap();
        let raid = game.raiding.raids.get(id).unwrap();
        assert_eq!(raid.leader(4), None);
        assert_eq!(raid.total_health, 26.0);
        assert!(game.entity(witch).unwrap().discard(game));
        let raid = game.raiding.raids.get(id).unwrap();
        assert_eq!(raid.total_health, 0.0);
        assert_eq!(raid.bar.progress, 0.0);
    });
}

#[test]
#[ignore = "daily"]
fn the_bar_refreshes_when_join_hooks_leave_only_the_last_raider() {
    struct KeepLast;
    #[mod_api::__subscriptions]
    impl Hooks for KeepLast {
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if matches!(event.kind, "minecraft:pillager" | "minecraft:vindicator") {
                let level = host.level("minecraft:overworld").unwrap();
                let raid = level.raid_at(host, CENTER).unwrap();
                for earlier in raid.raiders(host).unwrap() {
                    assert!(earlier.discard(host));
                }
            }
            Flow::Continue
        }
        fn raid_spawn_wave(
            &self,
            host: &mut dyn ServerHost,
            event: &mut mod_api::RaidSpawnWaveEvent,
        ) {
            let level = host.level("minecraft:overworld").unwrap();
            let raid = level.raid(host, event.raid).unwrap();
            assert_eq!(raid.total_health(host), Some(24.0));
            assert_eq!(raid.bar_progress(host), Some(1.0));
        }
    }

    with_raid(|game, id| {
        // Wave one has no content additions. Its last join hook empties
        // the bar just before the last full-health member is enrolled.
        let raid = game.raiding.raids.get_mut(id).unwrap();
        raid.cooldown_ticks = 1;
        raid.wave_spawn_pos = Some(CENTER);
        mod_platform::testing::with_mods(
            vec![ModEntry::new("keep-last", Box::new(KeepLast))].into(),
            || game.tick_raids(),
        );
        assert_eq!(game.raid_members(id).count(), 1);
        let raid = game.raiding.raids.get(id).unwrap();
        assert_eq!(raid.total_health, 24.0);
        assert_eq!(raid.bar.progress, 1.0);
    });
}
