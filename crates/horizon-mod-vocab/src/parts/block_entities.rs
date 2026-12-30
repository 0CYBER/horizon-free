use super::*;
use crate::wire::{Reader, Wire, WireError, Writer};

/// Read-only discovery for a block or block entity provider. Kept separate so existing
/// acquisition handlers retain their wire contract.
pub trait BlockCapabilityDiscovery: Send + Sync {
    /// Whether this provider offers a handler at `pos` on `side` in read-only view `level`,
    /// without constructing a handler or loading chunks.
    fn offers(
        &self,
        level: &dyn crate::LevelHost,
        pos: [i32; 3],
        side: Option<crate::Direction>,
        state: crate::BlockState,
        entity: Option<crate::BlockEntityRef>,
    ) -> bool;
}

crate::wire::wire_handlers::handler!(dyn BlockCapabilityDiscovery, "BlockCapabilityDiscovery");

/// Supplies a block or block entity handler on the server.
pub trait BlockCapabilityProvider<T: ?Sized>: Send + Sync {
    /// The handler for the block or block entity at `at`, or none.
    fn provide(&self, host: &mut dyn ServerHost, at: BlockSide) -> Option<Box<T>>;
}

/// Read-only `LevelHost` adapter over `&dyn ServerHost` + `LevelRef` used when running a
/// capability provider's discovery step during server acquisition.
pub(crate) struct ServerLevelView<'a> {
    pub(crate) host: &'a dyn ServerHost,
    pub(crate) level: crate::LevelRef,
}

impl crate::LevelHost for ServerLevelView<'_> {
    fn has_item_capability(&self, pos: [i32; 3], side: Option<crate::Direction>) -> Option<bool> {
        crate::backend_of(self.host)?.level_has_item_capability(self.level, pos, side)
    }
    fn block_entity_data(&self, entity: crate::BlockEntityRef) -> Option<crate::Compound> {
        crate::backend_of(self.host)?.block_entity_data(entity)
    }
    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<crate::Compound> {
        let entity = self.host.block_entity(self.level, pos)?;
        crate::backend_of(self.host)?.block_entity_data(entity)
    }
    fn block_state(&self, pos: [i32; 3]) -> Option<crate::BlockState> {
        self.level.block_state(self.host, pos)
    }
    fn state_block(&self, state: crate::BlockState) -> Option<&str> {
        crate::backend_of(self.host)
            .and_then(|backend| backend.block_metadata_name(state.block()).ok())
            .or_else(|| crate::content::registry_keys::block_id(state.block()))
    }
    fn state_property(&self, state: crate::BlockState, key: &str) -> Option<&str> {
        crate::backend_of(self.host)?
            .block_metadata_property((&state).into(), key)
            .ok()
            .flatten()
    }
    fn block_state_id(&self, name: &str) -> Option<crate::BlockState> {
        self.host.block_state_id(name)
    }
    fn block_state_default(&self, block: crate::BlockKey) -> Option<crate::BlockState> {
        self.host.block_state_default(block)
    }
    fn state_string(&self, state: crate::BlockState) -> Option<String> {
        self.host.block_state_string(state)
    }
    fn min_y(&self) -> i32 {
        crate::backend_of(self.host)
            .and_then(|backend| backend.level_height(self.level))
            .map_or(0, |(min_y, _)| min_y)
    }
    fn height(&self) -> i32 {
        crate::backend_of(self.host)
            .and_then(|backend| backend.level_height(self.level))
            .map_or(0, |(_, height)| height)
    }
    fn block_in_tag(&self, block: crate::BlockKey, tag: &str) -> Option<bool> {
        self.host.block_in_tag(block, tag)
    }
    fn tags(&self) -> &dyn crate::Tags {
        self.host.tags()
    }
    fn fluid_state(&self, pos: [i32; 3]) -> Option<crate::FluidState> {
        self.level.fluid_state(self.host, pos)
    }
    fn state_fluid_state(&self, state: crate::BlockState) -> Option<crate::FluidState> {
        self.host.state_fluid_state(state)
    }
    fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
        self.host.fluid_in_tag(fluid, tag)
    }
    fn state_with_property(
        &self,
        state: crate::BlockState,
        key: &str,
        value: &str,
    ) -> Option<crate::BlockState> {
        crate::backend_of(self.host)?
            .block_metadata_with((&state).into(), key, value)
            .ok()
            .map(Into::into)
    }
    fn brightness(&self, layer: crate::LightLayer, pos: [i32; 3]) -> i32 {
        self.level.brightness(self.host, layer, pos).unwrap_or(0)
    }
    fn raw_brightness(&self, pos: [i32; 3], sky_darken: i32) -> i32 {
        self.brightness(crate::LightLayer::Block, pos)
            .max(self.brightness(crate::LightLayer::Sky, pos) - sky_darken)
    }
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        crate::backend_of(self.host).is_some_and(|backend| backend.level_is_loaded(self.level, pos))
    }
    fn is_raining_at(&self, pos: [i32; 3]) -> bool {
        crate::backend_of(self.host)
            .and_then(|backend| backend.level_is_raining_at(self.level, pos))
            .unwrap_or(false)
    }
    fn enabled_features(&self) -> crate::FeatureFlags {
        crate::backend_of(self.host)
            .and_then(|backend| backend.level_enabled_features(self.level))
            .unwrap_or_else(|| crate::FeatureFlags::new(Arc::from([])))
    }
}

/// A provider that only builds handlers, as the table keeps it: it has no discovery.
pub(super) fn acquiring<T: ?Sized + 'static>(
    provider: impl Fn(&mut dyn ServerHost, BlockSide) -> Option<Box<T>> + Send + Sync + 'static,
) -> BlockProviderOf {
    struct Acquiring<F>(F);
    impl<T: ?Sized, F> BlockCapabilityProvider<T> for Acquiring<F>
    where
        F: Fn(&mut dyn ServerHost, BlockSide) -> Option<Box<T>> + Send + Sync,
    {
        fn provide(&self, host: &mut dyn ServerHost, at: BlockSide) -> Option<Box<T>> {
            (self.0)(host, at)
        }
    }
    BlockProviderOf::of(Arc::new(Acquiring(provider)) as Arc<dyn BlockCapabilityProvider<T>>)
}

struct BlockEntityProviderAdapter<T: ?Sized + 'static, F> {
    provider: F,
    handler: PhantomData<fn() -> Box<T>>,
}

impl<T: ?Sized + 'static, F> BlockCapabilityDiscovery for BlockEntityProviderAdapter<T, F>
where
    F: Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync,
{
    fn offers(
        &self,
        level: &dyn crate::LevelHost,
        pos: [i32; 3],
        side: Option<crate::Direction>,
        _state: crate::BlockState,
        _entity: Option<crate::BlockEntityRef>,
    ) -> bool {
        let mut offered = false;
        let mut offer = crate::CapabilityOffer::presence(&mut offered);
        (self.provider)(level, pos, side, &mut offer);
        offered
    }
}

impl<T: ?Sized + 'static, F> BlockCapabilityProvider<T> for BlockEntityProviderAdapter<T, F>
where
    F: Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync,
{
    fn provide(&self, host: &mut dyn ServerHost, at: BlockSide) -> Option<Box<T>> {
        let mut build = None;
        {
            let level = ServerLevelView {
                host: &*host,
                level: at.level,
            };
            let mut offer = crate::CapabilityOffer::acquire(&mut build);
            (self.provider)(&level, at.pos, at.side, &mut offer);
        }
        build.map(|build| build(host, at))
    }
}

fn block_entity_provider<T: ?Sized + 'static>(
    provider: impl Fn(
        &dyn crate::LevelHost,
        [i32; 3],
        Option<crate::Direction>,
        &mut crate::CapabilityOffer<'_, T>,
    ) + Send
    + Sync
    + 'static,
) -> (BlockProviderOf, Arc<dyn BlockCapabilityDiscovery>) {
    let adapter = Arc::new(BlockEntityProviderAdapter {
        provider,
        handler: PhantomData,
    });
    let acquisition: Arc<dyn BlockCapabilityProvider<T>> = adapter.clone();
    (BlockProviderOf::of(acquisition), adapter)
}
// no wire: trait-object alias inherits its provider trait policy; callbacks are not serialized.
/// A block capability provider, as the registrar keeps it.
pub type BlockProvider<T> = dyn BlockCapabilityProvider<T>;

pub use super::capabilities::providers_of::{BlockProviderOf, EntityProviderOf, ItemProviderOf};

/// Snapshot the callbacks once at registry preparation for worldgen workers.
pub fn block_entity_transforms()
-> std::collections::HashMap<String, Arc<dyn crate::BlockEntityTransform>> {
    installed().map_or_else(Default::default, |table| {
        table.block_entity_transforms.clone()
    })
}

/// The registered saved-data transform, looked up only during structure placement.
pub fn block_entity_transform(id: &str) -> Option<Arc<dyn crate::BlockEntityTransform>> {
    installed()?.block_entity_transforms.get(id).cloned()
}

/// Owned declarations of the block entity types mods registered.
/// The game converts these snapshots to its content model when registration freezes.
pub fn block_entity_types() -> Lookup<[BlockEntityTypeDecl]> {
    installed_field(&[], |installed| &installed.block_entity_types)
}

pub(crate) fn resolved_block_entity_types()
-> Lookup<OnceLock<horizon_mod_runtime::registry_keys::Names>> {
    static EMPTY: OnceLock<horizon_mod_runtime::registry_keys::Names> = OnceLock::new();
    installed_field(&EMPTY, |installed| &installed.resolved_block_entity_types)
}

/// Whether the block entity parts attached to block `block` subscribe to `hook`, read from the
/// live parts table each call: after a reload resolves a new table the answer follows it, with
/// no cached set to refresh. The game asks per block entity per frame, so a block with no part
/// for the hook skips the work that leads to it.
pub fn block_entity_listens(hook: HookId, block: &str) -> bool {
    if crate::runtime::patched(hook) {
        return true;
    }
    if !has_part_hook(hook) {
        return false;
    }
    parts(hook, "block entity routing")
        .for_hook(hook)
        .is_some_and(|table| !table.block_entity(|| Some(block)).is_empty())
}

impl HookParts {
    pub(crate) fn block_entity<'k>(
        &self,
        id: impl FnOnce() -> Option<&'k str>,
    ) -> &[Attached<dyn BlockEntityPart>] {
        attached(&self.block_entities, id)
    }
    pub(crate) fn block_entity_kind<'k>(
        &self,
        id: impl FnOnce() -> Option<&'k str>,
    ) -> &[Attached<dyn BlockEntityPart>] {
        attached(&self.block_entity_kinds, id)
    }
}

/// The providers mods registered for capability `key` at `at`, of the block there and of the
/// type of the block entity standing there, for the game's own lookups (a hopper's): none where
/// no mod registered one, so a vanilla container's lookup costs one table check for each kind and
/// allocates nothing, and the game needn't work out its own answer. [`BlockProviders::ask`] then
/// asks them.
pub fn block_providers<T: ?Sized + 'static>(
    key: &CapabilityKey<T>,
    host: &dyn Host,
    at: BlockSide,
) -> Option<BlockProviders<T>> {
    let keys = &installed()?.keys;
    // Each table checked for the capability first, so a lookup no mod answers reads nothing at
    // the position.
    let entity = match keys.capabilities.contains_key(key.name) {
        true => providers_at(
            &keys.capabilities,
            key.name,
            at.kind(host)
                .and_then(crate::content::registry_keys::block_entity_type_name),
        ),
        false => &[],
    };
    let block = match keys.block_capabilities.contains_key(key.name) {
        true => providers_at(
            &keys.block_capabilities,
            key.name,
            at.level
                .block(host, at.pos)
                .and_then(crate::content::registry_keys::block_id),
        ),
        false => &[],
    };
    if entity.is_empty() && block.is_empty() {
        return None;
    }
    Some(BlockProviders {
        entity: provider_list(entity),
        block: provider_list(block),
        at,
        crossing: key.crossing,
        handler: PhantomData,
    })
}

// no wire: provider lookup retains capability dispatch tables and process-local type identity.
/// A position's providers of one capability ([`block_providers`]).
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct BlockProviders<T: ?Sized + 'static> {
    pub(crate) entity: ProviderList<BlockProviderOf>,
    pub(crate) block: ProviderList<BlockProviderOf>,
    pub(crate) at: BlockSide,
    pub(crate) crossing: Option<super::BlockCrossing<T>>,
    pub(crate) handler: PhantomData<fn() -> Box<T>>,
}

impl<T: ?Sized + 'static> BlockProviders<T> {
    /// A mod's handler where the game would answer with its own unless a mod comes first: one
    /// registered `before_game`, else, where the game has no answer (`game`), the first mod's,
    /// in [`LevelRef::capability`]'s order.
    pub fn ask(self, host: &mut dyn ServerHost, game: bool) -> Option<Capability<T>> {
        let answer = super::capabilities::ask_block_providers_ref(
            host,
            (&self.entity, &self.block),
            self.at,
            self.crossing.as_ref(),
            |_| game,
        );
        match answer {
            Answer::Mod(found) => Some(found),
            Answer::Game | Answer::Nobody => None,
        }
    }
}

impl dyn Registrar + '_ {
    /// Declare a block entity type in a namespace owned by this mod's manifest.
    pub fn block_entity_type(&mut self, id: &str) -> crate::BlockEntityTypeBuilder<'_> {
        crate::BlockEntityTypeBuilder {
            id: id.to_owned(),
            registrar: self,
            transform: None,
            blocks: Vec::new(),
        }
    }
    /// Attach a Part to a native type, including one another mod declares later.
    /// Vanilla keys are usable for capabilities, but not for native payload Parts.
    pub fn block_entity_part<P: BlockEntityPart>(
        &mut self,
        kind: &crate::BlockEntityTypeKey,
        part: P,
    ) -> Result<(), crate::BlockEntityPartError> {
        self.attach_block_entity_part(kind, type_name::<P>(), Arc::new(part))
    }
    /// Attach `part` to block `block` for the block entity hooks asked by block,
    /// such as `block_entity_tick_post`: the vanilla block entities already in the
    /// world (a furnace, a hopper, a spawner) are reached by their blocks, since
    /// `block_entity_part` takes only a mod's own type. `block` may be any block
    /// (`minecraft:hopper`); a part on a block without a block entity is never asked.
    pub fn block_entity_part_on_block<P: BlockEntityPart>(
        &mut self,
        block: crate::BlockKey,
        part: P,
    ) {
        self.attach_block_entity_part_on_block(block, type_name::<P>(), Arc::new(part));
    }
    /// [`Self::block_entity_part`] for a Part with typed state (`BlockEntityPartState`):
    /// each block entity of type `kind` keeps one `P::Data`, under `P::DATA`. Refused, and
    /// reported as the mod's registration refusal, when `P::DATA` syncs, copies on death,
    /// lacks the codec a wasm mod needs, is outside the mod's namespaces, or names a key
    /// this mod already declared with another type.
    pub fn block_entity_part_with_state<P: crate::BlockEntityPartState>(
        &mut self,
        kind: &crate::BlockEntityTypeKey,
        part: P,
    ) -> Result<(), crate::BlockEntityStateError> {
        self.declare_block_entity_part_state(
            type_name::<P>(),
            crate::PartStateDeclaration::of(P::DATA),
        )?;
        self.block_entity_part(kind, part)
            .map_err(crate::BlockEntityStateError::Part)
    }
    /// Answer capability `key` for block entity type `kind` with `provider`, which gives
    /// a handler for one block entity and side, or none:
    /// `r.block_entity_capability(&ITEMS, &press, |_, _| Some(Box::new(PressItems)))`.
    /// Like NeoForge's `RegisterCapabilitiesEvent`, providers add up: in the fork's chosen order
    /// (NeoForge's javadoc states none), the game's own is asked first, then the mods' in
    /// registration order, and the first to answer wins.
    ///
    /// It runs only for a caller that takes the handler. `LevelHost::has_item_capability` does
    /// not see it: register with [`Self::block_entity_capability_offer`] for that.
    pub fn block_entity_capability<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        kind: &crate::BlockEntityTypeKey,
        provider: impl Fn(&mut dyn ServerHost, BlockSide) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        self.provide_block_entity_capability(
            key.name,
            kind,
            false,
            acquiring(provider).crossing(key.crossing.as_ref()),
        );
    }
    /// `block_entity_capability`, asked ahead of the game's own
    /// provider (NeoForge's priority), as a mod that replaces how a block entity's slots are
    /// reached.
    pub fn block_entity_capability_before_game<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        kind: &crate::BlockEntityTypeKey,
        provider: impl Fn(&mut dyn ServerHost, BlockSide) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        self.provide_block_entity_capability(
            key.name,
            kind,
            true,
            acquiring(provider).crossing(key.crossing.as_ref()),
        );
    }
    /// Answer capability `key` for block entity type `kind` with `provider`, as
    /// [`Self::block_entity_capability`] does, for a provider that also answers
    /// [`LevelHost::has_item_capability`](crate::LevelHost::has_item_capability): it inspects the
    /// read-only [`LevelHost`](crate::LevelHost) view, position and side and calls
    /// `offer.offer(|host, at| ...)` when it provides a handler:
    /// `r.block_entity_capability_offer(&ITEMS, &press, |_, _, _, offer| offer.offer(|_, _| Box::new(PressItems)))`.
    pub fn block_entity_capability_offer<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        kind: &crate::BlockEntityTypeKey,
        provider: impl Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync
        + 'static,
    ) {
        let (provider, discovery) = block_entity_provider(provider);
        let provider = provider.crossing(key.crossing.as_ref());
        self.discoverable_block_entity_capability(key.name, kind, false, provider, discovery);
    }
    /// `block_entity_capability_offer`, asked ahead of the game's own
    /// provider (NeoForge's priority), as a mod that replaces how a block entity's slots are
    /// reached.
    pub fn block_entity_capability_offer_before_game<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        kind: &crate::BlockEntityTypeKey,
        provider: impl Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync
        + 'static,
    ) {
        let (provider, discovery) = block_entity_provider(provider);
        let provider = provider.crossing(key.crossing.as_ref());
        self.discoverable_block_entity_capability(key.name, kind, true, provider, discovery);
    }
}

/// Registrar operations for block entities.
pub trait BlockEntitiesRegistrar {
    /// Set the transform of a type declared by this mod.
    fn set_block_entity_transform(
        &mut self,
        key: crate::BlockEntityTypeKey,
        step: Arc<dyn crate::BlockEntityTransform>,
    );
    /// Look up a vanilla or another mod's type. The final registry validates it at load.
    fn block_entity_type_key(&mut self, id: &str) -> crate::BlockEntityTypeKey;

    /// Declare block entity type `path` in a namespace owned by this mod's manifest, held by `blocks`
    /// (a bare name is this mod's); mods usually reach it through `block_entity_type`.
    fn declare_block_entity_type(
        &mut self,
        path: &str,
        blocks: Vec<String>,
    ) -> crate::BlockEntityTypeKey;

    /// Attach `part`, of kind `kind`, to the mod block entity type `key`.
    fn attach_block_entity_part(
        &mut self,
        key: &crate::BlockEntityTypeKey,
        kind: &'static str,
        part: Arc<dyn BlockEntityPart>,
    ) -> Result<(), crate::BlockEntityPartError>;

    /// Attach `part`, of kind `kind`, to block `block` for the block entity hooks asked by
    /// block. Mods reach it through `block_entity_part_on_block`.
    fn attach_block_entity_part_on_block(
        &mut self,
        block: crate::BlockKey,
        kind: &'static str,
        part: Arc<dyn BlockEntityPart>,
    );

    /// Record the state declaration of Part `part`, or refuse it (as the mod's registration
    /// refusal too): see `PartStateDeclaration::check`, and a key outside this mod's
    /// namespaces or one it declared with another type. Mods reach it through
    /// `block_entity_part_with_state`.
    fn declare_block_entity_part_state(
        &mut self,
        part: &'static str,
        declaration: crate::PartStateDeclaration,
    ) -> Result<(), crate::BlockEntityStateError>;

    /// Register the two views of a block entity capability together.
    fn discoverable_block_entity_capability(
        &mut self,
        name: &'static str,
        kind: &crate::BlockEntityTypeKey,
        before_game: bool,
        provider: BlockProviderOf,
        discovery: Arc<dyn BlockCapabilityDiscovery>,
    );
    /// Answer block entity capability `name` for type `kind` with `provider`, asked ahead of the
    /// game's own when `before_game`; mods reach it through `block_entity_capability`.
    fn provide_block_entity_capability(
        &mut self,
        name: &'static str,
        kind: &crate::BlockEntityTypeKey,
        before_game: bool,
        provider: BlockProviderOf,
    );
}
