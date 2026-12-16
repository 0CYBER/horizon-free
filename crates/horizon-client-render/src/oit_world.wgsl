// Improved transparency's terrain stages and its screen passes (oit.wgsl
// has the shared maths), appended to terrain.wgsl after oit.wgsl.
// The terrain's translucent layer, once per stage.
fn oit_terrain_color(in: TerrainOut) -> vec4<f32> {
    var color = sprite(in.uv, in.layer & 0x7fffu) * in.color;
    color = mix(globals.fog_color * vec4(1.0, 1.0, 1.0, color.a), color, in.visibility);
    if color.a < OIT_ALPHA_CUTOUT { discard; }
    return color;
}
// Minimal vertex output for stages 1 and 2, which only need clip depth, UV,
// sprite layer, lightmap alpha and chunk visibility (2 locations instead of 5).
struct OitAlphaWire {
    @builtin(position) clip: vec4<f32>,
    // xy: unwrapped UV, z: lightmap alpha, w: chunk visibility.
    @location(0) uv_alpha_vis: vec4<f32>,
    @location(1) @interpolate(flat) layer: u32,
}
fn oit_alpha_vertex(position: vec3<f32>, uv: vec2<f32>, layer: u32,
    light: vec2<u32>, origin: vec3<f32>, w: f32) -> OitAlphaWire {
    let pos = position + origin;
    let clip = fade_depth(globals.view_proj * vec4(pos, 1.0), w);
    var alpha = 1.0;
    if oit.projection.z != 0.0 {
        let block = max(f32(light.y), dynamic_block_light(pos));
        alpha = sample_lightmap(f32(light.x) / 16.0, block / 16.0).a;
    }
    const CHUNK_FULLY_VISIBLE_RANGE: f32 = 16.0;
    let vis = instance_visibility(w);
    var visibility = 1.0;
    if vis < 1.0 {
        visibility = mix(1.0, vis,
            clamp((length(pos) - CHUNK_FULLY_VISIBLE_RANGE) / CHUNK_FULLY_VISIBLE_RANGE, 0.0, 1.0));
    }
    return OitAlphaWire(clip, vec4(uv, alpha, visibility), layer & 0x7fffu);
}
@vertex fn vs_terrain_oit_alpha(
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(4) light: vec2<u32>,
    @location(5) origin: vec4<f32>) -> OitAlphaWire {
    return oit_alpha_vertex(position, terrain_uv(uv, origin.w), layer, light, origin.xyz, origin.w);
}
@vertex fn vs_terrain_flat_oit_alpha(
    @builtin(vertex_index) vertex: u32,
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(4) light: vec2<u32>
) -> OitAlphaWire {
    let origin = slot_origins[block_slots[vertex >> 6u]];
    return oit_alpha_vertex(position, terrain_uv(uv, origin.w), layer, light, origin.xyz, origin.w);
}
// Alpha-only path for stages 1 and 2, which never read RGB.
fn oit_terrain_alpha(in: OitAlphaWire) -> f32 {
    let raw_a = sprite(in.uv_alpha_vis.xy, in.layer).a * in.uv_alpha_vis.z;
    let alpha = mix(globals.fog_color.a * raw_a, raw_a, in.uv_alpha_vis.w);
    if alpha < OIT_ALPHA_CUTOUT { discard; }
    return alpha;
}
// Stage 1: signed far/opaque depth and nearest depth, combined by max blending.
@fragment fn fs_oit_bounds(in: OitAlphaWire) -> @location(0) vec2<f32> {
    return oit_encode_bounds(oit_terrain_alpha(in), in.clip.z);
}
// Stage 2.
@fragment fn fs_oit_transmittance(in: OitAlphaWire) -> OitCoefficients {
    let alpha = oit_terrain_alpha(in);
    return oit_add_transmittance(1.0 - alpha, in.clip.z, in.clip.xy);
}
// Stage 3: premultiplied colour, weighted by the transmittance in front.
@fragment fn fs_oit_accumulate(wire: TerrainWire) -> @location(0) vec4<f32> {
    let in = from_wire(wire);
    let color = oit_terrain_color(in);
    let seen = oit_sample_transmittance(vec2<i32>(in.clip.xy),
        oit_normalize_depth(in.clip.z, in.clip.xy), 1.0 - color.a);
    let weighted = vec4(color.rgb * color.a, color.a) * seen;
    let f = max(linear_fog(in.spherical, globals.fog.x, globals.fog.y),
                linear_fog(in.cylindrical, globals.fog.z, globals.fog.w));
    // The fog colour is premultiplied by the same weight.
    let rgb = mix(weighted.rgb, globals.fog_color.rgb * weighted.a, f * globals.fog_color.a);
    if HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 {
        // Convert the surface before weighting: the light behind it is never its own.
        let fogged = mix(color.rgb, globals.fog_color.rgb, f * globals.fog_color.a);
        return vec4(hdr_written(fogged, 1.0, globals.hdr_settings) * weighted.a, weighted.a);
    }
    return vec4(rgb, weighted.a);
}

struct OitFragment {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}
// After the bounds stage: a fully opaque fragment hides what is behind it, so
// its depth goes into the depth buffer. The far bound clamp happens inline in
// `oit_normalize_depth`, so this pass is depth-only and discards pixels with
// no opaque translucent fragment.
@fragment fn fs_oit_cull(@builtin(position) pos: vec4<f32>) -> @builtin(frag_depth) f32 {
    let b = textureLoad(oit_bounds, vec2<i32>(pos.xy), 0);
    // The later stages test GreaterEqual against this depth, so the opaque fragment itself must still
    // pass: Metal's `position.z` can differ from the rasterizer's depth by an ulp, which dropped
    // random pixels of an opaque body. A few ulps farther (a positive float's bits minus one is
    // the next smaller value) keeps it, and culls anything behind it by a visible distance.
    if b.r <= 0.0 { discard; }
    return bitcast<f32>(bitcast<u32>(b.r) - 4u);
}
// Horizon: where the bounds stage kept no see-through fragment, the nearest depth, so the
// weather's later stages fail the depth test there instead of shading and discarding.
@fragment fn fs_oit_empty(@builtin(position) pos: vec4<f32>) -> @builtin(frag_depth) f32 {
    if textureLoad(oit_bounds, vec2<i32>(pos.xy), 0).g != 0.0 { discard; }
    return 1.0;
}
// The sum over the world, renormalized to the coverage the transform gives.
@fragment fn fs_oit_composite(@builtin(position) pos: vec4<f32>) -> OitFragment {
    let p = vec2<i32>(pos.xy);
    let accumulated = textureLoad(oit_accumulated, p, 0);
    // Any non-additive fragment with alpha >= 0.01 writes accumulated.a >= 1e-6 (> f16 subnormal
    // minimum), so zero accumulation means zero coverage: skip coeff0, coeff1 and bounds loads.
    if accumulated.a == 0.0 && dot(accumulated.rgb, vec3(1.0)) < 0.00001 { discard; }
    // Closed-form evaluation of `oit_sample_transmittance(p, 100000.0, 1.0)`:
    // at far depth (`bin_b = 7`, `blend = 1.0`, `current = 0.0`), the Haar sum
    // depends only on `c0.x + 2.0 * c1.w + sqrt(2) * c0.w + c0.y`.
    var seen = 1.0;
    if accumulated.a > 0.0 {
        let a = textureLoad(oit_coeff0, p, 0);
        if a.x != 0.0 {
            if a.y == 0.0 {
                // Single-layer pixel (normalized depth 0): `a.w == 0` and `b.w == 0`,
                // so skip loading `oit_coeff1`.
                seen = oit_transmittance(a.x);
            } else {
                let b = textureLoad(oit_coeff1, p, 0);
                seen = oit_transmittance(a.x + 2.0 * b.w + OIT_WAVELET_HEIGHT_1 * a.w + a.y);
            }
        }
    }
    let coverage = 1.0 - select(seen, 0.0, seen < OIT_FULLY_OPAQUE_TRANSMITTANCE);
    // Additive surfaces add light but no coverage.
    if coverage < 0.00001 && dot(accumulated.rgb, vec3(1.0)) < 0.00001 { discard; }
    let scale = select(1.0, coverage / accumulated.a, accumulated.a > 0.00001);
    return OitFragment(vec4(accumulated.rgb * scale, coverage), textureLoad(oit_bounds, p, 0).g);
}
