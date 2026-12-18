//! Round 3, probe B: a Riptide launch where the server's own copy of the player decides whether
//! the spin starts (`TridentItem.use`, then `releaseUsing`), as the packets of a real client reach
//! it. The spin was what excused the launch for the prediction, and still is for the hub's
//! `floating`: a launch the server's copy refused was a flight of three blocks a tick. The
//! prediction now tells the launch from the packets (`lan::prediction::launch`).
use super::*;
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::chunk::Chunk;

const CONN: u32 = 1;

/// One launch, as the client made it.
#[derive(Clone, Copy, Debug)]
struct Case {
    name: &'static str,
    /// Blocks of water over the floor at y 60 (the floor's top is 61).
    depth: i32,
    /// Where the player's feet are while the server ticks before the use.
    before: [f64; 3],
    /// Where the client's move of the use's own tick took it: heard before the use, with no
    /// server tick between.
    at_use: [f64; 3],
    on_ground: bool,
    hand: Hand,
    /// Server ticks between the use and the release (the client's count is 10 or more).
    held: u32,
}

/// What the server's copy made of it: printed.
#[derive(Debug)]
#[allow(dead_code)]
struct Outcome {
    /// The copy's `wasTouchingWater` when the use came.
    wet_at_use: bool,
    /// `startUsingItem` ran.
    using: bool,
    wet_at_release: bool,
    /// `autoSpinAttackTicks` after the release.
    spin: i32,
    velocity: [f64; 3],
}

fn launch(case: Case) -> Outcome {
    let mut outcome = None;
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            open_to_lan(game);
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(0, 0));
            let state = |game: &Game<'_>, name: &str| {
                game.pack.assets.registry.default_state(name).unwrap()
            };
            let (stone, water) = (
                state(game, "minecraft:stone"),
                state(game, "minecraft:water"),
            );
            for x in 0..16 {
                for z in 0..16 {
                    game.world.set(x, 60, z, stone).unwrap();
                    for y in 61..61 + case.depth {
                        game.world.set(x, y, z, water).unwrap();
                    }
                }
            }
            let mut riptide = ItemStack::new("minecraft:trident", 1);
            riptide.enchant("minecraft:riptide", 3);
            let mut player = guest(CONN);
            player.position = case.before;
            (player.loaded, player.loading, player.load_timeout) = (true, false, 0);
            player.on_ground = case.on_ground;
            (player.yaw, player.pitch) = (0.0, -80.0);
            let at = Vec3::new(case.before[0], case.before[1], case.before[2]);
            player.motion = Some(Box::new(PlayerMotion::new(game.motion, at).unwrap()));
            if case.hand == Hand::Off {
                player.offhand = Some(riptide);
            } else {
                let selected = player.selected;
                player.inventory[selected] = Some(riptide);
            }
            game.lan.as_mut().unwrap().hub.guests.push(player);
            // The player has been there a while.
            for _ in 0..5 {
                game.tick_guests();
            }
            // The use's own tick: the client's move, then its use, before the server's next tick.
            let moved = std::array::from_fn(|i| case.at_use[i] - case.before[i]);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(CONN, |g| {
                    g.position = case.at_use;
                    if moved != [0.0; 3] {
                        g.moves_from_ground = g.on_ground;
                        g.moves.push(horizon_client::lan::guest::GuestMove {
                            from: case.before,
                            to: case.at_use,
                            on_ground: case.on_ground,
                            horizontal_collision: false,
                            vertical_collision: false,
                            vertical_collision_below: false,
                            rests_on_ground: false,
                            boundary: None,
                        });
                    }
                })
                .unwrap();
            let hand = i32::from(case.hand == Hand::Off);
            let wet = |game: &Game<'_>| {
                let g = game.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
                g.motion.as_ref().unwrap().fluids.was_touching_water
            };
            let wet_at_use = wet(game);
            game.lan_guest_packet(
                CONN,
                S::UseItem(play::UseItem {
                    hand,
                    sequence: 1,
                    yaw: 0.0,
                    pitch: -80.0,
                }),
            );
            let using = game
                .lan
                .as_ref()
                .unwrap()
                .play
                .get(&CONN)
                .is_some_and(|play| play.using().is_some());
            for _ in 0..case.held {
                game.tick_guests();
            }
            let wet_at_release = wet(game);
            game.lan_guest_packet(
                CONN,
                S::PlayerAction(play::PlayerAction {
                    // RELEASE_USE_ITEM, as `lan_guest_packet` numbers it.
                    action: 6,
                    pos: [0; 3],
                    direction: 0,
                    sequence: 2,
                }),
            );
            let g = game.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
            let motion = g.motion.as_ref().unwrap();
            let v = motion.velocity;
            outcome = Some(Outcome {
                wet_at_use,
                using,
                wet_at_release,
                spin: motion.auto_spin_attack_ticks,
                velocity: [v.x, v.y, v.z],
            });
        });
    });
    outcome.expect("the game ran")
}

/// Each condition the server's copy decides a Riptide launch by, at its edge.
#[test]
#[ignore = "daily"]
fn a_riptide_launch_the_client_made_starts_the_servers_spin() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let deep = Case {
        name: "under water for a while, main hand, held 12 server ticks",
        depth: 4,
        before: [8.5, 62.0, 8.5],
        at_use: [8.5, 62.0, 8.5],
        on_ground: false,
        hand: Hand::Main,
        held: 12,
    };
    let cases = [
        deep,
        Case {
            name: "standing in water one block deep",
            depth: 1,
            before: [8.5, 61.0, 8.5],
            at_use: [8.5, 61.0, 8.5],
            on_ground: true,
            ..deep
        },
        Case {
            name: "fell into the water on the tick of the use",
            before: [8.5, 65.4, 8.5],
            at_use: [8.5, 64.6, 8.5],
            ..deep
        },
        Case {
            name: "walked into the water on the tick of the use",
            depth: 1,
            before: [8.5, 62.0, 8.5],
            at_use: [8.5, 61.5, 8.5],
            ..deep
        },
        Case {
            name: "in the off hand",
            hand: Hand::Off,
            ..deep
        },
        Case {
            name: "held 10 server ticks",
            held: 10,
            ..deep
        },
        Case {
            name: "held 9 server ticks (a client's 10 heard a tick close)",
            held: 9,
            ..deep
        },
        Case {
            name: "held 8 server ticks",
            held: 8,
            ..deep
        },
    ];
    let mut refused = Vec::new();
    for case in cases {
        let outcome = launch(case);
        println!("{}: {outcome:?}", case.name);
        if outcome.spin == 0 {
            refused.push(case.name);
        }
    }
    println!("refused: {refused:#?}");
    assert!(
        !refused.contains(&deep.name),
        "the plain launch must start the spin, or the harness is wrong"
    );
}
