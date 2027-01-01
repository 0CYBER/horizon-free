//! `EntityPredicate.matches` on entities that are no mobs, and on what an entity rides.
use super::*;
use crate::game::commands::Target;
use crate::game::game_tests::tests::server_game;
use crate::game::native_entity_refs::tests::bind_local_player;
use horizon_client::motion::PlayerMotion;
use serde_json::json;

/// Summon `kind` with the UUID `[id, 0, 0, 1]` and `data`.
fn summon(game: &mut Game<'_>, id: i32, kind: &str, data: &str) -> Target {
    let command = format!("summon {kind} 4.5 200 4.5 {{UUID:[I;{id},0,0,1],NoGravity:1b,{data}}}");
    assert!(game.run_command(&command), "{command}");
    game.target_with_uuid([id, 0, 0, 1]).unwrap()
}

fn holds(game: &Game<'_>, target: Target, predicate: &Value) -> bool {
    let condition = json!({
        "type": "minecraft:entity_properties", "entity": "this", "predicate": predicate
    });
    let view = game.entity_view_asked(target, &condition);
    game.conditions_hold(&condition, Some(&view), view.position)
}

/// The name, the fire, the motion and the team are the entity's own, and a minecart's known
/// movement stops at 0.4 blocks a tick (`OldMinecartBehavior.getKnownMovement`).
#[test]
#[ignore = "daily"]
fn a_predicate_reads_what_every_entity_has() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("team add probe"));
    let still = json!({"movement": {"speed": 0}});
    for (id, kind, speed) in [
        (1, "armor_stand", 10.0),
        (2, "oak_boat", 10.0),
        (3, "minecart", 8.0),
        (4, "item_frame", 10.0),
        (5, "text_display", 10.0),
        (6, "marker", 10.0),
    ] {
        let has = [
            json!({"components": {"minecraft:custom_name": "Bob"}}),
            json!({"flags": {"is_on_fire": true}}),
            json!({"movement": {"x": {"min": speed - 0.1, "max": speed + 0.1}}}),
            json!({"team": "probe"}),
        ];
        let data = "Fixed:1b,Facing:1b";
        let plain = summon(&mut game, 10 + id, kind, data);
        for predicate in &has {
            assert!(!holds(&game, plain, predicate), "{kind} {predicate}");
        }
        assert!(holds(&game, plain, &still), "{kind}");
        let data = format!("{data},CustomName:\"Bob\",Fire:200s,Motion:[0.5d,0.0d,0.0d]");
        let named = summon(&mut game, 20 + id, kind, &data);
        assert!(game.run_command(&format!("team join probe @e[type={kind},name=Bob]")));
        for predicate in &has {
            assert!(holds(&game, named, predicate), "{kind} {predicate}");
        }
    }
}

/// `EntityEquipmentPredicate` and `SlotsPredicate`: what a stand wears, what a frame, an item and
/// an item display show, and what a chest minecart and a chest boat carry.
#[test]
#[ignore = "daily"]
fn a_predicate_reads_the_items_of_an_entity() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let stone = json!({"items": "minecraft:stone", "count": 1});
    let empty = json!({"count": 0});
    let stand = summon(
        &mut game,
        1,
        "armor_stand",
        "Small:1b,equipment:{head:{id:\"stone\"}}",
    );
    for worn in [
        json!({"equipment": {"head": stone, "feet": empty}}),
        json!({"slots": {"armor.head": stone, "armor.feet": empty}}),
        json!({"flags": {"is_baby": true}}),
    ] {
        assert!(holds(&game, stand, &worn), "{worn}");
    }
    let shod = json!({"equipment": {"feet": stone}});
    assert!(!holds(&game, stand, &shod));
    let items = "Items:[{Slot:2b,id:\"stone\"}]";
    for (id, kind, data, slot) in [
        (2, "item_frame", "Item:{id:\"stone\"}", "contents"),
        (3, "item", "Item:{id:\"stone\"}", "contents"),
        (4, "item_display", "item:{id:\"stone\"}", "contents"),
        (5, "chest_minecart", items, "container.2"),
        (6, "oak_chest_boat", items, "container.2"),
    ] {
        let target = summon(&mut game, id, kind, data);
        let [full, bare] = [&stone, &empty].map(|item| json!({"slots": {slot: item}}));
        assert!(holds(&game, target, &full), "{kind}");
        assert!(!holds(&game, target, &bare), "{kind}");
    }
}

/// `minecraft:started_riding` reads the passengers of an item the player sits on.
#[test]
#[ignore = "daily"]
fn a_criterion_reads_who_sits_on_an_item() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let at = Vec3::new(4.5, 200.0, 4.5);
    game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
    bind_local_player(&mut game, 70, 70);
    let Target::Item(item) = summon(&mut game, 1, "item", "Item:{id:\"stone\"}") else {
        panic!("an item");
    };
    game.riding = Some(item);
    let ridden = game.player_entity_looking(false, false).vehicle.unwrap();
    for (kind, aboard) in [("player", true), ("pig", false)] {
        let predicate = json!({"passenger": {"entity_type": format!("minecraft:{kind}")}});
        assert_eq!(
            adv::entity(&predicate, &ridden, &View(&game), ridden.position),
            aboard,
            "{kind}"
        );
    }
}

/// A player on a vehicle: the vehicle has its name, team and items, and the rider everything the
/// player has.
#[test]
#[ignore = "daily"]
fn a_predicate_reads_what_the_player_rides() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let at = Vec3::new(4.5, 200.0, 4.5);
    game.player = Some(PlayerMotion::new(game.motion, at).unwrap());
    bind_local_player(&mut game, 70, 70);
    assert!(game.run_command("team add probe"));
    for (id, kind) in [(1, "chest_minecart"), (2, "oak_chest_boat")] {
        let data = "CustomName:\"Bob\",Items:[{Slot:2b,id:\"stone\"}]";
        let vehicle = summon(&mut game, id, kind, data);
        assert!(game.run_command(&format!("team join probe @e[type={kind}]")));
        let (Target::Cart(ridden) | Target::Boat(ridden)) = vehicle else {
            panic!("{kind}");
        };
        game.riding = Some(ridden);
        for predicate in [
            json!({"components": {"minecraft:custom_name": "Bob"}}),
            json!({"slots": {"container.2": {"items": "minecraft:stone"}}}),
            json!({"team": "probe"}),
        ] {
            let on = json!({"vehicle": predicate});
            assert!(holds(&game, Target::Player, &on), "{kind} {predicate}");
            let criterion = game.player_entity_looking(false, false).vehicle.unwrap();
            let at = criterion.position;
            assert!(
                adv::entity(&predicate, &criterion, &View(&game), at),
                "{kind} {predicate}"
            );
        }
        for burning in [false, true] {
            game.player.as_mut().unwrap().fire_ticks = if burning { 100 } else { 0 };
            let rider = |on_fire: bool| {
                json!({"passenger": {
                    "entity_type": "minecraft:player", "flags": {"is_on_fire": on_fire}
                }})
            };
            assert!(holds(&game, vehicle, &rider(burning)), "{kind} {burning}");
            assert!(!holds(&game, vehicle, &rider(!burning)), "{kind} {burning}");
        }
    }
}

/// `VehiclePredicate` and `PassengerPredicate`: both ends of a ride, whatever the two are.
#[test]
#[ignore = "daily"]
fn a_predicate_reads_the_vehicle_and_the_passengers() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let mut id = 0;
    for vehicle in ["minecart", "armor_stand", "pig", "block_display"] {
        for rider in ["pig", "armor_stand"] {
            id += 2;
            let data = format!(
                "Passengers:[{{id:\"{rider}\",UUID:[I;{},0,0,1],NoAI:1b}}]",
                id + 1
            );
            let below = summon(&mut game, id, vehicle, &data);
            let above = game.target_with_uuid([id + 1, 0, 0, 1]).unwrap();
            let is = |kind: &str| json!({"entity_type": format!("minecraft:{kind}")});
            for (target, predicate, expected) in [
                (below, json!({"passenger": is(rider)}), true),
                (below, json!({"passenger": is("cow")}), false),
                (below, json!({"vehicle": {}}), false),
                (below, json!({"passenger": {"vehicle": is(vehicle)}}), true),
                (below, json!({"passenger": {"vehicle": is("cow")}}), false),
                (above, json!({"vehicle": is(vehicle)}), true),
                (above, json!({"vehicle": is("cow")}), false),
                (above, json!({"vehicle": {"passenger": is(rider)}}), true),
            ] {
                let found = holds(&game, target, &predicate);
                assert_eq!(found, expected, "{rider} on {vehicle}: {predicate}");
            }
        }
    }
}

/// A falling block and an ominous item spawner keep their saved compound on themselves: the
/// predicate, `/data` and a write through the entity all see the one `Fire` (#31814).
#[test]
#[ignore = "daily"]
fn a_predicate_reads_the_fire_an_entity_keeps_itself() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let burning = json!({"flags": {"is_on_fire": true}});
    for (id, kind, data) in [
        (1, "falling_block", "BlockState:{Name:\"minecraft:sand\"}"),
        (2, "ominous_item_spawner", "item:{id:\"minecraft:stone\"}"),
    ] {
        for (n, fire, expected) in [
            (0, "200s", true),
            (10, "0s", false),
            (20, "-1s", false),
            // An int past a short wraps to -32768.
            (30, "32768", false),
        ] {
            let data = format!("{data},Fire:{fire}");
            let target = summon(&mut game, id + n, kind, &data);
            assert_eq!(holds(&game, target, &burning), expected, "{kind} {fire}");
        }
        let target = game.target_with_uuid([id, 0, 0, 1]).unwrap();
        assert!(game.update_entity_base(target, |base| {
            base.fire_ticks = 23;
            base.silent = true;
            base.no_gravity = false;
        }));
        assert!(holds(&game, target, &burning), "{kind}");
        let saved = game.command_target_nbt(target).unwrap();
        let number = |key: &str| horizon_client::save::number(saved.get(key));
        assert_eq!(number("Fire"), Some(23), "{kind}");
        assert_eq!(number("Silent"), Some(1), "{kind}");
        assert_eq!(number("NoGravity").unwrap_or(0), 0, "{kind}");
    }
}
