use super::*;
const BLOCKS: Strategy = Strategy::blocks(16);

/// A container whose palette keeps a value no cell uses, so its own storage is
/// not the saved form.
fn stale_palette() -> PalettedContainer {
    let mut palette = PalettedContainer::new(BLOCKS, 0);
    palette.set(1, 1);
    palette.set(2, 2);
    palette.set(2, 0);
    palette
}

#[test]
fn pack_nbt_keeps_a_copy_only_after_a_repeat_save_and_follows_unchanged_clones() {
    let mut palette = stale_palette();
    let budget = Arc::new(SavedPaletteBudget::new(1 << 20));
    let name = |id| Tag::Int(id as i32);

    // Lazy: nothing cached by the first save, which only marks the container.
    assert_eq!(budget.used(), 0);
    let base_heap = palette.heap_bytes();
    let first = palette.pack_nbt(Some(&budget), name);
    assert_eq!(budget.used(), 0);
    assert!(palette.saved_nbt.get().is_none());

    // The second save of the unchanged container earns the copy.
    assert_eq!(palette.pack_nbt(Some(&budget), name), first);
    let cached_charge = budget.used();
    assert!(cached_charge > 0);
    assert_eq!(palette.heap_bytes(), base_heap + cached_charge);
    let Some(Saved::Owned(entry)) = palette.saved_nbt.get() else {
        panic!("a repeat save keeps a copy");
    };
    let old = Arc::downgrade(entry);

    // An unchanged clone shares the entry without charging the budget again.
    let unchanged = palette.clone();
    assert_eq!(unchanged.pack_nbt(Some(&budget), name), first);
    let Some(Saved::Owned(shared)) = unchanged.saved_nbt.get() else {
        panic!("a clone shares the copy");
    };
    assert!(old.ptr_eq(&Arc::downgrade(shared)));
    assert_eq!(budget.used(), cached_charge);
    assert_eq!(budget.stats().hits, 1);

    // A no-op write keeps the cache; a real mutation invalidates it.
    palette.set(1, 1);
    assert!(palette.saved_nbt.get().is_some());
    palette.set(1, 2);
    assert!(palette.saved_nbt.get().is_none());
    assert_eq!(palette.heap_bytes(), base_heap);

    // The edit also forgets the first save: two more saves to earn a copy.
    let changed = palette.pack_nbt(Some(&budget), name);
    assert_ne!(first, changed);
    assert_eq!(changed, palette.pack_nbt(None, name));
    assert_eq!(budget.used(), cached_charge);
    assert_eq!(palette.pack_nbt(Some(&budget), name), changed);
    // Both old (held by `unchanged`) and new entries are charged until `unchanged` drops.
    assert!(budget.used() > cached_charge);
    drop(unchanged);
    assert!(old.upgrade().is_none());
    assert!(budget.used() > 0);

    // Cache hit re-resolves registry names at save time.
    assert_eq!(
        palette.pack_nbt(Some(&budget), |id| Tag::Long(i64::from(id) + 100)),
        palette.pack_nbt(None, |id| Tag::Long(i64::from(id) + 100))
    );

    drop(palette);
    assert_eq!(budget.used(), 0);
    let stats = budget.stats();
    assert_eq!(stats.admitted, 2);
    assert_eq!(stats.released, 2);
}

#[test]
fn a_container_that_is_already_the_saved_form_keeps_no_copy() {
    let budget = Arc::new(SavedPaletteBudget::new(1 << 20));
    let name = |id| Tag::Int(id as i32);
    let mut state = 0x2545_F491_4F6C_DD1D;
    // Distinct counts across bit widths, loaded in first-occurrence order.
    for distinct in [2u64, 3, 16, 17, 40, 200] {
        let values: Vec<u32> = (0..4096)
            .map(|i| {
                if (i as u64) < distinct {
                    i as u32
                } else {
                    (rng(&mut state) % distinct) as u32
                }
            })
            .collect();
        let mut container = PalettedContainer::from_values(BLOCKS, &values);
        let expected = container.pack_nbt(None, name);
        for _ in 0..3 {
            assert_eq!(
                container.pack_nbt(Some(&budget), name),
                expected,
                "{distinct}"
            );
        }
        assert!(
            matches!(container.saved_nbt.get(), Some(Saved::Resident)),
            "{distinct} values"
        );
        assert_eq!(budget.used(), 0);
        assert_eq!(container.heap_bytes(), container.storage_heap_bytes());

        // An edit leaves the form (a value written over, a new value) until saved again.
        let old = container.set(0, 3999);
        assert!(container.saved_nbt.get().is_none());
        assert_eq!(
            container.pack_nbt(Some(&budget), name),
            container.pack_nbt(None, name)
        );
        container.set(0, old);
        assert_eq!(
            container.pack_nbt(Some(&budget), name),
            container.pack_nbt(None, name)
        );
    }
    assert_eq!(budget.stats().admitted, 0);
    assert!(budget.stats().resident > 0);
    assert_eq!(budget.used(), 0);
}

#[test]
fn saved_form_detection_agrees_with_pack_under_random_edits() {
    let name = |id| Tag::Int(id as i32);
    let budget = Arc::new(SavedPaletteBudget::new(1 << 20));
    let mut state = 0x9E37_79B9_7F4A_7C15;
    for round in 0..300 {
        let distinct = 2 + rng(&mut state) % 40;
        let values: Vec<u32> = (0..4096)
            .map(|_| (rng(&mut state) % distinct) as u32)
            .collect();
        let mut container = PalettedContainer::from_values(BLOCKS, &values);
        for _ in 0..(rng(&mut state) % 6) {
            let i = (rng(&mut state) % 4096) as usize;
            container.set(i, (rng(&mut state) % (distinct + 3)) as u32);
        }
        // `pack` is the oracle: the container is the saved form exactly when
        // packing reproduces its palette and words.
        let packed = container.pack();
        let same = matches!(&container.palette, Palette::List(list) if *list == packed.palette)
            && packed.data.as_deref() == Some(container.words.as_slice())
            && packed.bits == container.bits;
        assert_eq!(container.resident_is_saved_form(), same, "round {round}");
        for _ in 0..3 {
            assert_eq!(
                container.pack_nbt(Some(&budget), name),
                container.pack_nbt(None, name),
                "round {round}"
            );
        }
    }
}

/// Once every palette entry was seen, whole words are checked at once: an ID past the palette is
/// found in every slot, at each biome width and in a block container's half-filled last word.
#[test]
fn an_id_past_the_palette_is_never_the_saved_form() {
    for (strategy, distinct, bits) in [
        (BIOMES, 2u32, 1u32),
        (BIOMES, 3, 2),
        (BIOMES, 4, 2),
        (BIOMES, 5, 3),
        (BIOMES, 7, 3),
        (BLOCKS, 9, 4),
        (BLOCKS, 17, 5),
    ] {
        let entries = strategy.entries() as u32;
        let values: Vec<u32> = (0..entries).map(|i| i % distinct).collect();
        let mut container = PalettedContainer::from_values(strategy, &values);
        let packed = container.pack();
        assert_eq!(u32::from(container.bits), bits);
        assert_eq!(packed.data.as_deref(), Some(container.words.as_slice()));
        assert!(container.resident_is_saved_form(), "{distinct} values");
        if distinct == 1 << bits {
            continue;
        }
        let per = 64 / bits;
        for i in distinct..entries {
            let (word, shift) = ((i / per) as usize, i % per * bits);
            let whole = container.words[word];
            for id in [distinct, (1 << bits) - 1] {
                let slot = ((1u64 << bits) - 1) << shift;
                container.words[word] = whole & !slot | u64::from(id) << shift;
                assert!(
                    !container.resident_is_saved_form(),
                    "ID {id} of {distinct} in slot {i}"
                );
            }
            container.words[word] = whole;
        }
    }
}

#[test]
fn heap_bytes_counts_a_shared_cached_palette_once_across_clones() {
    let palette = stale_palette();
    let base_heap = palette.heap_bytes();
    let budget = Arc::new(SavedPaletteBudget::new(1 << 20));
    palette.pack_nbt(Some(&budget), |id| Tag::Int(id as i32));
    palette.pack_nbt(Some(&budget), |id| Tag::Int(id as i32));
    let charge = budget.used();
    assert!(charge > 0);
    let clones = [palette.clone(), palette.clone(), palette.clone()];
    let cached: usize = std::iter::once(&palette)
        .chain(&clones)
        .map(|holder| holder.heap_bytes() - holder.storage_heap_bytes())
        .sum();
    // Four holders: the entry counts once, not four times (less the rounding).
    assert!(
        cached <= charge && cached + 4 > charge,
        "{cached} of {charge}"
    );
    drop(clones);
    assert_eq!(palette.heap_bytes(), base_heap + charge);
}

#[test]
fn resident_palettes_stay_exact_or_within_one_growth_block_of_their_len() {
    let capacity = |c: &PalettedContainer| match &c.palette {
        Palette::List(list) => (list.len(), list.capacity()),
        _ => panic!("expected a list palette"),
    };

    // Bulk builds store the palette exact: 200 distinct values at 8 bits are
    // 512 words (4096 B) plus 200 palette entries (800 B), not the doubling
    // capacity push-growth would leave behind.
    let values: Vec<u32> = (0..4096).map(|i| 1000 + (i as u32 * 37) % 200).collect();
    let bulk = PalettedContainer::from_values(BLOCKS, &values);
    assert_eq!(capacity(&bulk), (200, 200));
    assert_eq!(bulk.heap_bytes(), 4896);

    // Growth under `set` reserves one block at a time, so the slack stays
    // under one block instead of doubling up to the palette length.
    let mut built = PalettedContainer::new(BLOCKS, 7);
    for i in 0..200u32 {
        built.set(i as usize, 1000 + i);
    }
    let (len, cap) = capacity(&built);
    assert_eq!(len, 201);
    assert!(
        cap - len < PALETTE_GROWTH_BLOCK,
        "{len} entries in {cap} capacity"
    );

    // A resize that drops stale palette entries stores the rebuilt palette
    // exact, not at the reserved bound.
    let mut stale = PalettedContainer::new(BLOCKS, 0);
    stale.set(1, 1);
    stale.set(2, 2);
    stale.set(2, 0);
    for i in 0..13u32 {
        stale.set(3 + i as usize, 10 + i);
    }
    stale.set(0, 999);
    assert_eq!(capacity(&stale), (16, 16));
}

#[test]
fn pack_nbt_uniform_and_collapsed_sections_bypass_cache() {
    let budget = Arc::new(SavedPaletteBudget::new(1 << 20));
    let name = |id| Tag::Int(id as i32);

    let single = PalettedContainer::new(BLOCKS, 5);
    let mut collapsed = PalettedContainer::new(BLOCKS, 5);
    collapsed.set(100, 9);
    collapsed.set(100, 5);
    let global = global_uniform(3000);

    for container in [&single, &collapsed, &global] {
        for _ in 0..3 {
            assert_eq!(
                container.pack_nbt(Some(&budget), name),
                container.pack_nbt(None, name)
            );
        }
        assert!(container.saved_nbt.get().is_none());
        assert_eq!(budget.used(), 0);
    }
}

#[test]
fn pack_nbt_budget_cap_and_retry_after_drop() {
    let name = |id| Tag::Int(id as i32);
    let mut words = vec![0; storage_len(4, BLOCKS.entries())];
    words[0] = 0x10;
    // The third palette entry is unused, so the words are not the saved form.
    let load = || PalettedContainer::from_packed(BLOCKS, vec![3, 4, 5], Some(&words)).unwrap();
    let first = load();
    let second = load();
    let budget = Arc::new(SavedPaletteBudget::new(3000));
    let save_twice = |container: &PalettedContainer| {
        let tag = container.pack_nbt(Some(&budget), name);
        assert_eq!(container.pack_nbt(Some(&budget), name), tag);
        tag
    };
    assert_eq!(budget.used(), 0);
    assert!(first.saved_nbt.get().is_none());

    let expected = save_twice(&first);
    assert!(first.saved_nbt.get().is_some());
    assert!(budget.used() <= budget.limit());

    // Over cap: packs identically without admitting into the cache.
    assert_eq!(save_twice(&second), expected);
    assert!(second.saved_nbt.get().is_none());
    assert_eq!(budget.stats().rejected, 1);

    // Dropping the first owner frees its budget so the second can be admitted.
    drop(first);
    assert_eq!(budget.used(), 0);
    assert_eq!(second.pack_nbt(Some(&budget), name), expected);
    assert!(second.saved_nbt.get().is_some());
    drop(second);
    assert_eq!(budget.used(), 0);
}

#[test]
fn duplicate_palette_values_are_not_the_saved_form() {
    let name = |id| Tag::Int(id as i32);
    let budget = Arc::new(SavedPaletteBudget::new(1 << 20));
    let mut words = vec![0; storage_len(4, BLOCKS.entries())];
    // Indices 0,0,0,1,0,...: both entries used, in first-use order.
    words[0] = 0x10;
    // Two saved names resolved to the same id: `pack` writes one entry and
    // no data, so the resident words are not the saved form.
    let duplicate = PalettedContainer::from_packed(BLOCKS, vec![3, 3], Some(&words))
        .expect("duplicate palette loads");
    assert!(!duplicate.resident_is_saved_form());
    assert_eq!(
        duplicate.pack_nbt(Some(&budget), name),
        duplicate.pack_nbt(None, name),
        "duplicate values fall back to packing"
    );
    assert_eq!(budget.stats().resident, 0);

    // The same words with distinct values are the saved form and keep the
    // resident fast path.
    let distinct = PalettedContainer::from_packed(BLOCKS, vec![3, 4], Some(&words))
        .expect("distinct palette loads");
    assert!(distinct.resident_is_saved_form());
    assert_eq!(
        distinct.pack_nbt(Some(&budget), name),
        distinct.pack_nbt(None, name)
    );
    assert!(matches!(distinct.saved_nbt.get(), Some(Saved::Resident)));
    assert_eq!(budget.stats().resident, 1);
    assert_eq!(budget.used(), 0);
}

/// Words holding `ids` at `bits` each, zero padding.
fn raw_words(bits: u8, ids: &[u32]) -> Vec<u64> {
    let per = 64 / usize::from(bits);
    ids.chunks(per)
        .map(|chunk| {
            chunk.iter().enumerate().fold(0u64, |word, (i, &id)| {
                word | u64::from(id) << (i * usize::from(bits))
            })
        })
        .collect()
}

#[test]
fn pack_dedupes_duplicate_palette_values() {
    // Two resident ids naming one value: the canonical saved palette keeps
    // the value once, in first-use order, whatever ids the cells carried.
    let alternating: Vec<u32> = (0..4096).map(|i| (i % 2) as u32).collect();
    let dup = PalettedContainer::from_packed(BLOCKS, vec![7, 7], Some(&raw_words(4, &alternating)))
        .expect("duplicate palette loads");
    assert_eq!(
        dup.pack(),
        Packed {
            palette: vec![7],
            bits: 0,
            data: None,
        },
        "every value is 7, so the saved form is a single entry with no data"
    );
    let cycling: Vec<u32> = (0..4096).map(|i| (i % 3) as u32).collect();
    let dup = PalettedContainer::from_packed(BLOCKS, vec![7, 7, 11], Some(&raw_words(4, &cycling)))
        .expect("duplicate palette loads");
    let want_ids: Vec<u32> = cycling.iter().map(|&id| u32::from(id == 2)).collect();
    assert_eq!(
        dup.pack(),
        Packed {
            palette: vec![7, 11],
            bits: 4,
            data: Some(raw_words(4, &want_ids)),
        }
    );
}

#[test]
fn pack_repacks_dirty_padding_instead_of_cloning_words() {
    // 5-bit words hold 12 entries in 60 bits; the top 4 bits of every full
    // word (and the tail of the last) are padding the saved form zeroes.
    // A resident container carrying bits there must be re-packed, not cloned.
    let ids: Vec<u32> = (0..4096).map(|i| (i % 17) as u32).collect();
    let palette: Vec<u32> = (0..17).map(|k| 100 + k).collect();
    let mut words = raw_words(5, &ids);
    // Only full words are dirty; the last word is clean, so a check of the
    // final word alone would still clone these words verbatim.
    for word in &mut words[..341] {
        *word |= 0xF000_0000_0000_0000;
    }
    let dirty = PalettedContainer::from_packed(BLOCKS, palette.clone(), Some(&words))
        .expect("dirty padding loads");
    assert_eq!(
        dirty.pack(),
        Packed {
            palette,
            bits: 5,
            data: Some(raw_words(5, &ids)),
        },
        "padding bits are cleared, entries unchanged"
    );
}

#[test]
fn pack_nbt_matches_pack_across_cases_and_isolates_budgets() {
    let budget_a = Arc::new(SavedPaletteBudget::new(1 << 20));
    let budget_b = Arc::new(SavedPaletteBudget::new(1 << 20));
    let name = |id| Tag::Int(id as i32);
    for (label, container) in pack_cases() {
        let uncached = container.pack_nbt(None, name);
        let first_a = container.pack_nbt(Some(&budget_a), name);
        container.pack_nbt(Some(&budget_a), name);
        let hit_a = container.pack_nbt(Some(&budget_a), name);
        let other_b = container.pack_nbt(Some(&budget_b), name);
        assert_eq!(first_a, uncached, "{label}: first cached save");
        assert_eq!(hit_a, uncached, "{label}: repeated cached save");
        assert_eq!(other_b, uncached, "{label}: isolated budget save");
        assert_eq!(budget_b.used(), 0, "{label}: second budget unaffected");
    }
    assert_eq!(budget_a.used(), 0);
}
const BIOMES: Strategy = Strategy::biomes(7);

#[test]
fn locate_matches_division_for_every_width() {
    for bits in 1..=32u8 {
        let per = 64 / usize::from(bits);
        for i in 0..4096 {
            let expected = (i / per, ((i % per) * usize::from(bits)) as u32);
            assert_eq!(locate(bits, i), expected, "{bits} bits, entry {i}");
        }
    }
}
fn rng(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}
#[test]
fn runs_read_the_stored_values() {
    /// The rows a mesher's border asks for; the cells between the runs are left alone.
    fn rows<const W: usize>(container: &PalettedContainer, values: &[u32], start: usize) {
        for rows in [1, 2, 16] {
            let mut out = vec![u32::MAX; rows * 20];
            container.get_rows::<W>(start, rows, &mut out, 20);
            for (i, &cell) in out.iter().enumerate() {
                let (row, x) = (i / 20, i % 20);
                let expected = match x < W {
                    true => values[start + row * 16 + x],
                    false => u32::MAX,
                };
                assert_eq!(
                    cell, expected,
                    "{W} of {rows} rows from {start}: {row}, {x}"
                );
            }
        }
    }
    let mut state = 0x9E37_79B9_7F4A_7C15;
    // One value, list palettes of every width, and the global palette.
    for distinct in [1u64, 5, 30, 60, 120, 250, 3000] {
        let values: Vec<u32> = (0..4096)
            .map(|_| (rng(&mut state) % distinct) as u32)
            .collect();
        let container = PalettedContainer::from_values(BLOCKS, &values);
        for layer in (0..4096).step_by(256) {
            rows::<16>(&container, &values, layer);
            rows::<2>(&container, &values, layer);
            rows::<2>(&container, &values, layer + 14);
        }
        for start in 0..4095 {
            let mut pair = [u32::MAX; 2];
            container.get_run(start, &mut pair);
            assert_eq!(pair, values[start..start + 2]);
        }
        for _ in 0..200 {
            let start = (rng(&mut state) % 4096) as usize;
            let len = (rng(&mut state) % 20) as usize;
            let len = len.min(4096 - start);
            let mut run = vec![u32::MAX; len];
            container.get_run(start, &mut run);
            assert_eq!(
                run,
                values[start..start + len],
                "{distinct} values, {start}+{len}"
            );
        }
    }
}
#[test]
fn four_bit_fast_paths_match_get() {
    let mut state = 0x517C_C1B7_2722_0A95;
    // Both minimal (2 values) and full (16 values) 4-bit palettes, plus 5-bit and single.
    for (distinct, expected_bits) in [(1usize, 0u8), (2, 4), (16, 4), (20, 5)] {
        let values: Vec<u32> = (0..4096)
            .map(|i| {
                let slot = if i < distinct {
                    i
                } else {
                    (rng(&mut state) as usize) % distinct
                };
                100 + slot as u32 * 7
            })
            .collect();
        let container = PalettedContainer::from_values(BLOCKS, &values);
        assert_eq!(
            container.bits(),
            expected_bits,
            "{distinct} distinct values"
        );

        let mut unpacked = vec![u32::MAX; 4096];
        container.unpack(&mut unpacked);
        assert_eq!(unpacked, values, "unpack ({distinct} values)");

        // Every 16-aligned 16-entry row hits the 4-bit `get_run` fast path.
        for row in 0..256 {
            let start = row * 16;
            let mut buf = [u32::MAX; 16];
            container.get_run(start, &mut buf);
            assert_eq!(
                buf,
                values[start..start + 16],
                "aligned 16-run at {start} ({distinct} values)"
            );
        }

        // Unaligned 16-entry runs and non-16 lengths at aligned starts stay exact.
        for (start, len) in [
            (1, 16),
            (15, 16),
            (17, 16),
            (4079, 16),
            (0, 0),
            (0, 1),
            (0, 15),
            (16, 17),
            (32, 32),
        ] {
            let mut buf = vec![u32::MAX; len];
            container.get_run(start, &mut buf);
            assert_eq!(
                buf,
                values[start..start + len],
                "run {start}+{len} ({distinct} values)"
            );
        }
    }
}
#[test]
fn containers_stored_alike_are_the_same() {
    let values: Vec<u32> = (0..4096).map(|i| (i % 7) as u32).collect();
    let a = PalettedContainer::from_values(BLOCKS, &values);
    assert!(a.same_storage(&a.clone()));
    let mut b = a.clone();
    b.set(100, 3);
    assert!(!a.same_storage(&b));
    assert!(PalettedContainer::new(BLOCKS, 5).same_storage(&PalettedContainer::new(BLOCKS, 5)));
    assert!(!PalettedContainer::new(BLOCKS, 5).same_storage(&PalettedContainer::new(BLOCKS, 6)));
}
#[test]
fn grows_through_vanilla_widths() {
    let mut c = PalettedContainer::new(BLOCKS, 0);
    assert_eq!((c.bits(), c.palette_len()), (0, 1));
    let mut expected = Vec::new();
    for n in 1..=300u32 {
        c.set(n as usize, n);
        expected.push(match n + 1 {
            2..=16 => 4,
            17..=32 => 5,
            33..=64 => 6,
            65..=128 => 7,
            129..=256 => 8,
            _ => 16,
        });
        assert_eq!(c.bits(), *expected.last().unwrap(), "after {n} values");
    }
    assert!(c.is_global());
    for n in 1..=300u32 {
        assert_eq!(c.get(n as usize), n);
    }
    let mut b = PalettedContainer::new(BIOMES, 3);
    for n in 1..=9u32 {
        b.set(n as usize, n + 3);
        let want = match n + 1 {
            2 => 1,
            3..=4 => 2,
            5..=8 => 3,
            _ => 7,
        };
        assert_eq!(b.bits(), want, "after {n} biomes");
    }
}
#[test]
fn get_reads_every_entry_at_every_specialised_width() {
    // Every width `raw` decodes with a compile-time constant, list and global
    // alike, checked against the plain values the container was built from.
    let mut state = 0x243F_6A88_85A3_08D3;
    for (strategy, distinct, want_bits) in [
        (BIOMES, 2usize, 1u8),
        (BIOMES, 3, 2),
        (BIOMES, 5, 3),
        (BLOCKS, 2, 4),
        (BLOCKS, 17, 5),
        (BLOCKS, 33, 6),
        (BLOCKS, 65, 7),
        (BLOCKS, 129, 8),
        (Strategy::blocks(15), 300, 15),
        (BLOCKS, 300, 16),
    ] {
        let values: Vec<u32> = (0..strategy.entries())
            .map(|i| {
                let slot = if i < distinct {
                    i
                } else {
                    (rng(&mut state) as usize) % distinct
                };
                slot as u32 * 3 + 1
            })
            .collect();
        let container = PalettedContainer::from_values(strategy, &values);
        assert_eq!(container.bits(), want_bits, "{distinct} distinct values");
        for (i, &want) in values.iter().enumerate() {
            assert_eq!(container.get(i), want, "{want_bits} bits, entry {i}");
        }
    }
}
#[test]
fn matches_a_plain_array_under_random_edits() {
    for (strategy, distinct) in [(BLOCKS, 700u64), (BLOCKS, 12), (BIOMES, 9), (BIOMES, 3)] {
        let entries = strategy.entries();
        let mut state = 0x1234_5678_9ABC_DEF1u64;
        let mut c = PalettedContainer::new(strategy, 5);
        let mut plain = vec![5u32; entries];
        for _ in 0..20_000 {
            let r = rng(&mut state);
            let i = (r % entries as u64) as usize;
            let v = ((r >> 20) % distinct) as u32 * 7;
            assert_eq!(c.set(i, v), plain[i]);
            plain[i] = v;
        }
        let mut out = vec![0; entries];
        c.unpack(&mut out);
        assert_eq!(out, plain);
        for (i, &v) in plain.iter().enumerate() {
            assert_eq!(c.get(i), v);
        }
        let packed = c.pack();
        let loaded = PalettedContainer::from_packed(
            strategy,
            packed.palette.clone(),
            packed.data.as_deref(),
        )
        .unwrap();
        assert_eq!(loaded, c);
        assert_eq!(loaded.pack(), packed);
        let again = PalettedContainer::from_values(strategy, &plain);
        assert_eq!(again, c);
        assert_eq!(again.pack(), packed);
        let (bits, palette, words) = c.to_wire();
        let wire = PalettedContainer::from_wire(strategy, bits, palette, words.to_vec()).unwrap();
        assert_eq!(wire, c);
        for wanted in [0, 7, 14, 35, 7 * 699, 5] {
            assert_eq!(
                c.has(|v| v == wanted || v == wanted + 7),
                plain.iter().any(|&v| v == wanted || v == wanted + 7),
                "has {wanted} in {distinct} values"
            );
        }
    }
}
#[test]
fn has_matches_a_scan_at_every_width() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for (strategy, distinct) in [
        (BLOCKS, 2u32),
        (BLOCKS, 3),
        (BLOCKS, 17),
        (BLOCKS, 33),
        (BLOCKS, 65),
        (BLOCKS, 129),
        (BIOMES, 2),
        (BIOMES, 3),
        (BIOMES, 5),
    ] {
        let entries = strategy.entries();
        let mut c = PalettedContainer::new(strategy, 0);
        let mut plain = vec![0u32; entries];
        for i in 0..entries {
            let v = (rng(&mut state) % u64::from(distinct)) as u32;
            c.set(i, v);
            plain[i] = v;
        }
        // Take some values away again (stale entries), the last index too.
        for gone in [0, 1, distinct - 1] {
            for i in 0..entries {
                if plain[i] == gone {
                    c.set(i, distinct);
                    plain[i] = distinct;
                }
            }
            for m in [3, 5, 7] {
                let hit = |v: u32| v % m == gone % m;
                assert_eq!(c.has(hit), plain.iter().any(|&v| hit(v)));
            }
            for wanted in 0..=distinct {
                for other in [wanted, wanted + 1, wanted + 2, wanted + 3, wanted + 4] {
                    let hit = |v: u32| v == wanted || v == other;
                    assert_eq!(
                        c.has(hit),
                        plain.iter().any(|&v| hit(v)),
                        "{distinct} values, {wanted}/{other}, without {gone}"
                    );
                }
            }
        }
    }
}
#[test]
fn has_ignores_stale_palette_entries() {
    let mut c = PalettedContainer::new(BLOCKS, 0);
    assert!(c.has(|v| v == 0) && !c.has(|v| v == 3));
    c.set(4095, 3);
    assert!(c.has(|v| v == 3));
    c.set(4095, 0);
    assert!(c.maybe_has(|v| v == 3) && !c.has(|v| v == 3));
    for v in 1..=300 {
        c.set(v as usize, v);
    }
    assert!(c.is_global() && c.has(|v| v == 300));
    c.set(300, 0);
    assert!(c.maybe_has(|v| v == 300) && !c.has(|v| v == 300));
}
#[test]
fn uniform_detection_ignores_stale_palette_entries() {
    let mut c = PalettedContainer::new(BLOCKS, 0);
    c.set(10, 3);
    assert!(!c.is_uniform(0));
    c.set(10, 0);
    assert!(c.palette_len() == 2 && c.is_uniform(0) && c.uniform() == Some(0));
    assert!(!c.is_uniform(3));
    for i in 0..4096 {
        c.set(i, 3);
    }
    assert_eq!(c.uniform(), Some(3));
}
#[test]
fn rejects_malformed_wire_data() {
    assert!(PalettedContainer::from_wire(BLOCKS, 4, vec![1, 2], vec![0; 255]).is_err());
    assert!(PalettedContainer::from_wire(BLOCKS, 4, vec![1, 2], vec![0x3333; 256]).is_err());
    assert!(PalettedContainer::from_wire(BLOCKS, 4, vec![], vec![0; 256]).is_err());
    assert!(PalettedContainer::from_wire(BLOCKS, 0, vec![1, 2], vec![]).is_err());
    assert!(PalettedContainer::from_wire(BIOMES, 2, vec![1, 2, 3, 4, 5], vec![0; 4]).is_err());
    assert!(PalettedContainer::from_wire(BLOCKS, 0, vec![9], vec![]).is_ok());
}
/// Every word of every width against the entry-at-a-time scan, over
/// valid data, a bad entry anywhere in a word, garbage only in a word's
/// padding fields, and the last word's padding set to all ones: the same
/// verdict, and the first offending entry named as before.
#[test]
#[ignore = "daily"]
fn index_check_matches_an_entry_by_entry_scan() {
    fn scan(strategy: Strategy, bits: u8, len: usize, words: &[u64]) -> Result<(), u32> {
        let per = 64 / usize::from(bits);
        for i in 0..strategy.entries() {
            if i / per >= words.len() {
                break;
            }
            let index = read(words, bits, i);
            if index as usize >= len {
                return Err(index);
            }
        }
        Ok(())
    }
    fn compare(strategy: Strategy, bits: u8, len: usize, words: &[u64], what: &str) {
        let container = PalettedContainer {
            strategy,
            bits,
            palette: Palette::List((0..len as u32).collect()),
            words: words.to_vec(),
            packed: None,
            identity: Identity::default(),
            saved_nbt: OnceLock::new(),
            packed_once: Seen::default(),
        };
        match (container.check_indices(), scan(strategy, bits, len, words)) {
            (Ok(()), Ok(())) => {}
            (Err(PaletteError::BadIndex { index, palette }), Err(first)) => {
                assert_eq!((index, palette), (first, len), "{what}");
            }
            (a, b) => panic!("{what}: {a:?} vs {b:?}"),
        }
    }
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    for strategy in [BLOCKS, BIOMES] {
        let entries = strategy.entries();
        let max_len = match strategy.kind {
            Kind::Blocks | Kind::BlockBiomes => 256,
            Kind::Biomes => 8,
        };
        for len in 2..=max_len {
            let bits = match strategy.config(ceil_log2(len)) {
                Config::List(bits) => bits,
                _ => unreachable!("{len} entries in a single-value palette"),
            };
            let per = 64 / usize::from(bits);
            let words_len = storage_len(bits, entries);
            let valid = pack_words(bits, entries, (0..entries).map(|i| (i % len) as u32));
            let name = format!("{len} entries, {bits} bits");
            compare(strategy, bits, len, &valid, &name);
            if len == 1 << bits {
                // No field can hold an index past the palette.
                continue;
            }
            let top = mask(bits) as usize;
            // A bad entry in the first, a middle and the last field of a
            // word, and in the container's last entry.
            for at in [0, per / 2, per - 1, entries / 2, entries - 1] {
                let mut bad = valid.clone();
                let index = (len + (rng(&mut state) % 7) as usize).min(top);
                write(&mut bad, bits, at, index as u32);
                compare(strategy, bits, len, &bad, &format!("{name}, bad at {at}"));
            }
            // Garbage in the last word's padding fields only.
            let rest = entries - (words_len - 1) * per;
            if rest < per {
                let mut padded = valid.clone();
                padded[words_len - 1] |= u64::MAX << (rest * usize::from(bits));
                compare(strategy, bits, len, &padded, &format!("{name}, padding"));
            }
            // A whole random word, every field drawn from `0..=len`.
            for _ in 0..64 {
                let mut words = valid.clone();
                let word = (rng(&mut state) % words_len as u64) as usize;
                words[word] = 0;
                for field in 0..per {
                    let index = (rng(&mut state) % (len as u64 + 1)).min(top as u64);
                    words[word] |= index << (field * usize::from(bits));
                }
                compare(
                    strategy,
                    bits,
                    len,
                    &words,
                    &format!("{name}, random word {word}"),
                );
            }
        }
    }
}
#[test]
fn saved_validation_matches_entrywise_reference() {
    // Keep the previous loader as an independent entry-at-a-time reference:
    // errors, resident palette order and unused storage bits must all agree.
    fn reference(
        strategy: Strategy,
        palette: Vec<u32>,
        data: Option<&[u64]>,
    ) -> Result<PalettedContainer, PaletteError> {
        if palette.is_empty() {
            return Err(PaletteError::BadPalette { len: 0 });
        }
        let config = strategy.config(ceil_log2(palette.len()));
        let entries = strategy.entries();
        let bits = match config {
            Config::Single => return Ok(PalettedContainer::new(strategy, palette[0])),
            Config::List(bits) => bits,
            Config::Global => ceil_log2(palette.len()),
        };
        let expected = storage_len(bits, entries);
        let data = data.ok_or(PaletteError::BadStorage {
            expected,
            actual: 0,
        })?;
        if data.len() != expected {
            return Err(PaletteError::BadStorage {
                expected,
                actual: data.len(),
            });
        }
        let mut ids = Vec::with_capacity(entries);
        for i in 0..entries {
            let index = read(data, bits, i);
            if index as usize >= palette.len() {
                return Err(PaletteError::BadIndex {
                    index,
                    palette: palette.len(),
                });
            }
            ids.push(index);
        }
        Ok(match config {
            Config::List(bits) => PalettedContainer {
                strategy,
                bits,
                palette: Palette::List(palette),
                words: data.to_vec(),
                packed: None,
                identity: Identity::default(),
                saved_nbt: OnceLock::new(),
                packed_once: Seen::default(),
            },
            _ => PalettedContainer::build(strategy, palette, &ids),
        })
    }
    fn compare(strategy: Strategy, palette: &[u32], data: Option<&[u64]>) {
        let expected = reference(strategy, palette.to_vec(), data);
        for actual in [
            PalettedContainer::from_packed(strategy, palette.to_vec(), data),
            PalettedContainer::from_packed_owned(
                strategy,
                palette.to_vec(),
                data.map(<[_]>::to_vec),
            ),
        ] {
            match (&actual, &expected) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a.strategy, b.strategy);
                    assert_eq!(a.bits, b.bits);
                    assert_eq!(a.palette, b.palette);
                    assert_eq!(a.words, b.words);
                }
                (Err(a), Err(b)) => assert_eq!(a, b),
                (a, b) => panic!("loader disagreement: {a:?} vs {b:?}"),
            }
        }
    }
    for strategy in [BLOCKS, BIOMES] {
        for len in [
            0, 1, 2, 3, 4, 5, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256,
            257, 511, 512, 513, 1023, 1024, 1025, 2047, 2048, 2049, 4096, 4097,
        ] {
            let palette: Vec<u32> = (0..len).map(|i| (i as u32 * 7) % 127).collect();
            compare(strategy, &palette, None);
            compare(strategy, &palette, Some(&[]));
            if len <= 1 {
                compare(strategy, &palette, Some(&[u64::MAX]));
                continue;
            }
            let bits = match strategy.config(ceil_log2(len)) {
                Config::List(bits) => bits,
                _ => ceil_log2(len),
            };
            let entries = strategy.entries();
            let mut words = pack_words(bits, entries, (0..entries).map(|i| (i % len) as u32));
            compare(strategy, &palette, Some(&words));
            compare(strategy, &palette, Some(&words[..words.len() - 1]));
            // Nonzero padding in every word and in the final partial word
            // is legal and must be preserved by resident list palettes.
            let per = 64 / usize::from(bits);
            for (word, positions) in words.iter_mut().zip((0..entries).step_by(per)) {
                let used = (entries - positions).min(per) * usize::from(bits);
                if used < 64 {
                    *word |= u64::MAX << used;
                }
            }
            compare(strategy, &palette, Some(&words));
            if len < 1usize << bits {
                for i in [0, per - 1, per, entries / 2, entries - 1] {
                    let mut invalid = words.clone();
                    write(&mut invalid, bits, i, len as u32);
                    // A second invalid entry verifies first-error ordering.
                    write(&mut invalid, bits, entries - 1, mask(bits) as u32);
                    compare(strategy, &palette, Some(&invalid));
                }
            }
        }
    }
}
#[test]
fn division_magic_is_exact() {
    for bits in 1..=32u8 {
        let per = 64 / usize::from(bits);
        for i in 0..4096usize {
            assert_eq!(locate(bits, i).0, i / per, "bits {bits} index {i}");
        }
    }
}

/// The pre-optimization `unpack`, kept to compare against in the benchmark.
fn baseline_unpack(c: &PalettedContainer, out: &mut [u32]) {
    match &c.palette {
        Palette::Single(value) => out.fill(*value),
        palette => {
            let bits = usize::from(c.bits);
            let per = 64 / bits;
            let m = mask(c.bits);
            for (chunk, &word) in out.chunks_mut(per).zip(&c.words) {
                for (slot, cell) in chunk.iter_mut().enumerate() {
                    let id = ((word >> (slot * bits)) & m) as u32;
                    *cell = match palette {
                        Palette::List(list) => list[id as usize],
                        _ => id,
                    };
                }
            }
        }
    }
}

/// `unpack` against the pre-optimization implementation, for a list palette
/// and the global palette. The result is checked before timing; 25 measured
/// rounds alternate order and report the median and best microsecond-per-call.
#[test]
#[ignore = "microbenchmark; run with --ignored --nocapture"]
fn benchmark_unpack() {
    use std::{hint::black_box, time::Instant};
    let values: Vec<u32> = (0..4096).map(|i| (i % 12) as u32).collect();
    let list = PalettedContainer::from_values(BLOCKS, &values);
    let global = PalettedContainer::from_values(
        BLOCKS,
        &(0..4096).map(|i| (i * 3) as u32).collect::<Vec<_>>(),
    );
    for (name, container) in [("list", &list), ("global", &global)] {
        let mut expected = vec![0u32; 4096];
        baseline_unpack(container, &mut expected);
        let mut out = vec![0u32; 4096];
        container.unpack(&mut out);
        assert_eq!(expected, out, "unpack {name} differs");
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..25 {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let started = Instant::now();
                for _ in 0..2000 {
                    if optimized {
                        container.unpack(black_box(&mut out));
                    } else {
                        baseline_unpack(black_box(container), black_box(&mut out));
                    }
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e6 / 2000.0);
                }
            }
        }
        for values in &mut times {
            values.sort_by(f64::total_cmp);
        }
        let median = |v: &[f64]| v[v.len() / 2];
        println!(
            "unpack {name} median: baseline {:.3} us optimized {:.3} us speedup {:.3}x",
            median(&times[0]),
            median(&times[1]),
            median(&times[0]) / median(&times[1])
        );
        println!(
            "unpack {name} best:   baseline {:.3} us optimized {:.3} us speedup {:.3}x",
            times[0][0],
            times[1][0],
            times[0][0] / times[1][0]
        );
    }
}

/// The pre-optimization `palette_ids` (scan, then a SipHash map), kept to
/// compare against.
fn baseline_palette_ids(values: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let mut palette: Vec<u32> = Vec::new();
    let mut small = true;
    let mut lookup: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut ids = Vec::with_capacity(values.len());
    for &value in values {
        let id = if small {
            match palette.iter().position(|&v| v == value) {
                Some(id) => id as u32,
                None => {
                    palette.push(value);
                    if palette.len() > 16 {
                        small = false;
                        lookup.extend(palette.iter().enumerate().map(|(i, &v)| (v, i as u32)));
                    }
                    palette.len() as u32 - 1
                }
            }
        } else {
            *lookup.entry(value).or_insert_with(|| {
                palette.push(value);
                palette.len() as u32 - 1
            })
        };
        ids.push(id);
    }
    (palette, ids)
}
/// Sections like the ones saved: stone, ores and caves under dirt, grass
/// and air; a mixed surface (plants, leaves, logs) in short runs; a
/// global palette; ids past the table; and biomes.
fn palette_cases() -> Vec<(&'static str, Vec<u32>)> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut terrain = Vec::with_capacity(4096);
    for i in 0..4096u32 {
        let y = i >> 8;
        let r = rng(&mut state);
        terrain.push(match y {
            0..=8 if r.is_multiple_of(40) => 2000 + (r >> 8) as u32 % 6,
            0..=8 if r.is_multiple_of(13) => 0,
            0..=8 => 1,
            9..=10 => 10,
            11 => 9,
            _ => 0,
        });
    }
    let mut surface = Vec::with_capacity(4096);
    while surface.len() < 4096 {
        let r = rng(&mut state);
        let run = 1 + (r % 8) as usize;
        let v = 100 + ((r >> 8) % 24) as u32 * 37;
        surface.extend(std::iter::repeat_n(v, run.min(4096 - surface.len())));
    }
    let global: Vec<u32> = (0..4096)
        .map(|_| (rng(&mut state) % 600) as u32 * 41)
        .collect();
    let large: Vec<u32> = (0..4096)
        .map(|i| {
            if i % 3 == 0 {
                70_000 + (rng(&mut state) % 40) as u32
            } else {
                i as u32 % 20
            }
        })
        .collect();
    let biomes: Vec<u32> = (0..64).map(|i| [3, 3, 3, 7, 7, 12][i % 6]).collect();
    vec![
        ("terrain", terrain),
        ("surface", surface),
        ("global", global),
        ("large ids", large),
        ("biomes", biomes),
        ("single", vec![5; 4096]),
        ("seventeen", (0..4096).map(|i| (i % 17) as u32).collect()),
    ]
}
#[test]
fn palette_ids_match_first_occurrence_order() {
    for (name, values) in palette_cases() {
        assert_eq!(
            palette_ids(&values),
            baseline_palette_ids(&values),
            "{name}"
        );
        // The table is left clean for the next section.
        assert_eq!(
            palette_ids(&values),
            baseline_palette_ids(&values),
            "{name} again"
        );
    }
    DENSE_IDS.with(|t| assert!(t.borrow().iter().all(|&slot| slot == 0)));
}
/// Runs of every length around a row of 16, over few and many distinct values, in slices that do
/// not end on a whole row: a run may start, end or meet the 17th value anywhere in a row.
#[test]
fn palette_ids_match_for_runs_across_rows() {
    let mut state = 0x5DEE_CE66_D1CE_4E5Bu64;
    for distinct in [1, 2, 5, 16, 17, 18, 40] {
        for len in [0, 1, 15, 16, 17, 64, 100, 4095, 4096] {
            for longest in [1, 3, 20, 70] {
                let mut values = Vec::with_capacity(len);
                while values.len() < len {
                    let r = rng(&mut state);
                    let run = 1 + (r % longest) as usize;
                    let value = ((r >> 32) % distinct) as u32 * 7;
                    values.extend(std::iter::repeat_n(value, run.min(len - values.len())));
                }
                assert_eq!(
                    palette_ids(&values),
                    baseline_palette_ids(&values),
                    "{distinct} values, {len} long, runs up to {longest}"
                );
            }
        }
    }
}
/// A container from 4-bit indices is the one `from_values` makes of the unpacked values:
/// width, palette order and capacity, and words. Over every palette size, with unused slots,
/// slots sharing a value, long runs and a slot first used by the last entry.
#[test]
fn from_u4_stores_what_from_values_stores() {
    let check = |strategy: Strategy, slots: &[u32], palette: &[u32], what: &str| {
        let words = raw_words(4, slots);
        let values: Vec<u32> = slots.iter().map(|&slot| palette[slot as usize]).collect();
        let expected = PalettedContainer::from_values(strategy, &values);
        let got = PalettedContainer::from_u4(strategy, &words, palette);
        assert_eq!(got.bits, expected.bits, "{what}");
        assert_eq!(got.palette, expected.palette, "{what}");
        assert_eq!(got.words, expected.words, "{what}");
        if let Palette::List(list) = &got.palette {
            assert_eq!(list.capacity(), list.len(), "{what}");
        }
    };
    let mut state = 0x0123_4567_89AB_CDEFu64;
    for strategy in [BLOCKS, Strategy::block_biomes(16), Strategy::biomes(16)] {
        let entries = strategy.entries();
        for len in 1..=16usize {
            for (run, values) in [(1, 40_000), (1, 5), (40, 40_000), (300, 3), (5000, 2)] {
                let palette: Vec<u32> = (0..len)
                    .map(|_| (rng(&mut state) % values) as u32)
                    .collect();
                let used = 1 + rng(&mut state) as usize % len;
                let mut slots = Vec::with_capacity(entries);
                while slots.len() < entries {
                    let slot = (len - 1 - rng(&mut state) as usize % used) as u32;
                    let run = (1 + rng(&mut state) as usize % run).min(entries - slots.len());
                    slots.extend(std::iter::repeat_n(slot, run));
                }
                let what = format!("{strategy:?}, {len} slots, {used} used, runs to {run}");
                check(strategy, &slots, &palette, &what);
                slots[entries - 1] = 0;
                check(strategy, &slots, &palette, &what);
            }
        }
    }
}
/// `palette_ids` against the pre-optimization implementation over the
/// cases above. 25 measured rounds alternate order and report the median
/// microseconds per call.
#[test]
#[ignore = "microbenchmark; run with --ignored --nocapture"]
fn benchmark_palette_ids() {
    use std::{hint::black_box, time::Instant};
    for (name, values) in palette_cases() {
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..25 {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let started = Instant::now();
                for _ in 0..500 {
                    if optimized {
                        black_box(palette_ids(black_box(&values)));
                    } else {
                        black_box(baseline_palette_ids(black_box(&values)));
                    }
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e6 / 500.0);
                }
            }
        }
        for t in &mut times {
            t.sort_by(f64::total_cmp);
        }
        let (base, new) = (times[0][times[0].len() / 2], times[1][times[1].len() / 2]);
        println!(
            "palette_ids {name}: baseline {base:.2} us, new {new:.2} us, {:.2}x",
            base / new
        );
    }
}
/// `pack` as it was before a section of one value was answered from its
/// words: every cell unpacked, then the distinct values found again.
fn baseline_pack(c: &PalettedContainer) -> Packed {
    let entries = c.strategy.entries();
    let mut values = vec![0u32; entries];
    c.unpack(&mut values);
    let (palette, ids) = palette_ids(&values);
    let bits = match c.strategy.config(ceil_log2(palette.len())) {
        Config::Single => 0,
        Config::List(bits) => bits,
        Config::Global => ceil_log2(palette.len()),
    };
    let data = (bits != 0).then(|| pack_words(bits, entries, ids.iter().copied()));
    Packed {
        palette,
        bits,
        data,
    }
}
/// A container holding `value` in every cell while stored in the global
/// palette's width, which `set` keeps once a section has used it.
fn global_uniform(value: u32) -> PalettedContainer {
    let bits = BLOCKS.global_bits;
    let width = usize::from(bits);
    let per = 64 / width;
    let pattern = (0..per).fold(0u64, |word, slot| word | u64::from(value) << (slot * width));
    PalettedContainer {
        strategy: BLOCKS,
        bits,
        palette: Palette::Global,
        words: vec![pattern; BLOCKS.entries().div_ceil(per)],
        packed: None,
        identity: Identity::default(),
        saved_nbt: OnceLock::new(),
        packed_once: Seen::default(),
    }
}
/// Sections saved from a column: one value (a single palette, and a list
/// palette whose other entry died), mixed terrain, the global palette
/// holding one value, and biomes.
fn pack_cases() -> Vec<(&'static str, PalettedContainer)> {
    let mixed: Vec<u32> = (0..4096).map(|i| (i % 12) as u32).collect();
    let mut dead = PalettedContainer::new(BLOCKS, 5);
    dead.set(100, 9);
    dead.set(100, 5);
    let biomes: Vec<u32> = (0..64).map(|i| (i % 6) as u32 * 2).collect();
    vec![
        ("single", PalettedContainer::new(BLOCKS, 5)),
        ("dead slot", dead),
        ("mixed", PalettedContainer::from_values(BLOCKS, &mixed)),
        (
            "terrain",
            PalettedContainer::from_values(BLOCKS, &palette_cases()[0].1),
        ),
        ("global uniform", global_uniform(3000)),
        ("biomes", PalettedContainer::from_values(BIOMES, &biomes)),
    ]
}
#[test]
fn pack_matches_unpacking_every_section() {
    for (name, container) in pack_cases() {
        assert_eq!(container.pack(), baseline_pack(&container), "{name}");
    }
}
/// A section of one value saves as that value and no indices, whatever its
/// stored palette looks like: a single palette, a list whose other entry was
/// overwritten, or the global palette.
#[test]
fn uniform_sections_pack_as_one_entry() {
    let mut dead = PalettedContainer::new(BLOCKS, 5);
    dead.set(100, 9);
    dead.set(100, 5);
    for (name, container, value) in [
        ("single", PalettedContainer::new(BLOCKS, 5), 5),
        ("dead slot", dead, 5),
        ("global", global_uniform(3000), 3000),
    ] {
        assert_eq!(
            container.pack(),
            Packed {
                palette: vec![value],
                bits: 0,
                data: None,
            },
            "{name}"
        );
    }
}
/// `pack` against the unpacking implementation, over the cases above. 25
/// measured rounds alternate order and report the median microseconds per
/// call.
#[test]
#[ignore = "microbenchmark; run with --ignored --nocapture"]
fn benchmark_pack() {
    use std::{hint::black_box, time::Instant};
    for (name, container) in pack_cases() {
        let reps = if container.uniform().is_some() {
            2000
        } else {
            200
        };
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..25 {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let started = Instant::now();
                for _ in 0..reps {
                    if optimized {
                        black_box(container.pack());
                    } else {
                        black_box(baseline_pack(black_box(&container)));
                    }
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e6 / f64::from(reps));
                }
            }
        }
        for t in &mut times {
            t.sort_by(f64::total_cmp);
        }
        let (base, new) = (times[0][times[0].len() / 2], times[1][times[1].len() / 2]);
        println!(
            "pack {name}: baseline {base:.2} us, new {new:.2} us, {:.2}x",
            base / new
        );
    }
}

fn baseline_pack_words(bits: u8, entries: usize, ids: impl Iterator<Item = u32>) -> Vec<u64> {
    let mut words = vec![0u64; storage_len(bits, entries)];
    for (i, id) in ids.enumerate() {
        write(&mut words, bits, i, id);
    }
    words
}

fn baseline_unpack_ids<'a>(container: &'a PalettedContainer, ids: &mut [u16]) -> Option<&'a [u32]> {
    let Palette::List(list) = &container.palette else {
        return None;
    };
    assert_eq!(ids.len(), container.strategy.entries());
    let bits = usize::from(container.bits);
    let per = 64 / bits;
    let m = mask(container.bits);
    for (chunk, &word) in ids.chunks_mut(per).zip(&container.words) {
        for (slot, cell) in chunk.iter_mut().enumerate() {
            *cell = ((word >> (slot * bits)) & m) as u16;
        }
    }
    Some(list)
}

#[test]
fn pack_words_and_specialized_unpack_match_baseline_across_widths() {
    for distinct in [2usize, 12, 24, 48, 100, 200, 500] {
        let values: Vec<u32> = (0..4096).map(|i| (i % distinct) as u32).collect();
        let c = PalettedContainer::from_values(BLOCKS, &values);
        let mut got = vec![0u32; 4096];
        c.unpack(&mut got);
        assert_eq!(got, values, "unpack distinct={distinct}");

        if let Palette::List(list) = &c.palette {
            let mut ids_fast = vec![0u16; 4096];
            let mut ids_base = vec![0u16; 4096];
            assert_eq!(c.unpack_ids(&mut ids_fast), Some(list.as_slice()));
            assert_eq!(
                baseline_unpack_ids(&c, &mut ids_base),
                Some(list.as_slice())
            );
            assert_eq!(ids_fast, ids_base, "unpack_ids distinct={distinct}");

            let mut mapped = vec![0u32; 4096];
            c.unpack_ids_mapped(&mut mapped, list);
            assert_eq!(mapped, values, "unpack_ids_mapped distinct={distinct}");

            let mut mapped_u32 = vec![0u32; 4096];
            c.unpack_ids_mapped_u32(&mut mapped_u32, list);
            assert_eq!(
                mapped_u32, values,
                "unpack_ids_mapped_u32 distinct={distinct}"
            );

            // Also verify a caller map distinct from the resident palette (e.g. 0 -> 300, 1 -> 900).
            let custom_map: Vec<u32> = (0..list.len() as u32).map(|i| 300 + i * 600).collect();
            let expected_custom: Vec<u32> = ids_base
                .iter()
                .map(|&id| custom_map[usize::from(id)])
                .collect();
            let mut mapped_custom = vec![0u32; 4096];
            c.unpack_ids_mapped_u32(&mut mapped_custom, &custom_map);
            assert_eq!(
                mapped_custom, expected_custom,
                "unpack_ids_mapped_u32 custom_map distinct={distinct}"
            );

            let custom_map_u16: Vec<u16> = (0..list.len() as u16)
                .map(|i| 300u16.wrapping_add(i.wrapping_mul(173)))
                .collect();
            let expected_custom_u16: Vec<u16> = ids_base
                .iter()
                .map(|&id| custom_map_u16[usize::from(id)])
                .collect();
            let mut mapped_custom_u16 = vec![0u16; 4096];
            c.unpack_ids_mapped_u16(&mut mapped_custom_u16, &custom_map_u16);
            assert_eq!(
                mapped_custom_u16, expected_custom_u16,
                "unpack_ids_mapped_u16 custom_map distinct={distinct}"
            );
        }
    }
    // Single-value palette leaves `out` untouched for `unpack_ids_mapped_u32` and `unpack_ids_mapped_u16`.
    let single = PalettedContainer::new(BLOCKS, 42);
    let mut untouched = vec![99u32; 4096];
    single.unpack_ids_mapped_u32(&mut untouched, &[42]);
    assert!(untouched.iter().all(|&v| v == 99));
    let mut untouched_u16 = vec![99u16; 4096];
    single.unpack_ids_mapped_u16(&mut untouched_u16, &[42]);
    assert!(untouched_u16.iter().all(|&v| v == 99));
    for bits in 1..=16u8 {
        let m = mask(bits) as u32;
        let ids: Vec<u32> = (0..4096).map(|i| (i as u32 * 13) & m).collect();
        assert_eq!(
            pack_words(bits, 4096, ids.iter().copied()),
            baseline_pack_words(bits, 4096, ids.iter().copied()),
            "pack_words bits={bits}"
        );
    }
}

#[test]
#[ignore = "microbenchmark; run with --ignored --nocapture"]
fn benchmark_pack_and_unpack_widths() {
    use std::{hint::black_box, time::Instant};

    const ROUNDS: u32 = 31;
    const ITERS: usize = 2000;
    let median = |v: &[f64]| v[v.len() / 2];

    // 1. pack_words across 4, 5, 6, 8, 15 bits
    for bits in [4u8, 5, 6, 8, 15] {
        let m = mask(bits) as u32;
        let ids: Vec<u32> = (0..4096).map(|i| ((i as u32) * 7) & m).collect();
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..ROUNDS {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let started = Instant::now();
                for _ in 0..ITERS {
                    let w = if optimized {
                        pack_words(bits, 4096, black_box(&ids).iter().copied())
                    } else {
                        baseline_pack_words(bits, 4096, black_box(&ids).iter().copied())
                    };
                    black_box(w);
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e9 / ITERS as f64);
                }
            }
        }
        for v in &mut times {
            v.sort_by(f64::total_cmp);
        }
        println!(
            "pack_words {bits:2}-bit (4096): baseline {:8.1} ns/op  optimized {:8.1} ns/op  speedup {:5.2}x",
            median(&times[0]),
            median(&times[1]),
            median(&times[0]) / median(&times[1])
        );
    }

    // 2. unpack across 5-bit, 6-bit, 8-bit list and 16-bit global
    for (label, distinct) in [
        ("5-bit list (24)", 24usize),
        ("6-bit list (48)", 48),
        ("8-bit list (200)", 200),
        ("16-bit global (500)", 500),
    ] {
        let values: Vec<u32> = (0..4096).map(|i| (i % distinct) as u32).collect();
        let c = PalettedContainer::from_values(BLOCKS, &values);
        let mut out = [0u32; 4096];
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..ROUNDS {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let started = Instant::now();
                for _ in 0..ITERS {
                    if optimized {
                        black_box(&c).unpack(black_box(&mut out));
                    } else {
                        baseline_unpack(black_box(&c), black_box(&mut out));
                    }
                    black_box(out[4095]);
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e9 / ITERS as f64);
                }
            }
        }
        for v in &mut times {
            v.sort_by(f64::total_cmp);
        }
        println!(
            "unpack {label:20}: baseline {:8.1} ns/op  optimized {:8.1} ns/op  speedup {:5.2}x",
            median(&times[0]),
            median(&times[1]),
            median(&times[0]) / median(&times[1])
        );
    }

    // 3. unpack_ids across 4-bit, 5-bit, 6-bit, 8-bit
    for (label, distinct) in [
        ("4-bit (12)", 12usize),
        ("5-bit (24)", 24),
        ("6-bit (48)", 48),
        ("8-bit (200)", 200),
    ] {
        let values: Vec<u32> = (0..4096).map(|i| (i % distinct) as u32).collect();
        let c = PalettedContainer::from_values(BLOCKS, &values);
        let mut ids = [0u16; 4096];
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..ROUNDS {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let started = Instant::now();
                for _ in 0..ITERS {
                    if optimized {
                        black_box(black_box(&c).unpack_ids(black_box(&mut ids)));
                    } else {
                        black_box(baseline_unpack_ids(black_box(&c), black_box(&mut ids)));
                    }
                    black_box(ids[4095]);
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e9 / ITERS as f64);
                }
            }
        }
        for v in &mut times {
            v.sort_by(f64::total_cmp);
        }
        println!(
            "unpack_ids {label:16}: baseline {:8.1} ns/op  optimized {:8.1} ns/op  speedup {:5.2}x",
            median(&times[0]),
            median(&times[1]),
            median(&times[0]) / median(&times[1])
        );
    }
}

#[test]
fn from_values_uniform_slice_produces_single_value_container() {
    let uniform = [42u32; 4096];
    let container = PalettedContainer::from_values(Strategy::block_biomes(6), &uniform);
    assert!(matches!(container.palette, Palette::Single(42)));
    assert_eq!(container.get(0), 42);
    assert_eq!(container.get(4095), 42);

    let mut mixed = [42u32; 4096];
    mixed[4095] = 7;
    let mixed_container = PalettedContainer::from_values(Strategy::block_biomes(6), &mixed);
    assert_eq!(mixed_container.get(0), 42);
    assert_eq!(mixed_container.get(4095), 7);
}

/// Containers of every kind a section holds: list palettes of 4 to 8 bits with runs and noise,
/// and the global palette, each as it reads before and after its words are packed.
fn warm_cases(seed: u64) -> Vec<(PalettedContainer, Vec<u32>)> {
    let mut state = seed;
    let mut cases = Vec::new();
    for distinct in [2usize, 5, 16, 17, 70, 256, 300] {
        let mut values = vec![0u32; 4096];
        let mut run = 0u32;
        for (i, v) in values.iter_mut().enumerate() {
            // Runs along x and y, with some noise: what terrain looks like to a compressor.
            if i.is_multiple_of(16) || rng(&mut state).is_multiple_of(9) {
                run = (rng(&mut state) % distinct as u64) as u32 * 3 + 1;
            }
            *v = run;
        }
        cases.push((PalettedContainer::from_values(BLOCKS, &values), values));
    }
    cases
}

#[test]
fn packed_words_read_back_every_value_through_every_reader() {
    for seed in 1..40u64 {
        for (plain, values) in warm_cases(seed) {
            let mut warm = plain.clone();
            let stamp = warm.stamp();
            if !warm.compress_words() {
                // Noise that LZ4 can't shrink by an eighth stays as it is.
                assert!(!warm.is_compressed());
                continue;
            }
            assert!(warm.is_compressed());
            assert!(warm.heap_bytes() < plain.heap_bytes());
            assert_eq!(warm.stamp(), stamp, "packing changes no entry");
            for (i, &v) in values.iter().enumerate() {
                assert_eq!(warm.get(i), v, "seed {seed} entry {i}");
            }
            for (start, len) in [(0, 16), (16, 16), (31, 2), (4094, 2), (100, 37)] {
                let mut run = vec![0; len];
                warm.get_run(start, &mut run);
                assert_eq!(run, values[start..start + len]);
            }
            let mut unpacked = vec![0; 4096];
            warm.unpack(&mut unpacked);
            assert_eq!(unpacked, values);
            let (mut a, mut b) = (vec![0u16; 4096], vec![0u16; 4096]);
            assert_eq!(warm.unpack_ids(&mut a), plain.unpack_ids(&mut b));
            assert_eq!(a, b);
            assert_eq!(warm.to_wire(), plain.to_wire());
            assert_eq!(warm.pack(), plain.pack());
            assert_eq!(warm.uniform(), plain.uniform());
            assert!(warm == plain && plain == warm && warm.same_storage(&plain));
            let first = values[0];
            assert!(warm.has(|v| v == first));
            assert_eq!(warm.has(|v| v == 2), plain.has(|v| v == 2));
            // A clone shares the packed words; a write unpacks only the container written.
            let clone = warm.clone();
            warm.set(77, 5);
            assert!(!warm.is_compressed() && clone.is_compressed());
            assert_eq!(warm.get(77), 5);
            for (i, &v) in values.iter().enumerate() {
                assert_eq!(clone.get(i), v);
                if i != 77 {
                    assert_eq!(warm.get(i), v);
                }
            }
        }
    }
}

#[test]
fn warm_cache_reads_do_not_shrink_a_containers_packed_share() {
    let mut warm = None;
    for seed in 1..40u64 {
        for (plain, _) in warm_cases(seed) {
            let mut container = plain.clone();
            if container.compress_words() {
                warm = Some(container);
                break;
            }
        }
        if warm.is_some() {
            break;
        }
    }
    let warm = warm.expect("some warm case packs");
    let clone = warm.clone();
    let before = (warm.heap_bytes(), clone.heap_bytes());
    // A read decodes the packed words into this thread's warm cache, whose `Arc` clone
    // holds the same allocation without being a container that holds it.
    clone.get(0);
    assert_eq!(
        (warm.heap_bytes(), clone.heap_bytes()),
        before,
        "a cache reference must not count as a container owner of the packed bytes"
    );
    assert_eq!(warm.heap_bytes(), clone.heap_bytes());
}

#[test]
fn packed_words_read_the_same_from_many_threads() {
    let shared: Arc<Vec<(PalettedContainer, Vec<u32>)>> = Arc::new(
        (1..6u64)
            .flat_map(warm_cases)
            .map(|(mut c, v)| {
                c.compress_words();
                (c, v)
            })
            .collect(),
    );
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || {
                let mut state = t + 1;
                // More containers than a thread caches, read in a random order.
                for _ in 0..20_000 {
                    let (c, v) = &shared[(rng(&mut state) % shared.len() as u64) as usize];
                    let i = (rng(&mut state) % 4096) as usize;
                    assert_eq!(c.get(i), v[i]);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn uniform_and_global_containers_pack_only_where_it_saves() {
    let mut uniform = PalettedContainer::new(BLOCKS, 3);
    assert!(!uniform.compress_words(), "no words to pack");
    // Every entry a different value of the global palette: noise LZ4 can't shrink.
    let mut state = 9;
    let values: Vec<u32> = (0..4096)
        .map(|_| (rng(&mut state) % 60_000) as u32)
        .collect();
    let mut noise = PalettedContainer::from_values(BLOCKS, &values);
    assert!(noise.is_global());
    assert!(!noise.compress_words());
    assert!((0..4096).all(|i| noise.get(i) == values[i]));
}

#[test]
#[ignore = "microbenchmark; run with --ignored --nocapture"]
fn benchmark_warm_reads() {
    use std::{hint::black_box, time::Instant};
    let plain: Vec<PalettedContainer> = (1..33u64).flat_map(warm_cases).map(|(c, _)| c).collect();
    let warm: Vec<PalettedContainer> = plain
        .iter()
        .cloned()
        .map(|mut c| {
            c.compress_words();
            c
        })
        .collect();
    let per = |label: &str, n: usize, f: &mut dyn FnMut() -> u64| {
        let t = Instant::now();
        black_box(f());
        println!(
            "{label}: {:.1} ns",
            t.elapsed().as_nanos() as f64 / n as f64
        );
    };
    let reads = 4_000_000usize;
    let mut state = 7u64;
    let picks: Vec<(usize, usize)> = (0..reads)
        .map(|_| {
            (
                (rng(&mut state) % plain.len() as u64) as usize,
                (rng(&mut state) % 4096) as usize,
            )
        })
        .collect();
    per("hot get, random container and entry", reads, &mut || {
        picks.iter().map(|&(c, i)| u64::from(plain[c].get(i))).sum()
    });
    per("warm get, one container (cache hit)", reads, &mut || {
        picks.iter().map(|&(_, i)| u64::from(warm[0].get(i))).sum()
    });
    let few = 6usize;
    per(
        "warm get, 6 containers (within the cache)",
        reads,
        &mut || {
            picks
                .iter()
                .map(|&(c, i)| u64::from(warm[c % few].get(i)))
                .sum()
        },
    );
    let misses = 200_000usize;
    per(
        "warm get, random container (mostly decodes)",
        misses,
        &mut || {
            picks[..misses]
                .iter()
                .map(|&(c, i)| u64::from(warm[c].get(i)))
                .sum()
        },
    );
    let mut out = vec![0u32; 4096];
    per("hot unpack", plain.len() * 50, &mut || {
        (0..50)
            .flat_map(|_| plain.iter())
            .map(|c| {
                c.unpack(&mut out);
                u64::from(out[9])
            })
            .sum()
    });
    per("warm unpack (decode or hit)", warm.len() * 50, &mut || {
        (0..50)
            .flat_map(|_| warm.iter())
            .map(|c| {
                c.unpack(&mut out);
                u64::from(out[9])
            })
            .sum()
    });
    per("compress", plain.len() * 20, &mut || {
        (0..20)
            .flat_map(|_| plain.iter())
            .map(|c| u64::from(c.clone().compress_words()))
            .sum()
    });
    let s = warm_stats();
    println!(
        "packed {} of {} bytes, {} decodes, {} hits",
        s.packed_bytes, s.unpacked_bytes, s.misses, s.hits
    );
}

#[test]
fn packing_lets_the_saved_form_go() {
    // A container whose storage is not already the saved form, saved twice so
    // the save cache keeps (and charges for) its owned copy.
    let mut c = stale_palette();
    let budget = Arc::new(SavedPaletteBudget::new(1 << 20));
    let saved = c.pack_nbt(Some(&budget), |id| Tag::Int(id as i32));
    assert_eq!(budget.used(), 0, "the first save only marks the container");
    assert_eq!(c.pack_nbt(Some(&budget), |id| Tag::Int(id as i32)), saved);
    assert!(budget.used() > 0, "the repeat save earns the kept copy");
    assert!(matches!(c.saved_nbt.get(), Some(Saved::Owned(_))));
    assert!(c.compress_words());
    assert_eq!(
        budget.used(),
        0,
        "a warm container keeps no second copy of its words"
    );
    assert_eq!(c.pack_nbt(None, |id| Tag::Int(id as i32)), saved);
}

#[test]
fn simd_pack_list_and_has_match_scalar_reference_for_4bit_and_8bit() {
    let blocks = Strategy::blocks(15);

    let reference_pack = |values: &[u32]| -> Packed {
        let (palette, ids) = palette_ids(values);
        let bits = match blocks.config(ceil_log2(palette.len())) {
            Config::Single => 0,
            Config::List(b) => b,
            Config::Global => ceil_log2(palette.len()),
        };
        let data = (bits != 0).then(|| pack_words(bits, values.len(), ids.iter().copied()));
        Packed {
            palette,
            bits,
            data,
        }
    };

    // 1. 4-bit -> 4-bit non-identity remap + dead slot + >4-match `has()`.
    let mut vals = vec![100u32; 4096];
    for (i, slot) in vals.iter_mut().enumerate() {
        *slot = 100 + ((i * 7 + 3) % 12) as u32;
    }
    let mut c4 = PalettedContainer::from_values(blocks, &vals);
    assert_eq!(c4.bits(), 4);
    // Replace every occurrence of state 100 so palette slot 0 becomes dead and first-use reorders.
    for i in 0..4096 {
        if vals[i] == 100 {
            vals[i] = 111;
            c4.set(i, 111);
        }
    }
    let packed4 = c4.pack();
    assert_eq!(packed4, reference_pack(&vals));
    assert_eq!(packed4.bits, 4);

    // `has()` with >4 matching palette slots (both true and false via dead slot + absent values).
    assert!(c4.has(|v| (101..=108).contains(&v)));
    assert!(!c4.has(|v| v == 100 || v > 120));
    assert!(c4.has(|v| v == 101));
    assert!(!c4.has(|v| v == 100));

    // 2. 8-bit -> 8-bit remap and 8-bit -> 4-bit shrink in `pack_list`.
    let mut vals8: Vec<u32> = (0..4096).map(|i| 200 + (i % 200) as u32).collect();
    let mut c8 = PalettedContainer::from_values(blocks, &vals8);
    assert_eq!(c8.bits(), 8);
    vals8[0] = 350;
    c8.set(0, 350);
    let p8_to_8 = c8.pack();
    assert_eq!(p8_to_8.bits, 8);
    assert_eq!(p8_to_8, reference_pack(&vals8));

    // Shrink 8-bit -> 4-bit (only 10 distinct values left).
    for i in 0..4096 {
        let v = 200 + (i % 10) as u32;
        vals8[i] = v;
        c8.set(i, v);
    }
    let p8_to_4 = c8.pack();
    assert_eq!(p8_to_4.bits, 4);
    assert_eq!(p8_to_4, reference_pack(&vals8));
}
