//! `[displacement]` of Horizon's own shader packs (docs/api/shaders.md): near the camera the
//! solid faces whose textures have LabPBR heights are drawn again as a grid of cells, each
//! corner moved along the face's normal by the pack's `displacement`, while the flat quads
//! leave those pixels to them (`native_material.rs`'s `horizon_displaced_layer`).
//!
//! Each frame the solid quads of the sections around the camera are written out of the arena
//! into one buffer as vertices (copied, or from the compact layout's records by ray tracing's
//! unpacking, `rt::scene::unpack_page`), a compute pass picks the ones the grid draws (opaque, with relief, within
//! the distance, facing the eye and in view) into an indirect draw, and the material's
//! displaced pipeline draws one instance a quad.

use super::external::Near;
use super::rt::scene::{RtJob, unpack_page, unpack_pipeline};
use crate::mesher::{TerrainVertex, narrow, packed};

/// The solid quads the grid can draw a frame, and the sections they come from.
const MAX_QUADS: u64 = 1 << 16;
pub(crate) const MAX_SECTIONS: usize = 64;
/// Bytes of one quad's corners.
const QUAD_BYTES: u64 = 4 * std::mem::size_of::<TerrainVertex>() as u64;
/// How far past the flat face the relief may reach, in blocks, for the view test.
const RELIEF_MARGIN: f32 = 0.5;

/// Which quads the grid takes over, for the flat terrain's pipelines (the material's and the
/// shadow's) and the grid's: `horizon_displace_distance` and the LabPBR normal maps
/// `horizon_pbr_normals` (group 3, binding 12), declared by the module.
pub const RELIEF: &str = "
// `[displacement] distance` (0 without): the flat quads leave the pixels within it on faces
// with relief to the grid.
override horizon_displace_distance: f32 = 0.0;
// The mean LabPBR height of a sprite: its normal map's last mip level (1 without one).
fn horizon_relief_mean(layer: u32) -> f32 {
    let dims = textureDimensions(horizon_pbr_normals);
    if dims.x <= 1u || layer / textureNumLayers(horizon_pbr_normals) >= dims.y / dims.x {
        return 1.0;
    }
    let top = i32(textureNumLevels(horizon_pbr_normals)) - 1;
    return horizon_relief_load(vec2(0i), layer, top);
}
// A height map's texel `i` of mip level `lod`; past the device's layers per array the arrays
// stand one under the other, a sprite's height each (gfx.rs `native_pbr_maps`).
fn horizon_relief_load(i: vec2<i32>, layer: u32, lod: i32) -> f32 {
    let per = textureNumLayers(horizon_pbr_normals);
    let side = i32(textureDimensions(horizon_pbr_normals, lod).x);
    let row = vec2(0, i32(layer / per) * side);
    return textureLoad(horizon_pbr_normals, i + row, i32(layer % per), lod).a;
}
// The quads the grid redraws near the camera (`PICK`): opaque, on a texture whose height
// varies.
fn horizon_displaced_layer(layer: u32) -> bool {
    return horizon_displace_distance > 0.0 && (layer & 0x8000u) != 0u
        && horizon_relief_mean(layer & 0x7fffu) < 0.998;
}
";

/// The grid's points (`horizon_displace_point`): one instance a quad the pick chose, its
/// corners read from the copy of the arena, each of its `horizon_displace_cells` squared
/// cells two triangles moved along the face's normal by the pack's `displacement`, measured
/// from the texture's mean height so that the face's edges, pinned there, meet their
/// neighbours whatever their relief. Needs `RELIEF`, the pack's `displacement` and
/// `horizon_material_displace` (its vertex stage).
pub const GRID: &str = "
struct HorizonDisplaceSection {
    origin: vec4<f32>,
    first: u32,
    quads: u32,
    // Quad q's look is the grid's copy's `looks + q * stride` (`horizon_look`, group 2 bound to
    // `Displacement::looks`): a slot per vertex or compact record, or the original
    // vertex address relative to the copy for narrow records.
    looks: u32,
    stride: u32,
}
@group(1) @binding(8) var<storage, read> horizon_displace_vertices: array<u32>;
@group(1) @binding(9) var<storage, read> horizon_displace_picked: array<vec2<u32>>;
@group(1) @binding(10) var<storage, read> horizon_displace_sections: array<HorizonDisplaceSection>;
// The grid's cells along a face's side.
override horizon_displace_cells: u32 = 16u;
// Each cell a flat step with walls to its neighbours (`grid_vertices`), not a smooth surface.
override horizon_displace_steps: bool = false;
struct HorizonDisplaceCorner {
    position: vec3<f32>,
    uv: vec2<f32>,
    layer: u32,
    light: vec2<f32>,
    color: vec4<f32>,
}
// A corner of a quad as `TerrainVertex` holds it (24 bytes); light: sky, block.
fn horizon_displace_corner(quad: u32, i: u32, step: f32) -> HorizonDisplaceCorner {
    let b = (quad * 4u + i) * 6u;
    var c: HorizonDisplaceCorner;
    c.position = vec3(bitcast<f32>(horizon_displace_vertices[b]),
        bitcast<f32>(horizon_displace_vertices[b + 1u]),
        bitcast<f32>(horizon_displace_vertices[b + 2u]));
    let uv = horizon_displace_vertices[b + 3u];
    c.uv = vec2<f32>(vec2(uv & 0xffffu, uv >> 16u)) * step;
    let w = horizon_displace_vertices[b + 4u];
    c.layer = w & 0xffffu;
    c.light = vec2(f32((w >> 16u) & 0xffu), f32(w >> 24u));
    c.color = unpack4x8unorm(horizon_displace_vertices[b + 5u]);
    return c;
}
// The height map at `uv`, filtered between the texels of mip level `lod`.
fn horizon_displace_height(uv: vec2<f32>, layer: u32, lod: i32) -> f32 {
    let size = vec2<i32>(i32(textureDimensions(horizon_pbr_normals, lod).x));
    let p = clamp(uv, vec2(0.0), vec2(1.0)) * vec2<f32>(size) - 0.5;
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    let m = size - 1;
    let a = horizon_relief_load(clamp(i, vec2(0), m), layer, lod);
    let b = horizon_relief_load(clamp(i + vec2(1, 0), vec2(0), m), layer, lod);
    let c = horizon_relief_load(clamp(i + vec2(0, 1), vec2(0), m), layer, lod);
    let d = horizon_relief_load(clamp(i + vec2(1, 1), vec2(0), m), layer, lod);
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}
// The height map's texel at `uv` of mip level `lod`.
fn horizon_displace_texel(uv: vec2<f32>, layer: u32, lod: i32) -> f32 {
    let size = vec2<i32>(i32(textureDimensions(horizon_pbr_normals, lod).x));
    let i = clamp(vec2<i32>(uv * vec2<f32>(size)), vec2(0), size - 1);
    return horizon_relief_load(i, layer, lod);
}
struct HorizonDisplacePoint {
    // Where it is drawn, and where it lies on the flat face (both camera-relative).
    position: vec3<f32>,
    base: vec3<f32>,
    uv: vec2<f32>,
    layer: u32,
    light: vec2<f32>,
    color: vec4<f32>,
    // The quad's look (`horizon_look`), and the point's ambient occlusion (`horizon_look_ao`).
    look: vec2<u32>,
    ao: f32,
    // The face's normal, and how much of the relief the point has by its distance.
    normal: vec3<f32>,
    near: f32,@lit_point@
}@lit_corners@
// A quad's corners and look, for the steps.
struct HorizonDisplaceQuad {
    c0: HorizonDisplaceCorner,
    c1: HorizonDisplaceCorner,
    c2: HorizonDisplaceCorner,
    c3: HorizonDisplaceCorner,
    origin: vec3<f32>,
    section_w: f32,
    normal: vec3<f32>,
    look: vec2<u32>,
}
// The ambient occlusion at (`s`, `t`) of a quad of `look`, between its corners' as the
// colour is.
fn horizon_displace_ao(look: vec2<u32>, s: f32, t: f32) -> f32 {
    return mix(mix(horizon_look_ao(look, 0u), horizon_look_ao(look, 1u), s),
        mix(horizon_look_ao(look, 3u), horizon_look_ao(look, 2u), s), t);
}
fn horizon_displace_at(q: HorizonDisplaceQuad, s: f32, t: f32) -> vec3<f32> {
    return mix(mix(q.c0.position, q.c1.position, s), mix(q.c3.position, q.c2.position, s), t)
        + q.origin;
}
fn horizon_displace_uv(q: HorizonDisplaceQuad, s: f32, t: f32) -> vec2<f32> {
    return mix(mix(q.c0.uv, q.c1.uv, s), mix(q.c3.uv, q.c2.uv, s), t);
}
// How far cell (`i`, `j`) sinks: nothing outside the face, whose edges keep the mean height so
// that they meet their neighbours.
fn horizon_displace_cell_depth(q: HorizonDisplaceQuad, i: i32, j: i32) -> f32 {
    let g = i32(horizon_displace_cells);
    if i < 0 || j < 0 || i >= g || j >= g {
        return 0.0;
    }
    let s = (f32(i) + 0.5) / f32(g);
    let t = (f32(j) + 0.5) / f32(g);
    let base = horizon_displace_at(q, s, t);
    let uv = horizon_displace_uv(q, s, t);
    let layer = q.c0.layer & 0x7fffu;
    let lods = i32(textureNumLevels(horizon_pbr_normals)) - 1;
    let size = f32(textureDimensions(horizon_pbr_normals).x);
    let lod = clamp(i32(floor(log2(size / f32(g)))), 0, lods);
    let material_id = horizon_sprite_material(layer);
    let height = horizon_displace_texel(uv, layer, lod);
    let mean = horizon_relief_mean(layer);
    let depth = displacement(DisplacementInput(base, q.normal, uv, material_id, height))
        - displacement(DisplacementInput(base, q.normal, uv, material_id, mean));
    let r = horizon_displace_distance;
    return depth * (1.0 - smoothstep(0.75 * r, r - 0.1, length(base)));
}
// Vertex `v` of a stepped grid: per cell, from -1 so that the first walls have a cell before
// them, its flat top and its walls to the next cell along each side. A wall faces the way
// out of the higher cell and takes that cell's texture.
fn horizon_displace_step(v: u32, q: HorizonDisplaceQuad) -> HorizonDisplacePoint {
    let g = horizon_displace_cells;
    let cell = v / 18u;
    let part = (v / 6u) % 3u;
    let i = i32(cell % (g + 1u)) - 1;
    let j = i32(cell / (g + 1u)) - 1;
    let cells = f32(g);
    var k = v % 6u;
    var s = 0.0;
    var t = 0.0;
    var uv_s = 0.0;
    var uv_t = 0.0;
    var depth = 0.0;
    if part == 0u {
        if i >= 0 && j >= 0 {
            s = (f32(i) + f32((0x16u >> k) & 1u)) / cells;
            t = (f32(j) + f32((0x34u >> k) & 1u)) / cells;
            depth = horizon_displace_cell_depth(q, i, j);
        }
        uv_s = s;
        uv_t = t;
    } else if part == 1u {
        if j >= 0 {
            let here = horizon_displace_cell_depth(q, i, j);
            let next = horizon_displace_cell_depth(q, i + 1, j);
            if next < here {
                k = (0x453120u >> (k * 4u)) & 15u;
            }
            s = f32(i + 1) / cells;
            t = (f32(j) + f32((0x16u >> k) & 1u)) / cells;
            depth = select(max(here, next), min(here, next), ((0x34u >> k) & 1u) == 1u);
            uv_s = s + select(0.25, -0.25, here <= next) / cells;
            uv_t = t;
        }
    } else {
        if i >= 0 {
            let here = horizon_displace_cell_depth(q, i, j);
            let next = horizon_displace_cell_depth(q, i, j + 1);
            if here < next {
                k = (0x453120u >> (k * 4u)) & 15u;
            }
            s = (f32(i) + f32((0x16u >> k) & 1u)) / cells;
            t = f32(j + 1) / cells;
            depth = select(max(here, next), min(here, next), ((0x34u >> k) & 1u) == 1u);
            uv_s = s;
            uv_t = t + select(0.25, -0.25, here <= next) / cells;
        }
    }
    var p: HorizonDisplacePoint;
    let position = horizon_displace_at(q, s, t);
    let c = clamp(vec2(uv_s, uv_t), vec2(0.0), vec2(1.0));
    p.uv = horizon_displace_uv(q, c.x, c.y);
    p.light = mix(mix(q.c0.light, q.c1.light, s), mix(q.c3.light, q.c2.light, s), t);
    p.color = mix(mix(q.c0.color, q.c1.color, s), mix(q.c3.color, q.c2.color, s), t);@lit_step@
    p.layer = q.c0.layer;
    p.normal = q.normal;
    p.look = q.look;
    p.ao = horizon_displace_ao(q.look, s, t);
    p.base = horizon_material_displace(position, p.uv, q.c0.layer, p.color,
        vec2<u32>(p.light + 0.5), p.look, p.ao, q.section_w,
        vec3<f32>(0.25 * (q.c0.uv + q.c1.uv + q.c2.uv + q.c3.uv), 1.0),
        horizon_owner_at(q.c0.position + q.c1.position + q.c2.position + q.c3.position, position - q.origin, p.look));
    p.near = 1.0 - smoothstep(0.75 * horizon_displace_distance, horizon_displace_distance - 0.1,
        length(p.base));
    p.position = p.base - p.normal * depth;
    return p;
}
// Vertex `v` of instance `instance`'s grid.
fn horizon_displace_point(v: u32, instance: u32) -> HorizonDisplacePoint {
    let pick = horizon_displace_picked[instance];
    let section = horizon_displace_sections[pick.y];
    let uv_step = horizon_terrain_instance_step(section.origin.w);
    let c0 = horizon_displace_corner(pick.x, 0u, uv_step);
    let c1 = horizon_displace_corner(pick.x, 1u, uv_step);
    let c2 = horizon_displace_corner(pick.x, 2u, uv_step);
    let c3 = horizon_displace_corner(pick.x, 3u, uv_step);
    let look = horizon_look(section.looks + (pick.x - section.first) * section.stride);
    if horizon_displace_steps {
        return horizon_displace_step(v, HorizonDisplaceQuad(c0, c1, c2, c3, section.origin.xyz, section.origin.w,
            normalize(cross(c1.position - c0.position, c2.position - c0.position)), look));
    }
    // The cell's two triangles wind as the quad's (0, 1, 2) and (0, 2, 3).
    let g = horizon_displace_cells;
    let cell = v / 6u;
    let k = v % 6u;
    let s = f32(cell % g + ((0x16u >> k) & 1u)) / f32(g);
    let t = f32(cell / g + ((0x34u >> k) & 1u)) / f32(g);
    var p: HorizonDisplacePoint;
    let position = mix(mix(c0.position, c1.position, s), mix(c3.position, c2.position, s), t);
    p.uv = mix(mix(c0.uv, c1.uv, s), mix(c3.uv, c2.uv, s), t);
    p.light = mix(mix(c0.light, c1.light, s), mix(c3.light, c2.light, s), t);
    p.color = mix(mix(c0.color, c1.color, s), mix(c3.color, c2.color, s), t);@lit_grid@
    p.layer = c0.layer;
    p.normal = normalize(cross(c1.position - c0.position, c2.position - c0.position));
    p.look = look;
    p.ao = horizon_displace_ao(look, s, t);
    p.base = horizon_material_displace(position + section.origin.xyz, p.uv, c0.layer, p.color,
        vec2<u32>(p.light + 0.5), p.look, p.ao, section.origin.w,
        vec3<f32>(0.25 * (c0.uv + c1.uv + c2.uv + c3.uv), 1.0),
        horizon_owner_at(c0.position + c1.position + c2.position + c3.position, position, p.look));
    let layer = c0.layer & 0x7fffu;
    // The heights at about a texel a cell.
    let lods = i32(textureNumLevels(horizon_pbr_normals)) - 1;
    let size = f32(textureDimensions(horizon_pbr_normals).x);
    let lod = clamp(i32(floor(log2(size / f32(g)))), 0, lods);
    let material_id = horizon_sprite_material(layer);
    let height = horizon_displace_height(p.uv, layer, lod);
    let mean = horizon_relief_mean(layer);
    let depth = displacement(DisplacementInput(p.base, p.normal, p.uv, material_id, height))
        - displacement(DisplacementInput(p.base, p.normal, p.uv, material_id, mean));
    // Pinned at the face's edges, easing out toward the distance.
    let edge = min(min(s, 1.0 - s), min(t, 1.0 - t)) * f32(g);
    let r = horizon_displace_distance;
    p.near = 1.0 - smoothstep(0.75 * r, r - 0.1, length(p.base));
    p.position = p.base - p.normal * depth * clamp(edge, 0.0, 1.0) * p.near;
    return p;
}
";

const PICK: &str = "
struct Params {
    view_proj: mat4x4<f32>,
    distance: f32,
    sections: u32,
    margin: f32,
    capacity: u32,
    // 1 for the shadow map's list: every side, wherever the eye looks.
    shadow: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}
struct Section {
    origin: vec4<f32>,
    first: u32,
    quads: u32,
    pad0: u32,
    pad1: u32,
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> sections: array<Section>;
@group(0) @binding(2) var<storage, read> vertices: array<u32>;
@group(0) @binding(3) var<storage, read_write> picked: array<vec2<u32>>;
@group(0) @binding(4) var<storage, read_write> draw: array<atomic<u32>, 4>;
@group(0) @binding(5) var normals: texture_2d_array<f32>;

fn corner(quad: u32, i: u32, origin: vec3<f32>) -> vec3<f32> {
    let b = (quad * 4u + i) * 6u;
    return vec3(bitcast<f32>(vertices[b]), bitcast<f32>(vertices[b + 1u]),
        bitcast<f32>(vertices[b + 2u])) + origin;
}

// Every corner of the box beyond one side of the view.
fn outside(lo: vec3<f32>, hi: vec3<f32>) -> bool {
    var out = vec4(true);
    var behind = true;
    for (var i = 0u; i < 8u; i++) {
        let p = select(lo, hi, vec3((i & 1u) != 0u, (i & 2u) != 0u, (i & 4u) != 0u));
        let c = params.view_proj * vec4(p, 1.0);
        // Per component: FXC (DirectX 12) drops the whole test for the same `out & vec4(...)`
        // and rejects every quad (#16168).
        out = vec4(out.x && c.x < -c.w, out.y && c.x > c.w,
            out.z && c.y < -c.w, out.w && c.y > c.w);
        behind = behind && c.w <= 0.0;
    }
    return any(out) || behind;
}

@compute @workgroup_size(64) fn pick(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.y >= params.sections {
        return;
    }
    let section = sections[id.y];
    if id.x >= section.quads {
        return;
    }
    let quad = section.first + id.x;
    // As `horizon_displaced_layer`: opaque, with a LabPBR height that varies; past the
    // device's layers per array the arrays stand one under the other (`horizon_relief_load`).
    let layer = vertices[quad * 24u + 4u] & 0xffffu;
    let l = layer & 0x7fffu;
    let dims = textureDimensions(normals);
    let per = textureNumLayers(normals);
    if (layer & 0x8000u) == 0u || dims.x <= 1u || l / per >= dims.y / dims.x {
        return;
    }
    let top = i32(textureNumLevels(normals)) - 1;
    let row = i32((l / per) * textureDimensions(normals, top).x);
    if textureLoad(normals, vec2(0i, row), i32(l % per), top).a >= 0.998 {
        return;
    }
    let p0 = corner(quad, 0u, section.origin.xyz);
    let p1 = corner(quad, 1u, section.origin.xyz);
    let p2 = corner(quad, 2u, section.origin.xyz);
    let p3 = corner(quad, 3u, section.origin.xyz);
    let lo = min(min(p0, p1), min(p2, p3));
    let hi = max(max(p0, p1), max(p2, p3));
    if length(clamp(vec3(0.0), lo, hi)) >= params.distance {
        return;
    }
    // Facing away from the eye (at the origin), where the flat quad is culled too, or out of
    // its view; the shadow map takes them all, as the flat terrain draws both sides there.
    if params.shadow == 0u && (dot(cross(p1 - p0, p2 - p0), p0) >= 0.0
        || outside(lo - params.margin, hi + params.margin)) {
        return;
    }
    let i = atomicAdd(&draw[1], 1u);
    if i >= params.capacity {
        atomicSub(&draw[1], 1u);
        return;
    }
    picked[i] = vec2(quad, id.y);
}
";

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    view_proj: [[f32; 4]; 4],
    distance: f32,
    sections: u32,
    margin: f32,
    capacity: u32,
    shadow: u32,
    pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Section {
    origin: [f32; 4],
    first: u32,
    quads: u32,
    /// Where its quads' looks start in `Displacement::looks`, and how many a quad has there.
    looks: u32,
    stride: u32,
}

/// Wide quads have four looks each. The last section may be cut short, but a narrow
/// section needs its entire palette even for a single quad.
const MAX_LOOKS: u64 = 4 * MAX_QUADS + narrow::MAX_RECORD_SLOTS as u64;

/// One list of picked quads and its indirect draw.
pub struct Picks {
    /// The grid's cells along a face's side.
    pub cells: u32,
    /// Each cell a flat step with walls.
    pub steps: bool,
    params: wgpu::Buffer,
    /// The indirect draw: the grid's vertices, then the quads picked.
    draw: wgpu::Buffer,
    pick_group: wgpu::BindGroup,
    /// Group 1 of the pipelines drawing it (bindings 8 to 10).
    pub draw_group: wgpu::BindGroup,
}

pub struct Displacement {
    /// `[displacement] distance`, in blocks.
    pub distance: f32,
    vertices: wgpu::Buffer,
    sections: wgpu::Buffer,
    pick: wgpu::ComputePipeline,
    /// Writes compact sections' quads out as vertices, made on the first one.
    unpack: Option<wgpu::ComputePipeline>,
    /// The quads the eye sees, and the ones the shadow map draws (when the pack has one).
    pub view: Picks,
    pub shadow: Option<Picks>,
    /// Group 1's layout for the grid's pipelines.
    pub draw_layout: wgpu::BindGroupLayout,
    /// For a pack that reads the quads' looks, the near sections' looks as their pages hold
    /// them, one a slot (`Section::looks`), and their group (`looks::GROUP`).
    looks: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    /// CPU-side section table reused between displacement preparation passes.
    table: Vec<Section>,
    /// Sections the pick ran over this frame (0: nothing to draw).
    pub drawn: usize,
}

fn storage(
    binding: u32,
    read_only: bool,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// The shadow map's grid is coarser: its texels near the camera are a 32nd of a block.
pub const SHADOW_CELLS: u32 = 16;

/// The vertices of one quad's grid: two triangles a cell, or in `steps` also two walls a cell,
/// with a row and a column more for the walls at the face's first edges.
fn grid_vertices(cells: u32, steps: bool) -> u32 {
    if steps {
        (cells + 1) * (cells + 1) * 18
    } else {
        cells * cells * 6
    }
}

impl Displacement {
    /// The grid's buffers and pick pass for `[displacement]` with `distance` and `cells`, in
    /// `steps` or not, reading the LabPBR normal maps `normals`; with a list for the shadow map
    /// when `shadow`.
    pub fn new(
        device: &wgpu::Device,
        distance: f32,
        cells: u32,
        steps: bool,
        normals: &wgpu::TextureView,
        shadow: bool,
        looks: Option<&wgpu::BindGroupLayout>,
    ) -> Self {
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        use wgpu::BufferUsages as U;
        // `COPY_SRC` for the tests, which read the quads back.
        let vertices = buffer(
            "Displacement quads",
            MAX_QUADS * QUAD_BYTES,
            U::STORAGE | U::COPY_DST | U::COPY_SRC,
        );
        let sections = buffer(
            "Displacement sections",
            (MAX_SECTIONS * std::mem::size_of::<Section>()) as u64,
            U::STORAGE | U::COPY_DST,
        );
        let compute = wgpu::ShaderStages::COMPUTE;
        let pick_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Displacement pick"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: compute,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage(1, true, compute),
                storage(2, true, compute),
                storage(3, false, compute),
                storage(4, false, compute),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: compute,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let vertex = wgpu::ShaderStages::VERTEX;
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Displacement draw"),
            entries: &[
                storage(8, true, vertex),
                storage(9, true, vertex),
                storage(10, true, vertex),
            ],
        });
        fn entry(binding: u32, resource: wgpu::BindingResource<'_>) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry { binding, resource }
        }
        let picks = |cells: u32| {
            let params = buffer(
                "Displacement parameters",
                std::mem::size_of::<Params>() as u64,
                U::UNIFORM | U::COPY_DST,
            );
            let picked = buffer("Displacement picks", MAX_QUADS * 8, U::STORAGE);
            // `COPY_SRC` for the tests, which read the draw back.
            let draw = buffer(
                "Displacement draw",
                16,
                U::STORAGE | U::INDIRECT | U::COPY_DST | U::COPY_SRC,
            );
            let pick_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Displacement pick"),
                layout: &pick_layout,
                entries: &[
                    entry(0, params.as_entire_binding()),
                    entry(1, sections.as_entire_binding()),
                    entry(2, vertices.as_entire_binding()),
                    entry(3, picked.as_entire_binding()),
                    entry(4, draw.as_entire_binding()),
                    entry(5, wgpu::BindingResource::TextureView(normals)),
                ],
            });
            let draw_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Displacement draw"),
                layout: &draw_layout,
                entries: &[
                    entry(8, vertices.as_entire_binding()),
                    entry(9, picked.as_entire_binding()),
                    entry(10, sections.as_entire_binding()),
                ],
            });
            Picks {
                cells,
                steps,
                params,
                draw,
                pick_group,
                draw_group,
            }
        };
        let view = picks(cells);
        // A step's flat top has to lie where its shadow was cast from, or it shadows itself in
        // grain; a smooth surface hides the difference and can take fewer cells.
        let shadow = shadow.then(|| {
            picks(if steps {
                cells
            } else {
                cells.min(SHADOW_CELLS)
            })
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Displacement pick"),
            source: wgpu::ShaderSource::Wgsl(PICK.into()),
        });
        let pick = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Displacement pick"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Displacement pick"),
                    bind_group_layouts: &[Some(&pick_layout)],
                    ..Default::default()
                }),
            ),
            module: &module,
            entry_point: Some("pick"),
            compilation_options: Default::default(),
            cache: None,
        });
        let looks = looks.map(|layout| {
            let size = MAX_LOOKS * super::arena::LOOK_BYTES;
            let looks = buffer(
                "Displacement looks",
                size,
                U::STORAGE | U::COPY_DST | U::COPY_SRC,
            );
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Displacement looks"),
                layout,
                entries: &[entry(0, looks.as_entire_binding())],
            });
            (looks, group)
        });
        Self {
            distance,
            vertices,
            sections,
            pick,
            unpack: None,
            view,
            shadow,
            draw_layout,
            looks,
            table: Vec::new(),
            drawn: 0,
        }
    }

    /// Writes out the solid quads of `near` (nearest first) and picks this frame's in `encoder`.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        near: &[Near<'_>],
        view_proj: glam::Mat4,
    ) {
        self.table.clear();
        self.table.reserve(near.len().min(MAX_SECTIONS));
        let mut first = 0u64;
        let mut looked = 0u64;
        let mut most = 0u32;
        // Compact sections' quads, by page.
        let mut unpacks: Vec<(&wgpu::Buffer, RtJob)> = Vec::new();
        for n in near.iter().take(MAX_SECTIONS) {
            let quads = u64::from(n.quads).min(MAX_QUADS - first);
            if quads == 0 {
                break;
            }
            if n.base >= crate::mesher::packed::PACKED_BASE {
                let job = RtJob {
                    base: n.base,
                    quads: quads as u32,
                    out: (first * 4) as u32,
                    pad: 0,
                };
                unpacks.push((n.buffer, job));
            } else {
                let stride = std::mem::size_of::<TerrainVertex>() as u64;
                encoder.copy_buffer_to_buffer(
                    n.buffer,
                    u64::from(n.base) * stride,
                    &self.vertices,
                    first * QUAD_BYTES,
                    quads * QUAD_BYTES,
                );
            }
            let (looks, stride) = match (&self.looks, n.looks) {
                (Some((to, _)), Some(from)) => {
                    let bytes = super::arena::LOOK_BYTES;
                    // Narrow records index pairs of slots relative to the start of the
                    // page. Copy their palette on an even boundary and rebase the draw.
                    let (slot, count, base, stride) = if n.base >= narrow::NARROW_BASE {
                        looked = looked.next_multiple_of(2);
                        let slot = (n.base - narrow::NARROW_BASE) >> 3;
                        let count = 2 * u64::from(n.quads).div_ceil(4);
                        (slot, count, narrow::NARROW_BASE + 8 * looked as u32, 4)
                    } else if n.base >= packed::PACKED_BASE {
                        ((n.base - packed::PACKED_BASE) >> 2, quads, looked as u32, 1)
                    } else {
                        (n.base, 4 * quads, looked as u32, 4)
                    };
                    encoder.copy_buffer_to_buffer(
                        from,
                        u64::from(slot) * bytes,
                        to,
                        looked * bytes,
                        count * bytes,
                    );
                    looked += count;
                    (base, stride)
                }
                // Past the copy: no look.
                _ => (MAX_LOOKS as u32, 0),
            };
            self.table.push(Section {
                origin: [n.origin[0], n.origin[1], n.origin[2], n.section_w],
                first: first as u32,
                quads: quads as u32,
                looks,
                stride,
            });
            first += quads;
            most = most.max(quads as u32);
        }
        self.drawn = self.table.len();
        if self.table.is_empty() {
            return;
        }
        queue.write_buffer(&self.sections, 0, bytemuck::cast_slice(&self.table));
        let lists = std::iter::once((&self.view, 0)).chain(self.shadow.iter().map(|s| (s, 1)));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Displacement pick"),
            timestamp_writes: None,
        });
        if !unpacks.is_empty() {
            let pipeline = self.unpack.get_or_insert_with(|| unpack_pipeline(device));
            let mut pages: Vec<&wgpu::Buffer> = Vec::new();
            for (page, _) in &unpacks {
                if !pages.contains(page) {
                    pages.push(page);
                }
            }
            for page in pages {
                let jobs: Vec<RtJob> = unpacks
                    .iter()
                    .filter(|(p, _)| *p == page)
                    .map(|(_, job)| *job)
                    .collect();
                unpack_page(device, &mut pass, pipeline, page, &jobs, &self.vertices);
            }
        }
        pass.set_pipeline(&self.pick);
        for (picks, shadow) in lists {
            let params = Params {
                view_proj: view_proj.to_cols_array_2d(),
                distance: self.distance,
                sections: self.table.len() as u32,
                margin: RELIEF_MARGIN,
                capacity: MAX_QUADS as u32,
                shadow,
                pad: [0; 3],
            };
            queue.write_buffer(&picks.params, 0, bytemuck::bytes_of(&params));
            let vertices = grid_vertices(picks.cells, picks.steps);
            queue.write_buffer(&picks.draw, 0, bytemuck::cast_slice(&[vertices, 0, 0, 0]));
            pass.set_bind_group(0, &picks.pick_group, &[]);
            pass.dispatch_workgroups(most.div_ceil(64), self.table.len() as u32, 1);
        }
    }

    /// Draws `picks`' grids with `pipeline`, its other groups bound.
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        picks: &Picks,
        pipeline: &wgpu::RenderPipeline,
    ) {
        if self.drawn == 0 {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, &picks.draw_group, &[]);
        if let Some((_, group)) = &self.looks {
            pass.set_bind_group(super::looks::GROUP, group, &[]);
        }
        pass.draw_indirect(&picks.draw, 0);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stepped_grid_has_a_top_and_two_walls_a_cell_and_the_first_edges() {
        assert_eq!(super::grid_vertices(16, false), 16 * 16 * 6);
        assert_eq!(super::grid_vertices(16, true), 17 * 17 * 18);
    }

    #[test]
    fn the_pick_validates() {
        let module = naga::front::wgsl::parse_str(super::PICK)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(super::PICK)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(super::PICK)));
    }

    /// The production pick, on each device here (`test_gpu::each_adapter`), of
    /// one opaque quad with relief, facing the eye one block away with the clip
    /// space the view: drawn by the view and the shadow map; and moved along x
    /// and y, still drawn where it reaches into the view (with the relief's
    /// margin), and by the view not at all wholly past one side. FXC dropped
    /// the view's side test and drew nothing (#16168).
    #[test]
    fn the_pick_takes_the_quads_in_view_on_every_backend() {
        let mut tested = false;
        for (adapter, name) in crate::gfx::test_gpu::each_adapter() {
            let (device, queue) =
                match pollster::block_on(adapter.request_device(&Default::default())) {
                    Ok(device) => device,
                    Err(e) => {
                        eprintln!("no device on {name}: {e}");
                        continue;
                    }
                };
            eprintln!("displacement pick on {} ({name})", adapter.get_info().name);
            let normals = normals(&device, &queue);
            let mut displacement =
                super::Displacement::new(&device, 12.0, 16, false, &normals, true, None);
            for (at, view) in [
                ([0.0, 0.0], 1),
                ([1.25, 0.0], 1),
                ([0.0, -1.25], 1),
                ([2.25, 0.0], 0),
                ([-2.25, 0.0], 0),
                ([0.0, 2.25], 0),
                ([0.0, -2.25], 0),
            ] {
                let quad = quad(&device, at);
                let near = [super::Near {
                    buffer: &quad,
                    looks: None,
                    base: 0,
                    quads: 1,
                    origin: [0.0; 3],
                    section_w: super::super::section_instance([0.0; 3], 0, 0.5)[3],
                }];
                let mut encoder = device.create_command_encoder(&Default::default());
                displacement.prepare(&device, &queue, &mut encoder, &near, glam::Mat4::IDENTITY);
                assert_eq!(displacement.table[0].origin[3], near[0].section_w);
                queue.submit([encoder.finish()]);
                let shadow = &displacement.shadow.as_ref().unwrap().draw;
                assert_eq!(
                    read(&device, &queue, &displacement.view.draw),
                    [16 * 16 * 6, view, 0, 0],
                    "view at {at:?} on {name}"
                );
                assert_eq!(
                    read(&device, &queue, shadow),
                    [16 * 16 * 6, 1, 0, 0],
                    "shadow at {at:?} on {name}"
                );
            }
            tested = true;
        }
        if !tested {
            crate::gfx::test_gpu::skip_or_fail("no Vulkan or DirectX 12 device");
        }
    }

    /// The grid's quads, on each device here: those of sections in the compact layout (records
    /// for whole and partial faces and a quad spilled to its own vertices, on two pages) are
    /// written out as the very words
    /// of their vertices, as a wide section's are copied (#16127). Where the vertex stage reads
    /// storage, each quad's look is where the section table says (`looks + q * stride`).
    #[test]
    fn compact_sections_give_the_grid_the_words_of_their_vertices_on_every_backend() {
        use crate::mesher::{TerrainVertex, narrow, packed};
        // Whole faces of blocks on the grid, each its own layer, grey level and light: records.
        let face = |i: u32| {
            let (x, z) = ((i % 8) as f32, (i / 8) as f32);
            let gray = 120 + 9 * i;
            [[0, 0], [0, 1], [1, 1], [1, 0]].map(|[dx, dz]: [u32; 2]| TerrainVertex {
                pos: [x + dx as f32, 9.0, z + dz as f32],
                uv: [((dx * 16) << 10) as u16, ((dz * 16) << 10) as u16],
                layer: crate::mesher::OPAQUE_LAYER | i as u16,
                light: ((4 * i) | (60 - 4 * i) << 8) as u16,
                color: gray | gray << 8 | gray << 16 | 0xFF00_0000,
            })
        };
        let section = |quads: std::ops::Range<u32>, mixed: bool| {
            let mut v: Vec<TerrainVertex> = quads.flat_map(face).collect();
            if mixed {
                // A slab packs, and an off-grid face spills after the records.
                let mut half = face(13);
                for c in &mut half {
                    c.pos[1] = 8.5;
                }
                let mut off_grid = face(14);
                for c in &mut off_grid {
                    c.pos[1] = 8.51;
                }
                v.extend(half.into_iter().chain(off_grid));
            }
            v
        };
        let (a, b, c) = (
            section(0..6, true),
            section(6..9, false),
            section(9..12, true),
        );
        let compact = |v: &[TerrainVertex]| {
            let quads = v.len() / 4;
            let layout = packed::layout(v, &vec![packed::WHITE; quads]);
            assert_eq!(packed::packed_quads(&layout, quads), quads - 1);
            layout
        };
        // Page 1: section a's records from slot 8, c's after them; page 2: b's vertices from 4.
        let mut one = vec![[0u32; 6]; 8];
        one.extend(compact(&a));
        let c_at = one.len() as u32;
        one.extend(compact(&c));
        let mut two = vec![[0u32; 6]; 4];
        two.extend(
            b.iter()
                .map(|v| bytemuck::cast::<TerrainVertex, [u32; 6]>(*v)),
        );
        let base = |slot: u32| packed::PACKED_BASE + 4 * slot;
        let mut expected: Vec<TerrainVertex> =
            [&a, &b, &c].into_iter().flatten().copied().collect();
        // A look a quad, in the order the grid takes them, laid out on the pages as the arena
        // holds them.
        use crate::mesher::QuadLook;
        let look = |q: u32| QuadLook([0x0300_0000 | (q * 0x10101), 0x0102_0304 * (q + 1)]);
        let mut all: Vec<QuadLook> = (0..expected.len() as u32 / 4).map(look).collect();
        let (na, nb) = (a.len() / 4, b.len() / 4);
        let mut looks_one = vec![QuadLook::default(); 8];
        looks_one.extend(super::super::looks::per_slot(
            &all[..na],
            true,
            compact(&a).len() as u64,
        ));
        looks_one.extend(super::super::looks::per_slot(
            &all[na + nb..],
            true,
            compact(&c).len() as u64,
        ));
        let mut looks_two = vec![QuadLook::default(); 4];
        looks_two.extend(super::super::looks::per_slot(
            &all[na..na + nb],
            false,
            b.len() as u64,
        ));
        // A narrow section with a partial last pair. In the copy it follows an odd
        // number of slots, and the original page has a different offset.
        let d: Vec<_> = (0..97).flat_map(|i| face(i % 5)).collect();
        let quads = d.len() / 4;
        let mut records = packed::layout(&d, &vec![packed::WHITE; quads]);
        let raw: Vec<_> = (0..quads).map(|q| look(q as u32 % 5)).collect();
        let mut encoded = Vec::new();
        assert!(narrow::with_looks(&mut records, quads, &raw, &mut encoded));
        let d_at = one.len().next_multiple_of(4);
        one.resize(d_at, [0; 6]);
        looks_one.resize(d_at, QuadLook::default());
        one.extend(records);
        looks_one.extend(encoded);
        expected.extend_from_slice(&d);
        all.extend(raw);

        let mut tested = false;
        for (adapter, name) in crate::gfx::test_gpu::each_adapter() {
            let (device, queue) =
                match pollster::block_on(adapter.request_device(&Default::default())) {
                    Ok(device) => device,
                    Err(e) => {
                        eprintln!("no device on {name}: {e}");
                        continue;
                    }
                };
            eprintln!("displacement quads on {} ({name})", adapter.get_info().name);
            let page = |words: &[[u32; 6]]| {
                use wgpu::util::DeviceExt;
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::cast_slice(words),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                })
            };
            let (one, two) = (page(&one), page(&two));
            let storage = adapter.get_downlevel_capabilities().flags;
            let storage = storage.contains(wgpu::DownlevelFlags::VERTEX_STORAGE);
            let looks = |looks: &[QuadLook]| {
                use wgpu::util::DeviceExt;
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::cast_slice(looks),
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                })
            };
            let (looks_one, looks_two) = (looks(&looks_one), looks(&looks_two));
            let layout = storage.then(|| super::super::looks::layout(&device));
            let normals = normals(&device, &queue);
            let mut displacement = super::Displacement::new(
                &device,
                12.0,
                16,
                false,
                &normals,
                false,
                layout.as_ref(),
            );
            let near = |buffer, looks, base, v: &[TerrainVertex]| super::Near {
                buffer,
                looks: storage.then_some(looks),
                base,
                quads: v.len() as u32 / 4,
                origin: [0.0; 3],
                section_w: 1.0 / crate::mesher::UV_STEPS,
            };
            let near = [
                near(&one, &looks_one, base(8), &a),
                near(&two, &looks_two, 4, &b),
                near(&one, &looks_one, base(c_at), &c),
                near(&one, &looks_one, narrow::NARROW_BASE + 8 * d_at as u32, &d),
            ];
            let mut encoder = device.create_command_encoder(&Default::default());
            displacement.prepare(&device, &queue, &mut encoder, &near, glam::Mat4::IDENTITY);
            queue.submit([encoder.finish()]);
            let bytes = std::mem::size_of_val(expected.as_slice()) as u64;
            let got = read_bytes(&device, &queue, &displacement.vertices.slice(..bytes));
            let got: Vec<TerrainVertex> = bytemuck::pod_collect_to_vec(&got);
            assert_eq!(got.len(), expected.len());
            for (i, (got, want)) in got.iter().zip(&expected).enumerate() {
                assert_eq!(
                    bytemuck::bytes_of(got),
                    bytemuck::bytes_of(want),
                    "vertex {i} on {name}"
                );
            }
            if let Some((copy, _)) = &displacement.looks {
                let got = read_bytes(&device, &queue, &copy.slice(..));
                let got: Vec<QuadLook> = bytemuck::pod_collect_to_vec(&got);
                let quads = displacement.table.iter().flat_map(|s| {
                    (0..s.quads).map(move |q| (s.first + q, (s.looks + q * s.stride) as usize))
                });
                for (quad, at) in quads {
                    let actual = super::super::looks::read_look(&got, at);
                    assert_eq!(actual, all[quad as usize], "quad {quad}'s look on {name}");
                }
            }
            tested = true;
        }
        if !tested {
            crate::gfx::test_gpu::skip_or_fail("no Vulkan or DirectX 12 device");
        }
    }

    /// One 2x2 layer of LabPBR normals, every height 128/255.
    fn normals(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
        use wgpu::util::DeviceExt;
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 2,
                    height: 2,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            Default::default(),
            &[128, 128, 255, 128].repeat(4),
        );
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        })
    }

    /// The pick over maps stacked past the device's layers per array (gfx.rs
    /// `native_pbr_maps`): two arrays of two layers, the first flat, the second with relief.
    /// Layer 2 (the second array's first) is drawn as the grid, layer 1 not; both were
    /// left out, layer 2 for lying past the texture's layers, while the flat terrain gave
    /// its pixels to the grid and left a hole (#45).
    #[test]
    fn the_pick_reads_heights_past_the_first_array() {
        use wgpu::util::DeviceExt;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((_adapter, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            eprintln!("no GPU: skipped");
            return;
        };
        let rows = |a: u8| [128, 128, 255, a].repeat(4);
        let layer = [rows(255), rows(128)].concat();
        let texture = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 2,
                    height: 4,
                    depth_or_array_layers: 2,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            Default::default(),
            &layer.repeat(2),
        );
        let normals = texture.create_view(&Default::default());
        let mut displacement =
            super::Displacement::new(&device, 12.0, 16, false, &normals, false, None);
        for (sprite, view) in [(2, 1), (1, 0)] {
            let quad = quad_on(&device, [0.0, 0.0], sprite);
            let near = [super::Near {
                buffer: &quad,
                looks: None,
                base: 0,
                quads: 1,
                origin: [0.0; 3],
                section_w: 1.0 / crate::mesher::UV_STEPS,
            }];
            let mut encoder = device.create_command_encoder(&Default::default());
            displacement.prepare(&device, &queue, &mut encoder, &near, glam::Mat4::IDENTITY);
            queue.submit([encoder.finish()]);
            let drawn = read(&device, &queue, &displacement.view.draw);
            assert_eq!(drawn[1], view, "layer {sprite}");
        }
    }

    /// An opaque quad on layer 0 a block wide at z = -1 around `at`, wound
    /// to face the origin.
    fn quad(device: &wgpu::Device, at: [f32; 2]) -> wgpu::Buffer {
        quad_on(device, at, 0)
    }

    /// `quad` on sprite layer `layer`.
    fn quad_on(device: &wgpu::Device, at: [f32; 2], layer: u16) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        let corner = |x: f32, y: f32| crate::mesher::TerrainVertex {
            pos: [at[0] + x, at[1] + y, -1.0],
            uv: [0; 2],
            layer: crate::mesher::OPAQUE_LAYER | layer,
            light: 0,
            color: u32::MAX,
        };
        let corners = [
            corner(-0.5, -0.5),
            corner(0.5, -0.5),
            corner(0.5, 0.5),
            corner(-0.5, 0.5),
        ];
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&corners),
            usage: wgpu::BufferUsages::COPY_SRC,
        })
    }

    /// An indirect draw's arguments.
    fn read(device: &wgpu::Device, queue: &wgpu::Queue, draw: &wgpu::Buffer) -> [u32; 4] {
        bytemuck::pod_read_unaligned(&read_bytes(device, queue, &draw.slice(..)))
    }

    fn read_bytes(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slice: &wgpu::BufferSlice<'_>,
    ) -> Vec<u8> {
        let (tx, rx) = std::sync::mpsc::channel();
        wgpu::util::DownloadBuffer::read_buffer(device, queue, slice, move |result| {
            tx.send(result.unwrap().to_vec()).unwrap()
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap()
    }
}
