// The same entity atlas and face rotations as end_sky::vertices. Intersect
// the ray with the unit cube, then undo the selected face's rotation.
@group(0) @binding(1) var horizon_sky_atlas: texture_2d<f32>;
@group(0) @binding(2) var horizon_sky_sampler: sampler;

fn horizon_sky_input_color(d: vec3f) -> vec3f {
    if horizon_sky_globals.colored_count.w == 0u {
        return horizon_sky_sky_along_ray(d);
    }
    let rect = horizon_sky_globals.end_portal_sprites[0];
    if any(rect.zw <= vec2f(0.0)) {
        return horizon_sky_globals.fog_color.rgb;
    }
    let a = abs(d);
    let p = d / max(a.x, max(a.y, a.z));
    var face = vec2f(p.x, -sign(d.y) * p.z);
    if a.z > max(a.x, a.y) {
        face = vec2f(p.x, sign(d.z) * p.y);
    } else if a.x > a.y {
        face = vec2f(sign(d.x) * p.y, p.z);
    }
    let uv = rect.xy + fract(face * 8.0) * rect.zw;
    return textureSampleLevel(horizon_sky_atlas, horizon_sky_sampler, uv, 0.0).rgb * (40.0 / 255.0);
}
