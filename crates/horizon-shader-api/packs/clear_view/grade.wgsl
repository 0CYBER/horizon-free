// The whole look in one pass that reads nothing but the pixel it draws. Light above white passes
// through untouched, so Horizon's own curve still maps it to an HDR display.
override strength: f32 = 1.0;
override tone: f32 = 1.0;
override contrast: f32 = 0.1;
override vibrance: f32 = 0.25;
override warmth: f32 = 0.3;
override vignette: f32 = 0.2;

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn post(input: PostInput) -> vec4<f32> {
    let light = max(input.color.rgb, vec3<f32>(0.0));
    let over = max(light - 1.0, vec3<f32>(0.0));
    // Display values: contrast and saturation are judged by eye, not by light.
    var g = pow(min(light, vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
    // Tone: a shoulder that lifts the middle and eases into white (0 and 1 stay), then contrast.
    g = mix(g, g * 1.15 / (1.0 + 0.15 * g), tone);
    g = mix(g, g * g * (3.0 - 2.0 * g), contrast);
    let y = luminance(g);
    // Pale colours gain the most.
    let chroma = max(g.r, max(g.g, g.b)) - min(g.r, min(g.g, g.b));
    g = mix(vec3<f32>(y), g, 1.0 + vibrance * (1.0 - chroma));
    let tint = mix(vec3<f32>(0.94, 0.99, 1.06), vec3<f32>(1.04, 1.0, 0.94), y);
    g *= mix(vec3<f32>(1.0), tint, warmth);
    let aspect = vec2<f32>(frame.resolution.x / frame.resolution.y, 1.0);
    let edge = length((input.uv - 0.5) * aspect) / length(aspect * 0.5);
    g *= 1.0 - smoothstep(0.5, 1.1, edge) * vignette * 0.5;
    let graded = pow(max(g, vec3<f32>(0.0)), vec3<f32>(2.2)) + over;
    return vec4<f32>(mix(light, graded, strength), 1.0);
}
