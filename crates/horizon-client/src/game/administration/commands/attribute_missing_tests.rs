//! `/attribute <target> <attribute> …` on an attribute the entity's supplier
//! does not create: `AttributeCommand.getAttributeInstance` asks the map's
//! supplier for an instance and throws `commands.attribute.failed.no_attribute`
//! when it has none (a player has no `minecraft:follow_range`), before any
//! modifier is added or removed. The same id on an attribute the player does
//! have still works.
use crate::game::*;
use horizon_client::motion::PlayerMotion;
use std::sync::Arc;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 100.0, 0.5)).unwrap());
    game.reset_entity_residency();
    crate::game::native_entity_refs::tests::bind_local_player(&mut game, 1, 1);
    game
}

/// Runs `command`: whether it succeeded and what the issuer was told.
fn run(game: &mut Game<'_>, command: &str) -> (bool, Vec<String>) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter().map(horizon_client::text::Text::plain).collect(),
    )
}

/// The one line a command told its issuer (`command_failure` adds no others).
fn only(said: &[String]) -> &str {
    assert_eq!(said.len(), 1, "{said:?}");
    &said[0]
}

#[test]
#[ignore = "daily"]
fn modifier_add_on_an_attribute_the_player_lacks_is_the_no_attribute_error() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let (ok, said) = run(
        &mut game,
        "attribute @s minecraft:follow_range modifier add test:a 1 add_value",
    );
    assert!(!ok, "vanilla throws ERROR_NO_SUCH_ATTRIBUTE: {said:?}");
    // `commands.attribute.failed.no_attribute`, naming `getAttributeDescription`.
    let said = only(&said);
    assert!(said.contains("has no attribute"), "{said:?}");
    assert!(said.contains("Mob Follow Range"), "{said:?}");
    // The failed add stored nothing: the supplier still has no instance.
    let key = game
        .player
        .as_mut()
        .unwrap()
        .attributes
        .key("minecraft:follow_range")
        .expect("registered attribute");
    assert!(
        game.player
            .as_mut()
            .unwrap()
            .attributes
            .get_instance(Some(key))
            .unwrap()
            .is_none()
    );
    // The same modifier on an attribute the player does have is added and read.
    let (ok, said) = run(
        &mut game,
        "attribute @s minecraft:movement_speed modifier add test:a 1 add_value",
    );
    assert!(ok, "{said:?}");
    let (ok, said) = run(
        &mut game,
        "attribute @s minecraft:movement_speed modifier value get test:a",
    );
    assert!(ok, "{said:?}");
    assert!(only(&said).contains("1.0"), "{said:?}");
}

#[test]
#[ignore = "daily"]
fn modifier_remove_on_an_attribute_the_player_lacks_is_the_no_attribute_error() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let (ok, said) = run(
        &mut game,
        "attribute @s minecraft:follow_range modifier remove test:a",
    );
    assert!(!ok, "vanilla throws ERROR_NO_SUCH_ATTRIBUTE: {said:?}");
    let said = only(&said);
    assert!(said.contains("has no attribute"), "{said:?}");
    assert!(said.contains("Mob Follow Range"), "{said:?}");
    // On an attribute the player has, an absent modifier is the no-modifier error.
    let (ok, said) = run(
        &mut game,
        "attribute @s minecraft:movement_speed modifier remove test:a",
    );
    assert!(!ok, "{said:?}");
    assert!(only(&said).contains("has no modifier"), "{said:?}");
}

#[test]
#[ignore = "daily"]
fn base_reset_on_an_absent_instance_saves_nothing() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon minecraft:armor_stand 0.5 100 0.5 {NoAI:1b,Tags:[\"attrstand\"]}"
    ));
    // Resetting an attribute the stand holds no instance of succeeds but
    // creates none: vanilla resetBaseValue only touches an existing
    // instance, so the save still packs no waypoint_transmit_range.
    let (ok, said) = run(
        &mut game,
        "attribute @e[tag=attrstand,limit=1] minecraft:waypoint_transmit_range base reset",
    );
    assert!(ok, "{said:?}");
    let (ok, said) = run(
        &mut game,
        "data get entity @e[tag=attrstand,limit=1] attributes",
    );
    assert!(ok, "{said:?}");
    assert!(
        !only(&said).contains("waypoint_transmit_range"),
        "{said:?}"
    );
    // Materializing the instance (base set) makes the reset land: the entry
    // stays saved, back at the type default.
    let (ok, said) = run(
        &mut game,
        "attribute @e[tag=attrstand,limit=1] minecraft:waypoint_transmit_range base set 4",
    );
    assert!(ok, "{said:?}");
    let (ok, said) = run(
        &mut game,
        "attribute @e[tag=attrstand,limit=1] minecraft:waypoint_transmit_range base reset",
    );
    assert!(ok, "{said:?}");
    let (ok, said) = run(
        &mut game,
        "data get entity @e[tag=attrstand,limit=1] attributes",
    );
    assert!(ok, "{said:?}");
    assert!(only(&said).contains("waypoint_transmit_range"), "{said:?}");
}

#[test]
#[ignore = "daily"]
fn a_failed_modifier_remove_leaves_the_attribute_saved() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon minecraft:pig 0.5 100 0.5 {NoAI:1b,Tags:[\"attrpig\"]}"
    ));
    let (ok, said) = run(
        &mut game,
        "attribute @e[tag=attrpig,limit=1] minecraft:movement_efficiency modifier remove fz:x",
    );
    assert!(!ok, "{said:?}");
    assert!(only(&said).contains("has no modifier"), "{said:?}");
    // Vanilla getInstance created the instance before the remove failed,
    // so the save now packs movement_efficiency.
    let (ok, said) = run(
        &mut game,
        "data get entity @e[tag=attrpig,limit=1] attributes",
    );
    assert!(ok, "{said:?}");
    assert!(only(&said).contains("movement_efficiency"), "{said:?}");
    // A pig loaded with a non-default base keeps it: the materialized
    // instance takes the live base, not the command map's supplier default.
    assert!(game.run_command(
        "summon minecraft:pig 2.5 100 0.5 {NoAI:1b,Tags:[\"attrpig2\"],attributes:[{id:\"minecraft:movement_efficiency\",base:0.5}]}"
    ));
    let (ok, said) = run(
        &mut game,
        "attribute @e[tag=attrpig2,limit=1] minecraft:movement_efficiency modifier remove fz:x",
    );
    assert!(!ok, "{said:?}");
    assert!(only(&said).contains("has no modifier"), "{said:?}");
    let (ok, said) = run(
        &mut game,
        "data get entity @e[tag=attrpig2,limit=1] attributes",
    );
    assert!(ok, "{said:?}");
    let said = only(&said);
    assert!(
        said.contains("movement_efficiency") && said.contains("0.5"),
        "{said:?}"
    );
}

#[test]
#[ignore = "daily"]
fn a_stands_effect_modifier_shows_in_attribute() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon minecraft:armor_stand 0.5 100 0.5 {NoAI:1b,Tags:[\"attrstand\"]}"
    ));
    assert!(game.run_command("effect give @e[tag=attrstand] minecraft:speed infinite"));
    // Speed I: `minecraft:effect.speed`, 0.2.
    let (ok, said) = run(
        &mut game,
        "attribute @e[tag=attrstand,limit=1] minecraft:movement_speed modifier value get minecraft:effect.speed",
    );
    assert!(ok, "{said:?}");
    assert!(only(&said).contains("0.2"), "{said:?}");
    let (ok, said) = run(
        &mut game,
        "attribute @e[tag=attrstand,limit=1] minecraft:movement_speed modifier remove minecraft:effect.speed",
    );
    assert!(ok, "{said:?}");
}
