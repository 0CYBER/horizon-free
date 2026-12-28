//! What a finished section's quads cost on the meshing worker, step by step: `sort_solid`'s
//! side sort, the compact records (`packed::layout_into`), the narrow form (`narrow::narrow`)
//! and the bounds, on seeded terrain that needs no game files: hills with grass-tinted tops and
//! smoothly lit stone, plants, and slabs. `meshing_world_bench` times the whole mesher on a
//! saved world; this one isolates what follows it.
//!
//!     cargo run --release -p horizon-client-render --example quad_layout_bench -- [--small]
//!
//! It prints the median and the best time a quad of each step, and a hash of every record and
//! vertex, which must be the same before and after a change.
//!
//! Add `--fetch` to time the GPU drawing the same retained faces from a storage
//! page and from instance attributes. This runs instead of the CPU timings.
#[path = "quad_layout_bench/fetch.rs"]
mod fetch;

use horizon_client_render::mesher::{OPAQUE_LAYER, SectionMesh, TerrainVertex, narrow, packed};
use std::time::Instant;

/// xorshift64*, fixed seed: the same terrain on every run and branch.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }
}

const GRASS: u32 = 0x91_BD59;

/// A grey level times a tint, over 255, as the mesher colours a corner.
fn shade(gray: u32, tint: u32) -> u32 {
    let [r, g, b] = [tint >> 16 & 255, tint >> 8 & 255, tint & 255].map(|t| gray * t / 255);
    0xFF00_0000 | b << 16 | g << 8 | r
}

/// The face of the box `lo..hi` toward `dir` (down, up, north, south, west, east).
fn face(lo: [f32; 3], hi: [f32; 3], dir: usize) -> [[f32; 3]; 4] {
    let [x0, y0, z0] = lo;
    let [x1, y1, z1] = hi;
    match dir {
        0 => [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
        1 => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        2 => [[x1, y1, z0], [x1, y0, z0], [x0, y0, z0], [x0, y1, z0]],
        3 => [[x0, y1, z1], [x0, y0, z1], [x1, y0, z1], [x1, y1, z1]],
        4 => [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
        _ => [[x1, y1, z1], [x1, y0, z1], [x1, y0, z0], [x1, y1, z0]],
    }
}

/// The tint of a sprite's quads: grass and plants take the biome's.
fn tint_of(layer: u16) -> u32 {
    match layer & !OPAQUE_LAYER {
        1 | 40 => GRASS,
        _ => packed::WHITE,
    }
}

#[derive(Default)]
struct Terrain {
    solid: Vec<TerrainVertex>,
}

impl Terrain {
    fn quad(&mut self, at: [[f32; 3]; 4], v_end: f32, layer: u16, rng: &mut Rng) {
        let tint = tint_of(layer);
        // Smooth light: averages of four levels of 16, and one of the few shades it gives.
        let flat = !rng.next().is_multiple_of(3);
        let (light, base) = (rng.next(), 128 + rng.next() % 4 * 32);
        for (i, pos) in at.into_iter().enumerate() {
            let (light, gray) = if flat {
                (0xF000, base)
            } else {
                let n = light >> (8 * i);
                ((n as u16 & 0x3C) << 2 | 0xF000, base - (n & 3) * 24)
            };
            let uv = [[0.0, 0.0], [0.0, v_end], [1.0, v_end], [1.0, 0.0]][i];
            self.solid
                .push(TerrainVertex::new(pos, uv, layer, shade(gray, tint), light));
        }
    }
}

fn terrain(rng: &mut Rng) -> Terrain {
    let mut out = Terrain::default();
    let mut heights = [[0usize; 18]; 18];
    let slope = rng.next() % 5;
    for (z, row) in heights.iter_mut().enumerate() {
        for (x, h) in row.iter_mut().enumerate() {
            *h = (4 + (x * slope as usize) / 4 + z / 4 + (rng.next() % 3) as usize).min(15);
        }
    }
    let solid = |x: usize, y: usize, z: usize| y < heights[z][x];
    for y in 0..16 {
        for z in 1..17 {
            for x in 1..17 {
                let lo = [(x - 1) as f32, y as f32, (z - 1) as f32];
                let hi = lo.map(|v| v + 1.0);
                if !solid(x, y, z) {
                    if y == heights[z][x] {
                        match rng.next() % 12 {
                            0 | 1 => {
                                // A plant: two crossed planes, seen from both sides.
                                let [[ax, ay, az], [bx, by, bz]] =
                                    [lo.map(|v| v + 0.1464), hi.map(|v| v - 0.1464)];
                                let (ay, by) = (ay - 0.1464, by + 0.1464);
                                for [p, q] in [[[ax, az], [bx, bz]], [[ax, bz], [bx, az]]] {
                                    let one = [
                                        [p[0], by, p[1]],
                                        [p[0], ay, p[1]],
                                        [q[0], ay, q[1]],
                                        [q[0], by, q[1]],
                                    ];
                                    out.quad(one, 1.0, 40, rng);
                                    out.quad([one[3], one[2], one[1], one[0]], 1.0, 40, rng);
                                }
                            }
                            2 => {
                                for dir in 1..6 {
                                    let at = face(lo, [hi[0], lo[1] + 0.5, hi[2]], dir);
                                    out.quad(at, 0.5, OPAQUE_LAYER | 9, rng);
                                }
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                let top = y + 1 == heights[z][x];
                let open = [
                    y > 0 && !solid(x, y - 1, z),
                    top,
                    !solid(x, y, z - 1),
                    !solid(x, y, z + 1),
                    !solid(x - 1, y, z),
                    !solid(x + 1, y, z),
                ];
                for dir in (0..6).filter(|&d| open[d]) {
                    let layer = match (top, dir) {
                        (true, 1) => 1,
                        (true, _) => 2,
                        _ => 3 + (rng.next() % 4) as u16,
                    };
                    out.quad(face(lo, hi, dir), 1.0, OPAQUE_LAYER | layer, rng);
                }
            }
        }
    }
    out
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash = (*hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn main() {
    let small = std::env::args().any(|a| a == "--small");
    let (sections, rounds) = if small { (8, 3) } else { (256, 41) };
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let terrain: Vec<Terrain> = (0..sections).map(|_| terrain(&mut rng)).collect();
    if std::env::args().any(|a| a == "--fetch") {
        fetch::run(&terrain);
        return;
    }
    let quads: usize = terrain.iter().map(|t| t.solid.len() / 4).sum();

    let mut times = [const { Vec::<f64>::new() }; 4];
    let mut hashes = Vec::new();
    let mut mesh = SectionMesh::default();
    let mut records = Vec::new();
    let mut tints = Vec::new();
    for _ in 0..rounds {
        let mut hash = 0xcbf2_9ce4_8422_2325;
        let mut spent = [0.0; 4];
        for t in &terrain {
            mesh.solid.clear();
            mesh.solid.extend_from_slice(&t.solid);
            // Without tints it sorts, and makes no records.
            let at = Instant::now();
            mesh.sort_solid();
            spent[0] += at.elapsed().as_secs_f64();
            fnv(&mut hash, bytemuck::cast_slice(&mesh.solid));

            // The records are made of the sorted quads.
            tints.clear();
            tints.extend(mesh.solid.iter().step_by(4).map(|v| tint_of(v.layer)));
            let at = Instant::now();
            packed::layout_into(&mesh.solid, &tints, &mut records);
            spent[1] += at.elapsed().as_secs_f64();
            fnv(&mut hash, bytemuck::cast_slice(&records));

            let at = Instant::now();
            narrow::narrow(&mut records, tints.len(), &[]);
            spent[2] += at.elapsed().as_secs_f64();
            fnv(&mut hash, bytemuck::cast_slice(&records));

            let at = Instant::now();
            let bounds = std::hint::black_box(&mesh).compute_bounds();
            spent[3] += at.elapsed().as_secs_f64();
            for corner in bounds.into_iter().flatten() {
                fnv(&mut hash, bytemuck::cast_slice(&corner.to_array()));
            }
        }
        for (all, spent) in times.iter_mut().zip(spent) {
            all.push(spent * 1e9 / quads as f64);
        }
        hashes.push(hash);
    }
    assert!(hashes.iter().all(|h| *h == hashes[0]), "rounds differ");
    println!(
        "{sections} sections, {quads} quads, {rounds} rounds, hash {:016x}",
        hashes[0]
    );
    for (name, times) in ["sort + bounds", "records", "narrow", "bounds"]
        .iter()
        .zip(&mut times)
    {
        times.sort_by(f64::total_cmp);
        println!(
            "{name:14} {:6.2} ns/quad (best {:.2})",
            times[times.len() / 2],
            times[0]
        );
    }
}
