//! A program's preprocessed GLSL (any version from 110 to 460, compatibility or core) turned
//! into the Vulkan-flavoured GLSL 450 naga reads, then into validated naga modules (spec 1.6,
//! 2.2). The rewrite works on preprocessing tokens and never adds or removes a line of the pack's
//! code, so naga's line numbers map back through the preprocessor to the pack's files.
//!
//! What it does:
//! - Loose uniforms go into one uniform block shared by both stages (`bool` stored as `int`).
//! - Each sampler is split into a texture and a sampler object, combined again where it is used
//!   (`sampler2D(t, s)`), or passed as two arguments to the pack's own functions.
//! - The compatibility built-ins (`gl_Vertex`, `gl_MultiTexCoordN`, `gl_*Matrix`, `ftransform()`,
//!   `gl_FragData`, `gl_FragColor`, `gl_TexCoord`, `texture2D`...) become declarations of ours,
//!   named with the reserved prefix `hz_`; varyings get locations by name across the stages.
//! - The pack's `main` becomes `hz_main`, called by a `main` of ours that sets the inputs and
//!   adapts GL's conventions (spec 5.5): clip y is negated for every target but the window, so
//!   memory rows are GL's rows and `gl_FragCoord` needs no change, and clip z goes from GL's
//!   [-w, w] to [0, w], so stored depth is GL's window depth.
//!
//! Composite-style programs draw one quad from (0,0) to (1,1) with an identity model-view and an
//! orthographic projection onto it, the texture coordinate equal to the position (OQ-6).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use naga::ShaderStage;
use naga::front::glsl::Options;
use naga::valid::{Capabilities, ValidationFlags, Validator};

use crate::Preprocessed;

mod anonymous_structs;
mod array_constructors;
mod atomic_vectors;
mod buffer_bools;
mod buffer_offsets;
mod compute;
mod const_prune;
mod defaults;
mod geometry;
mod image_parameters;
mod integer_bounds;
mod interface_blocks;
mod ordering;
mod reachability;
pub(crate) mod rewrite;
mod scan;
mod varyings;

pub(crate) use compute::translate_compute_dispatch;
pub use geometry::{GeometryInputs, translate_geometry};

use compute::{IntConst, collect_int_consts, eval_int_const};
use scan::Stage;
#[cfg(test)]
use varyings::{struct_parts, varying_parts};

/// What a program's stages need from the game.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interface {
    /// The uniform block at binding 0: its size and each value's name, GLSL type and offset.
    /// Ours come first: `hz_target` (the target's width, height, 1/width, 1/height), and the
    /// fixed-function fog the compatibility `gl_Fog` reads (OQ-28): `hz_fog_color` (vanilla's fog
    /// colour) and `hz_fog` (density, start, end, 1 / (end - start)), then `hz_depth_linear`:
    /// 1 where `shadowtex0`, `shadowtex1`, `shadow` and `watershadow` (x to w) read through a
    /// plain sampler filter linearly, 0 where they take the nearest texel.
    pub uniform_size: u32,
    pub uniforms: Vec<Uniform>,
    /// std140 initial contents; runtime values overwrite their members each frame.
    pub initial_values: Vec<u8>,
    /// Each sampler: texture at `binding`, sampler object at `binding + 1`.
    pub samplers: Vec<Sampler>,
    /// The fragment stage's output locations.
    pub outputs: Vec<u32>,
    /// A gbuffers program reads `DRAW_UNIFORMS`: the block at set 2, binding 0, set per draw.
    pub draw: bool,
    /// Storage images (`colorimg4`...), after the samplers.
    pub images: Vec<Image>,
    /// The SSBOs' bindings in set 4 (`bufferObject.<n>`).
    pub buffers: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub name: String,
    /// `image2D`, `uimage3D`...
    pub ty: String,
    /// The format qualifier (`rgba16f`).
    pub format: String,
    /// `readonly`, `writeonly`, empty for both, or `atomic` for an image an atomic function
    /// uses.
    pub access: String,
    pub binding: u32,
    /// A compute program's copy of image `before` as it was before the dispatch, which its
    /// loads read (see `ordering`).
    pub before: Option<String>,
}

/// A compute program (`deferred4_a.csh`): its module, what it reads and writes, and how many
/// work groups it runs: `workGroups`, or `workGroupsRender` times the target's size over the
/// local size (1, 1 when neither is set).
#[derive(Clone)]
pub struct ComputeProgram {
    pub module: naga::Module,
    pub interface: Interface,
    /// Non-fatal translation diagnostics, located in the authored source.
    pub notes: Vec<Error>,
    pub work_groups: Option<[u32; 3]>,
    pub work_groups_render: [f32; 2],
    /// An indirect request overrides both direct work-group declarations.
    pub indirect: Option<crate::IndirectDispatch>,
}

/// The uniforms a gbuffers program reads per draw (5.3's "D"), in a block of their own
/// (`HzDraw`, std140: four ints, a vec4; 32 bytes) the game sets for each draw.
pub const DRAW_UNIFORMS: [(&str, &str); 5] = [
    ("renderStage", "int"),
    ("entityId", "int"),
    ("blockEntityId", "int"),
    ("currentRenderedItemId", "int"),
    ("entityColor", "vec4"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Uniform {
    pub name: String,
    /// The type the pack declared (`float`, `ivec2`, `mat4`; `bool` is stored as an `int`).
    pub ty: String,
    pub offset: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sampler {
    pub name: String,
    /// The type the pack declared: `sampler2D`, `sampler2DShadow`, `usampler2D`, `sampler3D`...
    pub ty: String,
    pub binding: u32,
}

/// A translation diagnostic at a pack file and line.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub file: String,
    pub line: u32,
    pub message: String,
}

#[derive(Clone)]
pub struct Program {
    pub vertex: naga::Module,
    pub fragment: naga::Module,
    pub interface: Interface,
    /// Non-fatal translation diagnostics, located in the authored source.
    pub notes: Vec<Error>,
}

/// Where the program draws, which decides the conventions of 5.5.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Pack buffers: rows stored as GL stores them.
    Buffers,
    /// The window (`final`).
    Window,
}

/// What a gbuffers-style program's vertex stage reads. The game writes it: it knows its vertex
/// formats, the translator only places it.
#[derive(Clone, Debug, Default)]
pub struct GbuffersInputs {
    /// GLSL declarations: the vertex inputs and any bindings of set 1.
    pub declarations: String,
    /// GLSL statements that set `hz_Vertex`, `hz_Color`, `hz_MultiTexCoord0`,
    /// `hz_MultiTexCoord1` and `hz_Normal` (the compatibility inputs), run first in `main`.
    pub body: String,
    /// Name, implicit GLSL type and value expression for each game vertex attribute.
    /// A pack declaration chooses its own type; a declared attribute not listed reads zero.
    pub attributes: Vec<(&'static str, &'static str, &'static str)>,
    /// GLSL statements run last in `main`, with `gl_Position` in wgpu's clip space.
    pub after: String,
    /// The alpha test applied to output 0 (`gl_FragData[0]`, `gl_FragColor`), the loader's
    /// (3.2 `alphaTest.<program>`): `None` keeps every fragment. With `parts`, solid terrain's.
    pub alpha_test: Option<AlphaTest>,
    /// Solid and cutout terrain in one draw: each quad's fragments get its own part's alpha
    /// test, and `alphaTestRef` reads that test's reference.
    pub parts: Option<Parts>,
    /// The program may read `currentRenderedItemId` without declaring it, as Iris 1.11.7
    /// lets the hand's (observed with probe packs; terrain's may not).
    pub item_id_declared: bool,
    /// The depth test sees the far plane (window depth 1) unless the program writes
    /// `gl_FragDepth`, while `gl_FragCoord.z` stays the geometry's own: the sky shows only where
    /// nothing else drew, and reads its own depth as in Iris 1.11.7.
    pub far_depth: bool,
    /// `normals` and `specular` are bound as paged maps of the atlas `texture` reads
    /// (`horizon-client-render`'s `paged_maps.rs`), not as images of its layout: the program's
    /// texture calls on them read through `hz_pagedTexture`.
    pub paged_maps: bool,
    /// Translucent terrain: a fragment behind the boats' water patches (`horizonWaterMask`, the
    /// patches' depth, 1 where there are none) is discarded, so no water shows inside a hull
    /// (`RenderTypes.waterMask`), while the frame's depth stays the pack's own.
    pub water_mask: bool,
    /// The shadow pass's translucent terrain: a fragment inside a boat's water patch
    /// (`horizonWaterPatch*`, camera-relative boxes) is discarded, so no water casts its light
    /// into a hull. Not with a geometry stage.
    pub water_patches: bool,
    /// When set, the vertex stage keeps only quads whose `(solid) == want_solid` and clips
    /// quads of the other part outside the clip volume (for both plain vertex shaders and
    /// geometry-stage shadow shaders).
    pub part_clip: Option<(String, bool)>,
    /// When set, the program draws only terrain of this render stage
    /// (`MC_RENDER_STAGE_TERRAIN_SOLID` or `MC_RENDER_STAGE_TERRAIN_TRANSLUCENT`): `HzDraw`
    /// uniforms (`renderStage`, `entityId = 0`, `blockEntityId = -1`,
    /// `currentRenderedItemId = -1`, `entityColor = vec4(0.0)`) are emitted as compile-time
    /// constants instead of a set-2 uniform block, and constant-condition branches are pruned.
    pub const_draw_stage: Option<i32>,
}

#[derive(Default)]
struct VertexAttributes {
    implicit: Vec<(&'static str, &'static str, &'static str)>,
    previous_matrices: BTreeSet<&'static str>,
}

impl GbuffersInputs {
    /// Resolve against the original vertex stage, before a geometry program folds it
    /// into the same scope as a second stage with its own globals.
    fn vertex_attributes(&self, vertex: &Stage<'_>) -> VertexAttributes {
        let mut attributes = VertexAttributes::default();
        for &(name, ty, value) in &self.attributes {
            if !vertex.attributes.iter().any(|a| a.0 == name) {
                if vertex.globals.contains(name)
                    || !vertex
                        .tokens
                        .iter()
                        .enumerate()
                        .any(|(i, &t)| t == name && vertex.attribute_reference(i))
                {
                    continue;
                }
                attributes.implicit.push((name, ty, value));
            }
            // `at_velocity` on entities reads the previous view, but on the hand it is zero.
            for matrix in ["gbufferPreviousModelView", "gbufferPreviousProjection"] {
                if uses_name(value, matrix) {
                    attributes.previous_matrices.insert(matrix);
                }
            }
        }
        attributes
    }

    fn attribute_value(&self, name: &str) -> &'static str {
        self.attributes
            .iter()
            .find(|a| a.0 == name)
            .map_or("0", |a| a.2)
    }
}

/// Terrain's two parts drawn in one pass (`GbuffersInputs::parts`).
#[derive(Clone, Debug)]
pub struct Parts {
    /// A GLSL `bool` expression of the vertex's inputs (set by `body`): its quad is solid
    /// terrain, not cutout. All four vertices of a quad agree.
    pub solid: String,
    /// Cutout terrain's alpha test.
    pub cutout_alpha_test: Option<AlphaTest>,
}

/// The sampler of the boats' water patches' depth (`GbuffersInputs::water_mask`).
pub const WATER_MASK: &str = "horizonWaterMask";

/// How many boats' water patches the shadow pass keeps water out of (`GbuffersInputs::water_patches`).
pub const WATER_PATCHES: usize = 16;

/// A fragment stays when its output 0's alpha compares to `reference` as `op` says (a GLSL
/// comparison operator, `true` for GL's `ALWAYS`, `false` for `NEVER`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AlphaTest {
    pub op: &'static str,
    pub reference: f32,
}

impl AlphaTest {
    /// `alphaTest.<program>`'s value: `off`, or a GL comparison and a reference.
    pub fn parse(value: &str) -> Option<Option<Self>> {
        let mut words = value.split_whitespace();
        let func = words.next()?;
        if func == "off" {
            return Some(None);
        }
        let op = match func.trim_start_matches("GL_") {
            "NEVER" => "false",
            "LESS" => "<",
            "EQUAL" => "==",
            "LEQUAL" => "<=",
            "GREATER" => ">",
            "NOTEQUAL" => "!=",
            "GEQUAL" => ">=",
            "ALWAYS" => return Some(None),
            _ => return None,
        };
        let reference = words.next()?.parse().ok()?;
        Some(Some(Self { op, reference }))
    }
}

/// Translates a composite-style program (`composite`, `deferred`, `final`...).
pub fn translate_composite(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
) -> Result<Program, Vec<Error>> {
    translate(vertex, fragment, target, None, false)
}

/// Translates a gbuffers-style program (`gbuffers_terrain`...) drawing the game's geometry
/// described by `inputs`, into `target` (the pack's buffers).
pub fn translate_gbuffers(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
    inputs: &GbuffersInputs,
) -> Result<Program, Vec<Error>> {
    translate(vertex, fragment, target, Some(inputs), false)
}

/// Translates a shadow program (`shadow`, `shadow_water`...) drawing the game's geometry
/// described by `inputs` from the shadow light: its model-view and projection matrices are the
/// shadow camera's (5.2).
pub fn translate_shadow(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    inputs: &GbuffersInputs,
) -> Result<Program, Vec<Error>> {
    translate(vertex, fragment, Target::Buffers, Some(inputs), true)
}

/// The matrices of the compatibility profile in a gbuffers-style program, from the frame's.
const GBUFFERS_MATRICES: &str = "    hz_ModelViewMatrix = gbufferModelView;\n    \
     hz_ProjectionMatrix = gbufferProjection;\n    \
     hz_ModelViewProjectionMatrix = gbufferProjection * gbufferModelView;\n    \
     hz_ModelViewMatrixInverse = gbufferModelViewInverse;\n    \
     hz_ProjectionMatrixInverse = gbufferProjectionInverse;\n    \
     hz_NormalMatrix = mat3(gbufferModelView);\n    \
     mat4 hz_light = mat4(vec4(1.0 / 256.0, 0.0, 0.0, 0.0), vec4(0.0, 1.0 / 256.0, 0.0, 0.0), vec4(0.0, 0.0, 1.0, 0.0), vec4(1.0 / 32.0, 1.0 / 32.0, 0.0, 1.0));\n    \
     hz_TextureMatrix = mat4[8](mat4(1.0), hz_light, hz_light, mat4(1.0), mat4(1.0), mat4(1.0), mat4(1.0), mat4(1.0));\n";

/// `pp` with `declaration` after its leading directives (`#version`, `#extension`...).
/// The declaration's own lines get default origins at the insertion point, so the code
/// and origin lines stay parallel and later lines keep their authored places.
fn with_declaration(pp: &Preprocessed, declaration: &str) -> Preprocessed {
    let mut at = 0;
    for line in pp.code.split_inclusive('\n') {
        let t = line.trim_start();
        if !(t.is_empty() || t.starts_with('#')) {
            break;
        }
        at += line.len();
    }
    let code = format!("{}{declaration}\n{}", &pp.code[..at], &pp.code[at..]);
    let mut lines = pp.lines.clone();
    let at_line = pp.code[..at].matches('\n').count().min(lines.len());
    lines.splice(
        at_line..at_line,
        std::iter::repeat_n(crate::Origin::default(), declaration.split('\n').count()),
    );
    Preprocessed {
        code,
        lines,
        ..pp.clone()
    }
}

/// Whether `code` names `name` (a whole identifier).
pub(crate) fn uses_name(code: &str, name: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    code.match_indices(name)
        .any(|(at, _)| !code[..at].ends_with(ident) && !code[at + name.len()..].starts_with(ident))
}

fn translate(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
    gbuffers: Option<&GbuffersInputs>,
    shadow: bool,
) -> Result<Program, Vec<Error>> {
    let result = translate_once(vertex, fragment, target, gbuffers, shadow);
    // Constant-folded `HzDraw` values (e.g. `entityId = 0`) can make dead-branch expressions
    // such as `if (entityId != 0) x = 32 / entityId;` fail GLSL constant evaluation before
    // pruning runs. Fall back to the dynamic `HzDraw` uniform block in that case.
    if result.is_err()
        && let Some(g) = gbuffers
        && !g.item_id_declared
        && g.const_draw_stage.is_some()
    {
        let mut fallback = g.clone();
        fallback.const_draw_stage = None;
        return translate_once(vertex, fragment, target, Some(&fallback), shadow);
    }
    result
}

fn translate_once(
    vertex: &Preprocessed,
    fragment: &Preprocessed,
    target: Target,
    gbuffers: Option<&GbuffersInputs>,
    shadow: bool,
) -> Result<Program, Vec<Error>> {
    let matrices = if shadow {
        GBUFFERS_MATRICES.replace("gbuffer", "shadow")
    } else {
        GBUFFERS_MATRICES.to_owned()
    };
    let ((vertex_offsets, vertex_offset_errors), (fragment_offsets, fragment_offset_errors)) = (
        buffer_offsets::rewrite(vertex),
        buffer_offsets::rewrite(fragment),
    );
    let vertex = vertex_offsets.as_ref().unwrap_or(vertex);
    let fragment = fragment_offsets.as_ref().unwrap_or(fragment);
    let (vertex_flat, fragment_flat) = (
        reachability::prepare(vertex),
        reachability::prepare(fragment),
    );
    let vertex = vertex_flat.as_ref().unwrap_or(vertex);
    let fragment = fragment_flat.as_ref().unwrap_or(fragment);
    // A `bool` member of a storage buffer travels as a `uint` (`buffer_bools`).
    let ((vertex_bools, vertex_bool_errors), (fragment_bools, fragment_bool_errors)) = (
        buffer_bools::rewrite(vertex),
        buffer_bools::rewrite(fragment),
    );
    let vertex = vertex_bools.as_ref().unwrap_or(vertex);
    let fragment = fragment_bools.as_ref().unwrap_or(fragment);
    // The boats' water patches' depth, read by our `main` (`GbuffersInputs::water_mask`).
    let masked = gbuffers
        .filter(|g| g.water_mask)
        .map(|_| with_declaration(fragment, &format!("uniform sampler2D {WATER_MASK};")));
    let fragment = masked.as_ref().unwrap_or(fragment);
    // The boats' water patches (`GbuffersInputs::water_patches`): the vertex's camera-relative
    // place to the fragment, and the patches' boxes.
    let patches = gbuffers.is_some_and(|g| g.water_patches);
    let varying = |pp: &Preprocessed, dir: &str| {
        let old = pp.version.as_ref().is_none_or(|(v, _)| *v < 130);
        format!(
            "{} vec3 horizonPatchPos;",
            if old { "varying" } else { dir }
        )
    };
    let patch_vertex = patches.then(|| with_declaration(vertex, &varying(vertex, "out")));
    let vertex = patch_vertex.as_ref().unwrap_or(vertex);
    let patch_fragment = patches.then(|| {
        let uniforms: String = std::iter::once("uniform int horizonWaterPatchCount;".to_owned())
            .chain((0..2 * WATER_PATCHES).map(|k| format!("uniform vec4 horizonWaterPatch{k};")))
            .collect::<Vec<_>>()
            .join("\n");
        with_declaration(
            fragment,
            &format!("{}\n{uniforms}", varying(fragment, "in")),
        )
    });
    let fragment = patch_fragment.as_ref().unwrap_or(fragment);
    let mut v = Stage::scan(vertex, ShaderStage::Vertex);
    let mut f = Stage::scan(fragment, ShaderStage::Fragment);
    v.gbuffers = gbuffers.is_some();
    f.gbuffers = gbuffers.is_some();
    v.paged_maps = gbuffers.is_some_and(|g| g.paged_maps);
    f.paged_maps = v.paged_maps;
    let mut errors: Vec<Error> = v
        .errors
        .drain(..)
        .chain(f.errors.drain(..))
        .chain(vertex_offset_errors)
        .chain(fragment_offset_errors)
        .chain(vertex_bool_errors)
        .chain(fragment_bool_errors)
        .collect();

    // One uniform block and one set of samplers for both stages.
    let mut uniforms: BTreeMap<String, String> = BTreeMap::new();
    if gbuffers.is_some() {
        for name in [
            "gbufferModelView",
            "gbufferModelViewInverse",
            "gbufferProjection",
            "gbufferProjectionInverse",
        ] {
            uniforms.insert(name.to_owned(), "mat4".to_owned());
            if shadow {
                uniforms.insert(name.replace("gbuffer", "shadow"), "mat4".to_owned());
            }
        }
    }
    let attributes = gbuffers
        .map(|inputs| inputs.vertex_attributes(&v))
        .unwrap_or_default();
    for matrix in attributes.previous_matrices {
        uniforms.insert(matrix.to_owned(), "mat4".to_owned());
    }
    let mut samplers: BTreeMap<String, String> = BTreeMap::new();
    for stage in [&v, &f] {
        for (name, ty, at) in &stage.uniforms {
            if let Some(old) = uniforms.insert(name.clone(), ty.clone())
                && &old != ty
            {
                errors.push(stage.error(
                    *at,
                    &format!("`{name}` is `{old}` in one stage and `{ty}` in the other"),
                ));
            }
        }
        for (name, ty) in &stage.samplers {
            samplers.insert(name.clone(), ty.clone());
        }
    }
    if gbuffers.is_some() {
        // The references use the geometry transform state instead of a second frame slot.
        for name in ["projectionMatrix", "modelViewMatrix"] {
            if uniforms.get(name).is_some_and(|ty| ty == "mat4") {
                uniforms.remove(name);
            }
        }
        // A compatibility-profile stage keeps reading the frame's `normalMatrix`.
        let normal = "normalMatrix";
        if uniforms.get(normal).is_some_and(|ty| ty == "mat3")
            && [&v, &f].into_iter().all(|stage| {
                stage.core_matrix(normal).is_some()
                    || !stage.uniforms.iter().any(|(name, ..)| name == normal)
            })
        {
            uniforms.remove(normal);
        }
        // The fragment stage's own `textureMatrix` keeps its frame slot (it reads zero).
        if !f.uniforms.iter().any(|(n, _, _)| n == "textureMatrix")
            && uniforms.get("textureMatrix").is_some_and(|ty| ty == "mat4")
        {
            uniforms.remove("textureMatrix");
        }
    }
    // Terrain's parts whose alpha tests differ: the vertex stage tells the fragment stage its
    // quad's part (`hz_cutout`, flat), which picks the test and `alphaTestRef`.
    let parts = gbuffers.and_then(|g| {
        let p = g.parts.as_ref()?;
        let tests = [g.alpha_test, p.cutout_alpha_test];
        (tests[0] != tests[1]).then_some((p.solid.as_str(), tests))
    });
    // `alphaTestRef` is the program's alpha test reference: a constant of the program, or
    // with `parts` the quad's part's, set first in each stage's `main`.
    let reference = |t: Option<AlphaTest>| t.map_or(0.0, |t| t.reference);
    let alpha_test_ref = gbuffers
        .filter(|_| uniforms.get("alphaTestRef").is_some_and(|t| t == "float"))
        .map(|g| reference(g.alpha_test));
    let part_ref = parts
        .filter(|_| alpha_test_ref.is_some())
        .map(|(_, [solid, cutout])| {
            format!(
                "    alphaTestRef = hz_cutout == 0u ? {:?} : {:?};\n",
                reference(solid),
                reference(cutout)
            )
        });
    if alpha_test_ref.is_some() {
        uniforms.remove("alphaTestRef");
    }
    // Per-draw values move to their own block; another type than the documented one keeps
    // the frame's block (and reads zero). Terrain-only programs have constant `HzDraw` values,
    // so emit them as GLSL `const` declarations and prune constant-condition branches.
    let mut draw = false;
    let mut const_draw: Vec<(&'static str, &'static str, String)> = Vec::new();
    let const_stage = gbuffers
        .filter(|g| !g.item_id_declared)
        .and_then(|g| g.const_draw_stage);
    if gbuffers.is_some() {
        for (name, ty) in DRAW_UNIFORMS {
            if uniforms.get(name).is_some_and(|t| t == ty) {
                uniforms.remove(name);
                if let Some(stage) = const_stage {
                    let value = match name {
                        "renderStage" => stage.to_string(),
                        "entityId" => "0".to_owned(),
                        "blockEntityId" | "currentRenderedItemId" => "-1".to_owned(),
                        "entityColor" => "vec4(0.0)".to_owned(),
                        _ => unreachable!(),
                    };
                    const_draw.push((name, ty, value));
                } else {
                    draw = true;
                }
            }
        }
        // Where Iris declares `currentRenderedItemId` itself, a program may read it undeclared;
        // `HzDraw` declares it.
        let item = "currentRenderedItemId";
        draw |= gbuffers.is_some_and(|g| g.item_id_declared)
            && !uniforms.contains_key(item)
            && [vertex, fragment]
                .iter()
                .any(|pp| uses_name(&pp.code, item));
    }
    let samplers: Vec<Sampler> = samplers
        .into_iter()
        .enumerate()
        .map(|(i, (name, ty))| Sampler {
            name,
            ty,
            binding: 1 + 2 * i as u32,
        })
        .collect();
    let images = bind_images([&v, &f], samplers.len());

    let varyings::Varyings {
        locations,
        split,
        private,
    } = varyings::assign(&v, &f, &mut errors);

    let geo_part_init = parts.is_some_and(|(solid, _)| solid.is_empty())
        || gbuffers
            .and_then(|g| g.part_clip.as_ref())
            .is_some_and(|(solid, _)| solid.is_empty());

    let header = |stage: &Stage| {
        let mut h = resources(&uniforms, &samplers, &images);
        match (alpha_test_ref, &part_ref) {
            (Some(_), Some(_)) => h.push_str("float alphaTestRef;\n"),
            (Some(reference), None) => {
                writeln!(h, "const float alphaTestRef = {reference:?};").unwrap()
            }
            (None, _) => {}
        }
        if let Some((_, _)) = parts {
            let direction = match stage.kind {
                ShaderStage::Vertex => "out",
                _ => "in",
            };
            writeln!(
                h,
                "layout(location = {}) flat {direction} uint hz_cutout;",
                locations.len()
            )
            .unwrap();
        }
        if stage.kind == ShaderStage::Vertex && geo_part_init {
            h.push_str("void hz_init_part_ref();\n");
        }
        if draw {
            h.push_str(
                "layout(set = 2, binding = 0) uniform HzDraw { int renderStage; int entityId; \
                 int blockEntityId; int currentRenderedItemId; vec4 entityColor; };\n",
            );
        }
        for (name, ty, value) in &const_draw {
            writeln!(h, "const {ty} {name} = {value};").unwrap();
        }
        let direction = if stage.kind == ShaderStage::Vertex {
            "out"
        } else {
            "in"
        };
        for (name, (location, decl)) in &locations {
            writeln!(
                h,
                "layout(location = {location}) {direction} {}",
                decl.replace("@", name)
            )
            .unwrap();
        }
        for (name, (global, _)) in split.iter().filter(|(_, (g, _))| !g.is_empty()) {
            writeln!(h, "{}", global.replace("@", name)).unwrap();
        }
        if stage.kind == ShaderStage::Vertex {
            for decl in &private {
                writeln!(h, "{decl}").unwrap();
            }
        }
        if let (Some(inputs), ShaderStage::Vertex) = (gbuffers, stage.kind) {
            h.push_str(&inputs.declarations);
            h.push('\n');
            for (name, ty, _) in &attributes.implicit {
                writeln!(h, "{ty} {name};").unwrap();
            }
        }
        h.push_str(&stage.prelude());
        h
    };
    let flip = if target == Target::Buffers { "-" } else { "" };
    let fog =
        "    hz_Fog = hz_FogParameters(hz_fog_color, hz_fog.x, hz_fog.y, hz_fog.z, hz_fog.w);\n";
    let mut vertex_main = String::new();
    if geo_part_init {
        vertex_main.push_str("\nvoid hz_init_part_ref() {\n");
        vertex_main.push_str(part_ref.as_deref().unwrap_or_default());
        for name in &v.inits {
            writeln!(vertex_main, "    {name} = hz_init_{name}();").unwrap();
        }
        vertex_main.push_str("}\n");
    }
    vertex_main.push_str("\nvoid main() {\n");
    match gbuffers {
        None => vertex_main.push_str(
            "    vec2 hz_p = hz_quad[gl_VertexIndex];\n    hz_Vertex = vec4(hz_p, 0.0, 1.0);\n    \
             hz_MultiTexCoord0 = hz_Vertex;\n    hz_Color = vec4(1.0);\n    hz_Normal = vec3(0.0, 0.0, 1.0);\n",
        ),
        Some(inputs) => {
            vertex_main.push_str(&matrices);
            vertex_main.push_str(&inputs.body);
        }
    }
    // Reject wrong-part vertices before running pack code or global initializers so distant tiles
    // submitted to split solid/cutout programs cannot execute vertex storage writes on the wrong part.
    if let Some((solid, want_solid)) = gbuffers.and_then(|g| g.part_clip.as_ref())
        && !solid.is_empty()
    {
        writeln!(
            vertex_main,
            "    if (({solid}) != {want_solid}) {{ gl_Position = vec4(2.0, 2.0, 2.0, 1.0); return; }}"
        )
        .unwrap();
    }
    for (name, ty, value) in &attributes.implicit {
        writeln!(vertex_main, "    {name} = {ty}({value});").unwrap();
    }
    if let Some((solid, _)) = parts
        && !solid.is_empty()
    {
        writeln!(vertex_main, "    hz_cutout = ({solid}) ? 0u : 1u;").unwrap();
        vertex_main.push_str(part_ref.as_deref().unwrap_or_default());
    }
    for (name, value, ty) in &v.attributes {
        if let Some(inputs) = gbuffers {
            let given = inputs.attribute_value(name);
            writeln!(vertex_main, "    {name} = {ty}({given});").unwrap();
        } else {
            writeln!(vertex_main, "    {name} = {value};").unwrap();
        }
    }
    vertex_main.push_str(fog);
    if !geo_part_init {
        for name in &v.inits {
            writeln!(vertex_main, "    {name} = hz_init_{name}();").unwrap();
        }
    }
    vertex_main.push_str("    hz_main();\n");
    if patches {
        vertex_main.push_str("    horizonPatchPos = hz_Vertex.xyz;\n");
    }
    // A struct's own declaration is the pack's: only a stage that declares it copies it.
    let declared = |list: &[scan::Var], name: &str, global: &str| {
        !global.is_empty() || list.iter().any(|var| var.name == name)
    };
    for (name, (global, copies)) in &split {
        if !declared(&v.outs, name, global) {
            continue;
        }
        for (part, access) in copies {
            writeln!(vertex_main, "    {part} = {name}{access};").unwrap();
        }
    }
    write!(
        vertex_main,
        "    gl_Position = vec4(gl_Position.x, {flip}gl_Position.y, (gl_Position.z + gl_Position.w) * 0.5, gl_Position.w);\n{}}}\n",
        gbuffers.map_or("", |g| &g.after),
    )
    .unwrap();
    let mut fragment_main = String::from("\nvoid main() {\n");
    if gbuffers.is_some() {
        fragment_main.push_str(&matrices);
    }
    fragment_main.push_str(part_ref.as_deref().unwrap_or_default());
    fragment_main.push_str(fog);
    if f.frag_coord {
        fragment_main.push_str(match target {
            Target::Window => "    hz_FragCoord = vec4(gl_FragCoord.x, hz_target.y - gl_FragCoord.y, gl_FragCoord.zw);\n",
            Target::Buffers => "    hz_FragCoord = gl_FragCoord;\n",
        });
    }
    for (name, (global, copies)) in &split {
        if !declared(&f.ins, name, global) {
            continue;
        }
        for (part, access) in copies {
            writeln!(fragment_main, "    {name}{access} = {part};").unwrap();
        }
    }
    for name in &f.inits {
        writeln!(fragment_main, "    {name} = hz_init_{name}();").unwrap();
    }
    if gbuffers.is_some_and(|g| g.far_depth) {
        fragment_main.push_str("    gl_FragDepth = 1.0;\n");
    }
    // Inside a boat's water patch (`GbuffersInputs::water_patches`): each box is a corner and
    // its y range, then its two horizontal edges; water there, a little below and above (waves),
    // casts nothing. Direct unrolled checks avoid local array allocations and spilling (#14782).
    if patches {
        fragment_main.push_str("    if (horizonWaterPatchCount > 0) {\n        vec2 hz_p = horizonPatchPos.xz;\n        float hz_y = horizonPatchPos.y;\n");
        for k in 0..WATER_PATCHES {
            let (a, b) = (2 * k, 2 * k + 1);
            let prefix = if k == 0 {
                String::new()
            } else {
                format!("if (horizonWaterPatchCount > {k}) ")
            };
            writeln!(
                fragment_main,
                "        {prefix}{{\n            \
                 vec2 hz_d = hz_p - horizonWaterPatch{a}.xy;\n            \
                 float hz_s = dot(hz_d, horizonWaterPatch{b}.xy) / max(dot(horizonWaterPatch{b}.xy, horizonWaterPatch{b}.xy), 1e-6);\n            \
                 float hz_t = dot(hz_d, horizonWaterPatch{b}.zw) / max(dot(horizonWaterPatch{b}.zw, horizonWaterPatch{b}.zw), 1e-6);\n            \
                 if (hz_s >= 0.0 && hz_s <= 1.0 && hz_t >= 0.0 && hz_t <= 1.0\n                \
                 && hz_y >= horizonWaterPatch{a}.z - 0.5 && hz_y <= horizonWaterPatch{a}.w + 0.25) {{ discard; }}\n        }}"
            )
            .unwrap();
        }
        fragment_main.push_str("    }\n");
    }
    // Behind a boat's water patch, within 3% of its distance (the water's surface lies at the
    // patch, and packs wave it): no water there. Depth 1 is no patch.
    if gbuffers.is_some_and(|g| g.water_mask) {
        writeln!(
            fragment_main,
            "    float hz_mask = texelFetch(sampler2D({WATER_MASK}, hz_s_{WATER_MASK}), ivec2(gl_FragCoord.xy), 0).r;\n    \
             if (textureSize(sampler2D({WATER_MASK}, hz_s_{WATER_MASK}), 0).x > 1 && hz_mask < 1.0\n        \
             && gl_FragCoord.z > hz_mask - 0.03 * (1.0 - hz_mask)) {{ discard; }}"
        )
        .unwrap();
    }
    fragment_main.push_str("    hz_main();\n");
    for copy in &f.out_copies {
        writeln!(fragment_main, "    {copy}").unwrap();
    }
    // With `out` variables the pack tests alpha itself.
    if let Some(g) = gbuffers
        && f.outputs.contains(&0)
        && !f.frag_outs.iter().any(|(n, _)| *n == 0)
    {
        match parts {
            Some((_, [solid, cutout])) => writeln!(
                fragment_main,
                "    if (hz_cutout == 0u) {{\n    {}    }} else {{\n    {}    }}",
                alpha_test(solid),
                alpha_test(cutout)
            )
            .unwrap(),
            None => fragment_main.push_str(&alpha_test(g.alpha_test)),
        }
    }
    fragment_main.push_str("}\n");

    let v_text = format!(
        "{}{}{vertex_main}",
        header(&v),
        v.rewrite(&samplers, &uniforms)
    );
    let f_text = format!(
        "{}{}{fragment_main}",
        header(&f),
        f.rewrite(&samplers, &uniforms)
    );
    if !errors.is_empty() {
        return Err(errors);
    }
    let vertex_module = compile(&v, &v_text, header(&v).lines().count());
    let fragment_module = compile(&f, &f_text, header(&f).lines().count());
    let (mut vertex, mut fragment) = match (vertex_module, fragment_module) {
        (Ok(v), Ok(f)) => (v, f),
        (a, b) => return Err(a.err().into_iter().chain(b.err()).flatten().collect()),
    };
    let (initial_values, notes) = defaults::merge([(&v, &vertex), (&f, &fragment)])?;
    let (uniform_size, offsets) = block_layout(&fragment);
    if !const_draw.is_empty() {
        const_prune::prune(&mut vertex);
        const_prune::prune(&mut fragment);
    }
    let uniforms = reflected_uniforms(offsets, &uniforms);
    let outputs = f.outputs.iter().copied().collect();
    let mut images = images;
    mark_atomic(&vertex, &mut images);
    mark_atomic(&fragment, &mut images);
    Ok(Program {
        notes,
        interface: Interface {
            uniform_size,
            initial_values,
            uniforms,
            samplers,
            outputs,
            draw,
            images,
            buffers: v.buffers.union(&f.buffers).copied().collect(),
        },
        vertex,
        fragment,
    })
}

/// GLSL: `test` applied to output 0, a statement of `main`.
fn alpha_test(test: Option<AlphaTest>) -> String {
    match test {
        None => String::new(),
        Some(AlphaTest { op: "false", .. }) => "    discard;\n".to_owned(),
        Some(AlphaTest { op, reference }) => {
            format!("    if (!(hz_out0.a {op} {reference:?})) {{ discard; }}\n")
        }
    }
}

/// Images an atomic function uses (naga gave them atomic access) are bound for atomics.
fn mark_atomic(module: &naga::Module, images: &mut [Image]) {
    for (_, g) in module.global_variables.iter() {
        let naga::TypeInner::Image {
            class: naga::ImageClass::Storage { access, .. },
            ..
        } = module.types[g.ty].inner
        else {
            continue;
        };
        if let Some(b) = &g.binding
            && access.contains(naga::StorageAccess::ATOMIC)
            && let Some(i) = images.iter_mut().find(|i| i.binding == b.binding)
        {
            i.access = "atomic".into();
        }
    }
}

/// The images of `stages`, by name, bound after `samplers` samplers.
fn bind_images(stages: [&Stage; 2], samplers: usize) -> Vec<Image> {
    let mut images: BTreeMap<String, scan::ImageDecl> = BTreeMap::new();
    for stage in stages {
        for i in &stage.images {
            images.entry(i.name.clone()).or_insert_with(|| i.clone());
        }
    }
    images
        .into_values()
        .enumerate()
        .map(|(k, i)| Image {
            name: i.name,
            ty: i.ty,
            format: i.format,
            access: i.access,
            binding: 1 + 2 * samplers as u32 + k as u32,
            before: None,
        })
        .collect()
}

/// `#version 450`, the uniform block at binding 0, each sampler as a texture and a sampler
/// object, and the images.
fn resources(
    uniforms: &BTreeMap<String, String>,
    samplers: &[Sampler],
    images: &[Image],
) -> String {
    let mut h = String::from("#version 450\n");
    h.push_str("layout(set = 0, binding = 0) uniform HzUniforms { vec4 hz_target; vec4 hz_fog_color; vec4 hz_fog; vec4 hz_depth_linear;");
    for (name, ty) in uniforms {
        match ty.as_str() {
            "bool" => write!(h, " int hz_bool_{name};"),
            _ => match ty.split_once('[') {
                Some((base, size)) => write!(h, " {base} {name}[{size};"),
                None => write!(h, " {ty} {name};"),
            },
        }
        .unwrap();
    }
    h.push_str(" };\n");
    for s in samplers {
        let (texture, sampler) = split_sampler(&s.ty);
        writeln!(
            h,
            "layout(set = 0, binding = {}) uniform {texture} {}; layout(set = 0, binding = {}) uniform {sampler} hz_s_{};",
            s.binding, s.name, s.binding + 1, s.name
        )
        .unwrap();
    }
    for i in images {
        writeln!(
            h,
            "layout(set = 0, binding = {}, {}) uniform {} {} {};",
            i.binding, i.format, i.access, i.ty, i.name
        )
        .unwrap();
    }
    h
}

/// Translates a compute program (`.csh`).
pub fn translate_compute(compute: &Preprocessed) -> Result<ComputeProgram, Vec<Error>> {
    translate_compute_dispatch(compute, None)
}

/// The most work groups wgpu dispatches along one dimension (WebGPU's
/// `maxComputeWorkgroupsPerDimension`, which wgpu's Metal backend reports too).
pub const MAX_WORK_GROUPS_PER_DIMENSION: u32 = 65_535;

/// `sampler2DShadow` → (`texture2D`, `samplerShadow`); `isampler3D` → (`itexture3D`, `sampler`).
pub(super) fn split_sampler(ty: &str) -> (String, &'static str) {
    let shadow = ty.ends_with("Shadow");
    let base = ty
        .trim_end_matches("Shadow")
        .replacen("sampler", "texture", 1);
    (base, if shadow { "samplerShadow" } else { "sampler" })
}

/// Parses and validates one stage; errors at the pack's files and lines. Both recurse per level
/// of the stage's nesting, so both run on the stack sized for it (`crate::on_glsl_stack`).
fn compile(stage: &Stage, text: &str, header_lines: usize) -> Result<naga::Module, Vec<Error>> {
    crate::on_glsl_stack(|| compile_here(stage, text, header_lines)).unwrap_or_else(|message| {
        Err(vec![Error {
            file: stage.pp.files.first().cloned().unwrap_or_default(),
            line: 1,
            message,
        }])
    })
}

fn compile_here(
    stage: &Stage,
    text: &str,
    header_lines: usize,
) -> Result<naga::Module, Vec<Error>> {
    let specialized = image_parameters::rewrite(text).map_err(|message| {
        vec![Error {
            file: stage.pp.files.first().cloned().unwrap_or_default(),
            line: 1,
            message,
        }]
    })?;
    let bounded = integer_bounds::rewrite(&array_constructors::rewrite(&specialized));
    let text = bounded.as_str();
    let at = |text: &str, span: naga::Span, message: String| {
        let start = span.to_range().map_or(0, |r| r.start);
        let line = text[..start.min(text.len())].matches('\n').count();
        match line
            .checked_sub(header_lines)
            .and_then(|l| stage.pp.lines.get(l))
        {
            Some(o) => Error {
                file: stage
                    .pp
                    .files
                    .get(o.file as usize)
                    .cloned()
                    .unwrap_or_default(),
                line: o.line,
                message,
            },
            None => Error {
                file: "<horizon>".into(),
                line: line as u32 + 1,
                message,
            },
        }
    };
    let parse = |text: &str| {
        crate::parse_glsl(&Options::from(stage.kind), text).map_err(|e| {
            e.errors
                .into_iter()
                .map(|e| at(text, e.meta, e.kind.to_string()))
                .collect::<Vec<_>>()
        })
    };
    // naga's frontend refuses a few things GL takes: a scalar's swizzle (`f.x`, GLSL 4.20), a
    // matrix column's component written to (`m[1].y =`) and `min`/`max`/`clamp` of a `uint` and
    // integer literals, and a function prototype declared again. Each refusal is rewritten where
    // naga points, and the source parsed again.
    let mut text = std::borrow::Cow::Borrowed(text);
    let mut tries = 0;
    let mut module = loop {
        tries += 1;
        match crate::parse_glsl(&Options::from(stage.kind), &text) {
            Ok(m) => break m,
            Err(e) => match e.errors.iter().find_map(|e| {
                scalar_swizzle(&text, e)
                    .or_else(|| unsigned_literals(&text, e))
                    .or_else(|| repeated_prototype(&text, e))
            }) {
                Some(fixed) if tries < 256 => text = fixed.into(),
                _ => return parse(&text),
            },
        }
    };
    end_returns_give_zero(&mut module);
    lengths_of_loaded_arrays(&mut module);
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .subgroup_operations(naga::valid::SubgroupOperationSet::all())
        .subgroup_stages(naga::valid::ShaderStages::all())
        .validate(&module)
        .map_err(|e| {
            let span = e.spans().next().map_or(naga::Span::default(), |(s, _)| *s);
            // The validator nests its reasons: say them all.
            let inner = e.into_inner();
            let mut message = inner.to_string();
            let mut source = std::error::Error::source(&inner);
            while let Some(s) = source {
                write!(message, ": {s}").unwrap();
                source = s.source();
            }
            vec![at(&text, span, message)]
        })?;
    Ok(module)
}

/// `block.member.length()` of a buffer block's runtime-sized array: naga's frontend loads the
/// array and takes the length of the loaded value, which its validator refuses, since a
/// runtime-sized array can't be loaded. The length is taken of the array's pointer instead. The
/// load's slot becomes that length, and the old length expression a plain conversion of it, so
/// every handle and emitted range stays as it was.
fn lengths_of_loaded_arrays(module: &mut naga::Module) {
    use naga::Expression as E;
    let functions = module.functions.iter_mut().map(|(_, f)| f);
    for f in functions.chain(module.entry_points.iter_mut().map(|e| &mut e.function)) {
        let loads: Vec<_> = f
            .expressions
            .iter()
            .filter_map(|(at, e)| match *e {
                E::ArrayLength(loaded) => match f.expressions[loaded] {
                    E::Load { pointer } => Some((at, loaded, pointer)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        for (at, loaded, pointer) in loads {
            f.expressions[loaded] = E::ArrayLength(pointer);
            f.expressions[at] = E::As {
                expr: loaded,
                target: naga::Scalar::U32,
            };
        }
    }
}

/// GLSL lets a function that returns a value reach its end without a `return`: what it returns
/// then is undefined (GLSL 4.60, 6.1). naga's frontend ends every body that can reach its end
/// with a `return` of no value, which its validator refuses in such a function; those returns
/// give the result type's zero instead.
fn end_returns_give_zero(module: &mut naga::Module) {
    fn fill(block: &mut naga::Block, zero: &mut dyn FnMut() -> naga::Handle<naga::Expression>) {
        // The ends naga's frontend gives a `return` to (`naga::proc::ensure_block_returns`).
        match block.last_mut() {
            Some(naga::Statement::Block(b)) => fill(b, zero),
            Some(naga::Statement::If { accept, reject, .. }) => {
                fill(accept, zero);
                fill(reject, zero);
            }
            Some(naga::Statement::Switch { cases, .. }) => {
                for case in cases.iter_mut().filter(|c| !c.fall_through) {
                    fill(&mut case.body, zero);
                }
            }
            Some(naga::Statement::Return { value }) if value.is_none() => *value = Some(zero()),
            _ => {}
        }
    }
    for (_, f) in module.functions.iter_mut() {
        let Some(ty) = f.result.as_ref().map(|r| r.ty) else {
            continue;
        };
        let (body, expressions) = (&mut f.body, &mut f.expressions);
        let mut made = None;
        fill(body, &mut || {
            *made.get_or_insert_with(|| {
                expressions.append(naga::Expression::ZeroValue(ty), naga::Span::default())
            })
        });
    }
}

/// `text` without the scalar swizzle naga's frontend refused (`e`, GLSL 4.20's `f.x`, `f.xx`): one
/// component dropped, more a vector constructor of the scalar.
fn scalar_swizzle(text: &str, e: &naga::front::glsl::Error) -> Option<String> {
    if !e
        .kind
        .to_string()
        .starts_with("Can't lookup field on this type")
    {
        return None;
    }
    let r = e.meta.to_range()?;
    let field = text.get(r.clone())?.strip_prefix('.')?;
    let one = |c: char| field.chars().all(|f| f == c);
    let indexed = text[..r.start].trim_end().ends_with(']');
    let component = field.len() == 1 && "xyzwrgbastpq".contains(field);
    if field.is_empty()
        || field.len() > 4
        || !(one('x') || one('r') || one('s') || indexed && component)
    {
        return None;
    }
    let mut out = text.to_owned();
    if field.len() == 1 && indexed {
        // A matrix column's component, written to: `m[1].y` as `m[1][1]`.
        let k = "xyzwrgbastpq".find(field).map(|k| k % 4)?;
        out.replace_range(r, &format!("[{k}]"));
    } else if field.len() == 1 {
        out.replace_range(r, "");
    } else {
        let start = expression_start(text, r.start)?;
        out.replace_range(r, ")");
        out.insert_str(start, &format!("vec{}(", field.len()));
    }
    Some(out)
}

/// `text` with the integer literals of the `min`/`max`/`clamp` call naga found ambiguous (`e`)
/// made unsigned: with a `uint` beside them GL takes the `uint` overload.
fn unsigned_literals(text: &str, e: &naga::front::glsl::Error) -> Option<String> {
    let kind = e.kind.to_string();
    let f = kind
        .strip_prefix("Ambiguous best function for '")?
        .trim_end_matches('\'');
    if !matches!(f, "min" | "max" | "clamp") {
        return None;
    }
    let r = e.meta.to_range()?;
    let call = text.get(r.clone())?;
    let b = call.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.';
    let mut out = String::with_capacity(call.len() + 8);
    let mut i = 0;
    let mut changed = false;
    while i < b.len() {
        if b[i].is_ascii_digit() && (i == 0 || !word(b[i - 1])) {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            out.push_str(&call[start..i]);
            if i == b.len() || !(word(b[i])) {
                out.push('u');
                changed = true;
            }
            continue;
        }
        out.push(b[i] as char);
        i += 1;
    }
    changed.then(|| format!("{}{out}{}", &text[..r.start], &text[r.end..]))
}

/// `text` without the function prototype naga's frontend refused as declared before (`e`): GLSL
/// lets a function be declared again (packs include the same helper's prototype from two
/// files). The prototype and its `;` turn to spaces, keeping lines where they are; one with
/// qualifiers before its type (naga's span starts at the type) is left alone.
fn repeated_prototype(text: &str, e: &naga::front::glsl::Error) -> Option<String> {
    if e.kind.to_string() != "Prototype already defined" {
        return None;
    }
    let r = e.meta.to_range()?;
    let end = r.end + text.get(r.end..)?.find(';')? + 1;
    if !text.get(r.end..end - 1)?.trim().is_empty() {
        return None;
    }
    let before = text.get(..r.start)?.trim_end();
    let line = &before[before.rfind('\n').map_or(0, |n| n + 1)..];
    let boundary =
        before.is_empty() || before.ends_with([';', '}']) || line.trim_start().starts_with('#');
    if !boundary {
        return None;
    }
    let blank: String = text[r.start..end]
        .chars()
        .map(|c| if c == '\n' { '\n' } else { ' ' })
        .collect();
    Some(format!("{}{blank}{}", &text[..r.start], &text[end..]))
}

/// Where the operand that ends right before byte `end` begins: a name, a call or an index (with
/// what it is of), or a bracketed expression.
fn expression_start(text: &str, end: usize) -> Option<usize> {
    let b = text.as_bytes();
    let mut i = end;
    while i > 0 && b[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    loop {
        match b.get(i.checked_sub(1)?) {
            Some(b')') | Some(b']') => {
                let mut level = 0i32;
                loop {
                    i = i.checked_sub(1)?;
                    match b[i] {
                        b')' | b']' => level += 1,
                        b'(' | b'[' => {
                            level -= 1;
                            if level == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some(c) if c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.' => i -= 1,
            _ => return Some(i),
        }
        if i == 0 {
            return Some(0);
        }
    }
}

fn reflected_uniforms(
    offsets: Vec<(String, u32)>,
    uniforms: &BTreeMap<String, String>,
) -> Vec<Uniform> {
    offsets
        .into_iter()
        .filter_map(|(member, offset)| {
            let name = member
                .strip_prefix("hz_bool_")
                .unwrap_or(&member)
                .to_owned();
            let ty = if name.starts_with("hz_") {
                "vec4".to_owned()
            } else {
                uniforms.get(&name)?.clone()
            };
            Some(Uniform { name, ty, offset })
        })
        .collect()
}

/// The uniform block's size and member offsets, from naga's layout.
fn block_layout(module: &naga::Module) -> (u32, Vec<(String, u32)>) {
    for (_, var) in module.global_variables.iter() {
        let frame = var
            .binding
            .as_ref()
            .is_some_and(|b| b.group == 0 && b.binding == 0);
        if var.space != naga::AddressSpace::Uniform || !frame {
            continue;
        }
        if let naga::TypeInner::Struct { members, span } = &module.types[var.ty].inner {
            let offsets = members
                .iter()
                .filter_map(|m| Some((m.name.clone()?, m.offset)))
                .collect();
            return (*span, offsets);
        }
    }
    (16, vec![("hz_target".into(), 0)])
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod image_parameter_and_mixed_integer_bounds_tests;
