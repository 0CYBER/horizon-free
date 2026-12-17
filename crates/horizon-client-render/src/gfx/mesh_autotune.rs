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

#[path = "mesh_autotune_bench.rs"]
mod bench;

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
pub const SHADER_REVISION: &str = "slice-d-v2";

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

/// Measurements collected by [`bench::benchmark_candidates`].
#[derive(Clone, Debug, Default)]
pub(in crate::gfx) struct BenchmarkReport {
    /// Sweep timings across pruned mesh candidates (used to select the winning mesh config).
    pub candidates: Vec<CandidateTiming>,
    /// Selected mesh candidate and its balanced shootout median, when Mesh ran in the shootout.
    pub mesh_shootout: Option<CandidateTiming>,
    /// Whether the balanced 3x3 shootout finished all slots before the calibration deadline.
    pub shootout_complete: bool,
    pub mdi_baseline_ns: Option<u64>,
    pub flat_baseline_ns: Option<u64>,
    pub hiz_on_ns: Option<u64>,
    pub hiz_off_ns: Option<u64>,
}

/// Pure decision derived from a [`BenchmarkReport`]: keeps sweep-based mesh config selection
/// separate from shootout-based backend comparison and cache eligibility.
struct ReportDecision {
    selected_mesh_cfg: Option<MeshTuneConfig>,
    mesh_shootout_ns: Option<u64>,
    recommended_backend: TerrainBackend,
    comparison_complete: bool,
}

fn resolve_report_decision(
    report: &BenchmarkReport,
    mesh_enabled: bool,
    has_mdi: bool,
    has_flat: bool,
) -> ReportDecision {
    let best_sweep = report.candidates.iter().min_by_key(|r| r.median_gpu_ns);
    let selected_mesh_cfg = report
        .mesh_shootout
        .as_ref()
        .or(best_sweep)
        .map(|b| b.config);
    let mesh_shootout_ns = report.mesh_shootout.as_ref().map(|b| b.median_gpu_ns);
    let recommended_backend = choose_backend(
        mesh_shootout_ns,
        report.mdi_baseline_ns,
        report.flat_baseline_ns,
    );
    let comparison_complete = report.shootout_complete
        && (!mesh_enabled || report.mesh_shootout.is_some())
        && (!has_mdi || report.mdi_baseline_ns.is_some())
        && (!has_flat || report.flat_baseline_ns.is_some());
    ReportDecision {
        selected_mesh_cfg,
        mesh_shootout_ns,
        recommended_backend,
        comparison_complete,
    }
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
    let report = bench::benchmark_candidates(bench::BenchRequest {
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
        candidates: &candidates,
    });
    let calibration_ms = t0.elapsed().as_millis() as u64;

    let decision = resolve_report_decision(
        &report,
        mesh_enabled,
        mdi_pipeline.is_some(),
        flat_pipeline.is_some(),
    );
    let any_measured = decision.selected_mesh_cfg.is_some()
        || report.mdi_baseline_ns.is_some()
        || report.flat_baseline_ns.is_some();
    if any_measured {
        let use_hiz = choose_hiz(report.hiz_on_ns, report.hiz_off_ns);
        let winner = decision
            .selected_mesh_cfg
            .map(|cfg| cfg.with_hiz(use_hiz))
            .unwrap_or_else(|| {
                if mesh_enabled {
                    analytical_default(&limits, info).unwrap_or_default()
                } else {
                    MeshTuneConfig::default()
                }
            });
        let recommended_backend = decision.recommended_backend;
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
            fmt_ns(decision.mesh_shootout_ns),
            summary.join(", ")
        );
        if decision.comparison_complete {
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
                 (shootout_complete={}, mesh_enabled={mesh_enabled}, mesh_shootout={}, mdi={}, flat={})",
                report.shootout_complete,
                report.mesh_shootout.is_some(),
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
            crate::gfx::test_gpu::skip_or_fail(
                "adapter lacks EXPERIMENTAL_MESH_SHADER or TIMESTAMP_QUERY",
            );
            return;
        }
        let features = super::super::mesh_shader::MESH_SHADER
            | wgpu::Features::TIMESTAMP_QUERY
            | (offered
                & (wgpu::Features::MULTI_DRAW_INDIRECT_COUNT
                    | wgpu::Features::INDIRECT_FIRST_INSTANCE
                    | wgpu::Features::PIPELINE_CACHE));
        let Some((device, queue)) = crate::gfx::test_gpu::request_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                label: Some("Mesh autotune GPU test"),
                required_features: features,
                required_limits: adapter.limits(),
                experimental_features: super::super::mesh_shader::experimental(features),
                ..Default::default()
            },
        ) else {
            return;
        };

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
            crate::gfx::test_gpu::skip_or_fail("adapter lacks TIMESTAMP_QUERY");
            return;
        }
        // Deliberately open a device WITHOUT `EXPERIMENTAL_MESH_SHADER` to exercise the
        // default/non-mesh solid-terrain autotune path (`MDI` vs `Flat`).
        let features = wgpu::Features::TIMESTAMP_QUERY
            | (offered
                & (wgpu::Features::MULTI_DRAW_INDIRECT_COUNT
                    | wgpu::Features::INDIRECT_FIRST_INSTANCE
                    | wgpu::Features::PIPELINE_CACHE));
        let Some((device, queue)) = crate::gfx::test_gpu::request_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                label: Some("Non-mesh autotune GPU test"),
                required_features: features,
                required_limits: adapter.limits(),
                ..Default::default()
            },
        ) else {
            return;
        };
        assert!(
            !device
                .features()
                .contains(super::super::mesh_shader::MESH_SHADER)
        );

        let info = adapter.get_info();
        let g0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Non-mesh autotune group 0"),
            entries: &crate::gfx::native_material::terrain_entries(),
        });
        let g1 = {
            let entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
                binding,
                visibility,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            };
            let vc = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::COMPUTE;
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Non-mesh autotune group 1"),
                entries: &[
                    entry(0, vc),
                    entry(1, vc),
                    entry(crate::gfx::flat::ARENA_BINDING, wgpu::ShaderStages::VERTEX),
                ],
            })
        };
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

    #[test]
    fn scaling_fixture_geometry_and_median_helpers_are_valid() {
        let mut total_quads = 0usize;
        let mut min_q = usize::MAX;
        let mut max_q = 0usize;
        for sec in 0..bench::BENCH_SECTIONS {
            let q = bench::section_quad_count(sec);
            assert!(
                q > 0 && q.is_multiple_of(64),
                "section {sec} quads {q} must be a 64-quad multiple"
            );
            total_quads += q;
            min_q = min_q.min(q);
            max_q = max_q.max(q);
        }
        const {
            assert!(bench::BENCH_SECTIONS >= 128);
        }
        assert!(min_q < max_q, "fixture must span sparse and dense sections");
        assert!(total_quads >= 200_000, "fixture must exercise far-RD scale");
        assert_eq!(bench::median_u64(&mut []), None);
        assert_eq!(bench::median_u64(&mut [42]), Some(42));
        assert_eq!(bench::median_u64(&mut [90, 10, 50, 30, 70]), Some(50));
        assert_eq!(bench::median_u64(&mut [400, 100, 300, 200]), Some(300));
    }

    #[test]
    fn candidate0_retry_matches_by_config_and_inserts_when_missing() {
        let cfg0 = MeshTuneConfig {
            workgroup_size: 64,
            ..MeshTuneConfig::default()
        };
        let cfg1 = MeshTuneConfig {
            workgroup_size: 32,
            ..MeshTuneConfig::default()
        };

        // Candidate 0 produced no valid sweep timestamps, so candidates[0] belongs to candidate 1.
        let mut candidates = vec![CandidateTiming {
            config: cfg1,
            median_gpu_ns: 150,
        }];
        let mut best_idx = Some((1, 150));
        bench::record_candidate0_retry(&mut candidates, cfg0, 120, &mut best_idx);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].config, cfg0);
        assert_eq!(candidates[0].median_gpu_ns, 120);
        assert_eq!(candidates[1].config, cfg1);
        assert_eq!(candidates[1].median_gpu_ns, 150);
        assert_eq!(best_idx, Some((0, 120)));

        // Slower retry preserves the lower median for candidate 0.
        bench::record_candidate0_retry(&mut candidates, cfg0, 140, &mut best_idx);
        assert_eq!(candidates[0].median_gpu_ns, 120);
        assert_eq!(best_idx, Some((0, 120)));

        // Faster retry updates candidate 0 in place.
        bench::record_candidate0_retry(&mut candidates, cfg0, 110, &mut best_idx);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].median_gpu_ns, 110);
        assert_eq!(best_idx, Some((0, 110)));
    }

    #[test]
    fn shootout_decision_keeps_selected_config_and_rejects_incomplete_cache() {
        let cfg_a = MeshTuneConfig {
            workgroup_size: 64,
            ..MeshTuneConfig::default()
        };
        let cfg_b = MeshTuneConfig {
            workgroup_size: 32,
            ..MeshTuneConfig::default()
        };

        // Sweep picked A (100ns vs B=105ns); shootout measured A=120ns, Flat=110ns, MDI=130ns.
        // Auto must keep A as the selected config and pick Flat (not Mesh via B's sweep 105ns).
        let report = BenchmarkReport {
            candidates: vec![
                CandidateTiming {
                    config: cfg_a,
                    median_gpu_ns: 100,
                },
                CandidateTiming {
                    config: cfg_b,
                    median_gpu_ns: 105,
                },
            ],
            mesh_shootout: Some(CandidateTiming {
                config: cfg_a,
                median_gpu_ns: 120,
            }),
            shootout_complete: true,
            mdi_baseline_ns: Some(130),
            flat_baseline_ns: Some(110),
            hiz_on_ns: Some(90),
            hiz_off_ns: Some(100),
        };
        let decision = resolve_report_decision(&report, true, true, true);
        assert_eq!(decision.selected_mesh_cfg, Some(cfg_a));
        assert_eq!(decision.mesh_shootout_ns, Some(120));
        assert_eq!(decision.recommended_backend, TerrainBackend::Flat);
        assert!(decision.comparison_complete);

        // Deadline expired after MDI + Flat slots before Mesh ran: sweep config stays available,
        // but comparison is incomplete so the backend decision must not be cached.
        let incomplete = BenchmarkReport {
            candidates: vec![CandidateTiming {
                config: cfg_a,
                median_gpu_ns: 100,
            }],
            mesh_shootout: None,
            shootout_complete: false,
            mdi_baseline_ns: Some(130),
            flat_baseline_ns: Some(110),
            hiz_on_ns: None,
            hiz_off_ns: None,
        };
        let inc_decision = resolve_report_decision(&incomplete, true, true, true);
        assert_eq!(inc_decision.selected_mesh_cfg, Some(cfg_a));
        assert_eq!(inc_decision.mesh_shootout_ns, None);
        assert_eq!(inc_decision.recommended_backend, TerrainBackend::Flat);
        assert!(!inc_decision.comparison_complete);

        // Non-mesh GPU: requires only MDI + Flat and completed shootout.
        let non_mesh = BenchmarkReport {
            candidates: Vec::new(),
            mesh_shootout: None,
            shootout_complete: true,
            mdi_baseline_ns: Some(130),
            flat_baseline_ns: Some(110),
            hiz_on_ns: None,
            hiz_off_ns: None,
        };
        let nm_decision = resolve_report_decision(&non_mesh, false, true, true);
        assert_eq!(nm_decision.selected_mesh_cfg, None);
        assert_eq!(nm_decision.recommended_backend, TerrainBackend::Flat);
        assert!(nm_decision.comparison_complete);
    }
}
