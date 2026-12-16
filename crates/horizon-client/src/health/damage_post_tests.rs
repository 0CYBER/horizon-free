use super::{
    Attack, DamageContainer, DamageHooks, DamageLevel, Environment, HealthRules, Hurting, State,
    TestLevel, Victim,
};
use horizon_world::damage_source::Catalog;
use horizon_world::living_hurt::HurtWorld;
use std::sync::Mutex;

#[test]
fn player_damage_post_preserves_source_position_and_direct_entity() {
    static CAPTURED: Mutex<Vec<(String, i32, i32, Option<[f64; 3]>)>> = Mutex::new(Vec::new());
    fn post_hook(_: DamageLevel<'_>, hurting: Hurting<'_>, _: &DamageContainer) {
        if let Hurting::Player(77, source) = hurting {
            CAPTURED.lock().unwrap().push((
                source.damage_type.to_owned(),
                source.causing,
                source.direct,
                source.position,
            ));
        }
    }

    let types = serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "types": [
            {
                "id": "minecraft:mob_attack",
                "message_id": "mob",
                "exhaustion": "3dcccccd",
                "scaling": "when_caused_by_living_non_player",
                "effects": "hurt",
                "death_message_type": "default"
            },
            {
                "id": "minecraft:arrow",
                "message_id": "arrow",
                "exhaustion": "3dcccccd",
                "scaling": "when_caused_by_living_non_player",
                "effects": "hurt",
                "death_message_type": "default"
            }
        ]
    });
    let tags = serde_json::json!({});
    let catalog = Catalog::from_json(&types, &tags).unwrap();
    let hooks = DamageHooks {
        post: Some(post_hook),
        ..DamageHooks::NONE
    };
    let mut test_level = TestLevel::with_hooks(0, hooks);
    let container = DamageContainer::new(4.0);
    let mut state = State {
        no_action_time: 0,
        cooldown: 0,
        last_hurt: 0.0,
        hurt_duration: 0,
        hurt_time: 0,
        last_source: None,
        last_stamp: 0,
    };
    let mut events = Vec::new();
    let mut dead = false;
    let mut sync_velocity = false;
    let mut random =
        horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0));
    let status = crate::effects::StatusFlags::default();
    let victim = Victim {
        position: [0.0; 3],
        view: [0.0, 0.0, 1.0],
    };

    // Melee hit: direct entity is the attacker (42) and source position is preserved.
    let melee_pos = [1.5, 64.0, -2.5];
    let melee_attack = Attack {
        attacker: 42,
        position: Some(melee_pos),
        ..Default::default()
    };
    let melee_id = catalog.id("minecraft:mob_attack").unwrap();
    let melee_source = catalog.source(melee_id, None, None, None).unwrap();
    {
        let scoped = test_level.level().attacked_by(&melee_attack);
        let mut env = Environment {
            level: scoped,
            invulnerability_checked: None,
            can_harm_player: true,
            entity: 77,
            victim,
            causing: 42,
            invulnerable: false,
            permanently_invulnerable: false,
            invulnerable_time: false,
            creative_source: false,
            client_loaded: true,
            rules: HealthRules::default(),
            source: melee_source,
            weapon: None,
            random: &mut random,
            living_cause: true,
            events: &mut events,
            dead: &mut dead,
            sync_velocity: &mut sync_velocity,
            game_time: 10,
            status: std::borrow::Cow::Borrowed(&status),
            helmet: false,
            blocking: None,
            blocked: 0.0,
            shield_damage: 0,
            blocking_item_used: false,
            fully_blocked: false,
            block_sound: false,
            knocked: false,
            totem: false,
            totem_off_hand: false,
            totem_fired: false,
            totem_item: None,
            canceled: false,
            dealt: 0.0,
            shoulders_to_remove: false,
        };
        HurtWorld::damage_post(&mut env, &mut state, &container).unwrap();
    }

    // Projectile hit: direct entity is the arrow (99) and source position is preserved.
    let arrow_pos = [3.0, 65.0, 4.0];
    let arrow_attack = Attack {
        attacker: 42,
        projectile: Some(99),
        position: Some(arrow_pos),
        ..Default::default()
    };
    let arrow_id = catalog.id("minecraft:arrow").unwrap();
    let arrow_source = catalog.source(arrow_id, None, None, None).unwrap();
    {
        let scoped = test_level.level().attacked_by(&arrow_attack);
        let mut env = Environment {
            level: scoped,
            invulnerability_checked: None,
            can_harm_player: true,
            entity: 77,
            victim,
            causing: 42,
            invulnerable: false,
            permanently_invulnerable: false,
            invulnerable_time: false,
            creative_source: false,
            client_loaded: true,
            rules: HealthRules::default(),
            source: arrow_source,
            weapon: None,
            random: &mut random,
            living_cause: true,
            events: &mut events,
            dead: &mut dead,
            sync_velocity: &mut sync_velocity,
            game_time: 10,
            status: std::borrow::Cow::Borrowed(&status),
            helmet: false,
            blocking: None,
            blocked: 0.0,
            shield_damage: 0,
            blocking_item_used: false,
            fully_blocked: false,
            block_sound: false,
            knocked: false,
            totem: false,
            totem_off_hand: false,
            totem_fired: false,
            totem_item: None,
            canceled: false,
            dealt: 0.0,
            shoulders_to_remove: false,
        };
        HurtWorld::damage_post(&mut env, &mut state, &container).unwrap();
    }

    let captured = std::mem::take(&mut *CAPTURED.lock().unwrap());
    assert_eq!(
        captured,
        vec![
            ("minecraft:mob_attack".to_owned(), 42, 42, Some(melee_pos)),
            ("minecraft:arrow".to_owned(), 42, 99, Some(arrow_pos)),
        ]
    );
}
