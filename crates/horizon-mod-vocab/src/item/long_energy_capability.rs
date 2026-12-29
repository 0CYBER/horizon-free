//! Energy in 64-bit amounts (arismoko/horizon#25222): [`LongEnergyHandler`] and its keys,
//! [`ENERGY_LONG`], [`ITEM_ENERGY_LONG`] and [`ENTITY_ENERGY_LONG`](crate::ENTITY_ENERGY_LONG),
//! beside the 32-bit [`EnergyHandler`] ones. Each key and its 32-bit twin bridge both ways: a
//! lookup that no provider and not the game answers gives the twin's answer, seen through
//! [`WideningEnergyHandler`] or [`ClampingEnergyHandler`], so a 32-bit cable and a 64-bit battery
//! reach each other whichever key either asks.
use crate::content::resource::{Ends, move_once};
use crate::{
    BlockSide, Capability, CapabilityKey, Direction, ENERGY, ENTITY_ENERGY, ENTITY_ENERGY_LONG,
    EnergyHandler, EntityCapabilityKey, EntityRef, HostTransaction, ITEM_ENERGY, ItemCapabilityKey,
    ItemPlace, Overanswered, ServerHost, Transaction,
};
use std::marker::PhantomData;

/// Energy in 64-bit amounts: an [`EnergyHandler`] for storage past `u32::MAX`, a high-tier
/// battery's. Its amount and capacity are NeoForge's `EnergyHandler.getAmountAsLong` and
/// `getCapacityAsLong`; where NeoForge's `insert` and `extract` move an `int`, these move a
/// `u64`, as Team Reborn Energy's `EnergyStorage` does. Stateless, given the host, and written
/// only in a transaction, as an [`EnergyHandler`] is.
pub trait LongEnergyHandler: Send + Sync {
    /// How much it holds (`getAmountAsLong`).
    fn amount(&self, host: &mut dyn ServerHost) -> u64;
    /// How much it holds when full (`getCapacityAsLong`).
    fn capacity(&self, host: &mut dyn ServerHost) -> u64;
    /// Puts up to `amount` in, in transaction `tx`: how much went. Never more than `amount`.
    fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u64) -> u64;
    /// Takes up to `amount` out, in transaction `tx`: how much came. Never more than `amount`.
    fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u64) -> u64;
}

/// Energy in 64-bit amounts: a block entity's energy as one side reaches it, as [`ENERGY`] is.
/// Only mods answer it. Where none answers, [`ENERGY`]'s answer, a mod's or the game's buffer
/// (`Registrar::block_energy`), moving at most `u32::MAX` a call ([`WideningEnergyHandler`]).
pub const ENERGY_LONG: CapabilityKey<dyn LongEnergyHandler> = CapabilityKey {
    name: "horizon:energy_long",
    default: None,
    fallback: Some(widened_block),
    crossing: None,
    handler: PhantomData,
};

/// Energy held by an item in 64-bit amounts, found with
/// [`ItemPlace::capability`](crate::ItemPlace::capability) as [`ITEM_ENERGY`] is. Only mods
/// answer it. Where none answers, [`ITEM_ENERGY`]'s answer, moving at most `u32::MAX` a call.
pub const ITEM_ENERGY_LONG: ItemCapabilityKey<dyn LongEnergyHandler> = ItemCapabilityKey {
    name: "horizon:item_energy_long",
    default: None,
    fallback: Some(widened_item),
    crossing: None,
    handler: PhantomData,
};

/// The keys as their own providers and the game answer them, without their fallbacks: what each
/// twin's fallback asks, so a lookup crosses to its twin once and never back.
const ENERGY_ITSELF: CapabilityKey<dyn EnergyHandler> = CapabilityKey {
    fallback: None,
    ..ENERGY
};
const ENERGY_LONG_ITSELF: CapabilityKey<dyn LongEnergyHandler> = CapabilityKey {
    fallback: None,
    ..ENERGY_LONG
};
const ITEM_ENERGY_ITSELF: ItemCapabilityKey<dyn EnergyHandler> = ItemCapabilityKey {
    fallback: None,
    ..ITEM_ENERGY
};
const ITEM_ENERGY_LONG_ITSELF: ItemCapabilityKey<dyn LongEnergyHandler> = ItemCapabilityKey {
    fallback: None,
    ..ITEM_ENERGY_LONG
};
const ENTITY_ENERGY_ITSELF: EntityCapabilityKey<dyn EnergyHandler, Option<Direction>> =
    EntityCapabilityKey {
        fallback: None,
        ..ENTITY_ENERGY
    };
const ENTITY_ENERGY_LONG_ITSELF: EntityCapabilityKey<dyn LongEnergyHandler, Option<Direction>> =
    EntityCapabilityKey {
        fallback: None,
        ..ENTITY_ENERGY_LONG
    };

/// [`ENERGY_LONG`]'s fallback: [`ENERGY`]'s answer, widened.
fn widened_block(
    host: &mut dyn ServerHost,
    at: BlockSide,
) -> Option<Capability<dyn LongEnergyHandler>> {
    at.level
        .capability(host, &ENERGY_ITSELF, at.pos, at.side)
        .map(widened)
}

/// [`ENERGY`]'s fallback: [`ENERGY_LONG`]'s answer, clamped.
pub(crate) fn clamped_block(
    host: &mut dyn ServerHost,
    at: BlockSide,
) -> Option<Capability<dyn EnergyHandler>> {
    at.level
        .capability(host, &ENERGY_LONG_ITSELF, at.pos, at.side)
        .map(clamped)
}

/// [`ITEM_ENERGY_LONG`]'s fallback: [`ITEM_ENERGY`]'s answer, widened.
fn widened_item(
    host: &mut dyn ServerHost,
    place: &ItemPlace,
) -> Option<Capability<dyn LongEnergyHandler>> {
    place.capability(host, &ITEM_ENERGY_ITSELF).map(widened)
}

/// [`ITEM_ENERGY`]'s fallback: [`ITEM_ENERGY_LONG`]'s answer, clamped.
pub(crate) fn clamped_item(
    host: &mut dyn ServerHost,
    place: &ItemPlace,
) -> Option<Capability<dyn EnergyHandler>> {
    place
        .capability(host, &ITEM_ENERGY_LONG_ITSELF)
        .map(clamped)
}

/// [`ENTITY_ENERGY_LONG`]'s fallback: [`ENTITY_ENERGY`]'s answer, widened.
pub(crate) fn widened_entity(
    host: &mut dyn ServerHost,
    entity: EntityRef,
    side: Option<Direction>,
) -> Option<Capability<dyn LongEnergyHandler>> {
    entity
        .capability(host, &ENTITY_ENERGY_ITSELF, side)
        .map(widened)
}

/// [`ENTITY_ENERGY`]'s fallback: [`ENTITY_ENERGY_LONG`]'s answer, clamped.
pub(crate) fn clamped_entity(
    host: &mut dyn ServerHost,
    entity: EntityRef,
    side: Option<Direction>,
) -> Option<Capability<dyn EnergyHandler>> {
    entity
        .capability(host, &ENTITY_ENERGY_LONG_ITSELF, side)
        .map(clamped)
}

/// `found` seen through [`WideningEnergyHandler`], still its answering mod's.
fn widened(found: Capability<dyn EnergyHandler>) -> Capability<dyn LongEnergyHandler> {
    Capability {
        handler: Box::new(WideningEnergyHandler::new(found.handler)) as Box<dyn LongEnergyHandler>,
        owner: found.owner,
    }
}

/// `found` seen through [`ClampingEnergyHandler`], still its answering mod's.
fn clamped(found: Capability<dyn LongEnergyHandler>) -> Capability<dyn EnergyHandler> {
    Capability {
        handler: Box::new(ClampingEnergyHandler::new(found.handler)) as Box<dyn EnergyHandler>,
        owner: found.owner,
    }
}

/// The 32-bit or 64-bit twin of the energy capability named `name`, which a lookup of it falls
/// back to and whose providers registration-time coverage counts with its own; none for any
/// other capability.
pub(crate) fn energy_twin(name: &str) -> Option<&'static str> {
    [
        (ENERGY.name, ENERGY_LONG.name),
        (ITEM_ENERGY.name, ITEM_ENERGY_LONG.name),
        (ENTITY_ENERGY.name, ENTITY_ENERGY_LONG.name),
    ]
    .into_iter()
    .find_map(|(narrow, wide)| {
        if name == narrow {
            Some(wide)
        } else if name == wide {
            Some(narrow)
        } else {
            None
        }
    })
}

/// `amount`, or `u32::MAX` when it is more.
fn saturated(amount: u64) -> u32 {
    u32::try_from(amount).unwrap_or(u32::MAX)
}

/// An [`EnergyHandler`] seen as a [`LongEnergyHandler`], as [`ENERGY_LONG`] answers where only
/// [`ENERGY`] does: its amount and capacity widen exactly, and each move asks it for the request
/// or `u32::MAX`, whichever is less, so one call moves at most `u32::MAX`.
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct WideningEnergyHandler {
    inner: Box<dyn EnergyHandler>,
}
impl WideningEnergyHandler {
    /// `inner`, seen as a [`LongEnergyHandler`].
    pub fn new(inner: Box<dyn EnergyHandler>) -> Self {
        Self { inner }
    }
}
impl LongEnergyHandler for WideningEnergyHandler {
    fn amount(&self, host: &mut dyn ServerHost) -> u64 {
        u64::from(self.inner.amount(host))
    }
    fn capacity(&self, host: &mut dyn ServerHost) -> u64 {
        u64::from(self.inner.capacity(host))
    }
    fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u64) -> u64 {
        u64::from(self.inner.insert(host, tx, saturated(amount)))
    }
    fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u64) -> u64 {
        u64::from(self.inner.extract(host, tx, saturated(amount)))
    }
}

/// A [`LongEnergyHandler`] seen as an [`EnergyHandler`], as [`ENERGY`] answers where only
/// [`ENERGY_LONG`] does: its amount and capacity saturate at `u32::MAX`, as NeoForge's
/// `getAmountAsInt` and `getCapacityAsInt` saturate at `Integer.MAX_VALUE`. Each move forwards
/// the request whole and narrows the answer the same way, so an honest handler's answer comes
/// back exactly. A handler answering more than it was asked reaches the caller's
/// [`Overanswered`] check, which this view cannot show for a request of `u32::MAX`: there, when
/// `tx` is the current open transaction, the call runs in a transaction of its own, and an answer
/// past the request aborts it, putting back what the handler changed, and reads as 0. A `tx` that
/// is not the current open transaction is refused and returns 0 without running the handler.
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ClampingEnergyHandler {
    inner: Box<dyn LongEnergyHandler>,
}
impl ClampingEnergyHandler {
    /// `inner`, seen as an [`EnergyHandler`].
    pub fn new(inner: Box<dyn LongEnergyHandler>) -> Self {
        Self { inner }
    }
}
impl EnergyHandler for ClampingEnergyHandler {
    fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        saturated(self.inner.amount(host))
    }
    fn capacity(&self, host: &mut dyn ServerHost) -> u32 {
        saturated(self.inner.capacity(host))
    }
    fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u32) -> u32 {
        contained(host, tx, amount, |host, tx, amount| {
            self.inner.insert(host, tx, amount)
        })
    }
    fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u32) -> u32 {
        contained(host, tx, amount, |host, tx, amount| {
            self.inner.extract(host, tx, amount)
        })
    }
}

/// `step`'s answer to a request of `amount`, saturated to `u32`. A request of `u32::MAX` runs in
/// a nested transaction that aborts on an answer past it, which could not otherwise show in a
/// `u32`: the answer then reads 0 and the handler's changes are put back. It refuses a `tx` that
/// is not the current open transaction instead of opening one in its place.
fn contained(
    host: &mut dyn ServerHost,
    tx: &Transaction,
    amount: u32,
    step: impl Fn(&mut dyn ServerHost, &Transaction, u64) -> u64,
) -> u32 {
    if amount < u32::MAX {
        return saturated(step(host, tx, u64::from(amount)));
    }
    if host.transaction_current().as_ref() != Some(tx) {
        return 0;
    }
    host.transaction(|host, inner| {
        u32::try_from(step(host, inner, u64::from(amount))).map_err(|_| ())
    })
    .unwrap_or(0)
}

/// [`move_energy`](crate::move_energy) in 64-bit amounts: moves up to `max` energy out of `from`
/// into `to`, in transaction `tx`: how much moved. As one step of `move_resources`: all or
/// nothing in a transaction of its own, a move `to` takes only part of tried again with that
/// part, and a handler answering more than it was asked ending it with [`Overanswered`].
pub fn move_long_energy(
    host: &mut dyn ServerHost,
    from: &Capability<dyn LongEnergyHandler>,
    to: &Capability<dyn LongEnergyHandler>,
    max: u64,
    tx: &Transaction,
) -> Result<u64, Overanswered> {
    if host.transaction_current().as_ref() != Some(tx) {
        return Ok(0);
    }
    let want = max.min(from.amount(host));
    if want == 0 {
        return Ok(0);
    }
    move_once(
        host,
        Ends {
            from,
            to,
            at: &"energy",
        },
        want,
        |host, tx, want| from.extract(host, tx, want),
        |host, tx, out| to.insert(host, tx, out),
    )
}

/// `EnergyHandlerUtil`'s queries on any 64-bit energy handler, as on an [`EnergyHandler`]:
/// `cap.is_full(host)`.
impl dyn LongEnergyHandler {
    /// Whether it holds its capacity (`isFull`).
    pub fn is_full(&self, host: &mut dyn ServerHost) -> bool {
        self.amount(host) >= self.capacity(host)
    }
    /// A comparator's signal reading it (`getRedstoneSignalFromEnergyHandler`), vanilla's
    /// container formula: 0 when empty, else `1 + floor(14 * amount / capacity)`, 15 when full.
    pub fn comparator_signal(&self, host: &mut dyn ServerHost) -> u8 {
        // `14 * amount` overflows a `u64` past `u64::MAX / 14`.
        let amount = u128::from(self.amount(host));
        let capacity = u128::from(self.capacity(host));
        if amount == 0 || capacity == 0 {
            return 0;
        }
        (1 + 14 * amount.min(capacity) / capacity) as u8
    }
}

/// An endless source in 64-bit amounts: every extract is given whole, nothing goes in. A
/// creative battery that, unlike [`InfiniteEnergyHandler`](crate::InfiniteEnergyHandler)
/// widened, gives more than `u32::MAX` a call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: a unit marker
pub struct InfiniteLongEnergyHandler;
impl LongEnergyHandler for InfiniteLongEnergyHandler {
    fn amount(&self, _: &mut dyn ServerHost) -> u64 {
        u64::MAX
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u64 {
        u64::MAX
    }
    fn insert(&self, _: &mut dyn ServerHost, _: &Transaction, _: u64) -> u64 {
        0
    }
    fn extract(&self, _: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        amount
    }
}

/// A sink in 64-bit amounts that destroys what goes in and holds nothing: unlike
/// [`VoidingEnergyHandler`](crate::VoidingEnergyHandler) widened, it takes more than
/// `u32::MAX` a call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: a unit marker
pub struct VoidingLongEnergyHandler;
impl LongEnergyHandler for VoidingLongEnergyHandler {
    fn amount(&self, _: &mut dyn ServerHost) -> u64 {
        0
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u64 {
        u64::MAX
    }
    fn insert(&self, _: &mut dyn ServerHost, _: &Transaction, amount: u64) -> u64 {
        amount
    }
    fn extract(&self, _: &mut dyn ServerHost, _: &Transaction, _: u64) -> u64 {
        0
    }
}

/// Another 64-bit handler with at most `max_insert` going in and `max_extract` coming out per
/// call, as [`LimitingEnergyHandler`](crate::LimitingEnergyHandler): each call is clamped, then
/// forwarded in the same transaction, as a cable's throughput.
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct LimitingLongEnergyHandler {
    inner: Box<dyn LongEnergyHandler>,
    max_insert: u64,
    max_extract: u64,
}
impl LimitingLongEnergyHandler {
    /// `inner`, limited to `max_insert` in and `max_extract` out per call.
    pub fn new(inner: Box<dyn LongEnergyHandler>, max_insert: u64, max_extract: u64) -> Self {
        Self {
            inner,
            max_insert,
            max_extract,
        }
    }
}
impl LongEnergyHandler for LimitingLongEnergyHandler {
    fn amount(&self, host: &mut dyn ServerHost) -> u64 {
        self.inner.amount(host)
    }
    fn capacity(&self, host: &mut dyn ServerHost) -> u64 {
        self.inner.capacity(host)
    }
    fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u64) -> u64 {
        self.inner.insert(host, tx, amount.min(self.max_insert))
    }
    fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u64) -> u64 {
        self.inner.extract(host, tx, amount.min(self.max_extract))
    }
}

#[cfg(test)]
#[path = "long_energy_capability_tests.rs"]
mod tests;
