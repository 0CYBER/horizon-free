//! Capability parts (arismoko/horizon#41 §7): providers a mod registers for its block entity
//! type or its block to answer a capability, such as [`ITEMS`], beside the game's own
//! (NeoForge's `RegisterCapabilitiesEvent`). A handler holds no borrow of the game: each call
//! is given the host, so a handler may look up and call a neighbour's capability (a pipe), and
//! it keeps its state where the game keeps the block entity's (its slots, its saved compound, its
//! attachments).
use crate::{
    Direction, Host, ItemResource, LevelRef, ResourceHandler, ServerHost, Transaction,
    backend_mut_of, backend_of,
};
use std::{fmt::Debug, marker::PhantomData, ops::Deref};

// no wire: process-local capability declaration carries a provider function pointer and type identity.
/// A capability: its name (`horizon:items`, `mymod:chemicals`), the handler trait `T` it answers
/// with, and the game's own provider, if the game has one.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct CapabilityKey<T: ?Sized + 'static> {
    /// The name.
    pub name: &'static str,
    pub(crate) default: Option<fn(&mut dyn ServerHost, BlockSide) -> Option<Box<T>>>,
    /// Asked only when neither a provider nor the game answered: another key's answer, adapted
    /// to this one (the 32-bit and 64-bit energy keys' views of each other).
    pub(crate) fallback: Option<fn(&mut dyn ServerHost, BlockSide) -> Option<Capability<T>>>,
    /// For a key made with [`Self::extension`]: how its providers cross between native and wasm
    /// mods.
    pub(crate) crossing: Option<crate::parts::BlockCrossing<T>>,
    pub(crate) handler: PhantomData<fn() -> Box<T>>,
}

/// A position a capability is asked of (its block, and the block entity there if any), by its
/// level and position, and the side it is
/// reached through (none: from no particular side): NeoForge's block capability context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct BlockSide {
    /// The level.
    pub level: LevelRef,
    /// The pos.
    pub pos: [i32; 3],
    /// The side.
    pub side: Option<Direction>,
}

// no wire: owned trait-object capability handler; invoked through its provider, not serialized.
/// A capability's handler, with who answered: a mod's provider or the game's own.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct Capability<T: ?Sized> {
    pub(crate) handler: Box<T>,
    /// The mod whose provider answered; none for the game.
    pub(crate) owner: Option<&'static str>,
}

type OfferBuilder<T> = Box<dyn FnOnce(&mut dyn ServerHost, BlockSide) -> Box<T>>;

enum OfferMode<'a, T: ?Sized + 'static> {
    Presence(&'a mut bool),
    Acquire(&'a mut Option<OfferBuilder<T>>),
}

// no wire: scoped provider offer borrowed during capability discovery, not serialized.
/// Scoped offer handed to a block or block-entity capability provider.
///
/// During a presence query ([`LevelHost::has_item_capability`](crate::LevelHost::has_item_capability)),
/// [`Self::offer`] records that a handler would be provided without invoking the builder closure.
/// During real acquisition ([`LevelRef::capability`]), [`Self::offer`] stores the builder closure
/// and the runtime invokes it once with the server host and [`BlockSide`].
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct CapabilityOffer<'a, T: ?Sized + 'static> {
    mode: OfferMode<'a, T>,
}

impl<'a, T: ?Sized + 'static> CapabilityOffer<'a, T> {
    pub(crate) fn presence(offered: &'a mut bool) -> Self {
        Self {
            mode: OfferMode::Presence(offered),
        }
    }

    pub(crate) fn acquire(slot: &'a mut Option<OfferBuilder<T>>) -> Self {
        Self {
            mode: OfferMode::Acquire(slot),
        }
    }

    /// Offer a capability handler constructed lazily by `build`.
    ///
    /// During a presence query this records presence and does not call `build`.
    /// During acquisition the first offer wins and `build` runs once with the server host
    /// and [`BlockSide`].
    pub fn offer(
        &mut self,
        build: impl FnOnce(&mut dyn ServerHost, BlockSide) -> Box<T> + 'static,
    ) {
        match &mut self.mode {
            OfferMode::Presence(offered) => **offered = true,
            OfferMode::Acquire(slot) => {
                if slot.is_none() {
                    **slot = Some(Box::new(build));
                }
            }
        }
    }

    /// Whether an offer has already been recorded.
    pub fn is_offered(&self) -> bool {
        match &self.mode {
            OfferMode::Presence(offered) => **offered,
            OfferMode::Acquire(slot) => slot.is_some(),
        }
    }
}

impl<T: ?Sized> Deref for Capability<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.handler
    }
}

impl<T: ?Sized> Capability<T> {
    /// The id of the mod whose provider answered, or "the game", for warnings.
    pub fn owner(&self) -> String {
        self.owner.unwrap_or("the game").to_owned()
    }
    /// `answer`, the handler's amount for a request of `asked` at `at`: itself, or none beyond
    /// `asked`, a mod bug warned once naming the mod. The caller aborts the move.
    pub(crate) fn checked<N: PartialOrd>(&self, answer: N, asked: N, at: &dyn Debug) -> Option<N> {
        if answer > asked {
            crate::block::item_place::warn_broken(self.owner, at);
            return None;
        }
        Some(answer)
    }
}

impl<T: ?Sized + 'static> CapabilityKey<T> {
    /// A mod's own capability, answered only by the parts registered for it. Its providers answer
    /// mods of their own target and wasm group: for a handler trait other mods reach across
    /// native and wasm, mark the trait `#[mod_api::extension]` and use [`Self::extension`].
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            default: None,
            fallback: None,
            crossing: None,
            handler: PhantomData,
        }
    }
    /// Whether this key's published metadata marks unilateral forwarding to another block safe.
    /// Unmarked and unknown capabilities are not proxyable. The built-in transfer keys
    /// `ITEMS`, `FLUIDS`, `ENERGY`, `ENERGY_LONG` and `STORAGE` arrive marked.
    pub fn is_proxyable(&self, host: &dyn crate::Host) -> bool {
        crate::block_capability_proxyable(host, self.name)
    }
}

impl<T: ?Sized + crate::Extension> CapabilityKey<T> {
    /// A mod's own capability whose handler trait is marked `#[mod_api::extension]`: its
    /// providers answer mods on both targets, native and wasm, and in every wasm group. A mod on
    /// the provider's own side calls the handler directly; one on the other side calls it through
    /// encoded calls the game forwards. Two mods may each write the trait: the trait's name, its
    /// methods and their types make them one.
    pub const fn extension(name: &'static str) -> Self {
        Self {
            name,
            default: None,
            fallback: None,
            crossing: Some(crate::parts::BlockCrossing::block()),
            handler: PhantomData,
        }
    }
}

/// Item slots, as NeoForge 26.3's `Capabilities.Item.BLOCK`: container slots as one side
/// reaches them. The game answers for block entities with slots by their `WorldlyContainer`
/// sides, including double chests as one container and a mod block's `Registrar::block_container`,
/// plus composters and decorated pots without block entities. A decorated pot is one slot on
/// every side, matching hopper insertion. A composter has one input slot from above or without
/// a side, and one output slot from below; horizontal faces give no game handler. Its input
/// consumes one compostable item per insertion below level seven, its output holds one bone
/// meal only at level eight, and feedback waits for the root commit. Its position-local random
/// stream is also journaled, so aborted retries keep their chance outcome without rewinding
/// the level's unrelated random draws.
pub const ITEMS: CapabilityKey<dyn ResourceHandler<ItemResource>> = CapabilityKey {
    name: "horizon:items",
    default: Some(|host, at| {
        backend_of(host)?
            .container_size(at)
            .map(|_| Box::new(GameItems(at)) as Box<dyn ResourceHandler<ItemResource>>)
    }),
    fallback: None,
    crossing: None,
    handler: PhantomData,
};

/// The game's own [`ITEMS`]: the container slots, decorated-pot slot, or composter port
/// `.side` reaches, by the rules hoppers follow.
struct GameItems(BlockSide);
impl ResourceHandler<ItemResource> for GameItems {
    fn set_max_stack_size(&self, host: &mut dyn ServerHost, tx: &Transaction, limit: u32) -> bool {
        backend_mut_of(host)
            .is_some_and(|backend| backend.container_set_stack_limit(self.0, limit, tx))
    }

    fn backing(&self, host: &mut dyn ServerHost, index: usize) -> Option<crate::StorageSlot> {
        backend_of(&*host)?.container_slot_backing(self.0, index)
    }

    fn size(&self, host: &mut dyn ServerHost) -> usize {
        backend_of(&*host)
            .and_then(|backend| backend.container_size(self.0))
            .unwrap_or(0)
    }
    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<ItemResource> {
        let stack = backend_of(&*host)?.container_stack(self.0, index)?;
        Some(ItemResource::of(&stack))
    }
    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        backend_of(&*host)
            .and_then(|backend| backend.container_stack(self.0, index))
            .map_or(0, |stack| stack.count())
    }
    fn capacity(&self, host: &mut dyn ServerHost, index: usize, resource: &ItemResource) -> u32 {
        backend_of(&*host).map_or(0, |backend| {
            backend.container_capacity(self.0, index, resource.as_stack())
        })
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        if amount == 0 {
            return 0;
        }
        let Some(backend) = backend_mut_of(host) else {
            return 0;
        };
        let Ok(rest) = backend.container_insert(self.0, index, resource, amount, tx) else {
            return 0;
        };
        amount - rest.map_or(0, |rest| rest.count().min(amount))
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        let held = backend_of(&*host).and_then(|backend| backend.container_stack(self.0, index));
        if !held.is_some_and(|held| resource.matches(&held)) {
            return 0;
        }
        let Some(backend) = backend_mut_of(host) else {
            return 0;
        };
        backend
            .container_extract(self.0, index, amount, tx)
            .map_or(0, |out| out.count().min(amount))
    }
}

impl LevelRef {
    /// `key`'s handler for the block at `pos` in this level, reached through `side`
    /// (`Level.getCapability`): the first provider to answer, of those mods registered
    /// `before_game` for the block or for the type of the block entity there, the game's own,
    /// and the mods' others, each group in registration order across both kinds. Against the
    /// game's own and against another mod's at the same priority, a mod should not count on its
    /// place: one that must be asked first registers `before_game`. Where none answers an energy
    /// key, its 32-bit or 64-bit twin's answer, adapted ([`ENERGY_LONG`](crate::ENERGY_LONG)). None
    /// for a stale handle, and for a level not in place ([`LevelRef::in_place`]), whose block
    /// entities the game doesn't write: no provider is asked for one. Disabled mods' providers
    /// are skipped; re-enabling a mod makes its registrations available to the next lookup.
    pub fn capability<T: ?Sized + 'static>(
        self,
        host: &mut dyn ServerHost,
        key: &CapabilityKey<T>,
        pos: [i32; 3],
        side: Option<Direction>,
    ) -> Option<Capability<T>> {
        if !self.in_place(host) {
            return None;
        }
        let at = BlockSide {
            level: self,
            pos,
            side,
        };
        let mut game = None;
        let table = host.capability_providers();
        let kind = table
            .provided(crate::ProvidedBy::BlockEntity, key.name)
            .then(|| at.kind(host))
            .flatten();
        let block = table
            .provided(crate::ProvidedBy::Block, key.name)
            .then(|| self.block(host, pos))
            .flatten();
        let answer = if let Some((entity_parts, block_parts)) =
            crate::parts::installed_block_providers(table, key.name, kind, block)
        {
            crate::parts::ask_block_providers_ref(
                host,
                (&entity_parts, &block_parts),
                at,
                key.crossing.as_ref(),
                |host| {
                    game = key.default.and_then(|default| default(host, at));
                    game.is_some()
                },
            )
        } else {
            crate::ask_providers(
                host,
                |index| table.block_provider(key.name, kind, block, index),
                |provider| provider.get::<T>(key.crossing.as_ref()),
                |provider, host| provider.provide(host, at),
                |host| {
                    game = key.default.and_then(|default| default(host, at));
                    game.is_some()
                },
            )
        };
        crate::answered(answer, game)
            .or_else(|| key.fallback.and_then(|fallback| fallback(host, at)))
    }
}

impl BlockSide {
    /// The type of the block entity here (`minecraft:chest`, `mymod:press`), which capability
    /// providers are registered by.
    pub(crate) fn kind(self, host: &dyn Host) -> Option<crate::BlockEntityTypeKey> {
        let entity = host.block_entity(self.level, self.pos)?;
        entity.kind(host)
    }
}
