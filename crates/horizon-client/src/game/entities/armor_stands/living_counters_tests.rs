//! Vanilla 26.3: an armor stand is a `LivingEntity`, so its counters tick
//! in `baseTick` order — `Air` (+4 below the max, only while alive),
//! `HurtTime`, then `DeathTime` — and `FallFlying` clears in `aiStep` when
//! the stand cannot glide, with `fallFlyTicks` counted after `aiStep`.
//! `PortalCooldown` ticks in the portal pass (`processPortalCooldown`
//! there), which owns the counter for every entity kind. Saved values are
//! the live ones.
use super::*;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.level.health = 20.0;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(14.5, 200.0, 14.5))
            .unwrap(),
    );
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    game
}

/// `(hurt, air, absorption, resting)` of stand `i`.
fn counters(game: &Game<'_>, i: usize) -> (i32, i32, f32, bool) {
    let a = &game.armor_stands[i];
    (
        a.hurt_time,
        a.air_supply,
        a.absorption_amount,
        a.rest.is_some(),
    )
}

fn say(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter().map(horizon_client::text::Text::plain).collect(),
    )
}

/// The stand's save writer over its loaded tag (`armor_stand_to_nbt`).
fn saved_tag(game: &Game<'_>, i: usize) -> horizon_core::nbt::Tag {
    let a = &game.armor_stands[i];
    horizon_client::entity_nbt::armor_stand_to_nbt(a, [0; 4], game.persist.raw.get(&a.id))
}

/// A stand loaded with counting counters advances them in vanilla order
/// each tick, saves the live values, and rests only once they settle.
#[test]
#[ignore = "daily"]
fn a_stand_advances_its_living_counters_and_rests_when_they_settle() {
    let _language =
        horizon_client::lang::isolate_publication(horizon_client::lang::Language::of("en_us", []));
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:20f,HurtTime:2s,\
         AbsorptionAmount:6.5f,Air:296s,UUID:[I;31337,0,0,6]}"
    ));
    assert_eq!(game.armor_stands.len(), 1);
    assert_eq!(counters(&game, 0), (2, 296, 6.5, false));
    // One tick: air 296 -> 300, hurt 2 -> 1; absorption has no stand tick,
    // so it stays.
    game.tick_armor_stands().unwrap();
    assert_eq!(counters(&game, 0), (1, 300, 6.5, false));
    let saved = saved_tag(&game, 0);
    assert_eq!(saved.get("HurtTime"), Some(&horizon_core::nbt::Tag::Short(1)));
    assert_eq!(saved.get("Air"), Some(&horizon_core::nbt::Tag::Short(300)));
    assert_eq!(
        saved.get("AbsorptionAmount"),
        Some(&horizon_core::nbt::Tag::Float(6.5f32.to_bits()))
    );
    // The counters settle in this tick, so its rest key is stored.
    game.tick_armor_stands().unwrap();
    assert_eq!(counters(&game, 0), (0, 300, 6.5, true));
    // The resting path changes nothing.
    game.tick_armor_stands().unwrap();
    assert_eq!(counters(&game, 0), (0, 300, 6.5, true));
}

/// `updateFallFlying`: a gliding stand wearing a glider counts its glide
/// ticks; one that cannot glide stops on the first tick, count reset.
#[test]
#[ignore = "daily"]
fn a_fall_flying_stand_counts_glide_ticks_until_it_cannot_glide() {
    let _language =
        horizon_client::lang::isolate_publication(horizon_client::lang::Language::of("en_us", []));
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:20f,FallFlying:1b,\
         equipment:{chest:{id:\"minecraft:elytra\",count:1}},UUID:[I;31337,0,0,7]}"
    ));
    assert!(game.run_command(
        "summon armor_stand 10.5 200.0 8.5 {NoGravity:1b,Health:20f,FallFlying:1b,\
         UUID:[I;31337,0,0,8]}"
    ));
    assert_eq!(game.armor_stands.len(), 2);
    let glide = |game: &Game<'_>| {
        game.armor_stands
            .iter()
            .map(|a| (a.position.x, a.fall_flying, a.fall_fly_ticks))
            .collect::<Vec<_>>()
    };
    assert_eq!(glide(&game), vec![(8.5, true, 0), (10.5, true, 0)]);
    game.tick_armor_stands().unwrap();
    assert_eq!(
        glide(&game),
        vec![(8.5, true, 1), (10.5, false, 0)],
        "the elytra stand glides on; the bare one stops at once"
    );
    assert!(game.armor_stands[0].rest.is_none(), "a gliding stand never rests");
    game.tick_armor_stands().unwrap();
    assert_eq!(glide(&game), vec![(8.5, true, 2), (10.5, false, 0)]);
    let gliding_saved = saved_tag(&game, 0);
    assert_eq!(
        gliding_saved.get("FallFlying"),
        Some(&horizon_core::nbt::Tag::Byte(1))
    );
    let stopped_saved = saved_tag(&game, 1);
    assert_eq!(
        stopped_saved.get("FallFlying"),
        Some(&horizon_core::nbt::Tag::Byte(0))
    );
    game.armor_stands[0]
        .effects
        .push(horizon_client::mobs::StoredEffect::new(
            "minecraft:levitation",
            100,
            0,
        ));
    game.tick_armor_stands().unwrap();
    assert!(!game.armor_stands[0].fall_flying);
    assert_eq!(game.armor_stands[0].fall_fly_ticks, 0);
}

/// `LivingEntity.baseTick` refills air only while alive (`isAlive`): a
/// dying stand's air stays put while its hurt and death counts tick.
#[test]
#[ignore = "daily"]
fn a_dying_stand_does_not_refill_air() {
    let _language =
        horizon_client::lang::isolate_publication(horizon_client::lang::Language::of("en_us", []));
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:0.0f,HurtTime:2s,Air:100s,\
         UUID:[I;31337,0,0,10]}"
    ));
    assert_eq!(game.armor_stands.len(), 1);
    assert_eq!(game.armor_stands[0].air_supply, 100);
    for tick in 1..=3 {
        game.tick_armor_stands().unwrap();
        let a = &game.armor_stands[0];
        assert_eq!(a.death_time, tick, "death counts up at tick {tick}");
        assert_eq!(a.air_supply, 100, "a dead stand does not refill air");
        assert_eq!(a.hurt_time, (2 - tick).max(0), "hurt still counts down");
    }
    let saved = saved_tag(&game, 0);
    assert_eq!(saved.get("Air"), Some(&horizon_core::nbt::Tag::Short(100)));
    assert_eq!(saved.get("DeathTime"), Some(&horizon_core::nbt::Tag::Short(3)));
    assert_eq!(saved.get("HurtTime"), Some(&horizon_core::nbt::Tag::Short(0)));
}

/// `PortalCooldown` lives in the portal pass's state, not on the stand:
/// summoning restores it there, each portal pass ticks it down, and the
/// save path (`save_portal_cooldown` over the stand writer) reads it back.
#[test]
#[ignore = "daily"]
fn a_stand_portal_cooldown_ticks_in_the_portal_pass() {
    let _language =
        horizon_client::lang::isolate_publication(horizon_client::lang::Language::of("en_us", []));
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon armor_stand 8.5 200.0 8.5 {NoGravity:1b,Health:20f,PortalCooldown:3,\
         UUID:[I;31337,0,0,9]}"
    ));
    assert_eq!(game.armor_stands.len(), 1);
    let uuid = "00007a69-0000-0000-0000-000000000009";
    let get = |game: &mut Game<'_>| {
        let (_, said) = say(game, &format!("data get entity {uuid} PortalCooldown"));
        said
    };
    let said = get(&mut game);
    assert!(said.ends_with(": 3"), "summon restored it: {said}");
    game.handle_entity_portals();
    let said = get(&mut game);
    assert!(said.ends_with(": 2"), "one portal pass: {said}");
    game.handle_entity_portals();
    game.handle_entity_portals();
    let said = get(&mut game);
    assert!(said.ends_with(": 0"), "spent: {said}");
}
