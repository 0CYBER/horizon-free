//! The material stage of Horizon's own shader packs (docs/shaders.md): the pack's `material`
//! function gives the lit colour of each point of a block's surface, before the alpha test and
//! fog. Terrain still draws with Horizon's meshes, culling and draw lists; only its pipelines
//! change. Their shader is the pack's stage (`CheckedStage::source`), then a copy of
//! terrain.wgsl's terrain section whose names all take a `horizon_terrain_` prefix
//! (`wgsl_prefix.rs`), then entries that hand the pack what vanilla's `fs_solid` and
//! `fs_translucent` combine: the texture, the vertex tint, the light levels and the lightmap's
//! colour. They read the terrain's group 0, the flat draws' group 1 where those run, and the
//! pack's frame at group 3.

use horizon_shader_api::{check::CheckedStage, stages::GROUP};

use super::displace::{Displacement, MAX_SECTIONS};
use super::external::{DisplacementPrepare, Near, TerrainLayers};
use super::native_post::kept::StageReads;
use super::native_post::trace::{TerrainTrace, TraceShape, Traced};
use super::native_post::{NativeFrame, NativePost, present_constants};
use super::surface_setup::mesh_shader;
use super::wgsl_prefix::{TERRAIN, prefixed, section};

const PREFIX: &str = "horizon_terrain_";

/// Conservative per-vertex output-memory footprint of `HorizonMaterialOut` (15 varyings + clip
/// position at 16-byte slot alignment = 256 bytes/vertex). Used with
/// `MeshShaderConfig::fits_output` so 8- and 16-quad slices fit the 32 KiB `EXT_mesh_shader`
/// guaranteed minimum while 32-quad slices cleanly skip building pack mesh pipelines.
pub const HORIZON_MATERIAL_WIRE_BYTES: u32 = 256;

/// What a material stage's direct mesh-shader pipelines are built against: the store's slice
/// geometry, hardware output-memory budget, and per-page group 2 bind group layout.
#[derive(Clone)]
pub struct MeshShape {
    pub config: mesh_shader::MeshShaderConfig,
    pub max_mesh_output_memory_size: u32,
    pub page_bind_group_layout: wgpu::BindGroupLayout,
}

/// What the material's displaced pipeline is built against: `[displacement]`'s values and
/// its group 1.
pub struct DisplacedShape<'a> {
    pub distance: f32,
    pub cells: u32,
    pub steps: bool,
    pub layout: &'a wgpu::BindGroupLayout,
}

/// What terrain pipelines are built against: the renderer's layouts and constants.
pub struct TerrainShape<'a> {
    /// The terrain's group 0.
    pub globals: &'a wgpu::BindGroupLayout,
    /// The flat draws' group 1, where they run (`flat.rs`).
    pub flat: Option<&'a wgpu::BindGroupLayout>,
    /// terrain.wgsl's `SPRITE_ARRAYS` and `SPRITE_SPLIT`.
    pub sprites: [f64; 2],
    /// terrain.wgsl's sprite arrays, the unused ones a stand-in: what a `[ray_tracing]` pack's
    /// `trace` reads a hit's texture from.
    pub sprite_views: &'a [wgpu::TextureView],
    /// The world target's colour format, and whether it holds linear light (`linear_blend`).
    pub format: wgpu::TextureFormat,
    pub linear: bool,
    /// What the hand draws on over the finished frame (`OutputFrame::overlay_format`): an entity
    /// stage's hand pipeline is built in it.
    pub overlay: wgpu::TextureFormat,
    /// The renderer was made with 4x MSAA on (`msaa::Msaa::built`): the pack's solid terrain
    /// gets four-sample pipelines too.
    pub msaa: bool,
    /// The pack's tags of each tagged sprite layer, as `(layer, bits)`
    /// (`Manifest::sprite_tags`).
    pub sprite_tags: &'a [(u32, u32)],
    /// The pack's material id of each sprite layer with one, as `(layer, id)`
    /// (`Manifest::sprite_materials`).
    pub sprite_materials: &'a [(u32, u32)],
    /// The block sprite layer of each name of each `[[textures]] sprites` entry, `None` for a
    /// name no sprite has (`Manifest::sprite_textures`).
    pub sprite_textures: &'a [Vec<Option<u32>>],
    /// The entities' group 0 (their atlas), for the shadow pass's entity draw and the entity
    /// stage, and the retained block entities' group 1 (their place), for that stage.
    pub entities: &'a wgpu::BindGroupLayout,
    pub retained_entities: &'a wgpu::BindGroupLayout,
    /// The weather's groups 0 and 1 (the entities' atlas, the fall clock), for the weather
    /// stage.
    pub weather_groups: [&'a wgpu::BindGroupLayout; 2],
    /// The resource packs' LabPBR maps (normals, specular), when they ship any.
    pub pbr: Option<&'a [wgpu::Texture; 2]>,
    /// The shared atlas's LabPBR paged maps (normals, specular; `paged_maps.rs`), which a pack
    /// that sets `[entity] entity_maps` reads through `entity_normal_map` and
    /// `entity_specular_map`; none without the key.
    pub entity_maps: [Option<&'a wgpu::Texture>; 2],
    /// The arenas' quad looks' group (`looks`), while sections carry them (`looks::wanted`).
    pub looks: Option<&'a wgpu::BindGroupLayout>,
    /// The direct mesh-shader store's shape, when the renderer has a `MeshTerrain`.
    pub mesh: Option<&'a MeshShape>,
    /// The GPU takes draws whose counts it wrote itself (`INDIRECT_EXECUTION`), which
    /// `[displacement]`'s grid is drawn with. Intel Macs with an older Intel GPU have none.
    pub indirect: bool,
}

/// The pack's direct mesh-shader solid terrain pipelines (`MaterialPipelines::mesh`).
pub struct MaterialMeshPipelines {
    pub solid: wgpu::RenderPipeline,
    pub depth: Option<wgpu::RenderPipeline>,
    pub uses_prepass: bool,
    /// `solid` without the pre-pass, writing depth itself, where there is one.
    pub plain: Option<wgpu::RenderPipeline>,
}

/// The pack's terrain pipelines: solid (with the cutout test) and translucent, for the
/// renderer's instanced draws and, where they run, its flat ones.
pub struct MaterialPipelines {
    pub solid: wgpu::RenderPipeline,
    pub translucent: wgpu::RenderPipeline,
    pub flat: Option<(wgpu::RenderPipeline, wgpu::RenderPipeline)>,
    /// `solid` and the flat solid pipeline at four samples, for 4x MSAA; none with
    /// `[displacement]`, which keeps its single-sample path.
    pub msaa: Option<(wgpu::RenderPipeline, Option<wgpu::RenderPipeline>)>,
    /// `[displacement]`'s grid of the solid terrain near the camera (gfx/displace.rs).
    pub displaced: Option<wgpu::RenderPipeline>,
    /// The solid terrain's depth pre-pass, where it has one: `solid`, the flat solid pipeline
    /// and `msaa`'s then test depth equal to what it wrote and don't write it themselves, so
    /// the material shades each pixel once, not once a layer of terrain behind it.
    pub depth: Option<DepthPipelines>,
    /// There where `depth` is.
    pub plain: Option<PlainPipelines>,
    /// Direct mesh-shader solid terrain pipelines, built when `TerrainShape::mesh` is `Some`,
    /// the pack has no `[vertex]` stage, no `looks`, no `[displacement]`, and fits the mesh
    /// output budget.
    pub mesh: Option<MaterialMeshPipelines>,
}

/// The solid pipelines of a material with a depth pre-pass as they draw without it, testing
/// and writing depth themselves: the same picture, drawn whichever way is faster
/// (`tune`).
pub struct PlainPipelines {
    pub solid: wgpu::RenderPipeline,
    /// The flat draws' solid and translucent, as `MaterialPipelines::flat`.
    pub flat: Option<(wgpu::RenderPipeline, wgpu::RenderPipeline)>,
    /// As `MaterialPipelines::msaa`, there where those are.
    pub msaa: Option<(wgpu::RenderPipeline, Option<wgpu::RenderPipeline>)>,
}

/// The depth pre-pass of a material's solid terrain (`MaterialPipelines::depth`): the solid
/// pipelines' draws with their cuts (the texture's alpha, `[displacement]`'s grid) and no
/// material, each drawn over the same calls before its solid pipeline. Only under
/// `[material] coverage = engine`: where the stage's own alpha cuts, the cut needs the stage.
pub struct DepthPipelines {
    pub solid: wgpu::RenderPipeline,
    pub flat: Option<wgpu::RenderPipeline>,
    /// As `MaterialPipelines::msaa`, there where those are.
    pub msaa: Option<(wgpu::RenderPipeline, Option<wgpu::RenderPipeline>)>,
}

/// How a terrain pipeline tests and writes depth: the shaded draws without a pre-pass and the
/// pre-pass itself test greater-or-equal (reversed depth) and write it; the solid ones after a
/// pre-pass test equal and leave it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Depth {
    Write,
    Equal,
}

/// A pack's material stage: its terrain pipelines, and for a stage that calls `trace` or
/// `trace_any`, where the device takes the scene, the same against the scene.
pub struct NativeMaterial {
    /// Built with a `trace` that misses: every device, every frame without the scene.
    pub pipelines: MaterialPipelines,
    pub(super) scene: Option<TerrainTrace>,
    /// The stage calls `set_surface` (or a `[material]` surface key is on): its solid pipelines
    /// also write the surface target.
    pub writes_surface: bool,
    /// `[material] surface_albedo`: its solid pipelines also write the albedo target.
    pub writes_albedo: bool,
    /// `[material] translucent_surface`: its translucent pipelines also write the translucent
    /// surface target.
    pub writes_translucent_surface: bool,
    /// `[material] reads`: none without.
    pub(super) kept: Option<StageReads>,
}

/// The surface target (the post stage's `scene_surface`): the bits of four floats, x the normal
/// (two snorm16 in its bits), y smoothness, z the pack's data, w the fragment's depth. Stored
/// as unsigned integers, not `Rgba32Float`: RGBA32UI is colour-renderable on every backend,
/// where OpenGL (GLES 3 semantics) refuses RGBA32F as a render attachment, and integers keep
/// the packed normal's bits exact.
pub const SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Uint;

/// The albedo target (the post stage's `scene_albedo`), `[material] surface_albedo`'s: 64 bits,
/// x the albedo's rgb and vanilla's ambient occlusion, y block and sky light, 0 and 255 (present).
/// Unsigned integers for the same reason as `SURFACE_FORMAT`, and 4x MSAA on `Rg32Uint` isn't
/// guaranteed across devices, so the terrain draws single-sampled under the key.
pub const ALBEDO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Uint;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SurfaceTargets {
    pub material: bool,
    pub albedo: bool,
    /// `[material] translucent_surface`: the translucent pipelines write a second surface target
    /// too, of the same layout as the solid one.
    pub translucent: bool,
}

pub fn writes_surface(source: &str, targets: SurfaceTargets) -> bool {
    horizon_shader_api::stages::calls_set_surface(source) || targets.material || targets.albedo
}

include!("native_material/wgsl.rs");
include!("native_material/pipelines.rs");

impl super::native_pack::NativePack {
    /// The material stage's terrain layers; none without one.
    pub fn terrain_layers(&self) -> Option<TerrainLayers<'_>> {
        let m = self.material.as_ref()?;
        // Against the ray scene where the material traces, else the frame's own group 3.
        let (pipelines, frame) = self.terrain()?;
        let plain = pipelines.plain.as_ref().filter(|_| !self.prepass.on());
        Some(TerrainLayers {
            solid: plain.map_or(&pipelines.solid, |p| &p.solid),
            translucent: &pipelines.translucent,
            flat: plain.map_or(pipelines.flat.as_ref(), |p| p.flat.as_ref()),
            mesh: pipelines.mesh.as_ref().map(|mesh| {
                let plain = mesh.plain.as_ref().filter(|_| !self.prepass.on());
                super::external::MeshLayers {
                    solid: plain.unwrap_or(&mesh.solid),
                    depth: mesh.depth.as_ref().filter(|_| plain.is_none()),
                    uses_prepass: mesh.uses_prepass && plain.is_none(),
                }
            }),
            displaced: (pipelines.displaced.as_ref()).filter(|_| self.displacement.is_some()),
            msaa: plain.map_or(pipelines.msaa.as_ref(), |p| p.msaa.as_ref()),
            depth: (pipelines.depth.as_ref().filter(|_| plain.is_none())).map(|d| {
                super::external::SolidDepth {
                    solid: &d.solid,
                    flat: d.flat.as_ref(),
                    msaa: d.msaa.as_ref(),
                }
            }),
            surface: m.writes_surface.then_some(&self.frame.surface_view),
            albedo: m.writes_albedo.then_some(&self.frame.albedo_view),
            translucent_surface: m
                .writes_translucent_surface
                .then_some(&self.frame.translucent_surface_view),
            reads_opaque: self.frame.reads_opaque,
            frame,
        })
    }

    /// Writes out the solid quads of the sections `[displacement]` reaches and picks this
    /// frame's grid (none on the title screen, where the renderer hands over no sections).
    pub fn prepare_displacement<'s>(
        &mut self,
        prepare: DisplacementPrepare<'_, impl Iterator<Item = Near<'s>>>,
    ) {
        let Some(d) = &mut self.displacement else {
            return;
        };
        let near: smallvec::SmallVec<[Near<'_>; MAX_SECTIONS]> = prepare
            .sections
            .filter(|n| {
                let o = glam::Vec3::from(n.origin);
                let closest = glam::Vec3::ZERO.clamp(o, o + 16.0);
                closest.length() < d.distance
            })
            .collect();
        let DisplacementPrepare {
            device,
            queue,
            encoder,
            view_proj,
            ..
        } = prepare;
        d.prepare(device, queue, encoder, &near, view_proj);
    }

    /// `[displacement]`'s grid, drawn by `layers`' displaced layer; none without either.
    pub fn displaced_grid<'a>(&'a self, layers: TerrainLayers<'a>) -> Option<DisplacedGrid<'a>> {
        Some(DisplacedGrid {
            displacement: self.displacement.as_ref()?,
            pipeline: layers.displaced?,
            layers,
        })
    }
}

/// `[displacement]`'s grid of the solid terrain near the camera and the layer that draws it
/// (`NativePack::displaced_grid`).
#[derive(Clone, Copy)]
pub struct DisplacedGrid<'a> {
    displacement: &'a Displacement,
    pipeline: &'a wgpu::RenderPipeline,
    layers: TerrainLayers<'a>,
}

impl DisplacedGrid<'_> {
    /// Draws the grid over the flat quads it took over, writing its depth, in a terrain pass
    /// with the renderer's group 0 bound.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.layers.bind(pass);
        let d = self.displacement;
        d.draw(pass, &d.view, self.pipeline);
    }
}

/// The terrain shader of a material's composed `source`, for a test's own entry points: no
/// vertex stage, no displacement, no `shaded_tint`, light-source fields or `lit_tint`, and the
/// quads' looks not bound.
#[cfg(test)]
pub(in crate::gfx) fn test_shader(source: &str) -> String {
    let source = source.to_owned() + crate::gfx::looks::NO_LOOK_WGSL;
    shader_source(
        &source,
        &[],
        &[],
        (false, false, false, false, false),
        false,
    )
}

/// The terrain shader of a pack's checked material `stage` for a test's own entry points, its
/// inputs' `shaded_tint`, light-source fields and `lit_tint` as the renderer builds them: no
/// vertex stage, no displacement, a frame of vanilla's gamma, and the quads' looks not bound.
#[cfg(test)]
pub(in crate::gfx) fn stage_test_shader(stage: &CheckedStage) -> String {
    let source = stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL;
    let inputs = (
        false,
        false,
        stage.shaded_tint(),
        stage.light_source(),
        stage.lit_tint(),
    );
    shader_source(&source, &[], &[], inputs, false)
}

#[cfg(test)]
/// A material pack's terrain shader, its frame holding linear light where `linear`, with a
/// full-screen `test_vertex`. Its material returns alpha `test_alpha` (0.7 unless set).
pub(super) fn coverage_test_shader(linear: bool) -> String {
    use horizon_shader_api::{MANIFEST, Pack, StageKind, check};
    let manifest = "schema = 1\nid = \"coverage\"\nname = \"Coverage\"\nversion = \"1\"\napi = \"0.2\"\n[material]\nfile = \"material.wgsl\"\n[displacement]\n";
    let material = "override test_alpha: f32 = 0.7;\nfn material(input: MaterialInput) -> Surface { return Surface(vec4<f32>(1.4, 0.3, 0.1, test_alpha)); }\nfn displacement(input: DisplacementInput) -> f32 { return 0.0; }\n";
    let files = [(MANIFEST, manifest), ("material.wgsl", material)]
        .map(|(n, text)| (n.to_owned(), text.as_bytes().to_vec()))
        .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let stage = report
        .stages
        .iter()
        .find(|s| s.kind == StageKind::Material)
        .unwrap();
    shader_source(
        &(stage.source.clone() + crate::gfx::looks::NO_LOOK_WGSL),
        &[],
        &[],
        (false, true, false, false, false),
        linear,
    ) + r#"
override TEST_TIER: u32 = 0u;
override TEST_OVERLAY: u32 = 0u;
@vertex fn test_vertex(@builtin(vertex_index) i: u32) -> HorizonMaterialOut {
    var o: HorizonMaterialOut;
    o.clip = vec4(vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2(0.5);
    o.tint = vec4(1.0);
    o.lightmap = vec3(1.0);
    o.base = vec3(1.0);
    return o;
}
"#
}

#[cfg(test)]
mod tests;
