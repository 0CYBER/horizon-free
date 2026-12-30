//! ServerPlayer keeps the position where Bad Omen converted, even while
//! another player ticks or the player data moves to another game.
use super::*;
use crate::game::native_guest_turn_tests::with_guests;

fn claim_table(game: &mut Game<'_>, y: i32) {
    use horizon_client::chunk::Chunk;
    if !game.world.loaded(3, 5) {
        game.world
            .chunks
            .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
    }
    let table = game
        .pack
        .assets
        .registry
        .default_state("minecraft:fletching_table")
        .unwrap();
    game.world.set(3, y, 5, table).unwrap();
    let kind = game
        .res
        .mob_types()
        .get("minecraft:villager")
        .unwrap()
        .clone();
    let mut villager = Mob::new(y as u32, kind, Vec3::new(3.5, f64::from(y), 6.5), 0.0);
    villager.extra.home = Some([3, y, 5]);
    game.mobs.push(villager);
}

fn enter_village(game: &mut Game<'_>, conn: u32, y: i32) {
    claim_table(game, y);
    let pos = Vec3::new(3.0, f64::from(y), 5.0);
    game.as_guest(conn, |game| {
        game.player.as_mut().unwrap().position = pos;
        assert!(matches!(
            game.omen_tick(&EffectInstance::new("bad_omen", 100, 0)),
            OmenTick::Add(_)
        ));
    })
    .unwrap();
}

fn expire(game: &mut Game<'_>, conn: u32) {
    game.as_guest(conn, |game| {
        game.player.as_mut().unwrap().position = Vec3::new(30.0, 100.0, 5.0);
        game.omen_tick(&EffectInstance::new("raid_omen", 1, 0));
    })
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn overlapping_guest_omens_start_each_raid_at_its_own_village() {
    with_guests(|game| {
        enter_village(game, 12, 64);
        enter_village(game, 13, 192);
        expire(game, 12);
        assert!(game.raiding.raids.nearby([3, 64, 5]).is_some());
        expire(game, 13);
        assert!(game.raiding.raids.nearby([3, 192, 5]).is_some());
    });
}

#[test]
#[ignore = "daily"]
fn a_saved_omen_survives_a_new_game_and_is_consumed_once() {
    use horizon_client::lan::playerdata;
    let dir = tempfile::tempdir().unwrap();
    playerdata::directory(dir.path());
    with_guests(|game| {
        claim_table(game, 192);
        game.as_guest(12, |game| {
            game.player.as_mut().unwrap().position = Vec3::new(3.0, 192.0, 5.0);
            game.potions
                .effects
                .add(EffectInstance::new("bad_omen", 120000, 0));
            game.tick_mob_effects();
        })
        .unwrap();
        let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        assert!(playerdata::save_disk(guest, dir.path(), true));
    });
    with_guests(|game| {
        claim_table(game, 192);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                assert!(playerdata::load_disk(
                    guest,
                    dir.path(),
                    &Default::default(),
                    true
                ));
            })
            .unwrap();
        game.as_guest(12, |game| {
            game.player.as_mut().unwrap().position = Vec3::new(30.0, 64.0, 5.0);
            assert_eq!(game.potions.effects.get("raid_omen").unwrap().duration, 600);
            for _ in 0..601 {
                game.tick_mob_effects();
            }
            assert!(game.potions.effects.get("raid_omen").is_none());
        })
        .unwrap();
        assert_eq!(game.raiding.raids.ids().len(), 1);
        let (_, raid) = game.raiding.raids.nearby([3, 192, 5]).unwrap();
        assert_eq!(raid.center, [3, 192, 5]);
        assert!(
            game.lan.as_ref().unwrap().hub.guests[0]
                .saved
                .as_ref()
                .and_then(|p| p.get("raid_omen_position"))
                .is_none()
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_moved_workstation_cannot_pull_a_new_raid_into_the_upper_raid() {
    with_guests(|game| {
        let registry = &game.pack.assets.registry;
        let table = registry.default_state("minecraft:fletching_table").unwrap();
        let moving = registry.default_state("minecraft:moving_piston").unwrap();
        for y in [184, 239, 256, 288] {
            claim_table(game, y);
        }
        game.world.path_writes = Some(Vec::new());
        game.load_raids();
        game.raiding
            .raids
            .create_or_extend([8, 280, 8], 2, Some(0), 1);
        // Only the two lower sites are within 64 blocks. A piston moves
        // the second before the villager's next brain tick.
        game.world.set(3, 239, 5, moving).unwrap();
        game.as_guest(12, |game| {
            game.create_or_extend_raid([3, 188, 5], Some(0)).unwrap();
        })
        .unwrap();
        let (_, lower) = game
            .raiding
            .raids
            .nearby([3, 184, 5])
            .expect("a separate lower raid");
        assert_eq!(lower.center, [3, 184, 5]);
        // Restoring a table creates a free POI. The old memory alone must
        // not restore the village. The next held site is too far to reach.
        game.world.set(3, 239, 5, table).unwrap();
        game.world.set(3, 184, 5, moving).unwrap();
        game.tick_raids();
        assert!(game.raiding.raids.nearby([3, 184, 5]).is_none());
        assert_eq!(game.village_pois(), [[3, 256, 5], [3, 288, 5]]);
        // Reload the villager with its old job memory still intact.
        use horizon_client::mobs::villager;
        let v = game
            .mobs
            .iter_mut()
            .find(|m| m.extra.home == Some([3, 239, 5]))
            .unwrap();
        let mut saved = horizon_core::nbt::Compound::new();
        villager::write_nbt(v, &mut saved);
        villager::ext_mut(v).released_pois.clear();
        villager::read_nbt(v, &horizon_core::nbt::Tag::Compound(saved));
        assert_eq!(v.extra.home, Some([3, 239, 5]));
        assert_eq!(game.village_pois(), [[3, 256, 5], [3, 288, 5]]);
    });
}

#[test]
#[ignore = "daily"]
fn a_lower_raid_moves_only_toward_a_still_claimed_workstation() {
    with_guests(|game| {
        let registry = &game.pack.assets.registry;
        let moving = registry.default_state("minecraft:moving_piston").unwrap();
        let other = registry.default_state("minecraft:lectern").unwrap();
        for y in [184, 239, 256, 288] {
            claim_table(game, y);
        }
        game.load_raids();
        game.world.path_writes = Some(Vec::new());
        let (id, _) = game
            .raiding
            .raids
            .create_or_extend([3, 184, 5], 2, Some(0), 1);
        game.world.set(3, 184, 5, moving).unwrap();
        game.tick_raids();
        assert_eq!(game.raiding.raids.get(id).unwrap().center, [8, 216, 8]);
        // A different workstation at the same spot is a new, unclaimed POI.
        game.world.set(3, 239, 5, other).unwrap();
        game.tick_raids();
        assert_eq!(game.raiding.raids.get(id).unwrap().center, [8, 248, 8]);
        game.world.set(3, 256, 5, moving).unwrap();
        game.tick_raids();
        assert_eq!(game.raiding.raids.get(id).unwrap().center, [8, 280, 8]);
    });
}
