use horizon_client::effects::EffectInstance;

/// `LivingEntity.addEffect` → `MobEffect.onEffectAdded`: Bad Omen, Trial
/// Omen, Raid Omen and Freezing sound once when they are new on the
/// player, at its feet; a renewal and any other effect are silent (#11373).
#[test]
#[ignore = "daily"]
fn a_new_omen_sounds_once_at_the_feet() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(10.5, 64.0, -3.25),
            )
            .unwrap(),
        );
        game.audio.capture = Some(Vec::new());
        for (id, amplifier) in [
            ("bad_omen", 0),
            ("bad_omen", 1),
            ("speed", 0),
            ("trial_omen", 0),
            ("raid_omen", 0),
            ("freezing", 0),
        ] {
            game.add_player_effect(EffectInstance::new(id, 2400, amplifier));
        }
        let played: Vec<(String, [f64; 3])> = game
            .audio
            .capture
            .take()
            .unwrap()
            .into_iter()
            .map(|s| (s.event, s.position))
            .collect();
        let feet = [10.5, 64.0, -3.25];
        assert_eq!(
            played,
            [
                ("minecraft:event.mob_effect.bad_omen".to_owned(), feet),
                ("minecraft:event.mob_effect.trial_omen".to_owned(), feet),
                ("minecraft:event.mob_effect.raid_omen".to_owned(), feet),
                ("minecraft:event.mob_effect.freezing".to_owned(), feet),
            ]
        );
    });
}
