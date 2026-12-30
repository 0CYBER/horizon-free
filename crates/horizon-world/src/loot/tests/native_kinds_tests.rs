use super::*;
use horizon_core::nbt::Tag;

#[test]
fn weight_totals_pool_and_enchantments() {
    for weights in [
        [0, 0, 0],
        [1, 2, 3],
        [7, 0, 11],
        // Exactly i32::MAX, with weights representable by loot's f32 calculation.
        [1_073_741_760, 1_073_741_760, 127],
        // Pool: effective weights saturate at i32::MAX and the MutableInt
        // total wraps to 2_147_483_645 (still positive: one bound draw,
        // always the first entry). Enchantments: `WeightedRandom`
        // rejects a long total over i32::MAX before drawing.
        [i32::MAX; 3],
    ] {
        let entries: Vec<_> = weights.iter().enumerate().map(|(i,w)| serde_json::json!({"type":"minecraft:item", "name":format!("minecraft:item{i}"), "weight":w})).collect();
        let mut data = table(
            "weight_totals",
            &serde_json::json!({"pools":[{"rolls":1,"entries":entries}]}).to_string(),
        );
        data.enchantments = weights
            .iter()
            .enumerate()
            .map(|(i, &weight)| Enchantment {
                name: format!("test:{i}"),
                supported: Value::Null,
                primary: None,
                exclusive: Value::Null,
                max_level: 1,
                weight,
                min_cost: (0, 0),
                max_cost: (100, 0),
                slots: vec![],
                effects: Value::Null,
            })
            .collect();
        // Pool oracle (`LootPool.addRandomItem` at luck 0, quality 0):
        // keep effective-positive entries, wrap the total in an i32,
        // no draw for a zero total or a single survivor, else one
        // `nextInt(total)` and subtract in order. (A negative wrapped
        // total is the throwing case, pinned separately below.)
        let valid: Vec<(usize, i32)> = weights
            .iter()
            .enumerate()
            .map(|(i, &w)| (i, (w as f32).floor().max(0.0) as i32))
            .filter(|&(_, w)| w > 0)
            .collect();
        let wrapped_total = valid
            .iter()
            .fold(0i32, |total, &(_, w)| total.wrapping_add(w));
        // Enchantment oracle (`WeightedRandom.getRandomItem`): a long
        // total over i32::MAX throws before drawing; zero is empty.
        let total: i64 = weights.iter().map(|&w| i64::from(w)).sum();
        for seed in 0..64 {
            let mut expected = LegacyRandom::new(seed);
            let ench_expected = if total < 0 || total > i64::from(i32::MAX) {
                Err(InvalidBound)
            } else if total == 0 {
                Ok(None)
            } else {
                let mut at = i64::from(expected.next_int_bound(total as i32).unwrap());
                Ok(weights.iter().position(|&w| {
                    at -= i64::from(w);
                    at < 0
                }))
            };
            let mut random = LegacyRandom::new(seed);
            assert_eq!(
                weighted_enchantment(&data, &mut random, &[(0, 1), (1, 1), (2, 1)])
                    .map(|pick| pick.map(|e| e.0)),
                ench_expected,
                "enchantments {weights:?} seed {seed}"
            );
            assert_eq!(
                random.next_long(),
                expected.next_long(),
                "enchantments {weights:?} seed {seed}"
            );
            let mut expected = LegacyRandom::new(seed);
            let pool_expected = if wrapped_total == 0 || valid.is_empty() {
                None
            } else if valid.len() == 1 {
                Some(valid[0].0)
            } else {
                let mut at = expected.next_int_bound(wrapped_total).unwrap();
                valid
                    .iter()
                    .find(|&&(_, w)| {
                        at -= w;
                        at < 0
                    })
                    .map(|&(i, _)| i)
            };
            let mut random = LegacyRandom::new(seed);
            let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
            assert_eq!(
                drops.first().map(|s| s.item.clone()),
                pool_expected.map(|i| format!("minecraft:item{i}")),
                "pool {weights:?} seed {seed}"
            );
            assert_eq!(
                random.next_long(),
                expected.next_long(),
                "pool {weights:?} seed {seed}"
            );
        }
        assert_eq!(
            weighted_enchantment(&data, &mut LegacyRandom::new(1), &[]),
            Ok(None)
        );
    }
}

/// `LootPool.addRandomItems`: `rolls.getInt` draws before
/// `bonusRolls.getFloat`. Seed 1 (re-derived from the `LegacyRandom`
/// stream): rolls-first draws bound(3)=0 then float~0.100, totalling
/// 1 + floor(0.201 * 1) = 1 roll; bonus-first would total 3.
#[test]
fn pool_draws_rolls_before_bonus_rolls() {
    let data = table(
        "rolls_before_bonus",
        r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":3},"bonus_rolls":{"type":"minecraft:uniform","min":0.0,"max":2.0},"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
    );
    let mut saw_order_difference = false;
    for seed in 0..20_i64 {
        let mut expected = LegacyRandom::new(seed);
        let rolls = 1 + expected.next_int_bound(3).unwrap();
        let bonus = expected.next_float() * 2.0;
        let want = rolls + (bonus * 1.0).floor() as i32;
        let mut reversed = LegacyRandom::new(seed);
        let rev_bonus = reversed.next_float() * 2.0;
        let rev_rolls = 1 + reversed.next_int_bound(3).unwrap();
        if want != rev_rolls + (rev_bonus * 1.0).floor() as i32 {
            saw_order_difference = true;
        }
        let mut random = LegacyRandom::new(seed);
        let drops = data.roll("minecraft:test", &mut random, 1.0, None, None);
        assert_eq!(drops.len(), want.max(0) as usize, "seed {seed}");
        assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
    }
    assert!(saw_order_difference, "seeds must distinguish the orders");
    let mut random = LegacyRandom::new(1);
    assert_eq!(
        data.roll("minecraft:test", &mut random, 1.0, None, None)
            .len(),
        1
    );
}

/// The pool consumer keeps entries by effective weight
/// (`floor(weight + quality * luck)` clamped at 0), not raw weight:
/// a lucked-to-zero entry must not defeat the single-survivor
/// no-draw shortcut, and a raw-zero entry lucked positive must drop.
#[test]
fn pool_filters_by_effective_weight() {
    // (weight, quality) entries; names a, b, c.
    let names = ["minecraft:a", "minecraft:b", "minecraft:c"];
    // Distinct roots per table: `shared_tables` keys its cache on the
    // root's file sizes and mtimes, which same-length rewrites share.
    let mk = |label: &str, entries: &[(i32, i32)], rolls: i32| {
        let entries: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(i, &(weight, quality))| {
                serde_json::json!({"type": "minecraft:item", "name": names[i], "weight": weight, "quality": quality})
            })
            .collect();
        table(
            label,
            &serde_json::json!({"pools": [{"rolls": rolls, "entries": entries}]}).to_string(),
        )
    };
    let items = |drops: &[LootStack]| drops.iter().map(|s| s.item.clone()).collect::<Vec<_>>();
    // A(1,-1) is lucked to 0 at luck 1: B is the sole survivor, so
    // every roll is B with no weight draw at all.
    let data = mk("effective_weight_survivor", &[(1, -1), (1, 0)], 3);
    for seed in 0..8 {
        let mut random = LegacyRandom::new(seed);
        let drops = data.roll("minecraft:test", &mut random, 1.0, None, None);
        assert_eq!(items(&drops), ["minecraft:b", "minecraft:b", "minecraft:b"]);
        assert_eq!(
            random.next_long(),
            LegacyRandom::new(seed).next_long(),
            "seed {seed}: the sole survivor draws nothing"
        );
    }
    // Sole A(0,2) at luck 1 has effective weight 2: it drops, no draw.
    let data = mk("effective_weight_sole_positive", &[(0, 2)], 1);
    let mut random = LegacyRandom::new(5);
    assert_eq!(
        items(&data.roll("minecraft:test", &mut random, 1.0, None, None)),
        ["minecraft:a"]
    );
    assert_eq!(random.next_long(), LegacyRandom::new(5).next_long());
    // Sole A(0,0) has effective weight 0: nothing drops, no draw.
    let data = mk("effective_weight_sole_zero", &[(0, 0)], 1);
    let mut random = LegacyRandom::new(5);
    assert!(
        data.roll("minecraft:test", &mut random, 1.0, None, None)
            .is_empty()
    );
    assert_eq!(random.next_long(), LegacyRandom::new(5).next_long());
    // A(0,2)=2 against B(1,0)=1 at luck 1: one bound(3) draw per roll,
    // A below 2, B otherwise.
    let data = mk("effective_weight_pick", &[(0, 2), (1, 0)], 1);
    for seed in 0..32 {
        let mut expected = LegacyRandom::new(seed);
        let want = if expected.next_int_bound(3).unwrap() < 2 {
            "minecraft:a"
        } else {
            "minecraft:b"
        };
        let mut random = LegacyRandom::new(seed);
        assert_eq!(
            items(&data.roll("minecraft:test", &mut random, 1.0, None, None)),
            [want],
            "seed {seed}"
        );
        assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
    }
}

/// Two i32::MAX entries wrap the pool total to -2: vanilla's
/// `nextInt(-2)` throws before drawing and the exception propagates
/// out of the roll. Horizon returns the stacks emitted before the
/// throw, draws nothing for the throwing pick, and rolls no later
/// pool (see `Context::thrown`).
#[test]
fn negative_wrapped_total_aborts_roll_without_draw() {
    let entry = |name: &str| serde_json::json!({"type": "minecraft:item", "name": name});
    let big = |name: &str| serde_json::json!({"type": "minecraft:item", "name": name, "weight": i32::MAX});
    let data = table(
        "negative_total",
        &serde_json::json!({"pools": [
            {"rolls": 1, "entries": [entry("minecraft:stone")]},
            {"rolls": 1, "entries": [big("minecraft:a"), big("minecraft:b")]},
            {"rolls": 1, "entries": [entry("minecraft:diamond")]},
        ]})
        .to_string(),
    );
    let mut random = LegacyRandom::new(3);
    let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(
        drops.iter().map(|s| s.item.clone()).collect::<Vec<_>>(),
        ["minecraft:stone"]
    );
    // Every rolls provider here is constant and no pick drew: the
    // stream is exactly where the throw left it, at the seed.
    assert_eq!(random.next_long(), LegacyRandom::new(3).next_long());
}

/// Once a modifier throws (here `enchant_with_levels` over
/// i32::MAX-weight enchantments), the rest of the modifier chain --
/// the rest of the sequence, the next pool-modifier function, and
/// the table modifier -- draws nothing, and the stack is not
/// emitted. The stream ends where the throw left it: two bound(3)
/// cost draws and two span floats from `select_enchantments`.
#[test]
fn thrown_modifier_stops_the_chain_without_drawing() {
    let drawing = serde_json::json!({
        "type": "minecraft:set_count",
        "count": {"type": "minecraft:uniform", "min": 1, "max": 100}
    });
    let mut data = table(
        "thrown_modifier_chain",
        &serde_json::json!({"pools": [{
            "rolls": 1,
            "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}],
            "modifier": [
                {"type": "minecraft:sequence", "functions": [
                    {"type": "minecraft:enchant_with_levels", "levels": 30},
                    drawing.clone(),
                ]},
                drawing.clone(),
            ],
        }], "modifier": [drawing]})
        .to_string(),
    );
    data.enchantments = (0..3)
        .map(|i| Enchantment {
            name: format!("test:{i}"),
            supported: serde_json::json!(["minecraft:stone"]),
            primary: None,
            exclusive: Value::Null,
            max_level: 1,
            weight: i32::MAX,
            min_cost: (0, 0),
            max_cost: (100, 0),
            slots: vec![],
            effects: Value::Null,
        })
        .collect();
    data.items.insert(
        "minecraft:stone".into(),
        ItemFacts {
            max_stack: 64,
            max_damage: 0,
            has_max_damage: false,
            has_damage: false,
            has_unbreakable: false,
            enchantable: Some(8),
        },
    );
    for seed in 0..8 {
        let mut expected = LegacyRandom::new(seed);
        expected.next_int_bound(3).unwrap();
        expected.next_int_bound(3).unwrap();
        expected.next_float();
        expected.next_float();
        let mut random = LegacyRandom::new(seed);
        let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert!(
            drops.is_empty(),
            "seed {seed}: the throwing stack is not emitted"
        );
        assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
    }
}

/// A throw inside one `set_contents` entry stops the entries loop:
/// the following entry's `random_chance` condition draws nothing, so
/// the stream ends where the throw left it.
#[test]
fn thrown_set_contents_entry_stops_later_entries() {
    let mut data = table(
        "thrown_set_contents",
        &serde_json::json!({"pools": [{
            "rolls": 1,
            "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}],
            "modifier": [{
                "type": "minecraft:set_contents",
                "component": "minecraft:container",
                "entries": [
                    {"type": "minecraft:item", "name": "minecraft:stone",
                     "modifier": [{"type": "minecraft:enchant_with_levels", "levels": 30}]},
                    {"type": "minecraft:item", "name": "minecraft:stone",
                     "condition": {"condition": "minecraft:random_chance", "chance": 0.5}},
                ],
            }],
        }]})
        .to_string(),
    );
    data.enchantments = (0..3)
        .map(|i| Enchantment {
            name: format!("test:{i}"),
            supported: serde_json::json!(["minecraft:stone"]),
            primary: None,
            exclusive: Value::Null,
            max_level: 1,
            weight: i32::MAX,
            min_cost: (0, 0),
            max_cost: (100, 0),
            slots: vec![],
            effects: Value::Null,
        })
        .collect();
    data.items.insert(
        "minecraft:stone".into(),
        ItemFacts {
            max_stack: 64,
            max_damage: 0,
            has_max_damage: false,
            has_damage: false,
            has_unbreakable: false,
            enchantable: Some(8),
        },
    );
    for seed in 0..8 {
        let mut expected = LegacyRandom::new(seed);
        expected.next_int_bound(3).unwrap();
        expected.next_int_bound(3).unwrap();
        expected.next_float();
        expected.next_float();
        let mut random = LegacyRandom::new(seed);
        data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(random.next_long(), expected.next_long(), "seed {seed}");
    }
}

fn table(name: &str, json: &str) -> LootData {
    let root = std::env::temp_dir().join(format!("loot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("test.json"), json).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let data = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    data
}

#[test]
fn fishing_roll_can_advance_a_persistent_xoroshiro_sequence() {
    let data = table(
        "fishing_sequence",
        r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":5},"entries":[{"type":"minecraft:item","name":"minecraft:cod"}]}]}"#,
    );
    let mut sequence = horizon_core::random::XoroshiroRandom::from_state(123, 456);
    let mut expected = sequence.clone();
    for _ in 0..2 {
        let count = 1 + expected.next_int_bound(5).unwrap();
        assert_eq!(
            data.roll("minecraft:test", &mut sequence, 0.0, None, Some(true))
                .len(),
            count as usize
        );
    }
    assert_eq!(sequence.next_long(), expected.next_long());
}

#[test]
fn fishing_roll_splits_oversized_stacks() {
    let data = table(
        "fishing_split",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:cod","modifier":[{"type":"minecraft:set_count","count":130}]}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let counts: Vec<_> = data
        .roll("minecraft:test", &mut random, 0.0, None, Some(true))
        .iter()
        .map(|stack| stack.count)
        .collect();
    assert_eq!(counts, [64, 64, 2]);
}

/// A count picked by a condition, by the first case that holds, or by
/// weight.
#[test]
fn a_count_reads_a_choosing_provider() {
    let chance = |n: i32| format!(r#"{{"type":"minecraft:random_chance","chance":{n}}}"#);
    let (never, always) = (chance(0), chance(1));
    for (provider, expected) in [
        (
            format!(
                r#"{{"type":"minecraft:conditional","condition":{always},"on_true":5,"on_false":2}}"#
            ),
            5,
        ),
        (
            format!(
                r#"{{"type":"minecraft:conditional","condition":{never},"on_true":5,"on_false":2}}"#
            ),
            2,
        ),
        (
            format!(
                r#"{{"type":"minecraft:number_dispatcher","default":9,"cases":[
                {{"condition":{never},"value":3}},{{"condition":{always},"value":4}}]}}"#
            ),
            4,
        ),
        (
            format!(
                r#"{{"type":"minecraft:number_dispatcher","default":9,"cases":[
                {{"condition":{never},"value":3}}]}}"#
            ),
            9,
        ),
        (
            r#"{"type":"minecraft:weighted_list","distribution":[
                {"data":3,"weight":0},{"data":7,"weight":2}]}"#
                .to_owned(),
            7,
        ),
        // A decimal weight is cut to an int, so 0.5 is never picked.
        (
            r#"{"type":"minecraft:weighted_list","distribution":[
                {"data":3,"weight":0.5},{"data":7,"weight":1}]}"#
                .to_owned(),
            7,
        ),
    ] {
        let data = table(
            "choice_numbers",
            &format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stick",
                    "modifier":{{"type":"minecraft:set_count","count":{provider}}}}}]}}]}}"#
            ),
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(items[0].count, expected, "{provider}");
    }
}

/// Choosing providers nested past the depth limit read as 0, and a weight
/// past an int picks nothing.
#[test]
fn choosing_providers_stop_at_their_limits() {
    let data = table("choice_limits", "{}");
    let count = |links: u32, weight: i64| {
        let mut count = serde_json::json!(5);
        for _ in 0..links {
            count = serde_json::json!({"type":"minecraft:weighted_list",
                "distribution":[{"data":count,"weight":weight}]});
        }
        let table = serde_json::json!({"pools":[{"rolls":count,
            "entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]});
        let mut random = LegacyRandom::new(1);
        data.roll_inline(&table, &mut random).len()
    };
    assert_eq!(count(10, 1), 5);
    assert_eq!(count(1, i64::from(i32::MAX) + 1), 0);
    // The server thread's stack is larger than a test's.
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(8 << 20);
        let deep = thread.spawn_scoped(scope, || count(nesting::MAX_DEPTH + 1, 1));
        assert_eq!(deep.unwrap().join().unwrap(), 0);
    });
}

/// `SetAttributesFunction`: a modifier replaces the entry with its
/// attribute and id, other entries stay, and `replace` starts empty.
#[test]
fn set_attributes_replaces_matching_and_honours_replace() {
    let table_with = |replace: bool| {
        serde_json::json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": [
                {"type": "minecraft:set_components", "components": {"minecraft:attribute_modifiers": [
                    {"type": "minecraft:generic.step_height", "slot": "feet", "id": "minecraft:generic.step_height", "amount": 1.0, "operation": "add_value"},
                    {"type": "minecraft:generic.attack_damage", "slot": "mainhand", "id": "minecraft:generic.attack_damage", "amount": 3.0, "operation": "add_value"}]}},
                {"type": "minecraft:set_attributes", "replace": replace, "modifiers": [
                    {"id": ":generic.step_height", "attribute": ":generic.step_height", "operation": "add_multiplied_total", "amount": 2.5, "slot": "mainhand"}]}
            ]}]}]})
        .to_string()
    };
    let rows = |stack: &LootStack| {
        let tag = stack
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:attribute_modifiers")
            .and_then(|(_, v)| v.clone())
            .expect("attribute_modifiers");
        let Tag::List(list) = tag else {
            panic!("a list")
        };
        list.iter()
            .map(|e| {
                (
                    match e.get("type") {
                        Some(Tag::String(s)) => s.to_string_lossy(),
                        _ => String::new(),
                    },
                    match e.get("amount") {
                        Some(Tag::Double(bits)) => f64::from_bits(*bits),
                        Some(Tag::Float(bits)) => f64::from(f32::from_bits(*bits)),
                        Some(Tag::Int(v)) => f64::from(*v),
                        Some(Tag::Long(v)) => *v as f64,
                        Some(Tag::Short(v)) => f64::from(*v),
                        Some(Tag::Byte(v)) => f64::from(*v),
                        _ => 0.0,
                    },
                )
            })
            .collect::<Vec<_>>()
    };
    let data = table("attrs_keep", &table_with(false));
    let mut random = LegacyRandom::new(3);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(
        rows(&items[0]),
        [
            ("minecraft:generic.attack_damage".to_string(), 3.0),
            ("minecraft:generic.step_height".to_string(), 2.5),
        ]
    );
    let data = table("attrs_replace", &table_with(true));
    let mut random = LegacyRandom::new(3);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(
        rows(&items[0]),
        [("minecraft:generic.step_height".to_string(), 2.5)]
    );
}

/// `SetAttributesFunction` seeding (`replace` defaults to true): with
/// it omitted or true only the additions land; with false the item
/// type's default modifiers seed, and a matching attribute+id is
/// replaced by the addition.
#[test]
fn set_attributes_seeds_from_the_item_defaults() {
    let root = std::env::temp_dir().join(format!("horizon-loot-attrs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        root.join("items.json"),
        r#"{"minecraft:stick": {"minecraft:attribute_modifiers": [
            {"type": "minecraft:generic.step_height", "id": "minecraft:default_step", "amount": 1.0, "operation": "add_value", "slot": "feet"},
            {"type": "minecraft:generic.attack_damage", "id": "minecraft:default_damage", "amount": 3.0, "operation": "add_value", "slot": "mainhand"}]}}"#,
    )
    .unwrap();
    let roll = |replace: Option<bool>| {
        let replace = match replace {
            Some(replace) => format!(r#""replace":{replace},"#),
            None => String::new(),
        };
        let table = format!(
            r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stick",
                "modifier":{{"type":"minecraft:set_attributes",{replace}"modifiers":[
                    {{"id":"minecraft:default_step","attribute":"minecraft:generic.step_height","operation":"add_multiplied_total","amount":2.5,"slot":"mainhand"}}]}}}}]}}]}}"#
        );
        fs::write(dir.join("test.json"), table).unwrap();
        let data = load_test_loot(&root);
        let mut random = LegacyRandom::new(3);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        let tag = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:attribute_modifiers")
            .and_then(|(_, v)| v.clone())
            .expect("attribute_modifiers");
        attribute_rows_from_tag(&tag)
            .iter()
            .map(|(id, attribute, _, amount, _)| (id.clone(), attribute.clone(), *amount))
            .collect::<Vec<_>>()
    };
    // Omitted `replace` defaults to true: only the addition.
    assert_eq!(
        roll(None),
        [(
            "minecraft:default_step".to_string(),
            "minecraft:generic.step_height".to_string(),
            2.5
        )]
    );
    // `replace: false` seeds from the type defaults: the other
    // default stays, the matching id is replaced by the addition.
    assert_eq!(
        roll(Some(false)),
        [
            (
                "minecraft:default_damage".to_string(),
                "minecraft:generic.attack_damage".to_string(),
                3.0
            ),
            (
                "minecraft:default_step".to_string(),
                "minecraft:generic.step_height".to_string(),
                2.5
            ),
        ]
    );
    let _ = fs::remove_dir_all(&root);
}

/// `LimitCount`: one number is both bounds, and a bound may be a provider.
#[test]
fn limit_count_reads_exact_and_provider_bounds() {
    for (limit, expected) in [
        ("3", 3),
        (r#"{"max":{"type":"minecraft:constant","value":4}}"#, 4),
    ] {
        let data = table(
            "limit_count",
            &format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stick","modifier":[
                    {{"type":"minecraft:set_count","count":10}},
                    {{"type":"minecraft:limit_count","limit":{limit}}}]}}]}}]}}"#
            ),
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(items[0].count, expected, "{limit}");
    }
    // Bounds that cross once drawn meet at the minimum: vanilla 26.4.1 gives 13
    // for each of these seeds.
    let limit: Value = serde_json::from_str(
        r#"{"min":{"type":"minecraft:uniform","min":11,"max":14},
            "max":{"type":"minecraft:uniform","min":2,"max":4}}"#,
    )
    .unwrap();
    for seed in [1, 17, 1234] {
        let mut random = LegacyRandom::new(seed);
        let count = limited_count(&limit, 10, |v| match v["type"].as_str() {
            Some(_) => next_int(
                &mut random,
                v["min"].as_i64().unwrap() as i32,
                v["max"].as_i64().unwrap() as i32,
            ),
            None => 0,
        });
        assert_eq!(count, 13, "seed {seed}");
    }
}

#[test]
fn append_to_an_empty_wildcard_creates_one_destination_list() {
    let source = Tag::compound([("n", Tag::Int(2))]);
    let ops = serde_json::json!([{"op":"append", "source":"n", "target":"a[]"}]);
    for start in ["{}", "{a:[]}"] {
        let Tag::Compound(mut target) = horizon_core::nbt::parse_snbt(start).unwrap().0 else {
            unreachable!()
        };
        apply_copy_ops(&mut target, &source, &ops);
        assert!(matches!(
            target.get(&"a".into()),
            Some(Tag::List(entries)) if matches!(entries.as_slice(), [Tag::List(_)])
        ));
    }
}

/// `CopyNameFunction` from the entity and from the block entity; an
/// unnamed entity clears the name a previous function set.
#[test]
fn copy_name_from_entity_and_block_entity() {
    let data = table(
        "copy_name",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "modifier":[
                {"type":"minecraft:set_name","name":"Old"},
                {"type":"minecraft:copy_name","source":"this"}
            ]}]}]}"#,
    );
    let named = |name: Option<&str>| {
        let mut this = LootEntity::new("minecraft:zombie");
        this.custom_name = name.map(|n| Tag::String(n.into()));
        EntityLootParams {
            this,
            ..Default::default()
        }
    };
    let mut random = LegacyRandom::new(1);
    let items = data.roll_entity("minecraft:test", &mut random, &named(Some("Bob")));
    assert!(
        items[0]
            .components
            .iter()
            .any(|(k, v)| k == "minecraft:custom_name"
                && matches!(v, Some(Tag::String(s)) if s.to_string_lossy() == "Bob")),
        "{:?}",
        items[0].components
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll_entity("minecraft:test", &mut random, &named(None));
    assert!(
        !items[0]
            .components
            .iter()
            .any(|(k, v)| k == "minecraft:custom_name" && v.is_some())
            && items[0].names.is_empty(),
        "{:?} {:?}",
        items[0].components,
        items[0].names
    );
    // The block entity's collected custom_name.
    let data = table(
        "copy_name_be",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "modifier":[{"type":"minecraft:copy_name","source":"block_entity"}]}]}]}"#,
    );
    let place = LootPlace {
        block_entity_components: Some(Tag::compound([(
            "minecraft:custom_name",
            Tag::String("Loot".into()),
        )])),
        ..LootPlace::default()
    };
    let mut random = LegacyRandom::new(1);
    let items = with_native_loot_place(place, || {
        data.roll_entity("minecraft:test", &mut random, &EntityLootParams::default())
    });
    assert!(
        items[0]
            .components
            .iter()
            .any(|(k, v)| k == "minecraft:custom_name"
                && matches!(v, Some(Tag::String(s)) if s.to_string_lossy() == "Loot")),
        "{:?}",
        items[0].components
    );
}

/// `CopyCustomDataFunction`: replace, append and merge over the
/// entity's carried save, into the `custom_data` the stack has.
/// `MergeStrategy.APPEND` adds a list as one tag. Only a source path
/// ending in `[]` selects its elements individually.
#[test]
fn copy_custom_data_copies_by_operations() {
    let data = table(
        "copy_data",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "modifier":[
                {"type":"minecraft:set_custom_data","tag":{"existing":9,"keep":[8]}},
                {"type":"minecraft:copy_custom_data",
                 "source":{"type":"minecraft:context","target":"this"},
                 "ops":[
                    {"source":"extra","target":"list","op":"replace"},
                    {"source":"birth","target":"nested","op":"merge"},
                    {"source":"birth.x","target":"xs","op":"append"},
                    {"source":"extra","target":"list2","op":"append"},
                    {"source":"extra[]","target":"keep","op":"append"},
                    {"source":"missing","target":"never","op":"replace"}
                 ]}
            ]}]}]}"#,
    );
    let (nbt, _) = horizon_core::nbt::parse_snbt("{birth:{x:1},extra:[1,2]}").unwrap();
    let mut this = LootEntity::new("minecraft:zombie");
    this.nbt = Some(nbt);
    let params = EntityLootParams {
        this,
        ..Default::default()
    };
    let mut random = LegacyRandom::new(1);
    let items = data.roll_entity("minecraft:test", &mut random, &params);
    let tag = items[0]
        .components
        .iter()
        .rev()
        .find(|(k, _)| k == "minecraft:custom_data")
        .and_then(|(_, v)| v.clone())
        .expect("custom_data");
    assert_eq!(
        horizon_core::json_nbt::tag_to_json(&tag).unwrap(),
        serde_json::json!({
            "existing": 9, "list": [1, 2], "nested": {"x": 1},
            "xs": [1], "list2": [[1, 2]], "keep": [8, 1, 2]
        })
    );
}

/// `SetContainerContentsFunction` fills the named container component
/// of the output stack; `ModifyContainerContentsFunction` runs its
/// modifier over what the stack already holds.
#[test]
fn set_and_modify_contents_rewrite_the_container_component() {
    let data = table(
        "set_contents",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
            "modifier":{"type":"minecraft:set_contents","component":"minecraft:container","entries":[
                {"type":"minecraft:item","name":"minecraft:stick","modifier":{"type":"minecraft:set_count","count":3}},
                {"type":"minecraft:item","name":"minecraft:apple"}
            ]}}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    let tag = items[0]
        .components
        .iter()
        .rev()
        .find(|(k, _)| k == "minecraft:container")
        .and_then(|(_, v)| v.clone())
        .expect("container");
    let Tag::List(slots) = tag else {
        panic!("slots")
    };
    assert_eq!(slots.len(), 2);
    let first = slots[0].get("item").expect("item");
    assert_eq!(
        first.get("id"),
        Some(&Tag::String("minecraft:stick".into()))
    );
    assert_eq!(first.get("count"), Some(&Tag::Int(3)));
    assert_eq!(slots[1].get("slot"), Some(&Tag::Int(1)));

    let data = table(
        "modify_contents",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bundle",
            "modifier":[
                {"type":"minecraft:set_contents","component":"minecraft:bundle_contents","entries":[
                    {"type":"minecraft:item","name":"minecraft:stick","modifier":{"type":"minecraft:set_count","count":2}}
                ]},
                {"type":"minecraft:modify_contents","component":"minecraft:bundle_contents",
                 "modifier":{"type":"minecraft:set_count","count":5}}
            ]}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    let tag = items[0]
        .components
        .iter()
        .rev()
        .find(|(k, _)| k == "minecraft:bundle_contents")
        .and_then(|(_, v)| v.clone())
        .expect("bundle_contents");
    let Tag::List(contents) = tag else {
        panic!("contents")
    };
    assert_eq!(contents[0].get("count"), Some(&Tag::Int(5)));
}

/// `ModifyContainerContentsFunction` parity: no contents, no work;
/// container slots keep their indices (`fromItems`: empties are
/// holes, trailing trim only) and each result is limited to its max
/// stack size.
#[test]
fn modify_contents_without_contents_preserves_slots_and_limits() {
    let data = table(
        "modify_absent",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bundle",
            "modifier":{"type":"minecraft:modify_contents","component":"minecraft:bundle_contents",
             "modifier":{"type":"minecraft:set_count","count":5}}}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert!(
        !items[0]
            .components
            .iter()
            .any(|(k, _)| k == "minecraft:bundle_contents"),
        "{:?}",
        items[0].components
    );

    let roll_slots = |name: &str, stick_count: i32| {
        let data = table(
            name,
            &format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:shulker_box",
            "modifier":[
                {{"type":"minecraft:set_components","components":{{"minecraft:container":[
                    {{"slot":5,"item":{{"id":"minecraft:stick","count":{stick_count}}}}},
                    {{"slot":2,"item":{{"id":"minecraft:apple","count":1}}}}]}}}},
                {{"type":"minecraft:modify_contents","component":"minecraft:container",
                 "modifier":{{"type":"minecraft:set_count","count":200}}}}
            ]}}]}}]}}"#
            ),
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        let tag = items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:container")
            .and_then(|(_, v)| v.clone())
            .expect("container");
        let Tag::List(slots) = tag else {
            panic!("slots")
        };
        slots
    };
    let slots = roll_slots("modify_slots", 2);
    assert_eq!(slots.len(), 2);
    // Slot order kept and indices preserved (apple was slot 2, stick
    // slot 5), counts limited to the 64 max stack vanilla's
    // `limitSize` applies.
    assert_eq!(slots[0].get("slot"), Some(&Tag::Int(2)));
    assert_eq!(
        slots[0].get("item").and_then(|item| item.get("id")),
        Some(&Tag::String("minecraft:apple".into()))
    );
    assert_eq!(
        slots[0].get("item").and_then(|item| item.get("count")),
        Some(&Tag::Int(64))
    );
    assert_eq!(slots[1].get("slot"), Some(&Tag::Int(5)));
    assert_eq!(
        slots[1].get("item").and_then(|item| item.get("count")),
        Some(&Tag::Int(64))
    );
    // An empty stack at slot 5 becomes a hole: only slot 2 remains
    // (trailing trim), at its original index.
    let slots = roll_slots("modify_hole", 0);
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].get("slot"), Some(&Tag::Int(2)));
}

/// `SetContainerLootTableFunction` and `FillPlayerHeadFunction`.
#[test]
fn set_loot_table_and_fill_player_head() {
    let data = table(
        "loot_table_component",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:chest",
            "modifier":[
                {"type":"minecraft:set_loot_table","loot_table_id":"minecraft:chests/simple_dungeon","seed":42},
                {"type":"minecraft:fill_player_head","entity":"this"}
            ]}]}]}"#,
    );
    let mut this = LootEntity::new("minecraft:player");
    this.profile = Some(Tag::compound([
        ("name", Tag::String("Steve".into())),
        ("id", Tag::IntArray(vec![1, 2, 3, 4])),
    ]));
    let params = EntityLootParams {
        this,
        ..Default::default()
    };
    let mut random = LegacyRandom::new(1);
    let items = data.roll_entity("minecraft:test", &mut random, &params);
    let loot = items[0]
        .components
        .iter()
        .rev()
        .find(|(k, _)| k == "minecraft:container_loot")
        .and_then(|(_, v)| v.clone())
        .expect("container_loot");
    assert_eq!(
        loot.get("loot_table"),
        Some(&Tag::String("minecraft:chests/simple_dungeon".into()))
    );
    assert_eq!(loot.get("seed"), Some(&Tag::Long(42)));
    // A chest is no player head: no profile lands on it.
    assert!(
        !items[0]
            .components
            .iter()
            .any(|(k, _)| k == "minecraft:profile")
    );

    let data = table(
        "fill_head",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:player_head",
            "modifier":{"type":"minecraft:fill_player_head","entity":"this"}}]}]}"#,
    );
    let mut this = LootEntity::new("minecraft:player");
    this.profile = Some(Tag::compound([("name", Tag::String("Steve".into()))]));
    let params = EntityLootParams {
        this,
        ..Default::default()
    };
    let mut random = LegacyRandom::new(1);
    let items = data.roll_entity("minecraft:test", &mut random, &params);
    assert!(
        items[0].components.iter().any(|(k, v)| {
            k == "minecraft:profile"
                && matches!(v, Some(Tag::Compound(c)) if c.get(&"name".into()) == Some(&Tag::String("Steve".into())))
        }),
        "{:?}",
        items[0].components
    );
}

/// `SetFireworksFunction` and `SetFireworkExplosionFunction` over the
/// components the stack already has.
#[test]
fn set_fireworks_and_explosion_rewrite_the_components() {
    let data = table(
        "fireworks",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:firework_rocket",
            "modifier":[
                {"type":"minecraft:set_components","components":{"minecraft:fireworks":{"flight_duration":1,"explosions":[{"shape":"star","colors":[16711680]}]}}},
                {"type":"minecraft:set_fireworks","flight_duration":2,
                 "explosions":{"mode":"append","values":[{"shape":"burst","colors":[255],"has_trail":true}]}}
            ]}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    let tag = items[0]
        .components
        .iter()
        .rev()
        .find(|(k, _)| k == "minecraft:fireworks")
        .and_then(|(_, v)| v.clone())
        .expect("fireworks");
    assert_eq!(tag.get("flight_duration"), Some(&Tag::Byte(2)));
    let parts: Vec<ExplosionParts> = match tag.get("explosions") {
        Some(Tag::List(list)) => list.iter().map(explosion_parts).collect(),
        other => panic!("explosions: {other:?}"),
    };
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].shape, "star");
    assert_eq!(parts[0].colors, [16711680]);
    assert_eq!(parts[1].shape, "burst");
    assert!(parts[1].trail);

    let data = table(
        "explosion",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:firework_star",
            "modifier":{"type":"minecraft:set_firework_explosion","shape":"creeper","colors":[1,2],"twinkle":true}}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    let tag = items[0]
        .components
        .iter()
        .rev()
        .find(|(k, _)| k == "minecraft:firework_explosion")
        .and_then(|(_, v)| v.clone())
        .expect("firework_explosion");
    let parts = explosion_parts(&tag);
    assert_eq!(parts.shape, "creeper");
    assert_eq!(parts.colors, [1, 2]);
    assert!(parts.twinkle);
}

/// `CopyComponentsFunction` from an entity: a mob's variant and custom data go onto
/// the drop, as far as `include` lets them.
#[test]
fn copy_components_takes_a_mobs_variant_and_custom_data() {
    let data = table(
        "copy_entity_components",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:egg","modifier":{"type":"minecraft:copy_components","source":"this","include":["minecraft:chicken/variant","minecraft:custom_data"]}}]}]}"#,
    );
    let mut chicken = LootEntity::new("minecraft:chicken");
    chicken.chicken_variant = Some("minecraft:cold".into());
    chicken.custom_name = Some(Tag::String("Bob".into()));
    chicken.custom_data = Some(Tag::compound([("boss", Tag::Int(1))]));
    let held = |this: LootEntity| {
        let params = EntityLootParams {
            this,
            ..Default::default()
        };
        let drops = data.roll_entity("minecraft:test", &mut LegacyRandom::new(1), &params);
        let mut held = drops[0].components.clone();
        held.sort_by(|a, b| a.0.cmp(&b.0));
        held
    };
    assert_eq!(
        held(chicken),
        [
            (
                "minecraft:chicken/variant".to_owned(),
                Some(Tag::String("minecraft:cold".into()))
            ),
            (
                "minecraft:custom_data".to_owned(),
                Some(Tag::compound([("boss", Tag::Int(1))]))
            ),
        ]
    );
    assert_eq!(
        held(LootEntity::new("minecraft:cow")),
        [(
            "minecraft:custom_data".to_owned(),
            Some(Tag::Compound(Default::default()))
        )]
    );
}

/// `CopyComponentsFunction` applies the source's filtered components.
#[test]
fn copy_components_filters_include_and_exclude() {
    let data = table(
        "copy_components",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:chest",
            "modifier":{"type":"minecraft:copy_components","source":"block_entity","include":["minecraft:custom_data"]}}]}]}"#,
    );
    let place = LootPlace {
        block_entity_components: Some(Tag::compound([
            ("minecraft:custom_name", Tag::String("Loot".into())),
            ("minecraft:custom_data", Tag::compound([("a", Tag::Int(1))])),
        ])),
        ..LootPlace::default()
    };
    let mut random = LegacyRandom::new(1);
    let items = with_native_loot_place(place, || {
        data.roll_entity("minecraft:test", &mut random, &EntityLootParams::default())
    });
    assert!(
        items[0]
            .components
            .iter()
            .any(|(k, _)| k == "minecraft:custom_data"),
        "{:?}",
        items[0].components
    );
    assert!(
        !items[0]
            .components
            .iter()
            .any(|(k, _)| k == "minecraft:custom_name"),
        "{:?}",
        items[0].components
    );
}

/// A block entity's empty container equals the shulker box's default, so its
/// drop carries no `minecraft:container`; an item without that default keeps
/// the copied empty list, as `ItemStack.set` adds it to the patch.
#[test]
fn copy_components_drops_an_empty_container_only_where_it_is_the_default() {
    let root = std::env::temp_dir().join(format!("loot-copy-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    for item in ["red_shulker_box", "stick", "blue_shulker_box"] {
        std::fs::write(
            dir.join(format!("{item}.json")),
            format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:{item}",
                "modifier":{{"type":"minecraft:copy_components","source":"block_entity","include":["minecraft:container"]}}}}]}}]}}"#
            ),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:red_shulker_box":{"minecraft:container":[]},"minecraft:stick":{},"minecraft:blue_shulker_box":{"minecraft:container":[{"slot":0,"item":{"id":"minecraft:stone","count":1}}]}}"#,
    )
    .unwrap();
    let data = load_test_loot(&root);
    let _ = std::fs::remove_dir_all(&root);
    let roll = |table: &str| {
        let place = LootPlace {
            block_entity_components: Some(Tag::compound([(
                "minecraft:container",
                Tag::List(Vec::new()),
            )])),
            ..LootPlace::default()
        };
        let mut random = LegacyRandom::new(1);
        with_native_loot_place(place, || {
            data.roll_entity(table, &mut random, &EntityLootParams::default())
        })
        .remove(0)
        .components
    };
    assert_eq!(roll("minecraft:red_shulker_box"), []);
    assert_eq!(roll("minecraft:blue_shulker_box"), roll("minecraft:stick"));
    assert_eq!(
        roll("minecraft:stick"),
        [(
            "minecraft:container".to_owned(),
            Some(Tag::List(Vec::new()))
        )]
    );
}

/// `SetRandomDyesFunction` mixes one picked dye in and takes the
/// stack to one; `SetRandomPotionFunction` picks from its options,
/// or the potion registry when it names none.
#[test]
fn set_random_dyes_and_potion() {
    assert_eq!(apply_dyes(None, &[14]), 0xB0_2E26);
    let data = table(
        "random_dyes",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:leather_chestplate",
            "modifier":[
                {"type":"minecraft:set_count","count":5},
                {"type":"minecraft:set_random_dyes","number_of_dyes":1}
            ]}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(items[0].count, 1);
    assert!(
        items[0]
            .components
            .iter()
            .rev()
            .find(|(k, _)| k == "minecraft:dyed_color")
            .is_some_and(|(_, v)| matches!(v, Some(Tag::Int(_)))),
        "{:?}",
        items[0].components
    );

    let data = table(
        "random_potion",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
            "modifier":{"type":"minecraft:set_random_potion","options":["minecraft:fire_resistance"]}}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(
        items[0].potion.as_deref(),
        Some("minecraft:fire_resistance")
    );

    let data = table(
        "random_potion_any",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
            "modifier":{"type":"minecraft:set_random_potion"}}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert!(
        items[0]
            .potion
            .as_deref()
            .is_some_and(|p| VANILLA_POTIONS.contains(&p)),
        "{:?}",
        items[0].potion
    );
}

/// `ExplosionCondition` holds where no explosion decays the loot.
#[test]
fn survives_explosion_holds_without_an_explosion() {
    let data = table(
        "survives",
        r#"{"pools":[{"rolls":1,"condition":{"type":"minecraft:survives_explosion"},
            "entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    assert_eq!(
        data.roll("minecraft:test", &mut random, 0.0, None, None)
            .len(),
        1
    );
}

/// `EnchantmentActiveCheck`: with no ENCHANTMENT_ACTIVE parameter in
/// a loot context the check fails either way round.
#[test]
fn enchantment_active_check_never_holds_in_loot() {
    for active in [true, false] {
        let data = table(
            "active_check",
            &format!(
                r#"{{"pools":[{{"rolls":1,"condition":{{"type":"minecraft:enchantment_active_check","active":{active}}},"entries":[{{"type":"minecraft:item","name":"minecraft:stone"}}]}}]}}"#
            ),
        );
        let mut random = LegacyRandom::new(1);
        assert!(
            data.roll("minecraft:test", &mut random, 0.0, None, None)
                .is_empty(),
            "active={active}"
        );
    }
}

/// A count may be computed from other providers.
#[test]
fn a_count_reads_an_arithmetic_provider() {
    let data = table(
        "number_math",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "modifier":{"type":"minecraft:set_count","count":
                {"type":"minecraft:add","inputs":[2,{"type":"minecraft:from_float","input":
                    {"type":"minecraft:mul","inputs":[1.5,3.0]}}]}}}]}]}"#,
    );
    let mut random = LegacyRandom::new(1);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(items[0].count, 6);
}

/// An unclaimed condition fails (the pool drops nothing) and an
/// unclaimed function leaves the stack's count as it was.
#[test]
fn unclaimed_kinds_fail_the_condition_and_leave_the_stack() {
    let data = table(
        "cond",
        r#"{"pools":[{"rolls":1,"condition":{"type":"mymod:always_true"},
            "entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
    );
    let mut random = horizon_core::random::LegacyRandom::new(42);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert!(items.is_empty());

    let data = table(
        "func",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
            "modifier":[{"type":"mymod:duplicate","factor":2}]}]}"#,
    );
    let mut random = horizon_core::random::LegacyRandom::new(42);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].count, 1);
}

/// `IntValueCheck` and `FloatValueCheck` test a number against a range.
#[test]
fn value_checks_test_their_range() {
    for (condition, count) in [
        (
            r#"{"type":"minecraft:int_value_check","value":3,"test":{"min":1,"max":3}}"#,
            1,
        ),
        (
            r#"{"type":"minecraft:int_value_check","value":3,"test":2}"#,
            0,
        ),
        (
            r#"{"type":"minecraft:float_value_check","value":0.5,"test":{"min":0.25}}"#,
            1,
        ),
        (
            r#"{"type":"minecraft:float_value_check","value":0.5,"test":{"min":0.75}}"#,
            0,
        ),
    ] {
        let data = table(
            "value_checks",
            &format!(
                r#"{{"pools":[{{"rolls":1,"condition":{condition},
                    "entries":[{{"type":"minecraft:item","name":"minecraft:stone"}}]}}]}}"#
            ),
        );
        let mut random = LegacyRandom::new(1);
        let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
        assert_eq!(items.len(), count, "{condition}");
    }
}

/// A table without a mod's kind doesn't shift the random; one with a
/// kind draws exactly one `next_long`; the same seed gives the same
/// result.
#[test]
fn a_mod_kind_draws_exactly_one_long_and_a_vanilla_table_none() {
    // A vanilla table: the random is untouched.
    let vanilla = table(
        "seed_vanilla",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]}"#,
    );
    let mut r1 = horizon_core::random::LegacyRandom::new(100);
    let mut r2 = horizon_core::random::LegacyRandom::new(100);
    let _ = vanilla.roll("minecraft:test", &mut r1, 0.0, None, None);
    let expected: Vec<_> = (0..5).map(|_| r2.next_long()).collect();
    let got: Vec<_> = (0..5).map(|_| r1.next_long()).collect();
    assert_eq!(got, expected, "vanilla table shifted the random");

    // A mod kind: exactly one next_long is drawn.
    let modded = table(
        "seed_mod",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
            "modifier":[{"type":"lootmod:x"}]}]}"#,
    );
    let mut r3 = horizon_core::random::LegacyRandom::new(100);
    let mut r4 = horizon_core::random::LegacyRandom::new(100);
    let _ = modded.roll("minecraft:test", &mut r3, 0.0, None, None);
    let _ = r4.next_long(); // the one draw
    let after_mod: Vec<_> = (0..5).map(|_| r4.next_long()).collect();
    let after_run: Vec<_> = (0..5).map(|_| r3.next_long()).collect();
    assert_eq!(after_run, after_mod, "mod table drew != 1 next_long");

    // Same seed, same result.
    let mut r5 = horizon_core::random::LegacyRandom::new(42);
    let a = modded.roll("minecraft:test", &mut r5, 0.0, None, None);
    let mut r6 = horizon_core::random::LegacyRandom::new(42);
    let b = modded.roll("minecraft:test", &mut r6, 0.0, None, None);
    assert_eq!(a, b, "same seed, different result");
}

fn place(x: f64) -> LootPlace {
    LootPlace {
        origin: Some([x, 64.0, 0.5]),
        ..LootPlace::default()
    }
}

/// `BonusLevelTableCondition`: the tool's level picks the chance, its last entry for
/// a higher level and its first without a tool.
#[test]
fn table_bonus_picks_its_chance_by_the_tools_level() {
    let condition = |chances: &str| {
        format!(
            r#"{{"pools":[{{"rolls":1,"condition":{{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":{chances}}},"entries":[{{"type":"minecraft:item","name":"minecraft:stick"}}]}}]}}"#
        )
    };
    let drops = |chances: &str, level: Option<i32>| {
        let tool = level.map(|level| {
            let mut tool = LootStack::new("minecraft:shears");
            tool.enchantments = vec![("minecraft:fortune".to_owned(), level)];
            tool
        });
        let query = std::rc::Rc::new(query::LootQuery::new(None, tool));
        let data = table("table_bonus", &condition(chances));
        query::with_query(query, || {
            data.roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None)
                .len()
        })
    };
    assert_eq!(drops("[1.0, 0.0]", None), 1);
    assert_eq!(drops("[1.0, 0.0]", Some(1)), 0);
    assert_eq!(drops("[0.0, 0.0, 1.0]", Some(5)), 1);
}

/// A roll sees the innermost place set around it; the outer one is back
/// after the inner returns, and nothing after the outer, even when the
/// roll panicked.
#[test]
fn a_place_holds_for_its_roll_only() {
    assert_eq!(current_native_loot_place(), None);
    with_native_loot_place(place(1.5), || {
        with_native_loot_place(place(2.5), || {
            assert_eq!(
                current_native_loot_place().unwrap().origin,
                Some([2.5, 64.0, 0.5])
            );
        });
        assert_eq!(
            current_native_loot_place().unwrap().origin,
            Some([1.5, 64.0, 0.5])
        );
    });
    assert_eq!(current_native_loot_place(), None);

    let panicked = std::panic::catch_unwind(|| {
        with_native_loot_place(place(3.5), || panic!("a roll failed"));
    });
    assert!(panicked.is_err());
    assert_eq!(current_native_loot_place(), None);
}

/// A place changes nothing a table rolls: the same items, and the random
/// left where it was, with a mod's kind in the table or not.
#[test]
fn a_place_leaves_the_roll_as_it_was() {
    for (name, json) in [
        (
            "place_vanilla",
            r#"{"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":4},
                "entries":[{"type":"minecraft:item","name":"minecraft:stone"},
                           {"type":"minecraft:item","name":"minecraft:dirt"}]}]}"#,
        ),
        (
            "place_mod",
            r#"{"pools":[{"rolls":2,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
                "modifier":[{"type":"lootmod:x"}]}]}"#,
        ),
    ] {
        let data = table(name, json);
        let mut plain = horizon_core::random::LegacyRandom::new(7);
        let mut placed = horizon_core::random::LegacyRandom::new(7);
        let without = data.roll("minecraft:test", &mut plain, 0.0, None, None);
        let with = with_native_loot_place(place(0.5), || {
            data.roll("minecraft:test", &mut placed, 0.0, None, None)
        });
        assert_eq!(with, without, "{name}");
        assert_eq!(placed.next_long(), plain.next_long(), "{name}");
    }
}

/// The types of entries, functions, conditions and number providers are read by
/// `Registry.byNameCodec`, so one written without a namespace is `minecraft`'s.
#[test]
fn a_type_without_a_namespace_is_minecrafts() {
    let stone = r#"{"type":"minecraft:item","name":"minecraft:stone"}"#;
    for (name, long, count) in [
        (
            "short_entries",
            format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:alternatives","children":[
                    {{"type":"minecraft:sequence","children":[{{"type":"minecraft:group","children":[
                        {{"type":"minecraft:loot_table","value":{{"pools":[{{"rolls":1,"entries":[{stone}]}}]}}}}]}}]}}]}}]}}]}}"#
            ),
            Some(1),
        ),
        (
            "short_functions",
            format!(
                r#"{{"pools":[{{"rolls":{{"type":"minecraft:constant","value":1}},"entries":[{stone}],
                    "modifier":{{"type":"minecraft:sequence","functions":[{{"type":"minecraft:set_count",
                        "count":{{"type":"minecraft:binomial","n":7,
                            "p":{{"type":"minecraft:constant","value":1.0}}}}}}]}}}}]}}"#
            ),
            Some(7),
        ),
        (
            "short_choice",
            format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{stone}],
                    "modifier":{{"type":"minecraft:set_count","count":{{"type":"minecraft:conditional",
                        "condition":{{"type":"minecraft:random_chance","chance":1}},"on_true":5,"on_false":2}}}}}}]}}"#
            ),
            Some(5),
        ),
        (
            "short_conditions",
            format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{stone}],"condition":{{"type":"minecraft:inverted",
                    "term":{{"type":"minecraft:any_of","terms":[]}}}}}}]}}"#
            ),
            Some(1),
        ),
        (
            "short_contents",
            format!(
                r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:chest",
                    "modifier":{{"type":"minecraft:set_contents","component":"minecraft:container",
                        "entries":[{stone}]}}}}]}}]}}"#
            ),
            Some(1),
        ),
        (
            "short_draws",
            format!(
                r#"{{"pools":[{{"rolls":{{"type":"minecraft:uniform","min":1,"max":4}},"entries":[{stone}],
                    "condition":{{"type":"minecraft:random_chance",
                        "chance":{{"type":"minecraft:uniform","min":1.0,"max":2.0}}}},
                    "modifier":{{"type":"minecraft:set_count",
                        "count":{{"type":"minecraft:uniform","min":1,"max":64}}}}}}]}}"#
            ),
            None,
        ),
    ] {
        let short = long.replace(r#""type":"minecraft:"#, r#""type":""#);
        let mut randoms = [LegacyRandom::new(7), LegacyRandom::new(7)];
        let [long, short] = [(0, long), (1, short)].map(|(i, json)| {
            let data = table(name, &json);
            data.roll("minecraft:test", &mut randoms[i], 0.0, None, None)
        });
        assert!(!long.is_empty(), "{name}");
        assert_eq!(short, long, "{name}");
        if let Some(count) = count {
            assert_eq!(short.iter().map(|s| s.count).sum::<i32>(), count, "{name}");
        }
        let [mut long, mut short] = randoms;
        assert_eq!(short.next_long(), long.next_long(), "{name}");
    }
    let linear = serde_json::json!({"type": "linear", "base": 2.0, "per_level_above_first": 3.0});
    assert_eq!(level_value(&linear, 3), 8.0);
}

/// `Identifier.CODEC` reads the ids in loot data, so one written without a namespace, or with
/// an empty one, is `minecraft`'s.
#[test]
fn an_id_without_a_namespace_is_minecrafts() {
    use serde_json::json;
    let one = |entry: Value| json!({"pools":[{"rolls":1,"entries":[entry]}]});
    let mut data = table("bare_ids", "{}");
    data.predicates.insert(
        "minecraft:always".to_owned(),
        json!({"type":"minecraft:all_of","terms":[]}),
    );
    for empty in ["", ":"] {
        let id = |path: &str| format!("{empty}{path}");
        let nested = json!({"type":"minecraft:loot_table","value":id("nested")});
        let set_contents = json!({"type":"minecraft:set_contents",
            "component":"minecraft:bundle_contents","entries":[
                {"type":"minecraft:item","name":id("dirt")},nested]});
        let looting = json!({"type":"minecraft:enchanted_count_increase",
            "enchantment":id("looting"),"count":2.0});
        data.tables = Arc::new(
            [
                (
                    "minecraft:nested".to_owned(),
                    one(json!({"type":"minecraft:item","name":id("clay")})),
                ),
                ("test:nested".to_owned(), one(nested)),
                (
                    "test:item".to_owned(),
                    one(json!({"type":"minecraft:item","name":id("bundle"),
                        "condition":id("always"),"modifier":[set_contents,looting]})),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let mut heard = Vec::new();
        let mut roll = |table: &str| {
            data.roll_death_entity(
                table,
                &mut LegacyRandom::new(1),
                &EntityLootParams::default(),
                &mut |_, enchantment: &str, level| {
                    heard.push(enchantment.to_owned());
                    level
                },
            )
        };
        assert_eq!(roll("test:nested")[0].item, "minecraft:clay");
        let bundle = roll("test:item").remove(0);
        assert_eq!(bundle.item, "minecraft:bundle");
        let stack = |item: &str| Tag::compound([("id", Tag::String(item.into()))]);
        assert_eq!(
            data.list(&bundle, "minecraft:bundle_contents"),
            [stack("minecraft:dirt"), stack("minecraft:clay")]
        );
        assert_eq!(heard, ["minecraft:looting"]);

        let map = json!({"destination":format!("#{}", id("village")),"decoration":id("red_x")});
        let map = ExplorationMap::from_json(&map);
        assert_eq!(map.destination, "minecraft:village");
        assert_eq!(map.decoration, "minecraft:red_x");

        let pig = LootEntity::new("minecraft:pig");
        for (types, holds) in [
            (json!(id("pig")), true),
            (json!([id("cow"), id("pig")]), true),
            (json!(id("cow")), false),
        ] {
            let predicate = json!({"minecraft:entity_type":types});
            let matches = data.entity_matches(&predicate, Some(&pig));
            assert_eq!(matches, holds, "{predicate}");
        }
    }
}

#[test]
fn an_unknown_minecraft_function_is_skipped() {
    let data = table(
        "vanilla",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}],
            "modifier":[{"type":"minecraft:future_function"},{"type":"minecraft:set_count","count":5}]}]}"#,
    );
    let mut random = horizon_core::random::LegacyRandom::new(42);
    let items = data.roll("minecraft:test", &mut random, 0.0, None, None);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].count, 5);
}
