//! The same registered damage type can reach the player or the dragon via /damage.
use crate::game::{
    Game,
    commands::Target,
    dragon::Dragon,
    native_entity_refs::tests::{bind_local_player, with_game},
};
use horizon_client::{
    health::{HealthEvent, HealthRules, TestLevel},
    motion::{MotionEvent, PlayerMotion},
};
use horizon_core::geometry::Vec3;
use horizon_world::loot::PackOverlay;

fn with_quiet_projectiles(test: impl FnOnce(&mut Game<'_>)) {
    with_game(|game| {
        let tags = [(
            "tags/minecraft:damage_type/no_hurt_sound".into(),
            vec![br#"{"values":["minecraft:mob_projectile"]}"#.to_vec()],
        )];
        game.health_resources = game
            .health_resources
            .with_packs(&game.options.resources, &PackOverlay::new(&tags), true)
            .unwrap();
        test(game);
    });
}

#[test]
#[ignore = "daily"]
fn a_muted_player_hit_still_broadcasts_the_damage() {
    with_quiet_projectiles(|game| {
        let mut player = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
        let resources = &game.health_resources;
        let source = resources.damage.id("minecraft:mob_projectile").unwrap();
        let mut level = TestLevel::new(0);
        assert!(
            player
                .hurt(
                    &mut level.level(),
                    resources,
                    HealthRules::default(),
                    source,
                    2.0
                )
                .unwrap()
        );
        assert_eq!(player.health.health(), 18.0);
        assert!(player.events.iter().any(|e| matches!(e,
            MotionEvent::Health(HealthEvent::DamageBroadcast { source: id }) if *id == source
        )));
        assert!(
            !player
                .events
                .iter()
                .any(|e| matches!(e, MotionEvent::HurtSound(_)))
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_dragons_hurt_voice_distinguishes_types_that_share_a_combat_kind() {
    with_quiet_projectiles(|game| {
        bind_local_player(game, 20, 123);
        for (ty, audible) in [
            ("minecraft:mob_projectile", false),
            ("minecraft:thrown", true),
        ] {
            let mut dragon = Dragon::new(Vec3::new(10.0, 70.0, 0.0), 0.0, 0);
            dragon.id = 15;
            game.dragon.replace(dragon);
            game.audio.capture = Some(Vec::new());
            assert!(game.hurt_target(
                Target::Dragon(15),
                8.0,
                ty,
                Some(Target::Player),
                None,
                None
            ));
            assert_eq!(game.dragon.as_ref().unwrap().health, 197.0);
            let captured = game.audio.capture.take().unwrap();
            assert_eq!(
                captured
                    .iter()
                    .any(|s| s.event == "minecraft:entity.ender_dragon.hurt"),
                audible,
                "{ty}"
            );
        }
    });
}
