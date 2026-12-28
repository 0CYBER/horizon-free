// A block model's vertices, kept once, and one instance per block: where it is (camera-relative),
// which model and each face's light. The vertex is `vs_entity`'s, so the fragments are the ones
// the same vertices in the entity stream would have made.

// Two vectors a vertex: position and u; v, colour, normal and a spare word.
@group(1) @binding(0) var<uniform> block_meshes: array<vec4<u32>, 3072>;

// The colour as the vertex fetch converts it (terrain.wgsl's `unorm8x4`).
fn unorm8x4(c: u32) -> vec4<f32> {
    return vec4<f32>(vec4(c & 255u, (c >> 8u) & 255u, (c >> 16u) & 255u, c >> 24u))
        * (1.0 / 255.0);
}

// Each beam section has four rotating core faces followed by four glow faces.
// The two share a sprite and the same vertex order. The light bytes carry v wrapping.
fn beacon_vertex(corner: u32, origin: vec3<f32>, mesh: u32, data: vec3<u32>) -> Out {
    let at = (mesh * 24u + (corner & 15u)) * 2u;
    let dirs = bitcast<vec4<f32>>(block_meshes[at]);
    let tex = block_meshes[at + 1u];
    let glow = corner >= 16u;
    let top = (corner & 3u) == 0u || (corner & 3u) == 3u;
    let low = data.x & 65535u;
    let high = data.x >> 16u;
    let scale = bitcast<f32>(data.y);
    let r = 0.2 * scale;
    let offset = select(dirs.xy * r, dirs.zw * (0.25 * scale), glow);
    let position = origin + vec3(0.5 + offset.x, f32(select(low, high, top)), 0.5 + offset.y);
    let span = f32(high - low) * select(0.5 / r, 1.0, glow);
    let uv = vec2(bitcast<f32>(tex.x), bitcast<f32>(tex.y) + select(0.0, span, top));
    let color = unorm8x4(data.z | (select(255u, 32u, glow) << 24u));
    let light = vec4(tex.z & 255u, (tex.z >> 8u) & 255u, (tex.z >> 16u) & 255u, tex.z >> 24u);
    // CULL_BACK and the same HDR tier as the entity stream.
    var out = entity_vertex(position, uv, 6u, color, light, vec4(0.0, 0.0, 0.0, 1.0 / 127.0));
    out.flat_data.x |= tex.w << 17u;
    return out;
}

// One matrix per waving flag across all its pattern layers. The model
// holds positions and UVs before animation and a face normal (b.yzw).
fn flag_vertex(corner: u32, rect: vec3<f32>, key: u32, data: vec3<u32>) -> Out {
    let at = ((key & 65535u) + corner) * 2u;
    let a = bitcast<vec4<f32>>(block_meshes[at]);
    let b = bitcast<vec4<f32>>(block_meshes[at + 1u]);
    let p = ((key >> 16u) & 0x3fffu) * 2u;
    let pose = mat4x4<f32>(bitcast<vec4<f32>>(block_meshes[p]),
        bitcast<vec4<f32>>(block_meshes[p + 1u]), bitcast<vec4<f32>>(block_meshes[p + 2u]),
        bitcast<vec4<f32>>(block_meshes[p + 3u]));
    let position = (pose * vec4(a.xyz, 1.0)).xyz;
    let n = normalize((pose * vec4(b.yzw, 0.0)).xyz);
    // Match the ordinary flag's signed bytes. GLSL 330 lacks packSnorm4x8.
    let bytes = vec3<u32>(vec3<i32>(sign(n) * floor(abs(n) * 127.0 + 0.5))) & vec3(255u);
    let normal = unpack4x8snorm(bytes.x | (bytes.y << 8u) | (bytes.z << 16u)).xyz;
    let uv = rect.xy + vec2(rect.z, bitcast<f32>(data.x)) * vec2(a.w, b.x);
    let light = vec4(data.z & 255u, (data.z >> 8u) & 255u, 0u, 0u);
    var out = entity_vertex(position, uv, 0u, unorm8x4(data.y), light, vec4(normal, 1.0));
    out.uv_glint = vec4(uv, 0.0, 0.0);
    return out;
}

@vertex fn vs_block_instance(@builtin(vertex_index) corner: u32,
    @location(0) origin: vec3<f32>, @location(1) mesh: u32,
    @location(2) lights: vec3<u32>) -> Out {
    if (mesh & 0x80000000u) != 0u {
        return beacon_vertex(corner, origin, mesh & 0x7fffffffu, lights);
    }
    if (mesh & 0x40000000u) != 0u {
        return flag_vertex(corner, origin, mesh, lights);
    }
    let at = (mesh * 24u + corner) * 2u;
    let a = block_meshes[at];
    let b = block_meshes[at + 1u];
    let face = corner / 4u;
    let packed = lights[face / 2u] >> (16u * (face % 2u));
    let light = vec4(packed & 0xffu, (packed >> 8u) & 0xffu, 0u, 0u);
    let uv = bitcast<vec2<f32>>(vec2(a.w, b.x));
    var out = entity_vertex(bitcast<vec3<f32>>(a.xyz) + origin, uv, 0u, unorm8x4(b.y), light,
        unpack4x8snorm(b.z));
    out.uv_glint = vec4(uv, 0.0, 0.0);
    return out;
}
