//! Deterministic CPU bench for sprite/atlas building: atlas listing
//! (`atlas_sources::list`), generated sprites (`atlas_sources::generate` for
//! `unstitch` regions and paletted permutations), and sprite mip chains
//! (`mipmap::generate`). Everything is generated in memory from a fixed seed,
//! so the per-phase output hash is identical on every run and branch; the
//! hash is checked across repeats and printed for cross-branch comparison.
//!
//! `cargo run --release -p horizon-client-render --example sprite_atlas_bench [-- --small] [-- --json]`
//! (`--small` is the mode callgrind comparisons use.)
use horizon_client_render::{
    atlas_sources::{self, Region, SpriteOrigin},
    mipmap::{self, Settings, Strategy},
};
use std::{
    collections::{BTreeMap, HashMap},
    hint::black_box,
    time::Instant,
};

const SEED: u64 = 0x5eed_5eed_5eed_5eed;

/// Xorshift64* generator: the same sprite set on every run and branch.
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn byte(&mut self) -> u8 {
        (self.next() >> 32) as u8
    }
}

#[derive(Clone, Default)]
struct Mixer(u64);
impl Mixer {
    fn word(&mut self, v: u64) {
        let mut h = self.0 ^ v.wrapping_add(0x9e37_79b9_7f4a_7c15);
        h = h.rotate_left(27).wrapping_mul(0x2545_f491_4f6c_dd1d);
        self.0 = h;
    }
    fn bytes(&mut self, bs: &[u8]) {
        self.word(bs.len() as u64);
        let (chunks, remainder) = bs.as_chunks::<8>();
        for c in chunks {
            self.word(u64::from_le_bytes(*c));
        }
        let mut tail = 0u64;
        for (i, &b) in remainder.iter().enumerate() {
            tail |= u64::from(b) << (8 * i);
        }
        self.word(tail);
    }
    fn text(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    fn image(&mut self, image: &atlas_sources::Image) {
        self.word(u64::from(image.0));
        self.word(u64::from(image.1));
        self.bytes(&image.2);
    }
}

struct Config {
    small: bool,
    json: bool,
}

struct Data {
    textures: Vec<String>,
    sources: Vec<atlas_sources::SpriteSource>,
    sheets: HashMap<String, atlas_sources::Image>,
    region_origins: Vec<SpriteOrigin>,
    paletted_origins: Vec<SpriteOrigin>,
    mip_sprites: Vec<(mipmap::Image, u32, Settings)>,
}

fn sheet(noise: &mut Noise, side: u32) -> Vec<u8> {
    // Blotchy RGBA with transparent and translucent texels, like real sheets.
    let mut pixels = Vec::with_capacity((side * side * 4) as usize);
    let mut colour = [0u8; 4];
    for i in 0..side * side {
        if i % 3 == 0 {
            colour = [noise.byte(), noise.byte(), noise.byte(), 255];
            if noise.next() >> 40 & 7 == 0 {
                colour[3] = 0;
            } else if noise.next() >> 40 & 15 == 0 {
                colour[3] = 128;
            }
        }
        pixels.extend_from_slice(&colour);
    }
    pixels
}

fn build(cfg: &Config) -> Data {
    let mut noise = Noise(SEED);
    let (texture_count, sheet_side, mip_count) = if cfg.small {
        (512, 256, 48)
    } else {
        (4096, 512, 192)
    };
    let mut textures: Vec<String> = (0..texture_count)
        .map(|i| {
            if i % 2 == 0 {
                format!("minecraft:block/b{i:04}")
            } else {
                format!("minecraft:item/i{i:04}")
            }
        })
        .collect();
    textures.push("minecraft:block/stone".to_owned());
    textures.push("minecraft:entity/sheet".to_owned());
    textures.push("minecraft:entity/sheet2".to_owned());
    textures.push("minecraft:trims/items/boots".to_owned());
    textures.sort();
    textures.dedup();

    // Unstitch regions tiling each sheet in 64px tiles, divisor 1, plus a few
    // regions that hang off the sheet's edges (their outside texels stay zero).
    let mut regions_json = String::new();
    let mut tile = 0;
    for sheet_id in 0..2 {
        let step = 64u32;
        let mut y = 0;
        while y < sheet_side {
            let mut x = 0;
            while x < sheet_side {
                regions_json.push_str(&format!(
                    r#"{{"sprite":"sheet{sheet_id}/tile{tile}","x":{x},"y":{y},"width":64,"height":64}},"#
                ));
                tile += 1;
                x += step;
            }
            y += step;
        }
        for (x, y) in [
            (-16, 0),
            (0, -16),
            (sheet_side as i32 - 32, sheet_side as i32 - 32),
        ] {
            regions_json.push_str(&format!(
                r#"{{"sprite":"sheet{sheet_id}/edge{tile}","x":{x},"y":{y},"width":64,"height":64}},"#
            ));
            tile += 1;
        }
    }
    regions_json.truncate(regions_json.len().saturating_sub(1));
    let atlas_json = format!(
        r##"{{"sources":[
            {{"type":"directory","source":"block","prefix":"block/"}},
            {{"type":"directory","source":"item","prefix":"item/"}},
            {{"type":"single","resource":"block/stone","sprite":"item/stone"}},
            {{"type":"filter","pattern":{{"path":"b1"}}}},
            {{"type":"unstitch","resource":"entity/sheet","divisor_x":{sheet_side},"divisor_y":{sheet_side},"regions":[{regions_json}]}},
            {{"type":"paletted_permutations","textures":["trims/items/boots"],"palette_key":"trim_base","permutations":{{"quartz":"trim/quartz","diamond":"trim/diamond","emerald":"trim/emerald"}}}}
        ]}}"##
    );
    let sources = atlas_sources::decode(&atlas_json).expect("bench atlas definition decodes");
    let listed = atlas_sources::list(&sources, &textures, &mut atlas_sources::unasked);
    assert!(!listed.is_empty(), "bench atlas lists sprites");

    let mut sheets: HashMap<String, atlas_sources::Image> = HashMap::new();
    for key in ["minecraft:entity/sheet", "minecraft:entity/sheet2"] {
        sheets.insert(
            key.to_owned(),
            (sheet_side, sheet_side, sheet(&mut noise, sheet_side)),
        );
    }
    // Paletted base: texels drawn from the key palette's colours.
    let palette = |noise: &mut Noise, shift: u32| -> atlas_sources::Image {
        let pixels: Vec<u8> = (0..256u32)
            .flat_map(|i| {
                [
                    ((i << shift) & 0xff) as u8 ^ noise.byte() >> 6,
                    ((i * 3 + shift) & 0xff) as u8,
                    ((i * 7) & 0xff) as u8,
                    255,
                ]
            })
            .collect();
        (256, 1, pixels)
    };
    let key_palette = palette(&mut noise, 0);
    sheets.insert("minecraft:trim_base".to_owned(), key_palette.clone());
    for (name, shift) in [("quartz", 1u32), ("diamond", 2), ("emerald", 3)] {
        sheets.insert(format!("minecraft:trim/{name}"), palette(&mut noise, shift));
    }
    let base_pixels: Vec<u8> = (0..64 * 64)
        .flat_map(|i| {
            let at = (i * 37) % 256;
            let from = &key_palette.2[(at * 4) as usize..(at * 4) as usize + 4];
            let alpha = match i % 11 {
                0 => 0,
                5 => 128,
                _ => 255,
            };
            [from[0], from[1], from[2], alpha]
        })
        .collect();
    sheets.insert(
        "minecraft:trims/items/boots".to_owned(),
        (64, 64, base_pixels),
    );

    let region_origins: Vec<SpriteOrigin> = listed
        .values()
        .filter(|o| matches!(o, SpriteOrigin::Region { .. }))
        .cloned()
        .collect();
    let paletted_origins: Vec<SpriteOrigin> = listed
        .values()
        .filter(|o| matches!(o, SpriteOrigin::Paletted { .. }))
        .cloned()
        .collect();
    assert!(!region_origins.is_empty() && !paletted_origins.is_empty());

    // The one unstitch source names entity/sheet; derive a second set of the
    // sheet0 regions against entity/sheet2 so both sheets are cut.
    let mut region_origins = region_origins;
    let sheet2: Vec<SpriteOrigin> = region_origins
        .iter()
        .filter_map(|o| match o {
            SpriteOrigin::Region { region, .. } if region.sprite.contains("sheet0/") => {
                Some(SpriteOrigin::Region {
                    texture: "minecraft:entity/sheet2".to_owned(),
                    region: Region {
                        sprite: region.sprite.replace("sheet0/", "sheet1/"),
                        ..region.clone()
                    },
                    divisor_x: sheet_side as f64,
                    divisor_y: sheet_side as f64,
                })
            }
            _ => None,
        })
        .collect();
    region_origins.extend(sheet2);

    let mip_sprites: Vec<(mipmap::Image, u32, Settings)> = (0..mip_count)
        .map(|i| {
            let side = match i % 3 {
                0 => 16,
                1 => 32,
                _ if i % 16 == 15 => 128,
                _ => 64,
            };
            let mut has_transparent = false;
            let pixels: Vec<[u8; 4]> = (0..side * side)
                .map(|n| {
                    let (x, y) = (n % side, n / side);
                    let alpha = if (x * 7 + y * 13 + i as u32).is_multiple_of(5) {
                        has_transparent = true;
                        0
                    } else if (x + y + i as u32).is_multiple_of(11) {
                        128
                    } else {
                        255
                    };
                    [noise.byte(), noise.byte(), noise.byte(), alpha]
                })
                .collect();
            let strategy = match i % 5 {
                0 => Strategy::Auto,
                1 => Strategy::Mean,
                2 => Strategy::Cutout,
                3 => Strategy::StrictCutout,
                _ => Strategy::DarkCutout,
            };
            let settings = Settings {
                // Every fifth sprite arrives enlarged from half its native size.
                native_size: if i % 5 == 4 && side >= 32 {
                    side / 2
                } else {
                    0
                },
                strategy,
                alpha_cutoff_bias: if i % 7 == 0 { 0.1 } else { 0.0 },
                has_transparent,
                item: i % 4 == 3,
                dither_cutouts: i % 9 == 0,
            };
            let levels = side.trailing_zeros().min(6);
            (
                mipmap::Image {
                    width: side,
                    height: side,
                    pixels,
                },
                levels,
                settings,
            )
        })
        .collect();

    Data {
        textures,
        sources,
        sheets,
        region_origins,
        paletted_origins,
        mip_sprites,
    }
}

struct Phase {
    name: &'static str,
    reps: usize,
    us_per_rep: f64,
    hash: u64,
    bytes: u64,
}

/// Runs `work` once warm, times `reps` runs, then hashes the last output
/// (untimed) and checks it matches the warm run's hash.
fn phase<T>(
    name: &'static str,
    reps: usize,
    mut work: impl FnMut() -> T,
    mut hash: impl FnMut(&T) -> (u64, u64),
) -> Phase {
    let first = work();
    let (want_hash, want_bytes) = hash(&first);
    drop(first);
    let started = Instant::now();
    let mut last = work();
    for _ in 1..reps {
        last = work();
        black_box(&last);
    }
    let elapsed = started.elapsed();
    let (got_hash, got_bytes) = hash(&last);
    assert_eq!(
        (got_hash, got_bytes),
        (want_hash, want_bytes),
        "{name}: output differs across repeats"
    );
    Phase {
        name,
        reps,
        us_per_rep: elapsed.as_secs_f64() * 1e6 / reps as f64,
        hash: got_hash,
        bytes: got_bytes,
    }
}

fn hash_image(image: &Option<atlas_sources::Image>) -> (u64, u64) {
    let mut m = Mixer(0xcbf2_9ce4_8422_2325);
    match image {
        None => m.word(0),
        Some(image) => {
            m.word(1);
            m.image(image);
        }
    }
    (m.0, image.as_ref().map_or(0, |i| i.2.len() as u64))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = Config {
        small: false,
        json: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--small" => cfg.small = true,
            "--json" => cfg.json = true,
            other => {
                eprintln!("unknown argument {other} (usage: [--small] [--json])");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let data = build(&cfg);
    let reps = if cfg.small { 30 } else { 10 };

    let phases = vec![
        phase(
            "atlas_list",
            reps,
            || atlas_sources::list(&data.sources, &data.textures, &mut atlas_sources::unasked),
            |listed: &BTreeMap<String, SpriteOrigin>| {
                let mut m = Mixer(0xcbf2_9ce4_8422_2325);
                let mut count = 0u64;
                for (id, origin) in listed {
                    m.text(id);
                    count += 1;
                    match origin {
                        SpriteOrigin::File(texture) => {
                            m.word(1);
                            m.text(texture);
                        }
                        SpriteOrigin::Region {
                            texture,
                            region,
                            divisor_x,
                            divisor_y,
                        } => {
                            m.word(2);
                            m.text(texture);
                            m.text(&region.sprite);
                            for v in [
                                region.x,
                                region.y,
                                region.width,
                                region.height,
                                *divisor_x,
                                *divisor_y,
                            ] {
                                m.word(v.to_bits());
                            }
                        }
                        SpriteOrigin::Paletted {
                            texture,
                            palette_key,
                            palette,
                        } => {
                            m.word(3);
                            m.text(texture);
                            m.text(palette_key);
                            m.text(palette);
                        }
                        SpriteOrigin::Pixels(image) => {
                            m.word(4);
                            m.image(image);
                        }
                    }
                }
                (m.0, count)
            },
        ),
        phase(
            "atlas_generate_region",
            reps,
            || {
                let load = |id: &str, _: &str| data.sheets.get(id).cloned();
                data.region_origins
                    .iter()
                    .map(|origin| atlas_sources::generate(origin, &load))
                    .collect::<Vec<_>>()
            },
            |images: &Vec<Option<atlas_sources::Image>>| {
                let mut m = Mixer(0xcbf2_9ce4_8422_2325);
                let mut bytes = 0u64;
                for image in images {
                    let (h, b) = hash_image(image);
                    m.word(h);
                    bytes += b;
                }
                (m.0, bytes)
            },
        ),
        phase(
            "atlas_generate_paletted",
            reps,
            || {
                let load = |id: &str, _: &str| data.sheets.get(id).cloned();
                data.paletted_origins
                    .iter()
                    .map(|origin| atlas_sources::generate(origin, &load))
                    .collect::<Vec<_>>()
            },
            |images: &Vec<Option<atlas_sources::Image>>| {
                let mut m = Mixer(0xcbf2_9ce4_8422_2325);
                let mut bytes = 0u64;
                for image in images {
                    let (h, b) = hash_image(image);
                    m.word(h);
                    bytes += b;
                }
                (m.0, bytes)
            },
        ),
        phase(
            "mip_generate",
            reps,
            || {
                data.mip_sprites
                    .iter()
                    .map(|(image, levels, settings)| {
                        mipmap::generate(image.clone(), *levels, *settings)
                    })
                    .collect::<Vec<_>>()
            },
            |chains: &Vec<Vec<mipmap::Image>>| {
                let mut m = Mixer(0xcbf2_9ce4_8422_2325);
                let mut bytes = 0u64;
                for chain in chains {
                    m.word(chain.len() as u64);
                    for level in chain {
                        m.word(u64::from(level.width));
                        m.word(u64::from(level.height));
                        bytes += (level.pixels.len() * 4) as u64;
                        for pixel in &level.pixels {
                            m.word(u64::from(u32::from_le_bytes(*pixel)));
                        }
                    }
                }
                (m.0, bytes)
            },
        ),
    ];

    if cfg.json {
        let rows: Vec<String> = phases
            .iter()
            .map(|p| {
                format!(
                    r#"{{"name":"{}","reps":{},"us_per_rep":{:.3},"hash":"{:016x}","bytes":{}}}"#,
                    p.name, p.reps, p.us_per_rep, p.hash, p.bytes
                )
            })
            .collect();
        println!(
            r#"{{"bench":"sprite_atlas_bench","mode":"{}","seed":{},"phases":[{}]}}"#,
            if cfg.small { "small" } else { "full" },
            SEED,
            rows.join(",")
        );
    } else {
        println!(
            "sprite_atlas_bench mode={}",
            if cfg.small { "small" } else { "full" }
        );
        for p in &phases {
            println!(
                "{:<24} reps={:<3} us/rep={:>10.1} bytes={:<10} hash={:016x}",
                p.name, p.reps, p.us_per_rep, p.bytes, p.hash
            );
        }
    }
}
