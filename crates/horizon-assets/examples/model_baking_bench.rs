//! Deterministic bench for cuboid model baking (`bake_block_model`) over the
//! vanilla 26.3 block models in a resources root.
//!
//! Usage: model_baking_bench [ROOT] [--small] [--json] [--reps N]
//! ROOT contains `assets/minecraft/models/block/*.json` (default:
//! `$HORIZON_TEST_RESOURCES`, else `~/.local/horizon-client/26.3`).
//! `--small` strides to ~256 models. Models are resolved once, untimed; the
//! timed loop re-bakes them under a fixed cycle of blockstate transforms.
//! A separate single pass computes the FNV-1a hash over every baked quad
//! field, which must be identical across runs and base/branch builds.
use horizon_assets::{
    bake::{BlockModelTransform, ModelQuad, bake_block_model},
    model::{CuboidModel, Direction},
    resolve::ModelLibrary,
};
use std::{collections::BTreeMap, hint::black_box, path::PathBuf, time::Instant};

const TRANSFORMS: [([u8; 3], bool); 6] = [
    ([0, 0, 0], false),
    ([0, 1, 0], false),
    ([0, 2, 0], true),
    ([1, 0, 0], false),
    ([0, 3, 0], true),
    ([2, 1, 0], false),
];

fn hash_u64(h: &mut u64, v: u64) {
    let mut x = v;
    for _ in 0..8 {
        *h ^= x & 0xff;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        x >>= 8;
    }
}
fn hash_f32(h: &mut u64, v: f32) {
    hash_u64(h, u64::from(v.to_bits()));
}
fn hash_opt_dir(h: &mut u64, v: Option<Direction>) {
    hash_u64(h, v.map_or(u64::MAX, |d| d as u64));
}
fn hash_quad(h: &mut u64, q: &ModelQuad) {
    for p in &q.positions {
        for c in p {
            hash_f32(h, *c);
        }
    }
    for uv in &q.uv {
        for c in uv {
            hash_f32(h, *c);
        }
    }
    hash_u64(h, q.facing as u64);
    hash_opt_dir(h, q.cull);
    for b in q.material.sprite.as_bytes() {
        *h ^= u64::from(*b);
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash_u64(h, u64::from(q.material.force_translucent));
    hash_u64(h, q.tint_index as u64);
    hash_opt_dir(h, q.shade_direction_override);
    hash_u64(h, u64::from(q.light_emission));
    hash_u64(h, u64::from(q.light[0]));
    hash_u64(h, u64::from(q.light[1]));
    hash_u64(h, q.color.map_or(u64::MAX, |c| c as u64));
    hash_u64(h, q.ambient_occlusion.map_or(2, u64::from));
    hash_u64(h, q.render_type.map_or(u64::MAX, |r| r as u64));
    hash_u64(h, u64::from(q.shade));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut root: Option<PathBuf> = None;
    let mut small = false;
    let mut json = false;
    let mut reps: Option<usize> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--small" => small = true,
            "--json" => json = true,
            "--reps" => {
                i += 1;
                reps = Some(args.get(i).ok_or("--reps needs a value")?.parse()?);
            }
            other if other.starts_with("--reps=") => {
                reps = Some(other["--reps=".len()..].parse()?);
            }
            other => root = Some(PathBuf::from(other)),
        }
        i += 1;
    }
    let root = root
        .or_else(|| std::env::var_os("HORIZON_TEST_RESOURCES").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/horizon-client/26.3")
        });
    let reps = reps.unwrap_or(20);
    if reps == 0 {
        return Err("--reps must be positive".into());
    }

    // Load and resolve every block model once (untimed setup).
    let models_dir = root.join("assets/minecraft/models/block");
    let mut names: Vec<String> = Vec::new();
    let mut raw: BTreeMap<String, CuboidModel> = BTreeMap::new();
    let mut decode_errors = 0usize;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&models_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    entries.sort_by_key(|p| p.file_name().unwrap_or_default().to_os_string());
    for path in &entries {
        let stem = path.file_stem().unwrap().to_string_lossy();
        let name = format!("minecraft:block/{stem}");
        match std::fs::read_to_string(path).map(|t| CuboidModel::from_json(&t)) {
            Ok(Ok(model)) => {
                names.push(name.clone());
                raw.insert(name, model);
            }
            _ => decode_errors += 1,
        }
    }
    let total_models = names.len();
    let library = ModelLibrary::new(raw)?;
    // Deterministic stride for --small: every kth model, ~256 of them.
    let stride = if small && total_models > 256 {
        total_models.div_ceil(256)
    } else {
        1
    };
    let selected: Vec<&String> = names.iter().step_by(stride).collect();
    let mut resolved = Vec::with_capacity(selected.len());
    let mut resolve_errors = 0usize;
    for name in &selected {
        match library.resolve(name) {
            Ok(model) => resolved.push(model),
            Err(_) => resolve_errors += 1,
        }
    }

    // Timed loop: bake every resolved model `reps` times under cycled
    // blockstate transforms. Only a cheap per-quad checksum of the first
    // vertex is accumulated so the baking cannot be optimized away.
    let transforms: Vec<BlockModelTransform> = TRANSFORMS
        .iter()
        .map(|(turns, lock)| BlockModelTransform::new(*turns, *lock))
        .collect();
    let mut checksum: u64 = 0;
    let mut quads_per_rep: usize = 0;
    let mut bake_errors = 0usize;
    let start = Instant::now();
    for rep in 0..reps {
        for (index, model) in resolved.iter().enumerate() {
            let transform = transforms[(index + rep) % transforms.len()];
            match bake_block_model(model, transform) {
                Ok(quads) => {
                    if rep == 0 {
                        quads_per_rep += quads.len();
                    }
                    for q in &quads {
                        checksum ^= u64::from(q.positions[0][0].to_bits());
                    }
                    black_box(&quads);
                }
                Err(_) => {
                    if rep == 0 {
                        bake_errors += 1;
                    }
                }
            }
        }
    }
    let elapsed = start.elapsed();
    black_box(checksum);

    // Untimed full-hash pass over the same bake sequence as rep 0
    // transforms applied to every model index (rep-0 cycle positions).
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut hash_errors = 0usize;
    for (index, model) in resolved.iter().enumerate() {
        let transform = transforms[index % transforms.len()];
        match bake_block_model(model, transform) {
            Ok(quads) => {
                hash_u64(&mut hash, quads.len() as u64);
                for q in &quads {
                    hash_quad(&mut hash, q);
                }
            }
            Err(_) => hash_errors += 1,
        }
    }

    let ms = elapsed.as_secs_f64() * 1000.0;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "mode": if small { "small" } else { "full" },
                "root": root.display().to_string(),
                "models": total_models,
                "resolved": resolved.len(),
                "decode_errors": decode_errors,
                "resolve_errors": resolve_errors,
                "bake_errors": bake_errors,
                "hash_errors": hash_errors,
                "quads_per_rep": quads_per_rep,
                "reps": reps,
                "ms": ms,
                "checksum": format!("{checksum:016x}"),
                "hash": format!("{hash:016x}"),
            })
        );
    } else {
        println!(
            "mode={} root={} models={} resolved={} decode_errors={} resolve_errors={} bake_errors={} quads_per_rep={} reps={} ms={ms:.3} checksum={checksum:016x} hash={hash:016x}",
            if small { "small" } else { "full" },
            root.display(),
            total_models,
            resolved.len(),
            decode_errors,
            resolve_errors,
            bake_errors,
            quads_per_rep,
            reps,
        );
    }
    Ok(())
}
