// A seeded fuzz of the saved-NBT provenance sidecar. `ANTIDUPE_FUZZ_STEPS` sets the number of
// trees per seed and `ANTIDUPE_FUZZ_SEED` the first seed.

const PRIVATE_KEYS: [&str; 3] = [
    "horizon:provenance",
    "horizon:provenance_binding",
    "horizon:stack_id",
];

struct FuzzRng(u64);

impl FuzzRng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

fn fuzz_env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// IDs from a small space, so that repeats, zeroes and zero sequences are common.
fn fuzz_saved_id(rng: &mut FuzzRng) -> i64 {
    match rng.below(10) {
        0 => 0,
        1 => StackId::new(1 + rng.below(4095) as u16, 0).raw() as i64,
        2 => -1,
        3 => i64::MIN,
        _ => StackId::new(rng.below(3) as u16, 1 + rng.next() % 40).raw() as i64,
    }
}

fn fuzz_tag(rng: &mut FuzzRng, depth: usize) -> Tag {
    match rng.below(if depth > 4 { 9 } else { 12 }) {
        0 => Tag::Byte(rng.next() as i8),
        1 => Tag::Short(rng.next() as i16),
        2 => Tag::Int(rng.next() as i32),
        3 => Tag::Long(rng.next() as i64),
        4 => Tag::Float(rng.next() as u32),
        5 => Tag::Double(rng.next()),
        6 => Tag::String(["", "minecraft:stone", "horizon:provenance", "x"][rng.below(4)].into()),
        7 => Tag::LongArray((0..rng.below(5)).map(|_| fuzz_saved_id(rng)).collect()),
        8 => Tag::IntArray((0..rng.below(4)).map(|_| rng.next() as i32).collect()),
        9 => Tag::ByteArray((0..rng.below(4)).map(|_| rng.next() as u8).collect()),
        10 => Tag::List(
            (0..rng.below(3))
                .map(|_| fuzz_tag(rng, depth + 1))
                .collect(),
        ),
        _ => Tag::Compound(
            (0..rng.below(3))
                .map(|_| {
                    let key = ["id", "count", "components", "horizon:stack_id", "k"][rng.below(5)];
                    (JavaString::from(key), fuzz_tag(rng, depth + 1))
                })
                .collect(),
        ),
    }
}

/// An item compound: well formed when `valid`, and otherwise wrong in some random way.
fn fuzz_item(rng: &mut FuzzRng, depth: usize, valid: bool) -> Compound {
    let mut item = Compound::new();
    let broken = |rng: &mut FuzzRng| !valid && rng.chance(12);
    if broken(rng) {
        match rng.below(4) {
            0 => {}
            1 => drop(item.insert("id".into(), Tag::Int(3))),
            2 => drop(item.insert("id".into(), Tag::String("minecraft:unknown".into()))),
            _ => drop(item.insert("id".into(), Tag::String("Not An Id".into()))),
        }
    } else {
        let id = ["minecraft:stone", "minecraft:iron_sword"][rng.below(2)];
        item.insert("id".into(), Tag::String(id.into()));
    }
    if broken(rng) {
        let count = match rng.below(5) {
            0 => Tag::Int(0),
            1 => Tag::Int(-5),
            2 => Tag::Long(i64::MAX),
            3 => Tag::String("2".into()),
            _ => fuzz_tag(rng, 5),
        };
        item.insert("count".into(), count);
    } else if rng.chance(70) {
        item.insert("count".into(), Tag::Int(1 + rng.below(64) as i32));
    }
    if broken(rng) {
        item.insert("components".into(), fuzz_tag(rng, 3));
    } else if rng.chance(if (2..24).contains(&depth) { 97 } else { 75 }) {
        item.insert(
            "components".into(),
            Tag::Compound(fuzz_components(rng, depth, valid)),
        );
    }
    if !valid && depth > 0 {
        // A child that carries the sidecar keys itself.
        for key in PRIVATE_KEYS {
            if rng.chance(8) {
                item.insert(key.into(), fuzz_tag(rng, 4));
            }
        }
    }
    item
}

fn fuzz_components(rng: &mut FuzzRng, depth: usize, valid: bool) -> Compound {
    let mut patch = Compound::new();
    // One long chain of shulker boxes and bundles, and a few short side branches.
    let deeper = depth < 24 && rng.chance(if depth < 3 { 70 } else { 96 });
    let children = |rng: &mut FuzzRng| -> Vec<Compound> {
        let count = if deeper {
            1 + rng.below(if depth < 2 { 2 } else { 1 })
        } else {
            0
        };
        (0..count)
            .map(|_| fuzz_item(rng, depth + 1, valid))
            .collect()
    };
    if rng.chance(55) {
        let slots = children(rng)
            .into_iter()
            .enumerate()
            .map(|(slot, item)| {
                Tag::compound([
                    ("slot", Tag::Int(slot as i32)),
                    ("item", Tag::Compound(item)),
                ])
            })
            .collect();
        patch.insert("minecraft:container".into(), Tag::List(slots));
    }
    if rng.chance(45) || (deeper && patch.is_empty()) {
        let items = children(rng).into_iter().map(Tag::Compound).collect();
        patch.insert("minecraft:bundle_contents".into(), Tag::List(items));
    }
    if rng.chance(20) {
        patch.insert("minecraft:custom_name".into(), Tag::String("name".into()));
    }
    if !valid {
        if rng.chance(8) {
            patch.insert("minecraft:damage".into(), fuzz_tag(rng, 4));
        }
        if rng.chance(5) {
            patch.insert("!minecraft:damage".into(), fuzz_tag(rng, 4));
        }
        if rng.chance(8) {
            patch.insert("minecraft:container".into(), fuzz_tag(rng, 2));
        }
        if rng.chance(8) {
            patch.insert("minecraft:bundle_contents".into(), fuzz_tag(rng, 2));
        }
        for key in PRIVATE_KEYS {
            if rng.chance(4) {
                patch.insert(key.into(), fuzz_tag(rng, 4));
            }
        }
    }
    patch
}

fn raw_ids(ids: &[StackId]) -> Vec<u64> {
    ids.iter().map(|id| id.raw()).collect()
}

fn scan_private(tag: &Tag, found: &mut Vec<String>) {
    match tag {
        Tag::Compound(compound) => {
            for (key, value) in compound {
                let key = key.to_string_lossy();
                if PRIVATE_KEYS.contains(&key.as_str()) {
                    found.push(key);
                }
                scan_private(value, found);
            }
        }
        Tag::List(list) => list.iter().for_each(|value| scan_private(value, found)),
        _ => {}
    }
}

/// What a reload of `stack`'s own save must give back.
fn assert_resaves_exactly(stack: &ItemStack, case: &dyn Fn() -> String) {
    let saved = stack.to_saved_nbt(&Definitions).unwrap();
    let reloaded = ItemStack::from_saved_nbt(&Definitions, &saved).unwrap();
    assert_eq!(&reloaded, stack, "{}", case());
    assert_eq!(reloaded.origin().raw(), stack.origin().raw(), "{}", case());
    let tracked = stack.origin().is_tracked() || stack.nested().iter().any(|id| id.is_tracked());
    if tracked {
        assert_eq!(
            raw_ids(reloaded.nested()),
            raw_ids(stack.nested()),
            "{}",
            case()
        );
    } else {
        assert!(reloaded.nested().is_empty(), "{}", case());
    }
    assert_eq!(
        reloaded.to_saved_nbt(&Definitions).unwrap(),
        saved,
        "{}",
        case()
    );
    assert_eq!(
        reloaded.to_nbt(&Definitions),
        stack.to_nbt(&Definitions),
        "{}",
        case()
    );
}

#[test]
fn fuzz_saved_nbt_never_trusts_a_malformed_sidecar() {
    let key = JavaString::from("horizon:provenance");
    let binding = JavaString::from("horizon:provenance_binding");
    let first = fuzz_env("ANTIDUPE_FUZZ_SEED", 1);
    let cases = fuzz_env("ANTIDUPE_FUZZ_STEPS", 4_000);
    let (mut loaded, mut identified, mut bound, mut refused) = (0, 0, 0, 0);
    for seed in first..first + 3 {
        let mut rng = FuzzRng(seed);
        for case in 0..cases {
            let mut value = fuzz_item(&mut rng, 0, false);
            match rng.below(10) {
                0 => {}
                1 => drop(value.insert(key.clone(), fuzz_tag(&mut rng, 3))),
                _ => {
                    let ids = (0..rng.below(8)).map(|_| fuzz_saved_id(&mut rng)).collect();
                    value.insert(key.clone(), Tag::LongArray(ids));
                }
            }
            match (rng.below(10), saved_child_binding(&value)) {
                (0..=4, Some(expected)) => drop(value.insert(binding.clone(), expected)),
                (5 | 6, _) => drop(value.insert(binding.clone(), fuzz_tag(&mut rng, 2))),
                _ => {}
            }
            if rng.chance(10) {
                value.insert(
                    "horizon:stack_id".into(),
                    Tag::Long(fuzz_saved_id(&mut rng)),
                );
            }
            let case = || format!("seed {seed} case {case}: {value:?}");

            let plain = ItemStack::from_nbt(&Definitions, &value);
            let stack = ItemStack::from_saved_nbt(&Definitions, &value);
            assert_eq!(plain.is_some(), stack.is_some(), "{}", case());
            let (Some(plain), Some(stack)) = (plain, stack) else {
                refused += 1;
                continue;
            };
            loaded += 1;
            // The sidecar never changes the stack's value or what vanilla data shows.
            assert_eq!(stack, plain, "{}", case());
            let wire = stack.to_nbt(&Definitions).unwrap();
            assert_eq!(
                Some(&wire),
                plain.to_nbt(&Definitions).as_ref(),
                "{}",
                case()
            );
            for private in PRIVATE_KEYS {
                assert!(!wire.contains_key(&JavaString::from(private)), "{}", case());
            }

            let ids = match value.get(&key) {
                Some(Tag::LongArray(ids)) => ids.as_slice(),
                _ => &[],
            };
            let mut seen = std::collections::HashSet::new();
            let valid = !ids.is_empty()
                && ids.iter().all(|&id| {
                    id == 0 || (StackId::from_raw(id as u64).seq() != 0 && seen.insert(id))
                });
            if !valid {
                assert!(!stack.origin().is_tracked(), "{}", case());
                assert!(stack.nested().is_empty(), "{}", case());
            } else {
                assert_eq!(stack.origin().raw(), ids[0] as u64, "{}", case());
                identified += u64::from(stack.origin().is_tracked());
                let children = saved_child_binding(&value);
                if ids.len() > 1 && children.is_some() && value.get(&binding) == children.as_ref() {
                    let nested: Vec<u64> = ids[1..].iter().map(|&id| id as u64).collect();
                    assert_eq!(raw_ids(stack.nested()), nested, "{}", case());
                    bound += 1;
                } else {
                    assert!(stack.nested().is_empty(), "{}", case());
                }
            }
            assert_resaves_exactly(&stack, &case);
        }
    }
    println!(
        "ANTIDUPE_NBT_FUZZ malformed seeds={first}..{} trees={} loaded={loaded} refused={refused} identified={identified} nested_bound={bound}",
        first + 3,
        cases * 3
    );
    assert!(loaded > 0 && refused > 0 && identified > 0 && bound > 0);
}

#[test]
#[ignore = "daily"]
fn fuzz_saved_nbt_round_trips_valid_stacks_and_leaks_nothing() {
    let first = fuzz_env("ANTIDUPE_FUZZ_SEED", 1);
    // These trees are deep: a tenth of the malformed count keeps an ordinary run short.
    let cases = fuzz_env("ANTIDUPE_FUZZ_STEPS", 4_000) / 10;
    let (mut nested_stacks, mut deepest, mut cleared) = (0, 0, 0);
    for seed in first..first + 3 {
        let mut rng = FuzzRng(seed);
        for case in 0..cases {
            let value = fuzz_item(&mut rng, 0, true);
            let mut stack = ItemStack::from_nbt(&Definitions, &value).unwrap();
            let mut next = 0;
            let mut id = |rng: &mut FuzzRng| {
                next += 1;
                if rng.chance(25) {
                    StackId::NONE
                } else {
                    StackId::new(rng.below(4096) as u16, next)
                }
            };
            stack.set_origin(id(&mut rng));
            let has_children = saved_child_binding(&stack.to_nbt(&Definitions).unwrap()).is_some();
            if has_children && rng.chance(80) {
                // The bridge decides whether the list fits the children; any length is kept.
                let nested: Vec<StackId> = (0..1 + rng.below(30)).map(|_| id(&mut rng)).collect();
                stack.set_nested(nested);
                nested_stacks += 1;
            }
            let case = || format!("seed {seed} case {case}: {value:?}");
            assert_resaves_exactly(&stack, &case);

            let wire = Tag::Compound(stack.to_nbt(&Definitions).unwrap());
            let mut found = Vec::new();
            scan_private(&wire, &mut found);
            assert!(found.is_empty(), "{found:?} leaked in {}", case());
            let mut depth = 0;
            let mut level = &wire;
            while let Some(child) = level.get("components").and_then(|patch| {
                patch
                    .get("minecraft:container")
                    .and_then(|slots| match slots {
                        Tag::List(slots) => slots.first()?.get("item"),
                        _ => None,
                    })
                    .or_else(|| match patch.get("minecraft:bundle_contents") {
                        Some(Tag::List(items)) => items.first(),
                        _ => None,
                    })
            }) {
                depth += 1;
                level = child;
            }
            deepest = deepest.max(depth);

            // Changed children make the positional IDs meaningless.
            if !stack.nested().is_empty() {
                let mut patch = stack.components().unwrap().as_nbt().clone();
                let key = ["minecraft:container", "minecraft:bundle_contents"]
                    .into_iter()
                    .map(JavaString::from)
                    .find(|key| patch.contains_key(key))
                    .unwrap();
                let Some(Tag::List(children)) = patch.get_mut(&key) else {
                    panic!("{}", case());
                };
                match rng.below(3) {
                    0 => children.clear(),
                    1 => children.push(Tag::Compound(fuzz_item(&mut rng, 30, true))),
                    _ => children.reverse(),
                }
                let unchanged = stack.components().unwrap().as_nbt().get(&key) == patch.get(&key);
                let origin = stack.origin().raw();
                stack.set_components(patch).unwrap();
                assert_eq!(stack.origin().raw(), origin, "{}", case());
                assert_eq!(stack.nested().is_empty(), !unchanged, "{}", case());
                cleared += u64::from(!unchanged);
                assert_resaves_exactly(&stack, &case);
            }
        }
    }
    println!(
        "ANTIDUPE_NBT_FUZZ valid seeds={first}..{} stacks={} with_nested_ids={nested_stacks} deepest={deepest} cleared={cleared}",
        first + 3,
        cases * 3
    );
    assert!(nested_stacks > 0 && deepest >= 20 && cleared > 0);
}
