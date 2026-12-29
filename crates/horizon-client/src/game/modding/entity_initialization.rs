//! `entity_constructing` (`EntityEvent.EntityConstructing`): vanilla's `Entity.<init>`, once per
//! entity on the side that makes it. Horizon has no one constructor, so the hook is told where
//! each kind of entity starts: a spawned mob (`spawn_mob`), an entity read from disk or a
//! summon's NBT (`remember_uuid`, before its saved attachments are read), every other new
//! entity in the join pass just before `entity_join_level`, a LAN guest's player as it is
//! loaded or respawned, and on a client of a server the entities and players the server adds.
//! The first attachment access of an entity not yet told tells it first, so no mod reads an
//! attachment before the listeners have set it.

use super::Game;
use mod_api::Holder;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
#[path = "entity_initialization/tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct EntityInitialization {
    /// The object holders already told (entity IDs and separate player UUIDs). An entity is forgotten when it leaves the world (`forget_entity`:
    /// death, a chunk unloading), so the next one made from its data is
    /// told again, as vanilla constructs a new entity for each of those.
    initialized: HashSet<Holder>,
    /// Each LAN guest's connection when its player was last told: a new connection is a new
    /// `ServerPlayer`.
    players: HashMap<u128, u32>,
    /// The holder being told now: its attachments are reachable before it is in the level.
    pub(super) active: Option<Holder>,
    /// The network id and packet type of the client entity whose AddEntity
    /// dispatch is running: construction callbacks resolve that handle to
    /// the packet type before the entity is tracked (or over the stale
    /// occupant an id reuse replaces). Cleared when the dispatch ends.
    pub(super) constructing_kind: Option<(u32, String)>,
}

impl Game<'_> {
    /// Tell the listeners about a new entity of type `kind`, unless it was already told. Marked
    /// before the dispatch, so a listener's own attachment access doesn't tell it again.
    pub(super) fn initialize_entity(&mut self, holder: Holder, kind: &str) {
        if !mod_api::__private::listened(mod_api::HookId::EntityConstructing) {
            return;
        }
        if !matches!(holder, Holder::Entity(_) | Holder::Player(_)) {
            return;
        }
        if !self.entity_initialization.initialized.insert(holder) {
            return;
        }
        let previous = self.entity_initialization.active.replace(holder);
        // A listener that panics unwinds through here: the holder it was told about stops
        // being the active one either way, so later attachment access is not misrouted.
        let told = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.native_entity_constructing(holder, kind);
        }));
        self.entity_initialization.active = previous;
        if let Err(panic) = told {
            std::panic::resume_unwind(panic);
        }
        // Listener stores skip binding while their holder is being constructed.
        // A resident part has no separate join callback, so finish its binding
        // here even when construction was triggered by an inspection.
        if self.native_authoritative()
            && let Holder::Entity(id) = holder
            && self
                .entity_attachments
                .get(&id)
                .is_some_and(|map| map.has_index_entries())
            && let Err(error) = self.bind_resident_entity_attachments(id)
        {
            log::warn!("constructor attachment binding failed for entity {id}: {error:?}");
        }
    }

    /// `initialize_entity` for a holder whose attachments are about to be read, its type
    /// looked up: an entity that started on a path that doesn't tell (one made and touched
    /// within a pass, before the join pass) is told before the read.
    pub(super) fn initialize_entity_on_access(&mut self, holder: Holder) {
        if !mod_api::__private::listened(mod_api::HookId::EntityConstructing) {
            return;
        }
        match holder {
            Holder::Entity(id) => {
                let Some(kind) = self
                    .entity(id)
                    .and_then(|entity| self.entity_kind(entity).map(|kind| kind.id(self)))
                else {
                    return;
                };
                self.initialize_entity(holder, &kind);
            }
            Holder::Player(_) => self.initialize_entity(holder, "minecraft:player"),
            _ => {}
        }
    }

    pub(super) fn forget_entity_initialization(&mut self, holder: Holder) {
        if let Holder::Entity(id) = holder
            && let Some(mob) = self.mobs.iter_mut().find(|mob| mob.id == id)
        {
            mob.accepted_hit = None;
        }
        self.entity_initialization.initialized.remove(&holder);
    }

    /// Forget destroyed objects in this level before its UUID metadata is pruned.
    /// The supplied set includes reachable off-level objects. Other levels and
    /// player lifetimes are owned by their own cleanup boundaries.
    pub(super) fn prune_entity_initializations(&mut self, retained: &HashSet<u32>) {
        self.entity_initialization
            .initialized
            .retain(|holder| match holder {
                Holder::Entity(id) => !self.persist.uuids.contains_key(id) || retained.contains(id),
                _ => true,
            });
    }

    /// A LAN guest's player, its file just read for connection `conn`: told once per
    /// connection (`PlayerList.placeNewPlayer` constructs the `ServerPlayer`, then
    /// `loadPlayerData` reads its file).
    pub(super) fn initialize_server_player(&mut self, uuid: u128, conn: u32) {
        if self.entity_initialization.players.insert(uuid, conn) != Some(conn) {
            self.forget_entity_initialization(Holder::Player(uuid));
        }
        self.initialize_guest_player_under_data(uuid, conn);
    }

    /// `PlayerList.respawn`: the guest gets a new `ServerPlayer`, told again, and the data it
    /// keeps (`copy_on_death`, already in place) is restored over it.
    pub(super) fn reinitialize_server_player(&mut self, uuid: u128, conn: u32) {
        self.forget_entity_initialization(Holder::Player(uuid));
        self.initialize_guest_player_under_data(uuid, conn);
    }

    /// Tell a guest's player whose attachments already hold its data, then read that data
    /// back over what the listeners set: the end state of vanilla's order, where the player is
    /// constructed before its data is read (`Entity.load`, `restoreFrom`).
    fn initialize_guest_player_under_data(&mut self, uuid: u128, conn: u32) {
        if !mod_api::__private::listened(mod_api::HookId::EntityConstructing) {
            return;
        }
        let data = self
            .lan
            .as_mut()
            .and_then(|host| host.hub.guests.attachments_mut(conn))
            .map(|attachments| attachments.to_nbt());
        self.initialize_entity(Holder::Player(uuid), "minecraft:player");
        if let Some(data) = data
            && let Some(attachments) = self
                .lan
                .as_mut()
                .and_then(|host| host.hub.guests.attachments_mut(conn))
        {
            attachments.read_saved_over(data);
        }
    }
}

/// Explicit ownership passed alongside one travelling object's NBT, never encoded in NBT.
/// Not Clone: a transfer cannot install the same runtime state twice.
#[derive(Debug)]
pub(super) struct TransferredEntityState {
    custom: Option<std::sync::Arc<horizon_core::nbt::SavedTag>>,
    attachments: Option<horizon_mod_runtime::attachments::Attachments>,
    initialized: bool,
    /// Kept out of the saves by `entity_set_saved`: the arrival is too.
    unsaved: bool,
    accepted_hit: Option<std::sync::Arc<horizon_client::health::AcceptedHit>>,
    died: bool,
    /// The source id whose attachment map a transaction open at the take kept: the
    /// arrival moves that keeping to the new id.
    journaled: Option<u32>,
    /// Filled by an abort that comes before the arrival: the contents the arrival puts back.
    rollback: Option<super::transactions::ArrivalRollback>,
}

impl TransferredEntityState {
    /// Whether `entity_set_saved(_, false)` kept this entity out of world saves.
    pub(in crate::game) fn is_unsaved(&self) -> bool {
        self.unsaved
    }

    /// Move the single accepted-hit owner onto a reconstructed living body.
    pub(in crate::game) fn restore_mob(&mut self, mob: &mut horizon_client::mobs::Mob) {
        if mob.health > 0.0 {
            self.died = false;
        }
        if let Some(hit) = self.accepted_hit.take() {
            mob.last_damage = hit.committed;
            mob.accepted_hit = Some(hit);
        }
    }
}

impl Game<'_> {
    /// Consume the source object's state before forgetting its persistence metadata.
    /// Retiring the publisher immediately makes retained query write tokens stale.
    /// Inside a transaction the take is journaled: the map's writes in the action roll back
    /// wherever the map is, and the source level's index keeps its rows until the root closes
    /// (`defer_departure`). Travel itself is not undone, so the map stays with the entity.
    pub(super) fn take_transferred_entity_state(&mut self, id: u32) -> TransferredEntityState {
        let journaled = (!self.transactions.is_empty()).then(|| {
            self.journal_attachments(Holder::Entity(id));
            id
        });
        let rollback = journaled.map(|id| self.journal_in_flight(id));
        let mut attachments = self.entity_attachments.remove(&id);
        if journaled.is_some() {
            self.defer_departure(id, attachments.as_mut());
        } else if let Some(map) = &mut attachments {
            map.unbind_index();
        }
        let accepted_hit = self
            .mob_object_mut(id)
            .and_then(|mob| mob.accepted_hit.take());
        let died = self.died.remove(&id);
        let unsaved = self.persist.unsaved.remove(&id);
        TransferredEntityState {
            custom: self.persist.custom.remove(&id),
            attachments,
            unsaved,
            accepted_hit,
            died,
            journaled,
            rollback,
            initialized: self
                .entity_initialization
                .initialized
                .remove(&Holder::Entity(id)),
        }
    }

    /// Install before `remember_uuid`: the destination is the same logical entity,
    /// so neither construction nor the saved overlay may replace its runtime values.
    pub(super) fn adopt_transferred_entity_state(
        &mut self,
        id: u32,
        state: TransferredEntityState,
    ) {
        self.journal_arrival(id);
        if let Some(data) = state.custom {
            self.persist.custom.insert(id, data);
        }
        if let Some(source) = state.journaled {
            self.journal_travel(source, id);
        }
        if state.died {
            self.died.insert(id);
        }
        if state.unsaved {
            self.persist.unsaved.insert(id);
        }
        // Even an empty map marks this as runtime state for `remember_uuid`.
        let mut map = state.attachments.unwrap_or_default();
        // 🤖 Agent: an action that took this entity and was rolled back before it arrived left
        // the contents it first found here: the arrival carries those, not the action's writes.
        if let Some(kept) = state.rollback.and_then(|slot| {
            slot.lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
        }) {
            map.replace_contents(kept);
        }
        self.entity_attachments.insert(id, map);
        if state.initialized {
            self.entity_initialization
                .initialized
                .insert(Holder::Entity(id));
        }
    }
}

impl Game<'_> {
    /// The packet type of the client entity whose AddEntity dispatch is
    /// running for `entity`, if any: construction listeners resolve the
    /// handle they were just told about before it is tracked.
    pub(super) fn constructing_kind(&self, entity: mod_api::EntityRef) -> Option<&str> {
        let (id, kind) = self.entity_initialization.constructing_kind.as_ref()?;
        (self.native_lifecycle.epoch() == Some(entity.epoch()) && *id == entity.id())
            .then_some(kind.as_str())
    }

    pub(super) fn forget_remote_entity_construction(&mut self, id: i32) {
        if self
            .entity_initialization
            .constructing_kind
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id as u32)
        {
            self.entity_initialization.constructing_kind = None;
        }
        self.forget_entity_initialization(Holder::Entity(id as u32));
        if let Some(uuid) = self
            .remote
            .as_ref()
            .and_then(|r| r.level_players.get(&id))
            .copied()
        {
            self.forget_entity_initialization(Holder::Player(uuid));
        }
    }
}
