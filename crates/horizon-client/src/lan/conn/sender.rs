//! `PlayerSender` implementation, tab-list tracking, packet staging/ruling, and batched flushing.
use super::*;

impl PlayerSender {
    /// The older release the player's client is on, `None` for the pinned one, whether this connection
    /// translates for it or the proxy in front does.
    pub fn client_release(&self) -> Option<horizon_protocol::adapter::ServerVersion> {
        self.older_client.or(self.info.behind_proxy)
    }

    /// The protocol number of the release the player's client is on ([`Self::client_release`]).
    pub fn client_protocol(&self) -> i32 {
        self.client_release().unwrap_or_default().protocol()
    }

    /// Optional client-reported Horizon build from configuration, for diagnostics only.
    pub(in crate::lan) fn client_build(&self) -> Option<&str> {
        self.info.client_build.as_deref()
    }

    /// This player's far terrain seat, made when its connection entered play.
    pub fn far_seat(&self) -> Option<Arc<crate::lod_net::Seat>> {
        self.info.far.get()?.upgrade()
    }
    /// This player's far terrain seat is `seat`, from now on, for every clone of the sender.
    pub(crate) fn set_far_seat(&self, seat: &Arc<crate::lod_net::Seat>) {
        let _ = self.info.far.set(Arc::downgrade(seat));
    }
    /// The player is about to be told of another level (a `Respawn` or a `Login`):
    /// far terrain judges nothing of it until the tick has settled it there
    /// (`lod_net::Seat::unsettle`). Call it before queueing the packet.
    pub fn level_changing(&self) {
        if let Some(seat) = self.far_seat() {
            seat.unsettle();
        }
    }
    #[cfg(any(test, feature = "test-payload-probe"))]
    pub(crate) fn payload_diagnostic_observer(&self) -> Box<dyn Fn() -> String + Send + Sync> {
        let pending = Arc::downgrade(&self.pending);
        let held = Arc::downgrade(&self.held);
        let (outbox, kind) = match &self.to {
            To::Pool(outbox, _) => (Some(Arc::downgrade(outbox)), "pool"),
            To::Disabled => (None, "disabled"),
            To::Virtual(_) => (None, "virtual"),
            To::Channel(_) => (None, "test channel"),
        };
        Box::new(move || {
            let pending = pending.upgrade().map(|p| p.load(Ordering::Acquire));
            let live = outbox.as_ref().and_then(std::sync::Weak::upgrade);
            let window = live
                .as_ref()
                .map(|o| o.pending.payload_counter().load(Ordering::Acquire))
                .or(pending)
                .map(|p| io_pool::MAX_PENDING.saturating_sub(p));
            let held = match held.upgrade() {
                Some(held) => match held.try_lock() {
                    Ok(h) => format!(
                        "items={} bytes={}",
                        h.len(),
                        h.iter().map(|body| body.len()).sum::<usize>()
                    ),
                    Err(_) => "busy/poisoned".into(),
                },
                None => "owner dropped".into(),
            };
            let outbox = match &outbox {
                Some(_) => live
                    .map(|o| o.diagnostics())
                    .unwrap_or_else(|| "outbox owner dropped".into()),
                None => kind.into(),
            };
            format!(
                "server window={window:?} capacity={} pending_charge={pending:?} (None=owner dropped) held={held} {outbox}",
                io_pool::MAX_PENDING
            )
        })
    }
    /// The immutable codec snapshot and live epochs for this connection.
    pub fn payload_transport(&self) -> &Arc<Transport> {
        &self.payload_transport
    }
    /// Frozen physical framing, used to reject before copying a large raw body.
    pub(crate) fn payload_framing(&self) -> horizon_protocol::connection::Framing {
        self.framing
    }
    pub(crate) fn payload_capacity(&self) -> usize {
        io_pool::MAX_PENDING
    }
    /// A sender whose packets go to `tx` (a test's).
    pub fn new(tx: Sender<Out>, pending: Arc<AtomicUsize>) -> Self {
        Self {
            undrained: Arc::default(),
            pending,
            held: Arc::default(),
            staging: Arc::default(),
            late: Arc::default(),
            taken: Arc::default(),
            framing: horizon_protocol::connection::Framing::Network(None),
            to: To::Channel(tx),
            wire: None,
            payload_transport: Transport::empty(),
            hidden_cauldron_kind: None,
            datapack_offer: None,
            data_map_generation: Arc::default(),
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
            chunk_holds: None,
            packet_counts: Arc::default(),
            connect: None,
            older_client: None,
            info: Arc::default(),
        }
    }
    #[cfg(test)]
    pub(crate) fn new_with_payload_transport(
        tx: Sender<Out>,
        pending: Arc<AtomicUsize>,
        transport: Arc<Transport>,
    ) -> Self {
        let mut sender = Self::new(tx, pending);
        sender.payload_transport = transport;
        sender
    }
    /// Real bounded output queue without socket adoption, for executor tests.
    #[cfg(test)]
    pub(crate) fn payload_executor_test_sender(
        transport: Arc<Transport>,
    ) -> (Self, impl Fn() -> Vec<Vec<u8>>) {
        let pending = Arc::default();
        let outbox = io_pool::Outbox::new(Arc::clone(&pending), false).unwrap();
        let inspect = outbox.clone();
        let sender = Self {
            payload_transport: transport,
            hidden_cauldron_kind: None,
            undrained: Arc::default(),
            pending,
            held: Arc::default(),
            staging: Arc::default(),
            late: Arc::default(),
            taken: Arc::default(),
            framing: horizon_protocol::connection::Framing::Memory,
            to: To::Pool(
                outbox,
                Arc::new(KeepAliveWatch {
                    start: Instant::now(),
                    alive: Arc::new(AtomicI64::new(-1)),
                }),
            ),
            wire: None,
            datapack_offer: None,
            data_map_generation: Arc::default(),
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
            chunk_holds: None,
            packet_counts: Arc::default(),
            connect: None,
            older_client: None,
            info: Arc::default(),
        };
        (sender, move || inspect.queued_contents())
    }
    /// A sender whose keep-alive clock has run out, for hub timeout tests.
    #[cfg(test)]
    pub(crate) fn timed_out_for_test() -> Self {
        let (mut sender, _inspect) = Self::payload_executor_test_sender(Transport::empty());
        let To::Pool(outbox, _) = &sender.to else {
            unreachable!("payload_executor_test_sender uses the pool");
        };
        sender.to = To::Pool(
            outbox.clone(),
            Arc::new(KeepAliveWatch {
                start: Instant::now() - Duration::from_secs(31),
                alive: Arc::new(AtomicI64::new(-1)),
            }),
        );
        sender
    }
    /// A connectionless actor has no writer, queue or packet delivery.
    pub fn disabled() -> Self {
        Self::with_to(To::Disabled)
    }
    /// A virtual operator actor captures feedback and menu packets into an in-memory ring buffer
    /// with no TCP socket or network thread.
    pub fn virtual_capture(sink: Arc<super::super::virtual_op::CaptureSink>) -> Self {
        Self::with_to(To::Virtual(sink))
    }
    /// The virtual operator capture sink, when this sender backs a virtual operator.
    pub fn virtual_sink(&self) -> Option<&Arc<super::super::virtual_op::CaptureSink>> {
        match &self.to {
            To::Virtual(sink) => Some(sink),
            _ => None,
        }
    }
    fn with_to(to: To) -> Self {
        Self {
            undrained: Arc::default(),
            pending: Arc::default(),
            held: Arc::default(),
            staging: Arc::default(),
            late: Arc::default(),
            taken: Arc::default(),
            framing: horizon_protocol::connection::Framing::Network(None),
            to,
            wire: None,
            payload_transport: Transport::empty(),
            hidden_cauldron_kind: None,
            datapack_offer: None,
            data_map_generation: Arc::default(),
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
            chunk_holds: None,
            packet_counts: Arc::default(),
            connect: None,
            older_client: None,
            info: Arc::default(),
        }
    }
    /// The bytes received from and sent to the client on the wire so far.
    pub fn wire_bytes(&self) -> Option<(u64, u64)> {
        self.wire.as_ref().map(|c| {
            (
                c.bytes_in.load(Ordering::Relaxed).max(0) as u64,
                c.bytes_out.load(Ordering::Relaxed).max(0) as u64,
            )
        })
    }
    /// Whether the client has answered no keep-alive for too long.
    pub fn timed_out(&self) -> bool {
        matches!(&self.to, To::Pool(_, watch) if watch.timed_out())
    }
    /// Close the connection now, dropping what is still queued for it.
    pub fn close(&self) {
        self.payload_transport.close();
        if let To::Pool(outbox, _) = &self.to {
            outbox.send(Vec::new(), Some(io_pool::End::Close));
        }
    }
    pub(super) fn held(&self) -> std::sync::MutexGuard<'_, Vec<Body>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// [`io_pool::reserve`] for a body to send, which a failed reservation closes the connection
    /// for. A memory connection (the integrated server's own player, a splitscreen player) is not
    /// bounded, as its outbox isn't (`Outbox::new`'s `capped`): it reads what it is sent as it
    /// comes, and its first view arrives in one burst that can pass MAX_PENDING (a reopened
    /// world's chunks all load from disk at once). Bounding it closed the connection with no
    /// reason, "End of stream": #12849, then again #18313. Keep this exemption.
    fn reserve_body(&self, cost: usize) -> bool {
        if matches!(self.framing, horizon_protocol::connection::Framing::Memory) {
            self.pending.fetch_add(cost, Ordering::AcqRel);
            return true;
        }
        io_pool::reserve(&self.pending, cost)
    }
    /// A body framed ahead of the connection's session ([`Self::prepare_payload`]: a mod's plugin message) under
    /// the id this player's client knows the packet by. 1.21.4 and older number custom_payload one up from
    /// 26.3, so 26.3's id reads there as custom_chat_completions and drops the client. `None` when the client
    /// has no such packet.
    pub fn body_for_client(
        &self,
        state: horizon_protocol::State,
        body: Vec<u8>,
    ) -> Option<Vec<u8>> {
        match self.older_client {
            Some(version) => version.clientbound_body_down(state, body),
            None => Some(body),
        }
    }
    pub fn send(&self, body: Vec<u8>) {
        self.send_body(body.into());
    }
    /// Whether this client was sent `uuid`'s tab list entry and no removal since.
    pub fn has_tab_entry(&self, uuid: u128) -> bool {
        self.tab().listed.contains(&uuid)
    }
    /// A private name belongs to this entry only. Refuse an add still up for a ruling or
    /// an entry about to be removed. Look for just this UUID without cloning the whole list.
    pub(crate) fn set_private_name(&self, uuid: u128, private: bool) -> bool {
        let held = self.held();
        let mut tab = self.tab();
        if !tab.listed.contains(&uuid) {
            return false;
        }
        let mut removed = false;
        let mut check = |change| {
            removed |= matches!(change, TabChange::Clear)
                || matches!(change, TabChange::Remove(id) if id == uuid);
        };
        tab.ruling.iter().copied().for_each(&mut check);
        tab_changes(&held, check);
        if removed {
            return false;
        }
        if private {
            tab.private_names.insert(uuid);
        } else {
            tab.private_names.remove(&uuid);
        }
        true
    }
    pub(crate) fn has_private_name(&self, uuid: u128) -> bool {
        self.tab().private_names.contains(&uuid)
    }
    fn tab(&self) -> std::sync::MutexGuard<'_, Tab> {
        self.info.tab.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Changes whenever a packet changed the client's tab list.
    pub(crate) fn tab_version(&self) -> u64 {
        self.info.tab_version.load(Ordering::Acquire)
    }
    /// The client's tab list, as it is and as the packets still waiting will leave it.
    pub(crate) fn tab_list(&self) -> TabList {
        // The waiting packets first, as where they are handed over.
        let held = self.held();
        let tab = self.tab();
        let now = tab.listed.clone();
        let mut then = now.clone();
        for change in &tab.ruling {
            change.apply(&mut then);
        }
        let version = self.tab_version();
        drop(tab);
        tab_changes(&held, |change| {
            change.apply(&mut then);
        });
        TabList { now, then, version }
    }
    pub(crate) fn mark_left(&self) {
        self.info.left.store(true, Ordering::Release);
    }
    pub(crate) fn has_left(&self) -> bool {
        self.info.left.load(Ordering::Acquire)
    }

    /// Call with the finished packets about to enter the connection's queue, and hold what it
    /// returns until they are in: it follows their tab list packets under one lock, so the set
    /// changes as the queue does, in the queue's order. A packet a mod's ruling cancels never
    /// comes here.
    #[must_use]
    fn note_tab(&self, bodies: &[Body]) -> Option<std::sync::MutexGuard<'_, Tab>> {
        let mut tab = None;
        tab_changes(bodies, |change| {
            let tab = tab.get_or_insert_with(|| self.tab());
            // The override belongs to a single entry on this connection. A removal a
            // mod cancelled never reaches this point and keeps the name in force.
            match change {
                TabChange::Remove(uuid) => {
                    tab.private_names.remove(&uuid);
                }
                TabChange::Clear => tab.private_names.clear(),
                TabChange::Add(_) => {}
            }
            if change.apply(&mut tab.listed) {
                self.info.tab_version.fetch_add(1, Ordering::Release);
            }
        });
        tab
    }

    fn send_body(&self, body: Body) {
        match &self.to {
            To::Disabled => return,
            To::Virtual(sink) => {
                let _order = self.note_tab(std::slice::from_ref(&body));
                for packet in body.packets() {
                    sink.record_packet(packet);
                }
                return;
            }
            _ => {}
        }
        let from_mod = sent_by_mod();
        // A run a ruling could reach goes out as its packets, each ruled on its own (see
        // `expand_run_for_ruling`); any other run goes whole and is framed packet by packet.
        for body in cauldron_wire::project(body, self.hidden_cauldron_kind) {
            for body in expand_run_for_ruling(body, from_mod) {
                let body = body.marked(from_mod);
                if !self.reserve_body(io_pool::charge(body.retained())) {
                    self.close();
                    return;
                }
                self.count_body(&body);
                self.stage_if_watched(&body);
                if HOLDING.get() || self.staging() {
                    self.held().push(body);
                } else {
                    self.flush();
                    let _order = self.note_tab(std::slice::from_ref(&body));
                    match &self.to {
                        To::Disabled | To::Virtual(_) => {}
                        To::Channel(tx) => {
                            // As one body at a time was: a run's packets each as a packet.
                            if matches!(body, Body::Run(_)) {
                                for packet in body.into_packets() {
                                    drop(tx.send(Out::Packet(packet)));
                                }
                            } else {
                                drop(tx.send(Out::Packet(body.into_vec())));
                            }
                        }
                        To::Pool(outbox, _) => outbox.send(vec![body], None),
                    }
                }
            }
        }
    }
    /// Count a body: each packet of a run under its own id.
    fn count_body(&self, body: &Body) {
        if super::super::packet_counts::counting() {
            for packet in body.packets() {
                self.packet_counts.add_body(packet);
            }
        }
    }
    /// Packets queued for the network thread or held by the tick, and their bytes.
    pub fn queued(&self) -> (usize, usize) {
        if matches!(self.to, To::Disabled | To::Virtual(_)) {
            return (0, 0);
        }
        let waiting = match &self.to {
            To::Pool(outbox, _) => outbox.queued(),
            To::Channel(_) | To::Disabled | To::Virtual(_) => 0,
        };
        (
            waiting + self.held().len(),
            self.pending.load(Ordering::Relaxed),
        )
    }
    /// The bodies held by this sender during a test tick, before the channel path flattens them.
    #[cfg(test)]
    pub(crate) fn held_bodies(&self) -> Vec<Body> {
        self.held().clone()
    }
    /// Whether the tick holds packets it has not handed to the network thread yet.
    pub fn flush_pending(&self) -> bool {
        !matches!(self.to, To::Disabled | To::Virtual(_)) && !self.held().is_empty()
    }
    /// Several packets in order, as [`Self::send`] each: under one lock
    /// while the tick holds them. Shared bodies stay shared up to the wire.
    pub fn send_many<B: Into<Body>>(&self, bodies: impl IntoIterator<Item = B>) {
        match &self.to {
            To::Disabled => return,
            To::Virtual(sink) => {
                for body in bodies {
                    let body = body.into();
                    let _order = self.note_tab(std::slice::from_ref(&body));
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
                return;
            }
            _ => {}
        }
        if !HOLDING.get() && !self.staging() {
            bodies
                .into_iter()
                .for_each(|body| self.send_body(body.into()));
            return;
        }
        let from_mod = sent_by_mod();
        let mut held = self.held();
        // Each body is projected and held, their charges are reserved as one sum, then they are counted: the
        // same bodies in the same order and the same budget as one body at a time.
        let start = held.len();
        let mut cost = 0usize;
        for body in bodies {
            let body = body.into();
            for body in cauldron_wire::project(body, self.hidden_cauldron_kind) {
                for body in expand_run_for_ruling(body, from_mod) {
                    let body = Body::marked(body, from_mod);
                    cost = cost.saturating_add(io_pool::charge(body.retained()));
                    held.push(body);
                }
            }
        }
        if self.reserve_body(cost) {
            for body in &held[start..] {
                self.count_body(body);
            }
            // A body of a watched id starts staging, as the one-body send does.
            if held[start..].iter().any(body_watched) {
                self.set_staging(true);
            }
            // A watched id starts staging, as [`Self::send_body`] does: it and the rest of the
            // batch wait for the ruling.
            if super::super::outgoing_watch::any() {
                for body in &held[start..] {
                    self.stage_if_watched(body);
                }
            }
            return;
        }
        // A sum the budget does not take: reserve body by body, so the connection closes at the same body and
        // keeps the ones before it.
        let bodies: Vec<Body> = held.drain(start..).collect();
        for body in bodies {
            if !self.reserve_body(io_pool::charge(body.retained())) {
                self.close();
                return;
            }
            self.count_body(&body);
            self.stage_if_watched(&body);
            held.push(body);
        }
    }
    /// Hand the held packets to the network thread, unless a mod still has to rule on them
    /// ([`Self::set_staging`]): the game's per-tick [`Self::release_ruled`] hands those over.
    pub fn flush(&self) {
        if !self.staging() {
            self.deliver_held();
        }
    }
    /// Whether the held packets wait for the game's ruling.
    pub fn staging(&self) -> bool {
        self.staging.load(Ordering::Relaxed)
    }
    /// Start or stop holding every packet sent to this player (also outside a tick's [`Holding`])
    /// for the mods' `server_packet` ruling. A send of a watched packet id starts it (see
    /// [`super::super::outgoing_watch`]); the game's tick ends it when it takes the packets.
    pub fn set_staging(&self, on: bool) {
        self.staging.store(on, Ordering::Relaxed);
    }
    /// A watched packet starts staging: it and everything sent after it wait, so nothing overtakes
    /// it. What was sent before it is already out (or held by the tick, and ruled with it).
    fn stage_if_watched(&self, body: &Body) {
        if body_watched(body) {
            self.set_staging(true);
        }
    }
    /// The packets held for the ruling, in order, taken out of the queue. A run held
    /// whole (no watch matched it when it was queued, but one may match a packet in it
    /// by ruling time) is taken as its packets, each ruled on its own: the run's charge
    /// is handed back and its packets' taken instead, and `taken` counts packets, so
    /// the ruling's counts and charges match the send path's expansion of a watched run.
    /// A payload published while staging recorded its place as a count of held bodies;
    /// unpacking a run turns one body into many packets, so its place is remapped to
    /// packets here, in the same step, before a payload published against the new
    /// `taken` can read the old count.
    pub fn take_staged(&self) -> Vec<Body> {
        // The late list first, as in `publish` and `release_ruled`: the drain, the remap
        // and the new `taken` are one step a publishing payload cannot land between.
        let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
        let taken_before = self.taken.load(Ordering::Relaxed);
        let held_bodies = {
            let mut held = self.held();
            let mut tab = self.tab();
            tab_changes(&held, |change| tab.ruling.push(change));
            std::mem::take(&mut *held)
        };
        let mut staged = Vec::with_capacity(held_bodies.len());
        // How many packets each held body was taken as: a run dropped for want of budget
        // (below) counts none, so a late place behind it lands behind what was taken.
        let mut taken_as = Vec::with_capacity(held_bodies.len());
        for body in held_bodies {
            if matches!(body, Body::Run(_)) {
                let cost = io_pool::charge(body.retained());
                let unpacked = body.unpack();
                self.pending.fetch_sub(cost, Ordering::AcqRel);
                let sum = unpacked.iter().fold(0usize, |sum, packet| {
                    sum.saturating_add(io_pool::charge(packet.retained()))
                });
                if !self.reserve_body(sum) {
                    // Uncharged, these packets are not handed out: a ruling that cancelled
                    // or replaced one would refund a charge never taken (as `send` drops
                    // the body it could not reserve).
                    self.close();
                    taken_as.push(0);
                    continue;
                }
                taken_as.push(unpacked.len());
                staged.extend(unpacked);
            } else {
                taken_as.push(1);
                staged.push(body);
            }
        }
        // `before[i]` is how many packets the first `i` held bodies were taken as. A late
        // payload at or behind `taken_before` was already remapped by an earlier take.
        let mut before = Vec::with_capacity(taken_as.len() + 1);
        let mut total = 0usize;
        before.push(total);
        for count in &taken_as {
            total += count;
            before.push(total);
        }
        for payload in late.iter_mut() {
            if let Some(at) = payload.at.checked_sub(taken_before) {
                payload.at = taken_before + before[at.min(taken_as.len())];
            }
        }
        self.taken
            .store(taken_before + staged.len(), Ordering::Relaxed);
        staged
    }
    /// The mods' ruling on packets [`Self::take_staged`] took: kept ones go out as they were,
    /// cancelled ones are dropped, replaced ones go out with their new bytes (id included), all
    /// ahead of what was sent meanwhile, then everything held is handed to the network thread.
    pub fn release_ruled(&self, ruled: impl IntoIterator<Item = (Body, Ruling)>) {
        let mut out = Vec::new();
        // Where each packet that was ruled on starts in `out`, so a payload sent before it stays before it.
        let mut starts = Vec::new();
        for (body, ruling) in ruled {
            starts.push(out.len());
            match ruling {
                Ruling::Keep => out.push(body),
                Ruling::Cancel => self.refund(&body),
                Ruling::Replace(bytes) => {
                    self.refund(&body);
                    let new = Body::from(bytes);
                    if !self.reserve_body(io_pool::charge(new.retained())) {
                        self.close();
                        return;
                    }
                    out.push(new);
                }
            }
        }
        let ruled_len = out.len();
        let ruled_count = starts.len();
        starts.push(ruled_len);
        // The late list stays locked until staging has ended: a payload published meanwhile either
        // is in this drain or sees staging off and goes out by itself, never parked behind it.
        let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
        let late_now = std::mem::take(&mut *late);
        self.taken.store(0, Ordering::Relaxed);
        let mut rest = out;
        rest.append(&mut self.held());
        self.deliver_in_order(rest, late_now, |at| match at.checked_sub(ruled_count) {
            None => starts[at],
            Some(after) => ruled_len + after,
        });
        self.tab().ruling.clear();
        // Only now: what a mod sent while it ruled stayed behind what it ruled on.
        self.set_staging(false);
        drop(late);
    }
    /// Hand `rest` over with each late payload between the packets sent before and after it: `place`
    /// turns a payload's recorded position into an index of `rest`.
    fn deliver_in_order(
        &self,
        mut rest: Vec<Body>,
        late: Vec<LatePayload>,
        place: impl Fn(usize) -> usize,
    ) {
        // `late` is in sending order: each goes in right after the packets sent before it.
        let mut done = 0;
        for payload in late {
            let at = place(payload.at).clamp(done, done + rest.len());
            let mut segment: Vec<Body> = rest.drain(..at - done).collect();
            done = at;
            self.deliver_bodies(&mut segment);
            self.publish_late(payload);
        }
        self.deliver_bodies(&mut rest);
    }
    /// Hand `bodies` to the network thread, in order.
    fn deliver_bodies(&self, bodies: &mut Vec<Body>) {
        if bodies.is_empty() {
            return;
        }
        let _order = match &self.to {
            To::Disabled => None,
            _ => self.note_tab(bodies),
        };
        match &self.to {
            To::Disabled => bodies.clear(),
            To::Virtual(sink) => {
                for body in bodies.drain(..) {
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
            }
            To::Channel(tx) => drop(tx.send(unshared(std::mem::take(bodies)))),
            To::Pool(outbox, _) => outbox.send_from(bodies, None),
        }
    }
    /// Queue a payload (or bundle) that waited for a ruling, with the charge it reserved.
    fn publish_late(&self, payload: LatePayload) {
        if let To::Pool(outbox, _) = &self.to {
            // A refused payload gives its charge back itself, as it drops.
            match payload.body {
                LatePayloadBody::Single(bytes, cost) => {
                    outbox.publish(bytes, cost);
                }
                LatePayloadBody::Bundle(packets) => {
                    outbox.publish_many(packets);
                }
            }
        }
    }
    /// Give back what a body that is not sent was charged.
    fn refund(&self, body: &Body) {
        self.pending
            .fetch_sub(io_pool::charge(body.retained()), Ordering::AcqRel);
    }
    pub(super) fn deliver_held(&self) {
        let mut held = self.held();
        if held.is_empty() {
            return;
        }
        let _order = match &self.to {
            To::Disabled => None,
            _ => self.note_tab(&held),
        };
        match &self.to {
            To::Disabled => held.clear(),
            To::Virtual(sink) => {
                for body in held.drain(..) {
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
            }
            To::Channel(tx) => drop(tx.send(unshared(std::mem::take(&mut *held)))),
            To::Pool(outbox, _) => outbox.send_from(&mut held, None),
        }
        if held.capacity() > 512 {
            held.shrink_to(64);
        }
    }
    /// Send a play disconnect with this reason after what was sent before,
    /// then close.
    pub fn disconnect(&self, reason: horizon_core::nbt::Tag) {
        self.payload_transport.close();
        {
            // What was held and the payloads parked behind it, in the order they were sent.
            let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
            let late_now = std::mem::take(&mut *late);
            let held = std::mem::take(&mut *self.held());
            let taken = self.taken.swap(0, Ordering::Relaxed);
            self.deliver_in_order(held, late_now, |at| at.saturating_sub(taken));
        }
        match &self.to {
            To::Disabled => {}
            To::Virtual(sink) => sink.record_disconnect(&reason),
            To::Channel(tx) => drop(tx.send(Out::Disconnect(reason))),
            To::Pool(outbox, _) => {
                let body = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
                let body = Body::from(body);
                if !self.reserve_body(io_pool::charge(body.retained())) {
                    self.close();
                    return;
                }
                self.count_body(&body);
                outbox.send(vec![body], Some(io_pool::End::Disconnect));
            }
        }
    }
}

/// What `bodies` do to the client's tab list, in order.
pub(super) fn tab_changes(bodies: &[Body], mut each: impl FnMut(TabChange)) {
    use horizon_protocol::ids::play::clientbound as pid;
    let mut see = |packet: &[u8]| {
        let mut reader = horizon_protocol::buf::Reader::new(packet);
        let Ok(id) = reader.varint() else {
            return;
        };
        let payload = &packet[reader.position()..];
        if id == pid::START_CONFIGURATION {
            each(TabChange::Clear);
            return;
        }
        // Only an update that adds matters: its first action bit.
        let adds = id == pid::PLAYER_INFO_UPDATE && payload.first().is_some_and(|a| a & 1 != 0);
        if !adds && id != pid::PLAYER_INFO_REMOVE {
            return;
        }
        match play::Clientbound::decode(id, payload) {
            Ok(play::Clientbound::PlayerInfoUpdate(p)) => {
                p.entries.iter().for_each(|e| each(TabChange::Add(e.uuid)));
            }
            Ok(play::Clientbound::PlayerInfoRemove(p)) => {
                p.uuids.into_iter().for_each(|u| each(TabChange::Remove(u)));
            }
            _ => {}
        }
    };
    // Borrow each packet where it lies, including those in a shared run.
    for body in bodies {
        match body {
            Body::Run(run) => run.packets().for_each(&mut see),
            one => see(one),
        }
    }
}

/// Whether a mod's hook is running on this thread while a mod watches outgoing packets: what is
/// sent now is marked ([`Body::marked`]) so `server_packet` can tell the mod's own sends.
pub(super) fn sent_by_mod() -> bool {
    super::super::outgoing_watch::any() && mod_api::content::crash::current_native_mod().is_some()
}

/// A run as it goes out: itself, unless a mod's ruling could reach its packets, when it is
/// its packets as bodies of their own, each ruled on (and marked) on its own as a body for
/// one packet was. That is when a packet in it is of a watched id, or it was sent while a
/// mod's hook was running (its packets must carry the mark a run cannot). With nothing
/// watched this costs one atomic read.
pub(super) fn expand_run_for_ruling(body: Body, from_mod: bool) -> OneOrMany {
    if !matches!(body, Body::Run(_)) || !super::super::outgoing_watch::any() {
        return OneOrMany::One(Some(body));
    }
    if !from_mod && !body_watched(&body) {
        return OneOrMany::One(Some(body));
    }
    OneOrMany::Many(body.unpack().into_iter())
}

/// Whether any packet of `body` is of an id a mod watches.
pub(super) fn body_watched(body: &Body) -> bool {
    super::super::outgoing_watch::any()
        && body
            .packets()
            .into_iter()
            .any(super::super::outgoing_watch::watched_body)
}

/// Held bodies as a test's channel gives them: each packet its own bytes.
pub(super) fn unshared(held: Vec<Body>) -> Out {
    Out::Packets(
        held.into_iter()
            .flat_map(|body| body.into_packets())
            .collect(),
    )
}

/// Hand every player's held packets to their network threads, waking each
/// thread once: a wake-up costs a system call, and on a busy machine often
/// the rest of the core's time slice. Each player's packets keep their order,
/// also with what is sent to it next.
pub fn flush_all<'a>(senders: impl IntoIterator<Item = &'a PlayerSender>) {
    let mut wake: Vec<&Arc<io_pool::Worker>> = Vec::new();
    for s in senders {
        if s.staging() {
            continue;
        }
        let mut held = s.held();
        if held.is_empty() {
            continue;
        }
        let _order = match &s.to {
            To::Disabled => None,
            _ => s.note_tab(&held),
        };
        match &s.to {
            To::Disabled => held.clear(),
            To::Virtual(sink) => {
                for body in held.drain(..) {
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
            }
            To::Channel(tx) => drop(tx.send(unshared(std::mem::take(&mut *held)))),
            To::Pool(outbox, _) => {
                if let Some(worker) = outbox.push_from(&mut held, None)
                    && !wake.iter().any(|w| Arc::ptr_eq(w, worker))
                {
                    wake.push(worker);
                }
            }
        }
        if held.capacity() > 512 {
            held.shrink_to(64);
        }
    }
    wake.into_iter().for_each(|w| w.wake());
}
