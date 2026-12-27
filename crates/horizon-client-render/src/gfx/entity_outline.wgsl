// The entity_outline post chain (post_effect/entity_outline.json) over the silhouettes of
// the glowing entities, then RenderTarget.blitAndBlendToTexture onto the frame.
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
// BlurConfig.Radius in x, for the two blur passes.
@group(0) @binding(2) var<uniform> blur_config: vec4<f32>;

struct PostOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// screenquad.vsh, with v running down the rows as wgpu's textures do.
@vertex fn vs_quad(@builtin(vertex_index) i: u32) -> PostOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: PostOut;
    out.clip = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2(p.x, 1.0 - p.y);
    return out;
}

fn tap(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(source, source_sampler, uv, 0.0);
}

// entity_sobel.fsh: alpha marks where coverage changes, the colour is the mean of the
// covered texels around.
@fragment fn fs_sobel(in: PostOut) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(source));
    let center = tap(in.uv);
    let left = tap(in.uv - vec2(texel.x, 0.0));
    let right = tap(in.uv + vec2(texel.x, 0.0));
    let up = tap(in.uv - vec2(0.0, texel.y));
    let down = tap(in.uv + vec2(0.0, texel.y));
    let total = clamp(abs(center.a - left.a) + abs(center.a - right.a)
        + abs(center.a - up.a) + abs(center.a - down.a), 0.0, 1.0);
    let color = center.rgb * center.a + left.rgb * left.a + right.rgb * right.a
        + up.rgb * up.a + down.rgb * down.a;
    return vec4(color * 0.2, total);
}

// entity_outline_box_blur.fsh: bilinear taps two texels apart from 0.5 - Radius up to
// Radius and half a tap at Radius; the colour averaged, the alpha summed. At vanilla's
// Radius 2 the taps are at -1.5 and 0.5, half a tap at 2. The average is over the taps
// taken: vanilla divides by Radius + 0.5, which is their weight only at a whole Radius.
fn blur(uv: vec2<f32>, step: vec2<f32>) -> vec4<f32> {
    let radius = blur_config.x;
    var blurred = vec4<f32>(0.0);
    var weight = 0.5;
    for (var a = -radius + 0.5; a <= radius; a += 2.0) {
        blurred += tap(uv + step * a);
        weight += 1.0;
    }
    blurred += tap(uv + step * radius) / 2.0;
    return vec4(blurred.rgb / weight, blurred.a);
}

// BlurDir (1, 0).
@fragment fn fs_blur_x(in: PostOut) -> @location(0) vec4<f32> {
    return blur(in.uv, vec2(1.0 / f32(textureDimensions(source).x), 0.0));
}

// BlurDir (0, 1): up the screen in GL's bottom-up textures, towards row 0 here.
@fragment fn fs_blur_y(in: PostOut) -> @location(0) vec4<f32> {
    return blur(in.uv, vec2(0.0, -1.0 / f32(textureDimensions(source).y)));
}

// blit_screen.fsh, blended by RenderPipelines.ENTITY_OUTLINE_BLIT.
@fragment fn fs_blit(in: PostOut) -> @location(0) vec4<f32> {
    return tap(in.uv);
}
