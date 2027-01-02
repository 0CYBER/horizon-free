use super::*;
use std::collections::HashMap;

/// The centre of a section, in a world whose section 0 starts at y 0.
fn at(key: SectionKey) -> DVec3 {
    DVec3::new(
        f64::from(key.0) * 16.0 + 8.0,
        f64::from(key.1) * 16.0 + 8.0,
        f64::from(key.2) * 16.0 + 8.0,
    )
}

#[test]
fn open_space_reaches_the_whole_box() {
    let mut o = Occlusion::new(0, 4);
    o.settle(at((0, 1, 0)), 2);
    for x in -2..=2 {
        for z in -2..=2 {
            for y in -1..=4 {
                assert!(o.contains((x, y, z)), "{x} {y} {z}");
            }
        }
    }
    assert!(!o.contains((3, 1, 0)));
}

#[test]
fn closed_neighbours_hide_what_is_behind_them() {
    let mut o = Occlusion::new(0, 4);
    for (dx, dy, dz) in STEPS {
        o.set((dx, 1 + dy, dz), 0);
    }
    o.settle(at((0, 1, 0)), 3);
    assert!(o.contains((1, 1, 0)), "a neighbour is seen");
    assert!(!o.contains((2, 1, 0)), "nothing shows through it");
    o.set((1, 1, 0), ALL_VISIBLE);
    o.settle(at((0, 1, 0)), 3);
    assert!(o.contains((2, 1, 0)));
}

/// `visible_for_camera` answers only for the box of the graph it holds, and
/// only for the camera that search started from. Everywhere else it says
/// unknown, so the caller keeps the geometry.
#[test]
fn visible_for_camera_is_unknown_outside_its_box_and_its_camera() {
    // No graph yet: nothing to answer with.
    assert_eq!(
        Occlusion::new(0, 4).visible_for_camera((0, 1, 0), (0, 1, 0)),
        None
    );
    let mut o = Occlusion::new(0, 4);
    o.settle(at((0, 1, 0)), 2);
    let from = o.columns.section_of(at((0, 1, 0)));
    assert_eq!(from, (0, 1, 0), "the camera section searched from");
    // Inside the searched box the answer is `contains`, its edges too.
    for x in -2..=2 {
        for z in -2..=2 {
            for y in -1..=4 {
                assert_eq!(
                    o.visible_for_camera((x, y, z), from),
                    Some(o.contains((x, y, z))),
                    "{x} {y} {z}"
                );
            }
        }
    }
    assert_eq!(
        o.visible_for_camera((2, 1, 0), from),
        Some(true),
        "the box's edge"
    );
    // Off the box's sides, below it, or above the level: unknown.
    for key in [
        (3, 1, 0),
        (-3, 1, 0),
        (0, 1, 3),
        (0, 1, -3),
        (0, -2, 0),
        (0, 5, 0),
    ] {
        assert_eq!(o.visible_for_camera(key, from), None, "{key:?}");
    }
    // Another camera section: this graph is not about it.
    assert_eq!(o.visible_for_camera((0, 1, 0), (1, 1, 0)), None);
}

/// The answer follows the graph: a closed wall hides the section behind it,
/// and opening the wall shows it again.
#[test]
fn visible_for_camera_reports_what_the_graph_hides() {
    let mut o = Occlusion::new(0, 4);
    for (dx, dy, dz) in STEPS {
        o.set((dx, 1 + dy, dz), 0);
    }
    o.settle(at((0, 1, 0)), 3);
    let from = (0, 1, 0);
    assert_eq!(
        o.visible_for_camera((1, 1, 0), from),
        Some(true),
        "the wall itself"
    );
    assert_eq!(
        o.visible_for_camera((2, 1, 0), from),
        Some(false),
        "hidden behind it"
    );
    o.set((1, 1, 0), ALL_VISIBLE);
    o.settle(at((0, 1, 0)), 3);
    assert_eq!(o.visible_for_camera((2, 1, 0), from), Some(true));
}

/// Faces `a` and `b` of a section see each other, nothing else does.
fn connects(a: usize, b: usize) -> u64 {
    1 << (a * 6 + b) | 1 << (b * 6 + a)
}

/// #629 / #782 rule 1: a section first entered through a face that leads
/// nowhere still leads on through the face it is entered through later.
#[test]
fn a_section_leads_on_through_every_face_it_is_entered_through() {
    let mut o = Occlusion::new(0, 4);
    // (1, 1, 1) is reached through its west face first (from (0, 1, 1),
    // queued before (1, 1, 0)), then through its north face. Only north
    // leads on, to the east.
    o.set((1, 1, 1), connects(2, 5));
    // Every other way into (2, 1, 1) is closed.
    for key in [(2, 1, 0), (2, 0, 1), (2, 2, 1)] {
        o.set(key, 0);
    }
    o.settle(at((0, 1, 0)), 3);
    let graph = o.graph.as_ref().expect("searched");
    let i = graph.index((1, 1, 1)).unwrap();
    assert_eq!(
        graph.entered[i],
        1 << 2 | 1 << 4,
        "entered from north and west"
    );
    assert!(o.contains((2, 1, 1)), "seen through the north face");
}

#[test]
fn frames_never_wait_and_partial_updates_open_at_once() {
    let mut o = Occlusion::new(0, 4);
    for (dx, dy, dz) in STEPS {
        o.set((dx, 1 + dy, dz), 0);
    }
    let camera = at((0, 1, 0));
    o.settle(camera, 3);
    assert!(!o.contains((2, 1, 0)));
    // Opening the wall shows what is behind it in the same frame, from the
    // graph the frame has, whether or not the full search has finished.
    o.set((1, 1, 0), ALL_VISIBLE);
    o.update(camera, 3);
    assert!(o.contains((2, 1, 0)));
    assert!(o.contains((3, 1, 0)));
    // Closing it again lasts until the next full search lands.
    o.set((1, 1, 0), 0);
    o.settle(camera, 3);
    o.settle(camera, 3);
    assert!(!o.contains((2, 1, 0)));
}

/// An opening leads on through a section the graph already has.
#[test]
fn an_opening_shows_what_is_behind_a_section_already_reached() {
    let mut o = Occlusion::new(0, 4);
    for x in -6..=6 {
        for z in -6..=6 {
            for y in [0, 2, 3] {
                o.set((x, y, z), 0);
            }
        }
    }
    o.set((1, 1, -1), 0);
    o.set((1, 1, -2), 0);
    let camera = DVec3::new(1.0, 24.0, 1.0);
    o.settle(camera, 6);
    assert!(o.contains((2, 1, -1)) && !o.contains((2, 1, -2)));
    // The line to (47, 24, -17) now gets there.
    o.set((1, 1, -1), ALL_VISIBLE);
    o.propagate_changes();
    assert!(o.contains((2, 1, -2)));
}

/// A teleport within the section leaves the old graph's sight behind.
#[test]
fn a_jump_within_the_section_hides_nothing_in_sight() {
    let mut o = Occlusion::new(0, 4);
    for y in 0..4 {
        o.set((1, y, 0), 0);
    }
    o.settle(DVec3::new(1.0, 24.0, 1.0), 6);
    assert!(!o.contains((3, 1, 1)), "behind the wall");
    // From here the line to (56, 24, 24) passes around it.
    o.update(DVec3::new(15.0, 24.0, 15.9), 6);
    assert!(o.contains((3, 1, 1)));
    // A step beyond the margin keeps the graph until the next one.
    o.settle(DVec3::new(1.0, 24.0, 1.0), 6);
    o.settle(DVec3::new(1.0, 24.0, 1.0), 6);
    o.update(DVec3::new(5.0, 24.0, 1.0), 6);
    assert!(o.graph.is_some());
}

/// Sections that only closed leave a search due for later; anything that
/// opened, or a step to another section, starts one at once.
#[test]
fn only_closed_sections_leave_the_next_search_for_later() {
    let mut o = Occlusion::new(0, 4);
    let camera = at((0, 1, 0));
    o.set((2, 1, 0), 0);
    o.settle(camera, 3);
    o.set((1, 1, 0), 0);
    let due = o.search_with_edits();
    o.rested = Instant::now() + Duration::from_secs(3600);
    o.update(camera, 3);
    assert_eq!(o.started + 1, due, "a closed section waits");
    o.rested = Instant::now();
    o.update(camera, 3);
    assert_eq!(o.started, due, "until the wait is over");
    o.settle(camera, 3);
    o.set((1, 0, 0), 0);
    let due = o.search_with_edits();
    o.rested = Instant::now() + Duration::from_secs(3600);
    o.set((2, 1, 0), ALL_VISIBLE);
    o.update(camera, 3);
    assert_eq!(o.started, due, "an opened one does not");
    o.settle(camera, 3);
    o.set((1, 1, 1), 0);
    o.update(at((1, 1, 0)), 3);
    assert!(o.is_current() || o.running.is_some());
    assert!(!o.dirty, "another section does not either");
}

#[test]
fn a_graph_that_lost_the_camera_culls_nothing() {
    let mut o = Occlusion::new(0, 4);
    for (dx, dy, dz) in STEPS {
        o.set((dx, 1 + dy, dz), 0);
    }
    o.settle(at((0, 1, 0)), 3);
    assert!(!o.contains((3, 1, 0)));
    // The camera jumped past the wall; the next search is still running.
    let o = &mut o;
    o.update(at((3, 1, 0)), 3);
    if o.running.is_some() {
        assert!(o.contains((3, 1, 0)));
    }
    o.settle(at((3, 1, 0)), 3);
    assert!(o.contains((3, 1, 0)));
    assert!(
        !o.contains((0, 1, 0)),
        "the old camera section is walled in"
    );
}

/// #1037: from far above or below the world, the search starts from the
/// world's top or bottom layer (`initializeQueueForFullUpdate`), so the
/// ground stays drawn at any height.
#[test]
fn a_camera_outside_the_world_sees_it_from_its_top_or_bottom() {
    for from in [(0, 6, 0), (0, 9, 0), (2, 40, -1), (0, -1, 0), (1, -7, 0)] {
        let mut o = Occlusion::new(0, 6);
        o.settle(at(from), 3);
        for x in -1..=5 {
            for z in -4..=2 {
                for y in 0..6 {
                    let inside = (x - from.0).abs() <= 3 && (z - from.2).abs() <= 3;
                    assert_eq!(o.contains((x, y, z)), inside, "{from:?}: {x} {y} {z}");
                }
            }
        }
        assert!(
            !o.contains(from),
            "{from:?}: the camera's own section is not in the world"
        );
    }
}

/// Seeds enter through the outer face and never turn back up (down)
/// or towards the camera's column.
#[test]
fn a_closed_top_layer_hides_the_world_from_above() {
    let mut o = Occlusion::new(0, 6);
    for x in -3..=3 {
        for z in -3..=3 {
            o.set((x, 5, z), 0);
        }
    }
    o.settle(at((0, 30, 0)), 3);
    assert!(
        o.contains((0, 5, 0)) && o.contains((3, 5, -3)),
        "the top is seen"
    );
    assert!(
        !o.contains((0, 4, 0)) && !o.contains((2, 1, 2)),
        "nothing under it"
    );
    assert!(!o.contains((0, 6, 0)), "seeds don't step back up");
    // From below, the open bottom layer shows everything up to the lid.
    o.settle(at((0, -9, 0)), 3);
    assert!(o.contains((0, 0, 0)) && o.contains((1, 4, 1)) && o.contains((1, 5, 1)));
    assert!(!o.contains((0, -1, 0)), "seeds don't step back down");
}

/// Vanilla's `runUpdates` as written (a map of nodes and a FIFO queue) without
/// its distant step test, over the same box: whether each cell is reached. A
/// section entered through another face later leads on again: vanilla's order
/// misses some with the camera outside the world.
fn reference(columns: &Columns, camera: DVec3, radius: i32) -> Vec<bool> {
    struct Node {
        directions: u8,
        sources: u8,
    }
    let from = columns.section_of(camera);
    let y0 = -1;
    let height = columns.sections + 2;
    let side = 2 * radius + 1;
    let index = |k: SectionKey| {
        let (dx, dz, dy) = (k.0 - from.0, k.2 - from.2, k.1 - y0);
        (dx.abs() <= radius && dz.abs() <= radius && (0..height).contains(&dy))
            .then(|| (((dz + radius) * side + dx + radius) * height + dy) as usize)
    };
    let block = |k: SectionKey| [k.0 * 16, k.1 * 16 + columns.min_y, k.2 * 16];
    let mut nodes: HashMap<SectionKey, Node> = HashMap::new();
    let mut queue = VecDeque::new();
    if (0..columns.sections).contains(&from.1) {
        nodes.insert(
            from,
            Node {
                directions: 0,
                sources: 0,
            },
        );
        queue.push_back(from);
    } else {
        // initializeQueueForFullUpdate from outside the world.
        let above = from.1 >= columns.sections;
        let (y, travel) = if above {
            (columns.sections - 1, 0)
        } else {
            (0, 1)
        };
        let camera_block = [camera.x.floor() as i64, camera.z.floor() as i64];
        let mut seeds = Vec::new();
        for x in -radius..=radius {
            for z in -radius..=radius {
                let key = (from.0 + x, y, from.2 + z);
                let mut directions = 1 << travel;
                if x > 0 {
                    directions |= 1 << 5;
                } else if x < 0 {
                    directions |= 1 << 4;
                }
                if z > 0 {
                    directions |= 1 << 3;
                } else if z < 0 {
                    directions |= 1 << 2;
                }
                let origin = block(key);
                let dx = camera_block[0] - i64::from(origin[0] + 8);
                let dz = camera_block[1] - i64::from(origin[2] + 8);
                seeds.push((dx * dx + dz * dz, key, directions));
            }
        }
        seeds.sort_by_key(|seed| seed.0);
        for (_, key, directions) in seeds {
            nodes.insert(
                key,
                Node {
                    directions,
                    sources: 1 << travel,
                },
            );
            queue.push_back(key);
        }
    }
    while let Some(key) = queue.pop_front() {
        let node = &nodes[&key];
        let (directions, sources) = (node.directions, node.sources);
        let vis = columns.get(key);
        for (d, step) in STEPS.iter().enumerate() {
            let next = (key.0 + step.0, key.1 + step.1, key.2 + step.2);
            if next.1 < -1 || next.1 > columns.sections || index(next).is_none() {
                continue;
            }
            if directions & (1 << (d ^ 1)) != 0 {
                continue;
            }
            // facesCanSeeEachother(source.getOpposite(), direction).
            if sources != 0
                && !(0..6).any(|s| sources & (1 << s) != 0 && vis & (1 << ((s ^ 1) * 6 + d)) != 0)
            {
                continue;
            }
            match nodes.get_mut(&next) {
                Some(existing) => {
                    if existing.sources & (1 << d) == 0 {
                        existing.sources |= 1 << d;
                        queue.push_back(next);
                    }
                }
                None => {
                    nodes.insert(
                        next,
                        Node {
                            directions: directions | 1 << d,
                            sources: 1 << d,
                        },
                    );
                    queue.push_back(next);
                }
            }
        }
    }
    let mut reached = vec![false; (side * side * height) as usize];
    for key in nodes.keys() {
        reached[index(*key).unwrap()] = true;
    }
    reached
}

fn xorshift(mut seed: u64) -> impl FnMut() -> u64 {
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    }
}

fn random_world(o: &mut Occlusion, seed: u64, count: usize, spread: i32) {
    let mut next = xorshift(seed);
    let span = (2 * spread + 1) as u64;
    for _ in 0..count {
        let r = next();
        let key = (
            (r % span) as i32 - spread,
            ((r >> 8) % 6) as i32,
            ((r >> 16) % span) as i32 - spread,
        );
        // Open, half open or nearly closed sections.
        let vis = match r >> 40 & 3 {
            0 => next() & next() & next(),
            1 => next(),
            _ => next() | next(),
        };
        o.set(key, vis & ALL_VISIBLE);
    }
}

fn reached(o: &Occlusion) -> Vec<bool> {
    let graph = o.graph.as_ref().expect("searched");
    graph.directions.iter().map(|&d| d & REACHED != 0).collect()
}

/// `count` straight lines from random points of `eye`'s cell, as far as they get
/// through open sections: every section of the world one enters, in the box.
/// Written against the sections alone, not the search.
fn lines(
    columns: &Columns,
    eye: Eye,
    radius: i32,
    count: usize,
    mut enters: impl FnMut(SectionKey),
) {
    let from = eye.section;
    let cells = f64::from(CELLS);
    let mut next = xorshift(0x5851_f42d_4c95_7f2d);
    let mut unit = || (next() >> 11) as f64 / (1u64 << 53) as f64;
    for _ in 0..count {
        // Nearly along an axis or a diagonal too, where a line stays in sight longest.
        let flat = [1.0, 0.3, 0.02][(unit() * 3.0) as usize];
        let way = [0, 1, 2].map(|_| (unit() * 2.0 - 1.0) * if unit() < 0.5 { flat } else { 1.0 });
        let mut at = [from.0, from.1, from.2];
        let forward = way.map(|w| w > 0.0);
        let mut left = [0, 1, 2].map(|a: usize| {
            let inside = (f64::from(eye.cell[a]) + unit()) / cells;
            (if forward[a] { 1.0 - inside } else { inside }) / way[a].abs()
        });
        let mut entered = None;
        loop {
            let a = (0..3).min_by(|&a, &b| left[a].total_cmp(&left[b])).unwrap();
            // down, up, north, south, west, east
            let out = [4, 0, 2][a] + usize::from(forward[a]);
            let was_inside = (0..columns.sections).contains(&at[1]);
            if let (Some(face), true) = (entered, was_inside) {
                let key = (at[0], at[1], at[2]);
                if columns.get(key) >> (face * 6 + out) & 1 == 0 {
                    break;
                }
            }
            at[a] += if forward[a] { 1 } else { -1 };
            left[a] += 1.0 / way[a].abs();
            entered = Some(out ^ 1);
            let away = (at[0] - from.0).abs().max((at[2] - from.2).abs());
            let inside = (0..columns.sections).contains(&at[1]);
            if away > radius || (!inside && (was_inside || (at[1] < 0) != forward[1])) {
                break;
            }
            if inside {
                enters((at[0], at[1], at[2]));
            }
        }
    }
}

/// `o` keeps every section a line from the camera's section enters, and no
/// cell a walk that only leads away from the camera does not reach. How many
/// cells it culls that such a walk does reach.
fn check_sight(o: &Occlusion, camera: DVec3, radius: i32) -> usize {
    let from = o.columns.section_of(camera);
    lines(&o.columns, o.columns.eye(camera), radius, 20_000, |key| {
        assert!(o.contains(key), "hid {key:?}, in sight of {from:?}");
    });
    let walk = reference(&o.columns, camera, radius);
    let (side, height) = (2 * radius + 1, o.columns.sections + 2);
    let graph = o.graph.as_ref().expect("searched");
    let mut culled = 0;
    for (i, &walked) in walk.iter().enumerate() {
        let (column, y) = (i as i32 / height, i as i32 % height - 1);
        let (x, z) = (column % side - radius, column / side - radius);
        let key = (from.0 + x, y, from.2 + z);
        let kept = o.contains(key);
        assert!(
            walked || !kept || y >= graph.y0 + graph.height,
            "kept {key:?}, which nothing leads to from {from:?}"
        );
        culled += usize::from(walked && !kept);
    }
    culled
}

/// #21432: what is in sight from anywhere in the camera's section is never
/// culled, near or far, and much of what only a bent path leads to is.
#[test]
fn nothing_in_sight_is_culled() {
    let mut culled = 0;
    for seed in [0x9e37_79b9, 7, 0xdead_beef] {
        for (spread, count, radius) in [(6, 900, 6), (12, 2600, 12)] {
            let mut o = Occlusion::new(0, 6);
            random_world(&mut o, seed, count, spread);
            for from in [(0, 2, 0), (3, 0, -2), (-5, 5, 4), (1, -1, 1), (0, 7, 0)] {
                let camera = at(from) + DVec3::new(3.3, -5.7, 1.9);
                o.settle(camera, radius);
                o.settle(camera, radius);
                culled += check_sight(&o, camera, radius);
            }
        }
    }
    assert!(culled > 1000, "sections out of sight are culled ({culled})");
}

/// A clamped search may conservatively show sections above its searched
/// box, but it must never hide one that the full-height search reaches.
#[test]
#[ignore = "daily"]
fn vertical_clamping_only_adds_overdraw() {
    let mut compared = 0;
    let mut overdraw = 0;
    let mut clamped = 0;
    for seed in [0x9e37_79b9, 7, 0xdead_beef, 0x2545_f491] {
        for (spread, count, radius) in [(6, 900, 6), (12, 2600, 12)] {
            let mut o = Occlusion::new(0, 24);
            random_world(&mut o, seed, count, spread);
            let camera = at((0, 2, 0)) + DVec3::new(3.3, -5.7, 1.9);
            o.settle(camera, radius);
            let graph = o.graph.as_ref().expect("searched");
            clamped += usize::from(graph.height < o.columns.sections + 2);
            let from = o.columns.section_of(camera);
            // The same world with a top section that only does not lead back
            // through the face it is entered by, which nothing asks: its
            // search covers the full height.
            let mut full = Occlusion::new(0, 24);
            random_world(&mut full, seed, count, spread);
            full.set((0, 23, 0), ALL_VISIBLE & !1);
            full.settle(camera, radius);
            assert_eq!(full.graph.as_ref().expect("searched").height, 26);
            for x in from.0 - radius..=from.0 + radius {
                for z in from.2 - radius..=from.2 + radius {
                    for y in -1..=o.columns.sections {
                        let key = (x, y, z);
                        let expected = full.contains(key);
                        let actual = o.contains(key);
                        compared += 1;
                        assert!(
                            !expected || actual,
                            "clamped search hid {key:?} for seed {seed:#x}, spread {spread}, radius {radius}; from={from:?}, y0={}, height={}, expected={expected}, actual={actual}",
                            graph.y0,
                            graph.height
                        );
                        overdraw += usize::from(actual && !expected);
                        if actual && !expected {
                            assert!(
                                y >= graph.y0 + graph.height,
                                "overdraw must be above the clamped box: {key:?}, y0={}, height={}",
                                graph.y0,
                                graph.height
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(clamped > 0, "the comparison exercised a clamped search");
    assert!(compared > 50_000, "compared {compared} sections");
    assert!(overdraw > 0, "the conservative top-cell rule was exercised");
}

/// #782 rule 2: behind a wall, a section a walk reaches around its edge is
/// culled when it lies in the wall's shadow.
#[test]
fn distant_sections_behind_a_wall_are_culled() {
    let mut o = Occlusion::new(0, 4);
    // A closed wall at x 2, z -2..=2, the whole height.
    for z in -2..=2 {
        for y in -1..=4 {
            o.set((2, y, z), 0);
        }
    }
    let camera = at((0, 1, 0));
    o.settle(camera, 12);
    let walk = reference(&o.columns, camera, 12);
    let graph = o.graph.as_ref().expect("searched");
    let behind = graph.index((9, 1, 3)).unwrap();
    assert!(walk[behind], "reached around the wall's edge");
    assert!(!o.contains((9, 1, 3)), "but every line to it is hidden");
    assert!(o.contains((5, 1, 9)), "a section off to the side is seen");
}

/// `cargo test --profile fast -p horizon-client --lib occlusion::tests::search_cost -- --ignored --nocapture`:
/// full searches at render distance 32 over a world with open sky above
/// y 64 and caves below it.
#[test]
#[ignore]
fn search_cost() {
    let mut o = Occlusion::new(-64, 24);
    let mut next = xorshift(0x9e37_79b9_u64);
    for x in -40..=40 {
        for z in -40..=40 {
            for y in 0..24 {
                let vis = if y >= 8 {
                    ALL_VISIBLE
                } else if next().is_multiple_of(5) {
                    next() & ALL_VISIBLE
                } else {
                    0
                };
                o.set((x, y, z), vis);
            }
        }
    }
    let eye = o.columns.eye(DVec3::new(3.3, 70.2, -5.6));
    let mut scratch = SearchScratch::default();
    let mut graph = Graph::default();
    let mut best = f64::MAX;
    for _ in 0..12 {
        let started = std::time::Instant::now();
        graph.search(&o.columns, eye, 34, &mut scratch);
        best = best.min(started.elapsed().as_secs_f64() * 1000.0);
    }
    let reached = graph
        .directions
        .iter()
        .filter(|&&d| d & REACHED != 0)
        .count();
    println!("search_cost: best {best:.2} ms over 12, {reached} reached");
}

/// Removed columns see through every face: the graph is the one of a world that
/// never had them, whether some columns go or all of them (a teleport).
#[test]
fn removed_columns_leave_the_graph_of_a_world_without_them() {
    fn without(o: &Occlusion, gone: &FxHashSet<(i32, i32)>) -> Occlusion {
        let mut fresh = Occlusion::new(0, 6);
        for (&(x, z), &slot) in &o.columns.map {
            if !gone.contains(&(x, z)) {
                for (y, &vis) in o.columns.slab.column(slot).iter().enumerate() {
                    fresh.set((x, y as i32, z), vis);
                }
            }
        }
        fresh
    }
    let camera = at((0, 2, 0));
    let mut o = Occlusion::new(0, 6);
    random_world(&mut o, 0x51ed_2701, 900, 6);
    o.settle(camera, 6);
    let some: FxHashSet<(i32, i32)> = (-6..=6)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    let mut expected = without(&o, &some);
    o.remove_columns(&some);
    o.settle(camera, 6);
    expected.settle(camera, 6);
    let graph = |o: &Occlusion| o.graph.as_ref().expect("searched").directions.clone();
    assert_eq!(graph(&o), graph(&expected));

    let all: FxHashSet<(i32, i32)> = o.columns.map.keys().copied().collect();
    o.remove_columns(&all);
    assert!(o.contains((40, 3, 40)), "no graph from the old view culls");
    random_world(&mut o, 0x2545_f491, 900, 6);
    let mut arrived = Occlusion::new(0, 6);
    random_world(&mut arrived, 0x2545_f491, 900, 6);
    o.settle(camera, 6);
    arrived.settle(camera, 6);
    assert_eq!(graph(&o), graph(&arrived));
}

/// The worker's graph is the one the render thread would compute.
#[test]
fn the_worker_matches_a_search_on_the_render_thread() {
    let mut o = Occlusion::new(0, 6);
    random_world(&mut o, 0x9e37_79b9, 800, 6);
    for from in [(0, 2, 0), (3, 0, -2), (-5, 5, 4)] {
        let camera = at(from);
        o.settle(camera, 6);
        o.settle(camera, 6);
        let mut local = Graph::default();
        local.search(
            &o.columns,
            o.columns.eye(camera),
            6,
            &mut SearchScratch::default(),
        );
        let graph = o.graph.as_ref().expect("searched");
        assert_eq!(graph.directions, local.directions);
        assert_eq!(graph.entered, local.entered);
    }
}

#[test]
fn vertical_clamping_bounds_height_and_reaches_open_sky() {
    let mut o = Occlusion::new(0, 24);
    o.set((0, 5, 0), 0); // Wall at section 5
    o.settle(at((0, 2, 0)), 4);
    let graph = o.graph.as_ref().expect("searched");
    assert_eq!(graph.height, 5 + 3);
    assert!(o.contains((0, 2, 0)), "camera section is reached");
    assert!(o.contains((1, 20, 1)), "open air column is reached");

    // An enclosed cave cannot reach the sky
    let mut cave = Occlusion::new(0, 24);
    for (dx, dy, dz) in STEPS {
        cave.set((dx, 1 + dy, dz), 0);
    }
    cave.settle(at((0, 1, 0)), 4);
    assert!(
        !cave.contains((0, 10, 0)),
        "enclosed cave does not see the sky"
    );
}

/// #21432: a search whose snapshot predates the tall columns streaming in
/// clamps its box below them; when such a column lands above the clamped
/// top, the partial update cannot seed it, so the graph is dropped (every
/// section visible) until a fresh search lands, instead of hiding the
/// geometry behind the sky flag.
#[test]
fn a_section_arriving_above_the_clamped_top_drops_the_stale_graph() {
    let mut o = Occlusion::new(0, 24);
    for (dx, dy, dz) in STEPS {
        o.set((dx, 1 + dy, dz), 0);
    }
    o.settle(at((0, 1, 0)), 4);
    assert!(
        !o.contains((1, 10, 0)),
        "nothing above the enclosed cave shows yet"
    );
    let generation = o.generation();
    // A tall amplified peak meshes in above the clamped top.
    o.set((1, 10, 0), 0);
    o.update(at((0, 1, 0)), 4);
    assert!(
        o.contains((1, 10, 0)),
        "the late peak is kept until a fresh search judges it"
    );
    assert_ne!(o.generation(), generation, "the answer changed");
}

/// `contains` over the columns `radius` + 3 around `from`, from two
/// sections below the level to two above it, checked against the graph
/// `reach` exports: `None` exactly without a graph, the same answer for
/// every key, nothing past its box, its bits its cells' `REACHED`, and its
/// sky band reached exactly when a bit of its top layer is.
fn answers(o: &Occlusion, from: SectionKey, radius: i32) -> Vec<bool> {
    let reach = o.reach();
    assert_eq!(reach.is_some(), o.graph.is_some(), "a graph exported");
    assert!(o.reach_is_exact(), "the bits are the cells'");
    if let Some(g) = &o.graph {
        let height = g.height as usize;
        let mut top = (height - 1..g.directions.len()).step_by(height);
        let sky = top.any(|i| (g.bits[i / 32] >> (i % 32)) & 1 != 0);
        assert_eq!(g.sky_reached, sky, "the sky band");
    }
    let past = |key: SectionKey| {
        o.graph.as_ref().is_some_and(|g| {
            (key.0 - g.from.0).abs() > g.radius
                || (key.2 - g.from.2).abs() > g.radius
                || !(g.y0..=g.sections).contains(&key.1)
        })
    };
    let mut answers = Vec::new();
    for x in from.0 - radius - 3..=from.0 + radius + 3 {
        for z in from.2 - radius - 3..=from.2 + radius + 3 {
            for y in -2..=o.columns.sections + 1 {
                let key = (x, y, z);
                let contains = o.contains(key);
                assert_eq!(reach.is_none_or(|r| r.contains(key)), contains, "{key:?}");
                assert!(!(contains && past(key)), "{key:?} past the box");
                answers.push(contains);
            }
        }
    }
    answers
}

/// The graph `reach` exports answers as `contains` (`answers`): walled in,
/// opened by a partial update, cleared; over clamped boxes, the sky band
/// above them reached or not (a closed cave); from above the world. The
/// search, the partial update and `clear` each change the generation, and
/// another level's graph never repeats one.
#[test]
fn the_exported_graph_answers_as_contains() {
    let mut o = Occlusion::new(0, 4);
    let first = o.generation();
    answers(&o, (0, 1, 0), 3);
    for (dx, dy, dz) in STEPS {
        o.set((dx, 1 + dy, dz), 0);
    }
    o.settle(at((0, 1, 0)), 3);
    assert_ne!(o.generation(), first, "a search landed");
    let walled = answers(&o, (0, 1, 0), 3);
    let searched = o.generation();
    o.set((0, 1, 1), ALL_VISIBLE);
    o.update(at((0, 1, 0)), 3);
    assert_ne!(o.generation(), searched, "a partial update reached more");
    assert_ne!(answers(&o, (0, 1, 0), 3), walled);
    let opened = o.generation();
    o.clear();
    assert_ne!(o.generation(), opened, "the graph went");
    answers(&o, (0, 1, 0), 3);
    // Another level's graph never takes one of this one's generations, or
    // the pass would keep its copy of this one.
    let mut other = Occlusion::new(0, 4);
    other.settle(at((0, 1, 0)), 3);
    assert_ne!(other.generation(), searched, "another level's graph");

    let (mut clamped, mut band) = (0, [0; 2]);
    let mut check = |mut o: Occlusion, camera: DVec3, radius: i32| {
        o.settle(camera, radius);
        answers(&o, o.columns.section_of(camera), radius);
        let g = o.graph.as_ref().expect("searched");
        if g.height < o.columns.sections + 2 {
            clamped += 1;
            // The first section above the box, over the camera's column.
            band[usize::from(o.contains((g.from.0, g.y0 + g.height, g.from.2)))] += 1;
        }
    };
    for seed in [0x9e37_79b9, 7, 0xdead_beef, 0x2545_f491] {
        for (spread, count, radius) in [(6, 900, 6), (12, 2600, 12)] {
            let mut o = Occlusion::new(0, 24);
            random_world(&mut o, seed, count, spread);
            check(o, at((0, 2, 0)) + DVec3::new(3.3, -5.7, 1.9), radius);
        }
    }
    let mut cave = Occlusion::new(0, 24);
    for (dx, dy, dz) in STEPS {
        cave.set((dx, 1 + dy, dz), 0);
    }
    check(cave, at((0, 1, 0)), 4);
    let mut above = Occlusion::new(0, 24);
    random_world(&mut above, 7, 900, 6);
    check(above, DVec3::new(3.3, 400.0, -5.6), 6);
    assert!(
        clamped > 0 && band[0] > 0 && band[1] > 0,
        "{clamped} clamped, the band above hidden and seen {band:?}"
    );
}

/// Whenever an answer of `contains` changes, so does the generation: over
/// 300 random steps, each a section set (open, closed or anything between),
/// a column removed, the camera moved to another section (now and then
/// above or below the world), or now and then another world, after a
/// `clear` or a teleport that drops every column (`remove_columns`), each
/// followed by a frame's `update` or a settled search; then an update from
/// a section the graph never reached. The exported graph answers as
/// `contains` after every step.
#[test]
fn every_change_of_the_answers_changes_the_generation() {
    let mut next = xorshift(0x0bad_5eed_u64);
    let (spread, radius, around) = (5, 3, (0, 0, 0));
    let offset = DVec3::new(3.3, -5.7, 1.9);
    let mut o = Occlusion::new(0, 24);
    random_world(&mut o, 0x2545_f491, 400, spread);
    let mut camera = at((0, 2, 0)) + offset;
    o.settle(camera, radius);
    let mut last = (o.generation(), answers(&o, around, spread + radius));
    let mut changed = 0;
    for step in 0..300 {
        let r = next();
        let key = (
            (r % 11) as i32 - spread,
            ((r >> 8) % 7) as i32,
            ((r >> 16) % 11) as i32 - spread,
        );
        match r >> 24 & 15 {
            0..=7 => {
                let vis = match r >> 28 & 3 {
                    0 => ALL_VISIBLE,
                    1 => 0,
                    _ => next() & ALL_VISIBLE,
                };
                o.set(key, vis);
            }
            8 | 9 => o.remove_column(key.0, key.2),
            10..=13 => {
                let y = match r >> 32 & 7 {
                    0 => 30,
                    1 => -3,
                    _ => key.1,
                };
                camera = at((key.0, y, key.2)) + offset;
            }
            _ if r >> 36 & 7 == 0 => {
                o.clear();
                random_world(&mut o, next(), 400, spread);
            }
            _ if r >> 36 & 7 == 1 => {
                // A teleport: every column goes at once.
                let all: FxHashSet<_> = o.columns.map.keys().copied().collect();
                o.remove_columns(&all);
                random_world(&mut o, next(), 400, spread);
            }
            _ => {}
        }
        if r >> 40 & 1 == 0 {
            o.update(camera, radius);
        } else {
            o.settle(camera, radius);
        }
        let now = (o.generation(), answers(&o, around, spread + radius));
        if now.1 != last.1 {
            assert_ne!(
                now.0, last.0,
                "step {step}: answers changed, the generation not"
            );
            changed += 1;
        }
        last = now;
    }
    assert!(changed >= 50, "{changed} steps changed answers");
    // Walled in, then past the wall: the graph never reached the camera's
    // section, and goes until the next search lands. (The first settle may
    // land a search that started before the wall.)
    for (dx, dy, dz) in STEPS {
        o.set((dx, 1 + dy, dz), 0);
    }
    o.settle(at((0, 1, 0)), radius);
    o.settle(at((0, 1, 0)), radius);
    let walled = (o.generation(), answers(&o, around, spread + radius));
    assert!(!o.contains((3, 1, 0)), "past the wall");
    o.update(at((3, 1, 0)), radius);
    assert_ne!(answers(&o, around, spread + radius), walled.1);
    assert_ne!(o.generation(), walled.0, "the graph went");
}

#[test]
fn edit_queue_stays_bounded_without_searches() {
    let mut o = Occlusion::new(0, 4);
    // Fill the queue, trigger the resend, then edit once while it is pending.
    // Further edits repeat that last branch without exercising a new boundary.
    let total = EDIT_CAP + 2;
    for i in 0..total {
        o.set(((i % 700) as i32, 1, (i / 700) as i32), 1 + (i as u64 % 5));
    }
    assert!(o.edits.len() <= 1 << 16, "{} edits queued", o.edits.len());
    assert!(
        o.changed.len() <= 1 << 16,
        "{} changed queued",
        o.changed.len()
    );

    let mut fresh = Occlusion::new(0, 4);
    for (&(x, z), &slot) in &o.columns.map {
        for (y, &vis) in o.columns.slab.column(slot).iter().enumerate() {
            // Missing sections in the fresh world already connect every face.
            if vis != ALL_VISIBLE {
                fresh.set((x, y as i32, z), vis);
            }
        }
    }
    let camera = at((0, 1, 0));
    for _ in 0..2 {
        o.settle(camera, 6);
        fresh.settle(camera, 6);
    }
    assert_eq!(
        reached(&o),
        reached(&fresh),
        "the worker saw the same world"
    );
}

/// Exercises `ColumnSlab` and the toroidal `GridSlot` direct-mapped cache
/// across negative coordinates, extreme `i32` bounds, deliberate toroidal
/// collisions, grid growth (`shift` 4 -> 7), `max_non_air` saturation
/// (`stride` 0, 4, 24, 256, 270), slot recycling, promotion, and `clear`.
#[test]
fn column_slab_toroidal_invariants_and_collisions() {
    for sections in [0, 4, 24, 256, 270] {
        let mut cols = Columns::new(-64, sections);
        let mut oracle: HashMap<(i32, i32), Vec<u64>> = HashMap::new();
        let mut next = xorshift(0x517c_c1b7_2722_0a95_u64 ^ (sections as u64));
        // Deliberately mix negative coords, i32 extremes, toroidal
        // multiples (16, 32, 64, 128, 256), and a dense 20x20 patch to
        // exercise shift 4 -> 5 -> 6 growth and overflow chains.
        let mut coords = Vec::new();
        for bx in [
            i32::MIN,
            -256,
            -128,
            -64,
            -32,
            -16,
            -1,
            0,
            1,
            16,
            32,
            64,
            128,
            256,
            i32::MAX,
        ] {
            for bz in [-128, -16, -1, 0, 1, 16, 128] {
                coords.push((bx, bz));
            }
        }
        for x in -10..10 {
            for z in -10..10 {
                coords.push((x, z));
            }
        }

        let oracle_set =
            |oracle: &mut HashMap<(i32, i32), Vec<u64>>, key: SectionKey, vis: u64| -> bool {
                if !(0..sections).contains(&key.1) {
                    return false;
                }
                let col = match oracle.get_mut(&(key.0, key.2)) {
                    Some(col) => col,
                    None if vis == ALL_VISIBLE => return false,
                    None => oracle
                        .entry((key.0, key.2))
                        .or_insert_with(|| vec![ALL_VISIBLE; sections as usize]),
                };
                let slot = &mut col[key.1 as usize];
                if *slot == vis {
                    return false;
                }
                *slot = vis;
                if vis == ALL_VISIBLE && col.iter().all(|&v| v == ALL_VISIBLE) {
                    oracle.remove(&(key.0, key.2));
                }
                true
            };
        let oracle_get = |oracle: &HashMap<(i32, i32), Vec<u64>>, key: SectionKey| -> u64 {
            if !(0..sections).contains(&key.1) {
                return ALL_VISIBLE;
            }
            oracle
                .get(&(key.0, key.2))
                .map_or(ALL_VISIBLE, |col| col[key.1 as usize])
        };

        let ops: usize = if sections <= 24 { 2500 } else { 1200 };
        for step in 0..ops {
            let r = next();
            let (wx, wz) = coords[(r as usize) % coords.len()];
            match (r >> 16) % 20 {
                0..=13 => {
                    let y = match (r >> 24) % 8 {
                        0 => -1,
                        1 => sections,
                        2 => 0,
                        3 if sections > 0 => sections - 1,
                        4 if sections > 256 => 255,
                        5 if sections > 256 => 256,
                        _ if sections > 0 => ((r >> 32) % sections as u64) as i32,
                        _ => 0,
                    };
                    let vis = match (r >> 40) % 4 {
                        0 => ALL_VISIBLE,
                        1 => 0,
                        2 => 1,
                        _ => next() & ALL_VISIBLE,
                    };
                    let expected = oracle_set(&mut oracle, (wx, y, wz), vis);
                    let actual = cols.set((wx, y, wz), vis);
                    assert_eq!(actual, expected, "sections={sections} step={step}");
                }
                14..=16 => {
                    let detached = cols.detach(wx, wz);
                    let expected = oracle.remove(&(wx, wz));
                    assert_eq!(detached.is_some(), expected.is_some());
                    if let Some(slot) = detached {
                        assert_eq!(cols.slab.column(slot), expected.unwrap().as_slice());
                        cols.slab.free(slot);
                    }
                }
                17 | 18 => {
                    let y = if sections > 0 {
                        ((r >> 24) % (sections as u64 + 2)) as i32 - 1
                    } else {
                        0
                    };
                    assert_eq!(cols.get((wx, y, wz)), oracle_get(&oracle, (wx, y, wz)));
                }
                _ => {
                    cols.clear();
                    oracle.clear();
                    // Second clear on an already-empty slab must remain valid.
                    cols.clear();
                }
            }
            if step.is_multiple_of(200) || step + 1 == ops {
                cols.assert_invariants();
                assert_eq!(cols.map.len(), oracle.len());
                for (&(cx, cz), exp_col) in &oracle {
                    let slot = cols.get_slot(cx, cz);
                    assert_ne!(slot, EMPTY_SLOT);
                    assert_eq!(cols.slab.column(slot), exp_col.as_slice());
                }
            }
        }
    }
}

/// Differential check of `Graph::search` + `ColumnSlab` + `col_slots` +
/// `seed_outside` zero-alloc sort against `reference()` across negative
/// coordinates, sparse and dense worlds, inside/above/below-world cameras,
/// and clamped vs unclamped vertical boxes.
#[test]
fn differential_search_negative_coords_sparse_and_dense() {
    let mut next = xorshift(0xa5a5_5a5a_dead_beef_u64);
    let mut scratch = SearchScratch::default();
    let mut graph = Graph::default();

    // A search of a fresh graph against the worker's, and its answers, across
    // negative coordinates, sparse and dense layouts, and colliding keys.
    for &(origin_x, origin_z, sparse) in &[
        (-1024, -2048, true),
        (-1024, -2048, false),
        (-65, 127, true),
        (-130, -130, false),
    ] {
        let mut o = Occlusion::new(-64, 6);
        let radius = 6;
        for dx in -radius - 1..=radius + 1 {
            for dz in -radius - 1..=radius + 1 {
                if sparse && !next().is_multiple_of(9) {
                    continue;
                }
                for y in 0..6 {
                    let vis = match next() & 3 {
                        0 => 0,
                        1 => next() & ALL_VISIBLE,
                        2 => (next() | next()) & ALL_VISIBLE,
                        _ => ALL_VISIBLE,
                    };
                    o.set((origin_x + dx, y, origin_z + dz), vis);
                }
            }
        }
        // Also plant distant toroidal-colliding columns (offset by +/- 16/32/64).
        for offset in [16, -32, 64] {
            o.set((origin_x + offset, 2, origin_z), 0);
            o.set((origin_x, 3, origin_z + offset), connects(0, 1));
        }
        o.columns.assert_invariants();

        for &(dy, off) in &[
            (2, DVec3::new(3.3, -5.7, 1.9)),
            (0, DVec3::new(11.2, 2.4, 14.8)),
            (5, DVec3::new(0.5, 15.1, 0.2)),
            // Above the world.
            (9, DVec3::new(7.4, 4.0, 12.1)),
            // Below the world.
            (-3, DVec3::new(2.1, -1.5, 9.6)),
        ] {
            let cam_sec = (origin_x, dy, origin_z);
            let camera = DVec3::new(
                f64::from(cam_sec.0 * 16) + off.x,
                f64::from(cam_sec.1 * 16 - 64) + off.y,
                f64::from(cam_sec.2 * 16) + off.z,
            );
            // Settle twice in case first settle finishes prior edits.
            o.settle(camera, radius);
            o.settle(camera, radius);
            assert!(o.reach_is_exact());
            let g = o.graph.as_ref().expect("searched");
            graph.search(&o.columns, o.columns.eye(camera), radius, &mut scratch);
            assert_eq!(g.directions, graph.directions);
            assert_eq!(g.entered, graph.entered);
            assert_eq!(g.bits, graph.bits);
            assert_eq!(g.sky_reached, graph.sky_reached);

            check_sight(&o, camera, radius);
        }
    }

    // Clamped 24-section world at negative coords.
    let mut o = Occlusion::new(-64, 24);
    for x in -206..=-194 {
        for z in -106..=-94 {
            for y in 0..5 {
                let vis = if next().is_multiple_of(3) {
                    0
                } else {
                    next() & ALL_VISIBLE
                };
                o.set((x, y, z), vis);
            }
        }
    }
    o.columns.assert_invariants();
    let camera = DVec3::new(
        f64::from(-200 * 16) + 5.2,
        f64::from(2 * 16 - 64) + 6.4,
        f64::from(-100 * 16) + 11.7,
    );
    o.settle(camera, 6);
    let g = o.graph.as_ref().expect("searched");
    assert!(g.height < o.columns.sections + 2, "expected vertical clamp");
    assert!(o.reach_is_exact());
    check_sight(&o, camera, 6);
    for x in -206..=-194 {
        for z in -106..=-94 {
            for y in -1..=24 {
                let key = (x, y, z);
                assert_eq!(o.reach().unwrap().contains(key), o.contains(key));
            }
        }
    }
}

/// Differential verification of render-thread `propagate_changes` (partial
/// updates) at negative coordinates, near and distant sections,
/// toroidal collisions, and column removals against an independent
/// `HashMap`-based partial BFS.
#[test]
fn differential_propagate_changes_matches_reference_partial_update() {
    #[derive(Clone, Copy)]
    struct RefNode {
        directions: u8,
        entered: u8,
    }
    #[derive(Clone, Copy)]
    struct RefBox {
        from: SectionKey,
        radius: i32,
        y0: i32,
        height: i32,
    }

    fn set_both(o: &mut Occlusion, vis_map: &mut HashMap<SectionKey, u64>, k: SectionKey, v: u64) {
        o.set(k, v);
        if v == ALL_VISIBLE {
            vis_map.remove(&k);
        } else {
            vis_map.insert(k, v);
        }
    }

    fn ref_partial(
        nodes: &mut HashMap<SectionKey, RefNode>,
        sky_reached: &mut bool,
        vis_map: &HashMap<SectionKey, u64>,
        b: RefBox,
        seeds: &[SectionKey],
    ) -> bool {
        let in_box = |k: SectionKey| {
            (k.0 - b.from.0).abs() <= b.radius
                && (k.2 - b.from.2).abs() <= b.radius
                && (b.y0..b.y0 + b.height).contains(&k.1)
        };
        let mut queue = VecDeque::new();
        for &k in seeds {
            if in_box(k) && nodes.contains_key(&k) {
                queue.push_back(k);
            }
        }
        let mut grew = false;
        while let Some(key) = queue.pop_front() {
            if key.1 == b.y0 + b.height - 1 {
                *sky_reached = true;
            }
            let node = nodes[&key];
            let vis = vis_map.get(&key).copied().unwrap_or(ALL_VISIBLE);
            let exits = if node.entered == 0 || vis == ALL_VISIBLE {
                0x3f
            } else {
                let mut out = 0u8;
                for f in 0..6 {
                    if node.entered & (1 << f) != 0 {
                        out |= (vis >> (f * 6)) as u8;
                    }
                }
                out & 0x3f
            };
            for (d, step) in STEPS.iter().enumerate() {
                if exits & (1 << d) == 0 || node.directions & (1 << (d ^ 1)) != 0 {
                    continue;
                }
                let next = (key.0 + step.0, key.1 + step.1, key.2 + step.2);
                if !in_box(next) {
                    continue;
                }
                if let Some(existing) = nodes.get_mut(&next) {
                    if existing.entered & (1 << (d ^ 1)) == 0 {
                        existing.entered |= 1 << (d ^ 1);
                        queue.push_back(next);
                    }
                } else {
                    nodes.insert(
                        next,
                        RefNode {
                            directions: node.directions | (1 << d),
                            entered: 1 << (d ^ 1),
                        },
                    );
                    queue.push_back(next);
                    grew = true;
                }
            }
        }
        grew
    }

    let (ox, oz) = (-512, -256);
    let radius = 8;
    let mut o = Occlusion::new(-64, 6);
    let mut vis_map: HashMap<SectionKey, u64> = HashMap::new();

    // Seal a box around camera and build a distant wall at dx = +4 (> 60 blocks).
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            for y in 0..6 {
                if dx == 1 || dx == 4 || dz == -2 {
                    set_both(&mut o, &mut vis_map, (ox + dx, y, oz + dz), 0);
                }
            }
        }
    }
    // Add toroidal-colliding columns outside the box.
    for shift in [16, 64, 128] {
        set_both(&mut o, &mut vis_map, (ox + 1 + shift, 2, oz), 0);
        set_both(&mut o, &mut vis_map, (ox + 4 + shift, 2, oz), 0);
    }
    let camera = DVec3::new(
        f64::from(ox * 16) + 6.5,
        f64::from(2 * 16 - 64) + 8.0,
        f64::from(oz * 16) + 9.2,
    );
    o.settle(camera, radius);
    o.settle(camera, radius);

    // Snapshot initial reached state into reference map.
    let (mut ref_nodes, mut ref_sky, graph_box) = {
        let g = o.graph.as_ref().expect("searched");
        let mut m = HashMap::new();
        for x in g.from.0 - g.radius..=g.from.0 + g.radius {
            for z in g.from.2 - g.radius..=g.from.2 + g.radius {
                for y in g.y0..g.y0 + g.height {
                    let i = g.index((x, y, z)).unwrap();
                    if g.directions[i] & REACHED != 0 {
                        m.insert(
                            (x, y, z),
                            RefNode {
                                directions: g.directions[i] & !REACHED,
                                entered: g.entered[i],
                            },
                        );
                    }
                }
            }
        }
        (
            m,
            g.sky_reached,
            RefBox {
                from: g.from,
                radius: g.radius,
                y0: g.y0,
                height: g.height,
            },
        )
    };

    // Phase 1: punch a doorway in the near wall (dx = 1) -> propagates up to distant wall.
    // Phase 2: punch a doorway in the distant wall (dx = 4) -> a distant section opens.
    // Phase 3: remove a whole column on dz = -2 -> exercises remove_column + partial update.
    // Phase 4: unreachable edit behind walls -> generation must NOT move.
    let phases: [&[(SectionKey, Option<u64>)]; 4] = [
        &[
            ((ox + 1, 2, oz), Some(connects(4, 5))),
            ((ox + 1, 2, oz + 1), Some(ALL_VISIBLE)),
        ],
        &[((ox + 4, 2, oz), Some(ALL_VISIBLE))],
        &[((ox, 0, oz - 2), None)], // None => remove_column(ox, oz - 2)
        &[((ox + 7, 3, oz - 7), Some(0))],
    ];
    let mut grew_count = 0;
    for edits in phases {
        let mut seeds = Vec::new();
        for &(k, op) in edits {
            match op {
                Some(v) => {
                    let before = vis_map.get(&k).copied().unwrap_or(ALL_VISIBLE);
                    set_both(&mut o, &mut vis_map, k, v);
                    if v & !before != 0 {
                        seeds.push(k);
                    }
                }
                None => {
                    o.remove_column(k.0, k.2);
                    for y in 0..6 {
                        if vis_map.remove(&(k.0, y, k.2)).is_some() {
                            seeds.push((k.0, y, k.2));
                        }
                    }
                }
            }
        }
        let gen_before = o.generation();
        o.propagate_changes();
        let expected_grew = ref_partial(&mut ref_nodes, &mut ref_sky, &vis_map, graph_box, &seeds);
        assert_eq!(o.generation() != gen_before, expected_grew);
        grew_count += usize::from(expected_grew);
        assert!(o.reach_is_exact());
        o.columns.assert_invariants();

        let g = o.graph.as_ref().expect("graph present");
        assert_eq!(g.sky_reached, ref_sky);
        for x in g.from.0 - g.radius..=g.from.0 + g.radius {
            for z in g.from.2 - g.radius..=g.from.2 + g.radius {
                for y in g.y0..g.y0 + g.height {
                    let i = g.index((x, y, z)).unwrap();
                    match ref_nodes.get(&(x, y, z)) {
                        Some(rn) => {
                            assert_eq!(g.directions[i], rn.directions | REACHED, "{x},{y},{z}");
                            assert_eq!(g.entered[i], rn.entered, "{x},{y},{z}");
                            assert!(g.is_reached(i));
                        }
                        None => {
                            assert_eq!(g.directions[i], 0, "{x},{y},{z}");
                            assert!(!g.is_reached(i));
                        }
                    }
                }
            }
        }
    }
    assert!(grew_count >= 2, "expected multiple growing partial updates");

    o.settle(camera, radius);
    o.settle(camera, radius);
    check_sight(&o, camera, radius);
}

/// Exercises full RD 32 column count (4,761 columns -> 128x128 toroidal grid
/// with 0 collisions), +140-chunk east & south flight wraparound across
/// toroidal boundaries, differential search at the wrapped coordinates, and
/// zero-allocation steady-state `SearchScratch` / `Graph` buffer reuse for
/// both inside-world and above-world RD 32 searches.
#[test]
fn rd32_toroidal_wraparound_and_zero_alloc_scratch_reuse() {
    let mut o = Occlusion::new(-64, 24);
    // Populate full 69x69 RD 32 column window (4,761 columns) with solid
    // top layer y=23 and varied cave sections so height=26 and BFS is fast.
    for x in -34..=34 {
        for z in -34..=34 {
            o.set((x, 23, z), 0);
            if (x + z).rem_euclid(3) == 0 {
                o.set((x, 2, z), 0);
            }
        }
    }
    o.columns.assert_invariants();
    assert_eq!(o.columns.map.len(), 69 * 69);
    assert_eq!(o.columns.grid_shift, 7, "RD 32 promotes to 128x128 grid");
    assert!(
        o.columns.grid.iter().all(|c| c.overflow == 0),
        "RD 32 window must have zero toroidal collisions"
    );

    // Seal a small room at y=2 around (-3..=3, -3..=3) so inside-world RD 32
    // search runs full 4,225-column setup while visiting a small pocket.
    for x in -4..=4 {
        for z in -4..=4 {
            for y in 1..=3 {
                o.set((x, y, z), 0);
            }
        }
    }
    let mut graph = Graph::default();
    let mut scratch = SearchScratch::default();
    let inside_cam = |cx: i32, cz: i32| Eye {
        section: (cx, 2, cz),
        cell: [0, 1, 0],
    };
    let above_cam = |cx: i32, cz: i32| Eye {
        section: (cx, 26, cz),
        cell: [1, 0, 1],
    };

    // Warm up buffers at RD 32 (radius = 32, side = 65, 4,225 columns) for
    // both inside-world and above-world searches.
    graph.search(&o.columns, inside_cam(0, 0), 32, &mut scratch);
    graph.search(&o.columns, above_cam(0, 0), 32, &mut scratch);
    assert_eq!(scratch.col_slots.len(), 65 * 65);

    let col_slots_buf = (scratch.col_slots.as_ptr(), scratch.col_slots.capacity());
    let along_x_buf = (scratch.along_x.as_ptr(), scratch.along_x.capacity());
    let dir_buf = (graph.directions.as_ptr(), graph.directions.capacity());
    let bits_buf = (graph.bits.as_ptr(), graph.bits.capacity());
    let entered_buf = (graph.entered.as_ptr(), graph.entered.capacity());

    for &(cx, cz) in &[(1, -1), (-2, 2), (2, 1), (-1, -2)] {
        for eye in [inside_cam(cx, cz), above_cam(cx, cz)] {
            graph.search(&o.columns, eye, 32, &mut scratch);
            assert_eq!(
                (scratch.col_slots.as_ptr(), scratch.col_slots.capacity()),
                col_slots_buf
            );
            assert_eq!(
                (scratch.along_x.as_ptr(), scratch.along_x.capacity()),
                along_x_buf
            );
            assert_eq!(
                (graph.directions.as_ptr(), graph.directions.capacity()),
                dir_buf
            );
            assert_eq!((graph.bits.as_ptr(), graph.bits.capacity()), bits_buf);
            assert_eq!(
                (graph.entered.as_ptr(), graph.entered.capacity()),
                entered_buf
            );
        }
    }

    // Simulate flying +140 chunks east and +140 chunks south across the
    // 128-chunk toroidal wraparound boundary while unloading behind.
    let mut min_x = -34;
    let mut min_z = -34;
    for _ in 0..140 {
        let new_x = min_x + 69;
        for z in min_z..min_z + 69 {
            o.remove_column(min_x, z);
            let vis = if (new_x ^ z) & 3 == 0 {
                0
            } else {
                connects(new_x.rem_euclid(6) as usize, z.rem_euclid(6) as usize)
            };
            o.set((new_x, (new_x + z).rem_euclid(6), z), vis);
        }
        min_x += 1;
    }
    for _ in 0..140 {
        let new_z = min_z + 69;
        for x in min_x..min_x + 69 {
            o.remove_column(x, min_z);
            let vis = if (x ^ new_z) & 3 == 0 {
                0
            } else {
                connects(x.rem_euclid(6) as usize, new_z.rem_euclid(6) as usize)
            };
            o.set((x, (x + new_z).rem_euclid(6), new_z), vis);
        }
        min_z += 1;
    }
    o.columns.assert_invariants();
    assert_eq!(o.columns.map.len(), 69 * 69);
    assert_eq!(o.columns.grid_shift, 7);
    assert!(
        o.columns.grid.iter().all(|c| c.overflow == 0),
        "wrapped RD 32 window must retain zero toroidal collisions"
    );

    // Differential check centered directly on (128, 2, 128) inside the
    // wrapped window (106..175), so the radius-6 box straddles both x=128
    // and z=128 toroidal wraparound seams.
    let wrapped_cam = DVec3::new(
        f64::from(128 * 16) + 3.7,
        f64::from(2 * 16 - 64) + 9.1,
        f64::from(128 * 16) + 12.4,
    );
    o.settle(wrapped_cam, 6);
    o.settle(wrapped_cam, 6);
    assert!(o.reach_is_exact());
    check_sight(&o, wrapped_cam, 6);
}

/// Verifies that the render-thread fallback (`worker = None`) reuses
/// `spare` and `scratch` buffers and produces bit-exact identical graphs
/// to the background worker path.
#[test]
fn render_thread_fallback_reuses_spare_and_matches_worker() {
    let mut with_worker = Occlusion::new(0, 6);
    let mut fallback = Occlusion::new(0, 6);
    fallback.worker = None;
    random_world(&mut with_worker, 0x1234_5678, 700, 6);
    random_world(&mut fallback, 0x1234_5678, 700, 6);

    // Warm up both `graph` and `spare` at full height (above-world searches
    // always allocate `sections + 2` and the largest `scratch.along_x`).
    let warmup = [
        at((0, 9, 0)) + DVec3::new(1.2, 0.0, 3.4),
        at((2, 9, -2)) + DVec3::new(1.5, 0.0, -2.3),
    ];
    for &cam in &warmup {
        with_worker.settle(cam, 6);
        with_worker.settle(cam, 6);
        fallback.update(cam, 6);
        assert!(fallback.reach_is_exact());
        let wg = with_worker.graph.as_ref().expect("worker searched");
        let fg = fallback.graph.as_ref().expect("fallback searched");
        assert_eq!(fg.directions, wg.directions);
        assert_eq!(fg.entered, wg.entered);
        assert_eq!(fg.bits, wg.bits);
        assert_eq!(fg.sky_reached, wg.sky_reached);
    }
    let buf_a = fallback.graph.as_ref().unwrap().directions.as_ptr();
    let buf_b = fallback.spare.directions.as_ptr();
    let col_slots_ptr = fallback.scratch.col_slots.as_ptr();
    let along_x_ptr = fallback.scratch.along_x.as_ptr();

    let cameras = [
        at((0, 2, 0)) + DVec3::new(2.1, -3.4, 4.7),
        at((1, 10, -1)) + DVec3::new(-1.3, 0.0, 2.7),
        at((-1, -2, 3)) + DVec3::new(-4.2, 0.0, 1.1),
        at((-2, 4, 1)) + DVec3::new(3.0, 2.5, -1.8),
    ];
    for &cam in &cameras {
        with_worker.settle(cam, 6);
        with_worker.settle(cam, 6);
        fallback.update(cam, 6);
        assert!(fallback.reach_is_exact());
        let wg = with_worker.graph.as_ref().expect("worker searched");
        let fg = fallback.graph.as_ref().expect("fallback searched");
        assert_eq!(fg.directions, wg.directions);
        assert_eq!(fg.entered, wg.entered);
        assert_eq!(fg.bits, wg.bits);
        assert_eq!(fg.sky_reached, wg.sky_reached);
        let cur_a = fg.directions.as_ptr();
        let cur_b = fallback.spare.directions.as_ptr();
        assert!(
            (cur_a == buf_a && cur_b == buf_b) || (cur_a == buf_b && cur_b == buf_a),
            "fallback must ping-pong warm graph/spare buffers without reallocating"
        );
        assert_eq!(fallback.scratch.col_slots.as_ptr(), col_slots_ptr);
        assert_eq!(fallback.scratch.along_x.as_ptr(), along_x_ptr);
    }
}
