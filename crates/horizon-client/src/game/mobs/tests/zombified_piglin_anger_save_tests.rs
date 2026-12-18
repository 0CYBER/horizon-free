//! A zombified piglin angry at a guest keeps that guest across a save and
//! load (`NeutralMob`'s `angry_at` names the player by UUID), rather than
//! coming back angry at whichever player is nearest.
use super::*;
use horizon_client::mobs::Who;

/// A dedicated server's flat stone floor with guests 12 and 13 in play,
/// guest 13 far off in a corner.
fn arena(game: &mut Game<'_>) {
    game.build_registries();
    game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap();
    for cx in -1..1 {
        for cz in -1..1 {
            game.world.chunks.insert(
                (cx, cz),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(cx, cz)),
            );
        }
    }
    for x in -16..16 {
        for z in -16..16 {
            game.world.set(x, 63, z, stone).unwrap();
        }
    }
    game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
        g.loaded = true;
        if g.conn == 13 {
            g.position = [-14.0, 64.0, -14.0];
        }
    });
}

fn zombified_piglin(game: &Game<'_>, id: u32, at: Vec3) -> Mob {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:zombified_piglin")
        .unwrap()
        .clone();
    let mut m = Mob::new(id, kind, at, 0.0);
    horizon_client::mobs::ai::register(&mut m);
    m.persistent = true;
    // Past the hurt goal's zero timestamp: a hit at age 0 reads as old.
    m.age = 100;
    m
}

#[test]
#[ignore = "daily"]
fn a_reloaded_zombified_piglin_stays_angry_at_the_guest_who_angered_it() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        arena(game);
        game.mobs.clear();
        for (id, x) in [(500, 5.5), (501, 10.5)] {
            let m = zombified_piglin(game, id, Vec3::new(x, 64.0, 5.5));
            game.mobs.push(m);
        }
        // Guest 12 hits one; it calls the other.
        let gi = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .position(|g| g.conn == 12)
            .unwrap();
        assert_eq!(game.guest_attack(12, gi, 500), Ok(true));
        for _ in 0..5 {
            game.world.game_time += 1;
            game.tick_creatures().unwrap();
        }
        let bound =
            |game: &Game<'_>, id: u32| game.lan.as_ref().unwrap().mob_players.get(&id).copied();
        let called = game.mobs.iter().position(|m| m.id == 501).unwrap();
        assert_eq!(game.mobs[called].extra.angry_at, Some(Who::Player));
        assert_eq!(
            bound(game, 501),
            Some(12),
            "the called piglin answers to guest 12"
        );

        let tag = game.mob_tree_nbt(called);
        assert_eq!(
            tag.get("angry_at"),
            Some(&horizon_core::nbt::Tag::IntArray(
                horizon_client::lan::playerdata::uuid_ints(12).to_vec()
            )),
            "the save names guest 12, not a made-up player"
        );

        // The chunk goes and comes back with guest 13 the nearer player.
        game.mobs.remove(called);
        game.lan.as_mut().unwrap().mob_players.remove(&501);
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            if g.conn == 13 {
                g.position = [11.5, 64.0, 5.5];
            }
        });
        let loaded =
            horizon_client::entity_nbt::mob_from_nbt(&tag, game.res.mob_types(), 601, None)
                .unwrap();
        game.mobs.push(loaded);
        game.resolve_angry_at_refs();
        for _ in 0..3 {
            game.world.game_time += 1;
            game.tick_creatures().unwrap();
        }
        let m = game.mobs.iter().find(|m| m.id == 601).unwrap();
        assert_eq!(m.ai.target, Some(Who::Player));
        assert_eq!(
            bound(game, 601),
            Some(12),
            "the reloaded piglin is angry at guest 12, not the nearer guest 13"
        );
    });
}

/// A save that names the single player ("Player"), as older builds wrote any
/// anger at a player: a dedicated server has no such player, so the mob is
/// angry at someone absent and leaves the guest beside it alone.
#[test]
#[ignore = "daily"]
fn a_dedicated_server_piglin_saved_angry_at_the_single_player_spares_the_guests() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        arena(game);
        game.mobs.clear();
        let mut m = zombified_piglin(game, 700, Vec3::new(5.5, 64.0, 5.5));
        m.extra.angry_at = Some(Who::Player);
        m.extra.anger_end = game.world.game_time + 600;
        let tag = horizon_client::entity_nbt::mob_to_nbt(&m, [0, 0, 7, 0], None, None, |_| None);
        let loaded =
            horizon_client::entity_nbt::mob_from_nbt(&tag, game.res.mob_types(), 700, None)
                .unwrap();
        game.mobs.push(loaded);
        for _ in 0..40 {
            game.world.game_time += 1;
            game.tick_creatures().unwrap();
        }
        let m = game.mobs.iter().find(|m| m.id == 700).unwrap();
        assert_eq!(m.ai.target, None, "guest 12 beside it did not anger it");
        assert_ne!(m.extra.angry_at, Some(Who::Player));
    });
}
