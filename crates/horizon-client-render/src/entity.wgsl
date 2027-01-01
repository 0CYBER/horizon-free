// Entities, dropped items and particles: camera-relative vertices textured
// from the shared 2D atlas, lit through the same lightmap as terrain.
struct Globals {
    view_proj: mat4x4<f32>,
    fog_color: vec4<f32>,
    fog: vec4<f32>,
    sky_color: vec4<f32>,
    misc: vec4<f32>,
    inverse_view: mat4x4<f32>,
    sunrise: vec4<f32>,
    sun: vec4<f32>,
    // x: sky fog end, y: cloud fog end
    fog_ends: vec4<f32>,
    // Atlas rects (u0, v0, width, height) of end_sky.png and end_portal.png.
    end_portal_sprites: array<vec4<f32>, 2>,
    // x: vanilla's GameTime ((game time % 24000 + partial tick) / 24000)
    // y: Nether cardinal lighting, z: how many dynamic_lights are set,
    // w: the glint scroll clock (`Glint::scroll_ticks`).
    time: vec4<f32>,
    crumbling_sprite: vec4<f32>,
    // Selection outline parameters (read by terrain.wgsl).
    outline_params: vec4<f32>,
    // Horizon Extras' dynamic lights: camera-relative position and level (dynamic_light.rs).
    dynamic_lights: array<vec4<f32>, 16>,
    colored_lights: array<vec4<f32>, 32>,
    colored_count: vec4<u32>,
    emissive_layers: array<vec4<u32>, 128>,
    emissive_count: vec4<u32>,
    sunrise_fan: array<vec4<f32>, 32>,
    filtering: vec4<f32>,
    // HDR output: z 1 with it on; w: apply the no-pack HDR gain; HDR_WRITE_LIGHT independently
    // keeps float alpha as coverage. x and y are unused.
    hdr_light: vec4<f32>,
    // What `hdr_written` reads (hdr_light.wgsl): the display's headroom, the look and debug.
    hdr_settings: vec4<f32>,
    // The view's eye, camera-relative: zero but in a mod's world view. w: how far a merged quad's
    // corners stand out of it (terrain.wgsl's `merged_position`), in blocks per block of distance
    // from that eye.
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
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;
@group(0) @binding(3) var lightmap: texture_2d<f32>;
@group(0) @binding(4) var lightmap_sampler: sampler;
// enchanted_glint_item on its own repeating texture (vanilla's GlintSampler).
@group(0) @binding(5) var glint_tex: texture_2d<f32>;
@group(0) @binding(6) var glint_sampler: sampler;
// The armour layers' GlintSampler: vanilla samples enchanted_glint_armor with
// the same repeating, linearly filtered sampler as the item glint.
@group(0) @binding(7) var glint_armor_tex: texture_2d<f32>;
struct Out {
    @builtin(position) clip: vec4<f32>,
    // uv in .xy, glint_uv in .zw.
    @location(0) uv_glint: vec4<f32>,
    @location(1) color: vec4<f32>,
    // back_color.rgb in .xyz (alpha matches color.a), fog_distance.x in .w.
    @location(2) back_fog_x: vec4<f32>,
    // light_color.rgb in .xyz, fog_distance.y in .w.
    @location(3) light_fog_y: vec4<f32>,
    // Overlays 9 and 10: projection_from_position(gl_Position), the End portal's texProj0.
    // Held cutout items use xy for the UV relative to the quad's origin, in texels.
    @location(4) proj: vec4<f32>,
    // .x: overlay (0..16) | (cull << 16) | (tier << 17)
    // .y: wrap packed as two 16-bit unorms
    // .z: weather_rect.xy packed as two 16-bit unorms
    // .w: weather_rect.zw packed as two 16-bit unorms
    // Held cutout items use zw for the integer UV origin plus one.
    @location(5) @interpolate(flat) flat_data: vec4<u32>,
    // light_color.a: 1.0 in vanilla's lightmap, but a resource pack's core/lightmap may write less.
    @location(6) light_alpha: f32,
}
fn out_overlay(in: Out) -> u32 { return in.flat_data.x & 0xffffu; }
fn out_cull(in: Out) -> u32 { return (in.flat_data.x >> 16u) & 1u; }
fn out_tier(in: Out) -> u32 { return (in.flat_data.x >> 17u) & 0xffu; }
// pack2x16unorm by hand: OpenGL 3.3's GLSL (3.30) has no packUnorm2x16.
fn pack_unorms(v: vec2<f32>) -> u32 {
    let n = vec2<u32>(floor(clamp(v, vec2(0.0), vec2(1.0)) * 65535.0 + 0.5));
    return n.x | (n.y << 16u);
}
fn out_wrap(in: Out) -> vec2<f32> { return unpack2x16unorm(in.flat_data.y); }
fn out_weather_rect(in: Out) -> vec4<f32> {
    return vec4(unpack2x16unorm(in.flat_data.z), unpack2x16unorm(in.flat_data.w));
}
// Shipped light.glsl; normals are already transformed and RGBA8_SNORM packed.
fn entity_light(normal: vec3<f32>, nether: bool) -> f32 {
    let l0 = normalize(vec3(0.2, 1.0, -0.7));
    let l1 = normalize(vec3(-0.2, select(1.0, -1.0, nether), 0.7));
    return min(1.0, (max(0.0, dot(l0, normal)) + max(0.0, dot(l1, normal))) * 0.6 + 0.4);
}
// The OverlayTexture texel entity.vsh fetches (constants from overlay.rs):
// the hurt red alone or with item or armour glint, the white row at column 15 for the
// primed TNT flash (5) and at column overlay - 16 for 16..=31 (a creeper's
// swelling). Alpha 1 changes nothing.
fn overlay_texel(overlay: u32) -> vec4<f32> {
    if overlay == 1u || overlay == 8u || overlay == HURT_ARMOR_GLINT {
        // PvP & HUD's hit colour (pvp.rs `Hit::texel`) rides in colored_count.y; 0 is vanilla's.
        let hit = globals.colored_count.y;
        return select(HURT_OVERLAY, unpack4x8unorm(hit), hit != 0u);
    }
    if overlay == 5u { return vec4(1.0, 1.0, 1.0, WHITE_OVERLAY_ALPHA[15]); }
    if overlay >= 16u && overlay < 32u { return vec4(1.0, 1.0, 1.0, WHITE_OVERLAY_ALPHA[overlay - 16u]); }
    return vec4(1.0);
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
fn entity_vertex(position: vec3<f32>, uv: vec2<f32>,
    overlay: u32, color: vec4<f32>, light: vec4<u32>, normal: vec4<f32>) -> Out {
    return world_vertex(true, position, uv, overlay, color, light, normal);
}
// `bent`: whether the world warp moves the vertex. The sky box and celestial bodies (`vs_sky`)
// sit at infinity and stay flat; clouds, lightning and everything else in the world bend.
fn world_vertex(bent: bool, position: vec3<f32>, uv: vec2<f32>,
    overlay: u32, color: vec4<f32>, light: vec4<u32>, normal: vec4<f32>) -> Out {
    var out: Out;
    out.clip = globals.view_proj * vec4(select(position, world_warp_point(position), bent), 1.0);
    out.proj = vec4(out.clip.xy * 0.5 + out.clip.w * 0.5, out.clip.zw);
    out.uv_glint = vec4(uv, 0.0, 0.0);
    // Celestial bodies, clouds, beacon beams, End portals and breaking cracks are unlit.
    let unlit = overlay == 2u || overlay == 4u || overlay == 6u || overlay == 9u || overlay == 10u
        || overlay == 11u || overlay == 12u;
    var light_rgb = vec3(1.0);
    out.light_alpha = 1.0;
    if !unlit {
        let l = vec2(max(f32(light.y), dynamic_block_light(position)), f32(light.x));
        let lm = textureSampleLevel(lightmap, lightmap_sampler,
            clamp(l / 256.0 + 0.5 / 16.0, vec2(0.5 / 16.0), vec2(15.5 / 16.0)), 0.0);
        light_rgb = lm.rgb;
        out.light_alpha = lm.a;
        if globals.colored_count.x > 0u {
            light_rgb = min(light_rgb + native_colored_light(position), vec3(1.0));
        }
    }
    // Overlay 6 (beacon beams): the light bytes carry the sprite's v range; 11 and 12
    // (cracks): the destroy stage sprite's origin.
    let wrap = vec2(f32(light.x | (light.y << 8u)), f32(light.z | (light.w << 8u))) / 65535.0;
    // minecraft_mix_light: the vertex colour times the cardinal light only.
    var c = color;
    var back = c;
    // Normal w: 0 keeps the baked colour, +-127 shades by the normal, and a small positive 1
    // keeps the baked colour but culls back faces (entitySolid models such as the decorated pot).
    // -126/127 shades like -127 and also culls (entityCutoutCull models such as the bat, and the
    // entitySolid decorated pot).
    let cull = select(0u, 1u, (normal.w > 0.0 && normal.w < 0.5) || (normal.w < 0.0 && normal.w > -0.996));
    if abs(normal.w) >= 0.5 {
        c = vec4(c.rgb * entity_light(normal.xyz, globals.time.y != 0.0), c.a);
        back = select(c, vec4(back.rgb * entity_light(-normal.xyz, globals.time.y != 0.0), back.a), normal.w < 0.0);
    }
    out.color = c;
    // Sky geometry (clouds, celestial bodies) is exempt from render-distance fog.
    let eye = position - globals.view_origin.xyz;
    var fog_x = select(length(eye), 0.0, overlay >= 2u && overlay <= 4u);
    let fog_y = select(max(length(eye.xz), abs(eye.y)), 0.0, overlay >= 2u && overlay <= 4u);
    if overlay == 4u { fog_x = length(position); }
    out.back_fog_x = vec4(back.rgb, fog_x);
    out.light_fog_y = vec4(light_rgb, fog_y);
    out.flat_data = vec4((overlay & 0xffffu) | (cull << 16u), pack_unorms(wrap), 0u, 0u);
    return out;
}
@vertex fn vs_entity(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) overlay: u32, @location(3) color: vec4<f32>, @location(4) light: vec4<u32>,
    @location(5) normal: vec4<f32>, @location(6) glint_uv: vec2<f32>) -> Out {
    var out = entity_vertex(position, uv, overlay & 0xffffu, color, light, normal);
    out.uv_glint = vec4(uv, glint_uv);
    out.flat_data.x |= ((overlay >> 16u) & 0xffu) << 17u;
    let material = overlay & 0xffffu;
    if (overlay & 0x80000000u) != 0u && (material == 0u || material == 7u) {
        // HAND_UV_ORIGIN (EntityBatch::set_hand_uv_origins). Keep the original atlas
        // UVs and the glint intact for shaders that read them.
        let size = vec2<f32>(textureDimensions(atlas));
        let origin = floor(vec2<f32>(light.zw) * (size / 256.0));
        out.proj = vec4(uv * size - origin, out.proj.zw);
        out.flat_data = vec4(out.flat_data.xy, vec2<u32>(origin) + vec2(1u));
    }
    return out;
}
// The sky box and celestial bodies: `vs_entity`, unbent by the world warp.
@vertex fn vs_sky(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) overlay: u32, @location(3) color: vec4<f32>, @location(4) light: vec4<u32>,
    @location(5) normal: vec4<f32>, @location(6) glint_uv: vec2<f32>) -> Out {
    var out = world_vertex(false, position, uv, overlay & 0xffffu, color, light, normal);
    out.uv_glint = vec4(uv, glint_uv);
    out.flat_data.x |= ((overlay >> 16u) & 0xffu) << 17u;
    return out;
}
// Retained bolt-local geometry, translated using the same f64 camera
// subtraction as the former CPU path before adding each local f32 position.
// The bolt offset is instance attribute 7: 6 is the entity vertex's glint UV.
@vertex fn vs_lightning(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) overlay: u32, @location(3) color: vec4<f32>, @location(4) light: vec4<u32>, @location(5) normal: vec4<f32>,
    @location(7) offset: vec3<f32>) -> Out {
    var out = entity_vertex(offset + position, uv, overlay & 0xffffu, color, light, normal);
    out.flat_data.x |= ((overlay >> 16u) & 0xffu) << 17u;
    return out;
}
struct CloudInfo {
    offset: vec4<f32>,
    colors: array<vec4<f32>, 4>,
    faces: array<vec4<u32>, 4>,
}
@group(1) @binding(0) var<uniform> cloud: CloudInfo;
struct CloudCorner {
    position: vec3<f32>,
    light: u32,
}
// One corner of the quad an instance holds (`clouds::Quad::packed`): the cell's X and Z from
// the snapped origin, and the face, whose corners and colour `clouds::FACE_BITS` gives.
fn cloud_quad(quad: u32, corner: u32) -> CloudCorner {
    let face = quad & 15u;
    let bits = cloud.faces[face >> 2u][face & 3u];
    let at = bits >> (3u * corner);
    let cell = vec2(f32(bitcast<i32>(quad) >> 18u), f32(bitcast<i32>(quad << 14u) >> 18u));
    let far = vec3(f32(at & 1u), f32((at >> 1u) & 1u), f32((at >> 2u) & 1u));
    let position = vec3(cell.x * 12.0, 0.0, cell.y * 12.0) + far * vec3(12.0, 4.0, 12.0);
    return CloudCorner(position + cloud.offset.xyz, (bits >> 12u) & 3u);
}
// `clouds.vsh` and `clouds.fsh`: unlit and untextured (their sprite is opaque white), so they
// pass on only the colour and the distance the fog fades them by, not `entity_vertex`'s `Out`.
struct CloudOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) color: vec4<f32>,
    @location(1) fog_dist: f32,
}
@vertex fn vs_cloud(@location(0) quad: u32, @builtin(vertex_index) corner: u32) -> CloudOut {
    let outside = cloud.offset.y > 0.0 || cloud.offset.y + 4.0 < 0.0;
    // Only the small Classic near list flips the redundant sign bit of packed X.
    let near = cloud.offset.w > 0.0 && ((quad >> 30u) ^ (quad >> 31u)) % 2u != 0u;
    let packed = select(quad, quad ^ (1u << 30u), near);
    if outside && !near {
        let face = quad & 15u;
        // Inward faces outside the slab otherwise follow the snapped origin. The near list,
        // where present, also replaces the exterior faces of its camera-centred rings.
        var skip = face >= 6u && face < 12u;
        if cloud.offset.w > 0.0 {
            let cell = vec2(f32(bitcast<i32>(quad) >> 18u), f32(bitcast<i32>(quad << 14u) >> 18u));
            let rel = abs(cell - floor(-cloud.offset.xz / 12.0));
            skip = skip || rel.x + rel.y <= cloud.offset.w;
        }
        if skip {
            return CloudOut(vec4(0.0, 0.0, 0.0, 1.0), vec4(0.0), 0.0);
        }
    }
    let at = cloud_quad(packed, corner);
    return CloudOut(globals.view_proj * vec4(world_warp_point(at.position), 1.0),
        cloud.colors[at.light], length(at.position));
}
@fragment fn fs_cloud(in: CloudOut) -> @location(0) vec4<f32> {
    // Alpha fades out towards the cloud fog end.
    let color = vec4(in.color.rgb,
        in.color.a * (1.0 - linear_fog(in.fog_dist, 0.0, globals.fog_ends.y)));
    if HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 {
        return vec4(hdr_written(color.rgb, 1.0, globals.hdr_settings), color.a);
    }
    return frame_stored(color);
}
// rendertype_end_portal.fsh: the layer colours.
// Switch instead of a dynamically indexed constant array: older OpenGL drivers
// (e.g. Intel HD 4000 ig7icd64.dll) crash in the GLSL compiler on dynamic array indexing.
fn portal_color(i: i32) -> vec3<f32> {
    switch i {
        case 0: { return vec3(0.022087, 0.098399, 0.110818); }
        case 1: { return vec3(0.011892, 0.095924, 0.089485); }
        case 2: { return vec3(0.027636, 0.101689, 0.100326); }
        case 3: { return vec3(0.046564, 0.109883, 0.114838); }
        case 4: { return vec3(0.064901, 0.117696, 0.097189); }
        case 5: { return vec3(0.063761, 0.086895, 0.123646); }
        case 6: { return vec3(0.084817, 0.111994, 0.166380); }
        case 7: { return vec3(0.097489, 0.154120, 0.091064); }
        case 8: { return vec3(0.106152, 0.131144, 0.195191); }
        case 9: { return vec3(0.097721, 0.110188, 0.187229); }
        case 10: { return vec3(0.133516, 0.138278, 0.148582); }
        case 11: { return vec3(0.070006, 0.243332, 0.235792); }
        case 12: { return vec3(0.196766, 0.142899, 0.214696); }
        case 13: { return vec3(0.047281, 0.315338, 0.321970); }
        case 14: { return vec3(0.204675, 0.390010, 0.302066); }
        default: { return vec3(0.080955, 0.314821, 0.661491); }
    }
}
// textureProj on a repeating texture that lives in the atlas at `rect`.
fn portal_sample(rect: vec4<f32>, p: vec4<f32>) -> vec3<f32> {
    let st = fract(p.xy / p.w);
    return textureSampleLevel(atlas, atlas_sampler, rect.xy + st * rect.zw, 0.0).rgb;
}
// texProj0 * end_portal_layer(layer): the row vector through mat4(scale * rotate),
// translate and SCALE_TRANSLATE in turn.
fn portal_layer(p: vec4<f32>, layer: f32) -> vec4<f32> {
    let a = radians((layer * layer * 4321.0 + layer * 9.0) * 2.0);
    let c = cos(a);
    let s = sin(a);
    let k = (4.5 - layer / 4.0) * 2.0;
    var v = vec4(k * (c * p.x - s * p.y), k * (s * p.x + c * p.y), p.z, p.w);
    v = vec4(v.x + 17.0 / layer * v.w, v.y + (2.0 + layer / 1.5) * (globals.time.x * 1.5) * v.w, v.z, v.w);
    return vec4(0.5 * v.x + 0.25 * v.w, 0.5 * v.y + 0.25 * v.w, v.z, v.w);
}
fn linear_fog(d: f32, start: f32, end: f32) -> f32 {
    if d <= start { return 0.0; }
    if d >= end { return 1.0; }
    return (d - start) / (end - start);
}
// TextureTransform.setupGlintTexturing(0.16), ARMOR_ENTITY_GLINT_TEXTURING.
// globals.time.w is (Util.getMillis() * glintSpeed * 8) modulo 330000, the
// common period of both offsets.
fn armor_glint_uv(model: vec2<f32>) -> vec2<f32> {
    let ticks = globals.time.w;
    let offset0 = (ticks % 110000.0) / 110000.0;
    let offset1 = (ticks % 30000.0) / 30000.0;
    let angle = 0.17453292;
    let c = cos(angle);
    let s = sin(angle);
    let scaled = model * 0.16;
    return vec2(scaled.x * c - scaled.y * s - offset0,
                scaled.x * s + scaled.y * c + offset1);
}
// PvP & HUD's glint colour (pvp.rs `Tweaks::glint_texel`, 0 for vanilla's): the sample's
// brightest channel over the chosen colour, so the shimmer keeps its pattern and strength.
fn tinted_glint(glint: vec4<f32>, packed: u32) -> vec4<f32> {
    if packed == 0u { return glint; }
    let tint = unpack4x8unorm(packed).rgb;
    return vec4(max(glint.r, max(glint.g, glint.b)) * tint, glint.a);
}
// RenderPipelines.GLINT: the source colour is scaled by itself, so `GlintAlpha`
// is squared along with the sample.
fn glint_over(color: vec4<f32>, glint: vec4<f32>) -> vec4<f32> {
    let alpha = globals.fog_ends.w;
    let g = alpha * tinted_glint(glint, globals.colored_count.z);
    return vec4(color.rgb + g.rgb * g.rgb, max(color.a, alpha));
}
// CRUMBLING_UV_BEGIN
fn crumbling_uv(uv: vec2<f32>, packed_origin: vec2<f32>, sprite_size: vec2<f32>, dimensions: vec2<u32>) -> vec2<f32> {
    let size = vec2<f32>(dimensions);
    // Undo stage_light's 16-bit quantization before adding local texels. Otherwise
    // different stages can fall on opposite sides of a nearest-sampling boundary.
    let origin = round(packed_origin * size);
    let extent = max(round(sprite_size * size), vec2(1.0));
    let local = min(floor(fract(uv) * extent), extent - vec2(1.0));
    return (origin + local + vec2(0.5)) / size;
}
// CRUMBLING_UV_END
@fragment fn fs_entity(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return entity_written_color(in, entity_color(in, front));
}
// Takes entity_color's result rather than calling it: FXC (DX12) fails with "argument pulled into
// unrelated predicate" when entity_color's discards sit a function call below the entry point.
fn entity_written_color(in: Out, color: vec4<f32>) -> vec4<f32> {
    let overlay = out_overlay(in);
    if HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 && overlay != 11u && overlay != 12u {
        return vec4(hdr_written(color.rgb, hdr_entity_mark(in), globals.hdr_settings), color.a);
    }
    if FRAME_LINEAR && (overlay == 11u || overlay == 12u) {
        // The cracks scale what is under them by twice their colour (CRUMBLING_BLEND). Vanilla's
        // product is in gamma, so under light it is (2c)^2.2: they give half of that.
        return vec4(pow(2.0 * max(color.rgb, vec3(0.0)), vec3(2.2)) * 0.5, color.a);
    }
    return frame_stored(color);
}
// `fs_entity` in a clipped world view (gfx/world_views.rs's `ENTITY_MARGIN`), whose pipeline has
// no constant bias: after clipping, so the plane cuts entities where it cuts terrain, each pixel
// comes forward by `world_view.y` over its w (`proj.w`), a share of its distance.
struct ClippedEntity {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}
@fragment fn fs_entity_clipped(in: Out, @builtin(front_facing) front: bool) -> ClippedEntity {
    let color = entity_written_color(in, entity_color(in, front));
    return ClippedEntity(color, min(in.clip.z + globals.world_view.y / in.proj.w, 1.0));
}
// Plain text has no source gain. Glow ink still carries its tier if one of a
// pack's page programs was refused and we draw the shared atlas instead.
fn world_text_color(in: Out, color: vec4<f32>) -> vec4<f32> {
    if out_tier(in) != 0u { return entity_written_color(in, color); }
    return frame_stored(color);
}
@fragment fn fs_world_text(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return world_text_color(in, entity_color(in, front));
}
@fragment fn fs_entity_unmarked(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return frame_stored(entity_color(in, front));
}
// A generated item's face overlaps its sides by only a fraction of a texel at a
// grazing angle. Pick the nearest texel before adding the large atlas origin back,
// so rounding cannot put a pixel through the transparent side of the edge (#29767).
fn entity_atlas_uv(in: Out) -> vec2<f32> {
    if in.flat_data.z == 0u { return in.uv_glint.xy; }
    let origin = vec2<f32>(in.flat_data.zw - vec2(1u));
    return (origin + floor(in.proj.xy) + 0.5) / vec2<f32>(textureDimensions(atlas));
}
fn entity_color(in: Out, front: bool) -> vec4<f32> {
    let overlay = out_overlay(in);
    let wrap = out_wrap(in);
    var uv = entity_atlas_uv(in);
    let glint_uv = in.uv_glint.zw;
    if overlay == 6u { uv.y = wrap.x + fract(uv.y) * wrap.y; }
    if overlay == 11u || overlay == 12u {
        // Each crack's stage sprite: its origin in the light bytes, its size in glint_uv (breaking::sprite).
        uv = crumbling_uv(uv, wrap, glint_uv, textureDimensions(atlas));
    }
    let texel = textureSample(atlas, atlas_sampler, uv);
    var tint = select(vec4(in.back_fog_x.xyz, in.color.a), in.color, front);
    if overlay == 38u {
        // RenderPipelines.ENTITY_CUTOUT_DISSOLVE (entity.fsh's DISSOLVE): gone where the vertex
        // alpha is below the mask's (its atlas UV in glint_uv), the rest drawn opaque.
        if tint.a < textureSampleLevel(atlas, atlas_sampler, glint_uv, 0.0).a { discard; }
        tint.a = 1.0;
    }
    var color = texel * tint;
    if overlay == 9u || overlay == 10u {
        // rendertype_end_portal: end_sky and PORTAL_LAYERS (15 for portals, 16
        // for gateways) layers of end_portal.png projected from the screen.
        let layers = select(15, 16, overlay == 10u);
        var c = portal_sample(globals.end_portal_sprites[0], in.proj) * portal_color(0);
        for (var i = 0; i < layers; i++) {
            c += portal_sample(globals.end_portal_sprites[1], portal_layer(in.proj, f32(i + 1))) * portal_color(i);
        }
        color = vec4(c, 1.0);
    } else if overlay == 4u {
        // clouds.fsh: alpha fades out towards the cloud fog end.
        return vec4(color.rgb, color.a * (1.0 - linear_fog(in.back_fog_x.w, 0.0, globals.fog_ends.y)));
    }
    // entity.fsh/item.fsh's ALPHA_CUTOUT tests the texel before the tint multiplies in,
    // so a tint with alpha 0 (a bare-RGB dye default, #22148) never discards a cutout
    // quad. Text (35, 39, 40), crumbling (11, 12), the portals (9, 10, whose colour
    // above forced alpha 1) and translucent particles (15) keep the multiplied test
    // their own shaders use (text.fsh/particle.fsh test color.a after the tint).
    let cutout_alpha = select(texel.a, color.a,
        overlay == 35u || overlay == 39u || overlay == 40u || overlay == 15u
            || overlay == 11u || overlay == 12u || overlay == 9u || overlay == 10u);
    if cutout_alpha < 0.1 || (out_cull(in) != 0u && !front) { discard; }
    // entity.fsh calculateFinalColor: the overlay (hurt red, TNT white) over the
    // lit texture, then the lightmap, then the glint and fog.
    let overlay_color = overlay_texel(overlay);
    color = vec4(mix(overlay_color.rgb, color.rgb, overlay_color.a), color.a);
    color *= vec4(in.light_fog_y.xyz, in.light_alpha);
    if overlay == 7u || overlay == 8u || overlay == 33u {
        // 33: a translucent item with the glint.
        // Enchantment glint: item.fsh's GLINT path, sampled from
        // enchanted_glint_item at the `GLINT_TEXTURING` UV.
        color = glint_over(color, textureSample(glint_tex, glint_sampler, glint_uv));
    } else if overlay == 46u {
        // 46: a foil item faded by its caller (`FADED_GLINT_ITEM_OVERLAY`): the glint
        // adds its shimmer, but `glint_over`'s alpha floor (`max(color.a, GlintAlpha)`)
        // would stop the fade part-way, so the caller's alpha is kept.
        let faded_alpha = color.a;
        color = glint_over(color, textureSample(glint_tex, glint_sampler, glint_uv));
        color.a = faded_alpha;
    } else if overlay == 36u || overlay == HURT_ARMOR_GLINT {
        // Enchanted armour (mobs::render::ARMOR_GLINT): enchanted_glint_armor at the scrolling model UV.
        color = glint_over(
            color,
            textureSample(glint_armor_tex, glint_sampler, armor_glint_uv(glint_uv)),
        );
    }
    let f = max(linear_fog(in.back_fog_x.w, globals.fog.x, globals.fog.y),
                linear_fog(in.light_fog_y.w, globals.fog.z, globals.fog.w));
    return vec4(mix(color.rgb, globals.fog_color.rgb, f * globals.fog_color.a), color.a);
}

// rendertype_outline.fsh: the vertex colour (the team colour; outline vertices carry no
// normal, so no cardinal light) wherever the texture is not fully clear.
// rendertype_entity_shadow.fsh: the shadow texture times the vertex colour,
// then fog, with no alpha cutout, so a faint shadow in dim light still draws.
@fragment fn fs_entity_shadow(in: Out) -> @location(0) vec4<f32> {
    return frame_stored(shadow_color(in));
}
fn shadow_color(in: Out) -> vec4<f32> {
    var color = textureSample(atlas, atlas_sampler, in.uv_glint.xy) * in.color;
    color *= vec4(in.light_fog_y.xyz, in.light_alpha);
    let f = max(linear_fog(in.back_fog_x.w, globals.fog.x, globals.fog.y),
                linear_fog(in.light_fog_y.w, globals.fog.z, globals.fog.w));
    return vec4(mix(color.rgb, globals.fog_color.rgb, f * globals.fog_color.a), color.a);
}

@fragment fn fs_outline(in: Out) -> @location(0) vec4<f32> {
    if textureSample(atlas, atlas_sampler, in.uv_glint.xy).a == 0.0 { discard; }
    return vec4(in.color.rgb, 1.0);
}

// HDR's mark (hdr_look.wgsl `hdr_mark`) of a light-giving particle's or entity's pixel, the
// way terrain.wgsl works out a light source's.
fn hdr_entity_mark(in: Out) -> f32 {
    let overlay = out_overlay(in);
    var uv = entity_atlas_uv(in);
    if overlay == 6u {
        let wrap = out_wrap(in);
        uv.y = wrap.x + fract(uv.y) * wrap.y;
    }
    let texel = textureSample(atlas, atlas_sampler, uv);
    let tier = out_tier(in);
    // What gives no light stays unmarked.
    if texel.a < 0.1 || tier == 0u { return 1.0; }
    // Fog hides a light source as it hides everything else.
    let fogged = max(linear_fog(in.back_fog_x.w, globals.fog.x, globals.fog.y),
        linear_fog(in.light_fog_y.w, globals.fog.z, globals.fog.w)) * globals.fog_color.a;
    // A layer that fades (the warden's) shines by what's left of it.
    let y = brightness(texel.rgb * in.color.rgb) * in.color.a * (1.0 - fogged);
    return hdr_mark(tier, y);
}

fn celestial_color(in: Out) -> vec4<f32> {
    let overlay = out_overlay(in);
    // RenderPipelines.DRAGON_RAYS / rendertype_lightning.fsh: untextured
    // vertex colour, with fog fading both RGB and alpha before additive blending.
    if overlay == 37u {
        let fog = max(linear_fog(in.back_fog_x.w, globals.fog.x, globals.fog.y),
                      linear_fog(in.light_fog_y.w, globals.fog.z, globals.fog.w));
        return in.color * (1.0 - fog);
    }
    let color = textureSample(atlas, atlas_sampler, in.uv_glint.xy) * in.color * vec4(in.light_fog_y.xyz, in.light_alpha);
    if overlay == 45u {
        // An additive particle (mod `ParticleBlend::Additive` or Polytone `additive_translucent`):
        // the fog over its colour, as vanilla's particle.fsh, under the additive blend (no alpha
        // cutout: its faint texels add up).
        let f = max(linear_fog(in.back_fog_x.w, globals.fog.x, globals.fog.y),
                    linear_fog(in.light_fog_y.w, globals.fog.z, globals.fog.w));
        return vec4(mix(color.rgb, globals.fog_color.rgb, f * globals.fog_color.a), color.a);
    }
    return color;
}
@fragment fn fs_celestial(in: Out) -> @location(0) vec4<f32> {
    let color = celestial_color(in);
    if HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 {
        return vec4(hdr_written(color.rgb, hdr_entity_mark(in), globals.hdr_settings), color.a);
    }
    return frame_stored(color);
}

// The sky's celestial pass (sun, moon, the End sky): fs_celestial's light,
// premultiplied for an additive (one, one) blend. On the float frame, where the world is
// lifted, a texel past its tier's window shines at the mark (hdr_mark) of its tier, so the
// sun's and moon's discs shine; the dark rest of their quads and the dim End sky stay
// unmarked.
@fragment fn fs_sky_celestial(in: Out) -> @location(0) vec4<f32> {
    return sky_celestial(in);
}
fn sky_celestial(in: Out) -> vec4<f32> {
    let color = celestial_color(in);
    let added = color.rgb * color.a;
    // The sun at the brightest tier, the moon at its own (in.tier); geometry that sets
    // none (the End sky, the End flash) stays brightest.
    let tier = out_tier(in);
    let resolved_tier = select(tier, 4u, tier == 0u);
    let y = brightness(added);
    // Only what's past the tier's window takes the mark: a soft edge keeps the sky's light,
    // or it would come out darker than the sky around it.
    let full = hdr_lifts_fully(resolved_tier, y);
    if HDR_WRITE_LIGHT && globals.hdr_light.w != 0.0 {
        return vec4(hdr_written(added, select(1.0, hdr_mark(resolved_tier, y), full), globals.hdr_settings), color.a);
    }
    // Premultiplied after the decode: the light the texel adds, at its coverage.
    if HDR_WRITE_LIGHT { return vec4(frame_stored(color).rgb * color.a, color.a); }
    return vec4(added, 0.0);
}

// The sun in Horizon's lifted world (gfx/celestial.rs): its disc shows vanilla's colour, the sky
// plus the sun clipped at white channel by channel, with white at S: the scene's peak, and on a
// display above it the display's, up to a cap (hdr_look.wgsl `hdr_sun_peak` of the display's
// headroom, `hdr_settings.x`). The sky under it is vanilla's, at paper white, so in the frame's
// encoding that is min(S * sun + S * frame, S): this pass blends src + frame * alpha, then
// fs_sky_sun_clip takes the min. Added in the frame's gamma instead, sky and sun pass S and the
// tone curve's hold flattens the disc in the sky's hue. w is the very bright tier's lift by the
// texel's brightness (hdr_mark's): from 0 (sun.png's faint halo, the moon) to 1 both passes go
// smoothly from fs_sky_celestial's add to the clipped disc.
fn sun_weight(in: Out, added: vec3<f32>) -> f32 {
    let w = hdr_lift(4u, brightness(added));
    return select(0.0, w, out_tier(in) == 4u);
}
@fragment fn fs_sky_sun(in: Out) -> @location(0) vec4<f32> {
    let color = celestial_color(in);
    let added = color.rgb * color.a;
    let w = sun_weight(in, added);
    let peak = hdr_sun_peak(globals.hdr_settings.x);
    let sun = hdr_written_sun(added, globals.hdr_settings);
    return vec4(mix(sky_celestial(in).rgb, sun, w), mix(1.0, pow(peak, 1.0 / 2.2), w));
}
// The clip at S in the frame's encoding where w is 1, none (half float's largest) where it is 0.
@fragment fn fs_sky_sun_clip(in: Out) -> @location(0) vec4<f32> {
    let color = celestial_color(in);
    let peak = pow(hdr_sun_peak(globals.hdr_settings.x), 1.0 / 2.2);
    return vec4(vec3(peak / max(sun_weight(in, color.rgb * color.a), peak / 65504.0)), 1.0);
}

// RenderPipelines.ENERGY_SWIRL (entity.fsh with EMISSIVE and NO_OVERLAY): the sprite, scrolled by
// the UV and repeated within itself, times the layer colour 0xFF808080, unlit; the pipeline adds
// it to the frame. The light bytes carry the sprite's origin and the colour bytes its size, both
// as breaking::stage_light packs them.
fn energy_swirl_base(in: Out) -> vec4<f32> {
    let overlay = out_overlay(in);
    let uv = in.uv_glint.xy;
    if overlay == 47u {
        if textureSample(atlas, atlas_sampler, uv).a < 0.1 { discard; }
        let alpha = globals.fog_ends.w;
        let g = alpha * tinted_glint(
            textureSample(glint_armor_tex, glint_sampler, armor_glint_uv(in.uv_glint.zw)),
            globals.colored_count.z,
        );
        return vec4(g.rgb * g.rgb, 1.0);
    }
    let bytes = round(in.color * 255.0);
    let size = vec2(bytes.x + bytes.y * 256.0, bytes.z + bytes.w * 256.0) / 65535.0;
    let color = textureSample(atlas, atlas_sampler, crumbling_uv(uv, out_wrap(in), size, textureDimensions(atlas)));
    if color.a < 0.1 { discard; }
    return vec4(color.rgb * (128.0 / 255.0), color.a);
}
fn energy_swirl_fog(in: Out) -> f32 {
    let f = max(linear_fog(in.back_fog_x.w, globals.fog.x, globals.fog.y),
                linear_fog(in.light_fog_y.w, globals.fog.z, globals.fog.w));
    return f * globals.fog_color.a;
}
@fragment fn fs_energy_swirl(in: Out) -> @location(0) vec4<f32> {
    let color = energy_swirl_base(in);
    if out_overlay(in) == 47u {
        return frame_stored(vec4(color.rgb * (1.0 - energy_swirl_fog(in)), 0.0));
    }
    return frame_stored(vec4(mix(color.rgb, globals.fog_color.rgb, energy_swirl_fog(in)), color.a));
}

// RenderPipelines.WATER_MASK: depth only (the pipeline masks the colour off).
@fragment fn fs_water_mask() -> @location(0) vec4<f32> {
    return vec4(0.0);
}

// WEATHER_MATH_BEGIN
// Unsigned 64-bit helpers (low word first). Snow adds a random double to a
// float drift before casting to float. Retaining the 53-bit base avoids early
// rounding, including ties, without requiring optional GPU float64 support.
fn weather_shr_jam(v: vec2<u32>, n: u32) -> vec2<u32> {
    if n == 0u { return v; }
    if n < 32u {
        return vec2((v.x >> n) | (v.y << (32u - n)) | select(0u, 1u, (v.x << (32u - n)) != 0u), v.y >> n);
    }
    if n == 32u { return vec2(v.y | select(0u, 1u, v.x != 0u), 0u); }
    if n < 64u {
        return vec2((v.y >> (n - 32u)) | select(0u, 1u, v.x != 0u || (v.y << (64u - n)) != 0u), 0u);
    }
    return vec2(select(0u, 1u, any(v != vec2(0u))), 0u);
}
fn weather_add64(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let lo = a.x + b.x;
    return vec2(lo, a.y + b.y + select(0u, 1u, lo < a.x));
}
fn weather_sub64(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    return vec2(a.x - b.x, a.y - b.y - select(0u, 1u, a.x < b.x));
}
fn weather_double_plus_float(base: vec2<u32>, delta: f32) -> f32 {
    // The random base is nonnegative and either zero or >= 2^-53.
    if all(base == vec2(0u)) { return select(delta, 0.0, delta == 0.0); }
    let db = bitcast<u32>(delta);
    let mag = db & 0x7fffffffu;
    let be = i32((base.y >> 20u) & 2047u) - 1023;
    var de = i32(mag >> 23u) - 127;
    var dm = (mag & 0x7fffffu) | 0x800000u;
    if mag < 0x800000u {
        dm = mag;
        if dm == 0u { de = -200; }
        else {
            let shift = countLeadingZeros(dm) - 8u;
            dm <<= shift;
            de = -126 - i32(shift);
        }
    }
    let e = max(be, de);
    // Leading significand bit at 61, with room for addition and guard bits.
    var a = vec2(base.x << 9u, ((base.y & 0xfffffu) | 0x100000u) << 9u | (base.x >> 23u));
    var b = vec2(0u, dm << 6u);
    a = weather_shr_jam(a, u32(e - be));
    b = weather_shr_jam(b, u32(e - de));
    var sign = 0u;
    var value: vec2<u32>;
    if (db >> 31u) == 0u { value = weather_add64(a, b); }
    else if a.y > b.y || (a.y == b.y && a.x >= b.x) { value = weather_sub64(a, b); }
    else { value = weather_sub64(b, a); sign = 0x80000000u; }
    if all(value == vec2(0u)) { return 0.0; }
    let leading = select(31u - countLeadingZeros(value.x), 63u - countLeadingZeros(value.y), value.y != 0u);
    var exponent = e + i32(leading) - 61;
    // Normalize the leading bit to 62. After jamming, bit 38 is the guard
    // bit and bits 0..37 distinguish a tie from a value above the midpoint.
    let shift = 62u - leading;
    if shift >= 32u { value = vec2(0u, value.x << (shift - 32u)); }
    else if shift != 0u { value = vec2(value.x << shift, (value.y << shift) | (value.x >> (32u - shift))); }
    // Vanilla first rounds the addition to double, then casts to float.
    // Round at bit 10 (53 retained bits) before the 24-bit rounding below;
    // otherwise a double-rounding midpoint can select the wrong float.
    let double_guard = (value.x & 512u) != 0u;
    let double_sticky = (value.x & 511u) != 0u;
    let double_odd = (value.x & 1024u) != 0u;
    value.x &= 0xfffffc00u;
    if double_guard && (double_sticky || double_odd) {
        value = weather_add64(value, vec2(1024u, 0u));
    }
    if (value.y & 0x80000000u) != 0u {
        value = weather_shr_jam(value, 1u);
        exponent += 1;
    }
    var mantissa = value.y >> 7u;
    let guard = (value.y & 64u) != 0u;
    let sticky = (value.y & 63u) != 0u || value.x != 0u;
    if guard && (sticky || (mantissa & 1u) != 0u) { mantissa += 1u; }
    if mantissa >= 0x1000000u { mantissa >>= 1u; exponent += 1; }
    return bitcast<f32>(sign | (u32(exponent + 127) << 23u) | (mantissa & 0x7fffffu));
}
fn weather_phase(animation: vec4<f32>, bases: vec4<u32>, snow: u32, time: vec4<f32>) -> vec2<f32> {
    if snow == 0u {
        let ticks = time.x + animation.y;
        let t = ticks + time.z;
        let step = -t / 32.0;
        let offset = step * animation.x;
        return vec2(0.0, offset % 32.0);
    }
    let t = time.x + time.z;
    let u_time = t * 0.01;
    let du = u_time * animation.z;
    let v_time = t * animation.w;
    let dv = v_time * 0.001;
    let u = weather_double_plus_float(bases.xy, du);
    let v = weather_double_plus_float(bases.zw, dv);
    let fall_time = time.y + time.z;
    let fall = -fall_time / 512.0;
    return vec2(u, fall + v);
}
// Atlas sampler is nearest with no mipmaps. Clamp the integer texel inside
// the sprite even when a fractional coordinate rounds up at its far edge.
fn weather_texel(uv: vec2<f32>, rect: vec4<f32>, dimensions: vec2<u32>) -> vec2<i32> {
    let size = vec2<f32>(dimensions);
    let origin = vec2<i32>(round(rect.xy * size));
    let extent = max(vec2<i32>(round(rect.zw * size)), vec2(1));
    let local = min(vec2<i32>(floor(fract(uv) * vec2<f32>(extent))), extent - vec2(1));
    return origin + local;
}
// WEATHER_MATH_END

struct WeatherTime { values: vec4<f32> }
@group(1) @binding(1) var<uniform> weather_time: WeatherTime;
@vertex fn vs_weather(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) rect: vec4<f32>, @location(3) animation: vec4<f32>,
    @location(4) bases: vec4<u32>, @location(5) color: vec4<f32>,
    @location(6) light: vec4<u32>, @location(7) snow: u32) -> Out {
    let phase = weather_phase(animation, bases, snow, weather_time.values);
    var out = entity_vertex(position, uv + phase, 0u, color, light, vec4(0.0));
    out.flat_data.z = pack_unorms(rect.xy);
    out.flat_data.w = pack_unorms(rect.zw);
    return out;
}
@fragment fn fs_weather(in: Out) -> @location(0) vec4<f32> {
    return frame_stored(weather_color(in));
}
fn weather_color(in: Out) -> vec4<f32> {
    // Repeat within this sprite, never across the atlas. The atlas uses nearest
    // filtering and no mipmaps, so fractional UVs have no seam derivatives.
    let texel = weather_texel(in.uv_glint.xy, out_weather_rect(in), textureDimensions(atlas));
    var color = textureLoad(atlas, texel, 0) * in.color;
    if color.a < 0.1 { discard; }
    color *= vec4(in.light_fog_y.xyz, in.light_alpha);
    let f = max(linear_fog(in.back_fog_x.w, globals.fog.x, globals.fog.y),
                linear_fog(in.light_fog_y.w, globals.fog.z, globals.fog.w));
    return vec4(mix(color.rgb, globals.fog_color.rgb, f * globals.fog_color.a), color.a);
}

// The classic pass draws a sparse rain or snow texture as its visible streaks
// only (weather.rs `streaks`): one instance a column, one quad per streak and
// texture repeat, rasterizing the same texels vanilla's one quad would keep.
struct WeatherCover {
    // x: rectangles, y: copies across (rain's u stays in one repeat, snow drifts).
    info: vec4<u32>,
    // Texels of the sprite: x0, y0, x1, y1.
    rects: array<vec4<u32>, 256>,
}
@group(2) @binding(0) var<uniform> weather_cover: WeatherCover;
struct StreakOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // The sprite's size in .xy; its origin less this quad's whole repeats in .zw.
    @location(1) @interpolate(flat) sprite: vec4<i32>,
    // This quad's texels, counted from uv 0: x0, y0, x1, y1.
    @location(2) @interpolate(flat) bounds: vec4<i32>,
    @location(3) color: vec4<f32>,
    // Lightmap rgb and alpha.
    @location(4) light: vec4<f32>,
    // Spherical and cylindrical fog distances.
    @location(5) fog: vec2<f32>,
}
@vertex fn vs_weather_streaks(@builtin(vertex_index) index: u32,
    @location(0) top_left: vec3<f32>, @location(1) uv0: vec2<f32>,
    @location(2) rect: vec4<f32>, @location(3) animation: vec4<f32>,
    @location(4) bases: vec4<u32>, @location(5) color: vec4<f32>,
    @location(6) light: vec4<u32>, @location(7) snow: u32,
    @location(8) bottom_right: vec3<f32>, @location(9) uv1: vec2<f32>) -> StreakOut {
    var out: StreakOut;
    let slot = index / 4u;
    let corner = index % 4u;
    let count = weather_cover.info.x;
    let streak = vec4<i32>(weather_cover.rects[slot % count]);
    let copy = slot / count;
    let phase = weather_phase(animation, bases, snow, weather_time.values);
    let a0 = uv0 + phase;
    let a1 = uv1 + phase;
    let size = vec2<f32>(textureDimensions(atlas));
    let extent = max(vec2<i32>(round(rect.zw * size)), vec2(1));
    let repeat = vec2<i32>(floor(a0))
        + vec2<i32>(vec2(copy % weather_cover.info.y, copy / weather_cover.info.y));
    let lo = repeat * extent + streak.xy;
    let hi = repeat * extent + streak.zw;
    // A quarter texel of margin, so rounding can't lose an edge pixel; the
    // fragment's texel bounds keep neighbours from blending a texel twice.
    let a = clamp((vec2<f32>(lo) - 0.25) / vec2<f32>(extent), a0, a1);
    let b = clamp((vec2<f32>(hi) + 0.25) / vec2<f32>(extent), a0, a1);
    if any(b <= a) {
        out.clip = vec4(0.0);
        return out;
    }
    let at = vec2(corner == 1u || corner == 2u, corner >= 2u);
    let uv = select(a, b, at);
    let s = select((uv - a0) / (a1 - a0), vec2(1.0), uv == a1);
    let position = vec3(
        top_left.x * (1.0 - s.x) + bottom_right.x * s.x,
        top_left.y * (1.0 - s.y) + bottom_right.y * s.y,
        top_left.z * (1.0 - s.x) + bottom_right.z * s.x);
    let v = entity_vertex(position, uv, 0u, color, light, vec4(0.0));
    out.clip = v.clip;
    out.uv = uv;
    out.sprite = vec4(extent, vec2<i32>(round(rect.xy * size)) - repeat * extent);
    out.bounds = vec4(lo, hi);
    out.color = v.color;
    out.light = vec4(v.light_fog_y.xyz, v.light_alpha);
    // Fog distances as the whole column's two triangles interpolate them.
    let p0 = top_left - globals.view_origin.xyz;
    let p2 = bottom_right - globals.view_origin.xyz;
    let p1 = vec3(p2.x, p0.y, p2.z);
    let p3 = vec3(p0.x, p2.y, p0.z);
    let f0 = weather_fog_distances(p0);
    let f2 = weather_fog_distances(p2);
    if s.y <= s.x {
        let f1 = weather_fog_distances(p1);
        out.fog = f0 + (f1 - f0) * s.x + (f2 - f1) * s.y;
    } else {
        let f3 = weather_fog_distances(p3);
        out.fog = f0 + (f3 - f0) * s.y + (f2 - f3) * s.x;
    }
    return out;
}
fn weather_fog_distances(eye: vec3<f32>) -> vec2<f32> {
    return vec2(length(eye), max(length(eye.xz), abs(eye.y)));
}
@fragment fn fs_weather_streaks(in: StreakOut) -> @location(0) vec4<f32> {
    let texel = vec2<i32>(floor(in.uv * vec2<f32>(in.sprite.xy)));
    if any(texel < in.bounds.xy) || any(texel >= in.bounds.zw) { discard; }
    var color = textureLoad(atlas, in.sprite.zw + texel, 0) * in.color;
    if color.a < 0.1 { discard; }
    color *= in.light;
    let f = max(linear_fog(in.fog.x, globals.fog.x, globals.fog.y),
                linear_fog(in.fog.y, globals.fog.z, globals.fog.w));
    return frame_stored(vec4(mix(color.rgb, globals.fog_color.rgb, f * globals.fog_color.a), color.a));
}
