//! Hardware mesh shaders, only on request (#17243): when the player or setting enables
//! `HORIZON_MESH_SHADER=1` and the GPU supports `EXPERIMENTAL_MESH_SHADER`.
//! Uses a direct compute-sliced mesh pipeline (`task: None`), 1-lane-per-quad packed decode,
//! 2D indirect dispatch safety, 4-band front-to-back compaction, and two-phase conservative
//! reversed-Z Hi-Z meshlet occlusion culling.

pub use crate::mesher::meshlet::{GpuMeshlet, MeshletDesc};

/// The mesh shader feature in wgpu.
pub(in crate::gfx) const MESH_SHADER: wgpu::Features = wgpu::Features::EXPERIMENTAL_MESH_SHADER;

/// Default quads emitted per mesh shader workgroup (1 lane per quad, 16 quads = 64 verts, 32 prims,
/// halving LDS usage for ~2x higher RDNA2 CU occupancy).
#[cfg(test)]
pub const MESH_SLICE_QUADS: u32 = 16;

/// Pass filter selecting only opaque, non-fading quads (`fs_opaque` / `ms_vis_opaque`).
pub const PASS_OPAQUE: u32 = 1;

/// Pass filter selecting cutout or fading quads (`fs_solid` / `ms_vis_cutout`).
pub const PASS_CUTOUT: u32 = 2;

/// Number of per-page draw uniform slots (`PASS_OPAQUE`, `PASS_CUTOUT`).
const DRAW_SLOTS: u32 = 2;

/// Number of `u32` words in `PageGpu::indirect` (128 bytes).
const INDIRECT_STATE_WORDS: usize = 32;

/// Byte offsets inside `PageGpu::indirect`.
const OPAQUE_INDIRECT_OFFSET: u64 = 0;
const CUTOUT_INDIRECT_OFFSET: u64 = 16;
const SCATTER_INDIRECT_OFFSET: u64 = 48;
const HIZ_INDIRECT_OFFSET: u64 = 64;
const CUTOUT_SCAN_BLOCKS_INDIRECT_OFFSET: u64 = 80;
const CUTOUT_SCAN_SUMS_INDIRECT_OFFSET: u64 = 96;

/// Minimum storage buffers per compute stage required by `terrain_mesh_cull.wgsl`
/// (8 in `@group(0)` + 2 in `@group(1)`).
const CULL_MIN_STORAGE_BUFFERS: u32 = 10;

/// Margin matching `mesher/sides.rs` when testing eye-to-bucket plane orientation.
#[cfg(test)]
const MESHLET_MARGIN: f32 = 1.0 / 16.0;

/// Distance squared (blocks^2) beyond which a single-frame camera move is treated as a teleport
/// and resets temporal `seen_bits` history to all-visible (64 blocks = 4 chunks/frame).
const TELEPORT_DIST_SQ: f64 = 64.0 * 64.0;

/// Returns `true` when the camera has no previous position or jumped farther than
/// `sqrt(TELEPORT_DIST_SQ)` blocks in a single frame.
fn is_teleport(prev: Option<glam::DVec3>, camera: glam::DVec3) -> bool {
    prev.is_none_or(|p| (camera - p).length_squared() > TELEPORT_DIST_SQ)
}

/// The environment variable name that controls the mesh shader pipeline.
pub const ENV_VAR: &str = "HORIZON_MESH_SHADER";

/// Optional override for `MESH_SLICE_QUADS` (`16` or `32`) for autotuning / A-B testing.
pub const SLICE_QUADS_ENV_VAR: &str = "HORIZON_MESH_SLICE_QUADS";

/// Parameterized direct mesh shader workgroup/slice shape and primitive-culling config.
pub use super::mesh_autotune::MeshTuneConfig;

/// Compatibility alias for [`MeshTuneConfig`].
pub type MeshShaderConfig = MeshTuneConfig;

const TERRAIN_CULL_ASSIGN: &str = "terrain_mesh_out.primitives[p_out].cull = cull_terrain_triangle(clips[0], clips[1], clips[2]);\n\
        terrain_mesh_out.primitives[p_out + 1u].cull = cull_terrain_triangle(clips[0], clips[2], clips[3]);";

const VIS_OPAQUE_CULL_ASSIGN: &str = "vis_opaque_out.primitives[p_out].cull = cull_terrain_triangle(clips[0], clips[1], clips[2]);\n\
        vis_opaque_out.primitives[p_out + 1u].cull = cull_terrain_triangle(clips[0], clips[2], clips[3]);";

const VIS_CUTOUT_CULL_ASSIGN: &str = "vis_cutout_out.primitives[p_out].cull = cull_terrain_triangle(clips[0], clips[1], clips[2]);\n\
        vis_cutout_out.primitives[p_out + 1u].cull = cull_terrain_triangle(clips[0], clips[2], clips[3]);";

/// Expands mesh shader WGSL template tokens for `cfg` with `@group(2)` bindings starting at `0`.
pub(in crate::gfx) fn expand_mesh_wgsl(template: &str, cfg: MeshShaderConfig) -> String {
    expand_mesh_wgsl_with_binding_base(template, cfg, 0)
}

/// Expands mesh shader WGSL template tokens for `cfg`, placing the three `@group(2)` mesh slice
/// bindings at `binding_base`, `binding_base + 1`, and `binding_base + 2`.
pub(in crate::gfx) fn expand_mesh_wgsl_with_binding_base(
    template: &str,
    cfg: MeshShaderConfig,
    binding_base: u32,
) -> String {
    let cull_field = if cfg.primitive_cull {
        "@builtin(cull_primitive) cull: bool,"
    } else {
        ""
    };
    template
        .replace("$MESH_BINDING_BASE+2", &(binding_base + 2).to_string())
        .replace("$MESH_BINDING_BASE+1", &(binding_base + 1).to_string())
        .replace("$MESH_BINDING_BASE", &binding_base.to_string())
        .replace("$SLICE_QUADS", &format!("{}u", cfg.slice_quads))
        .replace("$MESH_WG_SIZE", &cfg.workgroup_size.to_string())
        .replace("$MAX_VERTICES", &cfg.max_vertices().to_string())
        .replace("$MAX_PRIMITIVES", &cfg.max_primitives().to_string())
        .replace("$PRIMITIVE_CULL_FIELD", cull_field)
        .replace(
            "$TERRAIN_PRIMITIVE_CULL_ASSIGN",
            if cfg.primitive_cull {
                TERRAIN_CULL_ASSIGN
            } else {
                ""
            },
        )
        .replace(
            "$VIS_OPAQUE_PRIMITIVE_CULL_ASSIGN",
            if cfg.primitive_cull {
                VIS_OPAQUE_CULL_ASSIGN
            } else {
                ""
            },
        )
        .replace(
            "$VIS_CUTOUT_PRIMITIVE_CULL_ASSIGN",
            if cfg.primitive_cull {
                VIS_CUTOUT_CULL_ASSIGN
            } else {
                ""
            },
        )
}

/// Pure frame-level inputs for [`mesh_frame_allowed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gfx) struct MeshGateInputs {
    pub has_mesh_terrain: bool,
    pub mesh_oom_backing_off: bool,
    pub has_flat: bool,
    pub visbuf_pages_fit: bool,
    pub gpu_frame: bool,
    pub world_warp: bool,
    pub msaa_on: bool,
    pub title: bool,
    pub pack_terrain: bool,
    pub terrain_looks: bool,
    pub has_external: bool,
    pub external_caps: Option<crate::gfx::external::Capabilities>,
    pub has_mirror_plane: bool,
    pub has_shadow_view: bool,
    pub has_lods: bool,
    pub cull_non_hiz_active: bool,
    pub counters_frame: bool,
}

/// Decides whether the current world frame may draw solid terrain through the direct mesh
/// shader pipeline.
pub(in crate::gfx) fn mesh_frame_allowed(inputs: &MeshGateInputs) -> bool {
    let external_ok = !inputs.has_external
        || inputs.external_caps.is_some_and(|caps| {
            (!caps.material || caps.mesh_terrain) && !caps.displacement && !caps.looks
        });
    // A `shaders/` pack's shadow pass draws the flat lists and needs flat-frame programs, but
    // one of Horizon's own packs with `[shadow]` draws the CPU section lists, which mesh frames
    // still build (`NativeShadow::draw_shadow`).
    let shadow_ok = !inputs.has_shadow_view || inputs.external_caps.is_some_and(|caps| caps.shadow);
    inputs.has_mesh_terrain
        && !inputs.mesh_oom_backing_off
        && inputs.has_flat
        && inputs.visbuf_pages_fit
        && !inputs.gpu_frame
        // Meshlet culling tests flat boxes and faces, as GPU culling does.
        && !inputs.world_warp
        && !inputs.msaa_on
        && !inputs.title
        && !inputs.pack_terrain
        && !inputs.terrain_looks
        && external_ok
        // Non-flat water mirror draws `self.draws[..solid_draws]`, which mesh frames leave empty.
        && !inputs.has_mirror_plane
        && shadow_ok
        // Far-terrain LOD draws on mesh frames use vanilla `solid_opaque`/`solid_cutout`
        // (single color target, no pack `surface` MRT), so keep `has_lods` gating off
        // `mesh_frame` when a v0.2 `[material]` pack is active while allowing LODs on
        // vanilla and post/sky/tonemap-only mesh frames (#22229).
        && !(inputs.has_lods
            && inputs.has_external
            && inputs.external_caps.is_some_and(|caps| caps.material))
        // Honor explicit non-Hi-Z occlusion A/B modes (`HORIZON_GPU_CULL=shader|early`)
        // by routing them through the legacy terrain path rather than skipping occlusion,
        // while still allowing single-pass Mesh on automatic raster fallback.
        && !inputs.cull_non_hiz_active
        && !inputs.counters_frame
}

/// Whether `device` was opened with mesh shaders.
pub(in crate::gfx) fn on(device: &wgpu::Device) -> bool {
    device.features().contains(MESH_SHADER)
}

/// Uniform parameters for `terrain_mesh_cull.wgsl` (`@group(0) @binding(6)`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshCullParams {
    /// Six frustum planes in camera-relative world space: `xyz` inward normal, `w` offset.
    pub planes: [[f32; 4]; 6],
    /// Jittered `view_proj` matrix for Phase-2 conservative reversed-Z Hi-Z occlusion testing.
    pub view_proj: [[f32; 4]; 4],
    /// `xyz`: camera eye (camera-relative), `w`: low eye y (water mirror).
    pub eye: [f32; 4],
    /// `x`: resident_count, `y`: max_slices_cap, `z`: flags + page_bits + retest_phase,
    /// `w`: max_mesh_wg_dim.
    pub counts: [u32; 4],
    /// `x`: max_mesh_wg_total, `y`: max_compute_wg_dim, `z`: `f32::to_bits` of
    /// `Globals::view_origin`'s w, `w`: reserved.
    pub limits: [u32; 4],
}

/// Uniform parameters for direct mesh shaders (`@group(2) @binding(1)`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshDrawParams {
    /// `PASS_OPAQUE` (1) or `PASS_CUTOUT` (2).
    pub pass_kind: u32,
    /// `(page & 0x3f) << 8` for visbuffer IDs.
    pub page_bits: u32,
    /// `f32::to_bits(viewport_width)` for conservative sub-pixel primitive culling.
    pub viewport_w_bits: u32,
    /// `f32::to_bits(viewport_height)` for conservative sub-pixel primitive culling.
    pub viewport_h_bits: u32,
}

impl MeshDrawParams {
    pub fn new(pass_kind: u32, page_bits: u32, viewport_w: f32, viewport_h: f32) -> Self {
        Self {
            pass_kind,
            page_bits,
            viewport_w_bits: viewport_w.to_bits(),
            viewport_h_bits: viewport_h.to_bits(),
        }
    }
}

/// Who turns mesh shaders on (`HORIZON_MESH_SHADER` or `Graphics::terrain_pipeline`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gfx) enum Switch {
    /// `1` / `mesh`: force on when offered by the adapter.
    On,
    /// `auto`: benchmark Mesh Shaders vs MDI on the adapter and keep the faster backend.
    Auto,
    /// `0` / `mdi` / unset (with `Mdi` or `Flat` setting): off (MDI/Flat path).
    Off,
}

/// Resolves the switch from an optional `HORIZON_MESH_SHADER` value and player setting.
pub(in crate::gfx) fn resolve_with(
    var: Option<&std::ffi::OsStr>,
    setting: crate::graphics::TerrainPipelineMode,
) -> Switch {
    match var {
        Some(raw) => match raw.to_str().map(str::trim) {
            Some(v) if v == "1" || v.eq_ignore_ascii_case("mesh") => Switch::On,
            Some(v) if v.eq_ignore_ascii_case("auto") => Switch::Auto,
            Some(v) if v == "0" || v.eq_ignore_ascii_case("mdi") => Switch::Off,
            _ => Switch::Off,
        },
        None => match setting {
            crate::graphics::TerrainPipelineMode::Mesh => Switch::On,
            crate::graphics::TerrainPipelineMode::Auto => Switch::Auto,
            crate::graphics::TerrainPipelineMode::Mdi
            | crate::graphics::TerrainPipelineMode::Flat => Switch::Off,
        },
    }
}

/// Resolves the switch from an optional `HORIZON_MESH_SHADER` value alone (setting = `Mdi`).
#[cfg(test)]
pub(in crate::gfx) fn resolve(var: Option<&std::ffi::OsStr>) -> Switch {
    resolve_with(var, crate::graphics::TerrainPipelineMode::Mdi)
}

/// Reads the current process's switch for mesh shaders with the player's `setting`.
pub(in crate::gfx) fn switch_with(setting: crate::graphics::TerrainPipelineMode) -> Switch {
    resolve_with(std::env::var_os(ENV_VAR).as_deref(), setting)
}

/// Minimum useful mesh dispatch capacity for enabling the terrain mesh pipeline.
///
/// The cull pass dispatches slices per arena page and clamps each dispatch to device limits.
/// Apple7/Apple8 report only 1,024 workgroups, which can truncate ordinary scenes (#24141).
/// This threshold avoids selecting mesh on those devices; the per-page frame check also guards
/// against overflow on devices with higher limits.
pub(in crate::gfx) const MIN_MESH_DISPATCH_WORKGROUPS: u32 = 1 << 16;

/// Most workgroups one 2D mesh dispatch can launch under `limits`, as `write_2d_mesh_dispatch`
/// shapes it: `x` capped by the per-dimension and total limits, `y` by what the total leaves.
pub(in crate::gfx) fn mesh_dispatch_capacity(limits: &wgpu::Limits) -> u64 {
    let max_dim = limits.max_mesh_workgroups_per_dimension.clamp(1, 65_535);
    let max_total = limits.max_mesh_workgroup_total_count.max(1);
    dispatch_capacity(max_dim, max_total)
}

fn dispatch_capacity(max_dim: u32, max_total: u32) -> u64 {
    let wg_x = max_dim.min(max_total);
    u64::from(wg_x) * u64::from(max_dim.min(max_total / wg_x))
}

fn pages_fit_dispatch(
    mut counts: impl Iterator<Item = usize>,
    slices_per_meshlet: usize,
    capacity: u64,
) -> bool {
    counts.all(|count| (count as u64).saturating_mul(slices_per_meshlet as u64) <= capacity)
}

/// Whether `limits` offer enough capacity to make the mesh pipeline useful.
pub(in crate::gfx) fn dispatch_fits_frame(limits: &wgpu::Limits) -> bool {
    mesh_dispatch_capacity(limits) >= u64::from(MIN_MESH_DISPATCH_WORKGROUPS)
}

/// Computes the adapter offer status for hardware mesh shaders (`MeshPipelineOffer`).
pub(super) fn adapter_offer(adapter: &wgpu::Adapter) -> crate::graphics::MeshPipelineOffer {
    if crate::gfx::spares_software(&adapter.get_info()) {
        crate::graphics::MeshPipelineOffer::Software
    } else if adapter.features().contains(MESH_SHADER) && dispatch_fits_frame(&adapter.limits()) {
        crate::graphics::MeshPipelineOffer::Offered
    } else {
        crate::graphics::MeshPipelineOffer::Unsupported
    }
}

/// Features to request from `adapter` when wanted (`On` or `Auto`) and offered, while updating
/// the Graphics Settings `MeshPipelineOffer` availability state.
pub(super) fn features_for(
    adapter: &wgpu::Adapter,
    setting: crate::graphics::TerrainPipelineMode,
) -> wgpu::Features {
    let offer = adapter_offer(adapter);
    crate::graphics::offer_mesh_pipeline(offer);
    let mode = switch_with(setting);
    let wanted = mode != Switch::Off && offer == crate::graphics::MeshPipelineOffer::Offered;
    let picked = pick(wanted, adapter.features());
    if mode != Switch::Off {
        let info = adapter.get_info();
        if picked.is_empty() {
            log::warn!(
                "Horizon renderer: mesh shaders requested ({mode:?}), but {} on {:?} cannot use \
                 EXPERIMENTAL_MESH_SHADER ({offer:?}); staying on MDI",
                info.name,
                info.backend
            );
        } else {
            log::info!(
                "Horizon renderer: hardware mesh shaders enabled ({mode:?}, {} on {:?})",
                info.name,
                info.backend
            );
        }
    }
    picked
}

/// Returns the mesh shader feature if requested and offered, or empty otherwise.
pub(super) fn pick(requested: bool, offered: wgpu::Features) -> wgpu::Features {
    if requested {
        offered & MESH_SHADER
    } else {
        wgpu::Features::empty()
    }
}

/// The device's opt-in to `features`' experimental ones.
pub(super) fn experimental(features: wgpu::Features) -> wgpu::ExperimentalFeatures {
    if features.contains(MESH_SHADER) || features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) {
        horizon_hdr::experimental_features()
    } else {
        wgpu::ExperimentalFeatures::disabled()
    }
}

/// Assembled terrain + direct mesh shader WGSL source for `cfg`.
pub(in crate::gfx) fn shader_with(cfg: MeshShaderConfig) -> String {
    "enable wgpu_mesh_shader;\n".to_owned()
        + &crate::gfx::terrain_shader()
        + &expand_mesh_wgsl(include_str!("../terrain_mesh.wgsl"), cfg)
}

/// Assembled terrain + direct mesh shader WGSL source (`MeshShaderConfig::default()`).
#[cfg(test)]
pub(in crate::gfx) fn shader() -> String {
    shader_with(MeshShaderConfig::default())
}

/// Assembled terrain + Visbuffer direct mesh shader WGSL source for `cfg`.
pub(in crate::gfx) fn vis_shader_with(cfg: MeshShaderConfig) -> String {
    shader_with(cfg) + &expand_mesh_wgsl(include_str!("../terrain_vis_mesh.wgsl"), cfg)
}

/// Assembled terrain + Visbuffer direct mesh shader WGSL source (`MeshShaderConfig::default()`).
#[cfg(test)]
pub(in crate::gfx) fn vis_shader() -> String {
    vis_shader_with(MeshShaderConfig::default())
}

/// GPU-side meshlet culling + compaction + Hi-Z compute shader WGSL source for `cfg`.
pub(in crate::gfx) fn cull_shader_with(cfg: MeshShaderConfig) -> String {
    expand_mesh_wgsl(include_str!("../terrain_mesh_cull.wgsl"), cfg)
}

/// Computes safe 2D indirect workgroup dimensions `(wg_x, wg_y, 1)` for `total` workgroups
/// respecting `max_dim` per axis and `max_total` total workgroups.
pub fn dispatch_2d(total: u32, max_dim: u32, max_total: u32) -> (u32, u32, u32) {
    if total == 0 {
        return (0, 1, 1);
    }
    let cap_dim = max_dim.max(1);
    let cap_total = max_total.max(1);
    let wg_x = total.min(cap_dim.min(cap_total));
    let raw_y = total.div_ceil(wg_x);
    let max_y = cap_dim.min(cap_total / wg_x);
    let wg_y = raw_y.min(max_y);
    (wg_x, wg_y, 1)
}

/// Number of `u32` words needed for a 1-bit-per-meshlet `seen_bits` history bitset.
pub fn seen_bitset_words(resident_count: usize) -> usize {
    resident_count.div_ceil(32).max(1)
}

/// Front-to-back distance band (`0..4` opaque, `4` cutout) matching `terrain_mesh_cull.wgsl::band_for`.
#[cfg(test)]
pub fn band_for_distance_sq(is_cutout: bool, dist_sq: f32) -> u32 {
    if is_cutout {
        4
    } else if dist_sq < 64.0 * 64.0 {
        0
    } else if dist_sq < 128.0 * 128.0 {
        1
    } else if dist_sq < 256.0 * 256.0 {
        2
    } else {
        3
    }
}

/// Number of mesh workgroup slices (`<= slice_quads` quads each) needed for `quad_count`.
#[cfg(test)]
pub fn meshlet_slices_for(quad_count: u8, slice_quads: u32) -> u32 {
    if quad_count == 0 {
        0
    } else {
        u32::from(quad_count).div_ceil(slice_quads.max(1))
    }
}

/// CPU reference matching `terrain_mesh_cull.wgsl::meshlet_facing`.
#[cfg(test)]
pub fn meshlet_facing(desc: &MeshletDesc, rel_eye: [f32; 3], rel_low: f32) -> bool {
    if desc.is_unbounded() {
        return true;
    }
    let min = desc.min_corner().map(f32::from);
    let max = desc.max_corner().map(f32::from);
    match desc.bucket {
        0 => rel_eye[0] > min[0] - MESHLET_MARGIN,
        1 => rel_eye[2] > min[2] - MESHLET_MARGIN,
        3 => rel_eye[1] > min[1] - MESHLET_MARGIN,
        4 => rel_eye[2] < max[2] + MESHLET_MARGIN,
        5 => rel_eye[0] < max[0] + MESHLET_MARGIN,
        6 => rel_low < max[1] + MESHLET_MARGIN,
        _ => true,
    }
}

/// CPU reference matching `terrain_mesh_cull.wgsl::meshlet_in_frustum`.
#[cfg(test)]
pub fn meshlet_in_frustum(
    desc: &MeshletDesc,
    origin: [f32; 3],
    planes: &[[f32; 4]; 6],
    merged_spread: f32,
) -> bool {
    if desc.is_unbounded() {
        return true;
    }
    let min = desc.min_corner().map(f32::from);
    let max = desc.max_corner().map(f32::from);
    let origin = glam::Vec3::from(origin);
    let (bmin, bmax) = (
        origin + glam::Vec3::from(min),
        origin + glam::Vec3::from(max),
    );
    let reach = bmin.abs().max(bmax.abs()).length() * merged_spread;
    let (bmin, bmax) = (bmin - reach, bmax + reach);
    for &[nx, ny, nz, w] in planes {
        let px = if nx >= 0.0 { bmax[0] } else { bmin[0] };
        let py = if ny >= 0.0 { bmax[1] } else { bmin[1] };
        let pz = if nz >= 0.0 { bmax[2] } else { bmin[2] };
        if nx * px + ny * py + nz * pz + w < 0.0 {
            return false;
        }
    }
    true
}

/// `@group(0)` bind group layout for `terrain_mesh_cull.wgsl`.
fn cull_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let compute = wgpu::ShaderStages::COMPUTE;
    let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: compute,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain meshlet GPU cull"),
        entries: &[
            storage(0, true),  // resident_meshlets
            storage(1, false), // active_slices
            storage(2, false), // temp_slices
            storage(3, false), // indirect_state
            storage(4, false), // occl_candidates
            storage(5, false), // seen_bits
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: compute,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<MeshCullParams>() as u64,
                    ),
                },
                count: None,
            },
            storage(7, false), // cutout_offsets
            storage(8, false), // cutout_block_sums
        ],
    })
}

fn finalize_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain meshlet finalize indirect args"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    })
}

/// `@group(2)` bind group layout for direct mesh shaders (`active_slices`, `mesh_draw`, `draw_meta`).
pub(in crate::gfx) fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let stages = wgpu::ShaderStages::MESH;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain mesh slices"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: stages,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: stages,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<MeshDrawParams>() as u64,
                    ),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: stages,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    })
}

/// Bind group layout entries for `terrain.wgsl` `@group(0)` extended with `ShaderStages::MESH`.
pub(in crate::gfx) fn terrain_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut entries = crate::gfx::native_material::terrain_entries();
    for entry in &mut entries {
        entry.visibility |= wgpu::ShaderStages::MESH;
    }
    entries
}

/// Mesh-stage-compatible `@group(0)` layout.
#[cfg(test)]
pub(in crate::gfx) fn group0_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain mesh group 0"),
        entries: &terrain_entries(),
    })
}

/// Mesh-stage-compatible `@group(1)` layout for an arena page.
pub(in crate::gfx) fn group1_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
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
    let vtm = wgpu::ShaderStages::VERTEX
        | wgpu::ShaderStages::TASK
        | wgpu::ShaderStages::MESH
        | wgpu::ShaderStages::COMPUTE;
    let vm = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::MESH;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain mesh group 1"),
        entries: &[
            entry(0, vtm),
            entry(1, vtm),
            entry(crate::gfx::flat::ARENA_BINDING, vm),
        ],
    })
}

/// Builds the 3-group pipeline layout (`@group(0)` terrain, `@group(1)` arena page, `@group(2)` slices).
pub(in crate::gfx) fn pipeline_layout(
    device: &wgpu::Device,
    group0: &wgpu::BindGroupLayout,
    group1: &wgpu::BindGroupLayout,
    group2: &wgpu::BindGroupLayout,
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain mesh pipeline layout"),
        bind_group_layouts: &[Some(group0), Some(group1), Some(group2)],
        ..Default::default()
    })
}

include!("mesh_shader/table.rs");
include!("mesh_shader/store.rs");
include!("mesh_shader/terrain.rs");

#[cfg(test)]
#[path = "mesh_shader/pack_tests.rs"]
mod pack_tests;
#[cfg(test)]
#[path = "mesh_shader/parity_tests.rs"]
mod parity_tests;
#[cfg(test)]
#[path = "mesh_shader/tests.rs"]
mod tests;
