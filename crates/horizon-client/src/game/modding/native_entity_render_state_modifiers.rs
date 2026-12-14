//! Entity render-state modifiers registered by client mods.
use super::native_entity_renderers::Resolved;
use horizon_client::fast_hash::FxHashMap;
use mod_api::__private::game::RegistrationContextNew;
use mod_api::{
    EntityRenderState, EntityRenderStateModifier, EntityRenderStateModifierRegistry,
    RegistrationContext,
};
use std::sync::{
    Arc, OnceLock, PoisonError, RwLock,
    atomic::{AtomicBool, Ordering},
};

/// A modifier with its registering mod and failure guard shared by all render consumers until
/// resource reload.
pub(super) struct Modifier {
    owner_index: usize,
    resolved: Resolved<dyn EntityRenderStateModifier>,
}
type RegisteredModifier = (usize, Arc<dyn EntityRenderStateModifier>);

static REGISTERED: OnceLock<FxHashMap<String, Arc<[RegisteredModifier]>>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static TABLE: RwLock<Option<FxHashMap<String, Arc<[Modifier]>>>> = RwLock::new(None);

/// Collect the startup registrations once. Resource loads rebuild the resolved table without
/// changing the registration set.
pub(super) fn register(modifiers: FxHashMap<String, Vec<RegisteredModifier>>) -> bool {
    let installed = REGISTERED
        .set(
            modifiers
                .into_iter()
                .map(|(kind, entries)| (kind, entries.into_iter().collect()))
                .collect(),
        )
        .is_ok();
    ENABLED.store(false, Ordering::Relaxed);
    installed
}

/// Resolve the current registrations for the resource load. Unknown types are returned for the
/// caller to report; the runtime keeps only known entity types.
pub(super) fn resolve(
    known: impl Fn(&str) -> bool,
) -> (FxHashMap<String, Arc<[Modifier]>>, Vec<String>) {
    let registered = REGISTERED.get();
    let mut table: FxHashMap<String, Arc<[Modifier]>> = FxHashMap::default();
    let mut unknown = Vec::new();
    for (kind, modifiers) in registered.into_iter().flatten() {
        if known(kind) {
            let modifiers = modifiers
                .iter()
                .map(|(owner_index, inner)| Modifier {
                    owner_index: *owner_index,
                    resolved: Resolved::new(inner.clone()),
                })
                .collect();
            table.insert(kind.clone(), modifiers);
        } else {
            unknown.push(kind.clone());
        }
    }
    *TABLE.write().unwrap_or_else(PoisonError::into_inner) = Some(table.clone());
    ENABLED.store(!table.is_empty(), Ordering::Relaxed);
    (table, unknown)
}

/// Whether the last resource load resolved any modifier.
pub(super) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Applies the current type's modifiers to one extracted state. Each callback receives a private
/// copy of the values so a failure cannot publish partial writes.
pub(super) fn apply(
    host: &dyn mod_api::ClientHost,
    entity: mod_api::EntityRef,
    kind: &str,
    state: &mut EntityRenderState,
) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(modifiers) = modifiers(kind) else {
        return;
    };
    for modifier in modifiers.iter() {
        if !mod_api::__private::mod_index_on(modifier.owner_index)
            || modifier.resolved.failed.load(Ordering::Relaxed)
        {
            continue;
        }
        let mut values = state.values.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            modifier.resolved.inner.modify(host, entity, &mut values)
        }))
        .unwrap_or_else(|_| Err("it panicked".into()));
        match result {
            Ok(()) => state.values = values,
            Err(error) => {
                if !modifier.resolved.failed.swap(true, Ordering::Relaxed) {
                    log::warn!(
                        "Horizon: entity render-state modifier for {kind} failed ({error}); it is disabled until resources reload"
                    );
                }
            }
        }
    }
}

/// Modifiers for one entity type from the most recent resource load.
pub(super) fn modifiers(kind: &str) -> Option<Arc<[Modifier]>> {
    TABLE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()?
        .get(kind)
        .cloned()
}

/// Registration entry point used by the mod bootstrap.
pub(super) fn register_from_mods() {
    let mut registry = EntityRenderStateModifierRegistry::default();
    Game::native_register_entity_render_state_modifiers(&RegistrationContext::new(), &mut registry);
    let modifiers = registry
        .into_owned_modifiers()
        .into_iter()
        .collect::<FxHashMap<_, _>>();
    register(modifiers);
}

use super::Game;
