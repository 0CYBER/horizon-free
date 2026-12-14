//! Triton-style device/cache-aware mesh shader autotuner.
//!
//! Prunes `(slice_quads, workgroup_size, primitive_cull)` candidates against hardware
//! limits and LDS budget, runs a one-time on-device `TIMESTAMP_QUERY` micro-benchmark
//! (~1-2 s) on a synthetic multi-distance packed meshlet fixture using `PipelineCache`
//! when offered, and atomically persists the winning profile under
//! `<game_home>/cache/mesh-shader-tune.json` keyed by SHA-256 of adapter/driver/shader
//! revision.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Shared wall-clock deadline for optional startup calibration (submissions + readbacks).
const CALIBRATION_TIMEOUT: Duration = Duration::from_secs(10);

/// Environment variable overriding autotuner behavior:
/// - unset / `"auto"`: load cached profile or calibrate on cache miss
/// - `"default"`: skip calibration and use analytical default
/// - `"rebench"`: ignore cached profile, recalibrate, and overwrite cache
/// - `"<slice_quads>,<wg_size>,<cull|nocull>[,<hiz|nohiz>]"`: force a specific config
///   (e.g. `"8,16,cull"`, `"16,32,nocull"`, or `"16,16,nocull,nohiz"`;
///   requires `slice_quads <= wg_size <= 2 * slice_quads`)
pub const TUNE_ENV_VAR: &str = "HORIZON_MESH_TUNE";

/// Bump whenever mesh shader WGSL or autotuner parameter semantics change so stale
/// cached profiles automatically recalibrate.
pub const SHADER_REVISION: &str = "slice-d-v1";

/// Profile JSON schema version.
pub const PROFILE_VERSION: u32 = 2;

/// Mesh shaders must beat the MDI baseline by at least 5% (`mesh * 100 <= mdi * 95`) for
/// `TerrainPipelineMode::Auto` to switch away from MDI.
const MESH_WIN_THRESHOLD_NUM: u128 = 95;
const MESH_WIN_THRESHOLD_DEN: u128 = 100;

fn default_true() -> bool {
    true
}

/// Solid-terrain pipeline chosen by the backend-level autotuner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerrainBackend {
    /// Standard per-section multi-draw indirect (MDI) terrain pipeline (`vs_section_opaque`).
    #[default]
    Mdi,
    /// Single-list flat pulled terrain pipeline (`vs_section_flat_opaque`, `gfx/flat.rs`).
    Flat,
    /// Direct hardware mesh-shader terrain pipeline (`ms_terrain`).
    Mesh,
}

impl TerrainBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mdi => "mdi",
            Self::Flat => "flat",
            Self::Mesh => "mesh",
        }
    }

    pub fn auto_pick(self) -> crate::graphics::MeshPipelineAutoPick {
        match self {
            Self::Mdi => crate::graphics::MeshPipelineAutoPick::Mdi,
            Self::Flat => crate::graphics::MeshPipelineAutoPick::Flat,
            Self::Mesh => crate::graphics::MeshPipelineAutoPick::Mesh,
        }
    }
}

/// Selects the fastest measured solid-terrain backend across `{Mdi, Flat, Mesh}` with a 5%
/// hysteresis threshold favoring `Mdi` (preventing noisy flips when timings are within noise).
pub fn choose_backend(
    best_mesh_ns: Option<u64>,
    mdi_baseline_ns: Option<u64>,
    flat_baseline_ns: Option<u64>,
) -> TerrainBackend {
    let mdi = mdi_baseline_ns.filter(|&ns| ns > 0);
    let flat = flat_baseline_ns.filter(|&ns| ns > 0);
    let mesh = best_mesh_ns.filter(|&ns| ns > 0);

    let beats_mdi = |cand: u64| match mdi {
        Some(m) => {
            u128::from(cand) * MESH_WIN_THRESHOLD_DEN <= u128::from(m) * MESH_WIN_THRESHOLD_NUM
        }
        None => false,
    };

    match (
        mesh.filter(|&ns| beats_mdi(ns)),
        flat.filter(|&ns| beats_mdi(ns)),
    ) {
        (Some(m_ns), Some(f_ns)) => {
            if m_ns <= f_ns {
                TerrainBackend::Mesh
            } else {
                TerrainBackend::Flat
            }
        }
        (Some(_), None) => TerrainBackend::Mesh,
        (None, Some(_)) => TerrainBackend::Flat,
        (None, None) => TerrainBackend::Mdi,
    }
}

/// Selects two-phase mesh Hi-Z occlusion when measured faster than single-pass mesh rendering
/// (or defaults to `true` when Hi-Z timing could not be measured).
pub fn choose_hiz(hiz_on_ns: Option<u64>, hiz_off_ns: Option<u64>) -> bool {
    match (hiz_on_ns, hiz_off_ns) {
        (Some(on), Some(off)) if on > 0 && off > 0 => on < off,
        _ => true,
    }
}

/// Estimated per-vertex LDS footprint of `TerrainWire` in `terrain_mesh.wgsl` (bytes).
const TERRAIN_WIRE_BYTES: u32 = 96;

/// Estimated per-primitive LDS footprint of `MeshPrimitive` (indices + cull flag, bytes).
const MESH_PRIMITIVE_BYTES: u32 = 16;

/// Fixed overhead of `TerrainMeshOutput` counts/padding in LDS (bytes).
const MESH_OUTPUT_HEADER_BYTES: u32 = 16;

/// Tunable direct mesh shader shape, primitive-culling, and Hi-Z occlusion toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MeshTuneConfig {
    /// Quads emitted per mesh workgroup (`8`, `16`, or `32`).
    pub slice_quads: u32,
    /// Mesh workgroup size (`16`, `32`, or `64`, with `slice_quads <= workgroup_size <= 2 * slice_quads`).
    pub workgroup_size: u32,
    /// Enable `@builtin(cull_primitive)` conservative frustum/backface/sub-pixel culling.
    pub primitive_cull: bool,
    /// Enable two-phase reversed-Z Hi-Z meshlet occlusion culling (`false` when Hi-Z is measured
    /// slower than single-pass mesh rendering or explicitly disabled via `nohiz`).
    #[serde(default = "default_true")]
    pub use_hiz: bool,
}

impl Default for MeshTuneConfig {
    fn default() -> Self {
        Self {
            slice_quads: 16,
            workgroup_size: 32,
            primitive_cull: false,
            use_hiz: true,
        }
    }
}

impl MeshTuneConfig {
    /// Creates a wave-aligned config for `slice_quads` (`8`, `16`, or `32`) with primitive
    /// culling disabled until measured beneficial or explicitly requested.
    pub const fn new(slice_quads: u32) -> Self {
        let (sq, wg) = if slice_quads <= 8 {
            (8, 16)
        } else if slice_quads <= 16 {
            (16, 32)
        } else {
            (32, 64)
        };
        Self {
            slice_quads: sq,
            workgroup_size: wg,
            primitive_cull: false,
            use_hiz: true,
        }
    }

    /// Creates a config with explicit `(slice_quads, workgroup_size, primitive_cull)` and Hi-Z on.
    pub const fn with_params(slice_quads: u32, workgroup_size: u32, primitive_cull: bool) -> Self {
        Self {
            slice_quads,
            workgroup_size,
            primitive_cull,
            use_hiz: true,
        }
    }

    /// Returns a copy with `use_hiz` updated.
    pub const fn with_hiz(mut self, use_hiz: bool) -> Self {
        self.use_hiz = use_hiz;
        self
    }

    /// Returns `true` when the parameter tuple is structurally valid for `terrain_mesh.wgsl`.
    /// Enforces `slice_quads <= workgroup_size <= max_primitives()` so every hardware driver
    /// (including AMD RDNA2 NGG `VK_EXT_mesh_shader`) has at least one primitive slot per lane.
    pub const fn is_valid(self) -> bool {
        let valid_sq = matches!(self.slice_quads, 8 | 16 | 32);
        let valid_wg = matches!(self.workgroup_size, 16 | 32 | 64);
        if !valid_sq || !valid_wg {
            return false;
        }
        self.workgroup_size >= self.slice_quads && self.workgroup_size <= self.max_primitives()
    }

    /// Number of shader lanes cooperating on each quad (`1`, `2`, or `4`).
    #[allow(dead_code)]
    pub const fn lanes_per_quad(self) -> u32 {
        let lpq = self.workgroup_size / self.slice_quads;
        if lpq == 0 {
            1
        } else if lpq > 4 {
            4
        } else {
            lpq
        }
    }

    pub const fn max_vertices(self) -> u32 {
        self.slice_quads * 4
    }

    pub const fn max_primitives(self) -> u32 {
        self.slice_quads * 2
    }

    pub const fn max_slices_per_meshlet(self) -> u32 {
        64u32.div_ceil(self.slice_quads)
    }

    /// Conservative output-memory byte estimate for a mesh output struct whose per-vertex
    /// payload is `wire_bytes` bytes.
    pub const fn estimated_output_bytes(self, wire_bytes: u32) -> u32 {
        self.max_vertices()
            .saturating_mul(wire_bytes)
            .saturating_add(self.max_primitives().saturating_mul(MESH_PRIMITIVE_BYTES))
            .saturating_add(MESH_OUTPUT_HEADER_BYTES)
    }

    /// Returns `true` when this slice shape's estimated mesh output struct with `wire_bytes`
    /// per vertex fits within `max_mesh_output_memory_size` bytes.
    pub const fn fits_output(self, wire_bytes: u32, max_mesh_output_memory_size: u32) -> bool {
        self.estimated_output_bytes(wire_bytes) <= max_mesh_output_memory_size
    }

    /// Conservative LDS byte estimate for `ms_terrain`'s `var<workgroup> terrain_mesh_out`.
    #[allow(dead_code)]
    pub const fn estimated_lds_bytes(self) -> u32 {
        self.estimated_output_bytes(TERRAIN_WIRE_BYTES)
    }

    /// Short display tag (e.g. `8x16+cull` or `16x16+nocull+nohiz`).
    pub fn tag(self) -> String {
        let cull = if self.primitive_cull {
            "cull"
        } else {
            "nocull"
        };
        if self.use_hiz {
            format!("{}x{}+{cull}", self.slice_quads, self.workgroup_size)
        } else {
            format!("{}x{}+{cull}+nohiz", self.slice_quads, self.workgroup_size)
        }
    }

    /// Parses `"<slice_quads>,<wg_size>,<cull|nocull>[,<hiz|nohiz>]"` (case-insensitive).
    pub fn parse_override(raw: &str) -> Option<Self> {
        let mut parts = raw.split(',').map(str::trim);
        let sq: u32 = parts.next()?.parse().ok()?;
        let wg: u32 = parts.next()?.parse().ok()?;
        let cull = match parts.next()?.to_ascii_lowercase().as_str() {
            "cull" | "true" | "1" | "on" => true,
            "nocull" | "false" | "0" | "off" => false,
            _ => return None,
        };
        let use_hiz = match parts.next() {
            None => true,
            Some(tok) => match tok.to_ascii_lowercase().as_str() {
                "hiz" | "true" | "1" | "on" => true,
                "nohiz" | "false" | "0" | "off" => false,
                _ => return None,
            },
        };
        if parts.next().is_some() {
            return None;
        }
        let cfg = Self::with_params(sq, wg, cull).with_hiz(use_hiz);
        cfg.is_valid().then_some(cfg)
    }

    /// Reads `HORIZON_MESH_TUNE` (or legacy `HORIZON_MESH_SLICE_QUADS`) for non-benchmarked use.
    pub fn from_env() -> Self {
        if let Ok(raw) = std::env::var(TUNE_ENV_VAR)
            && let Some(cfg) = Self::parse_override(&raw)
        {
            return cfg;
        }
        match std::env::var(super::mesh_shader::SLICE_QUADS_ENV_VAR)
            .ok()
            .as_deref()
        {
            Some("8") => Self::new(8),
            Some("16") => Self::new(16),
            Some("32") => Self::new(32),
            _ => Self::default(),
        }
    }
}

/// Resolution mode parsed from `HORIZON_MESH_TUNE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuneDirective {
    Auto,
    DefaultOnly,
    Rebench,
    Forced(MeshTuneConfig),
}

impl TuneDirective {
    pub fn parse(raw: Option<&str>, legacy_slice_quads: Option<&str>) -> Self {
        if let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            match val.to_ascii_lowercase().as_str() {
                "auto" => return Self::Auto,
                "default" | "off" | "skip" => return Self::DefaultOnly,
                "rebench" | "force" | "bench" => return Self::Rebench,
                _ => {
                    if let Some(cfg) = MeshTuneConfig::parse_override(val) {
                        return Self::Forced(cfg);
                    }
                    log::warn!(
                        "Horizon mesh autotune: ignoring invalid {TUNE_ENV_VAR}={val:?} \
                         (expected auto|default|rebench|<8|16|32>,<16|32|64>,<cull|nocull>[,<hiz|nohiz>] \
                         with slice_quads <= wg_size <= 2 * slice_quads)"
                    );
                }
            }
        }
        if let Some(sq) = legacy_slice_quads.map(str::trim) {
            match sq {
                "8" => return Self::Forced(MeshTuneConfig::new(8)),
                "16" => return Self::Forced(MeshTuneConfig::new(16)),
                "32" => return Self::Forced(MeshTuneConfig::new(32)),
                _ => {}
            }
        }
        Self::Auto
    }

    pub fn from_env() -> Self {
        let tune = std::env::var(TUNE_ENV_VAR).ok();
        let legacy = std::env::var(super::mesh_shader::SLICE_QUADS_ENV_VAR).ok();
        Self::parse(tune.as_deref(), legacy.as_deref())
    }
}

/// Timing record for a single micro-benchmarked candidate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateTiming {
    pub config: MeshTuneConfig,
    pub median_gpu_ns: u64,
}

/// Persisted autotune profile stored at `<game_home>/cache/mesh-shader-tune.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuneProfile {
    pub version: u32,
    pub device_key: String,
    pub adapter_name: String,
    pub winner: MeshTuneConfig,
    #[serde(default)]
    pub recommended_backend: TerrainBackend,
    #[serde(default)]
    pub mdi_baseline_ns: Option<u64>,
    #[serde(default)]
    pub flat_baseline_ns: Option<u64>,
    #[serde(default)]
    pub hiz_on_ns: Option<u64>,
    #[serde(default)]
    pub hiz_off_ns: Option<u64>,
    pub calibration_ms: u64,
    pub candidates: Vec<CandidateTiming>,
}

/// Computes the deterministic SHA-256 device/driver/shader cache key.
pub fn device_cache_key(info: &wgpu::AdapterInfo, shader_revision: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(info.vendor.to_le_bytes());
    hasher.update(info.device.to_le_bytes());
    hasher.update(info.driver.as_bytes());
    hasher.update([0u8]);
    hasher.update(info.driver_info.as_bytes());
    hasher.update([0u8]);
    hasher.update(format!("{:?}", info.backend).as_bytes());
    hasher.update([0u8]);
    hasher.update(shader_revision.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Default profile cache path inside `game_home` (isolated under `--game-dir` / `HORIZON_HOME`).
pub fn default_cache_path() -> PathBuf {
    crate::logging::game_home()
        .join("cache")
        .join("mesh-shader-tune.json")
}

/// Loads a cached [`TuneProfile`] if it exists, parses cleanly, matches `PROFILE_VERSION`,
/// matches `expected_key`, and has a valid winner config.
pub fn load_cached_profile(path: &Path, expected_key: &str) -> Option<TuneProfile> {
    let bytes = fs::read(path).ok()?;
    let profile: TuneProfile = serde_json::from_slice(&bytes).ok()?;
    if profile.version != PROFILE_VERSION
        || profile.device_key != expected_key
        || !profile.winner.is_valid()
    {
        return None;
    }
    Some(profile)
}

/// Atomically writes `profile` to `path` via an exclusively created sibling temp file ->
/// `sync_all` -> `rename`, removing the staging file if any step fails so concurrent readers
/// never observe a partial profile.
pub fn save_cached_profile(path: &Path, profile: &TuneProfile) -> std::io::Result<()> {
    static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mesh-shader-tune.json");
    let pid = std::process::id();
    let data = serde_json::to_vec_pretty(profile)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let (tmp_path, mut file) = {
        let mut attempts = 0u32;
        loop {
            let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(f) => break (candidate, f),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempts < 64 => {
                    attempts += 1;
                }
                Err(err) => return Err(err),
            }
        }
    };

    let result = (|| -> std::io::Result<()> {
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

/// Returns `true` if `cfg` satisfies all hardware mesh-shader limits in `limits`.
pub fn config_fits_limits(cfg: MeshTuneConfig, limits: &wgpu::Limits) -> bool {
    if !cfg.is_valid() {
        return false;
    }
    if cfg.max_vertices() > limits.max_mesh_output_vertices {
        return false;
    }
    if cfg.max_primitives() > limits.max_mesh_output_primitives {
        return false;
    }
    if !cfg.fits_output(
        TERRAIN_WIRE_BYTES,
        limits.max_compute_workgroup_storage_size,
    ) {
        return false;
    }
    if cfg.workgroup_size > limits.max_mesh_invocations_per_workgroup {
        return false;
    }
    let max_dim_inv = limits.max_mesh_invocations_per_dimension;
    max_dim_inv == 0 || cfg.workgroup_size <= max_dim_inv
}

/// Analytically prunes the parameter space against `limits` and `info`, returning 0..=6
/// high-occupancy candidates ordered by expected hardware efficiency (with `nocull` first so
/// unmeasured analytical fallbacks keep primitive culling disabled).
pub fn prune_candidates(limits: &wgpu::Limits, info: &wgpu::AdapterInfo) -> Vec<MeshTuneConfig> {
    let prefer_wave64 = info.subgroup_min_size >= 64;
    let is_amd = info.vendor == 0x1002;

    // Priority-ordered candidate grid covering slice_quads in {8, 16, 32},
    // workgroup_size in {16, 32, 64} (with slice_quads <= workgroup_size <= max_primitives),
    // and primitive_cull in {false, true}.
    let raw_grid: &[MeshTuneConfig] = if prefer_wave64 {
        &[
            MeshTuneConfig::with_params(32, 64, false),
            MeshTuneConfig::with_params(32, 64, true),
            MeshTuneConfig::with_params(16, 32, false),
            MeshTuneConfig::with_params(16, 32, true),
            MeshTuneConfig::with_params(8, 16, false),
            MeshTuneConfig::with_params(8, 16, true),
        ]
    } else if is_amd {
        // AMD RDNA2 (Vulkan 26.11.2) NGG mesh shaders require max_primitives >= 32 (slice_quads >= 16)
        // under large indirect dispatches; keep slice_quads=8 for non-AMD GPUs.
        &[
            MeshTuneConfig::with_params(16, 16, false),
            MeshTuneConfig::with_params(16, 16, true),
            MeshTuneConfig::with_params(16, 32, false),
            MeshTuneConfig::with_params(16, 32, true),
            MeshTuneConfig::with_params(32, 32, true),
            MeshTuneConfig::with_params(32, 64, false),
        ]
    } else {
        &[
            MeshTuneConfig::with_params(16, 32, false),
            MeshTuneConfig::with_params(16, 32, true),
            MeshTuneConfig::with_params(8, 16, false),
            MeshTuneConfig::with_params(8, 16, true),
            MeshTuneConfig::with_params(32, 32, true),
            MeshTuneConfig::with_params(32, 64, false),
        ]
    };

    let mut out = Vec::with_capacity(6);
    for &cfg in raw_grid {
        if config_fits_limits(cfg, limits) && !out.contains(&cfg) {
            out.push(cfg);
            if out.len() == 6 {
                break;
            }
        }
    }
    out
}

/// Analytical default when benchmarking is skipped or `TIMESTAMP_QUERY` is unavailable.
/// Always prefers a compatible `nocull` tuple so primitive culling is enabled only when
/// measured faster or explicitly requested. Returns `None` if no tuple fits `limits`.
pub fn analytical_default(
    limits: &wgpu::Limits,
    info: &wgpu::AdapterInfo,
) -> Option<MeshTuneConfig> {
    let candidates = prune_candidates(limits, info);
    candidates
        .iter()
        .copied()
        .find(|cfg| !cfg.primitive_cull)
        .or_else(|| candidates.into_iter().next())
}

/// Validates a forced override against `limits`, falling back to [`analytical_default`] when
/// the override exceeds the opened device's limits (or `None` if no tuple fits).
fn resolve_forced_config(
    cfg: MeshTuneConfig,
    limits: &wgpu::Limits,
    info: &wgpu::AdapterInfo,
) -> Option<(MeshTuneConfig, &'static str)> {
    if config_fits_limits(cfg, limits) {
        return Some((cfg, "env-override"));
    }
    log::warn!(
        "Horizon mesh autotune: forced config {} via {TUNE_ENV_VAR} exceeds device limits \
         (max_verts={}, max_prims={}, max_lds={}, max_wg={}); falling back to checked default",
        cfg.tag(),
        limits.max_mesh_output_vertices,
        limits.max_mesh_output_primitives,
        limits.max_compute_workgroup_storage_size,
        limits.max_mesh_invocations_per_workgroup,
    );
    analytical_default(limits, info).map(|fallback| (fallback, "env-override-fallback"))
}

/// Result of resolving the active [`MeshTuneConfig`] and preferred backend at startup.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct TuneOutcome {
    pub config: MeshTuneConfig,
    pub recommended_backend: TerrainBackend,
    pub mdi_baseline_ns: Option<u64>,
    pub flat_baseline_ns: Option<u64>,
    pub hiz_on_ns: Option<u64>,
    pub hiz_off_ns: Option<u64>,
    pub source: &'static str,
    pub calibration_ms: u64,
    pub candidates: Vec<CandidateTiming>,
}

/// Measurements collected by [`benchmark_candidates`].
#[derive(Clone, Debug, Default)]
pub(in crate::gfx) struct BenchmarkReport {
    pub candidates: Vec<CandidateTiming>,
    pub mdi_baseline_ns: Option<u64>,
    pub flat_baseline_ns: Option<u64>,
    pub hiz_on_ns: Option<u64>,
    pub hiz_off_ns: Option<u64>,
}

/// Resolves the best [`MeshTuneConfig`] and [`TerrainBackend`] for `device`:
/// 1. Honors `HORIZON_MESH_TUNE` (`default`, `rebench`, or explicit override checked against
///    device limits).
/// 2. Checks the atomic profile cache under `cache_path`.
/// 3. On cache miss (and when `TIMESTAMP_QUERY` is enabled on `device`), benchmarks Per-Section
///    MDI (`vs_section_opaque`), Flat (`vs_section_flat_opaque`), and — when `EXPERIMENTAL_MESH_SHADER`
///    is enabled on `device` — pruned mesh-shader shapes plus two-phase Mesh Hi-Z occlusion,
///    then atomically persists the winning profile.
///
/// Returns `None` only when mesh shaders are enabled on `device` and no mesh-shader tuple fits
/// the opened device's limits (non-mesh devices still resolve `MDI` vs `Flat` cleanly).
#[allow(clippy::too_many_arguments)]
pub(in crate::gfx) fn resolve_mesh_tune(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    info: &wgpu::AdapterInfo,
    group0: &wgpu::BindGroupLayout,
    group1: &wgpu::BindGroupLayout,
    mdi_pipeline: Option<&wgpu::RenderPipeline>,
    flat_pipeline: Option<&wgpu::RenderPipeline>,
    multi_draw: bool,
    cull: Option<&mut crate::gfx::cull::Cull>,
    color_cfg: (wgpu::TextureFormat, bool),
    sprite_constants: &[(&str, f64)],
    cache_path: &Path,
    directive: TuneDirective,
) -> Option<TuneOutcome> {
    let limits = device.limits();
    let mesh_enabled = super::mesh_shader::on(device);
    match directive {
        TuneDirective::Forced(cfg) if mesh_enabled => {
            let Some((resolved, source)) = resolve_forced_config(cfg, &limits, info) else {
                log::warn!(
                    "Horizon mesh autotune: no mesh shader config fits opened device limits; \
                     disabling mesh terrain backend"
                );
                return None;
            };
            log::info!(
                "Horizon mesh autotune: using config {} ({source})",
                resolved.tag()
            );
            return Some(TuneOutcome {
                config: resolved,
                recommended_backend: TerrainBackend::Mesh,
                mdi_baseline_ns: None,
                flat_baseline_ns: None,
                hiz_on_ns: None,
                hiz_off_ns: None,
                source,
                calibration_ms: 0,
                candidates: Vec::new(),
            });
        }
        TuneDirective::DefaultOnly => {
            let cfg = if mesh_enabled {
                let Some(cfg) = analytical_default(&limits, info) else {
                    log::warn!(
                        "Horizon mesh autotune: no mesh shader config fits opened device limits; \
                         disabling mesh terrain backend"
                    );
                    return None;
                };
                cfg
            } else {
                MeshTuneConfig::default()
            };
            log::info!(
                "Horizon terrain autotune: using analytical default {} ({TUNE_ENV_VAR}=default)",
                cfg.tag()
            );
            return Some(TuneOutcome {
                config: cfg,
                recommended_backend: TerrainBackend::Mdi,
                mdi_baseline_ns: None,
                flat_baseline_ns: None,
                hiz_on_ns: None,
                hiz_off_ns: None,
                source: "analytical-default",
                calibration_ms: 0,
                candidates: Vec::new(),
            });
        }
        TuneDirective::Forced(_) | TuneDirective::Auto | TuneDirective::Rebench => {}
    }

    let rev_owned;
    let rev = if mesh_enabled {
        SHADER_REVISION
    } else {
        rev_owned = format!("{SHADER_REVISION}-nomesh");
        &rev_owned
    };
    let key = device_cache_key(info, rev);
    if directive == TuneDirective::Auto
        && let Some(profile) = load_cached_profile(cache_path, &key)
        && (!mesh_enabled || config_fits_limits(profile.winner, &limits))
    {
        log::info!(
            "Horizon terrain autotune: cache hit {} (backend={}, mdi={:?}ns, flat={:?}ns, \
             hiz={:?}/{:?}ns) for {} ({:?}, rev {rev}, calibrated in {} ms)",
            profile.winner.tag(),
            profile.recommended_backend.as_str(),
            profile.mdi_baseline_ns,
            profile.flat_baseline_ns,
            profile.hiz_on_ns,
            profile.hiz_off_ns,
            info.name,
            info.backend,
            profile.calibration_ms
        );
        return Some(TuneOutcome {
            config: profile.winner,
            recommended_backend: profile.recommended_backend,
            mdi_baseline_ns: profile.mdi_baseline_ns,
            flat_baseline_ns: profile.flat_baseline_ns,
            hiz_on_ns: profile.hiz_on_ns,
            hiz_off_ns: profile.hiz_off_ns,
            source: "cache-hit",
            calibration_ms: profile.calibration_ms,
            candidates: profile.candidates,
        });
    }

    let candidates = if mesh_enabled {
        let pruned = prune_candidates(&limits, info);
        if pruned.is_empty() {
            log::warn!(
                "Horizon mesh autotune: no mesh shader config fits opened device limits; \
                 disabling mesh terrain backend"
            );
            return None;
        }
        pruned
    } else {
        Vec::new()
    };
    let has_backend_work =
        !candidates.is_empty() || (mdi_pipeline.is_some() && flat_pipeline.is_some());
    if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) || !has_backend_work {
        let cfg = if mesh_enabled {
            analytical_default(&limits, info)?
        } else {
            MeshTuneConfig::default()
        };
        log::info!(
            "Horizon terrain autotune: TIMESTAMP_QUERY unavailable; using analytical default {}",
            cfg.tag()
        );
        return Some(TuneOutcome {
            config: cfg,
            recommended_backend: TerrainBackend::Mdi,
            mdi_baseline_ns: None,
            flat_baseline_ns: None,
            hiz_on_ns: None,
            hiz_off_ns: None,
            source: "no-timestamp-fallback",
            calibration_ms: 0,
            candidates: Vec::new(),
        });
    }

    let t0 = Instant::now();
    let report = benchmark_candidates(
        device,
        queue,
        group0,
        group1,
        mdi_pipeline,
        flat_pipeline,
        multi_draw,
        cull,
        color_cfg,
        sprite_constants,
        &candidates,
    );
    let calibration_ms = t0.elapsed().as_millis() as u64;

    let best_mesh = report.candidates.iter().min_by_key(|r| r.median_gpu_ns);
    let any_measured = best_mesh.is_some()
        || report.mdi_baseline_ns.is_some()
        || report.flat_baseline_ns.is_some();
    if any_measured {
        let use_hiz = choose_hiz(report.hiz_on_ns, report.hiz_off_ns);
        let winner = best_mesh
            .map(|b| b.config.with_hiz(use_hiz))
            .unwrap_or_else(|| {
                if mesh_enabled {
                    analytical_default(&limits, info).unwrap_or_default()
                } else {
                    MeshTuneConfig::default()
                }
            });
        let recommended_backend = choose_backend(
            best_mesh.map(|b| b.median_gpu_ns),
            report.mdi_baseline_ns,
            report.flat_baseline_ns,
        );
        let summary: Vec<String> = report
            .candidates
            .iter()
            .map(|r| format!("{}={:.3}ms", r.config.tag(), r.median_gpu_ns as f64 / 1e6))
            .collect();
        let fmt_ns = |opt: Option<u64>| {
            opt.map_or_else(
                || "n/a".to_owned(),
                |ns| format!("{:.3}ms", ns as f64 / 1e6),
            )
        };
        let hiz_text = match (report.hiz_on_ns, report.hiz_off_ns) {
            (Some(on), Some(off)) => format!(
                "on={:.3}ms/off={:.3}ms->{}",
                on as f64 / 1e6,
                off as f64 / 1e6,
                if use_hiz { "hiz" } else { "nohiz" }
            ),
            _ => "n/a".to_owned(),
        };
        log::info!(
            "Horizon terrain autotune: calibrated in {} ms on {} ({:?}) -> backend={} \
             (mdi={}, flat={}, mesh={}, hiz={hiz_text}) [{}]",
            calibration_ms,
            info.name,
            info.backend,
            recommended_backend.as_str(),
            fmt_ns(report.mdi_baseline_ns),
            fmt_ns(report.flat_baseline_ns),
            fmt_ns(best_mesh.map(|b| b.median_gpu_ns)),
            summary.join(", ")
        );
        let comparison_complete = (!mesh_enabled || best_mesh.is_some())
            && (mdi_pipeline.is_none() || report.mdi_baseline_ns.is_some())
            && (flat_pipeline.is_none() || report.flat_baseline_ns.is_some());
        if comparison_complete {
            let profile = TuneProfile {
                version: PROFILE_VERSION,
                device_key: key,
                adapter_name: info.name.clone(),
                winner,
                recommended_backend,
                mdi_baseline_ns: report.mdi_baseline_ns,
                flat_baseline_ns: report.flat_baseline_ns,
                hiz_on_ns: report.hiz_on_ns,
                hiz_off_ns: report.hiz_off_ns,
                calibration_ms,
                candidates: report.candidates.clone(),
            };
            if let Err(err) = save_cached_profile(cache_path, &profile) {
                log::warn!(
                    "Horizon terrain autotune: failed to save profile cache to {}: {err}",
                    cache_path.display()
                );
            }
        } else {
            log::warn!(
                "Horizon terrain autotune: skipping cache save because calibration was incomplete \
                 (mesh_enabled={mesh_enabled}, mesh={}, mdi={}, flat={})",
                best_mesh.is_some(),
                report.mdi_baseline_ns.is_some(),
                report.flat_baseline_ns.is_some(),
            );
        }
        Some(TuneOutcome {
            config: winner,
            recommended_backend,
            mdi_baseline_ns: report.mdi_baseline_ns,
            flat_baseline_ns: report.flat_baseline_ns,
            hiz_on_ns: report.hiz_on_ns,
            hiz_off_ns: report.hiz_off_ns,
            source: "calibrated",
            calibration_ms,
            candidates: report.candidates,
        })
    } else {
        let cfg = if mesh_enabled {
            analytical_default(&limits, info)?
        } else {
            MeshTuneConfig::default()
        };
        log::warn!(
            "Horizon terrain autotune: calibration produced no valid timings; caching analytical \
             fallback {}",
            cfg.tag()
        );
        let profile = TuneProfile {
            version: PROFILE_VERSION,
            device_key: key,
            adapter_name: info.name.clone(),
            winner: cfg,
            recommended_backend: TerrainBackend::Mdi,
            mdi_baseline_ns: None,
            flat_baseline_ns: None,
            hiz_on_ns: None,
            hiz_off_ns: None,
            calibration_ms,
            candidates: Vec::new(),
        };
        if let Err(err) = save_cached_profile(cache_path, &profile) {
            log::warn!(
                "Horizon terrain autotune: failed to save fallback profile cache to {}: {err}",
                cache_path.display()
            );
        }
        Some(TuneOutcome {
            config: cfg,
            recommended_backend: TerrainBackend::Mdi,
            mdi_baseline_ns: report.mdi_baseline_ns,
            flat_baseline_ns: report.flat_baseline_ns,
            hiz_on_ns: report.hiz_on_ns,
            hiz_off_ns: report.hiz_off_ns,
            source: "calibration-fallback",
            calibration_ms,
            candidates: Vec::new(),
        })
    }
}

/// Reads back `pair_count` `(begin, end)` timestamp pairs from `readback_buf` before `deadline`
/// and returns the median GPU duration in nanoseconds.
fn read_median_gpu_ns(
    device: &wgpu::Device,
    submission: wgpu::SubmissionIndex,
    readback_buf: &wgpu::Buffer,
    pair_count: usize,
    ts_period: f64,
    deadline: Instant,
    label: &str,
) -> Option<u64> {
    let slice = readback_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    if !poll_before_deadline(device, submission, deadline) {
        log::warn!(
            "Horizon mesh autotune: timed pass poll timed out for {label} after {}s",
            CALIBRATION_TIMEOUT.as_secs()
        );
        return None;
    }
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .unwrap_or_default();
    match rx.recv_timeout(remaining) {
        Ok(Ok(())) => {
            let median = slice.get_mapped_range().ok().and_then(|data| {
                let raw: Vec<u64> = data
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(u64::from_le_bytes)
                    .collect();
                drop(data);
                let mut samples: Vec<u64> = (0..pair_count)
                    .filter_map(|i| {
                        let s = raw.get(i * 2).copied()?;
                        let e = raw.get(i * 2 + 1).copied()?;
                        (e > s).then(|| ((e - s) as f64 * ts_period).round() as u64)
                    })
                    .collect();
                if samples.is_empty() {
                    return None;
                }
                samples.sort_unstable();
                Some(samples[samples.len() / 2])
            });
            readback_buf.unmap();
            median
        }
        Ok(Err(err)) => {
            log::warn!("Horizon mesh autotune: timestamp readback map failed for {label}: {err}");
            None
        }
        Err(_) => {
            log::warn!(
                "Horizon mesh autotune: timestamp readback timed out for {label} after {}s",
                CALIBRATION_TIMEOUT.as_secs()
            );
            None
        }
    }
}

/// Polls `device` until `submission` completes or `deadline` expires.
fn poll_before_deadline(
    device: &wgpu::Device,
    submission: wgpu::SubmissionIndex,
    deadline: Instant,
) -> bool {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return false;
    };
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(remaining),
        })
        .is_ok()
}

/// Runs the on-device synthetic multi-distance packed meshlet micro-benchmark for each
/// candidate (plus optional MDI baseline and two-phase Mesh Hi-Z A/B comparison) using
/// `TIMESTAMP_QUERY` under a single shared wall-clock deadline.
#[allow(clippy::too_many_arguments)]
pub(in crate::gfx) fn benchmark_candidates(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    group0: &wgpu::BindGroupLayout,
    group1: &wgpu::BindGroupLayout,
    mdi_pipeline: Option<&wgpu::RenderPipeline>,
    flat_pipeline: Option<&wgpu::RenderPipeline>,
    multi_draw: bool,
    cull: Option<&mut crate::gfx::cull::Cull>,
    (color_format, linear_light): (wgpu::TextureFormat, bool),
    sprite_constants: &[(&str, f64)],
    candidates: &[MeshTuneConfig],
) -> BenchmarkReport {
    const BENCH_W: u32 = 1280;
    const BENCH_H: u32 = 720;
    const WARMUP_ITERS: usize = 2;
    const TIMED_ITERS: usize = 6;
    const SECTIONS: usize = 24;
    const QUADS_PER_SECTION: usize = 64 * 64; // 64 meshlets/section * 64 quads = 4,096 quads/section -> 1,536 meshlets total
    const TOTAL_QUADS: usize = SECTIONS * QUADS_PER_SECTION;

    let pipeline_cache =
        horizon_hdr::empty_pipeline_cache(device, Some("Horizon mesh autotune pipeline cache"));

    // Build synthetic multi-distance packed quads (near ~32..96m, mid ~128..256m, far ~320..640m)
    // so both LDS occupancy and sub-pixel primitive culling are exercised realistically.
    let mut arena_words: Vec<[u32; 2]> = Vec::with_capacity(TOTAL_QUADS * 3);
    let mut block_slots: Vec<u32> = Vec::with_capacity((TOTAL_QUADS >> 6) + 1);
    let mut slot_origins: Vec<[f32; 4]> = Vec::with_capacity(SECTIONS);

    for sec in 0..SECTIONS {
        let tier = sec % 3;
        let lateral = ((sec / 3) as f32 - 3.5) * 28.0;
        let dist = match tier {
            0 => 40.0 + (sec as f32) * 2.0,
            1 => 180.0 + (sec as f32) * 4.0,
            _ => 420.0 + (sec as f32) * 10.0,
        };
        let y = -16.0 - (tier as f32) * 24.0;
        slot_origins.push([lateral, y, -dist, 1.0]);

        for q in 0..QUADS_PER_SECTION {
            let slot = sec * QUADS_PER_SECTION + q;
            if slot & 63 == 0 {
                block_slots.push(sec as u32);
            }
            let bx = (q & 15) as u32;
            let bz = ((q >> 4) & 15) as u32;
            let by = ((q >> 8) & 15) as u32;
            // Packed +Z facing quad (axis=2, side=1, start=0, dir=0) facing camera at origin.
            let orient = bx | (by << 4) | (bz << 8) | (2u32 << 12) | (1u32 << 14);
            let lo_x = 0xff_ff_ff_ffu32; // white tint, alpha 255
            let lo_y = 0xff_ff_ff_ffu32; // full brightness all 4 corners
            let lo_z = (16u32 << 6) | (16u32 << 18) | (0b11_10_00_01u32 << 24);
            let hi_x = 0x0fff_0000u32 | u32::from(crate::mesher::OPAQUE_LAYER); // layer 0 (opaque), corner 0 light
            let hi_y = 0x00ff_ffffu32; // corner 1 & 2 light
            let hi_z = 0x0000_0fffu32 | (orient << 12); // bit 31 = 0 (packed, not FULL)
            arena_words.push([lo_x, lo_y]);
            arena_words.push([lo_z, hi_x]);
            arena_words.push([hi_y, hi_z]);
        }
    }

    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune arena"),
        size: (arena_words.len() * std::mem::size_of::<[u32; 2]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&arena_words));

    let block_slots_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune block_slots"),
        size: (block_slots.len() * std::mem::size_of::<u32>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&block_slots_buf, 0, bytemuck::cast_slice(&block_slots));

    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune slot_origins"),
        size: (slot_origins.len() * std::mem::size_of::<[f32; 4]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::VERTEX
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&slot_origins));

    // Minimal Globals with reversed-Z perspective projection looking down -Z.
    let proj = glam::Mat4::perspective_infinite_reverse_rh(
        70.0_f32.to_radians(),
        BENCH_W as f32 / BENCH_H as f32,
        0.05,
    );
    let view = glam::Mat4::look_at_rh(
        glam::Vec3::ZERO,
        glam::Vec3::new(0.0, -0.35, -1.0).normalize(),
        glam::Vec3::Y,
    );
    let vp = proj * view;
    let globals = crate::gfx::Globals {
        view_proj: vp.to_cols_array_2d(),
        fog_color: [0.5, 0.7, 1.0, 1.0],
        fog: [0.0, 1e6, 0.0, 1e6],
        sky_color: [0.5, 0.7, 1.0, 1.0],
        misc: [0.0, 0.0, BENCH_W as f32 / BENCH_H as f32, 0.7],
        inverse_view: view.inverse().to_cols_array_2d(),
        sunrise: [0.0; 4],
        sun: [0.0, 1.0, 0.0, 0.0],
        fog_ends: [1e6, 1e6, 0.0, 0.0],
        end_portal_sprites: [[0.0; 4]; 2],
        time: [0.0; 4],
        crumbling_sprite: [0.0; 4],
        outline_params: [0.0; 4],
        dynamic_lights: [[0.0; 4]; 16],
        colored_lights: [[[0.0; 4]; 2]; 16],
        colored_count: [0; 4],
        emissive_layers: [[0; 4]; 128],
        emissive_count: [0; 4],
        sunrise_fan: [[0.0; 4]; 32],
        filtering: [0.0, 16.0, 0.0, 4.0],
        hdr_light: [0.0; 4],
        hdr_settings: [0.0; 4],
        view_origin: [0.0; 4],
        world_view: [0.0; 4],
        world_warp: crate::gfx::WorldWarp::uniform(None),
    };
    let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune globals"),
        size: std::mem::size_of::<crate::gfx::Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&globals_buf, 0, bytemuck::bytes_of(&globals));

    let sprite_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune sprite"),
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let sprite_views: Vec<wgpu::TextureView> = (0..crate::gfx::bound_sprite_arrays())
        .map(|_| {
            sprite_tex.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        })
        .collect();
    let light_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune lightmap"),
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let light_view = light_tex.create_view(&Default::default());
    let thresh_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune thresholds"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let thresh_view = thresh_tex.create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());

    let group0_bg = crate::gfx::terrain_group(
        device,
        "Mesh autotune group 0",
        group0,
        &globals_buf,
        &sprite_views,
        &sampler,
        &light_view,
        &sampler,
        &thresh_view,
    );

    let group1_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Mesh autotune group 1"),
        layout: group1,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: block_slots_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: arena_buf.as_entire_binding(),
            },
        ],
    });

    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune color"),
        size: wgpu::Extent3d {
            width: BENCH_W,
            height: BENCH_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: color_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let color_view = color_tex.create_view(&Default::default());
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune depth"),
        size: wgpu::Extent3d {
            width: BENCH_W,
            height: BENCH_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&Default::default());

    let mesh_resources = (!candidates.is_empty()).then(|| {
        let group2_layout = super::mesh_shader::bind_group_layout(device);
        let pipe_layout =
            super::mesh_shader::pipeline_layout(device, group0, group1, &group2_layout);
        let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, linear_light);
        let mut plain_constants =
            Vec::with_capacity(sprite_constants.len() + frame_consts.len() + 1);
        plain_constants.extend_from_slice(sprite_constants);
        plain_constants.push(("HDR_LIGHTING", 0.0));
        plain_constants.extend_from_slice(&frame_consts);

        let draw_params = super::mesh_shader::MeshDrawParams::new(
            super::mesh_shader::PASS_OPAQUE,
            0,
            BENCH_W as f32,
            BENCH_H as f32,
        );
        let draw_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Mesh autotune draw uniform"),
            size: std::mem::size_of::<super::mesh_shader::MeshDrawParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&draw_uniform, 0, bytemuck::bytes_of(&draw_params));
        (group2_layout, pipe_layout, plain_constants, draw_uniform)
    });

    let query_count = (TIMED_ITERS * 2) as u32;
    let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("Mesh autotune timestamps"),
        ty: wgpu::QueryType::Timestamp,
        count: query_count,
    });
    let query_bytes = u64::from(query_count) * 8;
    let resolve_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune query resolve"),
        size: query_bytes,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune query readback"),
        size: query_bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let limits = device.limits();
    let max_dim = limits.max_mesh_workgroups_per_dimension.clamp(1, 65_535);
    let max_total = limits.max_mesh_workgroup_total_count.max(1);
    let ts_period = f64::from(queue.get_timestamp_period());
    if !ts_period.is_finite() || ts_period <= 0.0 {
        log::warn!(
            "Horizon terrain autotune: invalid timestamp period ({ts_period}); skipping calibration"
        );
        return BenchmarkReport::default();
    }

    let mut report = BenchmarkReport {
        candidates: Vec::with_capacity(candidates.len()),
        ..Default::default()
    };
    let mut best_pipeline: Option<(MeshTuneConfig, u64, wgpu::RenderPipeline)> = None;
    let mut first_candidate: Option<(
        MeshTuneConfig,
        wgpu::RenderPipeline,
        wgpu::BindGroup,
        (u32, u32, u32),
    )> = None;
    let mut clock_warmed = false;
    let deadline = Instant::now() + CALIBRATION_TIMEOUT;

    if let Some((group2_layout, pipe_layout, plain_constants, draw_uniform)) =
        mesh_resources.as_ref()
    {
        for &cfg in candidates {
            if Instant::now() >= deadline {
                log::warn!(
                    "Horizon mesh autotune: calibration deadline ({}s) exceeded; using {} \
                     collected timings",
                    CALIBRATION_TIMEOUT.as_secs(),
                    report.candidates.len()
                );
                return report;
            }
            let sq = cfg.slice_quads as usize;
            let total_slices = TOTAL_QUADS.div_ceil(sq);
            let mut slices: Vec<[u32; 4]> = Vec::with_capacity(total_slices);
            for s in 0..total_slices {
                let first_q = s * sq;
                let count = (TOTAL_QUADS - first_q).min(sq) as u32;
                let sec = (first_q / QUADS_PER_SECTION) as u32;
                let vbase = 0x1000_0000u32 + (first_q as u32) * 4;
                slices.push([vbase, count, sec, 0]);
            }
            let (wg_x, wg_y, wg_z) =
                super::mesh_shader::dispatch_2d(total_slices as u32, max_dim, max_total);
            let clamped_slices = (total_slices as u32).min(wg_x.saturating_mul(wg_y));
            let mut meta = [0u32; 32];
            meta[3] = clamped_slices;
            meta[8] = wg_x.max(1);

            let slices_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Mesh autotune slices"),
                size: (slices.len() * 16) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&slices_buf, 0, bytemuck::cast_slice(&slices));

            let meta_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Mesh autotune meta"),
                size: (meta.len() * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&meta_buf, 0, bytemuck::cast_slice(&meta));

            let group2_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Mesh autotune group 2"),
                layout: group2_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: slices_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: draw_uniform,
                            offset: 0,
                            size: std::num::NonZeroU64::new(std::mem::size_of::<
                                super::mesh_shader::MeshDrawParams,
                            >() as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: meta_buf.as_entire_binding(),
                    },
                ],
            });

            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Mesh autotune candidate shader"),
                source: wgpu::ShaderSource::Wgsl(super::mesh_shader::shader_with(cfg).into()),
            });
            let pipeline = super::mesh_shader::create_mesh_terrain_pipeline_cached(
                device,
                Some(pipe_layout),
                &module,
                "fs_opaque",
                color_format,
                Some(wgpu::TextureFormat::Depth32Float),
                plain_constants,
                pipeline_cache.as_ref(),
            );

            // Submit warmup passes first so pipeline/clock ramp-up and query pool state are settled
            // before the timed submission. On the very first candidate, run two clock-ramp batches
            // (~40-60 ms on RDNA2) plus a dummy timestamp resolve so GPU boost clocks are fully awake
            // before candidate 0 is timed.
            let ramp_batches = if clock_warmed { 1 } else { 3 };
            let warmup_count = if clock_warmed { WARMUP_ITERS } else { 20 };
            for batch in 0..ramp_batches {
                let mut warmup_enc =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("Mesh autotune warmup"),
                    });
                for i in 0..warmup_count {
                    let dummy_ts = (!clock_warmed && batch == 0 && i == 0).then_some(
                        wgpu::RenderPassTimestampWrites {
                            query_set: &query_set,
                            beginning_of_pass_write_index: Some(0),
                            end_of_pass_write_index: Some(1),
                        },
                    );
                    let mut pass = warmup_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Mesh autotune warmup pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(0.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: dummy_ts,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &group0_bg, &[]);
                    pass.set_bind_group(1, &group1_bg, &[]);
                    pass.set_bind_group(2, &group2_bg, &[0]);
                    pass.draw_mesh_tasks(wg_x, wg_y, wg_z);
                }
                if !clock_warmed && batch == 0 {
                    warmup_enc.resolve_query_set(&query_set, 0..2, &resolve_buf, 0);
                }
                let warmup_sub = queue.submit(Some(warmup_enc.finish()));
                if !poll_before_deadline(device, warmup_sub, deadline) {
                    log::warn!(
                        "Horizon mesh autotune: warmup timed out for {} after {}s; falling back",
                        cfg.tag(),
                        CALIBRATION_TIMEOUT.as_secs()
                    );
                    return BenchmarkReport::default();
                }
            }
            clock_warmed = true;

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Mesh autotune bench"),
            });
            for i in 0..TIMED_ITERS {
                let ts_writes = Some(wgpu::RenderPassTimestampWrites {
                    query_set: &query_set,
                    beginning_of_pass_write_index: Some((i * 2) as u32),
                    end_of_pass_write_index: Some((i * 2 + 1) as u32),
                });
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: ts_writes,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group0_bg, &[]);
                pass.set_bind_group(1, &group1_bg, &[]);
                pass.set_bind_group(2, &group2_bg, &[0]);
                pass.draw_mesh_tasks(wg_x, wg_y, wg_z);
            }
            encoder.resolve_query_set(&query_set, 0..query_count, &resolve_buf, 0);
            encoder.copy_buffer_to_buffer(&resolve_buf, 0, &readback_buf, 0, query_bytes);
            let timed_sub = queue.submit(Some(encoder.finish()));

            if let Some(median) = read_median_gpu_ns(
                device,
                timed_sub,
                &readback_buf,
                TIMED_ITERS,
                ts_period,
                deadline,
                &cfg.tag(),
            ) {
                let idx = report.candidates.len();
                report.candidates.push(CandidateTiming {
                    config: cfg,
                    median_gpu_ns: median,
                });
                if idx == 0 {
                    first_candidate = Some((cfg, pipeline, group2_bg, (wg_x, wg_y, wg_z)));
                } else if best_pipeline.as_ref().is_none_or(|(_, ns, _)| median < *ns) {
                    best_pipeline = Some((cfg, median, pipeline));
                }
            } else if Instant::now() >= deadline {
                return report;
            }
        }
    }

    // Re-measure candidate 0 once while GPU boost clocks are hot if it suffered an initial
    // PMU/shader-cache ramp penalty (>1.5x slower than the fastest subsequent candidate).
    if let Some((cfg0, pipe0, bg0, (wg_x, wg_y, wg_z))) = first_candidate {
        let mut ns0 = report
            .candidates
            .first()
            .map_or(u64::MAX, |c| c.median_gpu_ns);
        let min_other = report
            .candidates
            .iter()
            .skip(1)
            .map(|c| c.median_gpu_ns)
            .min();
        if let Some(other) = min_other
            && u128::from(ns0) * 2 > u128::from(other) * 3
            && Instant::now() < deadline
        {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Mesh autotune candidate 0 re-measure"),
            });
            for i in 0..TIMED_ITERS {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune re-measure pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                        query_set: &query_set,
                        beginning_of_pass_write_index: Some((i * 2) as u32),
                        end_of_pass_write_index: Some((i * 2 + 1) as u32),
                    }),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&pipe0);
                pass.set_bind_group(0, &group0_bg, &[]);
                pass.set_bind_group(1, &group1_bg, &[]);
                pass.set_bind_group(2, &bg0, &[0]);
                pass.draw_mesh_tasks(wg_x, wg_y, wg_z);
            }
            encoder.resolve_query_set(&query_set, 0..query_count, &resolve_buf, 0);
            encoder.copy_buffer_to_buffer(&resolve_buf, 0, &readback_buf, 0, query_bytes);
            let sub = queue.submit(Some(encoder.finish()));
            if let Some(warm_ns) = read_median_gpu_ns(
                device,
                sub,
                &readback_buf,
                TIMED_ITERS,
                ts_period,
                deadline,
                &cfg0.tag(),
            ) && warm_ns < ns0
            {
                ns0 = warm_ns;
                if let Some(entry) = report.candidates.first_mut() {
                    entry.median_gpu_ns = warm_ns;
                }
            }
        }
        if best_pipeline.as_ref().is_none_or(|(_, ns, _)| ns0 <= *ns) {
            best_pipeline = Some((cfg0, ns0, pipe0));
        }
    }

    // 2a. Apples-to-apples per-section MDI baseline (`vs_section_opaque` + `fs_opaque`, vertex
    //     slot 1 = per-section origin, shared 1-section quad index buffer across 24 draws using
    //     `multi_draw_indexed_indirect` when supported — matching `gfx.rs`).
    if let Some(mdi_pipe) = mdi_pipeline
        && Instant::now() < deadline
    {
        let mut sec_indices: Vec<u32> = Vec::with_capacity(QUADS_PER_SECTION * 6);
        for q in 0..QUADS_PER_SECTION as u32 {
            let v = q * 4;
            sec_indices.extend_from_slice(&[v, v + 1, v + 2, v + 2, v + 3, v]);
        }
        let sec_index_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Mesh autotune per-section MDI indices"),
            size: (sec_indices.len() * std::mem::size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&sec_index_buf, 0, bytemuck::cast_slice(&sec_indices));
        let sec_index_count = sec_indices.len() as u32;
        let packed_base = crate::mesher::packed::PACKED_BASE;
        let indirect_buf = multi_draw.then(|| {
            let args: Vec<[u32; 5]> = (0..SECTIONS as u32)
                .map(|sec| {
                    let base_v = packed_base + sec * (QUADS_PER_SECTION as u32) * 4;
                    [sec_index_count, 1, 0, base_v, sec]
                })
                .collect();
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Mesh autotune MDI indirect args"),
                size: (args.len() * std::mem::size_of::<[u32; 5]>()) as u64,
                usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buf, 0, bytemuck::cast_slice(&args));
            buf
        });
        let draw_mdi = |pass: &mut wgpu::RenderPass<'_>| {
            pass.set_pipeline(mdi_pipe);
            pass.set_bind_group(0, &group0_bg, &[]);
            pass.set_bind_group(1, &group1_bg, &[]);
            pass.set_vertex_buffer(1, origins_buf.slice(..));
            pass.set_index_buffer(sec_index_buf.slice(..), wgpu::IndexFormat::Uint32);
            if let Some(ref indirect) = indirect_buf {
                pass.multi_draw_indexed_indirect(indirect, 0, SECTIONS as u32);
            } else {
                for sec in 0..SECTIONS as u32 {
                    let base_v = (packed_base + sec * (QUADS_PER_SECTION as u32) * 4) as i32;
                    pass.draw_indexed(0..sec_index_count, base_v, sec..sec + 1);
                }
            }
        };

        let ramp_batches = if clock_warmed { 1 } else { 3 };
        let warmup_count = if clock_warmed { WARMUP_ITERS } else { 20 };
        let mut warmup_ok = true;
        for batch in 0..ramp_batches {
            let mut warmup_enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Mesh autotune MDI warmup"),
            });
            for i in 0..warmup_count {
                let dummy_ts = (!clock_warmed && batch == 0 && i == 0).then_some(
                    wgpu::RenderPassTimestampWrites {
                        query_set: &query_set,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: Some(1),
                    },
                );
                let mut pass = warmup_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune MDI warmup pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: dummy_ts,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                draw_mdi(&mut pass);
            }
            if !clock_warmed && batch == 0 {
                warmup_enc.resolve_query_set(&query_set, 0..2, &resolve_buf, 0);
            }
            let warmup_sub = queue.submit(Some(warmup_enc.finish()));
            if !poll_before_deadline(device, warmup_sub, deadline) {
                warmup_ok = false;
                break;
            }
        }
        clock_warmed = true;
        if warmup_ok {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Mesh autotune MDI bench"),
            });
            for i in 0..TIMED_ITERS {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune MDI pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                        query_set: &query_set,
                        beginning_of_pass_write_index: Some((i * 2) as u32),
                        end_of_pass_write_index: Some((i * 2 + 1) as u32),
                    }),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                draw_mdi(&mut pass);
            }
            encoder.resolve_query_set(&query_set, 0..query_count, &resolve_buf, 0);
            encoder.copy_buffer_to_buffer(&resolve_buf, 0, &readback_buf, 0, query_bytes);
            let timed_sub = queue.submit(Some(encoder.finish()));
            report.mdi_baseline_ns = read_median_gpu_ns(
                device,
                timed_sub,
                &readback_buf,
                TIMED_ITERS,
                ts_period,
                deadline,
                "mdi-baseline",
            );
        }
    }

    // 2b. Apples-to-apples Flat pulled baseline (`vs_section_flat_opaque` + `fs_opaque`,
    //     single draw call reading `block_slots`, matching `gfx/flat.rs`).
    if let Some(flat_pipe) = flat_pipeline
        && Instant::now() < deadline
    {
        let mut indices: Vec<u32> = Vec::with_capacity(TOTAL_QUADS * 6);
        for q in 0..TOTAL_QUADS as u32 {
            let v = q * 4;
            indices.extend_from_slice(&[v, v + 1, v + 2, v + 2, v + 3, v]);
        }
        let index_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Mesh autotune Flat indices"),
            size: (indices.len() * std::mem::size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&index_buf, 0, bytemuck::cast_slice(&indices));
        let index_count = indices.len() as u32;
        let base_vertex = crate::mesher::packed::PACKED_BASE as i32;

        let flat_warmup = if clock_warmed { WARMUP_ITERS } else { 12 };
        let mut warmup_enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Mesh autotune Flat warmup"),
        });
        for _ in 0..flat_warmup {
            let mut pass = warmup_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Mesh autotune Flat warmup pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(flat_pipe);
            pass.set_bind_group(0, &group0_bg, &[]);
            pass.set_bind_group(1, &group1_bg, &[]);
            pass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..index_count, base_vertex, 0..1);
        }
        let warmup_sub = queue.submit(Some(warmup_enc.finish()));
        if poll_before_deadline(device, warmup_sub, deadline) {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Mesh autotune Flat bench"),
            });
            for i in 0..TIMED_ITERS {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune Flat pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                        query_set: &query_set,
                        beginning_of_pass_write_index: Some((i * 2) as u32),
                        end_of_pass_write_index: Some((i * 2 + 1) as u32),
                    }),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(flat_pipe);
                pass.set_bind_group(0, &group0_bg, &[]);
                pass.set_bind_group(1, &group1_bg, &[]);
                pass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..index_count, base_vertex, 0..1);
            }
            encoder.resolve_query_set(&query_set, 0..query_count, &resolve_buf, 0);
            encoder.copy_buffer_to_buffer(&resolve_buf, 0, &readback_buf, 0, query_bytes);
            let timed_sub = queue.submit(Some(encoder.finish()));
            report.flat_baseline_ns = read_median_gpu_ns(
                device,
                timed_sub,
                &readback_buf,
                TIMED_ITERS,
                ts_period,
                deadline,
                "flat-baseline",
            );
        }
    }

    // 3. Optional Mesh Hi-Z A/B benchmark on an RD-32-scale occluded fixture (6 near wall sections
    //    covering 72 occluded far sections = 78 sections / 4,992 meshlets / 319k quads) comparing
    //    single-pass mesh vs steady-state two-phase Mesh+Hi-Z.
    if let (Some((best_cfg, _, best_pipe)), Some(cull_ref)) = (best_pipeline.as_ref(), cull)
        && cull_ref.hiz_read_layout().is_some()
        && Instant::now() < deadline
    {
        let (hiz_on, hiz_off) = benchmark_mesh_hiz(
            device,
            queue,
            cull_ref,
            *best_cfg,
            best_pipe,
            group1,
            &group0_bg,
            &arena_words,
            &color_view,
            &depth_view,
            color_format,
            vp,
            &query_set,
            &resolve_buf,
            &readback_buf,
            query_count,
            query_bytes,
            ts_period,
            deadline,
            QUADS_PER_SECTION,
            TIMED_ITERS,
        );
        report.hiz_on_ns = hiz_on;
        report.hiz_off_ns = hiz_off;
    }

    report
}

/// Benchmarks single-pass mesh rendering vs steady-state two-phase Mesh+Hi-Z occlusion on a
/// 78-section (6 near + 72 occluded far, ~319k quads) fixture using frame-boundary timestamp markers.
#[allow(clippy::too_many_arguments)]
fn benchmark_mesh_hiz(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cull: &mut crate::gfx::cull::Cull,
    best_cfg: MeshTuneConfig,
    best_pipe: &wgpu::RenderPipeline,
    group1: &wgpu::BindGroupLayout,
    group0_bg: &wgpu::BindGroup,
    base_arena_words: &[[u32; 2]],
    color_view: &wgpu::TextureView,
    depth_view: &wgpu::TextureView,
    color_format: wgpu::TextureFormat,
    vp: glam::Mat4,
    query_set: &wgpu::QuerySet,
    resolve_buf: &wgpu::Buffer,
    readback_buf: &wgpu::Buffer,
    query_count: u32,
    query_bytes: u64,
    ts_period: f64,
    deadline: Instant,
    quads_per_section: usize,
    timed_iters: usize,
) -> (Option<u64>, Option<u64>) {
    const HIZ_NEAR_SECTIONS: usize = 6;
    const HIZ_TOTAL_SECTIONS: usize = 78; // 6 near wall + 72 occluded far (~319k quads, 4,992 meshlets)
    let Some(mut store) =
        super::mesh_shader::new_store(device, cull.hiz_read_layout(), best_cfg.with_hiz(true))
    else {
        return (None, None);
    };

    // Build compact 78-section arena (~7.6 MB) by tiling one section's packed quads cleanly.
    let sec_words = quads_per_section * 3;
    let one_sec = &base_arena_words[..sec_words.min(base_arena_words.len())];
    let mut occl_arena: Vec<[u32; 2]> = Vec::with_capacity(HIZ_TOTAL_SECTIONS * sec_words);
    let mut occl_blocks: Vec<u32> =
        Vec::with_capacity(HIZ_TOTAL_SECTIONS * (quads_per_section >> 6) + 1);
    let mut occl_origins: Vec<[f32; 4]> = Vec::with_capacity(HIZ_TOTAL_SECTIONS);
    let mut descs: Vec<crate::mesher::meshlet::MeshletDesc> = Vec::with_capacity(64);
    for m in 0..64u32 {
        descs.push(crate::mesher::meshlet::MeshletDesc {
            quad_offset: m * 64,
            quad_count: 64,
            // Bucket 2 (`Sides::OTHER`) hits `default: { return true; }` in `meshlet_facing`, so
            // all 4,992 meshlets actually reach frustum + Hi-Z occlusion testing rather than
            // being direction-culled (`0` is `+X`, `6` is `-Y`).
            bucket: 2,
            flags: 0,
            plane_quant: 0,
            sub_aabb: [0, 0, 0, 16, 16, 16],
            padding: [0; 2],
        });
    }
    let packed_base = crate::mesher::packed::PACKED_BASE;
    for sec in 0..HIZ_TOTAL_SECTIONS {
        occl_arena.extend_from_slice(one_sec);
        occl_blocks.extend(std::iter::repeat_n(sec as u32, quads_per_section >> 6));
        let (x, y, z) = if sec < HIZ_NEAR_SECTIONS {
            let col = (sec % 3) as f32 - 1.0;
            let row = (sec / 3) as f32;
            (col * 16.0 - 8.0, -24.0 + row * 16.0, -24.0)
        } else {
            let idx = sec - HIZ_NEAR_SECTIONS;
            let col = (idx % 3) as f32 - 1.0;
            let layer = (idx / 3) as f32;
            (
                col * 12.0 - 6.0,
                -22.0 + (layer % 2.0) * 10.0,
                -96.0 - layer * 10.0,
            )
        };
        occl_origins.push([x, y, z, 1.0]);
        let solid_base = packed_base + (sec * quads_per_section * 4) as u32;
        store.insert_section_at(0, solid_base, [sec as i32, 0, 0], &descs);
    }

    let occl_arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune Hi-Z arena"),
        size: (occl_arena.len() * std::mem::size_of::<[u32; 2]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&occl_arena_buf, 0, bytemuck::cast_slice(&occl_arena));
    let occl_blocks_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune Hi-Z block_slots"),
        size: (occl_blocks.len() * std::mem::size_of::<u32>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&occl_blocks_buf, 0, bytemuck::cast_slice(&occl_blocks));
    let occl_origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune Hi-Z origins"),
        size: (occl_origins.len() * std::mem::size_of::<[f32; 4]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&occl_origins_buf, 0, bytemuck::cast_slice(&occl_origins));
    let group1_occl = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Mesh autotune Hi-Z group 1"),
        layout: group1,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: occl_blocks_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: occl_origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: occl_arena_buf.as_entire_binding(),
            },
        ],
    });

    let marker_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Mesh autotune timestamp marker"),
        source: wgpu::ShaderSource::Wgsl(crate::gfx::timing::MARKER.into()),
    });
    let marker_pipe = crate::gfx::timing::end_pipeline(device, &marker_mod, color_format);
    let mark = |enc: &mut wgpu::CommandEncoder, idx: u32, is_end: bool| {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Mesh autotune frame mark"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                query_set,
                beginning_of_pass_write_index: (!is_end).then_some(idx),
                end_of_pass_write_index: is_end.then_some(idx),
            }),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&marker_pipe);
        pass.set_scissor_rect(0, 0, 1, 1);
        pass.draw(0..3, 0..1);
    };

    cull.bind_depth(device, depth_view);
    let mut uploads = crate::gfx::upload::Uploads::new(device);
    let planes = [[0.0f32, 0.0, -1.0, 1000.0]; 6];
    let vp_arr = vp.to_cols_array_2d();
    let depth_size = depth_view.texture().size();
    let viewport = [depth_size.width as f32, depth_size.height as f32];

    let mut run_mode = |occlude: bool, warmup: usize, label: &str| -> Option<u64> {
        if Instant::now() >= deadline {
            return None;
        }
        let mut warm_enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Mesh autotune Hi-Z warmup"),
        });
        for _ in 0..warmup {
            store.prepare_gpu_cull_pages(
                device,
                &mut uploads,
                &mut warm_enc,
                |p| (p == 0).then_some(&group1_occl),
                glam::DVec3::ZERO,
                planes,
                vp_arr,
                [0.0; 4],
                viewport,
                true,
                occlude,
                None,
            )?;
            {
                let mut rpass = warm_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune Hi-Z phase 1"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rpass.set_pipeline(best_pipe);
                rpass.set_bind_group(0, group0_bg, &[]);
                rpass.set_bind_group(1, &group1_occl, &[]);
                if let Some(draw) = store.page_draw(0, super::mesh_shader::PASS_OPAQUE) {
                    rpass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                    rpass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                }
            }
            if occlude {
                cull.build_hiz(&mut warm_enc, None);
                if let Some(hiz_bg) = cull.hiz_read_group() {
                    store.run_phase2_hiz(
                        &mut warm_enc,
                        |p| (p == 0).then_some(&group1_occl),
                        hiz_bg,
                        None,
                    );
                    let mut rpass = warm_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Mesh autotune Hi-Z phase 2"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    rpass.set_pipeline(best_pipe);
                    rpass.set_bind_group(0, group0_bg, &[]);
                    rpass.set_bind_group(1, &group1_occl, &[]);
                    if let Some(draw) = store.page_draw(0, super::mesh_shader::PASS_OPAQUE) {
                        rpass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                        rpass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                    }
                }
            }
        }
        uploads.finish(&warm_enc);
        let warm_sub = queue.submit(Some(warm_enc.finish()));
        if !poll_before_deadline(device, warm_sub, deadline) {
            return None;
        }

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Mesh autotune Hi-Z bench"),
        });
        for i in 0..timed_iters {
            mark(&mut enc, (i * 2) as u32, false);
            store.prepare_gpu_cull_pages(
                device,
                &mut uploads,
                &mut enc,
                |p| (p == 0).then_some(&group1_occl),
                glam::DVec3::ZERO,
                planes,
                vp_arr,
                [0.0; 4],
                viewport,
                true,
                occlude,
                None,
            )?;
            {
                let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune Hi-Z timed phase 1"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rpass.set_pipeline(best_pipe);
                rpass.set_bind_group(0, group0_bg, &[]);
                rpass.set_bind_group(1, &group1_occl, &[]);
                if let Some(draw) = store.page_draw(0, super::mesh_shader::PASS_OPAQUE) {
                    rpass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                    rpass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                }
            }
            if occlude {
                cull.build_hiz(&mut enc, None);
                if let Some(hiz_bg) = cull.hiz_read_group() {
                    store.run_phase2_hiz(
                        &mut enc,
                        |p| (p == 0).then_some(&group1_occl),
                        hiz_bg,
                        None,
                    );
                    let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Mesh autotune Hi-Z timed phase 2"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: color_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: depth_view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    rpass.set_pipeline(best_pipe);
                    rpass.set_bind_group(0, group0_bg, &[]);
                    rpass.set_bind_group(1, &group1_occl, &[]);
                    if let Some(draw) = store.page_draw(0, super::mesh_shader::PASS_OPAQUE) {
                        rpass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                        rpass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                    }
                }
            }
            mark(&mut enc, (i * 2 + 1) as u32, true);
        }
        enc.resolve_query_set(query_set, 0..query_count, resolve_buf, 0);
        enc.copy_buffer_to_buffer(resolve_buf, 0, readback_buf, 0, query_bytes);
        uploads.finish(&enc);
        let sub = queue.submit(Some(enc.finish()));
        read_median_gpu_ns(
            device,
            sub,
            readback_buf,
            timed_iters,
            ts_period,
            deadline,
            label,
        )
    };

    let hiz_off = run_mode(false, 2, "mesh-hiz-off");
    let hiz_on = run_mode(true, 5, "mesh-hiz-on");
    (hiz_on, hiz_off)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_adapter(
        vendor: u32,
        device: u32,
        driver_info: &str,
        subgroup_min: u32,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: "Test GPU".to_owned(),
            vendor,
            device,
            device_type: wgpu::DeviceType::DiscreteGpu,
            device_pci_bus_id: String::new(),
            driver: "TestDriver".to_owned(),
            driver_info: driver_info.to_owned(),
            backend: wgpu::Backend::Vulkan,
            subgroup_min_size: subgroup_min,
            subgroup_max_size: 64,
            transient_saves_memory: Some(false),
            limit_bucket: None,
        }
    }

    #[test]
    fn analytical_pruning_respects_strict_and_high_end_limits() {
        // Strict limits: 16 KiB LDS, 128 output vertices, 64 primitives, 32 invocations.
        let strict = wgpu::Limits {
            max_compute_workgroup_storage_size: 16 * 1024,
            max_mesh_output_vertices: 128,
            max_mesh_output_primitives: 64,
            max_mesh_invocations_per_workgroup: 32,
            max_mesh_invocations_per_dimension: 32,
            ..Default::default()
        };

        let amd_info = fake_adapter(0x1002, 0x73df, "26.11.2", 32);
        let strict_cands = prune_candidates(&strict, &amd_info);
        assert!(!strict_cands.is_empty());
        assert!(strict_cands.len() <= 6);
        for c in &strict_cands {
            assert!(
                c.workgroup_size <= 32,
                "strict limits must prune workgroup_size=64, got {c:?}"
            );
            assert!(config_fits_limits(*c, &strict));
        }

        // Ultra-tight 8 KiB LDS + 64 output vertices on a non-AMD GPU: prunes slice_quads=32, keeps 8 & 16.
        let nv_info = fake_adapter(0x10de, 0x2684, "566.14", 32);
        let mut tight = strict.clone();
        tight.max_compute_workgroup_storage_size = 8 * 1024;
        tight.max_mesh_output_vertices = 64;
        tight.max_mesh_output_primitives = 32;
        let tight_cands = prune_candidates(&tight, &nv_info);
        assert!(tight_cands.iter().all(|c| c.slice_quads <= 16));
        assert!(tight_cands.iter().any(|c| c.slice_quads == 8));

        // High-end RDNA2/Ada limits: 32 KiB LDS, 256 verts, 256 prims, 128 invocations.
        let hi = wgpu::Limits {
            max_compute_workgroup_storage_size: 32 * 1024,
            max_mesh_output_vertices: 256,
            max_mesh_output_primitives: 256,
            max_mesh_invocations_per_workgroup: 128,
            max_mesh_invocations_per_dimension: 128,
            ..Default::default()
        };
        let hi_cands = prune_candidates(&hi, &nv_info);
        assert_eq!(hi_cands.len(), 6);
        assert!(hi_cands.iter().any(|c| c.slice_quads == 8));
        assert!(hi_cands.iter().any(|c| c.slice_quads == 16));
        assert!(hi_cands.iter().any(|c| c.slice_quads == 32));
        assert!(hi_cands.iter().any(|c| c.primitive_cull));
        assert!(hi_cands.iter().any(|c| !c.primitive_cull));
        // AMD high-end prunes slice_quads=8 (<32 prims) for NGG stability.
        let amd_hi = prune_candidates(&hi, &amd_info);
        assert_eq!(amd_hi.len(), 6);
        assert!(amd_hi.iter().all(|c| c.slice_quads >= 16));

        // Wave64-only GPU prefers workgroup_size = 64 first, with primitive culling off.
        let gcn_info = fake_adapter(0x1002, 0x67df, "26.11.2", 64);
        let gcn_default = analytical_default(&hi, &gcn_info).expect("wave64 default");
        assert_eq!(gcn_default.workgroup_size, 64);
        assert!(
            !gcn_default.primitive_cull,
            "analytical default must leave primitive culling disabled"
        );
        assert!(!analytical_default(&hi, &amd_info).unwrap().primitive_cull);
        assert!(!analytical_default(&hi, &nv_info).unwrap().primitive_cull);
        assert!(!MeshTuneConfig::default().primitive_cull);

        // Forced override exceeding strict device limits falls back to checked nocull default.
        let (forced_fallback, src) = resolve_forced_config(
            MeshTuneConfig::with_params(32, 64, false),
            &strict,
            &amd_info,
        )
        .expect("fallback on strict limits");
        assert_eq!(src, "env-override-fallback");
        assert!(config_fits_limits(forced_fallback, &strict));
        assert!(!forced_fallback.primitive_cull);

        // Supported forced override is preserved verbatim (including explicit cull).
        let (forced_ok, src_ok) = resolve_forced_config(
            MeshTuneConfig::with_params(16, 32, true),
            &strict,
            &amd_info,
        )
        .expect("supported override");
        assert_eq!(src_ok, "env-override");
        assert_eq!(forced_ok, MeshTuneConfig::with_params(16, 32, true));

        // Zeroed/impossible limits produce no candidates and disable mesh backend cleanly.
        let impossible = wgpu::Limits {
            max_mesh_output_vertices: 16,
            max_mesh_output_primitives: 8,
            max_mesh_invocations_per_workgroup: 8,
            ..Default::default()
        };
        assert!(prune_candidates(&impossible, &nv_info).is_empty());
        assert!(analytical_default(&impossible, &nv_info).is_none());
        assert!(
            resolve_forced_config(
                MeshTuneConfig::with_params(8, 16, false),
                &impossible,
                &nv_info,
            )
            .is_none()
        );
    }

    #[test]
    fn fits_output_prunes_32_quad_slices_for_material_wire_under_32kib() {
        const GUARANTEED_MIN_OUTPUT_BYTES: u32 = 32 * 1024;
        const MATERIAL_WIRE_BYTES: u32 = 256;

        let slice8 = MeshTuneConfig::with_params(8, 16, false);
        let slice16 = MeshTuneConfig::with_params(16, 32, false);
        let slice32 = MeshTuneConfig::with_params(32, 64, false);

        // 8-quad and 16-quad slices fit ~256 B/vertex HorizonMaterialOut under 32 KiB.
        assert!(slice8.fits_output(MATERIAL_WIRE_BYTES, GUARANTEED_MIN_OUTPUT_BYTES));
        assert!(slice16.fits_output(MATERIAL_WIRE_BYTES, GUARANTEED_MIN_OUTPUT_BYTES));
        // 32-quad slices (128 verts * 256 B = 32 KiB before primitives/header) exceed 32 KiB.
        assert!(!slice32.fits_output(MATERIAL_WIRE_BYTES, GUARANTEED_MIN_OUTPUT_BYTES));

        // Existing TERRAIN_WIRE_BYTES budget remains identical for all slice sizes.
        for cfg in [slice8, slice16, slice32] {
            let exact = cfg.estimated_lds_bytes();
            assert_eq!(exact, cfg.estimated_output_bytes(TERRAIN_WIRE_BYTES));
            assert!(cfg.fits_output(TERRAIN_WIRE_BYTES, exact));
            assert!(!cfg.fits_output(TERRAIN_WIRE_BYTES, exact - 1));
        }
    }

    #[test]
    fn directive_parsing_handles_all_modes_and_overrides() {
        assert_eq!(TuneDirective::parse(None, None), TuneDirective::Auto);
        assert_eq!(
            TuneDirective::parse(Some("auto"), None),
            TuneDirective::Auto
        );
        assert_eq!(
            TuneDirective::parse(Some("default"), None),
            TuneDirective::DefaultOnly
        );
        assert_eq!(
            TuneDirective::parse(Some("rebench"), None),
            TuneDirective::Rebench
        );
        assert_eq!(
            TuneDirective::parse(Some("8,16,cull"), None),
            TuneDirective::Forced(MeshTuneConfig::with_params(8, 16, true))
        );
        assert_eq!(
            TuneDirective::parse(Some("32,64,nocull"), None),
            TuneDirective::Forced(MeshTuneConfig::with_params(32, 64, false))
        );
        assert_eq!(
            TuneDirective::parse(Some("16,16,nocull,nohiz"), None),
            TuneDirective::Forced(MeshTuneConfig::with_params(16, 16, false).with_hiz(false))
        );
        assert_eq!(
            MeshTuneConfig::with_params(16, 16, false)
                .with_hiz(false)
                .tag(),
            "16x16+nocull+nohiz"
        );
        // Invalid (8, 32) has wg_size (32) > max_primitives (16), so ignored -> Auto.
        assert_eq!(
            TuneDirective::parse(Some("8,32,cull"), None),
            TuneDirective::Auto
        );
        // Invalid 4th Hi-Z token -> ignored -> Auto.
        assert_eq!(
            TuneDirective::parse(Some("16,16,nocull,maybe"), None),
            TuneDirective::Auto
        );
        // Backend & Hi-Z decision helpers (5% hysteresis favoring MDI across {Mdi, Flat, Mesh}).
        assert_eq!(
            choose_backend(Some(950), Some(1_000), None),
            TerrainBackend::Mesh
        );
        assert_eq!(
            choose_backend(Some(951), Some(1_000), None),
            TerrainBackend::Mdi
        );
        assert_eq!(
            choose_backend(Some(1_200), Some(1_000), None),
            TerrainBackend::Mdi
        );
        assert_eq!(choose_backend(Some(500), None, None), TerrainBackend::Mdi);
        // Non-mesh GPU (MDI vs Flat): Flat wins only if >=5% faster than MDI.
        assert_eq!(
            choose_backend(None, Some(1_000), Some(950)),
            TerrainBackend::Flat
        );
        assert_eq!(
            choose_backend(None, Some(1_000), Some(960)),
            TerrainBackend::Mdi
        );
        // 3-way: fastest beating MDI wins.
        assert_eq!(
            choose_backend(Some(800), Some(1_000), Some(900)),
            TerrainBackend::Mesh
        );
        assert_eq!(
            choose_backend(Some(900), Some(1_000), Some(800)),
            TerrainBackend::Flat
        );
        assert!(choose_hiz(Some(400), Some(700)));
        assert!(!choose_hiz(Some(700), Some(700)));
        assert!(!choose_hiz(Some(800), Some(700)));
        assert!(choose_hiz(None, Some(700)));
        // Legacy HORIZON_MESH_SLICE_QUADS fallback.
        assert_eq!(
            TuneDirective::parse(None, Some("32")),
            TuneDirective::Forced(MeshTuneConfig::new(32))
        );
    }

    #[test]
    fn atomic_profile_cache_round_trip_invalidation_and_corrupt_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cache").join("mesh-shader-tune.json");
        let info_a = fake_adapter(0x1002, 0x73df, "26.11.2", 32);
        let info_b = fake_adapter(0x1002, 0x73df, "26.12.0", 32);

        let key_a = device_cache_key(&info_a, SHADER_REVISION);
        let key_b = device_cache_key(&info_b, SHADER_REVISION);
        let key_rev2 = device_cache_key(&info_a, "slice-c-v2");
        assert_ne!(key_a, key_b, "driver_info change must invalidate cache key");
        assert_ne!(
            key_a, key_rev2,
            "shader_revision change must invalidate cache key"
        );

        let winner = MeshTuneConfig::with_params(8, 16, true).with_hiz(false);
        let profile = TuneProfile {
            version: PROFILE_VERSION,
            device_key: key_a.clone(),
            adapter_name: info_a.name.clone(),
            winner,
            recommended_backend: TerrainBackend::Mesh,
            mdi_baseline_ns: Some(320_000),
            flat_baseline_ns: Some(360_000),
            hiz_on_ns: Some(410_000),
            hiz_off_ns: Some(390_000),
            calibration_ms: 420,
            candidates: vec![
                CandidateTiming {
                    config: winner,
                    median_gpu_ns: 250_000,
                },
                CandidateTiming {
                    config: MeshTuneConfig::with_params(32, 64, false),
                    median_gpu_ns: 410_000,
                },
            ],
        };
        save_cached_profile(&path, &profile).expect("atomic save");
        let dir_entries: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(
            dir_entries,
            vec![std::ffi::OsString::from("mesh-shader-tune.json")],
            "atomic save must not leave staging temp files behind"
        );

        let loaded = load_cached_profile(&path, &key_a).expect("cache hit");
        assert_eq!(loaded, profile);
        assert!(
            load_cached_profile(&path, &key_b).is_none(),
            "mismatched driver_info key must miss"
        );
        assert!(
            load_cached_profile(&path, &key_rev2).is_none(),
            "mismatched shader_revision key must miss"
        );

        // Version mismatch must miss cleanly.
        let mut stale = profile.clone();
        stale.version = PROFILE_VERSION + 99;
        save_cached_profile(&path, &stale).expect("save stale version");
        assert!(load_cached_profile(&path, &key_a).is_none());

        // Corrupt JSON must fall back cleanly without panicking.
        fs::write(&path, b"{not valid json!!!").expect("write corrupt");
        assert!(load_cached_profile(&path, &key_a).is_none());
    }

    #[test]
    fn mesh_autotune_gpu_calibration_and_cache_reload() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        let offered = adapter.features();
        if !offered.contains(super::super::mesh_shader::MESH_SHADER)
            || !offered.contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            return;
        }
        let features = super::super::mesh_shader::MESH_SHADER
            | wgpu::Features::TIMESTAMP_QUERY
            | (offered
                & (wgpu::Features::MULTI_DRAW_INDIRECT_COUNT
                    | wgpu::Features::INDIRECT_FIRST_INSTANCE
                    | wgpu::Features::PIPELINE_CACHE));
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Mesh autotune GPU test"),
            required_features: features,
            required_limits: adapter.limits(),
            experimental_features: super::super::mesh_shader::experimental(features),
            ..Default::default()
        }))
        .expect("open mesh+timestamp device");

        let info = adapter.get_info();
        let g0 = super::super::mesh_shader::group0_layout(&device);
        let g1 = super::super::mesh_shader::group1_layout(&device);
        let dir = tempfile::tempdir().expect("tempdir");
        let cache_path = dir.path().join("mesh-shader-tune.json");
        let sprite_consts = &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)];
        let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;

        // Build BOTH production baselines: per-section MDI (`vs_section_opaque`) AND Flat
        // (`vs_section_flat_opaque`) plus Hi-Z cull.
        let terrain_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Mesh autotune test terrain shader"),
            source: wgpu::ShaderSource::Wgsl(crate::gfx::terrain_shader().into()),
        });
        let mdi_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Mesh autotune test MDI layout"),
            bind_group_layouts: &[Some(&g0), Some(&g1)],
            ..Default::default()
        });
        let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, false);
        let mut plain_consts = Vec::with_capacity(sprite_consts.len() + frame_consts.len() + 1);
        plain_consts.extend_from_slice(sprite_consts);
        plain_consts.push(("HDR_LIGHTING", 0.0));
        plain_consts.extend_from_slice(&frame_consts);
        let origin_attr = wgpu::vertex_attr_array![5 => Float32x4];
        let mdi_buffers = [
            None,
            Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &origin_attr,
            }),
        ];
        let make_baseline =
            |label: &str, vs: &str, buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&mdi_layout),
                    vertex: wgpu::VertexState {
                        module: &terrain_mod,
                        entry_point: Some(vs),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &plain_consts,
                            ..Default::default()
                        },
                        buffers,
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &terrain_mod,
                        entry_point: Some("fs_opaque"),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &plain_consts,
                            ..Default::default()
                        },
                        targets: &[Some(wgpu::ColorTargetState {
                            format: color_format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: Some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let mdi_pipeline = make_baseline(
            "Mesh autotune test per-section MDI pipeline",
            "vs_section_opaque",
            &mdi_buffers,
        );
        let flat_pipeline = make_baseline(
            "Mesh autotune test Flat pipeline",
            "vs_section_flat_opaque",
            &[],
        );
        let mut cull = crate::gfx::cull::Cull::new(
            &device,
            color_format,
            crate::gfx::cull::DepthTest::Compute,
        );

        let multi_draw = device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        let first = resolve_mesh_tune(
            &device,
            &queue,
            &info,
            &g0,
            &g1,
            Some(&mdi_pipeline),
            Some(&flat_pipeline),
            multi_draw,
            cull.as_mut(),
            (color_format, false),
            sprite_consts,
            &cache_path,
            TuneDirective::Auto,
        )
        .expect("calibrated tune outcome");
        assert_eq!(first.source, "calibrated");
        assert!(first.config.is_valid());
        assert!(!first.candidates.is_empty());
        assert!(
            first.candidates.iter().all(|c| c.median_gpu_ns > 0),
            "all calibrated candidates must report non-zero GPU time: {:?}",
            first.candidates
        );
        assert!(
            first.mdi_baseline_ns.is_some_and(|ns| ns > 0),
            "per-section MDI baseline must report non-zero GPU time: {:?}",
            first.mdi_baseline_ns
        );
        assert!(
            first.flat_baseline_ns.is_some_and(|ns| ns > 0),
            "Flat baseline must report non-zero GPU time: {:?}",
            first.flat_baseline_ns
        );
        if cull.is_some() {
            assert!(
                first.hiz_on_ns.is_some_and(|ns| ns > 0)
                    && first.hiz_off_ns.is_some_and(|ns| ns > 0),
                "Mesh Hi-Z A/B benchmark must report non-zero GPU times: on={:?} off={:?}",
                first.hiz_on_ns,
                first.hiz_off_ns
            );
        }
        assert!(cache_path.exists());
        eprintln!(
            "[mesh_autotune_gpu] adapter={} calibration_ms={} winner={} backend={} \
             mdi_ns={:?} flat_ns={:?} hiz_on_ns={:?} hiz_off_ns={:?} candidates={:?}",
            info.name,
            first.calibration_ms,
            first.config.tag(),
            first.recommended_backend.as_str(),
            first.mdi_baseline_ns,
            first.flat_baseline_ns,
            first.hiz_on_ns,
            first.hiz_off_ns,
            first
                .candidates
                .iter()
                .map(|c| (c.config.tag(), c.median_gpu_ns))
                .collect::<Vec<_>>()
        );

        let second = resolve_mesh_tune(
            &device,
            &queue,
            &info,
            &g0,
            &g1,
            Some(&mdi_pipeline),
            Some(&flat_pipeline),
            multi_draw,
            cull.as_mut(),
            (color_format, false),
            sprite_consts,
            &cache_path,
            TuneDirective::Auto,
        )
        .expect("cached tune outcome");
        assert_eq!(second.source, "cache-hit");
        assert_eq!(second.config, first.config);
        assert_eq!(second.recommended_backend, first.recommended_backend);
        assert_eq!(second.mdi_baseline_ns, first.mdi_baseline_ns);
        assert_eq!(second.flat_baseline_ns, first.flat_baseline_ns);
        assert_eq!(second.hiz_on_ns, first.hiz_on_ns);
        assert_eq!(second.hiz_off_ns, first.hiz_off_ns);
    }

    #[test]
    fn mdi_vs_flat_autotune_without_mesh_shader_feature() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        let offered = adapter.features();
        if !offered.contains(wgpu::Features::TIMESTAMP_QUERY) {
            return;
        }
        // Deliberately open a device WITHOUT `EXPERIMENTAL_MESH_SHADER` to exercise the
        // default/non-mesh solid-terrain autotune path (`MDI` vs `Flat`).
        let features = wgpu::Features::TIMESTAMP_QUERY
            | (offered
                & (wgpu::Features::MULTI_DRAW_INDIRECT_COUNT
                    | wgpu::Features::INDIRECT_FIRST_INSTANCE
                    | wgpu::Features::PIPELINE_CACHE));
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Non-mesh autotune GPU test"),
            required_features: features,
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("open timestamp-only device");
        assert!(
            !device
                .features()
                .contains(super::super::mesh_shader::MESH_SHADER)
        );

        let info = adapter.get_info();
        let g0 = super::super::mesh_shader::group0_layout(&device);
        let g1 = super::super::mesh_shader::group1_layout(&device);
        let dir = tempfile::tempdir().expect("tempdir");
        let cache_path = dir.path().join("mesh-shader-tune.json");
        let sprite_consts = &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)];
        let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;

        let terrain_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Non-mesh autotune test terrain shader"),
            source: wgpu::ShaderSource::Wgsl(crate::gfx::terrain_shader().into()),
        });
        let mdi_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Non-mesh autotune test MDI layout"),
            bind_group_layouts: &[Some(&g0), Some(&g1)],
            ..Default::default()
        });
        let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, false);
        let mut plain_consts = Vec::with_capacity(sprite_consts.len() + frame_consts.len() + 1);
        plain_consts.extend_from_slice(sprite_consts);
        plain_consts.push(("HDR_LIGHTING", 0.0));
        plain_consts.extend_from_slice(&frame_consts);
        let origin_attr = wgpu::vertex_attr_array![5 => Float32x4];
        let mdi_buffers = [
            None,
            Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &origin_attr,
            }),
        ];
        let make_baseline =
            |label: &str, vs: &str, buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&mdi_layout),
                    vertex: wgpu::VertexState {
                        module: &terrain_mod,
                        entry_point: Some(vs),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &plain_consts,
                            ..Default::default()
                        },
                        buffers,
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &terrain_mod,
                        entry_point: Some("fs_opaque"),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &plain_consts,
                            ..Default::default()
                        },
                        targets: &[Some(wgpu::ColorTargetState {
                            format: color_format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: Some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let mdi_pipeline = make_baseline(
            "Non-mesh autotune per-section MDI pipeline",
            "vs_section_opaque",
            &mdi_buffers,
        );
        let flat_pipeline = make_baseline(
            "Non-mesh autotune Flat pipeline",
            "vs_section_flat_opaque",
            &[],
        );

        let multi_draw = device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        let first = resolve_mesh_tune(
            &device,
            &queue,
            &info,
            &g0,
            &g1,
            Some(&mdi_pipeline),
            Some(&flat_pipeline),
            multi_draw,
            None,
            (color_format, false),
            sprite_consts,
            &cache_path,
            TuneDirective::Auto,
        )
        .expect("calibrated non-mesh tune outcome");
        assert_eq!(first.source, "calibrated");
        assert!(
            first.candidates.is_empty(),
            "non-mesh device must skip mesh candidates"
        );
        assert!(first.mdi_baseline_ns.is_some_and(|ns| ns > 0));
        assert!(first.flat_baseline_ns.is_some_and(|ns| ns > 0));
        assert_ne!(
            first.recommended_backend,
            TerrainBackend::Mesh,
            "non-mesh device must recommend MDI or Flat, never Mesh"
        );
        assert!(first.hiz_on_ns.is_none() && first.hiz_off_ns.is_none());
        eprintln!(
            "[mesh_autotune_nomesh_gpu] adapter={} calibration_ms={} backend={} mdi_ns={:?} flat_ns={:?}",
            info.name,
            first.calibration_ms,
            first.recommended_backend.as_str(),
            first.mdi_baseline_ns,
            first.flat_baseline_ns,
        );

        let second = resolve_mesh_tune(
            &device,
            &queue,
            &info,
            &g0,
            &g1,
            Some(&mdi_pipeline),
            Some(&flat_pipeline),
            multi_draw,
            None,
            (color_format, false),
            sprite_consts,
            &cache_path,
            TuneDirective::Auto,
        )
        .expect("cached non-mesh tune outcome");
        assert_eq!(second.source, "cache-hit");
        assert_eq!(second.recommended_backend, first.recommended_backend);
        assert_eq!(second.mdi_baseline_ns, first.mdi_baseline_ns);
        assert_eq!(second.flat_baseline_ns, first.flat_baseline_ns);
    }
}
