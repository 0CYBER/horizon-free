use super::*;
use crate::chunk::{HEIGHT, MIN_Y, SECTIONS};

mod buried_sources;

#[test]
fn changed_cells_dirty_only_the_sections_within_a_block() {
    let dirty = |cells: &[(usize, usize, usize)]| {
        let a = [0u8; 4096];
        let mut b = a;
        for &(x, y, z) in cells {
            b[y << 8 | z << 4 | x] = 1;
        }
        let mut changes = LightChanges::default();
        changes.add((0, 5, 0), LightChanges::classes_differing(&a, &b));
        let mut out = Vec::new();
        changes.dirty_sections(|p| out.push(p));
        out.sort_unstable();
        out
    };
    assert_eq!(dirty(&[]), Vec::<Pos>::new());
    assert_eq!(dirty(&[(5, 5, 5), (9, 1, 14)]), vec![(0, 5, 0)]);
    assert_eq!(dirty(&[(0, 5, 5)]), vec![(-1, 5, 0), (0, 5, 0)]);
    assert_eq!(
        dirty(&[(15, 15, 5)]),
        vec![(0, 5, 0), (0, 6, 0), (1, 5, 0), (1, 6, 0)]
    );
    assert_eq!(dirty(&[(0, 0, 0)]).len(), 8);
}

pub(crate) const AIR: u32 = 0;
const STONE: u32 = 1;
pub(crate) const TORCH: u32 = 2;
const SLAB: u32 = 3;
/// Air, stone, torch and a bottom slab (full bottom face, half sides,
/// empty top), with a third face shape for the half sides.
pub(crate) fn tables() -> LightTables {
    let cell = |dampening, emission, faces: [u16; 6]| Cell {
        dampening,
        emission,
        dynamic: false,
        shaped: faces.iter().any(|f| *f != EMPTY),
        faces,
    };
    LightTables::from_parts(
        vec![
            cell(0, 0, [EMPTY; 6]),
            cell(15, 0, [FULL; 6]),
            cell(0, 14, [EMPTY; 6]),
            cell(0, 0, [FULL, EMPTY, 2, 2, 2, 2]),
        ],
        // empty, full, half: only pairs with a full face cover the square.
        vec![false, true, false, true, true, true, false, true, false],
        3,
    )
}
pub(crate) fn world(edit: impl Fn(&mut Chunk)) -> HashMap<(i32, i32), Arc<Chunk>> {
    world_of(crate::chunk::ColumnLayout::VANILLA, edit)
}
/// Lit chunks around (0, 0) of `layout`, stone up to y 0.
fn world_of(
    layout: crate::chunk::ColumnLayout,
    edit: impl Fn(&mut Chunk),
) -> HashMap<(i32, i32), Arc<Chunk>> {
    lit_world(layout, &tables(), edit)
}
/// `world_of`, lit with `tables`.
fn lit_world(
    layout: crate::chunk::ColumnLayout,
    tables: &LightTables,
    edit: impl Fn(&mut Chunk),
) -> HashMap<(i32, i32), Arc<Chunk>> {
    let mut chunks = HashMap::new();
    for z in -1..=1 {
        for x in -1..=1 {
            let mut c = Chunk::with_layout(x, z, layout);
            for y in layout.min_y()..0 {
                for i in 0..256 {
                    c.set(i & 15, y, i >> 4, STONE);
                }
            }
            if (x, z) == (0, 0) {
                edit(&mut c);
            }
            chunks.insert((x, z), c);
        }
    }
    chunks
        .keys()
        .map(|&(x, z)| {
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| chunks.get(&(x + dx as i32 - 1, z + dz as i32 - 1)))
            });
            let mut c = chunks[&(x, z)].clone();
            apply_lighting(&mut c, light_chunk(&region, tables, true));
            c.lit = true;
            ((x, z), Arc::new(c))
        })
        .collect()
}
fn sky(world: &HashMap<(i32, i32), Arc<Chunk>>, x: i32, y: i32, z: i32) -> u8 {
    world[&(x >> 4, z >> 4)].light(x & 15, y, z & 15) >> 4
}
fn block(world: &HashMap<(i32, i32), Arc<Chunk>>, x: i32, y: i32, z: i32) -> u8 {
    world[&(x >> 4, z >> 4)].light(x & 15, y, z & 15) & 15
}

/// A big fill at the edge of a region's chunks (the chunk it sends light to belongs to another region and is
/// not in its world) gives the light of the whole level, once the chunks are in one world and the chunks
/// around the fill are lit again from the blocks (`World::seam_light`): the light is the same as where the
/// fill was relit in a world that held every chunk.
#[test]
fn a_fill_at_the_edge_of_a_region_converges_to_the_light_of_a_whole_level() {
    let t = tables();
    let before = world(|_| {});
    // Torches on 8 x 8 blocks at the east edge of chunk (0, 0).
    let fill: Vec<Pos> = (8..16)
        .flat_map(|x| (4..12).map(move |z| (x, 0, z)))
        .collect();
    let apply = |w: &mut HashMap<(i32, i32), Arc<Chunk>>| {
        let chunk = Arc::make_mut(w.get_mut(&(0, 0)).unwrap());
        for &(x, y, z) in &fill {
            chunk.set(x, y, z, TORCH);
        }
    };
    // The level that held every chunk.
    let mut whole = before.clone();
    apply(&mut whole);
    relight(
        &mut whole,
        &t,
        true,
        &fill,
        false,
        &mut LightChanges::default(),
    );
    // The region that held the west chunks only: the light sent east is lost.
    let mut region: HashMap<_, _> = before
        .iter()
        .filter(|((x, _), _)| *x <= 0)
        .map(|(k, c)| (*k, c.clone()))
        .collect();
    apply(&mut region);
    relight(
        &mut region,
        &t,
        true,
        &fill,
        false,
        &mut LightChanges::default(),
    );
    assert_ne!(
        block(&region, 0, 0, 5),
        0,
        "the torches lit their own chunk"
    );
    // The east chunks come in; the chunks around the fill are lit again from the blocks.
    let mut merged = region;
    merged.extend(
        before
            .iter()
            .filter(|((x, _), _)| *x > 0)
            .map(|(k, c)| (*k, c.clone())),
    );
    let around: Vec<(i32, i32)> = (-1..=1)
        .flat_map(|z| (-1..=1).map(move |x| (x, z)))
        .collect();
    let lit: Vec<_> = around
        .iter()
        .map(|&(x, z)| {
            let r: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    merged
                        .get(&(x + dx as i32 - 1, z + dz as i32 - 1))
                        .map(|c| &**c)
                })
            });
            let mut c = (*merged[&(x, z)]).clone();
            apply_lighting(&mut c, light_chunk(&r, &t, true));
            ((x, z), Arc::new(c))
        })
        .collect();
    merged.extend(lit);
    for &(cx, cz) in &[(0, 0), (1, 0), (0, 1), (1, 1)] {
        for y in -2..=16 {
            for z in 0..16 {
                for x in 0..16 {
                    assert_eq!(
                        merged[&(cx, cz)].light(x, y, z),
                        whole[&(cx, cz)].light(x, y, z),
                        "chunk {cx},{cz} block {x},{y},{z}"
                    );
                }
            }
        }
    }
    // The east chunk really got the torches' light.
    assert!(block(&merged, 16, 0, 5) > 0);
}

const LAMP: u32 = 4;
/// `tables()` and a lamp that emits 4 and lets light through, as a content block
/// declaring `light: 4`, `occludes: false` and `dynamic_light: true`.
fn lamp_tables() -> LightTables {
    let mut cells = tables().cells;
    cells.push(Cell {
        dampening: 0,
        emission: 4,
        dynamic: true,
        shaped: false,
        faces: [EMPTY; 6],
    });
    let occludes = vec![false, true, false, true, true, true, false, true, false];
    LightTables::from_parts(cells, occludes, 3)
}
/// A lamp at (8, 0, 8) lit by its chunk's light job, with a part's answer stored for it.
fn lamp_world(tables: &LightTables, answer: Option<u8>) -> HashMap<(i32, i32), Arc<Chunk>> {
    lit_world(crate::chunk::ColumnLayout::VANILLA, tables, |c| {
        c.set(8, 0, 8, LAMP);
        if let Some(answer) = answer {
            let cell = c.dynamic_cell(8, 0, 8).unwrap();
            c.dynamic_emission.insert(cell, answer);
        }
    })
}
/// Sets a block of the centre chunk and relights it, as an edit is.
fn edit(w: &mut HashMap<(i32, i32), Arc<Chunk>>, tables: &LightTables, p: Pos, state: u32) {
    Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(p.0, p.1, p.2, state);
    let mut changed = LightChanges::default();
    relight(w, tables, true, &[p], false, &mut changed);
}

/// A `dynamic_light` cell emits its chunk's stored answer when its chunk is lit, and its
/// state's own light without one.
#[test]
fn a_light_job_seeds_dynamic_cells_from_their_answers() {
    let tables = lamp_tables();
    let w = lamp_world(&tables, Some(12));
    assert_eq!(block(&w, 8, 0, 8), 12);
    assert_eq!(block(&w, 9, 0, 8), 11);
    assert_eq!(block(&w, 11, 0, 8), 9);
    let w = lamp_world(&tables, None);
    assert_eq!(block(&w, 8, 0, 8), 4);
    assert_eq!(block(&w, 11, 0, 8), 1);
}

/// The relight of an edit takes a `dynamic_light` cell's stored answer, as the cell is
/// placed and as its source again once brighter light around it goes, and ends where the
/// full light of the same blocks does.
#[test]
fn relights_seed_dynamic_cells_from_their_answers() {
    let tables = lamp_tables();
    assert!(
        tables.differs(LAMP, LAMP),
        "a dynamic state set again relights"
    );
    assert!(!tables.differs(STONE, STONE));
    let mut w = lit_world(crate::chunk::ColumnLayout::VANILLA, &tables, |_| {});
    // The lamp placed and its part's answer stored, as the game stores it before the relight.
    let centre = Arc::make_mut(w.get_mut(&(0, 0)).unwrap());
    centre.set(8, 0, 8, LAMP);
    let lamp = centre.dynamic_cell(8, 0, 8).unwrap();
    centre.dynamic_emission.insert(lamp, 12);
    let mut changed = LightChanges::default();
    relight(&mut w, &tables, true, &[(8, 0, 8)], false, &mut changed);
    assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (12, 9));
    // A torch (14) above it outshines it; broken, the lamp's cell is cleared and lit again
    // from its answer, not from the state's 4.
    edit(&mut w, &tables, (8, 1, 8), TORCH);
    assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (13, 10));
    edit(&mut w, &tables, (8, 1, 8), AIR);
    assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (12, 9));
    let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
        std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
    });
    for (si, s) in light_chunk(&region, &tables, true).iter().enumerate() {
        for i in 0..4096 {
            assert_eq!(
                s.get(i),
                w[&(0, 0)].sections[si].light(i),
                "section {si} index {i}"
            );
        }
    }
    // Another state in the cell drops the answer, which was the lamp's.
    edit(&mut w, &tables, (8, 0, 8), AIR);
    edit(&mut w, &tables, (8, 0, 8), LAMP);
    assert!(w[&(0, 0)].dynamic_emission.is_empty());
    assert_eq!((block(&w, 8, 0, 8), block(&w, 11, 0, 8)), (4, 1));
}

/// The cells the game asks: those holding a `dynamic_light` state, with their answer's key
/// and their world position, in a chunk away from the origin and below y 0.
#[test]
fn dynamic_cells_name_the_lamps_of_a_chunk() {
    let tables = lamp_tables();
    let mut chunk = Chunk::empty(1, -1);
    assert!(!tables.holds_dynamic(&chunk));
    chunk.set(3, -60, 7, LAMP);
    chunk.set(4, -60, 7, STONE);
    assert!(tables.holds_dynamic(&chunk));
    assert!(!self::tables().holds_dynamic(&chunk), "no state is dynamic");
    let cell = chunk.dynamic_cell(3, -60, 7).unwrap();
    assert_eq!(cell, 4 << 8 | 7 << 4 | 3, "section 0, its y 4");
    assert_eq!(
        tables.dynamic_cells(&chunk, |_| true),
        [(cell, [19, -60, -9], LAMP)]
    );
    assert!(tables.dynamic_cells(&chunk, |s| s != 0).is_empty());
}

#[test]
fn torch_light_falls_off_by_one_per_block() {
    let w = world(|c| {
        c.set(8, 0, 8, TORCH);
    });
    assert_eq!(block(&w, 8, 0, 8), 14);
    assert_eq!(block(&w, 9, 0, 8), 13);
    assert_eq!(block(&w, 8, 3, 8), 11);
    assert_eq!(block(&w, 8, -1, 8), 0);
}
#[test]
fn bottom_slab_takes_sky_from_above_but_not_through_its_bottom() {
    // A slab roof over a closed stone room at y 0..2.
    let w = world(|c| {
        for x in 4..13 {
            for z in 4..13 {
                c.set(x, 3, z, SLAB);
                for y in 0..3 {
                    let wall = x == 4 || x == 12 || z == 4 || z == 12;
                    c.set(x, y, z, if wall { STONE } else { AIR });
                }
            }
        }
    });
    assert_eq!(
        sky(&w, 8, 3, 8),
        15,
        "slab cell is lit through its open top"
    );
    // Without the shape test the room would be lit (slabs have no dampening).
    assert_eq!(sky(&w, 8, 2, 8), 0, "the full bottom face stops sky light");
}
/// #2786: (1, 0) is loaded but its own light job hasn't landed; (0, 0)
/// was lit from the 3x3's blocks, its torch's light and the far torch's
/// in (1, 0) both. Taking its torch away darkens everything the torch
/// lit, the far torch's light at the border too, and `relight` cannot
/// bring that back from a column it doesn't read. Columns like that are
/// lit again whole; without it the border stays at 0 for good once
/// (1, 0)'s light lands beside it.
#[test]
fn an_edit_beside_a_column_not_lit_yet_lights_the_column_again() {
    let tables = tables();
    let mut w: HashMap<(i32, i32), Arc<Chunk>> = HashMap::new();
    for z in -1..=1 {
        for x in -1..=1 {
            let mut c = Chunk::empty(x, z);
            for y in MIN_Y..0 {
                for i in 0..256 {
                    c.set(i & 15, y, i >> 4, STONE);
                }
            }
            if (x, z) == (0, 0) {
                c.set(14, 0, 8, TORCH);
            } else if (x, z) == (1, 0) {
                c.set(6, 0, 8, TORCH);
            }
            w.insert((x, z), Arc::new(c));
        }
    }
    let light = |w: &HashMap<(i32, i32), Arc<Chunk>>, (x, z): (i32, i32)| {
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w.get(&(x + dx as i32 - 1, z + dz as i32 - 1)).map(|c| &**c))
        });
        light_chunk(&region, &tables, true)
    };
    let keys: Vec<_> = w.keys().copied().collect();
    for key in &keys {
        let lights = light(&w, *key);
        let c = Arc::make_mut(w.get_mut(key).unwrap());
        apply_lighting(c, lights);
        c.lit = *key != (1, 0);
    }
    // The far torch at x 22 gives 7 at x 15; (0, 0)'s own torch gives 13.
    assert_eq!(block(&w, 15, 0, 8), 13);

    Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(14, 0, 8, AIR);
    let mut changed = LightChanges::default();
    relight(&mut w, &tables, true, &[(14, 0, 8)], false, &mut changed);
    let again = beside_unlit(&changed, |x, z| w.get(&(x, z)).is_some_and(|c| !c.lit));
    for &key in &again {
        let lights = light(&w, key);
        let c = Arc::make_mut(w.get_mut(&key).unwrap());
        apply_relighting(c, lights, &mut LightChanges::default());
    }
    // (1, 0)'s own job lands.
    let lights = light(&w, (1, 0));
    let c = Arc::make_mut(w.get_mut(&(1, 0)).unwrap());
    apply_lighting(c, lights);
    c.lit = true;
    assert_eq!(block(&w, 16, 0, 8), 8);
    assert_eq!(block(&w, 15, 0, 8), 7, "air beside 8 across the border");
    assert_eq!(block(&w, 14, 0, 8), 6);
    assert!(again.contains(&(0, 0)), "{again:?}");
}
#[test]
fn relight_keeps_unchanged_and_unlit_sections() {
    let mut w = world(|_| {});
    Arc::make_mut(w.get_mut(&(1, 0)).unwrap()).lit = false;
    let before = w.clone();
    let same = |w: &HashMap<(i32, i32), Arc<Chunk>>, key| {
        w[&key]
            .sections
            .iter()
            .zip(&before[&key].sections)
            .all(|(a, b)| Arc::ptr_eq(a, b))
    };
    // Cleared and lit back to the same values: nothing is stored.
    relight(
        &mut w,
        &tables(),
        true,
        &[(8, 5, 8)],
        false,
        &mut LightChanges::default(),
    );
    assert!(w.keys().all(|&key| same(&w, key)));
    // Light reaching an unlit chunk isn't written into it.
    Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(15, 0, 8, TORCH);
    relight(
        &mut w,
        &tables(),
        true,
        &[(15, 0, 8)],
        false,
        &mut LightChanges::default(),
    );
    assert!(same(&w, (1, 0)));
    assert_eq!(block(&w, 14, 0, 8), 13);
}
/// Emitters placed in light at most as bright as theirs (flowing lava
/// next to lava) only brighten: nothing they lit is darkened and lit
/// again, and the result is the full relight's.
#[test]
fn emitters_placed_in_their_own_light_only_brighten() {
    let mut w = world(|c| {
        c.set(8, 0, 8, TORCH);
    });
    let block = |w: &HashMap<(i32, i32), Arc<Chunk>>, p: Pos| {
        w[&(p.0 >> 4, p.2 >> 4)].light(p.0 & 15, p.1, p.2 & 15) & 15
    };
    for (x, y, z) in [(9, 0, 8), (10, 0, 8), (10, 1, 8), (11, 1, 9), (8, 0, 9)] {
        let around: Vec<Pos> = (-15..=15)
            .flat_map(|dx| {
                (-3..=3).flat_map(move |dy| (-15..=15).map(move |dz| (x + dx, y + dy, z + dz)))
            })
            .collect();
        let before: Vec<u8> = around.iter().map(|&p| block(&w, p)).collect();
        Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(x, y, z, TORCH);
        let mut changed = LightChanges::default();
        relight(&mut w, &tables(), true, &[(x, y, z)], false, &mut changed);
        for (&p, &was) in around.iter().zip(&before) {
            assert!(block(&w, p) >= was, "{p:?} darkened from {was}");
        }
    }
    // An emitter checked again with its block light unchanged changes
    // nothing, so no section is remeshed.
    let mut changed = LightChanges::default();
    relight(&mut w, &tables(), false, &[(8, 0, 8)], false, &mut changed);
    assert!(changed.is_empty());
    let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
        std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
    });
    for (si, s) in light_chunk(&region, &tables(), true).iter().enumerate() {
        for i in 0..4096 {
            assert_eq!(
                s.get(i),
                w[&(0, 0)].sections[si].light(i),
                "section {si} index {i}"
            );
        }
    }
}
#[test]
fn random_border_relights_match_full_relight() {
    // Edits around every border of chunk (0, 0), at the top and bottom of
    // the world, in batches; a held clone of the chunk must not change.
    let mut w = world(|_| {});
    let held = w[&(0, 0)].clone();
    let tables = tables();
    let mut rng = 0x9e37_79b9_u32;
    let mut next = |n: usize| {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng as usize % n
    };
    let xz = [-2, -1, 0, 1, 7, 14, 15, 16, 17];
    let ys = [
        MIN_Y,
        MIN_Y + 1,
        -2,
        -1,
        0,
        1,
        15,
        16,
        MIN_Y + HEIGHT - 2,
        MIN_Y + HEIGHT - 1,
    ];
    for _ in 0..60 {
        let positions: Vec<Pos> = (0..1 + next(6))
            .map(|_| (xz[next(xz.len())], ys[next(ys.len())], xz[next(xz.len())]))
            .collect();
        for &(x, y, z) in &positions {
            let state = [TORCH, SLAB, AIR, STONE][next(4)];
            Arc::make_mut(w.get_mut(&(x >> 4, z >> 4)).unwrap()).set(x & 15, y, z & 15, state);
        }
        // Every block of a batch is changed before any is relit, and the positions
        // are relit in two parts, as a client spreads them over frames.
        let (first, rest) = positions.split_at(next(positions.len()));
        for part in [first, rest] {
            relight(
                &mut w,
                &tables,
                true,
                part,
                false,
                &mut LightChanges::default(),
            );
        }
    }
    // Every chunk, the outer ring lit as `world` lit it (no neighbours
    // past the 3x3).
    for (&(cx, cz), chunk) in &w {
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| {
                w.get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                    .map(|c| &**c)
            })
        });
        for (si, s) in light_chunk(&region, &tables, true).iter().enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    s.get(i),
                    chunk.sections[si].light(i),
                    "chunk {cx},{cz} section {si} index {i}"
                );
            }
        }
    }
    let fresh = world(|_| {});
    for (a, b) in held.sections.iter().zip(&fresh[&(0, 0)].sections) {
        assert!((0..4096).all(|i| a.light(i) == b.light(i)));
    }
}
/// An edit whose light stays clear of the unlit column asks for no full light job, and
/// wherever `beside_unlit` asks for none the incremental relight already equals lighting
/// every column whole.
#[test]
fn an_edit_that_stops_short_of_an_unlit_column_needs_no_full_light() {
    let tables = tables();
    let mut rng = 0x2545_f491_u32;
    let mut next = move |n: usize| {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng as usize % n
    };
    let full = |w: &HashMap<(i32, i32), Arc<Chunk>>, (x, z): (i32, i32)| {
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w.get(&(x + dx as i32 - 1, z + dz as i32 - 1)).map(|c| &**c))
        });
        light_chunk(&region, &tables, true)
    };
    // Caves with torches under a stone roof with holes, so light crosses every border.
    let layout = crate::chunk::ColumnLayout::VANILLA;
    let mut base = HashMap::new();
    for z in -1..=1 {
        for x in -1..=1 {
            let mut c = Chunk::with_layout(x, z, layout);
            for y in -16..4 {
                for i in 0..256 {
                    let state = match next(100) {
                        0 => TORCH,
                        1..=4 => SLAB,
                        5..=54 => AIR,
                        _ => STONE,
                    };
                    c.set(
                        i & 15,
                        y,
                        i >> 4,
                        if y == 3 && next(8) > 0 { STONE } else { state },
                    );
                }
            }
            base.insert((x, z), Arc::new(c));
        }
    }
    let keys: Vec<(i32, i32)> = base.keys().copied().collect();
    let lights: Vec<_> = keys.iter().map(|&key| full(&base, key)).collect();
    for (key, lights) in keys.iter().zip(lights) {
        let c = Arc::make_mut(base.get_mut(key).unwrap());
        apply_lighting(c, lights);
        c.lit = *key != (1, 0);
    }
    // A block in the open, far from the border.
    let mut open = world(|_| {});
    Arc::make_mut(open.get_mut(&(1, 0)).unwrap()).lit = false;
    Arc::make_mut(open.get_mut(&(0, 0)).unwrap()).set(8, 5, 8, STONE);
    let mut changed = LightChanges::default();
    relight(&mut open, &tables, true, &[(8, 5, 8)], false, &mut changed);
    assert!(!changed.is_empty());
    assert!(beside_unlit(&changed, |x, z| (x, z) == (1, 0)).is_empty());
    let mut skipped = 0;
    for trial in 0..300 {
        let mut w = base.clone();
        let positions: Vec<Pos> = (0..1 + next(3))
            .map(|_| {
                (
                    next(16) as i32 - 2,
                    next(20) as i32 - 16,
                    next(20) as i32 - 2,
                )
            })
            .filter(|&(x, _, z)| (x >> 4, z >> 4) != (1, 0))
            .collect();
        for &(x, y, z) in &positions {
            let state = [TORCH, SLAB, AIR, STONE][next(4)];
            Arc::make_mut(w.get_mut(&(x >> 4, z >> 4)).unwrap()).set(x & 15, y, z & 15, state);
        }
        let mut changed = LightChanges::default();
        relight(&mut w, &tables, true, &positions, false, &mut changed);
        let unlit = |x, z| (x, z) == (1, 0);
        if !beside_unlit(&changed, unlit).is_empty() {
            continue;
        }
        skipped += 1;
        for &key in keys.iter().filter(|&&key| key != (1, 0)) {
            let lit = full(&w, key);
            for (si, (s, chunk)) in lit.iter().zip(&w[&key].sections).enumerate() {
                for i in 0..4096 {
                    assert_eq!(
                        chunk.light(i),
                        s.get(i),
                        "trial {trial} {positions:?} chunk {key:?} section {si} index {i}"
                    );
                }
            }
        }
    }
    assert!(skipped > 30, "only {skipped} edits stayed clear");
}
#[test]
fn a_tall_column_is_lit_to_its_top() {
    let layout = crate::chunk::ColumnLayout::new(-64, 2096).unwrap();
    let mut chunk = Chunk::with_layout(0, 0, layout);
    for i in 0..256 {
        chunk.set(i & 15, 1600, i >> 4, STONE);
    }
    chunk.set(8, 1500, 8, TORCH);
    let region = [[None; 3], [None, Some(&chunk), None], [None; 3]];
    let lights = light_chunk(&region, &tables(), true);
    assert_eq!(lights.len(), 131);
    apply_lighting(&mut chunk, lights);
    assert_eq!(chunk.light(8, 1500, 8) & 15, 14);
    assert_eq!(chunk.light(8, 1501, 8) & 15, 13);
    assert_eq!(chunk.light(8, 1601, 8) >> 4, 15);
    assert_eq!(chunk.light(8, 1599, 8) >> 4, 0, "under the roof");
    assert_eq!(chunk.light(8, 2031, 8), 0xF0);
    // The empty sections above are one shared allocation.
    let top = chunk.sections.len() - 1;
    assert!(Arc::ptr_eq(&chunk.sections[top], &chunk.sections[top - 10]));
    let other = Chunk::with_layout(1, 0, layout);
    apply_lighting(&mut other.clone(), vec![Light::Uniform(0xF0); 131]);
    let mut lit = other.clone();
    apply_lighting(&mut lit, vec![Light::Uniform(0xF0); 131]);
    assert!(Arc::ptr_eq(&chunk.sections[top], &lit.sections[top]));
}
#[test]
#[ignore = "daily"]
fn a_tall_column_relights_as_its_full_light_and_keys_its_sections() {
    let layout = crate::chunk::ColumnLayout::new(-64, 2096).unwrap();
    let mut w = world_of(layout, |c| {
        for i in 0..256 {
            c.set(i & 15, 1900, i >> 4, STONE);
        }
    });
    let edits = [
        ((8, 1800, 8), TORCH),
        ((8, 1900, 8), AIR),
        ((3, 2020, 3), TORCH),
    ];
    let mut changed = LightChanges::default();
    for ((x, y, z), state) in edits {
        Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(x, y, z, state);
        relight(&mut w, &tables(), true, &[(x, y, z)], false, &mut changed);
    }
    let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
        std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
    });
    let full = light_chunk(&region, &tables(), true);
    assert_eq!(full.len(), 131);
    for (si, s) in full.iter().enumerate() {
        for i in 0..4096 {
            assert_eq!(
                s.get(i),
                w[&(0, 0)].sections[si].light(i),
                "section {si} index {i}"
            );
        }
    }
    // y 2020 is section 130 of the tall column, the top one.
    assert!(
        changed
            .sections()
            .any(|(x, sy, z)| (x, sy, z) == (0, 130, 0))
    );
    let mut dirty = Vec::new();
    changed.dirty_sections(|s| dirty.push(s.1));
    assert!(dirty.iter().all(|&sy| (0..131).contains(&sy)), "{dirty:?}");
}
#[test]
fn incremental_relight_matches_full_relight() {
    let mut w = world(|c| {
        c.set(8, 0, 8, TORCH);
    });
    let edits = [
        ((8, 0, 8), AIR),
        ((9, 1, 8), STONE),
        ((3, 2, 3), TORCH),
        ((8, 5, 8), SLAB),
        ((8, -1, 8), AIR),
    ];
    for ((x, y, z), state) in edits {
        Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(x, y, z, state);
        relight(
            &mut w,
            &tables(),
            true,
            &[(x, y, z)],
            false,
            &mut LightChanges::default(),
        );
    }
    let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
        std::array::from_fn(|dx| w.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
    });
    let full = light_chunk(&region, &tables(), true);
    for (si, s) in full.iter().enumerate() {
        for i in 0..4096 {
            assert_eq!(
                s.get(i),
                w[&(0, 0)].sections[si].light(i),
                "section {si} index {i}"
            );
        }
    }
}
#[test]
fn lighting_result_preserves_current_edits_and_snapshots() {
    let mut current = Chunk::empty(0, 0);
    current.set(8, MIN_Y, 8, TORCH);
    let region = [[None; 3], [None, Some(&current), None], [None; 3]];
    let lights = light_chunk(&region, &tables(), true);
    let storage = |light: &Light| match light {
        Light::Full(full) => full.sky.storage_ptr(),
        Light::Sky(rows, _) | Light::Block(rows, _) => rows.storage_ptr(),
        Light::Uniform(_) => panic!("torch light varies"),
    };
    let result_storage = storage(&lights[0]);
    let snapshot = current.clone();
    current.set(8, MIN_Y, 8, STONE);
    Arc::make_mut(&mut current.sections[0]).biomes.set(0, 3);
    let edited_snapshot = current.clone();
    apply_lighting(&mut current, lights);
    assert_eq!(
        result_storage,
        storage(&current.sections[0].light),
        "returned light storage moves without cloning"
    );
    current.lit = true;
    assert_eq!(current.get(8, MIN_Y, 8), STONE);
    assert_eq!(current.sections[0].biomes.get(0), 3);
    assert_eq!(snapshot.get(8, MIN_Y, 8), TORCH);
    assert_eq!(edited_snapshot.sections[0].light(index(8, MIN_Y, 8)), 0xF0);
    let mut world = HashMap::from([((0, 0), Arc::new(current))]);
    // Streaming replays edits made after the job snapshot with force=true.
    let mut changed = LightChanges::default();
    relight(
        &mut world,
        &tables(),
        true,
        &[(8, MIN_Y, 8)],
        true,
        &mut changed,
    );
    assert!(!changed.is_empty());
    let region = [[None; 3], [None, Some(&*world[&(0, 0)]), None], [None; 3]];
    let fresh = light_chunk(&region, &tables(), true);
    for (section, light) in world[&(0, 0)].sections.iter().zip(fresh) {
        for i in 0..4096 {
            assert_eq!(section.light(i), light.get(i));
        }
    }
}

#[test]
fn relighting_reports_exactly_the_changed_positions() {
    let mut chunk = Chunk::empty(1, -1);
    chunk.set(3, MIN_Y + 20, 5, TORCH);
    let lit = |c: &Chunk| {
        let region = [[None; 3], [None, Some(c), None], [None; 3]];
        light_chunk(&region, &tables(), true)
    };
    let light = lit(&chunk);
    apply_lighting(&mut chunk, light);
    let sections: Vec<_> = chunk.sections.iter().map(Arc::as_ptr).collect();
    // The same light again: nothing changes and no section is copied.
    let light = lit(&chunk);
    let mut changed = LightChanges::default();
    apply_relighting(&mut chunk, light, &mut changed);
    assert!(changed.is_empty());
    assert_eq!(
        sections,
        chunk.sections.iter().map(Arc::as_ptr).collect::<Vec<_>>()
    );
    let before = chunk.clone();
    chunk.set(3, MIN_Y + 20, 5, STONE);
    let light = lit(&chunk);
    apply_relighting(&mut chunk, light, &mut changed);
    let mut expected = LightChanges::default();
    for (sy, (old, new)) in before.sections.iter().zip(&chunk.sections).enumerate() {
        for i in 0..4096 {
            if old.light(i) != new.light(i) {
                let (x, y, z) = (i as i32 & 15, (i >> 8) as i32, (i >> 4) as i32 & 15);
                expected.push((16 + x, MIN_Y + sy as i32 * 16 + y, -16 + z));
            }
        }
    }
    assert!(!expected.is_empty());
    assert_eq!(changed, expected);
    // Only the torch's section and the two it lights into are copied.
    let copied = sections
        .iter()
        .zip(&chunk.sections)
        .filter(|(old, new)| **old != Arc::as_ptr(new))
        .count();
    assert!(copied <= 3, "{copied} sections copied");
}

#[test]
fn changes_dirty_the_sections_within_a_block_of_each_cell() {
    // Cells inside sections, on each face and corner, at the bottom and
    // top of the world, on negative coordinates.
    let mut cells = Vec::new();
    for x in [-17, -16, -1, 0, 7, 15, 16, 31] {
        for y in [
            MIN_Y,
            MIN_Y + 15,
            MIN_Y + 16,
            70,
            79,
            80,
            MIN_Y + HEIGHT - 1,
        ] {
            for z in [-33, -32, 5, 15] {
                cells.push((x, y, z));
            }
        }
    }
    for n in [1, 2, cells.len()] {
        for start in 0..cells.len().min(8) {
            let some: Vec<Pos> = cells.iter().copied().cycle().skip(start).take(n).collect();
            let mut changes = LightChanges::default();
            some.iter().for_each(|&c| changes.push(c));
            let mut dirty = std::collections::BTreeSet::new();
            changes.dirty_sections(|s| {
                dirty.insert(s);
            });
            let mut expected = std::collections::BTreeSet::new();
            for &(x, y, z) in &some {
                for (dx, dy, dz) in (-1..=1)
                    .flat_map(|a| (-1..=1).flat_map(move |b| (-1..=1).map(move |c| (a, b, c))))
                {
                    let s = (y + dy - MIN_Y) >> 4;
                    if (0..SECTIONS as i32).contains(&s) {
                        expected.insert(((x + dx) >> 4, s, (z + dz) >> 4));
                    }
                }
            }
            assert_eq!(dirty, expected, "{some:?}");
            let sections: std::collections::BTreeSet<_> = changes.sections().collect();
            let own: std::collections::BTreeSet<_> = some
                .iter()
                .map(|&(x, y, z)| (x >> 4, (y - MIN_Y) >> 4, z >> 4))
                .collect();
            assert_eq!(sections, own);
        }
    }
}

#[test]
fn stored_layers_fill_the_column_as_vanilla_reads_them() {
    // Section 10's sky layer is 7 on its bottom row and 3 above; no
    // layers anywhere else; a block layer of 5 in section 2.
    let mut sky = vec![0x33u8; 2048];
    sky[..128].fill(0x77);
    let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
    layers[10].0 = Some(sky);
    layers[2].1 = Some(vec![0x55; 2048]);
    let mut chunk = Chunk::empty(0, 0);
    light_from_layers(&mut chunk, &layers, [15; 256], true);
    let at = |c: &Chunk, si: usize, i: usize| c.sections[si].light(i);
    assert!(chunk.lit && chunk.light_loaded);
    assert!(
        matches!(chunk.sections[11].light, Light::Uniform(0xF0)),
        "above: open sky"
    );
    assert_eq!((at(&chunk, 10, 0), at(&chunk, 10, 4095)), (0x70, 0x30));
    // Below, each section repeats the bottom row of the stored one above.
    assert!(matches!(chunk.sections[9].light, Light::Uniform(0x70)));
    assert_eq!(at(&chunk, 2, 100), 0x75, "block light only where stored");
    assert!(matches!(chunk.sections[0].light, Light::Uniform(0x70)));

    // A light update replaces one kind of light in the sections it names.
    let mut update: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
    update[2].1 = Some(vec![0; 2048]);
    update[3].0 = Some(vec![0x77; 2048]);
    let changed = update_light_layers(&mut chunk, &update, true);
    assert_eq!(changed, vec![2]);
    assert!(matches!(chunk.sections[2].light, Light::Uniform(0x70)));
    update[3].0 = Some(vec![0xFF; 2048]);
    assert_eq!(
        update_light_layers(&mut chunk, &update, false),
        Vec::<usize>::new(),
        "no sky storage"
    );
}

#[test]
fn pack_lighting_matches_staging_reference_including_partial_heights() {
    fn ref_pack_lighting(sections: usize, h: usize, light: &[u8], sky_light: bool) -> Vec<Light> {
        let open = if sky_light { 0xF0 } else { 0x00 };
        let mut data = [open; 4096];
        (0..sections)
            .map(|si| {
                if si * 16 >= h {
                    return Light::Uniform(open);
                }
                for ly in 0..16 {
                    let y = si * 16 + ly;
                    if y >= h {
                        let out_row = ly << 8;
                        data[out_row..out_row + 256].fill(open);
                        continue;
                    }
                    let y_offset = y * (W * W);
                    for lz in 0..16 {
                        let p_row = y_offset + (16 + lz) * W + 16;
                        let out_row = (ly << 8) | (lz << 4);
                        data[out_row..out_row + 16].copy_from_slice(&light[p_row..p_row + 16]);
                    }
                }
                Light::from_slice(&data)
            })
            .collect()
    }

    let mut rng = 0x517C_C1B7_2722_0A95u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 56) as u8
    };

    for h in [0usize, 1, 7, 15, 16, 23, 32, 39] {
        let sections = 4;
        let mut buf = vec![0xAAu8; h * (W * W)];
        for si in 0..sections {
            for ly in 0..16 {
                let y = si * 16 + ly;
                if y >= h {
                    break;
                }
                for lz in 0..16 {
                    let row = y * (W * W) + (16 + lz) * W + 16;
                    for lx in 0..16 {
                        buf[row + lx] = match si {
                            0 => 0x00,                   // uniform
                            1 => (next() & 0xF0) | 0x04, // sky-only
                            2 => 0xC0 | (next() & 0x0F), // block-only
                            _ => next(),                 // full random
                        };
                    }
                }
            }
        }
        for sky_light in [false, true] {
            let got = pack_lighting(sections, h, &buf, sky_light, W, 16 * W + 16);
            let want = ref_pack_lighting(sections, h, &buf, sky_light);
            assert_eq!(got.len(), want.len());
            for (si, (g, w)) in got.iter().zip(&want).enumerate() {
                assert!(
                    light_exact_eq(g, w),
                    "pack_lighting mismatch h={h} sky_light={sky_light} si={si}"
                );
            }
        }
    }
}

#[test]
fn layer_import_and_update_match_scalar_reference_all_combinations() {
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let mut rand_layer = |len: usize| -> Vec<u8> {
        (0..len)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (rng >> 56) as u8
            })
            .collect()
    };

    // Non-uniform `above` array exercising every nibble 0..15.
    let above_init: [u8; 256] = std::array::from_fn(|i| ((i * 7 + 3) & 15) as u8);

    for sky_light in [false, true] {
        // Cover (None, None), (Some(2048), None), (None, Some(2048)), (Some(2048), Some(2048)),
        // uniform sky, and short/padded non-2048 layers in one column.
        let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
        layers[12] = (Some(rand_layer(2048)), Some(rand_layer(2048)));
        layers[11] = (None, Some(rand_layer(2048)));
        layers[10] = (None, None);
        layers[9] = (Some(rand_layer(2048)), None);
        layers[8] = (Some(vec![0x66; 2048]), Some(rand_layer(2048)));
        layers[7] = (Some(rand_layer(2048)), Some(vec![0x22; 2048]));
        layers[6] = (None, Some(rand_layer(2048)));
        layers[5] = (Some(rand_layer(2048)), Some(rand_layer(2050))); // non-2048 fallback arm

        // Reference scalar computation for `light_from_layers`.
        let mut ref_above = above_init;
        let mut expected_sections = vec![[0u8; 4096]; SECTIONS];
        for si in (0..SECTIONS).rev() {
            let sky = layers[si].0.as_ref().filter(|_| sky_light);
            let block = layers[si].1.as_ref();
            let mut data = [0u8; 4096];
            for (i, packed) in data.iter_mut().enumerate() {
                let s = sky.map_or(ref_above[i & 255], |a| nibble(a, i));
                let b = block.map_or(0, |a| nibble(a, i));
                *packed = (s << 4) | b;
            }
            for (i, a) in ref_above.iter_mut().enumerate() {
                *a = data[i] >> 4;
            }
            expected_sections[si] = data;
        }

        let mut chunk = Chunk::empty(0, 0);
        light_from_layers(&mut chunk, &layers, above_init, sky_light);
        for (si, want) in expected_sections.iter().enumerate() {
            assert_eq!(
                *chunk.sections[si].light.to_array(),
                *want,
                "light_from_layers mismatch sky_light={sky_light} si={si}"
            );
        }

        // Now test `update_light_layers` starting from all 4 `Light` variants
        // (Uniform, Sky, Block, Full) and every update combination + no-op unchanged updates.
        let sky_u = rand_layer(2048);
        let blk_u = rand_layer(2048);
        let uniform_arr = [0x94u8; 4096];
        let sky_only_arr: [u8; 4096] = std::array::from_fn(|i| (((i * 3) & 15) as u8) << 4 | 0x05);
        let blk_only_arr: [u8; 4096] = std::array::from_fn(|i| 0xB0 | (((i * 5) & 15) as u8));
        let full_arr: [u8; 4096] =
            std::array::from_fn(|i| ((((i * 7) & 15) as u8) << 4) | (((i * 11 + 1) & 15) as u8));

        let seed_lights = [
            Light::Uniform(0x94),
            Light::from_slice(&sky_only_arr),
            Light::from_slice(&blk_only_arr),
            Light::full(&full_arr),
            Light::full(&sky_only_arr),
            Light::full(&blk_only_arr),
        ];
        let seed_arrays = [
            uniform_arr,
            sky_only_arr,
            blk_only_arr,
            full_arr,
            sky_only_arr,
            blk_only_arr,
        ];

        for (v_idx, (seed_light, seed_arr)) in seed_lights.iter().zip(&seed_arrays).enumerate() {
            let mut c = Chunk::empty(0, 0);
            for si in 0..10 {
                Arc::make_mut(&mut c.sections[si]).light = seed_light.clone();
            }
            // Extract exact layers of `seed_light` for unchanged no-op cases.
            let mut same_sky = [0u8; 2048];
            let mut same_blk = [0u8; 2048];
            seed_light.write_layer(true, &mut same_sky);
            seed_light.write_layer(false, &mut same_blk);

            let mut updates: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
            updates[0] = (Some(sky_u.clone()), Some(blk_u.clone())); // both changed
            updates[1] = (Some(sky_u.clone()), None); // sky only changed
            updates[2] = (None, Some(blk_u.clone())); // block only changed
            updates[3] = (Some(same_sky.to_vec()), Some(same_blk.to_vec())); // unchanged both
            updates[4] = (Some(same_sky.to_vec()), None); // unchanged sky
            updates[5] = (None, Some(same_blk.to_vec())); // unchanged block
            updates[6] = (Some(rand_layer(2050)), None); // padded sky
            updates[8] = (None, Some([same_blk.as_slice(), &[0xFF]].concat()));
            updates[9] = (Some(vec![0x11; 2048]), Some(vec![0x37; 2048]));

            let mut want_changed = Vec::new();
            let mut want_after = vec![*seed_arr; 10];
            for si in 0..10 {
                let s_opt = updates[si].0.as_ref().filter(|_| sky_light);
                let b_opt = updates[si].1.as_ref();
                if s_opt.is_none() && b_opt.is_none() {
                    continue;
                }
                let mut next = [0u8; 4096];
                for (i, dst) in next.iter_mut().enumerate() {
                    let was = seed_arr[i];
                    let s = s_opt.map_or(was >> 4, |a| nibble(a, i));
                    let b = b_opt.map_or(was & 15, |a| nibble(a, i));
                    *dst = (s << 4) | b;
                }
                if next != *seed_arr {
                    want_changed.push(si);
                    want_after[si] = next;
                }
            }

            let got_changed = update_light_layers(&mut c, &updates, sky_light);
            assert_eq!(
                got_changed, want_changed,
                "update_light_layers changed mismatch sky_light={sky_light} variant={v_idx}"
            );
            for si in 0..10 {
                assert_eq!(
                    *c.sections[si].light.to_array(),
                    want_after[si],
                    "update_light_layers data mismatch sky_light={sky_light} variant={v_idx} si={si}"
                );
            }
        }
    }
}

#[test]
fn light_from_layers_imports_sky_only_directly() {
    // Varying sky-only layer with distinct low/high nibbles must land directly
    // in `Light::Sky(_, 0)` byte-for-byte and propagate its bottom row below.
    let varying_sky: Vec<u8> = (0..2048)
        .map(|k| ((((k * 5 + 1) & 15) << 4) | ((k * 3) & 15)) as u8)
        .collect();
    // Equal low/high nibbles across every byte collapse to `Light::Uniform`.
    let uniform_sky = vec![0x99u8; 2048];
    // Identical bytes whose low and high nibbles differ must stay `Light::Sky`.
    let alternating_sky = vec![0x37u8; 2048];
    let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
    layers[10].0 = Some(varying_sky.clone());
    layers[8].0 = Some(uniform_sky);
    layers[6].0 = Some(alternating_sky.clone());

    let mut chunk = Chunk::empty(0, 0);
    light_from_layers(&mut chunk, &layers, [15; 256], true);

    match &chunk.sections[10].light {
        Light::Sky(rows, 0) => assert_eq!(rows.to_layer().as_slice(), varying_sky.as_slice()),
        _ => panic!("expected direct Light::Sky(_, 0) for varying sky-only layer"),
    }
    for i in 0..4096 {
        let want = nibble(&varying_sky, i) << 4;
        assert_eq!(chunk.sections[10].light(i), want, "section 10 cell {i}");
        let inherited = nibble(&varying_sky, i & 255) << 4;
        assert_eq!(
            chunk.sections[9].light(i),
            inherited,
            "section 9 inherited cell {i}"
        );
    }
    assert!(matches!(chunk.sections[8].light, Light::Uniform(0x90)));
    assert!(matches!(chunk.sections[7].light, Light::Uniform(0x90)));
    match &chunk.sections[6].light {
        Light::Sky(rows, 0) => {
            assert_eq!(rows.to_layer().as_slice(), alternating_sky.as_slice())
        }
        _ => panic!("expected Light::Sky(_, 0) for alternating-nibble sky layer"),
    }
    assert_eq!(chunk.sections[6].light(0), 0x70);
    assert_eq!(chunk.sections[6].light(1), 0x30);
    assert_eq!(chunk.sections[5].light(0), 0x70);
    assert_eq!(chunk.sections[5].light(1), 0x30);

    // When sky light is disabled, sky-only layers are ignored rather than imported.
    let mut no_sky_chunk = Chunk::empty(0, 0);
    light_from_layers(&mut no_sky_chunk, &layers, [0; 256], false);
    assert!(
        no_sky_chunk
            .sections
            .iter()
            .all(|s| matches!(s.light, Light::Uniform(0)))
    );
}

#[test]
fn empty_chunk_missing_neighbours_and_no_sky() {
    let mut chunk = Chunk::empty(0, 0);
    for sky in [false, true] {
        let region = [[None; 3], [None, Some(&chunk), None], [None; 3]];
        let lights = light_chunk(&region, &tables(), sky);
        assert_eq!(lights.len(), SECTIONS);
        assert!(
            lights
                .iter()
                .all(|v| matches!(v, Light::Uniform(n) if *n == if sky { 0xF0 } else { 0 }))
        );
        apply_lighting(&mut chunk, lights);
        // Uniform sections are one shared allocation (`share_uniform`).
        let first = &chunk.sections[0];
        assert!(chunk.sections.iter().all(|s| Arc::ptr_eq(s, first)));
    }
}

// Original main's worker packaging and streaming application. Kept here
// so the benchmark compares the real former copy/compaction work.
fn baseline_pack(
    center: &Chunk,
    h: usize,
    sky: &[u8],
    block: &[u8],
) -> Vec<Arc<crate::chunk::Section>> {
    let at = |x: usize, y: usize, z: usize| (y * W + z) * W + x;
    let mut sections = Vec::with_capacity(SECTIONS);
    for (si, section) in center.sections.iter().enumerate() {
        let mut out = (**section).clone();
        if si * 16 >= h {
            out.light = Light::Uniform(0xF0);
        } else {
            let mut data = Box::new([0u8; 4096]);
            for ly in 0..16 {
                let y = si * 16 + ly;
                if y >= h {
                    for i in 0..256 {
                        data[ly << 8 | i] = 0xF0;
                    }
                    continue;
                }
                for lz in 0..16 {
                    for lx in 0..16 {
                        let p = at(16 + lx, y, 16 + lz);
                        data[index(lx as i32, ly as i32, lz as i32)] = sky[p] << 4 | block[p];
                    }
                }
            }
            out.light = Light::full(&data);
        }
        out.compact();
        sections.push(Arc::new(out));
    }
    sections
}
fn baseline_apply(chunk: &mut Chunk, sections: Vec<Arc<crate::chunk::Section>>) {
    for (target, lit) in chunk.sections.iter_mut().zip(sections) {
        let mut section = (**target).clone();
        section.light = lit.light.clone();
        *target = Arc::new(section);
    }
}

/// Relight cost for torches placed and removed near chunk borders with
/// slabs flickering around them (fluids next to lava, in the game).
/// `cargo test --profile fast -p horizon-client relight_bench -- --ignored --nocapture`
#[test]
#[ignore]
fn relight_bench() {
    let mut w: FxHashMap<_, _> = world(|_| {}).into_iter().collect();
    let t = tables();
    let mut rng = 0x2545_f491_u32;
    let mut next = |n: i32| {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        (rng % n as u32) as i32
    };
    let start = std::time::Instant::now();
    let mut changed = LightChanges::default();
    for round in 0..400 {
        let state = [TORCH, SLAB, AIR][round % 3];
        let positions: Vec<Pos> = (0..32)
            .map(|_| (next(32) - 8, next(12), next(32) - 8))
            .collect();
        for &(x, y, z) in &positions {
            Arc::make_mut(w.get_mut(&(x >> 4, z >> 4)).unwrap()).set(x & 15, y, z & 15, state);
        }
        relight(&mut w, &t, true, &positions, false, &mut changed);
    }
    println!(
        "relight_bench (large batch: 400 rounds x 32 blocks): {:?}",
        start.elapsed()
    );
}

#[test]
#[ignore]
fn relight_single_block_bench() {
    let mut w: FxHashMap<_, _> = world(|_| {}).into_iter().collect();
    let t = tables();
    let mut rng = 0x2545_f491_u32;
    let mut next = |n: i32| {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        (rng % n as u32) as i32
    };
    let start = std::time::Instant::now();
    let mut changed = LightChanges::default();
    for round in 0..2000 {
        let state = [TORCH, SLAB, AIR][round % 3];
        let pos = (next(32) - 8, next(12), next(32) - 8);
        Arc::make_mut(w.get_mut(&(pos.0 >> 4, pos.2 >> 4)).unwrap()).set(
            pos.0 & 15,
            pos.1,
            pos.2 & 15,
            state,
        );
        relight(&mut w, &t, true, &[pos], false, &mut changed);
    }
    println!(
        "relight_single_block_bench (single block: 2000 rounds): {:?}",
        start.elapsed()
    );
}

#[test]
fn scratch_queues_shrink_above_capacity_cap() {
    let mut scratch = LightScratch::new();
    scratch.buckets[0].resize(100_000, 0);
    scratch.buckets[13].resize(100_000, 0);
    assert!(scratch.buckets[0].capacity() >= 100_000);
    assert!(scratch.buckets[13].capacity() >= 100_000);
    scratch.clear_queues();
    for bucket in &scratch.buckets {
        assert_eq!(bucket.len(), 0);
        assert!(bucket.capacity() < 100_000);
    }
}

/// The baseline flood-fill lighting algorithm before the scratch and wavefront optimizations.
fn old_light_chunk(
    region: &[[Option<&Chunk>; 3]; 3],
    tables: &LightTables,
    sky_light: bool,
) -> Vec<Light> {
    let sections = region[1][1].expect("centre chunk").sections.len();
    let mut top_section = 0;
    for chunk in region.iter().flatten().flatten() {
        for (i, s) in chunk.sections.iter().enumerate().rev() {
            if !s.is_uniform(0) {
                top_section = top_section.max(i + 1);
                break;
            }
        }
    }
    let h = ((top_section + 1) * 16).min(sections * 16);
    let at = |x: usize, y: usize, z: usize| (y * W + z) * W + x;
    let mut states = vec![0u16; W * W * h];
    let mut sky = vec![0u8; W * W * h];
    let mut block = vec![0u8; W * W * h];
    let mut queue = VecDeque::new();
    let mut sky_queue = VecDeque::new();
    let mut ids = Box::new([0u32; 4096]);
    for (dz, row) in region.iter().enumerate() {
        for (dx, chunk) in row.iter().enumerate() {
            let Some(chunk) = chunk else { continue };
            for (si, section) in chunk.sections.iter().enumerate().take(top_section) {
                if section.is_uniform(0) {
                    continue;
                }
                section.unpack(&mut ids);
                for (i, &id) in ids.iter().enumerate() {
                    let (lx, lz, ly) = (i & 15, (i >> 4) & 15, i >> 8);
                    let p = at(dx * 16 + lx, si * 16 + ly, dz * 16 + lz);
                    let info = tables.info[id as usize];
                    states[p] = info as u16;
                    let emission = info >> 16;
                    if emission > 0 {
                        block[p] = emission as u8;
                        queue.push_back(p as u32);
                    }
                }
            }
        }
    }
    let mut present = vec![false; W * W];
    for z in 0..W {
        for x in 0..W {
            present[z * W + x] = region[z / 16][x / 16].is_some();
        }
    }
    let mut lowest = vec![h as i32; W * W];
    let old_packed_edge_occluded = |top: u16, bottom: u16| -> bool {
        bottom & 0xF != 0 || tables.packed_blocked(top, bottom, Direction::Down as usize)
    };
    for z in 0..W {
        for x in 0..W {
            if !present[z * W + x] || !sky_light {
                continue;
            }
            let mut y = h as i32 - 1;
            sky[at(x, y as usize, z)] = 15;
            while y > 0
                && !old_packed_edge_occluded(
                    states[at(x, y as usize, z)],
                    states[at(x, y as usize - 1, z)],
                )
            {
                y -= 1;
                sky[at(x, y as usize, z)] = 15;
            }
            lowest[z * W + x] = y;
        }
    }
    for z in 0..W {
        for x in 0..W {
            if !present[z * W + x] || !sky_light {
                continue;
            }
            let own = lowest[z * W + x];
            let mut deepest = own;
            for (nx, nz) in [
                (x.wrapping_sub(1), z),
                (x + 1, z),
                (x, z.wrapping_sub(1)),
                (x, z + 1),
            ] {
                if nx < W && nz < W && present[nz * W + nx] {
                    deepest = deepest.max(lowest[nz * W + nx]);
                }
            }
            let from = own.max(0) as usize;
            let to = (deepest as usize).min(h.saturating_sub(1));
            for y in from..=to {
                if sky[at(x, y, z)] == 15 {
                    sky_queue.push_back(at(x, y, z) as u32);
                }
            }
        }
    }
    let spread = |light: &mut [u8], queue: &mut VecDeque<u32>| {
        while let Some(p) = queue.pop_front() {
            let p = p as usize;
            let level = light[p];
            if level <= 1 {
                continue;
            }
            let x = p % W;
            let z = (p / W) % W;
            let y = p / (W * W);
            let from = states[p];
            let col = z * W + x;
            macro_rules! neighbour {
                ($d:expr, $q:expr, $ncol:expr) => {{
                    if present[$ncol] {
                        let q = $q;
                        let to = states[q];
                        let next = level.saturating_sub((to & 0xF).max(1) as u8);
                        if next > light[q] && !tables.packed_blocked(from, to, $d) {
                            light[q] = next;
                            queue.push_back(q as u32);
                        }
                    }
                }};
            }
            if y > 0 {
                neighbour!(0, p - W * W, col);
            }
            if y + 1 < h {
                neighbour!(1, p + W * W, col);
            }
            if z > 0 {
                neighbour!(2, p - W, col - W);
            }
            if z + 1 < W {
                neighbour!(3, p + W, col + W);
            }
            if x > 0 {
                neighbour!(4, p - 1, col - 1);
            }
            if x + 1 < W {
                neighbour!(5, p + 1, col + 1);
            }
        }
    };
    spread(&mut sky, &mut sky_queue);
    spread(&mut block, &mut queue);
    let packed: Vec<_> = sky.iter().zip(&block).map(|(s, b)| s << 4 | b).collect();
    pack_lighting(sections, h, &packed, sky_light, W, 16 * W + 16)
}

/// One light source at a time, 12 to 16 steps from the centre chunk on every side and across
/// every corner: a lava block in the open, then a hole in a roof. 14 steps away it still lights
/// one block of the centre chunk, 15 steps away none, and all light is the old algorithm's.
#[test]
fn light_from_other_chunks_stops_where_the_centre_chunk_is_out_of_reach() {
    const SOURCE_Y: i32 = -40;
    const ROOF_Y: i32 = -33;
    let t = rich_tables();
    let layout = ColumnLayout::new(-64, 64).unwrap();
    for sky_light in [false, true] {
        let mut chunks: Vec<Chunk> = (0..9)
            .map(|i| {
                let mut c = Chunk::with_layout(i % 3 - 1, i / 3 - 1, layout);
                if sky_light {
                    for i in 0..256 {
                        c.set(i & 15, ROOF_Y, i >> 4, STONE);
                    }
                }
                c
            })
            .collect();
        let (y, closed, open) = if sky_light {
            (ROOF_Y, STONE, AIR)
        } else {
            (SOURCE_Y, AIR, LAVA)
        };
        for steps in 12..=16usize {
            let near = steps.div_ceil(2);
            let far = steps / 2;
            for (x, z) in [
                (16 - steps, 20),
                (31 + steps, 20),
                (20, 16 - steps),
                (20, 31 + steps),
                (16 - near, 16 - far),
                (31 + near, 16 - far),
                (16 - near, 31 + far),
                (31 + near, 31 + far),
            ] {
                assert_eq!(usize::from(steps_to_inner(x, z, W)), steps);
                let chunk = z / 16 * 3 + x / 16;
                let (lx, lz) = ((x & 15) as i32, (z & 15) as i32);
                chunks[chunk].set(lx, y, lz, open);
                let region: [[Option<&Chunk>; 3]; 3] =
                    std::array::from_fn(|dz| std::array::from_fn(|dx| Some(&chunks[dz * 3 + dx])));
                let old = old_light_chunk(&region, &t, sky_light);
                let new = light_chunk(&region, &t, sky_light);
                assert_eq!(old.len(), new.len());
                for (si, (g, w)) in new.iter().zip(&old).enumerate() {
                    for i in 0..4096 {
                        assert_eq!(
                            g.get(i),
                            w.get(i),
                            "sky={sky_light} source ({x}, {z}) section {si} cell {i}"
                        );
                    }
                }
                let (cx, cz) = (x.clamp(16, 31) - 16, z.clamp(16, 31) - 16);
                let up = (SOURCE_Y - layout.min_y()) as usize;
                let nearest = new[up / 16].get((up & 15) << 8 | cz << 4 | cx);
                let level = if sky_light {
                    nearest >> 4
                } else {
                    nearest & 15
                };
                assert_eq!(
                    usize::from(level),
                    15usize.saturating_sub(steps),
                    "sky={sky_light} source ({x}, {z})"
                );
                chunks[chunk].set(lx, y, lz, closed);
            }
        }
    }
}

/// 600 states of every dampening, the last 300 of them light sources (a
/// section's palette must hold emitting values too, which take
/// `states_of`'s other pass).
fn info_tables() -> LightTables {
    let cells = (0..600u32)
        .map(|id| Cell {
            dampening: (id % 16) as u8,
            emission: if id >= 300 { 14 } else { 0 },
            dynamic: false,
            shaped: false,
            faces: [EMPTY; 6],
        })
        .collect();
    LightTables::from_parts(cells, vec![false, true, true, true], 2)
}

/// `states_of` writes what walking the section's `unpack`ed state ids
/// writes, for every palette the collector can hold: one value, a list of
/// up to 256 (four to eight bits wide) and the global palette beyond it,
/// with and without a light source in the palette. The sources all emit 14, so only those on the
/// section's faces, whose neighbours it does not know, wait for the flood.
#[test]
fn section_states_match_the_unpacked_ids() {
    let tables = info_tables();
    let none = FxHashMap::default();
    let at = At {
        x: 0,
        y: 0,
        z: 0,
        w: W,
        dynamic: &none,
    };
    let mut ids = Box::new([0u32; 4096]);
    // (distinct values, the bits the collector stores them in)
    let cases = [
        (1, 0),
        (3, 4),
        (20, 5),
        (40, 6),
        (80, 7),
        (200, 8),
        (300, 16),
    ];
    for (distinct, bits) in cases {
        for emitting in [false, true] {
            let base = if emitting { 300 } else { 0 };
            let values: Vec<u32> = (0..4096)
                // A pattern that repeats each value the section holds.
                .map(|i| base + ((i * 7 + i / 16) % distinct) as u32)
                .collect();
            let section = Section {
                blocks: Section::from_blocks(values.as_slice().try_into().unwrap()),
                ..Default::default()
            };
            assert_eq!(
                section.blocks.bits(),
                bits,
                "{distinct} values should be stored in {bits} bits"
            );
            section.unpack(&mut ids);
            let mut want_buckets: [Vec<u32>; 14] = std::array::from_fn(|_| Vec::new());
            let mut want_low16_or = 0u16;
            for (i, &id) in ids.iter().enumerate() {
                let info = tables.info[id as usize];
                want_low16_or |= info as u16;
                if info > 0xFFFF {
                    let em = ((info >> 16) & 15) as u8;
                    let on_face = [i & 15, (i >> 4) & 15, i >> 8]
                        .into_iter()
                        .any(|v| v == 0 || v == 15);
                    if em > 1 && on_face {
                        want_buckets[(em - 2) as usize].push(pack_pos(
                            at.x + (i & 15),
                            at.y + (i >> 8),
                            at.z + ((i >> 4) & 15),
                        ));
                    }
                }
            }
            let want_flags = if section.blocks.bits() != 0 && section.blocks.palette().is_none() {
                horizon_simd::light::SECTION_ANY_SHAPED
            } else if want_low16_or == 0 {
                horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
            } else if (want_low16_or & 0xFFF0) != 0 {
                horizon_simd::light::SECTION_ANY_SHAPED
            } else {
                0
            };
            for isa in horizon_simd::Isa::supported_list() {
                let mut states = vec![0u16; W * W * 16];
                let mut block = vec![0u8; W * W * 16];
                let mut buckets: [Vec<u32>; 14] = std::array::from_fn(|_| Vec::new());
                let flags = states_of(
                    &section,
                    &tables,
                    at,
                    &mut states,
                    &mut block,
                    &mut buckets,
                    &mut SectionScratch::new(),
                    isa,
                );
                assert_eq!(
                    flags, want_flags,
                    "{isa:?} {distinct} values, emitting {emitting}: flags mismatch"
                );
                for (i, &id) in ids.iter().enumerate() {
                    let info = tables.info[id as usize];
                    let p = at.row(i >> 4) + (i & 15);
                    assert_eq!(
                        states[p], info as u16,
                        "{isa:?} {distinct} values, emitting {emitting}: state at {i}"
                    );
                    if info > 0xFFFF {
                        let em = ((info >> 16) & 15) as u8;
                        assert_eq!(block[p], em, "{isa:?} emission at {i}");
                    }
                }
                assert_eq!(
                    buckets, want_buckets,
                    "{isa:?} {distinct} values, emitting {emitting}"
                );
            }
        }
    }

    // Uniform non-air state with low16 == 0 (id=16 has dampening=0, emission=0, unshaped)
    // must report SECTION_ALL_SKY_TRANSPARENT.
    let uniform_zero_low16 = Section {
        blocks: Section::from_blocks(&[16u32; 4096]),
        ..Default::default()
    };
    assert_eq!(uniform_zero_low16.blocks.bits(), 0);
    for isa in horizon_simd::Isa::supported_list() {
        let mut states = vec![0xBEEFu16; W * W * 16];
        let mut block = vec![0u8; W * W * 16];
        let mut buckets: [Vec<u32>; 14] = std::array::from_fn(|_| Vec::new());
        let flags = states_of(
            &uniform_zero_low16,
            &tables,
            at,
            &mut states,
            &mut block,
            &mut buckets,
            &mut SectionScratch::new(),
            isa,
        );
        assert_eq!(
            flags,
            horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT,
            "{isa:?} uniform non-air low16==0"
        );
        assert!(buckets.iter().all(Vec::is_empty));
    }
}

/// Threads lighting at once each take their own scratch from the pool: every result is what the old
/// flood fill gives, and the pool keeps no more than its cap afterwards.
#[test]
fn pooled_scratch_lights_like_the_old_algorithm_across_threads() {
    let t = tables();
    let layout = ColumnLayout::VANILLA;
    let mut chunks = Vec::new();
    for cz in -1..=1 {
        for cx in -1..=1 {
            let mut c = Chunk::with_layout(cx, cz, layout);
            for i in 0..256 {
                c.set(i & 15, 60, i >> 4, STONE);
            }
            c.set(((cx + 1) * 5) & 15, 61, ((cz + 1) * 3) & 15, TORCH);
            c.set(8, 40, 8, TORCH);
            c.set(2, 70 + cx * 3, 14, SLAB);
            chunks.push(c);
        }
    }
    let region: [[Option<&Chunk>; 3]; 3] =
        std::array::from_fn(|dz| std::array::from_fn(|dx| Some(&chunks[dz * 3 + dx])));
    let want = old_light_chunk(&region, &t, true);
    std::thread::scope(|s| {
        for _ in 0..kept_scratch() + 2 {
            s.spawn(|| {
                for _ in 0..3 {
                    let got = light_chunk(&region, &t, true);
                    assert_eq!(got.len(), want.len());
                    for (g, w) in got.iter().zip(&want) {
                        assert!((0..4096).all(|i| g.get(i) == w.get(i)));
                    }
                }
            });
        }
    });
    assert!(scratch_pool().kept.len() <= kept_scratch());
}

/// Lighting on several threads at once keeps a scratch for each, and once fewer light at a time
/// the ones none of them takes are freed.
#[test]
fn the_scratch_pool_shrinks_to_what_is_lit_at_once() {
    let mut pool = ScratchPool::new();
    let light_at_once = |pool: &mut ScratchPool, threads: usize, rounds: u32| {
        for _ in 0..rounds {
            let held: Vec<_> = (0..threads)
                .map(|_| pool.take().unwrap_or_else(LightScratch::new))
                .collect();
            for scratch in held {
                pool.give(scratch);
            }
        }
    };
    light_at_once(&mut pool, 4, 40);
    assert_eq!(pool.kept.len(), 4);
    light_at_once(&mut pool, 1, 2 * SCRATCH_TRIM_JOBS);
    assert_eq!(pool.kept.len(), 1);
    light_at_once(&mut pool, 2, 2 * SCRATCH_TRIM_JOBS);
    assert_eq!(pool.kept.len(), 2);
}

/// One level's streamer releases the pool while another's job is lighting: the job gives its
/// scratch back to the emptied pool as the old count of jobs runs out.
#[test]
fn a_scratch_comes_back_to_a_released_pool() {
    let mut pool = ScratchPool::new();
    let held: Vec<_> = (0..4).map(|_| LightScratch::new()).collect();
    for scratch in held {
        pool.give(scratch);
    }
    pool.unused = 3;
    pool.until_trim = 1;
    let lighting = pool.take().unwrap();
    assert_eq!(pool.release().kept.len(), 3);
    assert!(pool.give(lighting).is_empty());
    assert_eq!(pool.kept.len(), 1);
}

#[test]
fn light_chunk_matches_old_algorithm() {
    let t = tables();
    let layout = ColumnLayout::VANILLA;

    let mut rng = 0x1234_5678_u64;
    let mut next = |max: usize| -> usize {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((rng >> 32) as usize) % max
    };

    let cases = [
        // (sky_light, missing_pattern)
        // 0 = full 3x3
        // 1 = missing corners
        // 2 = missing edges
        // 3 = random missing neighbours
        // 4 = only centre and single neighbour
        (true, 0),
        (false, 0),
        (true, 1),
        (false, 1),
        (true, 2),
        (false, 2),
        (true, 3),
        (false, 3),
        (true, 4),
        (false, 4),
    ];

    for (round, &(sky_light, pattern)) in cases.iter().enumerate() {
        let mut chunks = Vec::new();
        for cz in -1..=1 {
            for cx in -1..=1 {
                let mut c = Chunk::with_layout(cx, cz, layout);
                let base_y = -64 + next(64) as i32;
                for y in layout.min_y()..base_y {
                    for i in 0..256 {
                        c.set(i & 15, y, i >> 4, STONE);
                    }
                }
                let features = 10 + next(20);
                for _ in 0..features {
                    let fx = next(16) as i32;
                    let fz = next(16) as i32;
                    let fy = base_y + next(32) as i32;
                    let block_type = match next(4) {
                        0 => AIR,
                        1 => STONE,
                        2 => TORCH,
                        _ => SLAB,
                    };
                    c.set(fx, fy, fz, block_type);
                }
                let roof_y = base_y + 10 + next(10) as i32;
                for rx in 4..12 {
                    for rz in 4..12 {
                        if next(3) != 0 {
                            c.set(rx, roof_y, rz, SLAB);
                        }
                    }
                }
                c.set(8, roof_y - 1, 8, TORCH);
                c.set(next(16) as i32, roof_y + 2, next(16) as i32, TORCH);
                c.set(0, base_y + 1, 0, TORCH);
                c.set(15, base_y + 1, 15, TORCH);

                chunks.push(c);
            }
        }

        let mut region: [[Option<&Chunk>; 3]; 3] = [[None; 3]; 3];
        for dz in 0..3 {
            for dx in 0..3 {
                let is_centre = dz == 1 && dx == 1;
                let chunk_ref = &chunks[dz * 3 + dx];
                let include = if is_centre {
                    true
                } else {
                    match pattern {
                        0 => true,
                        1 => (dz + dx) % 2 == 1,
                        2 => (dz + dx) % 2 == 0,
                        3 => next(10) < 6,
                        4 => dz == 1 && dx == 2,
                        _ => true,
                    }
                };
                if include {
                    region[dz][dx] = Some(chunk_ref);
                }
            }
        }

        let old = old_light_chunk(&region, &t, sky_light);
        let new = light_chunk(&region, &t, sky_light);

        assert_eq!(
            old.len(),
            new.len(),
            "round {round}: section count mismatch"
        );
        for si in 0..old.len() {
            for i in 0..4096 {
                assert_eq!(
                    new[si].get(i),
                    old[si].get(i),
                    "mismatch at round {round} (sky_light={sky_light}, pattern={pattern}), section {si}, index {i} (lx={}, ly={}, lz={}): new={:#04x}, old={:#04x}",
                    i & 15,
                    i >> 8,
                    (i >> 4) & 15,
                    new[si].get(i),
                    old[si].get(i)
                );
            }
        }
    }
}

const TEST_OFFSETS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

const TOP_SLAB: u32 = 4;
const WATER: u32 = 5;
const TINTED_GLASS: u32 = 6;
const GLOW_LICHEN: u32 = 7;
const LAVA: u32 = 8;
const DIM_EMITTER: u32 = 9;
const DAMP_EMITTER: u32 = 10;
const DYN_LAMP: u32 = 11;
const CAVE_AIR: u32 = 12;

/// Rich test tables covering unshaped/shaped occluders, complementary half-faces,
/// partial dampening, tinted glass, mixed-level emitters (1, 5, 7, 14, 15), dynamic
/// emission, and distinct states with identical packed light properties.
fn rich_tables() -> LightTables {
    const HALF_BOT: u16 = 2;
    const HALF_TOP: u16 = 3;
    let cell = |dampening, emission, dynamic, faces: [u16; 6]| Cell {
        dampening,
        emission,
        dynamic,
        shaped: faces.iter().any(|&f| f != EMPTY),
        faces,
    };
    let n = 4usize;
    let mut occludes = vec![false; n * n];
    for a in 0..n {
        for b in 0..n {
            occludes[a * n + b] = a == FULL as usize
                || b == FULL as usize
                || (a == HALF_BOT as usize && b == HALF_TOP as usize)
                || (a == HALF_TOP as usize && b == HALF_BOT as usize);
        }
    }
    LightTables::from_parts(
        vec![
            cell(0, 0, false, [EMPTY; 6]),
            cell(15, 0, false, [FULL; 6]),
            cell(0, 14, false, [EMPTY; 6]),
            cell(
                0,
                0,
                false,
                [FULL, EMPTY, HALF_BOT, HALF_BOT, HALF_BOT, HALF_BOT],
            ),
            cell(
                0,
                0,
                false,
                [EMPTY, FULL, HALF_TOP, HALF_TOP, HALF_TOP, HALF_TOP],
            ),
            cell(1, 0, false, [EMPTY; 6]),
            cell(15, 0, false, [EMPTY; 6]),
            cell(0, 7, false, [EMPTY; 6]),
            cell(0, 15, false, [EMPTY; 6]),
            cell(0, 1, false, [EMPTY; 6]),
            cell(3, 5, false, [EMPTY; 6]),
            cell(0, 4, true, [EMPTY; 6]),
            cell(0, 0, false, [EMPTY; 6]),
        ],
        occludes,
        n,
    )
}

#[test]
fn packed_tables_match_reference_occlusion_for_all_pairs() {
    let t = rich_tables();
    for a in 0..t.info.len() {
        let pa = t.packed_of(a);
        for b in 0..t.info.len() {
            let pb = t.packed_of(b);
            assert_eq!(
                t.packed_edge_occluded(pa, pb),
                t.edge_occluded(a, b),
                "edge_occluded mismatch for ({a}, {b})"
            );
            for d in 0..6 {
                let fast_blocked = (pa | pb) >= 16 && t.packed_blocked(pa, pb, d);
                assert_eq!(
                    fast_blocked,
                    t.blocked(a, b, d),
                    "blocked mismatch for ({a}, {b}, dir={d})"
                );
            }
        }
    }
}

/// Reference textbook FIFO `VecDeque` incremental relighter using `tables.blocked`
/// and `tables.edge_occluded`, used for bit-exact differential verification.
fn reference_relight(
    world: &mut HashMap<(i32, i32), Arc<Chunk>>,
    tables: &LightTables,
    sky_light: bool,
    positions: &[Pos],
    force: bool,
) {
    if positions.is_empty() {
        return;
    }
    let layout = world.layout();
    let (min_y, max_y) = (layout.min_y(), layout.max_y());
    let mut edited: FxHashMap<Pos, Box<[u8; 4096]>> = FxHashMap::default();

    let state_of = |w: &HashMap<(i32, i32), Arc<Chunk>>, p: Pos| -> Option<u32> {
        let s = layout.section_index(p.1)?;
        Some(w.section(p.0 >> 4, s, p.2 >> 4)?.get(index(p.0, p.1, p.2)))
    };
    let level_of = |w: &HashMap<(i32, i32), Arc<Chunk>>,
                    edited: &FxHashMap<Pos, Box<[u8; 4096]>>,
                    sky: bool,
                    p: Pos|
     -> Option<u8> {
        let s = layout.section_index(p.1)?;
        let key = (p.0 >> 4, s as i32, p.2 >> 4);
        let i = index(p.0, p.1, p.2);
        let packed = if let Some(buf) = edited.get(&key) {
            buf[i]
        } else {
            w.section(key.0, s, key.2)?.light(i)
        };
        Some(if sky { packed >> 4 } else { packed & 15 })
    };
    let set_level_of = |w: &HashMap<(i32, i32), Arc<Chunk>>,
                        edited: &mut FxHashMap<Pos, Box<[u8; 4096]>>,
                        sky: bool,
                        p: Pos,
                        val: u8| {
        let Some(s) = layout.section_index(p.1) else {
            return;
        };
        let key = (p.0 >> 4, s as i32, p.2 >> 4);
        let Some(sec) = w.section(key.0, s, key.2) else {
            return;
        };
        let buf = edited.entry(key).or_insert_with(|| sec.light.to_array());
        let i = index(p.0, p.1, p.2);
        let old = buf[i];
        buf[i] = if sky {
            (old & 0x0F) | (val << 4)
        } else {
            (old & 0xF0) | val
        };
    };
    let emission_of = |w: &HashMap<(i32, i32), Arc<Chunk>>, p: Pos| -> u8 {
        let Some(st) = state_of(w, p) else {
            return 0;
        };
        let cell = &tables.cells[st as usize];
        if !cell.dynamic {
            return cell.emission;
        }
        w.dynamic_emission(p.0, p.1, p.2)
            .unwrap_or(cell.emission)
            .min(15)
    };
    let lowest_sky = |w: &HashMap<(i32, i32), Arc<Chunk>>, x: i32, z: i32| -> i32 {
        let mut y = max_y - 1;
        let Some(mut top) = state_of(w, (x, y, z)) else {
            return min_y;
        };
        while y > min_y {
            let Some(bottom) = state_of(w, (x, y - 1, z)) else {
                break;
            };
            if tables.edge_occluded(top as usize, bottom as usize) {
                return y;
            }
            top = bottom;
            y -= 1;
        }
        min_y
    };
    let run_layer = |w: &HashMap<(i32, i32), Arc<Chunk>>,
                     edited: &mut FxHashMap<Pos, Box<[u8; 4096]>>,
                     sky: bool,
                     seeds: &[Pos]| {
        let mut dec = VecDeque::new();
        let mut cleared = Vec::new();
        let mut inc = VecDeque::new();
        let mut sources: FxHashMap<(i32, i32), i32> = FxHashMap::default();
        for &p in seeds {
            let Some(old) = level_of(w, edited, sky, p) else {
                continue;
            };
            if !sky && !force && old > 0 {
                let em = emission_of(w, p);
                if em >= old {
                    if em > old {
                        set_level_of(w, edited, false, p, em);
                    }
                    dec.push_back((p, 0));
                    inc.push_back(p);
                    continue;
                }
            }
            if old > 0 {
                set_level_of(w, edited, sky, p, 0);
            }
            cleared.push(p);
            dec.push_back((p, if force { 15 } else { old }));
        }
        while let Some((p, from)) = dec.pop_front() {
            for (ox, oy, oz) in TEST_OFFSETS {
                let q = (p.0 + ox, p.1 + oy, p.2 + oz);
                let Some(l) = level_of(w, edited, sky, q) else {
                    continue;
                };
                if l == 0 {
                    continue;
                }
                if l < from || (sky && oy == -1 && l == 15 && from == 15) {
                    set_level_of(w, edited, sky, q, 0);
                    cleared.push(q);
                    dec.push_back((q, l));
                } else {
                    inc.push_back(q);
                }
            }
        }
        for &p in &cleared {
            let seed = if sky {
                let lowest = *sources
                    .entry((p.0, p.2))
                    .or_insert_with(|| lowest_sky(w, p.0, p.2));
                if p.1 >= lowest { 15 } else { 0 }
            } else {
                emission_of(w, p)
            };
            if seed > level_of(w, edited, sky, p).unwrap_or(15) {
                set_level_of(w, edited, sky, p, seed);
                inc.push_back(p);
            }
        }
        while let Some(p) = inc.pop_front() {
            let Some(from) = state_of(w, p) else {
                continue;
            };
            let Some(l) = level_of(w, edited, sky, p) else {
                continue;
            };
            if l <= 1 {
                continue;
            }
            for (d, (ox, oy, oz)) in TEST_OFFSETS.iter().enumerate() {
                let q = (p.0 + ox, p.1 + oy, p.2 + oz);
                let Some(to) = state_of(w, q) else {
                    continue;
                };
                let Some(ql) = level_of(w, edited, sky, q) else {
                    continue;
                };
                let next = l.saturating_sub(tables.cells[to as usize].dampening.max(1));
                if next > ql && !tables.blocked(from as usize, to as usize, d) {
                    set_level_of(w, edited, sky, q, next);
                    inc.push_back(q);
                }
            }
        }
    };

    run_layer(world, &mut edited, false, positions);
    if sky_light {
        let mut seeds = positions.to_vec();
        let mut seen: FxHashMap<(i32, i32), i32> = FxHashMap::default();
        for &(x, _, z) in positions {
            if seen.contains_key(&(x, z)) {
                continue;
            }
            let src = lowest_sky(world, x, z);
            seen.insert((x, z), src);
            for y in src..max_y {
                if level_of(world, &edited, true, (x, y, z)).is_some_and(|l| l != 15) {
                    seeds.push((x, y, z));
                }
            }
            let mut y = src - 1;
            while y >= min_y && level_of(world, &edited, true, (x, y, z)) == Some(15) {
                seeds.push((x, y, z));
                y -= 1;
            }
        }
        run_layer(world, &mut edited, true, &seeds);
    }
    for ((cx, s, cz), buf) in edited {
        let s = s as usize;
        let unchanged = world
            .section(cx, s, cz)
            .is_some_and(|sec| (0..4096).all(|i| sec.light(i) == buf[i]));
        if !unchanged {
            world.set_section_light(cx, s, cz, Light::packed(buf));
        }
    }
}

/// Differential test of `light_chunk` vs `old_light_chunk` across rich block types:
/// empty 3x3 (`max_lowest == 0`), asymmetric chunk tops (`chunk_top` bulk sky fill),
/// top-of-section upward-occluding slabs/stone/water/tinted glass, top-of-world blocks,
/// flat water surfaces (downward sky propagation), mixed-level emitters (1..=15), and
/// missing neighbour patterns.
#[test]
fn light_chunk_rich_differential_matches_reference() {
    let t = rich_tables();
    let layout = ColumnLayout::new(-64, 64).unwrap();
    let static_states = [
        AIR,
        STONE,
        TORCH,
        SLAB,
        TOP_SLAB,
        WATER,
        TINTED_GLASS,
        GLOW_LICHEN,
        LAVA,
        DIM_EMITTER,
        DAMP_EMITTER,
        CAVE_AIR,
    ];
    let mut rng = 0xCAFE_BABE_1234_5678_u64;
    let mut next = |max: usize| -> usize {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((rng >> 32) as usize) % max
    };

    for round in 0..24usize {
        // The flat-water fixture is round % 6 == 1 (always odd), so alternate its sky
        // mode across cycles or its downward sky seed is never exercised.
        let sky_light = if round % 6 == 1 {
            (round / 6).is_multiple_of(2)
        } else {
            round.is_multiple_of(2)
        };
        let mut chunks = Vec::with_capacity(9);
        for cz in -1..=1 {
            for cx in -1..=1 {
                let mut c = Chunk::with_layout(cx, cz, layout);
                match round % 6 {
                    0 => {
                        // Completely empty 3x3 (`max_lowest == 0`).
                    }
                    1 => {
                        // Flat water sheet over air cavity (exercises `own == deepest && own > 0 && damp < 15`).
                        for i in 0..256 {
                            c.set(i & 15, -32, i >> 4, WATER);
                        }
                        if (cx, cz) == (0, 0) {
                            c.set(8, -40, 8, DIM_EMITTER);
                            c.set(9, -40, 8, GLOW_LICHEN);
                            c.set(10, -40, 8, LAVA);
                            c.set(11, -40, 8, DAMP_EMITTER);
                        }
                    }
                    2 => {
                        // Asymmetric heights: one tall chunk up to world top (`max_y - 1`),
                        // others low or empty with top-of-section slabs at `ly == 15`.
                        if (cx, cz) == (1, 1) {
                            for i in 0..256 {
                                let st = if (i & 3) == 0 { TOP_SLAB } else { STONE };
                                c.set(i & 15, layout.max_y() - 1, i >> 4, st);
                                c.set(i & 15, layout.max_y() - 2, i >> 4, WATER);
                            }
                        } else if (cx, cz) == (0, 0) {
                            // `y = -49` is `ly == 15` of section 0 (boundary at `chunk_top * 16`).
                            for x in 0..16 {
                                for z in 0..16 {
                                    let st = match (x + z) % 5 {
                                        0 => TOP_SLAB,
                                        1 => SLAB,
                                        2 => TINTED_GLASS,
                                        3 => WATER,
                                        _ => AIR,
                                    };
                                    c.set(x, -49, z, st);
                                }
                            }
                            c.set(7, -50, 7, TORCH);
                            c.set(8, -50, 7, GLOW_LICHEN);
                        }
                    }
                    _ => {
                        // General randomized terrain, complementary slabs, and mixed emitters.
                        let fill_y = layout.min_y() + (next(3) * 16) as i32;
                        for y in layout.min_y()..fill_y {
                            let st = if next(4) == 0 { CAVE_AIR } else { STONE };
                            for i in 0..256 {
                                c.set(i & 15, y, i >> 4, st);
                            }
                        }
                        for _ in 0..60 {
                            let x = next(16) as i32;
                            let z = next(16) as i32;
                            let y = layout.min_y() + next(layout.height() as usize) as i32;
                            let st = static_states[next(static_states.len())];
                            c.set(x, y, z, st);
                        }
                    }
                }
                chunks.push(c);
            }
        }
        let mut region: [[Option<&Chunk>; 3]; 3] = [[None; 3]; 3];
        for (dz, row) in region.iter_mut().enumerate() {
            for (dx, slot) in row.iter_mut().enumerate() {
                let include = (dz == 1 && dx == 1)
                    || match round % 4 {
                        0 => true,
                        1 => !(dz + dx).is_multiple_of(2),
                        2 => next(10) < 7,
                        _ => dz == 1 || dx == 1,
                    };
                if include {
                    *slot = Some(&chunks[dz * 3 + dx]);
                }
            }
        }
        let old = old_light_chunk(&region, &t, sky_light);
        let new = light_chunk(&region, &t, sky_light);
        assert_eq!(
            old.len(),
            new.len(),
            "round {round}: section count mismatch"
        );
        for (si, (g, w)) in new.iter().zip(&old).enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    g.get(i),
                    w.get(i),
                    "round {round} (sky={sky_light}) section {si} cell {i}: got {:#04x}, want {:#04x}",
                    g.get(i),
                    w.get(i)
                );
            }
        }
    }
}

/// Differential test of `relight` vs textbook FIFO `reference_relight`, exact cell-diff
/// `LightChanges`, and full `light_chunk` across both compact and full-height Overworld
/// columns, sky/block layers, `force=true/false`, complementary slabs, water, tinted
/// glass, mixed emitters, dynamic lights, chunk/section borders, and no-op edits.
#[test]
fn relight_differential_matches_reference_bfs_and_exact_changes() {
    let t = rich_tables();
    let all_states = [
        AIR,
        STONE,
        TORCH,
        SLAB,
        TOP_SLAB,
        WATER,
        TINTED_GLASS,
        GLOW_LICHEN,
        LAVA,
        DIM_EMITTER,
        DAMP_EMITTER,
        DYN_LAMP,
        CAVE_AIR,
    ];
    let mut rng = 0x517C_C1B7_2722_0A95_u64;
    let mut next = |max: usize| -> usize {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((rng >> 32) as usize) % max
    };

    for (layout, sky_light, rounds) in [
        (ColumnLayout::new(-32, 64).unwrap(), true, 40usize),
        (ColumnLayout::new(-32, 64).unwrap(), false, 25usize),
        (ColumnLayout::VANILLA, true, 16usize),
    ] {
        let mut w_new = lit_world(layout, &t, |c| {
            // Seed complementary slabs over open sky, water, mixed emitters, and a dynamic lamp.
            for x in 4..12 {
                for z in 4..12 {
                    c.set(x, 8, z, if (x + z) & 1 == 0 { SLAB } else { TOP_SLAB });
                }
            }
            c.set(8, 4, 8, WATER);
            c.set(9, 4, 8, GLOW_LICHEN);
            c.set(10, 4, 8, DYN_LAMP);
            if let Some(cell) = c.dynamic_cell(10, 4, 8) {
                c.dynamic_emission.insert(cell, 11);
            }
        });
        // Re-light initial world with the exact `sky_light` mode for this pass.
        w_new = w_new
            .keys()
            .map(|&(cx, cz)| {
                let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                    std::array::from_fn(|dx| {
                        w_new
                            .get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                            .map(|c| &**c)
                    })
                });
                let mut c = (*w_new[&(cx, cz)]).clone();
                apply_lighting(&mut c, light_chunk(&region, &t, sky_light));
                c.lit = true;
                ((cx, cz), Arc::new(c))
            })
            .collect();
        let mut w_ref = w_new.clone();

        let xz_coords = [-16, -15, -1, 0, 1, 7, 14, 15, 16, 17, 31];
        let y_coords = [
            layout.min_y(),
            layout.min_y() + 1,
            -1,
            0,
            1,
            4,
            8,
            15,
            16,
            layout.max_y() - 2,
            layout.max_y() - 1,
        ];

        for round in 0..rounds {
            let force = round.is_multiple_of(5);
            let count = if round.is_multiple_of(3) {
                1
            } else {
                1 + next(6)
            };
            let mut positions = Vec::with_capacity(count + 1);
            for _ in 0..count {
                let x = xz_coords[next(xz_coords.len())];
                let z = xz_coords[next(xz_coords.len())];
                let y = y_coords[next(y_coords.len())];
                // Every 4th round also exercise no-op edits where light does not change.
                if round % 4 != 3 {
                    let st = all_states[next(all_states.len())];
                    let dyn_ans = if st == DYN_LAMP {
                        [None, Some(0), Some(1), Some(9), Some(13), Some(15)][next(6)]
                    } else {
                        None
                    };
                    for world in [&mut w_new, &mut w_ref] {
                        let c = Arc::make_mut(world.get_mut(&(x >> 4, z >> 4)).unwrap());
                        c.set(x & 15, y, z & 15, st);
                        if let Some(cell) = c.dynamic_cell(x & 15, y, z & 15) {
                            if let Some(v) = dyn_ans {
                                c.dynamic_emission.insert(cell, v);
                            } else {
                                c.dynamic_emission.remove(&cell);
                            }
                        }
                    }
                }
                positions.push((x, y, z));
            }
            if round.is_multiple_of(6)
                && let Some(&dup) = positions.first()
            {
                positions.push(dup);
            }

            let before = w_new.clone();
            let mut changed = LightChanges::default();
            relight(&mut w_new, &t, sky_light, &positions, force, &mut changed);
            reference_relight(&mut w_ref, &t, sky_light, &positions, force);

            // 1. Bit-exact match against textbook FIFO reference across all 9 chunks.
            for (&key, new_chunk) in &w_new {
                let ref_chunk = &w_ref[&key];
                for (si, (ns, rs)) in new_chunk
                    .sections
                    .iter()
                    .zip(&ref_chunk.sections)
                    .enumerate()
                {
                    for i in 0..4096 {
                        assert_eq!(
                            ns.light(i),
                            rs.light(i),
                            "sky={sky_light} round={round} force={force} chunk={key:?} sec={si} cell={i}: new={:#04x}, ref={:#04x}",
                            ns.light(i),
                            rs.light(i)
                        );
                    }
                }
            }

            // 2. Exact match between `changed` and actual stored light diff.
            let mut expected_changed = LightChanges::default();
            expected_changed.keyed(layout);
            for (&(cx, cz), new_chunk) in &w_new {
                let old_chunk = &before[&(cx, cz)];
                for (si, (old_s, new_s)) in old_chunk
                    .sections
                    .iter()
                    .zip(&new_chunk.sections)
                    .enumerate()
                {
                    for i in 0..4096 {
                        if old_s.light(i) != new_s.light(i) {
                            let lx = (i & 15) as i32;
                            let ly = (i >> 8) as i32;
                            let lz = ((i >> 4) & 15) as i32;
                            expected_changed.push((
                                cx * 16 + lx,
                                layout.section_y(si) + ly,
                                cz * 16 + lz,
                            ));
                        }
                    }
                }
            }
            assert_eq!(
                changed, expected_changed,
                "LightChanges mismatch at sky={sky_light} round={round}"
            );
        }

        // 3. Centre chunk matches a fresh full `light_chunk` after all incremental edits.
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w_new.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
        });
        let full = light_chunk(&region, &t, sky_light);
        for (si, s) in full.iter().enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    w_new[&(0, 0)].sections[si].light(i),
                    s.get(i),
                    "full light mismatch sky={sky_light} sec={si} cell={i}"
                );
            }
        }
    }
}

#[test]
fn net_zero_relight_still_reports_its_column_beside_unlit() {
    let mut w = world(|c| {
        c.set(8, 0, 8, TORCH);
    });
    // Relighting a lit air cell with no block change: it goes dark and comes back to
    // the same level, so no stored light changes.
    assert!(block(&w, 15, 0, 8) > 0);
    let mut changed = LightChanges::default();
    relight(&mut w, &tables(), false, &[(15, 0, 8)], false, &mut changed);
    assert!(changed.is_empty());
    assert!(beside_unlit(&changed, |x, z| (x, z) == (1, 0)).contains(&(0, 0)));
}

#[test]
fn light_from_layers_avoids_cow_clones_on_matching_sections() {
    let mut chunk = Chunk::empty(0, 0);
    let initial_ptrs: Vec<_> = chunk.sections.iter().map(Arc::as_ptr).collect();

    let varying_sky: Vec<u8> = (0..2048)
        .map(|k| ((((k * 7 + 3) & 15) << 4) | ((k * 5 + 1) & 15)) as u8)
        .collect();
    let varying_block: Vec<u8> = (0..2048)
        .map(|k| ((((k * 3 + 2) & 15) << 4) | ((k * 11) & 15)) as u8)
        .collect();
    let mut layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
    // Sections 10..SECTIONS have (None, None) with uniform above=15 -> already Uniform(0xF0).
    // Section 9 has an explicit uniform sky=15 layer -> already Uniform(0xF0).
    layers[9].0 = Some(vec![0xFF; 2048]);
    // Section 8 has varying sky-only light -> Light::Sky(_, 0).
    layers[8].0 = Some(varying_sky);
    // Section 4 has both sky and block light -> Light::Full.
    layers[4] = (Some(vec![0x73; 2048]), Some(varying_block));
    // Section 2 has uniform sky=0 and varying block light -> Light::Block.
    layers[2] = (
        Some(vec![0x00; 2048]),
        Some((0..2048).map(|k| (k & 0xFF) as u8).collect()),
    );

    light_from_layers(&mut chunk, &layers, [15; 256], true);

    // Upper uniform air sections (9..SECTIONS) must not have been COW-cloned.
    for (si, (sec, &initial)) in chunk.sections.iter().zip(&initial_ptrs).enumerate().skip(9) {
        assert_eq!(
            Arc::as_ptr(sec),
            initial,
            "section {si} was needlessly cloned on matching Uniform(0xF0)"
        );
    }

    // Re-applying the exact same layers must perform zero COW clones across ALL 24 sections.
    // (the sections held shared, so a write through `Arc::make_mut` would copy them
    // instead of updating them in place)
    let held: Vec<Arc<Section>> = chunk.sections.clone();
    let after_first: Vec<_> = held.iter().map(Arc::as_ptr).collect();
    light_from_layers(&mut chunk, &layers, [15; 256], true);
    let after_second: Vec<_> = chunk.sections.iter().map(Arc::as_ptr).collect();
    assert_eq!(
        after_first, after_second,
        "re-applying identical layers must clone zero sections"
    );
    drop(held);

    // A section with matching light but non-minimal uniform blocks must still be compacted.
    chunk.set(0, MIN_Y + 12 * 16, 0, STONE);
    chunk.set(0, MIN_Y + 12 * 16, 0, AIR);
    assert_ne!(chunk.sections[12].blocks.bits(), 0);
    assert!(matches!(chunk.sections[12].light, Light::Uniform(0xF0)));
    light_from_layers(&mut chunk, &layers, [15; 256], true);
    assert_eq!(
        chunk.sections[12].blocks.bits(),
        0,
        "matching-light section with non-minimal uniform blocks must still compact"
    );

    // The uniform-light guard itself, not just `share_uniform` restoring the interned
    // pointer afterwards: a shared section with matching uniform light but varying
    // (non-internable) blocks keeps its pointer, so dropping the guard would clone it.
    let mut varying = Chunk::empty(0, 0);
    for x in 0..16 {
        varying.set(x, MIN_Y + 12 * 16, 0, if x % 2 == 0 { STONE } else { AIR });
    }
    assert!(matches!(varying.sections[12].light, Light::Uniform(0xF0)));
    let held_varying = Arc::clone(&varying.sections[12]);
    let varying_ptr = Arc::as_ptr(&held_varying);
    let empty_layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
    light_from_layers(&mut varying, &empty_layers, [15; 256], true);
    assert_eq!(
        Arc::as_ptr(&varying.sections[12]),
        varying_ptr,
        "matching uniform light on a non-internable section must not be COW-cloned"
    );
    drop(held_varying);

    // No-sky dimension with already-dark Uniform(0) sections performs zero COW clones.
    let mut dark = Chunk::empty(0, 0);
    let empty_layers: Vec<(Option<Vec<u8>>, Option<Vec<u8>>)> = vec![(None, None); SECTIONS];
    light_from_layers(&mut dark, &empty_layers, [0; 256], false);
    let dark_ptrs: Vec<_> = dark.sections.iter().map(Arc::as_ptr).collect();
    light_from_layers(&mut dark, &empty_layers, [0; 256], false);
    assert_eq!(
        dark_ptrs,
        dark.sections.iter().map(Arc::as_ptr).collect::<Vec<_>>()
    );
}

#[test]
fn release_scratch_frees_light_and_relight_scratch() {
    let mut w = world(|c| {
        c.set(8, 0, 8, TORCH);
    });
    Arc::make_mut(w.get_mut(&(0, 0)).unwrap()).set(8, 0, 8, AIR);
    let mut changed = LightChanges::default();
    relight(&mut w, &tables(), true, &[(8, 0, 8)], false, &mut changed);

    // `relight` must never retain `Arc<Section>` slots in thread-local scratch.
    RELIGHT_SCRATCH.with_borrow_mut(|scratch| {
        assert!(scratch.region.slots.is_empty());
        assert!(scratch.region.index.is_empty());
        scratch.queues.decrease.resize(32_000, ((0, 0, 0), 0));
        scratch.queues.cleared.resize(32_000, (0, 0, 0));
        scratch.queues.increase[0].resize(32_000, IncreaseEntry::new((0, 0, 0), ALL_DIRS_U8));
        scratch.queues.increase[13].resize(32_000, IncreaseEntry::new((0, 0, 0), ALL_DIRS_U8));
        scratch.sky_seeds.resize(32_000, (0, 0, 0));
        scratch.clear();
        assert!(scratch.queues.decrease.capacity() < 32_000);
        assert!(scratch.queues.cleared.capacity() < 32_000);
        assert!(scratch.queues.increase[0].capacity() < 32_000);
        assert!(scratch.queues.increase[13].capacity() < 32_000);
        assert!(scratch.sky_seeds.capacity() < 32_000);
    });

    release_scratch();
    assert!(scratch_pool().kept.len() <= kept_scratch());
    RELIGHT_SCRATCH.with_borrow(|scratch| {
        assert_eq!(scratch.region.slots.capacity(), 0);
        assert_eq!(scratch.region.index.capacity(), 0);
        assert_eq!(scratch.queues.decrease.capacity(), 0);
        assert_eq!(scratch.queues.cleared.capacity(), 0);
        assert!(scratch.queues.increase.iter().all(|b| b.capacity() == 0));
        assert_eq!(scratch.queues.sources.capacity(), 0);
        assert_eq!(scratch.sky_seeds.capacity(), 0);
    });
}

#[test]
fn light_chunk_with_scratch_matches_light_chunk_across_reuses() {
    let t = rich_tables();
    let mut scratch = LightScratch::new();
    for (layout, sky_light) in [
        (ColumnLayout::new(-32, 64).unwrap(), true),
        (ColumnLayout::VANILLA, true),
        (ColumnLayout::new(-32, 64).unwrap(), false),
    ] {
        let mut chunks = Vec::new();
        for cz in -1..=1 {
            for cx in -1..=1 {
                let mut c = Chunk::with_layout(cx, cz, layout);
                for i in 0..256 {
                    c.set(i & 15, 0, i >> 4, STONE);
                }
                // Overhang creating `deepest > own` with both `down_bit` (water at y=1)
                // and horizontal sky-seed bits, plus top-of-section (y=15) slabs.
                for x in 6..11 {
                    for z in 6..11 {
                        c.set(x, 10, z, STONE);
                    }
                }
                c.set(5, 1, 8, WATER);
                c.set(5, 2, 8, WATER);
                c.set(4, 1, 4, TORCH);
                c.set(5, 1, 4, SLAB);
                c.set(6, 1, 4, TOP_SLAB);
                c.set(7, 2, 7, WATER);
                c.set(3, 15, 3, SLAB);
                c.set(4, 15, 3, TOP_SLAB);
                c.set(5, 15, 3, WATER);
                chunks.push(c);
            }
        }
        let region: [[Option<&Chunk>; 3]; 3] =
            std::array::from_fn(|dz| std::array::from_fn(|dx| Some(&chunks[dz * 3 + dx])));
        let direct = light_chunk_with_scratch(
            &region,
            &t,
            sky_light,
            &mut scratch,
            horizon_simd::Isa::detect(),
        );
        let want = old_light_chunk(&region, &t, sky_light);
        assert_eq!(direct.len(), want.len());
        for (si, (g, w)) in direct.iter().zip(&want).enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    g.get(i),
                    w.get(i),
                    "sky={sky_light} sec={si} cell={i}: got {:#04x}, want {:#04x}",
                    g.get(i),
                    w.get(i)
                );
            }
        }
    }
}

/// Four chunks lit at once get the light each gets on its own, with sources, water, slabs,
/// roofs, missing chunks and columns of other heights around them.
#[test]
fn four_chunks_at_once_get_the_light_of_each_alone() {
    let t = rich_tables();
    let mut scratch = LightScratch::new();
    let isa = horizon_simd::Isa::detect();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 20) % n
    };
    for round in 0..12 {
        let layout = ColumnLayout::new(-32, 96).unwrap();
        let chunks: Vec<Option<Chunk>> = (0..16)
            .map(|i| {
                let mut c = Chunk::with_layout(i % 4, i / 4, layout);
                let top = [0, 20, 45][random(3) as usize];
                for cell in 0..256 {
                    c.set(cell & 15, 0, cell >> 4, STONE);
                    // A roof with holes, for light that comes in from the side.
                    if random(8) != 0 {
                        c.set(cell & 15, top, cell >> 4, STONE);
                    }
                }
                for _ in 0..200 {
                    let block = [STONE, TORCH, SLAB, TOP_SLAB, WATER][random(5) as usize];
                    let (x, z) = (random(16) as i32, random(16) as i32);
                    c.set(x, random(top as u64 + 3) as i32, z, block);
                }
                (round % 3 != 2 || random(6) != 0 || [5, 6, 9, 10].contains(&i)).then_some(c)
            })
            .collect();
        let region: [[Option<&Chunk>; 4]; 4] =
            std::array::from_fn(|z| std::array::from_fn(|x| chunks[z * 4 + x].as_ref()));
        let sky = round % 4 != 3;
        let four: [_; 4] = light_chunks_with_scratch(&region, &t, sky, &mut scratch, isa);
        for (i, got) in four.iter().enumerate() {
            let alone: [[_; 3]; 3] =
                std::array::from_fn(|z| std::array::from_fn(|x| region[z + i / 2][x + i % 2]));
            let want = light_chunk_with_scratch(&alone, &t, sky, &mut scratch, isa);
            assert_eq!(got.len(), want.len());
            for (section, (got, want)) in got.iter().zip(&want).enumerate() {
                assert!(
                    light_exact_eq(got, want),
                    "round {round} chunk {i} section {section}"
                );
            }
        }
    }
}

#[test]
fn relight_shaped_skip_and_multi_cleared_boundary_matches_reference() {
    let t = rich_tables();
    let layout = ColumnLayout::new(-32, 64).unwrap();
    for force in [false, true] {
        let mut w_new = lit_world(layout, &t, |c| {
            // Surviving bright corner cell at (8, 5, 8) (torch) bordered on two axes
            // by two cells (9, 5, 8) and (8, 5, 9) whose removal clears both neighbours
            // simultaneously, plus adjacent shaped slabs in a separate section (y=16).
            c.set(8, 5, 8, TORCH);
            c.set(9, 5, 8, TORCH);
            c.set(8, 5, 9, TORCH);
            c.set(8, 16, 8, SLAB);
            c.set(9, 16, 8, TOP_SLAB);
            c.set(10, 16, 8, TORCH);
        });
        let mut w_ref = w_new.clone();

        // Remove the two torches bordering the surviving lit cell (8, 5, 8) and edit
        // beside the shaped slabs in the upper section.
        let edits = [
            (9, 5, 8, AIR),
            (8, 5, 9, AIR),
            (10, 16, 8, AIR),
            (9, 16, 8, SLAB),
        ];
        let positions: Vec<Pos> = edits.iter().map(|&(x, y, z, _)| (x, y, z)).collect();
        for world in [&mut w_new, &mut w_ref] {
            let c = Arc::make_mut(world.get_mut(&(0, 0)).unwrap());
            for &(x, y, z, st) in &edits {
                c.set(x & 15, y, z & 15, st);
            }
        }

        let mut changed = LightChanges::default();
        relight(&mut w_new, &t, true, &positions, force, &mut changed);
        reference_relight(&mut w_ref, &t, true, &positions, force);

        for (&key, new_chunk) in &w_new {
            let ref_chunk = &w_ref[&key];
            for (si, (ns, rs)) in new_chunk
                .sections
                .iter()
                .zip(&ref_chunk.sections)
                .enumerate()
            {
                for i in 0..4096 {
                    assert_eq!(
                        ns.light(i),
                        rs.light(i),
                        "force={force} chunk={key:?} sec={si} cell={i}: new={:#04x}, ref={:#04x}",
                        ns.light(i),
                        rs.light(i)
                    );
                }
            }
        }

        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| w_new.get(&(dx as i32 - 1, dz as i32 - 1)).map(|c| &**c))
        });
        let full = light_chunk(&region, &t, true);
        for (si, s) in full.iter().enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    w_new[&(0, 0)].sections[si].light(i),
                    s.get(i),
                    "full light mismatch force={force} sec={si} cell={i}"
                );
            }
        }
    }
}

/// The prepared client resources, when this checkout has them.
fn resources() -> Option<std::path::PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    root.join("occlusion.nbt").is_file().then_some(root)
}

/// One `occlusion.nbt` decode feeds both the light tables and the face
/// visibility: each answers exactly what its own decode answered before.
#[test]
fn a_shared_occlusion_table_builds_the_same_light_and_visibility() {
    let Some(root) = resources() else {
        return;
    };
    let registry = horizon_world::level::data::load_registry(&root).unwrap();
    let facts = crate::blocks::BlockFacts::load(&root, &registry).unwrap();
    let occlusion = crate::models::load_occlusion(&root, &registry).unwrap();

    let plain_visibility = crate::models::load_visibility(&root, &registry).unwrap();
    let shared_visibility =
        crate::models::load_visibility_with_occlusion(&root, &occlusion).unwrap();
    for id in 0..registry.len() {
        let state = BlockStateId(id as u32);
        for direction in Direction::ALL {
            let face = |visibility: &horizon_world::block_render::FaceVisibility| {
                visibility
                    .occlusion_face(state, direction)
                    .map(|(id, _)| id)
            };
            assert_eq!(
                face(&plain_visibility),
                face(&shared_visibility),
                "{state:?} {direction:?}"
            );
        }
    }

    let plain = LightTables::load(&root, &registry, &facts).unwrap();
    let shared = LightTables::load_with_occlusion(&occlusion, &facts).unwrap();
    let cells = |tables: &LightTables| {
        tables
            .cells
            .iter()
            .map(|c| (c.dampening, c.emission, c.dynamic, c.shaped, c.faces))
            .collect::<Vec<_>>()
    };
    assert_eq!(cells(&plain), cells(&shared));
    assert_eq!(plain.occludes, shared.occludes);
    assert_eq!((plain.faces, plain.types), (shared.faces, shared.types));
    assert_eq!(plain.info, shared.info);
    assert_eq!(plain.block_masks, shared.block_masks);
}

#[test]
fn light_chunk_all_isas_bit_exact_edge_cases() {
    let layout = ColumnLayout::VANILLA;
    let min_y = layout.min_y();
    let max_y = min_y + (layout.sections() as i32) * 16 - 1;

    // Custom tables with:
    // 0 = air (0,0 unshaped)
    // 1 = stone (15,0 full)
    // 2 = glass/flower (0,0 unshaped — tests non-uniform all-sky-transparent fast skip)
    // 3 = water/leaves (2,0 unshaped)
    // 4 = bottom slab (0,0 shaped: Down=FULL, Up=EMPTY)
    // 5 = top slab (0,0 shaped: Down=EMPTY, Up=FULL)
    // 6 = stair / snow layer (0,0 shaped: Down=half, Up=half -> pairs occlude)
    // 7 = torch (0,14 unshaped)
    // 8 = dynamic emitter (0,0 dynamic=true)
    let cell = |dampening, emission, dynamic, faces: [u16; 6]| Cell {
        dampening,
        emission,
        dynamic,
        shaped: faces.iter().any(|f| *f != EMPTY),
        faces,
    };
    // Face shapes: 0=empty, 1=full, 2=half-a, 3=half-b (2+3 occludes, 2+2 does not).
    let mut occludes = vec![false; 16];
    for a in 0..4usize {
        for b in 0..4usize {
            occludes[a * 4 + b] = a == 1 || b == 1 || (a == 2 && b == 3) || (a == 3 && b == 2);
        }
    }
    let mut table_cells = vec![
        cell(0, 0, false, [EMPTY; 6]),
        cell(15, 0, false, [FULL; 6]),
        cell(0, 0, false, [EMPTY; 6]),
        cell(2, 0, false, [EMPTY; 6]),
        cell(0, 0, false, [FULL, EMPTY, 2, 2, 2, 2]),
        cell(0, 0, false, [EMPTY, FULL, 3, 3, 3, 3]),
        cell(0, 0, false, [2, 3, 2, 3, 2, 3]),
        cell(0, 14, false, [EMPTY; 6]),
        cell(0, 0, true, [EMPTY; 6]),
    ];
    // Add 300 filler states (dampening 0..3, some emitting, some shaped) to force a global
    // palette (`palette() == None`, >256 distinct states) in one test section.
    for extra in 0..300u32 {
        let damp = (extra % 4) as u8;
        let em = if extra % 64 == 0 { 11 } else { 0 };
        let faces = if extra % 37 == 0 {
            [FULL, EMPTY, 2, 2, 2, 2]
        } else {
            [EMPTY; 6]
        };
        table_cells.push(cell(damp, em, false, faces));
    }
    let tables = LightTables::from_parts(table_cells, occludes, 4);

    let check_all_isas = |label: &str, region: &[[Option<&Chunk>; 3]; 3]| {
        for sky_light in [true, false] {
            let expected = old_light_chunk(region, &tables, sky_light);
            for isa in horizon_simd::Isa::supported_list() {
                let mut scratch = LightScratch::new();
                let got = light_chunk_with_scratch(region, &tables, sky_light, &mut scratch, isa);
                assert_eq!(got.len(), expected.len(), "{label} sky={sky_light} {isa:?}");
                for (si, (g, e)) in got.iter().zip(&expected).enumerate() {
                    for i in 0..4096 {
                        assert_eq!(
                            g.get(i),
                            e.get(i),
                            "{label} sky={sky_light} {isa:?} sec={si} cell={i}"
                        );
                    }
                }
            }
        }
    };

    // Case 1: Completely empty chunks (`start_y == 0`), both all_present and missing neighbours.
    let empty = Chunk::with_layout(0, 0, layout);
    let all_empty = [[Some(&empty); 3]; 3];
    check_all_isas("all_empty_present", &all_empty);
    let sparse_empty = [
        [None, Some(&empty), None],
        [Some(&empty), Some(&empty), None],
        [None, None, Some(&empty)],
    ];
    check_all_isas("sparse_empty_missing", &sparse_empty);

    // Case 2: Rich terrain with missing chunks, top/bottom-of-section slabs, stairs, ceiling
    // shaped blocks at `max_y`, all-transparent non-uniform sections, global palette, and
    // DYNAMIC emitters.
    let mut chunks: Vec<Chunk> = Vec::with_capacity(9);
    for cz in -1..=1 {
        for cx in -1..=1 {
            let mut c = Chunk::with_layout(cx, cz, layout);
            // Section 0: stone floor with open shafts + dynamic cells
            for lz in 0..16 {
                for lx in 0..16 {
                    if (lx + lz) % 5 != 0 {
                        c.set(lx, min_y + 2, lz, 1);
                    }
                }
            }
            // Section 2 (min_y + 32..48): non-uniform all-sky-transparent (air + state 2)
            for lx in 0..16 {
                c.set(lx, min_y + 36, lx, 2);
            }
            // Section 3 (min_y + 48..64): bottom slab at ly=0 (min_y + 48) directly above
            // transparent section 2, plus top slab at ly=15 (min_y + 63) top-of-section!
            for lx in 0..8 {
                c.set(lx, min_y + 48, 4, 4); // bottom slab blocks entry into transparent sec 2
                c.set(lx + 8, min_y + 63, 4, 5); // top slab blocks entry into sec 3 from above
            }
            // Paired stairs (state 6) at y=min_y+55 / min_y+54
            for lx in 0..16 {
                c.set(lx, min_y + 55, 8, 6);
                if lx % 2 == 0 {
                    c.set(lx, min_y + 54, 8, 6);
                }
            }
            // Unshaped dampening section 1 (min_y + 16..32) + torch
            for lx in 0..12 {
                c.set(lx, min_y + 20, 6, 3);
            }
            c.set(7, min_y + 22, 7, 7);

            // Centre chunk also exercises:
            // - Section 4 (min_y + 64..80): global palette (>256 distinct states)
            // - World ceiling `max_y`: shaped bottom slab (`chunk_top == sections`, `start_y == h - 1`)
            if cx == 0 && cz == 0 {
                for i in 0..270usize {
                    let lx = (i & 15) as i32;
                    let lz = ((i >> 4) & 15) as i32;
                    let ly = (i >> 8) as i32;
                    c.set(lx, min_y + 64 + ly, lz, 9 + i as u32);
                }
                assert!(
                    c.sections[4].blocks.palette().is_none(),
                    "section 4 must use global palette"
                );
                c.set(3, max_y, 3, 4);
                c.set(4, max_y - 1, 3, 5);
                c.set(5, max_y, 3, 1);
            }
            chunks.push(c);
        }
    }
    let full_region = [
        [Some(&chunks[0]), Some(&chunks[1]), Some(&chunks[2])],
        [Some(&chunks[3]), Some(&chunks[4]), Some(&chunks[5])],
        [Some(&chunks[6]), Some(&chunks[7]), Some(&chunks[8])],
    ];
    check_all_isas("rich_all_present_ceiling_global", &full_region);

    let partial_region = [
        [None, Some(&chunks[1]), Some(&chunks[2])],
        [Some(&chunks[3]), Some(&chunks[4]), None],
        [Some(&chunks[6]), None, Some(&chunks[8])],
    ];
    check_all_isas("rich_missing_neighbours_ceiling_global", &partial_region);

    // Case 3: DYNAMIC cells (state 8, `DYNAMIC` bit set) — `old_light_chunk` predates
    // `dynamic_emission`, so verify exact emission values AND cross-ISA bit-exact parity.
    let mut dyn_chunk = Chunk::with_layout(0, 0, layout);
    let dyn_y = min_y + 24;
    dyn_chunk.set(10, dyn_y, 10, 8);
    let dyn_cell = (((dyn_y - min_y) as u32 >> 4) << 12)
        | (((dyn_y - min_y) as u32 & 15) << 8)
        | (10u32 << 4)
        | 10u32;
    dyn_chunk.dynamic_emission.insert(dyn_cell, 13);
    dyn_chunk.set(2, dyn_y, 2, 8); // unmapped dynamic cell -> own emission 0
    let dyn_region = [
        [None, None, None],
        [None, Some(&dyn_chunk), None],
        [None, None, None],
    ];
    let mut ref_scratch = LightScratch::new();
    let dyn_scalar = light_chunk_with_scratch(
        &dyn_region,
        &tables,
        true,
        &mut ref_scratch,
        horizon_simd::Isa::Scalar,
    );
    let sec1 = &dyn_scalar[1];
    assert_eq!(sec1.get((8 << 8) | (10 << 4) | 10) & 0xF, 13);
    assert_eq!(sec1.get((8 << 8) | (10 << 4) | 11) & 0xF, 12);
    assert_eq!(sec1.get((8 << 8) | (2 << 4) | 2) & 0xF, 0);
    for isa in horizon_simd::Isa::supported_list() {
        let mut scratch = LightScratch::new();
        let got = light_chunk_with_scratch(&dyn_region, &tables, true, &mut scratch, isa);
        for (si, (g, e)) in got.iter().zip(&dyn_scalar).enumerate() {
            for i in 0..4096 {
                assert_eq!(g.get(i), e.get(i), "dynamic {isa:?} sec={si} cell={i}");
            }
        }
    }
}

/// More cell configurations than a cell's type has bits for: those past the limit let light
/// through, and never spill into the emission beside the type.
#[test]
fn configurations_past_the_limit_leave_the_emission_alone() {
    let cells: Vec<Cell> = (0..MAX_TYPES as u16 + 50)
        .map(|n| Cell {
            dampening: 3,
            emission: 0,
            dynamic: false,
            shaped: n > 0,
            faces: [n % 2, n / 2 % 2, n >> 2, 0, 0, 0],
        })
        .collect();
    let faces = cells.iter().map(|c| c.faces[2]).max().unwrap() as usize + 1;
    let mut tables = LightTables {
        cells,
        occludes: vec![true; faces * faces],
        faces,
        types: 1,
        info: Vec::new(),
        block_masks: Vec::new(),
        dynamic: false,
    };
    tables.cells[0].dampening = 0;
    tables.rebuild_cache();
    assert!(
        tables.info.iter().all(|i| i >> 16 == 0),
        "no light is given"
    );
    assert_eq!(tables.types, MAX_TYPES);
    assert_eq!(tables.info[MAX_TYPES - 1] >> 4, MAX_TYPES as u32 - 1);
    assert_eq!(tables.info[MAX_TYPES + 7], 3, "past the limit");
}
