// Included in lan/hub.rs to preserve its existing module scope.
// Region shell hubs, guest lending/handover, tracker parking, and away-player event buffering.

pub(super) type HeldEvent = (NetEvent, crate::net::ingress::ReceiveLease<NetEvent>);

/// The connection an event belongs to, if any (a duplicate login and a join belong to none).
pub(super) fn event_conn(event: &NetEvent) -> Option<u32> {
    match event {
        NetEvent::Packet(conn, ..) | NetEvent::Left(conn, _) | NetEvent::Kicked { conn, .. } => {
            Some(*conn)
        }
        NetEvent::RawPayload(delivery) => delivery.conn,
        NetEvent::Duplicate(_) | NetEvent::Joined(_) => None,
    }
}

/// The network events of players away in resident regions, one queue per connection. The server's hub reads the
/// network and puts each away player's events in their queue; the hub that holds the player (a region's, on its
/// own thread and its own schedule) takes them at its tick. A queue is the connection's, not a region's, so a
/// player handed from one region to another keeps their events in order, whoever holds them in between.
#[derive(Default)]
pub struct AwayInbox {
    conns: Mutex<crate::fast_hash::FxHashMap<u32, std::collections::VecDeque<HeldEvent>>>,
}

impl AwayInbox {
    pub(super) fn lock(
        &self,
    ) -> std::sync::MutexGuard<
        '_,
        crate::fast_hash::FxHashMap<u32, std::collections::VecDeque<HeldEvent>>,
    > {
        self.conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn push(&self, conn: u32, event: HeldEvent) {
        self.lock().entry(conn).or_default().push_back(event);
    }
    /// The events of `conns` from the front of each queue while `handles` takes them: the first it does not take
    /// stops its connection's, which waits with every later event for the server's thread.
    pub(super) fn take_for(
        &self,
        conns: &[u32],
        handles: impl Fn(&NetEvent) -> bool,
    ) -> Vec<HeldEvent> {
        let mut out = Vec::new();
        let mut inbox = self.lock();
        for conn in conns {
            let Some(queue) = inbox.get_mut(conn) else {
                continue;
            };
            // An emptied queue stays: the connection's next event reuses its buffer instead of growing a new one
            // every tick. `take_all` (the player leaving the regions) removes it, and so does the end of the
            // connection here: nothing more comes for it.
            let mut ended = false;
            while queue.front().is_some_and(|(e, _)| handles(e)) {
                if let Some(held) = queue.pop_front() {
                    ended |= matches!(held.0, NetEvent::Left(..) | NetEvent::Kicked { .. });
                    out.push(held);
                }
            }
            if ended && queue.is_empty() {
                inbox.remove(conn);
            }
        }
        out
    }
    /// Every event of `conns`, in order.
    pub(super) fn take_all(&self, conns: &[u32]) -> Vec<HeldEvent> {
        let mut inbox = self.lock();
        conns
            .iter()
            .filter_map(|c| inbox.remove(c))
            .flatten()
            .collect()
    }
    /// How many events wait for connection `conn`.
    pub fn held(&self, conn: u32) -> usize {
        self.lock()
            .get(&conn)
            .map_or(0, std::collections::VecDeque::len)
    }
    /// What `f` makes of the events waiting for connection `conn`, in order.
    #[cfg(test)]
    pub(crate) fn peek<R>(&self, conn: u32, f: impl FnOnce(&[&NetEvent]) -> R) -> R {
        let inbox = self.lock();
        let events: Vec<&NetEvent> = inbox
            .get(&conn)
            .map(|q| q.iter().map(|(e, _)| e).collect())
            .unwrap_or_default();
        f(&events)
    }
}

impl Hub {
    /// A hub for one region's players on a region thread, made once per region game and given the players for each
    /// tick ([`Hub::lend_guests`]). It shares this hub's connections and registries; the server's hub still reads
    /// the network and sends the chunks and entities.
    pub fn region_shell(&self) -> Hub {
        let mut hub = Hub::new(
            self.lan.detached(),
            self.sync.clone(),
            self.encoder.detached(),
            self.config.clone(),
            self.loop_context.clone(),
        );
        hub.copy_region_settings(self);
        hub.region_shell = true;
        hub.away_inbox = Arc::clone(&self.away_inbox);
        hub
    }
    /// Bind a newly lent shell before it encodes any chunks. A level can reopen with the
    /// same name but a different type and height while this shell is in the spare pool.
    pub fn bind_region_dimension(&mut self, from: &Hub) {
        self.config.levels.clone_from(&from.config.levels);
        if self.config.dimension == from.config.dimension {
            self.refresh_dimension_shape();
        } else {
            self.set_dimension(&from.config.dimension);
        }
    }
    /// What a region's hub reads of the server's each tick: the rules and settings the game set on it.
    pub fn copy_region_settings(&mut self, from: &Hub) {
        // The far ring (`max_view_distance`) reaches the players of every region: each region's hub sends
        // its own players' chunks, so it needs a ring of its own.
        match (&self.far, &from.far) {
            (None, Some(ring)) => self.far = Some(ring.sibling()),
            (Some(_), None) => self.far = None,
            (Some(own), Some(ring)) if own.max != ring.max => self.far = Some(ring.sibling()),
            _ => {}
        }
        from.region_update()(self);
        // A proxy's hand-overs: the server's settings and stop, and the same table of expected players, so a
        // region exports and releases the players it holds (`player-export`, `player-release`).
        match (&mut self.transfers, &from.transfers) {
            (_, None) => self.transfers = None,
            (Some(own), Some(t)) if Arc::ptr_eq(&own.expected, &t.expected) => {
                own.settings.clone_from(&t.settings);
                own.stopping = t.stopping;
            }
            (_, Some(t)) => {
                self.transfers = Some(super::arrivals::Transfers {
                    settings: t.settings.clone(),
                    expected: Arc::clone(&t.expected),
                    stopping: t.stopping,
                    stop_wait: None,
                });
            }
        }
        self.copy_region_anticheat(from.anticheat.as_deref());
    }
    /// The same update for a region still in its tick. A live far ring or proxy transfer
    /// stays on the direct path, where the server can see what the region already holds.
    pub fn queued_region_settings(&self) -> Option<impl FnOnce(&mut Self) + Send + use<>> {
        if self.far.is_some() || self.transfers.is_some() {
            return None;
        }
        let update = self.region_update();
        let anticheat = self.anticheat.as_ref().map(|a| Box::new(a.for_region()));
        Some(move |region: &mut Self| {
            region.far = None;
            region.transfers = None;
            update(region);
            region.copy_region_anticheat(anticheat.as_deref());
        })
    }
    /// Capture only the settings to apply, so they can travel in the region's inbox without
    /// lending its game to the server thread or building another hub.
    pub(super) fn region_update(&self) -> impl FnOnce(&mut Self) + Send + use<> {
        let Self {
            ticks,
            movement_checks,
            immediate_respawn,
            reduced_debug_info,
            limited_crafting,
            singleplayer_owner,
            flat_world,
            debug_world,
            entity_range_percent,
            spawn_protection,
            admin_feedback_to_ops,
            weather,
            ticking,
            stepping,
            last_clock,
            last_rate,
            mods_loaded,
            ..
        } = *self;
        let teams = self.teams.clone();
        let ops = self.ops.clone();
        let mod_level = self.encoder.mod_level;
        let view = self.config.view_distance;
        let simulation = self.config.simulation_distance;
        let chat_filter = self.chat_filter.clone();
        let word_list = self.word_list.clone();
        let provenance = self.provenance.clone();
        let was_disguised = Arc::clone(&self.was_disguised);
        move |region| {
            region.ticks = region.ticks.max(ticks);
            region.movement_checks = movement_checks;
            region.immediate_respawn = immediate_respawn;
            region.reduced_debug_info = reduced_debug_info;
            region.limited_crafting = limited_crafting;
            region.singleplayer_owner = singleplayer_owner;
            region.flat_world = flat_world;
            region.debug_world = debug_world;
            region.teams = teams;
            // Nicknames, Tab list names and hides come through the shared names (`sync_shared_names`):
            // a copy here would leave that sync nothing to tell this hub's players.
            region.ops = ops;
            region.entity_range_percent = entity_range_percent;
            region.spawn_protection = spawn_protection;
            region.admin_feedback_to_ops = admin_feedback_to_ops;
            region.weather = weather;
            region.ticking = ticking;
            region.stepping = stepping;
            region.last_clock = last_clock;
            region.last_rate = last_rate;
            region.mods_loaded = mods_loaded;
            region.encoder.mod_level = mod_level;
            // A running server can change distances through the console, management protocol or a mod.
            if region.config.view_distance != view {
                region.set_view_distance(view);
            }
            if region.config.simulation_distance != simulation {
                region.set_simulation_distance(simulation);
            }
            region.tell_missed_distances();
            // Share the server's chat filter and item ledger. Terrain view assignments live in
            // `lan.shared.terrain`, and each hub keeps its own terrain encoder cache.
            region.chat_filter = chat_filter;
            region.word_list = word_list;
            region.provenance = provenance;
            region.was_disguised = was_disguised;
        }
    }
    pub(super) fn copy_region_anticheat(&mut self, server: Option<&super::anticheat::Anticheat>) {
        // The region's players are checked on its thread, with the server's settings, flag log and kicks.
        if self.anticheat.is_some() != server.is_some() {
            self.clear_lifts();
            self.anticheat = server.map(|a| Box::new(a.for_region()));
        } else if let (Some(own), Some(server)) = (self.anticheat.as_deref_mut(), server) {
            #[cfg(any(test, feature = "test-anticheat-clock"))]
            {
                own.test_now_ms = server.test_now_ms;
            }
            // A live change of settings/state reaches the players of every region.
            if own.config != server.config || !std::sync::Arc::ptr_eq(&own.cases, &server.cases) {
                *own = server.for_region();
            }
        }
    }
    /// Every region's guests split off at once (`region_of` a connection's region), each guest moved once.
    pub fn split_guests(
        &mut self,
        regions: usize,
        region_of: impl Fn(u32) -> Option<usize>,
    ) -> Vec<Vec<Guest>> {
        let mut out: Vec<Vec<Guest>> = (0..regions).map(|_| Vec::new()).collect();
        let mut kept = Vec::with_capacity(self.guests.len());
        for mut g in self.guests.take_rows() {
            // Virtual operators stay pinned to the server-thread hub so region splits never
            // move or duplicate them across hubs.
            match (!g.is_virtual_operator())
                .then(|| region_of(g.conn))
                .flatten()
            {
                Some(r) if r < regions => {
                    if g.placed && g.participates_online() && !self.lan.shared.roster_has(g.conn) {
                        self.publish_guest(&g);
                    }
                    self.lan
                        .shared
                        .roster_lend_scoreboard(g.conn, g.scoreboard.clone());
                    g.advancement_save = Default::default();
                    out[r].push(g)
                }
                _ => kept.push(g),
            }
        }
        self.guests.extend(kept);
        out
    }
    /// The guest on `conn` taken out for a region's hub, with the roster entry and scoreboard view the other hubs
    /// keep for them ([`Hub::split_guests`] does the same for every region at once).
    pub fn lend_guest(&mut self, conn: u32) -> Vec<Guest> {
        let out = self.hand_guests(&[conn]);
        for g in &out {
            if g.placed && g.participates_online() && !self.lan.shared.roster_has(g.conn) {
                self.publish_guest(g);
            }
            self.lan
                .shared
                .roster_lend_scoreboard(g.conn, g.scoreboard.clone());
        }
        out
    }
    /// The guest on `conn` handed out of this hub to another game's (a teleport, a join or a respawn into a
    /// region): the scoreboard their client has stays in the roster, where the server's game updates it.
    pub fn keep_scoreboard_away(&self, g: &Guest) {
        self.lan
            .shared
            .roster_keep_scoreboard(g.conn, &g.scoreboard);
    }
    /// The guests on `conns` taken out, to hand to another region's hub: a region splitting one off.
    ///
    /// A packet the mods were still to rule on goes with its player, ahead of the ones behind it.
    pub fn hand_guests(&mut self, conns: &[u32]) -> Vec<Guest> {
        for conn in conns {
            if let Some(held) = self.heard.take_if(|held| held.conn == *conn) {
                self.requeue_heard(held);
            }
        }
        let mut out = Vec::new();
        let mut kept = Vec::with_capacity(self.guests.len());
        for mut g in self.guests.take_rows() {
            if conns.contains(&g.conn) && !g.is_virtual_operator() {
                g.advancement_save = Default::default();
                out.push(g);
            } else {
                kept.push(g);
            }
        }
        self.guests.extend(kept);
        out
    }
    /// A region's hub that is merged into this one: its guests and what its tick left. They were never home,
    /// so unlike [`Hub::take_guests_back`] nothing of the server's roster changes hands.
    pub fn take_peer_guests(&mut self, peer: &mut Hub) {
        self.ticks = self.ticks.max(peer.ticks);
        let mut guests = peer.guests.take_rows();
        for guest in &mut guests {
            guest.trace_handoff("merge");
            guest.advancement_save = Default::default();
        }
        self.guests.extend(guests);
        self.hold_guests();
        self.native_menu_events.append(&mut peer.native_menu_events);
        self.native_tracking.append(&mut peer.native_tracking);
        self.attachment_snapshots
            .append(&mut peer.attachment_snapshots);
        self.native_advancement_grants
            .append(&mut peer.native_advancement_grants);
        for (k, v) in peer.item_ids.drain() {
            self.item_ids.entry(k).or_insert(v);
        }
        self.pending_kicks.append(&mut peer.pending_kicks);
        self.restore_guest_order();
    }
    /// The guests in connection order again after regions gave theirs back ([`Hub::take_guests_back`] only
    /// appends).
    pub fn restore_guest_order(&mut self) {
        self.guests.sort_by_connection();
    }
    /// A region hub's guests back, with what its tick left for this hub.
    pub fn take_guests_back(&mut self, region: &mut Hub) {
        self.ticks = self.ticks.max(region.ticks);
        // What the server sent their clients of the scoreboard meanwhile.
        let mut guests = region.guests.take_rows();
        for g in &mut guests {
            g.advancement_save = Default::default();
            if let Some(view) = self.lan.shared.roster_return_scoreboard(g.conn) {
                g.scoreboard = view;
            }
        }
        self.guests.extend(guests);
        self.hold_guests();
        self.native_menu_events
            .append(&mut region.native_menu_events);
        self.native_tracking.append(&mut region.native_tracking);
        self.attachment_snapshots
            .append(&mut region.attachment_snapshots);
        self.native_advancement_grants
            .append(&mut region.native_advancement_grants);
        for (k, v) in region.item_ids.drain() {
            self.item_ids.entry(k).or_insert(v);
        }
        self.pending_kicks.append(&mut region.pending_kicks);
    }
    /// Whether the region of an away player handles a packet of theirs on its own thread: all of them. A native
    /// mod's hook for it runs there too, on the region that holds the player (docs/hosting.md, "Native mods with
    /// regions on"). A command is the region's: it runs there, and what it works on elsewhere is sent to the game
    /// that holds it (game/administration/commands/region_scatter.rs). A difficulty change is the region's: it
    /// changes its copy and tells the global tick, which every other region reads (global_tick.rs). So is a
    /// spectator's teleport: a player in another region or level is found in the shared roster, and the spectator
    /// is handed to where they stand. Chat is the region's: the line goes to its own players at once, and to the
    /// others through the server's thread ([`chat::RegionChat`]); the word list behind `text_allowed`
    /// is shared with the server.
    pub fn region_handles(&self, _p: &S) -> bool {
        true
    }
    /// Whether the region of an away player handles one of their held network events: a packet
    /// ([`Hub::region_handles`]), their kick or leave, or a payload of theirs.
    pub fn region_handles_event(&self, event: &NetEvent) -> bool {
        match event {
            NetEvent::Packet(_, p, _) => self.region_handles(p),
            NetEvent::Kicked { .. } | NetEvent::Left(..) => true,
            NetEvent::RawPayload(delivery) => delivery.conn.is_some(),
            NetEvent::Duplicate(_) | NetEvent::Joined(_) => false,
        }
    }
    /// The region's own network: the events the server's hub held for its players ([`AwayInbox`]), taken at the
    /// region's own tick, in order for each player, up to the first one the server's thread has to see (a
    /// command): that one and every later event of its connection wait for it. A join never comes this way (the
    /// server's thread admits a player, and hands them to the region that owns where they stand); a leave does,
    /// and is the region's: it saves the player and tells the others (the list, the entity, the line).
    pub fn poll_region(&mut self, ctx: &mut TickCtx) -> Vec<HostEvent> {
        self.end_refreshes();
        let mine: Vec<u32> = self.guests.iter().map(|g| g.conn).collect();
        let inbox = Arc::clone(&self.away_inbox);
        let taken = inbox.take_for(&mine, |e| self.region_handles_event(e));
        self.replay.extend(taken);
        let mut events = self.begin_payload_poll();
        let mut credits = Vec::new();
        for (event, credit) in std::mem::take(&mut self.replay) {
            self.handle_net_event(event, credit, ctx, &mut events, &mut credits);
        }
        self.keep_connections_alive();
        // The event only releases the credits: with none to release there is nothing to send.
        if !credits.is_empty() {
            events.push(HostEvent::InputCredits(credits));
        }
        events
    }
    /// Away connections the server's hub holds a guest for after all (the guest came back by a hand-off that
    /// did not name them): they are the server's again.
    pub fn release_unowned_away(&mut self, owned: &crate::fast_hash::FxHashSet<u32>) {
        let home: Vec<u32> = self
            .away
            .iter()
            .copied()
            .filter(|c| !owned.contains(c) && self.guest(*c).is_some())
            .collect();
        if !home.is_empty() {
            self.release_away_conns(&home);
        }
    }
    /// Some of the players are back: what waited for them is for the next poll, the others stay away.
    pub fn release_away_conns(&mut self, conns: &[u32]) {
        for c in conns {
            self.away.remove(c);
            // What the server sent their client of the scoreboard while another game held them.
            if self.guest(*c).is_some()
                && let Some(view) = self.lan.shared.roster_return_scoreboard(*c)
            {
                self.guests.update_connection(*c, |g| g.scoreboard = view);
            }
        }
        let mine = self.away_inbox.take_all(conns);
        self.replay.extend(mine);
    }
    /// The players are back: what waited for them is for the next poll.
    pub fn release_away(&mut self) {
        let conns: Vec<u32> = self.away.drain().collect();
        let mine = self.away_inbox.take_all(&conns);
        self.replay.extend(mine);
    }
    /// All entities as one client sees them: the world's and the other players.
    /// The level's entity states for the region trackers, by the chunk each was last seen in.
    pub fn lend_trackers(
        &mut self,
        regions: usize,
        region_of: impl Fn((i32, i32)) -> Option<usize>,
    ) -> Vec<Entities> {
        self.entities
            .entry(self.config.dimension.clone())
            .or_default()
            .lend(regions, region_of)
    }
    /// A region tracker for this (region) hub's level.
    pub fn set_tracker(&mut self, tracker: Entities) {
        self.entities.insert(self.config.dimension.clone(), tracker);
    }
    /// A region hub's tracker back in this (the server's) hub's, parked.
    pub fn park_tracker(&mut self, region: &mut Hub) {
        if let Some(t) = region.entities.remove(&region.config.dimension) {
            self.entities
                .entry(self.config.dimension.clone())
                .or_default()
                .park(t);
        }
    }
    /// Drops the chunk encoder caches, per-hub terrain encoder cache, and tracked entity state
    /// held by a recycled region shell without touching shared terrain view definitions or player
    /// assignments.
    pub fn reset_region_shell(&mut self) {
        self.ticks = 0;
        self.pending_kicks.clear();
        self.encoder.forget_cache();
        self.clear_terrain_cache();
        self.entities.clear();
        self.solids.clear();
        self.lids.clear();
        self.clear_lifts();
        self.geysers.clear();
    }
}
