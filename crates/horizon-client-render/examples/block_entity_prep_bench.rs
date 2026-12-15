//! Deterministic block-entity CPU prep bench: synthetic chest, shulker box,
//! banner, bed and sign-text models built with fixed-seed transforms, run
//! through `draw_part` / `push_text` (the geometry/state prep the renderer
//! does per block entity per frame). No game resources are read.
//! `cargo run --profile fast -p horizon-client-render --example block_entity_prep_bench [-- --small] [-- --json]`
use glam::{Mat4, Vec3};
use horizon_client_render::{
    block_entity_render::{ModelPart, Paint, TextRun, diffuse_lights, draw_part, push_text},
    font::Glyph,
    hud::Rect,
    mesher::Vertex,
    text::Style,
};

/// The six faces of an axis-aligned box (`lo`..`hi` in model pixels) as quads
/// with whole-texture UVs, like a baked layer part's polygons.
fn box_polys(lo: [f32; 3], hi: [f32; 3]) -> Vec<[[f32; 5]; 4]> {
    let [x0, y0, z0] = lo;
    let [x1, y1, z1] = hi;
    let quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
        [
            [a[0], a[1], a[2], 0.0, 0.0],
            [b[0], b[1], b[2], 0.0, 1.0],
            [c[0], c[1], c[2], 1.0, 1.0],
            [d[0], d[1], d[2], 1.0, 0.0],
        ]
    };
    vec![
        quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]),
        quad([x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]),
        quad([x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]),
        quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]),
        quad([x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0]),
        quad([x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]),
    ]
}

fn part(
    pose: [f32; 9],
    polygons: Vec<[[f32; 5]; 4]>,
    children: Vec<(String, ModelPart)>,
) -> ModelPart {
    ModelPart {
        pose,
        polygons,
        children,
    }
}

const REST: [f32; 9] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

/// Chest-like: base, pivoting lid and lock.
fn chest_model() -> ModelPart {
    part(
        REST,
        vec![],
        vec![
            (
                "base".into(),
                part(REST, box_polys([1.0, 0.0, 1.0], [15.0, 11.0, 15.0]), vec![]),
            ),
            (
                "lid".into(),
                part(
                    [8.0, 11.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    box_polys([-7.0, 0.0, 0.0], [7.0, 4.0, 14.0]),
                    vec![],
                ),
            ),
            (
                "lock".into(),
                part(REST, box_polys([7.0, 8.0, 15.0], [9.0, 11.0, 16.0]), vec![]),
            ),
        ],
    )
}

/// Shulker-like: shell with a rising, turning lid.
fn shulker_model() -> ModelPart {
    part(
        REST,
        vec![],
        vec![
            (
                "box".into(),
                part(REST, box_polys([0.0, 0.0, 0.0], [16.0, 16.0, 16.0]), vec![]),
            ),
            (
                "lid".into(),
                part(
                    [8.0, 16.0, 8.0, 0.0, 0.4, 0.0, 1.0, 1.0, 1.0],
                    box_polys([-8.0, 0.0, -8.0], [8.0, 6.0, 8.0]),
                    vec![],
                ),
            ),
        ],
    )
}

/// Banner-like: pole and a waving flag child.
fn banner_model() -> ModelPart {
    part(
        REST,
        vec![],
        vec![
            (
                "pole".into(),
                part(REST, box_polys([7.0, 0.0, 7.0], [9.0, 32.0, 9.0]), vec![]),
            ),
            (
                "flag".into(),
                part(
                    [8.0, 32.0, 8.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    box_polys([-7.0, -20.0, -1.0], [7.0, 0.0, 1.0]),
                    vec![],
                ),
            ),
        ],
    )
}

/// Bed-like: foot and taller head boxes.
fn bed_model() -> ModelPart {
    part(
        REST,
        vec![],
        vec![
            (
                "foot".into(),
                part(REST, box_polys([1.0, 0.0, 1.0], [15.0, 9.0, 15.0]), vec![]),
            ),
            (
                "head".into(),
                part(
                    [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    box_polys([17.0, 0.0, 1.0], [31.0, 16.0, 15.0]),
                    vec![],
                ),
            ),
        ],
    )
}

fn sprite(seed: u64) -> Rect {
    let u0 = ((seed >> 8) & 0x3f) as f32 / 64.0;
    let v0 = ((seed >> 16) & 0x3f) as f32 / 64.0;
    Rect {
        u0,
        v0,
        u1: u0 + 0.25,
        v1: v0 + 0.25,
        w: 16,
        h: 16,
    }
}

fn hash_vertex(hash: &mut u64, v: &Vertex) {
    let mut mix = |x: u64| {
        *hash ^= x;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for x in v.pos {
        mix(u64::from(x.to_bits()));
    }
    for x in v.uv {
        mix(u64::from(x.to_bits()));
    }
    mix(u64::from(v.color));
    mix(u64::from(v.light));
    mix(u64::from(v.layer));
    for x in v.normal {
        mix(u64::from(x as u8));
    }
}

/// One full prep pass over `entities` fixed-seed block entities. Returns the
/// vertex count; when `hash` is set it folds every vertex into it.
fn run_pass(
    models: &[ModelPart],
    entities: usize,
    out: &mut Vec<Vertex>,
    mut hash: Option<&mut u64>,
) -> usize {
    out.clear();
    let lights = diffuse_lights(false);
    let style = Style::default();
    for i in 0..entities {
        let i = i as u64;
        let yaw = ((i * 37 + 11) % 360) as f32;
        let base = Mat4::from_translation(Vec3::new(
            ((i * 13) % 64) as f32 - 32.0,
            ((i * 7) % 32) as f32,
            ((i * 29) % 64) as f32 - 32.0,
        )) * Mat4::from_rotation_y(-yaw.to_radians());
        let paint = Paint {
            sprite: sprite(i.wrapping_mul(0x9e37_79b9)),
            tint: 0xFFFFFF,
            light: 0xF0 | (0xF0 << 8),
            lights,
            glow: None,
        };
        let start = out.len();
        match i % 5 {
            0 => {
                let lid_rot = -(((i * 17) % 100) as f32 / 100.0) * std::f32::consts::FRAC_PI_2;
                draw_part(
                    &models[0],
                    "root",
                    base,
                    &move |name: &str, p: &mut [f32; 9]| {
                        if name == "lid" || name == "lock" {
                            p[3] = lid_rot;
                        }
                    },
                    paint,
                    out,
                );
            }
            1 => {
                let progress = ((i * 19) % 100) as f32 / 100.0;
                draw_part(
                    &models[1],
                    "root",
                    base,
                    &move |name: &str, p: &mut [f32; 9]| {
                        if name == "lid" {
                            p[1] = 24.0 - progress * 8.0;
                            p[4] = 270.0 * progress * (std::f32::consts::PI / 180.0);
                        }
                    },
                    paint,
                    out,
                );
            }
            2 => {
                let phase = ((i * 23) % 100) as f32 / 100.0;
                draw_part(
                    &models[2],
                    "root",
                    base,
                    &move |name: &str, p: &mut [f32; 9]| {
                        if name == "flag" {
                            p[3] = phase * 0.3;
                        }
                    },
                    paint,
                    out,
                );
            }
            3 => {
                draw_part(
                    &models[3],
                    "root",
                    base,
                    &|_: &str, _: &mut [f32; 9]| {},
                    paint,
                    out,
                );
            }
            _ => {
                let glyph = |c: char| Glyph {
                    rect: Some(sprite((c as u64).wrapping_mul(2654435761))),
                    left: 0.0,
                    top: -8.0,
                    right: 6.0,
                    bottom: 0.0,
                    advance: 6.0,
                    offset: 0.0,
                };
                let text = "Block entity 42!";
                let call = TextRun {
                    matrix: base * Mat4::from_scale(Vec3::splat(0.02)),
                    x: -20.0,
                    y: 0.0,
                    text,
                    style: &style,
                    color: 0xFF00_0000,
                    outline: 0,
                    light: paint.light,
                    tier: 0,
                };
                push_text(&glyph, None, &call, out);
            }
        }
        if let Some(h) = hash.as_deref_mut() {
            for v in &out[start..] {
                hash_vertex(h, v);
            }
        }
    }
    out.len()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse::<usize>().ok())
    };
    let entities = arg("--entities").unwrap_or(if small { 96 } else { 1024 });
    let iters = arg("--iters").unwrap_or(if small { 30 } else { 20 });

    let models = [chest_model(), shulker_model(), banner_model(), bed_model()];
    let mut out: Vec<Vertex> = Vec::new();

    // Hash oracle: two untimed passes must agree vertex for vertex.
    let mut h1 = 0xcbf2_9ce4_8422_2325u64;
    let n1 = run_pass(&models, entities, &mut out, Some(&mut h1));
    let mut h2 = 0xcbf2_9ce4_8422_2325u64;
    let n2 = run_pass(&models, entities, &mut out, Some(&mut h2));
    assert_eq!((n1, h1), (n2, h2), "prep output is not deterministic");

    let started = std::time::Instant::now();
    let mut total = 0usize;
    for _ in 0..iters {
        total += run_pass(&models, entities, &mut out, None);
    }
    let elapsed = started.elapsed();
    std::hint::black_box((&out, total));

    if json {
        println!(
            "{{\"hash\":\"{h1:016x}\",\"vertices_per_pass\":{n1},\"entities\":{entities},\"iters\":{iters},\"elapsed_ms\":{:.3}}}",
            elapsed.as_secs_f64() * 1000.0
        );
    } else {
        println!(
            "block_entity_prep: hash={h1:016x} vertices/pass={n1} entities={entities} iters={iters} elapsed={:.3}ms",
            elapsed.as_secs_f64() * 1000.0
        );
    }
}
