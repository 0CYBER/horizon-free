//! Each client's player list (the Tab list), kept by one comparison: the players its viewer may see
//! now ([`Shared::roster_seen`]) against the entries its client has ([`PlayerSender::tab_list`]).
//! Joins, leaves, hides, shows, grants, hand-overs and region changes only change what is compared;
//! [`Hub::sync_tab_list`] is the only place that sends the entries and their removals.
use super::*;
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::lan::{PlayerSender, RosterEntry, Shared, SharedNames};

type Nodes = std::collections::HashMap<u128, mod_api::PermissionNode>;

/// What decides which players a viewer sees.
pub(in crate::lan) struct Sight<'a> {
    pub uuid: u128,
    pub permission: u8,
    /// The node-hidden players the viewer's grants show it, and the nodes those were asked for: a
    /// grant says nothing of a node set since.
    pub grants: &'a FxHashSet<u128>,
    pub nodes: &'a Nodes,
    /// The players this hub is sending again (`Hub::refresh_player`).
    pub refreshing: &'a [(u128, u64)],
}

impl SharedNames {
    /// Whether `viewer` may see the player `uuid`; everyone sees themselves.
    fn shows(&self, uuid: u128, viewer: &Sight) -> bool {
        if uuid == viewer.uuid {
            return true;
        }
        let granted = || {
            viewer.grants.contains(&uuid)
                && self
                    .node_hidden
                    .get(&uuid)
                    .is_some_and(|node| viewer.nodes.get(&uuid) == Some(node))
        };
        !viewer.refreshing.iter().any(|r| r.0 == uuid)
            && (self
                .hidden
                .get(&uuid)
                .is_none_or(|&level| viewer.permission >= level)
                || granted())
    }
}

impl Shared {
    /// Every player online, by their newest connection, and whether `viewer` may see them, all at one
    /// moment. The roster's and the names' revisions then.
    ///
    /// The one place that locks both: the roster first, then the names.
    pub(in crate::lan) fn roster_seen(
        &self,
        viewer: &Sight,
        mut each: impl FnMut(&RosterEntry, bool),
    ) -> (u64, u64) {
        let roster = self.roster.lock().unwrap();
        let names = self.names.lock().unwrap();
        let mut newest = FxHashMap::<u128, u32>::default();
        for e in roster.iter() {
            let conn = newest.entry(e.uuid).or_insert(e.conn);
            *conn = e.conn.max(*conn);
        }
        for e in roster.iter().filter(|e| newest[&e.uuid] == e.conn) {
            #[cfg(test)]
            ENTRIES_READ.set(ENTRIES_READ.get() + 1);
            each(e, names.shows(e.uuid, viewer));
        }
        (self.roster_revision(), self.names_revision())
    }
}

/// What the server knows of one client's player list.
#[derive(Default)]
pub struct TabState {
    /// The players' entries the server sent, by the connection each was for, until their removal is
    /// delivered. Any other entry is a mod's (an NPC) and stays as it is.
    sent: FxHashMap<u128, u32>,
    /// What was sent since `cause` last changed and the client's list doesn't show: whether it was
    /// an add. A mod's ruling cancelled it, so it isn't sent again until something changes.
    tried: FxHashMap<u128, bool>,
    looked: Option<(Cause, u64)>,
}

impl TabState {
    /// How many players it remembers.
    #[cfg(test)]
    pub(super) fn remembered(&self) -> usize {
        self.sent.len() + self.tried.len()
    }
}

/// What a viewer's list follows from, as of a look at it.
struct Cause {
    hub: u64,
    roster: u64,
    names: u64,
    permission: u8,
    grants: Arc<FxHashSet<u128>>,
    refreshing: Vec<(u128, u64)>,
}

impl Cause {
    /// Whether the same players are hidden from the viewer, as far as can be told without a look.
    fn same_hides(&self, other: &Self) -> bool {
        self.hub == other.hub
            && self.names == other.names
            && self.permission == other.permission
            && Arc::ptr_eq(&self.grants, &other.grants)
            && self.refreshing == other.refreshing
    }
}

/// How often one look starts over because the players or their hides changed while it was at work.
const TRIES: usize = 16;

impl Hub {
    /// ClientboundPlayerInfoUpdatePacket.createPlayerInitializing: every action.
    pub(super) const INFO_ACTIONS: u8 = 0xFF;

    pub(super) fn sight<'a>(&'a self, viewer: &'a Guest) -> Sight<'a> {
        Sight {
            uuid: viewer.uuid,
            permission: viewer.permission,
            grants: viewer.tracker.node_grants(),
            nodes: &self.node_hidden,
            refreshing: &self.refreshing,
        }
    }

    /// [`Self::sync_tab_list`] for each of this hub's players.
    pub(in crate::lan) fn sync_tab_lists(&mut self) {
        for i in 0..self.guests.len() {
            self.sync_tab_list(i);
        }
    }

    /// Sends the guest at `i` the entries its list lacks and the removal of those it should not have.
    /// Nothing is looked at while the roster, the hides, its own sight and its client's list are as
    /// they were at the last look.
    pub(super) fn sync_tab_list(&mut self, i: usize) {
        let shared = Arc::clone(&self.lan.shared);
        for _ in 0..TRIES {
            let g = &self.guests[i];
            if !(g.placed || g.held) || !g.participates_online() {
                return;
            }
            if let Some((cause, version)) = &g.tab.looked
                && cause.hub == self.hub_number
                && cause.roster == shared.roster_revision()
                && cause.names == shared.names_revision()
                && cause.permission == g.permission
                && Arc::ptr_eq(&cause.grants, g.tracker.node_grants())
                && cause.refreshing == self.refreshing
                && *version == g.sender.tab_version()
            {
                return;
            }
            let client = g.sender.tab_list();
            let mut sent = g.tab.sent.clone();
            sent.retain(|uuid, _| client.now.contains(uuid) || client.then.contains(uuid));
            let mut cause = Cause {
                hub: self.hub_number,
                roster: 0,
                names: 0,
                permission: g.permission,
                grants: Arc::clone(g.tracker.node_grants()),
                refreshing: self.refreshing.clone(),
            };
            let mut online = FxHashSet::default();
            // Each player whose entry is wrong: its uuid, and the entry it should have.
            let mut wrong = Vec::new();
            (cause.roster, cause.names) = shared.roster_seen(&self.sight(g), |e, seen| {
                if e.uuid == g.uuid {
                    return;
                }
                online.insert(e.uuid);
                let has = client.then.contains(&e.uuid);
                // The entry of an earlier connection is not this one's.
                let old = has && sent.get(&e.uuid).is_some_and(|&conn| conn != e.conn);
                if has != seen || old {
                    wrong.push((e.uuid, old, seen.then(|| (e.conn, e.info_now()))));
                } else if has {
                    sent.insert(e.uuid, e.conn);
                }
            });
            let departed = sent.keys().filter(|uuid| !online.contains(uuid));
            wrong.extend(
                departed
                    .filter(|&uuid| client.then.contains(uuid))
                    .map(|&uuid| (uuid, false, None)),
            );
            // Its own entry is always there, also while it is held and in no roster.
            let own = (!client.then.contains(&g.uuid)).then(|| (g.conn, Default::default()));
            wrong.extend(own.map(|own| (g.uuid, false, Some(own))));

            let looked = g.tab.looked.as_ref().map(|l| &l.0);
            let same_hides = looked.is_some_and(|l| l.same_hides(&cause));
            let mut tried = FxHashMap::default();
            if same_hides && looked.is_some_and(|l| l.roster == cause.roster) {
                tried.clone_from(&g.tab.tried);
                tried.retain(|uuid, add| client.now.contains(uuid) != *add);
            }
            wrong.retain(|(uuid, old, entry)| *old || tried.get(uuid) != Some(&entry.is_some()));
            let mut uuids = Vec::new();
            let mut entries = Vec::new();
            for (uuid, old, entry) in wrong {
                tried.insert(uuid, entry.is_some());
                if old || entry.is_none() {
                    uuids.push(uuid);
                }
                if let Some((conn, info)) = entry {
                    sent.insert(uuid, conn);
                    // This hub knows its own players better than the roster does.
                    entries.push(self.guest(conn).map_or(info, |o| {
                        let latency = o.latency.load(Ordering::Relaxed);
                        self.player_info(o.uuid, &o.name, o.game_mode, latency)
                    }));
                }
            }
            sent.remove(&g.uuid);
            #[cfg(test)]
            if let Some(pause) = BEFORE_SEND.take() {
                pause();
            }
            // A mod's name format may have run above, and other hubs go on: what is sent must still be
            // true as it is sent, so nobody is hidden or shown until it is. An entry that changed was
            // read too early; one that changes from here on is told once this is sent
            // (`update_tab_entries`).
            let Some(unchanged) = shared
                .names_at(cause.names)
                .filter(|_| shared.roster_revision() == cause.roster)
            else {
                continue;
            };
            if !uuids.is_empty() {
                self.guests[i].send(&C::PlayerInfoRemove(play::PlayerInfoRemove { uuids }));
            }
            // PlayerList.placeNewPlayer: a new list gets the others first, in a packet even when
            // there are none, then the player's own entry.
            if entries.last().is_some_and(|e| e.uuid == g.uuid) {
                let own = entries.split_off(entries.len() - 1);
                self.send_player_list(i, entries);
                self.send_player_list(i, own);
            } else if !entries.is_empty() {
                self.send_player_list(i, entries);
            }
            drop(unchanged);
            if !same_hides && !self.node_hidden.is_empty() {
                let moved_in = self.guests[i].tab.looked.as_ref();
                // Its grants were answered for the nodes the last hub knew.
                self.node_sight_dirty |= moved_in.is_some_and(|l| l.0.hub != self.hub_number);
            }
            self.guests.update(i, |g| {
                // The entity tracker follows the same hides: it checks this client's pairs again.
                g.moved |= g.tab.looked.is_some() && !same_hides;
                g.tab = TabState {
                    sent,
                    tried,
                    looked: Some((cause, client.version)),
                };
            });
            return;
        }
    }

    /// The player list entries to the guest at `i`, in as many packets as the frame limit needs: several
    /// players with profiles of 16 properties each can pass it together, and a frame too large closes
    /// the connection (`info_batches`).
    fn send_player_list(&self, i: usize, entries: Vec<play::PlayerInfo>) {
        for entries in info_batches(Self::INFO_ACTIONS, entries) {
            self.guests[i].send(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: Self::INFO_ACTIONS,
                entries,
            }));
        }
    }

    /// Change an existing entry in just one client's list. Never add a missing player.
    pub fn set_list_name_for(
        &self,
        viewer: u32,
        target: u128,
        name: Option<Tag>,
    ) -> Result<(), mod_api::TabListNameRefusal> {
        use mod_api::TabListNameRefusal::{NotListed, TooLarge, Unavailable};
        let guest = self
            .guest(viewer)
            .filter(|g| g.placed && g.participates_online())
            .ok_or(Unavailable)?;
        let private = name.is_some();
        let display = match name {
            Some(name) => Some(name),
            None => self.tab_list_name(target, &self.online_name(target).ok_or(Unavailable)?),
        };
        let packet = C::PlayerInfoUpdate(Self::list_name_update(target, display)).encode();
        if packet.len() > horizon_protocol::frame::MAX_FRAME {
            return Err(TooLarge);
        }
        // The format hook above may have run. Check current hides, even ones the next
        // roster sync has yet to apply, and order our change with other regions' updates.
        let names = self.lan.shared.names.lock().unwrap();
        if !names.shows(target, &self.sight(guest))
            || !guest.sender.set_private_name(target, private)
        {
            return Err(NotListed);
        }
        guest.sender.send(packet);
        Ok(())
    }

    /// A change to entries (a latency, a name, a mode) to this hub's clients that have them, and with
    /// `far` to the other hubs' clients. The roster has it first, for the clients sent an entry later.
    pub(super) fn update_tab_entries(&self, update: &play::PlayerInfoUpdate, far: bool) {
        let whole = crate::lan::Body::shared(C::PlayerInfoUpdate(update.clone()).encode());
        let send = |sender: &PlayerSender| {
            let listed = sender.tab_list().then;
            let mut entries = update.entries.clone();
            entries.retain(|e| {
                listed.contains(&e.uuid)
                    && (update.actions != 0x20 || !sender.has_private_name(e.uuid))
            });
            if entries.len() == update.entries.len() {
                sender.send_many([whole.clone()]);
            } else if !entries.is_empty() {
                let actions = update.actions;
                let update = play::PlayerInfoUpdate { actions, entries };
                sender.send(C::PlayerInfoUpdate(update).encode());
            }
        };
        self.guests
            .simulation_iter()
            .filter(|g| g.participates_online() && (g.placed || g.held))
            .for_each(|g| send(&g.sender));
        if far {
            let shared = &self.lan.shared;
            shared.roster_update(update);
            let others = self.roster_others_list();
            // A look sends under this lock: one that read the roster before has now sent its entries,
            // which this follows, or will see that it must start over.
            let _looks = shared.names.lock().unwrap();
            others.iter().for_each(|e| send(&e.sender));
        }
    }

    /// The line that `uuid` came or went, to every placed player of the server who may see them now
    /// and reads lines of its `kind`, but not to them.
    pub(super) fn tell_who_sees(&self, uuid: u128, kind: SystemLine, line: Tag) {
        let shared = &self.lan.shared;
        let line = C::SystemChat(play::SystemChat {
            content: line,
            overlay: false,
        })
        .encode();
        let others = self.roster_others_list();
        let names = shared.names.lock().unwrap();
        for g in self.online_players().filter(|g| g.uuid != uuid) {
            if names.shows(uuid, &self.sight(g)) && !shared.hides_line(g.uuid, kind) {
                g.sender.send(line.clone());
            }
        }
        for e in others.iter().filter(|e| e.uuid != uuid) {
            // Another hub's grants aren't known here.
            let sight = Sight {
                uuid: e.uuid,
                permission: e.permission,
                grants: &FxHashSet::default(),
                nodes: &self.node_hidden,
                refreshing: &self.refreshing,
            };
            if names.shows(uuid, &sight) && !shared.hides_line(e.uuid, kind) {
                e.sender.send(line.clone());
            }
        }
    }

    /// A placed player left: out of the roster, this hub's lists and worlds, with the line unless
    /// `quiet`. The other hubs' lists follow at their next tick; their worlds never had the player.
    pub(super) fn player_gone(
        &mut self,
        conn: u32,
        uuid: u128,
        entity_id: i32,
        name: &str,
        quiet: bool,
    ) {
        let watching: Vec<u32> = self
            .guests
            .iter()
            .filter(|g| g.tab.sent.contains_key(&uuid) || g.tracker.is_tracking(entity_id))
            .map(|g| g.conn)
            .collect();
        self.lan.shared.roster_remove(conn);
        // To the held players too: they were told of this one, and see its entity.
        self.sync_tab_lists();
        self.broadcast_to(
            &C::RemoveEntities(play::RemoveEntities {
                ids: vec![entity_id],
            }),
            watching.iter().filter_map(|&conn| self.guest(conn)),
        );
        if !quiet {
            let name = self.player_display_name(uuid, name);
            let line = yellow_names("multiplayer.player.left", vec![name]);
            self.tell_who_sees(uuid, SystemLine::Leave, line);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Run once between a look at a list and its packets.
    pub(super) static BEFORE_SEND: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
    /// How many roster entries [`Shared::roster_seen`] has read.
    pub(super) static ENTRIES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
