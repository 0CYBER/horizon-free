//! Per-tick entity snapshots ([`EntityState`]) and reusable snapshot buffer ([`States`]).
use super::*;

/// The attribute instances of `now` that differ from what `sent` held (an
/// instance is never removed: one that disappears is left as it was sent).
pub fn changed_attributes(
    now: &[AttributeSnapshot],
    sent: &[AttributeSnapshot],
) -> Vec<AttributeSnapshot> {
    now.iter()
        .filter(|a| {
            sent.iter()
                .find(|b| b.attribute == a.attribute)
                .is_none_or(|b| b != *a)
        })
        .cloned()
        .collect()
}

impl EntityState {
    pub(super) fn reset_fields(&mut self, id: i32, uuid: u128, kind: &str) {
        self.id = id;
        self.uuid = uuid;
        self.kind.clear();
        self.kind.push_str(kind);
        self.position = [0.0; 3];
        (self.yaw, self.pitch, self.head_yaw) = (0.0, 0.0, 0.0);
        self.on_ground = false;
        self.velocity = [0.0; 3];
        self.acceleration_power = None;
        self.minecart_steps = None;
        self.data = 0;
        self.forced_meta = [0; 4];
        self.precise = false;
        self.vertical_collision = false;
        self.horizontal_collision = false;
        self.needs_sync = false;
        self.sync_position = false;
        self.stepped = false;
        self.idle = false;
        self.bare = false;
        self.leash = None;
        self.spectator = false;
        self.watching = false;
        self.hidden = None;
        self.tracking_range = None;
        self.general = false;
    }

    /// The entity `id` of type `kind` as a fresh state has it: at the origin,
    /// at rest, with no data, equipment or attributes. Keeps the allocations
    /// of the strings and vectors it held.
    pub fn reset(&mut self, id: i32, uuid: u128, kind: &str) {
        self.reset_fields(id, uuid, kind);
        self.meta.clear();
        self.defaults.clear();
        self.equipment.clear();
        self.attributes.clear();
    }

    /// Reset a state whose equipment and attributes will be overwritten in place.
    /// Their existing entries stay alive so their nested allocations can be reused.
    pub(crate) fn reset_reusing_equipment_and_attributes(
        &mut self,
        id: i32,
        uuid: u128,
        kind: &str,
    ) {
        self.reset_fields(id, uuid, kind);
        self.meta.clear();
        self.defaults.clear();
    }
}

/// Lists and tables with room for this many entities or fewer keep it.
pub(in super::super) const KEPT_ROOM: usize = 4096;
/// The ticks a crowd must have been gone before its room is given back.
pub(in super::super) const ROOM_WAIT: u32 = 200;

impl Slack {
    /// One tick with `used` entities in room for `room`: whether to give it back now.
    pub(super) fn due(&mut self, used: usize, room: usize) -> bool {
        if room <= KEPT_ROOM || used > room / 4 {
            self.0 = 0;
            return false;
        }
        self.0 += 1;
        if self.0 < ROOM_WAIT {
            return false;
        }
        self.0 = 0;
        true
    }
}

impl States {
    /// Start a new tick's states.
    pub fn clear(&mut self) {
        self.drops.next_tick();
        if self.slack.due(self.len, self.list.len()) {
            self.shrink_to_fit();
        }
        self.len = 0;
    }
    /// The next entity's state, reset (`EntityState::reset`).
    pub fn add(&mut self, id: i32, uuid: u128, kind: &str) -> &mut EntityState {
        if self.len == self.list.len() {
            self.list.push(EntityState::default());
        }
        if self.len == self.resolved.len() {
            self.resolved.push(None);
        }
        let e = &mut self.list[self.len];
        self.len += 1;
        e.reset(id, uuid, kind);
        e
    }
    pub fn push(&mut self, e: EntityState) {
        match self.list.get_mut(self.len) {
            Some(slot) => *slot = e,
            None => self.list.push(e),
        }
        if self.len == self.resolved.len() {
            self.resolved.push(None);
        } else {
            // A pushed state's UUID is not one `resolve_uuids` resolved.
            self.resolved[self.len] = None;
        }
        self.len += 1;
    }
    /// Sets each non-bare state's `uuid` to `resolve(id)`, reusing the UUID the
    /// slot's previous occupant resolved when it was the same entity id.
    pub fn resolve_uuids(&mut self, mut resolve: impl FnMut(u32) -> u128) {
        for (slot, e) in self.list[..self.len].iter_mut().enumerate() {
            if e.bare {
                continue;
            }
            if let Some((id, uuid)) = self.resolved.get(slot).copied().flatten()
                && id == e.id
            {
                e.uuid = uuid;
                continue;
            }
            e.uuid = resolve(e.id as u32);
            if let Some(entry) = self.resolved.get_mut(slot) {
                *entry = Some((e.id, e.uuid));
            }
        }
    }
    /// Drops the states past this tick's, which are kept for the next ones to be written over:
    /// after a larger view they are the entities that left with it (#19332).
    pub fn shrink_to_fit(&mut self) {
        self.drops = Default::default();
        self.list.truncate(self.len);
        self.list.shrink_to_fit();
        self.resolved.truncate(self.len);
        self.resolved.shrink_to_fit();
    }
    pub fn as_slice(&self) -> &[EntityState] {
        &self.list[..self.len]
    }
    pub fn as_mut_slice(&mut self) -> &mut [EntityState] {
        // A caller may replace the stack in any exported drop's metadata.
        self.drops.forget_exported();
        &mut self.list[..self.len]
    }
}

impl Extend<EntityState> for States {
    fn extend<I: IntoIterator<Item = EntityState>>(&mut self, states: I) {
        for e in states {
            self.push(e);
        }
    }
}
