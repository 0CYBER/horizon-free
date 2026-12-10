//! A seeded fuzz of `horizon:stack_id` in item NBT: kept exactly inside the disk scope, absent
//! from every other encoding. `ANTIDUPE_FUZZ_STEPS` sets the number of stacks per seed.
use super::*;
use crate::items::ItemStack;
use horizon_core::nbt::{Limits, NamedTag, read_named, write_named};
use horizon_core::provenance::with_disk_codec;

struct Rng(u64);

impl Rng {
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
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn stack(rng: &mut Rng, depth: usize, next: &mut u64) -> ItemStack {
    let deeper = depth < 14 && rng.below(100) < if depth < 2 { 75 } else { 92 };
    let item = match (deeper, rng.below(4)) {
        (true, 0 | 1) => "minecraft:shulker_box",
        (true, _) => "minecraft:bundle",
        (false, 0) => "minecraft:diamond_sword",
        (false, 1) => "minecraft:totem_of_undying",
        (false, _) => "minecraft:stone",
    };
    let count = if item == "minecraft:stone" {
        1 + rng.below(64) as u32
    } else {
        1
    };
    let mut stack = ItemStack::new(item, count);
    if rng.below(4) != 0 {
        *next += 1;
        stack.stack_id = StackId::new(rng.below(4096) as u16, *next);
    }
    if deeper {
        let children = 1 + rng.below(if depth < 2 { 3 } else { 1 });
        for slot in 0..children {
            let child = self::stack(rng, depth + 1, next);
            if item == "minecraft:bundle" {
                stack.data_mut().bundle_contents.push(child);
            } else {
                stack.data_mut().container.push((slot as u8 * 3, child));
            }
        }
    }
    stack
}

fn ids(stack: &ItemStack) -> Vec<u64> {
    let mut ids = Vec::new();
    stack.visit_provenance(&mut |id| ids.push(id.raw()));
    ids
}

fn private_keys(tag: &Tag) -> usize {
    match tag {
        Tag::Compound(compound) => compound
            .iter()
            .map(|(key, value)| {
                usize::from(key.to_string_lossy().starts_with("horizon:")) + private_keys(value)
            })
            .sum(),
        Tag::List(list) => list.iter().map(private_keys).sum(),
        _ => 0,
    }
}

fn binary(tag: Tag) -> Vec<u8> {
    write_named(
        &NamedTag {
            name: "item".into(),
            tag,
        },
        Limits::default(),
    )
    .unwrap()
}

#[test]
fn fuzz_stack_ids_survive_the_disk_scope_exactly_and_no_other_encoding() {
    let first = env("ANTIDUPE_FUZZ_SEED", 1);
    let cases = env("ANTIDUPE_FUZZ_STEPS", 400);
    let (mut tracked, mut deepest) = (0, 0);
    for seed in first..first + 3 {
        let mut rng = Rng(seed);
        for case in 0..cases {
            let mut next = 0;
            let stack = stack(&mut rng, 0, &mut next);
            let expected = ids(&stack);
            tracked += expected.iter().filter(|&&id| id != 0).count();
            deepest = deepest.max(expected.len());
            let context = || format!("seed {seed} case {case}: {stack:?}");

            let disk = with_disk_codec(|| item_to_nbt(&stack));
            let wire = item_to_nbt(&stack);
            assert_eq!(
                private_keys(&disk),
                expected.iter().filter(|&&id| id != 0).count(),
                "{}",
                context()
            );
            assert_eq!(private_keys(&wire), 0, "{}", context());

            let restored = with_disk_codec(|| item_from_nbt(&disk)).unwrap();
            assert_eq!(restored, stack, "{}", context());
            assert_eq!(ids(&restored), expected, "{}", context());
            assert_eq!(
                with_disk_codec(|| item_to_nbt(&restored)),
                disk,
                "{}",
                context()
            );

            // The save file's bytes, and the same bytes read by code outside the scope.
            let bytes = with_disk_codec(|| binary(item_to_nbt(&stack)));
            let (root, used) = read_named(&bytes, Limits::default()).unwrap();
            assert_eq!(used, bytes.len(), "{}", context());
            let reread = with_disk_codec(|| item_from_nbt(&root.tag)).unwrap();
            assert_eq!(ids(&reread), expected, "{}", context());
            let stripped = item_from_nbt(&root.tag).unwrap();
            assert!(ids(&stripped).iter().all(|&id| id == 0), "{}", context());
            assert_eq!(stripped, stack, "{}", context());
            assert_eq!(item_to_nbt(&stripped), wire, "{}", context());
            assert_eq!(
                with_disk_codec(|| item_to_nbt(&stripped)),
                wire,
                "{}",
                context()
            );

            let slots = [None, Some(stack.clone())];
            assert_eq!(private_keys(&encode_items(&slots)), 0, "{}", context());
            let saved = with_disk_codec(|| encode_items(&slots));
            let loaded = with_disk_codec(|| decode_items(Some(&saved), 2));
            assert_eq!(ids(loaded[1].as_ref().unwrap()), expected, "{}", context());
        }
    }
    println!(
        "ANTIDUPE_ITEM_NBT_FUZZ valid seeds={first}..{} stacks={} tracked_ids={tracked} most_ids_in_one_stack={deepest}",
        first + 3,
        cases * 3
    );
    assert!(tracked > 0 && deepest >= 12);
}

/// A saved item compound with a wrong `horizon:stack_id` somewhere: another type, a zero, a
/// zero sequence, or the same ID twice.
fn damaged(rng: &mut Rng, depth: usize) -> Tag {
    let mut entries = vec![
        (
            "id",
            match rng.below(8) {
                0 => Tag::Int(4),
                1 => string("Not An Id"),
                2 => string("minecraft:air"),
                3 => string("stone"),
                _ => string(["minecraft:shulker_box", "minecraft:bundle"][rng.below(2)]),
            },
        ),
        (
            "count",
            match rng.below(6) {
                0 => Tag::Int(0),
                1 => Tag::Int(-3),
                2 => Tag::Long(i64::MAX),
                3 => string("1"),
                _ => Tag::Int(1),
            },
        ),
    ];
    match rng.below(8) {
        0 => {}
        1 => entries.push((STACK_ID_NBT_KEY, Tag::Int(42))),
        2 => entries.push((STACK_ID_NBT_KEY, Tag::Long(0))),
        3 => entries.push((
            STACK_ID_NBT_KEY,
            Tag::Long(StackId::new(1 + rng.below(4095) as u16, 0).raw() as i64),
        )),
        4 => entries.push((STACK_ID_NBT_KEY, Tag::LongArray(vec![7, 7]))),
        5 => entries.push((STACK_ID_NBT_KEY, Tag::Long(-1))),
        // A handful of values, so that one tree repeats them.
        _ => entries.push((STACK_ID_NBT_KEY, Tag::Long(1 + rng.below(3) as i64))),
    }
    if depth < 10 && rng.below(100) < 85 {
        let children: Vec<Tag> = (0..1 + rng.below(if depth < 2 { 3 } else { 1 }))
            .map(|_| damaged(rng, depth + 1))
            .collect();
        let components = match rng.below(5) {
            0 => Tag::List(children),
            1 => Tag::compound([("minecraft:bundle_contents", Tag::List(children))]),
            2 => Tag::compound([(
                "minecraft:container",
                Tag::List(
                    children
                        .into_iter()
                        .map(|item| {
                            let slot =
                                [Tag::Int(300), Tag::Int(-1), string("0")][rng.below(3)].clone();
                            Tag::compound([("slot", slot), ("item", item)])
                        })
                        .collect(),
                ),
            )]),
            3 => Tag::compound([
                ("minecraft:container", Tag::Int(1)),
                ("minecraft:bundle_contents", Tag::List(children)),
                (STACK_ID_NBT_KEY, Tag::Long(9)),
            ]),
            _ => Tag::compound([(
                "minecraft:container",
                Tag::List(
                    children
                        .into_iter()
                        .enumerate()
                        .map(|(slot, item)| {
                            Tag::compound([("slot", Tag::Int(slot as i32)), ("item", item)])
                        })
                        .collect(),
                ),
            )]),
        };
        entries.push(("components", components));
    }
    Tag::compound(entries)
}

#[test]
fn fuzz_damaged_stack_ids_never_panic_and_never_leave_the_disk_scope() {
    let first = env("ANTIDUPE_FUZZ_SEED", 1);
    let cases = env("ANTIDUPE_FUZZ_STEPS", 400);
    let (mut read, mut refused) = (0, 0);
    for seed in first..first + 3 {
        let mut rng = Rng(seed);
        for case in 0..cases {
            let tag = damaged(&mut rng, 0);
            let context = || format!("seed {seed} case {case}: {tag:?}");
            let plain = item_from_nbt(&tag);
            let saved = with_disk_codec(|| item_from_nbt(&tag));
            assert_eq!(plain.is_some(), saved.is_some(), "{}", context());
            let (Some(plain), Some(saved)) = (plain, saved) else {
                refused += 1;
                continue;
            };
            read += 1;
            assert_eq!(plain, saved, "{}", context());
            assert!(ids(&plain).iter().all(|&id| id == 0), "{}", context());
            // An unknown component is kept as it came, whatever its name; the IDs the disk
            // scope read change nothing outside it.
            assert_eq!(item_to_nbt(&saved), item_to_nbt(&plain), "{}", context());
            // What the disk scope read is what it writes back, and reads again.
            let again = with_disk_codec(|| item_to_nbt(&saved));
            let reread = with_disk_codec(|| item_from_nbt(&again)).unwrap();
            assert_eq!(ids(&reread), ids(&saved), "{}", context());
            let _ = binary(again);
        }
    }
    println!(
        "ANTIDUPE_ITEM_NBT_FUZZ damaged seeds={first}..{} trees={} read={read} refused={refused}",
        first + 3,
        cases * 3
    );
    assert!(read > 0 && refused > 0);
}
