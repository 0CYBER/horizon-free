/// The entries around the pack's `material`: vanilla's vertex work without the lightmap
/// product, then the material, the alpha test and fog as `fs_solid` and `fs_translucent` do.
const ENTRIES: &str = "
// The manifest's `[frame] fog`: false when the pack fogs what it draws itself.
override horizon_material_fog: bool = true;
fn horizon_material_fogged(color: vec4<f32>, spherical: f32, cylindrical: f32) -> vec4<f32> {
    if horizon_material_fog {
        // In vanilla's gamma, as vanilla mixes it: on a frame of linear light, encoded for it.
        let gamma = horizon_terrain_frame_gamma(color);
        return horizon_terrain_frame_stored(horizon_terrain_apply_fog(gamma, spherical, cylindrical));
    }
    return color;
}
// The manifest's `[material] coverage`: true for `pack`, where the stage's returned
// alpha cuts the holes; else the texture's own alpha does, as on Horizon's terrain, and the
// returned alpha is only translucent terrain's opacity.
override horizon_material_coverage_pack: bool = false;
override horizon_material_translucent_coverage_pack: bool = false;
fn horizon_material_covers(in: HorizonMaterialOut, color: vec4<f32>, cutoff: f32) -> bool {
    if horizon_material_coverage_pack {
        return color.a >= cutoff;
    }
    return horizon_terrain_sprite(in.uv, in.layer & 0x7fffu).a >= cutoff;
}
struct HorizonMaterialOut {
    // Invariant: the depth pre-pass and the solid entries after it, testing equal, find the
    // same depth (`DepthPipelines`).
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    // rgb the vertex colour (vanilla's product of the tint, the shade and the ambient
    // occlusion), alpha the corner's ambient occlusion (`horizon_look_ao`).
    @location(2) tint: vec4<f32>,
    @location(3) light: vec2<f32>,
    @location(4) lightmap: vec3<f32>,
    @location(5) position: vec3<f32>,
    @location(6) spherical: f32,
    @location(7) cylindrical: f32,
    // From the quad's look: bits 0..2 the face, bit 3 a fluid quad, bits 4..6 the shade's code
    // (0: no look), bits 8..11 the light level the surface gives off; from the vertex, bits 12..14
    // its light-source code (terrain.wgsl's `emission`, `horizon_material_light_tier`).
    @location(8) @interpolate(flat) look: u32,
    // The look's tint, 0xBBGGRR.
    @location(9) @interpolate(flat) look_tint: u32,
    // How far the section's fade-in is from whole, of 65535 (`horizon_material_faded`).
    @location(10) @interpolate(flat) fade: u32,
    // The point on the flat face (`position` without `[displacement]`'s relief), how much of
    // that relief it has (`MaterialInput.displaced`) and the face's normal (0 when the
    // fragment finds it).
    @location(12) base: vec3<f32>,
    @location(13) displaced: f32,
    @location(14) @interpolate(flat) normal: vec3<f32>,@lit_varying@
}@lit_fn@
// `slot`: the look address of the quad (`horizon_look`).
fn horizon_material_vertex(position: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>,
    light: vec2<u32>, origin: vec4<f32>, slot: u32, corner: u32, center: vec3<f32>, owner: vec4<f32>) -> HorizonMaterialOut {
    let look = horizon_look(slot);
    let ao = horizon_look_ao(look, corner);
    let pos = horizon_material_displace(position + origin.xyz, uv, layer, color, light, look, ao, origin.w, center, owner);
    var out = horizon_material_out(pos, uv, layer, color, vec2<f32>(light), look, ao);
    // The section's fade-in (`RenderSection.getVisibility`), as how far it is from whole: 0
    // (whole) where nothing fades. It is the same for the whole section, so the flat varying
    // loses nothing.
    let instance = horizon_terrain_instance_visibility(origin.w);
    out.fade = u32(round((1.0 - instance) * 65535.0));
    return out;
}
// terrain.wgsl's fade-in (terrain.vsh's chunkVisibility): whole within 16 blocks, the section's
// own visibility from 32 out, toward the fog colour, alpha kept. The distance blend runs here on
// the interpolated distance, as vanilla's interpolated `visibility`, not once per triangle. In
// vanilla's gamma, as the fog: on a frame of linear light, encoded for it.
fn horizon_material_faded(in: HorizonMaterialOut, color: vec4<f32>) -> vec4<f32> {
    let instance = 1.0 - f32(in.fade) / 65535.0;
    let visibility = mix(1.0, instance, clamp((in.spherical - 16.0) / 16.0, 0.0, 1.0));
    let gamma = horizon_terrain_frame_gamma(color);
    let faded = mix(horizon_terrain_globals.fog_color.rgb, gamma.rgb, visibility);
    return horizon_terrain_frame_stored(vec4(faded, color.a));
}
// `light`: sky, block, 16 per level. `look` the quad's, `ao` the point's (`horizon_look_ao`).
fn horizon_material_out(pos: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>,
    light: vec2<f32>, look: vec2<u32>, ao: f32) -> HorizonMaterialOut {
    var out: HorizonMaterialOut;
    out.clip = horizon_terrain_globals.view_proj * vec4(pos, 1.0);
    out.uv = uv;
    out.layer = layer;
    out.tint = vec4(color.rgb, ao);
    let block = max(light.y, horizon_terrain_dynamic_block_light(pos));
    let sky = light.x;
    // 16 per level, 15 levels.
    out.light = min(vec2(block, sky) / 240.0, vec2(1.0));
    out.lightmap = horizon_terrain_sample_lightmap(sky / 16.0, block / 16.0).rgb;
    out.position = pos;
    out.spherical = length(pos);
    out.cylindrical = max(length(pos.xz), abs(pos.y));
    // The colour's alpha byte (mesher.rs's `emitting`): bit 3 clear on a fluid quad, the high
    // nibble 15 minus the light level. Every corner of a quad carries the same byte, so the
    // interpolated value rounds back exactly.
    let flags = u32(round(color.a * 255.0));
    let fluid = (flags & 8u) == 0u;
    let code = (look.x >> 24u) & 7u;
    let level = 15u - (flags >> 4u);
    let tier = 7u - (flags & 7u);
    out.look = ((look.x >> 27u) & 7u) | u32(fluid) << 3u | code << 4u | level << 8u | tier << 12u;
    out.look_tint = look.x & 0xffffffu;
    out.base = pos;
    out.displaced = 0.0;
    out.normal = vec3(0.0);@lit_out@
    return out;
}
// A vertex's index is its slot in the arena page, and a quad's four come in order.
@vertex fn horizon_material_vs(@builtin(vertex_index) vertex: u32,
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>,
    @location(5) origin: vec4<f32>) -> HorizonMaterialOut {
    return horizon_material_vertex(position, horizon_terrain_terrain_uv(uv, origin.w), layer,
        color, light, origin, vertex, vertex & 3u, vec3<f32>(0.0), vec4<f32>(0.0));
}
@vertex fn horizon_material_vs_flat(
    @builtin(vertex_index) vertex: u32,
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>
) -> HorizonMaterialOut {
    let origin = horizon_terrain_slot_origins[horizon_terrain_block_slots[vertex >> 6u]];
    return horizon_material_vertex(position, horizon_terrain_terrain_uv(uv, origin.w), layer,
        color, light, origin, vertex, vertex & 3u, vec3<f32>(0.0), vec4<f32>(0.0));
}
// Solid draws reading the arena page (`SECTION_CORNER`), in either layout of the solid quads.
fn horizon_material_corner(s: horizon_terrain_SectionCorner, vertex: u32, origin: vec4<f32>)
    -> HorizonMaterialOut {
    let c = horizon_terrain_corner_inputs(s.c);
    return horizon_material_vertex(c.position, horizon_terrain_terrain_uv(c.uv, origin.w), c.layer,
        c.color, c.light, origin, horizon_look_address(s, vertex), vertex & 3u,
        horizon_quad_center(vertex, origin.w, c.uv),
        horizon_cell_center(vertex, c.position, horizon_look_address(s, vertex)));
}
@vertex fn horizon_material_vs_section(@builtin(vertex_index) vertex: u32,
    @location(5) origin: vec4<f32>) -> HorizonMaterialOut {
    return horizon_material_corner(horizon_terrain_section_corner(vertex), vertex, origin);
}
@vertex fn horizon_material_vs_section_flat(@builtin(vertex_index) vertex: u32)
    -> HorizonMaterialOut {
    let s = horizon_terrain_section_corner(vertex);
    return horizon_material_corner(s, vertex, horizon_corner_origin(s));
}
// The prelude's `block_texture`: a sprite of the terrain's arrays at a mip level.
fn horizon_block_size() -> vec2<f32> {
    return vec2<f32>(textureDimensions(horizon_terrain_sprites).xy);
}
fn horizon_block_sample(uv: vec2<f32>, layer: u32, lod: f32) -> vec4<f32> {
    let s = horizon_terrain_sprite_sampler;
    let l = i32(layer % horizon_terrain_SPRITE_SPLIT);
    switch layer / horizon_terrain_SPRITE_SPLIT {
        case 0u: { return textureSampleLevel(horizon_terrain_sprites, s, uv, l, lod); }
        case 1u: { return textureSampleLevel(horizon_terrain_sprites_1, s, uv, l, lod); }
        case 2u: { return textureSampleLevel(horizon_terrain_sprites_2, s, uv, l, lod); }
        case 3u: { return textureSampleLevel(horizon_terrain_sprites_3, s, uv, l, lod); }
        case 4u: { return textureSampleLevel(horizon_terrain_sprites_4, s, uv, l, lod); }
        case 5u: { return textureSampleLevel(horizon_terrain_sprites_5, s, uv, l, lod); }
        case 6u: { return textureSampleLevel(horizon_terrain_sprites_6, s, uv, l, lod); }
        default: { return textureSampleLevel(horizon_terrain_sprites_7, s, uv, l, lod); }
    }
}
fn horizon_material_color(in: HorizonMaterialOut, translucent: bool) -> vec4<f32> {
    let albedo = horizon_terrain_sprite(in.uv, in.layer & 0x7fffu);
    horizon_block_layer = in.layer & 0x7fffu;
    // The mip level of this point in the texture: its texels, as the sampler would pick.
    let texels = in.uv * horizon_block_size();
    let footprint = max(dot(dpdx(texels), dpdx(texels)), dot(dpdy(texels), dpdy(texels)));
    horizon_block_lod = max(0.5 * log2(max(footprint, 1e-8)), 0.0);
    // Water draws translucent and lava solid, so the pass resolves the fluid kind.
    let fluid = select(0u, select(2u, 1u, translucent), (in.look & 8u) != 0u);
    // Without a look the vertex colour is the tint, with its shade and ambient occlusion in it.
    let code = (in.look >> 4u) & 7u;
    let tint = select(in.tint.rgb, unpack4x8unorm(in.look_tint).rgb, code != 0u);
    let horizon_shaded = vec4(horizon_line_in(in.tint.rgb), 1.0);
    // `[displacement]`'s grid hands down its face's normal: its relief is the pack's to shade.
    let normal = select(horizon_material_normal(in.position), in.normal,
        dot(in.normal, in.normal) > 0.5);
    horizon_material_face_normal = normal;
@surface_reset@
    let tangent = horizon_material_tangent(in.base, in.uv, normal);
    let out = material(MaterialInput(vec4(horizon_line_in(albedo.rgb), albedo.a),
        vec4(horizon_line_in(tint), 1.0), horizon_line_in(vec3(horizon_look_shade(code))).x,
        horizon_line_in(vec3(in.tint.a)).x, in.light, horizon_line_in(in.lightmap),
        in.position, in.uv, translucent, horizon_sprite_tags(in.layer & 0x7fffu),
        horizon_sprite_material(in.layer & 0x7fffu), in.clip.xy / frame.resolution,
        in.look & 7u, fluid, f32((in.look >> 8u) & 15u) / 15.0, normal, tangent,
        horizon_line_in(horizon_terrain_native_colored_light(in.position)),
        in.displaced@light_source@@lit_tint@@shaded_tint@)).color;
    return vec4(horizon_line_out(out.rgb), out.a);
}
// `MaterialInput.light_source_tier` and `light_source_whole` from the vertex's light-source code
// (`look` bits 12..14), as terrain.wgsl's `solid_finish_at` reads its `emission`: 1..4 a tier,
// 5..7 tiers 1..3 shining whole.
fn horizon_material_light_tier(look: u32) -> u32 {
    let code = (look >> 12u) & 7u;
    return select(code, code - 4u, code > 4u);
}
fn horizon_material_light_whole(look: u32) -> bool {
    return ((look >> 12u) & 7u) > 4u;
}
// `MaterialInput.light_source_threshold`: the sprite's, as `solid_finish_at` reads it.
fn horizon_material_light_threshold(layer: u32) -> f32 {
    let l = layer & 0x7fffu;
    let at = vec2(i32(l % horizon_terrain_SPRITE_SPLIT), i32(l / horizon_terrain_SPRITE_SPLIT));
    return textureLoad(horizon_terrain_emission_thresholds, at, 0).r;
}
var<private> horizon_material_face_normal: vec3<f32>;
struct HorizonMaterialSolid {
    @location(0) color: vec4<f32>,
    // The surface target's data: `set_surface`'s, then the fragment's depth, which the post
    // stage's `surface_at` compares with the final depth.
    // Its four floats' bits (`SURFACE_FORMAT` is an integer format).
    @location(1) surface: vec4<u32>,@albedo_out@
}
struct HorizonMaterialMsaa {
    @location(0) color: vec4<f32>,
    @location(1) surface: vec4<u32>,
    @builtin(sample_mask) coverage: u32,@albedo_out@
}
var<private> horizon_material_coverage: u32;
@fragment fn horizon_material_fs_msaa(in: HorizonMaterialOut) -> HorizonMaterialMsaa {
    let solid = horizon_material_solid_sampled(in, true);
    return HorizonMaterialMsaa(solid.color, solid.surface, horizon_material_coverage@msaa_return@);
}
@fragment fn horizon_material_fs_solid(in: HorizonMaterialOut) -> HorizonMaterialSolid {
    // `[displacement]`'s grid draws these pixels.
    if length(in.base) < horizon_displace_distance - 0.05 && horizon_displaced_layer(in.layer) {
        discard;
    }
    return horizon_material_solid(in);
}
fn horizon_material_solid(in: HorizonMaterialOut) -> HorizonMaterialSolid {
    return horizon_material_solid_sampled(in, false);
}
// Multisampled, the cutout leaves the samples it covers (`horizon_material_coverage`) instead
// of discarding.
fn horizon_material_solid_sampled(in: HorizonMaterialOut, multisampled: bool) -> HorizonMaterialSolid {
    let color = horizon_material_faded(in, horizon_material_color(in, false));
    // Bit 15 of the layer marks opaque leaves (forceOpaque): no alpha cutout.
    if multisampled {
        // The alpha `horizon_material_covers` cuts on, as the samples it covers.
        let alpha = select(horizon_terrain_sprite(in.uv, in.layer & 0x7fffu).a, color.a,
            horizon_material_coverage_pack);
        horizon_material_coverage = horizon_terrain_cutout_coverage(alpha, (in.layer & 0x8000u) != 0u);
    } else if !horizon_material_covers(in, color, 0.5) && (in.layer & 0x8000u) == 0u { discard; }
@surface_unset@
    var out: HorizonMaterialSolid;
    out.color = horizon_material_fogged(vec4(color.rgb, 1.0), in.spherical, in.cylindrical);
@surface_write@
    return out;
}
// The solid terrain's depth pre-pass (`DepthPipelines`): the solid entries' own cuts without
// the material, which then shades only the nearest point of each pixel. Under
// `[material] coverage = engine` alone, where the texture's alpha cuts the holes.
@fragment fn horizon_material_fs_depth(in: HorizonMaterialOut) -> HorizonMaterialSolid {
    if length(in.base) < horizon_displace_distance - 0.05 && horizon_displaced_layer(in.layer) {
        discard;
    }
    if horizon_terrain_sprite(in.uv, in.layer & 0x7fffu).a < 0.5 && (in.layer & 0x8000u) == 0u {
        discard;
    }
    return HorizonMaterialSolid(vec4(0.0), vec4(0u)@depth_solid@);
}
@fragment fn horizon_material_fs_depth_msaa(in: HorizonMaterialOut) -> HorizonMaterialMsaa {
    let alpha = horizon_terrain_sprite(in.uv, in.layer & 0x7fffu).a;
    let coverage = horizon_terrain_cutout_coverage(alpha, (in.layer & 0x8000u) != 0u);
    return HorizonMaterialMsaa(vec4(0.0), vec4(0u), coverage@depth_msaa@);
}
@translucent_struct@@fragment fn horizon_material_fs_translucent(in: HorizonMaterialOut) -> @translucent_out@ {
    // Under `translucent_coverage = engine` (or `coverage = engine` when unset) the texture's
    // alpha cuts: before the material, which would shade the texel for nothing.
    if !horizon_material_translucent_coverage_pack && horizon_terrain_sprite(in.uv, in.layer & 0x7fffu).a < 0.01 {
        discard;
    }
    let color = horizon_material_faded(in, horizon_material_color(in, true));
    if horizon_material_translucent_coverage_pack && color.a < 0.01 { discard; }
@translucent_return@
}
";

/// A solid draw's corner read from the arena page, a vertex's words or its quad's compact record
/// (terrain.wgsl's `section_corner`), decoded by the engine's own `corner_inputs`: the material's
/// and the shadow pass's solid entries take the engine's inputs from either layout. And what
/// they take from a quad's look (`horizon_look`, `mesher::QuadLook`), whose shade code is 0
/// where the quad has none: its shade as a ray hit's (`stages::look_shade`).
pub(super) fn section_corner() -> String {
    let shade = horizon_shader_api::stages::look_shade("horizon_look_shade");
    format!("\n// `mesher::SHADES` by code; 1 for none.\n{shade}{SECTION_CORNER}")
}

/// `section_corner` after the shade.
const SECTION_CORNER: &str = "\
// Corner `corner`'s ambient occlusion, 0..1 as vanilla's vertex colour holds it; 1 without a look.
fn horizon_look_ao(look: vec2<u32>, corner: u32) -> f32 {
    if ((look.x >> 24u) & 7u) == 0u {
        return 1.0;
    }
    return f32((look.y >> (8u * corner)) & 255u) / 255.0;
}
// `horizon_terrain_corner_inputs` gives a corner's colour as the engine's own terrain converts
// it (`unorm8x4`), which on some devices (NVIDIA) differs from the vertex fetch by one 1/255
// step for some bytes: a pack's material and shadow see the engine's colours.
alias HorizonCorner = horizon_terrain_CornerInputs;
// Two narrow records share a slot. Keep the vertex index to tell them apart, even
// when the corner came from a 24-byte record elsewhere in the page.
fn horizon_look_address(s: horizon_terrain_SectionCorner, vertex: u32) -> u32 {
    return select(s.slot, vertex,
        vertex >= horizon_terrain_NARROW_BASE && vertex < horizon_terrain_RECORD_BASE);
}
// A flat draw's origin of the corner: its block's slot's.
fn horizon_corner_origin(s: horizon_terrain_SectionCorner) -> vec4<f32> {
    return horizon_terrain_slot_origins[horizon_terrain_block_slots[s.slot >> 6u]];
}
";

/// `[displacement]`'s grid (gfx/displace.rs): one instance a quad the pick chose, its corners
/// read from the copy of the arena, each of its cells two triangles moved along the face's
/// normal by the pack's `displacement`, measured from the texture's mean height so that the
/// face's edges, pinned there, meet their neighbours whatever their relief.
const DISPLACED_ENTRIES: &str = "
@vertex fn horizon_material_vs_displaced(@builtin(vertex_index) v: u32,
    @builtin(instance_index) instance: u32) -> HorizonMaterialOut {
    let p = horizon_displace_point(v, instance);
    var out = horizon_material_out(p.position, p.uv, p.layer, p.color, p.light, p.look, p.ao);
    out.base = p.base;
    out.displaced = p.near;
    out.normal = p.normal;@lit_displaced@
    return out;
}
@fragment fn horizon_material_fs_displaced(in: HorizonMaterialOut) -> HorizonMaterialSolid {
    if length(in.base) >= horizon_displace_distance + 0.05 {
        discard;
    }
    return horizon_material_solid(in);
}
";

/// Renderer-owned direct `@mesh` entry point appended ONLY to the separate mesh-variant shader
/// module of a v0.2 `[material]` stage (leaving the legacy vertex/fragment module byte-identical).
///
/// Uses 1 lane per vertex (`@workgroup_size($MESH_WG_SIZE)` where `$MESH_WG_SIZE = slice_quads * 4`)
/// and calls the exact same `horizon_terrain_section_corner` -> `horizon_material_corner` path as
/// `horizon_material_vs_section_flat` for bit-exact parity across packed, wide, and spill quads.
const MESH_ENTRIES: &str = "
@group(2) @binding(0) var<storage, read> horizon_mesh_active_slices: array<vec4<u32>>;
@group(2) @binding(1) var<uniform> horizon_mesh_draw: vec4<u32>;
@group(2) @binding(2) var<storage, read> horizon_mesh_draw_meta: array<u32>;

struct horizon_MaterialMeshPrimitive {
    @builtin(triangle_indices) indices: vec3<u32>,
}

struct horizon_MaterialMeshOutput {
    @builtin(vertex_count) vertex_count: u32,
    @builtin(primitive_count) primitive_count: u32,
    @builtin(vertices) vertices: array<HorizonMaterialOut, $MAX_VERTICES>,
    @builtin(primitives) primitives: array<horizon_MaterialMeshPrimitive, $MAX_PRIMITIVES>,
}
var<workgroup> horizon_mesh_out: horizon_MaterialMeshOutput;

fn horizon_mesh_slice_meta(wg: vec3<u32>) -> vec3<u32> {
    let is_cutout = horizon_mesh_draw.x == 2u;
    let total_slices = select(horizon_mesh_draw_meta[3], horizon_mesh_draw_meta[7], is_cutout);
    let wg_stride = select(horizon_mesh_draw_meta[8], horizon_mesh_draw_meta[9], is_cutout);
    let slice_base = select(0u, horizon_mesh_draw_meta[10], is_cutout);
    let local_slice = wg.y * wg_stride + wg.x;
    return vec3<u32>(local_slice, total_slices, slice_base);
}

@mesh(horizon_mesh_out) @workgroup_size($MESH_WG_SIZE)
fn horizon_material_ms(
    @builtin(local_invocation_index) lane: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
) {
    let sm = horizon_mesh_slice_meta(wg);
    if sm.x >= sm.y {
        if lane == 0u {
            horizon_mesh_out.vertex_count = 0u;
            horizon_mesh_out.primitive_count = 0u;
        }
        return;
    }

    let slice = horizon_mesh_active_slices[sm.z + sm.x];
    let base_vertex = slice.x;
    let quad_count = slice.y;
    let vertex_count = quad_count * 4u;
    if lane == 0u {
        horizon_mesh_out.vertex_count = vertex_count;
        horizon_mesh_out.primitive_count = quad_count * 2u;
    }

    if lane < vertex_count {
        let v = base_vertex + lane;
        let s = horizon_terrain_section_corner(v);
        horizon_mesh_out.vertices[lane] = horizon_material_corner(s, v, horizon_corner_origin(s));
    }

    if lane < quad_count {
        let v_out = lane * 4u;
        let p_out = lane * 2u;
        horizon_mesh_out.primitives[p_out].indices = vec3<u32>(v_out, v_out + 1u, v_out + 2u);
        horizon_mesh_out.primitives[p_out + 1u].indices = vec3<u32>(v_out, v_out + 2u, v_out + 3u);
    }
}
";

fn mesh_entries(config: mesh_shader::MeshShaderConfig) -> String {
    let max_vertices = config.max_vertices();
    let max_primitives = config.max_primitives();
    MESH_ENTRIES
        .replace("$MAX_VERTICES", &max_vertices.to_string())
        .replace("$MAX_PRIMITIVES", &max_primitives.to_string())
        .replace("$MESH_WG_SIZE", &max_vertices.to_string())
}

/// terrain.wgsl's group 0 (`TerrainShape::globals`): its globals, the sprite arrays and their
/// sampler, the lightmap and its sampler, the emission thresholds.
pub(super) fn terrain_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty,
        count: None,
    };
    let texture = |view_dimension| wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: true },
        view_dimension,
        multisampled: false,
    };
    let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
    let sprite_array = texture(wgpu::TextureViewDimension::D2Array);
    let globals = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let mut entries = vec![
        entry(0, globals),
        entry(1, sprite_array),
        entry(2, sampler),
        entry(3, texture(wgpu::TextureViewDimension::D2)),
        entry(4, sampler),
    ];
    entries.extend((5..=11).map(|binding| entry(binding, sprite_array)));
    entries.push(entry(12, texture(wgpu::TextureViewDimension::D2)));
    // The arrays past the first eight, where a pack needs them (gfx.rs `MORE_SPRITE_ARRAYS`).
    let more = super::bound_sprite_arrays().saturating_sub(super::SPRITE_ARRAYS);
    entries.extend((0..more).map(|i| entry(super::MORE_ARRAYS_BINDING + i, sprite_array)));
    entries
}

/// terrain.wgsl's terrain section (its globals, bindings, sampling, lighting and fog), with
/// every name it declares prefixed, and the world warp's functions it calls.
fn vanilla_terrain() -> String {
    super::world_warp::with_warp(&prefixed(
        &(super::wgsl_prefix::HDR_LIGHT.to_owned()
            + section(TERRAIN, "struct Globals {", "// Sky (SkyRenderer)")),
        PREFIX,
    ))
}

/// The function `name(layer)`, the value of each sprite layer in `table` and 0 for the rest:
/// `horizon_sprite_tags` (`MaterialInput.tags`) and `horizon_sprite_material`
/// (`MaterialInput.material`).
pub(super) fn layer_table(name: &str, table: &[(u32, u32)]) -> String {
    let mut out = format!("fn {name}(layer: u32) -> u32 {{\n    switch layer {{\n");
    let mut table = table.to_vec();
    table.sort_unstable_by_key(|&(layer, value)| (value, layer));
    for group in table.chunk_by(|a, b| a.1 == b.1) {
        let layers: Vec<String> = group.iter().map(|(layer, _)| format!("{layer}u")).collect();
        out += &format!(
            "        case {}: {{ return {}u; }}\n",
            layers.join(", "),
            group[0].1
        );
    }
    out + "        default: { return 0u; }\n    }\n}\n"
}

/// Use the page's own decoder for all layouts. Only a pack that reads the field
/// gets the three extra corner reads. Vertex-buffer draws have no page binding.
pub(super) fn quad_uv_entries(source: &str, call: &str) -> String {
    let known = call.contains("@quad_uv@") && horizon_shader_api::stages::has_quad_uv_input(source);
    let body = if known {
        "var sum = horizon_terrain_terrain_uv(current, w);
    for (var i = 1u; i < 4u; i++) {
        let c = horizon_terrain_corner_inputs(horizon_terrain_section_corner(v ^ i).c);
        sum += horizon_terrain_terrain_uv(c.uv, w);
    }
    return vec3<f32>(sum * 0.25, 1.0);"
    } else {
        "return vec3<f32>(0.0);"
    };
    let call = call.replace("@quad_uv@", if known { ", center" } else { "" });
    format!(
        "{call}\nfn horizon_quad_center(v: u32, w: f32, current: vec2<u32>) -> vec3<f32> {{\n    {body}\n}}\n"
    )
}

pub(super) fn owner_entries(source: &str, call: &str) -> String {
    let known = call.contains("@owner@") && horizon_shader_api::stages::has_owner_input(source);
    let body = if known {
        "var sum = current;
    for (var i = 1u; i < 4u; i++) {
        let c = horizon_terrain_corner_inputs(horizon_terrain_section_corner(v ^ i).c);
        sum += c.position;
    }
    return horizon_owner_at(sum, current, horizon_look(slot));"
    } else {
        "return vec4<f32>(0.0);"
    };
    let call = call.replace("@owner@", if known { ", owner" } else { "" });
    format!(
        "{call}
fn horizon_owner_at(sum: vec3f, current: vec3f, look: vec2u) -> vec4f {{
    let tag = look.x >> 30u;
    if tag == 0u {{ return vec4f(0.0); }}
    let bias = select(0.03125, -0.03125, tag == 2u);
    let cell = floor(sum * 0.25 + vec3f(bias));
    return vec4f(cell + vec3f(0.5) - current, 1.0);
}}
fn horizon_cell_center(v: u32, current: vec3f, slot: u32) -> vec4f {{
    {body}
}}\n"
    )
}

/// Where a corner of terrain is drawn without a vertex stage.
pub(super) const DISPLACE_VANILLA: &str = "
fn horizon_material_displace(pos: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>,
    light: vec2<u32>, look: vec2<u32>, ao: f32, section_w: f32, center: vec3<f32>, owner: vec4<f32>) -> vec3<f32> {
    return pos;
}
";

/// The vertex stage's call, with its inputs from terrain's vertex and its quad's `look` (`ao`
/// the corner's, `horizon_look_ao`). `horizon_material_translucent`: the pipeline draws the
/// translucent pass, where a fluid is water (lava is solid). `stages::shaded_entries` fills in
/// `shaded_tint`.
pub(super) const DISPLACE_PACK: &str = "
override horizon_material_translucent: bool = false;
fn horizon_material_displace(pos: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>,
    light: vec2<u32>, look: vec2<u32>, ao: f32, section_w: f32, center: vec3<f32>, owner: vec4<f32>) -> vec3<f32> {
    let fluid = (u32(round(color.a * 255.0)) & 8u) == 0u;
    let lit = min(vec2(f32(light.y), f32(light.x)) / 240.0, vec2(1.0));
    let code = (look.x >> 24u) & 7u;
    let tint = select(color.rgb, unpack4x8unorm(look.x).rgb, code != 0u);
    let face = (look.x >> 27u) & 7u;
    let kind = select(0u, select(2u, 1u, horizon_material_translucent), fluid);
    let horizon_shaded = vec4(horizon_line_in(color.rgb), 1.0);
    return vertex(VertexInput(pos, uv, horizon_sprite_material(layer & 0x7fffu), lit,
        vec4(horizon_line_in(tint), 1.0), horizon_line_in(vec3(horizon_look_shade(code))).x,
        horizon_line_in(vec3(ao)).x, face, kind@shaded_tint@, horizon_material_translucent,
        horizon_terrain_instance_visibility(section_w)@quad_uv@@block_emission@@owner@));
}
";

/// The high nibble stores 15 minus the emitted level (mesher::giving_off).
/// Decode the unmodified alpha byte, independent of the block and sky light samples.
pub(super) fn vertex_emission(wrapper: &str, source: &str) -> String {
    let arg = if horizon_shader_api::stages::has_block_emission_input(source) {
        ", f32(15u - (u32(round(color.a * 255.0)) >> 4u)) / 15.0"
    } else {
        ""
    };
    wrapper.replace("@block_emission@", arg)
}

pub(super) fn surface_marks(text: &str, targets: SurfaceTargets) -> String {
    let packed = targets.material;
    let albedo = targets.albedo;
    let field = if albedo {
        "\n    @location(2) albedo: vec2<u32>,"
    } else {
        ""
    };
    let reset = format!(
        "    horizon_surface = {};{}",
        if packed {
            "vec4<u32>(0u)"
        } else {
            "vec4<f32>(0.0)"
        },
        if albedo {
            "\n    horizon_albedo = vec2<u32>(\n        pack4x8unorm(vec4<f32>(\n            horizon_line_in(albedo.rgb) * horizon_line_in(tint.rgb),\n            horizon_line_in(vec3<f32>(in.tint.a)).x\n        )),\n        pack4x8unorm(vec4<f32>(in.light, 0.0, 1.0)));"
        } else {
            ""
        }
    );
    let unset = if packed {
        "    if horizon_surface.w == 0u {\n        set_surface(horizon_material_face_normal, 0.0, 0.0);\n    }"
    } else {
        "    if horizon_surface.w == 0.0 {\n        set_surface(horizon_material_face_normal, 0.0, 0.0);\n    }"
    };
    let surface = format!(
        "    out.surface = {};",
        if packed {
            "vec4<u32>(horizon_surface.xyz, bitcast<u32>(in.clip.z))"
        } else {
            "bitcast<vec4<u32>>(vec4(horizon_surface.xyz, in.clip.z))"
        }
    );
    let write = format!(
        "{surface}{}",
        if albedo {
            "\n    out.albedo = horizon_albedo;"
        } else {
            ""
        }
    );
    // The translucent entry: the colour alone, or with the surface target (never the albedo).
    let (translucent_struct, translucent_out, translucent_return) = if targets.translucent {
        (
            "struct HorizonMaterialTranslucent {\n    @location(0) color: vec4<f32>,\n    \
             // The solid entries' surface target layout.\n    @location(1) surface: vec4<u32>,\n}\n",
            "HorizonMaterialTranslucent",
            format!(
                "{unset}\n    var out: HorizonMaterialTranslucent;\n    out.color = horizon_material_fogged(color, in.spherical, in.cylindrical);\n{surface}\n    return out;"
            ),
        )
    } else {
        (
            "",
            "@location(0) vec4<f32>",
            "    return horizon_material_fogged(color, in.spherical, in.cylindrical);".to_owned(),
        )
    };
    let depth = if albedo { ", vec2<u32>(0u)" } else { "" };
    let msaa = if albedo { ", solid.albedo" } else { "" };
    text.replace("@translucent_struct@", translucent_struct)
        .replace("@translucent_out@", translucent_out)
        .replace("@translucent_return@", &translucent_return)
        .replace("@albedo_out@", field)
        .replace("@surface_reset@", &reset)
        .replace("@surface_unset@", unset)
        .replace("@surface_write@", &write)
        .replace("@depth_solid@", depth)
        .replace("@depth_msaa@", depth)
        .replace("@msaa_return@", msaa)
}

/// What a pack whose files name `lit_tint` (`CheckedStage::lit_tint`) has at each mark of the
/// terrain's shader (`ENTRIES`, `DISPLACED_ENTRIES`, `displace::GRID`), and one that doesn't
/// lacks, so that its shader is the text it was before the field: the varying, in the location
/// the others leave free (the terrain's 15th, the last the weakest GPUs have), set at each
/// corner as terrain.wgsl's `terrain_vertex` lights its colour, and on `[displacement]`'s grid
/// between the face's corners' as the grid's colour is.
const LIT_MARKS: [(&str, &str); 8] = [
    (
        "@lit_varying@",
        "
    // `MaterialInput.lit_tint`: the vertex colour lit at each corner (`horizon_material_lit`).
    @location(11) lit_tint: vec3<f32>,",
    ),
    (
        "@lit_fn@",
        "
// The vertex colour `color` lit at a corner as terrain.wgsl's `terrain_vertex` lights it, in
// vanilla's gamma: by the lightmap at its `light` (sky, block, 16 per level) and Horizon's
// dynamic block light, and by the coloured lights at `pos` under it.
fn horizon_material_lit(pos: vec3<f32>, color: vec3<f32>, light: vec2<f32>) -> vec3<f32> {
    let block = max(light.y, horizon_terrain_dynamic_block_light(pos));
    var lit = color * horizon_terrain_sample_lightmap(light.x / 16.0, block / 16.0).rgb;
    if horizon_terrain_globals.colored_count.x > 0u {
        lit = min(lit + color * horizon_terrain_native_colored_light(pos), vec3(1.0));
    }
    return lit;
}",
    ),
    (
        "@lit_out@",
        "
    out.lit_tint = horizon_material_lit(pos, color.rgb, light);",
    ),
    ("@lit_displaced@", "\n    out.lit_tint = p.lit;"),
    (
        "@lit_point@",
        "
    // The lit vertex colour (`horizon_material_lit`), between the corners'.
    lit: vec3<f32>,",
    ),
    (
        "@lit_corners@",
        "
// The lit vertex colour at (`s`, `t`) of a quad, between its corners' as the colour is.
fn horizon_displace_lit(c0: HorizonDisplaceCorner, c1: HorizonDisplaceCorner,
    c2: HorizonDisplaceCorner, c3: HorizonDisplaceCorner, origin: vec3<f32>, s: f32, t: f32)
    -> vec3<f32> {
    let l0 = horizon_material_lit(c0.position + origin, c0.color.rgb, c0.light);
    let l1 = horizon_material_lit(c1.position + origin, c1.color.rgb, c1.light);
    let l2 = horizon_material_lit(c2.position + origin, c2.color.rgb, c2.light);
    let l3 = horizon_material_lit(c3.position + origin, c3.color.rgb, c3.light);
    return mix(mix(l0, l1, s), mix(l3, l2, s), t);
}",
    ),
    (
        "@lit_grid@",
        "\n    p.lit = horizon_displace_lit(c0, c1, c2, c3, section.origin.xyz, s, t);",
    ),
    (
        "@lit_step@",
        "\n    p.lit = horizon_displace_lit(q.c0, q.c1, q.c2, q.c3, q.origin, s, t);",
    ),
];

/// `text` with the marks of `lit_tint` (`LIT_MARKS`) filled in where `lit`, removed where not.
/// Only Horizon's own text: a pack's source is left as written.
pub(super) fn lit_marks(text: &str, lit: bool) -> String {
    let mut out = text.to_owned();
    for (mark, wgsl) in LIT_MARKS {
        out = out.replace(mark, if lit { wgsl } else { "" });
    }
    out
}

/// What `MaterialInput.lit_tint` takes in a pack that names it (`CheckedStage::lit_tint`).
const LIT_TINT: &str = ", horizon_line_in(in.lit_tint)";

/// What `MaterialInput`'s light-source fields take in a pack that names them
/// (`CheckedStage::light_source`).
const LIGHT_SOURCE: &str = ", horizon_material_light_tier(in.look), \
    horizon_material_light_whole(in.look), horizon_material_light_threshold(in.layer)";

/// The terrain shader for the pack's material stage `source`, with its sprite `tags` and
/// `materials`, the vertex stage in its module when `vertex`, its inputs' `shaded_tint` where
/// `shaded` (`CheckedStage::shaded_tint`), their light-source fields where `light`
/// (`CheckedStage::light_source`) and `lit_tint` with its varying where `lit`
/// (`CheckedStage::lit_tint`).
#[cfg(test)]
fn shader_source(
    source: &str,
    tags: &[(u32, u32)],
    materials: &[(u32, u32)],
    (vertex, displaced, shaded, light, lit): Inputs,
    linear: bool,
) -> String {
    shader_source_with(
        source,
        tags,
        materials,
        (vertex, displaced, shaded, light, lit),
        linear,
        SurfaceTargets::default(),
    )
}

/// `shader_source` with the surface target's layout `targets` (`[material] surface_material`
/// and `surface_albedo`).
fn shader_source_with(
    source: &str,
    tags: &[(u32, u32)],
    materials: &[(u32, u32)],
    (vertex, displaced, shaded, light, lit): Inputs,
    linear: bool,
    targets: SurfaceTargets,
) -> String {
    let shaded = |text: &str| {
        let text = horizon_shader_api::stages::shaded_entries(text, shaded);
        let text = horizon_shader_api::stages::lit_entries(&text, lit.then_some(LIT_TINT));
        let text =
            horizon_shader_api::stages::light_source_entries(&text, light.then_some(LIGHT_SOURCE));
        lit_marks(&text, lit)
    };
    // The LabPBR maps in the frame's group, read by the prelude's `block_normal_map` and its
    // kin, and by a tracing stage's `hit_normal_map`.
    let pbr = horizon_shader_api::stages::PBR_MAPS_TERRAIN;
    format!(
        "{source}\n// Horizon's terrain (terrain.wgsl)\n{}{}{}{}{}{}{}{pbr}{}{}",
        vanilla_terrain(),
        super::native_post::line_helpers(linear),
        owner_entries(
            source,
            &quad_uv_entries(
                source,
                &shaded(&vertex_emission(
                    if vertex {
                        DISPLACE_PACK
                    } else {
                        DISPLACE_VANILLA
                    },
                    source
                ))
            )
        ),
        layer_table("horizon_sprite_tags", tags),
        layer_table("horizon_sprite_material", materials),
        section_corner(),
        surface_marks(&shaded(ENTRIES), targets),
        super::displace::RELIEF,
        if displaced {
            lit_marks(&(super::displace::GRID.to_owned() + DISPLACED_ENTRIES), lit)
        } else {
            String::new()
        }
    )
}

/// What a material's terrain shader is built with (`shader_source`): the vertex stage in its
/// module, `[displacement]`'s grid, and its inputs' `shaded_tint`, light-source fields and
/// `lit_tint`.
type Inputs = (bool, bool, bool, bool, bool);

/// The separate direct mesh-shader variant of a material stage's WGSL source: prefixes
/// `enable wgpu_mesh_shader;` and appends `MESH_ENTRIES` while leaving `shader_source`
/// byte-identical for the legacy vertex/fragment module.
#[cfg(test)]
fn mesh_shader_source(
    source: &str,
    tags: &[(u32, u32)],
    materials: &[(u32, u32)],
    inputs: Inputs,
    linear: bool,
    config: mesh_shader::MeshShaderConfig,
    invariant: bool,
) -> String {
    mesh_shader_source_with(
        source,
        tags,
        materials,
        inputs,
        linear,
        config,
        invariant,
        SurfaceTargets::default(),
    )
}

/// The mesh shader source with the material's surface target layout.
fn mesh_shader_source_with(
    source: &str,
    tags: &[(u32, u32)],
    materials: &[(u32, u32)],
    inputs: Inputs,
    linear: bool,
    config: mesh_shader::MeshShaderConfig,
    invariant: bool,
    targets: SurfaceTargets,
) -> String {
    let mut base = shader_source_with(source, tags, materials, inputs, linear, targets);
    if !invariant {
        base = base.replacen(
            "@builtin(position) @invariant clip: vec4<f32>,",
            "@builtin(position) clip: vec4<f32>,",
            1,
        );
    }
    format!("enable wgpu_mesh_shader;\n{base}{}", mesh_entries(config))
}

/// The material's naga module from the stage's `source` (`CheckedStage::source` or
/// `scene_source`), its errors in the stage's `file`.
#[cfg(test)]
fn module(
    (source, file): (&str, &str),
    tags: &[(u32, u32)],
    materials: &[(u32, u32)],
    inputs: Inputs,
    linear: bool,
) -> Result<naga::Module, String> {
    module_with(
        (source, file),
        tags,
        materials,
        inputs,
        linear,
        SurfaceTargets::default(),
    )
}

/// The material's naga module with the surface target layout `targets`.
fn module_with(
    (source, file): (&str, &str),
    tags: &[(u32, u32)],
    materials: &[(u32, u32)],
    inputs: Inputs,
    linear: bool,
    targets: SurfaceTargets,
) -> Result<naga::Module, String> {
    let text = shader_source_with(source, tags, materials, inputs, linear, targets);
    naga::front::wgsl::parse_str(&text).map_err(|e| format!("{file}: {}", e.emit_to_string(&text)))
}
