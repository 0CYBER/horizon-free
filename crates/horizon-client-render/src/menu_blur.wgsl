// Vanilla's post/box_blur.fsh: one direction of a box blur of 2·Radius + 1
// pixels, reading two pixels per linear sample.
struct Blur {
    // InSize (pixels), BlurDir.
    size_dir: vec4<f32>,
    // Radius (a half where half-size blur halves an odd one), unused, unused, unused.
    radius: vec4<f32>,
}
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> blur: Blur;
struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> Out {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: Out;
    out.clip = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2(p.x, 1.0 - p.y);
    return out;
}
@fragment fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let step = blur.size_dir.zw / blur.size_dir.xy;
    let radius = floor(blur.radius.x);
    var blurred = vec4(0.0);
    for (var a = -radius + 0.5; a <= radius; a += 2.0) {
        blurred += textureSampleLevel(src, samp, in.uv + step * a, 0.0);
    }
    blurred += textureSampleLevel(src, samp, in.uv + step * radius, 0.0) / 2.0;
    // The part of a pixel left over, from the next pixel out on each side.
    let rest = blur.radius.x - radius;
    // A whole radius (every full-size blur's) leaves none: its two samples would weigh nothing.
    if rest > 0.0 {
        let edge = step * (radius + 1.0);
        blurred += (textureSampleLevel(src, samp, in.uv + edge, 0.0)
            + textureSampleLevel(src, samp, in.uv - edge, 0.0)) * (rest / 2.0);
    }
    return blurred / (radius + 0.5 + rest);
}

// HudBatch::blur_region: the blurred frame over the frame, inside a rounded rectangle. Here
// size_dir is the frame's size in pixels, the pixels a GUI unit takes, unused.
struct RegionOut {
    @builtin(position) clip: vec4<f32>,
    // From the rectangle's centre, in the GUI units it was drawn in.
    @location(0) offset: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) corner: f32,
    @location(3) opacity: f32,
}
@vertex fn vs_region(@location(0) pos: vec2<f32>, @location(1) offset: vec2<f32>, @location(2) color: vec4<f32>, @location(3) corner: f32, @location(4) half_size: vec2<f32>) -> RegionOut {
    let p = pos * blur.size_dir.z / blur.size_dir.xy;
    var out: RegionOut;
    out.clip = vec4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    out.offset = offset;
    out.half_size = half_size;
    out.corner = corner;
    out.opacity = color.a;
    return out;
}
@fragment fn fs_region(in: RegionOut) -> @location(0) vec4<f32> {
    // The signed distance to the rounded rectangle, softened over one pixel.
    let q = abs(in.offset) - in.half_size + vec2(in.corner);
    let distance = length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - in.corner;
    let pixel = max(length(vec2(dpdx(distance), dpdy(distance))), 1e-5);
    // A square corner keeps its edges hard, as a fill's are.
    let coverage = select(1.0, clamp(0.5 - distance / pixel, 0.0, 1.0), in.corner > 0.0);
    let blurred = textureSampleLevel(src, samp, in.clip.xy / blur.size_dir.xy, 0.0);
    return vec4(blurred.rgb, coverage * in.opacity);
}
