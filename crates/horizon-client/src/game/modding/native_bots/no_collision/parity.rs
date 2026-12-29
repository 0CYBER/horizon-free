//! Exercise the public level handle in both daily regressions and the larger
//! vanilla comparison driven by tools/test_level_no_collision_parity.py.
use super::tests::{add_entity, empty_column};
use crate::game::{
    Game,
    boats::Boat,
    minecarts::{CartKind, Minecart},
    native_guest_turn_tests::with_guests,
    viewed_worlds::tests::{client, layered, open, run as viewed_packets},
};
use horizon_client::{mobs::Mob, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    entity_data::{Value, serializer},
    packets::play::{self, Clientbound as C},
};
use std::fmt::Write as _;

const TARGET: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const AWAY: Vec3 = Vec3::new(3.0, 64.0, 5.0);
const QUERY: [f64; 6] = [8.4, 64.1, 8.4, 8.6, 64.3, 8.6];

fn feet(name: &str) -> Vec3 {
    match name {
        "player-top" => Vec3::new(3.0, 68.0, 5.0),
        "player-below" => Vec3::new(3.0, 67.99, 5.0),
        _ => AWAY,
    }
}

fn server_body(game: &mut Game<'_>, name: &str, id: u32, at: Vec3, mount: Option<u32>) {
    match name {
        "boat" => game.boats.push(Boat::new(id, "oak".into(), at, 0.0)),
        "cart" => game.carts.push(Minecart::new(id, CartKind::Rideable, at)),
        "player" | "player-top" | "player-below" | "spectator" | "dead-player" => {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(id, |g| {
                    g.position = at.components();
                    g.vehicle = mount;
                    g.game_mode = if name == "spectator" { 3 } else { 0 };
                    g.dead = name == "dead-player";
                    g.health = if g.dead { 0.0 } else { 10.0 };
                })
                .unwrap();
        }
        _ => {
            let kind = match name.rsplit('-').next().unwrap() {
                "pig" => "minecraft:pig",
                "shulker" => "minecraft:shulker",
                "ghast" => "minecraft:happy_ghast",
                _ => panic!("unknown body {name}"),
            };
            let mut m = Mob::new(id, game.res.mob_types().get(kind).unwrap().clone(), at, 0.0);
            m.extra.mount = mount;
            m.extra.age = if name == "baby-ghast" { -1 } else { 0 };
            m.extra.counter =
                i32::from(matches!(name, "still-ghast" | "baby-ghast" | "dead-ghast"));
            m.health = if name.starts_with("dead-") { 0.0 } else { 10.0 };
            m.on_climbable = name == "climbing-pig";
            m.entity_ticking = name != "inactive-pig";
            game.mobs.push(m);
        }
    }
}

fn server_case(game: &mut Game<'_>, source: &str, target: &str, relation: &str) -> Option<u32> {
    game.boats.clear();
    game.carts.clear();
    game.mobs.clear();
    // Guest records outlive a case. Move both away before placing the two subjects.
    for id in [12, 13] {
        server_body(game, "player", id, AWAY, None);
    }
    let from = if source.starts_with("player") {
        12
    } else {
        101
    };
    let to = if matches!(target, "player" | "spectator" | "dead-player") {
        13
    } else {
        102
    };
    let (source_mount, target_mount) = match relation {
        "apart" | "self" => (None, None),
        "riding" => (Some(to), None),
        "passenger" => (None, Some(from)),
        "siblings" => {
            server_body(game, "boat", 103, AWAY, None);
            (Some(103), Some(103))
        }
        "nested" => {
            server_body(game, "pig", 103, AWAY, Some(to));
            (Some(103), None)
        }
        _ => panic!("unknown relation {relation}"),
    };
    server_body(game, target, to, TARGET, target_mount);
    if target == "ridden-ghast" {
        server_body(game, "pig", 104, AWAY, Some(to));
    }
    if source == "none" {
        None
    } else if relation == "self" {
        Some(to)
    } else {
        server_body(game, source, from, feet(source), source_mount);
        Some(from)
    }
}

fn client_case(game: &mut Game<'_>, source: &str, target: &str) -> Option<u32> {
    let builtin = game.remote.as_ref().unwrap().builtin.clone();
    let types = builtin.get("minecraft:entity_type").unwrap();
    let kind = |name| types.id(name).unwrap();
    let (at, id) = if target == "player" {
        let vehicle = match source {
            "none" => None,
            "boat" => Some("minecraft:oak_boat"),
            "cart" => Some("minecraft:minecart"),
            _ => panic!("unknown source {source}"),
        };
        (
            TARGET,
            vehicle.map(|name| {
                game.handle_packet(add_entity(21, kind(name), AWAY.components()))
                    .unwrap();
                21
            }),
        )
    } else {
        game.handle_packet(add_entity(
            21,
            kind("minecraft:happy_ghast"),
            TARGET.components(),
        ))
        .unwrap();
        game.handle_packet(C::SetEntityData(play::SetEntityData {
            id: 21,
            values: vec![
                (
                    9,
                    serializer::FLOAT,
                    Value::Float(if target == "dead-ghast" { 0.0 } else { 10.0 }),
                ),
                (16, serializer::BOOLEAN, Value::Bool(target == "baby-ghast")),
                (19, serializer::BOOLEAN, Value::Bool(target != "ghast")),
            ],
        }))
        .unwrap();
        (feet(source), Some(7))
    };
    game.player.as_mut().unwrap().position = at;
    id
}

/// The raw byte is a new lid target, not its current position. Read the
/// resulting box in the viewed level after the requested client ticks.
fn viewed_cases(game: &mut Game<'_>, inputs: &str, answers: &mut String) {
    game.handle_packet(open(1, "minecraft:the_nether")).unwrap();
    game.handle_packet(viewed_packets(1, &[layered(0, 0, 0)]))
        .unwrap();
    let level = game.level("minecraft:the_nether").unwrap();
    let shulker = game
        .remote
        .as_ref()
        .unwrap()
        .builtin
        .get("minecraft:entity_type")
        .unwrap()
        .id("minecraft:shulker")
        .unwrap();
    for row in inputs.lines().filter(|row| row.starts_with("viewed ")) {
        let mut words = row.split_whitespace().skip(2);
        let raw = words.next().unwrap().parse().unwrap();
        let ticks: usize = words.next().unwrap().parse().unwrap();
        let data = C::SetEntityData(play::SetEntityData {
            id: 21,
            values: vec![(17, serializer::BYTE, Value::Byte(raw))],
        });
        game.handle_packet(viewed_packets(
            1,
            &[add_entity(21, shulker, TARGET.components()), data],
        ))
        .unwrap();
        for _ in 0..ticks {
            game.remote
                .as_mut()
                .unwrap()
                .viewed
                .tick_shulkers(&game.be_anims);
        }
        let lid = [8.4, 65.7, 8.4, 8.6, 65.9, 8.6];
        let fits = level
            .no_collision(game, None, lid)
            .unwrap_or_else(|| panic!("fit refused for {row}"));
        writeln!(answers, "{row} {fits}").unwrap();
    }
}

fn run_cases(inputs: &str) -> String {
    let mut answers = String::new();
    let mut run = |game: &mut Game<'_>, side: &str| {
        let level = game.level("minecraft:overworld").unwrap();
        for row in inputs.lines().filter(|row| row.starts_with(side)) {
            let [_, source, target, relation]: [&str; 4] = row
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let id = if side == "client" {
                assert_eq!(relation, "apart");
                client_case(game, source, target)
            } else {
                server_case(game, source, target, relation)
            };
            let mover = id.map(|id| {
                game.entity(id)
                    .unwrap_or_else(|| panic!("missing source for {row}"))
            });
            let fits = level
                .no_collision(game, mover, QUERY)
                .unwrap_or_else(|| panic!("fit refused for {row}"));
            writeln!(answers, "{row} {fits}").unwrap();
            if side == "client" && id.is_some() {
                game.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: vec![21] }))
                    .unwrap();
            }
        }
    };
    with_guests(|game| {
        empty_column(game);
        run(game, "server");
    });
    let mut resources = None;
    let mut game = client(&mut resources);
    game.handle_packet(layered(0, 0, 0)).unwrap();
    game.player = Some(PlayerMotion::new(game.motion, AWAY).unwrap());
    run(&mut game, "client");
    viewed_cases(&mut game, inputs, &mut answers);
    answers
}

#[test]
#[ignore = "daily"]
fn level_no_collision_parity_fixture() {
    match (
        std::env::var_os("HORIZON_FIT_INPUT"),
        std::env::var_os("HORIZON_FIT_OUTPUT"),
    ) {
        (Some(input), Some(output)) => {
            let inputs = std::fs::read_to_string(input).unwrap();
            std::fs::write(output, run_cases(&inputs)).unwrap();
        }
        (None, None) => {
            // The daily run only needs game resources. Exercise both outcomes of
            // the actor, passenger, pushability and changing-lid rules.
            let mut inputs = String::new();
            let mut expected = String::new();
            for (row, fits) in [
                ("server boat pig apart", false),
                ("server boat climbing-pig apart", true),
                ("server boat inactive-pig apart", true),
                ("server boat pig passenger", true),
                ("server ghast ghast apart", true),
                ("server ghast ridden-ghast apart", false),
                ("server player boat nested", true),
                ("server player shulker siblings", true),
                ("server player-top ghast apart", true),
                ("client player-top ghast apart", false),
                ("client player-below ghast apart", true),
                ("client player-below still-ghast apart", false),
                ("client player-top baby-ghast apart", true),
                ("client boat player apart", false),
                ("viewed none -100 10", true),
                ("viewed none -100 65", false),
            ] {
                writeln!(inputs, "{row}").unwrap();
                writeln!(expected, "{row} {fits}").unwrap();
            }
            assert_eq!(run_cases(&inputs), expected);
        }
        _ => panic!("set both HORIZON_FIT_INPUT and HORIZON_FIT_OUTPUT to run the parity harness"),
    }
}
