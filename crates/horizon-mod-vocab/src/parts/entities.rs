use super::*;
/// What answers an entity capability for one entity type: given the entity and the lookup's
/// context (its [`EntityCapabilityKey`]'s `C`), its handler, or none to leave it to the next
/// provider. A closure is one.
pub trait EntityCapabilityProvider<T: ?Sized, C>: Send + Sync {
    /// The handler for `entity`, asked with `context`, or none.
    fn provide(&self, host: &mut dyn ServerHost, entity: EntityRef, context: C) -> Option<Box<T>>;
}
impl<T: ?Sized, C, F> EntityCapabilityProvider<T, C> for F
where
    F: Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync,
{
    fn provide(&self, host: &mut dyn ServerHost, entity: EntityRef, context: C) -> Option<Box<T>> {
        self(host, entity, context)
    }
}
// no wire: trait-object alias inherits its provider trait policy; callbacks are not serialized.
/// An entity capability provider, as the registrar keeps it.
pub type EntityProvider<T, C = ()> = dyn EntityCapabilityProvider<T, C>;

/// Whether any mod attached an entity part, so `Mob` construction asks for
/// goals, the mob tick builds a goal read view, and the general entity tick
/// asks its dispatch.
pub fn has_entity_parts() -> bool {
    !crate::mods().is_empty()
        && installed().is_some_and(|installed| !installed.keys.entities.is_empty())
}

/// The entity parts attached to entity type `id` (`minecraft:zombie`,
/// `mymod:robot`), in dispatch order, for the goal registration at every
/// `Mob` construction.
pub fn entity_parts() -> PartsRef {
    let Some(installed) = installed() else {
        return PartsRef::Shared(&NO_PARTS);
    };
    let (game_parts, game_thread) =
        GAME_PARTS.with_borrow(|lookup| (lookup.parts.clone(), lookup.game_thread));
    if let Some(parts) = game_parts {
        return PartsRef::Game(parts);
    }
    if !game_thread {
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("unnamed");
        if crate::dispatch_scope::backend()
            .is_none_or(|backend| (backend.diagnostics.first_off_thread_warning)())
        {
            log::warn!(
                "Native entity parts asked off a game thread ({thread}): a mob built there keeps no mod goals"
            );
        }
    }
    installed_keys(installed)
}

impl Parts {
    /// The entity parts attached to entity type `id` (`minecraft:zombie`), in
    /// dispatch order, for the goal registration at every `Mob` construction
    ///.
    pub fn entity_parts(&self, id: &str) -> &[Attached<dyn EntityPart>] {
        self.entities.get(id).map_or(&[], Vec::as_slice)
    }
}

impl HookParts {
    pub(crate) fn entity<'k>(
        &self,
        id: impl FnOnce() -> Option<&'k str>,
    ) -> &[Attached<dyn EntityPart>] {
        attached(&self.entities, id)
    }
}

/// Entity families that one entity capability registration can cover.
// hidden: a lookup's view of the registrar's family tables, not part of the mod surface
// exhaustive: the closed set of entity capability families
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
pub enum EntityCapabilityFamily {
    Living,
    All,
}

impl EntityCapabilityFamily {
    /// Families in fallback precedence order (most specific first).
    pub const ALL: [Self; 2] = [Self::Living, Self::All];

    /// Resolve a reserved family id ([`LIVING_ENTITY_FAMILY`](crate::LIVING_ENTITY_FAMILY) or
    /// [`ALL_ENTITY_FAMILY`](crate::ALL_ENTITY_FAMILY)), or `None` for a concrete entity type id.
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            crate::LIVING_ENTITY_FAMILY => Some(Self::Living),
            crate::ALL_ENTITY_FAMILY => Some(Self::All),
            _ => None,
        }
    }
}

/// Whether any mod registered a provider of entity capability `key`, for any entity type or
/// entity family: three table lookups, no allocation, so the game's own lookups skip all their
/// work where none did.
pub fn has_entity_providers<T: ?Sized + 'static, C: 'static>(
    key: &EntityCapabilityKey<T, C>,
) -> bool {
    installed().is_some_and(|installed| {
        let keys = &installed.keys;
        keys.entity_capabilities
            .get(key.name)
            .is_some_and(|by_kind| !by_kind.is_empty())
            || keys
                .entity_living_capabilities
                .get(key.name)
                .is_some_and(|providers| !providers.is_empty())
            || keys
                .entity_all_capabilities
                .get(key.name)
                .is_some_and(|providers| !providers.is_empty())
    })
}

/// The providers mods registered for `key` and `entity` (exact type, living family if living,
/// and all-entities family), for the game's own lookups (a hopper's): none where no mod
/// registered one, so a vanilla container entity's lookup costs three table checks and allocates
/// nothing, and the game needn't work out its own answer. [`EntityProviders::ask`] then asks
/// them, as the game's lookups for block entities do.
pub fn entity_providers<T: ?Sized + 'static, C: Copy + 'static>(
    key: &EntityCapabilityKey<T, C>,
    host: &dyn Host,
    entity: EntityRef,
    context: C,
) -> Option<EntityProviders<T, C>> {
    let keys = &installed()?.keys;
    let exact_by_kind = keys.entity_capabilities.get(key.name);
    let living_all = keys
        .entity_living_capabilities
        .get(key.name)
        .map_or(&[][..], Vec::as_slice);
    let all = keys
        .entity_all_capabilities
        .get(key.name)
        .map_or(&[][..], Vec::as_slice);
    if exact_by_kind.is_none() && living_all.is_empty() && all.is_empty() {
        return None;
    }
    let kind = entity.kind(host)?;
    let exact = exact_by_kind
        .and_then(|by_kind| by_kind.get(kind.id(host).as_str()))
        .map_or(&[][..], Vec::as_slice);
    let living = if !living_all.is_empty() && host.living(entity).is_some() {
        living_all
    } else {
        &[]
    };
    if exact.is_empty() && living.is_empty() && all.is_empty() {
        return None;
    }
    Some(EntityProviders {
        exact: provider_list(exact),
        living: provider_list(living),
        all: provider_list(all),
        entity,
        context,
        crossing: key.crossing,
        handler: PhantomData,
    })
}

// no wire: provider lookup retains capability dispatch tables and process-local type identity.
/// An entity's providers of one capability ([`entity_providers`]).
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct EntityProviders<T: ?Sized + 'static, C: 'static> {
    pub(crate) exact: ProviderList<EntityProviderOf>,
    pub(crate) living: ProviderList<EntityProviderOf>,
    pub(crate) all: ProviderList<EntityProviderOf>,
    pub(crate) entity: EntityRef,
    pub(crate) context: C,
    pub(crate) crossing: Option<super::EntityCrossing<T, C>>,
    pub(crate) handler: PhantomData<fn() -> Box<T>>,
}

fn ask_entity_tier<T: ?Sized + 'static, C: Copy + 'static>(
    parts: &[CapabilityPart<EntityProviderOf>],
    before_game: bool,
    host: &mut dyn ServerHost,
    (entity, context): (EntityRef, C),
    crossing: Option<&super::EntityCrossing<T, C>>,
) -> Option<Capability<T>> {
    let start = if before_game {
        0
    } else {
        parts.partition_point(|part| part.before_game)
    };
    for part in &parts[start..] {
        if part.before_game != before_game {
            break;
        }
        if !crate::mod_index_on(part.mod_index) {
            continue;
        }
        if let Some(handler) = EntityProviderOf::get::<T, C>(&part.provider, crossing)
            .and_then(|provider| provider.provide(host, entity, context))
        {
            return Some(Capability {
                handler,
                owner: Some(part.mod_id),
            });
        }
    }
    None
}

impl<T: ?Sized + 'static, C: Copy + 'static> EntityProviders<T, C> {
    /// A mod's handler where the game would answer with its own unless a mod comes first: one
    /// registered `before_game`, else, where the game has no answer (`game`), the first mod's.
    /// Within each phase, exact-type providers run first, then `LIVING_ENTITY_FAMILY`, then
    /// `ALL_ENTITY_FAMILY`, in registration order within each tier.
    pub fn ask(self, host: &mut dyn ServerHost, game: bool) -> Option<Capability<T>> {
        let (entity, context) = (self.entity, self.context);
        let family_parts = |family: EntityCapabilityFamily| match family {
            EntityCapabilityFamily::Living => &self.living[..],
            EntityCapabilityFamily::All => &self.all[..],
        };
        for before_game in [true, false] {
            if !before_game && game {
                return None;
            }
            let crossing = self.crossing.as_ref();
            let asked = (entity, context);
            if let Some(found) = ask_entity_tier(&self.exact, before_game, host, asked, crossing) {
                return Some(found);
            }
            for family in EntityCapabilityFamily::ALL {
                if let Some(found) =
                    ask_entity_tier(family_parts(family), before_game, host, asked, crossing)
                {
                    return Some(found);
                }
            }
        }
        None
    }
}

impl dyn Registrar + '_ {
    /// Attach `part` to the entity type `entity` (`minecraft:zombie`): its
    /// [`EntityPart::register_goals`] runs at every `Mob` construction of that
    /// type, spawning or loading, and its goals join the mob's selectors
    /// beside vanilla's.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn entity_part<P: EntityPart>(&mut self, entity: &str, part: P) {
        self.attach_entity_part(entity, type_name::<P>(), Arc::new(part));
    }
    /// [`Self::entity_part`] for a Part with typed state (`EntityPartState`): each entity
    /// of type `entity` keeps one `P::Data`, under `P::DATA`. Refused, and reported as the
    /// mod's registration refusal, when `P::DATA` syncs, copies on death, holds a resource
    /// handle, is outside the mod's namespaces, or names a key this mod already declared with
    /// another type. The entity type is checked once every type is known, when the game
    /// loads: only mob types (vanilla and mod) and mod general entity types keep Part state,
    /// and `minecraft:player`, any other vanilla family and an unknown id refuse the load,
    /// naming the type. `entity_part` itself checks no type.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn entity_part_with_state<P: crate::EntityPartState>(
        &mut self,
        entity: &str,
        part: P,
    ) -> Result<(), crate::EntityPartStateError> {
        self.declare_entity_part_state(
            entity,
            type_name::<P>(),
            crate::PartStateDeclaration::of(P::DATA),
        )?;
        self.entity_part(entity, part);
        Ok(())
    }
    /// Answer entity capability `key` for entity type `kind` (`mymod:robot`,
    /// `minecraft:player`), or a whole entity family ([`LIVING_ENTITY_FAMILY`](crate::LIVING_ENTITY_FAMILY)
    /// for all living entity types, [`ALL_ENTITY_FAMILY`](crate::ALL_ENTITY_FAMILY) for all entity
    /// types), with `provider`, which gives a handler for one entity, or none:
    /// `r.entity_capability(&ENTITY_ITEMS, "mymod:robot", |_, robot, ()| Some(Box::new(Cargo(robot))))`.
    /// Exact-type providers run ahead of family providers (`LIVING_ENTITY_FAMILY`, then
    /// `ALL_ENTITY_FAMILY`). Asked as `block_entity_capability`'s are.
    pub fn entity_capability<T: ?Sized + 'static, C: 'static>(
        &mut self,
        key: &EntityCapabilityKey<T, C>,
        kind: &str,
        provider: impl Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        self.provide_entity_capability(
            key.name,
            kind,
            false,
            EntityProviderOf::of(Arc::new(provider)).crossing(key.crossing.as_ref()),
        );
    }
    /// Answer entity capability `key` for every entity type (living or not, vanilla and
    /// mod-added) with `provider`, equivalent to
    /// `entity_capability(key, ALL_ENTITY_FAMILY, provider)`.
    pub fn entity_capability_all<T: ?Sized + 'static, C: 'static>(
        &mut self,
        key: &EntityCapabilityKey<T, C>,
        provider: impl Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        self.entity_capability(key, crate::ALL_ENTITY_FAMILY, provider);
    }
    /// `entity_capability`, asked ahead of the game's own provider,
    /// as a mod that replaces how a player's inventory is reached. Accepts a concrete entity type
    /// id or a reserved family id ([`LIVING_ENTITY_FAMILY`](crate::LIVING_ENTITY_FAMILY),
    /// [`ALL_ENTITY_FAMILY`](crate::ALL_ENTITY_FAMILY)).
    pub fn entity_capability_before_game<T: ?Sized + 'static, C: 'static>(
        &mut self,
        key: &EntityCapabilityKey<T, C>,
        kind: &str,
        provider: impl Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        self.provide_entity_capability(
            key.name,
            kind,
            true,
            EntityProviderOf::of(Arc::new(provider)).crossing(key.crossing.as_ref()),
        );
    }
    /// Request that `entity_tick_pre` and `entity_tick_post` fire right around each ticking
    /// entity of type `entity` (for example `"minecraft:zombie"` or `"minecraft:item"`),
    /// matching NeoForge's `EntityTickEvent.Pre`/`.Post` ordering instead of the family-wide
    /// batch order. Applies to entity families that deliver `entity_tick_pre`/`entity_tick_post`
    /// (projectiles do not currently fire these hooks).
    pub fn entity_tick_each(&mut self, entity: &str) {
        self.request_entity_tick_each(entity);
    }
    /// Request that `entity_tick_pre` and `entity_tick_post` fire right around every ticking
    /// entity's own tick across all entity families that deliver `entity_tick_pre`/`entity_tick_post`
    /// (projectiles do not currently fire these hooks).
    pub fn entity_tick_each_entity(&mut self) {
        self.request_entity_tick_each_entity();
    }
}

/// Whether any mod requested per-entity `entity_tick_pre`/`entity_tick_post` delivery for
/// at least one entity type.
// hidden: engine tick loop query, not part of the mod authoring surface.
#[doc(hidden)]
pub fn entity_tick_each_any() -> bool {
    installed().is_some_and(|installed| !installed.entity_tick_each.is_empty())
}

/// Whether any mod requested per-entity `entity_tick_pre`/`entity_tick_post` delivery for
/// every entity type.
// hidden: engine tick loop query, not part of the mod authoring surface.
#[doc(hidden)]
pub fn entity_tick_each_all() -> bool {
    installed().is_some_and(|installed| installed.entity_tick_each.iter().any(Option::is_none))
}

/// Whether any mod requested per-entity `entity_tick_pre`/`entity_tick_post` delivery for
/// entity type `kind`.
// hidden: engine tick loop query, not part of the mod authoring surface.
#[doc(hidden)]
pub fn entity_tick_each_for(kind: &str) -> bool {
    installed().is_some_and(|installed| {
        installed
            .entity_tick_each
            .iter()
            .any(|entry| entry.as_deref().is_none_or(|listed| listed == kind))
    })
}

/// Registrar operations for entities.
pub trait EntitiesRegistrar {
    /// Attach `part`, of kind `kind`, to the entity type `entity`
    /// (`minecraft:zombie`, `mymod:golem`): its `register_goals` runs at every
    /// `Mob` construction of that type.
    ///
    /// Not on wasm: the goal surface a part's `register_goals` hands the game
    /// does not cross; entity parts are a native mod's .
    /// The gate keeps a wasm mod's call a compile error, not a runtime one;
    /// the generator still keeps the method off the wasm world by this doc.
    #[cfg(not(target_arch = "wasm32"))]
    fn attach_entity_part(&mut self, entity: &str, kind: &'static str, part: Arc<dyn EntityPart>);

    /// Record the state declaration of entity Part `part` on entity type `entity`, or refuse
    /// it (as the mod's registration refusal too): see `PartStateDeclaration::check`, a key
    /// outside this mod's namespaces, or one it declared with another Wire layout. Mods reach
    /// it through `entity_part_with_state`.
    ///
    /// Not on wasm: entity parts and their state declarations are registered only by native mods.
    #[cfg(not(target_arch = "wasm32"))]
    fn declare_entity_part_state(
        &mut self,
        entity: &str,
        part: &'static str,
        declaration: crate::PartStateDeclaration,
    ) -> Result<(), crate::EntityPartStateError>;

    /// Answer entity capability `name` for entity type `kind` with `provider`; mods reach it
    /// through `entity_capability`.
    fn provide_entity_capability(
        &mut self,
        name: &'static str,
        kind: &str,
        before_game: bool,
        provider: EntityProviderOf,
    );

    /// Record a request for per-entity `entity_tick_pre`/`entity_tick_post` delivery for
    /// entity type `entity`; mods reach it through `entity_tick_each`.
    fn request_entity_tick_each(&mut self, entity: &str) {
        let _ = entity;
    }

    /// Record a request for per-entity `entity_tick_pre`/`entity_tick_post` delivery for
    /// every entity type; mods reach it through `entity_tick_each_entity`.
    fn request_entity_tick_each_entity(&mut self) {}
}

/// CapabilityProviders operations for entities.
// hidden: per-kind lookup implementation, exposed for generated provider bindings
#[doc(hidden)]
pub trait EntitiesCapabilityProviders {
    /// The next enabled provider of entity capability `name` for entity type `kind`, advancing `index`.
    fn entity_provider(
        &self,
        name: &str,
        kind: &str,
        index: &mut u32,
    ) -> Option<(EntityProviderOf, &'static str, bool)>;

    /// The next enabled provider of entity capability `name` for entity family `family`, advancing `index`.
    fn entity_family_provider(
        &self,
        name: &str,
        family: EntityCapabilityFamily,
        index: &mut u32,
    ) -> Option<(EntityProviderOf, &'static str, bool)> {
        let _ = (name, family, index);
        None
    }
}

impl EntitiesCapabilityProviders for InstalledProviders {
    fn entity_provider(
        &self,
        name: &str,
        kind: &str,
        index: &mut u32,
    ) -> Option<(EntityProviderOf, &'static str, bool)> {
        next(&installed()?.keys.entity_capabilities, name, kind, index)
    }

    fn entity_family_provider(
        &self,
        name: &str,
        family: EntityCapabilityFamily,
        index: &mut u32,
    ) -> Option<(EntityProviderOf, &'static str, bool)> {
        let keys = &installed()?.keys;
        let parts = match family {
            EntityCapabilityFamily::Living => keys.entity_living_capabilities.get(name)?,
            EntityCapabilityFamily::All => keys.entity_all_capabilities.get(name)?,
        };
        next_provider(parts, index)
    }
}
