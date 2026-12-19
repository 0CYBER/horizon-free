//! Entity types drawn by mods' renderers on the client: `native_register_entity_renderers`
//! (NeoForge's `EntityRenderersEvent.RegisterRenderers`) is asked once at start, before resources
//! load, and every resource load resolves the registrations into the slots the draw routes read, so
//! a frame hands an entity to its type's renderer without a lookup by name or a scan over the mods.
//! The renderer draws through the shared drawing boundary (`BlockEntityDrawContext`) for native and
//! wasm mods alike.
//!
//! The routes that read the table so far: the content mods' thrown types
//! (`ProjectileKind::Thrown`, by [`ThrownType::slot`]), the living types drawn as mobs (by
//! their shared `MobType`, which the game's types never replace while it runs), item frames
//! (`minecraft:item_frame` and `minecraft:glow_item_frame`), whose renderer draws in place of the
//! built-in model and layers, primed TNT (`minecraft:tnt`), experience orbs
//! (`minecraft:experience_orb`), declared general entity types (`GeneralRow`, by
//! [`GeneralTypeCatalog::slot`]), and dropped items (`minecraft:item`), whose renderer draws in
//! place of the vanilla item. Each other entity family becomes a route of its own; until then a
//! registration for one of its types is kept and the type keeps its drawing.
//! Each load also asks for the layers of the living renderers (`native_entity_layers`), which draw
//! through the same guard ([`Game::guarded_entity_draw`]).
use super::{
    Game, host::draw::GameBlockEntityDrawContext, native_block_entity_draw::BlockEntityDraw,
};
use glam::{DVec3, Mat4};
use horizon_client::{
    block_entity_render::diffuse_lights,
    fast_hash::FxHashMap,
    mesher::Vertex,
    mobs::{Mob, MobType},
    projectiles::ThrownType,
};
use mod_api::{BlockEntityDrawContext, EntityRenderState, EntityRenderer};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, OnceLock, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// The registrations, by entity type, the last one for a type winning: kept once at start.
static REGISTERED: OnceLock<BTreeMap<String, Arc<dyn EntityRenderer>>> = OnceLock::new();

/// The registrations when no mod registered any (and before the start registered them).
static NO_RENDERERS: BTreeMap<String, Arc<dyn EntityRenderer>> = BTreeMap::new();

/// The table the last resource load resolved; none before the first.
static TABLE: RwLock<Option<EntityRendererTable>> = RwLock::new(None);

/// Whether the last load resolved a renderer for any living type: a frame checks only this for
/// each mob when none was registered.
static ANY_LIVING: AtomicBool = AtomicBool::new(false);

/// Whether the last load resolved a renderer for either item frame type: a frame checks only this
/// when neither was registered.
static ANY_ITEM_FRAME: AtomicBool = AtomicBool::new(false);

/// Whether the last load resolved a renderer for any declared general entity type: a frame checks
/// only this when none was registered.
static ANY_GENERAL: AtomicBool = AtomicBool::new(false);

/// Whether the last load resolved a renderer for primed TNT (`minecraft:tnt`): a frame checks only
/// this when none was registered.
static ANY_TNT: AtomicBool = AtomicBool::new(false);

/// Whether the last load resolved a renderer for experience orbs (`minecraft:experience_orb`): a
/// frame checks only this when none was registered.
static ANY_EXPERIENCE_ORB: AtomicBool = AtomicBool::new(false);
/// Whether the last load resolved a renderer for `minecraft:item`: a frame checks only this
/// when none was registered.
static ANY_ITEM: AtomicBool = AtomicBool::new(false);

/// The player's entity type: its model goes by its skin, not by entity type.
const PLAYER: &str = "minecraft:player";
const ITEM_FRAME: &str = "minecraft:item_frame";
const GLOW_ITEM_FRAME: &str = "minecraft:glow_item_frame";
const TNT: &str = "minecraft:tnt";
const EXPERIENCE_ORB: &str = "minecraft:experience_orb";
const ITEM: &str = "minecraft:item";

/// Keeps the mods' registrations, once per process (false when they already were).
pub(super) fn register(renderers: BTreeMap<String, Arc<dyn EntityRenderer>>) -> bool {
    REGISTERED.set(renderers).is_ok()
}

/// A mod's renderer or layer as a load resolved it, and whether it has failed (then it is asked no
/// more until the next resource load resolves it again).
pub(in crate::game) struct Resolved<T: ?Sized> {
    pub(super) inner: Arc<T>,
    pub(super) failed: AtomicBool,
}

impl<T: ?Sized> Resolved<T> {
    pub(in crate::game) fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub(super) fn new(inner: Arc<T>) -> Self {
        Self {
            inner,
            failed: AtomicBool::new(false),
        }
    }
}

/// The registered renderers, by the slot each draw route reads: rebuilt on every resource load.
pub(super) struct EntityRendererTable {
    /// By [`ThrownType::slot`].
    thrown: Vec<Option<Arc<Resolved<dyn EntityRenderer>>>>,
    /// By the address of the mob type the game shares with every mob of the type.
    living: FxHashMap<usize, Arc<Resolved<dyn EntityRenderer>>>,
    /// Registered renderer for `minecraft:item_frame`.
    item_frame: Option<Arc<Resolved<dyn EntityRenderer>>>,
    /// Registered renderer for `minecraft:glow_item_frame`.
    glow_item_frame: Option<Arc<Resolved<dyn EntityRenderer>>>,
    /// By declared general entity type slot (`GeneralTypeCatalog::slot`).
    general: Vec<Option<Arc<Resolved<dyn EntityRenderer>>>>,
    /// Registered renderer for `minecraft:tnt`.
    tnt: Option<Arc<Resolved<dyn EntityRenderer>>>,
    /// Registered renderer for `minecraft:experience_orb`.
    experience_orb: Option<Arc<Resolved<dyn EntityRenderer>>>,
    /// Registered renderer for `minecraft:item`.
    item: Option<Arc<Resolved<dyn EntityRenderer>>>,
}

impl EntityRendererTable {
    /// The table for `registered`, with `thrown` the content mods' thrown types, `mobs` the
    /// living types the game draws as mobs, `general` the declared general entity types' catalog,
    /// and `known` whether an id is any entity type; and the ids of the registrations for no
    /// entity type, which it leaves out. A registration for a known type no route reads yet is
    /// kept silently: the type keeps its own drawing.
    pub(super) fn resolve(
        registered: &BTreeMap<String, Arc<dyn EntityRenderer>>,
        thrown: &[ThrownType],
        mobs: &HashMap<String, Arc<MobType>>,
        general: &super::general::GeneralTypeCatalog,
        known: impl Fn(&str) -> bool,
    ) -> (Self, Vec<String>) {
        let mut table = Self {
            thrown: thrown.iter().map(|_| None).collect(),
            living: FxHashMap::default(),
            item_frame: None,
            glow_item_frame: None,
            general: (0..general.len()).map(|_| None).collect(),
            tnt: None,
            experience_orb: None,
            item: None,
        };
        let mut unknown = Vec::new();
        for (id, renderer) in registered {
            let resolved = || Arc::new(Resolved::new(renderer.clone()));
            if let Some(t) = thrown.iter().find(|t| t.id == id) {
                table.thrown[t.slot] = Some(resolved());
            } else if let Some(slot) = general.slot(id) {
                table.general[slot] = Some(resolved());
            } else if id == ITEM_FRAME {
                table.item_frame = Some(resolved());
            } else if id == GLOW_ITEM_FRAME {
                table.glow_item_frame = Some(resolved());
            } else if id == TNT {
                table.tnt = Some(resolved());
            } else if id == EXPERIENCE_ORB {
                table.experience_orb = Some(resolved());
            } else if id == ITEM {
                table.item = Some(resolved());
            } else if let Some(kind) = mobs.get(id).filter(|_| id != PLAYER) {
                table.living.insert(Arc::as_ptr(kind) as usize, resolved());
            } else if !known(id) {
                unknown.push(id.clone());
            }
        }
        (table, unknown)
    }

    /// The renderer of the thrown type `t`, when a mod registered one.
    pub(super) fn thrown(&self, t: &ThrownType) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.thrown.get(t.slot)?.as_ref()
    }

    /// The renderer of `mob`'s type, when a mod registered one for it.
    pub(super) fn living(&self, mob: &Mob) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.living.get(&(Arc::as_ptr(&mob.kind) as usize))
    }

    /// The renderer of `minecraft:item_frame` (`glow == false`) or `minecraft:glow_item_frame`
    /// (`glow == true`), when a mod registered one for it.
    pub(super) fn item_frame(&self, glow: bool) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        if glow {
            self.glow_item_frame.as_ref()
        } else {
            self.item_frame.as_ref()
        }
    }

    /// The renderer of the declared general entity type `slot`, when a mod registered one.
    pub(super) fn general(&self, slot: usize) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.general.get(slot)?.as_ref()
    }

    /// The renderer of `minecraft:tnt`, when a mod registered one for it.
    pub(super) fn tnt(&self) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.tnt.as_ref()
    }

    /// The renderer of `minecraft:experience_orb`, when a mod registered one for it.
    pub(super) fn experience_orb(&self) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.experience_orb.as_ref()
    }

    /// The renderer of `minecraft:item`, when a mod registered one for it.
    pub(super) fn item(&self) -> Option<&Arc<Resolved<dyn EntityRenderer>>> {
        self.item.as_ref()
    }
}

/// The renderer the last resource load resolved for the thrown type `t`, when a mod registered one.
pub(in crate::game) fn thrown_renderer(
    t: &ThrownType,
) -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.thrown(t).cloned()
}

/// The renderer the last resource load resolved for `mob`'s type, when a mod registered one: with
/// none registered for any living type, one flag check, with no lock and no lookup.
pub(in crate::game) fn living_renderer(mob: &Mob) -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    if !ANY_LIVING.load(Ordering::Relaxed) {
        return None;
    }
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.living(mob).cloned()
}

/// The renderer the last resource load resolved for an item frame (`glow == false`) or glow item
/// frame (`glow == true`), when a mod registered one: with neither registered, one flag check,
/// with no lock and no lookup.
pub(in crate::game) fn item_frame_renderer(
    glow: bool,
) -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    if !ANY_ITEM_FRAME.load(Ordering::Relaxed) {
        return None;
    }
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.item_frame(glow).cloned()
}

/// The renderer the last resource load resolved for the declared general entity type `slot`,
/// when a mod registered one: with none registered for any general type, one flag check, with
/// no lock and no lookup.
pub(in crate::game) fn general_renderer(slot: usize) -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    if !ANY_GENERAL.load(Ordering::Relaxed) {
        return None;
    }
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.general(slot).cloned()
}

/// Whether any declared general entity type currently has a resolved renderer.
pub(in crate::game) fn any_general_renderer() -> bool {
    ANY_GENERAL.load(Ordering::Relaxed)
}

/// The renderer the last resource load resolved for primed TNT (`minecraft:tnt`), when a mod
/// registered one: with none registered, one flag check, with no lock and no lookup.
pub(in crate::game) fn tnt_renderer() -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    if !ANY_TNT.load(Ordering::Relaxed) {
        return None;
    }
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.tnt().cloned()
}

/// The renderer the last resource load resolved for experience orbs (`minecraft:experience_orb`),
/// when a mod registered one: with none registered, one flag check, with no lock and no lookup.
pub(in crate::game) fn experience_orb_renderer() -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    if !ANY_EXPERIENCE_ORB.load(Ordering::Relaxed) {
        return None;
    }
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.experience_orb().cloned()
}

/// The renderer the last resource load resolved for `minecraft:item`, when a mod registered
/// one: with none registered, one flag check, with no lock and no lookup.
pub(in crate::game) fn item_renderer() -> Option<Arc<Resolved<dyn EntityRenderer>>> {
    if !ANY_ITEM.load(Ordering::Relaxed) {
        return None;
    }
    let table = TABLE.read().unwrap_or_else(PoisonError::into_inner);
    table.as_ref()?.item().cloned()
}

impl Game<'_> {
    /// Resolves the registered renderers against the entity types of the resources now loaded, then
    /// asks for the living renderers' layers: at the first load and on every reload after it. A
    /// registration for no entity type is logged with its id.
    pub(in crate::game) fn resolve_entity_renderers(&self) {
        let registered = REGISTERED.get().unwrap_or(&NO_RENDERERS);
        let rows = super::entity_type_rows::entity_type_rows(&self.options.resources);
        let general = super::general::general_type_catalog();
        let (table, unknown) = EntityRendererTable::resolve(
            registered,
            horizon_client::projectiles::thrown_types(),
            self.res.mob_types(),
            general,
            |id| rows.contains(id),
        );
        for id in unknown {
            log::warn!(
                "Horizon: an entity renderer is registered for {id}, which is no entity type; it is left out"
            );
        }
        let (_, unknown_modifiers) =
            super::native_entity_render_state_modifiers::resolve(|id| rows.contains(id));
        for id in unknown_modifiers {
            log::warn!(
                "Horizon: an entity render-state modifier is registered for {id}, which is no entity type; it is left out"
            );
        }
        let any_living = !table.living.is_empty();
        let any_item_frame = table.item_frame.is_some() || table.glow_item_frame.is_some();
        let any_general = table.general.iter().any(Option::is_some);
        let any_tnt = table.tnt.is_some();
        let any_experience_orb = table.experience_orb.is_some();
        let any_item = table.item.is_some();
        *TABLE.write().unwrap_or_else(PoisonError::into_inner) = Some(table);
        ANY_LIVING.store(any_living, Ordering::Relaxed);
        ANY_ITEM_FRAME.store(any_item_frame, Ordering::Relaxed);
        ANY_GENERAL.store(any_general, Ordering::Relaxed);
        ANY_TNT.store(any_tnt, Ordering::Relaxed);
        ANY_EXPERIENCE_ORB.store(any_experience_orb, Ordering::Relaxed);
        ANY_ITEM.store(any_item, Ordering::Relaxed);
        self.resolve_entity_layers(&rows, registered);
    }

    /// Draws `entity` with `resolved`'s renderer, at `at` relative to the camera (`block` the
    /// block it stands in), lit by `light` as the entity pass packs it: true when it drew, and the
    /// type's own drawing is left out. False, with nothing it drew kept, when it fails this frame
    /// and from then until the next resource load resolves it again.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn mod_entity_renderer_geometry(
        &self,
        resolved: &Resolved<dyn EntityRenderer>,
        entity: &EntityRenderState,
        transform: mod_api::EntityTransform,
        at: DVec3,
        block: [i32; 3],
        light: u32,
        out: &mut Vec<Vertex>,
    ) -> bool {
        let pose = Mat4::from_translation(at.as_vec3());
        self.guarded_entity_draw(
            &resolved.failed,
            entity.partial,
            Some(transform),
            block,
            pose,
            None,
            light,
            out,
            |draw| resolved.inner.submit(entity, draw),
        )
    }

    /// Runs one mod renderer's or layer's `submit` on a draw posed at `pose` (`block` the block the
    /// entity stands in, lit by `light`), adding to `out`: true when it drew. `model_frame` is a
    /// layer's step from `pose` to vanilla's model frame of the entity (`draw.model_frame()`), none
    /// for a renderer. An `Err`, a panic and
    /// a refused or trapped wasm call (an `Err` from the proxy) all drop what it drew this frame,
    /// log once and set `failed`, after which it is asked no more until the next resource load
    /// resolves it again.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn guarded_entity_draw(
        &self,
        failed: &AtomicBool,
        partial: f32,
        transform: Option<mod_api::EntityTransform>,
        block: [i32; 3],
        pose: Mat4,
        model_frame: Option<Mat4>,
        light: u32,
        out: &mut Vec<Vertex>,
        submit: impl FnOnce(&mut dyn BlockEntityDrawContext) -> Result<(), String>,
    ) -> bool {
        if failed.load(Ordering::Relaxed) {
            return false;
        }
        let start = out.len();
        let mut surface = BlockEntityDraw::posed(
            partial,
            self.world.game_time,
            light,
            block,
            pose,
            diffuse_lights(self.nether_lighting()),
            std::mem::take(out),
        )
        .animated(self.animation_time())
        .with_entity_transform(transform)
        .with_model_frame(model_frame);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            submit(&mut GameBlockEntityDrawContext {
                game: self,
                surface: &mut surface,
            })
        }))
        .unwrap_or_else(|_| Err("it panicked".into()));
        *out = surface.into_vertices();
        let Err(error) = result else {
            return true;
        };
        out.truncate(start);
        if !failed.swap(true, Ordering::Relaxed) {
            log::warn!(
                "Horizon: an entity renderer or layer failed ({error}); it is asked no more until resources reload"
            );
        }
        false
    }

    /// Draws all resident declared general entities whose type has a registered
    /// `EntityRenderer`, applying view-distance, frustum, and occlusion culling against each
    /// row's render bounding box.
    pub(in crate::game) fn general_entity_geometry(
        &self,
        camera: DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        if !any_general_renderer() || self.resident_entities.general.rows.is_empty() {
            return;
        }
        let catalog = super::general::general_type_catalog();
        let partial = alpha as f32;
        for row in self.resident_entities.general.rows.iter() {
            if self
                .persist
                .removals
                .contains(&super::commands::Target::General(row.id))
            {
                continue;
            }
            // On a remote client only rows the server currently tracks draw:
            // copies from an earlier session or dimension are stale.
            if self
                .remote
                .as_ref()
                .is_some_and(|remote| !remote.entities.contains_key(&(row.id as i32)))
            {
                continue;
            }
            let Some(resolved) = general_renderer(row.type_slot) else {
                continue;
            };
            let at = row.previous.lerp(row.position, alpha);
            let at_d = DVec3::new(at.x, at.y, at.z);
            let render_bounds = row.render_cull_bounds(at);
            let min = render_bounds.min_position();
            let max = render_bounds.max_position();
            let lo = DVec3::new(min.x, min.y, min.z);
            let hi = DVec3::new(max.x, max.y, max.z);
            let infinite_bounds = !lo.is_finite() || !hi.is_finite();
            let culling = if infinite_bounds {
                super::entity_culling::EntityCullDecision::Bypass
            } else {
                let range = super::entity_culling::default_range(hi - lo, self.view_scale());
                let Some(sight) = self.entity_sight(camera, at_d, range, lo, hi) else {
                    continue;
                };
                self.sighted_decision(sight, || {
                    self.entity_cull_decision_in_bounds(row, render_bounds)
                })
            };
            if culling.hides_entity() {
                continue;
            }
            let entity_start = out.len();
            self.mark_entity(entity_start, catalog.key(row.type_slot));
            self.mark_motion(entity_start, Self::MOTION_OBJECT | u64::from(row.id));
            let block = [
                at.x.floor() as i32,
                at.y.floor() as i32,
                at.z.floor() as i32,
            ];
            let light = self.world.light(block[0], block[1], block[2]);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let mut entity: EntityRenderState = mod_api::__private::built::EntityRenderState {
                id: row.id,
                partial,
                age: row.age as f32 + partial,
                yaw: row.previous_rotation[0]
                    + horizon_client::mobs::living::wrap(
                        row.rotation[0] - row.previous_rotation[0],
                    ) * partial,
                pitch: row.previous_rotation[1]
                    + partial * (row.rotation[1] - row.previous_rotation[1]),
                living: None,
                item: None,
                values: Default::default(),
            }
            .into();
            if let Some(entity_ref) = self.entity(row.id) {
                super::native_entity_render_state_modifiers::apply(
                    self,
                    entity_ref,
                    catalog.key(row.type_slot),
                    &mut entity,
                );
            }
            let transform = mod_api::EntityTransform::new(
                [row.position.x, row.position.y, row.position.z],
                [row.previous.x, row.previous.y, row.previous.z],
                row.rotation,
                Some(row.previous_rotation),
            );
            if self.mod_entity_renderer_geometry(
                &resolved,
                &entity,
                transform,
                at_d - camera,
                block,
                packed,
                out,
            ) {
                self.finish_lit_entity(culling, row, out, entity_start);
                self.lit_entity(entity_start..out.len());
            }
        }
        self.mark_motion(out.len(), 0);
    }
}
