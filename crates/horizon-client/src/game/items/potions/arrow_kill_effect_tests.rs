//! `AbstractArrow.onHitEntity` calls `doPostHurtEffects` for a target its hit killed too.

/// A spectral arrow that kills a pig leaves the body glowing until its removal.
#[test]
#[ignore = "daily"]
fn a_spectral_arrow_makes_the_body_of_its_kill_glow() {
    super::with_effect_game(33015, None, |game| {
        assert!(game.run_command(
            "summon minecraft:pig 6.5 200 6.5 {UUID:[I;33015,0,0,1],NoAI:1b,NoGravity:1b,Health:1f}"
        ));
        assert!(game.run_command(
            "summon minecraft:spectral_arrow 4.5 200.4 6.5 {NoGravity:1b,Motion:[1d,0d,0d]}"
        ));
        for _ in 0..4 {
            game.tick_creatures().unwrap();
        }
        let body = &game.mobs[super::effect_pig(game, 33015, 1)];
        assert!(!body.alive(), "the arrow killed it");
        assert!(body.has_effect("minecraft:glowing"));
    });
}
