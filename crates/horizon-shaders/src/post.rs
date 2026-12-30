//! The post-processing programs of one dimension, ready for the renderer: `prepare`, `deferred`,
//! `composite` and `final` with their numbered variants, in the order they run (spec 2.1), each
//! preprocessed and translated, with the buffers it writes and the flips that follow it, and the
//! buffer settings their files carry (6.1).
//!
//! Decisions (impl-plan.md):
//! - OQ-12: a dimension's folder (`world0`, `world-1`, `world1`) replaces the base folder for that
//!   dimension when it exists; every stage file is read from it.
//! - OQ-29: a program with a geometry stage is reported and treated as missing.
//! - A program that fails to translate is reported and treated as missing (2.5).
//! - Terrain draws with the first program of its fallback chain that loads (2.3).

use std::collections::BTreeSet;

use crate::config::{self, Config};
use crate::custom::Custom;
use crate::{
    ComputeProgram, eval_condition, preprocess, translate_composite, translate_gbuffers,
    translate_shadow,
};
use crate::{GbuffersInputs, Macros, Pack, Preprocessed, Program, Properties, Target};
use loader::{can_synthetically_split, load_shadow};

/// `indirect.<pass>`: three unsigned work-group counts in a storage buffer (3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndirectDispatch {
    pub buffer: u32,
    pub offset: u64,
}

impl IndirectDispatch {
    fn parse(value: &str) -> Option<Self> {
        let mut words = value.split_whitespace();
        let buffer = words.next()?.parse().ok()?;
        let offset: u64 = words.next()?.parse().ok()?;
        if buffer > 8 || !offset.is_multiple_of(4) || words.next().is_some() {
            return None;
        }
        offset.checked_add(12)?;
        Some(Self { buffer, offset })
    }
}

/// Which group of 2.1 a program belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Compute initialization at load and after target resize.
    Setup,
    /// Composite-style work before shadow rendering.
    Begin,
    Prepare,
    Deferred,
    Composite,
    Final,
    /// A gbuffers program: the game draws its geometry with it, before deferred.
    Gbuffers,
    /// A gbuffers program drawing translucent geometry, after deferred (2.1).
    Translucent,
    /// A shadow program: the game's geometry from the shadow light, into the shadow buffers.
    Shadow,
    /// `shadowcomp`..`shadowcomp99`: composite-style programs over the shadow buffers.
    ShadowComp,
}

impl Group {
    /// Whether the group writes the shadow buffers, where buffer n is shadowcolor n.
    pub fn shadow(self) -> bool {
        matches!(self, Group::Shadow | Group::ShadowComp)
    }
}

/// The samplers whose use turns the shadow pass on (2.5, 6.3).
const SHADOW_SAMPLERS: [&str; 9] = [
    "shadow",
    "watershadow",
    "shadowtex0",
    "shadowtex1",
    "shadowtex0HW",
    "shadowtex1HW",
    "shadowcolor",
    "shadowcolor0",
    "shadowcolor1",
];

/// A blend factor of `blend.<program>` (3.2), as GL names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Factor {
    Zero,
    One,
    SrcColor,
    OneMinusSrcColor,
    DstColor,
    OneMinusDstColor,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstAlpha,
    OneMinusDstAlpha,
    SrcAlphaSaturate,
}

impl Factor {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "ZERO" => Self::Zero,
            "ONE" => Self::One,
            "SRC_COLOR" => Self::SrcColor,
            "ONE_MINUS_SRC_COLOR" => Self::OneMinusSrcColor,
            "DST_COLOR" => Self::DstColor,
            "ONE_MINUS_DST_COLOR" => Self::OneMinusDstColor,
            "SRC_ALPHA" => Self::SrcAlpha,
            "ONE_MINUS_SRC_ALPHA" => Self::OneMinusSrcAlpha,
            "DST_ALPHA" => Self::DstAlpha,
            "ONE_MINUS_DST_ALPHA" => Self::OneMinusDstAlpha,
            "SRC_ALPHA_SATURATE" => Self::SrcAlphaSaturate,
            _ => return None,
        })
    }
}

/// Source and destination factors for colour, then for alpha.
pub type Blend = [Factor; 4];

/// The default blend of translucent geometry (3.2).
pub const TRANSLUCENT_BLEND: Blend = [
    Factor::SrcAlpha,
    Factor::OneMinusSrcAlpha,
    Factor::One,
    Factor::OneMinusSrcAlpha,
];

/// `gbuffers_water` and its fallbacks (2.3).
const WATER: [&str; 5] = [
    "gbuffers_water",
    "gbuffers_terrain",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_terrain` and its fallbacks (2.3).
const TERRAIN: [&str; 4] = [
    "gbuffers_terrain",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_terrain_solid` and its fallbacks (ShaderDoc's "Iris Additional Programs", as
/// #9137 quotes it): solid terrain, the quads over opaque texels.
const TERRAIN_SOLID: [&str; 5] = [
    "gbuffers_terrain_solid",
    "gbuffers_terrain",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_terrain_cutout` and its fallbacks (the same): cutout terrain.
const TERRAIN_CUTOUT: [&str; 5] = [
    "gbuffers_terrain_cutout",
    "gbuffers_terrain",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `shadow_solid` and its fallback (spec 2.4): solid terrain in the shadow pass.
const SHADOW_SOLID: [&str; 2] = ["shadow_solid", "shadow"];

/// `shadow_cutout` and its fallback (spec 2.4): cutout terrain in the shadow pass.
const SHADOW_CUTOUT: [&str; 2] = ["shadow_cutout", "shadow"];

/// `gbuffers_line` and its fallback, as in Iris: lines such as the block outline.
const LINES: [&str; 2] = ["gbuffers_line", "gbuffers_basic"];

/// `gbuffers_skybasic` and its fallback (2.3).
const SKY: [&str; 2] = ["gbuffers_skybasic", "gbuffers_basic"];

/// `gbuffers_skytextured` and its fallbacks (2.3).
const SKY_TEXTURED: [&str; 3] = [
    "gbuffers_skytextured",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_entities` and its fallbacks (2.3).
const ENTITIES: [&str; 4] = [
    "gbuffers_entities",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_block` and its fallbacks (2.3).
const BLOCK: [&str; 5] = [
    "gbuffers_block",
    "gbuffers_terrain",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_clouds` and its fallbacks, as in Iris (its ShaderDoc's gbuffers table): without
/// any of them the game draws its clouds.
const CLOUDS: [&str; 3] = ["gbuffers_clouds", "gbuffers_textured", "gbuffers_basic"];

/// `gbuffers_hand` and its fallbacks (2.3).
const HAND: [&str; 4] = [
    "gbuffers_hand",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_hand_water` and its fallbacks (2.3): translucent held items, after deferred.
const HAND_WATER: [&str; 5] = [
    "gbuffers_hand_water",
    "gbuffers_hand",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_weather` and its fallbacks (2.3).
const WEATHER: [&str; 4] = [
    "gbuffers_weather",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_entities_translucent` and its fallbacks (2.3).
const ENTITIES_TRANSLUCENT: [&str; 5] = [
    "gbuffers_entities_translucent",
    "gbuffers_entities",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// `gbuffers_beaconbeam` and its fallbacks (the shaders.properties reference): beacon and End
/// gateway beams.
const BEACON_BEAM: [&str; 3] = ["gbuffers_beaconbeam", "gbuffers_textured", "gbuffers_basic"];

/// `gbuffers_particles` and its fallbacks (2.3).
const PARTICLES: [&str; 4] = [
    "gbuffers_particles",
    "gbuffers_textured_lit",
    "gbuffers_textured",
    "gbuffers_basic",
];

/// The sun and moon's default blend: added to the sky, and their own alpha replacing the
/// buffer's, as vanilla draws them (`RenderPipelines.CELESTIAL`, `BlendFunction.OVERLAY`). Iris
/// 1.11.7 left the sun's alpha (2.0) in an RGBA32F buffer the sky had written 1.0 to, with a
/// probe pack of ours (#10490).
pub const CELESTIAL_BLEND: Blend = [Factor::SrcAlpha, Factor::One, Factor::One, Factor::Zero];

const GROUPS: [(Group, &str); 6] = [
    (Group::Setup, "setup"),
    (Group::Begin, "begin"),
    (Group::Prepare, "prepare"),
    (Group::Deferred, "deferred"),
    (Group::Composite, "composite"),
    (Group::Final, "final"),
];

/// The stars' blend: added to the sky, their own alpha replacing the buffer's, as vanilla draws
/// them (`RenderPipelines.STARS`, `BlendFunction.OVERLAY`). Iris 1.11.7 drew them so with a probe
/// pack of ours (#10490): colour 0.25 × 0.5 over the disc's 1.0 read 1.125, alpha 0.5.
pub const STARS_BLEND: Blend = [Factor::SrcAlpha, Factor::One, Factor::One, Factor::Zero];

#[derive(Clone)]
pub struct PostProgram {
    /// The program's name (`composite3`).
    pub name: String,
    pub group: Group,
    /// The vertex and fragment stages; `None` for a program of compute stages only.
    pub program: Option<Program>,
    /// colortex buffer of each fragment output location (location n writes `buffers[n]`).
    pub buffers: Vec<u32>,
    /// `flip.<name>.<buffer>`: buffers forced to flip (true) or kept (false) after this program.
    pub flips: Vec<(u32, bool)>,
    /// How the program's output blends into its buffers; `None` writes them.
    pub blend: Option<Blend>,
    /// `gbuffers_skybasic` without a `blend.*` of its own: each part of the sky blends as
    /// vanilla draws it, the disc and the void without blending (`RenderPipelines.SKY`), the stars
    /// with [`STARS_BLEND`] and the sunset fan with `blend`.
    pub vanilla_sky_blends: bool,
    /// `gbuffers_block` (or its fallback) without a `blend.*` of its own: banner patterns blend
    /// with [`TRANSLUCENT_BLEND`] (`RenderPipelines.BANNER_PATTERN`), as Iris keeps a render
    /// type's own blend where a pack doesn't override it. They write no depth either way.
    pub vanilla_translucent_parts: bool,
    /// Per-buffer blend overrides, keyed by colortex index (not output location).
    pub buffer_blends: Vec<(u32, Option<Blend>)>,
    /// Bit n: `colortex<n>MipmapEnabled` in its fragment stage, so buffer n's mip chain is
    /// regenerated right before it (6.1.7; not for gbuffers programs).
    pub mipmaps: u16,
    /// Compute programs that run before this one, in order: `<name>.csh`, then `_a` to `_z`.
    pub compute: Vec<(String, ComputeProgram)>,
    /// A geometry stage folded into the vertex stage (`translate_geometry`): drawn non-indexed,
    /// six vertices per quad, with this many instances. 0 without one.
    pub geometry_triangles: u32,
    /// `scale.<name>`: (scale, offset x, offset y), the part of its buffers a program draws, as
    /// fractions of their size from GL's bottom-left corner; [1, 0, 0] (all of them) without.
    pub scale: [f32; 3],
}

/// `size.buffer.<buffer>`: a size of its own, relative to the render size (floats) or in
/// pixels (integers).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BufferSize {
    Relative([f32; 2]),
    Absolute([u32; 2]),
}

impl BufferSize {
    fn parse(value: &str) -> Option<Self> {
        let words: Vec<&str> = value.split_whitespace().collect();
        let [w, h] = words[..] else {
            return None;
        };
        if w.contains('.') || h.contains('.') {
            let (w, h): (f32, f32) = (w.parse().ok()?, h.parse().ok()?);
            let fine = |f: f32| f.is_finite() && f > 0.0;
            (fine(w) && fine(h)).then_some(Self::Relative([w, h]))
        } else {
            Some(Self::Absolute([w.parse().ok()?, h.parse().ok()?]))
        }
    }

    /// The size for a render size of `render`, at least one pixel and at most
    /// [`BufferSize::MAX`].
    pub fn resolve(self, render: [u32; 2]) -> [u32; 2] {
        let size = match self {
            Self::Relative(s) => [0, 1].map(|k| (render[k] as f32 * s[k]) as u32),
            Self::Absolute(s) => s,
        };
        size.map(|n| n.clamp(1, Self::MAX))
    }

    /// The largest side a buffer may have, the size every device takes for a 2D texture.
    pub const MAX: u32 = 8192;
}

/// `bufferObject.<n>`: an SSBO's size in bytes, or bytes per pixel of the render size scaled.
#[derive(Clone, Debug, PartialEq)]
pub enum BufferObject {
    Bytes(u64),
    PerPixel {
        bytes: u64,
        scale: [f32; 2],
    },
    /// A fixed size with the bytes a file of the pack holds, read on load: the documented
    /// `bufferObject.<n> = <size> <file>` form, the file's path inside `shaders`.
    File {
        bytes: u64,
        path: String,
        data: Vec<u8>,
    },
}

impl BufferObject {
    fn parse(value: &str) -> Option<Self> {
        let words: Vec<&str> = value.split_whitespace().collect();
        let bytes = words.first()?.parse().ok()?;
        match words[..] {
            [_] | [_, "false", ..] => Some(Self::Bytes(bytes)),
            [_, "true", x, y] => Some(Self::PerPixel {
                bytes,
                scale: [x.parse().ok()?, y.parse().ok()?],
            }),
            [_, path] => Some(Self::File {
                bytes,
                path: path.to_owned(),
                data: Vec::new(),
            }),
            _ => None,
        }
    }

    /// The size in bytes for a render size of `render`, at least 16.
    pub fn size(&self, render: [u32; 2]) -> u64 {
        match self {
            Self::Bytes(b) => *b,
            Self::PerPixel { bytes, scale } => {
                let [w, h] = [0, 1].map(|k| (render[k] as f32 * scale[k]) as u64);
                bytes.saturating_mul(w).saturating_mul(h)
            }
            Self::File { bytes, .. } => *bytes,
        }
        .max(16)
    }

    /// The file's path inside `shaders`, when the buffer is initialized from one.
    pub fn file(&self) -> Option<&str> {
        match self {
            Self::File { path, .. } => Some(path),
            _ => None,
        }
    }

    /// The bytes the buffer starts with, when it is initialized from a file.
    pub fn initial_data(&self) -> Option<&[u8]> {
        match self {
            Self::File { data, .. } => Some(data),
            _ => None,
        }
    }
}

/// `image.<name>`: an image of the pack's, read and written as `name`, sampled as `sampler`.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomImage {
    pub name: String,
    pub sampler: Option<String>,
    pub format: crate::Format,
    /// The internal format's GLSL name (`r32i`), for declarations without a format.
    pub qualifier: String,
    /// Relative to the render size (width and height), or in pixels.
    pub size: ImageSize,
    /// Cleared to zero before each frame.
    pub clear: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageSize {
    Relative([f32; 2]),
    Absolute([u32; 2]),
    /// Three sizes: a 3D image, whatever its depth.
    Volume([u32; 3]),
    /// One size in pixels: a 1D image (a lookup table by index).
    Line(u32),
}

impl CustomImage {
    fn parse(name: &str, value: &str) -> Option<Self> {
        let w: Vec<&str> = value.split_whitespace().collect();
        let [sampler, _format, internal, _ty, clear, relative, rest @ ..] = &w[..] else {
            return None;
        };
        let size = match (*relative, rest) {
            ("true", [x, y, ..]) => ImageSize::Relative([x.parse().ok()?, y.parse().ok()?]),
            ("false", [x]) => ImageSize::Line(x.parse().ok()?),
            ("false", [x, y]) => ImageSize::Absolute([x.parse().ok()?, y.parse().ok()?]),
            ("false", [x, y, z]) => {
                ImageSize::Volume([x.parse().ok()?, y.parse().ok()?, z.parse().ok()?])
            }
            _ => return None,
        };
        Some(Self {
            name: name.to_owned(),
            sampler: (*sampler != "none").then(|| sampler.to_string()),
            format: crate::Format::parse(internal)?,
            qualifier: internal.to_ascii_lowercase(),
            size,
            clear: *clear == "true",
        })
    }

    /// Width, height and depth for a render size of `render`.
    pub fn extent(&self, render: [u32; 2]) -> [u32; 3] {
        match self.size {
            ImageSize::Relative(s) => {
                let [w, h] = [0, 1].map(|k| ((render[k] as f32 * s[k]) as u32).max(1));
                [w, h, 1]
            }
            ImageSize::Absolute([w, h]) => [w.max(1), h.max(1), 1],
            ImageSize::Volume(s) => s.map(|n| n.max(1)),
            ImageSize::Line(w) => [w.max(1), 1, 1],
        }
    }

    /// A 1D image (`image1D`), not a 2D one.
    pub fn is_1d(&self) -> bool {
        matches!(self.size, ImageSize::Line(_))
    }

    /// A 3D image (`image3D`), not a 2D one.
    pub fn is_3d(&self) -> bool {
        matches!(self.size, ImageSize::Volume(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShadowCulling {
    On,
    Off,
    Reversed,
}

mod loader;
mod mod_bindings;
pub use mod_bindings::{ModPassSlot, ModPostProgram, ModProgramRequest};

#[derive(Clone)]
pub struct Post {
    /// The folder the programs came from: `""` for `shaders` itself, else `world0`...
    pub folder: String,
    pub programs: Vec<PostProgram>,
    /// The flips of the virtual `deferred_pre` and `composite_pre` (6.1.6).
    pub deferred_pre: Vec<(u32, bool)>,
    pub composite_pre: Vec<(u32, bool)>,
    /// What draws solid and cutout terrain, when the game asked for it and one loads; when
    /// terrain draws in two parts, solid terrain only.
    pub terrain: Option<PostProgram>,
    /// What draws cutout terrain when the game draws terrain in two parts
    /// (`GameInputs::terrain_parts`); `terrain` then draws the solid part. A pack with
    /// `gbuffers_terrain_solid` or `gbuffers_terrain_cutout` and no program for one part has
    /// only the other.
    pub terrain_cutout: Option<PostProgram>,
    /// What draws translucent terrain (water, stained glass) after deferred.
    pub water: Option<PostProgram>,
    /// What draws the sky (disc, sunset, stars, void) before terrain.
    pub sky: Option<PostProgram>,
    /// What draws the sun and moon, between the sunset and the stars.
    pub sky_textured: Option<PostProgram>,
    /// Independent requests for the sky disc, stars, sun and moon geometry.
    pub sky_visibility: crate::SkyVisibility,
    /// What draws entities, after terrain.
    pub entities: Option<PostProgram>,
    /// What draws block entities, after terrain.
    pub block: Option<PostProgram>,
    /// An authored translucent block variant; absent or failed keeps the ordinary block path.
    pub block_translucent: Option<PostProgram>,
    /// What draws translucent entities (name tags, shadows), after the others.
    pub entities_translucent: Option<PostProgram>,
    /// What draws particles.
    pub particles: Option<PostProgram>,
    /// The translucent particle variant for explicit mixed ordering, when it loads.
    pub particles_translucent: Option<PostProgram>,
    /// What draws beacon and End gateway beams (after deferred, blended).
    pub beacon_beam: Option<PostProgram>,
    pub damaged_block: Option<PostProgram>,
    /// What draws the game's clouds.
    pub clouds: Option<PostProgram>,
    /// What draws lines (the block outline), with the pack's own transform and look.
    pub lines: Option<PostProgram>,
    /// What draws rain and snow, after deferred. They never write depth, whatever `rain.depth`
    /// says: Iris 1.11.7 left none of either in `depthtex0` (probe packs of ours, #10492).
    pub weather: Option<PostProgram>,
    /// What draws the first-person hand and held items.
    pub hand: Option<PostProgram>,
    /// What draws their translucent parts (stained glass, ice...), after deferred and blended.
    pub hand_water: Option<PostProgram>,
    /// `clouds=off`: no clouds at all, neither the game's nor the pack's program for them.
    pub clouds_off: bool,
    /// Some program reads a shadow buffer, or `shadow.enabled=true`: the shadow pass runs (2.5).
    pub shadow_pass: bool,
    /// When it runs: what draws solid and cutout terrain from the light (`shadow`, or
    /// `shadow_solid` when split), cutout terrain (`shadow_cutout`, when split), and
    /// translucent terrain (`shadow_water` or `shadow`), into the shadow buffers (2.4).
    pub shadow: Option<PostProgram>,
    /// Combined `shadow` without the per-part `hz_cutout` varying, for a GPU whose output limit
    /// refuses `shadow` when the pack already uses every inter-stage output.
    pub shadow_plain: Option<PostProgram>,
    pub shadow_cutout: Option<PostProgram>,
    pub shadow_water: Option<PostProgram>,
    /// `shadow_water` without the boats' water patches (`GbuffersInputs::water_patches`), for a
    /// GPU that refuses it with them: their vertex output is one more than a pack writing as
    /// many as the GPU takes has room for. The water's light then shows in the boats, as before
    /// the patches, and the rest of the shadow pass stays.
    pub shadow_water_plain: Option<PostProgram>,
    /// What draws entities (`shadow_entities` or `shadow`) and block entities (`shadow_block` or
    /// `shadow`) from the light, unless `shadowEntities`/`shadowBlockEntities` is false.
    pub shadow_entities: Option<PostProgram>,
    pub shadow_block: Option<PostProgram>,
    /// `shadowEntities=false` with `shadowPlayer=true`: of the entities, only the player casts.
    pub shadow_only_player: bool,
    /// `shadowBlockEntities=false` with `shadowLightBlockEntities=true`: only block entities
    /// whose block emits light cast.
    pub shadow_only_lit_blocks: bool,
    /// `shadowcomp`..`shadowcomp99`, after the shadow pass (2.1).
    pub shadow_comp: Vec<PostProgram>,
    /// Translucent entities draw after deferred (`separateEntityDraws`, 3.2).
    pub translucent_late: bool,
    /// Particles draw after deferred (`particles.ordering`, `particles.before.deferred`, 3.2).
    pub particles_late: bool,
    /// The custom uniforms of `shaders.properties` (3.4).
    pub custom: Custom,
    /// `texture.*`: the textures the pack binds to sampler names.
    pub textures: Vec<crate::CustomTexture>,
    /// `size.buffer.*`, by buffer.
    pub sizes: [Option<BufferSize>; crate::BUFFERS],
    /// The shadowcolor buffers the shadow programs have: 2, or all 8 when the pack names the
    /// `HIGHER_SHADOWCOLOR` feature (`iris.features.required` or `.optional`).
    pub shadow_colors: usize,
    /// Required independent attachment blending (spec 3.2); the renderer checks its adapter.
    pub per_buffer_blending_required: bool,
    /// `bufferObject.*`, by binding.
    pub buffer_objects: std::collections::BTreeMap<u32, BufferObject>,
    /// `image.*`.
    pub images: Vec<CustomImage>,
    /// `shadow.culling`: `false` draws everything within the shadow distance, every face, not
    /// only what casts a shadow into view; `reversed` within `voxelDistance` of the player.
    pub shadow_culling: ShadowCulling,
    pub config: Config,
    /// Programs skipped and why, as `program: message` or `file:line: message`.
    pub notes: Vec<String>,
    /// Resolved pack programs for mod-registered `RenderPipeline`s with `PackBinding`.
    pub mod_programs: Vec<ModPostProgram>,
    /// Auxiliary depth samplers declared by mods: `(sampler_name, depth_target_id)`.
    pub mod_depth_samplers: Vec<(String, String)>,
    /// Previous-frame uniform mappings declared by mods: `(previous_name, current_name)`.
    pub mod_uniform_previous: Vec<(String, String)>,
}

impl Post {
    /// Every program that loaded: the passes', what draws the game's geometry, the shadow
    /// pass's and its composites, and any mod-bound pack programs.
    pub fn every_program(&self) -> impl Iterator<Item = &PostProgram> {
        let draws = [
            &self.terrain,
            &self.terrain_cutout,
            &self.water,
            &self.sky,
            &self.sky_textured,
            &self.entities,
            &self.block,
            &self.block_translucent,
            &self.entities_translucent,
            &self.particles,
            &self.particles_translucent,
            &self.beacon_beam,
            &self.damaged_block,
            &self.clouds,
            &self.lines,
            &self.weather,
            &self.hand,
            &self.hand_water,
            &self.shadow,
            &self.shadow_plain,
            &self.shadow_cutout,
            &self.shadow_water,
            &self.shadow_water_plain,
            &self.shadow_entities,
            &self.shadow_block,
        ];
        self.programs
            .iter()
            .chain(draws.into_iter().flatten())
            .chain(&self.shadow_comp)
            .chain(self.mod_programs.iter().map(|m| &m.program))
    }

    /// The fewest bytes each storage buffer (`bufferObject.<n>`, set 4) needs for every stage
    /// that binds it: its block's size as the stage lays it out (std430). OpenGL binds a smaller buffer and leaves what lies
    /// past its end undefined; wgpu refuses to draw or dispatch with one.
    pub fn buffer_minimums(&self) -> std::collections::BTreeMap<u32, u64> {
        let mut sizes = std::collections::BTreeMap::new();
        for p in self.every_program() {
            let stages = p.program.iter().flat_map(|s| [&s.vertex, &s.fragment]);
            for module in stages.chain(p.compute.iter().map(|(_, c)| &c.module)) {
                for (_, var) in module.global_variables.iter() {
                    if let (naga::AddressSpace::Storage { .. }, Some(b)) = (var.space, &var.binding)
                        && b.group == 4
                    {
                        let size = u64::from(module.types[var.ty].inner.size(module.to_ctx()));
                        let least = sizes.entry(b.binding).or_insert(0);
                        *least = size.max(*least);
                    }
                }
            }
        }
        sizes
    }
}

/// The folder for one of Minecraft's legacy dimension numbers. Named mappings use the
/// corresponding Minecraft identifier; callers with an identifier should use
/// [`dimension_folder_named`] instead.
pub fn dimension_folder(pack: &Pack, id: i32) -> String {
    let name = match id {
        -1 => "minecraft:the_nether",
        1 => "minecraft:the_end",
        0 => "minecraft:overworld",
        _ => "",
    };
    dimension_folder_named(pack, name, id)
}

/// Selects a dimension's program folder. `dimension.properties` mappings take precedence
/// over legacy folders: explicit identifiers beat `*`, and an unmapped identifier uses the
/// base folder. Without that file, preserve the `world<legacy_id>` selection.
pub fn dimension_folder_named(pack: &Pack, id: &str, legacy_id: i32) -> String {
    if let Some(text) = pack.read_text("dimension.properties") {
        let mappings = Properties::parse(&text, &Macros::default());
        let mut fallback = "";
        for entry in &mappings.entries {
            let Some(folder) = entry.key.strip_prefix("dimension.") else {
                continue;
            };
            // A folder must stay inside shaders/, including on folder-backed packs.
            let Some(path) = crate::pack::normalize(folder).filter(|p| !p.is_empty()) else {
                continue;
            };
            for name in entry.value.split_whitespace() {
                if name == "*" {
                    fallback = folder;
                } else if name == id
                    || (!name.contains(':') && id.strip_prefix("minecraft:") == Some(name))
                {
                    return path;
                }
            }
        }
        return crate::pack::normalize(fallback).unwrap_or_default();
    }
    let folder = format!("world{legacy_id}");
    if !pack.list(&folder).is_empty() {
        folder
    } else {
        String::new()
    }
}

/// The game's geometry a pack may draw with its gbuffers programs: each kind's vertex inputs,
/// when the game can draw it with a pack.
#[derive(Clone, Debug, Default)]
pub struct GameInputs {
    pub terrain: Option<GbuffersInputs>,
    pub sky: Option<GbuffersInputs>,
    pub celestial: Option<GbuffersInputs>,
    /// Entities and block entities (one vertex format).
    pub entities: Option<GbuffersInputs>,
    /// The clouds' mesh.
    pub clouds: Option<GbuffersInputs>,
    /// Rain and snow.
    pub weather: Option<GbuffersInputs>,
    /// Lines: the block outline.
    pub lines: Option<GbuffersInputs>,
    /// `lines` for a program that reads `gl_VertexID`: it widens the line itself, as vanilla's
    /// rendertype_lines.vsh does by the vertex's number.
    pub lines_widened_by_pack: Option<GbuffersInputs>,
    /// The first-person hand and held items.
    pub hand: Option<GbuffersInputs>,
    /// `terrain`, drawing only its solid quads, then only its cutout ones: given, a pack with
    /// `gbuffers_terrain_solid` or `gbuffers_terrain_cutout` draws terrain in these two parts.
    pub terrain_parts: Option<[GbuffersInputs; 2]>,
    /// `terrain` with both parts in one draw (`GbuffersInputs::parts`): given, a pack drawing
    /// both with one program draws them in one pass.
    pub terrain_one_pass: Option<GbuffersInputs>,
    /// Split a one-pass terrain program (`gbuffers_terrain` without `_solid` or `_cutout`) into
    /// `terrain_parts` whenever solid and cutout terrain have different alpha tests, so solid
    /// terrain's fragment shader carries no cutout `discard` (Apple's tiled GPUs).
    pub split_terrain_parts: bool,
    /// Terrain read vertex by vertex, for a shadow program with a geometry stage.
    pub terrain_geometry: Option<crate::GeometryInputs>,
    /// Entities and block entities read vertex by vertex, for the same.
    pub entity_geometry: Option<crate::GeometryInputs>,
    /// Declarative shader-pack bindings from mod-registered `RenderPipeline`s.
    pub mod_programs: Vec<ModProgramRequest>,
}

/// Loads the post-processing programs of `folder` and, for the geometry `inputs` describes, the
/// gbuffers programs it draws with.
/// The buffer object with its file read, when it has one: the documented
/// `bufferObject.<n> = <size> <file>` form reads the file's bytes from the pack. A file that
/// is not there, or that is bigger than the buffer it fills, is refused with a note.
fn buffer_object_file(pack: &Pack, object: BufferObject) -> Result<BufferObject, String> {
    let BufferObject::File { bytes, path, .. } = &object else {
        return Ok(object);
    };
    let Some(data) = pack.read(path) else {
        return Err(format!("`{path}`: no such file in the pack"));
    };
    // The size the pack asks for, not the size the buffer is made (which is at least 16).
    if data.len() as u64 > *bytes {
        return Err(format!("`{path}`: bigger than the buffer it fills"));
    }
    Ok(BufferObject::File {
        bytes: *bytes,
        path: path.clone(),
        data,
    })
}

pub fn load_post(
    pack: &Pack,
    folder: &str,
    properties: &Properties,
    macros: &Macros,
    inputs: &GameInputs,
) -> Post {
    let mut post = Post {
        folder: folder.to_owned(),
        programs: Vec::new(),
        deferred_pre: flips(properties, "deferred_pre"),
        composite_pre: flips(properties, "composite_pre"),
        terrain: None,
        terrain_cutout: None,
        water: None,
        sky: None,
        sky_textured: None,
        sky_visibility: crate::SkyVisibility::parse(properties),
        entities: None,
        block: None,
        block_translucent: None,
        entities_translucent: None,
        particles: None,
        particles_translucent: None,
        beacon_beam: None,
        damaged_block: None,
        clouds: None,
        lines: None,
        weather: None,
        hand: None,
        hand_water: None,
        clouds_off: false,
        shadow_pass: false,
        shadow: None,
        shadow_plain: None,
        shadow_cutout: None,
        shadow_water: None,
        shadow_water_plain: None,
        shadow_entities: None,
        shadow_block: None,
        shadow_only_player: false,
        shadow_only_lit_blocks: false,
        shadow_comp: Vec::new(),
        translucent_late: false,
        particles_late: false,
        custom: Custom::parse(properties),
        textures: Vec::new(),
        sizes: [None; crate::BUFFERS],
        shadow_colors: if higher_shadowcolor(properties) {
            crate::SHADOW_COLORS
        } else {
            2
        },
        buffer_objects: Default::default(),
        per_buffer_blending_required: properties
            .get("iris.features.required")
            .unwrap_or_default()
            .split_whitespace()
            .any(|name| name.eq_ignore_ascii_case("PER_BUFFER_BLENDING")),
        images: Vec::new(),
        shadow_culling: match properties.get("shadow.culling").map(str::trim) {
            Some("false") => ShadowCulling::Off,
            Some("reversed") => ShadowCulling::Reversed,
            _ => ShadowCulling::On,
        },
        config: Config::default(),
        notes: Vec::new(),
        mod_programs: Vec::new(),
        mod_depth_samplers: Vec::new(),
        mod_uniform_previous: Vec::new(),
    };
    let mut macros_with_mods = macros.clone();
    // Mod defines, previous-uniform names, and depth samplers whose declarations disagree
    // are dropped entirely (with a note) rather than silently keeping the first or last
    // value: a shared name bound to the wrong value/source breaks the other pipeline.
    // Registration validation refuses such pipelines outright; this guards unvalidated
    // requests.
    let mut mod_defines: Vec<(String, String)> = Vec::new();
    let mut conflicted_defines: Vec<String> = Vec::new();
    let mut conflicted_previous: Vec<String> = Vec::new();
    let mut conflicted_samplers: Vec<String> = Vec::new();
    for req in &inputs.mod_programs {
        for (name, value) in &req.defines {
            if conflicted_defines.contains(name) {
                continue;
            }
            match mod_defines.iter().position(|(d, _)| d == name) {
                Some(pos) if mod_defines[pos].1 != *value => {
                    let first = mod_defines[pos].1.clone();
                    mod_defines.remove(pos);
                    conflicted_defines.push(name.clone());
                    post.notes.push(format!(
                        "mod define `{name}` declared with both `{first}` and `{value}`; \
                         it is left undefined"
                    ));
                }
                Some(_) => {}
                None => mod_defines.push((name.clone(), value.clone())),
            }
        }
        if let (Some(sampler), Some(id)) = (&req.depth_sampler, &req.depth_target_id)
            && !conflicted_samplers.contains(sampler)
        {
            match post
                .mod_depth_samplers
                .iter()
                .position(|(s, _)| s == sampler)
            {
                Some(pos) if post.mod_depth_samplers[pos].1 != *id => {
                    let first = post.mod_depth_samplers[pos].1.clone();
                    post.mod_depth_samplers.remove(pos);
                    conflicted_samplers.push(sampler.clone());
                    post.notes.push(format!(
                        "mod depth sampler `{sampler}` declared for both `{first}` and \
                         `{id}`; its depth target is left unbound"
                    ));
                }
                Some(_) => {}
                None => post.mod_depth_samplers.push((sampler.clone(), id.clone())),
            }
        }
        for (current, prev) in &req.uniforms {
            let Some(prev) = prev else { continue };
            if conflicted_previous.contains(prev) {
                continue;
            }
            match post
                .mod_uniform_previous
                .iter()
                .position(|(p, _)| p == prev)
            {
                Some(pos) if post.mod_uniform_previous[pos].1 != *current => {
                    let first = post.mod_uniform_previous[pos].1.clone();
                    post.mod_uniform_previous.remove(pos);
                    conflicted_previous.push(prev.clone());
                    post.notes.push(format!(
                        "mod previous uniform `{prev}` declared for both `{first}` and \
                         `{current}`; it is left untracked"
                    ));
                }
                Some(_) => {}
                None => post
                    .mod_uniform_previous
                    .push((prev.clone(), current.clone())),
            }
        }
    }
    for (name, value) in &mod_defines {
        macros_with_mods.define(name, value);
    }
    let macros = &macros_with_mods;
    let options = crate::with_options(pack, macros);
    for e in &properties.entries {
        if let Some(n) = e.key.strip_prefix("bufferObject.") {
            match (n.parse(), BufferObject::parse(&e.value)) {
                (Ok(n), Some(b)) => match buffer_object_file(pack, b) {
                    Ok(b) => _ = post.buffer_objects.insert(n, b),
                    Err(note) => post.notes.push(note),
                },
                _ => post.notes.push(format!("`{}`: not a buffer object", e.key)),
            }
            continue;
        }
        if let Some(name) = e.key.strip_prefix("image.") {
            match CustomImage::parse(name, &e.value) {
                Some(i) => post.images.push(i),
                None => post.notes.push(format!("`{}`: not an image", e.key)),
            }
            continue;
        }
        let Some(name) = e.key.strip_prefix("size.buffer.") else {
            continue;
        };
        match (crate::buffer_index(name), BufferSize::parse(&e.value)) {
            (Some(b), Some(size)) => post.sizes[b] = Some(size),
            _ => post
                .notes
                .push(format!("`{}`: not a buffer and a size", e.key)),
        }
    }
    let (textures, notes) = crate::load_textures(pack, properties);
    post.textures = textures;
    post.notes.extend(notes);
    let mut loader = Loader {
        pack,
        folder,
        properties,
        macros,
        switches: crate::switches_on(pack),
        options,
        geometry: None,
        skip_shadow_config: false,
        post: &mut post,
    };
    for (group, base) in GROUPS {
        let names: Vec<String> = if group == Group::Final {
            vec![base.to_owned()]
        } else {
            std::iter::once(base.to_owned())
                .chain((1..=99).map(|n| format!("{base}{n}")))
                .collect()
        };
        let target = match group {
            Group::Final => Target::Window,
            _ => Target::Buffers,
        };
        for name in names {
            if let Some(mut p) = loader.load(name, group, |v, f| translate_composite(v, f, target))
            {
                // `blend.<program>` blends every buffer the program writes. Iris 1.11.7, probed:
                // it applies to begin, prepare, deferred and composite programs, and
                // `blend.<program>.<buffer>` doesn't apply to deferred and composite ones; the
                // other cases are assumed to match.
                p.blend = blend(loader.properties, &p.name).flatten();
                p.buffer_blends.clear();
                loader.post.programs.push(p);
            }
        }
    }
    let split_terrain = ["gbuffers_terrain_solid", "gbuffers_terrain_cutout"]
        .iter()
        .any(|n| loader.has(n));
    // Whether the pack has a program for each part, loaded or not.
    let [has_solid, has_cutout] =
        [&TERRAIN_SOLID, &TERRAIN_CUTOUT].map(|chain| chain.iter().any(|n| loader.has(n)));
    // The sky's parts blend as vanilla draws them (the sunset fan translucent, the stars
    // [`STARS_BLEND`], the disc and the void not at all), unless `blend.*` says otherwise. Iris 1.11.7 left exactly what
    // `gbuffers_skybasic` wrote on the sky disc, alpha 0.25 included, with a probe pack of ours
    // (#10490).
    let sky = inputs
        .sky
        .as_ref()
        .and_then(|i| loader.load_gbuffers(&SKY, Group::Gbuffers, i));
    let sky = sky.map(|mut p| {
        let own = blend(properties, &p.name);
        p.vanilla_sky_blends = own.is_none();
        p.blend = own.unwrap_or(Some(TRANSLUCENT_BLEND));
        p
    });
    let celestial = inputs.celestial.as_ref();
    let sky_textured =
        celestial.and_then(|i| loader.load_gbuffers(&SKY_TEXTURED, Group::Gbuffers, i));
    let sky_textured = sky_textured.map(|mut p| {
        p.blend = blend(properties, &p.name).unwrap_or(Some(CELESTIAL_BLEND));
        p
    });
    // Entities and block entities draw without blending, as terrain does and as vanilla's
    // cutout entity types do, unless `blend.*` says otherwise (OQ-23).
    let entity_blend = |p: Option<PostProgram>| {
        p.map(|mut p| {
            p.blend = blend(properties, &p.name).flatten();
            p
        })
    };
    let (entities, block) = match &inputs.entities {
        Some(i) => (
            entity_blend(loader.load_gbuffers(&ENTITIES, Group::Gbuffers, i)),
            entity_blend(loader.load_gbuffers(&BLOCK, Group::Gbuffers, i)).map(|mut p| {
                p.vanilla_translucent_parts = blend(properties, &p.name).is_none();
                p
            }),
        ),
        None => (None, None),
    };
    let damaged_block = inputs
        .entities
        .as_ref()
        .and_then(|i| loader.load_gbuffers(&["gbuffers_damagedblock"], Group::Gbuffers, i))
        .map(|mut p| {
            p.blend = blend(properties, &p.name).unwrap_or(Some([
                Factor::DstColor,
                Factor::SrcColor,
                Factor::One,
                Factor::Zero,
            ]));
            p
        });
    // Translucent entities and particles blend (OQ-23). Particles keep vanilla's alpha cut at
    // 0.1; translucent entities lose only fully transparent texels (a shadow fades out).
    let translucent =
        |names: &[&str],
         cut: f32,
         gbuffers: &mut dyn FnMut(&[&str], &GbuffersInputs) -> Option<PostProgram>| {
            let i = inputs.entities.as_ref()?;
            let mut i = i.clone();
            i.alpha_test = Some(crate::AlphaTest {
                op: ">",
                reference: cut,
            });
            gbuffers(names, &i).map(|mut p| {
                p.blend = blend(properties, &p.name).unwrap_or(Some(TRANSLUCENT_BLEND));
                p
            })
        };
    let mut gbuffers_dyn =
        |names: &[&str], i: &GbuffersInputs| loader.load_gbuffers(names, Group::Gbuffers, i);
    let entities_translucent = translucent(&ENTITIES_TRANSLUCENT, 0.0, &mut gbuffers_dyn);
    let particles = translucent(&PARTICLES, 0.1, &mut gbuffers_dyn);
    // Optional slots deliberately have no fallback chain: an absent, disabled or rejected
    // variant must leave the legacy material grouping and state intact.
    let block_translucent = translucent(&["gbuffers_block_translucent"], 0.0, &mut gbuffers_dyn);
    let mixed = properties.get("particles.ordering").map(str::trim) == Some("mixed");
    let particles_translucent = mixed
        .then(|| translucent(&["gbuffers_particles_translucent"], 0.1, &mut gbuffers_dyn))
        .flatten();
    let beacon_beam = translucent(&BEACON_BEAM, 0.0, &mut gbuffers_dyn);
    // Clouds blend, as vanilla's do (OQ-23).
    let clouds = inputs
        .clouds
        .as_ref()
        .and_then(|i| gbuffers_dyn(&CLOUDS, i));
    let clouds = clouds.map(|mut p| {
        p.blend = blend(properties, &p.name).unwrap_or(Some(TRANSLUCENT_BLEND));
        p
    });
    // The block outline blends, as vanilla's does.
    let lines = inputs
        .lines
        .as_ref()
        .and_then(|i| {
            let widened = inputs.lines_widened_by_pack.as_ref();
            loader.load_gbuffers_or(&LINES, Group::Gbuffers, i, widened)
        })
        .map(|mut p| {
            p.blend = blend(properties, &p.name).unwrap_or(Some(TRANSLUCENT_BLEND));
            p
        });
    // Rain and snow draw after deferred and blend, as vanilla's do (OQ-23).
    let weather = inputs
        .weather
        .as_ref()
        .and_then(|i| loader.load_gbuffers(&WEATHER, Group::Translucent, i));
    let weather = weather.map(|mut p| {
        p.blend = blend(properties, &p.name).unwrap_or(Some(TRANSLUCENT_BLEND));
        p
    });
    // The hand draws as entities do: no blending unless `blend.*` says otherwise (OQ-23).
    let hand = inputs
        .hand
        .as_ref()
        .and_then(|i| loader.load_gbuffers(&HAND, Group::Gbuffers, i))
        .map(|mut p| {
            p.blend = blend(properties, &p.name).flatten();
            p
        });
    // Translucent held items draw after deferred as translucent terrain does, and blend.
    let hand_water = inputs
        .hand
        .as_ref()
        .and_then(|i| loader.load_gbuffers(&HAND_WATER, Group::Translucent, i))
        .map(|mut p| {
            p.blend = blend(properties, &p.name).unwrap_or(Some(TRANSLUCENT_BLEND));
            p
        });
    if let Some(terrain) = &inputs.terrain {
        let solid_stage = Some(crate::render_stage("TERRAIN_SOLID") as i32);
        let water_stage = Some(crate::render_stage("TERRAIN_TRANSLUCENT") as i32);
        let with_stage = |inputs: &GbuffersInputs, stage: Option<i32>| {
            let mut inputs = inputs.clone();
            inputs.const_draw_stage = inputs.const_draw_stage.or(stage);
            inputs
        };
        // Cutout terrain's alpha test, unless `alphaTest.*` says otherwise (3.2): alpha above
        // 0.5, which `alphaTestRef` reads. Iris 1.11.7 with probe packs of ours (#9307), through
        // gbuffers_terrain alone or gbuffers_terrain_cutout: cutout fragments written with alpha
        // 0.5 and below were discarded, 0.51 and above kept, and alphaTestRef read 0.5. Vanilla's
        // cutout terrain cuts at 0.5 too (`RenderPipelines.CUTOUT_TERRAIN`'s `ALPHA_CUTOUT`).
        let cut = Some(crate::AlphaTest {
            op: ">",
            reference: 0.5,
        });
        let cutout = |inputs: &GbuffersInputs| {
            let mut cutout = with_stage(inputs, solid_stage);
            cutout.alpha_test = cutout.alpha_test.or(cut);
            cutout
        };
        // A pack with Iris's gbuffers_terrain_solid or gbuffers_terrain_cutout draws solid and
        // cutout terrain apart, each with its own program, falling back to gbuffers_terrain's
        // chain (Iris 1.11.7 with probe packs having both, or one of them); any other pack draws
        // both parts with gbuffers_terrain's chain, each quad with its part's alpha test (#9307),
        // in one combined program unless `split_terrain_parts` splits safe programs so solid
        // terrain carries no cutout `discard` (each part then receives only its own quads, so
        // regular sections' vertices still run once). Solid terrain gets no default alpha test, and alphaTestRef 0:
        // in those probes Iris kept solid fragments written with alpha 0.05, through either
        // program, and also 0.0 through gbuffers_terrain alone or gbuffers_terrain_solid (#9307).
        let one_pass_inputs = || {
            inputs.terrain_one_pass.as_ref().map(|both| {
                let mut both = with_stage(both, solid_stage);
                if let Some(parts) = &mut both.parts {
                    parts.cutout_alpha_test = parts.cutout_alpha_test.or(cut);
                }
                both
            })
        };
        let parts = inputs
            .terrain_parts
            .as_ref()
            .filter(|_| split_terrain || inputs.split_terrain_parts);
        let mut lone = None;
        let (solid, terrain_cutout) = match parts {
            Some([solid_in, cut_in]) if !split_terrain => {
                // On Apple's tiled GPUs (`split_terrain_parts`), try splitting a one-pass terrain
                // program so solid terrain carries no cutout `discard`. Fall back to the combined
                // pass if the resolved program overrides `alphaTest`, enables blending (order
                // sensitive), writes `gl_FragDepth` (already disables early-Z and can flip
                // equal-depth winners), or uses storage images/buffers (whose snapshot timing or
                // distant-tile vertex writes differ when split).
                let notes_before = loader.post.notes.len();
                let config_before = loader.post.config.clone();
                let solid = loader.load_gbuffers(
                    &TERRAIN,
                    Group::Gbuffers,
                    &with_stage(solid_in, solid_stage),
                );
                match solid {
                    Some(s) if can_synthetically_split(&s, properties) => {
                        let notes_after_solid = loader.post.notes.len();
                        let config_after_solid = loader.post.config.clone();
                        let cut = loader.load_gbuffers(
                            &[s.name.as_str()],
                            Group::Gbuffers,
                            &cutout(cut_in),
                        );
                        // Both parts preprocess the same source files; keep `config` (including
                        // its notes and `seen` map) from the first pass so warnings don't repeat.
                        loader.post.config = config_after_solid;
                        match cut {
                            Some(c) => {
                                // Drop duplicate preprocessing/translator warnings from the
                                // second pass of the identical files (shadowless loads return
                                // before the end-of-load deduplication pass).
                                loader.post.notes.truncate(notes_after_solid);
                                (Some(s), Some(c))
                            }
                            None => {
                                lone = Some(format!(
                                    "{}: cutout terrain's program didn't load; the game draws all terrain",
                                    s.name
                                ));
                                (None, None)
                            }
                        }
                    }
                    Some(_) => {
                        loader.post.notes.truncate(notes_before);
                        loader.post.config = config_before;
                        let combined = match one_pass_inputs() {
                            Some(both) => loader.load_gbuffers(&TERRAIN, Group::Gbuffers, &both),
                            None => {
                                loader.load_gbuffers(&TERRAIN, Group::Gbuffers, &cutout(terrain))
                            }
                        };
                        (combined, None)
                    }
                    None => (None, None),
                }
            }
            Some([solid, cut]) => {
                let solid = loader.load_gbuffers(
                    &TERRAIN_SOLID,
                    Group::Gbuffers,
                    &with_stage(solid, solid_stage),
                );
                let cut = loader.load_gbuffers(&TERRAIN_CUTOUT, Group::Gbuffers, &cutout(cut));
                // One part loaded: its name, the other part, and whether the pack has a
                // program for that one.
                let one = match (&solid, &cut) {
                    (Some(p), None) => Some((p.name.clone(), "cutout", has_cutout)),
                    (None, Some(p)) => Some((p.name.clone(), "solid", has_solid)),
                    _ => None,
                };
                match one {
                    // No program in the other part's chain: that part draws nothing, and this
                    // one draws alone. Iris 1.11.7 left the other part's terrain undrawn with
                    // our probes having only gbuffers_terrain_solid, or only _cutout.
                    Some((name, other, false)) => {
                        lone = Some(format!(
                            "{name}: no program for {other} terrain; nothing draws it"
                        ));
                        (solid, cut)
                    }
                    // The other part's program didn't load: this one doesn't draw alone, which
                    // would leave that part's terrain undrawn. The game draws all terrain, as
                    // when an unsplit pack's terrain program doesn't load.
                    Some((name, other, true)) => {
                        lone = Some(format!(
                            "{name}: {other} terrain's program didn't load; the game draws all terrain"
                        ));
                        (None, None)
                    }
                    None => (solid, cut),
                }
            }
            None => match one_pass_inputs() {
                Some(both) => (loader.load_gbuffers(&TERRAIN, Group::Gbuffers, &both), None),
                // A game that draws terrain in one part: all of it with the cutout test.
                None => (
                    loader.load_gbuffers(&TERRAIN, Group::Gbuffers, &cutout(terrain)),
                    None,
                ),
            },
        };
        // gbuffers_water falls back to gbuffers_terrain's chain (2.3).
        // Water discards what lies behind the boats' water patches (`GbuffersInputs::water_mask`).
        let water = loader.load_gbuffers(
            &WATER,
            Group::Translucent,
            &GbuffersInputs {
                water_mask: true,
                ..with_stage(terrain, water_stage)
            },
        );
        loader.post.notes.extend(lone);
        loader.post.terrain = solid;
        loader.post.water = water.map(|mut p| {
            p.blend = blend(properties, &p.name).unwrap_or(Some(TRANSLUCENT_BLEND));
            p
        });
        loader.post.terrain_cutout = terrain_cutout;
        let programs = [&mut loader.post.terrain, &mut loader.post.terrain_cutout];
        for p in programs.into_iter().flatten() {
            p.blend = blend(properties, &p.name).flatten();
        }
    }
    loader.post.sky = sky;
    loader.post.sky_textured = sky_textured;
    loader.post.entities = entities;
    loader.post.block = block;
    loader.post.block_translucent = block_translucent;
    loader.post.entities_translucent = entities_translucent;
    loader.post.particles = particles;
    loader.post.particles_translucent = particles_translucent;
    loader.post.beacon_beam = beacon_beam;
    loader.post.damaged_block = damaged_block;
    loader.post.clouds_off = properties.get("clouds").is_some_and(|v| v.trim() == "off");
    loader.post.clouds = clouds.filter(|_| !loader.post.clouds_off);
    loader.post.lines = lines;
    loader.post.weather = weather;
    loader.post.hand = hand;
    loader.post.hand_water = hand_water;
    loader.post.mod_programs =
        mod_bindings::load_mod_programs(&mut loader, properties, &inputs.mod_programs);
    let flag = |key: &str| properties.get(key).map(|v| v.trim() == "true");
    loader.post.translucent_late = flag("separateEntityDraws").unwrap_or(false);
    // Keep the legacy timing here. The renderer moves ordinary mixed particles earlier
    // only after it has successfully built their translucent variant.
    loader.post.particles_late = match properties.get("particles.ordering").map(str::trim) {
        Some("before") => false,
        Some(_) => true,
        None => !flag("particles.before.deferred").unwrap_or(false),
    };
    load_shadow(&mut loader, inputs);
    post
}

struct Loader<'a> {
    pack: &'a Pack,
    folder: &'a str,
    properties: &'a Properties,
    macros: &'a Macros,
    switches: BTreeSet<String>,
    /// `macros` with the pack's options, for the program switches.
    options: Macros,
    /// The game's geometry read vertex by vertex, while loading shadow programs.
    geometry: Option<crate::GeometryInputs>,
    /// Generic `shadow`'s configuration was already applied up front for an authored split; skip
    /// re-applying it when later shadow roles fall back to `"shadow"`.
    skip_shadow_config: bool,
    post: &'a mut Post,
}

/// `program.<name>.enabled` (or `program.<folder>/<name>.enabled`): a boolean expression over
/// switch options (3.3): those on by default (8.1) and the defined macros.
fn enabled(
    properties: &Properties,
    folder: &str,
    name: &str,
    macros: &Macros,
    switches: &BTreeSet<String>,
) -> bool {
    let keys = [
        format!("program.{folder}/{name}.enabled"),
        format!("program.{name}.enabled"),
    ];
    let Some(expr) = keys.iter().find_map(|k| properties.get(k)) else {
        return true;
    };
    // Check the original property before lexing it or expanding names into defined(...).
    if expr.len() > crate::condition::MAX_CONDITION_BYTES {
        return false;
    }
    // `true`/`false` as numbers, every other name as `defined(name)`, then the `#if` arithmetic.
    let mut condition = String::new();
    for token in crate::macros::lex(expr) {
        match token {
            "true" => condition.push('1'),
            "false" => condition.push('0'),
            t if switches.contains(t) => condition.push('1'),
            t if t.starts_with(|c: char| c.is_alphabetic() || c == '_') => {
                condition.push_str(&format!("defined({t})"));
            }
            t => condition.push_str(t),
        }
    }
    // Omission enables the program. An explicit condition must evaluate to true.
    eval_condition(&condition, macros).is_ok_and(|value| value != 0)
}

/// `blend.<program>`: `Some(None)` for `off`, `Some(factors)`, or `None` when absent or not
/// four known factors.
fn blend(properties: &Properties, program: &str) -> Option<Option<Blend>> {
    let value = properties.get(&format!("blend.{program}"))?.trim();
    if value == "off" {
        return Some(None);
    }
    let factors: Vec<Factor> = value
        .split_whitespace()
        .map(Factor::parse)
        .collect::<Option<_>>()?;
    Some(Some(factors.try_into().ok()?))
}

/// Blend overrides apply to buffer names even when DRAWBUFFERS remaps locations.
fn buffer_blends(properties: &Properties, program: &str) -> Vec<(u32, Option<Blend>)> {
    let prefix = format!("blend.{program}.");
    properties
        .entries
        .iter()
        .filter_map(|e| {
            let buffer = config::buffer_index(e.key.strip_prefix(&prefix)?)?;
            let value = blend(
                properties,
                &format!("{program}.{}", e.key.strip_prefix(&prefix)?),
            )?;
            Some((buffer as u32, value))
        })
        .collect()
}

/// A program drawing all of its buffers.
const FULL: [f32; 3] = [1.0, 0.0, 0.0];

/// `scale.<program>=<scale> [<offsetX> <offsetY>]` of a deferred or composite program (OptiFine's
/// "Composite render scale"); prepare programs are treated the same, unverified. Iris 1.11.7
/// applies the offsets too (a probe pack of our own, composite). A value that is not a scale in (0, 1] with offsets in [0, 1) draws all of them.
fn scale(properties: &Properties, program: &str, group: Group) -> [f32; 3] {
    if !matches!(group, Group::Prepare | Group::Deferred | Group::Composite) {
        return FULL;
    }
    let Some(value) = properties.get(&format!("scale.{program}")) else {
        return FULL;
    };
    let numbers: Option<Vec<f32>> = value.split_whitespace().map(|n| n.parse().ok()).collect();
    let fraction = |s: f32| s > 0.0 && s <= 1.0;
    let offset = |o: f32| (0.0..1.0).contains(&o);
    match numbers.as_deref() {
        Some(&[s]) if fraction(s) => [s, 0.0, 0.0],
        Some(&[s, x, y]) if fraction(s) && offset(x) && offset(y) => [s, x, y],
        _ => FULL,
    }
}

/// Whether the pack names the `HIGHER_SHADOWCOLOR` feature, required or optional, in any case.
fn higher_shadowcolor(properties: &Properties) -> bool {
    ["iris.features.required", "iris.features.optional"]
        .iter()
        .filter_map(|k| properties.get(k))
        .any(|v| {
            v.split_whitespace()
                .any(|w| w.eq_ignore_ascii_case("HIGHER_SHADOWCOLOR"))
        })
}

/// `flip.<program>.<buffer>=<bool>` keys of one program.
fn flips(properties: &Properties, program: &str) -> Vec<(u32, bool)> {
    let prefix = format!("flip.{program}.");
    properties
        .entries
        .iter()
        .filter_map(|e| {
            let buffer = config::buffer_index(e.key.strip_prefix(&prefix)?)?;
            let value = match e.value.trim() {
                "true" => true,
                "false" => false,
                _ => return None,
            };
            Some((buffer as u32, value))
        })
        .collect()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lifecycle_tests;

#[cfg(test)]
mod buffer_blend_tests;

#[cfg(test)]
mod material_variant_tests;

#[cfg(test)]
mod shadow_image_demand_tests;
