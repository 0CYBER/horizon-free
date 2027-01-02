//! Code-defined entity renderers, as a client mod registers them in `register_entity_renderers`
//! (NeoForge's `EntityRenderersEvent.RegisterRenderers` and `EntityRenderer`).
//!
//! A renderer draws every entity of one entity type, named by its id (`mymod:bolt`). The game
//! keeps the registrations from start and resolves each type's renderer on every resource load, so
//! a frame hands an entity to the renderer of its type's slot and to no other mod.
use crate::wire::{Reader, Wire, WireError, Writer};
use crate::{BlockEntityDrawContext, ClientHost, EntityRef};
use std::{collections::BTreeMap, sync::Arc};

/// Values a mod adds to one entity's extracted render state.
///
/// Keys are owned by the registering mod. Values are NBT snapshots so native and wasm mods use
/// the same bounded representation without exposing the game's entity objects.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
pub struct EntityRenderStateValues {
    values: BTreeMap<String, crate::Tag>,
}

impl EntityRenderStateValues {
    /// The value registered under `key`, if any.
    pub fn get(&self, key: &str) -> Option<&crate::Tag> {
        self.values.get(key)
    }

    /// Set or replace the value registered under `key`.
    pub fn set(&mut self, key: impl Into<String>, value: crate::Tag) {
        self.values.insert(key.into(), value);
    }

    /// Remove and return the value registered under `key`.
    pub fn remove(&mut self, key: &str) -> Option<crate::Tag> {
        self.values.remove(key)
    }
}

/// A mod's entity render-state modifier, called for each matching entity before its renderer or
/// layers draw. Modifiers receive the client host to read entity data and add their own values to
/// the per-frame snapshot.
pub trait EntityRenderStateModifier: Send + Sync + 'static {
    /// Add or replace this mod's values for `entity` before any renderer or layer reads the state.
    fn modify(
        &self,
        host: &dyn ClientHost,
        entity: EntityRef,
        values: &mut EntityRenderStateValues,
    ) -> Result<(), String>;
}

crate::wire::wire_handlers::handler!(dyn EntityRenderStateModifier, "EntityRenderStateModifier");

/// Registrations of entity render-state modifiers, by entity type.
pub trait EntityRenderStateModifiers {
    /// Register `modifier` for every entity of type `entity_type` (`mymod:golem`) drawn this frame.
    /// Several modifiers may register for one type; they are called in mod and registration order.
    fn register(&mut self, entity_type: String, modifier: Arc<dyn EntityRenderStateModifier>);
}

/// The game's [`EntityRenderStateModifiers`]: registrations by entity type.
#[derive(Default)]
// exhaustive: its field is private; the game builds it
// no wire: process-local modifier storage; modifiers run through host dispatch, not serialized.
pub struct EntityRenderStateModifierRegistry {
    modifiers: BTreeMap<String, Vec<(usize, Arc<dyn EntityRenderStateModifier>)>>,
}

impl EntityRenderStateModifiers for EntityRenderStateModifierRegistry {
    fn register(&mut self, entity_type: String, modifier: Arc<dyn EntityRenderStateModifier>) {
        let owner = crate::content::crash::current_native_mod()
            .expect("entity render-state modifier registration inside mod dispatch");
        let owner_index = crate::__private::mod_index(owner)
            .expect("entity render-state modifier registered by an installed mod");
        self.modifiers
            .entry(entity_type)
            .or_default()
            .push((owner_index, modifier));
    }
}

impl EntityRenderStateModifierRegistry {
    /// Each entity type's modifiers with their registering mod, in registration order.
    // hidden: exposes internal owner indices used by the game-side renderer bridge.
    #[doc(hidden)]
    pub fn into_owned_modifiers(
        self,
    ) -> BTreeMap<String, Vec<(usize, Arc<dyn EntityRenderStateModifier>)>> {
        self.modifiers
    }

    /// Each entity type's modifiers, in registration order.
    pub fn into_modifiers(self) -> BTreeMap<String, Vec<Arc<dyn EntityRenderStateModifier>>> {
        self.modifiers
            .into_iter()
            .map(|(kind, modifiers)| {
                (
                    kind,
                    modifiers
                        .into_iter()
                        .map(|(_, modifier)| modifier)
                        .collect(),
                )
            })
            .collect()
    }
}

/// One entity's frame, as `EntityRenderer.extractRenderState` fills an `EntityRenderState`:
/// what a renderer reads to place and turn its model. Its base fields are plain numbers, while
/// extension values use the same owned representation for native and wasm mods alike.
///
/// Interpolation policy: poses are stored per tick (previous and current) and
/// the frame interpolates between them by `partial`, so a custom entity the
/// server moves at its tick rate renders smoothly at the frame rate with no
/// pose history of its own. `yaw`/`pitch` are that smoothed rotation, and the
/// pose stack starts at the smoothed position; [`crate::BlockEntityDrawContext::entity_transform`]
/// hands the raw pose beside this state, for a renderer that resamples it at
/// any partial tick ([`EntityTransform::position_at`],
/// [`EntityTransform::rotation_at`]). There is no client prediction or
/// reconciliation for custom entities: the server's pose is authoritative, and
/// a renderer that needs a different smoothing resamples instead of
/// extrapolating past the current tick. Vanilla display entities keep their own
/// per-entity interpolation duration on `DisplayRef`; other entities have none.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub struct EntityRenderState {
    /// The entity's network id, as mod messages name it.
    pub id: u32,
    /// The frame's partial tick, 0 to 1.
    pub partial: f32,
    /// `ageInTicks`: ticks lived plus the partial tick, for motion of its own.
    pub age: f32,
    /// `Entity.getYRot` at the frame: the way it faces (0 is south, 90 west).
    pub yaw: f32,
    /// `Entity.getXRot` at the frame: its pitch, positive looking down.
    pub pitch: f32,
    /// A living entity's own frame (`LivingEntityRenderState`); none for any other entity.
    pub living: Option<LivingRenderState>,
    /// A dropped item entity's own frame; none for any other entity. Set only on the
    /// `minecraft:item` route.
    #[wire(since = 3, absent = None)]
    pub item: Option<ItemRenderState>,
    /// Values supplied by render-state modifiers for this entity and view.
    #[wire(since = 3, absent = Default::default())]
    pub values: EntityRenderStateValues,
}

/// One entity's pose this frame, beside [`EntityRenderState`]: the raw transform
/// the frame's yaw, pitch and pose-stack origin are interpolated from, so a
/// renderer can resample it at any partial tick. What
/// [`BlockEntityDrawContext::entity_transform`](crate::BlockEntityDrawContext::entity_transform)
/// answers while an entity is drawn.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub struct EntityTransform {
    /// `Entity.position`: where the entity stands this tick, its feet (an
    /// item frame's centre, as `Entity.position` has it).
    pub position: [f64; 3],
    /// `Entity.xo`/`yo`/`zo`: where the entity stood at the previous tick.
    /// Equal to `position` for a kind that does not move between ticks (an
    /// item frame) and right after a teleport.
    pub previous_position: [f64; 3],
    /// The current tick's `[yaw, pitch]` in degrees (`Entity.getYRot`,
    /// `Entity.getXRot`), before interpolation.
    pub rotation: [f32; 2],
    /// The previous tick's `[yaw, pitch]`, for interpolation toward
    /// `rotation`. `None` for a kind that stores no previous rotation (an
    /// experience orb, a primed TNT), whose [`Self::rotation_at`] then
    /// answers `rotation`.
    pub previous_rotation: Option<[f32; 2]>,
}

impl EntityTransform {
    /// An entity's pose between two ticks: where it is and was, and its rotation now and before
    /// (`previous_rotation` none for a kind that stores none).
    pub fn new(
        position: [f64; 3],
        previous_position: [f64; 3],
        rotation: [f32; 2],
        previous_rotation: Option<[f32; 2]>,
    ) -> Self {
        Self {
            position,
            previous_position,
            rotation,
            previous_rotation,
        }
    }

    /// `Entity.getPosition(partial)`: `previous_position` lerped to
    /// `position` by `partial`, per axis. `partial` is the frame's partial
    /// tick (0 to 1); like vanilla's lerp it is not clamped, so a renderer
    /// may sample a little past either tick. At the frame's partial tick
    /// this is where the pose stack starts.
    pub fn position_at(&self, partial: f32) -> [f64; 3] {
        let t = f64::from(partial);
        std::array::from_fn(|i| {
            self.previous_position[i] + (self.position[i] - self.previous_position[i]) * t
        })
    }

    /// `previous_rotation` interpolated toward `rotation` by `partial`:
    /// yaw takes the short way round (350 to 10 passes 360, not backwards
    /// through 180), pitch goes straight. At the frame's partial tick this
    /// is `[EntityRenderState::yaw, EntityRenderState::pitch]`. With no
    /// stored previous rotation, `rotation`.
    pub fn rotation_at(&self, partial: f32) -> [f32; 2] {
        let Some(previous) = self.previous_rotation else {
            return self.rotation;
        };
        let mut delta = (self.rotation[0] - previous[0]) % 360.0;
        if delta >= 180.0 {
            delta -= 360.0;
        } else if delta < -180.0 {
            delta += 360.0;
        }
        [
            previous[0] + delta * partial,
            previous[1] + (self.rotation[1] - previous[1]) * partial,
        ]
    }
}

/// What a living entity's frame adds to [`EntityRenderState`], as
/// `LivingEntityRenderer.extractRenderState` fills a `LivingEntityRenderState`: what a model
/// reads to pose and animate a body. Angles are in degrees, interpolated to the frame's partial
/// tick. Plain values shared by native and wasm mods alike.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub struct LivingRenderState {
    /// `bodyRot`: the way the body faces (0 is south, 90 west).
    pub body_rot: f32,
    /// `yRot`: the head's turn from the body, -180 to 180 (its sign flipped when
    /// `is_upside_down`).
    pub y_rot: f32,
    /// `xRot`: the head's pitch, positive looking down (its sign flipped when `is_upside_down`).
    pub x_rot: f32,
    /// `deathTime`: ticks since it died plus the partial tick, 0 while alive (vanilla tips the
    /// body over the first 20).
    pub death_time: f32,
    /// `walkAnimationPos`: how far the legs have swung, for a walk cycle (a vanilla quadruped's
    /// legs swing `cos(pos * 0.6662) * 1.4 * speed` radians); 0 riding or dead.
    pub walk_animation_pos: f32,
    /// `walkAnimationSpeed`: how fast it walks, 0 standing to 1; 0 riding or dead.
    pub walk_animation_speed: f32,
    /// `scale`: the entity's `minecraft:scale` (`LivingEntity.getScale`), by which vanilla scales
    /// the whole model.
    pub scale: f32,
    /// `ageScale`: 0.5 for a baby, else 1 (`LivingEntity.getAgeScale`).
    pub age_scale: f32,
    /// `isUpsideDown`: named Dinnerbone or Grumm, drawn head down.
    pub is_upside_down: bool,
    /// `isBaby`.
    pub is_baby: bool,
    /// `isInWater`.
    pub is_in_water: bool,
    /// `hasRedOverlay`: hurt or dying, drawn tinted red.
    pub has_red_overlay: bool,
    /// `pose`: its stance (`Entity.getPose`).
    pub pose: crate::Pose,
    /// `bedOrientation`: the way the bed it sleeps in faces, while it sleeps in one.
    pub bed_orientation: Option<crate::Direction>,
}
/// What a dropped item entity's frame adds to [`EntityRenderState`]: the stack it shows and
/// the numbers a redraw needs to match the vanilla dropped item. Plain values shared by
/// native and wasm mods alike.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub struct ItemRenderState {
    /// The stack the item entity carries. `None` when it is empty or cannot be converted;
    /// the renderer is still asked, and drawing nothing then hides the item.
    pub stack: Option<crate::ItemStack>,
    /// `bobOffset`: the item's random phase. Vanilla bobs it by
    /// `sin(age / 10 + bob_offset) * 0.1 + 0.1` blocks and spins it by
    /// `age / 20 + bob_offset` radians, with `age` the state's age, so a redraw under the
    /// same pose keeps the vanilla phase. The pose a renderer starts from is the item's
    /// feet, not bobbed and not spun.
    pub bob_offset: f32,
    /// Ticks until the item entity is discarded at age 6000, the partial tick included,
    /// clamped at 0. `None` when its age is -32768, the never despawns sentinel.
    ///
    /// This is a client-side estimate derived from the item's tracked age since it first
    /// appeared. It cannot reliably match the server's discard decision for items first
    /// tracked after spawning, unless the server's lifetime information is available in code.
    pub despawn_in: Option<f32>,
}

/// A mod's entity renderer: NeoForge's `EntityRenderer`, held by the game for every entity of the
/// type it is registered for. Entities of a type share one renderer, so what differs between them
/// comes from [`EntityRenderState`].
///
/// A frame has no `Host`: drawing reads nothing of the world but what the state and `draw` give.
/// A renderer that needs more reads it in a hook and keeps what it read.
pub trait EntityRenderer: Send + Sync + 'static {
    /// `EntityRenderer.submit`: draw `entity` with `draw`'s helpers (`quad`, `cube`, `block`,
    /// `item`, `model_part`) under its pose stack, which starts at the entity's position, not
    /// turned: turn it by `entity.yaw` and `entity.pitch` as the model needs. `draw` also has
    /// the partial tick, the game time, the entity's light and its [`EntityTransform`] (the
    /// current and previous pose, to resample at any partial tick). Asked once a frame for each entity
    /// of the type in view; what it draws replaces the type's own drawing. A frame is drawn
    /// afresh: `draw.keep()` does nothing here. A native implementation returns `Ok(())` in the
    /// normal case, and that keeps what it drew. Diverges: Horizon's `submit` returns a `Result`
    /// so a refused or trapped call is visible. An `Err`, a panic, and a wasm call that is
    /// refused or traps all mean the same: what it drew this frame is dropped, the error is
    /// logged once, and the renderer is asked no more until the next resource load resolves it
    /// again; until then its type draws as it would without one.
    fn submit(
        &self,
        entity: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String>;
}

crate::wire::wire_handlers::handler!(dyn EntityRenderer, "EntityRenderer");

/// The entity renderer registry `register_entity_renderers` hands out: NeoForge's
/// `EntityRenderersEvent.RegisterRenderers`.
pub trait EntityRenderers {
    /// `registerEntityRenderer(type, provider)`: `renderer` draws every entity of the type
    /// `entity_type` (`mymod:bolt`). A later registration for a type replaces the earlier one,
    /// whichever mod made it. When the two mods are known and differ, the log names both.
    /// A type the game does not know is logged with its id when resources load, and nothing is
    /// drawn by it.
    fn register(&mut self, entity_type: String, renderer: Arc<dyn EntityRenderer>);
}

struct RegisteredRenderer {
    owner: Option<&'static str>,
    renderer: Arc<dyn EntityRenderer>,
}

// no wire: process-local listener or callback storage; trait objects are invoked through host dispatch, not serialized.
/// The game's [`EntityRenderers`]: the registrations by entity type.
#[derive(Default)]
// exhaustive: its field is private; the game builds it
pub struct EntityRendererRegistry {
    renderers: BTreeMap<String, RegisteredRenderer>,
}

impl EntityRenderers for EntityRendererRegistry {
    fn register(&mut self, entity_type: String, renderer: Arc<dyn EntityRenderer>) {
        use std::collections::btree_map::Entry;
        let later = crate::content::crash::current_native_mod();
        let registration = RegisteredRenderer {
            owner: later,
            renderer,
        };
        match self.renderers.entry(entity_type) {
            Entry::Vacant(slot) => {
                slot.insert(registration);
            }
            Entry::Occupied(mut slot) => {
                let earlier = slot.insert(registration).owner;
                if let (Some(earlier), Some(later)) = (earlier, later)
                    && earlier != later
                {
                    log::warn!(
                        "Horizon: entity renderer for {} registered by {earlier} is replaced by {later}'s registration",
                        slot.key()
                    );
                }
            }
        }
    }
}

impl EntityRendererRegistry {
    /// Each type's renderer, the last registration for a type winning.
    pub fn into_renderers(self) -> BTreeMap<String, Arc<dyn EntityRenderer>> {
        self.renderers
            .into_iter()
            .map(|(kind, entry)| (kind, entry.renderer))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Marked(u32);
    impl EntityRenderer for Marked {
        fn submit(
            &self,
            _entity: &EntityRenderState,
            draw: &mut dyn BlockEntityDrawContext,
        ) -> Result<(), String> {
            draw.set_light(self.0);
            Ok(())
        }
    }

    #[derive(Default)]
    struct Light(u32);
    impl BlockEntityDrawContext for Light {
        fn set_light(&mut self, light: u32) {
            self.0 = light;
        }
    }

    #[test]
    fn render_state_values_are_addressed_by_mod_owned_key() {
        let mut values = EntityRenderStateValues::default();
        values.set("example:inventory", crate::Tag::Int(2));
        assert_eq!(values.get("example:inventory"), Some(&crate::Tag::Int(2)));

        values.set("example:inventory", crate::Tag::Int(3));
        assert_eq!(values.get("example:inventory"), Some(&crate::Tag::Int(3)));
        assert_eq!(values.remove("example:inventory"), Some(crate::Tag::Int(3)));
        assert_eq!(values.get("example:inventory"), None);
    }

    #[test]
    fn a_later_registration_for_a_type_replaces_the_earlier_one() {
        let mut registry = EntityRendererRegistry::default();
        registry.register("mymod:bolt".into(), Arc::new(Marked(1)));
        registry.register("mymod:dart".into(), Arc::new(Marked(2)));
        registry.register("mymod:bolt".into(), Arc::new(Marked(3)));
        let renderers = registry.into_renderers();
        assert_eq!(renderers.len(), 2);
        let state = EntityRenderState {
            id: 7,
            partial: 0.5,
            age: 3.5,
            yaw: 0.0,
            pitch: 0.0,
            living: None,
            item: None,
            values: EntityRenderStateValues::default(),
        };
        let (mut bolt, mut dart) = (Light::default(), Light::default());
        renderers["mymod:bolt"].submit(&state, &mut bolt).unwrap();
        renderers["mymod:dart"].submit(&state, &mut dart).unwrap();
        assert_eq!((bolt.0, dart.0), (3, 2));
    }

    #[test]
    fn transform_helpers_interpolate_the_previous_pose_at_a_partial_tick() {
        let transform = EntityTransform {
            position: [10.0, 64.0, -4.0],
            previous_position: [6.0, 62.0, 0.0],
            rotation: [10.0, 20.0],
            previous_rotation: Some([350.0, -10.0]),
        };
        // A quarter tick from the previous pose, per axis.
        assert_eq!(transform.position_at(0.0), [6.0, 62.0, 0.0]);
        assert_eq!(transform.position_at(0.25), [7.0, 62.5, -1.0]);
        assert_eq!(transform.position_at(1.0), transform.position);
        // Yaw takes the short way round a wrap (350 to 10 passes 360);
        // pitch goes straight.
        assert_eq!(transform.rotation_at(0.0), [350.0, -10.0]);
        assert_eq!(transform.rotation_at(0.5), [360.0, 5.0]);
        assert_eq!(transform.rotation_at(1.0), [370.0, 20.0]);
        // A kind that stores no previous rotation keeps its current one.
        let still = EntityTransform {
            previous_rotation: None,
            ..transform
        };
        assert_eq!(still.rotation_at(0.5), still.rotation);
    }
}
