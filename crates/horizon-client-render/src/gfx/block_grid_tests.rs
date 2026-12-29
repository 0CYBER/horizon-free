use super::*;
use crate::chunk::Chunk;

use horizon_shader_api::stages::BLOCK_GRID;
const SECTIONS: usize = BLOCK_GRID as usize / 16;

/// State 1 stone (material 5), 2 a water source, 3 a waterlogged slab (material 7, water 8),
/// 4 flowing lava at amount 3, past them unknown (air).
fn words() -> Words {
    Arc::from([
        word((Fluid::None, 0), true, 0),
        word((Fluid::None, 0), false, 5),
        word((Fluid::Water, 8), false, 0),
        word((Fluid::Water, 8), false, 7),
        word((Fluid::Lava, 3), false, 0),
    ])
}

/// The texel of world block `at` in a grid at `origin`.
fn texel(texels: &[u32], origin: [i32; 3], at: [i32; 3]) -> u32 {
    let side = BLOCK_GRID as i32;
    let c = [0, 1, 2].map(|i| at[i] - origin[i]);
    texels[(c[0] + side * (c[1] + side * c[2])) as usize]
}

/// A map with the chunks `(cx, cz)` all air, then `blocks` set (`(x, y, z)`, state).
fn map(columns: &[(i32, i32)], blocks: &[([i32; 3], u32)]) -> ChunkMap {
    let mut chunks = ChunkMap::default();
    for &(cx, cz) in columns {
        let mut chunk = Chunk::empty(cx, cz);
        for &([x, y, z], state) in blocks {
            if x >> 4 == cx && z >> 4 == cz {
                chunk.set(x, y, z, state);
            }
        }
        chunks.insert((cx, cz), Arc::new(chunk));
    }
    chunks
}

fn built(chunks: &ChunkMap, origin: [i32; 3]) -> Vec<u32> {
    let mut job = Job {
        words: words(),
        size: [BLOCK_GRID; 3],
        slices: vec![true; SECTIONS],
        ..Job::default()
    };
    gather(chunks, origin, [SECTIONS; 3], &mut job.sections);
    build(&mut job, &mut Box::new([0; 4096]));
    job.texels
}

/// A texel holds the material id in bits 0 to 15, the fluid's amount in 16 to 19, the fluid in 20
/// and 21 and bit 22 for anything but air, as the prelude's `block_at` reads them.
#[test]
fn a_texel_packs_the_material_and_the_fluid() {
    let w = words();
    assert_eq!(w[0], 0, "air");
    assert_eq!(w[1], 5 | BLOCK_FILLED);
    assert_eq!(w[2], 8 << 16 | 1 << 20 | BLOCK_FILLED);
    assert_eq!(w[3], 7 | 8 << 16 | 1 << 20 | BLOCK_FILLED);
    assert_eq!(w[4], 3 << 16 | 2 << 20 | BLOCK_FILLED);
    assert_eq!(word((Fluid::Modded, 2), false, 70_000) >> 20 & 3, 3);
    assert_eq!(
        word((Fluid::None, 8), false, 0),
        BLOCK_FILLED,
        "no fluid, no level"
    );
    assert_eq!(word((Fluid::Modded, 2), false, 70_000) & 0xffff, 0xffff);
}

/// The material is the first face's whose sprite layer has one, as `RayHit.material`.
#[test]
fn a_block_s_material_is_its_first_face_s_with_one() {
    let materials = [(2, 9), (4, 11)];
    assert_eq!(material([1, 4, 2], &materials), 11);
    assert_eq!(material([1, 3], &materials), 0);
}

/// The grid holds each block of the loaded chunks in its cell, x fastest, then y, then z; a
/// chunk not loaded, a state past the table and the column's outside read as air.
#[test]
fn the_grid_holds_the_blocks_of_the_loaded_sections() {
    let camera = DVec3::new(8.5, 70.0, 8.5);
    let origin = grid_origin(camera, [BLOCK_GRID; 3]);
    assert_eq!(origin, [-64, 0, -64]);
    let blocks = [
        ([0, 64, 0], 1),
        ([1, 64, 0], 2),
        ([15, 65, 15], 3),
        ([-20, 3, 40], 4),
        ([2, 64, 0], 99),
    ];
    let chunks = map(&[(0, 0), (-2, 2)], &blocks);
    let texels = built(&chunks, origin);
    let words = words();
    assert_eq!(texel(&texels, origin, [0, 64, 0]), words[1]);
    assert_eq!(texel(&texels, origin, [1, 64, 0]), words[2]);
    assert_eq!(texel(&texels, origin, [15, 65, 15]), words[3]);
    assert_eq!(texel(&texels, origin, [-20, 3, 40]), words[4]);
    assert_eq!(texel(&texels, origin, [2, 64, 0]), 0, "unknown state");
    assert_eq!(texel(&texels, origin, [0, 63, 0]), 0, "air");
    // Chunk (1, 0) isn't loaded.
    assert_eq!(texel(&texels, origin, [16, 64, 0]), 0);
    let filled = texels.iter().filter(|&&t| t != 0).count();
    assert_eq!(filled, 4);
}

/// A uniform section fills its cells with its one state.
#[test]
fn a_uniform_section_fills_its_cells() {
    let blocks: Vec<_> = (0..4096)
        .map(|i| ([i & 15, 32 + (i >> 8), i >> 4 & 15], 1))
        .collect();
    let chunks = map(&[(0, 0)], &blocks);
    let origin = [0, 0, 0];
    let mut job = Job::default();
    gather(&chunks, origin, [SECTIONS; 3], &mut job.sections);
    let section = job.sections[slot([SECTIONS; 3], 0, 2, 0)].as_ref().unwrap();
    assert_eq!(section.blocks.uniform(), Some(1));
    let texels = built(&chunks, origin);
    assert_eq!(texels.iter().filter(|&&t| t == words()[1]).count(), 4096);
    assert_eq!(texel(&texels, origin, [15, 47, 15]), words()[1]);
    assert_eq!(texel(&texels, origin, [15, 48, 15]), 0);
}

/// Only the 16-deep slices of z whose sections changed are built again, unless the grid moved;
/// an edit makes the world copy the section the last rebuild holds.
#[test]
fn only_the_slices_with_changed_sections_rebuild() {
    let changed = |a: &[Option<Arc<Section>>], b: &[Option<Arc<Section>>], moved| {
        let mut out = [false; SECTIONS];
        super::changed(a, b, moved, &mut out);
        out
    };
    let mut chunks = map(&[(0, 0), (0, 3)], &[]);
    let origin = [0, 0, 0];
    let mut sent = Vec::new();
    gather(&chunks, origin, [SECTIONS; 3], &mut sent);
    let mut now = Vec::new();
    gather(&chunks, origin, [SECTIONS; 3], &mut now);
    assert_eq!(changed(&now, &sent, false), [false; SECTIONS]);
    assert_eq!(changed(&now, &sent, true), [true; SECTIONS]);
    let mut chunk = (**chunks.get(&(0, 3)).unwrap()).clone();
    chunk.set(1, 20, 50, 1);
    chunks.insert((0, 3), Arc::new(chunk));
    gather(&chunks, origin, [SECTIONS; 3], &mut now);
    let mut want = [false; SECTIONS];
    want[3] = true;
    assert_eq!(changed(&now, &sent, false), want);
    let gone = ChunkMap::default();
    gather(&gone, origin, [SECTIONS; 3], &mut now);
    assert_eq!(
        changed(&now, &sent, false),
        [true, false, false, true, false, false, false, false]
    );
}

/// The grid rebuilds at once for a new corner, and at most every 100 ms for changed blocks.
#[test]
fn block_only_rebuilds_wait_100_ms() {
    let t = Instant::now();
    let built = Some(([0, 0, 0], (1, 1), t));
    assert!(due(None, [0; 3], (1, 1), t));
    assert!(due(built, [16, 0, 0], (1, 1), t));
    assert!(!due(built, [0; 3], (1, 1), t + Duration::from_secs(1)));
    assert!(!due(built, [0; 3], (2, 1), t + Duration::from_millis(50)));
    assert!(due(built, [0; 3], (1, 2), t + BLOCK_REBUILDS));
}

/// The grid's corner is on the 16-block steps with the camera in its middle step.
#[test]
fn the_corner_keeps_the_camera_near_the_middle() {
    for camera in [DVec3::new(0.0, 0.0, 0.0), DVec3::new(-0.5, 100.2, 1234.9)] {
        let o = grid_origin(camera, [BLOCK_GRID; 3]);
        for i in 0..3 {
            assert_eq!(o[i].rem_euclid(STEP), 0);
            let from = camera[i] - f64::from(o[i]);
            assert!((64.0..80.0).contains(&from), "{camera} {o:?}");
        }
    }
}

#[test]
fn a_rectangular_grid_keeps_the_axes_and_slice_stride_separate() {
    let size = [192, 96, 160];
    let origin = grid_origin(DVec3::new(-0.5, 96.0, 0.5), size);
    assert_eq!(origin, [-112, 48, -80]);
    let chunks = map(
        &[(-7, -5), (4, 4)],
        &[([-112, 48, -80], 1), ([79, 143, 79], 2)],
    );
    let mut job = Job {
        size,
        words: words(),
        slices: vec![true; 10],
        ..Job::default()
    };
    gather(&chunks, origin, [12, 6, 10], &mut job.sections);
    build(&mut job, &mut Box::new([0; 4096]));
    assert_eq!(job.texels.len(), 192 * 96 * 160);
    assert_eq!(job.texels[0], words()[1]);
    assert_eq!(job.texels.last(), Some(&words()[2]));
    let old = job.sections.clone();
    gather(
        &map(&[(-7, -5)], &[]),
        origin,
        [12, 6, 10],
        &mut job.sections,
    );
    changed(&job.sections, &old, false, &mut job.slices);
    assert_eq!(
        job.slices,
        [
            true, false, false, false, false, false, false, false, false, true
        ]
    );
    build(&mut job, &mut Box::new([0; 4096]));
    assert!(job.texels.iter().all(|&t| t == 0));
}
