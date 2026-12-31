//! Play-phase receive loop, keep-alive lookahead, bundle staging, and application payloads.
use super::*;

/// One still-open bundle packet: wire id, raw frame bytes and the decoded value.
pub(super) type BundleEntry = (i32, Vec<u8>, play::Clientbound);

/// Bytes an open bundle retains per packet: the raw frame, the decoded packet,
/// the entry slot and the event the packet will become. The final `Event::Bundle`
/// is charged the sum of its events' [`Event::ingress_charge`]s, so this keeps
/// the pre-acceptance check on the same order as the channel's own accounting.
pub(super) fn bundle_entry_bytes(payload_capacity: usize, packet: &play::Clientbound) -> usize {
    use std::mem::size_of;
    payload_capacity
        .saturating_add(size_of::<play::Clientbound>())
        .saturating_add(packet.owned_heap_bytes())
        .saturating_add(size_of::<Event>())
        .saturating_add(size_of::<BundleEntry>())
        .saturating_add(8 * size_of::<(Event, ingress::ReceiveLease<Event>, usize, usize)>())
}

/// Route one game event either straight to the channel or into the open
/// bundle. A bundle is published once, after its closing delimiter, so the
/// game can only ever receive it whole.
pub(super) fn emit(
    send: &ingress::Producer<Event>,
    batch: &mut Option<Vec<Event>>,
    event: Event,
) -> bool {
    match batch {
        Some(events) => {
            events.push(event);
            true
        }
        None => send.send(event).is_ok(),
    }
}

pub(super) fn bundle_refusal(refused: ingress::Refused<Event>) -> Reason {
    refusal_reason(refused.reason)
}

pub(super) fn refusal_reason(refusal: ingress::Refusal) -> Reason {
    match refusal {
        ingress::Refusal::Pressure => Reason::plain("bundle exceeds the incoming byte budget"),
        ingress::Refusal::Closed => Reason::plain("Disconnected"),
    }
}

/// Maximum raw bytes buffered while waiting for the ingress queue to drain so
/// `KeepAlive` packets queued behind gameplay packets can still be answered.
pub(super) const KEEPALIVE_LOOKAHEAD_BYTES: usize = 4 * 1024 * 1024;
/// How long each lookahead socket read waits before re-checking whether the
/// ingress queue has room or closed.
pub(super) const KEEPALIVE_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Holds raw packets read ahead while the ingress queue is full, so play
/// `KeepAlive` packets behind them are still answered immediately without
/// reordering gameplay packets or relaxing the channel's byte budget.
pub(super) struct KeepAliveLookahead {
    deferred: VecDeque<(i32, Vec<u8>, bool)>,
    deferred_bytes: usize,
    pending_error: Option<Reason>,
    bundle_open: bool,
}

impl KeepAliveLookahead {
    pub(super) fn new() -> Self {
        Self {
            deferred: VecDeque::new(),
            deferred_bytes: 0,
            pending_error: None,
            bundle_open: false,
        }
    }

    pub(super) fn take_error(&mut self) -> Option<Reason> {
        self.pending_error.take()
    }

    pub(super) fn pop_front(&mut self) -> Option<(i32, Vec<u8>, bool)> {
        let entry = self.deferred.pop_front()?;
        self.deferred_bytes = self
            .deferred_bytes
            .saturating_sub(Self::entry_bytes(&entry.1));
        if self.deferred.is_empty() {
            self.bundle_open = false;
        }
        Some(entry)
    }

    pub(super) fn push_back(&mut self, id: i32, payload: Vec<u8>, already_answered: bool) {
        self.deferred_bytes = self
            .deferred_bytes
            .saturating_add(Self::entry_bytes(&payload));
        self.deferred.push_back((id, payload, already_answered));
    }

    pub(super) fn entry_bytes(payload: &[u8]) -> usize {
        std::mem::size_of::<(i32, Vec<u8>, bool)>().saturating_add(payload.len())
    }

    pub(super) fn wait_for_room(
        &mut self,
        reader: &mut ConnReader,
        shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
        recorder: &RecorderSlot,
        send: &ingress::Producer<Event>,
        lang: &Language,
        event: Event,
        map_refusal: impl FnOnce(ingress::Refused<Event>) -> Reason,
    ) -> Result<(), Reason> {
        let event = match send.send(event) {
            Ok(()) => return Ok(()),
            Err(refused)
                if refused.reason == ingress::Refusal::Closed || !send.fits(&refused.value) =>
            {
                return Err(map_refusal(refused));
            }
            Err(refused) => refused.value,
        };
        if self.pending_error.is_some() {
            return send.send_waiting(event).map_err(map_refusal);
        }
        let previous = reader.read_timeout().unwrap_or(None);
        let result = self.poll_for_room(
            reader,
            shared_writer,
            recorder,
            send,
            lang,
            event,
            previous,
            map_refusal,
        );
        let _ = reader.set_deadline(None, previous.unwrap_or(Duration::ZERO));
        let _ = reader.set_read_timeout(previous);
        result
    }

    pub(super) fn poll_for_room(
        &mut self,
        reader: &mut ConnReader,
        shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
        recorder: &RecorderSlot,
        send: &ingress::Producer<Event>,
        lang: &Language,
        mut event: Event,
        previous: Option<Duration>,
        map_refusal: impl FnOnce(ingress::Refused<Event>) -> Reason,
    ) -> Result<(), Reason> {
        let mut last_bytes_in = reader.counters.bytes_in.load(Ordering::Relaxed);
        let mut last_byte_at = std::time::Instant::now();
        loop {
            match send.send(event) {
                Ok(()) => return Ok(()),
                Err(refused) if refused.reason == ingress::Refusal::Closed => {
                    return Err(map_refusal(refused));
                }
                Err(refused) => {
                    event = refused.value;
                }
            }
            if self.deferred_bytes >= KEEPALIVE_LOOKAHEAD_BYTES {
                return send.send_waiting(event).map_err(map_refusal);
            }
            let poll_deadline = std::time::Instant::now() + KEEPALIVE_POLL_INTERVAL;
            let _ = reader.set_deadline(Some(poll_deadline), KEEPALIVE_POLL_INTERVAL);
            let read = reader.recv();
            let now_bytes = reader.counters.bytes_in.load(Ordering::Relaxed);
            if now_bytes != last_bytes_in {
                last_bytes_in = now_bytes;
                last_byte_at = std::time::Instant::now();
            }
            match read {
                Ok((id, payload)) => {
                    if id == horizon_protocol::ids::play::clientbound::BUNDLE_DELIMITER {
                        self.bundle_open = !self.bundle_open;
                        self.push_back(id, payload, false);
                        continue;
                    }
                    if !self.bundle_open
                        && id == horizon_protocol::ids::play::clientbound::KEEP_ALIVE
                        && let Ok(packet) = play::Clientbound::decode(id, &payload)
                        && matches!(packet, play::Clientbound::KeepAlive(_))
                    {
                        if let play::Clientbound::KeepAlive(ref k) = packet
                            && let Some(w) = shared_writer.lock().unwrap().as_mut()
                        {
                            let _ = w.send(&play::Serverbound::KeepAlive(k.clone()).encode());
                        }
                        if self.deferred.is_empty() {
                            if let Some(rec) = recorder.lock().unwrap().as_ref()
                                && rec.is_active()
                            {
                                rec.received(&packet, id, &payload);
                            }
                        } else {
                            // Keep recorder stream order intact when earlier packets are already deferred.
                            self.push_back(id, payload, true);
                        }
                        continue;
                    }
                    self.push_back(id, payload, false);
                }
                Err(err) if err.is_timed_out() => {
                    if let Some(limit) = previous
                        && last_byte_at.elapsed() >= limit
                    {
                        self.pending_error = Some(connection_lost(err, lang));
                        return send.send_waiting(event).map_err(map_refusal);
                    }
                }
                Err(err) => {
                    // Retain the read error until the waiting event and any
                    // deferred packets (such as Disconnect or Transfer) drain
                    // in order.
                    self.pending_error = Some(connection_lost(err, lang));
                    return send.send_waiting(event).map_err(map_refusal);
                }
            }
        }
    }
}

/// Route one event the game must not lose: into the open bundle, or waiting
/// for room outside one, as `deliver` does (#18380).
pub(super) fn emit_waiting(
    lookahead: &mut KeepAliveLookahead,
    reader: &mut ConnReader,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    recorder: &RecorderSlot,
    send: &ingress::Producer<Event>,
    lang: &Language,
    batch: &mut Option<Vec<Event>>,
    event: Event,
) -> Result<(), Reason> {
    match batch {
        Some(events) => {
            events.push(event);
            Ok(())
        }
        None => lookahead.wait_for_room(reader, shared_writer, recorder, send, lang, event, |r| {
            refusal(r, lang)
        }),
    }
}

/// Publish a closed bundle as one channel item. Waiting for room keeps a
/// stalled game from turning a bundle into a connection failure (#18380); a
/// refusal still means the game never received it.
pub(super) fn publish_bundle(
    lookahead: &mut KeepAliveLookahead,
    reader: &mut ConnReader,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    recorder: &RecorderSlot,
    send: &ingress::Producer<Event>,
    lang: &Language,
    events: Vec<Event>,
) -> Result<(), Reason> {
    lookahead.wait_for_room(
        reader,
        shared_writer,
        recorder,
        send,
        lang,
        Event::Bundle(events.into_boxed_slice()),
        bundle_refusal,
    )
}

/// Defensive fallback for 1.21.1-layout `player_position` packets (`34..=38` bytes:
/// `x: f64, y: f64, z: f64, yaw: f32, pitch: f32, flags: u8, teleport: VarInt`).
pub(super) fn decode_legacy_player_position(payload: &[u8]) -> Option<play::PlayerPosition> {
    if !(34..=38).contains(&payload.len()) {
        return None;
    }
    let mut r = horizon_protocol::buf::Reader::new(payload);
    let x = r.f64().ok()?;
    let y = r.f64().ok()?;
    let z = r.f64().ok()?;
    let yaw = r.f32().ok()?;
    let pitch = r.f32().ok()?;
    let flags = r.u8().ok()?;
    let teleport = r.varint().ok()?;
    if r.remaining() != 0 {
        return None;
    }
    if !x.is_finite() || !y.is_finite() || !z.is_finite() || !yaw.is_finite() || !pitch.is_finite()
    {
        return None;
    }
    let f = i32::from(flags);
    Some(play::PlayerPosition {
        teleport,
        position: [x, y, z],
        delta: [0.0; 3],
        yaw,
        pitch,
        relatives: f | ((f & 7) << 5),
    })
}

pub(super) fn receive_play(
    reader: &mut ConnReader,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    configuring: &Arc<AtomicBool>,
    play_epoch: &Arc<AtomicU64>,
    lang: &Language,
    send: &ingress::Producer<Event>,
    cookies: &Cookies,
    far: &crate::lod_net::Inbox,
    resources: &ItemData,
    recorder: &RecorderSlot,
    payloads: &Arc<crate::raw_payloads::Transport>,
) -> Result<Reason, Reason> {
    // PacketBundlePacker.decode / BundlerInfo.startPacketBundling: a delimiter
    // opens a bundle, and the closing one hands every packet between them on
    // together. Vanilla holds at most 4096 sub-packets. While a bundle is open
    // its raw payloads and decoded packets are outside the ingress channel, so
    // they are counted against the channel's remaining budget before they are
    // kept; the closed bundle then travels as one channel item.
    let mut pending: VecDeque<BundleEntry> = VecDeque::new();
    let mut lookahead = KeepAliveLookahead::new();
    let mut bundling: Option<Vec<BundleEntry>> = None;
    let mut bundle_bytes = 0usize;
    let mut batch: Option<Vec<Event>> = None;
    let mut batch_left = 0usize;
    loop {
        let mut already_answered = false;
        let (id, payload, packet) = if let Some(packet) = pending.pop_front() {
            packet
        } else {
            let (id, payload) = match lookahead.pop_front() {
                Some((id, payload, answered)) => {
                    already_answered = answered;
                    (id, payload)
                }
                None => {
                    if let Some(err) = lookahead.take_error() {
                        return Err(err);
                    }
                    reader.recv().map_err(|e| connection_lost(e, lang))?
                }
            };
            if id == EXPORT_FENCE && reader.is_memory() && payload.len() == size_of::<u64>() {
                lookahead.wait_for_room(
                    reader,
                    shared_writer,
                    recorder,
                    send,
                    lang,
                    Event::Packet(Box::new(play::Clientbound::Unknown(id, payload))),
                    |r| refusal(r, lang),
                )?;
                continue;
            }
            let packet = match play::Clientbound::decode_with_payload_codecs(
                id,
                &payload,
                &payloads.local.codecs,
            ) {
                Ok(p) => p,
                Err(err) => {
                    if id == horizon_protocol::ids::play::clientbound::PLAYER_POSITION
                        && (34..=38).contains(&payload.len())
                        && shared_writer
                            .lock()
                            .unwrap()
                            .as_ref()
                            .is_some_and(|w| !w.server_version().is_pinned_layout())
                        && let Some(pos) = decode_legacy_player_position(&payload)
                    {
                        log::warn!(
                            "Decoded 1.21.1-layout player_position ({}B) via legacy fallback",
                            payload.len(),
                        );
                        play::Clientbound::PlayerPosition(pos)
                    } else {
                        if id == horizon_protocol::ids::play::clientbound::CUSTOM_PAYLOAD {
                            return Err(Reason::exception(
                                format!("custom play payload refused: {err}"),
                                err.to_string(),
                            ));
                        }
                        let name = horizon_protocol::ids::name(
                            horizon_protocol::State::Play,
                            horizon_protocol::Direction::Clientbound,
                            id,
                        )
                        .unwrap_or("?");
                        let _ = send.send(Event::DecodeError(format!(
                            "{name} ({}B): {err}",
                            payload.len()
                        )));
                        continue;
                    }
                }
            };
            if matches!(&packet, play::Clientbound::BundleDelimiter(_)) {
                match bundling.take() {
                    Some(bundle) if bundle.is_empty() => {}
                    Some(bundle) => {
                        // `bundle_bytes` stays: what its references expand to adds to it.
                        batch = Some(Vec::with_capacity(bundle.len()));
                        batch_left = bundle.len();
                        pending.extend(bundle);
                    }
                    None => {
                        bundling = Some(Vec::new());
                        bundle_bytes = 0;
                    }
                }
                continue;
            }
            if let Some(bundle) = bundling.as_mut() {
                // BundlerInfo.verifyNonTerminalPacket: a terminal packet would
                // leave the rest of the bundle unapplied. For this client the
                // only terminal play packet is StartConfiguration.
                if matches!(&packet, play::Clientbound::StartConfiguration(_)) {
                    return Err(Reason::exception(
                        "terminal packet in a bundle",
                        "terminal packet in a bundle",
                    ));
                }
                let entry = bundle_entry_bytes(payload.capacity(), &packet);
                // The queue's backlog is the game's to drain, so wait for it
                // as other packets do. Only a bundle that could never fit is
                // refused.
                send.wait_for_bytes(bundle_bytes.saturating_add(entry))
                    .map_err(refusal_reason)?;
                if bundle.len() >= 4096 {
                    return Err(Reason::exception(
                        "Too many packets in a bundle",
                        "Too many packets in a bundle",
                    ));
                }
                bundle_bytes = bundle_bytes.saturating_add(entry);
                bundle.push((id, payload, packet));
                continue;
            }
            (id, payload, packet)
        };
        // A reference becomes its chunk here, before anything records or applies it.
        let (id, payload, packet) = match crate::chunk_ref_net::ingress(&payload, &packet) {
            crate::chunk_ref_net::Ingress::Pass => (id, payload, packet),
            crate::chunk_ref_net::Ingress::Chunk(payload, packet) => {
                // In a closed bundle the chunk is staged like any entry of it.
                if batch.is_some() {
                    bundle_bytes = bundle_bytes
                        .saturating_add(bundle_entry_bytes(payload.capacity(), &packet));
                    if send.stats().reserved_bytes.saturating_add(bundle_bytes) > send.capacity() {
                        return Err(Reason::plain("bundle exceeds the incoming byte budget"));
                    }
                }
                (
                    horizon_protocol::ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT,
                    payload,
                    *packet,
                )
            }
            crate::chunk_ref_net::Ingress::Miss(miss) => {
                if let Some(w) = shared_writer.lock().unwrap().as_mut() {
                    let _ = w.send(&miss.encode());
                }
                (id, payload, packet)
            }
        };
        if let Some(rec) = recorder.lock().unwrap().as_ref()
            && rec.is_active()
        {
            rec.received(&packet, id, &payload);
        }
        let reply = |p: play::Serverbound| {
            if let Some(w) = shared_writer.lock().unwrap().as_mut() {
                let _ = w.send(&p.encode());
            }
        };
        match packet {
            play::Clientbound::KeepAlive(k) => {
                if !already_answered {
                    reply(play::Serverbound::KeepAlive(k));
                }
            }
            play::Clientbound::ResourcePackPush(p) => {
                let _ = emit(send, &mut batch, Event::PackPush(p));
            }
            play::Clientbound::ResourcePackPop(p) => {
                let _ = emit(send, &mut batch, Event::PackPop(p.id));
            }
            play::Clientbound::StartConfiguration(_) => {
                payloads.wait_main();
                payloads.begin_configuration();
                let next_epoch = {
                    // The game encodes its answers by `configuring`, read under this
                    // lock: it turns only once the acknowledgement is queued, or an
                    // answer could reach the server as configuration while it still
                    // reads play (#18380).
                    let mut writer = shared_writer.lock().unwrap();
                    #[cfg(test)]
                    tests::observe_phase_at_acknowledgement(configuring);
                    if let Some(w) = writer.as_mut() {
                        w.transition_protocol(
                            horizon_protocol::payload_negotiation::Phase::Configuration,
                            &play::Serverbound::ConfigurationAcknowledged(Empty).encode(),
                        )
                        .map_err(|error| connection_lost(error, lang))?;
                    }
                    let next_epoch = play_epoch.fetch_add(1, Ordering::AcqRel) + 1;
                    configuring.store(true, Ordering::Release);
                    next_epoch
                };
                // Past the budget rather than waiting for it: configuration's keepalives
                // and known packs are answered on this thread, while the game is stalled
                // too. The game still gets the notice, in order.
                send.send_over_budget(Event::Reconfiguring)
                    .map_err(|refused| refusal(refused, lang))?;
                let registries = configure(
                    reader,
                    shared_writer,
                    configuring,
                    lang,
                    send,
                    cookies,
                    resources,
                    payloads,
                    false,
                )?;
                lookahead.wait_for_room(
                    reader,
                    shared_writer,
                    recorder,
                    send,
                    lang,
                    Event::Reconfigured(next_epoch, Arc::new(registries)),
                    |r| refusal(r, lang),
                )?;
            }
            // ClientCommonPacketListenerImpl.handleRequestCookie: the stored
            // cookie (or none) goes straight back.
            play::Clientbound::CookieRequest(q) => {
                let payload = cookies.lock().unwrap().get(&q.key).cloned();
                reply(play::Serverbound::CookieResponse(cfg::CookieResponse {
                    key: q.key,
                    payload,
                }));
            }
            play::Clientbound::StoreCookie(p) => {
                if let Err(detail) = store_cookie(cookies, p.key, p.payload) {
                    // The payload arm's rule: a closed bundle's staged
                    // events before this packet are published first, then
                    // the refusal ends the connection.
                    if let Some(events) = batch.take()
                        && !events.is_empty()
                    {
                        publish_bundle(
                            &mut lookahead,
                            reader,
                            shared_writer,
                            recorder,
                            send,
                            lang,
                            events,
                        )?;
                    }
                    return Err(Reason::peer_limit(lang, detail));
                }
            }
            play::Clientbound::ServerLinks(p) => {
                let _ = emit(send, &mut batch, Event::ServerLinks(p.links));
            }
            // ClientCommonPacketListenerImpl.handleTransfer: the connection
            // ends and the game connects to the other address.
            play::Clientbound::Transfer(p) => {
                // The transfer is the last event the game sees on this
                // connection. A closed bundle's events are still staged on
                // `batch` until its final packet is handled, so publish them
                // together with the transfer here; the terminal return would
                // otherwise drop them. Outside a bundle the transfer stays a
                // standalone event.
                let transfer = Event::Transfer {
                    host: p.host,
                    port: p.port,
                };
                match batch.take() {
                    Some(mut events) => {
                        events.push(transfer);
                        // A refused bundle did not deliver a transfer target.
                        // Do not report a successful handoff in that case.
                        publish_bundle(
                            &mut lookahead,
                            reader,
                            shared_writer,
                            recorder,
                            send,
                            lang,
                            events,
                        )?;
                    }
                    None => {
                        let _ = send.send(transfer);
                    }
                }
                return Ok(Reason::keyed("disconnect.transfer", lang));
            }
            play::Clientbound::Disconnect(d) => {
                // The disconnect is the last event the game sees on this
                // connection. A closed bundle's events are still staged on
                // `batch` until its final packet is handled, so publish them
                // together with the disconnect here; the terminal return would
                // otherwise drop them. Outside a bundle the disconnect stays
                // the standalone event the session publishes after this
                // returns.
                let reason = Reason::tag(&d.reason, lang);
                if let Some(mut events) = batch.take() {
                    events.push(Event::Disconnected {
                        reason: reason.text.clone(),
                        key: reason.key.clone(),
                        component: reason.server_component.clone(),
                        from_server: true,
                        exception: None,
                    });
                    publish_bundle(
                        &mut lookahead,
                        reader,
                        shared_writer,
                        recorder,
                        send,
                        lang,
                        events,
                    )?;
                }
                return Ok(reason);
            }
            play::Clientbound::CustomPayload(p) if p.channel == "minecraft:brand" => {
                // A brand packet inside a closed bundle belongs to the
                // bundle's batch so it keeps its packet order; a brand outside
                // a bundle is still published directly.
                if batch.is_some() {
                    if let Some(event) = brand_event(&p) {
                        let _ = emit(send, &mut batch, event);
                    }
                } else {
                    receive_brand(&p, send);
                }
            }
            // Read already, above (`chunk_ref_net`).
            play::Clientbound::CustomPayload(p)
                if p.channel == horizon_protocol::chunk_ref::CHANNEL => {}
            // A far tile, straight to the sampler waiting for it.
            play::Clientbound::CustomPayload(p) if p.channel == crate::lod_net::CHANNEL => {
                far.deliver(p.data);
            }
            play::Clientbound::CustomPayload(payload) => {
                let endpoint = crate::raw_payloads::Endpoint::client(
                    shared_writer.clone(),
                    configuring.clone(),
                    payloads.clone(),
                    send.clone(),
                );
                // A bundle owns its application payloads: a MAIN payload
                // becomes the bundle's own `RawPayload` event, and what a
                // NETWORK handler publishes on main is staged into the batch.
                // Either way it travels inside `Event::Bundle`, in packet
                // order, never as its own ingress item ahead of the bundle.
                let staged = batch.is_some().then(|| Arc::new(Mutex::new(Vec::new())));
                let delivered = match receive_application(
                    &endpoint,
                    horizon_protocol::payload_negotiation::Phase::Play,
                    payload,
                    send,
                    staged.as_ref(),
                ) {
                    Ok(delivered) => delivered,
                    // The payload ends the connection. A closed bundle's
                    // events before it are still staged on `batch`, so
                    // publish them first, as the Transfer and Disconnect
                    // arms do; the error return would otherwise drop them.
                    Err(reason) => {
                        if let Some(events) = batch.take()
                            && !events.is_empty()
                        {
                            publish_bundle(
                                &mut lookahead,
                                reader,
                                shared_writer,
                                recorder,
                                send,
                                lang,
                                events,
                            )?;
                        }
                        return Err(reason);
                    }
                };
                if let Some(staged) = staged
                    && let Some(batch) = batch.as_mut()
                {
                    batch.extend(std::mem::take(&mut *staged.lock().unwrap()));
                }
                if let Some(payload) = delivered.map(|payload| {
                    Event::Packet(Box::new(play::Clientbound::CustomPayload(payload)))
                }) {
                    emit_waiting(
                        &mut lookahead,
                        reader,
                        shared_writer,
                        recorder,
                        send,
                        lang,
                        &mut batch,
                        payload,
                    )?;
                }
            }
            other => emit_waiting(
                &mut lookahead,
                reader,
                shared_writer,
                recorder,
                send,
                lang,
                &mut batch,
                Event::Packet(Box::new(other)),
            )?,
        }
        if batch_left > 0 {
            batch_left -= 1;
            if batch_left == 0 {
                let events = batch.take().unwrap_or_default();
                if !events.is_empty() {
                    publish_bundle(
                        &mut lookahead,
                        reader,
                        shared_writer,
                        recorder,
                        send,
                        lang,
                        events,
                    )?;
                }
            }
        }
    }
}

/// Hands the game an event it must not lose (a packet, a registry snapshot). While its
/// incoming queue is full this waits, so the connection stops being read and the
/// server's flow control holds it back: a game that stalls (a shader pack compiling)
/// while a world's first view streams in no longer ends the connection (#18380).
/// Events main already dropped under pressure keep `send`, so keepalives are still
/// answered behind them.
pub(super) fn deliver(
    send: &ingress::Producer<Event>,
    lang: &Language,
    event: Event,
) -> Result<(), Reason> {
    send.send_waiting(event)
        .map_err(|refused| refusal(refused, lang))
}

pub(super) fn publish_disconnect(send: &ingress::Producer<Event>, why: Reason, from_server: bool) {
    // The game may be retaining every ordinary receive lease behind an export
    // fence. Keep the disconnect ordered, but publish it in the control allowance.
    let _ = send.send_over_budget(Event::Disconnected {
        reason: why.text,
        key: why.key,
        component: why.server_component,
        from_server,
        exception: why.exception,
    });
}

/// Why an event the game must get was refused. One larger than the whole incoming queue
/// is keyed, so auto-reconnect never retries it: the next attempt would hit it again.
pub(super) fn refusal(refused: ingress::Refused<Event>, lang: &Language) -> Reason {
    match refused.reason {
        ingress::Refusal::Pressure => Reason::keyed_arg(
            "horizon.multiplayer.incoming_too_large",
            lang,
            &refused.value.ingress_charge().to_string(),
        ),
        ingress::Refusal::Closed => Reason::plain("Disconnected"),
    }
}

pub(super) fn receive_application(
    endpoint: &crate::raw_payloads::Endpoint,
    phase: horizon_protocol::payload_negotiation::Phase,
    payload: cfg::CustomPayload,
    send: &ingress::Producer<Event>,
    bundle: Option<&Arc<Mutex<Vec<Event>>>>,
) -> Result<Option<cfg::CustomPayload>, Reason> {
    let classified =
        match crate::raw_payloads::Incoming::classify(endpoint.transport(), phase, payload) {
            Ok(classified) => classified,
            // A Horizon server from before the negotiation may still send on a channel this
            // side declares (attachment sync goes to every Horizon-branded client): skip it,
            // since nothing was negotiated to read it with.
            Err(failure) => {
                let silent = endpoint
                    .transport()
                    .epoch()
                    .filter(|epoch| epoch.peer.silent());
                match (silent, &failure.error) {
                    (Some(epoch), mod_api::PayloadSendError::UnsupportedPeer(_)) => {
                        if epoch.peer.first_skip() {
                            log::info!(
                                "Skipping {}: the server did not negotiate it",
                                failure.id.0
                            );
                        }
                        return Ok(None);
                    }
                    _ => return Err(Reason::plain(failure.to_string())),
                }
            }
        };
    match classified {
        crate::raw_payloads::Classified::Other(payload) => Ok(Some(payload)),
        crate::raw_payloads::Classified::Application(incoming) => {
            match bundle {
                // A bundled MAIN handler is applied by the game inside the
                // group; its payload event is the bundle's own, so the handler
                // never runs on the network executor and never publishes on
                // the ordinary stream.
                Some(staged)
                    if matches!(&incoming.body, crate::raw_payloads::Body::Payload(_))
                        && incoming.receiver.thread == mod_api::HandlerThread::Main =>
                {
                    staged
                        .lock()
                        .unwrap()
                        .push(Event::RawPayload(Box::new(incoming)));
                }
                // A NETWORK handler still runs on this executor, in sub-packet
                // order, but everything it enqueues on main joins the bundle.
                Some(staged) => crate::raw_payloads::dispatch(
                    incoming,
                    endpoint.clone(),
                    crate::raw_payloads::MainQueue::client_bundled(send.clone(), staged.clone()),
                ),
                None => crate::raw_payloads::dispatch(
                    incoming,
                    endpoint.clone(),
                    crate::raw_payloads::MainQueue::Client(send.clone()),
                ),
            }
            Ok(None)
        }
        // Raw channels are server-side: a client's table has none.
        crate::raw_payloads::Classified::Raw(_) => Ok(None),
    }
}
