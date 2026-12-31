use super::*;
use crate::enchant::effects::value_effect_bounds;
use horizon_core::random::{InvalidBound, LegacyRandom, RandomSource};
use serde_json::json;

#[test]
fn false_conditions_do_not_suppress_enchantment_tag_operations() {
    let root = std::env::temp_dir().join(format!(
        "horizon-enchantment-tag-conditions-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(root.join("data/minecraft/tags/enchantment")).unwrap();
    let registry = root.join("data/minecraft/enchantment");
    std::fs::create_dir_all(&registry).unwrap();
    for name in ["sharpness", "smite"] {
        std::fs::write(registry.join(format!("{name}.json")), "{}").unwrap();
    }
    std::fs::write(root.join("items.json"), "{}").unwrap();
    std::fs::write(
        root.join("data/minecraft/tags/enchantment/conditional.json"),
        json!({"neoforge:conditions":[{"type":"neoforge:false"}],"values":["minecraft:sharpness"]})
            .to_string(),
    )
    .unwrap();
    let files = vec![("tags/minecraft:enchantment/conditional".into(), vec![json!({"neoforge:conditions":[{"type":"neoforge:false"}],"values":["minecraft:smite"],"remove":["minecraft:sharpness"]}).to_string().into_bytes()])];
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let base = Enchantments::load(&root, &defaults).unwrap();
    assert_eq!(
        base.tag("minecraft:conditional")
            .iter()
            .map(|id| id.as_ref())
            .collect::<Vec<_>>(),
        ["minecraft:sharpness"]
    );
    let loaded = Enchantments::load_with(
        &root,
        &horizon_world::loot::PackOverlay::new(&files),
        &defaults,
    )
    .unwrap();
    assert_eq!(
        loaded
            .tag("minecraft:conditional")
            .iter()
            .map(|id| id.as_ref())
            .collect::<Vec<_>>(),
        ["minecraft:smite"]
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// Fire Aspect as the data pack has it: 4 seconds per level.
fn registry() -> Enchantments {
    let fire_aspect = Enchantment {
        native_post_attack: HashMap::new(),
        id: Arc::from("minecraft:fire_aspect"),
        description: "fire_aspect".into(),
        description_key: String::new(),
        description_text: Text::literal("fire_aspect"),
        max_level: 2,
        min_level: 1,
        weight: 2,
        anvil_cost: 4,
        min_cost: Cost::parse(&json!({"base":10,"per_level_above_first":20})),
        max_cost: Cost::parse(&json!({"base":60,"per_level_above_first":20})),
        supported: vec![],
        primary: None,
        exclusive: HashSet::new(),
        slots: vec![],
        effects: json!({"minecraft:post_attack":[{"effect":{"type":"minecraft:ignite","duration":{"type":"minecraft:linear","base":4.0,"per_level_above_first":4.0}},"enchanted":"attacker","affected":"victim"}]}),
    };
    let index = [(fire_aspect.id.clone(), 0)].into_iter().collect();
    Enchantments {
        list: vec![fire_aspect],
        index,
        ..Default::default()
    }
}

/// `ScaleExponentially`: the value times base to the power exponent, each by level.
#[test]
fn an_exponential_effect_scales_by_a_power() {
    let effect = json!({"type": "minecraft:exponential", "base": 0.5, "exponent":
        {"type": "minecraft:linear", "base": 1.0, "per_level_above_first": 1.0}});
    let mut random = LegacyRandom::new(0);
    assert_eq!(apply_value_effect(&effect, 1, &mut random, 12.0), 6.0);
    assert_eq!(apply_value_effect(&effect, 3, &mut random, 12.0), 1.5);
    assert_eq!(value_effect_bounds(&effect, 2, (4.0, 8.0)), (1.0, 2.0));
}

/// `EnchantmentHelper.enchantItemFromProvider`: a `single` provider
/// upgrades its enchantment clamped to the definition's level range
/// without drawing random, and vanilla's code-registered providers
/// read their shipped levels.
#[test]
fn providers_enchant_and_clamp_like_vanilla() {
    use horizon_world::worldgen::value_provider::IntProvider;
    let definition = |id: &str, min_level, max_level| Enchantment {
        id: Arc::from(id),
        description: id.into(),
        description_key: String::new(),
        description_text: Text::literal(id),
        max_level,
        min_level,
        weight: 1,
        anvil_cost: 1,
        min_cost: Cost::parse(&json!({"base":1,"per_level_above_first":0})),
        max_cost: Cost::parse(&json!({"base":50,"per_level_above_first":0})),
        supported: vec![],
        primary: None,
        exclusive: HashSet::new(),
        slots: vec![],
        effects: json!({}),
        native_post_attack: HashMap::new(),
    };
    let mut registry_hold = Enchantments {
        list: vec![
            definition("minecraft:piercing", 1, 4),
            definition("minecraft:sharpness", 2, 5),
        ],
        ..Default::default()
    };
    registry_hold.index = registry_hold
        .list
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.clone(), i))
        .collect();
    let items = Items::for_tests(Default::default());
    let crossbow = ItemStack::new("minecraft:crossbow", 1);
    let mut random = LegacyRandom::new(42);
    let picked = registry_hold.enchant_from_provider(
        &items,
        "minecraft:pillager_spawn_crossbow",
        &mut random,
        &crossbow,
        1.0,
    );
    assert_eq!(picked, vec![(Arc::from("minecraft:piercing"), 1)]);
    assert_eq!(
        format!("{random:?}"),
        format!("{:?}", LegacyRandom::new(42)),
        "a constant level draws nothing"
    );

    // A data pack's `single` at level 9 over a max-5 definition, and at
    // level 1 under a min-2 definition, both clamp to the range.
    registry_hold.providers.insert(
        "test:over".into(),
        EnchantmentProvider::Single {
            enchantment: Arc::from("minecraft:sharpness"),
            level: IntProvider::Constant(9),
        },
    );
    registry_hold.providers.insert(
        "test:under".into(),
        EnchantmentProvider::Single {
            enchantment: Arc::from("minecraft:sharpness"),
            level: IntProvider::Constant(1),
        },
    );
    let axe = ItemStack::new("minecraft:iron_axe", 1);
    assert_eq!(
        registry_hold.enchant_from_provider(&items, "test:over", &mut random, &axe, 1.0),
        vec![(Arc::from("minecraft:sharpness"), 5)]
    );
    assert_eq!(
        registry_hold.enchant_from_provider(&items, "test:under", &mut random, &axe, 1.0),
        vec![(Arc::from("minecraft:sharpness"), 2)]
    );
    // A negative sample takes the minimum too (`Mth.clamp` on the signed
    // value), never the maximum through an unsigned wrap.
    registry_hold.providers.insert(
        "test:negative".into(),
        EnchantmentProvider::Single {
            enchantment: Arc::from("minecraft:sharpness"),
            level: IntProvider::Constant(-3),
        },
    );
    assert_eq!(
        registry_hold.enchant_from_provider(&items, "test:negative", &mut random, &axe, 1.0),
        vec![(Arc::from("minecraft:sharpness"), 2)]
    );
    assert!(
        registry_hold
            .enchant_from_provider(&items, "test:missing", &mut random, &axe, 1.0)
            .is_empty()
    );
}

#[test]
fn weight_totals_enchantments() {
    for weights in [
        [0, 0, 0],
        [1, 2, 3],
        [7, 0, 11],
        [i32::MAX as u32; 3],
        [u32::MAX; 3],
    ] {
        let mut reg = registry();
        let template = reg.list[0].clone();
        reg.list.clear();
        reg.index.clear();
        let mut list = vec![];
        for (i, weight) in weights.into_iter().enumerate() {
            let mut e = template.clone();
            e.id = Arc::from(format!("test:{i}"));
            e.weight = weight;
            list.push((e.id.clone(), 1));
            reg.index.insert(e.id.clone(), i);
            reg.list.push(e);
        }
        let total: i64 = weights.iter().map(|&w| i64::from(w)).sum();
        for seed in 0..64 {
            // `WeightedRandom`: a long total over i32::MAX (or a
            // negative one) throws before drawing -- zero draws.
            let mut expected = LegacyRandom::new(seed);
            let pick = if total < 0 || total > i64::from(i32::MAX) {
                Err(InvalidBound)
            } else if total == 0 {
                Ok(None)
            } else {
                let mut at = i64::from(expected.next_int_bound(total as i32).unwrap());
                Ok(weights
                    .iter()
                    .position(|&w| {
                        at -= i64::from(w);
                        at < 0
                    })
                    .map(|i| list[i].clone()))
            };
            let mut random = LegacyRandom::new(seed);
            assert_eq!(
                reg.weighted(&mut random, &list),
                pick,
                "{weights:?} seed {seed}"
            );
            assert_eq!(
                random.next_long(),
                expected.next_long(),
                "{weights:?} seed {seed}"
            );
        }
        assert_eq!(reg.weighted(&mut LegacyRandom::new(0), &[]), Ok(None));
    }
}

#[test]
fn fire_aspect_ignites_for_four_seconds_a_level() {
    let reg = registry();
    let mut random = LegacyRandom::new(0);
    let ctx = EffectContext {
        this: Some("minecraft:player"),
        ..Default::default()
    };
    let mut fire = |level| {
        let held = [(Arc::from("minecraft:fire_aspect"), level)];
        reg.ignite_seconds(&held, &ctx, &mut random)
    };
    assert_eq!(fire(1) * 20.0, 80.0);
    assert_eq!(fire(2) * 20.0, 160.0);
    assert_eq!(reg.ignite_seconds(&[], &ctx, &mut random), 0.0);
}
