//! `horizon-shaders.toml`, a shader pack's manifest (schema 1, docs/shaders.md).
use serde::Deserialize;

/// The manifest's file name at the root of a pack.
pub const MANIFEST: &str = "horizon-shaders.toml";
/// The manifest schema this build reads.
pub const SCHEMA: u32 = 1;
/// The shader API line this build serves: what a manifest's `api` names, the templates write,
/// and the game and the registry take (docs/api/stability.md).
pub const API: &str = "0.2";

/// `[frame] blend`: what the frame stores, and so how see-through draws blend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    /// Vanilla's gamma, values above 1 kept: Horizon encodes a stage's result before it is
    /// stored and blended.
    #[default]
    Gamma,
    /// Linear light: glass, water and smoke blend as light does.
    Linear,
}

/// `[frame] primaries`: the primaries of every colour a stage reads or returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Primaries {
    /// BT.709 (sRGB).
    #[default]
    Bt709,
    /// BT.2020, for colours outside sRGB. Needs `[frame] blend = "linear"`.
    Bt2020,
}

/// `[material] coverage` and `[entity] coverage`: which alpha decides whether a point of the
/// stage's surface is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Coverage {
    /// The engine's, as Horizon's own draw: the alpha test on the sampled texture (and, for
    /// entities, the layer's opacity), and the stage may not `discard`. The returned alpha is
    /// translucent terrain's opacity only; an entity's is ignored.
    #[default]
    Engine,
    /// The returned alpha drives the alpha test, and the stage may `discard`.
    Pack,
}

impl Coverage {
    /// The `coverage` key of `stage`, `[{name}]` in the manifest.
    fn parse(stage: Option<&Stage>, name: &str) -> Result<Self, String> {
        match stage.and_then(|s| s.coverage.as_deref()) {
            None | Some("engine") => Ok(Coverage::Engine),
            Some("pack") => Ok(Coverage::Pack),
            Some(c) => Err(format!("{name}.coverage {c:?}: engine or pack")),
        }
    }
}

/// `[entity] hand`: where the first-person hand and what it holds are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hand {
    /// Over the finished frame, after the post stages, with its own depth: post effects,
    /// `[tonemap]` and `scene_depth` do not see it.
    #[default]
    Overlay,
    /// Into the world picture before the post stages, with its own projection and dedicated
    /// depth (leaving `scene_depth` intact): post effects and `[tonemap]` run over it, and
    /// `hand_mask` marks its pixels so temporal passes can leave it out of history.
    /// Engine TAA and frame generation fall back to the overlay.
    Scene,
}

impl Hand {
    /// The `hand` key of `[entity]` in the manifest.
    fn parse(stage: Option<&Stage>) -> Result<Self, String> {
        match stage.and_then(|s| s.hand.as_deref()) {
            None | Some("overlay") => Ok(Hand::Overlay),
            Some("scene") => Ok(Hand::Scene),
            Some(h) => Err(format!("entity.hand {h:?}: overlay or scene")),
        }
    }
}

/// `[frame] fog`: who fogs what the pack's stages draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fog {
    /// Horizon mixes vanilla's fog over the material and entity stages' results.
    #[default]
    Engine,
    /// The pack fogs them itself: Horizon skips its fog there, and every stage's prelude has
    /// `vanilla_fog`.
    Pack,
}

/// `[frame] jitter`: whether Horizon moves the world's projection by TAA's sub-pixel offset
/// every frame under the pack's own `[[post]]` chain, and says it in `frame.jitter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Jitter {
    /// `false` or absent: no offset while the pack's post chain draws the frame.
    #[default]
    Off,
    /// `true`: the offset every frame.
    On,
    /// The id of an option: the offset while it is not 0 (a bool on, a number other than 0),
    /// as the pack's temporal pass runs.
    While(String),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawJitter {
    On(bool),
    While(String),
}

/// `[sky] clouds`: whether Minecraft's clouds still draw over the pack's sky.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SkyClouds {
    /// `true` or absent: Minecraft's clouds draw.
    #[default]
    On,
    /// `false`: Minecraft's clouds do not draw (for a pack whose sky draws its own).
    Off,
    /// `"<option>"`: Minecraft's clouds draw while the option is not 0 (a bool on, a number other
    /// than 0).
    Option(String),
    /// `{ option = "<option>", values = [...] }`: Minecraft's clouds draw when the option's value
    /// is in `values` (for a `choice` option's index or an `int` option's value).
    Values { option: String, values: Vec<i32> },
}

impl SkyClouds {
    /// The option this rule reads, if any.
    pub fn option_id(&self) -> Option<&str> {
        match self {
            SkyClouds::On | SkyClouds::Off => None,
            SkyClouds::Option(id) | SkyClouds::Values { option: id, .. } => Some(id),
        }
    }

    /// Whether Minecraft's clouds draw under `options` and the active pipeline `constants`.
    /// A missing constant falls back to the option's declared default.
    pub fn shows(&self, options: &[PackOption], constants: &[(String, f64)]) -> bool {
        let active = |id: &str| {
            constants
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| *v)
                .or_else(|| {
                    options
                        .iter()
                        .find(|o| o.id == id)
                        .map(|o| o.kind.default_constant())
                })
        };
        match self {
            SkyClouds::On => true,
            SkyClouds::Off => false,
            SkyClouds::Option(id) => active(id).is_none_or(|v| v != 0.0),
            SkyClouds::Values { option, values } => {
                active(option).is_some_and(|v| values.iter().any(|want| f64::from(*want) == v))
            }
        }
    }
}

impl<'de> Deserialize<'de> for SkyClouds {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SkyCloudsVisitor;

        impl<'de> serde::de::Visitor<'de> for SkyCloudsVisitor {
            type Value = SkyClouds;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a boolean, option id string, or { option, values } table")
            }

            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(if value { SkyClouds::On } else { SkyClouds::Off })
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(SkyClouds::Option(value.to_owned()))
            }

            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(SkyClouds::Option(value))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct RawSkyCloudsValues {
                    option: String,
                    values: Vec<i32>,
                }
                let raw = RawSkyCloudsValues::deserialize(
                    serde::de::value::MapAccessDeserializer::new(map),
                )?;
                Ok(SkyClouds::Values {
                    option: raw.option,
                    values: raw.values,
                })
            }
        }

        deserializer.deserialize_any(SkyCloudsVisitor)
    }
}

impl Primaries {
    /// `Frame.luminance`: the weights that give a colour's luminance in these primaries.
    pub const fn luminance(self) -> [f32; 3] {
        match self {
            Primaries::Bt709 => [0.2126, 0.7152, 0.0722],
            Primaries::Bt2020 => [0.2627, 0.6780, 0.0593],
        }
    }
}
/// Full-screen passes a pack may chain: room for a traced GI chain (bloom, AO, ReSTIR pick,
/// neighbours, shade and filter, a temporal denoise, light probes, bounce, each with its kept
/// copy), which takes about 32. Nothing bounds what they cost: `budget.gpu_ms` is metadata a
/// pack declares, only its range is checked; the post target memory bounds their outputs.
pub const MAX_POST_PASSES: usize = 40;
/// Options a pack may declare: a port of a full Iris ray-traced pack (camera and lens presets,
/// colour grading, cloud styles) offers about 810; the pages still bound what one screen lists.
pub const MAX_OPTIONS: usize = 1024;
/// Large packs group their options into over 160 small settings pages.
pub const MAX_PAGES: usize = 256;
/// Items one settings page may hold, including links and empty slots.
pub const MAX_PAGE_ITEMS: usize = 64;
/// The most GPU time a pack may declare for itself, in milliseconds.
pub const MAX_GPU_MS: f32 = 16.0;
/// `[[materials]]` entries a manifest may declare.
pub const MAX_MATERIALS: usize = 1024;
/// `[[textures]]` a pack may declare, and the side of the largest.
pub const MAX_TEXTURES: usize = 8;
pub const MAX_TEXTURE_SIZE: u32 = 2048;
/// A `[[textures]]` entry with `depth`: its width, slice height and depth are each at most this.
pub const MAX_TEXTURE_3D_SIZE: u32 = 256;
/// And its texels, RGBA8, at most this many bytes.
pub const MAX_TEXTURE_3D_BYTES: u64 = 16 << 20;
/// A `[[textures]]` entry with `sprites`: the most names it lists, its layers.
pub const MAX_TEXTURE_SPRITES: usize = 64;
/// `[[lights]]` entries a manifest may declare.
pub const MAX_LIGHTS: usize = 256;
/// `[[entity_materials]]` entries a manifest may declare.
pub const MAX_ENTITY_MATERIALS: usize = 64;
/// The highest `[[entity_materials]]` id: the 16 bits the entity entries keep it in (from bit 16
/// of their flags, above the tier's 8).
pub const MAX_ENTITY_MATERIAL_ID: u32 = 65535;
/// `[[biomes]]` entries a manifest may declare.
pub const MAX_BIOMES: usize = 64;
/// The highest `[[biomes]]` key: 0 is `frame.biome_key` when no entry names the biome.
pub const MAX_BIOME_KEY: u32 = 65535;
/// `[[particle_lights]]` entries a manifest may declare.
pub const MAX_PARTICLE_LIGHTS: usize = 32;
/// Sprite tags a pack may declare: the bits of `MaterialInput.tags`.
pub const MAX_TAGS: usize = 32;

/// A checked manifest.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// `[a-z0-9_]{1,64}`: the pack's settings key and registry id.
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
    /// WGSL files put before every stage's own file, in order.
    pub shared: Vec<String>,
    pub sky: Option<Stage>,
    pub material: Option<Stage>,
    /// Where corners of terrain are drawn: needs `material`, and shares its module.
    pub vertex: Option<Stage>,
    /// The colour of rain and snow streaks (Minecraft's own when absent).
    pub weather: Option<Stage>,
    /// Full-screen passes, in the order they run.
    pub post: Vec<Stage>,
    /// The picture for the display, after the post chain (Horizon's tone curve when absent).
    pub tonemap: Option<Stage>,
    /// The lit colour of entities, block entities, items and particles (Horizon's own when
    /// absent). The game draws entities and block entities through it so far.
    pub entity: Option<Stage>,
    /// `[frame] blend`.
    pub blend: Blend,
    /// `[frame] primaries`.
    pub primaries: Primaries,
    /// `[material] coverage`.
    pub material_coverage: Coverage,
    /// `[material] translucent_coverage`: defaults to `material_coverage` when omitted.
    pub material_translucent_coverage: Coverage,
    /// `[entity] coverage`.
    pub entity_coverage: Coverage,
    /// 0.2, `[entity] hand`: where the first-person hand and what it holds are drawn (`overlay`
    /// by default; `scene` draws into the world picture before post stages and binds `hand_mask`).
    pub entity_hand: Hand,
    /// 0.2, `[entity] surface`: the entity stage gets `set_surface` and writes the post stage's
    /// `scene_surface` where an entity shows, as the material stage does for solid terrain.
    pub entity_surface: bool,
    /// 0.2, `[entity] entity_maps`: the entity stage gets `entity_normal_map` and
    /// `entity_specular_map`, reading the shared atlas's LabPBR maps.
    pub entity_maps: bool,
    /// 0.2, `[material] surface_material`: the material stage gets `set_surface_material`, and
    /// `set_surface` packs smoothness, reflectance, porosity, emission, `data` and the id into
    /// the surface target's 128 bits.
    pub surface_material: bool,
    /// 0.2, `[material] surface_albedo`: solid terrain, and under `[entity] surface` the entity
    /// stage, writes the albedo target the post and compute passes read through `albedo_at`.
    pub surface_albedo: bool,
    /// 0.2, `[material] translucent_surface`: the material stage's translucent terrain also
    /// writes a surface target, which the post and compute passes read through
    /// `translucent_surface_at` where it is the frontmost thing.
    pub translucent_surface: bool,
    /// `[frame] fog`.
    pub fog: Fog,
    /// `[frame] jitter`.
    pub jitter: Jitter,
    /// `[frame] antialiasing = "engine"`: the player's TAA resolves (and upscales) the picture the last
    /// `[[post]]` pass draws, at the world's size, before the pack's tonemap (#16126 steps 6-7).
    pub engine_antialiasing: bool,
    /// `[frame] option`: the option at whose 0 (a bool off) the pack doesn't run, by its place in
    /// `options`. The frame is then the game's own, as with no pack picked.
    pub runs_while: Option<usize>,
    pub options: Vec<PackOption>,
    /// How the settings page lays the options out; the first page is the one it opens on.
    /// Empty: one page with every option.
    pub pages: Vec<OptionPage>,
    /// Sprite tags the material stage reads, in bit order.
    pub tags: Vec<SpriteTag>,
    /// Material ids by sprite: the first entry with a matching pattern wins.
    pub materials: Vec<Material>,
    /// Images every stage reads, in order (`TEXTURE_BINDING` + their index).
    pub textures: Vec<PackTexture>,
    /// The colour of block light by the block giving it off: the first entry with a matching
    /// pattern wins (`Manifest::light_of`).
    pub lights: Vec<LightColor>,
    /// Particles that join the frame's coloured lights (`MaterialInput.colored_light`): the first
    /// entry naming a particle wins.
    pub particle_lights: Vec<ParticleLight>,
    /// `EntityInput.entity_material` by the entity's type, block entity's block, or item id: the
    /// first entry with a matching pattern wins (`entity_material`).
    pub entity_materials: Vec<EntityMaterial>,
    /// `frame.biome_key` by the camera's biome: the first entry with a matching pattern wins
    /// (`biome_key`).
    pub biomes: Vec<BiomeEntry>,
    pub budget: Budget,
    /// When the material stage's water mirror (`reflection`) is drawn.
    pub reflection: Option<Reflection>,
    /// The shadow map the material and post stages read, if the pack asks for one.
    pub shadow: Option<Shadow>,
    /// Relief as geometry near the camera, if the pack asks for it; needs `[material]`.
    pub displacement: Option<Displacement>,
    /// 0.2: the scene that tracing stages read, if the pack asks for it; needs `[[post]]`,
    /// `[[before_world]]`, `[material]` or `[entity]`.
    pub ray_tracing: Option<RayTracing>,
    /// 0.2: the motion guide the post stage's `motion_at` reads, if the pack asks for it;
    /// needs `[[post]]`.
    pub motion: Option<Motion>,
    /// Whether post passes may read the color and depth before translucent terrain.
    pub post_opaque: bool,
    /// 0.2: `blocks = true`: the post, compute and `[[before_world]]` stages whose files name
    /// them get the blocks around the camera (`block_at`, `stages::BLOCK_NAMES`).
    pub blocks: bool,
    /// Width, height and depth of the optional block grid in blocks.
    pub block_grid_size: [u32; 3],
    /// 0.2: kept resources and compute passes.
    pub kept: crate::kept::Kept,
}

/// `[ray_tracing]` (0.2): the pack's post passes, and its material, entity, compute and `[[before_world]]`
/// stages where they call them, get `trace`, `trace_layers` and the other trace functions, which read the terrain around the
/// camera where the device traces rays (`frame.has_ray_tracing`) and miss where it doesn't.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RayTracing {
    /// `lights = true`: the stages whose files name them get the light sources around the
    /// camera (`RayLight`, `ray_light`, `ray_lights_near`, ...), and the names are taken. Off,
    /// the pack is built as without the key.
    #[serde(default)]
    pub lights: bool,
    /// `step = true`: the stages whose files name one of its names (`trace_step`, `RayCandidate`,
    /// the `candidate_` functions, `RAY_PASS`, `RAY_STOP`, `RAY_END`) get `trace_step`, which
    /// runs one ray query and hands every candidate to the pack's own `ray_step` with the pack's
    /// own `RayState`, and the names are taken. Off, the pack is built as without the key.
    #[serde(default)]
    pub step: bool,
}

/// `[motion]` (0.2): the pack's post passes get `scene_motion`, `motion_at`, `MotionData` and
/// the `MOTION_` kinds, how each pixel's surface moved since last frame. No keys yet.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Motion {}

/// `[displacement]`: within `distance` of the camera, the faces of solid terrain whose
/// resource pack textures have LabPBR heights are drawn as a grid of `cells` by `cells`, each
/// corner moved along the face's normal by the material stage's
/// `fn displacement(input: DisplacementInput) -> f32`: relief that is geometry, which
/// occludes itself, writes its depth and is lit at its true place.
#[derive(Clone, Debug, PartialEq)]
pub struct Displacement {
    /// How far from the camera faces are displaced, in blocks; the relief eases out over the
    /// last quarter.
    pub distance: f32,
    /// The grid's cells along a face's side (fewer where the textures have fewer texels).
    pub cells: u32,
    /// The `bool` option that turns it on, if any (else it is always on).
    pub option: Option<String>,
    /// A `choice` option whose values are cell counts, if any: the player's value replaces
    /// `cells`.
    pub cells_option: Option<String>,
    /// A `bool` option, if any: while it is on each cell is a flat step with walls, the
    /// height map's texels standing out sharply, rather than a smooth surface through them.
    pub steps_option: Option<String>,
}

/// How far from the camera `[displacement]` reaches, in blocks, and its grid's cells a side.
pub const DISPLACEMENT_DISTANCES: std::ops::RangeInclusive<f32> = 4.0..=32.0;
pub const DISPLACEMENT_CELLS: std::ops::RangeInclusive<u32> = 4..=64;

/// `[shadow]`: the renderer draws the solid terrain and entities as the sun (the moon by night)
/// sees them into a square depth map each frame, which the material and post stages read.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Shadow {
    /// Standalone terrain shadow fragment function. Absent keeps engine coverage.
    #[serde(default)]
    pub file: Option<String>,
    /// Optional coverage function shared by opaque and retained entity casters.
    #[serde(default)]
    pub entity_file: Option<String>,
    /// The map's side, in texels.
    #[serde(default = "default_shadow_resolution")]
    pub resolution: u32,
    /// Half the side of the square the map covers around the camera, in blocks.
    #[serde(default = "default_shadow_distance")]
    pub distance: f32,
    /// `[[materials]]` ids drawn into the map whole, their cutouts ignored: leaves cast
    /// a full shadow, say, whatever holes they show.
    #[serde(default)]
    pub solid_materials: Vec<u32>,
    /// The option the map is drawn while it is not 0 (a bool on, a number other than 0), if
    /// any: while it is 0 there is no map and no shadow pass, and `has_shadow` reads 0.
    #[serde(default)]
    pub option: Option<String>,
    /// An `int` option, or a `choice` whose values are numbers, if any: the player's value
    /// replaces `resolution`.
    #[serde(default)]
    pub resolution_option: Option<String>,
    /// An `int` option, or a `choice` whose values are numbers, if any: the player's value
    /// replaces `distance`.
    #[serde(default)]
    pub distance_option: Option<String>,
    /// A `bool` option entities cast into the map while it is on, if any: while it is off only
    /// the terrain is drawn, and entities keep vanilla's round shadows as without a map.
    #[serde(default)]
    pub entities_option: Option<String>,
    /// Also retain the untinted translucent terrain sample for post passes.
    #[serde(default)]
    pub sprite: bool,
}

impl Default for Shadow {
    /// `[shadow]` with no keys.
    fn default() -> Self {
        Shadow {
            file: None,
            entity_file: None,
            resolution: default_shadow_resolution(),
            distance: default_shadow_distance(),
            solid_materials: Vec::new(),
            option: None,
            resolution_option: None,
            distance_option: None,
            entities_option: None,
            sprite: false,
        }
    }
}

/// The shadow map's side, in texels.
pub const SHADOW_RESOLUTIONS: std::ops::RangeInclusive<u32> = 256..=8192;
/// Half the side of the square the shadow map covers, in blocks.
pub const SHADOW_DISTANCES: std::ops::RangeInclusive<f32> = 32.0..=512.0;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDisplacement {
    #[serde(default = "default_displacement_distance")]
    distance: f32,
    #[serde(default = "default_displacement_cells")]
    cells: u32,
    option: Option<String>,
    cells_option: Option<String>,
    steps_option: Option<String>,
}

fn default_displacement_distance() -> f32 {
    12.0
}

fn default_displacement_cells() -> u32 {
    16
}

fn default_shadow_resolution() -> u32 {
    2048
}

fn default_shadow_distance() -> f32 {
    128.0
}

/// `[reflection]`: when Horizon draws the water mirror the material stage reads as
/// `reflection`, and at what share of the world's size. Without it, whenever the stage reads
/// that texture, at half resolution.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Reflection {
    /// The option the mirror is drawn while it is not 0 (a bool on, a number other than 0),
    /// if any.
    #[serde(default)]
    pub option: Option<String>,
    /// The share of the world's size the mirror draws at: `1` or `0.5` (`0.5` when absent).
    #[serde(default)]
    pub scale: Option<f32>,
    /// An option that picks the mirror's scale: a `bool` (`false` for `0.5`, `true` for `1.0`),
    /// or a `choice` whose values are all in `REFLECTION_SCALES`. When set, its value replaces
    /// `scale`.
    #[serde(default)]
    pub scale_option: Option<String>,
}

/// `[[textures]]`: a texture every stage reads, as `<id>` and `<id>_sampler`: a PNG of the pack, or
/// block sprites of the active resource packs.
#[derive(Clone, Debug, PartialEq)]
pub struct PackTexture {
    /// The WGSL name of the texture.
    pub id: String,
    /// Where its texels come from.
    pub source: TextureSource,
    /// Bilinear filtering (else the nearest texel).
    pub linear: bool,
    /// Coordinates outside 0..1 repeat the image (else they clamp to its edges).
    pub repeat: bool,
}

/// Where the texels of a `[[textures]]` entry come from.
#[derive(Clone, Debug, PartialEq)]
pub enum TextureSource {
    /// `file`: a PNG, a plain path in the pack.
    File {
        file: String,
        /// `depth = N`: a `texture_3d<f32>` of N slices, the PNG holding them stacked top to
        /// bottom (slice 0 first); 1, without the key, for a `texture_2d<f32>`.
        depth: u32,
    },
    /// `sprites`: a `texture_2d_array<f32>` whose layer i is the block sprite the i-th name
    /// (`namespace:path`, as `minecraft:block/ice`) has in the game's resource packs.
    Sprites(Vec<String>),
}

impl PackTexture {
    /// The PNG of a `file` entry.
    pub fn file(&self) -> Option<&str> {
        match &self.source {
            TextureSource::File { file, .. } => Some(file),
            TextureSource::Sprites(_) => None,
        }
    }
}

/// `[[particle_lights]]`: `particles` (names, as `firefly` or `minecraft:firefly`) light what's
/// within `reach` blocks in `color`, as strongly as they are opaque.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticleLight {
    pub particles: Vec<String>,
    pub color: [f32; 3],
    pub reach: f32,
}

/// `[[entity_materials]]`: `EntityInput.entity_material` is `id` on the entities of the types
/// `entities` names, the block entities of the blocks `block_entities` names and the items
/// `items` names. Item-only entries also supply `frame.held_item` without an entity stage.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EntityMaterial {
    /// 1 to `MAX_ENTITY_MATERIAL_ID`: 0 is the id of what no entry names.
    pub id: u32,
    /// Entity types such as `minecraft:spider` (the namespace defaults to `minecraft`), each with
    /// any number of `*` matching any run of characters.
    #[serde(default)]
    pub entities: Vec<String>,
    /// Blocks such as `minecraft:chest` or `*_sign`, as `entities`.
    #[serde(default)]
    pub block_entities: Vec<String>,
    /// Items such as `minecraft:diamond_sword` or `*_ingot`, as `entities`.
    #[serde(default)]
    pub items: Vec<String>,
}

/// The `id` of the first of `materials` naming `name` (`namespace:path`) as what `kind` draws,
/// numbered as `EntityInput.kind`: an entity type (0), a block entity's block (1) or an item (2);
/// 0 when none does, and for every other kind.
pub fn entity_material(materials: &[EntityMaterial], name: &str, kind: u32) -> u32 {
    for m in materials {
        let patterns = match kind {
            0 => &m.entities,
            1 => &m.block_entities,
            2 => &m.items,
            _ => return 0,
        };
        if patterns.iter().any(|p| sprite_matches(p, name)) {
            return m.id;
        }
    }
    0
}

/// `[[biomes]]`: `frame.biome_key` is `key` while the camera is in one of the biomes the entry
/// names: the first entry with a matching pattern wins.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BiomeEntry {
    /// 1 to `MAX_BIOME_KEY`: 0 is the key of the biome no entry names, and of an unloaded chunk.
    pub key: u32,
    /// Biome names such as `minecraft:swamp` or `*_peaks` (the namespace defaults to
    /// `minecraft`), each with any number of `*` matching any run of characters.
    pub biomes: Vec<String>,
}

/// The `key` of the first `[[biomes]]` entry naming the biome `name` (`namespace:path`), or 0
/// when none does.
pub fn biome_key(biomes: &[BiomeEntry], name: &str) -> u32 {
    biomes
        .iter()
        .find(|b| b.biomes.iter().any(|pattern| sprite_matches(pattern, name)))
        .map_or(0, |b| b.key)
}

/// `[[lights]]`: the colour of the block light from some blocks, as the material stage reads
/// it through `block_light_color`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LightColor {
    /// Each channel 0 to 4.
    pub color: [f32; 3],
    /// Block names such as `minecraft:soul_torch` (the namespace defaults to `minecraft`),
    /// each with any number of `*` matching any run of characters.
    pub blocks: Vec<String>,
}

/// A set of block sprites the material stage can tell apart: its bit in
/// `MaterialInput.tags` is its index in the manifest.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteTag {
    /// A WGSL identifier, for the pack's own reading and its errors.
    pub id: String,
    /// Sprite names such as `minecraft:block/glass` (the namespace defaults to
    /// `minecraft`), each with at most one `*` matching any run of characters.
    pub sprites: Vec<String>,
}

impl SpriteTag {
    /// Whether the sprite `name` (`namespace:path`) is one of the tag's.
    pub fn matches(&self, name: &str) -> bool {
        self.sprites.iter().any(|p| sprite_matches(p, name))
    }
}

/// `[[materials]]`: a number the material stage reads as `MaterialInput.material`, for the
/// many kinds of surface a pack treats differently, where `[[tags]]` hold 32 sets.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Material {
    /// 1 to 65535 (0 is a sprite without an entry). Entries may share one.
    pub id: u32,
    /// Sprite names such as `minecraft:block/oak_leaves` (the namespace defaults to
    /// `minecraft`), each with any number of `*` matching any run of characters.
    #[serde(default)]
    pub sprites: Vec<String>,
    /// Blocks (`oak_log`, `minecraft:stone`, `grass_block:snowy=true`): the sprites their models
    /// draw with take the id where no entry's `sprites` names them.
    #[serde(default)]
    pub blocks: Vec<String>,
    /// This id's sprites draw in the translucent pass (sorted, blended, `input.translucent`),
    /// clear texels and all, rather than cut out with the solid terrain.
    #[serde(default)]
    pub translucent: bool,
}

impl Material {
    /// Whether the sprite `name` (`namespace:path`) has this entry's id.
    pub fn matches(&self, name: &str) -> bool {
        self.sprites.iter().any(|p| sprite_matches(p, name))
    }
}

/// Whether the sprite or block `name` (`namespace:path`) fits `pattern`: the namespace
/// defaults to `minecraft`, and each `*` matches any run of characters.
/// The colour of the first of `lights` whose patterns match the block `name`
/// (`Manifest::light_of`, for a copy of the entries).
pub fn light_color(lights: &[LightColor], name: &str) -> Option<[f32; 3]> {
    lights
        .iter()
        .find(|l| l.blocks.iter().any(|pattern| sprite_matches(pattern, name)))
        .map(|l| l.color)
}

fn sprite_matches(pattern: &str, name: &str) -> bool {
    let pattern = match pattern.contains(':') {
        true => std::borrow::Cow::Borrowed(pattern),
        false => std::borrow::Cow::Owned(format!("minecraft:{pattern}")),
    };
    let Some((head, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(mut left) = name.strip_prefix(head) else {
        return false;
    };
    let (middle, tail) = rest.rsplit_once('*').unwrap_or(("", rest));
    for part in middle.split('*').filter(|p| !p.is_empty()) {
        let Some(at) = left.find(part) else {
            return false;
        };
        left = &left[at + part.len()..];
    }
    left.ends_with(tail)
}

/// One stage: the WGSL file that defines its function.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub file: String,
    /// WGSL files put before `file`, after the shared ones, for this stage only.
    #[serde(default)]
    pub files: Vec<String>,
    /// Shown in the GPU time overlay; the file name when absent.
    #[serde(default)]
    pub name: Option<String>,
    /// No longer a key (`[frame] fog` replaced `[material] fog`): read only to say so.
    #[serde(default)]
    pub fog: Option<bool>,
    /// The material and entity stages only: `"engine"` (when absent) or `"pack"`,
    /// `Manifest::material_coverage` and `Manifest::entity_coverage`.
    #[serde(default)]
    pub coverage: Option<String>,
    /// The material stage only: overrides `coverage` for translucent terrain (`"engine"` or
    /// `"pack"`), so solid terrain can keep the depth pre-pass while translucent terrain cuts
    /// its own holes. Defaults to `coverage` when absent.
    #[serde(default)]
    pub translucent_coverage: Option<String>,
    /// 0.2, the entity stage only: `"overlay"` (when absent) or `"scene"`,
    /// `Manifest::entity_hand`.
    #[serde(default)]
    pub hand: Option<String>,
    /// 0.2, the entity stage only: whether it gets `set_surface` and writes the post stage's
    /// `scene_surface` where an entity shows (false when absent), `Manifest::entity_surface`.
    #[serde(default)]
    pub surface: Option<bool>,
    /// 0.2, the entity stage only: whether it gets `entity_normal_map` and `entity_specular_map`
    /// to the shared atlas's LabPBR maps (false when absent), `Manifest::entity_maps`.
    #[serde(default)]
    pub entity_maps: Option<bool>,
    /// 0.2, the material stage only: whether its files get `set_surface_material`, and
    /// `set_surface` writes the surface target's packed layout (false when absent),
    /// `Manifest::surface_material`.
    #[serde(default)]
    pub surface_material: Option<bool>,
    /// 0.2, the material stage only: whether solid terrain (and, under `[entity] surface = true`,
    /// entities) writes the albedo target, which post and compute passes read through
    /// `albedo_at` (false when absent), `Manifest::surface_albedo`.
    #[serde(default)]
    pub surface_albedo: Option<bool>,
    /// 0.2, the material stage only: whether its translucent terrain (water, glass, ice) also
    /// writes a surface target, which post and compute passes read through
    /// `translucent_surface_at` (false when absent), `Manifest::translucent_surface`.
    #[serde(default)]
    pub translucent_surface: Option<bool>,
    /// The sky stage only: whether Minecraft's clouds still draw (true when absent); false for
    /// a pack whose sky draws its own, an option id while it is not 0, or `{ option, values }`
    /// when the option's value is in `values`.
    #[serde(default)]
    pub clouds: Option<SkyClouds>,
    /// Draw the native sky in place of the tiled End skybox. Absent means false.
    #[serde(default)]
    pub end_sky: Option<bool>,
    /// The sky stage only: whether Minecraft's sun still draws over the sky (true when absent);
    /// false for a pack whose sky draws its own.
    #[serde(default)]
    pub sun: Option<bool>,
    /// The sky stage only: whether Minecraft's moon still draws over the sky (true when absent);
    /// false for a pack whose sky draws its own.
    #[serde(default)]
    pub moon: Option<bool>,
    /// The sky stage only: whether Minecraft's stars still draw over the sky (true when absent);
    /// false for a pack whose sky draws its own.
    #[serde(default)]
    pub stars: Option<bool>,
    /// The sky stage only: how far the sun's and moon's path is tilted, in degrees about the
    /// world's X axis (0 when absent), as `shaders/` packs' `sunPathRotation`: it turns
    /// `sun_direction`, `moon_direction`, `light_direction`, the shadow camera and the sun, moon
    /// and stars Minecraft draws over the sky. Within `SUN_PATH_ROTATIONS`.
    #[serde(default)]
    pub sun_path_rotation: Option<f32>,
    /// The sky stage only: an int option, or a choice of numbers, whose value replaces
    /// `sun_path_rotation` (each within `SUN_PATH_ROTATIONS`), if any: the player picks the tilt.
    #[serde(default)]
    pub sun_path_rotation_option: Option<String>,
    /// The sky stage only: the days the moon takes to fall a whole turn behind the sun, for a
    /// pack whose moon keeps its own orbit (none when absent: Minecraft's moon, opposite the
    /// sun). Full at noon of day 0 and new, on the sun, at noon of day `moon_period / 2`. It
    /// moves `moon_direction`, `light_direction` by night and the shadow camera with it. Within
    /// `MOON_PERIODS`.
    #[serde(default)]
    pub moon_period: Option<f32>,
    /// The sky stage only: an option `moon_period` holds while it is not 0 (a bool on, a number
    /// other than 0), if any; while it is 0 the moon is Minecraft's.
    #[serde(default)]
    pub moon_period_option: Option<String>,
    /// Size relative to the world, 1 by default. A smaller post pass writes a named
    /// output. Sky uses the shared scales only and stretches over the world.
    #[serde(default)]
    pub scale: Option<f32>,
    /// A post pass only: the pack target it writes in place of the chain of passes. The
    /// passes after it read that target by name, and the next one's `previous` is still the
    /// chain's last picture.
    #[serde(default)]
    pub output: Option<String>,
    /// 0.2, a `[[post]]` entry only: a compute dispatch in the chain, not a pass that draws.
    #[serde(default)]
    pub compute: bool,
    /// 0.2, a compute pass only (`compute = true`, `[[before_world]]`): its invocations.
    #[serde(default)]
    pub dispatch: Option<crate::kept::Dispatch>,
    /// 0.2, a compute pass only: its workgroup's size.
    #[serde(default, deserialize_with = "crate::kept::dimensions")]
    pub workgroup: Option<[u32; 3]>,
    /// 0.2: the `[[resource]]` names the pass reads, `x` this frame's, `x_previous` last frame's.
    #[serde(default)]
    pub reads: Vec<String>,
    /// 0.2, a compute pass only: the `[[resource]]` names it writes.
    #[serde(default)]
    pub writes: Vec<String>,
    /// 0.2, a `[[post]]` or `[[before_world]]` entry only: the option that must not be 0 for the
    /// pass to run.
    #[serde(default)]
    pub option: Option<String>,
}

/// The scales shared by sky, kept textures and post passes.
pub const POST_SCALES: [f32; 3] = [1.0, 0.5, 0.25];
/// Transient post outputs can continue a bloom pyramid down to 1/128.
const OUTPUT_SCALES: [f32; 8] = [1.0, 0.5, 0.25, 0.125, 0.0625, 0.03125, 0.015625, 0.0078125];
/// The scales the water mirror (`[reflection] scale`) may draw at.
pub const REFLECTION_SCALES: [f32; 2] = [1.0, 0.5];
/// The tilts `[sky] sun_path_rotation` may take, in degrees.
pub const SUN_PATH_ROTATIONS: std::ops::RangeInclusive<f32> = -90.0..=90.0;
/// The days `[sky] moon_period` may take.
pub const MOON_PERIODS: std::ops::RangeInclusive<f32> = 1.0..=1000.0;
/// The most `[[post]] output`s a pack may write: bindings 32 to 47, below the scene's.
pub const MAX_POST_TARGETS: usize = 16;
/// The memory a pack's post targets may take, in render-size `rgba16float` textures: an
/// `output` takes its `scale`², an R-relative kept texture its two versions at their size,
/// `2 × scale² × bytes a texel / 8`.
pub const POST_TARGET_BUDGET: u32 = 6;

/// An option the player can change: a WGSL `override` constant of the
/// same name, set when the pipelines are built.
#[derive(Clone, Debug, PartialEq)]
pub struct PackOption {
    /// The `override`'s name in the pack's WGSL.
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: OptionKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OptionKind {
    /// `override <id>: bool`.
    Bool { default: bool },
    /// `override <id>: f32`; the slider moves by `step`.
    Float {
        default: f32,
        min: f32,
        max: f32,
        step: f32,
    },
    /// `override <id>: i32`.
    Int { default: i32, min: i32, max: i32 },
    /// `override <id>: u32`, the index of the chosen value.
    Choice { values: Vec<String>, default: u32 },
}

/// `[[pages]]`: a page of the pack's settings screen.
#[derive(Clone, Debug, PartialEq)]
pub struct OptionPage {
    /// What `page:<id>` items link to.
    pub id: String,
    /// The page's title, and the label of the buttons linking to it.
    pub name: String,
    /// The tooltip of the buttons linking to it.
    pub description: String,
    /// 1 or 2: full-width buttons, or two a row.
    pub columns: u8,
    pub items: Vec<PageItem>,
}

/// What a page shows in one slot, in order: left to right, then down.
#[derive(Clone, Debug, PartialEq)]
pub enum PageItem {
    /// `"<id>"`: the option of that id.
    Option(usize),
    /// `"page:<id>"`: a button opening `Manifest::pages[i]`.
    Page(usize),
    /// `""`: an empty slot.
    Empty,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Budget {
    /// The GPU time the pack aims to add to a frame, in milliseconds; the
    /// overlay shows the pack over budget past it.
    pub gpu_ms: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    schema: u32,
    id: String,
    name: String,
    version: String,
    api: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    authors: Vec<String>,
    license: Option<String>,
    #[serde(default)]
    shared: Vec<String>,
    sky: Option<Stage>,
    material: Option<Stage>,
    #[serde(default)]
    vertex: Option<Stage>,
    #[serde(default)]
    weather: Option<Stage>,
    #[serde(default)]
    post: Vec<Stage>,
    tonemap: Option<Stage>,
    entity: Option<Stage>,
    frame: Option<RawFrame>,
    #[serde(default)]
    options: Vec<RawOption>,
    #[serde(default)]
    pages: Vec<RawPage>,
    #[serde(default)]
    tags: Vec<SpriteTag>,
    #[serde(default)]
    materials: Vec<Material>,
    #[serde(default)]
    textures: Vec<RawTexture>,
    #[serde(default)]
    lights: Vec<LightColor>,
    #[serde(default)]
    particle_lights: Vec<ParticleLight>,
    #[serde(default)]
    entity_materials: Vec<EntityMaterial>,
    #[serde(default)]
    biomes: Vec<BiomeEntry>,
    #[serde(default)]
    budget: RawBudget,
    reflection: Option<Reflection>,
    shadow: Option<Shadow>,
    displacement: Option<RawDisplacement>,
    ray_tracing: Option<RayTracing>,
    motion: Option<Motion>,
    #[serde(default)]
    post_opaque: bool,
    #[serde(default)]
    blocks: bool,
    #[serde(default, deserialize_with = "crate::kept::dimensions")]
    block_grid_size: Option<[u32; 3]>,
    kept: Option<crate::kept::RawKept>,
    #[serde(default)]
    resource: Vec<crate::kept::RawResource>,
    #[serde(default)]
    before_world: Vec<Stage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOption {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(rename = "type")]
    kind: String,
    default: toml::Value,
    min: Option<toml::Value>,
    max: Option<toml::Value>,
    step: Option<f64>,
    values: Option<Vec<String>>,
    resets: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFrame {
    blend: Option<String>,
    primaries: Option<String>,
    fog: Option<String>,
    jitter: Option<RawJitter>,
    antialiasing: Option<String>,
    option: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBudget {
    gpu_ms: Option<f64>,
}

/// Whether `name` is taken from a pack's own WGSL names: by the post prelude's resources or, under
/// `[ray_tracing]`, by its functions (the light sources' only with `lights = true`, the step's
/// only with `step = true`), or, under
/// `[motion]`, by the motion guide's `scene_motion` and `motion_at`, or as a word WGSL reserves.
pub(crate) fn taken(
    name: &str,
    ray_tracing: Option<&RayTracing>,
    motion: bool,
    surface_material: bool,
    surface_albedo: bool,
    translucent_surface: bool,
    hand_mask: bool,
) -> bool {
    // The post prelude's functions `[ray_tracing]` brings.
    let traced = [
        "trace",
        "trace_any",
        "trace_layers",
        "trace_any_layers",
        "RAY_SOLID",
        "RAY_TRANSLUCENT",
        "RAY_ENTITY",
        "hit_normal_map",
        "hit_specular_map",
        "block_pbr_maps",
    ];
    let guide = ["scene_motion", "motion_at"];
    let reserved = [
        "frame",
        "scene_color",
        "scene_depth",
        "previous",
        "linear_sampler",
        "nearest_sampler",
        "shadow_map",
        "shadow_sampler",
        "history",
        "shadow_map_translucent",
        "shadow_color",
        "scene_surface",
    ];
    reserved.contains(&name)
        || (ray_tracing.is_some() && traced.contains(&name))
        || (ray_tracing.is_some_and(|r| r.lights) && crate::stages::LIGHT_NAMES.contains(&name))
        || (ray_tracing.is_some_and(|r| r.step) && crate::stages::STEP_NAMES.contains(&name))
        || (motion && guide.contains(&name))
        || (surface_material && name == "set_surface_material")
        || (surface_albedo
            && [
                "set_surface_albedo",
                "albedo_at",
                "AlbedoData",
                "scene_albedo",
            ]
            .contains(&name))
        || (translucent_surface
            && ["translucent_surface_at", "scene_translucent_surface"].contains(&name))
        || (hand_mask && name == "hand_mask")
        || naga::keywords::wgsl::RESERVED.contains(&name)
}

/// Whether `name` is a WGSL name a pack may give a target: `[a-z][a-z0-9_]*`, at most 32, not
/// `horizon_`.
pub(crate) fn target_name(name: &str) -> bool {
    name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.starts_with("horizon_")
}

/// `[[post]] scale` and `output`: scales from `OUTPUT_SCALES`, below 1 only with an output,
/// the last pass drawing the picture itself, outputs named as WGSL names no other resource
/// takes (under `[ray_tracing]`, `ray_tracing`, nor its functions'; under `[motion]`, nor the
/// guide's `scene_motion` and `motion_at`), each at one scale, `MAX_POST_TARGETS` at most, and
/// with the R-relative kept textures within `POST_TARGET_BUDGET`. An output naming a kept
/// texture writes it (`kept::kept_targets`).
fn check_post_targets(
    post: &[Stage],
    ray_tracing: Option<&RayTracing>,
    motion: bool,
    surface_material: bool,
    surface_albedo: bool,
    translucent_surface: bool,
    hand_mask: bool,
    kept: &[crate::kept::Resource],
) -> Result<(), String> {
    let kept_targets = crate::kept::kept_targets(post, kept)?;
    let mut targets: Vec<(&str, f32)> = Vec::new();
    for (i, p) in post.iter().enumerate() {
        let scale = p.scale.unwrap_or(1.0);
        if !OUTPUT_SCALES.contains(&scale) {
            return Err(format!(
                "{}: scale {scale} is not one of {OUTPUT_SCALES:?}",
                p.file
            ));
        }
        if i + 1 == post.len() && (p.output.is_some() || scale != 1.0) {
            return Err(format!(
                "{}: the last [[post]] pass draws the picture: no `output` or `scale`",
                p.file
            ));
        }
        let Some(name) = &p.output else {
            if scale != 1.0 {
                return Err(format!("{}: a scaled pass writes an `output`", p.file));
            }
            continue;
        };
        if kept.iter().any(|r| r.name == *name) {
            continue;
        }
        let helper = |r: &&crate::kept::Resource| r.is_float_atomic() && r.names().contains(name);
        if let Some(r) = kept.iter().find(helper) {
            return Err(format!(
                "{}: output {name:?} is a function of the atomic<f32> buffer {:?}",
                p.file, r.name
            ));
        }
        if !target_name(name)
            || taken(
                name,
                ray_tracing,
                motion,
                surface_material,
                surface_albedo,
                translucent_surface,
                hand_mask,
            )
        {
            return Err(format!(
                "{}: output {name:?} is not a free WGSL name ([a-z][a-z0-9_]*, at most 32)",
                p.file
            ));
        }
        match targets.iter().find(|t| t.0 == name) {
            Some(&(_, s)) if s != scale => {
                return Err(format!(
                    "{}: output {name:?} is written at two scales",
                    p.file
                ));
            }
            Some(_) => {}
            None => targets.push((name, scale)),
        }
    }
    if targets.len() > MAX_POST_TARGETS {
        return Err(format!(
            "{} [[post]] outputs; a pack may write {MAX_POST_TARGETS}",
            targets.len()
        ));
    }
    // Count 1/128 × 1/128 tiles so even the smallest output has a nonzero cost.
    // The scales above are exact powers of two. Kept textures have two versions.
    const FULL: u32 = 128 * 128;
    let tiles = |scale: f32| {
        let level = OUTPUT_SCALES
            .iter()
            .position(|&s| s == scale)
            .expect("a checked scale");
        FULL >> (2 * level)
    };
    let mut costs: Vec<(&str, u32)> = targets.iter().map(|&(n, s)| (n, tiles(s))).collect();
    costs.extend(kept_targets.into_iter().map(|(n, format, scale)| {
        let bytes = u32::try_from(format.bytes()).expect("a texel's few bytes");
        (n, tiles(scale) * bytes / 4)
    }));
    let used: u32 = costs.iter().map(|c| c.1).sum();
    if used > FULL * POST_TARGET_BUDGET {
        costs.sort_by_key(|c| std::cmp::Reverse(c.1));
        let largest: Vec<String> = (costs.iter().take(3))
            .map(|&(n, c)| format!("{n} {}", f64::from(c) / f64::from(FULL)))
            .collect();
        return Err(format!(
            "post targets take {} render-size rgba16float textures (an `output` its scale², an \
             R-relative [[resource]] texture 2 × scale² × bytes a texel / 8); a pack may use \
             {POST_TARGET_BUDGET}; largest: {}",
            f64::from(used) / f64::from(FULL),
            largest.join(", ")
        ));
    }
    Ok(())
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| format!("{MANIFEST}: {e}"))?;
        let err = |e: String| format!("{MANIFEST}: {e}");
        if raw.schema != SCHEMA {
            return Err(err(format!(
                "schema {}; this Horizon reads {SCHEMA}",
                raw.schema
            )));
        }
        if raw.api != API {
            return Err(err(format!(
                "needs shader API {}; this Horizon serves {API}",
                raw.api
            )));
        }
        let blend = match raw.frame.as_ref().and_then(|f| f.blend.as_deref()) {
            None | Some("gamma") => Blend::Gamma,
            Some("linear") => Blend::Linear,
            Some(b) => return Err(err(format!("frame.blend {b:?}: gamma or linear"))),
        };
        let primaries = match raw.frame.as_ref().and_then(|f| f.primaries.as_deref()) {
            None | Some("bt709") => Primaries::Bt709,
            Some("bt2020") if blend == Blend::Linear => Primaries::Bt2020,
            Some("bt2020") => {
                return Err(err(
                    "frame.primaries \"bt2020\" needs blend = \"linear\": a change of primaries is \
                     only right in linear light, and a gamma frame takes Horizon's own draws \
                     without a decode"
                        .into(),
                ));
            }
            Some(p) => return Err(err(format!("frame.primaries {p:?}: bt709 or bt2020"))),
        };
        let material_coverage = Coverage::parse(raw.material.as_ref(), "material").map_err(err)?;
        let material_translucent_coverage = match raw
            .material
            .as_ref()
            .and_then(|s| s.translucent_coverage.as_deref())
        {
            None => material_coverage,
            Some("engine") => Coverage::Engine,
            Some("pack") => Coverage::Pack,
            Some(c) => {
                return Err(err(format!(
                    "material.translucent_coverage {c:?}: engine or pack"
                )));
            }
        };
        let entity_coverage = Coverage::parse(raw.entity.as_ref(), "entity").map_err(err)?;
        let entity_hand = Hand::parse(raw.entity.as_ref()).map_err(err)?;
        let hand_mask = entity_hand == Hand::Scene;
        let fog = match raw.frame.as_ref().and_then(|f| f.fog.as_deref()) {
            None | Some("engine") => Fog::Engine,
            Some("pack") => Fog::Pack,
            Some(f) => return Err(err(format!("frame.fog {f:?}: engine or pack"))),
        };
        let jitter = match raw.frame.as_ref().and_then(|f| f.jitter.as_ref()) {
            None | Some(RawJitter::On(false)) => Jitter::Off,
            Some(RawJitter::On(true)) => Jitter::On,
            Some(RawJitter::While(id)) => Jitter::While(id.clone()),
        };
        let engine_antialiasing = match raw.frame.as_ref().and_then(|f| f.antialiasing.as_deref()) {
            None => false,
            Some("engine") => true,
            Some(a) => return Err(err(format!("frame.antialiasing {a:?}: engine, or no key"))),
        };
        if engine_antialiasing && raw.post.is_empty() {
            return Err(err(
                "frame.antialiasing needs [[post]]: without it Horizon resolves the world already"
                    .into(),
            ));
        }
        let id_ok = (1..=64).contains(&raw.id.len())
            && raw
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !id_ok {
            return Err(err(format!("id {:?} is not [a-z0-9_]{{1,64}}", raw.id)));
        }
        if raw.name.trim().is_empty() || raw.version.trim().is_empty() {
            return Err(err("name and version can't be empty".into()));
        }
        if raw.sky.is_none()
            && raw.material.is_none()
            && raw.weather.is_none()
            && raw.post.is_empty()
            && raw.tonemap.is_none()
            && raw.entity.is_none()
        {
            return Err(err(
                "no stage: give it a [sky], a [material], a [weather], a [[post]], an [entity] or a [tonemap]"
                    .into(),
            ));
        }
        if raw.vertex.is_some() && raw.material.is_none() {
            return Err(err(
                "[vertex] needs a [material]: they draw terrain together".into(),
            ));
        }
        if raw
            .sky
            .iter()
            .chain(&raw.vertex)
            .chain(&raw.material)
            .chain(&raw.weather)
            .chain(&raw.post)
            .chain(&raw.tonemap)
            .chain(&raw.entity)
            .chain(&raw.before_world)
            .any(|s| s.fog.is_some())
        {
            return Err(err(
                "[material] fog is gone: [frame] fog = \"pack\" for a pack that fogs its stages \
                 itself (the entity stage too), else leave it out and Horizon fogs them"
                    .into(),
            ));
        }
        if raw
            .sky
            .iter()
            .chain(&raw.vertex)
            .chain(&raw.weather)
            .chain(&raw.post)
            .chain(&raw.tonemap)
            .any(|s| s.coverage.is_some())
        {
            return Err(err(
                "`coverage` is a key of [material] and [entity] only".into()
            ));
        }
        let non_entity = || {
            raw.sky
                .iter()
                .chain(&raw.material)
                .chain(&raw.vertex)
                .chain(&raw.weather)
                .chain(&raw.post)
                .chain(&raw.tonemap)
                .chain(&raw.before_world)
        };
        if non_entity().any(|s| s.hand.is_some()) {
            return Err(err("`hand` is a key of [entity] only".into()));
        }
        if non_entity().any(|s| s.surface.is_some()) {
            return Err(err("`surface` is a key of [entity] only".into()));
        }
        let entity_surface = raw.entity.as_ref().and_then(|s| s.surface) == Some(true);
        if non_entity().any(|s| s.entity_maps.is_some()) {
            return Err(err("`entity_maps` is a key of [entity] only".into()));
        }
        let entity_maps = raw.entity.as_ref().and_then(|s| s.entity_maps) == Some(true);
        let non_material = || {
            raw.sky
                .iter()
                .chain(&raw.vertex)
                .chain(&raw.weather)
                .chain(&raw.post)
                .chain(&raw.tonemap)
                .chain(&raw.entity)
                .chain(&raw.before_world)
        };
        if non_material().any(|s| s.translucent_coverage.is_some()) {
            return Err(err(
                "`translucent_coverage` is a key of [material] only".into()
            ));
        }
        if non_material().any(|s| {
            s.surface_material.is_some()
                || s.surface_albedo.is_some()
                || s.translucent_surface.is_some()
        }) {
            return Err(err(
                "`surface_material`, `surface_albedo` and `translucent_surface` are keys of \
                 [material] only"
                    .into(),
            ));
        }
        let surface_material = raw.material.as_ref().and_then(|s| s.surface_material) == Some(true);
        let surface_albedo = raw.material.as_ref().and_then(|s| s.surface_albedo) == Some(true);
        let translucent_surface =
            raw.material.as_ref().and_then(|s| s.translucent_surface) == Some(true);
        if raw
            .material
            .iter()
            .chain(&raw.vertex)
            .chain(&raw.tonemap)
            .chain(&raw.entity)
            .chain(&raw.before_world)
            .any(|s| s.scale.is_some() || s.output.is_some())
            || raw.sky.iter().any(|s| s.output.is_some())
        {
            return Err(err(
                "`scale` and `output` are keys of [[post]] only (and `scale` of [sky] and [reflection])".into(),
            ));
        }
        if raw
            .sky
            .iter()
            .chain(&raw.material)
            .chain(&raw.vertex)
            .chain(&raw.weather)
            .chain(&raw.tonemap)
            .chain(&raw.entity)
            .any(|s| s.option.is_some())
        {
            return Err(err(
                "`option` is a key of [[post]], [[before_world]] and [[resource]] only".into(),
            ));
        }
        // `[sky] scale`: the sky is drawn at that share of the world's size and stretched over it.
        if let Some(scale) = raw.sky.as_ref().and_then(|s| s.scale)
            && !POST_SCALES.contains(&scale)
        {
            return Err(err(format!(
                "[sky] scale {scale} is not one of {POST_SCALES:?}"
            )));
        }
        // Compute keys: `[[post]]` and `[[before_world]]` only, and `reads` the drawn stages'
        // too, which `kept::check` reads.
        let computes = |s: &Stage| {
            s.compute || s.dispatch.is_some() || s.workgroup.is_some() || !s.writes.is_empty()
        };
        let reads = |s: &Stage| computes(s) || !s.reads.is_empty();
        let drawn = [
            (&raw.material, "the terrain draws"),
            (&raw.entity, "the entities draw"),
            (&raw.sky, "the sky draws"),
        ];
        if (raw.vertex.iter())
            .chain(&raw.weather)
            .chain(&raw.tonemap)
            .any(reads)
            || drawn.iter().any(|(s, _)| s.iter().any(computes))
        {
            return Err(err(
                "`compute`, `dispatch`, `workgroup`, `reads` and `writes` are keys of [[post]] \
                 and [[before_world]], and `reads` of [material], [entity] and [sky]: they draw \
                 with kept resources, compute passes write them"
                    .into(),
            ));
        }
        let resets = (raw.options.iter())
            .filter_map(|o| Some((o.id.clone(), o.resets.clone()?)))
            .collect();
        let traced = raw.ray_tracing.as_ref();
        let moving = raw.motion.is_some();
        let kept = crate::kept::check(
            raw.kept,
            raw.resource,
            raw.before_world,
            &raw.post,
            traced,
            moving,
            surface_material,
            surface_albedo,
            translucent_surface,
            hand_mask,
            resets,
        )
        .map_err(err)?;
        for (stage, draws) in drawn {
            if let Some(s) = stage {
                crate::kept::drawn(s, &kept, draws).map_err(err)?;
            }
        }
        check_post_targets(
            &raw.post,
            traced,
            moving,
            surface_material,
            surface_albedo,
            translucent_surface,
            hand_mask,
            &kept.resources,
        )
        .map_err(err)?;
        let tracer = !raw.post.is_empty()
            || raw.material.is_some()
            || raw.entity.is_some()
            || !kept.before_world.is_empty();
        if raw.ray_tracing.is_some() && !tracer {
            return Err(err(
                "[ray_tracing] needs a [[post]] pass, a [[before_world]] pass, a [material] or an \
                 [entity] stage: `trace` is theirs"
                    .into(),
            ));
        }
        if raw.motion.is_some() && raw.post.is_empty() {
            return Err(err(
                "[motion] needs a [[post]] pass: the motion guide is the post stage's".into(),
            ));
        }
        let block_grid_size = raw
            .block_grid_size
            .unwrap_or([crate::stages::BLOCK_GRID; 3]);
        if raw.block_grid_size.is_some() && !raw.blocks {
            return Err("block_grid_size needs blocks = true".into());
        }
        // Validate each dimension before multiplying. Even the largest permitted
        // grid takes at most 16 MiB for the GPU texture and as much for staging.
        if block_grid_size
            .iter()
            .any(|&s| !(32..=256).contains(&s) || s % 32 != 0)
            || block_grid_size.iter().product::<u32>() > 4 * 1024 * 1024
        {
            return Err("block_grid_size needs three multiples of 32 from 32 to 256 and at most 4194304 cells".into());
        }
        if raw.blocks && raw.post.is_empty() && kept.before_world.is_empty() {
            return Err(err(
                "blocks needs a [[post]] or [[before_world]] pass: `block_at` is theirs".into(),
            ));
        }
        let passes = raw.post.iter().filter(|p| !p.compute).count();
        if raw.post_opaque && passes == 0 {
            return Err(err("post_opaque needs a raster [[post]] pass".into()));
        }
        if passes > MAX_POST_PASSES {
            return Err(err(format!(
                "{passes} post passes; a pack may chain {MAX_POST_PASSES}"
            )));
        }
        let stages = raw
            .sky
            .iter()
            .chain(&raw.material)
            .chain(&raw.vertex)
            .chain(&raw.weather)
            .chain(&raw.post)
            .chain(&raw.tonemap)
            .chain(&raw.entity)
            .chain(&kept.before_world);
        for file in raw
            .shared
            .iter()
            .chain(raw.shadow.iter().filter_map(|s| s.file.as_ref()))
            .chain(raw.shadow.iter().filter_map(|s| s.entity_file.as_ref()))
            .chain(stages.flat_map(|s| s.files.iter().chain(std::iter::once(&s.file))))
        {
            if !crate::package::plain_path(file) || !file.ends_with(".wgsl") {
                return Err(err(format!("{file:?} is not a plain path to a .wgsl file")));
            }
        }
        let sky_only = |s: &Stage| {
            s.clouds.is_some()
                || s.end_sky.is_some()
                || s.sun.is_some()
                || s.moon.is_some()
                || s.stars.is_some()
                || s.sun_path_rotation.is_some()
                || s.sun_path_rotation_option.is_some()
                || s.moon_period.is_some()
                || s.moon_period_option.is_some()
        };
        if raw
            .material
            .iter()
            .chain(&raw.vertex)
            .chain(&raw.weather)
            .chain(&raw.post)
            .chain(&raw.tonemap)
            .chain(&raw.entity)
            .chain(&kept.before_world)
            .any(sky_only)
        {
            return Err(err(
                "`end_sky`, `clouds`, `sun`, `moon`, `stars`, `sun_path_rotation`, `sun_path_rotation_option`, \
                 `moon_period` and `moon_period_option` are keys of [sky] only"
                    .into(),
            ));
        }
        if let Some(tilt) = raw.sky.as_ref().and_then(|s| s.sun_path_rotation)
            && !SUN_PATH_ROTATIONS.contains(&tilt)
        {
            return Err(err(format!(
                "[sky] sun_path_rotation {tilt} is not in {}..={}",
                SUN_PATH_ROTATIONS.start(),
                SUN_PATH_ROTATIONS.end()
            )));
        }
        if raw.options.len() > MAX_OPTIONS {
            return Err(err(format!(
                "{} options; a pack may declare {MAX_OPTIONS}",
                raw.options.len()
            )));
        }
        let mut options = Vec::with_capacity(raw.options.len());
        for (i, o) in raw.options.into_iter().enumerate() {
            let id = o.id.clone();
            let option = o.check().map_err(|e| err(format!("option {id:?}: {e}")))?;
            if options[..i].iter().any(|p: &PackOption| p.id == option.id) {
                return Err(err(format!("option {id:?} is declared twice")));
            }
            options.push(option);
        }
        let runs_while = match raw.frame.as_ref().and_then(|f| f.option.as_ref()) {
            None => None,
            Some(id) => Some(
                (options.iter().position(|o| o.id == *id))
                    .ok_or_else(|| err(format!("frame.option: `{id}` is no option")))?,
            ),
        };
        // `option` names a declared option; the last `[[post]]` entry always draws the picture.
        let declared = |id: &str| options.iter().any(|o| o.id == id);
        for (i, p) in raw.post.iter().enumerate() {
            let Some(id) = &p.option else { continue };
            if !declared(id) {
                return Err(err(format!("{}: option: `{id}` is no option", p.file)));
            }
            if i + 1 == raw.post.len() {
                return Err(err(format!(
                    "{}: the last [[post]] pass draws the picture: no `option`",
                    p.file
                )));
            }
        }
        for p in &kept.before_world {
            if let Some(id) = &p.option
                && !declared(id)
            {
                return Err(err(format!("{}: option: `{id}` is no option", p.file)));
            }
        }
        for r in &kept.resources {
            if let Some(id) = &r.option
                && !declared(id)
            {
                return Err(err(format!(
                    "resource {:?}: option: `{id}` is no option",
                    r.name
                )));
            }
        }
        // `RayHit` has a surface's tags and material id, as `MaterialInput` does.
        if !raw.tags.is_empty() && raw.material.is_none() && traced.is_none() {
            return Err(err("tags are read by the material stage and by `trace`: \
                 give it a [material] or a [ray_tracing]"
                .into()));
        }
        if raw.tags.len() > MAX_TAGS {
            return Err(err(format!(
                "{} tags; a pack may declare {MAX_TAGS}",
                raw.tags.len()
            )));
        }
        for (i, tag) in raw.tags.iter().enumerate() {
            let id = &tag.id;
            if !pack_identifier(id) {
                return Err(err(format!("tag {id:?}: the id must be a WGSL identifier")));
            }
            if raw.tags[..i].iter().any(|t| &t.id == id) {
                return Err(err(format!("tag {id:?} is declared twice")));
            }
            let sprite_ok = |p: &String| !p.is_empty() && p.matches('*').count() <= 1;
            if tag.sprites.is_empty() || !tag.sprites.iter().all(sprite_ok) {
                return Err(err(format!(
                    "tag {id:?}: needs sprites, each a name with at most one *"
                )));
            }
        }
        let solid_ids = raw
            .shadow
            .iter()
            .any(|s| s.file.is_some() || !s.solid_materials.is_empty());
        if !raw.materials.is_empty()
            && raw.material.is_none()
            && !solid_ids
            && traced.is_none()
            && !raw.blocks
        {
            return Err(err("materials are read by the material stage, `trace`, \
                 shadow.solid_materials and `block_at`: give it a [material], a [ray_tracing] \
                 or blocks = true, or use them there"
                .into()));
        }
        if raw.materials.len() > MAX_MATERIALS {
            return Err(err(format!(
                "{} materials; a pack may declare {MAX_MATERIALS}",
                raw.materials.len()
            )));
        }
        for m in &raw.materials {
            if !(1..=65535).contains(&m.id) {
                return Err(err(format!("material id {} is not in 1..=65535", m.id)));
            }
            let listed = m.sprites.iter().chain(&m.blocks);
            if m.sprites.is_empty() && m.blocks.is_empty() || listed.clone().any(String::is_empty) {
                return Err(err(format!("material {}: needs sprites or blocks", m.id)));
            }
            if let Some(tag) = m
                .blocks
                .iter()
                .find(|b| b.strip_prefix('#').is_some_and(|t| !resource_name(t)))
            {
                return Err(err(format!(
                    "material {}: the tag {tag:?} is not `#name` or `#namespace:name`",
                    m.id
                )));
            }
            if let Some(block) = m.blocks.iter().find(|b| b.contains(char::is_whitespace)) {
                return Err(err(format!(
                    "material {}: the block {block:?} has a space in it",
                    m.id
                )));
            }
        }
        for id in raw.shadow.iter().flat_map(|s| &s.solid_materials) {
            if !raw.materials.iter().any(|m| m.id == *id) {
                return Err(err(format!(
                    "shadow.solid_materials: no [[materials]] entry has id {id}"
                )));
            }
        }
        let pages = check_pages(raw.pages, &options).map_err(err)?;
        if raw.textures.len() > MAX_TEXTURES {
            return Err(err(format!(
                "{} [[textures]]; a pack may declare {MAX_TEXTURES}",
                raw.textures.len()
            )));
        }
        let mut textures: Vec<PackTexture> = Vec::new();
        for t in raw.textures {
            // The id is declared in every stage's prelude: a word WGSL reserves would be refused
            // there, at a line of the prelude rather than of the pack.
            let reserved = naga::keywords::wgsl::RESERVED.contains(&t.id.as_str());
            let api_taken = taken(
                &t.id,
                raw.ray_tracing.as_ref(),
                raw.motion.is_some(),
                surface_material,
                surface_albedo,
                translucent_surface,
                hand_mask,
            );
            if !pack_identifier(&t.id)
                || reserved
                || api_taken
                || textures.iter().any(|o| o.id == t.id)
            {
                return Err(err(format!(
                    "texture id {:?} is not a WGSL identifier, or is declared twice",
                    t.id
                )));
            }
            let source = match (t.file, t.sprites) {
                (Some(file), None) => {
                    if !crate::package::plain_path(&file) || !file.ends_with(".png") {
                        return Err(err(format!("{file:?} is not a plain path to a .png file")));
                    }
                    let depth = match t.depth {
                        None => 1,
                        Some(d) if (2..=MAX_TEXTURE_3D_SIZE).contains(&d) => d,
                        Some(d) => {
                            return Err(err(format!(
                                "texture depth {d}: 2 to {MAX_TEXTURE_3D_SIZE} slices"
                            )));
                        }
                    };
                    TextureSource::File { file, depth }
                }
                (None, Some(sprites)) => {
                    let id = &t.id;
                    if t.depth.is_some() {
                        return Err(err(format!("texture {id:?}: depth goes with file only")));
                    }
                    if !(1..=MAX_TEXTURE_SPRITES).contains(&sprites.len()) {
                        return Err(err(format!(
                            "texture {id:?}: {} sprites; 1 to {MAX_TEXTURE_SPRITES}",
                            sprites.len()
                        )));
                    }
                    let mut names: Vec<String> = Vec::new();
                    for sprite in sprites {
                        if sprite.contains('*') {
                            return Err(err(format!(
                                "texture {id:?}: the sprite {sprite:?} has a *; name each \
                                 sprite, as the list fixes the layers' order and number"
                            )));
                        }
                        if !resource_name(&sprite) {
                            return Err(err(format!(
                                "texture {id:?}: the sprite {sprite:?} is not `name` or \
                                 `namespace:name`"
                            )));
                        }
                        let name = match sprite.contains(':') {
                            true => sprite,
                            false => format!("minecraft:{sprite}"),
                        };
                        if names.contains(&name) {
                            return Err(err(format!(
                                "texture {id:?}: the sprite {name:?} is listed twice"
                            )));
                        }
                        names.push(name);
                    }
                    TextureSource::Sprites(names)
                }
                (Some(_), Some(_)) => {
                    return Err(err(format!(
                        "texture {:?} has file and sprites: give one",
                        t.id
                    )));
                }
                (None, None) => {
                    return Err(err(format!("texture {:?} needs file or sprites", t.id)));
                }
            };
            let linear = match t.filter.as_deref() {
                None | Some("linear") => true,
                Some("nearest") => false,
                Some(f) => return Err(err(format!("texture filter {f:?}: linear or nearest"))),
            };
            let repeat = match t.wrap.as_deref() {
                None | Some("repeat") => true,
                Some("clamp") => false,
                Some(w) => return Err(err(format!("texture wrap {w:?}: repeat or clamp"))),
            };
            textures.push(PackTexture {
                id: t.id,
                source,
                linear,
                repeat,
            });
        }
        // The entity stage reads the coloured lights and the shadow map as the material's does.
        let unlit = raw.material.is_none() && raw.entity.is_none();
        let lit = "a [material] or an [entity]";
        if !raw.lights.is_empty() && unlit {
            return Err(err(format!("no stage reads the lights: give it {lit}")));
        }
        if !raw.particle_lights.is_empty() && unlit {
            return Err(err(format!(
                "no stage reads the particle lights: give it {lit}"
            )));
        }
        if raw.particle_lights.len() > MAX_PARTICLE_LIGHTS {
            return Err(err(format!(
                "{} [[particle_lights]]; a pack may declare {MAX_PARTICLE_LIGHTS}",
                raw.particle_lights.len()
            )));
        }
        for l in &raw.particle_lights {
            if l.particles.is_empty() {
                return Err(err("a [[particle_lights]] entry needs particles".into()));
            }
            if l.color.iter().any(|c| !(0.0..=1.0).contains(c)) {
                return Err(err(format!(
                    "particle light color {:?} is not in 0..=1 per channel",
                    l.color
                )));
            }
            if !(0.25..=16.0).contains(&l.reach) {
                return Err(err(format!(
                    "particle light reach {} is not in 0.25..=16",
                    l.reach
                )));
            }
        }
        if raw.lights.len() > MAX_LIGHTS {
            return Err(err(format!(
                "{} [[lights]]; a pack may declare {MAX_LIGHTS}",
                raw.lights.len()
            )));
        }
        if let Some(l) = raw
            .lights
            .iter()
            .find(|l| l.color.iter().any(|c| !(0.0..=4.0).contains(c)))
        {
            return Err(err(format!(
                "light color {:?} is not in 0..=4 per channel",
                l.color
            )));
        }
        if raw
            .lights
            .iter()
            .any(|l| l.blocks.is_empty() || l.blocks.iter().any(String::is_empty))
        {
            return Err(err("a [[lights]] entry needs blocks".into()));
        }
        if raw.entity.is_none()
            && raw
                .entity_materials
                .iter()
                .any(|m| !m.entities.is_empty() || !m.block_entities.is_empty())
        {
            return Err(err(
                "no stage reads the entity materials: give it an [entity]".into(),
            ));
        }
        if raw.entity_materials.len() > MAX_ENTITY_MATERIALS {
            return Err(err(format!(
                "{} [[entity_materials]]; a pack may declare {MAX_ENTITY_MATERIALS}",
                raw.entity_materials.len()
            )));
        }
        for m in &raw.entity_materials {
            if !(1..=MAX_ENTITY_MATERIAL_ID).contains(&m.id) {
                return Err(err(format!(
                    "[[entity_materials]] id {} is not in 1..={MAX_ENTITY_MATERIAL_ID}",
                    m.id
                )));
            }
            let mut patterns = m.entities.iter().chain(&m.block_entities).chain(&m.items);
            if patterns.clone().next().is_none() || patterns.any(String::is_empty) {
                return Err(err(
                    "an [[entity_materials]] entry needs entities, block_entities or items".into(),
                ));
            }
        }
        if raw.biomes.len() > MAX_BIOMES {
            return Err(err(format!(
                "{} [[biomes]]; a pack may declare {MAX_BIOMES}",
                raw.biomes.len()
            )));
        }
        for b in &raw.biomes {
            if !(1..=MAX_BIOME_KEY).contains(&b.key) {
                return Err(err(format!(
                    "[[biomes]] key {} is not in 1..={MAX_BIOME_KEY}",
                    b.key
                )));
            }
            if b.biomes.is_empty() || b.biomes.iter().any(String::is_empty) {
                return Err(err("a [[biomes]] entry needs biomes".into()));
            }
        }
        let gpu_ms = match raw.budget.gpu_ms {
            Some(ms) if !(ms > 0.0 && ms <= f64::from(MAX_GPU_MS)) => {
                return Err(err(format!(
                    "budget.gpu_ms {ms} is not in (0, {MAX_GPU_MS}]"
                )));
            }
            ms => ms.map(|ms| ms as f32),
        };
        if let Jitter::While(id) = &jitter
            && !options.iter().any(|o| o.id == *id)
        {
            return Err(err(format!("frame.jitter: `{id}` is no option")));
        }
        if let Some(r) = &raw.reflection {
            if raw.material.is_none() {
                return Err(err("[reflection] needs [material]".into()));
            }
            if let Some(id) = &r.option
                && !options.iter().any(|o| o.id == *id)
            {
                return Err(err(format!("reflection.option: `{id}` is no option")));
            }
            if let Some(scale) = r.scale
                && !REFLECTION_SCALES.contains(&scale)
            {
                return Err(err(format!(
                    "[reflection] scale {scale} is not one of {REFLECTION_SCALES:?}"
                )));
            }
            if let Some(id) = &r.scale_option {
                let scale_ok = |v: f64| REFLECTION_SCALES.iter().any(|&s| v == f64::from(s));
                let valid = options.iter().any(|o| {
                    o.id == *id
                        && match &o.kind {
                            OptionKind::Bool { .. } => true,
                            OptionKind::Choice { values, .. } => (0..values.len())
                                .all(|i| o.kind.number(i as f64).is_some_and(scale_ok)),
                            _ => false,
                        }
                });
                if !valid {
                    return Err(err(format!(
                        "reflection.scale_option: `{id}` is no bool or choice of scales in \
                         {REFLECTION_SCALES:?}"
                    )));
                }
            }
        }
        if let Some(s) = &raw.shadow {
            if unlit && raw.post.is_empty() {
                return Err(err("[shadow] needs [material], [entity] or [[post]]".into()));
            }
            if !SHADOW_RESOLUTIONS.contains(&s.resolution) {
                return Err(err(format!(
                    "shadow.resolution {} is not in {SHADOW_RESOLUTIONS:?}",
                    s.resolution
                )));
            }
            if !SHADOW_DISTANCES.contains(&s.distance) {
                return Err(err(format!(
                    "shadow.distance {} is not in {SHADOW_DISTANCES:?}",
                    s.distance
                )));
            }
            if let Some(id) = &s.option
                && !options.iter().any(|o| o.id == *id)
            {
                return Err(err(format!("shadow.option: `{id}` is no option")));
            }
            if let Some(id) = &s.entities_option
                && !options
                    .iter()
                    .any(|o| o.id == *id && matches!(o.kind, OptionKind::Bool { .. }))
            {
                return Err(err(format!(
                    "shadow.entities_option: `{id}` is no bool option"
                )));
            }
            let resolution = |v: f64| v.fract() == 0.0 && SHADOW_RESOLUTIONS.contains(&(v as u32));
            if let Some(id) = &s.resolution_option
                && !numbers_in(&options, id, resolution)
            {
                return Err(err(format!(
                    "shadow.resolution_option: `{id}` is no int or choice of resolutions in \
                     {SHADOW_RESOLUTIONS:?}"
                )));
            }
            let distance = |v: f64| SHADOW_DISTANCES.contains(&(v as f32));
            if let Some(id) = &s.distance_option
                && !numbers_in(&options, id, distance)
            {
                return Err(err(format!(
                    "shadow.distance_option: `{id}` is no int or choice of distances in \
                     {SHADOW_DISTANCES:?}"
                )));
            }
        }
        if let Some(sky) = &raw.sky {
            if let Some(clouds) = &sky.clouds {
                match clouds {
                    SkyClouds::On | SkyClouds::Off => {}
                    SkyClouds::Option(id) => {
                        if !declared(id) {
                            return Err(err(format!("sky.clouds: `{id}` is no option")));
                        }
                    }
                    SkyClouds::Values { option: id, values } => {
                        let Some(option) = options.iter().find(|o| o.id == *id) else {
                            return Err(err(format!("sky.clouds: `{id}` is no option")));
                        };
                        if values.is_empty() {
                            return Err(err("sky.clouds.values: can't be empty".into()));
                        }
                        match &option.kind {
                            OptionKind::Choice {
                                values: choices, ..
                            } => {
                                if let Some(v) = values
                                    .iter()
                                    .copied()
                                    .find(|v| !usize::try_from(*v).is_ok_and(|i| i < choices.len()))
                                {
                                    return Err(err(format!(
                                        "sky.clouds.values: {v} is not an index of choice `{id}` \
                                         (0..{})",
                                        choices.len()
                                    )));
                                }
                            }
                            OptionKind::Int { min, max, .. } => {
                                if let Some(v) =
                                    values.iter().copied().find(|v| !(*min..=*max).contains(v))
                                {
                                    return Err(err(format!(
                                        "sky.clouds.values: {v} is not in {min}..={max} for int \
                                         `{id}`"
                                    )));
                                }
                            }
                            OptionKind::Bool { .. } | OptionKind::Float { .. } => {
                                return Err(err(format!(
                                    "sky.clouds.values: `{id}` is no int or choice option"
                                )));
                            }
                        }
                    }
                }
            }
            let tilt = |v: f64| SUN_PATH_ROTATIONS.contains(&(v as f32));
            if let Some(id) = &sky.sun_path_rotation_option
                && !numbers_in(&options, id, tilt)
            {
                return Err(err(format!(
                    "sky.sun_path_rotation_option: `{id}` is no int or choice of tilts in {}..={}",
                    SUN_PATH_ROTATIONS.start(),
                    SUN_PATH_ROTATIONS.end()
                )));
            }
            if let Some(days) = sky.moon_period
                && !MOON_PERIODS.contains(&days)
            {
                return Err(err(format!(
                    "[sky] moon_period {days} is not in {MOON_PERIODS:?}"
                )));
            }
            if let Some(id) = &sky.moon_period_option {
                if sky.moon_period.is_none() {
                    return Err(err("[sky] moon_period_option needs moon_period".into()));
                }
                if !options.iter().any(|o| o.id == *id) {
                    return Err(err(format!("sky.moon_period_option: `{id}` is no option")));
                }
            }
        }
        let displacement = match raw.displacement {
            Some(_) if raw.material.is_none() => {
                return Err(err("[displacement] needs [material]".into()));
            }
            Some(d) if !DISPLACEMENT_DISTANCES.contains(&d.distance) => {
                return Err(err(format!(
                    "displacement.distance {} is not in {DISPLACEMENT_DISTANCES:?}",
                    d.distance
                )));
            }
            Some(d) if !DISPLACEMENT_CELLS.contains(&d.cells) => {
                return Err(err(format!(
                    "displacement.cells {} is not in {DISPLACEMENT_CELLS:?}",
                    d.cells
                )));
            }
            Some(d) => {
                if let Some(id) = &d.option
                    && !options
                        .iter()
                        .any(|o| o.id == *id && matches!(o.kind, OptionKind::Bool { .. }))
                {
                    return Err(err(format!(
                        "displacement.option: `{id}` is no bool option"
                    )));
                }
                if let Some(id) = &d.steps_option
                    && !options
                        .iter()
                        .any(|o| o.id == *id && matches!(o.kind, OptionKind::Bool { .. }))
                {
                    return Err(err(format!(
                        "displacement.steps_option: `{id}` is no bool option"
                    )));
                }
                if let Some(id) = &d.cells_option
                    && !options.iter().any(|o| {
                        o.id == *id
                            && matches!(&o.kind, OptionKind::Choice { values, .. } if values
                                .iter()
                                .all(|v| v.parse().is_ok_and(|c| DISPLACEMENT_CELLS.contains(&c))))
                    })
                {
                    return Err(err(format!(
                        "displacement.cells_option: `{id}` is no choice of cell counts in \
                         {DISPLACEMENT_CELLS:?}"
                    )));
                }
                Some(Displacement {
                    distance: d.distance,
                    cells: d.cells,
                    option: d.option,
                    cells_option: d.cells_option,
                    steps_option: d.steps_option,
                })
            }
            None => None,
        };
        Ok(Manifest {
            id: raw.id,
            name: raw.name,
            version: raw.version,
            description: raw.description,
            authors: raw.authors,
            license: raw.license,
            shared: raw.shared,
            sky: raw.sky,
            material: raw.material,
            vertex: raw.vertex,
            weather: raw.weather,
            post: raw.post,
            tonemap: raw.tonemap,
            entity: raw.entity,
            blend,
            primaries,
            material_coverage,
            material_translucent_coverage,
            entity_coverage,
            entity_hand,
            entity_surface,
            entity_maps,
            surface_material,
            surface_albedo,
            translucent_surface,
            fog,
            jitter,
            engine_antialiasing,
            runs_while,
            options,
            pages,
            tags: raw.tags,
            materials: raw.materials,
            textures,
            lights: raw.lights,
            particle_lights: raw.particle_lights,
            entity_materials: raw.entity_materials,
            biomes: raw.biomes,
            budget: Budget { gpu_ms },
            reflection: raw.reflection,
            shadow: raw.shadow,
            displacement,
            ray_tracing: raw.ray_tracing,
            motion: raw.motion,
            post_opaque: raw.post_opaque,
            blocks: raw.blocks,
            block_grid_size,
            kept,
        })
    }

    /// The tags of each block sprite `(name, layer)` that has any, as `(layer, bits)` in
    /// layer order: what the material stage's `MaterialInput.tags` reads.
    pub fn sprite_tags<'a>(
        &self,
        sprites: impl IntoIterator<Item = (&'a str, u32)>,
    ) -> Vec<(u32, u32)> {
        // Identical stills share one layer under several names: their tags are or-ed
        // together, so each layer is one case of the shader's `switch`.
        let mut layers = std::collections::BTreeMap::<u32, u32>::new();
        for (name, layer) in sprites {
            let bits = self
                .tags
                .iter()
                .enumerate()
                .filter(|(_, t)| t.matches(name))
                .fold(0, |bits, (i, _)| bits | 1 << i);
            if bits != 0 {
                *layers.entry(layer).or_default() |= bits;
            }
        }
        layers.into_iter().collect()
    }

    /// The material id of each block sprite `(name, layer)` that has one, as `(layer, id)` in
    /// layer order: what the material stage's `MaterialInput.material` reads.
    pub fn sprite_materials<'a>(
        &self,
        sprites: impl IntoIterator<Item = (&'a str, u32)>,
    ) -> Vec<(u32, u32)> {
        // Identical stills share one layer under several names: the earliest entry any of
        // them matches decides, whatever order the names come in.
        let mut layers = std::collections::BTreeMap::<u32, usize>::new();
        for (name, layer) in sprites {
            if let Some(entry) = self.materials.iter().position(|m| m.matches(name)) {
                let best = layers.entry(layer).or_insert(entry);
                *best = entry.min(*best);
            }
        }
        layers
            .into_iter()
            .map(|(layer, entry)| (layer, self.materials[entry].id))
            .collect()
    }

    /// The layer of each name of each `[[textures]]` entry with `sprites`, in manifest order, in
    /// the game's block sprites `(name, layer)`: `None` for a name no sprite has. What the
    /// renderer copies the entry's layers from.
    pub fn sprite_textures<'a>(
        &self,
        sprites: impl IntoIterator<Item = (&'a str, u32)>,
    ) -> Vec<Vec<Option<u32>>> {
        let layers: std::collections::HashMap<&str, u32> = sprites.into_iter().collect();
        self.textures
            .iter()
            .filter_map(|t| match &t.source {
                TextureSource::Sprites(names) => Some(
                    names
                        .iter()
                        .map(|n| layers.get(n.as_str()).copied())
                        .collect(),
                ),
                TextureSource::File { .. } => None,
            })
            .collect()
    }

    /// The `blocks` lists in `block.properties`' form, for matching them against block states,
    /// a block tag (`#logs`) as `%logs`. Empty without any.
    pub fn material_blocks(&self) -> String {
        let word = |b: &String| {
            b.strip_prefix('#')
                .map_or_else(|| b.clone(), |t| format!("%{t}"))
        };
        self.materials
            .iter()
            .filter(|m| !m.blocks.is_empty())
            .map(|m| {
                format!(
                    "block.{}={}\n",
                    m.id,
                    m.blocks.iter().map(word).collect::<Vec<_>>().join(" ")
                )
            })
            .collect()
    }

    /// Whether a `[[materials]] blocks` list names a block tag, which the world's tags resolve.
    pub fn material_block_tags(&self) -> bool {
        self.materials
            .iter()
            .flat_map(|m| &m.blocks)
            .any(|b| b.starts_with('#'))
    }

    /// Which of `layers` sprite layers draw in the translucent pass, by `materials` as
    /// `sprite_materials` gives them: empty when none does.
    pub fn translucent_layers(&self, materials: &[(u32, u32)], layers: usize) -> Vec<bool> {
        let mut out = vec![false; layers];
        for (layer, id) in materials {
            if self.materials.iter().any(|m| m.translucent && m.id == *id)
                && let Some(l) = out.get_mut(*layer as usize)
            {
                *l = true;
            }
        }
        if out.contains(&true) { out } else { Vec::new() }
    }

    /// The `[[lights]]` colour of the block `name` (`namespace:path`): the first entry with a
    /// matching pattern.
    pub fn light_of(&self, name: &str) -> Option<[f32; 3]> {
        light_color(&self.lights, name)
    }

    /// The pack targets its post passes write (`[[post]] output`), in the order first
    /// written, with their scale; not the kept textures an `output` names.
    pub fn post_targets(&self) -> Vec<(&str, f32)> {
        let mut out: Vec<(&str, f32)> = Vec::new();
        for p in &self.post {
            if let Some(name) = &p.output
                && !out.iter().any(|t| t.0 == name)
                && !self.kept.resources.iter().any(|r| r.name == *name)
            {
                out.push((name, p.scale.unwrap_or(1.0)));
            }
        }
        out
    }

    /// Whether the pack declares kept resources or compute passes.
    pub fn computes(&self) -> bool {
        !self.kept.resources.is_empty()
            || !self.kept.before_world.is_empty()
            || self.post.iter().any(|p| p.compute)
    }

    /// Every WGSL file the manifest names, shared files first, each once.
    pub fn files(&self) -> Vec<&str> {
        let mut files: Vec<&str> = Vec::new();
        let stages = self
            .sky
            .iter()
            .chain(&self.material)
            .chain(&self.vertex)
            .chain(&self.weather)
            .chain(&self.post)
            .chain(&self.tonemap)
            .chain(&self.entity)
            .chain(&self.kept.before_world);
        for file in self
            .shared
            .iter()
            .chain(self.shadow.iter().filter_map(|s| s.file.as_ref()))
            .chain(self.shadow.iter().filter_map(|s| s.entity_file.as_ref()))
            .chain(stages.flat_map(|s| s.files.iter().chain(std::iter::once(&s.file))))
        {
            if !files.contains(&file.as_str()) {
                files.push(file);
            }
        }
        files
    }
}

/// Whether `id` is an `int` option or a `choice` whose every value stands for a number
/// (`OptionKind::number`) that `valid` takes.
fn numbers_in(options: &[PackOption], id: &str, valid: impl Fn(f64) -> bool) -> bool {
    options.iter().any(|o| {
        o.id == id
            && match &o.kind {
                OptionKind::Int { min, max, .. } => {
                    valid(f64::from(*min)) && valid(f64::from(*max))
                }
                OptionKind::Choice { values, .. } => {
                    (0..values.len()).all(|i| o.kind.number(i as f64).is_some_and(&valid))
                }
                _ => false,
            }
    })
}

/// Whether `name` is `name` or `namespace:name` in a resource location's characters, as the
/// world's tags and sprites are named: `logs`, `c:ores`, `minecraft:mineable/axe`, not `#logs`,
/// `:logs` or `a:b:c`. For a `[[materials]] blocks` tag after its `#`, or a `[[textures]]` sprite.
fn resource_name(name: &str) -> bool {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    let part = |s: &str, slash: bool| {
        !s.is_empty()
            && s.chars()
                .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | '-') || slash && c == '/')
    };
    part(namespace, false) && part(path, true)
}

/// A WGSL identifier the renderer leaves to packs: ASCII, not starting
/// with a digit, `_` or the renderer's own `horizon_` prefix.
pub fn pack_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.len() <= 64
        && !name.starts_with("horizon_")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPage {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "default_columns")]
    columns: u8,
    items: Vec<String>,
}

fn default_columns() -> u8 {
    2
}

/// `[[pages]]` checked against the options: known ids, each page's own id once, links to
/// other pages only, and every page and option reached from the first page.
fn check_pages(raw: Vec<RawPage>, options: &[PackOption]) -> Result<Vec<OptionPage>, String> {
    let pages = read_pages(&raw, options)?;
    if pages.is_empty() {
        return Ok(pages);
    }
    let (mut seen, mut next, mut shown) = (
        vec![false; pages.len()],
        vec![0],
        vec![false; options.len()],
    );
    seen[0] = true;
    while let Some(at) = next.pop() {
        for item in &pages[at].items {
            match *item {
                PageItem::Option(i) => shown[i] = true,
                PageItem::Page(i) if !seen[i] => {
                    seen[i] = true;
                    next.push(i);
                }
                _ => {}
            }
        }
    }
    if let Some(i) = seen.iter().position(|s| !s) {
        return Err(format!(
            "page {:?} can't be reached from the first page, {:?}",
            pages[i].id, pages[0].id
        ));
    }
    if let Some(i) = shown.iter().position(|s| !s) {
        return Err(format!(
            "option {:?} is on no page the settings reach",
            options[i].id
        ));
    }
    Ok(pages)
}

fn read_pages(raw: &[RawPage], options: &[PackOption]) -> Result<Vec<OptionPage>, String> {
    if raw.len() > MAX_PAGES {
        return Err(format!(
            "{} pages; a pack may declare {MAX_PAGES}",
            raw.len()
        ));
    }
    for (i, page) in raw.iter().enumerate() {
        if !pack_identifier(&page.id) {
            return Err(format!(
                "page {:?}: the id must be a letter, then letters, digits or _, up to 64",
                page.id
            ));
        }
        if raw[..i].iter().any(|p| p.id == page.id) {
            return Err(format!("page {:?} is declared twice", page.id));
        }
    }
    raw.iter()
        .enumerate()
        .map(|(at, page)| {
            let fail = |e: String| format!("page {:?}: {e}", page.id);
            if page.name.trim().is_empty() {
                return Err(fail("needs a name".into()));
            }
            if !(1..=2).contains(&page.columns) {
                return Err(fail(format!("columns = {}; 1 or 2", page.columns)));
            }
            if page.items.len() > MAX_PAGE_ITEMS {
                return Err(fail(format!(
                    "{} items; a page may hold {MAX_PAGE_ITEMS}",
                    page.items.len()
                )));
            }
            let mut items = Vec::with_capacity(page.items.len());
            for item in &page.items {
                let item = if item.is_empty() {
                    PageItem::Empty
                } else if let Some(link) = item.strip_prefix("page:") {
                    match raw.iter().position(|p| p.id == link) {
                        Some(i) if i == at => return Err(fail("links to itself".into())),
                        Some(i) => PageItem::Page(i),
                        None => return Err(fail(format!("no page {link:?} to link to"))),
                    }
                } else {
                    match options.iter().position(|o| o.id == *item) {
                        Some(i) => PageItem::Option(i),
                        None => return Err(fail(format!("no option {item:?}"))),
                    }
                };
                if item != PageItem::Empty && items.contains(&item) {
                    return Err(fail(format!(
                        "{:?} is on the page twice",
                        page.items[items.len()]
                    )));
                }
                items.push(item);
            }
            Ok(OptionPage {
                id: page.id.clone(),
                name: page.name.clone(),
                description: page.description.clone(),
                columns: page.columns,
                items,
            })
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTexture {
    id: String,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    sprites: Option<Vec<String>>,
    #[serde(default)]
    filter: Option<String>,
    #[serde(default)]
    wrap: Option<String>,
    #[serde(default)]
    depth: Option<u32>,
}

impl RawOption {
    fn check(self) -> Result<PackOption, String> {
        if !pack_identifier(&self.id) {
            return Err(
                "the id must be a WGSL identifier: a letter, then letters, digits or _, up to 64, not starting with horizon_".into(),
            );
        }
        let int = |v: &toml::Value| {
            v.as_integer()
                .and_then(|i| i32::try_from(i).ok())
                .ok_or_else(|| format!("{v} is not a 32-bit integer"))
        };
        let float = |v: &toml::Value| {
            v.as_float()
                .or_else(|| v.as_integer().map(|i| i as f64))
                .map(|f| f as f32)
                .filter(|f| f.is_finite())
                .ok_or_else(|| format!("{v} is not a finite 32-bit number"))
        };
        let need = |v: Option<toml::Value>, key: &str| v.ok_or_else(|| format!("needs {key}"));
        let unused = |present: bool, key: &str| {
            if present {
                Err(format!("{key} doesn't apply to type = {:?}", self.kind))
            } else {
                Ok(())
            }
        };
        let kind = match self.kind.as_str() {
            "bool" => {
                unused(self.min.is_some() || self.max.is_some(), "min/max")?;
                unused(self.step.is_some(), "step")?;
                unused(self.values.is_some(), "values")?;
                let default = self
                    .default
                    .as_bool()
                    .ok_or("default must be true or false")?;
                OptionKind::Bool { default }
            }
            "float" => {
                unused(self.values.is_some(), "values")?;
                let (min, max) = (
                    float(&need(self.min, "min")?)?,
                    float(&need(self.max, "max")?)?,
                );
                let default = float(&self.default)?;
                // The endpoints may both fit f32 even when their difference does not.
                let range = f64::from(max) - f64::from(min);
                let step = self.step.map_or((range / 100.0) as f32, |s| s as f32);
                if !(min < max && (min..=max).contains(&default)) {
                    return Err(format!("needs min < max and default in [{min}, {max}]"));
                }
                if !(step.is_finite() && step > 0.0 && f64::from(step) <= range) {
                    return Err(format!("step {step} is not in (0, max - min]"));
                }
                OptionKind::Float {
                    default,
                    min,
                    max,
                    step,
                }
            }
            "int" => {
                unused(self.step.is_some(), "step")?;
                unused(self.values.is_some(), "values")?;
                let (min, max) = (int(&need(self.min, "min")?)?, int(&need(self.max, "max")?)?);
                let default = int(&self.default)?;
                if !(min < max && (min..=max).contains(&default)) {
                    return Err(format!("needs min < max and default in [{min}, {max}]"));
                }
                OptionKind::Int { default, min, max }
            }
            "choice" => {
                unused(self.min.is_some() || self.max.is_some(), "min/max")?;
                unused(self.step.is_some(), "step")?;
                let values = self.values.ok_or("needs values")?;
                if !(2..=32).contains(&values.len()) {
                    return Err("needs 2 to 32 values".into());
                }
                if values
                    .iter()
                    .enumerate()
                    .any(|(i, v)| v.trim().is_empty() || values[..i].contains(v))
                {
                    return Err("values must be distinct and not empty".into());
                }
                let default = self
                    .default
                    .as_str()
                    .and_then(|d| values.iter().position(|v| v == d))
                    .ok_or("default must be one of the values")?;
                OptionKind::Choice {
                    values,
                    default: default as u32,
                }
            }
            other => {
                return Err(format!("type {other:?} is not bool, float, int or choice"));
            }
        };
        Ok(PackOption {
            id: self.id,
            name: self.name,
            description: self.description,
            kind,
        })
    }
}

impl OptionKind {
    /// The WGSL type of the option's `override`.
    pub fn wgsl_type(&self) -> &'static str {
        match self {
            OptionKind::Bool { .. } => "bool",
            OptionKind::Float { .. } => "f32",
            OptionKind::Int { .. } => "i32",
            OptionKind::Choice { .. } => "u32",
        }
    }

    /// The number the pipeline constant `value` stands for: an `int`'s own, the value a
    /// `choice` picks read as a number; none for other kinds, or a choice that is no number.
    pub fn number(&self, value: f64) -> Option<f64> {
        match self {
            OptionKind::Int { .. } => Some(value),
            OptionKind::Choice { values, .. } => values.get(value as usize)?.parse().ok(),
            _ => None,
        }
    }

    /// The default as the pipeline constant wgpu takes.
    pub fn default_constant(&self) -> f64 {
        match *self {
            OptionKind::Bool { default } => f64::from(u8::from(default)),
            OptionKind::Float { default, .. } => f64::from(default),
            OptionKind::Int { default, .. } => f64::from(default),
            OptionKind::Choice { default, .. } => f64::from(default),
        }
    }
}
