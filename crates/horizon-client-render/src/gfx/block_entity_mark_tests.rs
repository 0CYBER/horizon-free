use super::*;
use std::time::Instant;

fn or_scan(blocks: &[([i32; 3], u32)], marks: &[u8]) -> u8 {
    blocks.iter().fold(0u8, |all, (_, state)| {
        all | marks.get(*state as usize).copied().unwrap_or(0)
    })
}

#[test]
fn camera_and_cache_keep_distinct_block_entity_reach() {
    // Looking along +X from the middle of section zero. The first section
    // straddles the frustum; the block at x=6 just touches its near plane.
    let camera = DVec3::splat(8.0);
    let view = JoinedFrusta::from(Frustum::boxed(
        Vec3::new(0.0, -32.0, -32.0),
        Vec3::splat(300.0),
    ));
    let marks = [0, 1, 3];
    let sections = [
        ((0, 4, 0), vec![([1, 8, 8], 0), ([6, 8, 8], 0)]),
        ((1, 4, 0), vec![([16, 8, 8], 0), ([17, 8, 8], 0)]),
        ((-2, 4, 0), vec![([-32, 8, 8], 0)]),
        ((-3, 4, 0), vec![([-47, 8, 8], 1), ([-46, 8, 8], 0)]),
        ((5, 4, 0), vec![([80, 8, 8], 1)]),
        ((6, 4, 0), vec![([96, 8, 8], 2)]),
        ((-7, 4, 0), vec![([-112, 8, 8], 2)]),
        ((17, 4, 0), vec![([272, 8, 8], 2)]),
    ];
    for warm in [false, true] {
        let selected = select_block_entity_sections(
            sections.iter().map(|(key, blocks)| (key, blocks)),
            -64,
            camera,
            Some(view),
            |_, blocks| or_scan(blocks, &marks),
            warm,
        );
        let live = |pos: [i32; 3], _| pos[0] != 17; // stale mesh entry
        let drawn: Vec<_> = if warm {
            let (visible, candidates) =
                collect_block_entities(selected, camera, Some(&view), &marks, live);
            let cached: Vec<_> = candidates.iter().map(|(pos, _)| pos[0]).collect();
            assert_eq!(cached, [1, 6, 16, -32, -47, -46]);
            visible.iter().map(|(pos, _)| pos[0]).collect()
        } else {
            selected
                .flat_map(camera_section_blocks)
                .filter(|(block, inside)| {
                    assert_eq!(*inside, matches!(block.0[0], 16 | 17 | 96));
                    live(block.0, block.1)
                        && (*inside || block_entity_in_view(**block, camera, Some(&view), &marks))
                })
                .map(|(block, _)| block.0[0])
                .collect()
        };
        assert_eq!(drawn, [6, 16, -47, 96, -112]);
    }
}

#[test]
fn a_sections_marks_are_remembered_until_its_revision_changes() {
    let cache = std::cell::RefCell::new(BlockEntityMarks::default());
    let mut revisions = FxHashMap::default();
    let key = (1, 2, 3);
    revisions.insert(key, 7);
    let marks: Arc<[u8]> = Arc::from([0u8, 1, 2, 3]);
    let blocks = vec![([0, 0, 0], 1u32), ([1, 0, 0], 2)];
    let first = cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&marks));
    assert_eq!(first, or_scan(&blocks, &marks));
    assert_eq!(first, 3);
    // A second ask with the same revision does not depend on a new walk matching: the stored
    // mark is what comes back even if the caller would now fold something else.
    let stale = vec![([0, 0, 0], 0u32)];
    assert_eq!(
        cached_section_mark(&cache, &revisions, 1, &key, &stale, Some(&marks)),
        first
    );
    revisions.insert(key, 8);
    assert_eq!(
        cached_section_mark(&cache, &revisions, 1, &key, &stale, Some(&marks)),
        0
    );
    assert_eq!(
        cached_section_mark(&cache, &revisions, 1, &key, &blocks, None),
        0
    );
    let empty = Arc::from([]);
    assert_eq!(
        cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&empty)),
        0
    );
}

#[test]
fn replacing_or_editing_the_marks_table_invalidates_section_marks() {
    let cache = std::cell::RefCell::new(BlockEntityMarks::default());
    let key = (1, 2, 3);
    let revisions = FxHashMap::from_iter([(key, 7)]);
    let blocks = [([0, 0, 0], 1u32)];
    let mut marks: Arc<[u8]> = Arc::from([0u8, 1]);
    assert_eq!(
        cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&marks)),
        1
    );
    // The retained table makes mutation copy-on-write even when the caller is its only owner.
    assert!(Arc::get_mut(&mut marks).is_none());
    Arc::make_mut(&mut marks)[1] = 2;
    assert!(!Arc::ptr_eq(cache.borrow().table.as_ref().unwrap(), &marks));
    assert_eq!(
        cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&marks)),
        2
    );
    drop(marks);
    let replacement: Arc<[u8]> = Arc::from([0u8, 3]);
    assert_eq!(
        cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&replacement)),
        3
    );
}

const SECTIONS: usize = 400;
const BLOCKS: usize = 64;

type SectionBlocks = (SectionKey, Vec<([i32; 3], u32)>);

fn mark_scene() -> (Arc<[u8]>, FxHashMap<SectionKey, u64>, Vec<SectionBlocks>) {
    let marks = (0..20_000).map(|i| if i == 1500 { 2 } else { 0 }).collect();
    let mut revisions = FxHashMap::default();
    let mut sections = Vec::with_capacity(SECTIONS);
    for s in 0..SECTIONS {
        let key = (s as i32, 0, 1);
        revisions.insert(key, 1);
        let blocks = (0..BLOCKS)
            .map(|i| ([i as i32, 0, 0], if i == 3 { 1500 } else { i as u32 }))
            .collect();
        sections.push((key, blocks));
    }
    (marks, revisions, sections)
}

#[test]
fn filled_and_cached_section_marks_match_a_full_scan() {
    let (marks, revisions, sections) = mark_scene();
    let cache = std::cell::RefCell::new(BlockEntityMarks::default());
    for _ in 0..2 {
        for (key, blocks) in &sections {
            assert_eq!(
                cached_section_mark(
                    &cache,
                    &revisions,
                    sections.len(),
                    key,
                    blocks,
                    Some(&marks)
                ),
                or_scan(blocks, &marks),
            );
        }
    }
}

// Set HORIZON_MEASURE_SECTION_MARKS=1 and run the measure_section_marks test with --nocapture.
#[test]
fn measure_section_marks() {
    if std::env::var("HORIZON_MEASURE_SECTION_MARKS").as_deref() != Ok("1") {
        return;
    }
    const RUNS: usize = 11;
    let (marks, revisions, sections) = mark_scene();
    let cache = std::cell::RefCell::new(BlockEntityMarks::default());
    let fold = || {
        let start = Instant::now();
        let mut n = 0u32;
        for (_, blocks) in &sections {
            n += u32::from(or_scan(blocks, &marks));
        }
        (start.elapsed().as_nanos(), n)
    };
    let cached = || {
        let start = Instant::now();
        let mut n = 0u32;
        for (key, blocks) in &sections {
            n += u32::from(cached_section_mark(
                &cache,
                &revisions,
                sections.len(),
                key,
                blocks,
                Some(&marks),
            ));
        }
        (start.elapsed().as_nanos(), n)
    };
    // Fill the cache, then time repeats. The first cached pass is the fill and is not a sample.
    let (_, fill_n) = cached();
    assert_eq!(fill_n, (SECTIONS * 2) as u32);
    let mut samples = Vec::with_capacity(RUNS);
    for run in 0..RUNS {
        let (order, (fold_ns, fold_n), (cached_ns, cached_n)) = if run % 2 == 0 {
            ("fold,cached", fold(), cached())
        } else {
            let hit = cached();
            ("cached,fold", fold(), hit)
        };
        assert_eq!(fold_n, fill_n);
        assert_eq!(cached_n, fill_n);
        samples.push((order, fold_ns, cached_ns));
    }
    let mut scans: Vec<_> = samples.iter().map(|&(_, fold, _)| fold).collect();
    let mut hits: Vec<_> = samples.iter().map(|&(_, _, cached)| cached).collect();
    scans.sort_unstable();
    hits.sort_unstable();
    let med = |s: &[u128]| s[s.len() / 2];
    let p95 = |s: &[u128]| s[((s.len() as f64) * 0.95).ceil() as usize - 1];
    let mut report = format!(
        "scene sections={SECTIONS} blocks_per_section={BLOCKS} states={} runs={RUNS}\n\
         fold_ns median={} p95={} worst={}\n\
         cached_ns median={} p95={} worst={}\n",
        marks.len(),
        med(&scans),
        p95(&scans),
        scans[scans.len() - 1],
        med(&hits),
        p95(&hits),
        hits[hits.len() - 1],
    );
    use std::fmt::Write as _;
    for (index, (order, fold_ns, cached_ns)) in samples.into_iter().enumerate() {
        writeln!(
            report,
            "sample={} order={order} fold_ns={fold_ns} cached_ns={cached_ns}",
            index + 1,
        )
        .unwrap();
    }
    std::fs::write(std::env::temp_dir().join("hz-measure-frustum.txt"), &report).unwrap();
    println!("{report}");
}
