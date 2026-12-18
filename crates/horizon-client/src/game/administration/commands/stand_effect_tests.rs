//! An armor stand is a `LivingEntity` for `/effect` (`EffectCommands`
//! tracks every `LivingEntity` its `addEffect` accepts): the give applies
//! to it and counts it beside a mob, and the clear removes it. And the
//! `/attribute` arms vanilla reads through `getAttributeInstance`
//! (base set, modifier add/remove) register the attribute instance on the
//! stand's map even when the write then fails, which `AttributeMap.pack`
//! saves; the get arms register none.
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
fn run(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter()
            .map(horizon_client::text::Text::plain)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn summon(game: &mut Game<'_>) {
    let (stand_ok, stand_said) = run(
        game,
        "summon armor_stand 0.5 100 0.5 {UUID:[I;111,0,0,1],Tags:[\"sfx\"],NoGravity:1b}",
    );
    assert!(stand_ok, "summon stand: {stand_said}");
    let (pig_ok, pig_said) = run(
        game,
        "summon pig 1.5 100 0.5 {UUID:[I;111,0,0,2],Tags:[\"sfx\"],NoAI:1b}",
    );
    assert!(pig_ok, "summon pig: {pig_said}");
}

#[test]
#[ignore = "daily"]
fn effect_give_applies_to_a_stand_and_counts_it_beside_a_mob() {
    let mut resources = None;
    let mut game = game(&mut resources);
    summon(&mut game);
    let stand_uuid = "0000006f-0000-0000-0000-000000000001";
    // `tracker.sendFeedback(... RESPONSE_GIVE ...)`: the stand is one of the
    // two recipients a multi-target give counts.
    let (ok, said) = run(&mut game, "effect give @e[tag=sfx] minecraft:saturation infinite");
    assert!(ok, "{said}");
    assert!(said.contains("2 targets"), "{said}");
    let stand = &game.armor_stands[0];
    assert!(
        stand
            .effects
            .iter()
            .any(|e| e.id == "minecraft:saturation" && e.duration == -1),
        "the stand holds the infinite saturation: {:?}",
        stand.effects
    );
    assert!(
        game.mobs[0]
            .extra
            .effects
            .iter()
            .any(|e| e.id == "minecraft:saturation"),
        "the pig holds it too"
    );
    // A single-target give names the stand.
    let (ok, said) = run(
        &mut game,
        &format!("effect give {stand_uuid} minecraft:unluck infinite"),
    );
    assert!(ok, "{said}");
    assert!(said.contains("Armor Stand"), "{said}");
    assert!(game.armor_stands[0].has_effect("minecraft:unluck"));
    // The clear removes one effect from the stand and leaves the other.
    let (ok, said) = run(
        &mut game,
        &format!("effect clear {stand_uuid} minecraft:saturation"),
    );
    assert!(ok, "{said}");
    assert!(!game.armor_stands[0].has_effect("minecraft:saturation"));
    assert!(game.armor_stands[0].has_effect("minecraft:unluck"));
}

/// The saved `burning_time` entry of the summoned stand, if its map has
/// packed one (`LivingEntity.addAdditionalSaveData`'s `attributes`).
fn saved_burning_time(game: &Game<'_>) -> Option<horizon_core::nbt::Tag> {
    let stand = &game.armor_stands[0];
    let tag = horizon_client::entity_nbt::armor_stand_to_nbt(
        stand,
        [0; 4],
        game.persist.raw.get(&stand.id),
    );
    tag.get("attributes")
        .and_then(|attrs| match attrs {
            horizon_core::nbt::Tag::List(list) => list.iter().find(|a| {
                horizon_client::save::text(a.get("id")).as_deref()
                    == Some("minecraft:burning_time")
            }),
            _ => None,
        })
        .cloned()
}

fn saved_burning_time_base(game: &Game<'_>) -> Option<f64> {
    saved_burning_time(game).map(|entry| match entry.get("base") {
        Some(horizon_core::nbt::Tag::Double(bits)) => f64::from_bits(*bits),
        other => panic!("burning_time base: {other:?}"),
    })
}

#[test]
#[ignore = "daily"]
fn a_failed_burning_time_modifier_remove_registers_it_on_a_stand() {
    let mut resources = None;
    let mut game = game(&mut resources);
    summon(&mut game);
    let stand_uuid = "0000006f-0000-0000-0000-000000000001";
    assert!(
        saved_burning_time(&game).is_none(),
        "a fresh stand has packed no burning_time instance"
    );
    // The get arm reads the supplier (`AttributeMap.getValue`): no instance.
    let (ok, said) = run(
        &mut game,
        &format!("attribute {stand_uuid} minecraft:burning_time get"),
    );
    assert!(ok, "{said}");
    assert!(said.contains("1.0"), "{said}");
    assert!(
        saved_burning_time(&game).is_none(),
        "the get registered no instance"
    );
    // `removeModifier`'s arm asks `getAttributeInstance` first: the instance
    // is created, then the missing modifier fails the command.
    let (ok, said) = run(
        &mut game,
        &format!("attribute {stand_uuid} minecraft:burning_time modifier remove test:none"),
    );
    assert!(!ok, "{said}");
    assert!(said.contains("has no modifier"), "{said}");
    let entry = saved_burning_time(&game).expect("burning_time is registered now");
    assert_eq!(
        entry.get("base"),
        Some(&horizon_core::nbt::Tag::Double(1.0f64.to_bits())),
        "at the supplier's base: {entry:?}"
    );
}

#[test]
#[ignore = "daily"]
fn burning_time_base_reset_registers_nothing_fresh_but_clears_an_override() {
    let mut resources = None;
    let mut game = game(&mut resources);
    summon(&mut game);
    let stand_uuid = "0000006f-0000-0000-0000-000000000001";
    // `AttributeMap.resetBaseValue` on an absent instance is a no-op that
    // still reports success: a fresh stand packs no entry afterwards.
    let (ok, said) = run(
        &mut game,
        &format!("attribute {stand_uuid} minecraft:burning_time base reset"),
    );
    assert!(ok, "{said}");
    assert!(
        saved_burning_time(&game).is_none(),
        "the fresh reset registered no instance"
    );
    // With an override in place the instance exists, and the reset clears
    // its base to the supplier default (1.0), entry included.
    let (ok, said) = run(
        &mut game,
        &format!("attribute {stand_uuid} minecraft:burning_time base set 3.0"),
    );
    assert!(ok, "{said}");
    assert_eq!(saved_burning_time_base(&game), Some(3.0));
    let (ok, said) = run(
        &mut game,
        &format!("attribute {stand_uuid} minecraft:burning_time base reset"),
    );
    assert!(ok, "{said}");
    assert_eq!(
        saved_burning_time_base(&game),
        Some(1.0),
        "the reset cleared the override to the default"
    );
}
