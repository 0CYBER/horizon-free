use super::*;
/// Whether this hook has a prepared subscriber for an API block key.
/// The caller owns validation of the routing key.
pub fn block_key_listens(hook: HookId, key: crate::BlockKey) -> bool {
    crate::runtime::patched(hook)
        || parts(hook, "block routing")
            .for_hook(hook)
            .is_some_and(|table| !table.block_key(Some(key)).is_empty())
}

/// Whether every part on this API block key that answers `explosion_resistance` declares the
/// answer pure (`BlockPart::explosion_resistance_is_pure`), so a batched read may ask once a state.
pub fn explosion_resistance_key_pure(key: crate::BlockKey) -> bool {
    parts(HookId::ExplosionResistance, "block routing")
        .for_hook(HookId::ExplosionResistance)
        .is_none_or(|table| {
            table
                .block_key(Some(key))
                .iter()
                .all(|attached| attached.part.explosion_resistance_is_pure())
        })
}

/// Whether the feature-pinned published table subscribes to this worldgen block key.
pub fn worldgen_block_key_listens(hook: HookId, key: crate::BlockKey) -> bool {
    crate::runtime::patched(hook)
        || worldgen_parts()
            .for_hook(hook)
            .is_some_and(|table| !table.block_key(Some(key)).is_empty())
}

impl HookParts {
    /// Prepared subscribers for an API block key; missing keys have no subscribers.
    pub fn block_key(&self, key: Option<crate::BlockKey>) -> &[Attached<dyn BlockPart>] {
        key.and_then(|key| self.block_keys.get(&key))
            .map_or(&[], |parts| parts.as_slice())
    }
    /// Parts for a checked API state. Key lookup does not depend on world state numbers.
    pub fn block_value(&self, state: crate::BlockState) -> &[Attached<dyn BlockPart>] {
        let table = crate::content::registry_keys::resolved_block_keys();
        let Some(blocks) = table.get() else {
            return &[];
        };
        let Some(definition) = blocks.definitions.get(state.block().0 as usize) else {
            return &[];
        };
        if definition.property(state.ordinal(), "").is_err() {
            return &[];
        }
        self.block_key(Some(state.block()))
    }
}

impl dyn Registrar + '_ {
    /// Attach `part` to block `block` (`mymod:shaft`, `minecraft:oak_log`).
    pub fn block_part<P: BlockPart>(&mut self, block: crate::BlockKey, part: P) {
        self.attach_block_part(block, type_name::<P>(), Arc::new(part));
    }
    /// Attach `part` to every block in tag `tag` (`minecraft:logs`, without `#`), as each game's
    /// tags have it when its world opens and after `/reload`.
    pub fn block_part_tag<P: BlockPart>(&mut self, tag: &str, part: P) {
        self.attach_block_part_tag(tag, type_name::<P>(), Arc::new(part));
    }
    /// Answer capability `key` for block `block` with `provider`, whether or not a block entity
    /// stands there (NeoForge's `RegisterCapabilitiesEvent.registerBlock`): a trash can that voids
    /// what it is given, a machine's port block passing a pipe on to its controller. `provider`
    /// is given the position and side asked about, the block state there and the block entity,
    /// if any: `r.block_capability(&ITEMS, &bin, |_, _, _, _| Some(Box::new(Voids)))`. Asked
    /// in one list with the providers of the block entity type there, as
    /// [`LevelRef::capability`](crate::LevelRef::capability) orders them.
    ///
    /// It runs only for a caller that takes the handler. `LevelHost::has_item_capability` does
    /// not see it: register with [`Self::block_capability_offer`] for that.
    pub fn block_capability<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        block: &crate::BlockKey,
        provider: impl Fn(
            &mut dyn ServerHost,
            BlockSide,
            crate::BlockState,
            Option<crate::BlockEntityRef>,
        ) -> Option<Box<T>>
        + Send
        + Sync
        + 'static,
    ) {
        self.provide_block_capability(
            key.name,
            block,
            false,
            acquiring_block(*block, provider).crossing(key.crossing.as_ref()),
        );
    }
    /// `block_capability`, asked ahead of the game's own provider.
    pub fn block_capability_before_game<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        block: &crate::BlockKey,
        provider: impl Fn(
            &mut dyn ServerHost,
            BlockSide,
            crate::BlockState,
            Option<crate::BlockEntityRef>,
        ) -> Option<Box<T>>
        + Send
        + Sync
        + 'static,
    ) {
        self.provide_block_capability(
            key.name,
            block,
            true,
            acquiring_block(*block, provider).crossing(key.crossing.as_ref()),
        );
    }
    /// Answer capability `key` for block `block` with `provider`, as [`Self::block_capability`]
    /// does, for a provider that also answers
    /// [`LevelHost::has_item_capability`](crate::LevelHost::has_item_capability): it inspects the
    /// read-only [`LevelHost`](crate::LevelHost) view, position, side, block state and optional
    /// block entity, and calls `offer.offer(|host, at| ...)` when it provides a handler.
    pub fn block_capability_offer<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        block: &crate::BlockKey,
        provider: impl Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            crate::BlockState,
            Option<crate::BlockEntityRef>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync
        + 'static,
    ) {
        let (provider, discovery) = block_provider(*block, provider);
        let provider = provider.crossing(key.crossing.as_ref());
        self.discoverable_block_capability(key.name, block, false, provider, discovery);
    }
    /// `block_capability_offer`, asked ahead of the game's own provider.
    pub fn block_capability_offer_before_game<T: ?Sized + 'static>(
        &mut self,
        key: &CapabilityKey<T>,
        block: &crate::BlockKey,
        provider: impl Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            crate::BlockState,
            Option<crate::BlockEntityRef>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync
        + 'static,
    ) {
        let (provider, discovery) = block_provider(*block, provider);
        let provider = provider.crossing(key.crossing.as_ref());
        self.discoverable_block_capability(key.name, block, true, provider, discovery);
    }
}

/// A block provider that only builds handlers, as the table keeps it. A position whose block
/// can't be read, or is no longer `block`, has no answer, as for [`BlockProviderAdapter`].
fn acquiring_block<T: ?Sized + 'static>(
    block: crate::BlockKey,
    provider: impl Fn(
        &mut dyn ServerHost,
        BlockSide,
        crate::BlockState,
        Option<crate::BlockEntityRef>,
    ) -> Option<Box<T>>
    + Send
    + Sync
    + 'static,
) -> BlockProviderOf {
    super::block_entities::acquiring(move |host, at| {
        if at.level.block(host, at.pos)? != block {
            return None;
        }
        let state = at.level.block_state(host, at.pos)?;
        let entity = host.block_entity(at.level, at.pos);
        provider(host, at, state, entity)
    })
}

struct BlockProviderAdapter<T: ?Sized + 'static, F> {
    block: crate::BlockKey,
    provider: F,
    handler: PhantomData<fn() -> Box<T>>,
}

impl<T: ?Sized + 'static, F> BlockCapabilityDiscovery for BlockProviderAdapter<T, F>
where
    F: Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            crate::BlockState,
            Option<crate::BlockEntityRef>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync,
{
    fn offers(
        &self,
        level: &dyn crate::LevelHost,
        pos: [i32; 3],
        side: Option<crate::Direction>,
        state: crate::BlockState,
        entity: Option<crate::BlockEntityRef>,
    ) -> bool {
        if state.block() != self.block {
            return false;
        }
        let mut offered = false;
        let mut offer = crate::CapabilityOffer::presence(&mut offered);
        (self.provider)(level, pos, side, state, entity, &mut offer);
        offered
    }
}

impl<T: ?Sized + 'static, F> BlockCapabilityProvider<T> for BlockProviderAdapter<T, F>
where
    F: Fn(
            &dyn crate::LevelHost,
            [i32; 3],
            Option<crate::Direction>,
            crate::BlockState,
            Option<crate::BlockEntityRef>,
            &mut crate::CapabilityOffer<'_, T>,
        ) + Send
        + Sync,
{
    fn provide(&self, host: &mut dyn ServerHost, at: BlockSide) -> Option<Box<T>> {
        // The block may have changed since the lookup chose this provider: an earlier provider
        // replaced it, say. Then it is another block's position, and this one has no answer.
        if at.level.block(host, at.pos)? != self.block {
            return None;
        }
        let state = at.level.block_state(host, at.pos)?;
        let entity = host.block_entity(at.level, at.pos);
        let mut build = None;
        {
            let level = super::block_entities::ServerLevelView {
                host: &*host,
                level: at.level,
            };
            let mut offer = crate::CapabilityOffer::acquire(&mut build);
            (self.provider)(&level, at.pos, at.side, state, entity, &mut offer);
        }
        build.map(|build| build(host, at))
    }
}

/// A block provider as the table keeps it: one asked by read-only view for presence and by
/// server host for acquisition. A position whose block can't be read (a stale level, an
/// unloaded chunk), or is no longer `block`, has no answer.
fn block_provider<T: ?Sized + 'static>(
    block: crate::BlockKey,
    provider: impl Fn(
        &dyn crate::LevelHost,
        [i32; 3],
        Option<crate::Direction>,
        crate::BlockState,
        Option<crate::BlockEntityRef>,
        &mut crate::CapabilityOffer<'_, T>,
    ) + Send
    + Sync
    + 'static,
) -> (BlockProviderOf, Arc<dyn BlockCapabilityDiscovery>) {
    let adapter = Arc::new(BlockProviderAdapter {
        block,
        provider,
        handler: PhantomData,
    });
    let acquisition: Arc<dyn BlockCapabilityProvider<T>> = adapter.clone();
    (BlockProviderOf::of(acquisition), adapter)
}

/// Registrar operations for blocks.
pub trait BlocksRegistrar {
    /// Request a block by canonical registry id. All mods' declarations are checked at load.
    fn block_key(&mut self, id: &str) -> crate::BlockKey;

    /// Attach `part`, of kind `kind` (its type's name), to block `block`.
    fn attach_block_part(
        &mut self,
        block: crate::BlockKey,
        kind: &'static str,
        part: Arc<dyn BlockPart>,
    );

    /// Attach `part`, of kind `kind`, to every block in tag `tag`.
    fn attach_block_part_tag(&mut self, tag: &str, kind: &'static str, part: Arc<dyn BlockPart>);

    /// Register the two views of a block capability together.
    fn discoverable_block_capability(
        &mut self,
        name: &'static str,
        block: &crate::BlockKey,
        before_game: bool,
        provider: BlockProviderOf,
        discovery: Arc<dyn BlockCapabilityDiscovery>,
    );
    /// Answer block capability `name` for block `block` with `provider`, asked ahead of the
    /// game's own when `before_game`; mods reach it through `block_capability`.
    fn provide_block_capability(
        &mut self,
        name: &'static str,
        block: &crate::BlockKey,
        before_game: bool,
        provider: BlockProviderOf,
    );
}

/// CapabilityProviders operations for blocks.
// hidden: per-kind lookup implementation, exposed for generated provider bindings
#[doc(hidden)]
pub trait BlocksCapabilityProviders {
    /// The next enabled provider of block capability `name` at a position: those registered for
    /// block entity type `kind` standing there and for block `block`, as one list in
    /// [`LevelRef::capability`](crate::LevelRef::capability)'s order, with its mod and whether it
    /// is asked ahead of the game. `index` starts at zero and advances past every visited
    /// registration, including disabled ones.
    fn block_provider(
        &self,
        name: &str,
        kind: Option<crate::BlockEntityTypeKey>,
        block: Option<crate::BlockKey>,
        index: &mut u32,
    ) -> Option<(BlockProviderOf, &'static str, bool)>;
}

impl BlocksCapabilityProviders for InstalledProviders {
    fn block_provider(
        &self,
        name: &str,
        kind: Option<crate::BlockEntityTypeKey>,
        block: Option<crate::BlockKey>,
        index: &mut u32,
    ) -> Option<(BlockProviderOf, &'static str, bool)> {
        use crate::content::registry_keys::{block_entity_type_name, block_id};
        let keys = &installed()?.keys;
        let kind = kind.and_then(block_entity_type_name);
        let block = block.and_then(block_id);
        next_merged(
            providers_at(&keys.capabilities, name, kind),
            providers_at(&keys.block_capabilities, name, block),
            index,
        )
    }
}

/// `table`'s providers of capability `name` for `id`: none for no id.
pub(crate) fn providers_at<'a, P>(
    table: &'a Capabilities<P>,
    name: &str,
    id: Option<&str>,
) -> &'a [CapabilityPart<P>] {
    id.and_then(|id| table.get(name)?.get(id))
        .map_or(&[], Vec::as_slice)
}
