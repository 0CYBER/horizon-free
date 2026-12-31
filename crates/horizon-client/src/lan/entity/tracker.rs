//! Per-client tracked entity set ([`Tracker`]) and tracking lifecycle events.
use super::*;

/// Where the ids of a client's fake entities start: far above any id the level hands out.
pub const CLIENT_ENTITY_BASE: i32 = 1 << 30;
/// The most fake entities one client may hold.
pub const CLIENT_ENTITY_MAX: usize = 4096;
/// The most entities hidden from one client between two of its sweeps that drop only their own cells
/// (`Tracker::hide_added`); past it every cell is dropped.
pub(super) const HIDE_ADDED_MAX: usize = 1024;

impl Tracker {
    /// Keeps `values` over the data the game sends this client for the entity `uuid`, or lets go
    /// of them (`None`). Whether this client had values kept for it.
    pub fn watch_entity_data(&mut self, uuid: u128, values: Option<Vec<(u8, i32, Value)>>) -> bool {
        match values {
            Some(values) => self.watches.insert(uuid, values).is_some(),
            None => self.watches.remove(&uuid).is_some(),
        }
    }
    /// A new id for a fake entity of this client, or none while it holds the most it may.
    pub fn client_entity_add(&mut self) -> Option<i32> {
        if self.client_entities.len() >= CLIENT_ENTITY_MAX {
            return None;
        }
        loop {
            let id = CLIENT_ENTITY_BASE + (self.client_entity_next & ((1 << 29) - 1)) as i32;
            self.client_entity_next = self.client_entity_next.wrapping_add(1);
            if self.client_entities.insert(id) {
                return Some(id);
            }
        }
    }
    /// Whether this client holds the fake entity `id`.
    pub fn client_entity_held(&self, id: i32) -> bool {
        self.client_entities.contains(&id)
    }
    /// Forgets the fake entity `id`; whether this client held it.
    pub fn client_entity_drop(&mut self, id: i32) -> bool {
        self.client_entities.remove(&id)
    }
    /// Sets the node-hidden players this client's player may see; true when that changed.
    pub fn set_sees_hidden(&mut self, players: crate::fast_hash::FxHashSet<u128>) -> bool {
        let changed = *self.sees_hidden != players;
        if changed {
            self.sees_hidden = Arc::new(players);
        }
        changed
    }
    /// The set itself: another one whenever it changed.
    pub(in super::super) fn node_grants(&self) -> &Arc<crate::fast_hash::FxHashSet<u128>> {
        &self.sees_hidden
    }
    /// `uuid` is hidden by another node than the one its place in the set was granted for.
    pub(in super::super) fn forget_node_grant(&mut self, uuid: u128) {
        if self.sees_hidden.contains(&uuid) {
            Arc::make_mut(&mut self.sees_hidden).remove(&uuid);
        }
    }
    /// Whether this client's player may see `uuid`, a player hidden by a permission node.
    pub fn sees_hidden(&self, uuid: u128) -> bool {
        self.sees_hidden.contains(&uuid)
    }
    /// Hides the entity `uuid` from this client (`false`: it already was), or shows it
    /// again (`false`: it was not hidden). The next sweep pairs or unpairs it.
    pub fn set_entity_hidden(&mut self, uuid: u128, hidden: bool) -> bool {
        if hidden {
            let added = self.hidden.insert(uuid);
            if added {
                self.note_hidden(uuid);
            }
            added
        } else {
            self.hidden.remove(&uuid)
        }
    }
    /// Notes `uuid` as hidden since the last sweep; past [`HIDE_ADDED_MAX`] of them
    /// (a cap that hides thousands at once, a client that is not swept) every cell is dropped instead.
    pub(super) fn note_hidden(&mut self, uuid: u128) {
        if self.verified.is_empty() {
            return;
        }
        if self.hide_added.len() >= HIDE_ADDED_MAX {
            self.verified.clear();
            self.hide_added.clear();
        } else {
            self.hide_added.push(uuid);
        }
    }
    /// Whether a native mod hid the entity `uuid` from this client.
    pub fn entity_hidden(&self, uuid: u128) -> bool {
        self.hidden.contains(&uuid)
    }
    /// The bytes of its tables, from their capacities.
    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.seen.capacity() * (size_of::<(i32, Arc<Tracked>)>() + 1)
            + self.pending_general_snapshots.capacity() * (size_of::<u32>() + 1)
            + self.events.capacity() * size_of::<TrackEvent>()
    }
    pub fn is_tracking(&self, id: i32) -> bool {
        self.seen.contains_key(&id)
    }
    pub fn ids(&self) -> Vec<i32> {
        self.seen.keys().copied().collect()
    }
    /// Stop tracking everything without a packet: the caller removes them
    /// from the client.
    pub fn clear(&mut self) {
        self.verified.clear();
        self.hide_added.clear();
        self.held_moves.clear();
        self.held_latest.clear();
        self.pending_general_snapshots.clear();
        let events = &mut self.events;
        events.extend(self.seen.drain().map(|(entity, tracked)| TrackEvent {
            start: false,
            entity,
            tracked,
        }));
    }
    /// The network id of the tracked entity `uuid`, when this client has it.
    pub fn id_of(&self, uuid: u128) -> Option<i32> {
        self.seen
            .iter()
            .find(|(_, t)| t.uuid == uuid)
            .map(|(id, _)| *id)
    }

    /// Stop tracking `id` without a packet: the caller removes it from the
    /// client, and the next tick pairs it again if it is still in range.
    pub fn forget(&mut self, id: i32) -> bool {
        let Some(tracked) = self.seen.remove(&id) else {
            return false;
        };
        self.verified.clear();
        self.held_moves.remove(&id);
        super::super::hub::mob_flow::forget(&mut self.held_latest, id);
        self.pending_general_snapshots.remove(&(id as u32));
        self.events.push(TrackEvent {
            start: false,
            entity: id,
            tracked,
        });
        true
    }
    pub fn len(&self) -> usize {
        self.seen.len()
    }
    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
    /// Whether [`Self::take_events`] has any starts or stops to give.
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }
    /// The starts and stops since the last call, in order.
    pub fn take_events(&mut self) -> Vec<TrackEvent> {
        std::mem::take(&mut self.events)
    }
}
