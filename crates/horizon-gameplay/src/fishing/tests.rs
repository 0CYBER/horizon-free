use super::{
    EntityCollision, FISHING_TABLE, Hook, HookMedium, State, cast_direction, entity_hit_margin,
    first_entity_hit, pull_item, rebound, rod_hand_offset,
};
use horizon_client::{entities::ItemEntity, items::ItemStack};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::random::{EntityRandom, LegacyRandom, LevelRandom};

#[test]
fn rod_hand_offsets_scale_with_the_player() {
    let one = rod_hand_offset(1.0, 0.0, false, 1.0);
    assert!((one.x + 0.35).abs() < 1e-12, "{one}");
    assert!((one.y + 0.45).abs() < 1e-12, "{one}");
    assert!((one.z - 0.8).abs() < 1e-12, "{one}");
    let two = rod_hand_offset(1.0, 0.0, false, 2.0);
    assert!((two.x + 0.7).abs() < 1e-12, "{two}");
    assert!((two.y + 0.9).abs() < 1e-12, "{two}");
    assert!((two.z - 1.6).abs() < 1e-12, "{two}");
    let crouched = rod_hand_offset(-1.0, 0.0, true, 2.0);
    assert!((crouched.x - 0.7).abs() < 1e-12, "{crouched}");
    assert!((crouched.y - (-0.1875 - 0.9)).abs() < 1e-12, "{crouched}");
    assert!((crouched.z - 1.6).abs() < 1e-12, "{crouched}");
    let tenth = rod_hand_offset(1.0, 0.0, false, 0.1f32);
    let s = f64::from(0.1f32);
    assert!((tenth.x + 0.35 * s).abs() < 1e-12, "{tenth}");
    assert!((tenth.y + 0.45 * s).abs() < 1e-12, "{tenth}");
    assert!((tenth.z - 0.8 * s).abs() < 1e-12, "{tenth}");
}

#[test]
fn fishing_cast_reads_bonuses_from_a_custom_rod_enchantment() {
    use horizon_items::enchant::Enchantments;
    use serde_json::json;

    let definition = json!({"effects": {
        "minecraft:fishing_time_reduction": [
            {"effect": {"type": "minecraft:add", "value": 2.625}}
        ],
        "minecraft:fishing_luck_bonus": [
            {"effect": {"type": "minecraft:set", "value": 4.75}}
        ]
    }});
    let id = "test:angler";
    let enchantments = Enchantments::default()
        .with_entries([(id, &definition)])
        .unwrap()
        .unwrap();
    let mut rod = ItemStack::new("minecraft:fishing_rod", 1);
    rod.data_mut().enchantments.push((id.into(), 1));
    let mut level = LevelRandom::for_level(LegacyRandom::new(42));
    let mut entity = EntityRandom::own(LegacyRandom::new(17));

    let hook = Hook::cast(
        1,
        Vec3::ZERO,
        &Default::default(),
        (0.0, 0.0),
        &enchantments,
        &rod,
        &mut level,
        &mut entity,
    );
    assert_eq!((hook.lure, hook.luck), (52, 4));
}

#[test]
fn a_breeze_deflects_the_hook_without_attaching_it() {
    let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
    hook.velocity = Vec3::new(2.0, -0.4, 1.0);
    assert_eq!(
        hook.hit_entity(10, true),
        EntityCollision::Deflected { first: true }
    );
    assert_eq!(hook.state, State::Flying);
    assert!(hook.needs_sync);
    assert_eq!(hook.velocity, Vec3::new(-1.0, 0.2, -0.5));
    assert_eq!(
        hook.hit_entity(10, true),
        EntityCollision::Deflected { first: false }
    );
    assert_eq!(hook.velocity, Vec3::new(-1.0, 0.2, -0.5));
    assert_eq!(
        hook.hit_entity(11, true),
        EntityCollision::Deflected { first: true }
    );
    assert_eq!(hook.velocity, Vec3::new(0.5, -0.1, 0.25));
}

#[test]
fn ordinary_targets_still_hook_and_a_deflection_is_tracked_immediately() {
    let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
    hook.velocity = Vec3::new(2.0, 0.0, 0.0);
    hook.hit_entity(10, true);
    let mut states = horizon_client::lan::entity::States::default();
    hook.track(99, &mut states);
    let state = &states.as_slice()[0];
    assert!(state.needs_sync);
    assert_eq!(state.velocity, [-1.0, -0.0, -0.0]);
    assert!(!state.meta.iter().any(|entry| entry.0 == 8));
    assert_eq!(hook.hit_entity(20, false), EntityCollision::Hooked);
    assert_eq!(hook.state, State::Hooked(20));
    assert_eq!(hook.velocity, Vec3::ZERO);
}

#[test]
fn casting_straight_down_aims_down_and_straight_up_aims_up() {
    assert_eq!(cast_direction(0.0, 90.0).2, -5.0);
    assert_eq!(cast_direction(123.0, 89.9).2, -5.0);
    assert_eq!(cast_direction(0.0, -90.0).2, 5.0);
    assert_eq!(cast_direction(0.0, 0.0).2, 0.0);
}

#[test]
fn cast_direction_uses_the_vanilla_sine_table() {
    let a = f64::from(-45.0_f32 * std::f32::consts::PI / 180.0);
    let table = |i: i64| ((i & 65535) as f64 / 10430.378350470453).sin() as f32;
    let (s, c) = (
        table((a * 10430.378350470453) as i64),
        -table((a * 10430.378350470453 + 16384.0) as i64),
    );
    let (_, _, y) = cast_direction(0.0, 45.0);
    assert!((y - (-(s / c))).abs() < 1e-3, "{y}");
}

#[test]
fn a_block_hit_rebounds_by_the_squared_distance() {
    let v = Vec3::new(0.0, 0.0, -2.0);
    let hit = Vec3::new(0.0, 0.0, -0.5);
    assert_eq!(rebound(v, hit, Vec3::ZERO), Vec3::new(0.0, 0.0, -0.25));
}

#[test]
fn reeling_an_item_requests_an_immediate_motion_update() {
    let mut item = ItemEntity {
        random: EntityRandom::own(LegacyRandom::new(0)),
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        no_gravity: false,
        health: 5,
        destroyed: false,
        fire_ticks: 0,
        id: 1,
        stack: ItemStack::new("minecraft:stone", 1),
        thrower: None,
        target: None,
        position: Vec3::ZERO,
        previous: Vec3::ZERO,
        velocity: Vec3::new(0.2, 0.0, -0.1),
        on_ground: true,
        support: Default::default(),
        vertical_collision: false,
        horizontal_collision: false,
        age: 0,
        pickup_delay: 0,
        bob_offset: 0.0,
        ticks: 0,
        needs_sync: false,
        stuck: Vec3::ZERO,
        was_touching_water: false,
        size_answer: None,
        last_move: None,
    };

    pull_item(&mut item, Vec3::new(0.5, 0.1, -0.2));

    assert!((item.velocity.x - 0.7).abs() < 1.0e-12);
    assert!((item.velocity.y - 0.1).abs() < 1.0e-12);
    assert!((item.velocity.z + 0.3).abs() < 1.0e-12);
    assert!(item.needs_sync);
}

#[test]
fn a_flying_hook_hits_a_small_target_between_ticks() {
    let target = Aabb::new(Vec3::new(0.45, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));

    assert!(super::segment_entry(Vec3::ZERO, Vec3::new(0.8, 0.0, 0.0), target).is_some());
    assert!(super::segment_entry(Vec3::ZERO, Vec3::new(0.4, 0.0, 0.0), target).is_none());
}

#[test]
fn a_flying_hook_uses_vanillas_growing_entity_hit_margin() {
    let start = Vec3::ZERO;
    let end = Vec3::new(1.0, 0.0, 0.0);
    let target = Aabb::new(Vec3::new(0.5, 0.31, -0.1), Vec3::new(0.7, 0.5, 0.1));

    assert_eq!(entity_hit_margin(2), 0.0);
    assert_eq!(entity_hit_margin(8), 0.3);
    assert_eq!(
        first_entity_hit(start, end, entity_hit_margin(8), [(1, target)]).map(|(id, _)| id),
        None
    );
    let within_margin = Aabb::new(Vec3::new(0.5, 0.29, -0.1), Vec3::new(0.7, 0.5, 0.1));
    assert_eq!(
        first_entity_hit(start, end, entity_hit_margin(8), [(1, within_margin)]).map(|(id, _)| id),
        Some(1)
    );
}

#[test]
fn a_flying_hook_does_not_hit_a_target_it_starts_inside() {
    let target = Aabb::new(Vec3::new(-0.1, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));

    assert_eq!(
        first_entity_hit(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 0.0, [(1, target)])
            .map(|(id, _)| id),
        None
    );
}

#[test]
fn a_flying_hook_uses_the_first_target_along_its_path() {
    let start = Vec3::ZERO;
    let end = Vec3::new(1.0, 0.0, 0.0);
    let near = Aabb::new(Vec3::new(0.45, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));
    let far = Aabb::new(Vec3::new(0.8, -0.1, -0.1), Vec3::new(0.95, 0.15, 0.1));

    assert_eq!(
        first_entity_hit(start, end, 0.0, [(2, far), (1, near)]).map(|(id, _)| id),
        Some(1)
    );
}

#[test]
fn bite_triggers_initial_downward_plunge_impulse() {
    for _ in 0..100 {
        let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
        assert_eq!(hook.velocity.y, 0.0);
        hook.trigger_bite(0);
        assert!(
            hook.velocity.y < 0.0,
            "vertical velocity should be negative on bite, got {}",
            hook.velocity.y
        );
        assert!(
            hook.velocity.y <= -0.24 && hook.velocity.y >= -0.40,
            "vertical velocity {} not between -0.24 and -0.40",
            hook.velocity.y
        );
        assert!(
            hook.nibble >= 20 && hook.nibble <= 40,
            "nibble {} not in 20..=40",
            hook.nibble
        );
    }
}

#[test]
fn reeling_pulls_a_hooked_minecart_a_tenth_of_the_way() {
    let pulled = super::pull_hooked(
        Vec3::new(0.5, 0.0, 0.0),
        Vec3::ZERO,
        Vec3::new(10.0, 2.0, 0.0),
    );
    assert_eq!(pulled, Vec3::new(1.5, 0.2, 0.0));
}

#[test]
fn removing_one_of_two_remote_hooks_clears_owner_fishing() {
    let mut hooks = Vec::new();
    super::push_remote_hook(&mut hooks, 10, 7, Vec3::ZERO, Vec3::ZERO, [0; 4]);
    super::push_remote_hook(&mut hooks, 11, 7, Vec3::ZERO, Vec3::ZERO, [0; 4]);
    super::push_remote_hook(&mut hooks, 20, 12, Vec3::ZERO, Vec3::ZERO, [0; 4]);
    assert!(!hooks[0].owner_fishing);
    assert!(hooks[1].owner_fishing);
    assert!(hooks[2].owner_fishing);
    super::remove_remote_hook_from(&mut hooks, 10);
    assert_eq!(hooks.len(), 2);
    assert!(!hooks.iter().any(|h| h.owner == 7 && h.owner_fishing));
    assert!(hooks.iter().any(|h| h.owner == 12 && h.owner_fishing));
}

#[test]
fn catch_rolls_present_medium_table_and_falls_back_after_reload_removes_it() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-gameplay-fishing-catch-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let vanilla_table = dir.join("data/minecraft/loot_table/gameplay/fishing.json");
    std::fs::create_dir_all(vanilla_table.parent().unwrap()).unwrap();
    std::fs::write(
        &vanilla_table,
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:cod"}]}]}"#,
    )
    .unwrap();
    std::fs::write(dir.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&dir).unwrap();
    let custom_files = [(
        "loot_table/test:custom_fishing".to_owned(),
        vec![
            br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#
                .to_vec(),
        ],
    )];
    let medium = Some(HookMedium {
        loot_table: Some("test:custom_fishing".into()),
        lure_ticks: None,
    });

    let roll_with = |loot: &horizon_world::loot::LootData| {
        let table = super::catch_loot_table(loot, medium.as_ref());
        let mut sequences = horizon_client::random_sequences::RandomSequences::default();
        let mut level_random = LevelRandom::for_level(LegacyRandom::new(12345));
        super::fishing_loot(
            loot,
            table,
            &mut sequences,
            &mut level_random,
            12345,
            0.0,
            None,
            true,
        )
        .into_iter()
        .map(|stack| (stack.item, stack.count))
        .collect::<Vec<_>>()
    };

    let with_custom = horizon_world::loot::LootData::load(
        &dir,
        &horizon_world::loot::PackOverlay::new(&custom_files),
        &defaults,
    )
    .unwrap();
    assert!(with_custom.has_table("test:custom_fishing"));
    assert_eq!(
        roll_with(&with_custom),
        vec![("minecraft:emerald".into(), 1)]
    );

    let reloaded = horizon_world::loot::LootData::load(
        &dir,
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .unwrap();
    assert!(!reloaded.has_table("test:custom_fishing"));
    assert_eq!(roll_with(&reloaded), vec![("minecraft:cod".into(), 1)]);
    assert_eq!(FISHING_TABLE, "minecraft:gameplay/fishing");
    let _ = std::fs::remove_dir_all(&dir);
}
