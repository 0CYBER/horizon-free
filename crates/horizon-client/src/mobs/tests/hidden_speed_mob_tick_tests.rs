use super::*;
fn full_tick_promotes(no_ai: bool) {
    // The test world runs the tick only when vanilla data is available.
    crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            world
                .chunks
                .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
            world.set(2, 199, 4, stone).unwrap();
        },
        |w, types| {
            let mut m = Mob::new(
                202,
                Arc::new(types.types["minecraft:pig"].clone()),
                Vec3::new(2.5, 200.0, 4.5),
                0.0,
            );
            m.no_ai = no_ai;
            m.no_gravity = true;
            assert!(m.add_effect_with("minecraft:speed", 200, 0, false, true));
            assert!(m.add_effect_with("minecraft:speed", 40, 1, false, true));
            assert_eq!(
                m.extra
                    .effects
                    .iter()
                    .map(|e| (e.id, e.duration, e.amplifier))
                    .collect::<Vec<_>>(),
                [("minecraft:speed", 40, 1)]
            );
            let mut test_level = crate::health::TestLevel::new(202);
            let mut events = Vec::new();
            for _ in 0..39 {
                assert!(m.tick(w, &mut test_level.level(), &mut events));
            }
            assert_eq!(
                m.extra
                    .effects
                    .iter()
                    .map(|e| (e.id, e.duration, e.amplifier))
                    .collect::<Vec<_>>(),
                [("minecraft:speed", 1, 1)]
            );
            assert!(m.tick(w, &mut test_level.level(), &mut events));
            assert_eq!(
                m.extra
                    .effects
                    .iter()
                    .map(|e| (e.id, e.duration, e.amplifier))
                    .collect::<Vec<_>>(),
                [("minecraft:speed", 160, 0)],
                "actual Mob tick must promote its counted-down fallback"
            );
            assert_eq!(m.age, 40);
            assert!(m.tick(w, &mut test_level.level(), &mut events));
            assert_eq!(
                m.extra
                    .effects
                    .iter()
                    .map(|e| (e.id, e.duration, e.amplifier))
                    .collect::<Vec<_>>(),
                [("minecraft:speed", 159, 0)]
            );
        },
    );
}
#[test]
#[ignore = "daily"]
fn noai_full_mob_tick_promotes_speed() {
    full_tick_promotes(true)
}
#[test]
#[ignore = "daily"]
fn ai_full_mob_tick_promotes_speed() {
    full_tick_promotes(false)
}
// Added causal controls; the three original old/fixed tests remain above.
#[test]
fn hidden_only_updates_copy_and_clear_readd_keep_active_authority() {
    let mut kind = (*sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    let mut m = Mob::new(202, Arc::new(kind), Vec3::ZERO, 0.0);
    m.add_effect("night_vision", 400, 0);
    assert!(m.add_effect_with("speed", 200, 0, true, false));
    assert!(m.add_effect_with("speed", 40, 1, false, true));
    assert_eq!(
        (
            m.extra.effect_chains[0].ambient,
            m.extra.effect_chains[0].visible
        ),
        (true, false)
    );
    assert!(!m.add_effect_with("speed", 300, 0, false, true));
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [
            ("minecraft:night_vision", 400, 0),
            ("minecraft:speed", 40, 1)
        ]
    );
    assert_eq!(m.extra.effect_chains[0].duration, 300);
    assert!(!m.add_effect_with("speed", 40, 1, false, true));
    let mut to = Mob::new(203, m.kind.clone(), Vec3::ZERO, 0.0);
    conversion::single(&m, &mut to, conversion::Params::KEEP_ALL);
    assert_eq!(to.extra.effects, m.extra.effects);
    assert_eq!(to.extra.effect_chains, m.extra.effect_chains);
    to.extra.effect_chains[0].duration = 222;
    assert_eq!(m.extra.effect_chains[0].duration, 300);
    m.apply_consume_effect(
        &mut crate::health::TestLevel::new(0).level(),
        &crate::items::ConsumeEffect::RemoveEffects(vec!["minecraft:speed".into()]),
    );
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [("minecraft:night_vision", 400, 0)]
    );
    assert!(m.extra.effect_chains.is_empty());
    m.add_effect("speed", 20, 0);
    assert!(m.extra.effect_chains.is_empty());
    m.add_effect("speed", 5, 1);
    assert_eq!(m.extra.effect_chains[0].duration, 20);
    m.apply_consume_effect(
        &mut crate::health::TestLevel::new(0).level(),
        &crate::items::ConsumeEffect::ClearAllEffects,
    );
    assert!(m.extra.effects.is_empty() && m.extra.effect_chains.is_empty());
    // The basic add has default incoming flags, while preserving its
    // existing active flag policy; a newly retained weaker node gets them.
    assert!(m.add_effect_with("speed", 200, 0, true, false));
    assert!(m.add_effect_with("speed", 40, 1, true, false));
    m.add_effect("speed", 300, 0);
    assert!(m.extra.ambient_effects.contains(&"minecraft:speed"));
    assert!(m.extra.hidden_effects.contains(&"minecraft:speed"));
    assert!(!m.extra.effect_chains[0].ambient);
    assert!(m.extra.effect_chains[0].visible);
}

#[test]
fn health_boost_death_effect_clear_clamps_health() {
    let mut kind = (*sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    let mut m = Mob::new(202, Arc::new(kind), Vec3::ZERO, 0.0);
    finalize::set_base(&mut m, finalize::Attr::MaxHealth, 10.0);
    m.add_effect("health_boost", 200, 1);
    assert_eq!(m.attrs.max_health, 18.0);
    m.health = 18.0;
    m.apply_consume_effect(
        &mut crate::health::TestLevel::new(0).level(),
        &crate::items::ConsumeEffect::ClearAllEffects,
    );
    assert_eq!(m.attrs.max_health, 10.0);
    assert_eq!(m.health, 10.0);
}

#[test]
fn consume_effect_removal_clamps_absorption_to_remaining_maximum() {
    use horizon_world::attributes::entity::Catalog;
    let bits = |v: f64| format!("{:016x}", v.to_bits());
    let catalog = Arc::new(
        Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [
                {"id":"minecraft:max_absorption", "default":bits(0.0), "min":bits(0.0), "max":bits(2048.0), "syncable":true}
            ],
            "entities": {"minecraft:pig":{"minecraft:max_absorption":bits(0.0)}}
        }))
        .unwrap(),
    );
    let key = catalog.id("minecraft:max_absorption").unwrap();

    let mut kind = (*sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    let kind = Arc::new(kind);

    // Case 1: Base 0 mob with Absorption I (granting 4.0 absorption hearts, max_absorption 4.0).
    // On ClearAllEffects, max_absorption becomes 0.0, amount drops to 0.0.
    let mut m0 = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
    m0.add_effect("absorption", 600, 0);
    assert_eq!(armor::max_absorption(&m0), 4.0);
    assert_eq!(m0.absorption, 4.0);
    m0.apply_consume_effect(
        &mut crate::health::TestLevel::new(0).level(),
        &crate::items::ConsumeEffect::ClearAllEffects,
    );
    assert_eq!(
        m0.absorption, 0.0,
        "base 0 mob loses absorption on ClearAllEffects"
    );

    // Case 2: Base 20 mob with Absorption I (granting 4.0 absorption hearts, max_absorption 24.0).
    // On ClearAllEffects, max_absorption becomes 20.0; amount 4.0 is <= 20.0, so it keeps 4.0.
    let mut m20 = Mob::new(2, kind.clone(), Vec3::ZERO, 0.0);
    let mut attrs = catalog.create("minecraft:pig").unwrap();
    attrs.edit(key, |value, observer| {
        value.set_base_value(20.0, observer).unwrap();
    });
    m20.extra.armor_attributes = Some(Box::new(attrs));
    m20.add_effect("absorption", 600, 0);
    assert_eq!(armor::max_absorption(&m20), 24.0);
    assert_eq!(m20.absorption, 4.0);
    m20.apply_consume_effect(
        &mut crate::health::TestLevel::new(0).level(),
        &crate::items::ConsumeEffect::ClearAllEffects,
    );
    assert_eq!(
        m20.absorption, 4.0,
        "base 20 mob keeps absorption on ClearAllEffects"
    );

    // Case 3: Base 20 mob with Absorption I and absorption raised to 24.0.
    // On RemoveEffects(["minecraft:absorption"]), remaining max_absorption is 20.0,
    // so amount 24.0 is clamped to 20.0.
    let mut m20_clamp = Mob::new(3, kind.clone(), Vec3::ZERO, 0.0);
    let mut attrs3 = catalog.create("minecraft:pig").unwrap();
    attrs3.edit(key, |value, observer| {
        value.set_base_value(20.0, observer).unwrap();
    });
    m20_clamp.extra.armor_attributes = Some(Box::new(attrs3));
    m20_clamp.add_effect("absorption", 600, 0);
    m20_clamp.absorption = 24.0;
    m20_clamp.apply_consume_effect(
        &mut crate::health::TestLevel::new(0).level(),
        &crate::items::ConsumeEffect::RemoveEffects(vec!["minecraft:absorption".into()]),
    );
    assert_eq!(
        m20_clamp.absorption, 20.0,
        "base 20 mob clamps absorption to 20.0 on RemoveEffects"
    );

    // Case 4: Base 0 mob with Absorption I (granting 4.0 absorption hearts, max_absorption 4.0).
    // On RemoveEffects(["minecraft:absorption"]), remaining max_absorption is 0.0,
    // so amount drops to 0.0.
    let mut m0_remove = Mob::new(4, kind.clone(), Vec3::ZERO, 0.0);
    m0_remove.add_effect("absorption", 600, 0);
    assert_eq!(m0_remove.absorption, 4.0);
    m0_remove.apply_consume_effect(
        &mut crate::health::TestLevel::new(0).level(),
        &crate::items::ConsumeEffect::RemoveEffects(vec!["minecraft:absorption".into()]),
    );
    assert_eq!(
        m0_remove.absorption, 0.0,
        "base 0 mob loses absorption on RemoveEffects"
    );

    // The shared command/expiry removal path must obey the same contract.
    for (base, amount, expected) in [(20.0, 8.0, 8.0), (20.0, 24.0, 20.0), (0.0, 4.0, 0.0)] {
        let mut m = Mob::new(5, kind.clone(), Vec3::ZERO, 0.0);
        let mut attrs = catalog.create("minecraft:pig").unwrap();
        attrs.edit(key, |value, observer| {
            value.set_base_value(base, observer).unwrap();
        });
        m.extra.armor_attributes = Some(Box::new(attrs));
        m.add_effect("absorption", 600, 1);
        m.absorption = amount;
        m.effects_dirty = false;
        assert!(!m.retain_effects(|_| true));
        assert_eq!(
            m.absorption, amount,
            "retained effect leaves absorption alone"
        );
        assert!(!m.effects_dirty);
        assert!(m.retain_effects(|e| e.id != "minecraft:absorption"));
        assert_eq!(m.absorption, expected, "base {base}, amount {amount}");
        assert!(m.effects_dirty);
        assert!(!m.has_effect("minecraft:absorption"));
    }
}
