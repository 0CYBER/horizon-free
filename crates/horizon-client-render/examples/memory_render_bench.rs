//! Retained memory of client-render asset loading, on generated files only
//! (no game data, GPU, display or full client): pack discovery, pack overlay
//! build, parsed/baked model library, sprite atlas insertion + finish,
//! metadata-only sprites, and CPU prepared-texture mip chains. Each phase
//! reports live heap before/retained/after-drop, peak live heap during the
//! phase, gross allocation calls+bytes during the phase (example-local
//! counting allocator; the /proc sampler's own allocations are measured
//! and subtracted back out), and VmRSS/VmHWM from /proc/self/status. A
//! deterministic FNV-1a hash is computed twice in the same process; a
//! mismatch exits nonzero. It covers each phase's input/retained data,
//! except the prepared-texture phase, whose internals have no accessor:
//! there the hash covers the input atlas plus mip chains independently
//! regenerated through the public `mipmap::generate`, so downsampling
//! changes are visible but `PreparedTextures` wiring changes are not.
//! Memory numbers are never hashed (they legitimately differ between the
//! two passes, e.g. overlay cache hits).
//!
//! Why here and not in horizon-client's resource_memory.rs: that bench
//! needs a prepared RESOURCES root (and optionally a GAME_DIR), loads the
//! whole client-lib pipeline (items, recipes, terrain, ...), prints
//! wall-clock load/lookup times, has no data hash oracle, no alloc counts
//! and no JSON, and reads RSS by spawning `ps`. It answers "what does the
//! full game keep" well; this answers "what does render asset loading keep
//! for a pack of N models/sprites" reproducibly in CI with --small.
//! Tradeoff: horizon-client-render still pulls wgpu and friends, but
//! avoids the horizon-client-lib build and any game-data fixture.
//!
//! Uncovered: meshing retained tables (MeshTables needs registry-backed
//! Assets/BlockFacts, which a synthetic PNG/model root cannot supply) and
//! GPU upload/device buffers (PreparedTextures CPU chains are covered).
//!
//! Usage: memory_render_bench [--small] [--scale N] [--json]
//!                             [--dir PATH] [--keep]
//! Exit codes: 0 ok, 2 usage/hash-mismatch, other panics are bugs.

use horizon_client_render::{
    gfx::PreparedTextures, model_library::ParsedModels, packs, resource_source::ResourceSource,
    sprites::Sprites,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
};

// ---------------------------------------------------------------- allocator
struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static PHASE_PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOC_CALLS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
// SAFETY: forwards to the system allocator, only counting sizes. Gross
// ALLOC_BYTES counts requested bytes on alloc and on realloc; it measures
// churn, not live heap (LIVE/PEAK do that).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            ALLOC_CALLS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
            let now = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(now, Relaxed);
            PHASE_PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new) };
        if !p.is_null() {
            ALLOC_CALLS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(new as u64, Relaxed);
            if new >= layout.size() {
                let d = new - layout.size();
                let now = LIVE.fetch_add(d, Relaxed) + d;
                PEAK.fetch_max(now, Relaxed);
                PHASE_PEAK.fetch_max(now, Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new, Relaxed);
            }
        }
        p
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

// -------------------------------------------------------------------- hashes
struct Fnv(u64);
impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        let mut h = self.0;
        for &x in b {
            h = (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3);
        }
        self.0 = h;
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }
    fn str(&mut self, s: &str) {
        self.usize(s.len());
        self.bytes(s.as_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.u64(u64::from(v.to_bits()));
    }
    fn done(&self) -> u64 {
        self.0
    }
}

// ---------------------------------------------------------------- snapshots
#[derive(Clone, Copy)]
struct Snap {
    live: usize,
    peak: usize,
    calls: u64,
    bytes: u64,
    rss_kb: u64,
    hwm_kb: u64,
}
#[derive(Clone, Copy)]
struct Start {
    live: usize,
    calls: u64,
    bytes: u64,
}
fn proc_mem_kb() -> (u64, u64) {
    let (mut rss, mut hwm) = (0u64, 0u64);
    if let Ok(text) = fs::read_to_string("/proc/self/status") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                rss = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                hwm = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
        }
    }
    (rss, hwm)
}
fn phase_start() -> Start {
    let live = LIVE.load(Relaxed);
    PHASE_PEAK.store(live, Relaxed);
    Start {
        live,
        calls: ALLOC_CALLS.load(Relaxed),
        bytes: ALLOC_BYTES.load(Relaxed),
    }
}
fn heap_snap() -> Snap {
    Snap {
        live: LIVE.load(Relaxed),
        peak: PHASE_PEAK.load(Relaxed),
        calls: ALLOC_CALLS.load(Relaxed),
        bytes: ALLOC_BYTES.load(Relaxed),
        rss_kb: 0,
        hwm_kb: 0,
    }
}
/// Heap counters captured before the /proc read, returned with the RSS
/// values it found, plus a second heap snapshot taken right after it so
/// callers can subtract the sampler's own allocations from phase totals.
/// The second snapshot is also the correct `end` for phases that retain
/// their object into the next phase (no drop between the two reads).
fn retained_snap() -> (Snap, Snap) {
    let ret = heap_snap();
    let (rss_kb, hwm_kb) = proc_mem_kb();
    let with_rss = Snap {
        rss_kb,
        hwm_kb,
        ..ret
    };
    (with_rss, heap_snap())
}

struct Phase {
    name: String,
    note: String,
    items: u64,
    hash: u64,
    live_before: usize,
    live_retained: usize,
    peak_retained: usize,
    live_after_drop: usize,
    alloc_calls: u64,
    alloc_bytes: u64,
    rss_kb: u64,
    hwm_kb: u64,
}
fn record(
    phases: &mut Vec<Phase>,
    overall: &mut Fnv,
    name: &str,
    note: String,
    st: Start,
    retained: Snap,
    sampler_post: Snap,
    end: Snap,
    items: u64,
    hash: u64,
) {
    overall.str(name);
    overall.u64(hash);
    overall.u64(items);
    // `retained` holds heap counters from before its /proc read and
    // `sampler_post` from right after it; their difference is exactly the
    // sampler's allocations, which are not phase work.
    let sampler_calls = sampler_post.calls.wrapping_sub(retained.calls);
    let sampler_bytes = sampler_post.bytes.wrapping_sub(retained.bytes);
    phases.push(Phase {
        name: name.to_owned(),
        note,
        items,
        hash,
        live_before: st.live,
        live_retained: retained.live,
        peak_retained: retained.peak,
        live_after_drop: end.live,
        alloc_calls: end.calls.wrapping_sub(st.calls).wrapping_sub(sampler_calls),
        alloc_bytes: end.bytes.wrapping_sub(st.bytes).wrapping_sub(sampler_bytes),
        rss_kb: retained.rss_kb,
        hwm_kb: retained.hwm_kb,
    });
}

// ------------------------------------------------------------- synthetic data
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}
fn png(noise: &mut Noise, side: u32, frames: u32, alpha: bool) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, side, side * frames);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut pixels = Vec::with_capacity((side * side * frames * 4) as usize);
        let mut colour = [0u8; 4];
        for i in 0..side * side * frames {
            if i % 3 == 0 {
                let n = noise.next();
                colour = [n as u8, (n >> 8) as u8, (n >> 16) as u8, 255];
                if alpha && n >> 40 & 3 == 0 {
                    colour[3] = 0;
                }
            }
            pixels.extend_from_slice(&colour);
        }
        writer.write_image_data(&pixels).unwrap();
    }
    out
}
const META: &[u8] =
    b"{\"pack\":{\"description\":\"bench\",\"min_format\":[69,0],\"max_format\":[999,0]}}";
const ANIM_META: &[u8] = b"{\"animation\":{\"frametime\":2}}";
const ATLAS: &[u8] =
    b"{\"sources\":[{\"type\":\"directory\",\"source\":\"block\",\"prefix\":\"block/\"}]}";

fn write_file(root: &Path, name: &str, bytes: &[u8]) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
fn model_json(i: usize) -> Vec<u8> {
    let texture = format!("minecraft:block/b{i}");
    let height = 4 + (i % 4) * 4;
    serde_json::json!({
        "textures": { "all": texture },
        "elements": [{
            "from": [0, 0, 0], "to": [16, height, 16],
            "faces": {
                "north": { "texture": "#all", "uv": [0, 0, 16, 16] },
                "up": { "texture": "#all" }
            }
        }]
    })
    .to_string()
    .into_bytes()
}
struct Fixture {
    tiny_root: PathBuf,
    vanilla_root: PathBuf,
    packs_dir: PathBuf,
    cache_dir: PathBuf,
    tiny_sprites: Vec<String>,
    tiny_models: Vec<String>,
    many_sprites: Vec<String>,
    many_models: Vec<String>,
}
fn generate_root(
    root: &Path,
    count: usize,
    animated_every: usize,
    noise: &mut Noise,
) -> (Vec<String>, Vec<String>) {
    let (mut sprites, mut models) = (Vec::new(), Vec::new());
    for i in 0..count {
        let name = format!("minecraft:block/b{i}");
        sprites.push(name.clone());
        models.push(name.clone());
        let animated = animated_every > 0 && i % animated_every == 0;
        let frames = if animated { 8 } else { 1 };
        write_file(
            root,
            &format!("assets/minecraft/textures/block/b{i}.png"),
            &png(noise, 16, frames, i % 7 == 0),
        );
        if animated {
            write_file(
                root,
                &format!("assets/minecraft/textures/block/b{i}.png.mcmeta"),
                ANIM_META,
            );
        }
        write_file(
            root,
            &format!("assets/minecraft/models/block/b{i}.json"),
            &model_json(i),
        );
    }
    write_file(root, "assets/minecraft/atlases/blocks.json", ATLAS);
    write_file(root, "pack.mcmeta", META);
    (sprites, models)
}
fn generate_packs(packs_dir: &Path, override_count: usize, noise: &mut Noise) {
    for pack in ["alpha", "beta"] {
        let root = packs_dir.join(pack);
        write_file(&root, "pack.mcmeta", META);
        write_file(
            &root,
            &format!("assets/minecraft/lang/{pack}.txt"),
            b"bench pack\n",
        );
        for i in 0..override_count {
            write_file(
                &root,
                &format!("assets/minecraft/textures/block/b{i}.png"),
                &png(noise, 16, 1, false),
            );
        }
    }
}
fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_dir() => collect_files(&path, out),
            Ok(_) => out.push(path),
            Err(_) => {}
        }
    }
}
fn hash_tree_files(label: &str, root: &Path, h: &mut Fnv) -> (u64, u64) {
    h.str(label);
    let mut files = Vec::new();
    collect_files(root, &mut files);
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 8192];
    for path in &files {
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        h.str(&rel);
        let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        h.u64(size);
        total += size;
        if let Ok(mut f) = fs::File::open(path) {
            loop {
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => h.bytes(&buf[..n]),
                    Err(_) => break,
                }
            }
        }
    }
    (files.len() as u64, total)
}
fn hash_listing(root: &Path, h: &mut Fnv) -> u64 {
    // Stream the walk (sorting only each directory's entries, as
    // `collect_files` does) instead of holding a PathBuf for every file at
    // once, so the oracle does not allocate a whole-tree listing.
    fn walk(dir: &Path, root: &Path, h: &mut Fnv, count: &mut u64) {
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            match fs::symlink_metadata(&path) {
                Ok(m) if m.file_type().is_dir() => walk(&path, root, h, count),
                Ok(_) => {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    h.str(&rel);
                    h.u64(fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
                    *count += 1;
                }
                Err(_) => {}
            }
        }
    }
    let mut count = 0u64;
    walk(root, root, h, &mut count);
    count
}

// -------------------------------------------------------------- phase hashes
fn hash_neoforge_data(data: Option<horizon_assets::model::NeoforgeData>, h: &mut Fnv) {
    match data {
        None => h.u64(0),
        Some(d) => {
            h.u64(1);
            for v in [d.block_light, d.sky_light] {
                match v {
                    None => h.u64(0),
                    Some(x) => {
                        h.u64(1);
                        h.u64(u64::from(x));
                    }
                }
            }
            match d.color {
                None => h.u64(0),
                Some(c) => {
                    h.u64(1);
                    h.u64(c as u64);
                }
            }
            match d.ambient_occlusion {
                None => h.u64(0),
                Some(b) => {
                    h.u64(1);
                    h.u64(u64::from(b));
                }
            }
        }
    }
}
fn hash_library(
    library: &horizon_assets::resolve::ModelLibrary,
    names: &[String],
    h: &mut Fnv,
) -> (u64, u64) {
    let (mut ok, mut elems) = (0u64, 0u64);
    for name in names {
        h.str(name);
        match library.resolve(name) {
            Err(_) => h.u64(0),
            Ok(m) => {
                ok += 1;
                h.u64(1);
                h.u64(u64::from(m.ambient_occlusion));
                h.u64(match m.gui_light {
                    horizon_assets::model::GuiLight::Front => 0,
                    horizon_assets::model::GuiLight::Side => 1,
                });
                for ctx in &m.display.contexts {
                    match ctx {
                        horizon_assets::model::DisplayTransform::Inherit => h.u64(0),
                        horizon_assets::model::DisplayTransform::Explicit(None) => h.u64(1),
                        horizon_assets::model::DisplayTransform::Explicit(Some(t)) => {
                            h.u64(2);
                            for v in t
                                .rotation
                                .iter()
                                .chain(t.translation.iter())
                                .chain(t.scale.iter())
                            {
                                h.f32(*v);
                            }
                        }
                    }
                }
                match &m.render_type {
                    None => h.u64(0),
                    Some(s) => {
                        h.u64(1);
                        h.str(s);
                    }
                }
                h.usize(m.unresolved_textures.len());
                for name in &m.unresolved_textures {
                    h.str(name);
                }
                match &m.transform {
                    None => h.u64(0),
                    Some(t) => {
                        h.u64(1);
                        h.u64(u64::from(t.is_identity()));
                        for row in &t.rows {
                            for v in row {
                                h.f32(*v);
                            }
                        }
                    }
                }
                h.u64(u64::from(m.uses_item_generator()));
                match m.loader() {
                    None => h.u64(0),
                    Some(horizon_assets::resolve::ResolvedLoader::Composite(children)) => {
                        h.u64(1);
                        h.usize(children.len());
                    }
                    Some(horizon_assets::resolve::ResolvedLoader::Obj {
                        model,
                        flip_v,
                        shade,
                        hidden,
                    }) => {
                        h.u64(2);
                        h.u64(u64::from(model.is_some()));
                        h.u64(u64::from(*flip_v));
                        h.u64(u64::from(*shade));
                        h.usize(hidden.len());
                        for name in hidden {
                            h.str(name);
                        }
                    }
                    Some(horizon_assets::resolve::ResolvedLoader::Empty) => h.u64(3),
                    Some(horizon_assets::resolve::ResolvedLoader::Registered(quads)) => {
                        h.u64(4);
                        h.usize(quads.len());
                    }
                }
                for (slot, mat) in &m.textures {
                    h.str(slot);
                    h.str(&mat.sprite);
                    h.u64(u64::from(mat.force_translucent));
                }
                elems += m.elements().len() as u64;
                for el in m.elements() {
                    match el {
                        None => h.u64(0),
                        Some(e) => {
                            h.u64(1);
                            for v in e.from.iter().chain(e.to.iter()) {
                                h.f32(*v);
                            }
                            h.u64(u64::from(e.light_emission));
                            match e.shade_direction_override {
                                None => h.u64(0),
                                Some(dir) => {
                                    h.u64(1);
                                    h.str(dir.name());
                                }
                            }
                            match &e.rotation {
                                None => h.u64(0),
                                Some(r) => {
                                    h.u64(1);
                                    for v in r.origin {
                                        h.f32(v);
                                    }
                                    h.u64(u64::from(r.rescale));
                                    match &r.value {
                                        horizon_assets::model::RotationValue::SingleAxis {
                                            axis,
                                            angle,
                                        } => {
                                            h.u64(0);
                                            h.u64(match axis {
                                                horizon_assets::model::Axis::X => 0,
                                                horizon_assets::model::Axis::Y => 1,
                                                horizon_assets::model::Axis::Z => 2,
                                            });
                                            h.f32(*angle);
                                        }
                                        horizon_assets::model::RotationValue::EulerXyz(angles) => {
                                            h.u64(1);
                                            for v in angles {
                                                h.f32(*v);
                                            }
                                        }
                                    }
                                }
                            }
                            hash_neoforge_data(e.neoforge_data, h);
                            h.u64(e.faces.len() as u64);
                            for (dir, face) in &e.faces {
                                h.str(dir.name());
                                match face {
                                    None => h.u64(0),
                                    Some(f) => {
                                        h.u64(1);
                                        h.str(&f.texture);
                                        h.u64(f.tint_index as i64 as u64);
                                        h.u64(u64::from(f.rotation));
                                        match f.cull {
                                            None => h.u64(0),
                                            Some(dir) => {
                                                h.u64(1);
                                                h.str(dir.name());
                                            }
                                        }
                                        match f.light_emission {
                                            None => h.u64(0),
                                            Some(v) => {
                                                h.u64(1);
                                                h.u64(u64::from(v));
                                            }
                                        }
                                        hash_neoforge_data(f.neoforge_data, h);
                                        match f.uv {
                                            None => h.u64(u64::MAX),
                                            Some(uv) => {
                                                for v in uv {
                                                    h.f32(v);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    (ok, elems)
}
fn hash_sprites(sprites: &Sprites, include_pixels: bool, h: &mut Fnv) -> u64 {
    h.u64(u64::from(sprites.size));
    h.u64(u64::from(sprites.minimum_size));
    h.usize(sprites.pixels.len());
    h.usize(sprites.layers.len());
    for (name, layer) in &sprites.layers {
        h.str(name);
        h.u64(u64::from(*layer));
    }
    h.usize(sprites.animations.len());
    for anim in &sprites.animations {
        h.u64(u64::from(anim.layer));
        for tick in [0u64, 1, 5, 17, 64] {
            let b = anim.blend(tick);
            h.usize(b.frame);
            h.usize(b.next);
            h.u64(u64::from(b.millis));
        }
    }
    for (key, vec) in [
        ("opaque", &sprites.opaque),
        ("translucent", &sprites.translucent),
    ] {
        h.str(key);
        h.usize(vec.len());
        for v in vec {
            h.u64(u64::from(*v));
        }
    }
    h.usize(sprites.mips.len());
    h.usize(sprites.oversized_pixels.len());
    for (side, bytes) in &sprites.oversized_pixels {
        h.u64(u64::from(*side));
        h.usize(bytes.len());
        if include_pixels {
            h.bytes(bytes);
        }
    }
    h.usize(sprites.normals.len());
    h.usize(sprites.specular.len());
    if include_pixels {
        for chunk in sprites.pixels.chunks(8192) {
            h.bytes(chunk);
        }
    }
    sprites.count() as u64
}

/// Inserts every name and reports how many requested sprites share a
/// retained layer with another name: identical still textures dedupe by
/// design, and past the renderer's layer limit (`sprites::max_layers`)
/// further names share the missing-texture layer instead of their own.
/// The returned counts let the phase note state both numbers rather than
/// silently counting substitutions as retained sprites.
fn insert_all(sprites: &mut Sprites, names: &[String], what: &str) -> (usize, usize) {
    for name in names {
        sprites
            .insert(name)
            .unwrap_or_else(|e| panic!("{what} sprite insert failed for {name}: {e:?}"));
    }
    let distinct: std::collections::HashSet<u32> = sprites.layers.values().copied().collect();
    (names.len(), names.len().saturating_sub(distinct.len()))
}
fn layer_note(requested: usize, shared: usize, retained: u64) -> String {
    if shared == 0 {
        format!("requested {requested} sprites; {retained} retained layers")
    } else {
        format!(
            "requested {requested} sprites; {retained} retained layers; {shared} names share a layer (still-texture dedupe or layer-limit substitution)"
        )
    }
}
/// Hashes mip chains regenerated from the finished atlas through the
/// public `mipmap::generate`, mirroring `gfx::mip_chain_layers`' per-layer
/// settings handling. `PreparedTextures` exposes no accessor for its
/// chains, so this verifies the downsampling algorithm and its inputs,
/// not the prepared struct's internal wiring.
fn hash_mip_outputs(sprites: &Sprites, h: &mut Fnv) {
    use horizon_client_render::mipmap::{Image, Settings, generate};
    let size = sprites.size;
    let layer_bytes = (size * size * 4) as usize;
    let below = size.trailing_zeros();
    h.u64(u64::from(below));
    h.usize(sprites.mips.len());
    for (idx, layer) in sprites.pixels.chunks_exact(layer_bytes).enumerate() {
        let base = Image {
            width: size,
            height: size,
            pixels: layer.as_chunks::<4>().0.to_vec(),
        };
        let s = sprites.mips.get(idx).copied().unwrap_or_default();
        let has_transparent = s.has_transparent || base.pixels.iter().any(|p| p[3] == 0);
        let images = generate(
            base,
            below,
            Settings {
                has_transparent,
                ..s
            },
        );
        h.usize(images.len());
        for img in &images {
            h.u64(u64::from(img.width));
            h.u64(u64::from(img.height));
            for px in &img.pixels {
                h.bytes(px);
            }
        }
    }
}

// ------------------------------------------------------------------- workload
fn run_workload(fx: &Fixture) -> (Vec<Phase>, u64) {
    let mut phases: Vec<Phase> = Vec::new();
    let mut overall = Fnv::new();

    // baseline
    {
        let st = phase_start();
        let (s, post) = retained_snap();
        let mut h = Fnv::new();
        h.str("baseline");
        record(
            &mut phases,
            &mut overall,
            "baseline",
            String::new(),
            st,
            s,
            post,
            post,
            0,
            h.done(),
        );
    }

    // pack discovery: Vec<Pack> retained into the next phase
    let packs_vec;
    {
        let st = phase_start();
        packs_vec = packs::folder(&fx.packs_dir, packs::RESOURCE_FORMAT);
        let mut h = Fnv::new();
        for p in &packs_vec {
            h.str(&p.id);
            h.u64(u64::from(p.compatible));
            h.usize(p.overlays.len());
            for o in &p.overlays {
                h.str(o);
            }
        }
        let (s, post) = retained_snap();
        record(
            &mut phases,
            &mut overall,
            "pack_discovery",
            "retained for overlay phase".to_owned(),
            st,
            s,
            post,
            post,
            packs_vec.len() as u64,
            h.done(),
        );
    }

    // pack overlay: builds/copies the layered root under the cache dir
    let overlay_root;
    {
        let st = phase_start();
        overlay_root = packs::resource_root(&fx.vanilla_root, &packs_vec, &fx.cache_dir)
            .expect("resource_root overlay build");
        // Snapshot before the oracle walk so listing allocations are not
        // reported as overlay-build gross/peak; `record` uses `post` as the
        // alloc end, so hashing after this point is outside the phase.
        let (s, post) = retained_snap();
        let mut h = Fnv::new();
        let n = hash_listing(&overlay_root, &mut h);
        record(
            &mut phases,
            &mut overall,
            "pack_overlay_build",
            "retained for model/sprite phases".to_owned(),
            st,
            s,
            post,
            post,
            n,
            h.done(),
        );
    }
    drop(packs_vec);

    // tiny models: parse + block library + resolve
    {
        let st = phase_start();
        let source = ResourceSource::directory(fx.tiny_root.clone());
        let parsed = ParsedModels::load(&source);
        let library = parsed
            .block_library(&source, fx.tiny_models.clone())
            .expect("tiny block library");
        let mut h = Fnv::new();
        let (ok, elems) = hash_library(&library, &fx.tiny_models, &mut h);
        h.u64(ok);
        h.u64(elems);
        let (s, post) = retained_snap();
        drop(library);
        drop(parsed);
        let e = heap_snap();
        record(
            &mut phases,
            &mut overall,
            "models_tiny_parse_library_resolve",
            String::new(),
            st,
            s,
            post,
            e,
            fx.tiny_models.len() as u64,
            h.done(),
        );
    }

    // many models over the overlay root
    {
        let st = phase_start();
        let source = ResourceSource::directory(overlay_root.clone());
        let parsed = ParsedModels::load(&source);
        let library = parsed
            .block_library(&source, fx.many_models.clone())
            .expect("many block library");
        let mut h = Fnv::new();
        let (ok, elems) = hash_library(&library, &fx.many_models, &mut h);
        h.u64(ok);
        h.u64(elems);
        let (s, post) = retained_snap();
        drop(library);
        drop(parsed);
        let e = heap_snap();
        record(
            &mut phases,
            &mut overall,
            "models_many_parse_library_resolve",
            "over pack overlay".to_owned(),
            st,
            s,
            post,
            e,
            fx.many_models.len() as u64,
            h.done(),
        );
    }

    // tiny sprites: insert + finish (atlas pixels retained)
    {
        let st = phase_start();
        let source = ResourceSource::directory(fx.tiny_root.clone());
        let mut sprites = Sprites::new(source);
        let (requested, shared) = insert_all(&mut sprites, &fx.tiny_sprites, "tiny");
        sprites.finish();
        let mut h = Fnv::new();
        let items = hash_sprites(&sprites, true, &mut h);
        let (s, post) = retained_snap();
        let note = layer_note(requested, shared, items);
        drop(sprites);
        let e = heap_snap();
        record(
            &mut phases,
            &mut overall,
            "sprites_tiny_finish",
            note,
            st,
            s,
            post,
            e,
            items,
            h.done(),
        );
    }

    // many sprites over the overlay root: insert + finish
    {
        let st = phase_start();
        let source = ResourceSource::directory(overlay_root.clone());
        let mut sprites = Sprites::new(source);
        let (requested, shared) = insert_all(&mut sprites, &fx.many_sprites, "many");
        sprites.finish();
        let mut h = Fnv::new();
        let items = hash_sprites(&sprites, true, &mut h);
        let (s, post) = retained_snap();
        let mut note = layer_note(requested, shared, items);
        note.push_str("; over pack overlay");
        drop(sprites);
        let e = heap_snap();
        record(
            &mut phases,
            &mut overall,
            "sprites_many_finish",
            note,
            st,
            s,
            post,
            e,
            items,
            h.done(),
        );
    }

    // metadata-only sprites: layer map + retained native frames, no atlas pixels
    {
        let st = phase_start();
        let source = ResourceSource::directory(overlay_root.clone());
        let mut sprites = Sprites::new(source);
        let (requested, shared) = insert_all(&mut sprites, &fx.many_sprites, "metadata-only");
        sprites.finish_without_pixels();
        let mut h = Fnv::new();
        let items = hash_sprites(&sprites, false, &mut h);
        let (s, post) = retained_snap();
        let mut note = layer_note(requested, shared, items);
        note.push_str("; finish_without_pixels");
        drop(sprites);
        let e = heap_snap();
        record(
            &mut phases,
            &mut overall,
            "sprites_many_metadata_only",
            note,
            st,
            s,
            post,
            e,
            items,
            h.done(),
        );
    }

    // CPU prepared mip chains from a finished many-sprite atlas. The atlas
    // is built and finished before the phase starts, so this row measures
    // mip preparation (plus hashing) only, not atlas construction.
    {
        let source = ResourceSource::directory(overlay_root.clone());
        let mut sprites = Sprites::new(source);
        let (requested, shared) = insert_all(&mut sprites, &fx.many_sprites, "prepared");
        sprites.finish();
        // Hash the input atlas and the regenerated mip chains before the
        // phase starts: regeneration allocates like `PreparedTextures::new`
        // itself, so doing it between `phase_start` and `retained_snap`
        // would report oracle allocations as measured mip-preparation work.
        let mut h = Fnv::new();
        let items = hash_sprites(&sprites, true, &mut h);
        hash_mip_outputs(&sprites, &mut h);
        let border = vec![255u8; (sprites.size * sprites.size * 4) as usize];
        let st = phase_start();
        let prepared = PreparedTextures::new(
            &sprites.pixels,
            sprites.size,
            sprites.mips.len() as u32,
            &sprites.mips,
            (&border, sprites.size),
        );
        drop(border);
        let (s, post) = retained_snap();
        let mut note = layer_note(requested, shared, items);
        note.push_str(
            "; baseline after atlas finish; hash = input atlas + regenerated mip outputs (prepared internals opaque)",
        );
        drop(prepared);
        drop(sprites);
        let e = heap_snap();
        record(
            &mut phases,
            &mut overall,
            "texture_mips_prepared",
            note,
            st,
            s,
            post,
            e,
            items,
            h.done(),
        );
    }

    drop(overlay_root);
    {
        let st = phase_start();
        let (s, post) = retained_snap();
        let mut h = Fnv::new();
        h.str("done");
        record(
            &mut phases,
            &mut overall,
            "done",
            String::new(),
            st,
            s,
            post,
            post,
            0,
            h.done(),
        );
    }
    (phases, overall.done())
}

// --------------------------------------------------------------------- output
fn mb(bytes: usize) -> f64 {
    bytes as f64 / 1048576.0
}
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
fn sizes_json() -> Vec<(String, usize)> {
    use horizon_assets::{
        model::CuboidModel,
        resolve::{ModelLibrary, ResolvedCuboidModel},
    };
    vec![
        ("String".into(), std::mem::size_of::<String>()),
        ("Vec<u8>".into(), std::mem::size_of::<Vec<u8>>()),
        ("(String,u32)".into(), std::mem::size_of::<(String, u32)>()),
        (
            "SpriteAnimation".into(),
            std::mem::size_of::<horizon_client_render::sprites::SpriteAnimation>(),
        ),
        ("Pack".into(), std::mem::size_of::<packs::Pack>()),
        ("ParsedModels".into(), std::mem::size_of::<ParsedModels>()),
        (
            "PreparedTextures".into(),
            std::mem::size_of::<PreparedTextures>(),
        ),
        ("ModelLibrary".into(), std::mem::size_of::<ModelLibrary>()),
        ("CuboidModel".into(), std::mem::size_of::<CuboidModel>()),
        (
            "ResolvedCuboidModel".into(),
            std::mem::size_of::<ResolvedCuboidModel>(),
        ),
        (
            "BTreeMap<String,u32>".into(),
            std::mem::size_of::<BTreeMap<String, u32>>(),
        ),
    ]
}
const UNCOVERED: &[&str] = &[
    "meshing retained tables (MeshTables/Mesher): needs registry-backed Assets/BlockFacts fixture, not constructible from a synthetic PNG/model root",
    "GPU upload and device buffers: no adapter in this bench; CPU PreparedTextures mip chains are covered",
];

fn print_table(phases: &[Phase], overall_hash: u64, small: bool, scale: usize) {
    println!(
        "memory_render_bench small={small} scale={scale} overall_hash={overall_hash:016x} global_peak_heap_mb={:.2} live_mb={:.2}",
        mb(PEAK.load(Relaxed)),
        mb(LIVE.load(Relaxed))
    );
    println!(
        "| phase | items | hash | live_before MB | retained MB | retained delta MB | peak delta MB | live after drop MB | alloc calls | alloc bytes MB | VmRSS kB | VmHWM kB |"
    );
    println!("|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for p in phases {
        println!(
            "| {} | {} | {:016x} | {:.2} | {:.2} | {:+.2} | {:+.2} | {:.2} | {} | {:.2} | {} | {} |",
            p.name,
            p.items,
            p.hash,
            mb(p.live_before),
            mb(p.live_retained),
            mb(p.live_retained) - mb(p.live_before),
            mb(p.peak_retained) - mb(p.live_before),
            mb(p.live_after_drop),
            p.alloc_calls,
            p.alloc_bytes as f64 / 1048576.0,
            p.rss_kb,
            p.hwm_kb,
        );
    }
    let mut ranking: Vec<&Phase> = phases.iter().collect();
    ranking.sort_by(|a, b| {
        let da = a.live_retained as i64 - a.live_before as i64;
        let db = b.live_retained as i64 - b.live_before as i64;
        db.cmp(&da)
    });
    println!();
    println!("ranking_by_retained_delta:");
    for (i, p) in ranking.iter().enumerate() {
        println!(
            "{}. {} {:+.2} MB",
            i + 1,
            p.name,
            mb(p.live_retained) - mb(p.live_before)
        );
    }
    println!();
    println!("size_of:");
    for (name, size) in sizes_json() {
        println!("{name}={size}");
    }
    println!();
    println!("uncovered:");
    for u in UNCOVERED {
        println!("- {u}");
    }
}
fn print_json(phases: &[Phase], overall_hash: u64, small: bool, scale: usize) {
    let mut ranking_names: Vec<&str> = phases.iter().map(|p| p.name.as_str()).collect();
    ranking_names.sort_by(|a, b| {
        let da = phases
            .iter()
            .find(|p| p.name == *a)
            .map(|p| p.live_retained as i64 - p.live_before as i64)
            .unwrap_or(0);
        let db = phases
            .iter()
            .find(|p| p.name == *b)
            .map(|p| p.live_retained as i64 - p.live_before as i64)
            .unwrap_or(0);
        db.cmp(&da)
    });
    println!("{{");
    println!("  \"bench\": \"memory_render_bench\",");
    println!("  \"small\": {},", if small { "true" } else { "false" });
    println!("  \"scale\": {scale},");
    println!("  \"overall_hash\": \"{overall_hash:016x}\",");
    println!("  \"global_peak_heap_bytes\": {},", PEAK.load(Relaxed));
    println!("  \"live_heap_bytes\": {},", LIVE.load(Relaxed));
    println!("  \"size_of\": {{");
    for (i, (name, size)) in sizes_json().iter().enumerate() {
        let comma = if i + 1 < 11 { "," } else { "" };
        println!("    \"{}\": {}{comma}", json_escape(name), size);
    }
    println!("  }},");
    println!("  \"uncovered\": [");
    for (i, u) in UNCOVERED.iter().enumerate() {
        let comma = if i + 1 < UNCOVERED.len() { "," } else { "" };
        println!("    \"{}\"{comma}", json_escape(u));
    }
    println!("  ],");
    println!(
        "  \"ranking_by_retained_delta\": [{}],",
        ranking_names
            .iter()
            .map(|n| format!("\"{}\"", json_escape(n)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("  \"phases\": [");
    for (i, p) in phases.iter().enumerate() {
        let comma = if i + 1 < phases.len() { "," } else { "" };
        println!("    {{");
        println!("      \"name\": \"{}\",", json_escape(&p.name));
        println!("      \"note\": \"{}\",", json_escape(&p.note));
        println!("      \"items\": {},", p.items);
        println!("      \"hash\": \"{:016x}\",", p.hash);
        println!("      \"live_before_bytes\": {},", p.live_before);
        println!("      \"live_retained_bytes\": {},", p.live_retained);
        println!(
            "      \"retained_delta_bytes\": {},",
            p.live_retained as i64 - p.live_before as i64
        );
        println!("      \"peak_retained_bytes\": {},", p.peak_retained);
        println!(
            "      \"peak_delta_bytes\": {},",
            p.peak_retained as i64 - p.live_before as i64
        );
        println!("      \"live_after_drop_bytes\": {},", p.live_after_drop);
        println!("      \"alloc_calls\": {},", p.alloc_calls);
        println!("      \"alloc_bytes_gross\": {},", p.alloc_bytes);
        println!("      \"vm_rss_kb\": {},", p.rss_kb);
        println!("      \"vm_hwm_kb\": {}", p.hwm_kb);
        println!("    }}{comma}");
    }
    println!("  ]");
    println!("}}");
}

/// Creates a fresh `horizon-memory-render-bench-<pid>[-n]` directory under
/// `base`, retrying with a suffix if a previous run's directory is still
/// there. Never removes anything.
fn make_scratch_dir(base: &Path) -> PathBuf {
    let pid = std::process::id();
    let mut n = 0u32;
    loop {
        let candidate = if n == 0 {
            base.join(format!("horizon-memory-render-bench-{pid}"))
        } else {
            base.join(format!("horizon-memory-render-bench-{pid}-{n}"))
        };
        match fs::create_dir(&candidate) {
            Ok(()) => return candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => panic!("create scratch dir {}: {e}", candidate.display()),
        }
    }
}
/// Removes the scratch directory this run created on drop (including
/// during panic unwinding from a failed load), unless `--keep` was given.
struct ScratchGuard {
    path: PathBuf,
    keep: bool,
}
impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut small, mut scale, mut json, mut keep) = (false, 1usize, false, false);
    let mut dir_arg: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--small" => small = true,
            "--json" => json = true,
            "--keep" => keep = true,
            "--scale" => {
                i += 1;
                scale = args.get(i).and_then(|s| s.parse().ok()).unwrap_or_else(|| {
                    eprintln!("--scale needs a positive integer");
                    std::process::exit(2);
                });
                if scale == 0 {
                    eprintln!("--scale needs a positive integer");
                    std::process::exit(2);
                }
            }
            "--dir" => {
                i += 1;
                dir_arg = args.get(i).map(PathBuf::from);
                if dir_arg.is_none() {
                    eprintln!("--dir needs a path");
                    std::process::exit(2);
                }
            }
            "--help" | "-h" => {
                println!(
                    "usage: memory_render_bench [--small] [--scale N] [--json] [--dir PATH] [--keep]"
                );
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    // Validate the scaled count before touching the filesystem at all.
    let scaled_many = 800usize.checked_mul(scale).unwrap_or_else(|| {
        eprintln!("--scale {scale} overflows the many-fixture count (800 * scale)");
        std::process::exit(2);
    });
    let (tiny_count, many_count) = if small { (8, 24) } else { (8, scaled_many) };

    // The scratch directory is a fresh run-specific child of --dir (or of
    // the system temp dir): a supplied --dir itself is never deleted or
    // emptied, only the directory this run created below it.
    let base = dir_arg.unwrap_or_else(std::env::temp_dir);
    fs::create_dir_all(&base).expect("create scratch base dir");
    let scratch = make_scratch_dir(&base);
    let guard = ScratchGuard {
        path: scratch.clone(),
        keep,
    };
    let mut noise = Noise(0x9e37_79b9_7f4a_7c15);
    let tiny_root = scratch.join("tiny");
    let vanilla_root = scratch.join("vanilla");
    let packs_dir = scratch.join("packs");
    let (tiny_sprites, tiny_models) = generate_root(&tiny_root, tiny_count, 4, &mut noise);
    // With --small the packs override sprites b0..b16 with one-frame PNGs;
    // an animated period of 17 keeps b17 animated outside that range so the
    // metadata-only row still exercises multi-frame animation retention.
    let many_animated_every = if small { 17 } else { 50 };
    let (many_sprites, many_models) =
        generate_root(&vanilla_root, many_count, many_animated_every, &mut noise);
    generate_packs(&packs_dir, many_count.min(16), &mut noise);
    let fx = Fixture {
        tiny_root,
        vanilla_root,
        packs_dir,
        cache_dir: scratch.join("overlay-cache"),
        tiny_sprites,
        tiny_models,
        many_sprites,
        many_models,
    };

    // Deterministic hash of everything generated, before any loader writes
    // caches into the tree.
    let mut gen_h = Fnv::new();
    let _ = hash_tree_files("tiny", &fx.tiny_root, &mut gen_h);
    let _ = hash_tree_files("vanilla", &fx.vanilla_root, &mut gen_h);
    let _ = hash_tree_files("packs", &fx.packs_dir, &mut gen_h);
    let gen_hash = gen_h.done();

    let combine = |loading: u64| {
        let mut h = Fnv::new();
        h.u64(gen_hash);
        h.u64(loading);
        h.done()
    };
    let (phases, loading1) = run_workload(&fx);
    let overall1 = combine(loading1);
    let (_phases2, loading2) = run_workload(&fx);
    let overall2 = combine(loading2);

    let mismatch = overall1 != overall2;
    if json && !mismatch {
        print_json(&phases, overall1, small, scale);
    } else if !mismatch {
        print_table(&phases, overall1, small, scale);
    }
    // Drop the guard explicitly so cleanup has happened before the
    // mismatch exit below (process::exit bypasses destructors).
    drop(guard);
    if mismatch {
        eprintln!(
            "HASH MISMATCH: first={overall1:016x} second={overall2:016x} (generated={gen_hash:016x})"
        );
        std::process::exit(2);
    }
}
