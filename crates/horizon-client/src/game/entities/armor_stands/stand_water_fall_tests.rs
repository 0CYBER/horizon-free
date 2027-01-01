use horizon_core::geometry::Vec3;

/// `Entity.checkFallDamage`: an entity not yet in water looks again after its move
/// (`updateInWaterStateAndDoWaterCurrentPushing`), so the tick a falling stand enters
/// water its fall is reset, not added to (vanilla 26.3: a stand dropped 10 blocks into a
/// water source reads `fall_distance` 0.0 on the tick it enters it).
#[test]
#[ignore = "daily"]
fn a_falling_stand_entering_water_has_its_fall_reset_that_tick() {
    let mut resources = None;
    let mut game = super::loaded_stand_game(&mut resources);
    assert!(game.run_command("fill 0 189 0 15 189 15 stone"));
    assert!(game.run_command("setblock 4 190 4 water"));
    assert!(game.run_command(
        "summon armor_stand 4.5 200.0 4.5 {UUID:[I;42322,0,0,1],Motion:[0.0d,0.0d,0.0d]}"
    ));
    let mut entered = None;
    for t in 1..=40 {
        game.tick_armor_stands().unwrap();
        let a = &game.armor_stands[0];
        // A source's surface is 8/9 up its block: below that the stand is in it.
        if a.position.y < 190.88 {
            entered = Some((t, a.position.y, a.enchantment_fall_distance));
            break;
        }
        assert!(a.enchantment_fall_distance >= 0.0);
    }
    let (t, y, fall) = entered.expect("the stand reaches the water");
    assert_eq!(
        fall, 0.0,
        "tick {t}: in the water at y {y}, the fall is reset"
    );
}

/// A game with a stone floor at y 189 around (4, 190, 4), commands on.
fn floored_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> crate::game::Game<'a> {
    let mut game = super::loaded_stand_game(resources);
    assert!(game.run_command("fill 0 189 0 15 189 15 stone"));
    game
}

/// The current an entity at the stand's place and box gets from still rest
/// (`update_entity_fluids` with no speed of its own).
fn current_at(game: &crate::game::Game<'_>) -> Vec3 {
    let a = &game.armor_stands[0];
    let mut current = Vec3::ZERO;
    horizon_client::entities::update_entity_fluids(
        a.bounds(),
        a.position,
        a.fluid_eye_y(),
        &mut current,
        &game.world,
        &game.res.motion().fluids,
        &game.loop_context,
    );
    current
}

/// `Entity.move` -> `checkFallDamage`: the current the stand meets as its move takes it
/// into water is added before the travel's air drag (`0.91`), as a mob's is, so a stand
/// dropping into water flowing east keeps the current times 0.91 that tick, not all of it.
#[test]
#[ignore = "daily"]
fn a_stand_dropping_into_flowing_water_has_that_current_dragged() {
    let mut resources = None;
    let mut game = floored_game(&mut resources);
    // A source at x 3 runs east down a stone channel at z 4.
    assert!(game.run_command("fill 2 190 3 7 190 3 stone"));
    assert!(game.run_command("fill 2 190 5 7 190 5 stone"));
    assert!(game.run_command("setblock 3 190 4 water"));
    assert!(game.run_command("setblock 4 190 4 water[level=1]"));
    assert!(game.run_command("setblock 5 190 4 water[level=2]"));
    assert!(game.run_command(
        "summon armor_stand 4.5 196.0 4.5 {UUID:[I;42323,0,0,1],Motion:[0.0d,0.0d,0.0d]}"
    ));
    for t in 1..=40 {
        let x = game.armor_stands[0].velocity.x;
        game.tick_armor_stands().unwrap();
        let a = &game.armor_stands[0];
        let current = current_at(&game);
        if current.x != 0.0 {
            assert_eq!(x, 0.0, "tick {t}: no current before the water");
            let dragged = current.x * f64::from(0.91f32);
            assert!(
                (a.velocity.x - dragged).abs() < 1.0e-9,
                "tick {t}: x speed {} after entering, the current {} dragged is {dragged}",
                a.velocity.x,
                current.x
            );
            return;
        }
    }
    panic!("the stand never reached the current");
}

/// A NoGravity stand does not travel, so its move never looks at the fluids again: in
/// flowing lava it gets the tick's one current push (`baseTick`), not two.
#[test]
#[ignore = "daily"]
fn a_no_gravity_stand_in_flowing_lava_is_pushed_once_a_tick() {
    let mut resources = None;
    let mut game = floored_game(&mut resources);
    assert!(game.run_command("fill 2 190 3 7 190 3 stone"));
    assert!(game.run_command("fill 2 190 5 7 190 5 stone"));
    assert!(game.run_command("setblock 3 190 4 lava"));
    assert!(game.run_command("setblock 4 190 4 lava[level=2]"));
    assert!(game.run_command("setblock 5 190 4 lava[level=4]"));
    assert!(game.run_command(
        "summon armor_stand 4.5 190.0 4.5 {UUID:[I;42324,0,0,1],NoGravity:1b,Motion:[0.0d,0.0d,0.0d]}"
    ));
    let current = current_at(&game);
    assert!(current.x > 0.0, "the lava runs east");
    game.tick_armor_stands().unwrap();
    let x = game.armor_stands[0].velocity.x;
    assert!(
        (x - current.x).abs() < 1.0e-12,
        "one push: x speed {x}, the current {}",
        current.x
    );
}

/// `LivingEntity.causeFallDamage`: past the three safe blocks a stand's landing is heard, with
/// the fall sound of the block under it (stone: 1.0 * 0.5 and 1.0 * 0.75).
#[test]
#[ignore = "daily"]
fn a_stand_that_falls_over_three_blocks_is_heard_landing() {
    let heard = |from: f64, attribute: &str| {
        let mut resources = None;
        let mut game = floored_game(&mut resources);
        assert!(game.run_command(&format!(
            "summon armor_stand 4.5 {from:.1} 4.5 {{attributes:[{attribute}]}}"
        )));
        game.audio.capture = Some(Vec::new());
        for _ in 0..60 {
            game.tick_armor_stands().unwrap();
        }
        assert_eq!(game.armor_stands[0].position.y, 190.0);
        let sounds = game.audio.capture.take().unwrap();
        sounds
            .into_iter()
            .map(|s| (s.event, s.volume, s.pitch))
            .collect::<Vec<_>>()
    };
    assert_eq!(heard(193.0, ""), []);
    assert_eq!(
        heard(196.0, ""),
        [
            ("minecraft:entity.armor_stand.fall".to_owned(), 1.0, 1.0),
            ("minecraft:block.stone.fall".to_owned(), 0.5, 0.75),
        ]
    );
    // The stand's own attributes count (`calculateFallDamage`).
    for attribute in [
        r#"{id:"minecraft:safe_fall_distance",base:10.0}"#,
        r#"{id:"minecraft:fall_damage_multiplier",base:0.0}"#,
    ] {
        assert_eq!(heard(196.0, attribute), []);
    }
}
