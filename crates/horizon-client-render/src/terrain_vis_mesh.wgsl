// Appended after terrain.wgsl + terrain_mesh.wgsl: Visbuffer ID-only direct mesh and fragment
// stages (`HORIZON_VISBUFFER=1` + `HORIZON_MESH_SHADER=1`) with 1-lane-per-quad decode
// and optional register-only `@builtin(cull_primitive)` culling (zero extra LDS, zero barriers).

fn vis_mesh_id_raw(page: u32, slot: u32, packed: bool) -> u32 {
    let at = 0x80000000u | ((page & 0x3fu) << 24u);
    if packed {
        return at | 0x40000000u | slot;
    }
    return at | (slot >> 2u);
}

struct VisMeshIdVert {
    @builtin(position) clip: vec4<f32>,
}

struct VisMeshIdPrim {
    @builtin(triangle_indices) indices: vec3<u32>,
    $PRIMITIVE_CULL_FIELD
    @location(0) @per_primitive @interpolate(flat) id: u32,
}

struct VisMeshOpaqueOutput {
    @builtin(vertex_count) vertex_count: u32,
    @builtin(primitive_count) primitive_count: u32,
    @builtin(vertices) vertices: array<VisMeshIdVert, $MAX_VERTICES>,
    @builtin(primitives) primitives: array<VisMeshIdPrim, $MAX_PRIMITIVES>,
}
var<workgroup> vis_opaque_out: VisMeshOpaqueOutput;

@mesh(vis_opaque_out) @workgroup_size($MESH_WG_SIZE)
fn ms_vis_opaque(
    @builtin(local_invocation_index) lane: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
) {
    let sm = slice_meta(wg);
    if sm.x >= sm.y {
        if lane == 0u {
            vis_opaque_out.vertex_count = 0u;
            vis_opaque_out.primitive_count = 0u;
        }
        return;
    }

    let slice = active_slices[sm.z + sm.x];
    let base_vertex = slice.x;
    let quad_count = slice.y;
    if lane == 0u {
        vis_opaque_out.vertex_count = quad_count * 4u;
        vis_opaque_out.primitive_count = quad_count * 2u;
    }

    if lane < quad_count {
        let q_base = base_vertex + lane * 4u;
        let origin = slot_origins[slice.z];
        let page = (slice.w >> 8u) & 0x3fu;
        let v_out = lane * 4u;
        let p_out = lane * 2u;
        var vis_id = 0u;
        var clips: array<vec4<f32>, 4>;

        if q_base >= PACKED_BASE && q_base < FAR_BASE {
            let slot = (q_base - PACKED_BASE) >> 2u;
            vis_id = vis_mesh_id_raw(page, slot, true);
            let a = arena_page[slot * 3u];
            let c = arena_page[slot * 3u + 2u];
            if (c.y & 0x80000000u) == 0u {
                // Fast path: packed opaque visbuffer only needs corner positions (cube or RECT).
                let rect = (c.y & 0x40000000u) != 0u;
                let greedy = rect && (c.y & 0x20000000u) != 0u;
                let orient = (c.y >> 12u) & 0x3ffffu;
                let block = vec3<u32>(orient & 15u, (orient >> 4u) & 15u, (orient >> 8u) & 15u);
                let axis = select((orient >> 12u) & 3u, (c.y >> 20u) & 3u, rect);
                let side = (orient >> 14u) & 1u;
                let start = select((orient >> 15u) & 3u, (c.y >> 22u) & 3u, rect);
                let dir = select((orient >> 17u) & 1u, (c.y >> 24u) & 1u, rect);
                let a0 = axis == 0u;
                let a1 = axis == 1u;
                let base = select(block, vec3<u32>(0u), rect);
                let plane = select(side, a.y & 511u, rect);
                let u_base = (a.y >> 9u) & 511u;
                let u_ext = ((a.y >> 27u) & 15u) + 1u;
                let w_base = (a.y >> 18u) & 511u;
                let w_ext = ((c.y >> 16u) & 15u) + 1u;
                let scale = select(select(1.0, 0.0625, rect), 1.0, greedy);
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
                    let pos = merged_position(vec3<f32>(base + offset) * scale,
                        merged_outward(greedy, axis, du, dw), origin.xyz) + origin.xyz;
                    let clip = fade_depth(globals.view_proj * vec4<f32>(pos, 1.0), origin.w);
                    vis_opaque_out.vertices[v_out + corner].clip = clip;
                    clips[corner] = clip;
                }
            } else {
                let b = arena_page[slot * 3u + 1u];
                for (var k = 0u; k < 4u; k++) {
                    let ac = full_corner(slot, vec3<u32>(a.x, a.y, b.x), vec3<u32>(b.y, c.x, c.y), k);
                    let pos = bitcast<vec3<f32>>(ac.p) + origin.xyz;
                    let clip = fade_depth(globals.view_proj * vec4<f32>(pos, 1.0), origin.w);
                    vis_opaque_out.vertices[v_out + k].clip = clip;
                    clips[k] = clip;
                }
            }
        } else {
            for (var k = 0u; k < 4u; k++) {
                let s = section_corner(q_base + k);
                if k == 0u {
                    vis_id = vis_mesh_id_raw(page, s.slot, s.packed);
                }
                let pos = corner_position(s.c, origin.xyz) + origin.xyz;
                let clip = fade_depth(globals.view_proj * vec4<f32>(pos, 1.0), origin.w);
                vis_opaque_out.vertices[v_out + k].clip = clip;
                clips[k] = clip;
            }
        }

        vis_opaque_out.primitives[p_out].indices = vec3<u32>(v_out, v_out + 1u, v_out + 2u);
        vis_opaque_out.primitives[p_out].id = vis_id;
        vis_opaque_out.primitives[p_out + 1u].indices = vec3<u32>(v_out, v_out + 2u, v_out + 3u);
        vis_opaque_out.primitives[p_out + 1u].id = vis_id;
        $VIS_OPAQUE_PRIMITIVE_CULL_ASSIGN
    }
}

@fragment fn fs_vis_mesh_id(
    @location(0) @per_primitive @interpolate(flat) id: u32,
) -> @location(0) u32 {
    return id;
}

struct VisMeshCutoutOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) id: u32,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) layer: u32,
    @location(3) alpha: f32,
    @location(4) @interpolate(flat) fade: u32,
    @location(5) local: vec3<f32>,
}

struct VisMeshCutoutOutput {
    @builtin(vertex_count) vertex_count: u32,
    @builtin(primitive_count) primitive_count: u32,
    @builtin(vertices) vertices: array<VisMeshCutoutOut, $MAX_VERTICES>,
    @builtin(primitives) primitives: array<MeshPrimitive, $MAX_PRIMITIVES>,
}
var<workgroup> vis_cutout_out: VisMeshCutoutOutput;

@mesh(vis_cutout_out) @workgroup_size($MESH_WG_SIZE)
fn ms_vis_cutout(
    @builtin(local_invocation_index) lane: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
) {
    let sm = slice_meta(wg);
    if sm.x >= sm.y {
        if lane == 0u {
            vis_cutout_out.vertex_count = 0u;
            vis_cutout_out.primitive_count = 0u;
        }
        return;
    }

    let slice = active_slices[sm.z + sm.x];
    let base_vertex = slice.x;
    let quad_count = slice.y;
    if lane == 0u {
        vis_cutout_out.vertex_count = quad_count * 4u;
        vis_cutout_out.primitive_count = quad_count * 2u;
    }

    if lane < quad_count {
        let q_base = base_vertex + lane * 4u;
        let origin = slot_origins[slice.z];
        let page = (slice.w >> 8u) & 0x3fu;
        let fade = fade_code(origin.w);
        let uv_step = instance_step(origin.w);
        let v_out = lane * 4u;
        let p_out = lane * 2u;
        var clips: array<vec4<f32>, 4>;

        if q_base >= PACKED_BASE && q_base < FAR_BASE {
            let slot = (q_base - PACKED_BASE) >> 2u;
            let vis_id = vis_mesh_id_raw(page, slot, true);
            let a = arena_page[slot * 3u];
            let b = arena_page[slot * 3u + 1u];
            let c = arena_page[slot * 3u + 2u];
            if (c.y & 0x80000000u) == 0u {
                let rect = (c.y & 0x40000000u) != 0u;
                let greedy = rect && (c.y & 0x20000000u) != 0u;
                let orient = (c.y >> 12u) & 0x3ffffu;
                let block = vec3<u32>(orient & 15u, (orient >> 4u) & 15u, (orient >> 8u) & 15u);
                let axis = select((orient >> 12u) & 3u, (c.y >> 20u) & 3u, rect);
                let side = (orient >> 14u) & 1u;
                let start = select((orient >> 15u) & 3u, (c.y >> 22u) & 3u, rect);
                let dir = select((orient >> 17u) & 1u, (c.y >> 24u) & 1u, rect);
                let a0 = axis == 0u;
                let a1 = axis == 1u;
                let base = select(block, vec3<u32>(0u), rect);
                let plane = select(side, a.y & 511u, rect);
                let u_base = (a.y >> 9u) & 511u;
                let u_ext = ((a.y >> 27u) & 15u) + 1u;
                let w_base = (a.y >> 18u) & 511u;
                let w_ext = ((c.y >> 16u) & 15u) + 1u;
                let scale = select(select(1.0, 0.0625, rect), 1.0, greedy);
                let uv_swap = greedy && (c.y & 0x02000000u) != 0u;
                let u_scale = select(1u, select(u_ext, w_ext, uv_swap), greedy);
                let v_scale = select(1u, select(w_ext, u_ext, uv_swap), greedy);
                let sel = b.x >> 24u;
                let u0 = b.x & 63u;
                let u1 = (b.x >> 6u) & 63u;
                let v0 = (b.x >> 12u) & 63u;
                let v1 = (b.x >> 18u) & 63u;
                let layer = b.y & 0xffffu;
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
                    let position = merged_position(vec3<f32>(base + offset) * scale,
                        merged_outward(greedy, axis, du, dw), origin.xyz);
                    let pos = position + origin.xyz;
                    let us = (sel >> (2u * corner)) & 1u;
                    let vs = (sel >> (2u * corner + 1u)) & 1u;
                    let uv = vec2<f32>(vec2<u32>(
                        select(u0, u1 * u_scale, us != 0u) << 10u,
                        select(v0, v1 * v_scale, vs != 0u) << 10u,
                    )) * uv_step;
                    var light = c.y;
                    if corner == 0u {
                        light = b.y >> 16u;
                    } else if corner == 1u {
                        light = c.x;
                    } else if corner == 2u {
                        light = c.x >> select(12u, 16u, rect);
                    }
                    let cube_light = ((light & 63u) << 2u) | (((light >> 6u) & 63u) << 10u);
                    let packed_light = select(cube_light, light & 65535u, rect);
                    let sky = f32(packed_light & 255u);
                    let block_l = max(f32((packed_light >> 8u) & 255u), dynamic_block_light(pos));
                    let clip = fade_depth(globals.view_proj * vec4<f32>(pos, 1.0), origin.w);
                    vis_cutout_out.vertices[v_out + corner] = VisMeshCutoutOut(
                        clip,
                        vis_id,
                        uv,
                        layer,
                        sample_lightmap(sky / 16.0, block_l / 16.0).a,
                        fade,
                        position,
                    );
                    clips[corner] = clip;
                }
            } else {
                for (var k = 0u; k < 4u; k++) {
                    let ac = full_corner(slot, vec3<u32>(a.x, a.y, b.x), vec3<u32>(b.y, c.x, c.y), k);
                    let layer = corner_layer(ac);
                    let position = bitcast<vec3<f32>>(ac.p);
                    let uv = vec2<u32>(ac.r.x & 0xffffu, ac.r.x >> 16u);
                    let light = vec2<u32>((ac.r.y >> 16u) & 0xffu, ac.r.y >> 24u);
                    let pos = position + origin.xyz;
                    let block_l = max(f32(light.y), dynamic_block_light(pos));
                    let clip = fade_depth(globals.view_proj * vec4<f32>(pos, 1.0), origin.w);
                    vis_cutout_out.vertices[v_out + k] = VisMeshCutoutOut(
                        clip,
                        vis_id,
                        vec2<f32>(uv) * uv_step,
                        layer,
                        sample_lightmap(f32(light.x) / 16.0, block_l / 16.0).a,
                        fade,
                        position,
                    );
                    clips[k] = clip;
                }
            }
        } else {
            for (var k = 0u; k < 4u; k++) {
                let s = section_corner(q_base + k);
                let layer = corner_layer(s.c);
                let position = corner_position(s.c, origin.xyz);
                let uv = vec2<u32>(s.c.r.x & 0xffffu, s.c.r.x >> 16u);
                let light = vec2<u32>((s.c.r.y >> 16u) & 0xffu, s.c.r.y >> 24u);
                let pos = position + origin.xyz;
                let block_l = max(f32(light.y), dynamic_block_light(pos));
                let clip = fade_depth(globals.view_proj * vec4<f32>(pos, 1.0), origin.w);
                vis_cutout_out.vertices[v_out + k] = VisMeshCutoutOut(
                    clip,
                    vis_mesh_id_raw(page, s.slot, s.packed),
                    vec2<f32>(uv) * uv_step,
                    layer,
                    sample_lightmap(f32(light.x) / 16.0, block_l / 16.0).a,
                    fade,
                    position,
                );
                clips[k] = clip;
            }
        }

        vis_cutout_out.primitives[p_out].indices = vec3<u32>(v_out, v_out + 1u, v_out + 2u);
        vis_cutout_out.primitives[p_out + 1u].indices = vec3<u32>(v_out, v_out + 2u, v_out + 3u);
        $VIS_CUTOUT_PRIMITIVE_CULL_ASSIGN
    }
}

@fragment fn fs_vis_mesh_cutout(in: VisMeshCutoutOut) -> @location(0) u32 {
    let dx = dpdx(in.local);
    let dy = dpdy(in.local);
    if faded(in.fade, in.local, dx, dy) { discard; }
    let alpha = sprite_at(in.uv, in.layer & 0x7fffu, dpdx(in.uv), dpdy(in.uv)).a * in.alpha;
    if alpha < 0.5 && (in.layer & 0x8000u) == 0u { discard; }
    return in.id;
}
