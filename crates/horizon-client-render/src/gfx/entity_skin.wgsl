// Entity models posed on the GPU (gfx/entity_skin.rs): each job is one draw of
// a model (`mobs::render::draw`), and writes the same vertices the CPU path
// would push, in the same order, into the entity vertex buffer. One workgroup
// per job; its invocations walk the model's vertices.
//
// Words, not structs: every record is read and written as u32 words, so the
// layouts are the Rust ones byte for byte.

// A model vertex (7 words): position / 16, model UV, the face's normal as an
// axis (0..2 = +x, +y, +z; 3..5 = -x, -y, -z), the part's index in the model.
const MODEL_WORDS: u32 = 7u;
// A posed part (21 words): four xyz transform columns (12), then the
// normal matrix (9, by columns), its columns already normalized when the
// part's scale is not uniform (`ModelNormals.trusted` false).
const PART_WORDS: u32 = 21u;
// A job (16 words): first model vertex, vertex count, first part, first output
// vertex, the texture rect (4 floats), scroll, colour, light, overlay,
// whether the overlay is the armour glint (its model UV in `glint_uv`), the mode
// (low bits: 0 a model, 1 an item's quads, 2 flat, 3 a flat model),
// whether its quads cull back faces (`SkinJob::cull`), 1 spare (0: `keep`'s).
const JOB_WORDS: u32 = 16u;
// `mesher::Vertex` (11 words): pos (3), uv (2), layer, color, light, normal
// (4 x i8), glint_uv (2).
const VERTEX_WORDS: u32 = 11u;

@group(0) @binding(0) var<storage, read> model: array<u32>;
@group(0) @binding(1) var<storage, read> parts: array<u32>;
@group(0) @binding(2) var<storage, read> jobs: array<u32>;
@group(0) @binding(3) var<storage, read_write> out: array<u32>;

fn f(words: u32) -> f32 {
    return bitcast<f32>(words);
}

// A zero the compiler cannot see (the job's last word). Metal compiles shaders
// with fast math: it would fuse `a * b + c` into one rounding and reorder sums,
// a bit off the CPU's separate operations. A value xored with `keep` is opaque
// to it, so each operation below rounds on its own, in the CPU's order.
var<private> keep: u32;

fn r(v: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(v) ^ keep);
}

fn r3(v: vec3<f32>) -> vec3<f32> {
    return bitcast<vec3<f32>>(bitcast<vec3<u32>>(v) ^ vec3(keep));
}

fn part_f(part: u32, i: u32) -> f32 {
    return f(parts[part * PART_WORDS + i]);
}

fn column(part: u32, i: u32) -> vec3<f32> {
    return vec3(part_f(part, i), part_f(part, i+1u), part_f(part, i+2u));
}

fn compose(part: u32, start: u32, v: vec3<f32>) -> vec3<f32> {
    let x = r3(column(part,start) * v.x);
    let xy = r3(x + r3(column(part,start+3u) * v.y));
    return r3(xy + r3(column(part,start+6u) * v.z));
}

// glam assumes a unit rotation for positions. JOML keeps the length
// for normals, which matters when truncating them to signed bytes.
fn rotation(q: vec4<f32>, normal: bool) -> mat3x3<f32> {
    let x = r3(q.xyz * q.x);
    let y = r(q.y * q.y);
    let yz = r(q.y * q.z);
    let z = r(q.z * q.z);
    let w = r3(q.xyz * q.w);
    let ww = r(q.w * q.w);
    var d = vec3(1.0 - r((y+y)+(z+z)), 1.0 - r((x.x+x.x)+(z+z)),
                 1.0 - r((x.x+x.x)+(y+y)));
    if normal {
        d = vec3(r(r(ww+x.x)-z)-y, r(r(y-z)+ww)-x.x, r(r(z-y)-x.x)+ww);
    }
    return mat3x3<f32>(
        r3(vec3(d.x, (x.y+x.y)+(w.z+w.z), (x.z+x.z)-(w.y+w.y))),
        r3(vec3((x.y+x.y)-(w.z+w.z), d.y, (yz+yz)+(w.x+w.x))),
        r3(vec3((x.z+x.z)+(w.y+w.y), (yz+yz)-(w.x+w.x), d.z)));
}

// CreeperPose follows the root. Six lanes compose the rigid parts once
// and share their seven columns with every vertex of this job.
var<workgroup> posed: array<array<vec3<f32>, 7>, 6>;
fn pose_creeper(root: u32, id: u32) {
    let data = root+1u;
    let pivot = column(data, id*3u);
    let kind = parts[data*PART_WORDS+18u+id];
    var q = vec4(0.0,0.0,0.0,1.0);
    var n = q;
    if kind == 1u {
        q = vec4(column(data,24u),part_f(data,27u));
        n = vec4(column(data,28u),part_f(data,31u));
    } else if kind >= 2u {
        let i = 32u + (kind-2u)*4u;
        q = vec4(part_f(data,i),0.0,0.0,part_f(data,i+1u));
        n = vec4(part_f(data,i+2u),0.0,0.0,part_f(data,i+3u));
    }
    let p = rotation(q,false);
    let t = rotation(n,true);
    posed[id][3] = r3(compose(root,0u,pivot)+column(root,9u));
    for (var i=0u; i<3u; i++) {
        posed[id][i] = compose(root,0u,p[i]);
        posed[id][i+4u] = compose(root,12u,t[i]);
    }
}

// `mobs::render::scroll_u`.
fn scroll_u(u: f32, scroll: f32) -> f32 {
    if scroll == 0.0 {
        return u;
    }
    // Rust's `%` on floats: the remainder with the dividend's sign.
    let s = r(u + scroll);
    return r(s - r(trunc(s)));
}

// `Polygon::vertex_normal`'s packing: clamped, times 127, cut toward zero.
fn pack(n: vec3<f32>) -> u32 {
    let b = vec3<i32>(clamp(n, vec3(-1.0), vec3(1.0)) * 127.0);
    return (u32(b.x) & 0xffu) | ((u32(b.y) & 0xffu) << 8u) | ((u32(b.z) & 0xffu) << 16u)
        | (u32(-127 & 0xff) << 24u);
}

// At equal depth the last face wins. Respect the original back-to-front
// order within a cutout skin where sleeves and neighbouring faces touch.
// The standard and slim bodies each have twelve six-sided cuboids.
const SKIN_QUADS: u32 = 72u;
var<workgroup> distances: array<u32, SKIN_QUADS>;
var<workgroup> ranks: array<u32, SKIN_QUADS>;

fn corner_position_at(first_part: u32, vertex: u32) -> vec3<f32> {
    let v = vertex * MODEL_WORDS;
    let p = vec3(f(model[v]), f(model[v + 1u]), f(model[v + 2u]));
    let part = first_part + model[v + 6u];
    return r3(compose(part, 0u, p) + column(part, 9u));
}

fn order_faces(lane: u32, first: u32, first_part: u32, quads: u32) {
    for (var i = lane; i < quads; i += 64u) {
        let a = corner_position_at(first_part, first + i * 4u);
        let b = corner_position_at(first_part, first + i * 4u + 2u);
        let d = r3(a + b) * 0.5;
        // Nonnegative finite floats sort by their bits. A total order also
        // keeps invalid poses from giving two faces the same output address.
        distances[i] = bitcast<u32>(r(r(r(d.x * d.x) + r(d.y * d.y)) + r(d.z * d.z)));
    }
    workgroupBarrier();
    for (var i = lane; i < quads; i += 64u) {
        var rank = 0u;
        let dist = distances[i];
        for (var j = 0u; j < quads; j++) {
            let other = distances[j];
            rank += u32(other > dist || (other == dist && j < i));
        }
        ranks[i] = rank;
    }
    workgroupBarrier();
}

@compute @workgroup_size(64)
fn skin(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let job = group.y * groups.x + group.x;
    if job >= arrayLength(&jobs) / JOB_WORDS {
        return;
    }
    let j = job * JOB_WORDS;
    let first = jobs[j];
    let count = jobs[j + 1u];
    let first_part = jobs[j + 2u];
    let dst = jobs[j + 3u];
    let rect = vec4(f(jobs[j + 4u]), f(jobs[j + 5u]), f(jobs[j + 6u]), f(jobs[j + 7u]));
    // SkinJob::placed uses a shared orientation. In these jobs the three
    // unused words take the place of the part's translation column.
    let placed = (jobs[j + 13u] & 8u) != 0u;
    let at = vec3(f(jobs[j + 8u]), f(jobs[j + 12u]), f(jobs[j + 14u]));
    let scroll = select(at.x, 0.0, placed);
    let color = jobs[j + 9u];
    let light = jobs[j + 10u];
    let overlay = jobs[j + 11u];
    let glint = !placed && jobs[j + 12u] != 0u;
    let mode = jobs[j + 13u] & 3u;
    let compact = (jobs[j + 13u] & 4u) != 0u;
    let cull = !placed && jobs[j + 14u] != 0u;
    // Match the CPU model walk: signed V identifies the source rect for core/entity.
    // The overlay is the layer's low 16 bits: the HDR tier and `OIT_ENTITY` ride above it.
    let base = overlay & 0xffffu;
    let ordinary = base == 0u || base == 1u || base == 5u
        || (base >= 16u && base <= 31u);
    let core = (mode == 0u || mode == 3u) && scroll == 0.0
        && ordinary && rect.x < rect.z && rect.y < rect.w;
    keep = jobs[j + 15u];
    let cutout = !compact && base == 49u && count <= SKIN_QUADS * 4u && count % 4u == 0u;
    if cutout {
        order_faces(lane, first, first_part, count / 4u);
    }
    if compact {
        if lane < 6u { pose_creeper(first_part,lane); }
        workgroupBarrier();
    }
    for (var k = lane; k < count; k += 64u) {
        let v = (first + k) * MODEL_WORDS;
        let p = vec3(f(model[v]), f(model[v + 1u]), f(model[v + 2u]));
        let uv = vec2(f(model[v + 3u]), f(model[v + 4u]));
        let axis = model[v + 5u];
        let id = model[v + 6u];
        let part = first_part + id;
        // glam's Mat4::transform_point3, in its order, each operation rounded.
        var pos: vec3<f32>;
        var n: vec3<f32>;
        if compact {
            let limb = id-1u;
            pos = r3(posed[limb][0]*p.x);
            pos = r3(pos + r3(posed[limb][1]*p.y));
            pos = r3(pos + r3(posed[limb][2]*p.z));
            pos = r3(pos + posed[limb][3]);
            n = posed[limb][4u+axis%3u];
        } else {
            pos = r3(compose(part, 0u, p) + select(column(part, 9u), at, placed));
            n = column(part,12u+(axis%3u)*3u);
        }
        if axis >= 3u {
            n = -n;
        }
        // An item's colour by axis, shaded on the CPU, and `mesher::CULL_BACK`.
        var vertex_color = color;
        var normal = pack(n);
        if cull {
            // `mesher::SHADED_CULL_W` (-126) in the normal's w byte.
            normal = (normal & 0x00ffffffu) | (u32(-126 & 0xff) << 24u);
        }
        if mode == 1u {
            vertex_color = parts[part * PART_WORDS + 12u + axis];
            normal = 1u << 24u;
        } else if mode == 2u || mode == 3u {
            // Eyes and outlines have no normal.
            normal = 0u;
        }
        var to = k;
        if cutout {
            to = 4u * ranks[k / 4u] + k % 4u;
        }
        let o = (dst + to) * VERTEX_WORDS;
        out[o] = bitcast<u32>(pos.x);
        out[o + 1u] = bitcast<u32>(pos.y);
        out[o + 2u] = bitcast<u32>(pos.z);
        out[o + 3u] = bitcast<u32>(rect.x + r(r(rect.z - rect.x) * scroll_u(uv.x, scroll)));
        out[o + 4u] = bitcast<u32>(rect.y + r(r(rect.w - rect.y) * uv.y));
        out[o + 5u] = overlay;
        out[o + 6u] = vertex_color;
        out[o + 7u] = light;
        out[o + 8u] = normal;
        if glint {
            out[o + 9u] = bitcast<u32>(uv.x);
            out[o + 10u] = bitcast<u32>(uv.y);
        } else if core {
            out[o + 9u] = bitcast<u32>(rect.x);
            out[o + 10u] = bitcast<u32>(-rect.y);
        } else {
            out[o + 9u] = 0u;
            out[o + 10u] = 0u;
        }
    }
}
