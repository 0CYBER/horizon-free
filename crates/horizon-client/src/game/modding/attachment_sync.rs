//! Attachment sync (docs/modding/src/how-to/native-mods.md, "Server attachments"): the server
//! sends the synced values of the holders a level pass lent to mods, and whole
//! snapshots to the players who started seeing a holder; a client keeps them.
//!
//! The channel is an engine declaration in the negotiated payload table
//! (`raw_payloads::engine`): a message goes only to a placed player whose connection
//! offered it, is prepared against that connection's current epoch and is published
//! at the root commit, in order with the player's other packets.
use super::Game;
use crate::lan::{
    conn::PlayerSender,
    guest::Guest,
    hub::{AttachmentSnapshot, Hub},
};
use horizon_client::{fast_hash::FxHashMap, raw_payloads::Endpoint};
use horizon_mod_runtime::attachments::{Attachments, Holder};
use horizon_protocol::attachment_sync::{self, Message};
use mod_api::{PayloadBytes, PayloadId, PayloadSendError};
use std::{cell::Cell, collections::BTreeSet};

thread_local! {
    static IN_ATTACHMENT_CHANGED: Cell<bool> = const { Cell::new(false) };
}

// A listener can synchronously enter other hooks, changing the innermost
// mod call. Keep the entire reaction in scope and restore it even on unwind.
struct AttachmentReaction(bool);

impl Drop for AttachmentReaction {
    fn drop(&mut self) {
        IN_ATTACHMENT_CHANGED.set(self.0);
    }
}

/// Writes during a reaction still sync, but never queue a further server notice.
pub(super) fn server_attachment_listener(namespace: &str) -> Option<&'static str> {
    let owner = mod_api::__private::attachment_listener(namespace)?;
    (!IN_ATTACHMENT_CHANGED.get()).then_some(owner)
}

/// Whether `guest` reads attachment sync: placed, and its connection's play epoch
/// has the channel negotiated. A vanilla client never offers it.
fn reads_attachment_sync(guest: &Guest) -> bool {
    guest.placed && guest.negotiated_attachment_sync()
}

/// Whether `g` is sent `holder`'s changes: in the level in place and seeing it,
/// or the connection of `owner` (a player holder's own guest) wherever it is;
/// and reading attachment sync.
fn receives(hub: &Hub, holder: Holder, owner: Option<&Guest>, g: &Guest) -> bool {
    let sees = |g: &Guest| match holder {
        Holder::Level => true,
        Holder::Chunk([x, z]) => g.sent_chunks.contains(&(x, z)),
        Holder::BlockEntity([x, _, z]) => g.sent_chunks.contains(&(x >> 4, z >> 4)),
        Holder::Entity(id) => g.tracker.is_tracking(id as i32),
        Holder::Player(_) => owner.is_some_and(|o| g.tracker.is_tracking(o.entity_id)),
        _ => false,
    };
    (owner.is_some_and(|o| g.conn == o.conn && g.participates_online()) || (hub.here(g) && sees(g)))
        && reads_attachment_sync(g)
}

/// The guests `holder`'s changes go to: those in the level in place who see it,
/// and a player's own wherever they are.
fn recipients(hub: &Hub, holder: Holder) -> impl Iterator<Item = &Guest> {
    let owner = match holder {
        Holder::Player(uuid) => hub.holder_guest(uuid, &hub.config.dimension),
        _ => None,
    };
    hub.guests
        .iter()
        .filter(move |g| receives(hub, holder, owner, g))
}

/// The senders of `holder`'s recipients, taken out of the hub so a send may journal.
fn recipient_senders(hub: &Hub, holder: Holder) -> Vec<PlayerSender> {
    recipients(hub, holder).map(|g| g.sender.clone()).collect()
}

/// [`recipients`] for many holders in one pass, gathered once instead of per holder.
/// Players whose client does not read attachment sync are most of the guests of a big server, and each of
/// them is a holder: walking every guest per holder (and [`Hub::holder_guest`] per player holder) made a pass
/// quadratic in the guests (22 ms a tick at 6700 players). Only the readers are walked, and owners resolve
/// through one map; the recipients and their order are those of [`recipients`].
struct RecipientIndex<'a> {
    hub: &'a Hub,
    /// The guests that read attachment sync, in `hub.guests` order.
    readers: Vec<&'a Guest>,
    /// [`Hub::holder_guest`] in the level in place, for every uuid it resolves.
    owners: FxHashMap<u128, &'a Guest>,
}

impl<'a> RecipientIndex<'a> {
    fn new(hub: &'a Hub) -> Self {
        let readers: Vec<&Guest> = hub
            .guests
            .iter()
            .filter(|g| reads_attachment_sync(g))
            .collect();
        // `holder_guest`: the first placed network guest of the uuid, else the first
        // placed connectionless one in the level in place.
        let mut owners: FxHashMap<u128, &Guest> = FxHashMap::default();
        let mut connectionless: FxHashMap<u128, &Guest> = FxHashMap::default();
        for g in hub.guests.iter().filter(|g| g.placed) {
            if g.participates_online() {
                owners.entry(g.uuid).or_insert(g);
            } else if g.dimension == hub.config.dimension {
                connectionless.entry(g.uuid).or_insert(g);
            }
        }
        for (uuid, g) in connectionless {
            owners.entry(uuid).or_insert(g);
        }
        Self {
            hub,
            readers,
            owners,
        }
    }

    /// `holder`'s own player's connection, wherever it is, if it reads attachment sync.
    fn owner_sender(&self, holder: Holder) -> Option<PlayerSender> {
        let Holder::Player(uuid) = holder else {
            return None;
        };
        let owner = self.owners.get(&uuid)?;
        (owner.participates_online() && reads_attachment_sync(owner)).then(|| owner.sender.clone())
    }

    fn senders(
        &self,
        holder: Holder,
        retries: &mut Vec<(u32, u32, PlayerSender)>,
    ) -> Vec<PlayerSender> {
        if self.readers.is_empty() {
            return Vec::new();
        }
        let owner = match holder {
            Holder::Player(uuid) => self.owners.get(&uuid).copied(),
            _ => None,
        };
        self.readers
            .iter()
            .filter(|g| receives(self.hub, holder, owner, g))
            .filter_map(|g| {
                if let Holder::Entity(id) = holder
                    && g.tracker.pending_general_snapshots.contains(&id)
                {
                    retries.push((id, g.conn, g.sender.clone()));
                    None
                } else {
                    Some(g.sender.clone())
                }
            })
            .collect()
    }
}

/// What a pass does with the queued snapshots, resolved against the hub once: the
/// holders to send whole, each with its player's sender and whether the holder is that
/// player; the snapshots of players in another level go back to the queue. Every player that starts tracking another queues
/// a snapshot; each used to look its player up (and a tracked guest by entity id) with a walk over every guest.
fn plan_snapshots(
    hub: &mut Hub,
    snapshots: Vec<AttachmentSnapshot>,
) -> Vec<(Holder, bool, u32, PlayerSender)> {
    if snapshots.is_empty() {
        return Vec::new();
    }
    let mut planned = Vec::new();
    let mut requeue = Vec::new();
    {
        let hub: &Hub = hub;
        // `online_players().find`: the first placed network guest of the uuid.
        let mut online: FxHashMap<u128, &Guest> = FxHashMap::default();
        for g in hub.online_players() {
            online.entry(g.uuid).or_insert(g);
        }
        // `guests.iter().find` by entity id and by uuid: the first of each.
        let mut by_entity: Option<FxHashMap<i32, u128>> = None;
        let mut by_uuid: Option<FxHashMap<u128, &Guest>> = None;
        for snapshot in snapshots {
            let Some(guest) = online.get(&snapshot.player).copied() else {
                continue;
            };
            if !reads_attachment_sync(guest) {
                continue;
            }
            if guest.dimension != hub.config.dimension {
                requeue.push(snapshot);
                continue;
            }
            // A guest is a player holder, whose entity another player tracks.
            let holder = match snapshot.holder {
                Holder::Entity(id) => by_entity
                    .get_or_insert_with(|| {
                        let mut map: FxHashMap<i32, u128> = FxHashMap::default();
                        for g in hub.guests.iter() {
                            map.entry(g.entity_id).or_insert(g.uuid);
                        }
                        map
                    })
                    .get(&(id as i32))
                    .map_or(snapshot.holder, |&uuid| Holder::Player(uuid)),
                holder => holder,
            };
            let first = by_uuid.get_or_insert_with(|| {
                let mut map: FxHashMap<u128, &Guest> = FxHashMap::default();
                for g in hub.guests.iter() {
                    map.entry(g.uuid).or_insert(g);
                }
                map
            });
            if let Some(g) = first.get(&snapshot.player) {
                let own = holder == Holder::Player(snapshot.player);
                planned.push((holder, own, g.conn, g.sender.clone()));
            }
        }
    }
    hub.attachment_snapshots.extend(requeue);
    planned
}

impl Game<'_> {
    /// Whether `id` is a resident general entity row in this level.
    fn is_resident_general_entity(&self, id: u32) -> bool {
        if self.resident_entities.general.rows.is_empty() {
            return false;
        }
        matches!(
            self.indexed_walk_entity(id),
            Some(crate::game::entity::EntityHandle::General(_))
        ) || self
            .resident_entities
            .general
            .rows
            .iter()
            .any(|row| row.id == id)
    }

    /// The messages that give a player `holder`'s synced attachments whole: its
    /// own, and for a chunk those of its block entities. A player holder or a
    /// resident general entity with none still gives one, to drop what the
    /// client holds or mark a newly spawned general entity ready to show. The values only
    /// the holder's own player is sent are in it if the message is for them (`own`).
    fn attachment_snapshot(&mut self, holder: Holder, own: bool) -> Vec<Message> {
        let general_entity =
            matches!(holder, Holder::Entity(id) if self.is_resident_general_entity(id));
        let changes = match holder {
            // Read in place: a chunk lent to a mod is copied and saved.
            Holder::Chunk([x, z]) => self
                .world
                .chunks
                .get(&(x, z))
                .and_then(|chunk| chunk.saved.as_ref())
                .map(|extras| extras.attachments.synced()),
            // Read in place: lending the map would give the entity one.
            Holder::Entity(id) => self.entity_attachments.get(&id).map(|map| map.synced()),
            _ => self
                .attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
                .ok()
                .map(|map| {
                    let mut changes = map.synced();
                    if own {
                        changes.extend(map.owner_synced());
                    }
                    changes
                }),
        }
        .unwrap_or_default();
        let mut holders = vec![(holder, changes)];
        if let Holder::Chunk([x, z]) = holder {
            holders.extend(
                self.world
                    .block_entities
                    .chunk_attachments(x, z)
                    .into_iter()
                    .map(|((x, y, z), map)| (Holder::BlockEntity([x, y, z]), map.synced())),
            );
        }
        holders
            .into_iter()
            .filter(|(holder, changes)| {
                !changes.is_empty() || matches!(holder, Holder::Player(_)) || general_entity
            })
            .map(|(holder, changes)| Message {
                holder,
                replace: true,
                changes,
            })
            .collect()
    }

    /// The holders players started seeing are sent whole to them, in the pass
    /// of the level they are in (another's stay queued), then the block
    /// entities a piston landed whole to the players who see them.
    fn flush_attachment_snapshots(&mut self) {
        let landings = std::mem::take(&mut self.world.attachment_landings);
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let snapshots = std::mem::take(&mut host.hub.attachment_snapshots);
        for (holder, own, conn, sender) in plan_snapshots(&mut host.hub, snapshots) {
            for message in self.attachment_snapshot(holder, own) {
                if !self.send_attachment_sync(std::slice::from_ref(&sender), &message)
                    && let Holder::Entity(id) = holder
                    && self.is_resident_general_entity(id)
                    && let Some(host) = self.lan.as_mut()
                {
                    host.hub.update_guest(conn, |g| {
                        if g.tracker.is_tracking(id as i32) {
                            g.tracker.pending_general_snapshots.insert(id);
                        }
                    });
                }
            }
        }
        // A landed block entity is a new holder: what its clients held of it
        // went with their moving piston's copy.
        for holder in landings {
            let messages = self.attachment_snapshot(holder, false);
            let senders = self
                .lan
                .as_ref()
                .map_or_else(Vec::new, |host| recipient_senders(&host.hub, holder));
            for message in &messages {
                self.send_attachment_sync(&senders, message);
            }
        }
    }

    /// Drain the level's updates before entering any listener. A mod may read
    /// or edit the same holder here, including from the Wasm instance that
    /// made the original write. Its new syncs belong to the next pass.
    pub(super) fn flush_attachment_sync(&mut self) {
        let listening = mod_api::__private::listened(mod_api::HookId::AttachmentChanged);
        if listening && self.transaction_open_here() {
            return;
        }
        self.flush_attachment_snapshots();
        if self.lan.is_none() && !listening {
            return;
        }
        let mut notices = Vec::new();
        let mut messages = Vec::new();
        for holder in std::mem::take(&mut self.world.attachment_syncs) {
            let Ok(map) = self.attachment_map_quiet(holder, mod_api::AttachmentAccess::Existing)
            else {
                continue;
            };
            if listening {
                notices.extend(map.take_notices().map(|notice| (holder, notice)));
            }
            // The owner's own values follow what everyone is sent.
            for (own, changes) in [
                (false, map.take_sync_changes()),
                (true, map.take_owner_sync_changes()),
            ] {
                if !changes.is_empty() {
                    let message = Message {
                        holder,
                        replace: false,
                        changes,
                    };
                    messages.push((own, message));
                }
            }
        }
        self.send_attachment_changes(messages);
        for (holder, (owner, namespace, name)) in notices {
            let _reaction = AttachmentReaction(IN_ATTACHMENT_CHANGED.replace(true));
            self.native_attachment_changed(holder, &namespace, &name, owner);
        }
    }

    fn send_attachment_changes(&mut self, messages: Vec<(bool, Message)>) {
        if messages.is_empty() {
            return;
        }
        // An oversized initial snapshot cannot become sendable until the
        // holder changes. Only the affected viewers need a full replacement.
        let mut retries = Vec::new();
        let batches: Vec<(Vec<PlayerSender>, Message)> = match self.lan.as_ref() {
            Some(host) => {
                let index = RecipientIndex::new(&host.hub);
                messages
                    .into_iter()
                    .map(|(own, message)| {
                        let senders = if own {
                            index.owner_sender(message.holder).into_iter().collect()
                        } else {
                            index.senders(message.holder, &mut retries)
                        };
                        (senders, message)
                    })
                    .collect()
            }
            None => return,
        };
        for (senders, message) in &batches {
            self.send_attachment_sync(senders, message);
        }
        for (id, conn, sender) in retries {
            for message in self.attachment_snapshot(Holder::Entity(id), false) {
                if self.send_attachment_sync(std::slice::from_ref(&sender), &message)
                    && let Some(host) = self.lan.as_mut()
                {
                    host.hub.update_guest(conn, |g| {
                        g.tracker.pending_general_snapshots.remove(&id);
                    });
                }
            }
        }
    }

    /// Queue `message` for each of `senders` through the negotiated transport. A peer
    /// that has the channel absent, or is between epochs, is sent nothing and that is no
    /// error. Any other refusal is named in the log once per connection epoch: a message
    /// past the connection's frame limits or one that cannot be written is not sent and the
    /// player stays joined; a full outgoing queue closes the connection, as a full queue
    /// did before, since the replica would miss the update.
    /// Returns whether every sender accepted the message.
    fn send_attachment_sync(&mut self, senders: &[PlayerSender], message: &Message) -> bool {
        if senders.is_empty() {
            return true;
        }
        let mut sent = true;
        let body = attachment_sync::encode(message).map_err(|e| e.to_string());
        for sender in senders {
            let Err(error) = self.queue_attachment_sync(sender, &body) else {
                continue;
            };
            sent = false;
            if !refused(&error) {
                continue;
            }
            if sender
                .payload_transport()
                .epoch()
                .is_none_or(|epoch| epoch.first_engine_refusal())
            {
                log::warn!(
                    "Horizon: attachment sync for {:?} not sent: {error:?}",
                    message.holder
                );
            }
            if matches!(error, PayloadSendError::Backpressure) {
                sender.close();
            }
        }
        sent
    }

    /// Queue one encoded message (or its encoding failure) for one connection: the
    /// transport's typed answer, `FrameTooLarge` past the connection's frame limits.
    fn queue_attachment_sync(
        &mut self,
        sender: &PlayerSender,
        body: &Result<Vec<u8>, String>,
    ) -> Result<(), PayloadSendError> {
        let body = body
            .as_ref()
            .map_err(|reason| PayloadSendError::EncodeFailed(reason.clone()))?;
        self.queue_current_payload(
            Endpoint::server(sender.clone()),
            &PayloadId(attachment_sync::CHANNEL.into()),
            PayloadBytes(body.clone()),
        )
        .map(|_| ())
    }
}

/// Whether a send error is a refusal to name, not a peer without the channel or a
/// connection between epochs.
fn refused(error: &PayloadSendError) -> bool {
    !matches!(
        error,
        PayloadSendError::UnsupportedPeer(_)
            | PayloadSendError::NotNegotiated
            | PayloadSendError::WrongProtocol(_)
            | PayloadSendError::StaleEpoch
            | PayloadSendError::Disconnected
    )
}

/// A replacement also removes keys the message omits. Capture their names
/// before replacing the map and report each affected key just once.
fn sync_notices(map: &Attachments, message: &Message) -> BTreeSet<(&'static str, String, String)> {
    let mut notices = BTreeSet::new();
    if !mod_api::__private::listened(mod_api::HookId::AttachmentChanged) {
        return notices;
    }
    let mut record = |namespace: &horizon_core::nbt::JavaString,
                      name: &horizon_core::nbt::JavaString,
                      removing: bool| {
        if let Ok(namespace) = namespace.to_string()
            && let Some(owner) = mod_api::__private::attachment_listener(&namespace)
            && let Ok(name) = name.to_string()
            && (!removing || matches!(map.entry(&namespace, &name), Ok(Some(_))))
        {
            notices.insert((owner, namespace, name));
        }
    };
    if message.replace {
        for (namespace, name) in map.keys() {
            record(namespace, name, false);
        }
    }
    for change in &message.changes {
        record(&change.namespace, &change.name, change.value.is_none());
    }
    notices
}

impl Game<'_> {
    /// A `horizon:attachment_sync` payload the server sent the window.
    pub(super) fn remote_attachment_sync(&mut self, data: &[u8]) {
        let message = match attachment_sync::decode(data) {
            Ok(message) => message,
            Err(e) => return log::debug!("Horizon: a bad attachment sync: {e}"),
        };
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let map = remote.attachments.entry(message.holder).or_default();
        let notices = sync_notices(map, &message);
        if message.replace {
            map.replace_contents(Attachments::default());
        }
        for change in message.changes {
            map.apply_sync(change);
        }
        if message.replace
            && let Holder::Entity(id) = message.holder
        {
            remote.general_entities.note_attachment_snapshot(id as i32);
        }
        self.bind_remote_attachment(message.holder);
        for (owner, namespace, name) in notices {
            self.native_attachment_changed(message.holder, &namespace, &name, owner);
        }
    }

    /// Publish a synced copy once its scoped client holder can be named.
    pub(super) fn bind_remote_attachment(&mut self, holder: Holder) {
        use mod_api::{AttachmentHolder as H, ChunkRef, EntityRef};
        let Some(remote) = &self.remote else { return };
        let Some(level) = self.level(&remote.level) else {
            return;
        };
        let scoped = match holder {
            Holder::Entity(id) => H::Entity(EntityRef::new(level.epoch(), id)),
            Holder::Player(uuid) => {
                let id = if uuid == remote.profile() {
                    Some(super::wire_entity_id_to_u32(remote.entity_id))
                } else {
                    remote.player_entity(uuid)
                };
                let Some(id) = id else { return };
                H::Player(mod_api::__private::game::player_ref(
                    EntityRef::new(level.epoch(), id),
                    uuid,
                ))
            }
            Holder::Chunk(pos) => H::Chunk(ChunkRef::new(level, pos)),
            Holder::BlockEntity(pos) => {
                let Some(entity) = self.block_entity(level, pos) else {
                    return;
                };
                H::BlockEntity(entity)
            }
            Holder::Level => H::Level(level),
            _ => return,
        };
        if let Some(map) = self
            .remote
            .as_mut()
            .and_then(|r| r.attachments.get_mut(&holder))
            && !map.has_index_binding()
        {
            map.bind_index(self.attachment_indexes.entry(self.dim).or_default(), scoped);
        }
    }
}

#[cfg(test)]
#[path = "attachment_sync/changed_tests.rs"]
mod changed_tests;
#[cfg(test)]
#[path = "attachment_sync/owner_tests.rs"]
mod owner_tests;
#[cfg(test)]
#[path = "attachment_sync/route_cases_tests.rs"]
mod route_cases_tests;
#[cfg(test)]
#[path = "attachment_sync/transport_tests.rs"]
mod transport_tests;
