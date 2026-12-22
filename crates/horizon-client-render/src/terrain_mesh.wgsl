// Appended to terrain.wgsl (gfx/mesh_shader.rs): direct mesh-only (`task: None`) shader
// with 1-lane-per-quad packed decode, 2D indirect dispatch safety, and optional register-only
// `@builtin(cull_primitive)` conservative frustum/backface/sub-pixel culling (zero extra LDS,
// zero workgroup barriers).

// Compact 16-byte slice descriptors emitted by terrain_mesh_cull.wgsl:
// - x: vertex_base (PACKED_BASE + 4 * slot or uncompressed vertex index)
// - y: slice_quad_count (1..=SLICE_QUADS)
// - z: cached origin_idx (`block_slots[arena_slot >> 6u]`)
// - w: flags (bits 0..7) | ((page & 0x3fu) << 8u)
@group(2) @binding($MESH_BINDING_BASE) var<storage, read> active_slices: array<vec4<u32>>;
// x: pass_kind (1 = opaque, 2 = cutout), y: page_bits,
// z: bitcast<u32>(viewport_width), w: bitcast<u32>(viewport_height)
@group(2) @binding($MESH_BINDING_BASE+1) var<uniform> mesh_draw: vec4<u32>;
// Read-only view of pg.state:
// [3]: opaque total_slices, [7]: cutout total_slices,
// [8]: opaque wg_stride, [9]: cutout wg_stride, [10]: cutout slice_base
@group(2) @binding($MESH_BINDING_BASE+2) var<storage, read> draw_meta: array<u32>;

struct MeshPrimitive {
    @builtin(triangle_indices) indices: vec3<u32>,
    $PRIMITIVE_CULL_FIELD
}

struct TerrainMeshOutput {
    @builtin(vertex_count) vertex_count: u32,
    @builtin(primitive_count) primitive_count: u32,
    @builtin(vertices) vertices: array<TerrainWire, $MAX_VERTICES>,
    @builtin(primitives) primitives: array<MeshPrimitive, $MAX_PRIMITIVES>,
}
var<workgroup> terrain_mesh_out: TerrainMeshOutput;

fn slice_meta(wg: vec3<u32>) -> vec3<u32> {
    let is_cutout = mesh_draw.x == 2u;
    let total_slices = select(draw_meta[3], draw_meta[7], is_cutout);
    let wg_stride = select(draw_meta[8], draw_meta[9], is_cutout);
    let slice_base = select(0u, draw_meta[10], is_cutout);
    let local_slice = wg.y * wg_stride + wg.x;
    return vec3<u32>(local_slice, total_slices, slice_base);
}

// Conservative clip-frustum, backface/zero-area, and sub-pixel sample-center culling.
// Preserves exact rasterizer coverage (uses 1/256 px sub-pixel guard band).
fn cull_terrain_triangle(c0: vec4<f32>, c1: vec4<f32>, c2: vec4<f32>) -> bool {
    if c0.w <= 0.0 && c1.w <= 0.0 && c2.w <= 0.0 {
        return true;
    }
    if c0.w <= 0.0 || c1.w <= 0.0 || c2.w <= 0.0 {
        return false;
    }
    if (c0.x < -c0.w && c1.x < -c1.w && c2.x < -c2.w)
        || (c0.x > c0.w && c1.x > c1.w && c2.x > c2.w)
        || (c0.y < -c0.w && c1.y < -c1.w && c2.y < -c2.w)
        || (c0.y > c0.w && c1.y > c1.w && c2.y > c2.w)
        || (c0.z < 0.0 && c1.z < 0.0 && c2.z < 0.0)
        || (c0.z > c0.w && c1.z > c1.w && c2.z > c2.w)
    {
        return true;
    }
    let ndc0 = c0.xy / c0.w;
    let ndc1 = c1.xy / c1.w;
    let ndc2 = c2.xy / c2.w;
    // Backface & zero-area degenerate test (FrontFace::Ccw, CullMode::Back).
    // Skip when world_view.x < 0 (mirrored world view flips winding).
    let cross_ndc = (ndc1.x - ndc0.x) * (ndc2.y - ndc0.y) - (ndc2.x - ndc0.x) * (ndc1.y - ndc0.y);
    if globals.world_view.x >= 0.0 && cross_ndc <= 0.0 {
        return true;
    }
    let vp = vec2<f32>(bitcast<f32>(mesh_draw.z), bitcast<f32>(mesh_draw.w));
    if vp.x > 0.0 && vp.y > 0.0 {
        let s0 = vec2<f32>(ndc0.x * 0.5 + 0.5, 0.5 - ndc0.y * 0.5) * vp;
        let s1 = vec2<f32>(ndc1.x * 0.5 + 0.5, 0.5 - ndc1.y * 0.5) * vp;
        let s2 = vec2<f32>(ndc2.x * 0.5 + 0.5, 0.5 - ndc2.y * 0.5) * vp;
        let mn = min(min(s0, s1), s2);
        let mx = max(max(s0, s1), s2);
        let eps = 1.0 / 256.0;
        if ceil(mn.x - (0.5 + eps)) > floor(mx.x - (0.5 - eps))
            || ceil(mn.y - (0.5 + eps)) > floor(mx.y - (0.5 - eps))
        {
            return true;
        }
    }
    return false;
}

// Decodes all 4 corners of a packed non-FULL quad (cube or RECT) from a single 3-word arena_page
// load, sharing orientation, palette, UV table, layer, and origin across all 4 corners with
// bit-exact parity against `packed_corner` in terrain.wgsl, returning clip positions in registers.
fn emit_packed_terrain_quad(
    lo: vec3<u32>,
    hi: vec3<u32>,
    origin: vec4<f32>,
    v_out: u32,
) -> array<vec4<f32>, 4> {
    let rect = (hi.z & 0x40000000u) != 0u;
    let greedy = rect && (hi.z & 0x20000000u) != 0u;
    let orient = (hi.z >> 12u) & 0x3ffffu;
    let block = vec3<u32>(orient & 15u, (orient >> 4u) & 15u, (orient >> 8u) & 15u);
    let axis = select((orient >> 12u) & 3u, (hi.z >> 20u) & 3u, rect);
    let side = (orient >> 14u) & 1u;
    let start = select((orient >> 15u) & 3u, (hi.z >> 22u) & 3u, rect);
    let dir = select((orient >> 17u) & 1u, (hi.z >> 24u) & 1u, rect);
    let a0 = axis == 0u;
    let a1 = axis == 1u;
    let base = select(block, vec3<u32>(0u), rect);
    let plane = select(side, lo.y & 511u, rect);
    let u_base = (lo.y >> 9u) & 511u;
    let u_ext = ((lo.y >> 27u) & 15u) + 1u;
    let w_base = (lo.y >> 18u) & 511u;
    let w_ext = ((hi.z >> 16u) & 15u) + 1u;
    let scale = select(select(1.0, 0.0625, rect), 1.0, greedy);
    let uv_swap = greedy && (hi.z & 0x02000000u) != 0u;
    let u_scale = select(1u, select(u_ext, w_ext, uv_swap), greedy);
    let v_scale = select(1u, select(w_ext, u_ext, uv_swap), greedy);

    let sel = lo.z >> 24u;
    let u0 = lo.z & 63u;
    let u1 = (lo.z >> 6u) & 63u;
    let v0 = (lo.z >> 12u) & 63u;
    let v1 = (lo.z >> 18u) & 63u;

    let t = lo.x;
    let tr = (t >> 16u) & 255u;
    let tg = (t >> 8u) & 255u;
    let tb = t & 255u;
    let ta0 = t & 0xff000000u;
    let layer = hi.x & 0xffffu;
    let uv_step = instance_step(origin.w);

    var clips: array<vec4<f32>, 4>;
    for (var corner = 0u; corner < 4u; corner++) {
        let step = (start + select(corner, 4u - corner, dir == 1u)) & 3u;
        let dw = step >> 1u;
        let du = (step ^ dw) & 1u;
        let along_u = select(du, u_base + du * u_ext, rect);
        let along_w = select(dw, w_base + dw * w_ext, rect);
        let offset = vec3<u32>(
            select(select(along_u, along_w, a1), plane, a0),
            select(select(along_w, plane, a1), along_u, a0),
            select(select(plane, along_u, a1), along_w, a0),
        );
        let position = vec3<f32>(base + offset) * scale;

        let us = (sel >> (2u * corner)) & 1u;
        let vs = (sel >> (2u * corner + 1u)) & 1u;
        let u = select(u0, u1 * u_scale, us != 0u);
        let v = select(v0, v1 * v_scale, vs != 0u);
        let uv_packed = vec2<u32>(u << 10u, v << 10u);

        var light = hi.z;
        if corner == 0u {
            light = hi.x >> 16u;
        } else if corner == 1u {
            light = hi.y;
        } else if corner == 2u {
            light = hi.y >> select(12u, 16u, rect);
        }
        let cube_light = ((light & 63u) << 2u) | (((light >> 6u) & 63u) << 10u);
        let packed_light = select(cube_light, light & 65535u, rect);
        let light_vec = vec2<u32>(packed_light & 255u, (packed_light >> 8u) & 255u);

        let g = (lo.y >> (8u * corner)) & 255u;
        var code = 0u;
        if corner == 1u {
            code = (hi.x >> 28u) & 7u;
        } else if corner == 2u {
            code = (hi.y >> 24u) & 7u;
        } else if corner == 3u {
            code = (hi.y >> 27u) & 7u;
        }
        let alpha = select((code * 51u) << 24u, ta0, code == 0u);
        let tinted = mul_div_255(g, tr)
            | (mul_div_255(g, tg) << 8u)
            | (mul_div_255(g, tb) << 16u)
            | alpha;
        let color_u32 = select(tinted, t, rect);

        let wire = to_wire(terrain_vertex(
            position,
            vec2<f32>(uv_packed) * uv_step,
            layer,
            unorm8x4(color_u32),
            light_vec,
            origin.xyz,
            origin.w,
        ));
        terrain_mesh_out.vertices[v_out + corner] = wire;
        clips[corner] = wire.clip;
    }
    return clips;
}

@mesh(terrain_mesh_out) @workgroup_size($MESH_WG_SIZE)
fn ms_terrain(
    @builtin(local_invocation_index) lane: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
) {
    let sm = slice_meta(wg);
    if sm.x >= sm.y {
        if lane == 0u {
            terrain_mesh_out.vertex_count = 0u;
            terrain_mesh_out.primitive_count = 0u;
        }
        return;
    }

    let slice = active_slices[sm.z + sm.x];
    let base_vertex = slice.x;
    let quad_count = slice.y;
    if lane == 0u {
        terrain_mesh_out.vertex_count = quad_count * 4u;
        terrain_mesh_out.primitive_count = quad_count * 2u;
    }

    if lane < quad_count {
        let q_base = base_vertex + lane * 4u;
        let origin = slot_origins[slice.z];
        let v_out = lane * 4u;
        let p_out = lane * 2u;
        var clips: array<vec4<f32>, 4>;

        if q_base >= PACKED_BASE && q_base < FAR_BASE {
            let slot = (q_base - PACKED_BASE) >> 2u;
            let a = arena_page[slot * 3u];
            let b = arena_page[slot * 3u + 1u];
            let c = arena_page[slot * 3u + 2u];
            if (c.y & 0x80000000u) == 0u {
                clips = emit_packed_terrain_quad(
                    vec3<u32>(a.x, a.y, b.x),
                    vec3<u32>(b.y, c.x, c.y),
                    origin,
                    v_out,
                );
            } else {
                let spill_base = slot + a.x;
                for (var k = 0u; k < 4u; k++) {
                    let wire = to_wire(corner_vertex(arena_vertex(spill_base + k), origin));
                    terrain_mesh_out.vertices[v_out + k] = wire;
                    clips[k] = wire.clip;
                }
            }
        } else {
            for (var k = 0u; k < 4u; k++) {
                let s = section_corner(q_base + k);
                let wire = to_wire(corner_vertex(s.c, origin));
                terrain_mesh_out.vertices[v_out + k] = wire;
                clips[k] = wire.clip;
            }
        }

        terrain_mesh_out.primitives[p_out].indices = vec3<u32>(v_out, v_out + 1u, v_out + 2u);
        terrain_mesh_out.primitives[p_out + 1u].indices = vec3<u32>(v_out, v_out + 2u, v_out + 3u);
        $TERRAIN_PRIMITIVE_CULL_ASSIGN
    }
}
