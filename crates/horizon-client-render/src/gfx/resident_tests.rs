use super::*;
use std::collections::{HashMap, HashSet};

#[test]
fn moving_camera_keeps_the_exact_walk_through_edits_and_frustum_crossings() {
    let mut r = Resident::default();
    for x in -16i32..=16 {
        for z in -16..=16 {
            for y in 4..12 {
                let bounds = match (x + y + z).rem_euclid(4) {
                    0 => Some([Vec3::splat(4.0), Vec3::splat(5.0)]),
                    1 => Some([Vec3::splat(-1.0), Vec3::splat(17.0)]),
                    _ => None,
                };
                r.insert_with_bounds((x, y, z), (), bounds);
            }
        }
    }
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let (mut got, mut expected) = (Vec::new(), Vec::new());
    for frame in 0..128 {
        match frame {
            12 => r.insert_with_bounds((0, 7, 4), (), Some([Vec3::ZERO, Vec3::ONE])),
            20 => {
                r.remove((0, 7, 5));
            }
            26 => {
                r.remove_columns(&[(1, 2), (-1, 1)].into_iter().collect());
            }
            50 => r.set_min_y(-80),
            107 => r.clear(),
            112 => r.insert((0, 8, 3), ()),
            _ => {}
        }
        let yaw = if frame < 64 { 0.0 } else { 33.25 };
        let view =
            Frustum::from_view_projection(projection * crate::camera::view_matrix(yaw, 25.0));
        let step = f64::from(frame) / 16.0;
        let camera = DVec3::new(
            step.sin(),
            82.0 + step.cos(),
            match frame {
                5 => 2.0,
                6 => 0.0,
                80.. => step - 16.0,
                _ => step,
            },
        );
        let radius = if frame < 55 { 16 } else { 12 };
        let graph = (frame >= 32).then_some(17);
        let reach = |k: SectionKey| graph.is_none() || (k.0 + k.1 + k.2).rem_euclid(3) != 0;
        got.clear();
        expected.clear();
        r.walk_camera(camera, radius, &view, graph, reach, false, &mut got);
        r.visible(camera, radius, &view, reach, |_, _| false, &mut expected);
        assert_eq!(got, expected, "frame {frame}");
    }
}

#[test]
fn column_walk_finds_exactly_the_sections_in_view() {
    let mut r = Resident::default();
    for x in -12i32..=12 {
        for z in -12..=12 {
            for y in 0..24 {
                // Leave holes so columns have uneven bounds.
                if (x * 7 + y * 3 + z * 5).rem_euclid(4) != 0 {
                    // Mix of sections with fallback None and randomized tight bounds.
                    let bounds = if (x + y + z).rem_euclid(2) == 0 {
                        let y_min = ((x + z).rem_euclid(4)) as f32;
                        let y_max = y_min + 2.0 + ((y.rem_euclid(5)) as f32);
                        Some([Vec3::new(0.0, y_min, 0.0), Vec3::new(16.0, y_max, 16.0)])
                    } else {
                        None
                    };
                    r.insert_with_bounds((x, y, z), (), bounds);
                }
            }
        }
    }
    let reachable = |k: SectionKey| (k.0 + k.1 + k.2).rem_euclid(9) != 0;
    let cameras = [
        (DVec3::new(0.5, 70.0, 0.5), 0.0, 0.0),
        (DVec3::new(-37.25, 130.5, 21.75), 135.0, 35.0),
        (DVec3::new(100.0, -60.0, -3.0), 270.0, -80.0),
        (DVec3::new(8.0, 64.0, 8.0), 45.0, 89.0),
    ];
    for (camera, yaw, pitch) in cameras {
        for radius in [2, 6, 10] {
            let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
            let view = crate::camera::view_matrix(yaw, pitch);
            let frustum = Frustum::new(super::super::frustum(projection * view));
            let mut fast = Vec::new();
            // Columns past the distance kept for distant terrain.
            let beyond = |x: i32, z: i32| (x + z).rem_euclid(3) == 0;
            r.visible(camera, radius, &frustum, reachable, beyond, &mut fast);
            let mut slow: Vec<(SectionKey, f64, [f32; 3])> = r
                .items
                .iter()
                .enumerate()
                .filter_map(|(slot, &(k, _))| {
                    let near = in_view_distance(camera_column(camera), radius, k.0, k.2);
                    if near {
                        in_view_with_bounds(k, camera, radius, &frustum, r.bounds[slot])
                            .filter(|_| reachable(k))
                    } else if beyond(k.0, k.2) {
                        in_frustum(
                            k,
                            crate::chunk::MIN_Y,
                            camera,
                            &frustum,
                            false,
                            r.bounds[slot],
                        )
                    } else {
                        None
                    }
                    .map(|(d, o)| (k, d, o.to_array()))
                })
                .collect();
            slow.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            let fast: Vec<_> = fast
                .iter()
                .map(|v| {
                    assert_eq!(r.items[v.slot as usize].0, v.key);
                    (v.key, f64::from_bits(v.distance), v.origin)
                })
                .collect();
            assert!(!slow.is_empty());
            assert_eq!(fast, slow, "{camera} {yaw} {pitch} {radius}");
        }
    }
}

#[test]
fn columns_entirely_inside_skip_no_section() {
    // Short columns ahead of the camera: most lie entirely inside.
    let mut r = Resident::default();
    for x in -12i32..=12 {
        for z in 1..=12 {
            for y in 3..6 {
                if (x + y + z).rem_euclid(3) != 0 {
                    r.insert((x, y, z), ());
                }
            }
        }
    }
    let camera = DVec3::new(0.5, -8.0, 0.5);
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let frustum = Frustum::new(super::super::frustum(
        projection * crate::camera::view_matrix(0.0, 5.0),
    ));
    let inside = r
        .column_headers
        .iter()
        .filter(|c| {
            let min = origin((c.x, c.low, c.z), crate::chunk::MIN_Y, camera).as_vec3();
            let top = origin((c.x, c.high, c.z), crate::chunk::MIN_Y, camera).as_vec3();
            frustum.contains(min, top + Vec3::splat(16.0))
        })
        .count();
    assert!(inside > 50 && inside < r.columns.len(), "{inside}");
    let mut fast = Vec::new();
    r.visible(camera, 12, &frustum, |_| true, |_, _| false, &mut fast);
    let mut slow: Vec<_> = r
        .items
        .iter()
        .filter_map(|&(k, _)| in_view(k, camera, 12, &frustum).map(|(d, _)| (d, k)))
        .collect();
    slow.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let fast: Vec<_> = fast
        .iter()
        .map(|v| (f64::from_bits(v.distance), v.key))
        .collect();
    assert_eq!(fast, slow);
}

/// Every key reaches its value and mark through its slot and column, every
/// column's bounds and sections match the keys, and its marked list holds
/// its marked sections.
fn check(r: &Resident<u32>, model: &HashMap<SectionKey, (u32, bool)>) {
    assert_eq!(r.len(), model.len());
    assert_eq!(r.columns.len(), r.column_headers.len());
    let mut seen = 0;
    for (ci, (header, column)) in r.column_headers.iter().zip(&r.columns).enumerate() {
        assert!(!column.sections.is_empty());
        assert_eq!(column.sections.len(), column.section_bounds.len());
        assert_eq!(column.marked.len(), column.marked_bounds.len());
        assert_eq!(r.column_has_marked(ci), !column.marked.is_empty());
        let ys: Vec<i32> = column.sections.iter().map(|s| s.0).collect();
        assert_eq!(header.low, *ys.iter().min().unwrap());
        assert_eq!(header.high, *ys.iter().max().unwrap());
        for (&(y, slot), &resolved) in column.sections.iter().zip(&column.section_bounds) {
            let (key, value) = &r.items[slot as usize];
            assert_eq!(*key, (header.x, y, header.z));
            assert_eq!(model[key], (*value, r.marked[slot as usize]));
            assert_eq!(resolved, resolve_bounds(r.bounds[slot as usize]));
            seen += 1;
        }
        for (&(_, slot), &resolved) in column.marked.iter().zip(&column.marked_bounds) {
            assert_eq!(resolved, resolve_bounds(r.bounds[slot as usize]));
        }
        let mut marked: Vec<(i32, u32)> = column
            .sections
            .iter()
            .copied()
            .filter(|&(_, slot)| r.marked[slot as usize])
            .collect();
        let mut listed = column.marked.clone();
        marked.sort_unstable();
        listed.sort_unstable();
        assert_eq!(listed, marked, "column ({}, {})", header.x, header.z);
    }
    assert_eq!(seen, model.len());
    for (key, &(_, marked)) in model {
        assert!(r.contains(*key));
        assert_eq!(r.is_marked(*key), marked, "{key:?}");
    }
}

#[test]
fn leaving_a_column_releases_only_in_range_sections_and_preserves_surviving_marks() {
    let mut r = Resident::default();
    for (value, key) in [
        (2, 6, 3),
        (0, 3, 0),
        (2, 2, 3),
        (7, 0, 1),
        (0, -1, 0),
        (0, 8, 0),
        (2, 7, 3),
        (2, 5, 3),
    ]
    .into_iter()
    .enumerate()
    {
        let marked = value % 2 == 1;
        r.insert_marked(key, value as u32, None, marked);
    }
    let mut released = Vec::new();
    // The first swaps move sections of the outgoing column. The later
    // swaps move survivors, including marked sections in other columns.
    r.remove_column((2, 3), 8, &mut released);
    r.remove_column((2, 3), 8, &mut released);
    r.remove_column((0, 0), 8, &mut released);
    assert_eq!(released, [2, 7, 0, 6, 1]);
    let survivors = HashMap::from([
        ((7, 0, 1), (3, true)),
        ((0, -1, 0), (4, false)),
        ((0, 8, 0), (5, true)),
    ]);
    check(&r, &survivors);
    assert_eq!(r.remove((7, 0, 1)), Some(3));
}

#[test]
fn every_removal_changes_the_count_and_nothing_else_does() {
    let mut r = Resident::default();
    let start = r.removals();
    r.insert((0, 0, 0), 1u32);
    r.insert((0, 1, 0), 2);
    r.insert((1, 0, 0), 3);
    r.insert((0, 0, 0), 4);
    r.set_marked((0, 0, 0), true);
    assert_eq!(r.remove((5, 0, 5)), None);
    assert_eq!(
        r.removals(),
        start,
        "inserts, replacements, marks and misses"
    );
    r.remove((0, 1, 0));
    let one = r.removals();
    assert_ne!(one, start);
    r.remove_columns(&[(1, 0)].into_iter().collect());
    let two = r.removals();
    assert_ne!(two, one);
    r.clear();
    assert_ne!(r.removals(), two);
}

/// A new mesh in a resident slot counts as one: the Shadow Cache's key sees it.
#[test]
fn a_replacement_changes_the_insertions() {
    let mut r = Resident::default();
    r.insert((0, 0, 0), 1u32);
    let once = r.insertions();
    r.set_marked((0, 0, 0), true);
    assert_eq!(r.insertions(), once, "a mark");
    r.insert((0, 0, 0), 2);
    assert_ne!(r.insertions(), once, "a replacement");
}

/// `clear_sections` empties the store: `clear` alone keeps the peak view's
/// capacity (`heap_bytes` counts it), `shrink_to_fit` gives it back, and
/// the store still works afterwards.
#[test]
fn clear_and_shrink_gives_back_the_peak_capacity() {
    let mut r = Resident::default();
    for x in -40i32..=40 {
        for z in -40i32..=40 {
            for y in 0..8 {
                r.insert_marked((x, y, z), [x, y, z], None, y % 2 == 0);
            }
        }
    }
    let peak = r.heap_bytes();
    assert!(peak > 1 << 20, "a grown store holds real capacity: {peak}");
    r.clear();
    let cleared = r.heap_bytes();
    assert!(cleared > 0, "clear alone keeps the lists' capacity");
    r.shrink_to_fit();
    assert_eq!(
        r.heap_bytes(),
        Resident::<[i32; 3]>::default().heap_bytes(),
        "an emptied, shrunk store holds no more than a fresh one"
    );
    r.insert((3, 4, 5), [3, 4, 5]);
    assert_eq!(r.find((3, 4, 5)), Some(&[3, 4, 5]));
}

#[test]
fn slots_and_columns_follow_inserts_and_removals() {
    let mut r = Resident::default();
    let mut model = HashMap::new();
    // Bounds that tell values apart.
    let bounds = |value: u32| {
        (!value.is_multiple_of(3)).then(|| [Vec3::splat((value % 5) as f32), Vec3::splat(16.0)])
    };
    // A deterministic mix of inserts, replacements and removals, marked at
    // random: a replacement can mark or unmark its section, and so can a
    // mark set alone (`set_marked`), which leaves a key not resident alone.
    let mut seed = 0x2545_f491_u32;
    for step in 0..4000u32 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let key = (
            (seed % 5) as i32 - 2,
            ((seed >> 4) % 6) as i32 - 1,
            ((seed >> 8) % 5) as i32 - 2,
        );
        if (seed >> 12).is_multiple_of(389) {
            // Every column at once (a far teleport), and one that holds nothing.
            let gone: FxHashSet<(i32, i32)> = (-2..=3)
                .flat_map(|x| (-2..=2).map(move |z| (x, z)))
                .collect();
            let mut removed = r.remove_columns(&gone);
            let mut expected: Vec<u32> = model.drain().map(|(_, (value, _))| value).collect();
            removed.sort_unstable();
            expected.sort_unstable();
            assert_eq!(removed, expected);
            assert!(r.columns.is_empty() && r.column_index.is_empty());
        } else if (seed >> 12).is_multiple_of(97) {
            // Whole columns at once: the column of `key` and the next one along x.
            // The others keep their values, bounds and marks (`check`).
            let gone: FxHashSet<(i32, i32)> =
                [(key.0, key.2), (key.0 + 1, key.2)].into_iter().collect();
            let mut removed = r.remove_columns(&gone);
            let mut expected: Vec<u32> = model
                .extract_if(|k: &SectionKey, _| gone.contains(&(k.0, k.2)))
                .map(|(_, (value, _))| value)
                .collect();
            removed.sort_unstable();
            expected.sort_unstable();
            assert_eq!(removed, expected);
        } else if (seed >> 12).is_multiple_of(3) {
            assert_eq!(r.remove(key), model.remove(&key).map(|(value, _)| value));
        } else if (seed >> 12).is_multiple_of(5) {
            let marked = (seed >> 20).is_multiple_of(2);
            r.set_marked(key, marked);
            if let Some(held) = model.get_mut(&key) {
                held.1 = marked;
            }
        } else {
            let marked = (seed >> 20).is_multiple_of(2);
            r.insert_marked(key, step, bounds(step), marked);
            model.insert(key, (step, marked));
        }
        check(&r, &model);
        // `iter_mut` yields every key once, with its value and bounds.
        let mut seen = HashSet::new();
        for (key, value, b) in r.iter_mut() {
            assert_eq!(*value, model[&key].0, "{key:?}");
            assert_eq!(b, bounds(*value), "{key:?}");
            assert!(seen.insert(key), "{key:?} twice");
        }
        assert_eq!(seen.len(), model.len());
    }
    for (_, value, _) in r.iter_mut() {
        *value += 1;
    }
    for (key, (value, _)) in &model {
        assert_eq!(r.find(*key), Some(&(value + 1)));
    }
    r.clear();
    assert_eq!(r.len(), 0);
    assert!(r.columns.is_empty() && r.marked.is_empty());
}

/// GPU frames' walk (`walk` with `marked_only_near`) is `visible` less the
/// sections within the render distance that are not marked, in the same
/// order: with marks at random, bounds reaching out of their cells, short
/// columns entirely inside the frustum, cave reach, and columns past the
/// distance kept for far terrain (GPU frames have no water mirror,
/// `gpu_frame`).
#[test]
fn the_marked_walk_is_the_walk_less_unmarked_sections_within_the_distance() {
    let mut r = Resident::default();
    let mut seed = 0x9e37_79b9_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for x in -14i32..=14 {
        for z in -14i32..=14 {
            // Short columns ahead of the first camera: most lie entirely inside.
            let rows = if z > 0 && x.abs() <= 12 { 3..6 } else { 0..24 };
            for y in rows {
                let bits = next();
                if bits.is_multiple_of(5) {
                    continue;
                }
                let bounds = match (bits >> 4) % 4 {
                    0 => None,
                    1 => Some([Vec3::splat(-1.5), Vec3::splat(17.5)]),
                    2 => Some([Vec3::new(0.0, 18.0, 0.0), Vec3::new(16.0, 20.0, 16.0)]),
                    _ => Some([Vec3::new(2.0, 0.0, 3.0), Vec3::new(14.0, 5.5, 16.0)]),
                };
                r.insert_marked((x, y, z), (), bounds, (bits >> 8).is_multiple_of(3));
            }
        }
    }
    let reachable = |k: SectionKey| (3 * k.0 + k.1 + 5 * k.2).rem_euclid(7) != 0;
    let beyond = |x: i32, z: i32| (x - z).rem_euclid(3) == 0;
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let (mut kept, mut dropped, mut inside) = (0, 0, 0);
    for (camera, yaw, pitch) in [
        (DVec3::new(0.5, -8.0, 0.5), 0.0, 5.0),
        (DVec3::new(-37.25, 130.5, 21.75), 135.0, 35.0),
        (DVec3::new(100.0, -60.0, -3.0), 270.0, -80.0),
        (DVec3::new(8.0, 64.0, 8.0), 45.0, 89.0),
    ] {
        let view = Frustum::new(super::super::frustum(
            projection * crate::camera::view_matrix(yaw, pitch),
        ));
        inside += r
            .column_headers
            .iter()
            .filter(|c| {
                let min = origin((c.x, c.low, c.z), r.min_y, camera).as_vec3();
                let top = origin((c.x, c.high, c.z), r.min_y, camera).as_vec3();
                view.contains(min, top + Vec3::splat(16.0))
            })
            .count();
        for radius in [3, 7, 12] {
            let (mut all, mut marked) = (Vec::new(), Vec::new());
            r.visible(camera, radius, &view, reachable, beyond, &mut all);
            r.walk(camera, radius, &view, reachable, beyond, true, &mut marked);
            let from = camera_column(camera);
            let near = |v: &Visible| in_view_distance(from, radius, v.key.0, v.key.2);
            let expected: Vec<Visible> = all
                .iter()
                .copied()
                .filter(|v| r.is_marked(v.key) || !near(v))
                .collect();
            assert_eq!(marked, expected, "{camera} {yaw} {pitch} {radius}");
            kept += marked.len();
            dropped += all.len() - marked.len();
        }
    }
    assert!(
        kept > 100 && dropped > 100,
        "{kept} kept, {dropped} dropped"
    );
    assert!(inside > 50, "{inside} columns entirely inside");
}

/// GPU culling frames' marked walk carries its candidates between frames too:
/// the cached walk equals the uncached one, in the same order, through mark
/// changes, mesh insertions, replacements and removals, camera turns, culling
/// mode changes, radius and graph changes. Mark and mesh changes rebuild the
/// candidates directly on the next frame with the same key instead of walking
/// uncached once.
#[test]
fn marked_camera_walk_reuses_candidates_and_matches_the_uncached_walk() {
    let mut r = Resident::default();
    let mut seed = 0x1234_5678_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for x in -9i32..=9 {
        for z in -9i32..=9 {
            for y in 0..12 {
                let bits = next();
                if bits.is_multiple_of(6) {
                    continue;
                }
                let bounds = match (bits >> 3) % 4 {
                    0 => None,
                    1 => Some([Vec3::splat(-1.0), Vec3::splat(17.0)]),
                    2 => Some([Vec3::new(0.0, 12.0, 0.0), Vec3::new(16.0, 20.0, 16.0)]),
                    _ => Some([Vec3::new(2.0, 0.0, 3.0), Vec3::new(14.0, 5.5, 16.0)]),
                };
                r.insert_marked((x, y, z), (), bounds, (bits >> 7).is_multiple_of(3));
            }
        }
    }
    // Sections the events below touch, whatever the loop skipped.
    for (key, marked) in [
        ((0, 0, 0), false),
        ((1, 0, 0), false),
        ((1, 2, 0), false),
        ((2, 1, 0), true),
        ((3, 0, 0), true),
    ] {
        r.insert_marked(key, (), None, marked);
    }
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let (mut got, mut expected) = (Vec::new(), Vec::new());
    let mut yaw = 0.0;
    let mut radius = 6;
    let mut graph_on = false;
    let mut marked = true;
    for frame in 0..112 {
        match frame {
            10 => {
                r.set_marked((0, 0, 0), true);
                r.set_marked((1, 0, 0), true);
            }
            16 => {
                r.insert_marked(
                    (1, 2, 0),
                    (),
                    Some([Vec3::splat(3.0), Vec3::splat(9.0)]),
                    true,
                );
            }
            24 => {
                r.remove((2, 1, 0));
            }
            32 => {
                r.insert_marked((2, 2, 0), (), None, true);
            }
            40 => {
                r.remove_columns(&[(-5, -5), (5, 5)].into_iter().collect());
            }
            48 => yaw = 37.0,
            62 => marked = false,
            // Ordinary cached walk: a replacement changes both bounds and mark.
            66 => {
                r.insert_marked(
                    (1, 2, 0),
                    (),
                    Some([Vec3::splat(-1.0), Vec3::splat(17.0)]),
                    false,
                );
            }
            72 => marked = true,
            80 => radius = 8,
            88 => graph_on = true,
            96 => graph_on = false,
            _ => {}
        }
        let view = Frustum::new(super::super::frustum(
            projection * crate::camera::view_matrix(yaw, 15.0),
        ));
        let step = f64::from(frame) / 16.0;
        let camera = DVec3::new(
            8.5 + step.sin() * 0.7,
            64.0 + step.cos() * 0.6,
            8.5 + step * 0.5,
        );
        let graph = graph_on.then_some(17);
        let reach = |k: SectionKey| graph.is_none() || (k.0 + 2 * k.1 + 3 * k.2).rem_euclid(5) != 0;
        got.clear();
        expected.clear();
        r.walk_camera(camera, radius, &view, graph, reach, marked, &mut got);
        r.walk(
            camera,
            radius,
            &view,
            reach,
            |_, _| false,
            marked,
            &mut expected,
        );
        assert_eq!(
            got, expected,
            "frame {frame} marked={marked} radius={radius} graph={graph:?}"
        );
        // The key changes on the first frame and on the camera turn, mode toggles,
        // radius and graph changes: only those frames walk uncached. Mark and mesh
        // changes keep the key and rebuild the candidates at once.
        let key_change = matches!(frame, 0 | 48 | 62 | 72 | 80 | 88 | 96);
        assert_eq!(
            r.flight.region.is_some(),
            !key_change,
            "frame {frame}: cached={} expected key change={key_change}",
            r.flight.region.is_some()
        );
    }
}

/// Random mark toggles, replacements and new sections each frame, with a
/// removal now and then, for the marked-only walk and the ordinary one: the
/// cached walk keeps matching the uncached walk in the same order as the
/// candidates are updated in place, including when a replacement changes both
/// bounds and mark.
#[test]
fn camera_walk_updates_candidates_through_random_changes() {
    let bounds = |bits: u32| match bits % 4 {
        0 => None,
        1 => Some([Vec3::splat(-1.0), Vec3::splat(17.0)]),
        2 => Some([Vec3::new(0.0, 10.0, 0.0), Vec3::new(16.0, 18.0, 16.0)]),
        _ => Some([Vec3::new(2.0, 0.0, 3.0), Vec3::new(14.0, 5.5, 16.0)]),
    };
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let view = Frustum::new(super::super::frustum(
        projection * crate::camera::view_matrix(10.0, 15.0),
    ));
    let camera = DVec3::new(8.5, 64.0, 8.5);
    let radius = 8;
    let reach = |_: SectionKey| true;
    for marked_only_near in [true, false] {
        let mut r = Resident::default();
        let mut seed = 0x51ed_270b_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for x in -6i32..=6 {
            for z in -6i32..=6 {
                for y in 0..8 {
                    let bits = next();
                    if bits.is_multiple_of(5) {
                        continue;
                    }
                    r.insert_marked(
                        (x, y, z),
                        (),
                        bounds(bits >> 4),
                        (bits >> 8).is_multiple_of(3),
                    );
                }
            }
        }
        let (mut got, mut expected) = (Vec::new(), Vec::new());
        for frame in 0..240u32 {
            // Leave a removal for every eighth frame; the rest are incremental.
            let removal = frame % 8 == 7;
            let ops = if removal { 1 } else { 1 + next() % 3 };
            for _ in 0..ops {
                let bits = next();
                let key = (
                    (bits % 13) as i32 - 6,
                    ((bits >> 4) % 8) as i32,
                    ((bits >> 8) % 13) as i32 - 6,
                );
                match if removal { 3 } else { (bits >> 12) % 3 } {
                    0 => r.set_marked(key, (bits >> 14) & 1 == 0),
                    1 => r.insert_marked(key, (), bounds(bits >> 14), (bits >> 20) & 1 == 0),
                    2 => {
                        let new = (
                            ((bits >> 14) % 13) as i32 - 6,
                            ((bits >> 18) % 10) as i32,
                            ((bits >> 22) % 13) as i32 - 6,
                        );
                        r.insert_marked(new, (), bounds(bits >> 3), (bits >> 24) & 1 == 0);
                    }
                    _ => {
                        r.remove(key);
                    }
                }
            }
            got.clear();
            expected.clear();
            r.walk_camera(
                camera,
                radius,
                &view,
                None,
                reach,
                marked_only_near,
                &mut got,
            );
            r.walk(
                camera,
                radius,
                &view,
                reach,
                |_, _| false,
                marked_only_near,
                &mut expected,
            );
            assert_eq!(
                got, expected,
                "frame {frame} marked_only_near={marked_only_near}"
            );
        }
    }
}

/// The old walk (every key of a hash map, sorted by distance, then two
/// lookups per visible section) against `visible` on a render distance
/// 32 world. Run with `cargo test --profile fast -p horizon-client --lib
/// -- --ignored column_walk_speed --nocapture`.
#[test]
#[ignore = "timing, not a check"]
fn column_walk_speed() {
    use std::time::{Duration, Instant};
    let mut r = Resident::default();
    let mut map = HashMap::new();
    for x in -33i32..=33 {
        for z in -33i32..=33 {
            for y in 0..24 {
                if (x * 7 + y * 3 + z * 5).rem_euclid(4) != 0 {
                    r.insert((x, y, z), [x, y, z]);
                    map.insert((x, y, z), [x, y, z]);
                }
            }
        }
    }
    let camera = DVec3::new(8.5, 100.0, 8.5);
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 1024.0);
    let frustum = Frustum::new(super::super::frustum(
        projection * crate::camera::view_matrix(30.0, 35.0),
    ));
    let (mut old, mut new) = (Duration::MAX, Duration::MAX);
    let (mut list, mut keys) = (Vec::new(), Vec::new());
    let mut sum = 0i64;
    for _ in 0..200 {
        let t = Instant::now();
        keys.clear();
        keys.extend(
            map.keys().filter_map(|&k| {
                in_view(k, camera, 32, &frustum).map(|(d, o)| (k, d, o.to_array()))
            }),
        );
        keys.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
        for (k, _, _) in &keys {
            sum += i64::from(map[k][1] + map[k][0]);
        }
        old = old.min(t.elapsed());
        let t = Instant::now();
        list.clear();
        r.visible(camera, 32, &frustum, |_| true, |_, _| false, &mut list);
        for v in &list {
            sum += i64::from(r.get(v.slot)[1] + r.get(v.slot)[0]);
        }
        new = new.min(t.elapsed());
    }
    assert_eq!(keys.len(), list.len());
    println!(
        "{} resident, {} visible: old walk {old:?}, column walk {new:?} (checksum {sum})",
        r.len(),
        list.len()
    );
}

#[test]
fn tight_mesh_bounds_culls_section_outside_frustum() {
    let mut r = Resident::default();
    let key = (0, 0, 0);
    // Section geometry only occupies local Y in [0.0, 2.0]
    let tight = Some([Vec3::new(0.0, 0.0, 0.0), Vec3::new(16.0, 2.0, 16.0)]);
    r.insert_with_bounds(key, (), tight);

    let camera = DVec3::new(8.0, f64::from(crate::chunk::MIN_Y + 15), -2.0);
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let view = crate::camera::view_matrix(0.0, -60.0);
    let frustum = Frustum::new(super::super::frustum(projection * view));

    // Tight bounds culls the section whose geometry is entirely outside the frustum
    let mut out = Vec::new();
    r.visible(camera, 4, &frustum, |_| true, |_, _| false, &mut out);
    assert!(
        out.is_empty(),
        "tight bounds should cull section whose geometry is below frustum"
    );

    // With fallback 16x16x16 bounds, the section intersects the frustum and is visible
    r.insert_with_bounds(key, (), None);
    out.clear();
    r.visible(camera, 4, &frustum, |_| true, |_, _| false, &mut out);
    assert_eq!(
        out.len(),
        1,
        "full 16x16x16 bounds intersect frustum and are accepted"
    );
}

#[test]
#[ignore = "benchmark"]
fn tight_bounds_benchmark() {
    use std::time::Instant;

    let mut r_fallback = Resident::default();
    let mut r_tight = Resident::default();

    let radius = 16;
    for x in -radius..=radius {
        for z in -radius..=radius {
            // Section 0..4: underground rock
            for y in 0..4 {
                r_fallback.insert((x, y, z), ());
                r_tight.insert_with_bounds((x, y, z), (), None);
            }
            // Section 4: surface terrain with grass / hills (e.g. Y in [0, 4] or [0, 6])
            let height = 2.0 + (((x * 3 + z * 5).rem_euclid(5)) as f32) * 1.5;
            let surface_bounds = Some([Vec3::new(0.0, 0.0, 0.0), Vec3::new(16.0, height, 16.0)]);
            r_fallback.insert((x, 4, z), ());
            r_tight.insert_with_bounds((x, 4, z), (), surface_bounds);
        }
    }

    println!("\n=== Tight Bounds Culling Benchmark ===");
    println!("Total Resident Sections: {}", r_tight.len());

    let test_views = [
        ("Looking level across terrain (pitch 0°)", 0.0, 0.0),
        ("Looking slightly up (pitch -15°)", 45.0, -15.0),
        ("Looking up towards sky (pitch -35°)", 90.0, -35.0),
        ("Looking down at ground (pitch 25°)", 180.0, 25.0),
        ("Diagonal view (yaw 135°, pitch -10°)", 135.0, -10.0),
    ];

    let camera = DVec3::new(8.0, f64::from(crate::chunk::MIN_Y + 4 * 16 + 10), 8.0);
    let projection = super::super::world_projection(70.0, 16.0 / 9.0, 512.0);

    for (desc, yaw, pitch) in test_views {
        let view = crate::camera::view_matrix(yaw, pitch);
        let frustum = Frustum::new(super::super::frustum(projection * view));

        let mut out_fallback = Vec::new();
        let mut out_tight = Vec::new();

        r_fallback.visible(
            camera,
            radius,
            &frustum,
            |_| true,
            |_, _| false,
            &mut out_fallback,
        );
        r_tight.visible(
            camera,
            radius,
            &frustum,
            |_| true,
            |_, _| false,
            &mut out_tight,
        );

        let culled_extra = out_fallback.len().saturating_sub(out_tight.len());
        let pct_saved = if !out_fallback.is_empty() {
            (culled_extra as f64 / out_fallback.len() as f64) * 100.0
        } else {
            0.0
        };

        // Timing over 1,000 passes
        let iters = 1_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            out_fallback.clear();
            r_fallback.visible(
                camera,
                radius,
                &frustum,
                |_| true,
                |_, _| false,
                &mut out_fallback,
            );
        }
        let dur_fallback = t0.elapsed();

        let t1 = Instant::now();
        for _ in 0..iters {
            out_tight.clear();
            r_tight.visible(
                camera,
                radius,
                &frustum,
                |_| true,
                |_, _| false,
                &mut out_tight,
            );
        }
        let dur_tight = t1.elapsed();

        println!(
            "{desc}\n  Fallback 16x16: {} sections | {:?}\n  Tight Bounds:   {} sections | {:?}\n  Reduction:      -{} sections ({:.1}% culled)\n",
            out_fallback.len(),
            dur_fallback / iters,
            out_tight.len(),
            dur_tight / iters,
            culled_extra,
            pct_saved
        );
    }
}
