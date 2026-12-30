// Terrain, sky and outline shaders, ported from the pinned vanilla
// terrain.vsh/fsh, fog.glsl and sample_lightmap.glsl.
struct Globals {
    view_proj: mat4x4<f32>,
    fog_color: vec4<f32>,
    // environmental start/end, render-distance start/end
    fog: vec4<f32>,
    sky_color: vec4<f32>,
    // x: sky darkening, y: game time, z: aspect, w: tan(fov/2)
    misc: vec4<f32>,
    inverse_view: mat4x4<f32>,
    sunrise: vec4<f32>,
    // xyz: sun direction, w: star brightness
    sun: vec4<f32>,
    // x: sky fog end, y: cloud fog end, z: dark disc flag
    fog_ends: vec4<f32>,
    // Atlas rects (u0, v0, width, height) of end_sky.png and end_portal.png.
    end_portal_sprites: array<vec4<f32>, 2>,
    // x: vanilla's GameTime ((game time % 24000 + partial tick) / 24000), z: how many
    // dynamic_lights are set
    time: vec4<f32>,
    // Atlas rect of the current destroy stage (read by entity.wgsl).
    crumbling_sprite: vec4<f32>,
    outline_params: vec4<f32>,
    // Horizon Extras' dynamic lights: camera-relative position and level (dynamic_light.rs).
    dynamic_lights: array<vec4<f32>, 16>,
    colored_lights: array<vec4<f32>, 32>,
    colored_count: vec4<u32>,
    emissive_layers: array<vec4<u32>, 128>,
    emissive_count: vec4<u32>,
    // The sunrise fan's 16 triangles (gfx/sunrise_fan.rs): xyz the apex weight's normal, w the
    // triangle's volume with the camera; then each rim vertex's normal against the apex.
    sunrise_fan: array<vec4<f32>, 32>,
    // x: Options.textureFiltering (0 none, 1 RGSS, 2 anisotropic), y: the sprite arrays' width
    // in texels (vanilla's TextureSize), z: the mip level at which a sprite is one texel when
    // the views reach it, else 0 (`rotated_grid`), w: log2(y) for `rotated_grid` and `sample_nearest`.
    filtering: vec4<f32>,
    // HDR output: z 1 with it on, which nothing here reads; w: apply the no-pack HDR gain;
    // HDR_WRITE_LIGHT independently keeps float alpha as coverage. y is unused.
    // x: not HDR's: the sprite sampler's anisotropy (1 unless Texture Filtering is Anisotropic).
    hdr_light: vec4<f32>,
    // What `hdr_written` reads (hdr_light.wgsl): the display's headroom, the look and debug.
    hdr_settings: vec4<f32>,
    // The view's eye, camera-relative: zero but in a mod's world view. w: how far a merged quad's
    // corners stand out of it (`merged_position`), in blocks per block of distance from that eye.
    view_origin: vec4<f32>,
    // A mod's world view's own, zero outside one (gfx/world_views.rs's `ViewCamera`): x -1 when
    // mirrored (its screen runs right to left), else 1; y the clip-space depth its clip plane's
    // entities come forward (`fs_entity_clipped`), 0 without one; z 1 with a clip plane.
    world_view: vec4<f32>,
    // The world warp (gfx/world_warp.rs `WorldWarp::uniform`): [0].x 1 with one, [1] its
    // parameters.
    world_warp: array<vec4<f32>, 2>,
}
@group(0) @binding(0) var<uniform> globals: Globals;
// The world warp (gfx/world_warp.rs, `Globals.world_warp`): the bend a mod gives every
// camera-relative world position before the projection. Without one the position comes
// back as it is.
fn world_warp_point(p: vec3<f32>) -> vec3<f32> {
    return horizon_warp(p, globals.world_warp);
}
@group(0) @binding(1) var sprites: texture_2d_array<f32>;
@group(0) @binding(2) var sprite_sampler: sampler;
@group(0) @binding(3) var lightmap: texture_2d<f32>;
@group(0) @binding(4) var lightmap_sampler: sampler;
// Layers past the first array's SPRITE_SPLIT (2048, gfx.rs): mods' sprites.
@group(0) @binding(5) var sprites_1: texture_2d_array<f32>;
@group(0) @binding(6) var sprites_2: texture_2d_array<f32>;
@group(0) @binding(7) var sprites_3: texture_2d_array<f32>;
@group(0) @binding(8) var sprites_4: texture_2d_array<f32>;
@group(0) @binding(9) var sprites_5: texture_2d_array<f32>;
@group(0) @binding(10) var sprites_6: texture_2d_array<f32>;
@group(0) @binding(11) var sprites_7: texture_2d_array<f32>;
// Per block sprite (x the layer in its array, y the array), the brightness its
// pixels must reach to shine in HDR output: r where the bright parts shine, g
// where all of it does (gfx/hdr_stats.rs, measured from the sprite itself).
@group(0) @binding(12) var emission_thresholds: texture_2d<f32>;
// How many sprite arrays hold layers (a pipeline constant): 1 for vanilla,
// which then samples exactly as before.
override SPRITE_ARRAYS: u32 = 1u;
override SPRITE_SPLIT: u32 = 2048u;
// Whether the solid shaders carry HDR output's lighting (a pipeline constant): the
// renderer builds its solid terrain without it for the frames HDR is off, since even a
// branch never taken costs Apple GPUs ~15% of a solid pixel's time (gfx.rs's
// `SolidPipeline`).
override HDR_LIGHTING: bool = true;
// Whether the vertex shaders look for emissive overlays: OpenGL's go without until a pack or a
// mod has some, since old Intel drivers run the loop very slowly even with an empty table
// (native_emissive.rs's `wanted`).
override EMISSIVE_LAYERS: bool = true;
// A sprite sampled with the given gradients, from whichever array holds its layer.
fn sprite_grad(uv: vec2<f32>, layer: u32, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    let l = i32(layer % SPRITE_SPLIT);
    if SPRITE_ARRAYS == 1u {
        return textureSampleGrad(sprites, sprite_sampler, uv, l, dx, dy);
    }
    switch layer / SPRITE_SPLIT {
        case 0u: { return textureSampleGrad(sprites, sprite_sampler, uv, l, dx, dy); }
        case 1u: { return textureSampleGrad(sprites_1, sprite_sampler, uv, l, dx, dy); }
        case 2u: { return textureSampleGrad(sprites_2, sprite_sampler, uv, l, dx, dy); }
        case 3u: { return textureSampleGrad(sprites_3, sprite_sampler, uv, l, dx, dy); }
        case 4u: { return textureSampleGrad(sprites_4, sprite_sampler, uv, l, dx, dy); }
        case 5u: { return textureSampleGrad(sprites_5, sprite_sampler, uv, l, dx, dy); }
        case 6u: { return textureSampleGrad(sprites_6, sprite_sampler, uv, l, dx, dy); }
        default: { return textureSampleGrad(sprites_7, sprite_sampler, uv, l, dx, dy); }
    }
}
// The same at an explicit mip level.
fn sprite_level(uv: vec2<f32>, layer: u32, lod: f32) -> vec4<f32> {
    let l = i32(layer % SPRITE_SPLIT);
    if SPRITE_ARRAYS == 1u {
        return textureSampleLevel(sprites, sprite_sampler, uv, l, lod);
    }
    switch layer / SPRITE_SPLIT {
        case 0u: { return textureSampleLevel(sprites, sprite_sampler, uv, l, lod); }
        case 1u: { return textureSampleLevel(sprites_1, sprite_sampler, uv, l, lod); }
        case 2u: { return textureSampleLevel(sprites_2, sprite_sampler, uv, l, lod); }
        case 3u: { return textureSampleLevel(sprites_3, sprite_sampler, uv, l, lod); }
        case 4u: { return textureSampleLevel(sprites_4, sprite_sampler, uv, l, lod); }
        case 5u: { return textureSampleLevel(sprites_5, sprite_sampler, uv, l, lod); }
        case 6u: { return textureSampleLevel(sprites_6, sprite_sampler, uv, l, lod); }
        default: { return textureSampleLevel(sprites_7, sprite_sampler, uv, l, lod); }
    }
}
// Snap a sprite UV in [0, 1] so texels stay crisp when magnified and blend across one screen
// pixel where two meet (texture_sampling.glsl's sampleNearest).
fn snap_nearest_uv(uv: vec2<f32>, pixel: vec2<f32>, texel_screen: vec2<f32>) -> vec2<f32> {
    let texel_coords = uv * globals.filtering.y;
    let center = round(texel_coords) - 0.5;
    var offset = texel_coords - center;
    offset = (offset - 0.5) * pixel / max(texel_screen, vec2(1e-12)) + 0.5;
    offset = clamp(offset, vec2(0.0), vec2(1.0));
    return (center + offset) * pixel;
}
// texture_sampling.glsl's sampleNearest: the sprite's texels stay square pixels, blending only
// across the one screen pixel where two meet, so a linear (and anisotropic) sampler keeps them crisp.
// `tiled`: a distant tile's face takes its sprite again per block, so its gradients span many
// sprites while `uv` stays inside one (see `tile_uv` below).
fn sample_nearest(uv: vec2<f32>, layer: u32, pixel: vec2<f32>, du: vec2<f32>, dv: vec2<f32>,
                  texel_screen: vec2<f32>, tiled: bool) -> vec4<f32> {
    let at = snap_nearest_uv(uv, pixel, texel_screen);
    if tiled {
        // An anisotropic sampler lays its taps along those gradients, past the sprite's edge,
        // where the clamped sampler reads that edge texel again: long streaks on the far tiles.
        // Instead, filter explicitly along the major axis and wrap each tap inside the sprite
        // with `fract` so grazing distant terrain keeps its texture detail without edge streaks.
        let du_sq = dot(du, du);
        let dv_sq = dot(dv, dv);
        let max_sq = max(du_sq, dv_sq);
        let min_sq = min(du_sq, dv_sq);
        let iso_lod = max(0.0, 0.5 * log2(max(max_sq, 1e-36)) + globals.filtering.w);
        // The player's Max Anisotropy, at most 8 taps.
        let max_aniso = min(globals.hdr_light.x, 8.0);
        // Keep a single tap on None/RGSS, near-isotropic faces (1.25^2 = 1.5625), and mip 0.
        if max_aniso <= 1.0 || iso_lod <= 0.0 || max_sq <= min_sq * 1.5625 {
            return sprite_level(at, layer, iso_lod);
        }
        let ratio = sqrt(max_sq / max(min_sq, 1e-36));
        let eff_min_sq = max(min_sq, max_sq / (max_aniso * max_aniso));
        let lod = max(0.0, 0.5 * log2(max(eff_min_sq, 1e-36)) + globals.filtering.w);
        let single = globals.filtering.z;
        if single > 0.0 && floor(lod) >= single {
            return sprite_level(at, layer, floor(lod));
        }
        let taps = u32(clamp(round(ratio), 2.0, max_aniso));
        let major = select(dv, du, du_sq >= dv_sq);
        let inv_taps = 1.0 / f32(taps);
        var sum = vec4(0.0);
        for (var i = 0u; i < taps; i++) {
            let t = (f32(i) + 0.5) * inv_taps - 0.5;
            let tap_uv = snap_nearest_uv(fract(uv + major * t), pixel, texel_screen);
            sum += sprite_level(tap_uv, layer, lod);
        }
        return sum * inv_taps;
    }
    return sprite_grad(at, layer, du, dv);
}
// sampleRGSS: four rotated-grid samples of the two nearest mip levels, faded in as the texels
// shrink below two screen pixels, over sample_nearest.
fn sample_rgss(uv: vec2<f32>, layer: u32, pixel: vec2<f32>, du: vec2<f32>, dv: vec2<f32>,
               sq: vec2<f32>, tiled: bool) -> vec4<f32> {
    let max_sq = max(sq.x, sq.y);
    let min_pixel = pixel.x;
    let min_sq = min_pixel * min_pixel;
    // Only the side of the mix that has weight is sampled: near texels (blend 0) take
    // sample_nearest's one tap alone, far ones (blend 1) the rotated grid alone, skipping
    // both `sqrt(sq)` ops and `smoothstep` outside the narrow (min_pixel, 2*min_pixel) band.
    if max_sq <= min_sq {
        return sample_nearest(uv, layer, pixel, du, dv, sqrt(sq), tiled);
    }
    let rgss = rotated_grid(uv, layer, pixel, du, dv);
    if max_sq >= 4.0 * min_sq {
        return rgss;
    }
    let texel_screen = sqrt(sq);
    let blend = smoothstep(min_pixel, min_pixel * 2.0, max(texel_screen.x, texel_screen.y));
    return mix(sample_nearest(uv, layer, pixel, du, dv, texel_screen, tiled), rgss, blend);
}
fn rotated_grid(uv: vec2<f32>, layer: u32, pixel: vec2<f32>, du: vec2<f32>,
                dv: vec2<f32>) -> vec4<f32> {
    // log2(sqrt(length(du) * length(dv)) / (1 / sprite_size))
    // = 0.25 * log2(dot(du, du) * dot(dv, dv)) + log2(sprite_size).
    // 1e-36 is a normal f32 (> FLT_MIN) so FTZ GPUs never flush it to 0 before `log2`.
    let area_sq = dot(du, du) * dot(dv, dv);
    let exact = max(0.0, 0.25 * log2(max(area_sq, 1e-36)) + globals.filtering.w);
    // From this level on the sprite is a single texel (0: the views stop before one is), and
    // the sampler clamps any level past it to it: there every tap reads the same value, so
    // one tap gives the four's mean. Distant tiles sit there.
    let single = globals.filtering.z;
    if single > 0.0 && floor(exact) >= single {
        return sprite_level(uv, layer, floor(exact));
    }
    // sampleRGSS takes each of the four taps at the two mip levels around `exact` and mixes them
    // by fract(exact). The sprite sampler's mip filter is linear, so a tap at the fractional
    // level is that mix: four texture instructions where the shader mix took eight.
    let d0 = vec2(0.125, 0.375) * pixel;
    let d1 = vec2(0.375, -0.125) * pixel;
    let sum = sprite_level(uv + d0, layer, exact)
        + sprite_level(uv - d0, layer, exact)
        + sprite_level(uv + d1, layer, exact)
        + sprite_level(uv - d1, layer, exact);
    return sum * 0.25;
}
// Distant terrain tiles (lod/mesh.rs) count their UVs in blocks past 1: each block takes the
// sprite again, as separate faces would under the clamped sampler. Sprite UVs in [0, 1] stay.
fn tile_uv(uv: vec2<f32>) -> vec2<f32> {
    return uv - max(ceil(uv) - 1.0, vec2(0.0));
}
fn sprite(tiled: vec2<f32>, layer: u32) -> vec4<f32> {
    // The gradients come from the unwrapped UV, so the mip level holds across block seams.
    return sprite_at(tiled, layer, dpdx(tiled), dpdy(tiled));
}
// `sprite` with the unwrapped UV's screen gradients given: the visibility buffer's resolve
// (visbuffer.wgsl) works them out from the quad, as its neighbours may be other quads.
fn sprite_at(tiled: vec2<f32>, layer: u32, du: vec2<f32>, dv: vec2<f32>) -> vec4<f32> {
    // terrain.fsh's two sampling paths: sampleRGSS for RGSS, sampleNearest otherwise.
    let uv = tile_uv(tiled);
    // The wrap shifts a face's UVs by whole blocks, so half of one tells a tile's face from a
    // block's (whose UVs stay inside its sprite).
    let tiled_face = any(tiled - uv >= vec2(0.5));
    let pixel = vec2(1.0 / globals.filtering.y);
    let sq = du * du + dv * dv;
    if u32(globals.filtering.x) == 1u {
        return sample_rgss(uv, layer, pixel, du, dv, sq, tiled_face);
    }
    return sample_nearest(uv, layer, pixel, du, dv, sqrt(sq), tiled_face);
}

// The terrain stages' values, as the code reads them. What crosses from the vertex stage to the
// fragment stage is `TerrainWire`: the same values in fewer interpolant locations.
struct TerrainOut {
    clip: vec4<f32>,
    uv: vec2<f32>,
    layer: u32,
    color: vec4<f32>,
    spherical: f32,
    cylindrical: f32,
    // How the face shines in HDR output (mesher.rs's `TIER_BITS`): 0 not
    // at all, 1 to 4 the tier with its bright parts, 5 to 8 the tier all over.
    emission: u32,
    fade: u32,
    // A distant tile's tile-relative position, for its fade (`faded`).
    local: vec3<f32>,
    // terrain.vsh's chunkVisibility: the section's fade-in, from 16 blocks out.
    visibility: f32,
    // The camera-relative height, for the water mirror's cut at the plane.
    height: f32,
    emissive_layer: u32,
}
// `TerrainOut` in 5 interpolant locations instead of 11. A GPU's vertex stage pays for each
// location it exports (AMD's parameter cache gives one a whole slot, however few of its four
// components are used): on an RX 580 the 12 cost 3.2 ns per quad and these 5 cost 1.6. Every
// component is still interpolated on its own (and the integers stay flat), so each pixel gets
// the very values the separate locations gave it.
struct TerrainWire {
    @builtin(position) clip: vec4<f32>,
    // The colour.
    @location(0) a: vec4<f32>,
    // `local` and `visibility`.
    @location(1) b: vec4<f32>,
    // `uv`, `spherical` and `cylindrical`.
    @location(2) c: vec4<f32>,
    // `height` (read only by `fs_solid_mirror`, so other fragment shaders can drop this location).
    @location(3) d: f32,
    // `layer`, `emission`, `fade` and `emissive_layer`.
    @location(4) @interpolate(flat) e: vec4<u32>,
}
// Construct both stage records directly. Naga decorates their fields with Offset,
// forbidden on function-local variables in SPIR-V 1.5+ (gfx-rs/wgpu#7696).
fn to_wire(o: TerrainOut) -> TerrainWire {
    return TerrainWire(o.clip, o.color, vec4(o.local, o.visibility),
        vec4(o.uv, o.spherical, o.cylindrical), o.height,
        vec4(o.layer, o.emission, o.fade, o.emissive_layer));
}
fn from_wire(w: TerrainWire) -> TerrainOut {
    return TerrainOut(w.clip, w.c.xy, w.e.x, w.a, w.c.z, w.c.w, w.e.y, w.e.z,
        w.b.xyz, w.b.w, w.d, w.e.w);
}
// Whether a fading tile or section leaves this pixel out (gfx/lod.rs's
// `fade_code`, `fade_out_code`). It fades in, or out, chunk by chunk: each
// column of its own grid (`local`, the tile-relative position: 16 blocks,
// 2^level for coarse tiles) starts in turn over the first half of the fade
// and fades over the second, as a 4x4 ordered pattern in the face's plane,
// its unit the power of two of a block nearest 1.5 pixels, so it stays on
// the terrain as the camera moves. `dx` and `dy`: `local`'s screen
// derivatives.
fn faded(code: u32, local: vec3<f32>, dx: vec3<f32>, dy: vec3<f32>) -> bool {
    if code == 0u { return false; }
    // Sixty-fourths of the fade: 1 to 63 fading in, 65 to 128 fading out.
    let step = (code - 1u) % 129u;
    let out = step >= 64u;
    // The fade spans half the timeline. In 1/1024 units of visibility,
    // each step advances 32 units and the cell's start offset is exact.
    let progress = select(step, step - 64u, out) * 32u;
    let size = exp2(f32(max((code - 1u) / 129u, 4u)));
    let cell = bitcast<vec2<u32>>(vec2<i32>(floor(local.xz / size)));
    var h = cell.x * 73856093u ^ cell.y * 19349663u;
    h = (h ^ (h >> 13u)) * 0x5bd1e995u;
    let start = (h ^ (h >> 15u)) & 1023u;
    let ramp = i32(progress) - i32(start);
    let shown = select(ramp, 1024 - ramp, out);
    // Bayer thresholds are 32, 96, ..., 992. Outside this transition
    // the whole cell agrees, even without clamping shown to [0, 1024].
    if shown <= 32 || shown > 992 { return shown <= 32; }
    let n = abs(cross(dx, dy));
    var plane = local.xy;
    if n.x >= n.y && n.x >= n.z {
        plane = local.yz;
    } else if n.y >= n.z {
        plane = local.xz;
    }
    let pixel = max(length(dx), length(dy));
    let unit = exp2(ceil(log2(max(pixel * 1.5, 1.0 / 16.0))));
    let p = vec2<u32>(bitcast<vec2<u32>>(vec2<i32>(floor(plane / unit)))) & vec2(3u);
    // The 4x4 Bayer matrix by rows, 0 8 2 10, 12 4 14 6, 3 11 1 9, 15 7 13 5: four bits each,
    // two rows a word (a constant array indexed by the pixel would be a private array, which
    // Adreno's Vulkan compiler, build 0676.41, fails to link).
    let rows = select(0x6e4ca280u, 0x5d7f91b3u, p.y >= 2u);
    let bayer = (rows >> (((p.y & 1u) * 4u + p.x) * 4u)) & 0xfu;
    return i32(bayer * 64u + 32u) >= shown;
}
// A fading tile or section is drawn a hair toward the camera (depth is
// reversed: nearer is larger), the newer the more, so it wins where it draws
// over the solid tiles it replaces. Distant tiles go back by 0.2% of their
// distance, so near chunks win over tiles still under them (gfx/lod.rs's
// `previous`, columns not complete yet): near water lies a little below a
// tile's (vanilla's fluid corner heights), and under a smaller step the
// tile's drew over it, two waters, opaque. A tile's UV step is 1/32, a
// section's 1/32768 (`terrain_uv`).
fn fade_depth(clip: vec4<f32>, w: f32) -> vec4<f32> {
    let code = fade_code(w);
    let tile = instance_step(w) > 0.001;
    var scale = select(1.0, 1.0 - 2e-3, tile);
    // Backing tiles can share a plane with an already visible child.
    // Separate levels in reverse Z. Incoming fades already move forward.
    if tile {
        if code == 0u {
            scale -= 8e-6 * f32(bitcast<u32>(w) & 31u);
        } else if (code - 1u) % 129u >= 64u {
            scale -= 8e-6 * f32((code - 1u) / 129u);
        }
    }
    if code != 0u && (code - 1u) % 129u < 64u {
        scale *= 1.0 + 5e-6 * f32(64u - (code - 1u) % 129u);
    } else if code != 0u && !tile {
        // A section leaving (gfx/lod.rs's `HELD`, `fade_out_code`) goes 2% of
        // its distance toward the camera: far terrain's coarser blocks stand a
        // little out of the real ones, and the tile coming in under it hid it
        // at once, before its fade.
        scale *= 1.02;
    }
    // A world view's clip plane is its near plane, `z = w` (gfx/world_views.rs's `near_plane_on`):
    // there the offset scales the depth in front of the plane, `w - z`, which keeps the plane
    // where it is.
    if globals.world_view.z != 0.0 {
        return vec4(clip.xy, clip.w - (clip.w - clip.z) / scale, clip.w);
    }
    return vec4(clip.xy, clip.z * scale, clip.w);
}
// Horizon Extras' dynamic lights (dynamic_light.rs): the block light, in the vertex's units
// (16 per level), a vertex at camera-relative `pos` gets from the frame's light sources, one
// level less per block. time.z of them are set: none when the extra is off, so no loop runs.
fn dynamic_block_light(pos: vec3<f32>) -> f32 {
    let count = min(u32(globals.time.z), 16u);
    var level = 0.0;
    for (var i = 0u; i < count; i++) {
        let l = globals.dynamic_lights[i];
        level = max(level, l.w - distance(pos, l.xyz));
    }
    return level * 16.0;
}
fn native_colored_light(pos: vec3<f32>) -> vec3<f32> {
    var rgb = vec3(0.0);
    for (var i = 0u; i < min(globals.colored_count.x, 16u); i++) {
        let at = globals.colored_lights[i * 2u];
        let color = globals.colored_lights[i * 2u + 1u];
        rgb += color.rgb * max(0.0, 1.0 - distance(pos, at.xyz) / at.w) * color.a;
    }
    return min(rgb, vec3(1.0));
}
// `sky` and `block` are light levels, 0 to 15.
fn sample_lightmap(sky: f32, block: f32) -> vec4<f32> {
    let uv = vec2(block, sky) * 16.0;
    return textureSampleLevel(lightmap, lightmap_sampler,
        clamp(uv / 256.0 + 0.5 / 16.0, vec2(0.5 / 16.0), vec2(15.5 / 16.0)), 0.0);
}
// mesher.rs's TerrainVertex holds the UV in fixed point; the instance's
// origin.w is the step: 1/32768 per unit for sections (a power of two on an
// integer below 2^24, so it decodes exactly), 1/32 per block for distant
// terrain tiles (TerrainVertex::tiled). A fading tile negates it past its
// dither code (gfx/lod.rs's `instance`): the step is the fraction either way.
fn terrain_uv(packed: vec2<u32>, w: f32) -> vec2<f32> {
    return vec2<f32>(packed) * instance_step(w);
}
// A whole section's step (a power of two) carries its fade-in in the mantissa's 23 bits, as
// `1 - visibility` (gfx.rs's `section_instance`): masked off, the step; the rest is
// `RenderSection.getVisibility`. A fading one (negative) is fully visible.
fn instance_step(w: f32) -> f32 {
    if w > 0.0 {
        return bitcast<f32>(bitcast<u32>(w) & 0xff800000u);
    }
    return fract(abs(w));
}
fn instance_visibility(w: f32) -> f32 {
    // Only sections store visibility. A whole tile may encode its level.
    if w > 0.0 && w < 0.001 {
        return 1.0 - f32(bitcast<u32>(w) & 0x7fffffu) / 8388608.0;
    }
    return 1.0;
}
// A fading distant tile's dither code (gfx/lod.rs's `fade_code`), 0 when whole.
fn fade_code(w: f32) -> u32 {
    return u32(floor(max(-w, 0.0)));
}
@vertex fn vs_terrain(
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>,
    @location(5) origin: vec4<f32>) -> TerrainWire {
    return to_wire(terrain_vertex(position, terrain_uv(uv, origin.w), layer, color, light, origin.xyz,
        origin.w));
}
// Flat section draws (gfx/flat.rs): one draw per arena page over the frame's
// index list. A section's vertices fill whole 64-vertex blocks of its page:
// the block gives its resident slot, the slot its camera-relative origin.
@group(1) @binding(0) var<storage, read> block_slots: array<u32>;
@group(1) @binding(1) var<storage, read> slot_origins: array<vec4<f32>>;
// Solid terrain draws in two passes, each over its own part of every mesh's quads
// (`mesher::Part`): first the quads with no cutout that are not fading, through
// `fs_opaque`, which never discards, so a tiled GPU (Apple's) keeps hiding the pixels
// behind them; then the rest through `fs_solid`. One discard anywhere in a pipeline's shader turned that hiding off for
// all the terrain it drew. The draw lists give each pass only its own part; a mesh that
// was not sorted (`Sides::unsorted`) gives both passes all of its quads, so each pass
// still leaves out the other's: decided before any of the vertex's work, outside the
// clip volume, it makes no pixel.
fn opaque_quad(layer: u32, w: f32) -> bool {
    return (layer & 0x8000u) != 0u && fade_code(w) == 0u;
}
fn left_out() -> TerrainOut {
    return TerrainOut(vec4(2.0, 2.0, 2.0, 1.0), vec2(0.0), 0u, vec4(0.0), 0.0, 0.0,
        0u, 0u, vec3(0.0), 0.0, 0.0, 0u);
}
@vertex fn vs_terrain_opaque(
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>,
    @location(5) origin: vec4<f32>) -> TerrainWire {
    if !opaque_quad(layer, origin.w) { return to_wire(left_out()); }
    return to_wire(terrain_vertex(position, terrain_uv(uv, origin.w), layer, color, light, origin.xyz,
        origin.w));
}
@vertex fn vs_terrain_cutout(
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>,
    @location(5) origin: vec4<f32>) -> TerrainWire {
    if opaque_quad(layer, origin.w) { return to_wire(left_out()); }
    return to_wire(terrain_vertex(position, terrain_uv(uv, origin.w), layer, color, light, origin.xyz,
        origin.w));
}
@vertex fn vs_terrain_flat_opaque(
    @builtin(vertex_index) vertex: u32,
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>
) -> TerrainWire {
    let origin = slot_origins[block_slots[vertex >> 6u]];
    if !opaque_quad(layer, origin.w) { return to_wire(left_out()); }
    return to_wire(terrain_vertex(position, terrain_uv(uv, origin.w), layer, color, light, origin.xyz,
        origin.w));
}
@vertex fn vs_terrain_flat_cutout(
    @builtin(vertex_index) vertex: u32,
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>
) -> TerrainWire {
    let origin = slot_origins[block_slots[vertex >> 6u]];
    if opaque_quad(layer, origin.w) { return to_wire(left_out()); }
    return to_wire(terrain_vertex(position, terrain_uv(uv, origin.w), layer, color, light, origin.xyz,
        origin.w));
}
// Solid section draws that read their vertices from the arena page (gfx.rs's `pulled`
// pipelines; `mesher/packed.rs`): a draw's vertex indices below PACKED_BASE name vertices
// (`TerrainVertex`, six words, as `TERRAIN_ATTRIBUTES` reads them), from PACKED_BASE on a
// corner of the quad whose record is at that slot (`PACKED_BASE + 4 * slot + corner`).
// Either way they come out as the six words of the vertex, so the work after is the same.
// Binding 19: visbuffer.wgsl, in the same module, takes 2 to 18 of its own group 1.
@group(1) @binding(19) var<storage, read> arena_page: array<vec2<u32>>;
const PACKED_BASE: u32 = 0x10000000u;
// Far tiles' own compact layout (`lod/packed.rs`), read apart from a section's by the base
// its draws use: from FAR_BASE on, a corner of the quad whose far record is at that slot.
const FAR_BASE: u32 = 0x20000000u;
// Far tiles' 12-byte half-slot layout (`lod/packed.rs`): two records per arena slot,
// strictly between FAR_BASE and NARROW_BASE.
const FAR_NARROW_BASE: u32 = 0x30000000u;
// The narrow layout (`mesher/narrow.rs`): from NARROW_BASE on, a corner of the quad whose
// 12-byte record is that one of the page's (two a slot).
const NARROW_BASE: u32 = 0x40000000u;
// Translucent records (`mesher/fluid_records.rs`): from RECORD_BASE on, a corner of the quad
// whose 8-byte record is that `vec2` of the page.
const RECORD_BASE: u32 = 0x60000000u;
// `TerrainVertex::tiled`: a far tile's UVs are in blocks from the face's corner, this many
// fixed-point steps each (`mesher::TILED_UV_STEPS`).
const TILED_UV_STEPS: f32 = 32.0;
// A vertex's words: position bits, then UV, layer with light, colour, and greedy UV flag.
// `outward`: a merged quad's way out of it at this corner (`merged_outward`), 0 for the rest.
struct ArenaCorner {
    p: vec3<u32>,
    r: vec3<u32>,
    greedy_uv: bool,
    outward: vec3<f32>,
}
// The way out of a merged quad at the corner `du`, `dw` along its two axes, in its own plane.
fn merged_outward(greedy: bool, axis: u32, du: u32, dw: u32) -> vec3<f32> {
    let on = select(0.0, 1.0, greedy);
    let u = select(-on, on, du == 1u);
    let w = select(-on, on, dw == 1u);
    let a0 = axis == 0u;
    let a1 = axis == 1u;
    return vec3(
        select(select(u, w, a1), 0.0, a0),
        select(select(w, 0.0, a1), u, a0),
        select(select(0.0, u, a1), w, a0),
    );
}
// `pos` in the section at `origin`, for a merged quad moved out along `outward`. The faces beside
// a merged quad have corners along its edge where it has none, and the raster grid rounds those
// off the edge: without the overlap, pixels on it are in neither and show what is behind. The
// distance is from the view's own eye, so it is the same part of a pixel in every view.
fn merged_position(pos: vec3<f32>, outward: vec3<f32>, origin: vec3<f32>) -> vec3<f32> {
    let eye = globals.view_origin;
    return pos + outward * (length(pos + origin - eye.xyz) * eye.w);
}
fn corner_position(c: ArenaCorner, origin: vec3<f32>) -> vec3<f32> {
    return merged_position(bitcast<vec3<f32>>(c.p), c.outward, origin);
}
fn arena_vertex(v: u32) -> ArenaCorner {
    let a = arena_page[v * 3u];
    let b = arena_page[v * 3u + 1u];
    let c = arena_page[v * 3u + 2u];
    return ArenaCorner(vec3(a.x, a.y, b.x), vec3(b.y, c.x, c.y), false, vec3(0.0));
}
// Exact integer `(g * ch) / 255u` for bytes `g` and `ch` in 0..=255 without integer division.
fn mul_div_255(g: u32, ch: u32) -> u32 {
    // Not `(x + 1 + (x >> 8)) >> 8`: AMD's Vulkan compiler (LLPC, RDNA 3 and later) folds that
    // in the mesh shader into `v_dot4_u32_u8 .., 8`, which is `2x + 8`, and the tint's blue is lost.
    return ((g * ch + 1u) * 257u) >> 16u;
}
fn shaded_rgb(t: u32, g: u32) -> u32 {
    return mul_div_255(g, (t >> 16u) & 255u)
        | (mul_div_255(g, (t >> 8u) & 255u) << 8u)
        | (mul_div_255(g, t & 255u) << 16u);
}
fn face_offset(axis: u32, plane: u32, along_u: u32, along_w: u32) -> vec3<u32> {
    // No dynamic component stores: FXC (DirectX 12) rejects them (X3500). Scalar selects only:
    // a vector select becomes GLSL's mix(uvec3, uvec3, bvec3), which old AMD OpenGL drivers
    // (Radeon HD 7400M, driver 15.301) resolve to the float overload and reject.
    // axis 0 -> (plane, along_u, along_w), axis 1 -> (along_w, plane, along_u),
    // axis 2 -> (along_u, along_w, plane).
    let a0 = axis == 0u;
    let a1 = axis == 1u;
    return vec3(
        select(select(along_u, along_w, a1), plane, a0),
        select(select(along_w, plane, a1), along_u, a0),
        select(select(plane, along_u, a1), along_w, a0),
    );
}
fn face_uv(word: u32, corner: u32) -> u32 {
    let sel = word >> (24u + 2u * corner);
    let u = (word >> (6u * (sel & 1u))) & 63u;
    let v = (word >> (12u + 6u * ((sel >> 1u) & 1u))) & 63u;
    return (u << 10u) | (v << 26u);
}
fn face_light(light: u32) -> u32 {
    return ((light & 63u) << 2u) | (((light >> 6u) & 63u) << 10u);
}
// `packed::packed_vertex`: corner `corner` of the record whose words are lo (0 to 2) and
// hi (3 to 5).
fn packed_corner(lo: vec3<u32>, hi: vec3<u32>, corner: u32) -> ArenaCorner {
    let rect = (hi.z & 0x40000000u) != 0u;
    let greedy = rect && (hi.z & 0x20000000u) != 0u;
    let orient = (hi.z >> 12u) & 0x3ffffu;
    let block = vec3(orient & 15u, (orient >> 4u) & 15u, (orient >> 8u) & 15u);
    let axis = select((orient >> 12u) & 3u, (hi.z >> 20u) & 3u, rect);
    let side = (orient >> 14u) & 1u;
    let start = select((orient >> 15u) & 3u, (hi.z >> 22u) & 3u, rect);
    let dir = select((orient >> 17u) & 1u, (hi.z >> 24u) & 1u, rect);
    let step = (start + select(corner, 4u - corner, dir == 1u)) & 3u;
    let dw = step >> 1u;
    let du = (step ^ dw) & 1u;
    var base = block;
    var plane = side;
    var along_u = du;
    var along_w = dw;
    var scale = 1.0;
    if rect {
        base = vec3(0u);
        plane = lo.y & 511u;
        along_u = ((lo.y >> 9u) & 511u) + du * (((lo.y >> 27u) & 15u) + 1u);
        along_w = ((lo.y >> 18u) & 511u) + dw * (((hi.z >> 16u) & 15u) + 1u);
        scale = select(0.0625, 1.0, greedy);
    }
    let offset = face_offset(axis, plane, along_u, along_w);
    let pos = vec3<f32>(base + offset) * scale;
    let sel = lo.z >> 24u;
    let us = (sel >> (2u * corner)) & 1u;
    let vs = (sel >> (2u * corner + 1u)) & 1u;
    let size_u = select(1u, ((lo.y >> 27u) & 15u) + 1u, greedy);
    let size_w = select(1u, ((hi.z >> 16u) & 15u) + 1u, greedy);
    let uv_swap = greedy && (hi.z & 0x02000000u) != 0u;
    let u_scale = select(size_u, size_w, uv_swap);
    let v_scale = select(size_w, size_u, uv_swap);
    let u = ((lo.z >> (6u * us)) & 63u) * select(1u, u_scale, us == 1u);
    let v = ((lo.z >> (12u + 6u * vs)) & 63u) * select(1u, v_scale, vs == 1u);
    var light = hi.z;
    if corner == 0u {
        light = hi.x >> 16u;
    } else if corner == 1u {
        light = hi.y;
    } else if corner == 2u {
        light = hi.y >> select(12u, 16u, rect);
    }
    let packed_light = select(face_light(light), light & 65535u, rect);
    let g = (lo.y >> (8u * corner)) & 255u;
    let t = lo.x;
    // Corners 1 to 3's own alpha (`packed::ALPHA_STEP` times the code; 0: word 0's).
    var code = 0u;
    if corner == 1u {
        code = (hi.x >> 28u) & 7u;
    } else if corner == 2u {
        code = (hi.y >> 24u) & 7u;
    } else if corner == 3u {
        code = (hi.y >> 27u) & 7u;
    }
    let alpha = select((code * 51u) << 24u, t & 0xff000000u, code == 0u);
    let color = select(shaded_rgb(t, g) | alpha, t, rect);
    let packed_uv = select((u << 10u) | (v << 26u), u | (v << 16u), greedy);
    return ArenaCorner(bitcast<vec3<u32>>(pos),
        vec3(packed_uv, (hi.x & 0xffffu) | (packed_light << 16u), color), greedy,
        merged_outward(greedy, axis, du, dw));
}
// `packed::box_vertex`: corner `corner` of a box quad, its record's words lo and hi, its
// second slot's lower and upper x, y, z.
fn box_corner(lo: vec3<u32>, hi: vec3<u32>, lower: vec3<u32>, upper: vec3<u32>,
    corner: u32) -> ArenaCorner {
    let sides = hi.z >> (16u + 3u * corner);
    let p = vec3(
        select(lower.x, upper.x, (sides & 1u) != 0u),
        select(lower.y, upper.y, (sides & 2u) != 0u),
        select(lower.z, upper.z, (sides & 4u) != 0u),
    );
    var light = (hi.x >> 16u) & 0xfffu;
    if corner == 1u {
        light = hi.y & 0xfffu;
    } else if corner == 2u {
        light = (hi.y >> 12u) & 0xfffu;
    } else if corner == 3u {
        light = ((hi.x >> 28u) << 8u) | (hi.y >> 24u);
    }
    var color = lo.x;
    if (hi.z & 0x20000000u) != 0u {
        let g = (lo.y >> (8u * corner)) & 255u;
        color = shaded_rgb(lo.x, g) | (lo.x & 0xff000000u);
    }
    return ArenaCorner(p, vec3(face_uv(lo.z, corner),
        (hi.x & 0xffffu) | (face_light(light) << 16u), color), false, vec3(0.0));
}
// Corner `corner` of a quad whose record at `slot` (words lo and hi) has `packed::FULL`: a
// box quad's (`packed::BOX`), or its own vertex, word 0 slots on.
fn full_corner(slot: u32, lo: vec3<u32>, hi: vec3<u32>, corner: u32) -> ArenaCorner {
    if (hi.z & 0x40000000u) == 0u {
        return arena_vertex(slot + lo.x + corner);
    }
    let second = arena_vertex(slot + (hi.z & 0xffffu));
    return box_corner(lo, hi, second.p, second.r, corner);
}
// `lod::packed::Face::vertices`: corner `corner` of the far record whose words are lo (0 to
// 2) and hi (3 to 5). A far quad is a rectangle in an axis-aligned plane with one colour,
// one light and one layer, so the record holds the rectangle and this rebuilds the four
// corners and the UVs `lod::mesh::emit_quad` derived from them. The two have to agree, and
// `lod::mesh`'s `every_quad_the_mesher_emits_packs_and_comes_back` is what holds them to it.
fn far_corner(lo: vec3<u32>, hi: vec3<u32>, corner: u32) -> ArenaCorner {
    let axis = hi.z & 3u;
    let reversed = (hi.z >> 2u) & 1u;
    let plane = f32(bitcast<i32>(lo.z));
    let u0 = f32(bitcast<i32>(hi.x));
    let v0 = f32(bitcast<i32>(hi.y));
    let u1 = u0 + f32((hi.z >> 3u) & 0x7ffu);
    let v1 = v0 + f32((hi.z >> 14u) & 0x7ffu);
    // `points.reverse()`, which is what the mesher does for Down, South and East.
    let c = select(corner, 3u - corner, reversed == 1u);
    let far_v = select(v0, v1, c <= 1u);
    // Axis X runs its u the other way round, as that function's `points` do.
    let first = c == 0u || c == 3u;
    let far_u = select(select(u1, u0, first), select(u0, u1, first), axis == 2u);
    // 0: the plane is y, u is x and v is z. 1: the plane is z, u is x, v is y.
    // 2: the plane is x, u is z and v is y.
    var pos = vec3(far_u, plane, far_v);
    if axis == 1u {
        pos = vec3(far_u, far_v, plane);
    } else if axis == 2u {
        pos = vec3(plane, far_v, far_u);
    }
    // Reflect only the texture, keeping the corner order and plane intact.
    let mirror = (hi.z & 0x02000000u) != 0u;
    let tex_u = select(far_u - u0, u1 - far_u, mirror && axis != 0u);
    let tex_v = select(v1 - far_v, far_v - v0, mirror && axis == 0u);
    let uv = vec2<u32>(vec2(tex_u, tex_v) * TILED_UV_STEPS);
    // Word 1 is the layer with the light, word 0 the colour, as a vertex holds them.
    return ArenaCorner(bitcast<vec3<u32>>(pos), vec3(uv.x | (uv.y << 16u), lo.y, lo.x), false,
        vec3(0.0));
}
// The 24-byte record of a quad, and the slot its distances count from.
struct Record {
    lo: vec3<u32>,
    hi: vec3<u32>,
    slot: u32,
}
fn slot_record(slot: u32) -> Record {
    let a = arena_page[slot * 3u];
    let b = arena_page[slot * 3u + 1u];
    let c = arena_page[slot * 3u + 2u];
    return Record(vec3(a.x, a.y, b.x), vec3(b.y, c.x, c.y), slot);
}
// Three words from word `w` of the page, in the two loads they span.
fn arena_three(w: u32) -> vec3<u32> {
    let i = w >> 1u;
    let a = arena_page[i];
    let b = arena_page[i + 1u];
    let odd = (w & 1u) != 0u;
    return vec3(select(a.x, a.y, odd), select(a.y, b.x, odd), select(b.x, b.y, odd));
}
// Tint, grey levels, UV and layer shared by the whole-face and single-corner readers.
fn narrow_palette(w: vec3<u32>, slot: u32) -> vec4<u32> {
    let base = 6u * ((slot & ~3u) + 4u * ((w.z >> 21u) & 0x3ffu));
    let material = arena_three(base - 3u * ((w.x >> 24u) + 1u));
    let gray_at = base + ((w.y >> 24u) | (((w.z >> 18u) & 7u) << 8u));
    let grays = arena_page[gray_at >> 1u];
    return vec4(material.x, select(grays.x, grays.y, (gray_at & 1u) != 0u),
        material.y, material.z);
}
// With FULL in its first word the narrow record holds the box's flags, sides and
// four lights. Only the material needs fetching, two pairs of words.
fn narrow_indirect(w: vec3<u32>, slot: u32) -> Record {
    if (w.x & 0x80000000u) == 0u {
        return slot_record(slot + w.x);
    }
    let at = 3u * slot + ((w.z >> 16u) & 0x7fffu);
    let a = arena_page[at];
    let b = arena_page[at + 1u];
    return Record(vec3(a, b.x), vec3(b.y | (w.z << 16u), w.y, w.x), slot);
}
// `narrow::wide_record`: the page's `r`th 12-byte record.
fn narrow_record(r: u32) -> Record {
    let w = arena_three(3u * r);
    let slot = r >> 1u;
    if (w.z & 0x80000000u) != 0u {
        return narrow_indirect(w, slot);
    }
    let palette = narrow_palette(w, slot);
    let hi = vec3(
        palette.w | ((w.x & 0xfffu) << 16u),
        ((w.x >> 12u) & 0xfffu) | ((w.y & 0xfffu) << 12u),
        ((w.y >> 12u) & 0xfffu) | ((w.z & 0x3ffffu) << 12u));
    return Record(palette.xyz, hi, slot);
}
// `lod::packed::wide_record`: the page's `r`th 12-byte far record, expanded to its 24-byte form.
fn far_narrow_record(r: u32) -> Record {
    let w = arena_three(3u * r);
    let slot = r >> 1u;
    let tag = w.y >> 29u;
    if tag == 7u {
        return slot_record(slot + w.x);
    }
    let axis = tag >> 1u;
    let rev = tag & 1u;
    let shift = (w.y >> 24u) & 0xfu;
    let mirror = (w.y >> 3u) & 0x02000000u;
    let light = ((w.y >> 12u) & 0x00f0u) | ((w.y >> 8u) & 0xf000u);
    let lo_y = (w.y & 0xffffu) | (light << 16u);
    var plane: u32;
    var u0: u32;
    var v0: u32;
    var du: u32;
    var dv: u32;
    if axis == 0u {
        plane = bitcast<u32>(i32(w.z >> 16u) - select(0, 65536, (w.z & 0x80000000u) != 0u));
        u0 = (w.z & 0xfu) << shift;
        v0 = ((w.z >> 4u) & 0xfu) << shift;
        du = (((w.z >> 8u) & 0xfu) + 1u) << shift;
        dv = (((w.z >> 12u) & 0xfu) + 1u) << shift;
    } else {
        plane = (w.z & 0x1fu) << shift;
        u0 = ((w.z >> 5u) & 0xfu) << shift;
        v0 = bitcast<u32>(i32((w.z >> 13u) & 0x3ffu) - 256);
        du = (((w.z >> 9u) & 0xfu) + 1u) << shift;
        dv = ((w.z >> 23u) & 0x1ffu) + 1u;
    }
    let hi_z = axis | (rev << 2u) | (du << 3u) | (dv << 14u) | mirror;
    return Record(vec3(w.x, lo_y, plane), vec3(u0, v0, hi_z), slot);
}
// The record a section's compact draw vertex names (from PACKED_BASE to FAR_BASE, or from
// NARROW_BASE on).
fn vertex_record(vertex: u32) -> Record {
    if vertex >= NARROW_BASE {
        return narrow_record((vertex - NARROW_BASE) >> 2u);
    }
    return slot_record((vertex - PACKED_BASE) >> 2u);
}
// Corner `corner` of the quad whose translucent record is the page's `r`th `vec2`
// (`fluid_records::vertex`), and the record's slot.
fn record_corner(r: u32, corner: u32) -> ArenaCorner {
    let a = arena_page[r];
    let slot = r / 3u;
    if (a.y & 0x80000000u) != 0u {
        return arena_vertex(slot + a.x + corner);
    }
    let base = 3u * ((slot & ~3u) + 4u * ((a.y >> 12u) & 0xfffu));
    let material = arena_page[base - 1u - (a.x >> 24u)];
    let at = base + 8u * (a.y & 0xfffu) + 2u * corner;
    let xy = arena_page[at];
    let z_uv = arena_page[at + 1u];
    let block = vec3<f32>(vec3(a.x & 15u, (a.x >> 4u) & 15u, (a.x >> 8u) & 15u));
    let pos = block + bitcast<vec3<f32>>(vec3(xy.x, xy.y, z_uv.x));
    let light = a.x >> 12u;
    let packed_light = ((light & 63u) << 2u) | (((light >> 6u) & 63u) << 10u);
    return ArenaCorner(bitcast<vec3<u32>>(pos),
        vec3(z_uv.y, (material.y & 0xffffu) | (packed_light << 16u), material.x), false,
        vec3(0.0));
}
// A solid draw's vertex `vertex`, and the slot its block is found by (`block_slots`, 64
// slots a block): the vertex's own, or its quad's record's. `packed`: it has a record.
struct SectionCorner {
    c: ArenaCorner,
    slot: u32,
    packed: bool,
}
// Direct narrow records are unit cube faces with a single alpha. Decode the corner
// in place so the vertex needn't rebuild a wide record or handle rectangles.
fn narrow_corner(w: vec3<u32>, slot: u32, corner: u32) -> ArenaCorner {
    let palette = narrow_palette(w, slot);
    let step = ((w.z >> 15u) + select(corner, 4u - corner, (w.z & 0x20000u) != 0u)) & 3u;
    let dw = step >> 1u;
    let du = (step ^ dw) & 1u;
    let block = vec3(w.z, w.z >> 4u, w.z >> 8u) & vec3(15u);
    let offset = face_offset((w.z >> 12u) & 3u, (w.z >> 14u) & 1u, du, dw);
    let light = select(w.x, w.y, corner >= 2u) >> (12u * (corner & 1u));
    let g = (palette.y >> (8u * corner)) & 255u;
    let color = shaded_rgb(palette.x, g) | (palette.x & 0xff000000u);
    return ArenaCorner(bitcast<vec3<u32>>(vec3<f32>(block + offset)),
        vec3(face_uv(palette.z, corner), palette.w | (face_light(light) << 16u), color),
        false, vec3(0.0));
}
fn slot_corner(q: Record, corner: u32) -> SectionCorner {
    // `packed::FULL`: a box quad, or the quad's four vertices.
    if (q.hi.z & 0x80000000u) != 0u {
        return SectionCorner(full_corner(q.slot, q.lo, q.hi, corner), q.slot, true);
    }
    return SectionCorner(packed_corner(q.lo, q.hi, corner), q.slot, true);
}
fn section_corner(vertex: u32) -> SectionCorner {
    if vertex < PACKED_BASE {
        return SectionCorner(arena_vertex(vertex), vertex, false);
    }
    if vertex >= FAR_BASE && vertex < NARROW_BASE {
        var far_slot = (vertex - FAR_BASE) >> 2u;
        var lo: vec3<u32>;
        var hi: vec3<u32>;
        if vertex >= FAR_NARROW_BASE {
            let q = far_narrow_record((vertex - FAR_NARROW_BASE) >> 2u);
            far_slot = q.slot;
            lo = q.lo;
            hi = q.hi;
        } else {
            let a = arena_page[far_slot * 3u];
            let b = arena_page[far_slot * 3u + 1u];
            let c = arena_page[far_slot * 3u + 2u];
            lo = vec3(a.x, a.y, b.x);
            hi = vec3(b.y, c.x, c.y);
        }
        // `FULL`: the quad's four vertices, word 0 slots on, as a section's spill.
        if (hi.z & 0x80000000u) != 0u {
            return SectionCorner(arena_vertex(far_slot + lo.x + (vertex & 3u)), far_slot, true);
        }
        return SectionCorner(far_corner(lo, hi, vertex & 3u), far_slot, true);
    }
    let corner = vertex & 3u;
    if vertex >= RECORD_BASE {
        let r = (vertex - RECORD_BASE) >> 2u;
        return SectionCorner(record_corner(r, corner), r / 3u, true);
    }
    if vertex >= NARROW_BASE {
        let r = (vertex - NARROW_BASE) >> 2u;
        let w = arena_three(3u * r);
        let slot = r >> 1u;
        if (w.z & 0x80000000u) != 0u {
            return slot_corner(narrow_indirect(w, slot), corner);
        }
        return SectionCorner(narrow_corner(w, slot, corner), slot, true);
    }
    return slot_corner(slot_record((vertex - PACKED_BASE) >> 2u), corner);
}
// The colour as the vertex fetch converts a Unorm8x4 attribute, bit for bit (Apple's M1:
// times 1/255; `unpack4x8unorm` and the correctly rounded c / 255 each differ from it for
// some bytes, and moved a few pixels' colour or alpha cutout).
fn unorm8x4(c: u32) -> vec4<f32> {
    return vec4<f32>(vec4(c & 255u, (c >> 8u) & 255u, (c >> 16u) & 255u, c >> 24u))
        * (1.0 / 255.0);
}
fn corner_layer(c: ArenaCorner) -> u32 {
    return c.r.y & 0xffffu;
}
// A corner's inputs as `TERRAIN_ATTRIBUTES` name them; a shader pack's material and shadow
// pass read their solid corners through this too (gfx/native_material.rs's `SECTION_CORNER`).
struct CornerInputs {
    position: vec3<f32>,
    uv: vec2<u32>,
    layer: u32,
    color: vec4<f32>,
    light: vec2<u32>,
}
fn corner_inputs(c: ArenaCorner) -> CornerInputs {
    let raw_uv = vec2(c.r.x & 0xffffu, c.r.x >> 16u);
    let uv = select(raw_uv, raw_uv << vec2(10u), c.greedy_uv);
    return CornerInputs(bitcast<vec3<f32>>(c.p), uv,
        corner_layer(c), unorm8x4(c.r.z), vec2((c.r.y >> 16u) & 0xffu, c.r.y >> 24u));
}
fn corner_vertex(c: ArenaCorner, origin: vec4<f32>) -> TerrainOut {
    let i = corner_inputs(c);
    return terrain_vertex(corner_position(c, origin.xyz), terrain_uv(i.uv, origin.w), i.layer, i.color, i.light,
        origin.xyz, origin.w);
}
@vertex fn vs_section(@builtin(vertex_index) vertex: u32,
    @location(5) origin: vec4<f32>) -> TerrainWire {
    return to_wire(corner_vertex(section_corner(vertex).c, origin));
}
@vertex fn vs_section_opaque(@builtin(vertex_index) vertex: u32,
    @location(5) origin: vec4<f32>) -> TerrainWire {
    let s = section_corner(vertex);
    if !opaque_quad(corner_layer(s.c), origin.w) { return to_wire(left_out()); }
    return to_wire(corner_vertex(s.c, origin));
}
@vertex fn vs_section_cutout(@builtin(vertex_index) vertex: u32,
    @location(5) origin: vec4<f32>) -> TerrainWire {
    let s = section_corner(vertex);
    if opaque_quad(corner_layer(s.c), origin.w) { return to_wire(left_out()); }
    return to_wire(corner_vertex(s.c, origin));
}
@vertex fn vs_section_flat(@builtin(vertex_index) vertex: u32) -> TerrainWire {
    let s = section_corner(vertex);
    let origin = slot_origins[block_slots[s.slot >> 6u]];
    return to_wire(corner_vertex(s.c, origin));
}
@vertex fn vs_section_flat_opaque(@builtin(vertex_index) vertex: u32) -> TerrainWire {
    let s = section_corner(vertex);
    let origin = slot_origins[block_slots[s.slot >> 6u]];
    if !opaque_quad(corner_layer(s.c), origin.w) { return to_wire(left_out()); }
    return to_wire(corner_vertex(s.c, origin));
}
@vertex fn vs_section_flat_cutout(@builtin(vertex_index) vertex: u32) -> TerrainWire {
    let s = section_corner(vertex);
    let origin = slot_origins[block_slots[s.slot >> 6u]];
    if opaque_quad(corner_layer(s.c), origin.w) { return to_wire(left_out()); }
    return to_wire(corner_vertex(s.c, origin));
}
fn terrain_vertex(position: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>,
    light: vec2<u32>, origin: vec3<f32>, w: f32) -> TerrainOut {
    let pos = position + origin;
    var clip = globals.view_proj * vec4(world_warp_point(pos), 1.0);
    // A fully visible section carries just its UV step (section_instance). Compare the
    // bits because OpenGL can lose the last bit of the fade in a float comparison.
    // A mod's world view still needs its clip-plane calculation at depth scale one.
    var visibility = 1.0;
    var code = 0u;
    if bitcast<u32>(w) != bitcast<u32>(1.0 / 32768.0) || globals.world_view.z != 0.0 {
        clip = fade_depth(clip, w);
        code = fade_code(w);
        const CHUNK_FULLY_VISIBLE_RANGE: f32 = 16.0;
        let vis = instance_visibility(w);
        if vis < 1.0 {
            visibility = mix(1.0, vis,
                clamp((length(pos) - CHUNK_FULLY_VISIBLE_RANGE) / CHUNK_FULLY_VISIBLE_RANGE, 0.0, 1.0));
        }
    }
    // Let the whole draw skip loop setup when there are no overlays or dynamic lights.
    var emissive_layer = 0xffffffffu;
    if EMISSIVE_LAYERS {
        if globals.emissive_count.x != 0u {
            // The pairs are sorted by base layer: stop at the first past this one.
            let sprite_layer = layer & 0x7fffu;
            for (var i = 0u; i < min(globals.emissive_count.x, 128u); i++) {
                let pair = globals.emissive_layers[i];
                if pair.x == sprite_layer {
                    emissive_layer = pair.y;
                    break;
                }
                if pair.x > sprite_layer {
                    break;
                }
            }
        }
    }
    var block = f32(light.y);
    if globals.time.z != 0.0 {
        block = max(block, dynamic_block_light(pos));
    }
    var lit = vec4(color.rgb, 1.0) * sample_lightmap(f32(light.x) / 16.0, block / 16.0);
    if globals.colored_count.x > 0u {
        lit = vec4(min(lit.rgb + color.rgb * native_colored_light(pos), vec3(1.0)), lit.a);
    }
    let emission = 7u - (u32(round(color.a * 255.0)) & 7u);
    let eye = pos - globals.view_origin.xyz;
    return TerrainOut(clip, uv, layer, lit, length(eye), max(length(eye.xz), abs(eye.y)),
        emission, code, position, visibility, pos.y, emissive_layer);
}
fn linear_fog(d: f32, start: f32, end: f32) -> f32 {
    if d <= start { return 0.0; }
    if d >= end { return 1.0; }
    return (d - start) / (end - start);
}
fn apply_fog(color: vec4<f32>, spherical: f32, cylindrical: f32) -> vec4<f32> {
    let f = max(linear_fog(spherical, globals.fog.x, globals.fog.y),
                linear_fog(cylindrical, globals.fog.z, globals.fog.w));
    return vec4(mix(color.rgb, globals.fog_color.rgb, f * globals.fog_color.a), color.a);
}
@fragment fn fs_solid(wire: TerrainWire) -> @location(0) vec4<f32> {
    let in = from_wire(wire);
    return solid_color(in);
}
// Shader alpha-to-coverage leaves colour alpha available for HDR's light codes.
// Smooth the cutout threshold over its pixel footprint, then retain 0..4 samples.
fn cutout_coverage(alpha: f32, opaque: bool) -> u32 {
    let width = max(fwidth(alpha), 0.0001);
    let coverage = clamp((alpha - 0.5) / width + 0.5, 0.0, 1.0);
    // Masks 0, 1, 5, 13, 15 in four bits each, without a dynamically indexed private
    // constant array (some Adreno Vulkan compilers cannot link those; see `faded`).
    let mask = (0xfd510u >> (u32(round(coverage * 4.0)) * 4u)) & 15u;
    return select(mask, 15u, opaque);
}
struct TerrainMsaa {
    @location(0) color: vec4<f32>,
    @builtin(sample_mask) coverage: u32,
}
// 4x MSAA's solid terrain (gfx/msaa.rs): `solid_color` with its cutout as sample coverage.
@fragment fn fs_solid_msaa(wire: TerrainWire) -> TerrainMsaa {
    let in = from_wire(wire);
    let s = solid_uncut(in);
    let mask = cutout_coverage(s.color.a, (in.layer & 0x8000u) != 0u);
    return TerrainMsaa(solid_finish(in, s.texel, s.color, s.du, s.dv), mask);
}
// `fs_solid` for the opaque pass (`opaque_quad`): no fade, no cutout, no discard.
@fragment fn fs_opaque(wire: TerrainWire) -> @location(0) vec4<f32> {
    let in = from_wire(wire);
    let du = dpdx(in.uv);
    let dv = dpdy(in.uv);
    let texel = sprite_at(in.uv, in.layer & 0x7fffu, du, dv);
    var color = texel * in.color;
    color = mix(globals.fog_color * vec4(1.0, 1.0, 1.0, color.a), color, in.visibility);
    return solid_finish(in, texel, color, du, dv);
}
// The water mirror (gfx.rs's reflection pass): what lies below the water plane
// (`fog_ends.w`, camera-relative) would show above it in the mirror, so it is cut away.
@fragment fn fs_solid_mirror(wire: TerrainWire) -> @location(0) vec4<f32> {
    let in = from_wire(wire);
    if in.height < globals.fog_ends.w { discard; }
    return solid_color(in);
}
fn solid_color(in: TerrainOut) -> vec4<f32> {
    let s = solid_uncut(in);
    // Bit 15 of the layer marks opaque leaves (forceOpaque): no alpha cutout.
    if s.color.a < 0.5 && (in.layer & 0x8000u) == 0u { discard; }
    return solid_finish(in, s.texel, s.color, s.du, s.dv);
}
// A solid pixel's sprite texel, colour and UV screen gradients before its cutout, which
// `solid_color` discards below half alpha and `fs_solid_msaa` turns into coverage.
struct SolidUncut {
    texel: vec4<f32>,
    color: vec4<f32>,
    du: vec2<f32>,
    dv: vec2<f32>,
}
fn solid_uncut(in: TerrainOut) -> SolidUncut {
    let dx = dpdx(in.local);
    let dy = dpdy(in.local);
    if faded(in.fade, in.local, dx, dy) { discard; }
    let du = dpdx(in.uv);
    let dv = dpdy(in.uv);
    let texel = sprite_at(in.uv, in.layer & 0x7fffu, du, dv);
    var color = texel * in.color;
    // terrain.fsh: the fade-in mixes toward the fog colour.
    color = mix(globals.fog_color * vec4(1.0, 1.0, 1.0, color.a), color, in.visibility);
    return SolidUncut(texel, color, du, dv);
}
// The rest of a solid pixel's colour once it is kept: emission and fog.
fn solid_finish(in: TerrainOut, texel: vec4<f32>, color: vec4<f32>, du: vec2<f32>,
                dv: vec2<f32>) -> vec4<f32> {
    return solid_light(solid_finish_at(in, texel, color, du, dv));
}
// A finished solid pixel (its colour, and its mark in `finished.a`) as the frame keeps it:
// opaque, and on the float frame lit by HDR's gain where it applies (`hdr_light.w`).
fn solid_light(finished: vec4<f32>) -> vec4<f32> {
    if HDR_WRITE_LIGHT {
        if globals.hdr_light.w != 0.0 {
            return vec4(hdr_written(finished.rgb, finished.a, globals.hdr_settings), 1.0);
        }
        return frame_stored(vec4(finished.rgb, 1.0));
    }
    return vec4(finished.rgb, 1.0);
}
// `solid_finish` with the UV's screen gradients given (`sprite_at`).
fn solid_finish_at(in: TerrainOut, texel: vec4<f32>, color: vec4<f32>, du: vec2<f32>,
                   dv: vec2<f32>) -> vec4<f32> {
    // The mark, in the result's alpha for `solid_light`: below 0.75 a light source's pixel
    // shines, at which tier (mesher::hdr_tier) and how much (hdr_mark), by the texel's own
    // brightness, so its light level and face shading don't change it. Only pixels as bright
    // as their sprite's threshold may: its bright parts, or all of it; everything else stays
    // unmarked (1). Only the float frame's gain reads it (`solid_light`), so no mark is worked
    // out without it.
    var emissive = 1.0;
    var lit = color.rgb;
    if HDR_LIGHTING && HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 && in.emission > 0u {
        let whole = in.emission > 4u;
        let tier = select(in.emission, in.emission - 4u, whole);
        let l = in.layer & 0x7fffu;
        let t = textureLoad(emission_thresholds, vec2(i32(l % SPRITE_SPLIT), i32(l / SPRITE_SPLIT)), 0);
        let y = brightness(texel.rgb);
        // All over means all over: the sprite's range is one frame's, and an animated sprite's
        // other frames dip below it. Fog hides a light source as it hides everything else.
        if whole || y >= t.r {
            let fogged = max(linear_fog(in.spherical, globals.fog.x, globals.fog.y),
                linear_fog(in.cylindrical, globals.fog.z, globals.fog.w)) * globals.fog_color.a;
            emissive = hdr_mark(tier, y * (1.0 - fogged));
            if globals.hdr_settings.z > 0.5 {
                // Where the world shows lifted (hdr_written): the pixel's light
                // leaves its face's shading and its light level behind as it lifts (hdr_unshade),
                // down to the lightmap at full light, under the section's fade-in as before.
                let full = sample_lightmap(15.0, 15.0).rgb;
                let unshade = hdr_unshade(in.color.rgb, hdr_lift(tier, y * (1.0 - fogged)),
                    max(full.r, max(full.g, full.b)));
                lit += (unshade - 1.0) * (lit - globals.fog_color.rgb * (1.0 - in.visibility));
            }
        }
    }
    if in.emissive_layer != 0xffffffffu {
        // The high bit: an OptiFine overlay, drawn cutout (opaque where alpha >= 0.1).
        var mask = sprite_at(in.uv, in.emissive_layer & 0x7fffffffu, du, dv);
        if (in.emissive_layer & 0x80000000u) != 0u {
            mask.a = select(0.0, 1.0, mask.a >= 0.1);
        }
        var emissive_mark = 1.0;
        if HDR_WRITE_LIGHT {
            emissive_mark = hdr_mark(3u, 1.0);
        }
        return apply_fog(vec4(mix(lit, mask.rgb, mask.a), mix(emissive, emissive_mark, mask.a)), in.spherical, in.cylindrical);
    }
    return apply_fog(vec4(lit, emissive), in.spherical, in.cylindrical);
}
// Water, glass and other see-through faces draw whole as they fade in, the
// layer drawn first in front (gfx.rs's water tiers): dithered, the faded-out
// pixels showed the layer behind through the one in front, twice the water.
@fragment fn fs_translucent(wire: TerrainWire) -> @location(0) vec4<f32> {
    let in = from_wire(wire);
    let texel = sprite(in.uv, in.layer & 0x7fffu);
    var color = texel * in.color;
    color = mix(globals.fog_color * vec4(1.0, 1.0, 1.0, color.a), color, in.visibility);
    if color.a < 0.01 { discard; }
    let finished = apply_fog(color, in.spherical, in.cylindrical);
    if HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 {
        // The surface's own light, whatever its texel's alpha: what is behind it is light already.
        return vec4(hdr_written(finished.rgb, 1.0, globals.hdr_settings), finished.a);
    }
    return frame_stored(finished);
}

// Native still-fluid boxes use block sprites and lightmap without terrain AO/emission
// packing or entity-model diffuse shading. The absolute sprite layer occupies glint UV x.
struct NativeFluidOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) sprite: u32,
    @location(3) spherical: f32,
    @location(4) cylindrical: f32,
}
@vertex fn vs_native_fluid(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(3) color: vec4<f32>, @location(4) light: vec4<u32>,
    @location(6) sprite: vec2<f32>) -> NativeFluidOut {
    let block = max(f32(light.y), dynamic_block_light(position));
    var lit = color * sample_lightmap(f32(light.x) / 16.0, block / 16.0);
    if globals.colored_count.x > 0u {
        lit = vec4(min(lit.rgb + color.rgb * native_colored_light(position), vec3(1.0)), lit.a);
    }
    return NativeFluidOut(globals.view_proj * vec4(world_warp_point(position), 1.0), uv, lit, u32(sprite.x),
        length(position), max(length(position.xz), abs(position.y)));
}
@fragment fn fs_native_fluid(in: NativeFluidOut) -> @location(0) vec4<f32> {
    // The source translucent shader has no alpha discard; transparent texels write depth too.
    let color = sprite_grad(in.uv, in.sprite, dpdx(in.uv), dpdy(in.uv)) * in.color;
    return frame_stored(apply_fog(color, in.spherical, in.cylindrical));
}

// Native terrain models retain floating-point transformed normals. Fullbright still receives
// entity directional shading; the material's alpha test and mip policy are independent.
// Diffuse/normal policy: Flywheel 1.0.6, copyright2021-2024 Jozufozu (MIT);
// full permission/warranty notice in THIRD_PARTY_NOTICES.md.
override NATIVE_MODEL_ALPHA_CUTOFF: f32 = 0.0;
override NATIVE_MODEL_TRANSLUCENT: bool = false;
struct NativeModelOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) sprite: u32,
    @location(3) spherical: f32,
    @location(4) cylindrical: f32,
    @location(5) normal: vec3<f32>,
    @location(6) flash: vec3<f32>,
}
@vertex fn vs_native_model(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec4<u32>,
    @location(5) normal_z: u32, @location(6) normal_xy: vec2<f32>) -> NativeModelOut {
    let block = max(f32(light.y), dynamic_block_light(position));
    let lighting = sample_lightmap(f32(light.x) / 16.0, block / 16.0);
    var lit = color * lighting;
    if globals.colored_count.x > 0u {
        lit = vec4(min(lit.rgb + color.rgb * native_colored_light(position), vec3(1.0)), lit.a);
    }
    // Light's two high bytes carry the overlay strength and red/white selector.
    let amount = f32(light.z) / 255.0;
    let flash = select(vec3(1.0, 0.0, 0.0), vec3(1.0), light.w != 0u);
    return NativeModelOut(globals.view_proj * vec4(world_warp_point(position), 1.0), uv,
        vec4(lit.rgb * (1.0 - amount), lit.a), layer >> 16u,
        length(position), max(length(position.xz), abs(position.y)),
        vec3(normal_xy, bitcast<f32>(normal_z)), flash * amount * lighting.rgb);
}
@fragment fn fs_native_model(in: NativeModelOut) -> @location(0) vec4<f32> {
    var color = sprite_grad(in.uv, in.sprite, dpdx(in.uv), dpdy(in.uv)) * in.color;
    if NATIVE_MODEL_ALPHA_CUTOFF > 0.0 && color.a < NATIVE_MODEL_ALPHA_CUTOFF { discard; }
    if any(in.normal != vec3(0.0)) {
        let light0 = normalize(vec3(0.2, 1.0, -0.7));
        let light1 = normalize(vec3(-0.2, select(1.0, -1.0, globals.time.y > 0.5), 0.7));
        let shade = min(1.0, (max(0.0, dot(light0, in.normal))
            + max(0.0, dot(light1, in.normal))) * 0.6 + 0.4);
        color = vec4(color.rgb * shade, color.a);
    }
    color = vec4(color.rgb + in.flash, color.a);
    let finished = apply_fog(color, in.spherical, in.cylindrical);
    let alpha = select(finished.a, 1.0, HDR_WRITE_LIGHT && !NATIVE_MODEL_TRANSLUCENT);
    return frame_stored(vec4(finished.rgb, alpha));
}

// Sky (SkyRenderer): the 10-vertex sky disc fan at y = 16 (radius 512) in
// the sky colour with sky fog (sky.fsh: fog 0..FogSkyEnd on the spherical
// distance, a step at FogSkyEnd on the cylindrical one), evaluated per pixel
// along the view ray with the fan's interpolated vertex distances; the
// clear colour (fog colour) elsewhere; the sunrise/sunset fan blended over
// it; the dark disc (y = -4) below the horizon when the camera is low.
struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}
@vertex fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    let p = vec2(f32(i32(i & 1u) * 4 - 1), f32(i32(i >> 1u) * 4 - 1));
    var out: SkyOut;
    out.clip = vec4(p, 0.0, 1.0);
    out.ndc = p;
    return out;
}
fn view_ray(ndc: vec2<f32>) -> vec3<f32> {
    return normalize((globals.inverse_view * vec4(ndc.x * globals.misc.z * globals.misc.w,
        ndc.y * globals.misc.w, -1.0, 0.0)).xyz);
}
const PI: f32 = 3.14159265;
// Interpolated (spherical, cylindrical) distance where the ray meets a disc
// fan at height y, or negative when it misses.
fn disc_distance(d: vec3<f32>, y: f32) -> vec2<f32> {
    if d.y * y <= 0.0 { return vec2(-1.0); }
    let p = d * (y / d.y);
    // The regular octagon's edge parameter, directly from its half planes.
    // max(|x| + tan(pi/8)*|z|, |z| + tan(pi/8)*|x|) / radius
    // equals length(p.xz) / edge without atan2, floor or cos per pixel.
    let a = abs(p.xz);
    let diagonal = 0.41421356237309503;
    let s = max(a.x + diagonal * a.y, a.y + diagonal * a.x) / 512.0;
    if s > 1.0 { return vec2(-1.0); }
    let ay = abs(y);
    let rim = sqrt(512.0 * 512.0 + y * y);
    return vec2(ay + s * (rim - ay), ay + s * (512.0 - ay));
}
fn sky_fog(color: vec3<f32>, dist: vec2<f32>) -> vec3<f32> {
    let end = globals.fog_ends.x;
    let f = max(linear_fog(dist.x, 0.0, end), linear_fog(dist.y, end, end));
    return mix(color, globals.fog_color.rgb, f * globals.fog_color.a);
}
// Weight of the fan centre where the ray crosses the sunrise fan (0 when missed):
// Moller-Trumbore from the origin along d, over normals built once a frame
// (gfx/sunrise_fan.rs). The barycentrics are apex/s, k1/s and -k0/s; s is -det.
fn sunrise_weight_full(d: vec3<f32>) -> f32 {
    if globals.sunrise.a <= 0.001 { return 0.0; }
    var best = 0.0;
    var k0 = dot(d, globals.sunrise_fan[16].xyz);
    for (var i = 0; i < 16; i++) {
        let triangle = globals.sunrise_fan[i];
        let k1 = dot(d, globals.sunrise_fan[16 + (i + 1) % 16].xyz);
        // A hit needs s on the side of w, so k0 and k1 on either side of 0.
        if k0 * triangle.w <= 0.0 && k1 * triangle.w >= 0.0 {
            let apex = dot(d, triangle.xyz);
            let s = apex + k1 - k0;
            if abs(s) >= 1e-6 && s * triangle.w > 0.0 && apex * s >= 0.0 && k1 * s >= 0.0
                && k0 * s <= 0.0 {
                best = max(best, apex / s);
            }
        }
        k0 = k1;
    }
    return best;
}
// The rim's YZ projection is an ellipse. Comparing its unsquashed X/Y
// magnitudes with tan(PI/8) selects one of sixteen sectors without atan2.
fn sunrise_triangle_weight(d: vec3<f32>, i: u32) -> f32 {
    let k0 = dot(d, globals.sunrise_fan[16u+i].xyz);
    let k1 = dot(d, globals.sunrise_fan[16u+(i+1u)%16u].xyz);
    let triangle = globals.sunrise_fan[i];
    let apex = dot(d, triangle.xyz);
    let s = apex + k1 - k0;
    if abs(s) >= 1e-6 && s * triangle.w > 0.0 && apex * s >= 0.0
        && k1 * s >= 0.0 && k0 * s <= 0.0 {
        return apex / s;
    }
    return 0.0;
}
fn sunrise_weight(d: vec3<f32>) -> f32 {
    if globals.sunrise.a <= 0.001 { return 0.0; }
    if dot(d.yz, d.yz) < 1e-10 { return sunrise_weight_full(d); }
    // The camera lies in the rim plane. A forward ray can reach the fan
    // only on the apex side. Keep a guard for rounded coplanar normals.
    let apex = dot(d, globals.sunrise_fan[0].xyz);
    if apex * globals.sunrise_fan[0].w < -1e-4 { return 0.0; }
    let y = dot(d, globals.sunrise_fan[16].xyz);
    let x = -dot(d, globals.sunrise_fan[20].xyz);
    let ax = abs(x);
    let ay = abs(y);
    let tangent = 0.414213562373095;
    let quadrant_sector = select(select(0u, 1u, ay > ax * tangent),
        select(2u, 3u, ax < ay * tangent), ay > ax);
    let sector = select(select(8u + quadrant_sector, 7u - quadrant_sector, y >= 0.0),
        select(15u - quadrant_sector, quadrant_sector, y >= 0.0), x >= 0.0);
    var best = max(sunrise_triangle_weight(d, sector),
        sunrise_triangle_weight(d, (sector + 8u) % 16u));
    // Test adjacent sectors only at a rounded boundary; their exact rim
    // normals remain the authority for hit tests and interpolation weights.
    let k0 = dot(d, globals.sunrise_fan[16u+sector].xyz);
    let k1 = dot(d, globals.sunrise_fan[16u+(sector+1u)%16u].xyz);
    if min(abs(k0), abs(k1)) < max(ax, ay) * 0.001 {
        best = max(best, sunrise_triangle_weight(d, (sector + 15u) % 16u));
        best = max(best, sunrise_triangle_weight(d, (sector + 1u) % 16u));
        best = max(best, sunrise_triangle_weight(d, (sector + 7u) % 16u));
        best = max(best, sunrise_triangle_weight(d, (sector + 9u) % 16u));
    }
    return best;
}
// The sky's colour along the view ray `d` (a shader pack's sky stage gets it as its input:
// gfx/native_sky.rs builds that stage from this section).
fn sky_along_ray(d: vec3<f32>) -> vec3<f32> {
    var color = sky_along_ray_base(d);
    let w = sunrise_weight(d);
    if w > 0.0 {
        color = mix(color, globals.sunrise.rgb, w * globals.sunrise.a);
    }
    return color;
}
// The sky without the sunrise fan: the renderer rasterizes the fan's sixteen
// triangles over this colour instead of testing them in every sky pixel.
fn sky_along_ray_base(d: vec3<f32>) -> vec3<f32> {
    var color = globals.fog_color.rgb;
    let dist = disc_distance(d, 16.0);
    if dist.x >= 0.0 {
        color = sky_fog(globals.sky_color.rgb, dist);
    }
    return color;
}
// The sky stays at its SDR light, unmarked.
fn sky_finished(color: vec3<f32>) -> vec4<f32> {
    if HDR_WRITE_LIGHT {
        if globals.hdr_light.w != 0.0 {
            return vec4(hdr_written(color, 1.0, globals.hdr_settings), 1.0);
        }
        return frame_stored(vec4(color, 1.0));
    }
    return vec4(color, 1.0);
}
@fragment fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    return sky_finished(sky_along_ray(view_ray(in.ndc)));
}
@fragment fn fs_sky_base(in: SkyOut) -> @location(0) vec4<f32> {
    return sky_finished(sky_along_ray_base(view_ray(in.ndc)));
}
// The sunrise/sunset fan as geometry: the clip position is projected by the
// CPU with the sky's unjittered view, and the apex weight (1 at the apex, 0 at
// the rim) interpolates exactly the barycentric the per-pixel test computed.
struct SunriseOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) weight: f32,
}
@vertex fn vs_sunrise(@location(0) clip: vec4<f32>, @location(1) weight: f32) -> SunriseOut {
    return SunriseOut(clip, weight);
}
// The sunrise fan drawn after solid terrain: pinned to the reversed-Z far plane (`z = 0.0`) so
// `CompareFunction::Equal` draws only on pixels untouched by opaque geometry.
@vertex fn vs_sunrise_depth(@location(0) clip: vec4<f32>, @location(1) weight: f32) -> SunriseOut {
    return SunriseOut(vec4(clip.xy, 0.0, clip.w), weight);
}
@fragment fn fs_sunrise(in: SunriseOut) -> @location(0) vec4<f32> {
    return vec4(sky_finished(globals.sunrise.rgb).rgb, in.weight * globals.sunrise.a);
}
// The first-person hand's depth clear inside the world pass: `vs_sky`'s triangle lies at the
// far plane, written over the whole depth target with no colour.
@fragment fn fs_depth_reset(in: SkyOut) -> @location(0) vec4<f32> {
    return vec4(0.0);
}
@fragment fn fs_dark_disc(in: SkyOut) -> @location(0) vec4<f32> {
    let d = view_ray(in.ndc);
    let dist = disc_distance(d, -4.0);
    if dist.x < 0.0 { discard; }
    return frame_stored(vec4(sky_fog(vec3(0.0), dist), 1.0));
}

// rendertype_lines.vsh: screen-space stroke and camera-space depth separation.
fn outline_clip(vertex: u32, start: vec3<f32>, end: vec3<f32>, width: f32) -> vec4<f32> {
    let position = select(start, end, vertex >= 2u);
    let normal = normalize(end - start);
    let view_shrink = 1.0 - 1.0 / 256.0;
    let line_start = globals.view_proj
        * vec4(world_warp_point(position * globals.outline_params.w) * view_shrink, 1.0);
    let line_end = globals.view_proj
        * vec4(world_warp_point((position + normal) * globals.outline_params.w) * view_shrink, 1.0);
    let ndc1 = line_start.xyz / line_start.w;
    let ndc2 = line_end.xyz / line_end.w;
    let screen = globals.outline_params.xy;
    let direction = normalize((ndc2.xy - ndc1.xy) * screen);
    var offset = vec2(-direction.y, direction.x) * width / screen;
    if offset.x < 0.0 { offset = -offset; }
    if vertex % 2u != 0u { offset = -offset; }
    return vec4((ndc1 + vec3(offset, 0.0)) * line_start.w, line_start.w);
}
struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) spherical: f32,
    @location(1) cylindrical: f32,
    @location(2) color: vec4<f32>,
}
@vertex fn vs_line(@builtin(vertex_index) vertex: u32,
    @location(0) start: vec3<f32>, @location(1) end: vec3<f32>,
    @location(2) argb: vec4<f32>, @location(3) width: f32) -> LineOut {
    let position = select(start, end, vertex >= 2u);
    var out: LineOut;
    out.clip = outline_clip(vertex, start, end, width);
    out.spherical = length(position);
    out.cylindrical = max(length(position.xz), abs(position.y));
    // ARGB in a little-endian u32 reads as B, G, R, A.
    out.color = argb.zyxw;
    return out;
}
@fragment fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    return frame_stored(apply_fog(in.color, in.spherical, in.cylindrical));
}
// Gizmo lines (rendertype_lines with a per-vertex colour and LineWidth in
// pixels; no layering transform).
struct DebugLineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) spherical: f32,
    @location(1) cylindrical: f32,
    @location(2) color: vec4<f32>,
}
@vertex fn vs_debug_line(@builtin(vertex_index) vertex: u32,
    @location(0) start: vec3<f32>, @location(1) end: vec3<f32>,
    @location(2) argb: vec4<f32>, @location(3) width: f32) -> DebugLineOut {
    let position = select(start, end, vertex >= 2u);
    let view_shrink = 1.0 - 1.0 / 256.0;
    let line_start = globals.view_proj * vec4(world_warp_point(position) * view_shrink, 1.0);
    let line_end = globals.view_proj * vec4(world_warp_point(position + (end - start)) * view_shrink, 1.0);
    let ndc1 = line_start.xyz / line_start.w;
    let ndc2 = line_end.xyz / line_end.w;
    let screen = globals.outline_params.xy;
    let direction = normalize((ndc2.xy - ndc1.xy) * screen);
    var offset = vec2(-direction.y, direction.x) * width / screen;
    if offset.x < 0.0 { offset = -offset; }
    if vertex % 2u != 0u { offset = -offset; }
    var out: DebugLineOut;
    out.clip = vec4((ndc1 + vec3(offset, 0.0)) * line_start.w, line_start.w);
    out.spherical = length(position);
    out.cylindrical = max(length(position.xz), abs(position.y));
    // ARGB in a little-endian u32 reads as B, G, R, A.
    out.color = argb.zyxw;
    return out;
}
@fragment fn fs_debug_line(in: DebugLineOut) -> @location(0) vec4<f32> {
    return frame_stored(apply_fog(in.color, in.spherical, in.cylindrical));
}
