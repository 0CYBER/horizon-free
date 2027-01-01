//! Packet sending, negotiated protocol extensions, and player displacement tracking.
use super::*;

impl Displacements {
    fn next_sequence(&self) -> Option<u64> {
        const MAX_IN_FLIGHT: usize = 64;
        if self.pending.len() >= MAX_IN_FLIGHT {
            return None;
        }
        self.sequence.checked_add(1)
    }

    fn record(&mut self, sequence: u64, sent: u64, delta: [f64; 3]) {
        debug_assert_eq!(sequence, self.sequence + 1);
        self.sequence = sequence;
        self.pending.push_back(Displacement {
            sequence,
            sent,
            delta,
        });
    }

    pub(in super::super) fn expired(&self, tick: u64) -> bool {
        self.pending
            .front()
            .is_some_and(|d| tick.saturating_sub(d.sent) > 20)
    }

    pub(in super::super) fn in_flight(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(in super::super) fn rebase(&self, mut position: [f64; 3]) -> [f64; 3] {
        for movement in &self.pending {
            for (axis, delta) in position.iter_mut().zip(movement.delta) {
                *axis += delta;
            }
        }
        position
    }

    pub(in super::super) fn acknowledge(&mut self, data: &[u8]) {
        if self.pending.front().is_some_and(|d| {
            player_displacement::decode_ack(data).is_ok_and(|ack| ack == d.sequence)
        }) {
            self.pending.pop_front();
        }
    }

    pub(in super::super) fn clear(&mut self) {
        self.pending.clear();
    }
}

impl Guest {
    /// `ServerPlayer.onUpdateAbilities`: the guest's abilities, speeds included.
    pub fn abilities_packet(&self) -> play::Clientbound {
        play::Clientbound::PlayerAbilities(self.abilities.packet())
    }
    /// [`Self::send`] of a packet whose body was encoded once for every receiver.
    pub fn send_shared(&self, packet: &play::Clientbound, body: &super::super::Body) {
        if !self.participates_online() {
            return;
        }
        if self.record.is_some() {
            self.note_change(packet);
        }
        self.sender.send_many([body.clone()]);
    }
    /// Waypoint packets for this guest, in order, as [`Self::send`] and [`Self::send_shared`] each,
    /// under one lock of its connection: a crowd's locator bar sends this guest hundreds a tick.
    pub fn send_waypoints(&self, run: &[(u32, super::super::waypoints::Sent)]) {
        if !self.participates_online() {
            return;
        }
        if self.record.is_some() {
            run.iter().for_each(|(_, s)| self.note_change(s.packet()));
        }
        self.sender
            .send_many(run.iter().filter_map(|(_, s)| s.body()));
    }
    pub fn send(&self, packet: &play::Clientbound) {
        if !self.receives_packets() {
            return;
        }
        if self.record.is_some() {
            self.note_change(packet);
        }
        // Far terrain judges nothing of this player until the tick settles it in its new
        // level, so no tile of the old one is queued after the packet that leaves it.
        if matches!(
            packet,
            play::Clientbound::Respawn(_) | play::Clientbound::Login(_)
        ) {
            self.sender.level_changing();
            self.new_player
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let play::Clientbound::Ping(p) = packet {
            self.pings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sent(p.id, std::time::Instant::now());
        }
        match packet.try_encode() {
            Ok(body) => self.sender.send(body),
            Err(error) => eprintln!("[lan] send refused: {error}"),
        }
    }
    /// Whether the guest's play epoch has attachment sync negotiated (a vanilla client never
    /// offers it).
    pub fn negotiated_attachment_sync(&self) -> bool {
        crate::raw_payloads::negotiated(self.sender.payload_transport(), attachment_sync::CHANNEL)
    }
    /// Whether the guest's play epoch has head rotation sync negotiated (a vanilla client
    /// never offers it).
    pub fn negotiated_head_rotation_sync(&self) -> bool {
        crate::raw_payloads::negotiated(
            self.sender.payload_transport(),
            head_rotation_sync::CHANNEL,
        )
    }
    /// Whether the guest's play epoch has exhaustion sync negotiated (a vanilla client
    /// never offers it, and a Horizon client offers it only when a loaded mod asked).
    pub fn negotiated_exhaustion_sync(&self) -> bool {
        crate::raw_payloads::negotiated(self.sender.payload_transport(), exhaustion_sync::CHANNEL)
    }
    /// Clear the last-sent exhaustion so the next vitals pass sends it again.
    pub fn reset_sent_exhaustion(&mut self) {
        self.sent_exhaustion = None;
    }
    /// The body's exhaustion, or the loaded body's until the first body exists.
    pub fn exhaustion(&self) -> f32 {
        self.motion
            .as_ref()
            .map(|m| m.health.food.exhaustion)
            .or_else(|| self.loaded_body.as_ref().map(|b| b.food_exhaustion))
            .unwrap_or(0.0)
    }
    /// Whether the guest's play epoch has `horizon:mod_particle_data` negotiated: it reads a
    /// mod particle's four numbers (`ParticleData::ModData`). An older Horizon build never
    /// offers it and is sent the name-only entry instead.
    pub fn negotiated_mod_particle_data(&self) -> bool {
        crate::raw_payloads::negotiated(
            self.sender.payload_transport(),
            horizon_protocol::mod_particle_data::CHANNEL,
        )
    }
    /// Whether the guest's play epoch has both `horizon:general_entity` and
    /// `horizon:attachment_sync` negotiated: only such clients are paired with
    /// mod-declared general entities.
    pub fn negotiated_general_entity(&self) -> bool {
        crate::raw_payloads::negotiated(
            self.sender.payload_transport(),
            horizon_protocol::general_entity::CHANNEL,
        ) && self.negotiated_attachment_sync()
    }
    /// A connected, loaded player we can move without using a teleport.
    pub fn next_player_displacement(&self) -> Option<u64> {
        if !self.participates_online()
            || !self.placed
            || !self.client_loaded()
            || self.disconnect_pending
            || self.landing
            || self.handover.is_some()
            || self.awaiting_teleport.is_some()
            || self.vehicle.is_some()
            || self.watching
            || self.sleeping
            || !crate::raw_payloads::negotiated(
                self.sender.payload_transport(),
                player_displacement::CHANNEL,
            )
        {
            return None;
        }
        self.displacements.next_sequence()
    }

    /// Commit a displacement already sent to this client. The authoritative body and the
    /// packet validation baselines move together; walking still starts at the old report.
    pub fn record_player_displacement(
        &mut self,
        sequence: u64,
        tick: u64,
        from: [f64; 3],
        at: [f64; 3],
        grounded: bool,
    ) {
        let movement = std::array::from_fn(|i| at[i] - from[i]);
        self.displacements.record(sequence, tick, movement);
        self.previous_position = self.position;
        self.position = at;
        self.release_tickets();
        self.moved = true;
        self.on_ground = grounded;
        self.rests_on_ground = grounded;
        self.client_is_floating = false;
        for (i, delta) in movement.into_iter().enumerate() {
            self.first_good[i] += delta;
            self.last_reported.0[i] += delta;
            if let Some(pending) = self.pending_move.as_mut() {
                pending.report.to[i] += delta;
            }
        }
    }

    /// Passages to hold or forget (arismoko/horizon#3775), if the guest is on a Horizon client, the only
    /// one that reads them, and placed or held (a hand-over's arrival is sent its chunks,
    /// so their passages too); a message that cannot be written is not sent.
    pub fn send_passage_sync(&self, message: &passage_sync::Message) {
        if !(self.placed || self.held) || self.brand != "horizon" {
            return;
        }
        match passage_sync::encode(message) {
            Ok(data) => self.send(&play::Clientbound::CustomPayload(CustomPayload {
                channel: passage_sync::CHANNEL.into(),
                data,
            })),
            Err(e) => log::debug!("Horizon: passage sync not sent: {e}"),
        }
    }
    /// [`Self::send`] of a `ChunksBiomes` whose body is `packet.encode()`, the same
    /// bytes for each guest with those columns. `note_change` ignores that packet.
    pub fn send_chunks_biomes_body(&self, body: Vec<u8>) {
        if !self.participates_online() {
            return;
        }
        self.sender.send(body);
    }
    /// What `packet` changes about how the client moves, for the prediction's replay: kept until
    /// the tick's ping places it (`Hub::anticheat_ping`).
    fn note_change(&self, packet: &play::Clientbound) {
        use play::Clientbound as C;
        let own = |id: i32| id == self.entity_id;
        let change = match packet {
            C::SetEntityMotion(p) if own(p.id) => {
                Change::Velocity(horizon_protocol::buf::LpVec3::quantize(p.velocity))
            }
            // An explosion's push (26.4 sends it as its own packet, ahead of the
            // explode packet): the impulse added to the player's velocity.
            C::AddEntityMotion(p) if own(p.id) => Change::Knockback(p.impulse),
            C::UpdateAttributes(p) if own(p.id) => {
                let speed = self.motion.as_ref().and_then(|m| {
                    m.attributes
                        .key("minecraft:movement_speed")
                        .map(|k| k.attribute().registry_id())
                });
                let sprint = p
                    .values
                    .iter()
                    .find(|a| Some(a.attribute) == speed)
                    .map(|a| a.modifiers.iter().any(|m| m.id == "minecraft:sprinting"));
                Change::Attributes { sprint }
            }
            C::SetEntityData(p) if own(p.id) => {
                let flags = |index: u8| {
                    p.values.iter().find_map(|v| match v {
                        (at, _, horizon_protocol::entity_data::Value::Byte(flags))
                            if *at == index =>
                        {
                            Some(*flags)
                        }
                        _ => None,
                    })
                };
                let also = |change: Change| {
                    self.changes
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((change, None));
                };
                // LivingEntity.DATA_LIVING_ENTITY_FLAGS: its using bit (0x01).
                if let Some(flags) = flags(8) {
                    also(Change::Using(flags & 1 != 0));
                }
                // Entity.DATA_SHARED_FLAGS_ID: its sprinting bit (0x08).
                let Some(flags) = flags(0) else {
                    return;
                };
                // Its gliding bit (0x80) is a change of its own.
                also(Change::Gliding(flags < 0));
                Change::Sprinting(flags & 0x08 != 0)
            }
            // USE_ITEM_COMPLETE: the client completes whatever it uses by then.
            C::EntityEvent(p) if own(p.id) && p.event == 9 => Change::Using(false),
            C::UpdateMobEffect(p) if own(p.id) => Change::Effects,
            C::RemoveMobEffect(p) if own(p.id) => Change::Effects,
            C::PlayerAbilities(_) => Change::Abilities,
            // The chest slot (InventoryMenu's slot 6): a glider.
            C::ContainerSetSlot(p) if p.container == 0 && p.slot == 6 => Change::Abilities,
            C::ContainerSetContent(p) if p.container == 0 => Change::Abilities,
            // What the server sends after a teleport, the client takes where it put it.
            C::PlayerPosition(_) => Change::Teleport,
            _ => return,
        };
        // As the packet has them: the body's attributes were just sent from, and the effects are
        // the ones the packet is one of (the body's flags follow on the player's next turn).
        let worn = match change {
            Change::Attributes { .. } => self
                .motion
                .as_ref()
                .map(|m| Worn::Attributes(Box::new(m.attributes.clone()))),
            Change::Effects => Some(Worn::Effects(crate::effects::StatusFlags {
                protection: self
                    .motion
                    .as_ref()
                    .map_or_else(Vec::new, |m| m.status.protection.clone()),
                ..self.effects.status()
            })),
            _ => None,
        };
        self.changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((change, worn));
    }
    /// When its client last said it uses an item and last let go of one, for the anticheat's log
    /// lines; empty for one that never used any.
    pub fn use_heard_text(&self, now: u64) -> String {
        let ago = |at: Option<u64>| match at {
            Some(at) => format!("heard {} ticks ago", now.saturating_sub(at)),
            None => "never heard".to_owned(),
        };
        match self.use_heard {
            Some(_) => format!(
                " (last use {}, last release {})",
                ago(self.use_heard),
                ago(self.release_heard)
            ),
            None => String::new(),
        }
    }
    /// Tells its own client its item use and Riptide spin (DATA_LIVING_ENTITY_FLAGS).
    pub fn tell_living(&mut self, flags: i8) {
        self.sent_living = Some(flags);
        self.send(&play::Clientbound::SetEntityData(play::SetEntityData {
            id: self.entity_id,
            values: vec![(
                8,
                horizon_protocol::entity_data::serializer::BYTE,
                horizon_protocol::entity_data::Value::Byte(flags),
            )],
        }));
    }
    pub fn send_all(&self, packets: &[play::Clientbound]) {
        for p in packets {
            self.send(p);
        }
    }
}
