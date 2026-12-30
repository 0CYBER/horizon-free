//! Receiving-provider credit follows ordered events and decoder placeholders.
use super::super::raw_backlog::BundlePart;
use super::*;
use crate::game::export::ExportIngress;

/// The transfer packet carries its port separately. It belongs to the
/// authority, before any query that will be replayed in the next handshake.
fn transfer_address(host: &str, port: i32) -> String {
    let (base, query) = host.split_at(host.find('?').unwrap_or(host.len()));
    let (prefix, name) = base.split_at(base.rfind('@').map_or(0, |at| at + 1));
    if name.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("{prefix}[{name}]:{port}{query}")
    } else {
        format!("{base}:{port}{query}")
    }
}

#[inline(always)]
fn backlog_item_overdue(queued_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(queued_at) >= BACKLOG_LIMIT
}

#[inline(always)]
fn backlog_head_since<T>(events: &VecDeque<(T, Instant)>) -> Option<Instant> {
    events.front().map(|(_, queued_at)| *queued_at)
}

impl Remote {
    pub(super) fn receive_credited_backlog(&mut self, events: &mut VecDeque<(Received, Instant)>) {
        // Chunk packets start decoding now; the frame that reaches one in
        // order inserts its column.
        let now = Instant::now();
        for receipt in self.session.poll() {
            let (event, credit) = receipt.into_parts();
            events.push_back((self.received(event, credit), now));
        }
    }

    /// Turn one delivered event into backlog slots. A closed bundle becomes a
    /// single `Received::Bundle`: its chunks are queued on the decoder, and the
    /// whole group is released by the frame only when all of them can decode.
    fn received(
        &self,
        event: Event,
        credit: horizon_client::net::ingress::ReceiveLease<Event>,
    ) -> Received {
        match event {
            Event::Bundle(bundle) => {
                let mut parts = Vec::with_capacity(bundle.len());
                for event in Vec::from(bundle) {
                    match event {
                        Event::Packet(p) if matches!(*p, C::LevelChunkWithLight(_)) => {
                            match self.decoder.submit(self.chunk_format.clone(), p) {
                                None => parts.push(BundlePart::Chunk(self.chunk_format.clone())),
                                Some(p) => parts.push(BundlePart::Event(Event::Packet(p))),
                            }
                        }
                        event => parts.push(BundlePart::Event(event)),
                    }
                }
                Received::Bundle(parts, credit)
            }
            Event::Packet(p) if matches!(*p, C::LevelChunkWithLight(_)) => {
                match self.decoder.submit(self.chunk_format.clone(), p) {
                    None => Received::Chunk(self.chunk_format.clone(), Some(credit)),
                    Some(p) => Received::Event(Event::Packet(p), Some(credit)),
                }
            }
            event => Received::Event(event, Some(credit)),
        }
    }
}

fn export_fence(item: &Received) -> Option<u64> {
    let Received::Event(Event::Packet(packet), _) = item else {
        return None;
    };
    match packet.as_ref() {
        C::Unknown(horizon_client::net::EXPORT_FENCE, bytes) => {
            Some(u64::from_be_bytes(bytes.as_slice().try_into().ok()?))
        }
        _ => None,
    }
}

fn prepare_export_ingress(
    events: &mut VecDeque<(Received, Instant)>,
    gate: ExportIngress,
) -> std::result::Result<Option<u64>, ()> {
    // Losing the connection invalidates the batch. It must be handled even
    // when the last tick never reached its fence.
    if let Some(index) = events
        .iter()
        .position(|(item, _)| matches!(item, Received::Event(Event::Disconnected { .. }, _)))
    {
        let end = events.remove(index).unwrap();
        events.clear();
        events.push_back(end);
        return Ok(None);
    }
    // The server has already completed this tick. Return receive credit as
    // each available packet is applied so the rest of the batch can arrive.
    match gate {
        ExportIngress::Through(fence) => Ok(Some(fence)),
        ExportIngress::Blocked => Err(()),
    }
}

/// RegistryDataCollector.collectGameRegistries reuses the live registries
/// (including Play tag updates) when no registry contents arrived.
fn reconfigured_registries(mut previous: Arc<Dynamic>, incoming: Arc<Dynamic>) -> Arc<Dynamic> {
    if !incoming.registries.is_empty() {
        return incoming;
    }
    // An empty configuration usually needs no copy. Horizon's protocol
    // extensions are negotiated anew even when registry data is reused.
    if incoming.tags.is_empty()
        && previous.custom_components == incoming.custom_components
        && previous.menu_extra_revision == incoming.menu_extra_revision
    {
        return previous;
    }
    let current = Arc::make_mut(&mut previous);
    current.custom_components = incoming.custom_components;
    current.menu_extra_revision = incoming.menu_extra_revision;
    // Configuration already bounded its snapshot. Only old Play keys compete
    // for the remaining slots, and a repeated key replaces its entire tag set.
    let mut tags = Arc::unwrap_or_clone(incoming).tags;
    for (key, retained) in current.tags.drain() {
        if tags.len() >= horizon_protocol::registry::MAX_TAG_REGISTRIES {
            break;
        }
        tags.entry(key).or_insert(retained);
    }
    current.tags = tags;
    previous
}

impl Game<'_> {
    /// `ClientCommonPacketListenerImpl.onPacketError`: a packet its handler failed on ends the
    /// connection as `disconnect.packetError` ("Network Protocol Error"), with a disconnect
    /// report and the server's bug report link.
    fn packet_error(&mut self, error: &str) -> Result<()> {
        log::error!("Failed to handle packet, disconnecting: {error}");
        self.store_disconnection_report(error);
        self.reset_book_view();
        const KEY: &str = "disconnect.packetError";
        let reason = Text::translate(KEY, &[]);
        let plan = self.last_server.ended(&reason.plain(), Some(KEY), false);
        self.leave_server(Some(reason))?;
        horizon_client::last_server::offer(self.title.as_mut(), plan);
        Ok(())
    }
    /// `PacketProcessor.ListenerAndPacket.handle`: dispatch each event to
    /// the current connection, disconnecting on a handler error. Take one
    /// receiving turn so releasing credit or waiting for a decode cannot
    /// extend this batch with new arrivals.
    pub(super) fn poll_remote_events(&mut self, phase: Ingress) -> Result<()> {
        // The chunk budget stops a poll mid-batch and the frame limiter
        // waits between polls; that wait is not batch time (see
        // ChunkBatchSizeCalculator), so the polls bracket the work here.
        if let Some(r) = self.remote.as_mut() {
            r.chunk_batch.note_poll_start();
        }
        let result = self.poll_remote_events_body(phase);
        if let Some(r) = self.remote.as_mut() {
            r.chunk_batch.note_poll_end();
        }
        result
    }

    fn poll_remote_events_body(&mut self, phase: Ingress) -> Result<()> {
        let gate = self.export_ingress();
        let Some(r) = self.remote.as_mut() else {
            return Ok(());
        };
        let is_local = r.session.address == "local";
        let mut events = std::mem::take(&mut r.backlog);
        r.receive_credited_backlog(&mut events);
        let cutoff = match gate.map(|gate| prepare_export_ingress(&mut events, gate)) {
            Some(Ok(cutoff)) => cutoff,
            Some(Err(())) => {
                r.backlog_since = backlog_head_since(&events);
                r.backlog = events;
                return Ok(());
            }
            None => None,
        };
        let mut chunks = Duration::ZERO;
        // A run of ForgetLevelChunk (thousands when the server's view moves far: a
        // teleport at 32 chunks) is forgotten at once, before whatever follows it.
        let mut forgotten = horizon_client::fast_hash::FxHashSet::default();
        let mut forgotten_credits = Vec::new();
        // C1..CN below belong to one closed bundle; while it is non-zero the
        // frame may not stop at a chunk budget or reorder its items.
        let mut group_left = 0usize;
        while let Some((item, queued_at)) = events.pop_front() {
            let item = match item {
                Received::Bundle(parts, credit) => {
                    let chunk_count = parts
                        .iter()
                        .filter(|part| matches!(part, BundlePart::Chunk(_)))
                        .count();
                    let ready = self
                        .remote
                        .as_ref()
                        .map_or(0, |r| r.decoder.ready_run(chunk_count, phase));
                    if ready < chunk_count {
                        events.push_front((Received::Bundle(parts, credit), queued_at));
                        break;
                    }
                    let last = parts.len().saturating_sub(1);
                    let mut credit = Some(credit);
                    group_left = parts.len();
                    for (index, part) in parts.into_iter().enumerate().rev() {
                        let lease = if index == last { credit.take() } else { None };
                        let item = match part {
                            BundlePart::Event(event) => Received::Event(event, lease),
                            BundlePart::Chunk(format) => Received::Chunk(format, lease),
                        };
                        events.push_front((item, queued_at));
                    }
                    continue;
                }
                other => other,
            };
            let in_bundle = group_left > 0;
            if in_bundle {
                group_left -= 1;
            }
            if let Received::Event(Event::Packet(packet), _) = &item
                && let C::ForgetLevelChunk(p) = &**packet
            {
                self.observe_client_packet(packet);
                forgotten.insert((p.pos[0], p.pos[1]));
                forgotten_credits.push(item.into_event_credit());
                continue;
            }
            horizon_client::spans::time("pr_forget", || {
                self.forget_remote_columns(&mut forgotten, true)
            });
            forgotten_credits.clear();
            let budgeted = phase == Ingress::Frame && matches!(item, Received::Chunk(_, _));
            if budgeted
                && !in_bundle
                && chunks >= CHUNK_PACKETS_PER_FRAME
                && !backlog_item_overdue(queued_at, Instant::now())
            {
                events.push_front((item, queued_at));
                break;
            }
            if is_local && let Some(fence) = export_fence(&item) {
                self.note_export_fence(fence);
                if cutoff == Some(fence) {
                    break;
                }
                continue;
            }
            let started = budgeted.then(Instant::now);
            let (event, _credit) = match item {
                Received::Event(event, credit) => (event, credit),
                Received::Chunk(format, credit) => {
                    let Some(next) = self.remote.as_ref().map(|r| r.decoder.next(phase)) else {
                        break;
                    };
                    let (packet, column) = match next {
                        Next::Ready(decoded) => decoded,
                        Next::Decoding => {
                            debug_assert!(
                                phase == Ingress::Frame && !in_bundle,
                                "a tick or bundle cannot pass an unfinished column"
                            );
                            events.push_front((Received::Chunk(format, credit), queued_at));
                            break;
                        }
                        Next::Lost => {
                            log::warn!("Horizon: the chunk decoder stopped; a column is missing");
                            continue;
                        }
                    };
                    self.observe_client_packet(&packet);
                    if let C::LevelChunkWithLight(p) = *packet {
                        horizon_client::spans::time("pr_chunk", || {
                            // Preserve the submitted-format backlog fields exposed to native mods.
                            // If an ordered result does not match that slot, decode it afresh.
                            let decoded = column.submitted_with(&format).then_some(column);
                            self.remote_chunk(&p, decoded)
                        });
                    }
                    chunks += started.map_or(Duration::ZERO, |t| t.elapsed());
                    continue;
                }
                Received::Bundle(..) => {
                    unreachable!("bundles are expanded before this match")
                }
            };
            match event {
                Event::Status(s) => {
                    if let Some(r) = self.remote.as_mut() {
                        r.status = s;
                    }
                }
                Event::Joined {
                    registries,
                    name,
                    uuid,
                } => {
                    if let Err(why) = self.set_registries(registries) {
                        return self.packet_error(&why.to_string());
                    }
                    self.last_server.joined();
                    self.close_dialogs();
                    if let Some(r) = self.remote.as_mut() {
                        r.joined = true;
                        r.profile = uuid;
                        r.profile_name = name.clone();
                        r.status = horizon_client::lang::get_or(
                            "multiplayer.downloadingTerrain",
                            "Loading terrain...",
                        );
                    }
                    if let Some(external_server) = self.remote.as_ref().map(|r| r.external_server) {
                        // Fabric ClientPlayConnectionEvents.INIT: configuration finished and play
                        // begins, before login and with the new play handler.
                        self.native_client_connection_init(external_server, false);
                    }
                    self.begin_book_negotiation();
                }
                Event::Features(features) => {
                    if let Some(remote) = &mut self.remote {
                        remote.features = features.into();
                    }
                }
                Event::Brand(brand) => {
                    if let Some(remote) = &mut self.remote {
                        remote.brand = brand;
                        remote.brand_received = true;
                    }
                }
                Event::QuietCommands => {
                    if let Some(remote) = &mut self.remote {
                        remote.quiet_commands = true;
                    }
                }
                Event::CustomBooks => {
                    if let Some(remote) = &mut self.remote {
                        remote.custom_books = true;
                    }
                }
                Event::DataMaps(bytes) => {
                    if let Some(remote) = &mut self.remote {
                        remote.initial_data_maps = Some(bytes);
                    }
                }
                Event::FarTerrain(offer) => {
                    if let Some(remote) = &mut self.remote {
                        remote.far_terrain = Some(offer);
                    }
                }
                Event::Reconfiguring => {
                    self.reset_book_view();
                    // handleConfigurationStart: the held-back chat shows, then
                    // clearClientLevel opens ServerReconfigScreen over no level.
                    self.flush_chat_queue();
                    self.send_chat_acknowledgement();
                    self.close_dialogs();
                    // The server configuring us now (a proxy's next one)
                    // offers its own far terrain, or none, and announces its
                    // own features again.
                    if let Some(remote) = &mut self.remote {
                        remote.viewed.clear();
                        remote.inventory_extra_slots.clear();
                        remote.inventory_extra_geometry_rev =
                            remote.inventory_extra_geometry_rev.wrapping_add(1);
                        remote.far_terrain = None;
                        remote.initial_data_maps = None;
                        remote.data_map_transfer = Default::default();
                        remote.data_maps = None;
                        remote.quiet_commands = false;
                        remote.custom_books = false;
                    }
                    self.clear_lod_for_world_entry();
                    if let Some(remote) = &self.remote {
                        remote.session.reset_far_terrain();
                    }
                    self.remove_local_player_body();
                    self.set_screen(Screen::Playing);
                    self.capture(false);
                    // clearClientLevel drops the client level now, so its
                    // unload comes before the configuration screen, not
                    // after the next login's load.
                    self.forget_all_remote_columns();
                    if let Some(old) = self.remote.as_mut().and_then(|r| r.heard_level.take()) {
                        self.native_client_level_unload(&old);
                    }
                    self.native_lifecycle.begin_close();
                    self.native_lifecycle_world_closed();
                    let ticks = self.ticks;
                    if let Some(r) = self.remote.as_mut() {
                        r.reconfiguring = Some(ticks);
                        r.chat_tree_received = false;
                        r.abilities = None;
                        r.last_input = 0;
                        r.sent_movement.take();
                        r.was_sprinting = false;
                    }
                }
                Event::ResetChat => {
                    self.clear_chat_for_new_session(true);
                    if let Some(r) = self.remote.as_mut() {
                        r.chat.clear();
                    }
                }
                Event::Reconfigured(epoch, registries) => {
                    let registries = match &self.remote {
                        Some(r) => reconfigured_registries(r.registries.clone(), registries),
                        None => registries,
                    };
                    if let Err(why) = self.set_registries(registries) {
                        return self.packet_error(&why.to_string());
                    }
                    if let Some(r) = self.remote.as_ref() {
                        r.session.set_client_play_epoch(epoch);
                    }
                    // handleConfigurationStart → clearClientLevel, and the next
                    // ClientPacketListener starts with no players or scoreboard,
                    // no waypoints (its own ClientWaypointManager: a proxy's next
                    // server never untracks the last one's), and its new
                    // ClientSuggestionProvider with no custom chat completions.
                    // Its nextChatIndex starts at 0 (a proxy's next server, or the
                    // same one restarted, counts its chat from 0 again), and its
                    // new PlayerInfos have new message validators and no chat
                    // session from the last server (a later INITIALIZE_CHAT
                    // installs the new server's).
                    // clearClientLevel clears the narrator.
                    self.clear_narrator();
                    self.hud_disconnected();
                    self.score.board = Default::default();
                    self.clear_waypoints();
                    if let Some(r) = self.remote.as_mut() {
                        r.attachments.clear();
                        r.general_entities.clear();
                        r.players.clear();
                        r.tab_players.clear();
                        // PlayerInfo owns the profile properties. Downloaded
                        // images stay in the client's skin cache.
                        r.skin_textures.clear();
                        r.skins.clear();
                        r.skins_revision = r.skins_revision.wrapping_add(1);
                        r.listed.clear();
                        r.signatures = Default::default();
                        r.next_chat_index = 0;
                        r.chat_validators.clear();
                        r.chat_sessions.clear();
                        r.custom_completions.clear();
                    }
                    self.ui.registries.custom_completions.clear();
                    if let Some(external_server) = self.remote.as_ref().map(|r| r.external_server) {
                        // Fabric ClientPlayConnectionEvents.INIT: configuration finished and a
                        // new play handler begins, before login.
                        self.native_client_connection_init(external_server, true);
                    }
                }
                // handleTransfer: "Cannot transfer to server from
                // singleplayer" (no ServerData), so the world just closes.
                Event::Transfer { host, port } => {
                    if let Some(r) = self.remote.as_mut()
                        && r.session.address != "local"
                    {
                        r.transfer = Some(transfer_address(&host, port));
                    }
                }
                Event::PackPush(p) => self.handle_pack_push(p),
                Event::PackPop(id) => self.handle_pack_pop(id),
                Event::ServerLinks(links) => {
                    if let Some(r) = self.remote.as_mut() {
                        r.server_links = crate::game::server_links::trusted(links);
                    }
                }
                Event::ShowDialog(dialog) => self.show_dialog(&dialog),
                Event::ClearDialog => self.clear_dialog(),
                Event::CodeOfConduct(text) => self.handle_code_of_conduct(text),
                Event::DecodeError(e) => {
                    if let Some(r) = self.remote.as_mut() {
                        r.decode_errors += 1;
                        if r.decode_errors <= 20 {
                            log::warn!("Horizon: skipped undecodable packet {e}");
                        }
                    }
                }
                Event::Disconnected {
                    reason,
                    key,
                    component,
                    from_server,
                    exception,
                } => {
                    self.reset_book_view();
                    log::info!(
                        "Horizon: disconnected: {}",
                        horizon_client::logging::one_line(&horizon_client::net::logged_reason(
                            &reason,
                            key.as_deref()
                        ))
                    );
                    // ClientboundTransferPacket left a target: connect there
                    // instead of showing the disconnect, the stored cookies
                    // carried over (ClientCommonPacketListenerImpl.
                    // handleTransfer → ConnectScreen.startConnecting).
                    let transfer = self.remote.as_mut().and_then(|r| {
                        r.transfer.take().map(|address| {
                            (address, r.session.name.clone(), r.session.cookies.clone())
                        })
                    });
                    if let Some((address, name, cookies)) = transfer {
                        // The old connection is gone. A veto needs a normal disconnect,
                        // including the pack cleanup and return to the server list.
                        if self.veto_client_connect(&address, None) {
                            return self.leave_server(None);
                        }
                        self.leave_server_for_transfer()?;
                        self.connect_server_with_cookies(&address, &name, Some(cookies))?;
                        return Ok(());
                    }
                    // ClientCommonPacketListenerImpl.createDisconnectionInfo: an exception
                    // leaves a report and the server's bug report link.
                    if let Some(exception) = &exception {
                        self.store_disconnection_report(exception);
                    }
                    let plan = self.last_server.ended(&reason, key.as_deref(), from_server);
                    let shown = component
                        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
                        .map_or_else(|| Text::literal(reason), Text::from);
                    self.leave_server(Some(shown))?;
                    horizon_client::last_server::offer(self.title.as_mut(), plan);
                    return Ok(());
                }
                Event::RawPayload(mut incoming) => {
                    if !self.receive_client_payload(&mut incoming)? {
                        // A bundled payload's main root can defer (a busy guest).
                        // It stays at the head, so the rest of the group follows
                        // it in order once the root commits.
                        events.push_front((
                            Received::Event(Event::RawPayload(incoming), _credit),
                            queued_at,
                        ));
                        break;
                    }
                }
                Event::Packet(packet) => match *packet {
                    C::CustomPayload(p) if p.channel == horizon_client::perf_net::CHANNEL => {
                        self.remote_perf_reply(&p.data)
                    }
                    packet => {
                        if let Err(error) = self.handle_packet(packet) {
                            return self.packet_error(&error.to_string());
                        }
                    }
                },
                Event::Bundle(_) => {
                    unreachable!("bundles are not transported inside bundles")
                }
            }
            if self.remote.is_none() {
                break;
            }
        }
        if self.remote.is_some() {
            horizon_client::spans::time("pr_forget", || {
                self.forget_remote_columns(&mut forgotten, true)
            });
        }
        if let Some(r) = self.remote.as_mut() {
            r.backlog_since = backlog_head_since(&events);
            r.backlog = events;
        }
        self.send_suggestion_request();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn transfer_port_and_handshake_query_survive_reconnection_parsing() {
        use horizon_protocol::servers::parse_address_with_query;

        for (host, expected, suffix) in [
            ("127.0.0.1?_id=panel", "127.0.0.1", "?_id=panel"),
            ("panel@play.example", "play.example", "?_id=panel"),
            ("[::1]?_id=a%3Ab&x=1", "::1", "?_id=a%3Ab&x=1"),
            ("::1?_id=panel", "::1", "?_id=panel"),
            ("play.example", "play.example", ""),
        ] {
            assert_eq!(
                parse_address_with_query(&super::transfer_address(host, 25570)),
                Some((expected.to_owned(), 25570, suffix.to_owned())),
                "{host}"
            );
        }
    }

    #[test]
    fn reconfiguration_prioritizes_incoming_tags_at_capacity() {
        use horizon_protocol::registry::MAX_TAG_REGISTRIES;

        let mut previous = Dynamic::default();
        for index in 0..MAX_TAG_REGISTRIES {
            previous
                .tags
                .insert(format!("test:{index}"), Default::default());
        }
        let mut incoming = Dynamic::default();
        for key in ["test:0", "test:new"] {
            incoming
                .tags
                .insert(key.into(), [("test:tag".into(), vec![42])].into());
        }

        let merged = reconfigured_registries(Arc::new(previous), Arc::new(incoming));
        assert_eq!(merged.tags.len(), MAX_TAG_REGISTRIES);
        assert_eq!(merged.tags["test:0"]["test:tag"], [42]);
        assert_eq!(merged.tags["test:new"]["test:tag"], [42]);
    }

    #[test]
    fn completed_export_batch_returns_credit_before_its_fence_arrives() {
        let packet_charge = horizon_mod_runtime::byte_channel::message_overhead::<Event>() + 1;
        let (send, receive) =
            horizon_client::net::ingress::channel(2 * packet_charge, |_: &Event| 1).unwrap();
        let packet = |id| Event::Packet(Box::new(C::Unknown(id, Vec::new())));
        let fence = 93_u64;
        let marker = Event::Packet(Box::new(C::Unknown(
            horizon_client::net::EXPORT_FENCE,
            fence.to_be_bytes().to_vec(),
        )));
        let mut backlog = VecDeque::new();
        let collect = |backlog: &mut VecDeque<_>| {
            backlog.extend(receive.take_turn().into_iter().map(|receipt| {
                let (event, lease) = receipt.into_parts();
                (Received::Event(event, Some(lease)), Instant::now())
            }));
        };

        send.send(packet(1)).unwrap();
        send.send(packet(2)).unwrap();
        let blocked = send.send(packet(3)).unwrap_err();
        collect(&mut backlog);
        assert!(prepare_export_ingress(&mut backlog, ExportIngress::Blocked).is_err());
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(fence)),
            Ok(Some(fence))
        );
        assert!(backlog.iter().all(|(item, _)| export_fence(item).is_none()));
        assert_eq!(receive.stats().reserved_bytes, 2 * packet_charge);
        backlog.clear();
        assert_eq!(receive.stats().reserved_bytes, 0);

        send.send(blocked.value).unwrap();
        send.send(marker).unwrap();
        collect(&mut backlog);
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(fence)),
            Ok(Some(fence))
        );
        let (last_packet, _) = backlog.pop_front().unwrap();
        assert!(
            matches!(last_packet, Received::Event(Event::Packet(p), _) if matches!(*p, C::Unknown(3, _)))
        );
        let (marker, _) = backlog.pop_front().unwrap();
        assert_eq!(export_fence(&marker), Some(fence));
    }

    #[test]
    fn export_ingress_drains_through_the_matching_fence_and_prioritizes_disconnect() {
        use super::*;
        use horizon_client::net::ingress;
        let (send, recv) = ingress::channel(1024, |_: &Event| 1).unwrap();
        let packet = |tick| {
            Event::Packet(Box::new(C::SetTime(
                horizon_protocol::packets::play::SetTime {
                    game_time: tick,
                    clocks: Vec::new(),
                },
            )))
        };
        let marker = |fence: u64| {
            Event::Packet(Box::new(C::Unknown(
                horizon_client::net::EXPORT_FENCE,
                fence.to_be_bytes().to_vec(),
            )))
        };
        let mut backlog = VecDeque::new();
        let add = |backlog: &mut VecDeque<_>, event| {
            send.send(event).unwrap();
            let (event, lease) = recv.try_recv_owned().unwrap().into_parts();
            backlog.push_back((Received::Event(event, Some(lease)), Instant::now()));
        };
        add(&mut backlog, packet(11));
        add(&mut backlog, marker(8));
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(9)),
            Ok(Some(9))
        );
        add(&mut backlog, marker(9));
        add(&mut backlog, packet(12));
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Blocked),
            Err(())
        );
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Through(9)),
            Ok(Some(9))
        );
        assert_eq!(backlog.len(), 4);
        add(
            &mut backlog,
            Event::Disconnected {
                reason: String::from("test"),
                key: None,
                component: None,
                from_server: true,
                exception: None,
            },
        );
        assert_eq!(
            prepare_export_ingress(&mut backlog, ExportIngress::Blocked),
            Ok(None)
        );
        assert_eq!(backlog.len(), 1);
        assert!(matches!(
            backlog.pop_front(),
            Some((Received::Event(Event::Disconnected { .. }, _), _))
        ));
    }

    use super::*;

    /// Continuous chunk arrivals keep `events` non-empty across frames; once an
    /// overdue head drains, fresher items behind it must still respect the frame
    /// budget instead of staying overdue until the queue fully empties (#11751).
    #[test]
    fn continuous_arrivals_do_not_keep_fresh_items_overdue_after_head_drains() {
        fn drain_past_budget(
            queue: &mut VecDeque<(&'static str, Instant)>,
            now: Instant,
        ) -> (Vec<&'static str>, Option<Instant>) {
            let mut drained = Vec::new();
            while let Some((item, queued_at)) = queue.pop_front() {
                if !backlog_item_overdue(queued_at, now) {
                    queue.push_front((item, queued_at));
                    break;
                }
                drained.push(item);
            }
            (drained, backlog_head_since(queue))
        }

        let t0 = Instant::now();
        let fresh_at = t0 + (BACKLOG_LIMIT - Duration::from_millis(1));
        let frame1_now = t0 + BACKLOG_LIMIT;
        let mut events: VecDeque<(&'static str, Instant)> =
            VecDeque::from([("old_head", t0), ("fresh_1", fresh_at)]);

        // At `t0 + BACKLOG_LIMIT`, the old head is overdue and drains even after
        // the frame's chunk budget is spent, while `fresh_1` (1 ms old) defers and
        // `backlog_since` advances to `fresh_at`.
        let (drained, since) = drain_past_budget(&mut events, frame1_now);
        assert_eq!(drained, ["old_head"]);
        assert_eq!(since, Some(fresh_at));

        // A continuous stream appends another fresh item while the queue is still
        // non-empty; 10 ms later `t0` would still be overdue, yet `fresh_1` is only
        // 11 ms old so nothing bypasses the frame budget.
        let arrival_at = frame1_now + Duration::from_millis(10);
        events.push_back(("fresh_2", arrival_at));
        let (drained, since) = drain_past_budget(&mut events, arrival_at);
        assert!(drained.is_empty());
        assert_eq!(since, Some(fresh_at));

        // Once `fresh_1` itself reaches `BACKLOG_LIMIT`, only it drains while
        // `fresh_2` remains deferred and `backlog_since` advances to `arrival_at`.
        let frame3_now = fresh_at + BACKLOG_LIMIT;
        let (drained, since) = drain_past_budget(&mut events, frame3_now);
        assert_eq!(drained, ["fresh_1"]);
        assert_eq!(since, Some(arrival_at));

        // Once the last item drains, `backlog_since` clears to `None`.
        let (drained, since) = drain_past_budget(&mut events, arrival_at + BACKLOG_LIMIT);
        assert_eq!(drained, ["fresh_2"]);
        assert!(since.is_none());
        assert!(events.is_empty());
    }

    struct Probe(Arc<std::sync::Mutex<Vec<(bool, bool)>>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Probe {
        fn client_connection_init(
            &self,
            _host: &mut dyn mod_api::ClientHost,
            event: &mut mod_api::ClientConnectionInitEvent,
        ) {
            self.0
                .lock()
                .unwrap()
                .push((event.external_server, event.reconfigured));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn client_connection_init_fires_at_play_start_and_reconfiguration() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "client_connection_init_probe",
            Box::new(Probe(calls.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let (client, _server) = horizon_protocol::connection::Pipe::pair();
                game.connect_local(client, "ConnectionInitProbe").unwrap();
                let registries = game.remote.as_ref().unwrap().registries.clone();
                game.remote.as_mut().unwrap().backlog.push_back((
                    Received::Event(
                        Event::Joined {
                            registries,
                            uuid: 1,
                            name: "ConnectionInitProbe".into(),
                        },
                        None,
                    ),
                    Instant::now(),
                ));
                game.poll_remote().unwrap();
                let registries = game.remote.as_ref().unwrap().registries.clone();
                game.remote.as_mut().unwrap().backlog.push_back((
                    Received::Event(Event::Reconfigured(1, registries), None),
                    Instant::now(),
                ));
                game.poll_remote().unwrap();
            });
        });
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            [(false, false), (false, true)]
        );
    }
}
