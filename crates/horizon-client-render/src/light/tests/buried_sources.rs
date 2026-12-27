//! Light sources the flood leaves out because nothing around them can get brighter
//! (`is_buried_source`): the light is that of a flood from every source.
use super::*;

/// First of the states [`tables`] adds to the rich ones.
const EXTRA: u32 = 13;
const EXTRAS: u32 = 7;
/// Emits 15 by itself, or whatever answer its chunk holds.
const BRIGHT_LAMP: u32 = EXTRA + EXTRAS;

/// [`rich_tables`] and cells on both sides of what light of level 15 can still raise, a source with
/// a shape, a solid one, and [`BRIGHT_LAMP`].
fn tables() -> LightTables {
    let mut tables = rich_tables();
    assert_eq!(tables.cells.len(), EXTRA as usize);
    let cell = |dampening, emission, dynamic, faces: [u16; 6]| Cell {
        dampening,
        emission,
        dynamic,
        shaped: faces.iter().any(|&face| face != EMPTY),
        faces,
    };
    tables.cells.extend([
        cell(14, 0, false, [EMPTY; 6]),
        cell(1, 13, false, [EMPTY; 6]),
        cell(2, 13, false, [EMPTY; 6]),
        cell(2, 12, false, [EMPTY; 6]),
        cell(3, 12, false, [EMPTY; 6]),
        cell(0, 15, false, [FULL, EMPTY, 2, 2, 2, 2]),
        cell(15, 15, false, [FULL; 6]),
        cell(0, 15, true, [EMPTY; 6]),
    ]);
    assert_eq!(tables.cells.len(), BRIGHT_LAMP as usize + 1);
    tables.rebuild_cache();
    tables
}

fn section(state: impl FnMut(usize) -> u32) -> Section {
    let blocks: Vec<u32> = (0..4096).map(state).collect();
    Section {
        blocks: Section::from_blocks(blocks.as_slice().try_into().unwrap()),
        ..Default::default()
    }
}

fn alone(chunk: &Chunk) -> [[Option<&Chunk>; 3]; 3] {
    [[None; 3], [None, Some(chunk), None], [None; 3]]
}

/// Sections of nothing but lava, of lava and stone with some other cells, of lava with a rare other
/// cell, and of a lava lake under air, at random beside each other in all nine chunks.
#[test]
fn light_matches_a_flood_from_every_source() {
    let tables = tables();
    let layout = ColumnLayout::new(-64, 48).unwrap();
    let others = [
        AIR,
        TORCH,
        SLAB,
        TOP_SLAB,
        WATER,
        TINTED_GLASS,
        GLOW_LICHEN,
        DIM_EMITTER,
        DAMP_EMITTER,
    ];
    let mut rng = 0x1A7A_1A4E_u64;
    let mut next = |max: usize| -> usize {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((rng >> 32) as usize) % max
    };
    for round in 0..16usize {
        let mut chunks = Vec::with_capacity(9);
        for i in 0..9 {
            let mut chunk = Chunk::with_layout(i % 3 - 1, i / 3 - 1, layout);
            for slot in &mut chunk.sections {
                let kind = next(4);
                // Per hundred cells: other ones, and stone.
                let (other, stone) = match kind {
                    0 => (0, 0),
                    1 => (10, 45),
                    2 => (2, 0),
                    _ => (1, 20),
                };
                *slot = Arc::new(section(|cell| {
                    if kind == 3 && cell >> 8 >= 9 {
                        return AIR;
                    }
                    let roll = next(100);
                    if roll < other {
                        let pick = next(others.len() + EXTRAS as usize);
                        others
                            .get(pick)
                            .copied()
                            .unwrap_or_else(|| EXTRA + (pick - others.len()) as u32)
                    } else if roll < other + stone {
                        STONE
                    } else {
                        LAVA
                    }
                }));
            }
            chunks.push(chunk);
        }
        let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
            std::array::from_fn(|dx| {
                let present = (dz, dx) == (1, 1) || round % 4 != 3 || next(2) == 0;
                present.then(|| &chunks[dz * 3 + dx])
            })
        });
        let sky_light = round.is_multiple_of(2);
        let want = old_light_chunk(&region, &tables, sky_light);
        let got = light_chunk(&region, &tables, sky_light);
        assert_eq!(got.len(), want.len());
        for (si, (got, want)) in got.iter().zip(&want).enumerate() {
            for i in 0..4096 {
                assert_eq!(
                    got.get(i),
                    want.get(i),
                    "round {round} (sky={sky_light}) section {si} cell {i}"
                );
            }
        }
    }
}

/// Lava walled in on five sides lights the block on its sixth, whichever side that is.
#[test]
fn a_source_open_on_one_side_lights_that_side() {
    let tables = tables();
    let layout = ColumnLayout::new(-64, 48).unwrap();
    for (dx, dy, dz) in TEST_OFFSETS {
        let mut chunk = Chunk::with_layout(0, 0, layout);
        chunk.sections[1] = Arc::new(section(|_| STONE));
        chunk.set(8, -40, 8, LAVA);
        chunk.set(8 + dx, -40 + dy, 8 + dz, AIR);
        let lit = light_chunk(&alone(&chunk), &tables, false);
        let open = ((8 + dy) << 8 | (8 + dz) << 4 | (8 + dx)) as usize;
        assert_eq!(lit[1].get(open), 14, "open towards ({dx}, {dy}, {dz})");
    }
}

/// A `dynamic_light` cell in the middle of lava is as dark as its stored answer until the lava
/// lights it, whatever its state emits by itself.
#[test]
fn lava_lights_a_dynamic_cell_that_answers_dark() {
    let tables = tables();
    let layout = ColumnLayout::new(-64, 48).unwrap();
    let mut chunk = Chunk::with_layout(0, 0, layout);
    chunk.sections[1] = Arc::new(section(|_| LAVA));
    chunk.set(8, -40, 8, BRIGHT_LAMP);
    let cell = chunk.dynamic_cell(8, -40, 8).unwrap();
    chunk.dynamic_emission.insert(cell, 0);
    let lit = light_chunk(&alone(&chunk), &tables, false);
    assert_eq!(lit[1].get(8 << 8 | 8 << 4 | 8), 14);
}

/// Of a lava pool in stone, five blocks deep, only the surface waits for the flood.
#[test]
fn only_the_surface_of_a_lava_pool_is_queued() {
    let tables = tables();
    let pool = section(|i| {
        let (x, y, z) = (i & 15, i >> 8, (i >> 4) & 15);
        if y >= 7 {
            AIR
        } else if y >= 2 && (3..13).contains(&x) && (3..13).contains(&z) {
            LAVA
        } else {
            STONE
        }
    });
    let none = FxHashMap::default();
    let at = At {
        w: W,
        x: 0,
        y: 0,
        z: 0,
        dynamic: &none,
    };
    let mut states = vec![0u16; W * W * 16];
    let mut light = vec![0u8; W * W * 16];
    let mut buckets: [Vec<u32>; 14] = std::array::from_fn(|_| Vec::new());
    states_of(
        &pool,
        &tables,
        at,
        &mut states,
        &mut light,
        &mut buckets,
        &mut SectionScratch::new(),
        horizon_simd::Isa::detect(),
    );
    assert_eq!(light.iter().filter(|&&level| level == 15).count(), 500);
    let surface: Vec<u32> = (3..13)
        .flat_map(|z| (3..13).map(move |x| pack_pos(x, 6, z)))
        .collect();
    assert_eq!(buckets[13], surface);
    assert!(buckets[..13].iter().all(Vec::is_empty));
}
