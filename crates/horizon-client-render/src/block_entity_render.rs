//! Block-entity renderers (`BlockEntityRenderers`): chests (single, double,
//! trapped, ender, copper), shulker boxes, banners, skulls and heads, bells,
//! decorated pots, conduits, enchanting-table and lectern books and copper
//! golem statues, End portals and End gateways. Models are vanilla's baked `LayerDefinitions` layers
//! (`entity-models.json`); transforms, animation and textures follow each
//! vanilla renderer. Faces carry their tint and world normal: the entity
//! shader (and a shader pack) applies `minecraft_mix_light` from the normal, as
//! vanilla's does.
use crate::{
    Result,
    bidi::visual,
    block_entity_anim::{self, EnchantingBook},
    breaking::entity_geometry,
    distant_decorations::DistantDecorations,
    fast_hash::{FxHashMap, FxHasher},
    font::{Font, Glyph},
    gfx::{BannerDraws, mark_oit},
    hud::Rect,
    mesher::{CULL_BACK, Vertex, cull_back},
    models::load_visibility,
    signs::{self, SignData, SignText},
    text::{Style, Text},
    world::World,
};
use glam::{DVec3, Mat4, Quat, Vec3};
use horizon_assets::resource_source::{ResourceRoot, ResourceSource};
use horizon_core::geometry::{
    Direction,
    trig::{self, Mth},
};
use horizon_world::{
    block_render::FaceVisibility,
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    f32::consts::PI,
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, PoisonError, RwLock, atomic::Ordering},
};

mod beams;
mod cache;
mod classify;
mod draw;
mod model;
#[path = "decorated_pot_patterns.rs"]
mod pot_patterns;
mod render_loop;
mod sign_text;
mod still_skulls;

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "block_entity_render_tests.rs"]
mod cache_behavior_tests;

pub(crate) use beams::unit_beam;
pub use beams::{
    BeamShape, END_GATEWAY_LAYER, END_PORTAL_LAYER, GatewayBeam, beacon_beam, beam, gateway_beam,
};
use beams::{end_portal_transform, portal_cube};
use cache::*;
pub use classify::DYES;
#[cfg(test)]
use classify::classify;
use classify::{book_pose, classify_block, frac, sign};
use model::{
    FULL_BRIGHT, around, clockwise, collect_flag_quads, direction_rotation, emit_flag_layer,
    extended_christmas, is_baked_lights, opposite, pack_color, part_transform, step, y_rot,
};
#[cfg(test)]
use model::{FlagQuads, collect_part_quads};
pub use model::{Paint, diffuse, diffuse_lights, draw_part, vertex_light};
pub(crate) use sign_text::SIGN_OFFSET;
#[cfg(test)]
use sign_text::first_line;
pub use sign_text::{TEXT_OVER_OUTLINE, push_text};
use sign_text::{
    draw_text, sign_outline_near, sign_source, sign_text_animated, sign_text_calls, sign_text_near,
};
use still_skulls::StillSkulls;
pub use still_skulls::{
    Rest, SkullCandidates, SkullCorner, SkullInstance, SkullRun, SkullSection, SkullWorld,
    StillSkullFrame,
};

/// Which block-entity animation slice [`Scene::anim`] is queried for, so callers
/// avoid `world.block()` and lookups across unrelated animation maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimKind {
    Shulker,
    Bell,
    DecoratedPot,
    Skull,
    Gateway,
    Conduit,
    Book,
}

/// Block-entity fields the level ticks, at one position (vanilla's own field
/// values; extraction to render state happens here as in each renderer).
#[derive(Clone, Debug, Default)]
pub struct BlockAnim {
    /// `ShulkerBoxBlockEntity` progress and progressOld.
    pub shulker: (f32, f32),
    /// `BellBlockEntity.ticks` and the click direction while `shaking`.
    pub bell_ticks: i32,
    pub bell_shake: Option<&'static str>,
    /// `ConduitBlockEntity` tickCount, isActive, isHunting and activeRotation.
    pub conduit: (i32, bool, bool, f32),
    /// `SkullBlockEntity` isAnimating and animationTickCount.
    pub skull: (bool, i32),
    /// `DecoratedPotBlockEntity` decorations as item ids: back, left, right, front.
    pub sherds: [Option<String>; 4],
    /// `DecoratedPotRenderState` wobble style (positive) and progress.
    pub wobble: Option<(bool, f32)>,
    /// `EnchantingTableBlockEntity` book fields.
    pub book: EnchantingBook,
    /// `TheEndGatewayBlockEntity` age and teleportCooldown.
    pub gateway: (i64, i32),
}

/// One `submitText` call (`AbstractSignRenderer.submitSignText`).
#[derive(Clone, Debug, PartialEq)]
pub struct TextCall {
    pub matrix: Mat4,
    pub x: f32,
    pub y: f32,
    pub text: String,
    pub style: Style,
    /// ARGB.
    pub color: u32,
    /// ARGB outline colour, 0 for none.
    pub outline: u32,
    /// Horizon packed light (sky*16 | block*16 << 8).
    pub light: u32,
    /// HDR emission tier of its glyphs (`mesher::hdr_tier`), 0 for none: glowing sign text
    /// shines in HDR output and in shader packs (`horizonTier`), as full-bright text does in SDR.
    pub tier: u8,
}
impl TextCall {
    /// The call as [`push_text`] reads it.
    pub fn run(&self) -> TextRun<'_> {
        TextRun {
            matrix: self.matrix,
            x: self.x,
            y: self.y,
            text: &self.text,
            style: &self.style,
            color: self.color,
            outline: self.outline,
            light: self.light,
            tier: self.tier,
        }
    }
}

/// A line of text [`push_text`] lays out, borrowing its text: a [`TextCall`]'s, or one a mod
/// draws each frame, which then allocates nothing.
#[derive(Clone, Copy, Debug)]
pub struct TextRun<'a> {
    pub matrix: Mat4,
    pub x: f32,
    pub y: f32,
    pub text: &'a str,
    pub style: &'a Style,
    /// ARGB.
    pub color: u32,
    /// ARGB outline colour, 0 for none.
    pub outline: u32,
    /// Horizon packed light (sky*16 | block*16 << 8).
    pub light: u32,
    /// HDR glyph emission tier, 0 for none.
    pub tier: u8,
}

/// The game can wrap a live block entity's draw. Selected states must stay
/// in the frame stream, even if the stock model would normally be instanced.
pub trait Submission {
    /// One byte per state. Any nonzero value selects the state. The same
    /// allocation lives through all frames using the same routing table.
    fn states(&self) -> &Arc<[u8]>;

    /// Whether a breaking overlay still has its stock model under it.
    fn draws_crack(&self, pos: [i32; 3]) -> bool;

    /// Draw instead of, or around, this renderer. The callback draws just
    /// the stock geometry at its place in the frame's vertex stream.
    fn submit(
        &self,
        pos: [i32; 3],
        state: u32,
        out: &mut Vec<Vertex>,
        stock: &dyn Fn(&mut Vec<Vertex>),
    );
}

/// Inputs from the game for one frame of block-entity rendering.
pub struct Scene<'a> {
    pub camera: DVec3,
    /// `isScoping` in first person: glowing sign text is outlined at any distance.
    pub spyglass_outline: bool,
    /// `Camera.rotation` (conduit eyes face the camera).
    pub orientation: Quat,
    /// Ticked block-entity state for a known block-entity kind at a position.
    pub anim: &'a dyn Fn([i32; 3], AnimKind) -> BlockAnim,
    /// When set, sign text is recorded here as text calls instead of drawn.
    pub texts: Option<&'a std::cell::RefCell<Vec<TextCall>>>,
    pub partial: f32,
    pub game_time: i64,
    /// `Level.getMaxY` (End gateway beams while spawning).
    pub max_y: i32,
    pub world: &'a World,
    pub sprites: &'a HashMap<String, Rect>,
    /// The packs' OptiFine emissive overlays of the sprites.
    pub emissive: &'a horizon_optifine::emissive::Emissive,
    /// Atlas sprites that contain a texel with fractional alpha. Static
    /// geometry stays on the cutout pipeline; these models keep the blended
    /// entity path so resource packs retain their alpha behavior.
    pub translucent_sprites: &'a HashSet<String>,
    /// Changes on every atlas/resource reload, even if sprite rectangles do not.
    pub atlas_revision: u64,
    pub nether: bool,
    /// Stored chest lid openness (`ChestLidController.getOpenNess`) at a position.
    pub lid: &'a dyn Fn([i32; 3]) -> f32,
    /// Sign block-entity data at a position.
    pub sign: &'a dyn Fn([i32; 3]) -> Option<&'a SignData>,
    /// Monotonic revision of the sign store backing `sign` (e.g.
    /// `World::block_entities.sign_revision()`). When `Some(rev)` matches a
    /// cached sign entry's revision, deep `SignData` comparison is skipped.
    /// `None` always compares `SignData` directly.
    pub sign_revision: Option<u64>,
    /// Visits banner layers at a position: pattern texture and RGB tint, bottom first.
    pub banner: &'a dyn Fn([i32; 3], &mut dyn FnMut(&str, u32)),
    /// The skin sprite a `player_head` shows at a position (`SkullBlockRenderer`
    /// profile → skin): a downloaded `skins/<sha1>` slot or the profile's
    /// `DefaultPlayerSkin` fallback; None keeps `SKIN_BY_TYPE` (`DefaultPlayerSkin.getDefaultTexture`, slim steve).
    pub skull: &'a dyn Fn([i32; 3]) -> Option<String>,
    /// Font glyph: atlas cell (none for blank glyphs such as the space), box and advance.
    pub glyph: &'a dyn Fn(char) -> Glyph,
    /// Font providers, effects and random glyphs for styled sign text.
    pub font: Option<&'a Font>,
    /// Changes whenever a sign's text may come out differently: `Font::epoch`, as `glyph`
    /// may answer differently, and `lang::generation`, for translatable text. Sign text
    /// laid out under another value is laid out again.
    pub glyphs: (u64, u64),
    /// Per-block visibility for dynamic, animated, or uncached models. Bounds
    /// are world-space and conservatively include model animation extents.
    pub dynamic_visible: Option<&'a dyn Fn([i32; 3], u32, DVec3, DVec3) -> bool>,
    /// Live world only, never item, GUI or detached block draws.
    pub submission: Option<&'a dyn Submission>,
    /// Simplify Decorations Past: blocks past which signs draw no text and banners do
    /// not wave; 0 is off.
    pub simple_from: u32,
}

impl Scene<'_> {
    fn submission_for(&self, state: u32) -> Option<&dyn Submission> {
        self.submission.filter(|s| {
            s.states()
                .get(state as usize)
                .is_some_and(|&mask| mask != 0)
        })
    }
}

/// Empty by default (a dedicated server): no state has a block entity model.
#[derive(Default)]
pub struct BlockEntityRenderer {
    vanilla: Arc<BlockEntityShapes>,
    /// What draws: `vanilla`, or the packs' custom entity models over it.
    shapes: RwLock<Arc<BlockEntityShapes>>,
    kinds: Kinds,
    /// Item id to its `PROVIDES_POTTERY_PATTERN` side texture (`Sheets.DECORATED_POT_MAPPER`).
    pot_patterns: std::sync::RwLock<HashMap<String, String>>,
    /// `Block.shouldRenderFace` for End gateway faces (its occlusion pair cache needs a lock).
    visibility: Option<Mutex<FaceVisibility>>,
    sign_texts: Mutex<SignTexts>,
    /// Stable model geometry, relative to its block, for cacheable entities.
    static_geometry: Mutex<StaticGeometry>,
    /// Still skulls and heads, drawn as instances.
    still: Mutex<StillSkulls>,
    /// The signs and banners drawn simply ([`Scene::simple_from`]).
    distant: Mutex<DistantDecorations<[i32; 3]>>,
}
/// Independent section inputs to cached block-entity geometry. `mesh` changes
/// on every upload (including light updates); `block_entities` changes only
/// when that section's block-entity membership or states change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticSectionRevision {
    pub mesh: u64,
    pub block_entities: u64,
}
/// The block-entity models and what is baked from them: vanilla's, or the packs' custom entity
/// models over them ([`crate::block_entity_cem`]).
#[derive(Default)]
pub struct BlockEntityShapes {
    models: HashMap<&'static str, ModelPart>,
    /// Closed chest geometry by chest model: dimension lighting, horizontal facing.
    closed_chests: HashMap<&'static str, [[Vec<Vertex>; 4]; 2]>,
    /// Closed shulker box geometry: dimension lighting, facing (`SHULKER_FACINGS`).
    closed_shulkers: Option<[[Vec<Vertex>; 6]; 2]>,
    /// A `.jem`'s texture (atlas name) by model, drawn instead of vanilla's.
    textures: HashMap<&'static str, String>,
}
/// The chest models, each baked with its lid closed.

#[derive(Clone)]
pub struct StaticSectionSnapshot {
    pub section: [i32; 3],
    pub origin: [i32; 3],
    pub revision: u64,
    pub entities: u32,
    pub vertices: Arc<[Vertex]>,
    /// Holds sign text, which blends where a pack's font has partly clear pixels.
    pub blended: bool,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct StaticCacheFrameStats {
    /// Number of per-section CPU snapshots rebuilt this frame.
    pub snapshot_rebuilds: u64,
    /// Vertex bytes generated by those CPU rebuilds.
    pub snapshot_bytes_built: u64,
    /// Identity of the published section list; changes only when cached
    /// geometry changes so the GPU cache can skip per-frame scans.
    pub snapshot_revision: u64,
    /// Vertex bytes actually written to static GPU buffers this frame.
    pub static_bytes_uploaded: u64,
    pub static_entities_drawn: u64,
    pub dynamic_entities_drawn: u64,
}

const MODELS: [(&str, &str); 27] = [
    ("chest", "minecraft:chest#main"),
    ("double_chest_left", "minecraft:double_chest_left#main"),
    ("double_chest_right", "minecraft:double_chest_right#main"),
    ("shulker_box", "minecraft:shulker_box#main"),
    ("standing_banner", "minecraft:standing_banner#main"),
    ("standing_banner_flag", "minecraft:standing_banner#flag"),
    ("wall_banner", "minecraft:wall_banner#main"),
    ("wall_banner_flag", "minecraft:wall_banner#flag"),
    ("skeleton_skull", "minecraft:skeleton_skull#main"),
    (
        "wither_skeleton_skull",
        "minecraft:wither_skeleton_skull#main",
    ),
    ("zombie_head", "minecraft:zombie_head#main"),
    ("creeper_head", "minecraft:creeper_head#main"),
    ("dragon_skull", "minecraft:dragon_skull#main"),
    ("piglin_head", "minecraft:piglin_head#main"),
    ("player_head", "minecraft:player_head#main"),
    ("bell", "minecraft:bell#main"),
    ("book", "minecraft:book#main"),
    ("conduit_shell", "minecraft:conduit#shell"),
    ("conduit_cage", "minecraft:conduit#cage"),
    ("conduit_wind", "minecraft:conduit#wind"),
    ("conduit_eye", "minecraft:conduit#eye"),
    ("decorated_pot_base", "minecraft:decorated_pot_base#main"),
    ("decorated_pot_sides", "minecraft:decorated_pot_sides#main"),
    ("copper_golem", "minecraft:copper_golem#main"),
    (
        "copper_golem_running",
        "minecraft:copper_golem_running#main",
    ),
    (
        "copper_golem_sitting",
        "minecraft:copper_golem_sitting#main",
    ),
    ("copper_golem_star", "minecraft:copper_golem_star#main"),
];
/// `BlockEntityRenderer.getViewDistance` default.
const VIEW_DISTANCE: f64 = 64.0;

/// Sentinel position used by [`BlockEntityRenderer::render_state`] when drawing a block state's
/// special model without a block entity in the world.
const STANDALONE_POS: [i32; 3] = [i32::MAX; 3];

#[cfg(test)]
#[derive(Default)]
struct SceneDefaults {
    emissive: horizon_optifine::emissive::Emissive,
    translucent_sprites: HashSet<String>,
}

#[cfg(test)]
impl SceneDefaults {
    fn scene<'a>(&'a self, world: &'a World, sprites: &'a HashMap<String, Rect>) -> Scene<'a> {
        Scene {
            camera: DVec3::new(2.25, 64.5, -3.75),
            spyglass_outline: false,
            orientation: Quat::IDENTITY,
            anim: &|_, _| BlockAnim::default(),
            texts: None,
            partial: 1.0,
            game_time: 0,
            max_y: 320,
            world,
            sprites,
            emissive: &self.emissive,
            translucent_sprites: &self.translucent_sprites,
            atlas_revision: 1,
            nether: false,
            lid: &|_| 0.0,
            sign: &|_| None,
            sign_revision: None,
            banner: &|_, _| {},
            skull: &|_| None,
            glyph: &|_| Glyph::default(),
            glyphs: (0, 0),
            font: None,
            dynamic_visible: None,
            submission: None,
            simple_from: 0,
        }
    }

    fn sign_scene<'a>(
        &'a self,
        world: &'a World,
        sprites: &'a HashMap<String, Rect>,
        glyph: &'a dyn Fn(char) -> Glyph,
    ) -> Scene<'a> {
        Scene {
            camera: DVec3::ZERO,
            partial: 0.0,
            glyph,
            ..self.scene(world, sprites)
        }
    }
}

/// One baked `ModelPart`: initial pose, textured polygons (pixel units,
/// normalized UVs) and named children.
#[derive(Clone, Debug, Default)]
pub struct ModelPart {
    /// x, y, z, xRot, yRot, zRot, xScale, yScale, zScale.
    pub pose: [f32; 9],
    pub polygons: Vec<[[f32; 5]; 4]>,
    pub children: Vec<(String, ModelPart)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChestPart {
    Single,
    Left,
    Right,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkullType {
    Skeleton,
    WitherSkeleton,
    Zombie,
    Creeper,
    Dragon,
    Piglin,
    Player,
}
/// What every block state renders as, a row per distinct kind: nearly every
/// state is [`Kind::None`], so a `Kind` (a few dozen bytes) per state was a
/// table of mostly nothing.
#[derive(Default)]
struct Kinds {
    /// Row 0 is `Kind::None` once there is any state.
    rows: Vec<Kind>,
    index: Vec<u32>,
}

#[derive(Clone, Debug)]
enum Kind {
    None,
    Chest {
        /// The vanilla block it looks like, without its namespace.
        block: String,
        /// The content block it is, if it is one: only halves of the same block join
        /// (`neighbourState.is(state.getBlock())`).
        content: Option<String>,
        texture: &'static str,
        part: ChestPart,
        y_rot: f32,
        double_with: Option<[i32; 3]>,
    },
    Shulker {
        texture: String,
        facing: &'static str,
    },
    Banner {
        color: u32,
        wall: bool,
        angle: f32,
    },
    Skull {
        kind: SkullType,
        wall: Option<&'static str>,
        segment: u8,
        powered: bool,
    },
    Bell,
    DecoratedPot {
        y_rot: f32,
    },
    Conduit,
    EnchantingTable,
    Lectern {
        y_rot: f32,
    },
    CopperGolem {
        texture: &'static str,
        pose: &'static str,
        facing: &'static str,
    },
    /// `TheEndPortalRenderer`: the top and bottom faces of a 6/16-tall slab.
    EndPortal,
    /// `TheEndGatewayRenderer`: the visible faces of the cube and the beam.
    EndGateway {
        state: u32,
    },
    /// Sign text (`StandingSignRenderer` / `HangingSignRenderer`); the boards are block models.
    Sign {
        hanging: bool,
        wall: bool,
        angle: f32,
    },
}

/// Laid-out sign text by position. `AbstractSignRenderer` lays the text out
/// again each frame, glyph by glyph; its vertices only change with what is
/// in the key, so they are kept relative to the block and moved to the camera.
#[derive(Default)]
struct SignTexts {
    signs: FxHashMap<[i32; 3], SignTextEntry>,
    /// Game time of the last sweep of signs out of view.
    swept: i64,
}

struct SignTextEntry {
    state: u32,
    data: SignData,
    packed: u8,
    /// Within the glowing text outline's distance (only kept for glowing text).
    near: bool,
    glyphs: (u64, u64),
    atlas_revision: u64,
    sign_revision: Option<u64>,
    /// Game time it was last drawn.
    used: i64,
    vertices: Vec<Vertex>,
    animated: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StaticKey {
    state: u32,
    light: u8,
    nether: bool,
    /// Stable model pose inputs, used by opened but settled shulker boxes.
    pose: [u32; 2],
    /// Atlas coordinates detect UV changes. The enclosing StaticEntry also
    /// carries an atlas identity for reloads that preserve these coordinates.
    /// Static candidates use at most five sprites (a decorated pot's sides).
    sprite_rects: [Option<[u32; 6]>; 5],
    sprite_count: u8,
}
/// What a cached sign text was laid out from, beyond its [`StaticKey`].
struct SignSource {
    data: SignData,
    revision: Option<u64>,
    glyphs: (u64, u64),
}
struct StaticEntry {
    sign: Option<Box<SignSource>>,
    key: StaticKey,
    pot_sherds: Option<[Option<String>; 4]>,
    section_revision: StaticSectionRevision,
    atlas_revision: u64,
    used: i64,
    validated_frame: u64,
    vertices: Vec<Vertex>,
}
/// One section of cached block-entity geometry, stored in section-local space.
/// The render thread uploads each section independently and only draws the
/// sections intersecting its coarse frustum set.

#[derive(Default)]
struct StaticSectionGeometry {
    revision: u64,
    entities: u32,
    vertices: Arc<[Vertex]>,
    dirty: bool,
    blended: bool,
}

#[derive(Default)]
struct StaticGeometry {
    /// Small sorted lists by section. Block entities arrive section by
    /// section, so the map is touched only at section boundaries and a local
    /// 12-bit position index replaces a hash lookup for each model.
    sections: FxHashMap<[i32; 3], Vec<(u16, StaticEntry)>>,
    section_geometry: FxHashMap<[i32; 3], StaticSectionGeometry>,
    dirty_sections: Vec<[i32; 3]>,
    len: usize,
    swept: i64,
    published: Arc<[StaticSectionSnapshot]>,
    published_dirty: bool,
    published_revision: u64,
    visible_sections: Vec<[i32; 3]>,
    reconciled_membership_revision: Option<u64>,
    next_section_revision: u64,
    frame_stamp: u64,
    snapshot_rebuilds: u64,
    snapshot_bytes_built: u64,
}
