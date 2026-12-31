//! Play-state handoff, `PlayConn` I/O pool session, packet rate limiting, and inbound validation.
use super::*;

pub(super) fn play(
    c: Connection,
    shared: &Arc<Shared>,
    parts: Parts,
    rewriter: Option<Arc<dyn horizon_protocol::connection::ClientboundRewriter>>,
    address: std::net::SocketAddr,
    typed: Option<(Arc<str>, u16)>,
    counted: Option<super::super::Counted>,
    expected: bool,
) {
    let Some(conn) = shared.next_id() else {
        shared.release(parts.uuid);
        return;
    };
    // Counted as reaching play once the game has the player, below.
    let before_play = counted.as_ref().map(|counted| counted.3.clone());
    let pending = Arc::new(AtomicUsize::new(0));
    let outbox = match io_pool::Outbox::new(pending.clone(), !c.is_memory()) {
        Ok(outbox) => outbox,
        Err(e) => {
            log::warn!("[lan] {e}");
            shared.release(parts.uuid);
            return;
        }
    };
    let latency = Arc::new(AtomicI32::new(0));
    let watch = Arc::new(KeepAliveWatch {
        start: Instant::now(),
        alive: Arc::new(AtomicI64::new(-1)),
    });
    let undrained = Arc::<Undrained>::default();
    let packet_counts = Arc::<super::super::packet_counts::PacketCounts>::default();
    let sender = PlayerSender {
        undrained: undrained.clone(),
        pending,
        held: Arc::default(),
        staging: Arc::default(),
        late: Arc::default(),
        taken: Arc::default(),
        framing: c.writer.framing(),
        to: To::Pool(outbox.clone(), watch.clone()),
        wire: Some(c.reader.counters.clone()),
        payload_transport: parts.payload_transport.clone(),
        hidden_cauldron_kind: parts.hidden_cauldron_kind,
        datapack_offer: parts.datapack_offer.map(Into::into),
        data_map_generation: Arc::new(parts.data_map_generation.into()),
        announced: parts.channels.announced.clone().unwrap_or_default(),
        viewed_levels: parts.channels.viewed_levels.answer(),
        menu_extra_rev: parts.channels.menu_extra_rev.revision(),
        // Not for a client whose packets a mod rewrites or an older release reads.
        chunk_holds: (rewriter.is_none()
            && c.older_client().is_none()
            && parts.behind_proxy.is_none())
        .then(|| parts.channels.chunk_ref.holds())
        .flatten(),
        packet_counts: packet_counts.clone(),
        connect: typed,
        older_client: c.older_client(),
        info: Arc::new(ConnectionInfo {
            client_build: parts.client_build,
            behind_proxy: parts.behind_proxy,
            ..Default::default()
        }),
    };
    let required_pack = shared
        .config
        .resource_pack
        .as_ref()
        .is_some_and(|p| p.required);
    // A Horizon client that heard the far terrain offer asks for it from here, on
    // this thread (`lod_net`).
    let far = (parts.brand == "horizon")
        .then_some(shared.far.as_ref())
        .flatten()
        .map(|front| {
            let seat = front.seat(conn, Arc::new(sender.clone()));
            sender.set_far_seat(&seat);
            seat
        });
    let session = PlayConn {
        payload_sender: sender.clone(),
        payload_transport: parts.payload_transport,
        conn,
        shared: shared.clone(),
        uuid: parts.uuid,
        name: parts.name.clone(),
        required_pack,
        rate: PacketRate::new(shared.config.rate_limit, Instant::now()),
        latency: latency.clone(),
        sent_at: None,
        next_keep_alive: watch.start + KEEP_ALIVE_EVERY,
        watch,
        counted,
        undrained,
        packet_counts,
        deferred: None,
        fences: Vec::new(),
        far,
    };
    // The ServerPlayer is made with the configuration's client information (updateOptions).
    shared.set_listed(parts.uuid, parts.info.allows_listing);
    let joined = Joined {
        conn,
        uuid: parts.uuid,
        name: parts.name,
        properties: parts.properties,
        info: parts.info,
        brand: parts.brand,
        sender,
        latency,
        address,
        expected,
    };
    let mut session = Box::new(session);
    if shared
        .events
        .send(NetEvent::Joined(Box::new(joined)))
        .is_err()
    {
        session.left("server closed".to_owned());
        session.closed();
        return;
    }
    // From here a duplicate login may kick this session (see `Shared::playing`): marking it
    // only after the `Joined` above queued puts any such kick behind it in the hub's events.
    shared.mark_playing(parts.uuid);
    let report = before_play
        .as_ref()
        .and_then(|before_play| shared.reached_play(before_play));
    // ServerConnectionListener.startMemoryChannel: configureInMemoryPipeline adds no
    // ReadTimeoutHandler (only the TCP listener's channels have one), so a memory connection
    // (the integrated server's own player) never times out on a quiet or busy client.
    // Its outbox is already uncapped for the same reason (`reserve_body`, `Outbox::new`'s
    // `capped`): retention is the output queued while the client is stalled, and dropping
    // it would corrupt the ordered stream while closing it would undo this exemption.
    let timeout = if c.is_memory() {
        Duration::MAX
    } else {
        READ_TIMEOUT
    };
    let (socket, reader, mut writer) = c.detach();
    if let Some(rewriter) = rewriter {
        writer.set_rewriter(
            rewriter,
            Some(Arc::new(shared.payload_local.codecs.clone())),
        );
    }
    io_pool::adopt(socket, (reader, writer), outbox, session, timeout);
    // The minute's report, if reaching play made it due, waits until the socket is posted.
    if let Some(report) = report {
        shared.write_report(report);
    }
}

/// The id an inbound play packet is counted under: its own when the protocol has it, else -1.
pub(super) fn counted_id(id: i32) -> i32 {
    let known = usize::try_from(id)
        .is_ok_and(|id| id < horizon_protocol::ids::play::serverbound::NAMES.len());
    if known { id } else { -1 }
}

impl PlayConn {
    /// `IntegratedServer.isSingleplayerOwner`: the integrated server's own player,
    /// by name (ignoring case).
    pub(super) fn is_owner(&self) -> bool {
        self.shared
            .config
            .singleplayer_profile
            .as_ref()
            .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(&self.name))
    }
    /// A decoded event the game's queue refused: held to retry while that is only pressure, but a
    /// packet larger than the whole queue could never be taken, and holding it would keep its
    /// memory until the connection timed out. Such a packet is malformed: it disconnects.
    pub(super) fn refused(
        &mut self,
        err: crate::net::ingress::Refused<NetEvent>,
    ) -> io_pool::Verdict {
        use io_pool::Verdict;
        match err.reason {
            crate::net::ingress::Refusal::Pressure if self.shared.events.fits(&err.value) => {
                self.deferred = Some(err.value);
                Verdict::Defer
            }
            crate::net::ingress::Refusal::Pressure => {
                if let NetEvent::Packet(_, packet, bytes) = &err.value {
                    self.undrained.taken(*bytes);
                    return Verdict::Close(format!(
                        "Invalid packet {}: larger than the incoming queue",
                        packet.id()
                    ));
                }
                Verdict::Close("incoming event larger than the incoming queue".to_owned())
            }
            crate::net::ingress::Refusal::Closed => Verdict::Close("server closed".to_owned()),
        }
    }
}
impl io_pool::Session for PlayConn {
    #[cfg(feature = "wire-fixture")]
    fn fixture_ordinal(&self) -> Option<u64> {
        // Acceptance order, not the order concurrent login workers finished.
        self.counted.as_ref().map(|counted| counted.2 + 1)
    }
    /// Forward the player's packet, or say why it ends the connection: a
    /// required resource pack declined, a rate-limit excess, a cookie response
    /// nobody asked for, a malformed packet.
    fn packet(&mut self, id: i32, payload: Vec<u8>) -> io_pool::Verdict {
        use io_pool::Verdict;
        // The disconnect the I/O thread sends for a kick does not pass the player's sender: counted here.
        let counts = self.packet_counts.clone();
        let kick = move |(reason, text): (horizon_core::nbt::Tag, String)| {
            let body = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
            counts.add_body(&body);
            Verdict::Kick(text, body)
        };
        if self.payload_transport.closed() {
            return Verdict::Go;
        }
        if id == crate::net::EXPORT_FENCE
            && matches!(
                self.payload_sender.framing,
                horizon_protocol::connection::Framing::Memory
            )
            && self.is_owner()
            && payload.len() == size_of::<u64>()
        {
            // All earlier packets on this connection have entered the server
            // ingress queue before the client can receive this echo.
            let mut body = horizon_protocol::buf::Writer::new();
            body.varint(id);
            body.bytes(&payload);
            self.fence(body.data);
            return Verdict::Go;
        }
        // Only the ids the protocol has: a client sending others (up to 2^31 of them) must not grow the
        // connection's table, so all of those are counted under one id, -1.
        self.packet_counts.add(
            false,
            counted_id(id),
            horizon_protocol::buf::varint_size(id) + payload.len(),
        );
        let now = Instant::now();
        if let Some(average) = self.rate.as_mut().and_then(|r| r.received(now)) {
            return kick(rate_exceeded(&self.shared, average));
        }
        match play::Serverbound::decode_with_payload_codecs(
            id,
            &payload,
            &self.payload_transport.local.codecs,
        )
        .and_then(checked_play)
        {
            // ServerCommonPacketListenerImpl.handleKeepAlive: only the pending one counts.
            Ok(play::Serverbound::KeepAlive(k)) => {
                if let Some((sent, at)) = self.sent_at
                    && k.id == sent
                {
                    self.watch.alive.store(k.id, Ordering::Relaxed);
                    let ms = i32::try_from(at.elapsed().as_millis()).unwrap_or(i32::MAX);
                    let old = self.latency.load(Ordering::Relaxed);
                    self.latency.store((old * 3 + ms) / 4, Ordering::Relaxed);
                    self.sent_at = None;
                    Verdict::Go
                } else if self.is_owner() {
                    Verdict::Go
                } else {
                    kick((
                        translatable("disconnect.timeout", &[]),
                        "Timed out".to_owned(),
                    ))
                }
            }
            // handleUseItemOn and handleUseItem: `ackBlockChangesUpTo` throws on a negative sequence
            // before anything is done, and the server only logs it ("Failed to handle packet ...,
            // suppressing error"): such a packet does nothing, and no player is disconnected for it.
            Ok(
                play::Serverbound::UseItem(play::UseItem { sequence, .. })
                | play::Serverbound::UseItemOn(play::UseItemOn { sequence, .. }),
            ) if sequence < 0 => Verdict::Go,
            Ok(play::Serverbound::ResourcePack(r))
                if r.action == PACK_DECLINED && self.required_pack =>
            {
                kick(pack_rejected(&self.shared, &self.name, r.id))
            }
            // ServerCommonPacketListenerImpl.handleCookieResponse: the server asks for no cookie, so
            // a response is always unexpected, for the singleplayer owner too.
            Ok(play::Serverbound::CookieResponse(_)) => kick((
                translatable("multiplayer.disconnect.unexpected_query_response", &[]),
                "Unexpected custom data from client".to_owned(),
            )),
            Ok(p) => {
                let p = match p {
                    play::Serverbound::CustomPayload(payload) => {
                        match crate::raw_payloads::Incoming::classify(
                            &self.payload_transport,
                            Phase::Play,
                            payload,
                        ) {
                            Ok(crate::raw_payloads::Classified::Application(incoming)) => {
                                let endpoint = crate::raw_payloads::Endpoint::server(
                                    self.payload_sender.clone(),
                                );
                                crate::raw_payloads::dispatch(
                                    incoming,
                                    endpoint.clone(),
                                    crate::raw_payloads::MainQueue::Server {
                                        events: self.shared.events.clone(),
                                        endpoint,
                                        conn: Some(self.conn),
                                    },
                                );
                                return Verdict::Go;
                            }
                            Ok(crate::raw_payloads::Classified::Raw(deliveries)) => {
                                for incoming in deliveries {
                                    let endpoint = crate::raw_payloads::Endpoint::server(
                                        self.payload_sender.clone(),
                                    );
                                    crate::raw_payloads::dispatch(
                                        incoming,
                                        endpoint.clone(),
                                        crate::raw_payloads::MainQueue::Server {
                                            events: self.shared.events.clone(),
                                            endpoint,
                                            conn: Some(self.conn),
                                        },
                                    );
                                }
                                return Verdict::Go;
                            }
                            // Far terrain: checked and queued here, never reaching the tick.
                            Ok(crate::raw_payloads::Classified::Other(payload))
                                if payload.channel == crate::lod_net::CHANNEL =>
                            {
                                let kicked = self.far.as_ref().is_some_and(|seat| {
                                    seat.request(&payload.data, now)
                                        == crate::lod_net::Handled::Kick
                                });
                                return if kicked {
                                    let (reason, text) =
                                        far_terrain_exceeded(&self.shared, &self.name);
                                    // The disconnect below is connection-local and
                                    // teardown publishes only `Left`; send the
                                    // kick first so the game still publishes it
                                    // once, with its reason, as `player_kicked`
                                    // (the `Left` follows, in channel order).
                                    let _ = self.shared.events.send_over_budget(NetEvent::Kicked {
                                        conn: self.conn,
                                        player: self.uuid,
                                        name: self.name.clone(),
                                        reason: text.clone(),
                                    });
                                    kick((reason, text))
                                } else {
                                    Verdict::Go
                                };
                            }
                            Ok(crate::raw_payloads::Classified::Other(payload))
                                if self
                                    .payload_sender
                                    .announced
                                    .apply(&payload.channel, &payload.data) =>
                            {
                                return Verdict::Go;
                            }
                            Ok(crate::raw_payloads::Classified::Other(payload)) => {
                                play::Serverbound::CustomPayload(payload)
                            }
                            Err(error) => return Verdict::Close(error.to_string()),
                        }
                    }
                    packet => packet,
                };
                // Bounded here, where packets are made, not only where the hub drains them.
                if !self.undrained.handed(payload.len()) {
                    return kick(undrained_exceeded(&self.shared, &self.name));
                }
                self.forward(NetEvent::Packet(self.conn, Box::new(p), payload.len()))
            }
            // A malformed packet disconnects like vanilla's decoder exception.
            Err(e) => Verdict::Close(format!("Invalid packet {id}: {e}")),
        }
    }
    fn flush_deferred(&mut self) -> io_pool::Verdict {
        use io_pool::Verdict;
        let Some(event) = self.deferred.take() else {
            return Verdict::Go;
        };
        self.forward(event)
    }
    /// ServerCommonPacketListenerImpl.keepConnectionAlive: a keep-alive 15 s
    /// after the last was answered. The game thread times a client out
    /// ([`PlayerSender::timed_out`]).
    fn tick(&mut self, now: Instant) -> Option<Vec<u8>> {
        // The keep-alive goes out through the I/O thread, not the player's sender: counted here.
        let body = self.payload_tick(now)?;
        self.packet_counts.add_body(&body);
        Some(body)
    }
    fn left(&mut self, reason: String) {
        if let Some(seat) = &self.far {
            seat.close();
        }
        if let Some(NetEvent::Packet(_, _, bytes)) = self.deferred.take() {
            self.undrained.taken(bytes);
        }
        if self
            .shared
            .events
            .send_over_budget(NetEvent::Left(self.conn, reason))
            .is_err()
        {
            log::warn!(
                "Horizon: conn {}'s leave was dropped; the hub keeps its guest until a duplicate login replaces it",
                self.conn
            );
        }
        self.shared.closing.fetch_add(1, Ordering::AcqRel);
    }
    fn closed(&mut self) {
        self.payload_transport.close();
        self.shared.closing.fetch_sub(1, Ordering::AcqRel);
        self.shared.release(self.uuid);
        self.counted = None;
    }
}

/// RateKickingConnection: the packets a second a connection averages, as
/// Connection.tickSecond keeps it, against server.properties' rate-limit.
pub(super) struct PacketRate {
    pub(super) limit: f32,
    pub(super) received: u32,
    pub(super) average: f32,
    pub(super) next: Instant,
}
impl PacketRate {
    /// The tracker of a connection, or none when the limit is off (0 or less).
    pub(super) fn new(limit: i32, now: Instant) -> Option<Self> {
        (limit > 0).then(|| Self {
            limit: limit as f32,
            received: 0,
            average: 0.0,
            next: now + Duration::from_secs(1),
        })
    }
    /// A packet arrived. Every whole second the average updates
    /// (Mth.lerp(0.75F, received, average)): over the limit, Some of it.
    pub(super) fn received(&mut self, now: Instant) -> Option<f32> {
        let exceeded = if now >= self.next {
            // One tick with the count, then a packetless tick's 0.75 decay
            // for each further whole second already gone.
            let first = self.received as f32 + 0.75 * (self.average - self.received as f32);
            self.average = first;
            self.received = 0;
            let elapsed = (now - self.next).as_secs() + 1;
            if elapsed > 1 {
                self.average *= 0.75f32.powi((elapsed - 1) as i32);
            }
            self.next += Duration::from_secs(elapsed);
            (first > self.limit).then_some(first)
        } else {
            None
        };
        self.received = self.received.saturating_add(1);
        exceeded
    }
}

pub(super) const COMMAND_SUGGESTION: i32 =
    horizon_protocol::ids::play::serverbound::COMMAND_SUGGESTION;

/// A play packet as vanilla's decoders read it.
pub(super) fn checked_play(
    packet: play::Serverbound,
) -> horizon_protocol::Result<play::Serverbound> {
    match &packet {
        // ServerboundCommandSuggestionPacket: a VarInt id, then the command, at most
        // 32500 chars. The game reads it later; its codec's limits apply here.
        play::Serverbound::Unknown(COMMAND_SUGGESTION, body) => {
            let mut r = horizon_protocol::buf::Reader::new(body);
            r.varint()?;
            r.string(32500)?;
            Ok(packet)
        }
        _ => Ok(packet),
    }
}
