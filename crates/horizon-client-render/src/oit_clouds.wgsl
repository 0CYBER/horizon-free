// Improved transparency's cloud stages (`clouds.fsh` under OIT_*), appended to
// entity.wgsl after oit.wgsl. Dedicated vertex shaders skip `entity_vertex`'s
// lightmap fetch, dynamic lights, overlay lookup and unused interpolants:
// clouds are unlit, unshaded (`normal.w == 0`, so `back_color == color`), and
// always bind the opaque white sprite (`horizon/white`).

struct OitCloudTransOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) alpha: f32,
    @location(1) fog_dist: f32,
}
struct OitCloudAccOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) color: vec4<f32>,
    @location(1) fog_dist: f32,
}

struct OitCloudBoundsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) alpha: f32,
}

@vertex fn vs_oit_cloud_bounds(
    @location(0) position: vec3<f32>,
    @location(4) light: vec4<u32>,
) -> OitCloudBoundsOut {
    return OitCloudBoundsOut(
        globals.view_proj * vec4(position + cloud.offset.xyz, 1.0),
        cloud.colors[light.x].a,
    );
}
@vertex fn vs_oit_cloud_transmittance(
    @location(0) position: vec3<f32>,
    @location(4) light: vec4<u32>,
) -> OitCloudTransOut {
    let world = position + cloud.offset.xyz;
    return OitCloudTransOut(
        globals.view_proj * vec4(world, 1.0),
        cloud.colors[light.x].a,
        length(world),
    );
}
@vertex fn vs_oit_cloud_accumulate(
    @location(0) position: vec3<f32>,
    @location(4) light: vec4<u32>,
) -> OitCloudAccOut {
    let world = position + cloud.offset.xyz;
    return OitCloudAccOut(
        globals.view_proj * vec4(world, 1.0),
        cloud.colors[light.x],
        length(world),
    );
}

// No discard: OIT clouds are skipped on the CPU when `cloud_alpha <= 0.0`, so
// `fs_oit_cloud_bounds` keeps hardware Early-Z with `depth_write = true`.
// `.b` carries the nearest device depth (Max blending picks the nearest
// contributor, as terrain stages write it) so the composite's frag_depth
// includes clouds; `.a` carries the depth only for a fully opaque cloud
// (`> OIT_FULLY_OPAQUE_ALPHA`, unfaded alpha as before), which clamps the
// far bound inline in `oit_normalize_depth` and feeds the cull pass.
@fragment fn fs_oit_cloud_bounds(in: OitCloudBoundsOut) -> @location(0) vec4<f32> {
    let linear = oit_linear_depth(in.clip.z);
    let opaque = select(0.0, in.clip.z, in.alpha > OIT_FULLY_OPAQUE_ALPHA);
    return vec4(-linear, linear, in.clip.z, opaque);
}
@fragment fn fs_oit_cloud_transmittance(in: OitCloudTransOut) -> OitCoefficients {
    let faded = 1.0 - linear_fog(in.fog_dist, 0.0, globals.fog_ends.y);
    let alpha = in.alpha * faded;
    return oit_add_transmittance(1.0 - alpha, in.clip.z, in.clip.xy);
}
@fragment fn fs_oit_cloud_accumulate(in: OitCloudAccOut) -> @location(0) vec4<f32> {
    let faded = 1.0 - linear_fog(in.fog_dist, 0.0, globals.fog_ends.y);
    var color = vec4(in.color.rgb, in.color.a * faded);
    if HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 {
        color = vec4(hdr_written(color.rgb, 1.0, globals.hdr_settings), color.a);
    }
    let seen = oit_sample_transmittance(vec2<i32>(in.clip.xy),
        oit_normalize_depth(in.clip.z, in.clip.xy), 1.0 - color.a);
    return vec4(color.rgb * color.a, color.a) * seen;
}
