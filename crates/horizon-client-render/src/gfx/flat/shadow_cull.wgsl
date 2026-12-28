// A native pack's depth-only shadow pass. Flatten directly to the index list
// for each page, keeping only faces that can cover a shadow texel.
struct ShadowProjection {
    matrix: mat4x4<f32>,
    // Map edge in texels and shadow_distort's k.
    map: vec2<f32>,
}

struct ShadowRange {
    quads: u32,
    first: u32,
    base: u32,
    call: u32,
}

// After the terrain sprite arrays. Group 1 also reads arena_page at 19.
@group(0) @binding(21) var<uniform> light_view: ShadowProjection;
@group(1) @binding(2) var<storage, read> shadow_origins: array<vec4<f32>>;
@group(1) @binding(3) var<storage, read> shadow_ranges: array<ShadowRange>;
@group(1) @binding(4) var<storage, read_write> shadow_calls: array<atomic<u32>>;
@group(1) @binding(5) var<storage, read_write> shadow_indices: array<vec2<u32>>;
@group(1) @binding(6) var<storage, read> shadow_blocks: array<u32>;

// horizon_shadow_vertex and shadow_distort. Clipping the depth does not
// change the projected rectangle. The shadow camera is orthographic.
fn shadow_xy(p: vec3<f32>) -> vec2<f32> {
    let xy = (light_view.matrix * vec4(p, 1.0)).xy;
    let k = light_view.map.y;
    return xy / (length(xy) * k + 1.0 - k);
}

// Native terrain shadows use the positions themselves. The camera pass's
// edge overlap, material palette and vertex lighting do not affect them.
fn shadow_record(v: u32) -> Record {
    if v < NARROW_BASE {
        return slot_record((v - PACKED_BASE) >> 2u);
    }
    let r = (v - NARROW_BASE) >> 2u;
    let w = arena_three(3u * r);
    if (w.z & 0x80000000u) != 0u {
        return slot_record((r >> 1u) + w.x);
    }
    return Record(vec3(0u), vec3(0u, 0u, (w.z & 0x3ffffu) << 12u), 0u);
}

fn shadow_corner(q: Record, k: u32) -> vec3<f32> {
    if (q.hi.z & 0x80000000u) != 0u {
        return bitcast<vec3<f32>>(full_corner(q.slot, q.lo, q.hi, k).p);
    }
    return bitcast<vec3<f32>>(packed_corner(q.lo, q.hi, k).p);
}

fn hits_shadow_map(vertex: u32, origin: vec3<f32>) -> bool {
    // Far tiles use their own layout. Keep them whole.
    if (vertex >= FAR_BASE && vertex < NARROW_BASE) || vertex >= RECORD_BASE {
        return true;
    }
    var a: vec3<f32>;
    var b: vec3<f32>;
    var c: vec3<f32>;
    var d: vec3<f32>;
    if vertex < PACKED_BASE {
        a = bitcast<vec3<f32>>(arena_vertex(vertex).p);
        b = bitcast<vec3<f32>>(arena_vertex(vertex + 1u).p);
        c = bitcast<vec3<f32>>(arena_vertex(vertex + 2u).p);
        d = bitcast<vec3<f32>>(arena_vertex(vertex + 3u).p);
    } else {
        let q = shadow_record(vertex);
        a = shadow_corner(q, 0u);
        b = shadow_corner(q, 1u);
        c = shadow_corner(q, 2u);
        d = shadow_corner(q, 3u);
    }
    let p0 = shadow_xy(a + origin);
    let p1 = shadow_xy(b + origin);
    let p2 = shadow_xy(c + origin);
    let p3 = shadow_xy(d + origin);
    let low = min(min(p0, p1), min(p2, p3));
    let high = max(max(p0, p1), max(p2, p3));
    let lo = (low * 0.5 + 0.5) * light_view.map.xx;
    let hi = (high * 0.5 + 0.5) * light_view.map.xx;
    // Rasterization uses the distorted corners, both windings, and one
    // sample per texel. Leave a sixteenth of a pixel for subpixel rounding.
    return !any((hi < vec2(0.4375)) | (lo > light_view.map.xx - vec2(0.4375)) |
        (ceil(lo - vec2(0.5625)) > floor(hi - vec2(0.4375))));
}

// Up to four quads per lane. A solid shadow caster writes depth alone.
// Both sides can cast, and there is no blending to keep in draw order.
var<workgroup> vertices: array<u32, 256>;
var<workgroup> kept: atomic<u32>;
var<workgroup> first_index: u32;

@compute @workgroup_size(64)
fn flatten_shadow(@builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) lane: u32) {
    let index = group.y * 65535u + group.x;
    if index >= arrayLength(&shadow_ranges) {
        return;
    }
    let r = shadow_ranges[index];
    // The flat draw locates a section by its arena slot, not its draw instance.
    // Each range is within one section. Far tiles skip the corner test.
    var origin = vec3(0.0);
    if r.base < FAR_BASE || (r.base >= NARROW_BASE && r.base < RECORD_BASE) {
        var slot = r.base;
        if r.base >= NARROW_BASE {
            slot = (r.base - NARROW_BASE) >> 3u;
        } else if r.base >= PACKED_BASE {
            slot = (r.base - PACKED_BASE) >> 2u;
        }
        origin = shadow_origins[shadow_blocks[slot >> 6u]].xyz;
    }
    var mine = 0u;
    for (var i = lane; i < r.quads; i += 64u) {
        if hits_shadow_map(r.base + (r.first + i) * 4u, origin) {
            mine |= 1u << (i / 64u);
        }
    }
    // Pack base vertices in workgroup memory so neighbouring lanes write
    // neighbouring quads, with one reservation per range in the global list.
    let start = atomicAdd(&kept, countOneBits(mine));
    var i = start;
    while mine != 0u {
        vertices[i] = r.base + (r.first + lane + firstTrailingBit(mine) * 64u) * 4u;
        i++;
        mine &= mine - 1u;
    }
    workgroupBarrier();
    if lane == 0u {
        let call = 5u * r.call;
        let base = atomicLoad(&shadow_calls[call + 2u]);
        first_index = base + atomicAdd(&shadow_calls[call], 6u * atomicLoad(&kept));
    }
    // Every draw starts on a multiple of six indices. Write them in pairs.
    let first = workgroupUniformLoad(&first_index) >> 1u;
    let count = atomicLoad(&kept);
    for (var j = lane; j < count; j += 64u) {
        let v = vertices[j];
        let at = first + 3u * j;
        shadow_indices[at] = vec2(v, v + 1u);
        shadow_indices[at + 1u] = vec2(v + 2u, v);
        shadow_indices[at + 2u] = vec2(v + 2u, v + 3u);
    }
}
