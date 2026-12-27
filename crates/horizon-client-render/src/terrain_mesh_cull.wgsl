// GPU-side meshlet frustum/facing culling, 4-band front-to-back slice compaction,
// 2D indirect mesh dispatch finalization, and Phase-2 conservative reversed-Z Hi-Z test.
struct MeshCullParams {
    planes: array<vec4<f32>, 6>,
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    // x: resident_count, y: max_slices_cap,
    // z: flags (bit 0 = skip_facing, bit 1 = occlusion_enabled, bits 8..13 = page, bits 16..17 = retest_phase 0..3),
    // w: max_mesh_wg_dim
    counts: vec4<u32>,
    // x: max_mesh_wg_total, y: max_compute_wg_dim, z: `Globals.view_origin.w`'s bits, w: reserved
    limits: vec4<u32>,
}

// @group(0) bindings for meshlet culling and Hi-Z testing.
@group(0) @binding(0) var<storage, read> resident_meshlets: array<vec4<u32>>;
@group(0) @binding(1) var<storage, read_write> active_slices: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read_write> temp_slices: array<vec4<u32>>;
// Indirect & counter layout (32 u32s = 128 bytes):
// [0..3]:   opaque 2D indirect mesh dispatch (wg_x, wg_y, 1)
// [3]:      opaque total_slices
// [4..7]:   cutout 2D indirect mesh dispatch (wg_x, wg_y, 1)
// [7]:      cutout total_slices
// [8]:      opaque wg_stride (= wg_x)
// [9]:      cutout wg_stride (= wg_x)
// [10]:     cutout slice_base (= opaque total_slices)
// [11]:     total_temp_slices
// [12..15]: scatter compute indirect dispatch (wg_x, wg_y, 1)
// [15]:     occl_count
// [16..19]: hiz_test compute indirect dispatch (wg_x, wg_y, 1)
// [19]:     reserved
// [20..25]: band_counts[0..5] (bands 0..3 opaque front-to-back, band 4 cutout)
//           (in indirect_args: [20..23] = cutout scan-blocks compute dispatch)
// [25..30]: band_bases[0..5]
//           (in indirect_args: [24..27] = cutout scan-block-sums compute dispatch)
// [30..32]: reserved
@group(0) @binding(3) var<storage, read_write> indirect_state: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> occl_candidates: array<u32>;
@group(0) @binding(5) var<storage, read_write> seen_bits: array<atomic<u32>>;
@group(0) @binding(6) var<uniform> mesh_cull: MeshCullParams;
// Per-resident cutout slice counts during Phase 1/2 cull, then deterministic block-local
// exclusive prefix offsets after cs_scan_cutout_blocks (ordered strictly by resident_idx).
@group(0) @binding(7) var<storage, read_write> cutout_offsets: array<u32>;
// Per-256-resident block totals written by cs_scan_cutout_blocks, then scanned in-place by
// cs_scan_cutout_block_sums into global exclusive block offsets folded in cs_scatter_slices.
@group(0) @binding(8) var<storage, read_write> cutout_block_sums: array<u32>;

@group(1) @binding(0) var<storage, read> block_slots: array<u32>;
@group(1) @binding(1) var<storage, read> slot_origins: array<vec4<f32>>;

// Separate indirect-dispatch argument buffer written only by `cs_finalize_meshlets`
// so `cs_scatter_slices`, `cs_hiz_test_meshlets`, and render passes can use it as `INDIRECT`
// without conflicting with `indirect_state`'s `STORAGE_READ_WRITE` usage.
@group(1) @binding(2) var<storage, read_write> indirect_args: array<u32>;

@group(2) @binding(0) var hiz_depth: texture_2d<f32>;

const MESHLET_MARGIN: f32 = 1.0 / 16.0;
const PACKED_BASE: u32 = 0x10000000u;
// Narrow records, two a slot (terrain.wgsl's NARROW_BASE).
const NARROW_BASE: u32 = 0x40000000u;
const ARENA_GRAIN_SHIFT: u32 = 6u;
const SLICE_QUADS: u32 = $SLICE_QUADS;
const RETEST_BIT: u32 = 0x80000000u;
// Near distance threshold (24 blocks = 1.5 chunks): always drawn in Phase 1 to avoid near-plane Hi-Z edge cases.
const NEAR_DIST_SQ: f32 = 576.0;
// Front-to-back band thresholds (4, 8, 16 chunks = 64, 128, 256 blocks).
const BAND0_DIST_SQ: f32 = 4096.0;
const BAND1_DIST_SQ: f32 = 16384.0;
const BAND2_DIST_SQ: f32 = 65536.0;

var<workgroup> wg_slice_counts: array<u32, 64>;
var<workgroup> wg_group_sums: array<u32, 8>;
var<workgroup> wg_temp_base: u32;
var<workgroup> wg_band_counts: array<atomic<u32>, 5>;
var<workgroup> wg_band_bases: array<u32, 5>;
var<workgroup> wg_occl_count: atomic<u32>;
var<workgroup> wg_occl_base: u32;
var<workgroup> wg_cutout_scan: array<u32, 256>;

fn meshlet_facing(
    bucket: u32,
    min_local: vec3<f32>,
    max_local: vec3<f32>,
    rel_eye: vec3<f32>,
    rel_low: f32,
) -> bool {
    switch bucket {
        case 0u: { return rel_eye.x > min_local.x - MESHLET_MARGIN; }
        case 1u: { return rel_eye.z > min_local.z - MESHLET_MARGIN; }
        case 3u: { return rel_eye.y > min_local.y - MESHLET_MARGIN; }
        case 4u: { return rel_eye.z < max_local.z + MESHLET_MARGIN; }
        case 5u: { return rel_eye.x < max_local.x + MESHLET_MARGIN; }
        case 6u: { return rel_low < max_local.y + MESHLET_MARGIN; }
        default: { return true; }
    }
}

// How far the faces in a camera-relative box reach out of it: merged quads are drawn past their
// edges by their distance (terrain.wgsl's `merged_position`), at most that of its farthest corner.
fn merged_reach(min_world: vec3<f32>, max_world: vec3<f32>) -> vec3<f32> {
    return vec3(length(max(abs(min_world), abs(max_world))) * bitcast<f32>(mesh_cull.limits.z));
}

fn meshlet_in_frustum(min_world: vec3<f32>, max_world: vec3<f32>) -> bool {
    for (var i = 0u; i < 6u; i++) {
        let p = mesh_cull.planes[i];
        let v = select(min_world, max_world, p.xyz >= vec3(0.0));
        if dot(p.xyz, v) + p.w < 0.0 {
            return false;
        }
    }
    return true;
}

fn slice_count_for(quad_count: u32) -> u32 {
    return (quad_count + SLICE_QUADS - 1u) / SLICE_QUADS;
}

fn band_for(is_cutout: bool, dist_sq: f32) -> u32 {
    if is_cutout {
        return 4u;
    }
    if dist_sq < BAND0_DIST_SQ {
        return 0u;
    }
    if dist_sq < BAND1_DIST_SQ {
        return 1u;
    }
    if dist_sq < BAND2_DIST_SQ {
        return 2u;
    }
    return 3u;
}

fn write_2d_mesh_dispatch(base_slot: u32, stride_slot: u32, total_slices: u32) {
    let max_dim = max(mesh_cull.counts.w, 1u);
    let max_total = max(mesh_cull.limits.x, 1u);
    if total_slices == 0u {
        indirect_args[base_slot] = 0u;
        indirect_args[base_slot + 1u] = 1u;
        indirect_args[base_slot + 2u] = 1u;
        atomicStore(&indirect_state[base_slot + 3u], 0u);
        atomicStore(&indirect_state[stride_slot], 1u);
        return;
    }
    let wg_x = min(total_slices, min(max_dim, max_total));
    let raw_y = ((total_slices - 1u) / wg_x) + 1u;
    let max_y = min(max_dim, max_total / wg_x);
    let wg_y = min(raw_y, max_y);
    let clamped_total = min(total_slices, wg_x * wg_y);
    indirect_args[base_slot] = wg_x;
    indirect_args[base_slot + 1u] = wg_y;
    indirect_args[base_slot + 2u] = 1u;
    atomicStore(&indirect_state[base_slot + 3u], clamped_total);
    atomicStore(&indirect_state[stride_slot], wg_x);
}

fn write_2d_compute_dispatch_wgs(base_slot: u32, wg: u32) {
    if wg == 0u {
        indirect_args[base_slot] = 0u;
        indirect_args[base_slot + 1u] = 1u;
        indirect_args[base_slot + 2u] = 1u;
        return;
    }
    let max_dim = max(mesh_cull.limits.y, 1u);
    let wg_x = min(wg, max_dim);
    let wg_y = (wg + wg_x - 1u) / wg_x;
    indirect_args[base_slot] = wg_x;
    indirect_args[base_slot + 1u] = wg_y;
    indirect_args[base_slot + 2u] = 1u;
}

fn write_2d_compute_dispatch(base_slot: u32, count: u32) {
    write_2d_compute_dispatch_wgs(base_slot, (count + 63u) >> 6u);
}

// Phase 1: frustum + facing + origin.w culling, temporal seen-history split,
// 4-band front-to-back opaque + cutout slice emission into temp_slices, and
// Phase 2 occlusion candidate queuing (including periodic 1/8th survivor re-test).
@compute @workgroup_size(64)
fn cs_cull_meshlets_phase1(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    if lid < 5u {
        atomicStore(&wg_band_counts[lid], 0u);
    }
    if lid == 0u {
        atomicStore(&wg_occl_count, 0u);
    }
    workgroupBarrier();

    let compute_stride = max(mesh_cull.limits.y, 1u);
    let idx = (wg.y * compute_stride + wg.x) * 64u + lid;
    var vertex_base = 0u;
    var quad_count = 0u;
    var origin_idx = 0u;
    var flags = 0u;
    var my_slices = 0u;
    var my_band = 0u;
    var my_band_local = 0u;
    var queue_occl = false;
    var occl_entry = 0u;
    var my_occl_local = 0u;

    if idx < mesh_cull.counts.x {
        let desc = resident_meshlets[idx];
        vertex_base = desc.x;
        quad_count = desc.y & 0xffu;
        if quad_count != 0u {
            let bucket = (desc.y >> 8u) & 0xffu;
            flags = (desc.y >> 16u) & 0xffu;
            let arena_slot = select(
                vertex_base,
                select(
                    (vertex_base - PACKED_BASE) >> 2u,
                    (vertex_base - NARROW_BASE) >> 3u,
                    vertex_base >= NARROW_BASE,
                ),
                vertex_base >= PACKED_BASE,
            );
            let block_idx = arena_slot >> ARENA_GRAIN_SHIFT;
            if block_idx < arrayLength(&block_slots) {
                origin_idx = block_slots[block_idx];
                if origin_idx < arrayLength(&slot_origins) {
                    let origin = slot_origins[origin_idx];
                    if origin.w != 0.0 {
                        let min_local = vec3<f32>(
                            f32(desc.z & 0xffu),
                            f32((desc.z >> 8u) & 0xffu),
                            f32((desc.z >> 16u) & 0xffu),
                        );
                        let max_local = vec3<f32>(
                            f32((desc.z >> 24u) & 0xffu),
                            f32(desc.w & 0xffu),
                            f32((desc.w >> 8u) & 0xffu),
                        );
                        let unbounded = (flags & 4u) != 0u;
                        let skip_facing = (mesh_cull.counts.z & 1u) != 0u;
                        var visible = true;
                        if !unbounded {
                            if !skip_facing
                                && !meshlet_facing(
                                    bucket,
                                    min_local,
                                    max_local,
                                    mesh_cull.eye.xyz - origin.xyz,
                                    mesh_cull.eye.w - origin.y,
                                )
                            {
                                visible = false;
                            }
                            let reach = merged_reach(origin.xyz + min_local, origin.xyz + max_local);
                            if visible
                                && !meshlet_in_frustum(
                                    origin.xyz + min_local - reach,
                                    origin.xyz + max_local + reach,
                                )
                            {
                                visible = false;
                            }
                        }
                        if visible {
                            let center = origin.xyz + 0.5 * (min_local + max_local);
                            let d = center - mesh_cull.eye.xyz;
                            let dist_sq = dot(d, d);
                            let occl_on = (mesh_cull.counts.z & 2u) != 0u;
                            let near_or_unbounded = unbounded || dist_sq < NEAR_DIST_SQ;
                            var draw_phase1 = true;
                            if occl_on && !near_or_unbounded {
                                let prev_seen = (atomicLoad(&seen_bits[idx >> 5u]) >> (idx & 31u)) & 1u;
                                if prev_seen == 0u {
                                    draw_phase1 = false;
                                    queue_occl = true;
                                    occl_entry = idx;
                                } else {
                                    let retest_phase = (mesh_cull.counts.z >> 16u) & 3u;
                                    if (idx & 3u) == retest_phase {
                                        queue_occl = true;
                                        occl_entry = idx | RETEST_BIT;
                                    }
                                }
                            }
                            if draw_phase1 {
                                let is_cutout = (flags & 1u) != 0u || floor(max(-origin.w, 0.0)) > 0.0;
                                my_band = band_for(is_cutout, dist_sq);
                                my_slices = slice_count_for(quad_count);
                                my_band_local = atomicAdd(&wg_band_counts[my_band], my_slices);
                                if my_band == 4u && my_slices > 0u {
                                    cutout_offsets[idx] = my_slices;
                                }
                            }
                            if queue_occl {
                                my_occl_local = atomicAdd(&wg_occl_count, 1u);
                            }
                        }
                    }
                }
            }
        }
    }

    // Parallel 2-level workgroup prefix scan for temp_slices offsets (zero serial 64-step loops).
    wg_slice_counts[lid] = my_slices;
    workgroupBarrier();

    if lid < 8u {
        let base = lid * 8u;
        var sum = 0u;
        for (var i = 0u; i < 8u; i++) {
            let v = wg_slice_counts[base + i];
            wg_slice_counts[base + i] = sum;
            sum += v;
        }
        wg_group_sums[lid] = sum;
    }
    workgroupBarrier();

    if lid == 0u {
        var total = 0u;
        for (var g = 0u; g < 8u; g++) {
            let v = wg_group_sums[g];
            wg_group_sums[g] = total;
            total += v;
        }
        if total > 0u {
            wg_temp_base = atomicAdd(&indirect_state[11], total);
        } else {
            wg_temp_base = 0u;
        }
        let occl_tot = atomicLoad(&wg_occl_count);
        if occl_tot > 0u {
            wg_occl_base = atomicAdd(&indirect_state[15], occl_tot);
        } else {
            wg_occl_base = 0u;
        }
    }
    if lid < 5u {
        let c = atomicLoad(&wg_band_counts[lid]);
        if c > 0u {
            wg_band_bases[lid] = atomicAdd(&indirect_state[20u + lid], c);
        } else {
            wg_band_bases[lid] = 0u;
        }
    }
    workgroupBarrier();

    if my_slices > 0u {
        let page_bits = mesh_cull.counts.z & 0x3f00u;
        let temp_base = wg_temp_base + wg_slice_counts[lid] + wg_group_sums[lid >> 3u];
        let band_base = wg_band_bases[my_band] + my_band_local;
        let cap = mesh_cull.counts.y;
        for (var s = 0u; s < my_slices; s++) {
            let dst = temp_base + s;
            if dst < cap {
                let s_quads = min(quad_count - s * SLICE_QUADS, SLICE_QUADS);
                let s_vbase = vertex_base + s * SLICE_QUADS * 4u;
                // Band 4 (cutout) packs (resident_idx, sub_slice) so cs_scatter_slices resolves
                // a deterministic exclusive-prefix slot independent of workgroup scheduling;
                // opaque bands 0..3 keep the direct atomic band offset.
                let packed_off = select(band_base + s, idx, my_band == 4u);
                let sub_slice_bits = select(0u, s << 19u, my_band == 4u);
                temp_slices[dst] = vec4<u32>(
                    s_vbase,
                    s_quads | (packed_off << 8u),
                    origin_idx,
                    (flags & 0xffu) | page_bits | (my_band << 16u) | sub_slice_bits,
                );
            }
        }
    }
    if queue_occl {
        let dst = wg_occl_base + my_occl_local;
        if dst < arrayLength(&occl_candidates) {
            occl_candidates[dst] = occl_entry;
        }
    }
}

// Finalizes band prefix sums, 2D indirect mesh dispatches for opaque and cutout,
// scatter compute dispatch, and Phase 2 Hi-Z test compute dispatch.
@compute @workgroup_size(1)
fn cs_finalize_meshlets() {
    let b0 = atomicLoad(&indirect_state[20]);
    let b1 = atomicLoad(&indirect_state[21]);
    let b2 = atomicLoad(&indirect_state[22]);
    let b3 = atomicLoad(&indirect_state[23]);
    let b4 = atomicLoad(&indirect_state[24]);

    let cap = mesh_cull.counts.y;
    let opaque_total = min(b0 + b1 + b2 + b3, cap);
    let cutout_total = min(b4, cap - opaque_total);
    let total_temp = min(atomicLoad(&indirect_state[11]), cap);

    atomicStore(&indirect_state[25], 0u);
    atomicStore(&indirect_state[26], b0);
    atomicStore(&indirect_state[27], b0 + b1);
    atomicStore(&indirect_state[28], b0 + b1 + b2);
    atomicStore(&indirect_state[29], opaque_total);
    atomicStore(&indirect_state[10], opaque_total);

    write_2d_mesh_dispatch(0u, 8u, opaque_total);
    write_2d_mesh_dispatch(4u, 9u, cutout_total);
    write_2d_compute_dispatch(12u, total_temp);

    let occl_count = min(atomicLoad(&indirect_state[15]), arrayLength(&occl_candidates));
    write_2d_compute_dispatch(16u, occl_count);

    // Deterministic band-4 (cutout) 2-level exclusive prefix scan indirect dispatches.
    // Both dispatch 0 workgroups when cutout_total == 0.
    let cutout_blocks = select(0u, (mesh_cull.counts.x + 255u) >> 8u, cutout_total > 0u);
    write_2d_compute_dispatch_wgs(20u, cutout_blocks);
    indirect_args[24u] = select(0u, 1u, cutout_total > 0u);
    indirect_args[25u] = 1u;
    indirect_args[26u] = 1u;
}

// Pass 1 of deterministic band-4 exclusive prefix scan: scans each 256-resident block of
// cutout_offsets in workgroup shared memory, writing local exclusive offsets back to
// cutout_offsets and each block's total slice count to cutout_block_sums[block_idx].
@compute @workgroup_size(256)
fn cs_scan_cutout_blocks(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let compute_stride = max(mesh_cull.limits.y, 1u);
    let block_idx = wg.y * compute_stride + wg.x;
    let resident_count = mesh_cull.counts.x;
    let num_blocks = (resident_count + 255u) >> 8u;
    let idx = block_idx * 256u + lid;
    var val = 0u;
    if idx < resident_count {
        val = cutout_offsets[idx];
    }
    wg_cutout_scan[lid] = val;

    var offset = 1u;
    for (var d = 128u; d > 0u; d >>= 1u) {
        workgroupBarrier();
        if lid < d {
            let ai = offset * (2u * lid + 1u) - 1u;
            let bi = offset * (2u * lid + 2u) - 1u;
            wg_cutout_scan[bi] += wg_cutout_scan[ai];
        }
        offset <<= 1u;
    }
    workgroupBarrier();
    if lid == 0u {
        if block_idx < num_blocks {
            cutout_block_sums[block_idx] = wg_cutout_scan[255u];
        }
        wg_cutout_scan[255u] = 0u;
    }
    for (var d = 1u; d < 256u; d <<= 1u) {
        offset >>= 1u;
        workgroupBarrier();
        if lid < d {
            let ai = offset * (2u * lid + 1u) - 1u;
            let bi = offset * (2u * lid + 2u) - 1u;
            let t = wg_cutout_scan[ai];
            wg_cutout_scan[ai] = wg_cutout_scan[bi];
            wg_cutout_scan[bi] += t;
        }
    }
    workgroupBarrier();
    if idx < resident_count {
        cutout_offsets[idx] = wg_cutout_scan[lid];
    }
}

// Pass 2 of deterministic band-4 exclusive prefix scan: scans cutout_block_sums in-place
// across 256-block chunks with a running carry so arbitrarily large resident_count (>65,536)
// is supported in a single workgroup.
@compute @workgroup_size(256)
fn cs_scan_cutout_block_sums(@builtin(local_invocation_index) lid: u32) {
    let resident_count = mesh_cull.counts.x;
    let num_blocks = (resident_count + 255u) >> 8u;
    var carry = 0u;
    var base = 0u;
    loop {
        if base >= num_blocks {
            break;
        }
        let bi_global = base + lid;
        var bval = 0u;
        if bi_global < num_blocks {
            bval = cutout_block_sums[bi_global];
        }
        wg_cutout_scan[lid] = bval;

        var offset = 1u;
        for (var d = 128u; d > 0u; d >>= 1u) {
            workgroupBarrier();
            if lid < d {
                let ai = offset * (2u * lid + 1u) - 1u;
                let bi = offset * (2u * lid + 2u) - 1u;
                wg_cutout_scan[bi] += wg_cutout_scan[ai];
            }
            offset <<= 1u;
        }
        workgroupBarrier();
        let chunk_total = wg_cutout_scan[255u];
        workgroupBarrier();
        if lid == 0u {
            wg_cutout_scan[255u] = 0u;
        }
        for (var d = 1u; d < 256u; d <<= 1u) {
            offset >>= 1u;
            workgroupBarrier();
            if lid < d {
                let ai = offset * (2u * lid + 1u) - 1u;
                let bi = offset * (2u * lid + 2u) - 1u;
                let t = wg_cutout_scan[ai];
                wg_cutout_scan[ai] = wg_cutout_scan[bi];
                wg_cutout_scan[bi] += t;
            }
        }
        workgroupBarrier();
        if bi_global < num_blocks {
            cutout_block_sums[bi_global] = carry + wg_cutout_scan[lid];
        }
        carry += chunk_total;
        base += 256u;
        workgroupBarrier();
    }
}

// Scatters temp_slices into front-to-back band-ordered active_slices.
// Band 4 (cutout) folds cutout_block_sums[res_idx >> 8] + cutout_offsets[res_idx] + sub_s
// directly into the scatter destination, guaranteeing strict (resident_idx, sub_slice)
// dispatch order. Vulkan VK_EXT_mesh_shader and D3D12 mesh shaders guarantee rasterization
// order matches mesh workgroup dispatch order; coplanar ties between Phase 1 and Phase 2
// meshlets still follow occlusion phase, so static-camera steady state is deterministic.
@compute @workgroup_size(64)
fn cs_scatter_slices(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let compute_stride = max(mesh_cull.limits.y, 1u);
    let i = (wg.y * compute_stride + wg.x) * 64u + lid;
    let total = min(atomicLoad(&indirect_state[11]), mesh_cull.counts.y);
    if i >= total {
        return;
    }
    let s = temp_slices[i];
    let band = (s.w >> 16u) & 7u;
    var dst = 0u;
    if band == 4u {
        let res_idx = s.y >> 8u;
        let sub_s = s.w >> 19u;
        let local_off = cutout_offsets[res_idx];
        let block_off = cutout_block_sums[res_idx >> 8u];
        dst = atomicLoad(&indirect_state[29u]) + block_off + local_off + sub_s;
    } else {
        dst = atomicLoad(&indirect_state[25u + band]) + (s.y >> 8u);
    }
    if dst < mesh_cull.counts.y {
        active_slices[dst] = vec4<u32>(s.x, s.y & 0xffu, s.z, s.w & 0xffffu);
    }
}

// Resets per-phase slice counters before Phase 2 Hi-Z testing (preserving occl_count & hiz indirect).
@compute @workgroup_size(1)
fn cs_reset_phase2() {
    atomicStore(&indirect_state[11], 0u);
    for (var b = 0u; b < 5u; b++) {
        atomicStore(&indirect_state[20u + b], 0u);
    }
}

// Conservative 8-corner reversed-Z Hi-Z test matching gfx/gpu_occlusion.wgsl:74-138.
fn hiz_aabb_visible(bmin: vec3<f32>, bmax: vec3<f32>) -> bool {
    var lo = vec2<f32>(1e30);
    var hi = vec2<f32>(-1e30);
    var max_z = -1e30;
    for (var c = 0u; c < 8u; c++) {
        let corner = vec3<f32>(
            select(bmin.x, bmax.x, (c & 1u) != 0u),
            select(bmin.y, bmax.y, (c & 2u) != 0u),
            select(bmin.z, bmax.z, (c & 4u) != 0u),
        );
        let p = mesh_cull.view_proj * vec4<f32>(corner, 1.0);
        if !(p.w > 1e-6 && p.z < p.w) {
            return true;
        }
        let inv_w = 1.0 / p.w;
        let ndc = p.xy * inv_w;
        let z = p.z * inv_w;
        lo = min(lo, ndc);
        hi = max(hi, ndc);
        max_z = max(max_z, z);
    }

    if hi.x < -1.0 || lo.x > 1.0 || hi.y < -1.0 || lo.y > 1.0 || max_z < 0.0 {
        return false;
    }

    let ndc_lo = max(lo, vec2<f32>(-1.0));
    let ndc_hi = min(hi, vec2<f32>(1.0));
    let uv_min = vec2<f32>(ndc_lo.x * 0.5 + 0.5, 0.5 - ndc_hi.y * 0.5);
    let uv_max = vec2<f32>(ndc_hi.x * 0.5 + 0.5, 0.5 - ndc_lo.y * 0.5);

    let max_mip = i32(textureNumLevels(hiz_depth)) - 1;
    let hiz_base = textureDimensions(hiz_depth, 0);
    let hiz_size = vec2<f32>(hiz_base);
    let rect = max((uv_max - uv_min) * hiz_size, vec2<f32>(0.0));
    let max_extent = max(rect.x, rect.y);
    var mip = clamp(i32(ceil(log2(max(max_extent, 1.0)))), 0, max_mip);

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

    let d00 = textureLoad(hiz_depth, vec2<i32>(lo_px.x, lo_px.y), mip).r;
    let d10 = textureLoad(hiz_depth, vec2<i32>(hi_px.x, lo_px.y), mip).r;
    let d01 = textureLoad(hiz_depth, vec2<i32>(lo_px.x, hi_px.y), mip).r;
    let d11 = textureLoad(hiz_depth, vec2<i32>(hi_px.x, hi_px.y), mip).r;
    let occluder_min_z = min(min(d00, d10), min(d01, d11));

    return !(max_z < occluder_min_z);
}

// Phase 2: tests queued occlusion candidates against the Phase-1 reversed-Z Hi-Z pyramid,
// updates seen_bits history, and emits newly visible non-retest slices into temp_slices.
@compute @workgroup_size(64)
fn cs_hiz_test_meshlets(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    if lid < 5u {
        atomicStore(&wg_band_counts[lid], 0u);
    }
    workgroupBarrier();

    let compute_stride = max(mesh_cull.limits.y, 1u);
    let t = (wg.y * compute_stride + wg.x) * 64u + lid;
    let occl_count = min(atomicLoad(&indirect_state[15]), arrayLength(&occl_candidates));

    var res_idx = 0u;
    var vertex_base = 0u;
    var quad_count = 0u;
    var origin_idx = 0u;
    var flags = 0u;
    var my_slices = 0u;
    var my_band = 0u;
    var my_band_local = 0u;

    if t < occl_count {
        let raw = occl_candidates[t];
        let retest_only = (raw & RETEST_BIT) != 0u;
        let idx = raw & ~RETEST_BIT;
        res_idx = idx;
        if idx < mesh_cull.counts.x {
            let desc = resident_meshlets[idx];
            vertex_base = desc.x;
            quad_count = desc.y & 0xffu;
            flags = (desc.y >> 16u) & 0xffu;
            let arena_slot = select(
                vertex_base,
                select(
                    (vertex_base - PACKED_BASE) >> 2u,
                    (vertex_base - NARROW_BASE) >> 3u,
                    vertex_base >= NARROW_BASE,
                ),
                vertex_base >= PACKED_BASE,
            );
            let block_idx = arena_slot >> ARENA_GRAIN_SHIFT;
            if quad_count != 0u && block_idx < arrayLength(&block_slots) {
                origin_idx = block_slots[block_idx];
                if origin_idx < arrayLength(&slot_origins) {
                    let origin = slot_origins[origin_idx];
                    if origin.w != 0.0 {
                        let min_local = vec3<f32>(
                            f32(desc.z & 0xffu),
                            f32((desc.z >> 8u) & 0xffu),
                            f32((desc.z >> 16u) & 0xffu),
                        );
                        let max_local = vec3<f32>(
                            f32((desc.z >> 24u) & 0xffu),
                            f32(desc.w & 0xffu),
                            f32((desc.w >> 8u) & 0xffu),
                        );
                        let reach = merged_reach(origin.xyz + min_local, origin.xyz + max_local);
                        let visible = hiz_aabb_visible(
                            origin.xyz + min_local - reach,
                            origin.xyz + max_local + reach,
                        );
                        let word = idx >> 5u;
                        let bit = 1u << (idx & 31u);
                        if visible {
                            atomicOr(&seen_bits[word], bit);
                            if !retest_only {
                                let is_cutout = (flags & 1u) != 0u || floor(max(-origin.w, 0.0)) > 0.0;
                                my_band = select(0u, 4u, is_cutout);
                                my_slices = slice_count_for(quad_count);
                                my_band_local = atomicAdd(&wg_band_counts[my_band], my_slices);
                                if my_band == 4u && my_slices > 0u {
                                    cutout_offsets[idx] = my_slices;
                                }
                            }
                        } else {
                            atomicAnd(&seen_bits[word], ~bit);
                        }
                    }
                }
            }
        }
    }

    wg_slice_counts[lid] = my_slices;
    workgroupBarrier();

    if lid < 8u {
        let base = lid * 8u;
        var sum = 0u;
        for (var i = 0u; i < 8u; i++) {
            let v = wg_slice_counts[base + i];
            wg_slice_counts[base + i] = sum;
            sum += v;
        }
        wg_group_sums[lid] = sum;
    }
    workgroupBarrier();

    if lid == 0u {
        var total = 0u;
        for (var g = 0u; g < 8u; g++) {
            let v = wg_group_sums[g];
            wg_group_sums[g] = total;
            total += v;
        }
        if total > 0u {
            wg_temp_base = atomicAdd(&indirect_state[11], total);
        } else {
            wg_temp_base = 0u;
        }
    }
    if lid < 5u {
        let c = atomicLoad(&wg_band_counts[lid]);
        if c > 0u {
            wg_band_bases[lid] = atomicAdd(&indirect_state[20u + lid], c);
        } else {
            wg_band_bases[lid] = 0u;
        }
    }
    workgroupBarrier();

    if my_slices > 0u {
        let page_bits = mesh_cull.counts.z & 0x3f00u;
        let temp_base = wg_temp_base + wg_slice_counts[lid] + wg_group_sums[lid >> 3u];
        let band_base = wg_band_bases[my_band] + my_band_local;
        let cap = mesh_cull.counts.y;
        for (var s = 0u; s < my_slices; s++) {
            let dst = temp_base + s;
            if dst < cap {
                let s_quads = min(quad_count - s * SLICE_QUADS, SLICE_QUADS);
                let s_vbase = vertex_base + s * SLICE_QUADS * 4u;
                // Band 4 (cutout) packs (resident_idx, sub_slice) so cs_scatter_slices resolves
                // a deterministic exclusive-prefix slot independent of occl_candidates order;
                // opaque bands 0..3 keep the direct atomic band offset.
                let packed_off = select(band_base + s, res_idx, my_band == 4u);
                let sub_slice_bits = select(0u, s << 19u, my_band == 4u);
                temp_slices[dst] = vec4<u32>(
                    s_vbase,
                    s_quads | (packed_off << 8u),
                    origin_idx,
                    (flags & 0xffu) | page_bits | (my_band << 16u) | sub_slice_bits,
                );
            }
        }
    }
}
