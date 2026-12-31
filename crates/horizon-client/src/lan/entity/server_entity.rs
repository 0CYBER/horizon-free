//! Shared per-entity tracking state (`ServerEntity`), delta encoding, and riding map.
use super::*;

/// `AbstractArrow`: every update sends its position and rotation.
pub(super) fn is_arrow(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:trident"
    )
}

/// `LivingEntity.isFallFlying`: bit 7 of `DATA_SHARED_FLAGS_ID`, which only
/// a living entity's glide sets.
pub(super) fn fall_flying(e: &EntityState) -> bool {
    e.meta
        .iter()
        .any(|(index, _, v)| *index == 0 && matches!(v, Value::Byte(f) if *f as u8 & 0x80 != 0))
}

/// `AbstractHurtingProjectile.accelerationPower` by entity type (0.1, 0.0 for
/// a wind charge), sent with each velocity update; what a state that carries
/// none of its own falls back to.
pub(super) fn acceleration_power(kind: &str) -> Option<f64> {
    match kind {
        "minecraft:fireball"
        | "minecraft:small_fireball"
        | "minecraft:dragon_fireball"
        | "minecraft:wither_skull" => Some(0.1),
        "minecraft:wind_charge" | "minecraft:breeze_wind_charge" => Some(0.0),
        _ => None,
    }
}

impl Riding {
    pub fn clear(&mut self) {
        self.passengers.clear();
        self.vehicle.clear();
    }
    /// `passenger` rides `vehicle`, after the ones already riding it.
    pub fn add(&mut self, vehicle: i32, passenger: i32) {
        self.passengers.entry(vehicle).or_default().push(passenger);
        self.vehicle.insert(passenger, vehicle);
    }
    pub fn passengers(&self, id: i32) -> &[i32] {
        self.passengers.get(&id).map_or(&[], Vec::as_slice)
    }
    pub(super) fn set_passengers(&self, vehicle: i32) -> play::Clientbound {
        play::Clientbound::SetPassengers(SetPassengers {
            vehicle,
            passengers: self.passengers(vehicle).to_vec(),
        })
    }
}

/// SectionPos.of(entity).
pub(super) fn section_of(position: [f64; 3]) -> [i32; 3] {
    position.map(|v| (v.floor() as i32) >> 4)
}

/// VecDeltaCodec.encode.
pub(super) fn encode(v: f64) -> i64 {
    horizon_core::jmath::round(v * 4096.0)
}

/// `VecDeltaCodec.tryEncode`: the path as deltas from `base`, a stepped one
/// step by step from the step before; None when a delta is too big for a short.
pub(super) fn try_encode(base: [f64; 3], path: &PositionPath) -> Option<VecDelta> {
    let delta = |from: [f64; 3], to: [f64; 3]| {
        let d = [0, 1, 2].map(|k| encode(to[k]) - encode(from[k]));
        d.iter()
            .all(|v| i16::try_from(*v).is_ok())
            .then(|| d.map(|v| v as i16))
    };
    match path {
        PositionPath::Linear(p) => delta(base, *p).map(VecDelta::Linear),
        PositionPath::Stepped(steps, start_immediately) => {
            let mut from = base;
            let mut out = Vec::with_capacity(steps.len());
            for (p, ticks) in steps {
                out.push((delta(from, *p)?, *ticks));
                from = *p;
            }
            Some(VecDelta::Stepped(out, *start_immediately))
        }
    }
}

/// `VecDelta.hasDeltaX` and `hasDeltaZ` (any step's, for a stepped delta), as
/// the nonzero x and z `full_precision_required` reads.
pub(super) fn delta_axes(delta: &VecDelta) -> [i64; 3] {
    match delta {
        VecDelta::Linear(d) => d.map(i64::from),
        VecDelta::Stepped(steps, _) => [
            i64::from(steps.iter().any(|(d, _)| d[0] != 0)),
            0,
            i64::from(steps.iter().any(|(d, _)| d[2] != 0)),
        ],
    }
}

/// `ServerEntity.isFullPrecisionEncodingRequired`: an item whose last move was
/// stopped by a block rests where the collision solver left it, which is not on
/// the 1/4096 grid a delta decodes to; vanilla sends its exact position instead.
/// The axis pairs are vanilla's own: a vertical stop looks at x and z, a
/// horizontal one at z and x.
pub(super) fn full_precision_required(e: &EntityState, delta: [i64; 3]) -> bool {
    if e.kind != "minecraft:item" {
        return false;
    }
    let loss = |v: f64| encode(v) as f64 / 4096.0 - v;
    let vertical =
        delta[0] != 0 && loss(e.position[0]) != 0.0 || delta[2] != 0 && loss(e.position[2]) != 0.0;
    let horizontal =
        delta[0] != 0 && loss(e.position[2]) != 0.0 || delta[2] != 0 && loss(e.position[0]) != 0.0;
    e.vertical_collision && vertical || e.horizontal_collision && horizontal
}

/// Where a client is told entity `e` at `at` is: a boat's or a raft's height on the 1/4096 grid
/// its relative moves keep to. Told the exact height instead, as vanilla does after every 400
/// ticks, the copy of a boat at rest on the water could rise by less than a step, and whoever
/// stood on it dropped through it.
pub(super) fn standable(e: &EntityState, at: [f64; 3]) -> [f64; 3] {
    if e.kind.ends_with("_boat") || e.kind.ends_with("_raft") {
        return [at[0], encode(at[1]) as f64 / 4096.0, at[2]];
    }
    at
}

/// A mod's tracking range in whole blocks, rounded up; a range that is not finite or is negative
/// counts as none.
pub(super) fn override_blocks(blocks: Option<f64>) -> Option<i32> {
    blocks
        .filter(|b| b.is_finite() && *b >= 0.0)
        .map(|b| b.min(1_000_000.0).ceil() as i32)
}

/// The shared `kind` string of a `Tracked`: kinds repeat for nearly every
/// entity (thousands of items, hundreds of zombies), so each distinct kind
/// keeps one allocation for the process instead of one per entity.
pub(super) fn intern_kind(kind: &str) -> Arc<str> {
    use std::sync::{Mutex, OnceLock};
    static KINDS: OnceLock<Mutex<std::collections::HashMap<Arc<str>, Arc<str>>>> = OnceLock::new();
    let mut kinds = KINDS
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(kind) = kinds.get(kind) {
        return Arc::clone(kind);
    }
    let kind = Arc::from(kind);
    kinds.insert(Arc::clone(&kind), Arc::clone(&kind));
    kind
}

impl ServerEntity {
    /// The tracking range in blocks: a mod's, or the type's chunks (in `i64`
    /// so wide declared ranges scale before clamping).
    pub(super) fn range_blocks(&self) -> i64 {
        self.range_override
            .map_or(i64::from(self.range) * 16, i64::from)
    }
    /// `new ServerEntity`: the entity as it is when it joins the level.
    pub(super) fn new(e: &EntityState, kind: Option<i32>, riding: &Riding) -> Self {
        Self::new_after(e, kind, riding, None)
    }

    pub(super) fn new_after(
        e: &EntityState,
        kind: Option<i32>,
        riding: &Riding,
        previous: Option<&Self>,
    ) -> Self {
        // Consecutive arrivals often share a type (a sheet of falling sand).
        // Reuse only its interned name and type defaults, never an entity's range override.
        let (name, (range, interval, track_deltas)) = match previous {
            Some(s) if s.general == e.general && s.tracked.kind.as_ref() == e.kind => (
                Arc::clone(&s.tracked.kind),
                (s.range, s.interval, s.track_deltas),
            ),
            _ => {
                let settings = if e.general {
                    tracking::general(&e.kind).unwrap_or((5, 3, true))
                } else {
                    tracking::settings(&e.kind)
                };
                (intern_kind(&e.kind), settings)
            }
        };
        Self {
            tracked: Arc::new(Tracked {
                uuid: e.uuid,
                kind: name,
            }),
            kind: if e.general { None } else { kind },
            range,
            range_override: override_blocks(e.tracking_range),
            interval,
            track_deltas,
            arrow: !e.general && is_arrow(&e.kind),
            power: if e.general {
                None
            } else {
                e.acceleration_power.or_else(|| acceleration_power(&e.kind))
            },
            base: e.position,
            rotation: (pack_degrees(e.pitch), pack_degrees(e.yaw)),
            head: pack_degrees(e.head_yaw),
            velocity: e.velocity,
            minecart_steps: e.minecart_steps.clone().map(Box::new),
            tracked_steps: None,
            ticks_since_step: -1,
            meta: e.meta.clone(),
            equipment: e.equipment.clone(),
            attributes: e.attributes.clone(),
            was_on_ground: e.on_ground,
            tick: 0,
            teleport_delay: 0,
            passengers: (!riding.passengers(e.id).is_empty())
                .then(|| Box::new(riding.passengers(e.id).to_vec())),
            was_riding: false,
            leash: e.leash,
            seen: 0,
            index: 0,
            added: true,
            section: section_of(e.position),
            spectator: e.spectator,
            watching: e.watching,
            hidden: e.hidden,
            general: e.general,
        }
    }

    /// Where the clients tracking it have it now.
    pub(super) fn last_sent(&self) -> LastSent {
        LastSent {
            position: self.base,
            velocity: self.velocity,
            rotation: self.rotation,
            head: self.head,
        }
    }

    /// Encode the pairing packets for this entity: `horizon:general_entity` for
    /// a general row, or vanilla `AddEntity` for ordinary types, introduced at
    /// `at`. Returns `None` if the entity cannot be paired (unknown vanilla type
    /// or unencodable general spawn), in which case no client tracks it.
    pub(super) fn pairing_bodies(
        &self,
        e: &EntityState,
        at: LastSent,
        riding: &Riding,
        packets: &mut Vec<play::Clientbound>,
    ) -> Option<Bodies> {
        packets.clear();
        if self.general {
            let spawn = horizon_protocol::general_entity::Message::Spawn(
                horizon_protocol::general_entity::Spawn {
                    id: e.id,
                    uuid: e.uuid,
                    kind: e.kind.clone(),
                    position: at.position,
                    yaw: e.yaw,
                    pitch: e.pitch,
                    velocity: at.velocity,
                },
            );
            let data = match horizon_protocol::general_entity::encode(&spawn) {
                Ok(data) => data,
                Err(err) => {
                    log::debug!(
                        "Horizon: general entity spawn not sent for {} ({}): {err}",
                        e.id,
                        e.kind
                    );
                    return None;
                }
            };
            packets.push(play::Clientbound::CustomPayload(
                horizon_protocol::packets::custom_payload::CustomPayload {
                    channel: horizon_protocol::general_entity::CHANNEL.into(),
                    data,
                },
            ));
            if !self.meta.is_empty() {
                packets.push(play::Clientbound::SetEntityData(SetEntityData {
                    id: e.id,
                    values: self.meta.clone(),
                }));
            }
            if !riding.passengers(e.id).is_empty() {
                packets.push(riding.set_passengers(e.id));
            }
            if let Some(&vehicle) = riding.vehicle.get(&e.id) {
                packets.push(riding.set_passengers(vehicle));
            }
            if let Some(dest) = e.leash {
                packets.push(play::Clientbound::SetEntityLink(SetEntityLink {
                    source: e.id,
                    dest,
                }));
            }
            return Some(Bodies::of(packets));
        }
        let kind = self.kind?;
        self.pairing(e, at, kind, riding, packets);
        Some(Bodies::of(packets))
    }

    /// ServerEntity.sendPairingData: the packets that introduce the entity
    /// to a client that starts tracking it, at the place, rotation and motion
    /// `at` last sent (`ClientboundAddEntityPacket(entity, serverEntity, data)`):
    /// the next relative move counts from there for this client too.
    pub(super) fn pairing(
        &self,
        e: &EntityState,
        at: LastSent,
        kind: i32,
        riding: &Riding,
        out: &mut Vec<play::Clientbound>,
    ) {
        out.push(play::Clientbound::AddEntity(AddEntity {
            id: e.id,
            uuid: e.uuid,
            kind,
            position: standable(e, at.position),
            velocity: at.velocity,
            pitch: at.rotation.0,
            yaw: at.rotation.1,
            head_yaw: at.head,
            data: e.data,
        }));
        if !self.meta.is_empty() {
            out.push(play::Clientbound::SetEntityData(SetEntityData {
                id: e.id,
                values: self.meta.clone(),
            }));
        }
        // getSyncableAttributes: the instances as they are now.
        if !e.attributes.is_empty() {
            out.push(play::Clientbound::UpdateAttributes(UpdateAttributes {
                id: e.id,
                values: e.attributes.clone(),
            }));
        }
        if !self.equipment.is_empty() {
            out.push(play::Clientbound::SetEquipment(SetEquipment {
                id: e.id,
                slots: self.equipment.clone(),
            }));
        }
        if !riding.passengers(e.id).is_empty() {
            out.push(riding.set_passengers(e.id));
        }
        if let Some(&vehicle) = riding.vehicle.get(&e.id) {
            out.push(riding.set_passengers(vehicle));
        }
        // A leashed entity: who holds its lead.
        if let Some(dest) = e.leash {
            out.push(play::Clientbound::SetEntityLink(SetEntityLink {
                source: e.id,
                dest,
            }));
        }
    }

    /// `SteppedInterpolationTracker.addStep`: a step at `position` with the
    /// ticks since the last one, if any passed.
    pub(super) fn add_step(&mut self, position: [f64; 3]) {
        if self.ticks_since_step > 0 {
            self.tracked_steps
                .get_or_insert_with(|| Box::new(Vec::new()))
                .push((position, self.ticks_since_step));
            self.ticks_since_step = 0;
        }
    }

    /// Changes since the last update (ServerEntity.sendChanges): movement and
    /// rotation every update interval (positions at least every 60 ticks, a
    /// full position sync every 400 or when the entity lands or leaves the
    /// ground), velocity for types that track it, changed data at once.
    pub(super) fn send_changes(
        &mut self,
        e: &EntityState,
        riding: &Riding,
        out: &mut Vec<play::Clientbound>,
    ) {
        if let Some(steps) = &e.minecart_steps {
            self.minecart_steps
                .get_or_insert_with(|| Box::new(Vec::new()))
                .extend_from_slice(steps);
        } else if let Some(steps) = &mut self.minecart_steps {
            steps.clear();
        }
        let passengers = riding.passengers(e.id);
        let held: &[i32] = self.passengers.as_ref().map_or(&[], |p| p.as_slice());
        // Not `!=`: that is a `memcmp`, which on two empty slices (nearly every
        // entity) costs AVX-512 CPUs a suppressed fault each time.
        if !passengers.iter().eq(held) {
            out.push(riding.set_passengers(e.id));
            self.passengers
                .get_or_insert_with(|| Box::new(Vec::new()))
                .clear();
            self.passengers
                .as_mut()
                .expect("just inserted")
                .extend_from_slice(passengers);
        }
        self.send_leash(e, out);
        // SteppedInterpolationTracker.updateTracking: a tick more since the
        // last step, and a step where the entity bounced (Entity.syncPosition,
        // which only living entities' movement sets).
        if e.stepped {
            self.ticks_since_step += 1;
            if e.sync_position {
                self.add_step(e.position);
            }
        }
        // ServerEntity.sendChanges: a bounce moves the update clock onto its next
        // send tick (UpdateInterval.nextInterval; 0 for NEVER), so it goes out now.
        if e.sync_position {
            self.tick = self
                .tick
                .checked_div(self.interval)
                .map_or(0, |n| (n + 1) * self.interval);
        }
        // SynchedEntityData.isDirty: once for every client.
        let dirty = e.meta != self.meta || e.forced_meta != [0; 4];
        let due = self.interval != 0 && self.tick.is_multiple_of(self.interval);
        if due || dirty || e.needs_sync {
            let rotation = (pack_degrees(e.pitch), pack_degrees(e.yaw));
            let turned = |a: i8, b: i8| (i32::from(a) - i32::from(b)).abs() >= 1;
            let rotate = self.arrow
                || turned(rotation.1, self.rotation.1)
                || turned(rotation.0, self.rotation.0);
            if riding.vehicle.contains_key(&e.id) {
                // A passenger: its rotation alone (its vehicle places it).
                if rotate {
                    out.push(play::Clientbound::MoveEntityRot(MoveEntityRot(
                        MoveEntity {
                            id: e.id,
                            delta: None,
                            rotation: Some((rotation.1, rotation.0)),
                            on_ground: e.on_ground,
                        },
                    )));
                    self.rotation = rotation;
                }
                // interpolationTracker.clear: a passenger's steps are never sent.
                if let Some(steps) = &mut self.tracked_steps {
                    steps.clear();
                }
                self.ticks_since_step = 0;
                self.base = e.position;
                self.was_riding = true;
                self.send_dirty(e, dirty, out);
                self.send_head(e, out);
                self.tick += 1;
                self.send_equipment(e, out);
                return;
            }
            if e.minecart_steps.is_some() {
                self.send_dirty(e, dirty, out);
                self.send_minecart(e, rotation, rotate, out);
                self.send_head(e, out);
                self.tick += 1;
                self.send_equipment(e, out);
                return;
            }
            self.teleport_delay += 1;
            let d: f64 = (0..3).map(|k| (e.position[k] - self.base[k]).powi(2)).sum();
            let send_position = self.arrow || d >= 7.629_394_5e-6 || self.tick.is_multiple_of(60);
            // SteppedInterpolationTracker.getPositionPath, then clear: the
            // current position is the last step of a bounced path.
            if e.stepped {
                self.add_step(e.position);
            }
            let path = if self
                .tracked_steps
                .as_ref()
                .is_none_or(|steps| steps.is_empty())
            {
                PositionPath::Linear(e.position)
            } else {
                PositionPath::Stepped(
                    self.tracked_steps
                        .take()
                        .map_or_else(Vec::new, |steps| *steps),
                    e.needs_sync,
                )
            };
            self.ticks_since_step = 0;
            let sync = EntityPositionSync {
                id: e.id,
                path: match &path {
                    PositionPath::Linear(at) => PositionPath::Linear(standable(e, *at)),
                    stepped => stepped.clone(),
                },
                yaw: e.yaw,
                pitch: e.pitch,
                head_yaw: e.head_yaw,
                on_ground: e.on_ground,
            };
            // ServerEntity.createMovePacket.
            let packet = if e.precise
                || self.teleport_delay > 400
                || self.was_riding
                || self.was_on_ground != e.on_ground
            {
                self.was_on_ground = e.on_ground;
                self.teleport_delay = 0;
                self.was_riding = false;
                Some(play::Clientbound::EntityPositionSync(sync))
            } else if send_position {
                let delta = try_encode(self.base, &path)
                    .filter(|d| !full_precision_required(e, delta_axes(d)));
                if let Some(delta) = delta {
                    let m = MoveEntity {
                        id: e.id,
                        delta: Some(delta),
                        rotation: rotate.then_some((rotation.1, rotation.0)),
                        on_ground: e.on_ground,
                    };
                    Some(if rotate {
                        play::Clientbound::MoveEntityPosRot(MoveEntityPosRot(m))
                    } else {
                        play::Clientbound::MoveEntityPos(MoveEntityPos(m))
                    })
                } else {
                    Some(play::Clientbound::EntityPositionSync(sync))
                }
            } else if rotate {
                Some(play::Clientbound::MoveEntityRot(MoveEntityRot(
                    MoveEntity {
                        id: e.id,
                        delta: None,
                        rotation: Some((rotation.1, rotation.0)),
                        on_ground: e.on_ground,
                    },
                )))
            } else {
                None
            };
            // `|| entity instanceof LivingEntity l && l.isFallFlying()`: a
            // gliding player's motion goes out though players don't track it.
            if self.track_deltas || e.needs_sync || fall_flying(e) {
                let diff: f64 = (0..3)
                    .map(|k| (e.velocity[k] - self.velocity[k]).powi(2))
                    .sum();
                let still = e.velocity.iter().all(|v| *v == 0.0);
                if diff > 1.0e-7 || diff > 0.0 && still {
                    self.velocity = e.velocity;
                    let motion = play::Clientbound::SetEntityMotion(SetEntityMotion {
                        id: e.id,
                        velocity: e.velocity,
                    });
                    match e.acceleration_power.or(self.power) {
                        // A bundle: the motion and the projectile's power.
                        Some(power) => out.extend([
                            play::Clientbound::BundleDelimiter(horizon_protocol::packets::Empty),
                            motion,
                            play::Clientbound::ProjectilePower(play::ProjectilePower {
                                id: e.id,
                                power,
                            }),
                            play::Clientbound::BundleDelimiter(horizon_protocol::packets::Empty),
                        ]),
                        None => out.push(motion),
                    }
                }
            }
            if let Some(packet) = packet {
                let (position, rotated) = match &packet {
                    play::Clientbound::EntityPositionSync(_)
                    | play::Clientbound::MoveEntityPosRot(_) => (true, true),
                    play::Clientbound::MoveEntityPos(_) => (true, false),
                    _ => (false, true),
                };
                out.push(packet);
                if position {
                    self.base = e.position;
                }
                if rotated {
                    self.rotation = rotation;
                }
            }
            self.send_dirty(e, dirty, out);
            self.send_head(e, out);
        }
        self.tick += 1;
        self.send_equipment(e, out);
    }

    /// Leashable.setLeashedTo / dropLeash: sendToTrackingPlayers at once.
    pub(super) fn send_leash(&mut self, e: &EntityState, out: &mut Vec<play::Clientbound>) {
        if e.leash != self.leash {
            out.push(play::Clientbound::SetEntityLink(SetEntityLink {
                source: e.id,
                dest: e.leash.unwrap_or(0),
            }));
            self.leash = e.leash;
        }
    }

    /// ServerEntity.handleMinecartPosRot: send every recorded substep in order.
    /// Only an empty queue uses the fallback endpoint (e.g. a stationary cart
    /// teleported by a command); this never replaces a curved track's steps.
    pub(super) fn send_minecart(
        &mut self,
        e: &EntityState,
        rotation: (i8, i8),
        rotate: bool,
        out: &mut Vec<play::Clientbound>,
    ) {
        if self
            .minecart_steps
            .as_ref()
            .is_none_or(|steps| steps.is_empty())
        {
            let distance: f64 = (0..3).map(|k| (e.position[k] - self.base[k]).powi(2)).sum();
            let motion: f64 = (0..3)
                .map(|k| (e.velocity[k] - self.velocity[k]).powi(2))
                .sum();
            if distance >= 7.629_394_531_25e-6
                || self.tick.is_multiple_of(60)
                || rotate
                || motion > 1.0e-7
            {
                self.minecart_steps
                    .get_or_insert_with(|| Box::new(Vec::new()))
                    .push(play::MinecartStep {
                        position: e.position,
                        movement: e.velocity,
                        yaw: rotation.1,
                        pitch: rotation.0,
                        weight: 1.0,
                    });
            }
        }
        if self
            .minecart_steps
            .as_ref()
            .is_some_and(|steps| !steps.is_empty())
        {
            out.push(play::Clientbound::MoveMinecartAlongTrack(
                play::MoveMinecartAlongTrack {
                    id: e.id,
                    steps: std::mem::take(&mut self.minecart_steps)
                        .map_or(Vec::new(), |steps| *steps),
                },
            ));
        }
        // Vanilla updates these even when no packet was needed; its
        // lastSentMovement is deliberately unchanged in this branch.
        self.rotation = rotation;
        self.base = e.position;
    }

    /// ServerEntity.sendDirtyEntityData: the changed entity data, then the
    /// attribute instances that changed since they were last sent
    /// (`AttributeMap.getAttributesToSync`).
    pub(super) fn send_dirty(
        &mut self,
        e: &EntityState,
        dirty: bool,
        out: &mut Vec<play::Clientbound>,
    ) {
        if dirty {
            let mut changed: Vec<_> = e
                .meta
                .iter()
                .filter(|m| {
                    e.forced_meta[usize::from(m.0) / 64] & (1 << (m.0 % 64)) != 0
                        || !self.meta.contains(m)
                })
                .cloned()
                .collect();
            // A value back at its default is left out of the state, but the
            // clients still hold the old one: Entity's shared flags and pose go
            // back to 0 (a player standing up again, a mob no longer on fire),
            // a sleeper's bed to none, an item frame's item to empty and its
            // rotation to 0 (ItemFrame.DATA_ITEM and DATA_ROTATION).
            let frame = e.kind.ends_with("item_frame");
            for (index, kind, _) in &self.meta {
                let default = match (*index, *kind) {
                    (0, serializer::BYTE) => Value::Byte(0),
                    // Entity.DATA_NO_GRAVITY, shared with falling blocks.
                    (5, serializer::BOOLEAN) => Value::Bool(false),
                    (6, serializer::POSE) => Value::Id(0),
                    (14, serializer::OPTIONAL_BLOCK_POS) => Value::OptPos(None),
                    (9, serializer::ITEM_STACK) if frame => Value::Item(None),
                    (10, serializer::INT) if frame => Value::Int(0),
                    _ => match e.defaults.iter().find(|d| (d.0, d.1) == (*index, *kind)) {
                        Some(d) => d.2.clone(),
                        None => continue,
                    },
                };
                if !e.meta.iter().any(|m| m.0 == *index) {
                    changed.push((*index, *kind, default));
                }
            }
            if e.forced_meta != [0; 4] {
                for default in &e.defaults {
                    let index = usize::from(default.0);
                    if e.forced_meta[index / 64] & (1 << (index % 64)) != 0
                        && !e.meta.iter().any(|m| m.0 == default.0)
                        && !changed.iter().any(|m| m.0 == default.0)
                    {
                        changed.push(default.clone());
                    }
                }
            }
            if !changed.is_empty() {
                out.push(play::Clientbound::SetEntityData(SetEntityData {
                    id: e.id,
                    values: changed,
                }));
            }
            self.meta.clone_from(&e.meta);
        }
        if e.attributes != self.attributes {
            let changed = changed_attributes(&e.attributes, &self.attributes);
            if !changed.is_empty() {
                out.push(play::Clientbound::UpdateAttributes(UpdateAttributes {
                    id: e.id,
                    values: changed,
                }));
            }
            self.attributes.clone_from(&e.attributes);
        }
    }

    pub(super) fn send_head(&mut self, e: &EntityState, out: &mut Vec<play::Clientbound>) {
        let head = pack_degrees(e.head_yaw);
        if (i32::from(head) - i32::from(self.head)).abs() >= 1 {
            out.push(play::Clientbound::RotateHead(RotateHead {
                id: e.id,
                head_yaw: head,
            }));
            self.head = head;
        }
    }

    /// LivingEntity.detectEquipmentUpdates: changed slots every tick.
    pub(super) fn send_equipment(&mut self, e: &EntityState, out: &mut Vec<play::Clientbound>) {
        if e.equipment != self.equipment {
            // Cleared slots are sent as empty stacks.
            let mut slots: Vec<(u8, Option<Stack>)> = e
                .equipment
                .iter()
                .filter(|m| !self.equipment.contains(m))
                .cloned()
                .collect();
            for (slot, _) in &self.equipment {
                if !e.equipment.iter().any(|(k, _)| k == slot) {
                    slots.push((*slot, None));
                }
            }
            if !slots.is_empty() {
                out.push(play::Clientbound::SetEquipment(SetEquipment {
                    id: e.id,
                    slots,
                }));
            }
            self.equipment.clone_from(&e.equipment);
        }
    }
}
