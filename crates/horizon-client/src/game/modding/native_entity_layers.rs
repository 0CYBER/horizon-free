//! Layers on living entity renderers, added by mods on the client: `native_register_entity_layers`
//! (NeoForge's `EntityRenderersEvent.AddLayers`) is asked on every resource load, after the entity
//! renderers resolve, and the layers and hidden stock layers it collects are resolved to the slot
//! each draw reads: a mob's type (its shared `MobType`, which the game's types never replace while
//! it runs) or a player's model. A frame then hands an entity to its own target's layers, after its
//! model and the vanilla layers, each through the guard renderers draw through
//! ([`Game::guarded_entity_draw`]). With no layer or stock hide at all, a frame checks one flag per
//! entity and builds nothing.
use super::{
    Game, entity_type_rows::EntityTypeRows, native_entity_renderers::Resolved,
    native_mob_draw::mob_pose,
};
use glam::{DVec3, Mat4};
use horizon_client::{
    fast_hash::FxHashMap,
    mesher::Vertex,
    mobs::{
        Mob, MobType, Species,
        stock_layer_mask::{
            StockLayerMask, StockLayerScope, stock_layer_name, supported_for_player,
            supported_for_species,
        },
    },
};
use mod_api::{
    __private::game::RegistrationContextNew, EntityLayers, EntityRenderLayer, EntityRenderer,
    HiddenParts, LayerTarget, PlayerModel, PosedParts, RegistrationContext, StockEntityRenderLayer,
    StockLayer, StockLayerDraw,
};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::{
        Arc, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// The player's entity type: its renderers are the player models', so its layers go to those.
const PLAYER: &str = "minecraft:player";
/// The armour stand's entity type: no mob, but its own draw runs its layers
/// (`native_stand_draw`).
const STAND: &str = super::armor_stands::TYPE_ID;

/// One target's layers, in the order they were added.
pub(in crate::game) type Layers = Arc<[RegisteredLayer]>;

pub(in crate::game) enum RegisteredLayer {
    Plain(Resolved<dyn EntityRenderLayer>),
    Stock(Resolved<dyn StockEntityRenderLayer>),
}

/// What the last resource load resolved for one target (mob type or player model): its added mod
/// layers and its hidden built-in stock layers.
#[derive(Clone, Default)]
pub(in crate::game) struct TargetLayers {
    pub(in crate::game) layers: Option<Layers>,
    pub(in crate::game) hidden: StockLayerMask,
}

impl TargetLayers {
    fn is_empty(&self) -> bool {
        self.layers.is_none() && self.hidden.is_empty()
    }
}

/// Per-draw context needed by [`StockLayerDraw::draw_stock_layer`] to redraw a hidden stock layer
/// with the entity's exact frame pose, light and vanilla visibility conditions.
#[derive(Clone, Copy)]
pub(in crate::game) struct StockLayerContext<'a> {
    pub(in crate::game) hidden: StockLayerMask,
    pub(in crate::game) modded_renderer: bool,
    pub(in crate::game) in_world: bool,
    pub(in crate::game) invisible: bool,
    pub(in crate::game) hidden_parts: HiddenParts,
    pub(in crate::game) first_person: Option<&'a mod_api::FirstPersonBody>,
    pub(in crate::game) player_name: Option<&'a str>,
    pub(in crate::game) local_player: bool,
    /// The stock draw this redraw stands in for ran under `cem_anim::in_gui`
    /// (a screen's preview): an armour redraw re-evaluates its CEM animation,
    /// so it must see the same `is_in_gui`.
    pub(in crate::game) in_gui: bool,
}

#[cfg(test)]
impl StockLayerContext<'_> {
    /// Default context with no hidden stock layers (used when no stock layer can be redrawn).
    pub(in crate::game) fn none() -> Self {
        Self {
            hidden: StockLayerMask::EMPTY,
            modded_renderer: false,
            in_world: true,
            invisible: false,
            hidden_parts: HiddenParts::default(),
            first_person: None,
            player_name: None,
            local_player: false,
            in_gui: false,
        }
    }
}

/// Whether the last load resolved any layer or hidden stock layer: a frame checks only this when
/// none was registered.
static ANY: AtomicBool = AtomicBool::new(false);

/// The table the last resource load resolved; none before the first.
static TABLE: RwLock<Option<LayerTable>> = RwLock::new(None);

/// What one `register_entity_layers` round collects: the [`EntityLayers`] mods are handed, with
/// what this load's renderers are, the layers added to each target, and the stock layers hidden on
/// each target.
pub(super) struct LayerRegistration<'a> {
    rows: &'a EntityTypeRows,
    mod_renderers: &'a BTreeMap<String, Arc<dyn EntityRenderer>>,
    /// The species of a living type drawn where layers run (as a mob), or None if unrouted.
    species_of: &'a dyn Fn(&str) -> Option<Species>,
    entity: BTreeMap<String, Vec<RegisteredLayer>>,
    wide: Vec<RegisteredLayer>,
    slim: Vec<RegisteredLayer>,
    hidden_entity: BTreeMap<String, StockLayerMask>,
    hidden_wide: StockLayerMask,
    hidden_slim: StockLayerMask,
}

impl<'a> LayerRegistration<'a> {
    pub(super) fn new(
        rows: &'a EntityTypeRows,
        mod_renderers: &'a BTreeMap<String, Arc<dyn EntityRenderer>>,
        species_of: &'a dyn Fn(&str) -> Option<Species>,
    ) -> Self {
        Self {
            rows,
            mod_renderers,
            species_of,
            entity: BTreeMap::new(),
            wide: Vec::new(),
            slim: Vec::new(),
            hidden_entity: BTreeMap::new(),
            hidden_wide: StockLayerMask::EMPTY,
            hidden_slim: StockLayerMask::EMPTY,
        }
    }

    /// Why `id` can't take a layer; none for a routed living entity type.
    fn refusal(&self, id: &str) -> Option<&'static str> {
        if id == PLAYER {
            Some("a player takes layers through its model (wide or slim)")
        } else if !self.rows.contains(id) {
            Some("it is no entity type")
        } else if !self.rows.is_living(id) {
            Some("its renderer is not a living entity's, and only those take layers")
        } else if id != STAND && (self.species_of)(id).is_none() {
            Some("it draws through a route of its own, which does not run layers yet")
        } else {
            None
        }
    }

    fn supported_mask(&self, target: &LayerTarget) -> StockLayerMask {
        match target {
            LayerTarget::Player(_) => supported_for_player(),
            LayerTarget::Entity(id) => {
                if self.refusal(id).is_some() || self.mod_renderers.contains_key(id) {
                    return StockLayerMask::EMPTY;
                }
                (self.species_of)(id).map_or(StockLayerMask::EMPTY, supported_for_species)
            }
        }
    }
}

impl EntityLayers for LayerRegistration<'_> {
    fn entity_types(&self) -> Vec<String> {
        self.rows
            .ids
            .iter()
            .filter(|id| *id != PLAYER)
            .cloned()
            .collect()
    }

    fn is_living(&self, entity_type: &str) -> bool {
        entity_type != PLAYER && self.rows.is_living(entity_type)
    }

    fn player_models(&self) -> Vec<PlayerModel> {
        vec![PlayerModel::Wide, PlayerModel::Slim]
    }

    fn has_mod_renderer(&self, entity_type: &str) -> bool {
        self.rows.contains(entity_type) && self.mod_renderers.contains_key(entity_type)
    }

    fn stock_layers(&self, target: &LayerTarget) -> Vec<StockLayer> {
        self.supported_mask(target).to_vec()
    }

    fn hide(&mut self, target: LayerTarget, layer: StockLayer) -> Result<(), String> {
        if let LayerTarget::Entity(ref id) = target {
            if let Some(why) = self.refusal(id) {
                let why = format!(
                    "hiding stock layer {} for {id} is refused: {why}",
                    stock_layer_name(layer)
                );
                log::warn!("Horizon: {why}");
                return Err(why);
            }
            if id == STAND {
                let why = format!(
                    "hiding stock layer {} for {id} is refused: its stock layers can't be hidden yet",
                    stock_layer_name(layer)
                );
                log::warn!("Horizon: {why}");
                return Err(why);
            }
            if self.mod_renderers.contains_key(id) {
                let why = format!(
                    "hiding stock layer {} for {id} is refused: a mod replaced its renderer",
                    stock_layer_name(layer)
                );
                log::warn!("Horizon: {why}");
                return Err(why);
            }
        }
        let supported = self.supported_mask(&target);
        if !supported.contains(layer) {
            let target_name = match &target {
                LayerTarget::Player(PlayerModel::Wide) => "wide player",
                LayerTarget::Player(PlayerModel::Slim) => "slim player",
                LayerTarget::Entity(id) => id.as_str(),
            };
            let why = format!(
                "hiding stock layer {} for {target_name} is refused: this renderer does not have that stock layer",
                stock_layer_name(layer)
            );
            log::warn!("Horizon: {why}");
            return Err(why);
        }
        match target {
            LayerTarget::Player(PlayerModel::Wide) => self.hidden_wide.insert(layer),
            LayerTarget::Player(PlayerModel::Slim) => self.hidden_slim.insert(layer),
            LayerTarget::Entity(id) => self.hidden_entity.entry(id).or_default().insert(layer),
        }
        Ok(())
    }

    fn add(
        &mut self,
        target: LayerTarget,
        layer: Arc<dyn EntityRenderLayer>,
    ) -> Result<(), String> {
        self.register(target, RegisteredLayer::Plain(Resolved::new(layer)))
    }

    fn add_with_stock(
        &mut self,
        target: LayerTarget,
        layer: Arc<dyn StockEntityRenderLayer>,
    ) -> Result<(), String> {
        self.register(target, RegisteredLayer::Stock(Resolved::new(layer)))
    }
}

impl LayerRegistration<'_> {
    fn register(&mut self, target: LayerTarget, layer: RegisteredLayer) -> Result<(), String> {
        match target {
            LayerTarget::Player(PlayerModel::Wide) => self.wide.push(layer),
            LayerTarget::Player(PlayerModel::Slim) => self.slim.push(layer),
            LayerTarget::Entity(id) => {
                if let Some(why) = self.refusal(&id) {
                    let why = format!("the entity layer for {id} is refused: {why}");
                    log::warn!("Horizon: {why}");
                    return Err(why);
                }
                self.entity.entry(id).or_default().push(layer);
            }
        }
        Ok(())
    }
}

/// The layers and hidden stock layers by the slot each draw reads: rebuilt on every resource load.
#[derive(Default)]
pub(super) struct LayerTable {
    /// By the address of the mob type the game shares with every mob of the type.
    mobs: FxHashMap<usize, TargetLayers>,
    wide: TargetLayers,
    slim: TargetLayers,
    /// The armour stand's, which has no `MobType`.
    stand: Option<Layers>,
}

impl LayerTable {
    /// The table for what `registration` collected, with `mob_types` the types the game draws as
    /// mobs (the only living types `add` and `hide` accept).
    pub(super) fn resolve(
        mut registration: LayerRegistration<'_>,
        mob_types: &HashMap<String, Arc<MobType>>,
    ) -> Self {
        let resolved = |layers: Vec<RegisteredLayer>| -> Option<Layers> {
            (!layers.is_empty()).then(|| layers.into())
        };
        let stand = registration.entity.remove(STAND).and_then(resolved);
        let mut mobs: FxHashMap<usize, TargetLayers> = FxHashMap::default();
        for (id, layers) in registration.entity {
            let Some(kind) = mob_types.get(&id) else {
                continue;
            };
            let hidden = registration.hidden_entity.remove(&id).unwrap_or_default();
            let plan = TargetLayers {
                layers: resolved(layers),
                hidden,
            };
            if !plan.is_empty() {
                mobs.insert(Arc::as_ptr(kind) as usize, plan);
            }
        }
        for (id, hidden) in registration.hidden_entity {
            if hidden.is_empty() {
                continue;
            }
            let Some(kind) = mob_types.get(&id) else {
                continue;
            };
            mobs.insert(
                Arc::as_ptr(kind) as usize,
                TargetLayers {
                    layers: None,
                    hidden,
                },
            );
        }
        Self {
            mobs,
            wide: TargetLayers {
                layers: resolved(registration.wide),
                hidden: registration.hidden_wide,
            },
            slim: TargetLayers {
                layers: resolved(registration.slim),
                hidden: registration.hidden_slim,
            },
            stand,
        }
    }

    fn is_empty(&self) -> bool {
        self.mobs.is_empty() && self.wide.is_empty() && self.slim.is_empty() && self.stand.is_none()
    }

    /// The plan of `mob`: its player model's for a player, else its type's.
    pub(super) fn of(&self, mob: &Mob) -> Option<&TargetLayers> {
        match (&*mob.kind.id == PLAYER, mob.slim) {
            (true, true) => (!self.slim.is_empty()).then_some(&self.slim),
            (true, false) => (!self.wide.is_empty()).then_some(&self.wide),
            (false, _) => self.mobs.get(&(Arc::as_ptr(&mob.kind) as usize)),
        }
    }
}

/// Collects validated `StockLayerDraw::draw_stock_layer` requests during one
/// [`StockEntityRenderLayer::submit`] call so they can be emitted after `draw` if and only if `submit`
/// succeeds.
#[derive(Default)]
struct StockLayerRecorder {
    supported: StockLayerMask,
    hidden: StockLayerMask,
    requested: Vec<StockLayer>,
}

impl StockLayerRecorder {
    fn new(mob: &Mob, context: StockLayerContext<'_>) -> Self {
        let supported = if context.modded_renderer {
            StockLayerMask::EMPTY
        } else if &*mob.kind.id == PLAYER {
            supported_for_player()
        } else {
            supported_for_species(mob.species())
        };
        Self {
            supported,
            hidden: context.hidden,
            requested: Vec::new(),
        }
    }
}

impl StockLayerDraw for StockLayerRecorder {
    fn draw_stock_layer(&mut self, layer: StockLayer) -> Result<(), String> {
        if !self.supported.contains(layer) {
            return Err(format!(
                "cannot draw stock layer {}: this renderer does not support it",
                stock_layer_name(layer)
            ));
        }
        if !self.hidden.contains(layer) {
            return Err(format!(
                "cannot draw stock layer {}: it was not hidden for this target in register_entity_layers",
                stock_layer_name(layer)
            ));
        }
        if !self.requested.contains(&layer) {
            self.requested.push(layer);
        }
        Ok(())
    }
}

/// Where one frame draws the layers of an entity that is no mob.
pub(super) struct LayerPlace {
    pub(super) partial: f32,
    pub(super) transform: mod_api::EntityTransform,
    /// The block it stands in.
    pub(super) block: [i32; 3],
    /// A layer's first pose: at the feet, turned with the body.
    pub(super) pose: Mat4,
    /// `draw.model_frame()`'s step from `pose` ([`model_frame_step`]).
    pub(super) step: Mat4,
    pub(super) light: u32,
}

/// The step a layer's `draw.model_frame()` multiplies by: from `pose`, the layer's first pose (at
/// the feet, turned with the body), to the pose the engine drew `mob`'s model in at `partial`
/// from `camera` (`base_transform`: `LivingEntityRenderer.submit`'s stack after `setupRotations`,
/// the flip, the renderer's scale and the `-1.501` offset). So `pose * step` is that pose.
pub(super) fn model_frame_step(mob: &Mob, partial: f32, camera: DVec3, pose: Mat4) -> Mat4 {
    pose.inverse() * horizon_client::mobs::render::base_transform(mob, partial, camera)
}

/// Runs `draw` with only `layer` unmasked in the thread-local [`StockLayerScope`], unless the
/// active first-person body filter suppresses `layer`.
fn with_stock_layer_redraw_scope(
    layer: StockLayer,
    first_person: Option<&mod_api::FirstPersonBody>,
    draw: impl FnOnce(),
) {
    use mod_api::FirstPersonBodyLayer as Body;
    let filter = match layer {
        StockLayer::Armor(mod_api::ArmorLayerSlot::Head, _) => Some(Body::Helmet),
        StockLayer::CustomHead => Some(Body::HeadItem),
        StockLayer::Wings => Some(Body::Elytra),
        StockLayer::HeldItem(_) => Some(Body::HeldItems),
        StockLayer::Arrow | StockLayer::BeeStinger => Some(Body::StuckItems),
        StockLayer::Deadmau5Ears => Some(Body::Ears),
        _ => None,
    };
    if let (Some(body), Some(filter)) = (first_person, filter)
        && body.layer_hidden(filter)
    {
        return;
    }
    let _scope = StockLayerScope::enter(StockLayerMask::ALL.without(layer));
    draw();
}

impl Game<'_> {
    /// The layers and hidden stock layers the last load resolved for `mob` (a player's model's for
    /// a player), looked up once per mob a frame. With no layer or hide registered at all, returns
    /// an empty plan after a single atomic flag check, with no lock and no lookup.
    pub(in crate::game) fn entity_layer_plan(&self, mob: &Mob) -> TargetLayers {
        if !ANY.load(Ordering::Relaxed) {
            return TargetLayers::default();
        }
        let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
        table
            .as_ref()
            .and_then(|t| t.of(mob))
            .cloned()
            .unwrap_or_default()
    }

    /// The layers the last load resolved for `mob` (a player's model's for a player).
    #[cfg(test)]
    pub(in crate::game) fn mod_layers(&self, mob: &Mob) -> Option<Layers> {
        self.entity_layer_plan(mob).layers
    }

    /// The layers the last load resolved for the armour stand, looked up once for a frame's stands.
    pub(super) fn stand_layers(&self) -> Option<Layers> {
        if !ANY.load(Ordering::Relaxed) {
            return None;
        }
        let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
        table.as_ref()?.stand.clone()
    }

    /// Draws `layers` over an entity that is no mob, whose stock layers can't be hidden, in the
    /// order they were added.
    pub(super) fn added_layer_geometry(
        &self,
        entity: &mod_api::EntityRenderState,
        layers: &Layers,
        parts: Option<&PosedParts>,
        place: &LayerPlace,
        out: &mut Vec<Vertex>,
    ) {
        for layer in layers.iter() {
            let failed = match layer {
                RegisteredLayer::Plain(layer) => &layer.failed,
                RegisteredLayer::Stock(layer) => &layer.failed,
            };
            self.guarded_entity_draw(
                failed,
                place.partial,
                Some(place.transform),
                place.block,
                place.pose,
                Some(place.step),
                place.light,
                out,
                |draw| match layer {
                    RegisteredLayer::Plain(layer) => layer.inner.submit(entity, parts, draw),
                    RegisteredLayer::Stock(layer) => {
                        // No stock layer of it was hidden, so there is none to draw back.
                        let mut stock = StockLayerRecorder::default();
                        layer.inner.submit(entity, parts, draw, &mut stock)
                    }
                },
            );
        }
    }

    /// Asks the mods for their layers and stock-layer hides on the renderers this load built
    /// (`rows` its entity types, `mod_renderers` the registered renderers) and resolves them.
    pub(super) fn resolve_entity_layers(
        &self,
        rows: &EntityTypeRows,
        mod_renderers: &BTreeMap<String, Arc<dyn EntityRenderer>>,
    ) {
        let mob_types = self.res.mob_types();
        let species_of = |id: &str| mob_types.get(id).map(|kind| kind.species);
        let mut registration = LayerRegistration::new(rows, mod_renderers, &species_of);
        Self::native_register_entity_layers(&RegistrationContext::new(), &mut registration);
        let table = LayerTable::resolve(registration, mob_types);
        let any = !table.is_empty();
        *TABLE.write().unwrap_or_else(PoisonError::into_inner) = Some(table);
        ANY.store(any, Ordering::Relaxed);
    }

    /// Draws `layers` over `mob`, told as the entity `id`, each from its frame (at the feet,
    /// turned with the body), in the order they were added; `parts` are its humanoid parts as the
    /// vanilla draw posed them. Returns the vertex ranges of any redrawn [`StockLayer::Wings`]
    /// geometry (for no-cull / glint handling in GUI previews).
    pub(in crate::game) fn registered_layer_geometry(
        &self,
        mob: &Mob,
        id: u32,
        layers: &Layers,
        parts: Option<&PosedParts>,
        stock_context: StockLayerContext<'_>,
        partial: f32,
        camera: DVec3,
        light: u32,
        out: &mut Vec<Vertex>,
    ) -> Vec<Range<usize>> {
        let entity = self.modified_entity_render_state(mob, id, partial);
        let feet = mob.previous.lerp(mob.position, f64::from(partial));
        let feet = DVec3::new(feet.x, feet.y, feet.z);
        let pose = mob_pose(
            feet - camera,
            entity.living.expect("mob living state").body_rot,
        );
        let step = Some(model_frame_step(mob, partial, camera, pose));
        let block = [feet.x, feet.y, feet.z].map(|c| c.floor() as i32);
        let mut wings_ranges = Vec::new();
        for layer in layers.iter() {
            let layer = match layer {
                RegisteredLayer::Plain(layer) => {
                    self.guarded_entity_draw(
                        &layer.failed,
                        partial,
                        Some(horizon_client::mobs::render::entity_transform(mob)),
                        block,
                        pose,
                        step,
                        light,
                        out,
                        |draw| layer.inner.submit(&entity, parts, draw),
                    );
                    continue;
                }
                RegisteredLayer::Stock(layer) => layer,
            };
            let failed = &layer.failed;
            let mut recorder = StockLayerRecorder::new(mob, stock_context);
            let ok = self.guarded_entity_draw(
                failed,
                partial,
                Some(horizon_client::mobs::render::entity_transform(mob)),
                block,
                pose,
                step,
                light,
                out,
                |draw| layer.inner.submit(&entity, parts, draw, &mut recorder),
            );
            if ok && !recorder.requested.is_empty() {
                for stock_layer in recorder.requested {
                    let start = out.len();
                    self.draw_single_stock_layer(
                        mob,
                        id,
                        stock_layer,
                        stock_context,
                        (partial, camera, light),
                        out,
                    );
                    if stock_layer == StockLayer::Wings && out.len() > start {
                        wings_ranges.push(start..out.len());
                    }
                }
            }
        }
        wings_ranges
    }

    /// Emits a single built-in stock layer for `mob` with its exact frame pose, light and vanilla
    /// visibility conditions.
    fn draw_single_stock_layer(
        &self,
        mob: &Mob,
        id: u32,
        layer: StockLayer,
        context: StockLayerContext<'_>,
        frame: (f32, DVec3, u32),
        out: &mut Vec<Vertex>,
    ) {
        // An armour redraw re-evaluates its CEM animation (`render_armor_only`):
        // in a preview it must see `is_in_gui`, as the draw it stands in for did.
        // The preview's other stock layers drew outside `in_gui`, as here.
        if context.in_gui && matches!(layer, StockLayer::Armor(_, _)) {
            horizon_client::mobs::cem_anim::in_gui(|| {
                self.draw_single_stock_layer_inner(mob, id, layer, context, frame, out)
            });
        } else {
            self.draw_single_stock_layer_inner(mob, id, layer, context, frame, out);
        }
    }

    fn draw_single_stock_layer_inner(
        &self,
        mob: &Mob,
        id: u32,
        layer: StockLayer,
        context: StockLayerContext<'_>,
        (partial, camera, light): (f32, DVec3, u32),
        out: &mut Vec<Vertex>,
    ) {
        with_stock_layer_redraw_scope(layer, context.first_person, || {
            let is_player = &*mob.kind.id == PLAYER;
            let avatar = horizon_client::mobs::render::avatar(mob);
            match layer {
                StockLayer::Armor(_, _) => {
                    let atlas = &self.gui.atlas;
                    let lookup =
                        |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
                    if avatar {
                        let armor = if context.local_player {
                            self.player_armor_layers()
                        } else {
                            self.worn_armor_layers(mob)
                        };
                        horizon_client::mobs::render::render_armor_only(
                            mob,
                            (partial, camera, light),
                            &lookup,
                            self.res.mob_data(),
                            &Default::default(),
                            &armor,
                            out,
                        );
                    } else {
                        let worn = self.mob_armor_layers(mob);
                        horizon_client::mobs::render::render_armor_only(
                            mob,
                            (partial, camera, light),
                            &lookup,
                            self.res.mob_data(),
                            &worn,
                            &[],
                            out,
                        );
                    }
                }
                StockLayer::Wings => {
                    if is_player {
                        let chest = if context.local_player {
                            self.armor[1].as_ref().map(|s| &*s.item)
                        } else {
                            mob.extra.slot_id(horizon_items::equipment::CHEST)
                        };
                        self.player_elytra_geometry(mob, chest, camera, partial, light, out);
                    } else {
                        self.humanoid_mob_wings_geometry(mob, camera, partial, light, out);
                    }
                }
                StockLayer::Cape => {
                    if is_player
                        && !context.invisible
                        && !horizon_client::mobs::render::hides_cape(mob, &context.hidden_parts)
                    {
                        let chest = if context.local_player {
                            self.armor[1].as_ref().map(|s| &*s.item)
                        } else {
                            mob.extra.slot_id(horizon_items::equipment::CHEST)
                        };
                        self.player_cape_geometry(mob, chest, camera, partial, light, out);
                    }
                }
                StockLayer::Deadmau5Ears => {
                    if is_player
                        && !context.invisible
                        && let Some(name) = context.player_name
                    {
                        self.player_ears_geometry(mob, name, camera, partial, light, out);
                    }
                }
                StockLayer::ParrotOnShoulder => {
                    if is_player {
                        self.shoulder_parrots_geometry(mob, camera, partial, light, out);
                    }
                }
                StockLayer::SpinAttackEffect => {
                    if is_player && context.in_world {
                        self.spin_attack_geometry(mob, camera, partial, light, out);
                    }
                }
                StockLayer::Arrow | StockLayer::BeeStinger => {
                    if is_player && context.in_world {
                        self.stuck_in_body_geometry(mob, id as i32, camera, partial, light, out);
                    }
                }
                StockLayer::HeldItem(_) => {
                    self.held_item_geometry(
                        mob,
                        camera,
                        f64::from(partial),
                        light,
                        context.in_world,
                        None,
                        out,
                    );
                }
                StockLayer::CustomHead => {
                    if horizon_client::mobs::raider::is_captain(mob) {
                        self.captain_banner_geometry(mob, camera, f64::from(partial), light, out);
                        return;
                    }
                    self.head_item_geometry(
                        mob,
                        camera,
                        f64::from(partial),
                        light,
                        context.in_world,
                        out,
                    );
                }
                StockLayer::SnowGolemHead => {
                    self.worn_block_geometry(mob, camera, f64::from(partial), light, out);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{ArmorLayerPass, ArmorLayerSlot};

    fn test_mob_type(id: &str, species: Species) -> Arc<MobType> {
        use horizon_client::mobs::{Anim, Brain, Part};
        Arc::new(MobType {
            id: id.into(),
            species,
            width: 0.6,
            height: 1.8,
            eye_height: 1.62,
            category: "creature".into(),
            max_health: 20.0,
            speed: 0.2,
            flying_speed: 0.02,
            attack_damage: 1.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 0.6,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Default::default(),
            item_stack_limits: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            always_baby: false,
            experience_multiplier: 1.0,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Default::default(),
            model: Arc::new(Part {
                name: "root".into(),
                pose: Default::default(),
                polygons: Vec::new(),
                children: Vec::new(),
            }),
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Humanoid { zombie_arms: false },
            sounds: ["entity.cow.hurt", "entity.cow.hurt", "entity.cow.death"],
            food: Default::default(),
            tempt: Default::default(),
            shadow: None,
            attribute_bounds: Default::default(),
            sound_overrides: Default::default(),
            passenger_attachments: Vec::new(),
        })
    }

    fn test_mob(id: &str, species: Species, slim: bool) -> Mob {
        let kind = test_mob_type(id, species);
        let mut mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        mob.slim = slim;
        mob
    }

    #[test]
    fn stock_layer_recorder_checks_support_and_hidden_state() {
        let player = test_mob(PLAYER, Species::Zombie, false);
        let hidden = StockLayerMask::EMPTY
            .with(StockLayer::Cape)
            .with(StockLayer::Armor(
                ArmorLayerSlot::Chest,
                ArmorLayerPass::Base,
            ));
        let ctx = StockLayerContext {
            hidden,
            ..StockLayerContext::none()
        };
        let mut recorder = StockLayerRecorder::new(&player, ctx);
        assert_eq!(recorder.draw_stock_layer(StockLayer::Cape), Ok(()));
        assert_eq!(recorder.draw_stock_layer(StockLayer::Cape), Ok(()));
        assert!(!supported_for_species(Species::Mannequin).contains(StockLayer::Wings));
        assert_eq!(
            recorder.draw_stock_layer(StockLayer::Armor(
                ArmorLayerSlot::Chest,
                ArmorLayerPass::Base
            )),
            Ok(())
        );
        assert!(
            recorder
                .draw_stock_layer(StockLayer::Wings)
                .unwrap_err()
                .contains("was not hidden")
        );
        assert!(
            recorder
                .draw_stock_layer(StockLayer::SnowGolemHead)
                .unwrap_err()
                .contains("does not support it")
        );
        assert_eq!(
            recorder.requested,
            vec![
                StockLayer::Cape,
                StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Base),
            ]
        );

        let modded_ctx = StockLayerContext {
            hidden,
            modded_renderer: true,
            ..StockLayerContext::none()
        };
        let mut modded_recorder = StockLayerRecorder::new(&player, modded_ctx);
        assert!(
            modded_recorder
                .draw_stock_layer(StockLayer::Cape)
                .unwrap_err()
                .contains("does not support it")
        );
    }

    #[test]
    fn layer_table_resolves_hidden_only_targets_and_resets_per_load() {
        let rows = EntityTypeRows::parse(
            br#"{"minecraft:snow_golem": {"attributes": {}},
                 "minecraft:player": {"attributes": {}}}"#,
        );
        let renderers = BTreeMap::new();
        let species_of = |id: &str| match id {
            "minecraft:snow_golem" => Some(Species::SnowGolem),
            _ => None,
        };
        let mut reg = LayerRegistration::new(&rows, &renderers, &species_of);
        reg.hide(
            LayerTarget::Entity("minecraft:snow_golem".into()),
            StockLayer::SnowGolemHead,
        )
        .unwrap();
        reg.hide(LayerTarget::Player(PlayerModel::Wide), StockLayer::Cape)
            .unwrap();

        let golem_type = test_mob_type("minecraft:snow_golem", Species::SnowGolem);
        let mut mob_types = HashMap::new();
        mob_types.insert("minecraft:snow_golem".into(), golem_type.clone());

        let table = LayerTable::resolve(reg, &mob_types);
        assert!(!table.is_empty());

        let golem = Mob::new(2, golem_type, horizon_core::geometry::Vec3::ZERO, 0.0);
        let golem_plan = table.of(&golem).expect("snow golem has hidden stock layer");
        assert!(golem_plan.layers.is_none());
        assert!(golem_plan.hidden.contains(StockLayer::SnowGolemHead));

        let wide_player = test_mob(PLAYER, Species::Zombie, false);
        let wide_plan = table.of(&wide_player).expect("wide player has hidden cape");
        assert!(wide_plan.hidden.contains(StockLayer::Cape));

        let slim_player = test_mob(PLAYER, Species::Zombie, true);
        assert!(table.of(&slim_player).is_none());
    }

    #[test]
    fn redraw_scope_emits_hidden_armor_geometry_and_respects_first_person_filter() {
        use horizon_client::mobs::render::{WornArmor, WornPiece, render_armor_only};
        use horizon_client::mobs::stock_layer_mask::hidden_stock_layers;
        use horizon_client::mobs::{MobData, Part, Polygon};
        use mod_api::{FirstPersonBody, FirstPersonBodyLayer};

        let mut kind = (*test_mob_type("minecraft:zombie", Species::Zombie)).clone();
        let quad_part = Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: vec![Polygon {
                normal: [0.0, 0.0, 1.0],
                vertices: [
                    [0.0, 0.0, 0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0, 1.0, 0.0],
                    [1.0, 1.0, 0.0, 1.0, 1.0],
                    [0.0, 1.0, 0.0, 0.0, 1.0],
                ],
                cull_back: false,
            }],
            children: Vec::new(),
        });
        kind.layers.insert("zombie#helmet".into(), quad_part);
        let zombie = Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0);

        let helmet_layers = [(String::from("entity/equipment/humanoid/iron"), None)];
        let worn = WornArmor {
            armor: [
                Some(WornPiece {
                    layers: &helmet_layers,
                    trim: None,
                }),
                None,
                None,
                None,
            ],
            body: None,
        };
        let data = MobData {
            states: Vec::new(),
            placements: Default::default(),
            heightmaps: Default::default(),
            animations: Default::default(),
            biome_tags: Default::default(),
            entity_tags: Default::default(),
            villager_hats: Default::default(),
            cem: Default::default(),
            random_textures: Default::default(),
            emissive: Default::default(),
            blinks: Default::default(),
            pois: Default::default(),
            species_placements: Default::default(),
            mod_spawns: Default::default(),
            resolved: Default::default(),
        };
        let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);

        let head_base = StockLayer::Armor(ArmorLayerSlot::Head, ArmorLayerPass::Base);
        let _outer = StockLayerScope::enter(StockLayerMask::EMPTY.with(head_base));

        // Under the entity's hidden scope, humanoid_armor suppresses the hidden helmet pass.
        let mut suppressed = Vec::new();
        render_armor_only(
            &zombie,
            (1.0, DVec3::ZERO, 0x00F0_00F0),
            &atlas,
            &data,
            &worn,
            &[],
            &mut suppressed,
        );
        assert!(
            suppressed.is_empty(),
            "hidden helmet base should not draw under the entity's hidden scope"
        );

        // Redrawing through `with_stock_layer_redraw_scope` unmasks only the requested layer
        // (and hides all other stock layers) so `render_armor_only` emits the helmet quad.
        let mut redrawn = Vec::new();
        with_stock_layer_redraw_scope(head_base, None, || {
            assert!(!hidden_stock_layers().contains(head_base));
            assert!(hidden_stock_layers().contains(StockLayer::Cape));
            render_armor_only(
                &zombie,
                (1.0, DVec3::ZERO, 0x00F0_00F0),
                &atlas,
                &data,
                &worn,
                &[],
                &mut redrawn,
            );
        });
        assert_eq!(
            redrawn.len(),
            4,
            "hidden stock layer redraw must emit geometry"
        );
        assert!(
            hidden_stock_layers().contains(head_base),
            "outer hidden scope must be restored after redraw"
        );

        // First-person body filter suppressing Helmet blocks the redraw too.
        let mut body = FirstPersonBody::default();
        body.hide_layer(FirstPersonBodyLayer::Helmet);
        let mut filtered = Vec::new();
        with_stock_layer_redraw_scope(head_base, Some(&body), || {
            render_armor_only(
                &zombie,
                (1.0, DVec3::ZERO, 0x00F0_00F0),
                &atlas,
                &data,
                &worn,
                &[],
                &mut filtered,
            );
        });
        assert!(
            filtered.is_empty(),
            "first-person body filter must suppress matching stock layer redraw"
        );
    }
}
