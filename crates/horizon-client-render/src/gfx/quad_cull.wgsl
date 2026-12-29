
// Per-quad culling of the solid section draws (gfx/quad_cull.rs), after terrain.wgsl in one
// module, so each corner is read exactly as the vertex stage reads it (`section_corner`).
// One workgroup per chunk of a draw: up to CHUNK quads in the draw's order. It writes the
// indices of the quads that can reach the screen, in that order, and the chunk's draw.

struct Chunk {
    // The draw's base vertex for this chunk's first quad, its quads, its instance (the
    // section's origin), and 1 more than its draw's place in phase 2's list, or 0 for a
    // draw of phase 1. UNTESTED in `count`'s top bit: its quads are not decoded.
    base: u32,
    count: u32,
    instance: u32,
    phase2: u32,
}
struct Frame {
    size: vec2<f32>,
    // The words of `out` that hold quads' indices, from PATTERN_WORDS on.
    capacity: u32,
    // Phase 1's chunks: the chunks before this.
    phase1: u32,
}
struct Run {
    first: u32,
    // The flat vertex shader gets the origin from the page's block table.
    by_vertex: u32,
}

const UNTESTED: u32 = 0x80000000u;
// gfx/quad_cull.rs's `PATTERN_WORDS`: the unculled quads' indices, at the start of `out`.
const PATTERN_WORDS: u32 = 768u;

@group(2) @binding(0) var hiz_depth: texture_2d<f32>;
@group(3) @binding(0) var<storage, read> chunks: array<Chunk>;
// DrawIndexedIndirectArgs, five words each: phase 1's, one a phase 1 chunk, then phase 2's,
// one a chunk.
@group(3) @binding(1) var<storage, read_write> draws: array<u32>;
// u16 indices, two a word: a quad is three words.
@group(3) @binding(3) var<storage, read_write> index_out: array<u32>;
@group(3) @binding(4) var<storage, read_write> cursor: atomic<u32>;
// The section test's phase 2 draws (gfx/cull.rs): instance count 1 where it saw the box.
@group(3) @binding(5) var<storage, read> section_draws: array<u32>;
@group(3) @binding(6) var<storage, read> section_origins: array<vec4<f32>>;
@group(3) @binding(7) var<uniform> frame: Frame;
@group(3) @binding(8) var<uniform> run: Run;
// Per 12 bytes of the arena page: whether the last test saw the quad that starts there.
@group(3) @binding(9) var<storage, read_write> seen_bits: array<atomic<u32>>;

var<workgroup> chunk_at: u32;
var<workgroup> chunk: Chunk;
// Each of four rows has 64 consecutive quads, one per lane. Use a byte per
// row so one add advances all four counts. None can exceed 64.
var<workgroup> keep: array<u32, 64>;
var<workgroup> before_lane: array<u32, 64>;
var<workgroup> group_prefix: array<u32, 8>;
var<workgroup> write_at: u32;
var<workgroup> row_bases: u32;
var<workgroup> to_test: u32;

// The bit of the quad whose first corner is `vertex`: the 12-byte unit of the page where
// its record, or its vertices, start.
fn seen_key(vertex: u32) -> u32 {
    if vertex < PACKED_BASE {
        return vertex * 2u;
    }
    if vertex >= NARROW_BASE {
        return (vertex - NARROW_BASE) >> 2u;
    }
    return ((vertex - PACKED_BASE) >> 2u) * 2u;
}

fn was_seen(key: u32) -> bool {
    return (atomicLoad(&seen_bits[key >> 5u]) & (1u << (key & 31u))) != 0u;
}

fn mark_seen(key: u32, seen: bool) {
    let bit = 1u << (key & 31u);
    if seen {
        atomicOr(&seen_bits[key >> 5u], bit);
    } else {
        atomicAnd(&seen_bits[key >> 5u], ~bit);
    }
}

// The corners of the quad whose first corner is `vertex` around its section's `origin`, its
// record read once for the four (`section_corner`, positions alone; far tiles' quads are
// not tested).
fn quad_corners(vertex: u32, origin: vec3<f32>) -> array<vec3<f32>, 4> {
    var p: array<vec3<f32>, 4>;
    if vertex < PACKED_BASE {
        p[0] = bitcast<vec3<f32>>(arena_vertex(vertex + 0u).p);
        p[1] = bitcast<vec3<f32>>(arena_vertex(vertex + 1u).p);
        p[2] = bitcast<vec3<f32>>(arena_vertex(vertex + 2u).p);
        p[3] = bitcast<vec3<f32>>(arena_vertex(vertex + 3u).p);
        return p;
    }
    if vertex >= NARROW_BASE {
        // A 12-byte record of its own is a whole cube face, placed by its orientation
        // alone (`narrow_record`, without the palettes it names).
        let flags = arena_three(3u * ((vertex - NARROW_BASE) >> 2u)).z;
        if (flags & 0x80000000u) == 0u {
            let z = (flags & 0x3ffffu) << 12u;
            p[0] = bitcast<vec3<f32>>(packed_corner(vec3(0u), vec3(0u, 0u, z), 0u).p);
            p[1] = bitcast<vec3<f32>>(packed_corner(vec3(0u), vec3(0u, 0u, z), 1u).p);
            p[2] = bitcast<vec3<f32>>(packed_corner(vec3(0u), vec3(0u, 0u, z), 2u).p);
            p[3] = bitcast<vec3<f32>>(packed_corner(vec3(0u), vec3(0u, 0u, z), 3u).p);
            return p;
        }
    }
    let q = vertex_record(vertex);
    let full = (q.hi.z & 0x80000000u) != 0u;
    if full {
        p[0] = bitcast<vec3<f32>>(full_corner(q.slot, q.lo, q.hi, 0u).p);
        p[1] = bitcast<vec3<f32>>(full_corner(q.slot, q.lo, q.hi, 1u).p);
        p[2] = bitcast<vec3<f32>>(full_corner(q.slot, q.lo, q.hi, 2u).p);
        p[3] = bitcast<vec3<f32>>(full_corner(q.slot, q.lo, q.hi, 3u).p);
    } else {
        p[0] = corner_position(packed_corner(q.lo, q.hi, 0u), origin);
        p[1] = corner_position(packed_corner(q.lo, q.hi, 1u), origin);
        p[2] = corner_position(packed_corner(q.lo, q.hi, 2u), origin);
        p[3] = corner_position(packed_corner(q.lo, q.hi, 3u), origin);
    }
    return p;
}

// Whether the quad whose first corner is `vertex` can make a fragment: in the frustum,
// facing the camera, over a pixel centre and not behind the Hi-Z pyramid over all of its
// rectangle. In doubt it can.
fn reaches(vertex: u32, origin: vec3<f32>) -> bool {
    var corners = quad_corners(vertex, origin);
    var clip: array<vec4<f32>, 4>;
    var near = false;
    for (var k = 0u; k < 4u; k++) {
        let c = globals.view_proj * vec4(corners[k] + origin, 1.0);
        clip[k] = c;
        near = near || !(c.w > 1e-6 && c.z < c.w);
    }
    // Across the near plane: what is left of it is not where its corners project to.
    if near {
        return true;
    }
    var low = vec3(1e30);
    var high = vec3(-1e30);
    var ndc: array<vec2<f32>, 4>;
    for (var k = 0u; k < 4u; k++) {
        let p = clip[k].xyz / clip[k].w;
        ndc[k] = p.xy;
        low = min(low, p);
        high = max(high, p);
    }
    if high.x < -1.0 || low.x > 1.0 || high.y < -1.0 || low.y > 1.0 || high.z < 0.0 {
        return false;
    }
    // Both of its triangles (0 1 2, 2 3 0) turned away, past what snapping the corners to
    // the raster grid could turn back: twice their areas in pixels, times 4 over the size.
    let e = ndc[2] - ndc[0];
    let a = ndc[1] - ndc[0];
    let b = ndc[3] - ndc[0];
    let edge_on = -0.08 / (frame.size.x * frame.size.y);
    if a.x * e.y - a.y * e.x < edge_on && e.x * b.y - e.y * b.x < edge_on {
        return false;
    }
    // No pixel centre in its rectangle, with 1/128 of a pixel for the raster grid.
    let lo = vec2(low.x * 0.5 + 0.5, 0.5 - high.y * 0.5) * frame.size;
    let hi = vec2(high.x * 0.5 + 0.5, 0.5 - low.y * 0.5) * frame.size;
    if any(ceil(lo - 0.5078125) > floor(hi - 0.4921875)) {
        return false;
    }
    // gpu_occlusion.wgsl's `test_boxes`: the level where the rectangle covers 2x2 texels.
    let uv_min = clamp(lo / frame.size, vec2(0.0), vec2(1.0));
    let uv_max = clamp(hi / frame.size, vec2(0.0), vec2(1.0));
    let base = textureDimensions(hiz_depth, 0);
    let levels = i32(textureNumLevels(hiz_depth));
    let extent = (uv_max - uv_min) * vec2<f32>(base);
    var mip = clamp(i32(ceil(log2(max(max(extent.x, extent.y), 1.0)))) - 1, 0, levels - 1);
    var size = vec2<i32>(max(base >> vec2(u32(mip)), vec2(1u)));
    var first = clamp(vec2<i32>(uv_min * vec2<f32>(size)), vec2(0), size - 1);
    var last = clamp(vec2<i32>(uv_max * vec2<f32>(size)), vec2(0), size - 1);
    while (any(last - first > vec2(1)) && mip < levels - 1) {
        mip++;
        size = vec2<i32>(max(base >> vec2(u32(mip)), vec2(1u)));
        first = clamp(vec2<i32>(uv_min * vec2<f32>(size)), vec2(0), size - 1);
        last = clamp(vec2<i32>(uv_max * vec2<f32>(size)), vec2(0), size - 1);
    }
    let farthest = min(
        min(textureLoad(hiz_depth, first, mip).r, textureLoad(hiz_depth, last, mip).r),
        min(textureLoad(hiz_depth, vec2(last.x, first.y), mip).r,
            textureLoad(hiz_depth, vec2(first.x, last.y), mip).r),
    );
    // Reversed depth: behind it everywhere. A hair of slack for a face lying in the depth
    // it is tested against.
    return !(high.z * 1.00002 < farthest);
}

fn write_draw(second: bool, indices: u32, first_index: u32) {
    var at = chunk_at * 5u;
    if second {
        at += frame.phase1 * 5u;
    }
    // Keep chunk.instance for the tests. Only the draw changes on flat frames.
    let first_instance = select(chunk.instance, 0u, run.by_vertex != 0u);
    let words = array<u32, 5>(indices, 1u, first_index, chunk.base, first_instance);
    for (var i = 0u; i < 5u; i++) {
        draws[at + i] = words[i];
    }
}

// Whether phase 1 drew all of the chunk at `at`: the buffer had no room for its choice.
fn phase1_whole(at: u32, count: u32) -> bool {
    return draws[at * 5u + 2u] == 0u && draws[at * 5u] == count * 6u;
}

// Writes the chunk's draw where no quad of it is to be tested, else sets `to_test`.
fn prepare(second: bool) {
    to_test = 0u;
    let count = chunk.count & ~UNTESTED;
    let in_phase2 = chunk.phase2 != 0u;
    // Whether this pass draws the chunk at all.
    var drawn = !in_phase2 || second;
    if second && in_phase2 && section_draws[(chunk.phase2 - 1u) * 5u + 1u] == 0u {
        drawn = false;
    }
    // A fading list is pulled toward the eye (terrain.wgsl's `fade_depth`): all of it.
    let testable = (chunk.count & UNTESTED) == 0u
        && (!drawn || section_origins[chunk.instance].w > 0.0);
    if drawn && testable {
        to_test = 1u;
        return;
    }
    // Untested: all of it once, in the first pass that draws it.
    let whole = drawn && (in_phase2 == second);
    write_draw(second, select(0u, count * 6u, whole), 0u);
}

// Chooses the chunk's quads and writes its draw. Before the world pass (`second` false):
// those the last test saw, untested. After the section test: those in sight against this
// frame's depth that the first pass did not draw.
fn cull_chunk(group: u32, lane: u32, second: bool) {
    if lane == 0u {
        chunk_at = run.first + group;
        chunk = chunks[chunk_at];
        prepare(second);
    }
    let c = workgroupUniformLoad(&chunk);
    // The chunk's draw is written: nothing to choose.
    if workgroupUniformLoad(&to_test) == 0u {
        return;
    }
    let count = c.count & ~UNTESTED;
    let in_phase2 = c.phase2 != 0u;
    let origin = section_origins[c.instance].xyz;
    let whole = second && !in_phase2 && phase1_whole(run.first + group, count);
    var mine = 0u;
    for (var n = 0u; n < 4u; n++) {
        let i = lane + n * 64u;
        if i >= count {
            break;
        }
        let vertex = c.base + i * 4u;
        let key = seen_key(vertex);
        let before = was_seen(key);
        var emit = before;
        if second {
            let now = reaches(vertex, origin);
            if now != before {
                mark_seen(key, now);
            }
            // Phase 1 drew a quad of its own that was seen.
            emit = now && !whole && (in_phase2 || !before);
        }
        if emit {
            mine |= 1u << (n * 8u);
        }
    }
    // Sum groups of eight lanes in parallel, retaining the prefix within
    // each group. This ordering does not depend on the device's subgroup size.
    keep[lane] = mine;
    workgroupBarrier();
    if lane < 8u {
        var sum = 0u;
        for (var i = lane * 8u; i < lane * 8u + 8u; i++) {
            before_lane[i] = sum;
            sum += keep[i];
        }
        group_prefix[lane] = sum;
    }
    workgroupBarrier();
    if lane == 0u {
        var total = 0u;
        for (var i = 0u; i < 8u; i++) {
            let count_kept = group_prefix[i];
            group_prefix[i] = total;
            total += count_kept;
        }
        // From the four row counts [a, b, c, d], form their starting
        // offsets [0, a, a+b, a+b+c]. Even the last fits in a byte.
        row_bases = total * 0x01010100u;
        total = (row_bases >> 24u) + (total >> 24u);
        write_at = 0u;
        if total == 0u {
            write_draw(second, 0u, 0u);
        } else {
            let start = atomicAdd(&cursor, total * 3u);
            if start + total * 3u <= frame.capacity {
                write_at = PATTERN_WORDS + start;
                write_draw(second, total * 6u, write_at * 2u);
            } else {
                // No room: the whole chunk, from the pattern.
                write_draw(second, count * 6u, 0u);
            }
        }
    }
    let start = workgroupUniformLoad(&write_at);
    if start == 0u {
        return;
    }
    // A quad's index in the output is at most 255, with no carry between bytes.
    let offsets = row_bases + group_prefix[lane >> 3u] + before_lane[lane];
    for (var n = 0u; n < 4u; n++) {
        if (mine & (1u << (n * 8u))) == 0u {
            continue;
        }
        let to = start + ((offsets >> (n * 8u)) & 255u) * 3u;
        let v = (lane + n * 64u) * 4u;
        index_out[to] = v | ((v + 1u) << 16u);
        index_out[to + 1u] = (v + 2u) | ((v + 2u) << 16u);
        index_out[to + 2u] = (v + 3u) | (v << 16u);
    }
}

@compute @workgroup_size(64)
fn cull_first(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    cull_chunk(group.x, lane, false);
}

@compute @workgroup_size(64)
fn cull_second(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    cull_chunk(group.x, lane, true);
}
