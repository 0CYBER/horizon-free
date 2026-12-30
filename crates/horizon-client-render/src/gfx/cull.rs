//! Occlusion culling of solid section draws, in two phases.
//!
//! Frustum and cave culling leave many sections that terrain in front hides
//! entirely (about half of the solid vertices drawn from the ground at render
//! distance 16, more at 32), and drawing fewer vertices is what helps an
//! integrated GPU. Phase 1 draws the sections that the last test read back
//! saw. Then, in the same pass, the box of every other section (and of a
//! share of phase 1's, to notice when they go out of sight) is drawn against
//! phase 1's depth with no writes but to the test's results. Phase 2, in a
//! second pass, draws the sections whose box was seen; the others' draws have
//! an instance count of 0.
//!
//! The picture stays the one without culling: the boxes around the mesh's
//! geometry (padded by a block) are drawn front faces
//! only, so a fragment is the box's nearest point on its pixel, and the
//! fragment shader runs only where the depth test passes (forced early), so a
//! section is left out only where all of its fragments would fail the depth
//! test against the final depth, which is only nearer. What the CPU knows of
//! the results only sorts sections between the phases: a stale result draws
//! a hidden section in phase 1, or tests a section that is in sight.
//!
//! Far terrain tiles are tested the same way, with their meshes' own
//! bounds for a box (grown by a block too, which keeps their faces off the
//! box's), and resident slots of their own (`TILE`).
//!
//! Every solid draw is an entry of one of the two lists, so the CPU records
//! as many draws as without culling: drivers that unroll an indirect
//! multi-draw on the CPU (Mesa's on Intel Gen9) pay per entry. Phase 2's
//! counts come from the GPU, which reads them from the draws themselves:
//! Vulkan's native multi-draw, DirectX 12's `ExecuteIndirect`, and Metal's,
//! which wgpu replays as one indirect draw per entry. The camera's indirect
//! translucent draws can share the same test or use their own Hi-Z box.
//! Only the instance count changes, preserving the draw order.
//!
//! Where compute shaders and `R32Float` storage textures are available
//! (Vulkan, Metal, DirectX 12), the test runs in compute between the phases:
//! phase 1's reversed-Z depth buffer is conservatively min-downsampled into a
//! Hi-Z mip pyramid (2x2 texels per step, plus the third overlapping texel
//! whenever a source dimension > 1 is odd so no pixel can be skipped), and
//! one compute thread per box projects its 8 corners once and tests its
//! nearest reversed-Z depth against the 2x2 Hi-Z footprint covering its
//! screen rectangle. Boxes containing the camera or crossing the near plane
//! count as seen conservatively.
//!
//! Devices without compute Hi-Z support (OpenGL, constrained adapters, Intel's
//! Gen9 GPUs on its Windows Vulkan driver (`compute_hiz_loses_device`), or
//! explicit `HORIZON_GPU_CULL=shader` / `early` A/B checks) fall back to box
//! rasterization: forced early depth tests in phase 1's pass (`Early`), or a
//! separate render pass comparing against phase 1's depth in the fragment
//! shader (`InShader`, for backends lacking forced early depth tests).
use std::num::NonZeroU64;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const WORDS: u64 = 5 * 4;
/// A tested section's box, around its origin: its cell grown by a block.
pub const SECTION_BOX: [[f32; 3]; 2] = [[-1.0; 3], [17.0; 3]];
/// Mesh bounds already contain `BOUNDS_PAD`; grow them to a block of padding
/// in total, keeping the box's faces off the geometry. Without mesh bounds,
/// keep the section cell grown by a block, as before.
pub fn section_box(bounds: Option<[glam::Vec3; 2]>) -> [[f32; 3]; 2] {
    bounds.map_or(SECTION_BOX, |[low, high]| {
        let pad = glam::Vec3::splat(1.0 - crate::mesher::SectionMesh::BOUNDS_PAD);
        [(low - pad).to_array(), (high + pad).to_array()]
    })
}
/// The bit that marks a far tile's slot (`Renderer::tile_cull_slot`): tiles
/// count their slots apart from the sections' resident ones.
pub const TILE: u32 = 1 << 31;
/// Phase 1's sections are each tested every `RETEST` frames.
const RETEST: u32 = 8;
/// Culling runs while the last result read back hid at least this share of
/// the frame's solid indices: below it the test and the second pass cost
/// more than they save. Else one frame in `PROBE` tests every section.
const MIN_SHARE: f32 = 0.1;
const PROBE: u32 = 64;
/// Nor does it run while the last result hid fewer indices than this, whatever their
/// share: the pyramid and the test cost the same GPU time in an almost empty view
/// (about 0.06 ms at 1080p on an RTX 4060) and there have nothing worth saving.
const MIN_HIDDEN_INDICES: u64 = 100_000;
/// Each standalone box adds 48 bytes to the upload and eight corner projections.
/// Keep small windows and puddles live. Sharing a solid test has no such minimum.
const MIN_TRANSLUCENT_INDICES: u32 = 128 * 6;
/// The hidden share the gate goes by: none of a result that hid too little to pay.
fn worth(share: f32, total: u64) -> f32 {
    if (f64::from(share) * total as f64) < MIN_HIDDEN_INDICES as f64 {
        0.0
    } else {
        share
    }
}

/// GPU-generated solids need a separate dispatch for the camera's translucent list.
/// Estimate the savings from large section draws using the last solid hidden share.
/// The current frame's depth still decides every draw.
pub(super) fn worth_translucent(share: f32, draws: &[[u32; 5]], sections: usize) -> bool {
    if share < MIN_SHARE {
        return false;
    }
    let indices = draws
        .iter()
        .filter(|d| (d[4] as usize) < sections && d[0] >= MIN_TRANSLUCENT_INDICES)
        .map(|d| u64::from(d[0]))
        .sum();
    worth(share, indices) >= MIN_SHARE
}

/// The gate, for frame `stamp`, with `share` the newest result's hidden share:
/// whether the frame culls, and whether it probes (tests every section). GPU
/// culling's frames take it too.
pub(super) fn gate(share: f32, stamp: u32) -> (bool, bool) {
    let probe = share < MIN_SHARE;
    (!probe || stamp.is_multiple_of(PROBE), probe)
}
/// On Metal, sections in view from which a frame culls. Apple's GPUs store
/// and reload the whole frame at each of the passes the test adds, a fixed
/// cost that the sections it hides repay only at high render distances: on
/// an M4 Pro at 1080p and render distance 12 (1,000–1,600 draws) culling
/// added about 0.05 ms of GPU time while hiding 15–30% of the solid
/// indices; at 32 (over 4,096 draws) it saved 0.25–1.6 ms. Those draws were
/// 2.2 to 2.5 per section; a section's draw count now depends on the sides
/// it shows the eye (`mesher::Sides`), so the bar counts sections.
pub const TILED_MIN_SECTIONS: usize = 1600;
/// Boxes over more than this share of the screen count as seen untested.
const BIG: f32 = 0.25;
/// Results read back at once, some frames late so the CPU never waits.
const READBACKS: usize = 3;
const FREE: u8 = 0;
const PENDING: u8 = 1;
const MAPPED: u8 = 2;

/// One test, as `cull.wgsl` reads it: visible index and phase 2 draws
/// (`place`), then its box's corners around the origin.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Test {
    data: [u32; 4],
    low: [f32; 4],
    high: [f32; 4],
}
const TEST_BYTES: u64 = std::mem::size_of::<Test>() as u64;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    stamp: u32,
    big: f32,
    count: u32,
    mark: f32,
}

/// The legs in clip space of the triangle that marks a box as seen on a target of `size`
/// (`vs_box`): at least two pixels, so that it covers the corner pixel's centre however small
/// a split-screen view and its resolution scale make the target.
fn mark_legs([width, height]: [u32; 2]) -> f32 {
    (4.0 / width.min(height).max(1) as f32).max(0.05)
}

/// One frame's results on their way back.
struct Readback {
    buffer: wgpu::Buffer,
    capacity: u64,
    state: Arc<AtomicU8>,
    stamp: u32,
    /// The resident slot of each test, and its section's solid indices.
    slots: Vec<u32>,
    indices: Vec<u32>,
    /// The frame's solid indices.
    total: u64,
}

/// The bind group and the buffers from outside it was made with.
struct Group {
    origins: wgpu::Buffer,
    globals: wgpu::Buffer,
    group: wgpu::BindGroup,
}

/// Where the boxes' depth test runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthTest {
    /// Forced before the fragment shader, in phase 1's pass (Vulkan / GL fallback).
    Early,
    /// In the fragment shader, against phase 1's depth read as a texture,
    /// in a pass of its own (Metal / DX12 / Adreno fallback).
    InShader,
    /// Compute shader against a conservative reversed-Z min-depth Hi-Z pyramid
    /// built from phase 1's depth (Vulkan, Metal, DirectX 12).
    Compute,
}

/// Workgroup edge for the 2D Hi-Z pyramid downsample pass.
const WORKGROUP_2D: u32 = 8;
/// Workgroup width for the 1D compute box test pass.
const WORKGROUP_1D: u32 = 64;
/// Maximum X workgroups before wrapping to Y (WebGPU's 65535 limit).
const COMPUTE_ROW: u32 = 65535;

/// The Vulkan entry point: the depth test forced early, which naga cannot
/// write for Metal (so it is not in `cull.wgsl`, which every backend takes).
const EARLY_TEST: &str = "
@fragment
@early_depth_test(force)
fn fs_box_early(in: Box) -> @location(0) vec4<f32> {
    see(in.test);
    return vec4(0.0);
}
";

/// Conservative reversed-Z min-depth Hi-Z pyramid downsample shader.
///
/// Each destination texel `(dx, dy)` covers UV `[dx/D, (dx+1)/D] x [dy/D, (dy+1)/D]`.
/// When a source dimension `S > 1` is odd (`S = 2*D + 1`), source texel `2*d + 2`
/// overlaps that UV interval too (`2*d/(2*D+1) <= d/D` and `(d+1)/D <= (2*d+3)/(2*D+1)`
/// for every `0 <= d < D`), so every odd-axis texel takes the minimum over 3 source
/// texels along that axis (3x2, 2x3, or 3x3).
const HIZ_DOWNSAMPLE_SHADER: &str = "
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn hiz_downsample(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_size = textureDimensions(dst);
    if gid.x >= dst_size.x || gid.y >= dst_size.y {
        return;
    }
    let src_size = textureDimensions(src);
    let max_coord = vec2<i32>(src_size) - vec2<i32>(1);
    let base = vec2<i32>(gid.xy) * 2;
    let x0 = min(base.x, max_coord.x);
    let x1 = min(base.x + 1, max_coord.x);
    let y0 = min(base.y, max_coord.y);
    let y1 = min(base.y + 1, max_coord.y);

    var d = min(
        min(
            textureLoad(src, vec2<i32>(x0, y0), 0).r,
            textureLoad(src, vec2<i32>(x1, y0), 0).r,
        ),
        min(
            textureLoad(src, vec2<i32>(x0, y1), 0).r,
            textureLoad(src, vec2<i32>(x1, y1), 0).r,
        ),
    );

    let odd_x = src_size.x > 1u && (src_size.x & 1u) != 0u;
    let odd_y = src_size.y > 1u && (src_size.y & 1u) != 0u;

    if odd_x {
        let x2 = min(base.x + 2, max_coord.x);
        d = min(
            d,
            min(
                textureLoad(src, vec2<i32>(x2, y0), 0).r,
                textureLoad(src, vec2<i32>(x2, y1), 0).r,
            ),
        );
    }
    if odd_y {
        let y2 = min(base.y + 2, max_coord.y);
        d = min(
            d,
            min(
                textureLoad(src, vec2<i32>(x0, y2), 0).r,
                textureLoad(src, vec2<i32>(x1, y2), 0).r,
            ),
        );
        if odd_x {
            let x2 = min(base.x + 2, max_coord.x);
            d = min(d, textureLoad(src, vec2<i32>(x2, y2), 0).r);
        }
    }

    textureStore(dst, vec2<i32>(gid.xy), vec4<f32>(d, 0.0, 0.0, 0.0));
}
";

/// Multi-mip shared-memory SPD (Single-Pass Downsampler) for conservative reversed-Z
/// min-depth Hi-Z pyramid construction: downsamples 2..=5 mips per dispatch using a
/// 16x16 workgroup (32x32 tile of mip 0, reducing through shared memory down to 2x2).
const HIZ_SPD_SHADER: &str = "
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst0: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var dst1: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var dst2: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var dst3: texture_storage_2d<r32float, write>;
@group(0) @binding(5) var dst4: texture_storage_2d<r32float, write>;
@group(0) @binding(6) var<uniform> spd_params: vec4<u32>;

var<workgroup> spd_tile: array<f32, 256>;
var<workgroup> spd_tile_b: array<f32, 64>;

fn spd_sample_src(coord: vec2<i32>, max_coord: vec2<i32>, odd_x: bool, odd_y: bool) -> f32 {
    let base = coord * 2;
    let x0 = min(base.x, max_coord.x);
    let x1 = min(base.x + 1, max_coord.x);
    let y0 = min(base.y, max_coord.y);
    let y1 = min(base.y + 1, max_coord.y);
    var d = min(
        min(
            textureLoad(src, vec2<i32>(x0, y0), 0).r,
            textureLoad(src, vec2<i32>(x1, y0), 0).r,
        ),
        min(
            textureLoad(src, vec2<i32>(x0, y1), 0).r,
            textureLoad(src, vec2<i32>(x1, y1), 0).r,
        ),
    );
    if odd_x {
        let x2 = min(base.x + 2, max_coord.x);
        d = min(
            d,
            min(
                textureLoad(src, vec2<i32>(x2, y0), 0).r,
                textureLoad(src, vec2<i32>(x2, y1), 0).r,
            ),
        );
    }
    if odd_y {
        let y2 = min(base.y + 2, max_coord.y);
        d = min(
            d,
            min(
                textureLoad(src, vec2<i32>(x0, y2), 0).r,
                textureLoad(src, vec2<i32>(x1, y2), 0).r,
            ),
        );
        if odd_x {
            let x2 = min(base.x + 2, max_coord.x);
            d = min(d, textureLoad(src, vec2<i32>(x2, y2), 0).r);
        }
    }
    return d;
}

@compute @workgroup_size(16, 16)
fn hiz_spd(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let src_size = textureDimensions(src);
    let max_coord = vec2<i32>(src_size) - vec2<i32>(1);
    let odd_x = src_size.x > 1u && (src_size.x & 1u) != 0u;
    let odd_y = src_size.y > 1u && (src_size.y & 1u) != 0u;

    let dst0_size = vec2<i32>(textureDimensions(dst0));
    let base0 = vec2<i32>(wid.xy * 32u + lid.xy * 2u);
    let d00 = spd_sample_src(base0, max_coord, odd_x, odd_y);
    let d10 = spd_sample_src(base0 + vec2<i32>(1, 0), max_coord, odd_x, odd_y);
    let d01 = spd_sample_src(base0 + vec2<i32>(0, 1), max_coord, odd_x, odd_y);
    let d11 = spd_sample_src(base0 + vec2<i32>(1, 1), max_coord, odd_x, odd_y);

    if base0.x < dst0_size.x && base0.y < dst0_size.y {
        textureStore(dst0, base0, vec4<f32>(d00, 0.0, 0.0, 0.0));
    }
    if base0.x + 1 < dst0_size.x && base0.y < dst0_size.y {
        textureStore(dst0, base0 + vec2<i32>(1, 0), vec4<f32>(d10, 0.0, 0.0, 0.0));
    }
    if base0.x < dst0_size.x && base0.y + 1 < dst0_size.y {
        textureStore(dst0, base0 + vec2<i32>(0, 1), vec4<f32>(d01, 0.0, 0.0, 0.0));
    }
    if base0.x + 1 < dst0_size.x && base0.y + 1 < dst0_size.y {
        textureStore(dst0, base0 + vec2<i32>(1, 1), vec4<f32>(d11, 0.0, 0.0, 0.0));
    }

    let d1 = min(min(d00, d10), min(d01, d11));
    let c1 = vec2<i32>(wid.xy * 16u + lid.xy);
    let dst1_size = vec2<i32>(textureDimensions(dst1));
    if c1.x < dst1_size.x && c1.y < dst1_size.y {
        textureStore(dst1, c1, vec4<f32>(d1, 0.0, 0.0, 0.0));
    }
    spd_tile[lid.y * 16u + lid.x] = d1;
    workgroupBarrier();

    if spd_params.x >= 3u && lid.x < 8u && lid.y < 8u {
        let i = (lid.y * 2u) * 16u + (lid.x * 2u);
        let d2 = min(
            min(spd_tile[i], spd_tile[i + 1u]),
            min(spd_tile[i + 16u], spd_tile[i + 17u]),
        );
        let c2 = vec2<i32>(wid.xy * 8u + lid.xy);
        let dst2_size = vec2<i32>(textureDimensions(dst2));
        if c2.x < dst2_size.x && c2.y < dst2_size.y {
            textureStore(dst2, c2, vec4<f32>(d2, 0.0, 0.0, 0.0));
        }
        spd_tile_b[lid.y * 8u + lid.x] = d2;
    }
    workgroupBarrier();

    if spd_params.x >= 4u && lid.x < 4u && lid.y < 4u {
        let i = (lid.y * 2u) * 8u + (lid.x * 2u);
        let d3 = min(
            min(spd_tile_b[i], spd_tile_b[i + 1u]),
            min(spd_tile_b[i + 8u], spd_tile_b[i + 9u]),
        );
        let c3 = vec2<i32>(wid.xy * 4u + lid.xy);
        let dst3_size = vec2<i32>(textureDimensions(dst3));
        if c3.x < dst3_size.x && c3.y < dst3_size.y {
            textureStore(dst3, c3, vec4<f32>(d3, 0.0, 0.0, 0.0));
        }
        spd_tile[lid.y * 16u + lid.x] = d3;
    }
    workgroupBarrier();

    if spd_params.x >= 5u && lid.x < 2u && lid.y < 2u {
        let i = (lid.y * 2u) * 16u + (lid.x * 2u);
        let d4 = min(
            min(spd_tile[i], spd_tile[i + 1u]),
            min(spd_tile[i + 16u], spd_tile[i + 17u]),
        );
        let c4 = vec2<i32>(wid.xy * 2u + lid.xy);
        let dst4_size = vec2<i32>(textureDimensions(dst4));
        if c4.x < dst4_size.x && c4.y < dst4_size.y {
            textureStore(dst4, c4, vec4<f32>(d4, 0.0, 0.0, 0.0));
        }
    }
}
";

/// Compute Hi-Z box occlusion test appended to `cull.wgsl` when `DepthTest::Compute`
/// is active: 1 thread per box (8 `mat4 * vec4` transforms instead of 324, zero
/// full-resolution fragment overdraw). `depth` at group 1 binding 0 holds the full
/// mip chain of the reversed-Z min-depth Hi-Z pyramid.
const COMPUTE_TEST: &str = "
fn mark_seen(t: u32) {
    results[t] = params.stamp;
    let test = tests[t].data;
    for (var k = 0u; k < (test.z & 0xffffu); k++) {
        phase2[(test.y + k) * 5u + 1u] = 1u;
    }
    for (var k = 0u; k < (test.z >> 16u); k++) {
        phase2[(test.w + k) * 5u + 1u] = 1u;
    }
}

@compute @workgroup_size(64)
fn cs_box_test(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let t = (group.y * 65535u + group.x) * 64u + lane;
    if t >= params.count {
        return;
    }
    let test = tests[t];
    let origin = origins[test.data.x].xyz;
    let low = test.low.xyz;
    let high = test.high.xyz;

    // Camera inside (or within a block of) the box: conservatively visible.
    if all(origin < vec3(1.0) - low) && all(origin > vec3(-1.0) - high) {
        mark_seen(t);
        return;
    }

    var lo = vec2(1e30);
    var hi = vec2(-1e30);
    var max_z = -1e30;
    for (var c = 0u; c < 8u; c++) {
        let p = globals.view_proj * vec4(corner(origin, low, high, c), 1.0);
        // Any corner behind the camera, on/past the near plane (reversed-Z: z/w >= 1),
        // or NaN cannot be bounded by projecting the 8 corners: conservatively visible.
        if !(p.w > 1e-6 && p.z < p.w) {
            mark_seen(t);
            return;
        }
        let inv_w = 1.0 / p.w;
        let ndc = p.xy * inv_w;
        let z = p.z * inv_w;
        lo = min(lo, ndc);
        hi = max(hi, ndc);
        max_z = max(max_z, z);
    }

    // Entire box lies strictly outside the screen or beyond the far plane (reversed-Z < 0).
    if hi.x < -1.0 || lo.x > 1.0 || hi.y < -1.0 || lo.y > 1.0 || max_z < 0.0 {
        return;
    }

    let ndc_lo = max(lo, vec2(-1.0));
    let ndc_hi = min(hi, vec2(1.0));
    let uv_min = vec2(ndc_lo.x * 0.5 + 0.5, 0.5 - ndc_hi.y * 0.5);
    let uv_max = vec2(ndc_hi.x * 0.5 + 0.5, 0.5 - ndc_lo.y * 0.5);

    let max_mip = i32(textureNumLevels(depth)) - 1;
    let hiz_base = textureDimensions(depth, 0);
    let hiz_size = vec2<f32>(hiz_base);
    let rect = max((uv_max - uv_min) * hiz_size, vec2(0.0));
    let max_extent = max(rect.x, rect.y);
    var mip = clamp(i32(ceil(log2(max(max_extent, 1.0)))), 0, max_mip);

    // Derive mip dimensions from mip 0 by integer shift rather than dynamic
    // textureDimensions(depth, mip): avoids extra descriptor queries and prevents
    // non-uniform OpImageQuerySizeLod lane miscompiles on Mesa llvmpipe.
    // Step one mip finer whenever the projected box still fits within a 2x2 footprint.
    if mip > 0 {
        let fine = mip - 1;
        let fine_size = vec2<i32>(max(hiz_base >> vec2<u32>(u32(fine)), vec2<u32>(1u)));
        let f_lo = clamp(vec2<i32>(floor(uv_min * vec2<f32>(fine_size))), vec2(0), fine_size - vec2(1));
        let f_hi = clamp(vec2<i32>(floor(uv_max * vec2<f32>(fine_size))), vec2(0), fine_size - vec2(1));
        if (f_hi.x - f_lo.x <= 1) && (f_hi.y - f_lo.y <= 1) {
            mip = fine;
        }
    }

    var mip_size = vec2<i32>(max(hiz_base >> vec2<u32>(u32(mip)), vec2<u32>(1u)));
    var lo_px = clamp(vec2<i32>(floor(uv_min * vec2<f32>(mip_size))), vec2(0), mip_size - vec2(1));
    var hi_px = clamp(vec2<i32>(floor(uv_max * vec2<f32>(mip_size))), vec2(0), mip_size - vec2(1));
    if ((hi_px.x - lo_px.x > 1) || (hi_px.y - lo_px.y > 1)) && mip < max_mip {
        mip += 1;
        mip_size = vec2<i32>(max(hiz_base >> vec2<u32>(u32(mip)), vec2<u32>(1u)));
        lo_px = clamp(vec2<i32>(floor(uv_min * vec2<f32>(mip_size))), vec2(0), mip_size - vec2(1));
        hi_px = clamp(vec2<i32>(floor(uv_max * vec2<f32>(mip_size))), vec2(0), mip_size - vec2(1));
    }

    let d00 = textureLoad(depth, vec2<i32>(lo_px.x, lo_px.y), mip).r;
    let d10 = textureLoad(depth, vec2<i32>(hi_px.x, lo_px.y), mip).r;
    let d01 = textureLoad(depth, vec2<i32>(lo_px.x, hi_px.y), mip).r;
    let d11 = textureLoad(depth, vec2<i32>(hi_px.x, hi_px.y), mip).r;
    let occluder_min_z = min(min(d00, d10), min(d01, d11));

    if !(max_z < occluder_min_z) {
        mark_seen(t);
    }
}
";

/// Mip dimensions for a Hi-Z pyramid built from a depth buffer of `depth_size`:
/// mip 0 is half resolution (`max(1, size / 2)`), halving with floor down to `1x1`,
/// matching wgpu's `TextureDescriptor` mip chain.
pub(crate) fn hiz_mip_dimensions(depth_size: [u32; 2]) -> Vec<[u32; 2]> {
    let mut w = (depth_size[0] / 2).max(1);
    let mut h = (depth_size[1] / 2).max(1);
    let mut dims = vec![[w, h]];
    while w > 1 || h > 1 {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        dims.push([w, h]);
    }
    dims
}

enum DownsampleStep {
    Single {
        group: wgpu::BindGroup,
        workgroups: [u32; 2],
    },
    Spd {
        group: wgpu::BindGroup,
        workgroups: [u32; 2],
        mip_count: usize,
    },
}

/// One allocated reversed-Z min-depth Hi-Z pyramid matching a depth texture size.
struct HizPyramid {
    depth_size: [u32; 2],
    depth_view: wgpu::TextureView,
    level_views: Vec<wgpu::TextureView>,
    steps: Vec<DownsampleStep>,
    read_group: wgpu::BindGroup,
}

/// Compute downsample pipeline and cached Hi-Z pyramid shared by `Cull` and `GpuCulling`.
/// `bind_depth` calls to keep the 1x1 zeroed Hi-Z fallback active before
/// retrying pyramid allocation at the same depth size after an out-of-memory
/// failure (starting delay and cap).
const HIZ_OOM_RETRY_MIN: u32 = 60;
const HIZ_OOM_RETRY_MAX: u32 = 240;

struct HizOomBackoff {
    size: [u32; 2],
    /// Remaining `bind_depth` calls at `size` that keep the fallback active.
    wait: u32,
    /// Delay applied if the next attempt at `size` also runs out of memory.
    next_wait: u32,
}

struct HizSpd {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    /// Uniform buffers for mip counts 2, 3, 4, 5 (`params[mip_count - 2]`).
    params: [wgpu::Buffer; 4],
    /// Distinct 1x1 dummy storage views for unused `dst` bindings when `mip_count < 5`.
    dummy_views: [wgpu::TextureView; 3],
}

struct Hiz {
    downsample_pipeline: wgpu::ComputePipeline,
    downsample_layout: wgpu::BindGroupLayout,
    spd: Option<HizSpd>,
    read_layout: wgpu::BindGroupLayout,
    /// 1x1 zero-cleared `R32Float` fallback read group used if the full pyramid
    /// cannot be allocated under video-memory exhaustion (#13624): depth 0.0 is the
    /// reversed-Z far plane, so every in-frustum box stays conservatively visible.
    fallback_read_group: wgpu::BindGroup,
    pyramid: Option<HizPyramid>,
    oom_backoff: Option<HizOomBackoff>,
}

fn make_downsample_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    src: &wgpu::TextureView,
    dst: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Hi-Z downsample"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(src),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(dst),
            },
        ],
    })
}

fn make_spd_group(
    device: &wgpu::Device,
    spd: &HizSpd,
    src: &wgpu::TextureView,
    dsts: &[wgpu::TextureView],
) -> wgpu::BindGroup {
    let mip_count = dsts.len();
    debug_assert!((2..=5).contains(&mip_count));
    let v0 = &dsts[0];
    let v1 = &dsts[1];
    let v2 = dsts.get(2).unwrap_or(&spd.dummy_views[0]);
    let v3 = dsts.get(3).unwrap_or(&spd.dummy_views[1]);
    let v4 = dsts.get(4).unwrap_or(&spd.dummy_views[2]);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Hi-Z SPD downsample"),
        layout: &spd.layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(src),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(v0),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(v1),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(v2),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(v3),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(v4),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: spd.params[mip_count - 2].as_entire_binding(),
            },
        ],
    })
}

impl Hiz {
    fn new(device: &wgpu::Device) -> Result<Self, String> {
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let compute = wgpu::ShaderStages::COMPUTE;
        let tex_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: compute,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let downsample_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Hi-Z downsample"),
            entries: &[
                tex_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: compute,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::R32Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });
        let read_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Hi-Z read"),
            entries: &[tex_entry],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Hi-Z downsample"),
            source: wgpu::ShaderSource::Wgsl(HIZ_DOWNSAMPLE_SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Hi-Z downsample"),
            bind_group_layouts: &[Some(&downsample_layout)],
            ..Default::default()
        });
        let downsample_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Hi-Z downsample"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("hiz_downsample"),
                compilation_options: Default::default(),
                cache: None,
            });
        let fallback = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Hi-Z fallback"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        let fallback_read_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Hi-Z fallback read"),
            layout: &read_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&fallback),
            }],
        });
        let limits = device.limits();
        let spd = if limits.max_storage_textures_per_shader_stage >= 5
            && limits.max_compute_invocations_per_workgroup >= 256
            && limits.max_compute_workgroup_size_x >= 16
            && limits.max_compute_workgroup_size_y >= 16
        {
            use wgpu::util::DeviceExt as _;
            let spd_validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let spd_internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let spd_memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let storage_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: compute,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: wgpu::TextureFormat::R32Float,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Hi-Z SPD downsample"),
                entries: &[
                    tex_entry,
                    storage_entry(1),
                    storage_entry(2),
                    storage_entry(3),
                    storage_entry(4),
                    storage_entry(5),
                    wgpu::BindGroupLayoutEntry {
                        binding: 6,
                        visibility: compute,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: std::num::NonZeroU64::new(16),
                        },
                        count: None,
                    },
                ],
            });
            let spd_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Hi-Z SPD downsample"),
                source: wgpu::ShaderSource::Wgsl(HIZ_SPD_SHADER.into()),
            });
            let spd_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Hi-Z SPD downsample"),
                    bind_group_layouts: &[Some(&layout)],
                    ..Default::default()
                });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Hi-Z SPD downsample"),
                layout: Some(&spd_pipeline_layout),
                module: &spd_module,
                entry_point: Some("hiz_spd"),
                compilation_options: Default::default(),
                cache: None,
            });
            let make_param = |mips: u32| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Hi-Z SPD params"),
                    contents: bytemuck::bytes_of(&[mips, 0u32, 0, 0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                })
            };
            let params = [make_param(2), make_param(3), make_param(4), make_param(5)];
            let make_dummy = || {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("Hi-Z SPD dummy"),
                        size: wgpu::Extent3d {
                            width: 1,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::R32Float,
                        usage: wgpu::TextureUsages::STORAGE_BINDING,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    })
                    .create_view(&Default::default())
            };
            let dummy_views = [make_dummy(), make_dummy(), make_dummy()];
            let spd_memory = pollster::block_on(spd_memory.pop());
            let spd_internal = pollster::block_on(spd_internal.pop());
            let spd_validation = pollster::block_on(spd_validation.pop());
            if let Some(e) = spd_memory.or(spd_internal).or(spd_validation) {
                log::warn!("Hi-Z SPD setup failed, falling back to per-mip downsample: {e}");
                None
            } else {
                Some(HizSpd {
                    pipeline,
                    layout,
                    params,
                    dummy_views,
                })
            }
        } else {
            None
        };
        let memory = pollster::block_on(memory.pop()).map(|e| e.to_string());
        let internal = pollster::block_on(internal.pop()).map(|e| e.to_string());
        let validation = pollster::block_on(validation.pop()).map(|e| e.to_string());
        #[cfg(test)]
        let memory = memory.or_else(|| {
            let left = super::frame_targets::NO_ROOM.get().checked_sub(1)?;
            super::frame_targets::NO_ROOM.set(left);
            Some("no room (test)".to_owned())
        });
        if let Some(e) = memory.or(internal).or(validation) {
            return Err(e);
        }
        Ok(Self {
            downsample_pipeline,
            downsample_layout,
            spd,
            read_layout,
            fallback_read_group,
            pyramid: None,
            oom_backoff: None,
        })
    }

    fn forget_depth(&mut self) {
        self.pyramid = None;
        self.oom_backoff = None;
    }

    fn note_oom(&mut self, size: [u32; 2]) {
        let wait = match &self.oom_backoff {
            Some(b) if b.size == size => b.next_wait,
            _ => HIZ_OOM_RETRY_MIN,
        };
        let next_wait = wait.saturating_mul(2).min(HIZ_OOM_RETRY_MAX);
        self.oom_backoff = Some(HizOomBackoff {
            size,
            wait,
            next_wait,
        });
    }

    fn bind_depth(&mut self, device: &wgpu::Device, depth: &wgpu::TextureView) {
        let texture = depth.texture();
        if texture.sample_count() != 1 || texture.width() == 0 || texture.height() == 0 {
            self.pyramid = None;
            self.oom_backoff = None;
            return;
        }
        let depth_size = [texture.width(), texture.height()];
        let mut rebind_failed = false;
        if let Some(p) = &mut self.pyramid {
            if p.depth_view == *depth {
                return;
            }
            if p.depth_size == depth_size {
                // Scope same-size depth rebind under OOM/validation and cache the
                // bind group only on success; on failure fall back to zero depth so
                // subsequent frames never reuse a failed or stale binding.
                let group =
                    super::frame_targets::made(device, super::frame_targets::Kind::Buffers, || {
                        match &p.steps[0] {
                            DownsampleStep::Spd { mip_count, .. } => make_spd_group(
                                device,
                                self.spd.as_ref().expect("spd built with step"),
                                depth,
                                &p.level_views[..*mip_count],
                            ),
                            DownsampleStep::Single { .. } => make_downsample_group(
                                device,
                                &self.downsample_layout,
                                depth,
                                &p.level_views[0],
                            ),
                        }
                    });
                if let Some(group) = group {
                    match &mut p.steps[0] {
                        DownsampleStep::Spd { group: g, .. }
                        | DownsampleStep::Single { group: g, .. } => *g = group,
                    }
                    p.depth_view = depth.clone();
                    return;
                }
                rebind_failed = true;
            }
        }
        if rebind_failed {
            self.pyramid = None;
            self.note_oom(depth_size);
            return;
        }
        let clear_backoff = match &mut self.oom_backoff {
            Some(backoff) if backoff.size == depth_size => {
                if backoff.wait > 0 {
                    backoff.wait -= 1;
                    return;
                }
                false
            }
            Some(_) => true,
            None => false,
        };
        if clear_backoff {
            self.oom_backoff = None;
        }
        // Release the previous pyramid before allocating the new one so old and new
        // video memory are never held together (#13624).
        self.pyramid = None;
        let mip_sizes = hiz_mip_dimensions(depth_size);
        let downsample_layout = &self.downsample_layout;
        let spd = &self.spd;
        let read_layout = &self.read_layout;
        self.pyramid =
            super::frame_targets::made(device, super::frame_targets::Kind::Buffers, || {
                let pyramid_tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Hi-Z depth pyramid"),
                    size: wgpu::Extent3d {
                        width: mip_sizes[0][0],
                        height: mip_sizes[0][1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: mip_sizes.len() as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R32Float,
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let all_view = pyramid_tex.create_view(&Default::default());
                let level_views: Vec<wgpu::TextureView> = (0..mip_sizes.len() as u32)
                    .map(|mip| {
                        pyramid_tex.create_view(&wgpu::TextureViewDescriptor {
                            base_mip_level: mip,
                            mip_level_count: Some(1),
                            ..Default::default()
                        })
                    })
                    .collect();
                let mut steps = Vec::with_capacity(level_views.len());
                let mut i = 0;
                while i < level_views.len() {
                    let src = if i == 0 { depth } else { &level_views[i - 1] };
                    if let Some(spd) = spd
                        && i + 1 < level_views.len()
                        && (mip_sizes[i][0] & 1) == 0
                        && (mip_sizes[i][1] & 1) == 0
                    {
                        let mut count = 2usize;
                        while count < 5 && i + count < level_views.len() {
                            let [w, h] = mip_sizes[i + count - 1];
                            if (w & 1) != 0 || (h & 1) != 0 {
                                break;
                            }
                            count += 1;
                        }
                        let [w, h] = mip_sizes[i];
                        steps.push(DownsampleStep::Spd {
                            group: make_spd_group(device, spd, src, &level_views[i..i + count]),
                            workgroups: [w.div_ceil(32), h.div_ceil(32)],
                            mip_count: count,
                        });
                        i += count;
                    } else {
                        let [w, h] = mip_sizes[i];
                        steps.push(DownsampleStep::Single {
                            group: make_downsample_group(
                                device,
                                downsample_layout,
                                src,
                                &level_views[i],
                            ),
                            workgroups: [w.div_ceil(WORKGROUP_2D), h.div_ceil(WORKGROUP_2D)],
                        });
                        i += 1;
                    }
                }
                let read_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Hi-Z pyramid read"),
                    layout: read_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&all_view),
                    }],
                });
                HizPyramid {
                    depth_size,
                    depth_view: depth.clone(),
                    level_views,
                    steps,
                    read_group,
                }
            });
        if self.pyramid.is_some() {
            self.oom_backoff = None;
        } else {
            self.note_oom(depth_size);
        }
    }

    fn downsample(&self, pass: &mut wgpu::ComputePass<'_>) {
        let Some(p) = &self.pyramid else {
            return;
        };
        let mut active_spd: Option<bool> = None;
        for step in &p.steps {
            match step {
                DownsampleStep::Spd {
                    group,
                    workgroups: [wx, wy],
                    ..
                } => {
                    let spd = self.spd.as_ref().expect("spd built with step");
                    if active_spd != Some(true) {
                        pass.set_pipeline(&spd.pipeline);
                        active_spd = Some(true);
                    }
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups(*wx, *wy, 1);
                }
                DownsampleStep::Single {
                    group,
                    workgroups: [wx, wy],
                } => {
                    if active_spd != Some(false) {
                        pass.set_pipeline(&self.downsample_pipeline);
                        active_spd = Some(false);
                    }
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups(*wx, *wy, 1);
                }
            }
        }
    }

    fn read_group(&self) -> &wgpu::BindGroup {
        self.pyramid
            .as_ref()
            .map_or(&self.fallback_read_group, |p| &p.read_group)
    }
}

/// The test's depth texture binding (`InShader`), for the view it was made with.
struct DepthGroup {
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

pub struct Cull {
    pipeline: Option<wgpu::RenderPipeline>,
    compute_pipeline: Option<wgpu::ComputePipeline>,
    hiz: Option<Hiz>,
    layout: wgpu::BindGroupLayout,
    group: Option<Group>,
    depth_test: DepthTest,
    depth_layout: Option<wgpu::BindGroupLayout>,
    depth_group: Option<DepthGroup>,
    params: wgpu::Buffer,
    /// Phase 2's solid draws followed by the camera's translucent list where paired.
    pub phase2: wgpu::Buffer,
    phase2_capacity: u64,
    tests: wgpu::Buffer,
    tests_capacity: u64,
    /// This frame's tests: visible index, then two phase 2 draw ranges (`place`):
    /// first draw, both counts (the second's in the high half), second start, then its box.
    test_data: Vec<Test>,
    /// Only the leading solid tests have a resident slot and a readback. Translucent-only
    /// boxes appended for this frame never take part in phase selection or the gate.
    test_slots: Vec<u32>,
    test_indices: Vec<u32>,
    total: u64,
    /// The frame tests every section, as culling was off.
    probe: bool,
    results: wgpu::Buffer,
    readbacks: Vec<Readback>,
    next: usize,
    current: Option<usize>,
    /// Per resident slot: whether the last result read back saw it; and per
    /// far tile's slot (`TILE`).
    seen: Vec<bool>,
    seen_tiles: Vec<bool>,
    stamp: u32,
    /// Of the boxes the last test read back drew, how many it did not see
    /// and how many it drew, and the share of solid indices hidden.
    pub hidden: ([usize; 2], f32),
    /// `hidden`'s share as the gate takes it (`worth`).
    gated: f32,
    /// Cull every frame, whatever the hidden share (A/B checks).
    pub always: bool,
    /// Frames with fewer sections in view than this do not cull.
    pub min_sections: usize,
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

const TEST_READ: wgpu::BufferUsages = if cfg!(test) {
    wgpu::BufferUsages::COPY_SRC
} else {
    wgpu::BufferUsages::empty()
};
const PHASE2_USAGE: wgpu::BufferUsages = wgpu::BufferUsages::INDIRECT
    .union(wgpu::BufferUsages::STORAGE)
    .union(wgpu::BufferUsages::COPY_DST)
    .union(TEST_READ);
const TESTS_USAGE: wgpu::BufferUsages =
    wgpu::BufferUsages::STORAGE.union(wgpu::BufferUsages::COPY_DST);
const RESULTS_USAGE: wgpu::BufferUsages =
    wgpu::BufferUsages::STORAGE.union(wgpu::BufferUsages::COPY_SRC);
const READBACK_USAGE: wgpu::BufferUsages =
    wgpu::BufferUsages::MAP_READ.union(wgpu::BufferUsages::COPY_DST);

/// The first `n` values of a packed lookup in WGSL `source` (`fn name`, as cull.wgsl's
/// `box_triangle_corner`): four bits each, eight a word, its words in the order of its cases.
#[cfg(test)]
pub(super) fn packed_lookup(source: &str, name: &str, n: usize) -> Vec<u32> {
    let body = &source[source.find(&format!("fn {name}(")).expect("the lookup")..];
    let body = &body[..body.find("return").expect("its return")];
    let words: Vec<u32> = body
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter_map(|t| t.strip_prefix("0x")?.strip_suffix('u'))
        .map(|hex| u32::from_str_radix(hex, 16).expect("a hex word"))
        .collect();
    (0..n)
        .map(|v| (words[v / 8] >> (v % 8 * 4)) & 0xf)
        .collect()
}

/// Qualcomm's PCI vendor id, which wgpu reports for Adreno GPUs.
const ADRENO: u32 = 0x5143;

/// Mesa's open-source Nouveau driver on OpenGL (NVC0/Fermi through Pascal):
/// its Gallium driver (`nvc0`) suffers from kernel pushbuf rejections and
/// channel kills when fragment shaders write to storage buffers alongside early
/// depth tests and indirect execution (#15633).
pub(crate) fn is_nouveau(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Gl
        && (info.driver_info.contains("Mesa") || info.driver.contains("Mesa"))
        && (info.name.starts_with("NV")
            || info.name.to_lowercase().contains("nouveau")
            || info.driver.to_lowercase().contains("nouveau"))
}

/// Whether the compute Hi-Z test is known to lose the graphics device: on Intel's Gen9 and
/// Gen9.5 GPUs (Skylake to Comet Lake) with Intel's own Vulkan driver on Windows (#28062).
/// A UHD Graphics 620 lost it in 4 of 5 runs with the compute test and in none with `Early`;
/// what fails in the driver is not known. The rest of the generation is taken to be the same.
/// The driver doesn't name its version, so every version counts; Mesa's drivers do not.
fn compute_hiz_loses_device(os: &str, info: &wgpu::AdapterInfo) -> bool {
    os == "windows"
        && info.backend == wgpu::Backend::Vulkan
        && info.vendor == 0x8086
        && !info.driver.contains("Mesa")
        && !info.driver_info.contains("Mesa")
        && matches!(
            info.device,
            0x1900..=0x193f // Skylake
                | 0x5900..=0x593f | 0x87c0 // Kaby Lake, Amber Lake
                | 0x3e90..=0x3ea9 | 0x87ca // Coffee Lake, Whiskey Lake, Amber Lake
                | 0x9b21..=0x9bf6 // Comet Lake
                | 0x0a84 | 0x1a84 | 0x1a85 | 0x5a84 | 0x5a85 // Apollo Lake
                | 0x3184 | 0x3185 // Gemini Lake
        )
}

/// The test an adapter runs by default, of the compute one where it is supported and the
/// `raster` one it has.
fn default_test(
    os: &str,
    info: &wgpu::AdapterInfo,
    compute: bool,
    raster: Option<DepthTest>,
) -> Option<DepthTest> {
    if compute && !compute_hiz_loses_device(os, info) {
        Some(DepthTest::Compute)
    } else {
        raster
    }
}

/// Whether the adapter and device can run the compute Hi-Z pyramid and box test.
pub(super) fn compute_hiz_supported(adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
    let info = adapter.get_info();
    // OpenGL / WebGL backends lack reliable `textureLoad` on `Depth32Float` and `R32Float`
    // storage textures; keep them on the raster fallback.
    if !matches!(
        info.backend,
        wgpu::Backend::Vulkan | wgpu::Backend::Metal | wgpu::Backend::Dx12
    ) {
        return false;
    }
    if !adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
    {
        return false;
    }
    let limits = device.limits();
    if limits.max_storage_buffers_per_shader_stage < 4
        || limits.max_storage_textures_per_shader_stage < 1
        || limits.max_sampled_textures_per_shader_stage < 1
        || limits.max_compute_workgroup_size_x < WORKGROUP_1D
        || limits.max_compute_workgroup_size_y < WORKGROUP_2D
        || limits.max_compute_invocations_per_workgroup < WORKGROUP_1D
    {
        return false;
    }
    let r32f = adapter.get_texture_format_features(wgpu::TextureFormat::R32Float);
    let depth32f = adapter.get_texture_format_features(wgpu::TextureFormat::Depth32Float);
    r32f.allowed_usages
        .contains(wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING)
        && r32f
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::STORAGE_WRITE_ONLY)
        && depth32f
            .allowed_usages
            .contains(wgpu::TextureUsages::TEXTURE_BINDING)
}

/// Count completed compute tests, including probes. A capture can divide the change
/// in hidden indices by the change in readbacks even when several arrive together.
/// Register once so that the render thread need not lock the registry per readback.
fn record_hiz(hidden: u64, total: u64) {
    use horizon_perf_format::{Counter, counter};
    use std::sync::LazyLock;

    static COUNTERS: LazyLock<[Counter; 3]> = LazyLock::new(|| {
        [
            counter("hiz.readbacks", &[]),
            counter("hiz.hidden_indices", &[]),
            counter("hiz.solid_indices", &[]),
        ]
    });
    let [readbacks, hidden_indices, solid_indices] = &*COUNTERS;
    readbacks.add(1);
    hidden_indices.add(hidden);
    solid_indices.add(total);
}

/// Decodes one mapped occlusion readback buffer in a single zero-allocation pass, updating
/// `seen` / `seen_tiles` and returning box counts, hidden index share and exact hidden indices.
///
/// The mapped byte range is not guaranteed to be 4-byte aligned (a Vega 11 on Windows panicked in
/// `bytemuck::cast_slice`), so words are decoded via `u32::from_ne_bytes` from `as_chunks::<4>()`.
fn apply_readback(
    data: &[u8],
    slots: &[u32],
    indices: &[u32],
    stamp: u32,
    total: u64,
    seen: &mut Vec<bool>,
    seen_tiles: &mut Vec<bool>,
) -> ([usize; 2], f32, u64) {
    let chunks = data.as_chunks::<4>().0;
    let results_len = chunks.len();
    let (mut hidden, mut hidden_indices) = (0usize, 0u64);
    for (i, &chunk) in chunks.iter().enumerate() {
        let result = u32::from_ne_bytes(chunk);
        let visible = result == stamp;
        if let Some(&n) = indices.get(i)
            && !visible
        {
            hidden += 1;
            hidden_indices += u64::from(n);
        }
        if let Some(&slot) = slots.get(i) {
            let (seen_vec, idx) = if slot & TILE != 0 {
                (&mut *seen_tiles, (slot & !TILE) as usize)
            } else {
                (&mut *seen, slot as usize)
            };
            if idx >= seen_vec.len() {
                seen_vec.resize(idx + 1, false);
            }
            seen_vec[idx] = visible;
        }
    }
    let share = hidden_indices as f32 / total.max(1) as f32;
    ([hidden, results_len], share, hidden_indices)
}

impl Cull {
    /// The device feature culling needs, where the adapter has it.
    pub fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
        adapter.features() & wgpu::Features::SHADER_EARLY_DEPTH_TEST
    }
    /// The raster occlusion backend this adapter and device support (`Early` on
    /// Vulkan/GL with early depth tests, `InShader` on Metal/DX12/Adreno), if any.
    pub fn supported_raster(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Option<DepthTest> {
        if !device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
        {
            return None;
        }
        let info = adapter.get_info();
        let depth_test = match info.backend {
            // Adreno's Vulkan driver (the AYANEO Pocket DS's Adreno 740, build 0676.41) now and
            // then leaves sections out with the early test, the world flashing black or
            // see-through as a block breaks; the test in the shader, as on Metal, holds.
            wgpu::Backend::Vulkan if info.vendor == ADRENO => DepthTest::InShader,
            // Mesa's Nouveau OpenGL driver crashes with kernel pushbuf rejections and SIGSEGV
            // when fragment shaders write to storage buffers with early depth tests and indirect
            // execution (#15633).
            wgpu::Backend::Gl if is_nouveau(&info) => return None,
            wgpu::Backend::Vulkan | wgpu::Backend::Gl
                if device
                    .features()
                    .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST) =>
            {
                DepthTest::Early
            }
            // DirectX 12 has no forced early depth test in wgpu either: the test runs in the
            // shader there too.
            wgpu::Backend::Metal | wgpu::Backend::Dx12 => DepthTest::InShader,
            _ => return None,
        };
        adapter
            .get_downlevel_capabilities()
            .flags
            .contains(
                wgpu::DownlevelFlags::VERTEX_STORAGE
                    | wgpu::DownlevelFlags::FRAGMENT_WRITABLE_STORAGE,
            )
            .then_some(depth_test)
    }
    /// Where the device can run the test, if it can: compute Hi-Z on Vulkan,
    /// Metal and DirectX 12 when compute + `R32Float` storage + depth texture
    /// reads are supported; otherwise raster fallback (`Early` on Vulkan/GL with
    /// early depth tests, `InShader` on Metal/DX12/Adreno). All paths require
    /// `INDIRECT_FIRST_INSTANCE` for phase 2's indirect draws. Compute is the
    /// default where it runs, except where it loses the device
    /// (`compute_hiz_loses_device`).
    pub fn supported(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Option<DepthTest> {
        if !device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
        {
            return None;
        }
        default_test(
            std::env::consts::OS,
            &adapter.get_info(),
            compute_hiz_supported(adapter, device),
            Self::supported_raster(adapter, device),
        )
    }
    /// Builds an occlusion culler trying `primary` first, and when `primary` is
    /// [`DepthTest::Compute`] and compute or Hi-Z setup fails, falling back to
    /// the adapter's supported raster backend (`Early`, then `InShader` where
    /// depth sampling is supported) instead of disabling section occlusion.
    pub fn pick(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        primary: DepthTest,
    ) -> Option<Self> {
        if let Some(cull) = Self::new(device, color, primary) {
            return Some(cull);
        }
        if primary != DepthTest::Compute {
            return None;
        }
        let raster = Self::supported_raster(adapter, device)?;
        if let Some(cull) = Self::new(device, color, raster) {
            return Some(cull);
        }
        if raster == DepthTest::Early
            && adapter.get_info().backend != wgpu::Backend::Gl
            && adapter
                .get_texture_format_features(wgpu::TextureFormat::Depth32Float)
                .allowed_usages
                .contains(wgpu::TextureUsages::TEXTURE_BINDING)
        {
            return Self::new(device, color, DepthTest::InShader);
        }
        None
    }
    /// Its test runs in phase 1's pass, the depth test forced early (Vulkan / GL fallback).
    pub fn early(&self) -> bool {
        self.depth_test == DepthTest::Early
    }
    /// Layout for binding the full mip chain of the Hi-Z pyramid in compute (`@binding(0)`),
    /// shared with GPU culling's compute occlusion test when `DepthTest::Compute` is active.
    pub fn hiz_read_layout(&self) -> Option<&wgpu::BindGroupLayout> {
        self.hiz.as_ref().map(|h| &h.read_layout)
    }
    /// Bind group for reading the current frame's Hi-Z pyramid (or the 1x1 zeroed fallback on
    /// OOM), for GPU culling's compute occlusion test.
    pub fn hiz_read_group(&self) -> Option<&wgpu::BindGroup> {
        self.hiz.as_ref().map(Hiz::read_group)
    }
    /// Builds the reversed-Z min-depth Hi-Z pyramid from phase 1's depth, for GPU culling's
    /// compute occlusion test.
    pub fn build_hiz(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(hiz) = &self.hiz else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Hi-Z depth pyramid"),
            timestamp_writes: timing.and_then(|t| t.compute_writes("Hi-Z pyramid")),
        });
        hiz.downsample(&mut pass);
    }
    /// `color` is the world pass's colour format. `None` where the device will not
    /// make the pass, the error caught rather than raised (a raised error is
    /// fatal): a driver can refuse it while `wgpu::Limits` promise the storage
    /// blocks it binds, as Mesa's r600 OpenGL driver reports no vertex shader
    /// storage blocks at all (#17994).
    pub fn new(
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        depth_test: DepthTest,
    ) -> Option<Self> {
        match Self::try_new(device, color, depth_test) {
            Ok(cull) => Some(cull),
            Err(e) => {
                log::warn!("Horizon renderer: occlusion culling unavailable ({e})");
                None
            }
        }
    }

    pub(super) fn try_new(
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        depth_test: DepthTest,
    ) -> Result<Self, String> {
        let hiz = if depth_test == DepthTest::Compute {
            Some(Hiz::new(device)?)
        } else {
            None
        };
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let storage = |read_only| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let uniform = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let (pipeline, compute_pipeline, layout, depth_layout) = if let Some(hiz) = &hiz {
            let compute = wgpu::ShaderStages::COMPUTE;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Section culling (compute)"),
                entries: &[
                    entry(0, compute, storage(true)),
                    entry(1, compute, storage(false)),
                    entry(2, compute, storage(false)),
                    entry(3, compute, storage(true)),
                    entry(4, compute, uniform),
                    entry(5, compute, uniform),
                ],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Section culling (compute)"),
                source: wgpu::ShaderSource::Wgsl(source(depth_test).into()),
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Section culling (compute)"),
                bind_group_layouts: &[Some(&layout), Some(&hiz.read_layout)],
                ..Default::default()
            });
            let compute_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("Section culling (compute)"),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some("cs_box_test"),
                    compilation_options: Default::default(),
                    cache: None,
                });
            (None, Some(compute_pipeline), layout, None)
        } else {
            let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
            let vertex = wgpu::ShaderStages::VERTEX;
            let fragment = wgpu::ShaderStages::FRAGMENT;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Section culling"),
                entries: &[
                    entry(0, both, storage(true)),
                    entry(1, fragment, storage(false)),
                    entry(2, fragment, storage(false)),
                    entry(3, vertex, storage(true)),
                    entry(4, vertex, uniform),
                    entry(5, both, uniform),
                ],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Section culling"),
                source: wgpu::ShaderSource::Wgsl(source(depth_test).into()),
            });
            let depth_layout = (depth_test == DepthTest::InShader).then(|| {
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Section culling depth"),
                    entries: &[entry(
                        0,
                        fragment,
                        wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                    )],
                })
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Section culling"),
                bind_group_layouts: &[Some(&layout), depth_layout.as_ref()],
                ..Default::default()
            });
            // In the shader (`InShader`): no colour target, and the depth
            // attached read only (a pass needs an attachment), its test left to
            // the shader.
            let color_target = [Some(wgpu::ColorTargetState {
                format: color,
                blend: None,
                write_mask: wgpu::ColorWrites::empty(),
            })];
            let (fragment_entry, targets, depth_compare) = match depth_test {
                DepthTest::Early => (
                    "fs_box_early",
                    &color_target[..],
                    wgpu::CompareFunction::GreaterEqual,
                ),
                DepthTest::InShader => ("fs_box", &[][..], wgpu::CompareFunction::Always),
                DepthTest::Compute => unreachable!(),
            };
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Section culling"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_box"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                // The world pass's reversed depth test, without writes.
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(depth_compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment_entry),
                    compilation_options: Default::default(),
                    targets,
                }),
                multiview_mask: None,
                cache: None,
            });
            (Some(pipeline), None, layout, depth_layout)
        };
        let memory = pollster::block_on(memory.pop());
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        if let Some(e) = memory.or(internal).or(validation) {
            return Err(e.to_string());
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let cull = Self {
            pipeline,
            compute_pipeline,
            hiz,
            layout,
            group: None,
            depth_test,
            depth_layout,
            depth_group: None,
            params: buffer(
                device,
                "Section culling parameters",
                std::mem::size_of::<Params>() as u64,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            ),
            phase2: buffer(device, "Section draws, phase 2", WORDS, PHASE2_USAGE),
            phase2_capacity: 1,
            tests: buffer(device, "Section tests", TEST_BYTES, TESTS_USAGE),
            tests_capacity: 1,
            test_data: Vec::new(),
            test_slots: Vec::new(),
            test_indices: Vec::new(),
            total: 0,
            probe: false,
            results: buffer(device, "Section test results", 4, RESULTS_USAGE),
            readbacks: (0..READBACKS)
                .map(|_| Readback {
                    buffer: buffer(device, "Section test readback", 4, READBACK_USAGE),
                    capacity: 1,
                    state: Arc::new(AtomicU8::new(FREE)),
                    stamp: 0,
                    slots: Vec::new(),
                    indices: Vec::new(),
                    total: 0,
                })
                .collect(),
            next: 0,
            current: None,
            seen: Vec::new(),
            seen_tiles: Vec::new(),
            stamp: 0,
            hidden: ([0; 2], 1.0),
            gated: 1.0,
            always: false,
            min_sections: 0,
        };
        let memory = pollster::block_on(memory.pop());
        let validation = pollster::block_on(validation.pop());
        if let Some(e) = memory.or(validation) {
            return Err(e.to_string());
        }
        Ok(cull)
    }

    /// Start a frame: take in the results that came back, and tell whether
    /// the frame culls.
    pub fn begin(&mut self, device: &wgpu::Device, always: bool) -> bool {
        let _ = device.poll(wgpu::PollType::Poll);
        for i in 0..READBACKS {
            let r = &mut self.readbacks[(self.next + i) % READBACKS];
            if r.state.load(Ordering::Acquire) != MAPPED {
                continue;
            }
            let mapped = r.buffer.slice(..r.slots.len() as u64 * 4);
            if let Ok(data) = mapped.get_mapped_range() {
                let (counts, share, hidden) = apply_readback(
                    &data,
                    &r.slots,
                    &r.indices,
                    r.stamp,
                    r.total,
                    &mut self.seen,
                    &mut self.seen_tiles,
                );
                self.hidden = (counts, share);
                self.gated = worth(share, r.total);
                if self.depth_test == DepthTest::Compute {
                    record_hiz(hidden, r.total);
                }
            }
            r.buffer.unmap();
            r.state.store(FREE, Ordering::Release);
        }
        self.stamp = self.stamp.wrapping_add(1).max(1);
        self.clear_tests();
        let (culls, probe) = match self.always || always {
            true => (true, false),
            false => gate(self.gated, self.stamp),
        };
        self.probe = probe;
        culls
    }

    /// GPU-generated solid lists have their own gate and readback. They can still use
    /// this frame's Hi-Z pyramid for the camera's CPU-listed translucent draws.
    pub(super) fn clear_tests(&mut self) {
        self.test_data.clear();
        self.test_slots.clear();
        self.test_indices.clear();
        self.total = 0;
    }

    /// Whether this frame has boxes to test, which builds the depth pyramid.
    pub fn tests(&self) -> bool {
        !self.test_data.is_empty()
    }

    /// Whether phase 1 draws the section in resident `slot` (or the far tile
    /// in its `TILE` slot).
    pub fn first(&self, slot: u32) -> bool {
        if slot & TILE != 0 {
            return self
                .seen_tiles
                .get((slot & !TILE) as usize)
                .copied()
                .unwrap_or(false);
        }
        self.seen.get(slot as usize).copied().unwrap_or(false)
    }

    /// A section phase 1 draws, `index` in the visible list, with `indices`
    /// solid indices and the box `bounds` around its origin: tested in turn.
    pub fn drawn(&mut self, index: usize, slot: u32, indices: u32, bounds: [[f32; 3]; 2]) {
        self.total += u64::from(indices);
        if indices > 0 && (self.probe || slot.wrapping_add(self.stamp).is_multiple_of(RETEST)) {
            self.push(index, bounds, slot, indices);
        }
    }

    /// A section left to phase 2, with `draws` draws there: its test, whose
    /// draws `place` gives once phase 2's list is in its final order.
    pub fn deferred(
        &mut self,
        index: usize,
        slot: u32,
        draws: usize,
        indices: u32,
        bounds: [[f32; 3]; 2],
    ) -> Option<u32> {
        self.total += u64::from(indices);
        (draws > 0).then(|| self.push(index, bounds, slot, indices))
    }

    /// `test`'s draws in range `pass` (0 or 1): `draws` from phase 2's
    /// `first`. The second range holds cutouts or, without a split, a translucent draw.
    pub fn place(&mut self, test: u32, pass: u32, first: u32, draws: u32) {
        debug_assert!(pass < 2 && draws < 1 << 16);
        let t = &mut self.test_data[test as usize].data;
        t[1 + 2 * pass as usize] = first;
        t[2] |= draws << (16 * pass);
    }

    fn push(&mut self, index: usize, bounds: [[f32; 3]; 2], slot: u32, indices: u32) -> u32 {
        self.test_slots.push(slot);
        self.test_indices.push(indices);
        self.push_box(index, bounds)
    }

    fn push_box(&mut self, index: usize, bounds: [[f32; 3]; 2]) -> u32 {
        let [low, high] = bounds.map(|[x, y, z]| [x, y, z, 0.0]);
        self.test_data.push(Test {
            data: [index as u32, 0, 0, 0],
            low,
            high,
        });
        self.test_data.len() as u32 - 1
    }

    fn reserve_phase2(&mut self, device: &wgpu::Device, draws: usize) -> bool {
        if draws as u64 <= self.phase2_capacity {
            return true;
        }
        let capacity = (draws as u64).next_power_of_two();
        let bytes = capacity * WORDS;
        let limits = device.limits();
        if bytes > limits.max_buffer_size || bytes > limits.max_storage_buffer_binding_size {
            return false;
        }
        // The buffer survives scaled screenshots too. Keep the previous buffer and group
        // together until we know the larger allocation succeeded.
        let Some(next) =
            super::frame_targets::checked(device, super::frame_targets::Kind::Buffers, || {
                buffer(device, "Section draws, phase 2", bytes, PHASE2_USAGE)
            })
        else {
            return false;
        };
        self.phase2 = next;
        self.phase2_capacity = capacity;
        self.group = None;
        true
    }

    /// Keep the camera's final blend or OIT order. Share a deferred solid test when
    /// possible. Glass-only sections and GPU-listed solids can use a separate Hi-Z box.
    pub(super) fn attach_translucent(
        &mut self,
        device: &wgpu::Device,
        phase2: &mut Vec<[u32; 5]>,
        draws: &[[u32; 5]],
        sections: usize,
        scratch: &mut Vec<u32>,
        standalone: impl Fn(usize) -> Option<[[f32; 3]; 2]>,
    ) -> bool {
        // Map each visible section to its deferred test. A periodic phase 1 retest has no
        // draws and a split solid pass already owns both ranges. Tiles follow the sections.
        scratch.clear();
        scratch.resize(sections, u32::MAX);
        for (at, test) in self.test_data.iter().enumerate() {
            let [instance, _, counts, _] = test.data;
            if counts != 0
                && counts >> 16 == 0
                && let Some(slot) = scratch.get_mut(instance as usize)
            {
                *slot = at as u32;
            }
        }
        let first = phase2.len();
        for (i, draw) in draws.iter().enumerate() {
            let instance = draw[4] as usize;
            let Some(&test) = scratch.get(instance) else {
                continue;
            };
            let bounds = if test == u32::MAX {
                if self.hiz.is_none() || draw[0] < MIN_TRANSLUCENT_INDICES {
                    continue;
                }
                let Some(bounds) = standalone(instance) else {
                    continue;
                };
                Some(bounds)
            } else {
                None
            };
            if phase2.len() == first {
                // On failure nothing has been paired. Draw water from the ordinary indirect list.
                if !self.reserve_phase2(device, first + draws.len()) {
                    return false;
                }
                phase2.extend_from_slice(draws);
            }
            let test = bounds.map_or(test, |bounds| self.push_box(instance, bounds));
            phase2[first + i][1] = 0;
            self.place(test, 1, (first + i) as u32, 1);
        }
        phase2.len() > first
    }

    /// Stage this frame's inputs: phase 2's draws, with tested instance counts of 0,
    /// and the tests, which read the frame's camera-relative `origins` and
    /// view projection (the start of `globals`). `size`: the world target's.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        phase2: &[[u32; 5]],
        origins: &wgpu::Buffer,
        globals: &wgpu::Buffer,
        size: [u32; 2],
    ) -> bool {
        if !self.reserve_phase2(device, phase2.len()) {
            return false;
        }
        let tests = self.test_data.len() as u64;
        if tests > self.tests_capacity {
            self.tests_capacity = tests.next_power_of_two();
            self.tests = buffer(
                device,
                "Section tests",
                self.tests_capacity * TEST_BYTES,
                TESTS_USAGE,
            );
            self.results = buffer(
                device,
                "Section test results",
                self.tests_capacity * 4,
                RESULTS_USAGE,
            );
            self.group = None;
        }
        if !phase2.is_empty() {
            uploads.buffer(encoder, &self.phase2, 0, bytemuck::cast_slice(phase2));
        }
        if tests > 0 {
            uploads.buffer(
                encoder,
                &self.tests,
                0,
                bytemuck::cast_slice(&self.test_data),
            );
        }
        let params = Params {
            stamp: self.stamp,
            big: BIG,
            count: self.test_data.len() as u32,
            mark: mark_legs(size),
        };
        uploads.buffer(encoder, &self.params, 0, bytemuck::bytes_of(&params));
        if !self
            .group
            .as_ref()
            .is_some_and(|g| g.origins == *origins && g.globals == *globals)
        {
            self.group = Some(self.make_group(device, origins, globals));
        }
        true
    }

    /// In the world pass after phase 1 (`Early`): draw the tested boxes
    /// against its depth. Leaves the pass's pipeline and group 0 changed.
    pub fn test(&self, pass: &mut wgpu::RenderPass<'_>) {
        let (Some(pipeline), Some(Group { group, .. })) = (&self.pipeline, &self.group) else {
            return;
        };
        if self.depth_test != DepthTest::Early || self.test_data.is_empty() {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..36, 0..self.test_data.len() as u32);
    }

    /// Lets the depth `bind_depth` bound go, before the window's is made again.
    pub fn forget_depth(&mut self) {
        self.depth_group = None;
        if let Some(hiz) = &mut self.hiz {
            hiz.forget_depth();
        }
    }

    /// A world left (`Renderer::release_world_memory`): as `forget_depth`, and the buffer
    /// group the world filled gives its room back (#19332): the bind group that held its
    /// origins, the phase 2 and test buffers and their lists. The next world's frame makes
    /// and grows them again; where there is no room for the smaller buffers, the grown ones
    /// stay, as `reset_world_buffers` leaves the buffers it cannot replace.
    pub fn release(&mut self, device: &wgpu::Device) {
        self.forget_depth();
        self.group = None;
        if self.phase2_capacity > 1
            && let Some(phase2) =
                super::frame_targets::buffer(device, "Section draws, phase 2", WORDS, PHASE2_USAGE)
        {
            self.phase2 = phase2;
            self.phase2_capacity = 1;
        }
        if self.tests_capacity > 1
            && let (Some(tests), Some(results)) = (
                super::frame_targets::buffer(device, "Section tests", TEST_BYTES, TESTS_USAGE),
                super::frame_targets::buffer(device, "Section test results", 4, RESULTS_USAGE),
            )
        {
            self.tests = tests;
            self.results = results;
            self.tests_capacity = 1;
        }
        self.test_data.clear();
        self.test_data.shrink_to_fit();
        self.test_slots.clear();
        self.test_slots.shrink_to_fit();
        self.test_indices.clear();
        self.test_indices.shrink_to_fit();
        // The world's seen slots and hidden share go, so the next world starts as a fresh
        // `Cull` does. A readback still in flight from the world that left is not dropped:
        // the next `begin` may still apply it, putting its old slots into `seen` and its old
        // share into `hidden`; the frame's output is the same either way, only its culling
        // choice may carry over.
        self.seen.clear();
        self.seen.shrink_to_fit();
        self.seen_tiles.clear();
        self.seen_tiles.shrink_to_fit();
        self.hidden = ([0; 2], 1.0);
        self.gated = 1.0;
    }

    /// Before the world pass (`Compute` and `InShader`): the binding of the depth
    /// the world is drawn with this frame (and cached Hi-Z pyramid for `Compute`).
    pub fn bind_depth(&mut self, device: &wgpu::Device, depth: &wgpu::TextureView) {
        if let Some(hiz) = &mut self.hiz {
            hiz.bind_depth(device, depth);
            return;
        }
        let Some(layout) = &self.depth_layout else {
            return;
        };
        if self.depth_group.as_ref().is_none_or(|g| g.view != *depth) {
            self.depth_group = Some(DepthGroup {
                view: depth.clone(),
                group: device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Section culling depth"),
                    layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(depth),
                    }],
                }),
            });
        }
    }

    /// Between the phases (`Compute` and `InShader`): test the boxes against
    /// phase 1's depth, bound by `bind_depth`.
    pub fn test_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        if self.test_data.is_empty() {
            return;
        }
        if let (Some(Group { group, .. }), Some(compute_pipeline), Some(hiz)) =
            (&self.group, &self.compute_pipeline, &self.hiz)
        {
            let wg = (self.test_data.len() as u32).div_ceil(WORKGROUP_1D);
            let (x, y) = (wg.min(COMPUTE_ROW), wg.div_ceil(COMPUTE_ROW));
            let mut build = |pass: &mut wgpu::ComputePass<'_>| {
                hiz.downsample(pass);
            };
            let mut boxes = |pass: &mut wgpu::ComputePass<'_>| {
                pass.set_pipeline(compute_pipeline);
                pass.set_bind_group(0, group, &[]);
                pass.set_bind_group(1, hiz.read_group(), &[]);
                pass.dispatch_workgroups(x, y, 1);
            };
            super::pack_timing::compute_parts(
                encoder,
                timing,
                "Occlusion test",
                &mut [("hiz pyramid", &mut build), ("occlusion boxes", &mut boxes)],
            );
            return;
        }
        let (Some(pipeline), Some(Group { group, .. }), Some(DepthGroup { view, group: depth })) =
            (&self.pipeline, &self.group, &self.depth_group)
        else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Section culling"),
            timestamp_writes: timing.and_then(|t| t.writes("Occlusion test")),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: None,
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.set_bind_group(1, depth, &[]);
        pass.draw(0..36, 0..self.test_data.len() as u32);
    }

    /// After the world passes: copy the results for reading back, when a
    /// readback buffer is free.
    pub fn end(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        let tests = self.test_slots.len() as u64;
        let r = &mut self.readbacks[self.next];
        if tests == 0 || r.state.load(Ordering::Acquire) != FREE {
            return;
        }
        if tests > r.capacity {
            let capacity = tests.next_power_of_two();
            // Without room (#13624) the old buffer is kept and the frame reads nothing back.
            let label = "Section test readback";
            let Some(grown) =
                super::frame_targets::buffer(device, label, capacity * 4, READBACK_USAGE)
            else {
                return;
            };
            r.capacity = capacity;
            r.buffer = grown;
        }
        encoder.copy_buffer_to_buffer(&self.results, 0, &r.buffer, 0, tests * 4);
        r.stamp = self.stamp;
        r.slots.clear();
        r.slots.extend_from_slice(&self.test_slots);
        r.indices.clear();
        r.indices.extend_from_slice(&self.test_indices);
        r.total = self.total;
        self.current = Some(self.next);
    }

    /// The frame's results to read back, started by calling it right after the frame's
    /// submission (on the submit thread, when the frame goes there).
    pub fn submitted(&mut self) -> Option<impl FnOnce() + Send + 'static> {
        let i = self.current.take()?;
        let r = &self.readbacks[i];
        let state = r.state.clone();
        state.store(PENDING, Ordering::Release);
        let (buffer, bytes) = (r.buffer.clone(), r.slots.len() as u64 * 4);
        self.next = (i + 1) % READBACKS;
        Some(move || {
            buffer
                .slice(..bytes)
                .map_async(wgpu::MapMode::Read, move |result| {
                    state.store(
                        if result.is_ok() { MAPPED } else { FREE },
                        Ordering::Release,
                    );
                });
        })
    }

    fn make_group(
        &self,
        device: &wgpu::Device,
        origins: &wgpu::Buffer,
        globals: &wgpu::Buffer,
    ) -> Group {
        fn whole(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Section culling"),
            layout: &self.layout,
            entries: &[
                whole(0, &self.tests),
                whole(1, &self.results),
                whole(2, &self.phase2),
                whole(3, origins),
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: globals,
                        offset: 0,
                        size: NonZeroU64::new(64),
                    }),
                },
                whole(5, &self.params),
            ],
        });
        Group {
            origins: origins.clone(),
            globals: globals.clone(),
            group,
        }
    }
}

/// The test's shader for `depth_test`.
fn source(depth_test: DepthTest) -> String {
    let common = include_str!("cull.wgsl");
    match depth_test {
        DepthTest::Early => format!("{common}{EARLY_TEST}"),
        DepthTest::InShader => common.to_owned(),
        DepthTest::Compute => format!("{common}{COMPUTE_TEST}"),
    }
}

/// Whether the renderer should initialize its occlusion culling pass (`cull`).
///
/// Software adapters spend more time running the culling pass than drawing
/// the sections it removes. Keep the pass available for explicit A/B checks,
/// while leaving hardware adapters on the existing default.
pub(super) fn occlusion_culling_requested(info: &wgpu::AdapterInfo, env: Option<&str>) -> bool {
    env != Some("0") && (env.is_some() || !super::spares_software(info))
}

#[cfg(test)]
mod tests;
