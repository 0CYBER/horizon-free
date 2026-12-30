use super::*;

fn areas(seed: &mut u64, n: usize, spread: i32) -> Vec<((i32, i32), i32)> {
    let mut next = |m: i32| {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed % (2 * m as u64 + 1)) as i32 - m
    };
    (0..n)
        .map(|_| ((next(spread), next(spread)), 2 + next(14).abs()))
        .collect()
}

/// Every question streaming asks gets the same answer with the grid.
///
/// A debug build checks every fourth cell of each row, shifted by row and case so the cases still cover every
/// cell's position relative to the areas: the full check took 20 of the ~30 s of the crate's tests.
/// `cargo test --release -p horizon-client --lib the_grid_answers_as_the_scan` checks every cell.
#[test]
#[ignore = "daily"]
fn the_grid_answers_as_the_scan() {
    let stride = if cfg!(debug_assertions) { 4 } else { 1 };
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let forced: HashSet<(i32, i32)> = [(40, -40)].into();
    for case in 0..60 {
        let extra = areas(&mut seed, 2 + case % 20, [4, 30, 120][case % 3]);
        let cover = ExtraCover::new(&extra).expect("a grid");
        let ranges = |cover| Ranges {
            center: (3, -2),
            radius: 10,
            extra: &extra,
            forced: &forced,
            cover,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        let (scan, grid) = (ranges(None), ranges(Some(&cover)));
        let span = [4, 30, 120][case % 3] + 40;
        for z in -span..=span {
            let first = -span + (z + case as i32).rem_euclid(stride);
            for x in (first..=span).step_by(stride as usize) {
                for m in 0..=ExtraCover::REACH + 2 {
                    assert_eq!(
                        scan.in_extra(x, z, m),
                        grid.in_extra(x, z, m),
                        "case {case} ({x}, {z}) {m}"
                    );
                }
                for d in [false, true] {
                    assert_eq!(scan.unloaded(x, z, d), grid.unloaded(x, z, d));
                    assert_eq!(scan.requested(x, z, d), grid.requested(x, z, d));
                    assert_eq!(scan.chunk_kept(x, z, d), grid.chunk_kept(x, z, d));
                }
            }
        }
    }
}

/// Players thousands of blocks apart: no grid fits them, and the buckets
/// answer what a scan of every area does, the nearest centre included.
#[test]
#[ignore = "daily"]
fn the_buckets_answer_as_the_scan() {
    let mut seed = 0x51_7CC1_B727_220Au64;
    let forced: HashSet<(i32, i32)> = HashSet::new();
    for case in 0..12 {
        // Spread over 6000 columns (96 000 blocks), some side by side.
        let mut extra = areas(&mut seed, 2 + case * 9, 3000);
        extra.push((extra[0].0, 10));
        extra.push(((extra[1].0.0 + 5, extra[1].0.1 - 70), 4));
        let cover = ExtraCover::new(&extra).expect("buckets");
        let ranges = |cover| Ranges {
            center: (3, -2),
            radius: 10,
            extra: &extra,
            forced: &forced,
            cover,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        let (scan, buckets) = (ranges(None), ranges(Some(&cover)));
        // Around each area, and on a coarse lattice over the whole spread. A debug build
        // takes every third lattice point, shifted by case so the points still fall at
        // different positions against the 64-block bucket edges.
        let step = if cfg!(debug_assertions) { 21 } else { 7 };
        let shift = if cfg!(debug_assertions) {
            (case % 21) as i32
        } else {
            0
        };
        let near = extra.iter().flat_map(move |&((cx, cz), _)| {
            (-80 + shift..=80).step_by(step).flat_map(move |dz| {
                (-80 + shift..=80)
                    .step_by(step)
                    .map(move |dx| (cx + dx, cz + dz))
            })
        });
        let lattice = (-3200..=3200)
            .step_by(97)
            .flat_map(|z| (-3200..=3200).step_by(89).map(move |x| (x, z)));
        for (x, z) in near.chain(lattice) {
            assert_eq!(
                scan.distance(x, z),
                buckets.distance(x, z),
                "case {case} ({x}, {z})"
            );
            for m in 0..=ExtraCover::REACH {
                assert_eq!(
                    scan.in_extra(x, z, m),
                    buckets.in_extra(x, z, m),
                    "case {case} ({x}, {z}) {m}"
                );
            }
        }
    }
}

#[test]
fn a_stale_or_impossible_grid_is_not_used() {
    let mut cover = None;
    ExtraCover::refresh(&mut cover, &[((0, 0), 11), ((5, 5), 11)]);
    assert!(ExtraCover::matching(&cover, &[((0, 0), 11), ((5, 5), 11)]).is_some());
    assert!(ExtraCover::matching(&cover, &[((0, 0), 11), ((5, 6), 11)]).is_none());
    // Too far apart for a mebibyte of grid: buckets alone. One area alone: scans.
    let far = ExtraCover::new(&[((0, 0), 11), ((100_000, 0), 11)]).expect("buckets");
    assert!(far.grid.is_none());
    assert!(ExtraCover::new(&[((0, 0), 11)]).is_none());
    assert!(ExtraCover::new(&[((i32::MAX - 1, 0), 11), ((i32::MAX - 3, 0), 11)]).is_none());
    assert!(ExtraCover::new(&[((0, i32::MAX - 1), 11), ((0, i32::MAX - 3), 11)]).is_none());
    assert!(ExtraCover::new(&[((0, i32::MIN + 1), 11), ((0, i32::MIN + 3), 11)]).is_none());
}

/// cargo test --release -p horizon-client --lib cover_tests::cover_cost -- --ignored --nocapture
#[test]
#[ignore]
fn cover_cost() {
    let forced = HashSet::new();
    for players in [10usize, 25, 50] {
        // The benchmark's bots: most near spawn, a fifth flying outwards.
        let extra: Vec<_> = (0..players)
            .map(|i| {
                let a = i as f64 * 2.399;
                let d = if i % 5 == 0 { 30.0 } else { 3.0 };
                (((a.cos() * d) as i32, (a.sin() * d) as i32), 11)
            })
            .collect();
        let cover = ExtraCover::new(&extra).unwrap();
        let ranges = |cover| Ranges {
            center: (0, 0),
            radius: 10,
            extra: &extra,
            forced: &forced,
            cover,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        // The columns streaming asks about: everything kept, and the
        // generation scan's ring past it.
        let columns: Vec<(i32, i32)> = (-60..=60)
            .flat_map(|z| (-60..=60).map(move |x| (x, z)))
            .filter(|&(x, z)| {
                ranges(None).requested(x, z, true) || !ranges(None).unloaded(x, z, true)
            })
            .collect();
        let rounds = 100;
        let time = |r: &Ranges| {
            let t = std::time::Instant::now();
            let mut n = 0usize;
            for _ in 0..rounds {
                for &(x, z) in &columns {
                    n += usize::from(r.unloaded(x, z, true));
                    n += usize::from(r.requested(x, z, true));
                    n += usize::from(r.in_range(x, z, 1));
                }
            }
            std::hint::black_box(n);
            t.elapsed().as_secs_f64() * 1e3 / f64::from(rounds)
        };
        let t = std::time::Instant::now();
        for _ in 0..rounds {
            std::hint::black_box(ExtraCover::new(std::hint::black_box(&extra)));
        }
        let build = t.elapsed().as_secs_f64() * 1e3 / f64::from(rounds);
        println!(
            "{players} players, {} columns, 3 questions each: scan {:.3} ms, grid {:.3} ms (+ {build:.3} ms to build)",
            columns.len(),
            time(&ranges(None)),
            time(&ranges(Some(&cover))),
        );
    }
}
