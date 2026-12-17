//! Layers on living entity renderers, as a client mod adds them in `register_entity_layers`
//! (NeoForge's `EntityRenderersEvent.AddLayers` and `RenderLayer`).
//!
//! A layer draws over a living entity of one type, or over every player of one player model, after
//! its model and the layers before it. The game asks for the layers on every resource load, as the
//! renderers are built again, and resolves each target's layers to the slot its draw reads, so a
//! frame hands an entity to its own type's layers and to no other mod.
use crate::wire::{Reader, Wire, WireError, Writer};
use crate::{BlockEntityDrawContext, EntityRenderState, Hand, Identifier, PosedParts};
use std::sync::Arc;

/// A player model, as a player's skin chooses it: each has a renderer of its own, and a layer added
/// to one draws on every player using it (NeoForge's `PlayerModelType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum PlayerModel {
    /// Steve's arms, four pixels wide.
    Wide,
    /// Alex's arms, three pixels wide.
    Slim,
}

/// A frame-local skin override for the local player (`resolve_player_skin`).
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: mods construct it with a literal and read its fields
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerSkinOverride {
    /// Identifier of a live 64×64 dynamic texture registered by a client mod.
    pub texture: Identifier,
    /// Player model width (`Wide` for 4px Steve arms, `Slim` for 3px Alex arms).
    pub model: PlayerModel,
}

impl PlayerSkinOverride {
    /// The override naming texture `texture` drawn with player model `model`.
    pub fn new(texture: Identifier, model: PlayerModel) -> Self {
        Self { texture, model }
    }
}

/// What a layer is added to, or whose stock layers are queried or hidden.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum LayerTarget {
    /// Every entity of a living entity type (`minecraft:zombie`, `mymod:golem`).
    Entity(String),
    /// Every player of a player model.
    Player(PlayerModel),
}

/// An armour slot on `HumanoidArmorLayer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum ArmorLayerSlot {
    /// Helmet slot.
    Head,
    /// Chestplate slot.
    Chest,
    /// Leggings slot.
    Legs,
    /// Boots slot.
    Feet,
}

/// An independent rendering pass of `HumanoidArmorLayer` / `EquipmentLayerRenderer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum ArmorLayerPass {
    /// Base armour material layers (including dyed leather overlays).
    Base,
    /// Armour trim pattern overlay.
    Trim,
    /// Enchantment foil glint pass.
    Glint,
}

/// A built-in (stock) layer of a vanilla 26.3 living-entity renderer.
///
/// Mods' own layers added through [`EntityLayers::add`] are never stock layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum StockLayer {
    /// `HumanoidArmorLayer` / `EquipmentLayerRenderer` for one armour slot and pass.
    Armor(ArmorLayerSlot, ArmorLayerPass),
    /// `WingsLayer` (elytra).
    Wings,
    /// `CapeLayer` (player cape).
    Cape,
    /// `CustomHeadLayer` (carved pumpkin, mob head, or other worn head item).
    CustomHead,
    /// `ItemInHandLayer` / `PlayerItemInHandLayer` for one hand.
    HeldItem(Hand),
    /// `SnowGolemHeadLayer` (a snow golem's carved pumpkin).
    SnowGolemHead,
    /// `ParrotOnShoulderLayer` (parrots perched on a player's shoulders).
    ParrotOnShoulder,
    /// `ArrowLayer` (arrows stuck in a player's body).
    Arrow,
    /// `BeeStingerLayer` (bee stingers stuck in a player's body).
    BeeStinger,
    /// `SpinAttackEffectLayer` (riptide spin attack swirl box).
    SpinAttackEffect,
    /// `Deadmau5EarsLayer` (player ears).
    Deadmau5Ears,
}

/// Lets an [`StockEntityRenderLayer`] conditionally redraw a built-in (stock) layer that was hidden for
/// this target during `register_entity_layers`.
///
/// Geometry submitted via [`Self::draw_stock_layer`] is emitted after everything the layer drew
/// through `draw`, regardless of call order within a single [`StockEntityRenderLayer::submit`]. If
/// `submit` returns `Err` or panics, stock-layer geometry emitted during that call is rolled back
/// atomically with `draw`.
pub trait StockLayerDraw {
    /// Submits the hidden stock `layer` for the entity currently being drawn, with its exact frame
    /// pose, light and vanilla visibility conditions.
    ///
    /// Returns `Err` if `layer` is not supported by this entity's renderer or was not hidden for
    /// this target in `register_entity_layers`.
    fn draw_stock_layer(&mut self, layer: StockLayer) -> Result<(), String>;
}

/// A mod's layer: NeoForge's `RenderLayer`, held by the game for every entity of its target.
/// Entities of a target share one layer, so what differs between them comes from
/// [`EntityRenderState`].
///
/// A frame has no `Host`: drawing reads nothing of the world but what the state, the parts,
/// `draw` and `stock` give. A layer that needs more reads it in a hook and keeps what it read.
pub trait StockEntityRenderLayer: Send + Sync + 'static {
    /// `RenderLayer.submit`: draw over `entity` with `draw`'s helpers (`quad`, `cube`, `block`,
    /// `item`, `model_part`), after its model and the layers before this one. The pose stack starts
    /// in the entity's frame: at its feet, turned with its body, +z the way it faces, +x its left,
    /// +y up, in blocks (`entity.yaw` is the body's turn, `entity.pitch` the head's).
    /// `draw.model_frame()`, once at the start, moves it into vanilla's model frame, the pose the
    /// model was drawn in (+y down, the front towards -z, the origin at the model's root), as a
    /// Java `RenderLayer` gets it. `parts` are a humanoid model's parts as vanilla posed them this
    /// frame, in the model frame, to attach to an arm or the head; None for a model that isn't
    /// humanoid. `draw` also has the partial tick, the game time and the entity's light. `stock`
    /// lets the layer conditionally redraw a stock layer that was hidden for this target in
    /// `register_entity_layers`; geometry from `stock.draw_stock_layer(...)` is submitted after
    /// everything emitted through `draw`, whatever the call order within one `submit`. Asked once
    /// a frame for each entity of the target in view, but not for one whose `render_living_pre` or
    /// `render_player_pre` a mod canceled: as with NeoForge's canceled `RenderLivingEvent.Pre`,
    /// none of its layers draw then. A frame is drawn afresh: `draw.keep()` does nothing here.
    /// `Ok(())` keeps what it drew. An `Err`, a panic, and a wasm call that is refused or traps
    /// all mean the same: what it drew this frame (through both `draw` and `stock`) is dropped,
    /// the error is logged once, and the layer is asked no more until the next resource load adds
    /// it again.
    fn submit(
        &self,
        entity: &EntityRenderState,
        parts: Option<&PosedParts>,
        draw: &mut dyn BlockEntityDrawContext,
        stock: &mut dyn StockLayerDraw,
    ) -> Result<(), String>;
}

crate::wire::wire_handlers::handler!(dyn StockEntityRenderLayer, "StockEntityRenderLayer");

/// A mod's layer: NeoForge's `RenderLayer`, held by the game for every entity of its target.
/// Entities of a target share one layer, so what differs between them comes from
/// [`EntityRenderState`].
///
/// A frame has no `Host`: drawing reads nothing of the world but what the state, the parts and
/// `draw` give. A layer that needs more reads it in a hook and keeps what it read.
pub trait EntityRenderLayer: Send + Sync + 'static {
    /// `RenderLayer.submit`: draw over `entity` with `draw`'s helpers (`quad`, `cube`, `block`,
    /// `item`, `model_part`), after its model and the layers before this one. The pose stack starts
    /// in the entity's frame: at its feet, turned with its body, +z the way it faces, +x its left,
    /// +y up, in blocks (`entity.yaw` is the body's turn, `entity.pitch` the head's).
    /// `draw.model_frame()`, once at the start, moves it into vanilla's model frame, the pose the
    /// model was drawn in (+y down, the front towards -z, the origin at the model's root), as a
    /// Java `RenderLayer` gets it. `parts` are a humanoid model's parts as vanilla posed them this
    /// frame, in the model frame, to attach to an arm or the head; None for a model that isn't
    /// humanoid. `draw` also has the partial tick, the game time and
    /// the entity's light. Asked once a frame for each entity of the target in view, but not for
    /// one whose `render_living_pre` or `render_player_pre` a mod canceled: as with NeoForge's
    /// canceled `RenderLivingEvent.Pre`, none of its layers draw then. A frame is
    /// drawn afresh: `draw.keep()` does nothing here. `Ok(())` keeps what it drew. An `Err`, a
    /// panic, and a wasm call that is refused or traps all mean the same: what it drew this frame
    /// is dropped, the error is logged once, and the layer is asked no more until the next
    /// resource load adds it again.
    fn submit(
        &self,
        entity: &EntityRenderState,
        parts: Option<&PosedParts>,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String>;
}

crate::wire::wire_handlers::handler!(dyn EntityRenderLayer, "EntityRenderLayer");

/// The layer registry `register_entity_layers` hands out: NeoForge's
/// `EntityRenderersEvent.AddLayers`, with what it tells of the renderers this load built.
pub trait EntityLayers {
    /// `getEntityTypes`: every entity type that has a renderer this load, vanilla's and the mods'
    /// (`minecraft:oak_boat`, `mymod:bolt`), sorted. A player has none of its own: its renderers
    /// are the player models'.
    fn entity_types(&self) -> Vec<String>;
    /// Whether `entity_type`'s renderer is a living entity's, the only kind that takes layers.
    /// False for a type with no renderer.
    fn is_living(&self, entity_type: &str) -> bool;
    /// `getSkins`: the player models, each with a renderer of its own.
    fn player_models(&self) -> Vec<PlayerModel>;
    /// Whether a mod registered `entity_type`'s renderer (`register_entity_renderers`), rather than
    /// it being the game's own.
    fn has_mod_renderer(&self, entity_type: &str) -> bool;
    /// The built-in (stock) layers that `target`'s vanilla renderer draws this load. Empty for
    /// unknown targets, non-living targets, `minecraft:player`, unrouted living types, or targets
    /// whose renderer was replaced by a mod (`has_mod_renderer`).
    fn stock_layers(&self, target: &LayerTarget) -> Vec<StockLayer>;
    /// Hides a built-in (stock) `layer` on `target` for the duration of this resource load. A mod
    /// layer added to `target` may still draw it back for individual entities via
    /// [`StockLayerDraw::draw_stock_layer`].
    ///
    /// Validates `target` with the same rules as [`Self::add`], and also refuses targets whose
    /// renderer was replaced by a mod (`has_mod_renderer`) or layers not in
    /// [`Self::stock_layers`]. Hiding the same layer twice is harmless. Resets on every resource
    /// load.
    fn hide(&mut self, target: LayerTarget, layer: StockLayer) -> Result<(), String>;
    /// Like [`Self::add`], with a stock redraw context for the submitted layer.
    fn add_with_stock(
        &mut self,
        target: LayerTarget,
        layer: Arc<dyn StockEntityRenderLayer>,
    ) -> Result<(), String>;
    /// `addLayer`: `layer` draws over every entity of `target`, after the layers added to it
    /// before, whichever mod added them. A target that can't take layers is refused: not an entity
    /// type, a type whose renderer isn't a living one, `minecraft:player` (whose layers go to a
    /// player model), and a living type that draws through a route of its own that doesn't run
    /// layers yet (the armour stand, the ender dragon). The `Err` names it, and the game logs it
    /// too.
    fn add(&mut self, target: LayerTarget, layer: Arc<dyn EntityRenderLayer>)
    -> Result<(), String>;
}
