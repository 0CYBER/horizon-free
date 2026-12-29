//! Bulk item storage: [`STORAGE`], a block's items by kind, in 64-bit amounts and without slots,
//! for the stores, pipes and networks of a large base. Every block entity with slots answers it
//! through the game's own adapter over [`ITEMS`], so a pipe reaches a chest and a mod's drive
//! through one capability; a mod's bulk store (drawers, a drive, a vault) answers it itself, one
//! entry per kind however many items it holds.
//!
//! **Diverges from upstream: Horizon addition.** NeoForge 26.3's transfer API has no by-kind
//! capability; `ITEMS` (`Capabilities.Item.BLOCK`) is its counterpart and stays as it is.
//!
//! What a call costs is the handler's. A bulk store keyed by kind answers a question about one
//! kind, and a move of one kind, in constant time whatever it holds. The game's own adapter
//! answers each question in one pass over the slots the side reaches (O(slots), with no work per
//! item moved); a mod's `ITEMS` handler wrapped by kind is asked slot by slot. [`transfer`] is
//! four handler calls whatever it moves. A listing comes a [`StoragePage`] at a time, never
//! longer than [`MAX_STORAGE_PAGE`] entries, whatever a caller asks.
//!
//! **When not to use it.** A pipe that moves a few items a tick between small containers is
//! cheaper on `ITEMS` and [`move_resources`](crate::move_resources), slot by slot: in the
//! measurements behind this API, 256 pipes moving 8 items a tick each cost 2.8 ms a tick that
//! way against 3.7 ms through `STORAGE`. `STORAGE` pays off for bulk stores, large moves, and
//! networks that sleep while idle.
use crate::content::resource::{Ends, move_once};
use crate::{
    BlockSide, Capability, CapabilityKey, ITEM_ITEMS, ITEMS, ItemCapabilityKey, ItemResource,
    LevelRef, ResourceHandler, ServerHost, Transaction,
};
use std::marker::PhantomData;

/// Canonical backing-slot identity for a container slot owned by a block entity: `slot` of the
/// container at `pos` in `level` (matching [`MenuSlotBacking::BlockEntity`](crate::MenuSlotBacking::BlockEntity)).
///
/// Returned by [`ResourceHandler::backing`](crate::ResourceHandler::backing) and
/// [`ItemPlace::backing`](crate::ItemPlace::backing) so storage mods can count a furnace's
/// shared sides, both halves of a double chest, or a multiblock's blocks once without ad hoc
/// position logic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
// exhaustive: a plain value record (level, pos, slot)
pub struct StorageSlot {
    /// The level the owning block entity is in.
    pub level: LevelRef,
    /// The owning block entity's position.
    pub pos: [i32; 3],
    /// The slot's index in the owning block entity's container.
    pub slot: usize,
}

impl StorageSlot {
    /// Identifies a slot in its owning container, independent of the access face.
    pub fn new(level: LevelRef, pos: [i32; 3], slot: usize) -> Self {
        Self { level, pos, slot }
    }
}

/// The most entries one [`StoragePage`] holds: the host's cap, whatever limit a caller asks.
pub const MAX_STORAGE_PAGE: usize = 256;

/// The most pages one pass of [`transfer_matching`] fetches from a handler before the listing is
/// treated as not advancing: over 16 million entries at full pages.
const MAX_TRANSFER_PAGES: u32 = 65_536;

/// Why a [`STORAGE`] question or move was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum StorageError {
    /// A page of no entries was asked for.
    ZeroPage,
    /// A total, an amount or a cursor does not fit in 64 bits.
    Overflow,
    /// A handler answered more than it was asked: a mod bug, warned once naming the mod. The
    /// move it was part of is undone.
    Overanswered {
        /// The mod whose handler answered, or "the game".
        owner: String,
    },
    /// The handler could not answer: a wasm mod's that is stopped, busy or out of scope.
    Unavailable {
        /// The mod whose handler was asked.
        owner: String,
    },
}

impl From<(crate::Identifier, String)> for StorageError {
    fn from((owner, _): (crate::Identifier, String)) -> Self {
        Self::Unavailable {
            owner: owner.to_string(),
        }
    }
}

impl From<crate::Overanswered> for StorageError {
    fn from(error: crate::Overanswered) -> Self {
        Self::Overanswered { owner: error.owner }
    }
}

/// One page of a storage's listing: at most its limit of (kind, amount) entries. The limit is the
/// host's to cap ([`MAX_STORAGE_PAGE`]), and [`push`](Self::push) refuses an entry past it, so a
/// handler cannot hand back more than was asked. Reuse one page across calls: [`page`] clears it.
///
/// [`page`]: ItemStorage::page
// no wire: a manual codec (`wire/wire_types.rs`) re-checks the cap on decode, so a guest handler
// cannot hand back more than the host's limit
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct StoragePage {
    entries: Vec<(ItemResource, u64)>,
    limit: usize,
}

impl StoragePage {
    /// An empty page of at most `limit` entries, `limit` capped at [`MAX_STORAGE_PAGE`]; a limit
    /// of 0 is refused.
    pub fn new(limit: usize) -> Result<Self, StorageError> {
        if limit == 0 {
            return Err(StorageError::ZeroPage);
        }
        let limit = limit.min(MAX_STORAGE_PAGE);
        Ok(Self {
            entries: Vec::with_capacity(limit),
            limit,
        })
    }
    /// The most entries it holds.
    pub fn limit(&self) -> usize {
        self.limit
    }
    /// How many more entries it takes.
    pub fn room(&self) -> usize {
        self.limit - self.entries.len()
    }
    /// Adds an entry: false, and nothing added, when the page is full.
    pub fn push(&mut self, resource: ItemResource, amount: u64) -> bool {
        if self.entries.len() == self.limit {
            return false;
        }
        self.entries.push((resource, amount));
        true
    }
    /// Its entries, in the order the handler gave them.
    pub fn entries(&self) -> &[(ItemResource, u64)] {
        &self.entries
    }
    /// Empties it, keeping its limit.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
    /// Its entries and limit, for its wire codec.
    pub(crate) fn wire_parts(&self) -> (&[(ItemResource, u64)], usize) {
        (&self.entries, self.limit)
    }
    /// A page decoded from the wire: none where its limit passes the host's cap or its entries
    /// pass its limit.
    pub(crate) fn from_wire(entries: Vec<(ItemResource, u64)>, limit: u64) -> Option<Self> {
        let limit = usize::try_from(limit)
            .ok()
            .filter(|&l| (1..=MAX_STORAGE_PAGE).contains(&l))?;
        (entries.len() <= limit).then_some(Self { entries, limit })
    }
}

/// A block's items by kind: how much of one kind it holds and has room for, and its writes, by
/// kind and in transactions, as a [`ResourceHandler`] is written. Stateless and given the host,
/// as every capability handler is. Amounts are 64-bit: a million items is one call.
pub trait ItemStorage {
    /// How much of `resource` it holds.
    fn amount(
        &self,
        host: &mut dyn ServerHost,
        resource: &ItemResource,
    ) -> Result<u64, StorageError>;
    /// How much of `resource` an insert now would take: what a router plans by, not a promise
    /// (an insert may still take less).
    fn space_for(
        &self,
        host: &mut dyn ServerHost,
        resource: &ItemResource,
    ) -> Result<u64, StorageError>;
    /// Puts up to `amount` of `resource` in, in transaction `tx`: how much went in, never more
    /// than `amount`.
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u64,
    ) -> u64;
    /// Takes up to `amount` of `resource` out, in transaction `tx`: how much came out, never more
    /// than `amount`.
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u64,
    ) -> u64;
    /// Clears `page` and fills it with what it holds from position `cursor` on, as far as the page
    /// has room: the position to ask for next, or none when the listing reached its end. The
    /// cursor is a plain value the caller keeps, 0 for the start; a returned cursor must be
    /// greater than the one passed in, as one that repeats or moves backwards fails the transfer
    /// ([`transfer_matching`] ends with [`StorageError::Unavailable`] naming the owner). A listing
    /// changed between pages may pass a kind over or give it twice.
    fn page(
        &self,
        host: &mut dyn ServerHost,
        cursor: u64,
        page: &mut StoragePage,
    ) -> Result<Option<u64>, StorageError>;
}

const STORAGE_SOURCE: &CapabilityKey<dyn ResourceHandler<ItemResource>> = &ITEMS;

/// The default storage handler adapts this capability, including its mod providers.
pub(crate) fn default_source(name: &str) -> Option<&'static str> {
    (name == STORAGE.name).then_some(STORAGE_SOURCE.name)
}

/// The item capability the default [`ITEM_STORAGE`] handler adapts, including its mod
/// providers and declared `item_container` items: coverage of it is coverage of
/// [`ITEM_STORAGE`] too.
pub(crate) fn item_default_source(name: &str) -> Option<&'static str> {
    (name == ITEM_STORAGE.name).then_some(ITEM_ITEMS.name)
}

/// Items by kind: a container's or composter port's [`ItemStorage`] as one side reaches it.
/// The game answers it for every container or port [`ITEMS`] reaches, from those slots; a mod's
/// bulk store answers it with a provider of its own (`block_entity_capability(&STORAGE, ..)`).
/// A block with slots and a store of its own registers its provider `before_game`, or the slots
/// answer first.
pub const STORAGE: CapabilityKey<dyn ItemStorage> = CapabilityKey {
    name: "horizon:storage",
    default: Some(|host, at| {
        let slots = at.level.capability(host, STORAGE_SOURCE, at.pos, at.side)?;
        // The game's own slots are asked in one pass each; a mod's ITEMS, slot by slot.
        Some(match slots.owner {
            None => Box::new(GameStorage(at)) as Box<dyn ItemStorage>,
            Some(_) => Box::new(Slots::plain(slots)),
        })
    }),
    fallback: None,
    crossing: None,
    handler: PhantomData,
};

/// Items by kind at an [`ItemPlace`](crate::ItemPlace): a shulker box, bundle or declared `item_container`'s
/// [`ItemStorage`]. The game answers it for every item [`ITEM_ITEMS`] reaches, wrapping those
/// slots; a mod's bulk store item answers it with a provider of its own
/// (`item_capability(&ITEM_STORAGE, ..)`). An item with slots and a store of its own registers
/// its provider `before_game`, or the slots answer first.
pub const ITEM_STORAGE: ItemCapabilityKey<dyn ItemStorage> = ItemCapabilityKey {
    name: "horizon:item_storage",
    default: Some(|host, place, stack| {
        let slots = place.capability(host, &ITEM_ITEMS)?;
        // A bundle's slot 0 is a shared insertion port whose capacity is the room left,
        // not a slot total: it is wrapped by the port's rules, as the game's own
        // ITEM_ITEMS default reaches it (a container component wins over bundle contents).
        let bundle = crate::backend_of(host).is_some_and(|backend| {
            backend.item_container_slots(stack).is_none()
                && backend.item_bundle_slots(stack).is_some()
        });
        Some(Box::new(if bundle {
            Slots::bundle(slots)
        } else {
            Slots::plain(slots)
        }) as Box<dyn ItemStorage>)
    }),
    fallback: None,
    crossing: None,
    handler: PhantomData,
};

/// The game's own [`STORAGE`] for container or composter slots: each question and write one
/// pass over the slots `.side` reaches, in the game, by the rules hoppers follow.
struct GameStorage(BlockSide);

impl ItemStorage for GameStorage {
    fn amount(
        &self,
        host: &mut dyn ServerHost,
        resource: &ItemResource,
    ) -> Result<u64, StorageError> {
        crate::backend_of(&*host)
            .map_or(Some(0), |b| b.container_kind_amount(self.0, resource))
            .ok_or(StorageError::Overflow)
    }
    fn space_for(
        &self,
        host: &mut dyn ServerHost,
        resource: &ItemResource,
    ) -> Result<u64, StorageError> {
        crate::backend_of(&*host)
            .map_or(Some(0), |b| b.container_kind_space(self.0, resource))
            .ok_or(StorageError::Overflow)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u64,
    ) -> u64 {
        crate::backend_mut_of(host)
            .map_or(0, |b| b.container_insert_kind(self.0, resource, amount, tx))
            .min(amount)
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u64,
    ) -> u64 {
        crate::backend_mut_of(host)
            .map_or(0, |b| {
                b.container_extract_kind(self.0, resource, amount, tx)
            })
            .min(amount)
    }
    fn page(
        &self,
        host: &mut dyn ServerHost,
        cursor: u64,
        page: &mut StoragePage,
    ) -> Result<Option<u64>, StorageError> {
        page.clear();
        let from = usize::try_from(cursor).map_err(|_| StorageError::Overflow)?;
        let slots = crate::backend_of(&*host)
            .and_then(|b| b.container_listing(self.0, from, page.limit()))
            .unwrap_or_default();
        // The host's cap again: a listing never holds more slots than the page could.
        let read = slots.len().min(page.limit());
        for stack in slots.iter().take(read).flatten() {
            page.push(ItemResource::of(stack), stack.count() as u64);
        }
        if read < page.limit() {
            return Ok(None);
        }
        cursor
            .checked_add(read as u64)
            .map(Some)
            .ok_or(StorageError::Overflow)
    }
}

/// [`STORAGE`] over a mod's own [`ITEMS`] handler, asked slot by slot. It inserts as
/// `SimpleContainer.addItem` orders it: the slots that hold the kind first, then the empty ones.
/// A bundle ([`Self::bundle`]) is asked by its port's rules instead: slot 0 takes any kind
/// while weight room is left, and its capacity is that room, not a slot total to subtract
/// the contents from again. A handler answering more than it was asked is not capped here:
/// the excess is handed back, so the move it was part of aborts as
/// [`StorageError::Overanswered`] instead of committing a capped amount.
struct Slots {
    inner: Capability<dyn ResourceHandler<ItemResource>>,
    bundle: bool,
}

impl Slots {
    fn plain(inner: Capability<dyn ResourceHandler<ItemResource>>) -> Self {
        Self {
            inner,
            bundle: false,
        }
    }
    fn bundle(inner: Capability<dyn ResourceHandler<ItemResource>>) -> Self {
        Self {
            inner,
            bundle: true,
        }
    }
    /// What slot `index` holds when it holds `resource`.
    fn holds(&self, host: &mut dyn ServerHost, index: usize, resource: &ItemResource) -> bool {
        self.inner.resource(host, index).as_ref() == Some(resource)
    }
    /// Up to `left` into the slots `pick` chooses, as one slot takes at most `u32::MAX`:
    /// the excess a slot answered beyond its ask, if one did.
    fn fill(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        left: &mut u64,
        pick: impl Fn(&mut dyn ServerHost, usize) -> bool,
    ) -> u64 {
        for index in 0..self.inner.size(host) {
            if *left == 0 {
                return 0;
            }
            if pick(host, index) {
                let ask = (*left).min(u32::MAX as u64) as u32;
                let went = self.inner.insert(host, tx, index, resource, ask);
                if self.inner.checked(went, ask, &index).is_none() {
                    return (went - ask) as u64;
                }
                *left -= went as u64;
            }
        }
        0
    }
    /// Up to `amount` through the bundle's slot-0 port, chunked at `u32::MAX`: how much
    /// went in, past `amount` when the handler overanswered.
    fn fill_port(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u64,
    ) -> u64 {
        let mut left = amount;
        while left > 0 {
            let ask = left.min(u32::MAX as u64) as u32;
            let went = self.inner.insert(host, tx, 0, resource, ask);
            if self.inner.checked(went, ask, &0usize).is_none() {
                return (amount - left).saturating_add(went as u64);
            }
            if went == 0 {
                break;
            }
            left -= went as u64;
        }
        amount - left
    }
}

impl ItemStorage for Slots {
    fn amount(
        &self,
        host: &mut dyn ServerHost,
        resource: &ItemResource,
    ) -> Result<u64, StorageError> {
        let mut held = 0u64;
        for index in 0..self.inner.size(host) {
            if self.holds(host, index, resource) {
                held = held
                    .checked_add(self.inner.amount(host, index) as u64)
                    .ok_or(StorageError::Overflow)?;
            }
        }
        Ok(held)
    }
    fn space_for(
        &self,
        host: &mut dyn ServerHost,
        resource: &ItemResource,
    ) -> Result<u64, StorageError> {
        if self.bundle {
            // The port's capacity is the room left for this kind, whatever the bundle
            // holds now: not a total to subtract the contents from.
            return Ok(self.inner.capacity(host, 0, resource) as u64);
        }
        let mut room = 0u64;
        for index in 0..self.inner.size(host) {
            let here = match self.inner.resource(host, index) {
                Some(held) if held == *resource => self
                    .inner
                    .capacity(host, index, resource)
                    .saturating_sub(self.inner.amount(host, index)),
                Some(_) => 0,
                None if self.inner.is_valid(host, index, resource) => {
                    self.inner.capacity(host, index, resource)
                }
                None => 0,
            };
            room = room
                .checked_add(here as u64)
                .ok_or(StorageError::Overflow)?;
        }
        Ok(room)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u64,
    ) -> u64 {
        if self.bundle {
            // Slot 0 is the shared insertion port, even when it holds another kind.
            return self.fill_port(host, tx, resource, amount);
        }
        let mut left = amount;
        let excess = self.fill(host, tx, resource, &mut left, |host, index| {
            self.holds(host, index, resource)
        });
        if excess > 0 {
            return amount.saturating_add(excess);
        }
        let excess = self.fill(host, tx, resource, &mut left, |host, index| {
            self.inner.resource(host, index).is_none()
        });
        if excess > 0 {
            return amount.saturating_add(excess);
        }
        amount - left
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        resource: &ItemResource,
        amount: u64,
    ) -> u64 {
        let mut left = amount;
        // A bundle gives only its front stack: slot 0, and only when it holds the kind.
        let size = if self.bundle {
            1
        } else {
            self.inner.size(host)
        };
        for index in 0..size {
            if left == 0 {
                break;
            }
            if self.holds(host, index, resource) {
                let ask = left.min(u32::MAX as u64) as u32;
                let came = self.inner.extract(host, tx, index, resource, ask);
                if self.inner.checked(came, ask, &index).is_none() {
                    return amount.saturating_add((came - ask) as u64);
                }
                left -= came as u64;
            }
        }
        amount - left
    }
    fn page(
        &self,
        host: &mut dyn ServerHost,
        cursor: u64,
        page: &mut StoragePage,
    ) -> Result<Option<u64>, StorageError> {
        page.clear();
        let size = self.inner.size(host);
        let mut index = usize::try_from(cursor).map_err(|_| StorageError::Overflow)?;
        while index < size && page.room() > 0 {
            if let Some(resource) = self.inner.resource(host, index) {
                let amount = self.inner.amount(host, index) as u64;
                page.push(resource, amount);
            }
            index += 1;
        }
        Ok((index < size).then_some(index as u64))
    }
}

/// Moves up to `max` of `resource` out of `from` into `to`, in transaction `tx`: how much moved.
/// As one step of [`move_resources`](crate::move_resources): all or nothing in a transaction of
/// its own, a move `to` takes only part of tried again with that part, and a handler answering
/// more than it was asked ending it with [`StorageError::Overanswered`]. Four handler calls
/// whether one item moves or a million, and only the two questions when `from` has none or `to`
/// has no room.
pub fn transfer(
    host: &mut dyn ServerHost,
    from: &Capability<dyn ItemStorage>,
    to: &Capability<dyn ItemStorage>,
    resource: &ItemResource,
    max: u64,
    tx: &Transaction,
) -> Result<u64, StorageError> {
    let _ = tx;
    let want = max
        .min(from.amount(host, resource)?)
        .min(to.space_for(host, resource)?);
    if want == 0 {
        return Ok(0);
    }
    Ok(move_once(
        host,
        Ends {
            from,
            to,
            at: resource,
        },
        want,
        |host, tx, want| from.extract(host, tx, resource, want),
        |host, tx, out| to.insert(host, tx, resource, out),
    )?)
}

/// Moves up to `max` of what `filter` accepts out of `from` into `to` (NeoForge's
/// `ResourceHandlerUtil.move`, by kind), in transaction `tx`: how much moved. `from` is listed a
/// full page ([`MAX_STORAGE_PAGE`]) at a time, into the one page this call allocates, and each
/// kind moved with [`transfer`]; a pass that moved something is followed by another, as a kind
/// emptied mid-listing can shift another past the cursor. A `max` of 0 returns 0 without listing.
/// A pass is capped at 65,536 pages; a page cursor that does not advance, or a handler still
/// offering another page past the cap, ends the transfer with [`StorageError::Unavailable`]
/// naming the handler's owner.
///
/// Use [`transfer_matching_with_host`] when `filter` needs access to `host` to consult
/// host-backed container or world rules.
pub fn transfer_matching(
    host: &mut dyn ServerHost,
    from: &Capability<dyn ItemStorage>,
    to: &Capability<dyn ItemStorage>,
    filter: impl Fn(&ItemResource) -> bool,
    max: u64,
    tx: &Transaction,
) -> Result<u64, StorageError> {
    transfer_matching_with_host(host, from, to, |_, resource| filter(resource), max, tx)
}

/// Like [`transfer_matching`], passing `host` to `filter` alongside each candidate resource so
/// selection can consult host-backed container or world rules.
pub fn transfer_matching_with_host(
    host: &mut dyn ServerHost,
    from: &Capability<dyn ItemStorage>,
    to: &Capability<dyn ItemStorage>,
    mut filter: impl FnMut(&mut dyn ServerHost, &ItemResource) -> bool,
    max: u64,
    tx: &Transaction,
) -> Result<u64, StorageError> {
    if max == 0 {
        return Ok(0);
    }
    let mut moved = 0;
    let mut page = StoragePage::new(MAX_STORAGE_PAGE)?;
    loop {
        let (mut cursor, mut moved_in_pass, mut pages) = (Some(0), 0, 0u32);
        while let Some(at) = cursor {
            if pages == MAX_TRANSFER_PAGES {
                warn_cursor(from.owner, "passed the transfer page cap");
                return Err(StorageError::Unavailable {
                    owner: from.owner(),
                });
            }
            let next = from.page(host, at, &mut page)?;
            pages += 1;
            if let Some(next) = next
                && next <= at
            {
                warn_cursor(from.owner, "returned a page cursor that did not advance");
                return Err(StorageError::Unavailable {
                    owner: from.owner(),
                });
            }
            cursor = next;
            for (resource, _) in page.entries() {
                if moved == max {
                    return Ok(moved);
                }
                if !filter(host, resource) {
                    continue;
                }
                let went = transfer(host, from, to, resource, max - moved, tx)?;
                moved += went;
                moved_in_pass += went;
                if moved == max {
                    return Ok(moved);
                }
            }
        }
        if moved_in_pass == 0 || moved == max {
            return Ok(moved);
        }
    }
}

/// A transfer ended because `owner`'s handler broke the page cursor contract: a mod bug, warned
/// once per mod.
fn warn_cursor(owner: Option<&'static str>, detail: &str) {
    let owner = owner.unwrap_or("the game");
    if crate::dispatch_scope::backend()
        .is_none_or(|backend| (backend.diagnostics.first_broken_warning)(owner))
    {
        log::warn!(
            "Horizon: {owner}'s handler {detail}; the transfer ended. Page cursors must increase."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::ItemsHost;
    use crate::testing::FakeHost;
    use crate::{Hand, HostTransaction, Identifier, ItemPlace, ItemStack, Tag};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::hash::BuildHasher;

    fn host_with(items: &[&str]) -> (FakeHost, Vec<ItemResource>) {
        let mut host = FakeHost::new();
        let ids: Vec<_> = items
            .iter()
            .map(|id| Identifier::parse(id).unwrap())
            .collect();
        host.registries.resolve_items(ids.clone()).unwrap();
        for id in items {
            host.registries
                .item_component(id, "minecraft:max_stack_size", Tag::Int(64));
        }
        let resources = ids
            .iter()
            .map(|id| ItemResource::of(&ItemStack::new(host.item_key(id).unwrap(), 1).unwrap()))
            .collect();
        (host, resources)
    }

    fn chest(host: &mut FakeHost, pos: [i32; 3], slots: &[Option<(&ItemResource, u32)>]) {
        let entity = host.level.block_entity(pos).with_items(slots.len());
        for (slot, held) in slots.iter().enumerate() {
            entity.items.as_mut().unwrap().slots[slot] = held.map(|(r, n)| r.to_stack(n).unwrap());
        }
    }

    fn storage_at(host: &mut FakeHost, pos: [i32; 3]) -> Capability<dyn ItemStorage> {
        let level = host.level.level();
        let server: &mut dyn ServerHost = host;
        level.capability(server, &STORAGE, pos, None).unwrap()
    }

    /// A bulk store in memory, counting the calls made to it: no transactions, for the cases
    /// that never abort.
    #[derive(Default)]
    struct Bulk {
        held: RefCell<HashMap<ItemResource, u64>>,
        room: u64,
        calls: Cell<u32>,
        /// What `page` tries to push, whatever the page's limit.
        greedy: usize,
    }
    struct Shared(std::rc::Rc<Bulk>);
    impl ItemStorage for Shared {
        fn amount(&self, _: &mut dyn ServerHost, r: &ItemResource) -> Result<u64, StorageError> {
            self.0.calls.set(self.0.calls.get() + 1);
            Ok(self.0.held.borrow().get(r).copied().unwrap_or(0))
        }
        fn space_for(&self, _: &mut dyn ServerHost, _: &ItemResource) -> Result<u64, StorageError> {
            self.0.calls.set(self.0.calls.get() + 1);
            Ok(self.0.room - self.0.held.borrow().values().sum::<u64>())
        }
        fn insert(&self, h: &mut dyn ServerHost, _: &Transaction, r: &ItemResource, n: u64) -> u64 {
            let went = n.min(self.space_for(h, r).unwrap());
            *self.0.held.borrow_mut().entry(r.clone()).or_default() += went;
            went
        }
        fn extract(
            &self,
            h: &mut dyn ServerHost,
            _: &Transaction,
            r: &ItemResource,
            n: u64,
        ) -> u64 {
            let came = n.min(self.amount(h, r).unwrap());
            *self.0.held.borrow_mut().entry(r.clone()).or_default() -= came;
            came
        }
        fn page(
            &self,
            _: &mut dyn ServerHost,
            _: u64,
            page: &mut StoragePage,
        ) -> Result<Option<u64>, StorageError> {
            page.clear();
            let entries: Vec<_> = self
                .0
                .held
                .borrow()
                .iter()
                .map(|(r, n)| (r.clone(), *n))
                .collect();
            for (resource, amount) in entries.into_iter().cycle().take(self.0.greedy.max(1)) {
                page.push(resource, amount);
            }
            Ok(None)
        }
    }
    fn bulk(
        room: u64,
        held: &[(&ItemResource, u64)],
    ) -> (std::rc::Rc<Bulk>, Capability<dyn ItemStorage>) {
        let store = std::rc::Rc::new(Bulk {
            held: RefCell::new(held.iter().map(|(r, n)| ((*r).clone(), *n)).collect()),
            room,
            ..Default::default()
        });
        let handler = Capability {
            handler: Box::new(Shared(store.clone())) as Box<dyn ItemStorage>,
            owner: None,
        };
        (store, handler)
    }

    #[test]
    fn the_game_answers_storage_for_slots_by_kind() {
        let (mut host, r) = host_with(&["minecraft:stone", "minecraft:dirt"]);
        let (stone, dirt) = (&r[0], &r[1]);
        chest(
            &mut host,
            [0, 64, 0],
            &[Some((stone, 40)), Some((dirt, 5)), Some((stone, 10)), None],
        );
        let storage = storage_at(&mut host, [0, 64, 0]);
        let host: &mut dyn ServerHost = &mut host;
        assert_eq!(storage.amount(host, stone), Ok(50));
        assert_eq!(storage.amount(host, dirt), Ok(5));
        // 24 and 54 topping up the stone, 64 in the empty slot.
        assert_eq!(storage.space_for(host, stone), Ok(24 + 54 + 64));
        let went = host.transaction(|host, tx| Ok::<_, ()>(storage.insert(host, tx, stone, 500)));
        assert_eq!(went, Ok(142), "no more than the room");
        assert_eq!(storage.amount(host, stone), Ok(192));
        assert_eq!(
            storage.amount(host, dirt),
            Ok(5),
            "the dirt's slot is not touched"
        );
        let came = host.transaction(|host, tx| Ok::<_, ()>(storage.extract(host, tx, stone, 100)));
        assert_eq!(came, Ok(100));
        let mut page = StoragePage::new(10).unwrap();
        assert_eq!(storage.page(host, 0, &mut page), Ok(None));
        assert_eq!(page.entries().iter().map(|(_, n)| n).sum::<u64>(), 97);
    }

    #[test]
    fn a_slot_write_aborted_with_its_transaction_is_put_back() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        chest(&mut host, [0, 64, 0], &[Some((&r[0], 10)), None]);
        let storage = storage_at(&mut host, [0, 64, 0]);
        let host: &mut dyn ServerHost = &mut host;
        let aborted: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(storage.insert(host, tx, &r[0], 70), 70);
            Err(())
        });
        assert!(aborted.is_err());
        assert_eq!(storage.amount(host, &r[0]), Ok(10));
    }

    #[test]
    fn a_page_is_the_hosts_size_whatever_a_caller_asks() {
        assert_eq!(StoragePage::new(0).err(), Some(StorageError::ZeroPage));
        assert_eq!(StoragePage::new(1).unwrap().limit(), 1);
        assert_eq!(
            StoragePage::new(usize::MAX).unwrap().limit(),
            MAX_STORAGE_PAGE
        );
        // A container larger than a page lists across pages, the cursor a plain value.
        let (mut host, r) = host_with(&["minecraft:stone"]);
        let slots: Vec<_> = (0..300).map(|_| Some((&r[0], 1))).collect();
        chest(&mut host, [0, 64, 0], &slots);
        let storage = storage_at(&mut host, [0, 64, 0]);
        let host: &mut dyn ServerHost = &mut host;
        let mut page = StoragePage::new(100_000).unwrap();
        assert_eq!(
            storage.page(host, 0, &mut page),
            Ok(Some(MAX_STORAGE_PAGE as u64))
        );
        assert_eq!(page.entries().len(), MAX_STORAGE_PAGE);
        let next = storage.page(host, MAX_STORAGE_PAGE as u64, &mut page);
        assert_eq!(next, Ok(None));
        assert_eq!(
            page.entries().len(),
            300 - MAX_STORAGE_PAGE,
            "the page was cleared first"
        );
        assert_eq!(
            storage.page(host, u64::MAX, &mut page),
            Ok(None),
            "past the end: empty"
        );
        assert!(page.entries().is_empty());
    }

    #[test]
    fn a_handler_cannot_hand_back_more_than_its_page() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        let (_, storage) = bulk(u64::MAX, &[(&r[0], 5)]);
        let greedy = std::rc::Rc::new(Bulk {
            held: RefCell::new([(r[0].clone(), 5)].into()),
            greedy: 10_000,
            ..Default::default()
        });
        let greedy = Capability {
            handler: Box::new(Shared(greedy)) as Box<dyn ItemStorage>,
            owner: None,
        };
        let host: &mut dyn ServerHost = &mut host;
        let mut page = StoragePage::new(8).unwrap();
        assert_eq!(greedy.page(host, 0, &mut page), Ok(None));
        assert_eq!(page.entries().len(), 8, "pushes past the limit are refused");
        assert!(!page.push(r[0].clone(), 1));
        assert_eq!(storage.page(host, 0, &mut page), Ok(None));
        assert_eq!(page.entries().len(), 1);
    }

    #[test]
    fn a_page_off_the_wire_is_held_to_the_cap() {
        let (_, r) = host_with(&["minecraft:stone"]);
        let entries = vec![(r[0].clone(), 1); 3];
        assert!(StoragePage::from_wire(entries.clone(), 3).is_some());
        assert!(
            StoragePage::from_wire(entries.clone(), 2).is_none(),
            "more entries than its limit"
        );
        assert!(
            StoragePage::from_wire(entries, MAX_STORAGE_PAGE as u64 + 1).is_none(),
            "past the cap"
        );
        assert!(
            StoragePage::from_wire(Vec::new(), 0).is_none(),
            "a zero limit"
        );
        let mut page = StoragePage::new(4).unwrap();
        page.push(r[0].clone(), 7);
        let mut out = crate::wire::Writer::default();
        crate::wire::Wire::put(&page, &mut out);
        let back: StoragePage = crate::wire::Reader::decode(&out.into_bytes()).unwrap();
        assert_eq!((back.entries(), back.limit()), (page.entries(), 4));
    }

    #[test]
    fn a_page_whose_encoded_length_passes_the_cap_is_refused_before_its_entries() {
        let (_, r) = host_with(&["minecraft:stone"]);
        let entry = {
            let mut out = crate::wire::Writer::default();
            crate::wire::Wire::put(&(r[0].clone(), 1u64), &mut out);
            out.into_bytes()
        };
        let encoded = |len: u32, entries: usize| {
            let mut bytes = len.to_le_bytes().to_vec();
            for _ in 0..entries {
                bytes.extend_from_slice(&entry);
            }
            bytes.extend_from_slice(&(MAX_STORAGE_PAGE as u64).to_le_bytes());
            bytes
        };
        let decode = |bytes: &[u8]| {
            crate::wire::Reader::decode::<StoragePage>(bytes).map(|page| page.entries().len())
        };
        assert_eq!(
            decode(&encoded(MAX_STORAGE_PAGE as u32, MAX_STORAGE_PAGE)),
            Ok(MAX_STORAGE_PAGE)
        );
        // Every entry is there, so only the cap can refuse it.
        let past = MAX_STORAGE_PAGE + 1;
        assert_eq!(
            decode(&encoded(past as u32, past)),
            Err(crate::wire::WireError::Length)
        );
        assert_eq!(
            decode(&encoded(u32::MAX, 1)),
            Err(crate::wire::WireError::Length),
            "a hostile length"
        );
    }

    #[test]
    fn a_transfer_moves_billions_in_four_calls() {
        let (mut host, r) = host_with(&["minecraft:cobblestone"]);
        let (from_store, from) = bulk(u64::MAX, &[(&r[0], 5_000_000_000)]);
        let (into_store, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let moved = host.transaction(|host, tx| transfer(host, &from, &into, &r[0], u64::MAX, tx));
        assert_eq!(moved, Ok(5_000_000_000));
        assert_eq!(into_store.held.borrow()[&r[0]], 5_000_000_000);
        // amount and space_for to plan, then the extract (with its amount) and the insert
        // (with its space_for).
        assert_eq!(from_store.calls.get() + into_store.calls.get(), 4);
    }

    #[test]
    fn a_transfer_into_slots_takes_what_fits_and_leaves_the_rest() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        chest(&mut host, [0, 64, 0], &[None, None, None]);
        let into = storage_at(&mut host, [0, 64, 0]);
        let (from_store, from) = bulk(u64::MAX, &[(&r[0], 1000)]);
        let host: &mut dyn ServerHost = &mut host;
        let moved = host.transaction(|host, tx| transfer(host, &from, &into, &r[0], 1000, tx));
        assert_eq!(moved, Ok(192));
        assert_eq!(from_store.held.borrow()[&r[0]], 808);
        let moved = host.transaction(|host, tx| transfer(host, &from, &into, &r[0], 1000, tx));
        assert_eq!(moved, Ok(0), "a full target is not tried");
    }

    #[test]
    fn transfer_matching_moves_only_what_the_filter_takes() {
        let (mut host, r) = host_with(&["minecraft:stone", "minecraft:dirt"]);
        chest(
            &mut host,
            [0, 64, 0],
            &[Some((&r[0], 30)), Some((&r[1], 20)), Some((&r[1], 7))],
        );
        let from = storage_at(&mut host, [0, 64, 0]);
        let (into_store, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let dirt = r[1].clone();
        let moved = host.transaction(|host, tx| {
            transfer_matching(host, &from, &into, |res| *res == dirt, u64::MAX, tx)
        });
        assert_eq!(moved, Ok(27));
        assert_eq!(from.amount(host, &r[0]), Ok(30));
        assert_eq!(into_store.held.borrow().get(&r[0]), None);
    }

    #[test]
    fn transfer_matching_with_host_lets_the_filter_consult_host_state() {
        let (mut host, r) = host_with(&["minecraft:stone", "minecraft:dirt"]);
        chest(
            &mut host,
            [0, 64, 0],
            &[Some((&r[0], 30)), Some((&r[1], 20)), Some((&r[1], 7))],
        );
        let from = storage_at(&mut host, [0, 64, 0]);
        let (into_store, into) = bulk(u64::MAX, &[(&r[1], 5)]);
        let host: &mut dyn ServerHost = &mut host;
        let moved = host.transaction(|host, tx| {
            transfer_matching_with_host(
                host,
                &from,
                &into,
                |host, res| into.amount(host, res).unwrap_or(0) > 0,
                u64::MAX,
                tx,
            )
        });
        assert_eq!(moved, Ok(27));
        assert_eq!(from.amount(host, &r[0]), Ok(30));
        assert_eq!(into_store.held.borrow().get(&r[0]), None);
        assert_eq!(into_store.held.borrow().get(&r[1]), Some(&32));
    }

    struct CursorData {
        held: RefCell<HashMap<ItemResource, u64>>,
        room: u64,
        pages: Cell<u32>,
        panic_after: u32,
        script: Box<dyn Fn(u64, &mut StoragePage, &HashMap<ItemResource, u64>) -> Option<u64>>,
    }
    #[derive(Clone)]
    struct CursorStore(std::rc::Rc<CursorData>);
    impl ItemStorage for CursorStore {
        fn amount(&self, _: &mut dyn ServerHost, r: &ItemResource) -> Result<u64, StorageError> {
            Ok(self.0.held.borrow().get(r).copied().unwrap_or(0))
        }
        fn space_for(&self, _: &mut dyn ServerHost, _: &ItemResource) -> Result<u64, StorageError> {
            Ok(self.0.room - self.0.held.borrow().values().sum::<u64>())
        }
        fn insert(&self, _: &mut dyn ServerHost, _: &Transaction, r: &ItemResource, n: u64) -> u64 {
            let went = n.min(self.0.room - self.0.held.borrow().values().sum::<u64>());
            *self.0.held.borrow_mut().entry(r.clone()).or_default() += went;
            went
        }
        fn extract(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            r: &ItemResource,
            n: u64,
        ) -> u64 {
            let came = n.min(self.0.held.borrow().get(r).copied().unwrap_or(0));
            *self.0.held.borrow_mut().entry(r.clone()).or_default() -= came;
            came
        }
        fn page(
            &self,
            _: &mut dyn ServerHost,
            cursor: u64,
            page: &mut StoragePage,
        ) -> Result<Option<u64>, StorageError> {
            let calls = self.0.pages.get() + 1;
            self.0.pages.set(calls);
            assert!(
                calls <= self.0.panic_after,
                "page called {calls} times, past the guard"
            );
            page.clear();
            Ok((self.0.script)(cursor, page, &self.0.held.borrow()))
        }
    }
    fn cursor_store(
        held: &[(&ItemResource, u64)],
        room: u64,
        panic_after: u32,
        script: impl Fn(u64, &mut StoragePage, &HashMap<ItemResource, u64>) -> Option<u64> + 'static,
    ) -> (CursorStore, Capability<dyn ItemStorage>) {
        let store = CursorStore(std::rc::Rc::new(CursorData {
            held: RefCell::new(held.iter().map(|(r, n)| ((*r).clone(), *n)).collect()),
            room,
            pages: Cell::new(0),
            panic_after,
            script: Box::new(script),
        }));
        let handler = Capability {
            handler: Box::new(store.clone()) as Box<dyn ItemStorage>,
            owner: Some("badmod"),
        };
        (store, handler)
    }

    #[test]
    fn transfer_matching_ends_when_a_cursor_repeats() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        let (from_store, from) = cursor_store(&[(&r[0], 10)], u64::MAX, 2, |at, _, _| Some(at));
        let (_, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let moved = host
            .transaction(|host, tx| transfer_matching(host, &from, &into, |_| true, u64::MAX, tx));
        assert_eq!(
            moved,
            Err(StorageError::Unavailable {
                owner: "badmod".to_owned()
            })
        );
        assert_eq!(from_store.0.pages.get(), 1);
    }

    #[test]
    fn transfer_matching_returns_at_max_before_a_repeated_cursor() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        let stone = r[0].clone();
        let (from_store, from) =
            cursor_store(&[(&r[0], 10)], u64::MAX, 1, move |at, page, held| {
                if at == 0 {
                    page.push(stone.clone(), held.get(&stone).copied().unwrap_or(0));
                    Some(1)
                } else {
                    Some(at)
                }
            });
        let (_, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let moved =
            host.transaction(|host, tx| transfer_matching(host, &from, &into, |_| true, 10, tx));
        assert_eq!(moved, Ok(10));
        assert_eq!(from_store.0.pages.get(), 1);
    }

    #[test]
    fn transfer_matching_ends_when_a_cursor_goes_backwards() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        let (from_store, from) = cursor_store(&[(&r[0], 10)], u64::MAX, 3, |at, _, _| {
            Some(if at == 0 { 1 } else { 0 })
        });
        let (_, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let moved = host
            .transaction(|host, tx| transfer_matching(host, &from, &into, |_| true, u64::MAX, tx));
        assert_eq!(
            moved,
            Err(StorageError::Unavailable {
                owner: "badmod".to_owned()
            })
        );
        assert_eq!(from_store.0.pages.get(), 2);
    }

    #[test]
    fn transfer_matching_ends_past_the_page_cap() {
        let (mut host, _) = host_with(&["minecraft:stone"]);
        let (from_store, from) = cursor_store(&[], u64::MAX, MAX_TRANSFER_PAGES + 1, |at, _, _| {
            Some(at + 1)
        });
        let (_, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let moved = host
            .transaction(|host, tx| transfer_matching(host, &from, &into, |_| true, u64::MAX, tx));
        assert_eq!(
            moved,
            Err(StorageError::Unavailable {
                owner: "badmod".to_owned()
            })
        );
        assert_eq!(from_store.0.pages.get(), MAX_TRANSFER_PAGES);
    }

    #[test]
    fn transfer_matching_with_zero_max_lists_nothing() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        let (from_store, from) = cursor_store(&[(&r[0], 10)], u64::MAX, 0, |_, _, _| None);
        let (_, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let moved =
            host.transaction(|host, tx| transfer_matching(host, &from, &into, |_| true, 0, tx));
        assert_eq!(moved, Ok(0));
        assert_eq!(from_store.0.pages.get(), 0);
    }

    #[test]
    fn transfer_matching_advances_pages_and_restarts_a_second_pass() {
        let (mut host, r) = host_with(&["minecraft:stone", "minecraft:dirt"]);
        let (stone, dirt) = (r[0].clone(), r[1].clone());
        let (from_store, from) = cursor_store(&[(&r[0], 10), (&r[1], 20)], u64::MAX, 7, {
            let (stone, dirt) = (stone.clone(), dirt.clone());
            move |at, page, held| match at {
                0 => {
                    page.push(stone.clone(), held.get(&stone).copied().unwrap_or(0));
                    Some(1)
                }
                1 => {
                    page.push(dirt.clone(), held.get(&dirt).copied().unwrap_or(0));
                    Some(2)
                }
                _ => None,
            }
        });
        let (into_store, into) = bulk(u64::MAX, &[]);
        let host: &mut dyn ServerHost = &mut host;
        let moved = host
            .transaction(|host, tx| transfer_matching(host, &from, &into, |_| true, u64::MAX, tx));
        assert_eq!(moved, Ok(30));
        assert_eq!(from_store.0.held.borrow().values().sum::<u64>(), 0);
        assert_eq!(into_store.held.borrow()[&r[0]], 10);
        assert_eq!(into_store.held.borrow()[&r[1]], 20);
        // Pass one: cursors 0, 1, 2. Pass two restarts at 0, then 1 and 2 again.
        assert_eq!(from_store.0.pages.get(), 6);
    }

    #[test]
    fn transfers_aborted_and_committed_conserve_every_item() {
        let (mut host, r) = host_with(&["minecraft:stone", "minecraft:dirt"]);
        chest(
            &mut host,
            [0, 64, 0],
            &[Some((&r[0], 64)), Some((&r[1], 40)), Some((&r[0], 9))],
        );
        chest(&mut host, [1, 64, 0], &[None, Some((&r[1], 3)), None]);
        let a = storage_at(&mut host, [0, 64, 0]);
        let b = storage_at(&mut host, [1, 64, 0]);
        let host: &mut dyn ServerHost = &mut host;
        let total = |host: &mut dyn ServerHost| {
            r.iter()
                .map(|kind| a.amount(host, kind).unwrap() + b.amount(host, kind).unwrap())
                .sum::<u64>()
        };
        let before = total(host);
        for round in 0..40u64 {
            let (from, to) = if round.is_multiple_of(2) {
                (&a, &b)
            } else {
                (&b, &a)
            };
            let kind = &r[(round % 3 % 2) as usize];
            let result: Result<u64, StorageError> = host.transaction(|host, tx| {
                let moved = transfer(host, from, to, kind, round + 1, tx)?;
                // Every third round aborts after it wrote.
                if round.is_multiple_of(3) {
                    return Err(StorageError::ZeroPage);
                }
                Ok(moved)
            });
            assert_eq!(result.is_err(), round.is_multiple_of(3));
            assert_eq!(total(host), before, "round {round}");
        }
    }

    #[test]
    fn a_resource_keys_a_map_by_item_damage_and_components() {
        let (host, r) = host_with(&["minecraft:stone", "minecraft:dirt"]);
        let stone = host
            .item_key(&Identifier::parse("minecraft:stone").unwrap())
            .unwrap();
        let state = std::hash::RandomState::new();
        let hash_with = |resource: &ItemResource| state.hash_one(resource);
        // Equal stacks of different counts are one kind, and hash alike.
        let many = ItemResource::of(&ItemStack::new(stone, 64).unwrap());
        assert_eq!(many, r[0]);
        assert_eq!(hash_with(&many), hash_with(&r[0]));
        // Damage and a component patch each make another kind.
        let mut worn = ItemStack::new(stone, 9).unwrap();
        worn.set_damage(3);
        let mut named = ItemStack::new(stone, 1).unwrap();
        named
            .set_components(
                [(
                    "minecraft:custom_data".into(),
                    Tag::Compound([("bench".into(), Tag::Int(1))].into()),
                )]
                .into(),
            )
            .unwrap();
        let named = ItemResource::of(&named);
        assert_ne!(named, r[0]);
        let mut counts: HashMap<ItemResource, u64> = HashMap::new();
        for resource in [
            &r[0],
            &r[1],
            &ItemResource::of(&worn),
            &named,
            &many,
            &named,
        ] {
            *counts.entry(resource.clone()).or_default() += 1;
        }
        assert_eq!(counts.len(), 4);
        assert_eq!(counts[&r[0]], 2, "stone of any count is one key");
        assert_eq!(counts[&named], 2, "the patch keys its own entry");
    }

    /// A bundle's slot handler by its documented port contract: slot 0 is the shared
    /// insertion port, its capacity is the room left for a kind, and only the front
    /// stack comes out.
    struct BundlePort {
        contents: RefCell<Vec<(ItemResource, u32)>>,
        room: Cell<u32>,
    }
    impl ResourceHandler<ItemResource> for BundlePort {
        fn size(&self, _: &mut dyn ServerHost) -> usize {
            self.contents.borrow().len().max(1)
        }
        fn resource(&self, _: &mut dyn ServerHost, index: usize) -> Option<ItemResource> {
            self.contents.borrow().get(index).map(|(r, _)| r.clone())
        }
        fn amount(&self, _: &mut dyn ServerHost, index: usize) -> u32 {
            self.contents.borrow().get(index).map_or(0, |(_, n)| *n)
        }
        fn capacity(&self, _: &mut dyn ServerHost, index: usize, _: &ItemResource) -> u32 {
            if index == 0 { self.room.get() } else { 0 }
        }
        fn insert(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            index: usize,
            resource: &ItemResource,
            amount: u32,
        ) -> u32 {
            if index != 0 {
                return 0;
            }
            let went = amount.min(self.room.get());
            self.room.set(self.room.get() - went);
            let mut contents = self.contents.borrow_mut();
            match contents.first_mut() {
                Some((held, n)) if held == resource => *n += went,
                _ => contents.insert(0, (resource.clone(), went)),
            }
            went
        }
        fn extract(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            index: usize,
            resource: &ItemResource,
            amount: u32,
        ) -> u32 {
            let mut contents = self.contents.borrow_mut();
            match contents.first_mut() {
                Some((held, n)) if index == 0 && held == resource => {
                    let came = amount.min(*n);
                    *n -= came;
                    came
                }
                _ => 0,
            }
        }
    }

    #[test]
    fn a_bundle_answers_by_kind_through_its_insertion_port() {
        let (mut host, r) = host_with(&["minecraft:ender_pearl", "minecraft:arrow"]);
        let (pearl, arrow) = (&r[0], &r[1]);
        let bundle = |contents: Vec<(ItemResource, u32)>, room: u32| Capability {
            handler: Box::new(Slots::bundle(Capability {
                handler: Box::new(BundlePort {
                    contents: RefCell::new(contents),
                    room: Cell::new(room),
                }) as Box<dyn ResourceHandler<ItemResource>>,
                owner: None,
            })) as Box<dyn ItemStorage>,
            owner: None,
        };
        // Mixed kinds: 2 arrows in front, room for 15 pearls by weight.
        let mixed = bundle(vec![(arrow.clone(), 2)], 15);
        let host_dyn: &mut dyn ServerHost = &mut host;
        assert_eq!(mixed.space_for(host_dyn, pearl), Ok(15));
        let went = host_dyn.transaction(|host, tx| Ok::<_, ()>(mixed.insert(host, tx, pearl, 3)));
        assert_eq!(went, Ok(3), "a different kind goes in through slot 0");
        assert_eq!(mixed.amount(host_dyn, pearl), Ok(3));
        assert_eq!(mixed.amount(host_dyn, arrow), Ok(2));
        // Only the front stack comes out.
        let came = host_dyn.transaction(|host, tx| Ok::<_, ()>(mixed.extract(host, tx, arrow, 2)));
        assert_eq!(came, Ok(0));
        let came = host_dyn.transaction(|host, tx| Ok::<_, ()>(mixed.extract(host, tx, pearl, 2)));
        assert_eq!(came, Ok(2));
        // Same kind: capacity is already the room left, not a total to subtract
        // the 15 held pearls from again.
        let almost = bundle(vec![(pearl.clone(), 15)], 1);
        assert_eq!(almost.space_for(host_dyn, pearl), Ok(1));
        let went = host_dyn.transaction(|host, tx| Ok::<_, ()>(almost.insert(host, tx, pearl, 3)));
        assert_eq!(went, Ok(1));
        assert_eq!(almost.amount(host_dyn, pearl), Ok(16));
    }

    /// A slot handler answering one more than it was asked, either way.
    struct Overanswers(Option<ItemResource>);
    impl ResourceHandler<ItemResource> for Overanswers {
        fn size(&self, _: &mut dyn ServerHost) -> usize {
            1
        }
        fn resource(&self, _: &mut dyn ServerHost, _: usize) -> Option<ItemResource> {
            self.0.clone()
        }
        fn amount(&self, _: &mut dyn ServerHost, _: usize) -> u32 {
            if self.0.is_some() { 64 } else { 0 }
        }
        fn capacity(&self, _: &mut dyn ServerHost, _: usize, _: &ItemResource) -> u32 {
            64
        }
        fn insert(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            _: usize,
            _: &ItemResource,
            amount: u32,
        ) -> u32 {
            amount + 1
        }
        fn extract(
            &self,
            _: &mut dyn ServerHost,
            _: &Transaction,
            _: usize,
            _: &ItemResource,
            amount: u32,
        ) -> u32 {
            amount + 1
        }
    }

    #[test]
    fn a_wrapped_handler_overanswering_aborts_the_transfer() {
        let (mut host, r) = host_with(&["minecraft:stone"]);
        let wrapped = |held: Option<ItemResource>| Capability {
            handler: Box::new(Slots::plain(Capability {
                handler: Box::new(Overanswers(held)) as Box<dyn ResourceHandler<ItemResource>>,
                owner: Some("overmod"),
            })) as Box<dyn ItemStorage>,
            owner: Some("overmod"),
        };
        let empty = wrapped(None);
        let full = wrapped(Some(r[0].clone()));
        let (_, from) = bulk(u64::MAX, &[(&r[0], 100)]);
        let host: &mut dyn ServerHost = &mut host;
        // The excess is handed back, not capped, either way.
        let went = host.transaction(|host, tx| Ok::<_, ()>(empty.insert(host, tx, &r[0], 10)));
        assert_eq!(went, Ok(11));
        let came = host.transaction(|host, tx| Ok::<_, ()>(full.extract(host, tx, &r[0], 10)));
        assert_eq!(came, Ok(11));
        let port = Capability {
            handler: Box::new(Slots::bundle(Capability {
                handler: Box::new(Overanswers(None)) as Box<dyn ResourceHandler<ItemResource>>,
                owner: Some("overmod"),
            })) as Box<dyn ItemStorage>,
            owner: Some("overmod"),
        };
        let went = host.transaction(|host, tx| Ok::<_, ()>(port.insert(host, tx, &r[0], 10)));
        assert_eq!(went, Ok(11), "the bundle port overanswers the same way");
        let moved = host.transaction(|host, tx| transfer(host, &from, &empty, &r[0], 10, tx));
        assert_eq!(
            moved,
            Err(StorageError::Overanswered {
                owner: "overmod".to_owned()
            })
        );
    }

    #[test]
    fn item_storage_covers_shulker_boxes_and_not_bundles_or_plain_items() {
        let (mut host, _) = host_with(&[
            "minecraft:shulker_box",
            "minecraft:red_shulker_box",
            "minecraft:bundle",
            "minecraft:stone",
        ]);
        let key =
            |host: &FakeHost, id: &str| host.item_key(&Identifier::parse(id).unwrap()).unwrap();
        assert!(ITEM_STORAGE.covers(&host, key(&host, "minecraft:shulker_box")));
        assert!(ITEM_STORAGE.covers(&host, key(&host, "minecraft:red_shulker_box")));
        assert!(!ITEM_STORAGE.covers(&host, key(&host, "minecraft:bundle")));
        assert!(!ITEM_STORAGE.covers(&host, key(&host, "minecraft:stone")));
        host.registries.item_slots("minecraft:shulker_box", 27);
        let shulker = key(&host, "minecraft:shulker_box");
        let stone = key(&host, "minecraft:stone");
        let player = host.join(1, 1);
        player.slots.insert(0, ItemStack::new(shulker, 1).unwrap());
        let hand = ItemPlace::PlayerHand {
            player: 1,
            hand: Hand::Main,
        };
        {
            let host: &mut dyn ServerHost = &mut host;
            assert!(hand.capability(host, &ITEM_STORAGE).is_some());
        }
        host.players
            .get_mut(1)
            .unwrap()
            .slots
            .insert(0, ItemStack::new(stone, 1).unwrap());
        let host: &mut dyn ServerHost = &mut host;
        assert!(hand.capability(host, &ITEM_STORAGE).is_none());
    }
}
