// Terrain is multisampled before entities, translucency and shader-pack post effects.
// HDR's alpha is a light code, not coverage: it comes from one sample (`kept`) instead of
// averaging codes into a different light tier, as do the depth and the integer surface data.

// The frame holds linear light (`FrameConfiguration::linear_light`): its samples average
// tone-weighted (docs/hdr-passes.md, rule 3), or a sample far above paper white would own the
// edge. Gamma light averages as stored.
override LINEAR: bool = false;

@vertex fn vertex(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let p = vec2(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return vec4(p * 2.0 - 1.0, 0.0, 1.0);
}

@group(0) @binding(0) var seed_color: texture_2d<f32>;
// The world pass's depth: the far depth under the sky, nearer where a mod pipeline wrote depth
// at AfterSky, which the terrain's samples must keep in front of what lies behind it.
@group(0) @binding(1) var seed_depth: texture_2d<f32>;
struct Seed {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}
@fragment fn seed(@builtin(position) p: vec4<f32>) -> Seed {
    let at = vec2<i32>(p.xy);
    return Seed(textureLoad(seed_color, at, 0), textureLoad(seed_depth, at, 0).r);
}

@group(1) @binding(0) var samples: texture_multisampled_2d<f32>;
@group(1) @binding(1) var depths: texture_multisampled_2d<f32>;
@group(1) @binding(2) var surfaces: texture_multisampled_2d<u32>;

fn largest(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b));
}

struct Resolved {
    color: vec4<f32>,
    depth: f32,
    surface: vec4<u32>,
}
// The sample the pixel keeps: the second-nearest of its four depths (reverse-Z, a tie to the
// lower index), so a surface covering half the pixel or more owns it, as the single-sample
// frame's pixel centre would. The nearest one would give an edge touching a single sample the
// whole pixel: water, glass, clouds and entities drawn after the resolve fail their depth test
// there, and thin strips of distant water vanish behind the bank.
fn kept(p: vec2<i32>) -> i32 {
    let d0 = textureLoad(depths, p, 0).r;
    let d1 = textureLoad(depths, p, 1).r;
    let d2 = textureLoad(depths, p, 2).r;
    let d3 = textureLoad(depths, p, 3).r;
    // Each sample's rank, nearest first.
    let r0 = u32(d1 > d0) + u32(d2 > d0) + u32(d3 > d0);
    let r1 = u32(d0 >= d1) + u32(d2 > d1) + u32(d3 > d1);
    let r2 = u32(d0 >= d2) + u32(d1 >= d2) + u32(d3 > d2);
    return select(select(select(3, 2, r2 == 1u), 1, r1 == 1u), 0, r0 == 1u);
}
// Only the built-in terrain pass can leave the sky for us. It clears to
// transparent and writes opaque samples (solid_light), even at depth zero.
// A seeded pass can already contain any alpha, including an HDR mark.
fn covered(p: vec2<i32>, i: i32, sky: vec4<f32>, fill: bool) -> vec4<f32> {
    let terrain = textureLoad(samples, p, i);
    return select(terrain, sky, fill && terrain.a == 0.0);
}
fn resolve(p: vec2<i32>, sky: vec4<f32>, fill: bool) -> Resolved {
    var rgb = vec3(0.0);
    for (var i = 0; i < 4; i++) {
        let c = covered(p, i, sky, fill).rgb;
        rgb += select(c, c / (1.0 + largest(c)), LINEAR);
    }
    rgb *= 0.25;
    if LINEAR {
        // Each weighted sample stays below 1, so their mean does too. Near half float's largest
        // value the inverse can overshoot it, which the target would store as infinity
        // (docs/hdr-passes.md, rule 5).
        rgb = min(rgb / max(1.0 - largest(rgb), 1e-5), vec3(65504.0));
    }
    let chosen = kept(p);
    let depth = textureLoad(depths, p, chosen).r;
    var surface = textureLoad(surfaces, p, chosen);
    if surface.w != 0u {
        surface.w = bitcast<u32>(depth);
    }
    return Resolved(vec4(rgb, covered(p, chosen, sky, fill).a), depth, surface);
}
struct ColorDepth {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}
@fragment fn resolve_color(@builtin(position) p: vec4<f32>) -> ColorDepth {
    let result = resolve(vec2<i32>(p.xy), vec4(0.0), false);
    return ColorDepth(result.color, result.depth);
}
@fragment fn resolve_sky(@builtin(position) p: vec4<f32>) -> ColorDepth {
    let at = vec2<i32>(p.xy);
    let result = resolve(at, textureLoad(seed_color, at, 0), true);
    return ColorDepth(result.color, result.depth);
}
struct ColorDepthSurface {
    @location(0) color: vec4<f32>,
    @location(1) surface: vec4<u32>,
    @builtin(frag_depth) depth: f32,
}
@fragment fn resolve_surface(@builtin(position) p: vec4<f32>) -> ColorDepthSurface {
    let result = resolve(vec2<i32>(p.xy), vec4(0.0), false);
    return ColorDepthSurface(result.color, result.surface, result.depth);
}
