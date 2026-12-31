//! Item rendering through the resolved item model pipeline: the
//! `ItemModelResolver` of `horizon-assets` fills an [`ItemRenderState`]
//! (`ItemStackRenderState`: layers of baked quads or special renderers, each
//! with its display transform, local transform, tints and foil), and
//! [`ItemRenderState::submit`] turns it into the quads `ItemFeatureRenderer`
//! and the special model renderers submit, in pose space. A sink then draws
//! them: [`gui`] into the HUD batch with the GUI item lighting, [`WorldSink`]
//! into entity vertices with the level's lighting.
use horizon_assets::resource_source::{ResourceRoot, ResourceSource};
pub mod cit;
mod display;
pub use display::{ItemDisplayCache, ItemDisplayFrame};
#[cfg(test)]
mod core_tag_tests;
mod glint_atlas;
#[cfg(test)]
mod glint_tests;
pub mod gui;
mod special;
#[cfg(test)]
mod special_parts_tests;
mod static_cache;
pub use static_cache::StaticDisplayCache;
mod file_sprites;
#[cfg(test)]
mod tint_tests;
use file_sprites::argb_pixels;
mod resolve;
pub use resolve::glam_matrix;
mod submit;
pub use submit::{FaceNormals, argb, direction_vector, sprite_name, transform_normal};
use submit::{drawn_sprite, resolve_run_rects, submit_quads};
mod world_sink;
#[cfg(test)]
use world_sink::shaded;
pub use world_sink::{
    MAX_CLUSTER_COPIES, cluster_poses, cluster_poses_stack, cluster_poses_with_depth,
    is_posed_later, item_spin, posed_later, rendered_amount, stack_view, stack_view_shared,
    tag_json,
};
use world_sink::{cutout_vertex_color, scaled, with_emission};

use crate::{
    block_entity_render::{ModelPart, diffuse},
    fast_hash::{FxHashMap, FxHashSet},
    hud::Rect,
    mesher::{CULL_BACK, Vertex},
};
use glam::{Mat3, Mat4, Vec3};
use horizon_assets::{
    animation::AnimationMetadata,
    item_bake::{BakedItemModel, SpriteLookup, SpriteMask, bake_item_model, bake_sprite_layer},
    item_model::{
        ClientItem, Context, DisplayContext, FoilType, ItemEnv, ItemModelNode, ItemModels,
        LayerContent, LevelState, OwnerState, PreparedParts, SpecialModel, SpecialPartKind,
        StackView, StaticComponentMask,
    },
    model::Direction,
    palette::PalettedPermutations,
    resolve::{MISSING_MODEL, ModelLibrary},
};
use horizon_core::nbt::Tag;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

/// One quad as submitted for drawing: pose-space corners, atlas UVs, the
/// transformed unit normal, ARGB colour (tint, `-1` white) and its glint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemQuad {
    pub pos: [Vec3; 4],
    pub uv: [[f32; 2]; 4],
    /// The model UVs `GLINT_TEXTURING` scrolls for the glint (vanilla's UV0,
    /// or UV3 for a special model).
    pub foil_uv: [[f32; 2]; 4],
    /// Standard GUI glint uses the vanilla items atlas; CIT keeps sprite-local UVs.
    /// On an unenchanted GUI model this is instead the optional `core/item` UV
    /// in the same stitched sheet.
    pub gui_glint_uv: Option<[[f32; 2]; 4]>,
    /// `gui_glint_uv` is on the blocks atlas's sheet, not the items one (`core/item` only).
    pub gui_blocks: bool,
    pub normal: Vec3,
    pub color: u32,
    pub foil: Foil,
    /// The enclosing stack's CIT overlay must not cover an inner item's faces.
    pub nested: bool,
    /// `MaterialInfo.lightEmission` (block light floor).
    pub light_emission: u8,
    /// The render type culls back faces (`entitySolid`): world drawing discards them.
    pub cull_back: bool,
    /// The quad's sprite has translucent pixels (`MaterialInfo.itemRenderType`
    /// is a translucent sheet): drawn with the translucent entities.
    pub translucent: bool,
    /// The quad's render type has an `OitPipelineSet` (`entityTranslucent`: a
    /// player head's skin): improved transparency draws it in its stages.
    pub oit: bool,
    /// The origin in the atlas of the entity image a special model's quad samples (its
    /// render type's texture, `core/entity`'s `Sampler0`); `None` for a baked item quad.
    pub entity_sprite: Option<[f32; 2]>,
}
/// `TextureTransform.setupGlintTexturing`'s inputs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glint {
    /// `options.glintSpeed` (vanilla default 0.5).
    pub speed: f32,
    /// `options.glintStrength` / shader `GlintAlpha` (vanilla default 0.75).
    pub alpha: f32,
    /// `Util.getMillis()`.
    pub millis: f32,
    /// The transform's scale: `GLINT_TEXTURING`'s 8.0 for GUI items,
    /// `ENTITY_GLINT_TEXTURING`'s 0.5 for items in the world and
    /// `ARMOR_ENTITY_GLINT_TEXTURING`'s 0.16 for armour (entity.wgsl).
    pub scale: f32,
}
impl Glint {
    /// `Util.getMillis() * glintSpeed * 8.0` as vanilla's long.
    fn ticks(millis: f32, speed: f32) -> i64 {
        (f64::from(millis) * f64::from(speed) * 8.0) as i64
    }
    /// The scroll clock modulo the common period of both offsets (110000 and
    /// 30000 divide 330000), for `globals.time.w`: the entity shader derives
    /// `ARMOR_ENTITY_GLINT_TEXTURING` from it.
    pub fn scroll_ticks(millis: f32, speed: f32) -> f32 {
        (Self::ticks(millis, speed) % 330_000) as f32
    }
    /// `TextureTransform.setupGlintTexturing(scale)` applied to the model UV:
    /// translation(-o0, o1) * rotateZ(PI/18) * scale. The result repeats:
    /// the shader samples the dedicated glint texture with vanilla's
    /// repeating `GlintSampler`, so the UVs stay unwrapped.
    pub fn uv(&self, model: [f32; 2]) -> [f32; 2] {
        let ticks = Self::ticks(self.millis, self.speed);
        let offset0 = (ticks % 110_000) as f32 / 110_000.0;
        let offset1 = (ticks % 30_000) as f32 / 30_000.0;
        let angle = std::f32::consts::PI / 18.0;
        let (sin, cos) = angle.sin_cos();
        [
            model[0] * self.scale * cos - model[1] * self.scale * sin - offset0,
            model[0] * self.scale * sin + model[1] * self.scale * cos + offset1,
        ]
    }
}
/// The glint inputs of one frame, read once: `GameRenderer.extract` snapshots
/// `glintSpeed` and `glintStrength` into `OptionsRenderState`
/// (`extractOptions`), and `TextureTransform.setupGlintTexturing` reads
/// `Util.getMillis()` once per glint render-type batch, not per item.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlintFrame {
    /// `Util.getMillis()` this frame.
    pub millis: f32,
    /// `OptionsRenderState.glintSpeed`.
    pub speed: f32,
    /// `OptionsRenderState.glintStrength`.
    pub alpha: f32,
    /// The atlas has `misc/enchanted_glint_item`.
    pub sprite: bool,
}
impl GlintFrame {
    /// The glint at a texturing scale, if the atlas has its sprite.
    pub fn glint(&self, scale: f32) -> Option<Glint> {
        self.sprite.then_some(Glint {
            speed: self.speed,
            alpha: self.alpha,
            millis: self.millis,
            scale,
        })
    }
    /// [`Glint::scroll_ticks`] for this frame.
    pub fn scroll_ticks(&self) -> f32 {
        Glint::scroll_ticks(self.millis, self.speed)
    }
}
/// Which glint render type a quad uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Foil {
    None,
    /// `GLINT_TEXTURING` over the sprite's UVs (`itemGlintRenderType`,
    /// `entitySolidGlint`).
    Standard,
    /// `itemGlintSpecialRenderType`: compasses and clocks, a sheeted decal.
    Special,
}
/// Where submitted quads go.
pub trait ItemSink {
    fn quad(&mut self, quad: ItemQuad);
}
impl ItemSink for Vec<ItemQuad> {
    fn quad(&mut self, quad: ItemQuad) {
        self.push(quad);
    }
}

/// Special models submit through their own sinks rather than `submit_quads`.
struct NestedQuads<'a>(&'a mut dyn ItemSink);
impl ItemSink for NestedQuads<'_> {
    fn quad(&mut self, quad: ItemQuad) {
        self.0.quad(ItemQuad {
            nested: true,
            ..quad
        });
    }
}

/// Data special renderers read from the game (registries, skins).
pub trait SpecialHost {
    /// The banner atlas texture of a banner pattern (`entity/banner/<asset>`).
    fn banner_texture(&self, pattern: &str) -> Option<String>;
    /// The shield atlas texture of a banner pattern (`entity/shield/<asset>`).
    fn shield_texture(&self, pattern: &str) -> Option<String>;
    /// The skin texture of a `minecraft:profile` component, if loaded.
    fn player_skin(&self, _profile: &Value) -> Option<String> {
        None
    }
}
/// A host with no registries: patterns and skins fall back to defaults.
pub struct NoHost;
impl SpecialHost for NoHost {
    fn banner_texture(&self, _: &str) -> Option<String> {
        None
    }
    fn shield_texture(&self, _: &str) -> Option<String> {
        None
    }
}

/// The geometry of one layer.
#[derive(Clone, Debug)]
pub enum LayerGeometry {
    Quads(Arc<BakedItemModel>),
    Special {
        model: SpecialModel,
        argument: Value,
    },
}
/// `ItemStackRenderState.LayerRenderState`.
#[derive(Clone, Debug)]
pub struct LayerRender {
    pub geometry: LayerGeometry,
    pub tints: Vec<i32>,
    pub foil: FoilType,
    /// A stack part keeps its own foil even when CIT replaces the outer item's glint.
    pub nested: bool,
    /// `applyTransform`: the display transform, then the local transform.
    pub matrix: Mat4,
    /// `particleMaterial` (atlas sprite name).
    pub particle: String,
    pub uses_block_light: bool,
    /// Untransformed extents (quad corners or the special model's parts).
    pub extents: Arc<Vec<Vec3>>,
}
/// `ItemStackRenderState`.
#[derive(Clone, Debug)]
pub struct ItemRenderState {
    pub display: DisplayContext,
    pub layers: Vec<LayerRender>,
    pub oversized_in_gui: bool,
    pub animated: bool,
    /// The OptiFine CIT glint layers the stack draws in the GUI (`cit_glint`).
    pub cit_glint: Option<Arc<crate::cit_glint::StackGlint>>,
    /// HDR output's tier of an item that glows (`dynamic_light::Luminance::hdr_tier`).
    pub hdr_tier: u8,
    /// In HDR output, the block light of an item that glows: its block's, as a placed one has
    /// it, so a torch doesn't go dark in the shade while it shines. 0 for the rest.
    pub hdr_light: u8,
}
impl ItemRenderState {
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }
    /// `usesBlockLight` of the first layer (GUI lighting choice).
    pub fn uses_block_light(&self) -> bool {
        self.layers.first().is_some_and(|l| l.uses_block_light)
    }
    /// `getModelBoundingBox`: the transformed extents of every layer, as
    /// (min, max); a zero box at the origin when there are none.
    pub fn bounding_box(&self) -> (Vec3, Vec3) {
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for layer in &self.layers {
            for p in layer.extents.iter() {
                let q = layer.matrix.transform_point3(*p);
                lo = lo.min(q);
                hi = hi.max(q);
            }
        }
        if lo.x > hi.x {
            (Vec3::ZERO, Vec3::ZERO)
        } else {
            (lo, hi)
        }
    }
    /// Bounds of the actual submitted item geometry under each world pose.
    /// Used for dropped-item occlusion because its collision box omits the
    /// render bob, model size, and copies in a stacked item cluster.
    pub fn posed_bounds(&self, poses: &[Mat4]) -> Option<(Vec3, Vec3)> {
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for &pose in poses {
            for layer in &self.layers {
                let transform = pose * layer.matrix;
                for &point in layer.extents.iter() {
                    let point = transform.transform_point3(point);
                    if !point.is_finite() {
                        return None;
                    }
                    lo = lo.min(point);
                    hi = hi.max(point);
                }
            }
        }
        (lo.x <= hi.x && lo.y <= hi.y && lo.z <= hi.z).then_some((lo, hi))
    }
    /// `ItemStackRenderState.submit` under `pose`.
    pub fn submit(
        &self,
        renderer: &ItemRenderer,
        sprites: &HashMap<String, Rect>,
        host: &dyn SpecialHost,
        pose: Mat4,
        sink: &mut dyn ItemSink,
    ) {
        for layer in &self.layers {
            let m = pose * layer.matrix;
            let mut nested;
            match &layer.geometry {
                LayerGeometry::Quads(baked) => {
                    submit_quads(renderer, baked, layer, self.display, m, sprites, sink);
                }
                LayerGeometry::Special { model, argument } => special::submit(
                    renderer,
                    model,
                    argument,
                    layer.foil != FoilType::None,
                    m,
                    sprites,
                    host,
                    if layer.nested {
                        nested = NestedQuads(sink);
                        &mut nested
                    } else {
                        sink
                    },
                ),
            }
        }
    }
    /// [`Self::submit`] into a [`WorldSink`] of `light`, `lights` and `tier`,
    /// posed on the GPU (`gfx::entity_skin`): the same vertices in the same
    /// order. False, with nothing drawn, when a layer cannot take that path: a
    /// special model, a glint, or a quad that glows or is translucent (another
    /// material).
    pub fn submit_skinned(
        &self,
        renderer: &ItemRenderer,
        sprites: &HashMap<String, Rect>,
        pose: Mat4,
        sink: (u32, Option<(Vec3, Vec3)>, u8),
        skin: &mut crate::mobs::skin::Skin,
    ) -> bool {
        self.submit_skinned_poses(renderer, sprites, &[pose], sink, skin)
    }

    /// [`Self::submit_skinned`] for a slice of poses (such as all copies of a dropped item
    /// stack), validating layers and looking up [`crate::mobs::skin::StoredItem`], translucency,
    /// and live sprite rects once per layer across all poses instead of per pose.
    pub fn submit_skinned_poses(
        &self,
        renderer: &ItemRenderer,
        sprites: &HashMap<String, Rect>,
        poses: &[Mat4],
        sink: (u32, Option<(Vec3, Vec3)>, u8),
        skin: &mut crate::mobs::skin::Skin,
    ) -> bool {
        let Some(plan) = self.skin_plan(renderer, sprites, skin) else {
            return false;
        };
        plan.emit(poses, sink, skin);
        true
    }

    /// What [`Self::submit_skinned_poses`] works out before any pose: the stored models, their
    /// live sprite rects and tints. It holds for every entity that shows this state until the
    /// frame ends. `None` when a layer cannot take the GPU path.
    pub fn skin_plan(
        &self,
        renderer: &ItemRenderer,
        sprites: &HashMap<String, Rect>,
        skin: &mut crate::mobs::skin::Skin,
    ) -> Option<SkinPlan> {
        let mut plan = SkinPlan {
            layers: Vec::with_capacity(self.layers.len()),
            runs: Vec::new(),
            instance: None,
        };
        let mut rects = Vec::new();
        for layer in &self.layers {
            let LayerGeometry::Quads(baked) = &layer.geometry else {
                return None;
            };
            if layer.foil != FoilType::None {
                return None;
            }
            let stored = skin.store.item(baked, skin.frame)?;
            if renderer
                .sprites
                .any_translucent(&stored.runs, baked, sprites)
            {
                return None;
            }
            rects.clear();
            rects.resize(stored.runs.len(), None);
            resolve_run_rects(stored, baked, sprites, &mut rects);
            let start = plan.runs.len();
            plan.runs
                .extend(stored.runs.iter().zip(&rects).filter_map(|(run, rect)| {
                    let color = if run.tint_index >= 0 {
                        layer
                            .tints
                            .get(run.tint_index as usize)
                            .copied()
                            .unwrap_or(-1)
                    } else {
                        -1
                    };
                    Some(PlanRun {
                        first: run.first,
                        count: run.count,
                        rect: (*rect)?,
                        color: argb(color),
                    })
                }));
            plan.layers.push(PlanLayer {
                matrix: layer.matrix,
                bounds: stored.bounds,
                runs: start..plan.runs.len(),
            });
        }
        Some(plan)
    }
}

// ---------------------------------------------------------------------------
// The renderer
// ---------------------------------------------------------------------------

/// [`ItemRenderState::skin_plan`].
pub struct SkinPlan {
    layers: Vec<PlanLayer>,
    runs: Vec<PlanRun>,
    instance: Option<ItemInstance>,
}
struct ItemInstance {
    part: u32,
    lights: Option<(Vec3, Vec3)>,
    colors: [u32; 6],
}
impl ItemInstance {
    fn matches(
        &self,
        frame: &crate::gfx::entity_skin::SkinFrame,
        m: Mat4,
        lights: Option<(Vec3, Vec3)>,
    ) -> bool {
        // A culling rollback can give the slot to a different item. Check
        // its actual contents, including the tint (often a NaN as f32).
        self.lights == lights
            && frame.parts.get(self.part as usize).is_some_and(|part| {
                part.matrix[..9] == Mat3::from_mat4(m).to_cols_array()
                    && bytemuck::cast_slice::<f32, u32>(&part.normal[..6]) == self.colors
            })
    }
}
struct PlanLayer {
    matrix: Mat4,
    bounds: (Vec3, Vec3),
    runs: std::ops::Range<usize>,
}
struct PlanRun {
    first: u32,
    count: u32,
    rect: [f32; 4],
    /// The layer's tint of this run, ARGB, before shading.
    color: u32,
}

/// The alpha masks of item and block sprites, read from the texture files
/// (every unique animation frame) and the items atlas's palette sprites.
struct FileSprites {
    root: ResourceSource,
    permutations: Vec<PalettedPermutations>,
    cache: Mutex<HashMap<String, Option<SpriteMask>>>,
    /// Sprites with a pixel that is neither fully transparent nor opaque
    /// (`Transparency.hasTranslucent`), filled in as sprites load.
    translucent: RwLock<FxHashMap<String, bool>>,
}

/// Entity vertices for submitted quads: the `item`/`entity` shader's
/// `minecraft_mix_light` with the level's diffuse lights on the vertex
/// colour, the packed lightmap coordinates (raised by light emission) and
/// overlay 7 for the glint.
pub struct WorldSink<'a> {
    pub out: &'a mut Vec<Vertex>,
    /// Packed light (`block_entity_render::vertex_light`).
    pub light: u32,
    /// The level's diffuse lights; `None` leaves the colour unshaded.
    pub lights: Option<(Vec3, Vec3)>,
    /// The `GLINT_TEXTURING` sample for foil quads (`None` leaves them unglinted).
    pub glint: Option<Glint>,
    /// HDR output's tier (`ItemRenderState::hdr_tier`): rides in the layer's high bits.
    pub tier: u8,
    /// The pack's model shaders that draw in the level (`HudAtlas::core_models`). Under the
    /// level's lights, a plain item quad for `core/item` also carries its normal and the
    /// shade baked into its colour (`gfx::CORE_ITEM_QUAD`); a special model's quad for
    /// `core/entity` is shaded by its normal on the GPU and names its entity image, as an
    /// entity model's quad does.
    pub core: crate::hud::CoreModels,
}

static NEXT_RENDERER_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct BakedEntry {
    model: Arc<BakedItemModel>,
    extents: Arc<Vec<Vec3>>,
}

/// Pre-resolved static item state for one `(item_id, DisplayContext)` pair, along with its
/// precomputed model bounding box. Shared across all plain stacks of that item until resource
/// pack reload replaces the [`ItemRenderer`].
#[derive(Debug)]
pub struct CachedStaticItem {
    pub state: ItemRenderState,
    pub bounding_box: (Vec3, Vec3),
}

/// The resolved layers of a dynamic item model (such as a compass's selected needle or a
/// clock's dial) as a cache key: context-independent state that only changes when the model
/// choice, transforms, tints or foil changes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DynamicLayerContent {
    Model(String),
    Sprite(String, Option<String>),
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DynamicLayerKey {
    content: DynamicLayerContent,
    tints: Vec<i32>,
    foil: u8,
    matrix: [u32; 16],
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DynamicStateKey {
    display: usize,
    rule: Option<usize>,
    oversized: bool,
    layers: Vec<DynamicLayerKey>,
}

fn dynamic_foil_code(foil: FoilType) -> u8 {
    match foil {
        FoilType::None => 0,
        FoilType::Standard => 1,
        FoilType::Special => 2,
    }
}

fn dynamic_state_key(
    resolved: &horizon_assets::item_model::ResolvedItem,
    display: DisplayContext,
    rule: Option<usize>,
) -> Option<DynamicStateKey> {
    let mut layers = Vec::with_capacity(resolved.layers.len());
    for layer in &resolved.layers {
        let content = match &layer.content {
            LayerContent::Model { model } => DynamicLayerContent::Model(model.clone()),
            LayerContent::Sprite { sprite, mask } => {
                DynamicLayerContent::Sprite(sprite.clone(), mask.clone())
            }
            LayerContent::Missing | LayerContent::Refused => DynamicLayerContent::Missing,
            LayerContent::Special { .. } | LayerContent::Parts(_) => return None,
        };
        layers.push(DynamicLayerKey {
            content,
            tints: layer.tints.clone(),
            foil: dynamic_foil_code(layer.foil),
            matrix: glam_matrix(&layer.transform)
                .to_cols_array()
                .map(f32::to_bits),
        });
    }
    Some(DynamicStateKey {
        display: display.index(),
        rule,
        oversized: resolved.oversized_in_gui,
        layers,
    })
}

/// The baked item models and everything resolution needs.
pub struct ItemRenderer {
    pub models: ItemModels,
    library: Arc<ModelLibrary>,
    sprites: FileSprites,
    baked: RwLock<FxHashMap<String, BakedEntry>>,
    /// Bumped whenever [`Self::baked`] clears at capacity so [`Self::gui_drawn`] cannot hit on a
    /// recycled `BakedItemModel` address.
    baked_epoch: AtomicU64,
    special_extents: RwLock<FxHashMap<String, Arc<Vec<Vec3>>>>,
    /// Prototype item ids classified static at pack load (plain stacks resolve identically
    /// regardless of owner, level, seed, count, or `ItemEnv`).
    static_items: FxHashSet<String>,
    /// Loaded client item definitions whose model tree is context-independent, mapped to the
    /// exact [`StaticComponentMask`] of components they can read.
    static_definitions: FxHashMap<String, StaticComponentMask>,
    /// Prototype item ids whose default `minecraft:item_model` is context-independent, mapped to
    /// its [`StaticComponentMask`].
    static_component_items: FxHashMap<String, StaticComponentMask>,
    /// Cached static [`ItemRenderState`] and bounding box per `(DisplayContext, item_id)`.
    static_cache: [RwLock<FxHashMap<String, Arc<CachedStaticItem>>>; DisplayContext::COUNT],
    /// Cached static [`ItemRenderState`] and bounding box for component-carrying stacks per
    /// `(DisplayContext, StaticStackKey)`.
    static_component_cache: [RwLock<FxHashMap<static_cache::StaticStackKey, Arc<CachedStaticItem>>>;
        DisplayContext::COUNT],
    /// Resolved state of dynamic models keyed by their selected layers, so unchanged
    /// compasses and clocks (same needle/dial step) keep their baked layers. Static-capable
    /// items use the static caches above instead.
    dynamic_cache: [RwLock<FxHashMap<DynamicStateKey, ItemRenderState>>; DisplayContext::COUNT],
    /// Shared entry budget for `static_cache`, `static_component_cache`, `dynamic_cache`, `baked`,
    /// and `gui_drawn`, derived from [`crate::hud::HudAtlas::ITEM_CACHE_CAPACITY`].
    pub(crate) cache_capacity: usize,
    /// Monotonic generation bumped on every [`ItemRenderer`] load (resource pack reload).
    generation: u64,
    /// GUI items already drawn: the HUD vertices of a static item at a GUI position
    /// (`gui::draw`), which are the same every frame it stays there.
    pub(crate) gui_drawn: Mutex<gui::GuiDrawnCache>,
    /// Entity model layers of the special renderers, with the head of each skull type a native
    /// mod registered, under its kind.
    parts: HashMap<String, ModelPart>,
    /// The default texture of each skull type a native mod registered (`SKIN_BY_TYPE`).
    skull_textures: HashMap<&'static str, &'static str>,
    /// `colormap/grass.png` as ARGB.
    grass: Vec<i32>,
    /// `minecraft:item` registry ids (`Item.getId`).
    item_ids: HashMap<String, i32>,
    /// The enabled packs' OptiFine CIT rules and their swapped bakes; `None`
    /// without rules.
    pub cit: Option<cit::CitModels>,
    glint_atlas: Mutex<GlintAtlas>,
    core_gui_atlas: Mutex<crate::hud::ItemSprites>,
    core_gui: std::sync::atomic::AtomicBool,
}

/// Where a GUI glint finds an item's sprite, and the texture limit and padding that was laid out for.
#[derive(Default)]
struct GlintAtlas {
    laid_out: Option<(u32, u32)>,
    sprites: HashMap<String, Rect>,
}

/// Every `items/**/*.json` client item definition, by identifier. Through
/// Resolved resource names preserve nested item identifiers.
fn load_definitions(root: &ResourceSource) -> BTreeMap<String, ClientItem> {
    let mut out = BTreeMap::new();
    for namespace in root.namespaces("assets") {
        let prefix = format!("assets/{namespace}/items/");
        for name in root.list(&prefix) {
            let Some(id) = name
                .strip_prefix(&prefix)
                .and_then(|name| name.strip_suffix(".json"))
            else {
                continue;
            };
            let Ok(text) = root.read_to_string(&name) else {
                continue;
            };
            match ClientItem::from_json(&text) {
                Ok(item) => {
                    out.insert(format!("{namespace}:{id}"), item);
                }
                Err(error) => {
                    log::warn!("Horizon: item definition {namespace}:{id} not loaded: {error}")
                }
            }
        }
    }
    out
}

fn glint_padding(filtering: i32, bit: i32) -> usize {
    if filtering == 2 {
        bit.wrapping_sub(1).clamp(0, 4) as usize
    } else {
        0
    }
}

impl ItemRenderer {
    /// Lay out the GUI glint for a device's texture limit and the filtering options; propagate
    /// packing failures to pack rollback. A layout made for the same is kept: the loader makes it
    /// off the main thread, before the renderer asks for it.
    pub fn prepare_glint_atlas(&self, maximum: u32, filtering: (i32, i32)) -> crate::Result<()> {
        let wanted = (maximum, 1 << glint_padding(filtering.0, filtering.1));
        let mut atlas = self
            .glint_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if atlas.laid_out != Some(wanted) {
            atlas.sprites = glint_atlas::load(&self.sprites.root, wanted.1, maximum)?;
            atlas.laid_out = Some(wanted);
        }
        Ok(())
    }

    /// Prepare the GPU-side GUI atlas without changing the items the current renderer draws.
    /// `build` gets the items atlas's layout and, for a pack with a `core/item`, the blocks one's.
    pub fn prepare_core_gui(
        &self,
        hud: &crate::hud::HudAtlas,
        build: impl FnOnce([&HashMap<String, Rect>; 2]) -> crate::hud::ItemSprites,
    ) -> crate::hud::ItemSprites {
        let atlas = self
            .glint_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let blocks = match atlas.laid_out {
            Some((maximum, padding)) if hud.has_item_shader() => {
                glint_atlas::blocks(&self.sprites.root, hud, padding, maximum)
            }
            _ => HashMap::new(),
        };
        build([&atlas.sprites, &blocks])
    }

    pub fn install_core_gui(&self, installed: crate::hud::ItemSprites) {
        let enabled = !installed.is_empty();
        *self
            .core_gui_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = installed;
        self.core_gui
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    fn core_gui_enabled(&self) -> bool {
        self.core_gui.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Load item definitions, item prototypes (`items.json`), every model,
    /// the special renderers' entity models and the grass colormap.
    pub fn load(
        root: &ResourceRoot,
        item_data: &horizon_world::item_defaults::ItemData,
    ) -> crate::Result<Self> {
        Self::load_with_library(
            root,
            crate::model_library::ParsedModels::load(root.source()).into_item_library(),
            item_data,
        )
    }
    /// Reuse the immutable models prepared with the block resources at `root`.
    /// Defer item-only validation failures until after item definitions are loaded.
    pub fn load_with_library(
        root: &ResourceRoot,
        library: std::result::Result<Arc<ModelLibrary>, String>,
        item_data: &horizon_world::item_defaults::ItemData,
    ) -> crate::Result<Self> {
        Self::load_tables(root, library, true, item_data, None)
    }
    /// What a dedicated server reads: the item prototypes (the stacks'
    /// default components) and ids, without the client item definitions,
    /// the special renderers' entity models and the grass colormap, which
    /// only drawing reads (1.4 MB and ~1,500 files).
    pub fn load_for_server(
        root: &ResourceRoot,
        library: std::result::Result<Arc<ModelLibrary>, String>,
        item_data: &horizon_world::item_defaults::ItemData,
    ) -> crate::Result<Self> {
        Self::load_tables(root, library, false, item_data, None)
    }
    pub fn load_with_library_and_entity_models(
        root: &horizon_assets::resource_source::ResourceRoot,
        library: std::result::Result<Arc<ModelLibrary>, String>,
        document: &crate::mobs::EntityModelDocument,
        item_data: &horizon_world::item_defaults::ItemData,
    ) -> crate::Result<Self> {
        Self::load_tables(root, library, true, item_data, Some(document))
    }
    fn load_tables(
        root: &ResourceRoot,
        library: std::result::Result<Arc<ModelLibrary>, String>,
        drawn: bool,
        item_data: &horizon_world::item_defaults::ItemData,
        entity_models: Option<&crate::mobs::EntityModelDocument>,
    ) -> crate::Result<Self> {
        let prototypes = Arc::clone(item_data.prototypes()?);
        let models = ItemModels {
            definitions: if drawn {
                load_definitions(root.source())
            } else {
                BTreeMap::new()
            },
            prototypes,
        };
        // CIT models and glint textures only affect drawing. A server still
        // needs item prototypes and ids, but never these resource-pack assets.
        let (library, cit) = if drawn {
            cit::load(root.source(), library?)
        } else {
            (library?, None)
        };
        let permutations = PalettedPermutations::from_atlas(
            &root
                .source()
                .read_to_string("assets/minecraft/atlases/items.json")
                .unwrap_or_default(),
        );
        let mut parts = if drawn {
            entity_models.map_or_else(
                || special::load_parts(root.prepared()),
                special::load_parts_from_document,
            )
        } else {
            HashMap::new()
        };
        // Mod skull types, resolved once here so a head draws as a vanilla one does.
        let mut skull_textures = HashMap::new();
        if drawn {
            for (kind, part, texture) in crate::skull_models::all() {
                parts.insert(kind.to_owned(), part.clone());
                skull_textures.insert(kind, texture);
            }
        }
        let grass = if drawn {
            root.source()
                .read("assets/minecraft/textures/colormap/grass.png")
                .map_err(Into::into)
                .and_then(|bytes| crate::hud::decode_bytes(&bytes))
                .map(|(_, _, rgba)| argb_pixels(&rgba).into_iter().map(|p| p as i32).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let item_ids = horizon_protocol::registry::Builtin::find(root.prepared())
            .and_then(|p| horizon_protocol::registry::Builtin::load(&p).ok())
            .and_then(|b| {
                let ids = b.get("minecraft:item")?;
                let mut out = HashMap::new();
                for i in 0.. {
                    let Some(name) = ids.name(i) else { break };
                    out.insert(name.to_owned(), i);
                }
                Some(out)
            })
            .unwrap_or_default();
        let static_items: FxHashSet<String> = models.static_item_ids().into_iter().collect();
        let static_definitions: FxHashMap<String, StaticComponentMask> =
            models.static_definition_masks().into_iter().collect();
        let static_component_items: FxHashMap<String, StaticComponentMask> =
            models.static_component_item_masks().into_iter().collect();
        Ok(Self {
            glint_atlas: Mutex::default(),
            core_gui_atlas: Mutex::default(),
            core_gui: Default::default(),
            item_ids,
            models,
            library,
            sprites: FileSprites {
                root: root.source().clone(),
                permutations,
                cache: Mutex::default(),
                translucent: RwLock::default(),
            },
            baked: RwLock::default(),
            baked_epoch: AtomicU64::new(0),
            special_extents: RwLock::default(),
            static_items,
            static_definitions,
            static_component_items,
            static_cache: std::array::from_fn(|_| RwLock::default()),
            static_component_cache: std::array::from_fn(|_| RwLock::default()),
            dynamic_cache: std::array::from_fn(|_| RwLock::default()),
            cache_capacity: crate::hud::HudAtlas::ITEM_CACHE_CAPACITY,
            generation: NEXT_RENDERER_GENERATION.fetch_add(1, Ordering::Relaxed),
            gui_drawn: Mutex::default(),
            parts,
            skull_textures,
            grass,
            cit,
        })
    }
    /// Shared entry budget for this renderer's caches, derived from
    /// [`crate::hud::HudAtlas::ITEM_CACHE_CAPACITY`].
    pub fn cache_capacity(&self) -> usize {
        self.cache_capacity
    }
    pub fn baked_epoch(&self) -> u64 {
        self.baked_epoch.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    pub(crate) fn set_cache_capacity(&mut self, capacity: usize) {
        self.cache_capacity = capacity.max(1);
    }
    /// Monotonic pack-load generation id, bumped whenever resource packs reload.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Whether `item` is classified as a static item (plain stacks always resolve to the same
    /// layers regardless of context or `ItemEnv`).
    pub fn is_static_item(&self, item: &str) -> bool {
        self.static_items.contains(item)
    }
    /// Open a batched read guard over `display`'s static item cache (`None` when CIT rules are
    /// loaded). Hold across per-frame loops (dropped items, item frames) to avoid per-item locks.
    pub fn static_cache_for(&self, display: DisplayContext) -> Option<StaticDisplayCache<'_>> {
        if self.cit.is_some() {
            return None;
        }
        Some(StaticDisplayCache::new(self, display))
    }
    /// Look up or populate the cached [`CachedStaticItem`] for a plain `item` id and `display`.
    /// When the cache lock is busy (for example, when a [`StaticDisplayCache`] read guard for this
    /// display is live on the current thread), falls back to the freshly built item without
    /// blocking. Returns `None` when CIT rules are active, for air, or for any dynamic / foil /
    /// missing item.
    pub fn resolve_static(
        &self,
        item: &str,
        display: DisplayContext,
    ) -> Option<Arc<CachedStaticItem>> {
        if self.cit.is_some() || !self.static_items.contains(item) {
            return None;
        }
        let lock = &self.static_cache[display.index()];
        if let Ok(cache) = lock.try_read()
            && let Some(hit) = cache.get(item)
        {
            return Some(Arc::clone(hit));
        }
        let built = self.build_static_item(item, display)?;
        if let Ok(mut cache) = lock.try_write() {
            if !cache.contains_key(item) && cache.len() >= self.cache_capacity {
                cache.clear();
            }
            return Some(Arc::clone(cache.entry(item.to_owned()).or_insert(built)));
        }
        if let Ok(cache) = lock.try_read()
            && let Some(hit) = cache.get(item)
        {
            return Some(Arc::clone(hit));
        }
        Some(built)
    }
    fn build_static_item(
        &self,
        item: &str,
        display: DisplayContext,
    ) -> Option<Arc<CachedStaticItem>> {
        let resolved = self.models.resolve_static(item)?;
        let mut layers = Vec::with_capacity(resolved.layers.len());
        for layer in resolved.layers {
            let LayerContent::Model { model } = layer.content else {
                unreachable!("resolve_static only emits Model layers");
            };
            let entry = self.bake_entry(&model);
            let matrix = glam_matrix(&entry.model.layer_matrix(display, &layer.transform));
            let uses_block_light = entry.model.uses_block_light;
            let particle = sprite_name(&entry.model.particle.sprite).to_owned();
            layers.push(LayerRender {
                geometry: LayerGeometry::Quads(entry.model),
                tints: layer.tints,
                nested: false,
                foil: FoilType::None,
                matrix,
                uses_block_light,
                particle,
                extents: entry.extents,
            });
        }
        let state = ItemRenderState {
            display,
            layers,
            oversized_in_gui: resolved.oversized_in_gui,
            animated: false,
            cit_glint: None,
            hdr_tier: 0,
            hdr_light: 0,
        };
        let bounding_box = state.bounding_box();
        Some(Arc::new(CachedStaticItem {
            state,
            bounding_box,
        }))
    }
    /// The models a pack's own item definitions (outside the `minecraft` namespace) draw, at any
    /// depth of their composite, condition, select and range nodes.
    pub fn pack_model_names(&self) -> Vec<String> {
        fn leaves(node: &ItemModelNode, out: &mut Vec<String>) {
            match node {
                ItemModelNode::Model(leaf) => out.push(leaf.model.clone()),
                ItemModelNode::Composite { models, .. } => {
                    models.iter().for_each(|m| leaves(m, out))
                }
                ItemModelNode::Condition {
                    on_true, on_false, ..
                } => {
                    leaves(on_true, out);
                    leaves(on_false, out);
                }
                ItemModelNode::Select {
                    cases, fallback, ..
                } => {
                    cases.iter().for_each(|c| leaves(&c.model, out));
                    fallback.iter().for_each(|f| leaves(f, out));
                }
                ItemModelNode::RangeDispatch {
                    entries, fallback, ..
                } => {
                    entries.iter().for_each(|(_, m)| leaves(m, out));
                    fallback.iter().for_each(|f| leaves(f, out));
                }
                ItemModelNode::Registered { models, .. } => {
                    models.iter().for_each(|(_, m)| leaves(m, out))
                }
                _ => {}
            }
        }
        let mut names = Vec::new();
        for (_, item) in self
            .models
            .definitions
            .iter()
            .filter(|(id, _)| !id.starts_with("minecraft:"))
        {
            leaves(&item.model, &mut names);
        }
        names.sort_unstable();
        names.dedup();
        names
    }
    /// Bakes `names` ahead, with their corners: vanilla bakes every model when it loads a pack, so
    /// the first time one shows nothing stops to bake it (a server's large models, its railway's,
    /// took seconds). Stops once the pack's renderer is dropped (the pack unloaded or reloaded).
    pub fn bake_ahead(renderer: &Weak<Self>, names: Vec<String>) {
        for name in names {
            let Some(renderer) = renderer.upgrade() else {
                return;
            };
            renderer.bake_entry(&name);
        }
    }
    /// [`Self::bake_ahead`] on an "Item models" worker, when the pack has models of its own. The
    /// worker holds the renderer weakly, so an unloaded pack stops it. A mod's code-made model
    /// (a wasm model loader) runs its guest there, so the worker gets the guest stack.
    pub fn start_bake_ahead(self: &Arc<Self>) -> Option<std::thread::JoinHandle<()>> {
        let names = self.pack_model_names();
        if names.is_empty() {
            return None;
        }
        let ahead = Arc::downgrade(self);
        horizon_guest_stack::spawn("Item models".into(), move || {
            Self::bake_ahead(&ahead, names)
        })
        .ok()
    }
    /// `ModelBakery` item baking, cached per model.
    pub fn bake(&self, model: &str) -> Arc<BakedItemModel> {
        self.bake_entry(model).model
    }
    fn bake_entry(&self, model: &str) -> BakedEntry {
        self.baked_entry_with(model, || {
            bake_item_model(&self.library, &self.sprites, model)
        })
    }
    /// A layer baked from something other than a model id, such as an extruded sprite,
    /// cached together with its quad extents and particle sprite under `key` (which no model id
    /// can equal: identifiers hold no NUL).
    fn baked_entry_with(
        &self,
        key: &str,
        bake: impl FnOnce() -> std::result::Result<BakedItemModel, horizon_assets::DecodeError>,
    ) -> BakedEntry {
        if let Ok(cache) = self.baked.read()
            && let Some(hit) = cache.get(key)
        {
            return hit.clone();
        }
        let model = bake()
            .or_else(|_| bake_item_model(&self.library, &self.sprites, MISSING_MODEL))
            .map(Arc::new)
            .unwrap_or_else(|_| {
                Arc::new(BakedItemModel {
                    quads: Vec::new(),
                    uses_block_light: false,
                    particle: horizon_assets::model::Material {
                        sprite: horizon_assets::item_bake::MISSING_SPRITE.to_owned(),
                        force_translucent: false,
                    },
                    transforms: Default::default(),
                })
            });
        let entry = BakedEntry {
            extents: Arc::new(corners(&model)),
            model,
        };
        if let Ok(mut cache) = self.baked.write() {
            if !cache.contains_key(key) && cache.len() >= self.cache_capacity {
                cache.clear();
                self.baked_epoch.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut drawn) = self.gui_drawn.try_lock() {
                    drawn.clear();
                }
            }
            return cache.entry(key.to_owned()).or_insert(entry).clone();
        }
        entry
    }
    fn special_extents(&self, model: &SpecialModel) -> Arc<Vec<Vec3>> {
        let key = model.to_json().to_string();
        if let Ok(cache) = self.special_extents.read()
            && let Some(hit) = cache.get(&key)
        {
            return hit.clone();
        }
        let out = Arc::new(special::extents(self, model));
        if let Ok(mut cache) = self.special_extents.write() {
            return cache.entry(key).or_insert(out).clone();
        }
        out
    }
}
/// A cache key for an extruded sprite layer: `\0` keeps it out of model ids' space.
fn sprite_layer_key(sprite: &str, mask: Option<&str>) -> String {
    format!("\0{sprite}\0{}", mask.unwrap_or_default())
}
/// `CuboidItemModelWrapper.computeExtents`: the distinct quad corners.
fn corners(baked: &BakedItemModel) -> Vec<Vec3> {
    let mut out: Vec<Vec3> = Vec::new();
    let mut seen = FxHashSet::default();
    for q in &baked.quads {
        for p in q.positions {
            // Adding 0.0 makes -0.0 and 0.0 one corner.
            if seen.insert(p.map(|v| (v + 0.0).to_bits())) {
                out.push(Vec3::from(p));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
