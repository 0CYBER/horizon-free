//! `entity_set_disguise`: every client is shown an entity as another type. The entity itself is
//! untouched; only the state the tracker reads is rewritten, so the spawn packet, the data and
//! the changes that follow all agree.
use super::Hub;
use crate::lan::entity::EntityState;
use std::sync::Arc;

/// How many entity data entries every type shares (`Entity`'s own: flags, air, custom name and
/// its visibility, silent, no gravity, pose, ticks frozen). A type's own entries start after.
const SHARED_ENTRIES: u8 = 8;

/// `e` as the type `kind`: its type's entries, attributes, equipment and spawn data are those of
/// the real type, which `kind` cannot read.
pub(super) fn as_kind(e: &EntityState, kind: &str) -> EntityState {
    let mut d = e.clone();
    d.kind.clear();
    d.kind.push_str(kind);
    d.meta.retain(|m| m.0 < SHARED_ENTRIES);
    d.defaults.retain(|m| m.0 < SHARED_ENTRIES);
    d.forced_meta = [d.forced_meta[0] & ((1 << SHARED_ENTRIES) - 1), 0, 0, 0];
    d.data = 0;
    d.attributes.clear();
    d.equipment.clear();
    d.acceleration_power = None;
    d.minecart_steps = None;
    d.stepped = false;
    d
}

/// The marked uuids of `dirty` that none of `entities` has: entities of another dimension, which
/// keep their mark until that dimension's pass.
/// A mark is dropped after [`MARK_TICKS`], so one whose entity is gone from every dimension does
/// not stay queued for good.
pub(super) fn not_in(
    dirty: &[(u128, u64)],
    entities: &[&EntityState],
    now: u64,
) -> Vec<(u128, u64)> {
    dirty
        .iter()
        .copied()
        .filter(|&(u, at)| {
            now.saturating_sub(at) < MARK_TICKS && !entities.iter().any(|e| e.uuid == u)
        })
        .collect()
}

/// How long a mark waits for the dimension its entity is in (ticks).
const MARK_TICKS: u64 = 100;

impl Hub {
    /// Shows the entity `uuid` as the type `kind` (its registry id), or as itself with `None`;
    /// whether that changed. The clients that track it are sent it again on the next pass.
    pub fn set_disguise(&mut self, uuid: u128, kind: Option<&str>) -> bool {
        let changed = match kind {
            Some(kind) => {
                if self.disguises.get(&uuid).is_some_and(|k| &**k == kind) {
                    return false;
                }
                self.disguises.insert(uuid, Arc::from(kind));
                self.was_disguised
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(uuid);
                true
            }
            None => self.disguises.remove(&uuid).is_some(),
        };
        if changed && !self.disguise_dirty.iter().any(|d| d.0 == uuid) {
            self.disguise_dirty.push((uuid, self.ticks));
        }
        changed
    }

    /// Whether the entity `uuid`'s disguise changed and its clients have not been sent it again.
    pub fn disguise_repair_pending(&self, uuid: u128) -> bool {
        self.disguise_dirty.iter().any(|d| d.0 == uuid)
    }

    /// The type a mod shows the entity `uuid` as.
    pub fn disguise_of(&self, uuid: u128) -> Option<&str> {
        self.disguises.get(&uuid).map(|k| &**k)
    }

    /// Whether `kind` is an entity type the clients know (a vanilla one), so it can be shown.
    pub fn entity_type_known(&mut self, kind: &str) -> bool {
        super::entity_type(&mut self.entity_types, &self.sync, kind).is_some()
    }

    /// The disguised copies of those of `states` a mod disguised; none while no entity is.
    pub(super) fn disguised_states<'a>(
        &self,
        states: impl Iterator<Item = &'a EntityState>,
    ) -> Vec<EntityState> {
        if self.disguises.is_empty() {
            return Vec::new();
        }
        states
            .filter_map(|e| Some(as_kind(e, self.disguises.get(&e.uuid)?)))
            .collect()
    }

    /// `states` with the disguises applied, for those a mod disguised.
    pub(super) fn disguise_all(&self, states: &mut [EntityState]) {
        for e in states {
            if let Some(kind) = self.disguises.get(&e.uuid) {
                *e = as_kind(e, kind);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::entity_data::{Value, serializer};

    /// The entries of the real type, its attributes and equipment are not carried over; the
    /// shared ones are.
    #[test]
    fn a_disguised_state_keeps_only_the_shared_entries() {
        let mut e = EntityState::default();
        e.reset(5, 9, "minecraft:zombie");
        e.meta.push((0, serializer::BYTE, Value::Byte(2)));
        e.meta
            .push((2, serializer::OPTIONAL_COMPONENT, Value::OptText(None)));
        e.meta.push((16, serializer::BOOLEAN, Value::Bool(true)));
        e.defaults.push((8, serializer::FLOAT, Value::Float(1.0)));
        e.forced_meta = [(1 << 3) | (1 << 9), 1, 0, 0];
        e.data = 4;
        e.stepped = true;
        let pig = as_kind(&e, "minecraft:pig");
        assert_eq!(pig.kind, "minecraft:pig");
        assert_eq!((pig.id, pig.uuid), (5, 9));
        assert_eq!(pig.meta.iter().map(|m| m.0).collect::<Vec<_>>(), [0, 2]);
        assert!(pig.defaults.is_empty());
        assert_eq!(pig.forced_meta, [1 << 3, 0, 0, 0]);
        assert_eq!((pig.data, pig.stepped), (0, false));
        assert_eq!(e.kind, "minecraft:zombie", "the real state is untouched");
    }
}
