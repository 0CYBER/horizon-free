//! The integrated owner's block-contact and death criteria through its
//! serving tick, and a guest's block contact through the same shared
//! drain: entering a block grants `enter_block`, sliding down honey on a
//! twentieth tick grants `slide_down_block`, and dying to a zombie grants
//! `entity_killed_player` with that zombie as the killer.
use super::*;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::{chunk::Chunk, mobs::Mob};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn tree(dir: &str, files: &[(&str, &str)]) -> Arc<Tree> {
    let scratch = std::env::current_dir().unwrap().join(dir);
    let advancements = scratch.join("data/testmod/advancement");
    std::fs::create_dir_all(&advancements).unwrap();
    for (name, json) in files {
        std::fs::write(advancements.join(format!("{name}.json")), json).unwrap();
    }
    let tree = Arc::new(Tree::load(&scratch.join("data")));
    let _ = std::fs::remove_dir_all(&scratch);
    tree
}

fn put(game: &mut Game<'_>, x: i32, y: i32, z: i32, block: &str) {
    let state = game.pack.assets.registry.default_state(block).unwrap();
    game.world.set(x, y, z, state).unwrap();
}

/// The guest's granted criterion `criterion` of `advancement`, from its record.
fn guest_has(game: &Game<'_>, conn: u32, advancement: &str, criterion: &str) -> bool {
    game.lan
        .as_ref()
        .unwrap()
        .hub
        .guest(conn)
        .unwrap()
        .advancements
        .criteria
        .get(advancement)
        .is_some_and(|criteria| criteria.contains_key(criterion))
}

/// One still move packet for `conn` in the fixture.
fn still_move(game: &mut Game<'_>, conn: u32) {
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(conn, |guest| {
            guest.moves.push(horizon_client::lan::guest::GuestMove {
                from: guest.position,
                to: guest.position,
                on_ground: false,
                horizontal_collision: false,
                vertical_collision: false,
                vertical_collision_below: false,
                rests_on_ground: false,
                boundary: None,
            });
        })
        .unwrap();
}

/// The integrated local player (the serving host's owner, guest conn 12 in
/// the fixture) entering a block through the serving tick: the owner's
/// turn drains in `record_combat`, and the grant lands in its record.
#[test]
#[ignore = "daily"]
fn integrated_owner_enter_block_grants() {
    with_guests(|game| {
        game.adv.tree = tree(
            "owner-enter-data",
            &[(
                "entered",
                r#"{"criteria":{"c":{"trigger":"minecraft:enter_block","conditions":{"blocks":"minecraft:sweet_berry_bush"}}}}"#,
            )],
        );
        if !game.world.chunks.contains_key(&(0, 0)) {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        }
        put(game, 3, 64, 5, "minecraft:sweet_berry_bush");
        game.lan.as_mut().unwrap().set_owner_for_test(12);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        still_move(game, 12);
        game.tick_guests();
        assert!(
            guest_has(game, 12, "testmod:entered", "c"),
            "the owner's enter_block grants through the serving tick"
        );
        still_move(game, 12);
        game.tick_guests();
        assert!(
            guest_has(game, 12, "testmod:entered", "c"),
            "and a second tick neither ungrants nor re-grants it"
        );
    });
}

/// The integrated owner sliding down honey through the serving tick: on a
/// twentieth tick its fall along the block's side grants `slide_down_block`.
#[test]
#[ignore = "daily"]
fn integrated_owner_honey_slide_grants() {
    with_guests(|game| {
        game.adv.tree = tree(
            "owner-slide-data",
            &[(
                "slid",
                r#"{"criteria":{"c":{"trigger":"minecraft:slide_down_block","conditions":{"blocks":"minecraft:honey_block"}}}}"#,
            )],
        );
        if !game.world.chunks.contains_key(&(0, 0)) {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        }
        put(game, 4, 64, 5, "minecraft:honey_block");
        game.lan.as_mut().unwrap().set_owner_for_test(12);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        // A warm tick initializes the owner's body; then it falls along the
        // honey block's side (`HoneyBlock` overlap: dx past 0.7375).
        game.tick_guests();
        game.world.game_time = 40;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.position = [3.76, 64.0, 5.0];
                if let Some(motion) = guest.motion.as_mut() {
                    motion.velocity.y = -1.0;
                }
                guest.moves.push(horizon_client::lan::guest::GuestMove {
                    from: [3.0, 64.0, 5.0],
                    to: guest.position,
                    on_ground: false,
                    horizontal_collision: false,
                    vertical_collision: false,
                    vertical_collision_below: false,
                    rests_on_ground: false,
                    boundary: None,
                });
            })
            .unwrap();
        game.tick_guests();
        assert!(
            guest_has(game, 12, "testmod:slid", "c"),
            "the owner's slide_down_block grants through the serving tick"
        );
    });
}

/// The integrated owner killed by a zombie through the serving tick:
/// `entity_killed_player` grants on the owner with the zombie credited
/// (its `guest_die` does not fire it a second time).
#[test]
#[ignore = "daily"]
fn integrated_owner_death_by_a_zombie_grants() {
    with_guests(|game| {
        game.adv.tree = tree(
            "owner-killed-data",
            &[
                (
                    "killed",
                    r#"{"criteria":{"c":{"trigger":"minecraft:entity_killed_player"}}}"#,
                ),
                (
                    "killed_by_zombie",
                    r#"{"criteria":{"c":{"trigger":"minecraft:entity_killed_player","conditions":{"entity":{"minecraft:entity_type":"minecraft:zombie"}}}}}"#,
                ),
            ],
        );
        game.lan.as_mut().unwrap().set_owner_for_test(12);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        // The owner's client has loaded the world, as a joined player's has
        // (`client_loaded` gates its hurt), with an expired load timeout.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.loaded = true;
                guest.load_timeout = 0;
            })
            .unwrap();
        let zombie_type = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut zombie = Mob::new(90, zombie_type, Vec3::new(5.5, 64.0, 5.0), 0.0);
        zombie.health = 20.0;
        game.mobs.push(zombie);
        game.as_guest(12, |g| {
            assert!(
                g.hurt_player_from(
                    100.0,
                    Some([5.5, 64.0, 5.0]),
                    "minecraft:mob_attack",
                    Some(Some(90)),
                    false
                ),
                "the zombie's blow lands"
            );
        })
        .unwrap();
        game.tick_guests();
        assert!(
            game.lan.as_ref().unwrap().hub.guest(12).unwrap().dead,
            "the serving tick ran the owner's death"
        );
        assert!(
            guest_has(game, 12, "testmod:killed", "c"),
            "entity_killed_player grants for the integrated owner"
        );
        assert!(
            guest_has(game, 12, "testmod:killed_by_zombie", "c"),
            "with the zombie as the kill credit"
        );
    });
}

/// The integrated owner holding a totem through a lethal zombie blow: the
/// totem saves it at turn-leave (`apply_totem` after the turn's
/// `record_combat`), so the blow never kills it and
/// `entity_killed_player` does not grant.
#[test]
#[ignore = "daily"]
fn integrated_owner_totem_save_does_not_grant_killed_player() {
    with_guests(|game| {
        game.adv.tree = tree(
            "owner-totem-save-data",
            &[(
                "killed",
                r#"{"criteria":{"c":{"trigger":"minecraft:entity_killed_player"}}}"#,
            )],
        );
        game.lan.as_mut().unwrap().set_owner_for_test(12);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        // The owner's client has loaded the world, as a joined player's has
        // (`client_loaded` gates its hurt), with an expired load timeout.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.loaded = true;
                guest.load_timeout = 0;
            })
            .unwrap();
        game.as_guest(12, |game| {
            game.offhand = Some(horizon_client::items::ItemStack::new(
                "minecraft:totem_of_undying",
                1,
            ));
        })
        .unwrap();
        let zombie_type = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let mut zombie = Mob::new(90, zombie_type, Vec3::new(5.5, 64.0, 5.0), 0.0);
        zombie.health = 20.0;
        game.mobs.push(zombie);
        game.as_guest(12, |g| {
            assert!(
                g.hurt_player_from(
                    100.0,
                    Some([5.5, 64.0, 5.0]),
                    "minecraft:mob_attack",
                    Some(Some(90)),
                    false
                ),
                "the zombie's blow lands"
            );
        })
        .unwrap();
        assert!(
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .offhand
                .is_none(),
            "the totem fired at the hurt turn's leave and was used up"
        );
        // No second blow in the serving tick: the save, not a later hit,
        // is what the tick after it must judge.
        game.mobs.clear();
        game.tick_guests();
        let owner = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
        assert!(!owner.dead, "the totem saved the integrated owner");
        assert!(owner.health > 0.0, "the totem restored the owner's health");
        assert!(
            !guest_has(game, 12, "testmod:killed", "c"),
            "a totem save is not a death: entity_killed_player does not grant"
        );
    });
}

/// A LAN guest entering a block still grants through the guest drain, once:
/// a second tick inside the same bush does not grant it again (the
/// criterion is already held).
#[test]
#[ignore = "daily"]
fn a_guest_entering_a_block_still_grants_once() {
    with_guests(|game| {
        game.adv.tree = tree(
            "guest-enter-data",
            &[(
                "entered",
                r#"{"criteria":{"c":{"trigger":"minecraft:enter_block","conditions":{"blocks":"minecraft:sweet_berry_bush"}}}}"#,
            )],
        );
        if !game.world.chunks.contains_key(&(0, 0)) {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        }
        // The fixture guest (conn 12) stands at [3.0, 64.0, 5.0].
        put(game, 3, 64, 5, "minecraft:sweet_berry_bush");
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update_all(|guest| guest.advancements_loaded = true);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.moves.push(horizon_client::lan::guest::GuestMove {
                    from: guest.position,
                    to: guest.position,
                    on_ground: false,
                    horizontal_collision: false,
                    vertical_collision: false,
                    vertical_collision_below: false,
                    rests_on_ground: false,
                    boundary: None,
                });
            })
            .unwrap();
        game.tick_guests();
        let granted = |game: &Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .advancements
                .criteria
                .get("testmod:entered")
                .is_some_and(|criteria| criteria.contains_key("c"))
        };
        assert!(granted(game), "the guest's enter_block grants");
        // A second tick in the bush: still granted, still one criterion.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.moves.push(horizon_client::lan::guest::GuestMove {
                    from: guest.position,
                    to: guest.position,
                    on_ground: false,
                    horizontal_collision: false,
                    vertical_collision: false,
                    vertical_collision_below: false,
                    rests_on_ground: false,
                    boundary: None,
                });
            })
            .unwrap();
        game.tick_guests();
        assert!(granted(game), "and not ungranted by the second tick");
    });
}
