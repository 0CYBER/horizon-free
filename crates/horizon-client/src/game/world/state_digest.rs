#![cfg(feature = "state-digest")]
//! Per-level-tick state digest (`HORIZON_STATE_DIGEST`), shared state dump
//! (`HORIZON_STATE_DUMP`), and RNG tape replay (`HORIZON_RNG_TAPE`): thin host
//! wrapper over [`horizon_gameplay::state_digest`].
use super::{
    Dim, FallingBlock, Game,
    entity::{Entity as _, EntityHandle, entity_lists_of, with_entity, with_entity_mut},
    general,
    persist::{OffLevel, PassengerSlot, RemovedVehicle},
};
use horizon_client::join_seq::JoinSeq;
use horizon_core::random::LegacyRandom;
use horizon_gameplay::state_digest::{
    DigestParts,
    dump::{
        DumpLineInput, be_bookkeeping, build_block_entity_dump_row, dump_sink, dump_ticks,
        uuid_string, write_dump_line,
    },
    hashing::{
        DigestLineInput, EntityWalkInput, PlayerDigestEntry, RetainedDigestEntry, SeatDigestEntry,
        SeatSlotDigest, WalkAccumulator, dispatch_enabled, format_digest_line,
        format_dispatch_event, hash_players, hash_retained, hash_seats, hash_tag, hasher, join_key,
        random_words, record_block_entity_digest, reset_join_base, set_rank_joins, sink,
        sorted_ticks, write_digest_line,
    },
    tape::{
        finish_tape_load, load_tape_from_env, parse_digest_sync_args, replay_tape_check_tick,
        restore_random, tape_active,
    },
};
use std::{
    hash::{Hash, Hasher},
    time::Instant,
};

impl DigestParts for FallingBlock {
    fn own_random(&self) -> Option<&LegacyRandom> {
        Some(&self.random)
    }
    fn own_random_mut(&mut self) -> Option<&mut LegacyRandom> {
        Some(&mut self.random)
    }
}

impl DigestParts for general::GeneralRow {}

impl Game<'_> {
    pub(super) fn begin_state_dispatch(&mut self, server: bool) {
        self.state_dispatch = (server && dispatch_enabled()).then(Default::default);
    }

    /// Record the family's dispatch after its eligibility checks.
    pub(super) fn trace_dispatch(&self, entity: &impl super::entity::Entity, passenger: bool) {
        if let Some(dispatch) = &self.state_dispatch {
            dispatch.borrow_mut().push(format_dispatch_event(
                passenger || self.vehicle_rides(entity.id()),
                &entity.native_type(),
                self.persist.uuid_of(entity.id()),
            ));
        }
    }

    /// The end of one level's tick: append its digest line.
    pub(super) fn state_digest_tick(&mut self, dim: Dim, running: Option<bool>, local_dim: Dim) {
        let dumping = dump_sink().is_some();
        let tape_on = tape_active();
        let mut sink = sink().map(|sink| sink.lock().unwrap());
        if sink.is_none() && !dumping && !tape_on {
            return;
        }
        let start = Instant::now();
        let detail = sink.as_ref().is_some_and(|sink| sink.detail);
        let mut walk_state: WalkAccumulator<EntityHandle> = WalkAccumulator::default();
        let visit =
            |state: &mut WalkAccumulator<EntityHandle>, handle: EntityHandle, seq: JoinSeq| {
                with_entity!(self, handle, e => {
                    let native_type = e.native_type();
                    state.record_entity(handle, EntityWalkInput {
                        discriminant: std::mem::discriminant(&handle),
                        native_type: &native_type,
                        id: e.id(),
                        seq: seq.get(),
                        position: e.position(),
                        velocity: e.velocity(),
                        rotation: e.rotation(),
                        health_bits: e.health_bits(),
                        is_living: e.is_living(),
                        is_removed: e.is_removed(),
                        extra: e.extra(),
                        own_random: e.own_random(),
                        uuid: self.persist.uuid_of(e.id()),
                        tape_on,
                        dumping,
                        detail,
                    });
                })
            };
        let walk = entity_lists_of!(self)
            .walk_in_join_order(|handle, seq| visit(&mut walk_state, handle, seq));
        let walk_error = walk.err().map(|e| format!("{e:?}"));
        if walk_error.is_some() {
            walk_state.reset();
            for handle in self.entity_handles() {
                visit(&mut walk_state, handle, JoinSeq::UNJOINED);
            }
        }
        let WalkAccumulator {
            entities,
            randoms,
            count,
            with_random,
            dump_entities,
            mut details,
            tape_handles,
        } = walk_state;

        let mut block_entities = hasher();
        let tickers = self.world.block_entities.ticker_slots();
        let mut be_count = 0u64;
        for &(pos, slot) in tickers.iter() {
            let Some(e) = self.world.block_entities.get(&pos) else {
                continue;
            };
            let name = self.data_block_name([pos.0, pos.1, pos.2]);
            let tag = horizon_client::save::block_entity_encode::encode(pos, e, &name);
            record_block_entity_digest(
                &mut block_entities,
                pos,
                slot,
                &name,
                &tag,
                detail,
                &mut details,
            );
            be_count += 1;
        }

        let mut player_entries = self.collect_player_digest_entries(dim, dim == local_dim);
        let (player_count, players_hash) = hash_players(&mut player_entries, detail, &mut details);

        let mut seat_entries = self.collect_seat_digest_entries(dim, dim == local_dim);
        let (seat_count, seats_hash) = hash_seats(&mut seat_entries, detail, &mut details);

        let mut retained_entries = self.collect_retained_digest_entries();
        let (retained_count, retained_hash) =
            hash_retained(&mut retained_entries, detail, &mut details);

        let level_random = random_words(&self.world.random);
        let next_join = join_key(JoinSeq::upcoming().get(), count);
        let mut ticks = hasher();
        let block_ticks = sorted_ticks(&self.block_ticks.blocks);
        let fluid_ticks = sorted_ticks(&self.block_ticks.fluids);
        block_ticks.hash(&mut ticks);
        fluid_ticks.hash(&mut ticks);

        let line = format_digest_line(&DigestLineInput {
            game_time: self.world.game_time,
            dim_id: dim.id(),
            running,
            entity_count: count,
            entities_hash: entities.finish(),
            with_random,
            randoms_hash: randoms.finish(),
            be_count,
            block_entities_hash: block_entities.finish(),
            player_count,
            players_hash,
            seat_count,
            seats_hash,
            retained_count,
            retained_hash,
            level_random,
            random_tick_value: self.block_ticks.random_tick_value,
            next_entity: self.next_entity,
            next_join,
            block_ticks_len: block_ticks.len(),
            fluid_ticks_len: fluid_ticks.len(),
            ticks_hash: ticks.finish(),
            walk_error: walk_error.as_deref(),
        });
        if let Some(sink) = &mut sink {
            write_digest_line(sink, start.elapsed(), &line, &details);
        }
        drop(sink);

        if dumping {
            let bes: Vec<_> = self.world.block_entities.entries().collect();
            let modelled: std::collections::HashSet<(i32, i32, i32)> =
                bes.iter().map(|(pos, _)| **pos).collect();
            let table = &self.res.behaviours().table;
            let block_ticks = dump_ticks(&block_ticks, |kind| {
                if (kind as usize) < table.block_count() && kind <= u32::from(u16::MAX) {
                    table
                        .info(horizon_world::level::states::BlockId(kind as u16))
                        .name
                        .to_string()
                } else {
                    format!("block#{kind}")
                }
            });
            let fluid_ticks = dump_ticks(&fluid_ticks, |kind| {
                horizon_world::fluid::FluidKind::from_tick_id(kind)
                    .map(|fluid| fluid.name().to_string())
                    .unwrap_or_else(|| format!("fluid#{kind}"))
            });
            let mut be_rows: Vec<((i32, i32, i32), serde_json::Value)> = bes
                .iter()
                .map(|(pos, e)| {
                    let name = self.data_block_name([pos.0, pos.1, pos.2]);
                    let mut tag =
                        horizon_client::save::block_entity_encode::encode(**pos, e, &name);
                    if let horizon_core::nbt::Tag::Compound(c) = &mut tag {
                        if name == "minecraft:hopper"
                            && let Some(state) = self.block_activity.hoppers.get(pos)
                        {
                            c.insert(
                                "TransferCooldown".into(),
                                horizon_core::nbt::Tag::Int(state.cooldown),
                            );
                        }
                        if name == "minecraft:comparator"
                            && let Some(output) = self.block_ticks.comparator_outputs.get(
                                &horizon_core::position::BlockPos {
                                    x: pos.0,
                                    y: pos.1,
                                    z: pos.2,
                                },
                            )
                        {
                            c.insert("OutputSignal".into(), horizon_core::nbt::Tag::Int(*output));
                        }
                    }
                    (**pos, build_block_entity_dump_row(**pos, &tag))
                })
                .collect();
            for (pos, output) in &self.block_ticks.comparator_outputs {
                let at = (pos.x, pos.y, pos.z);
                if modelled.contains(&at)
                    || self.data_block_name([pos.x, pos.y, pos.z]) != "minecraft:comparator"
                {
                    continue;
                }
                let mut tag = self
                    .world
                    .chunks
                    .get_chunk(pos.x >> 4, pos.z >> 4)
                    .and_then(|chunk| chunk.saved.as_deref())
                    .and_then(|saved| {
                        saved.block_entities.iter().find(|tag| {
                            let tagged = [tag.get("x"), tag.get("y"), tag.get("z")]
                                .map(|v| horizon_client::save::number(v).unwrap_or(0) as i32);
                            tagged == [pos.x, pos.y, pos.z]
                                && be_bookkeeping(tag).0 == "minecraft:comparator"
                        })
                    })
                    .cloned()
                    .unwrap_or_else(|| {
                        horizon_core::nbt::Tag::compound([
                            (
                                "id",
                                horizon_core::nbt::Tag::String("minecraft:comparator".into()),
                            ),
                            ("x", horizon_core::nbt::Tag::Int(pos.x)),
                            ("y", horizon_core::nbt::Tag::Int(pos.y)),
                            ("z", horizon_core::nbt::Tag::Int(pos.z)),
                        ])
                    });
                if let horizon_core::nbt::Tag::Compound(c) = &mut tag {
                    c.insert("OutputSignal".into(), horizon_core::nbt::Tag::Int(*output));
                }
                be_rows.push((at, build_block_entity_dump_row(at, &tag)));
            }
            be_rows.sort_by_key(|(pos, _)| *pos);
            write_dump_line(DumpLineInput {
                block_entities: be_rows.into_iter().map(|(_, row)| row).collect(),
                next_entity: self.next_entity,
                dim_id: dim.id(),
                entities: dump_entities,
                level_random: &self.world.random,
                rand_value: self.block_ticks.random_tick_value,
                block_ticks,
                fluid_ticks,
                game_time: self.world.game_time,
                running,
                dispatch_events: self.state_dispatch.take().map(|d| d.into_inner()),
            });
        }
        if tape_on {
            self.tape_replay_tick(dim, &tape_handles);
        }
    }

    pub(super) fn state_digest_rank_joins(&self) {
        set_rank_joins(true);
    }

    pub(super) fn state_digest_sync(&mut self, args: &[&str]) -> Result<(), String> {
        let (u, e, s) = parse_digest_sync_args(args)?;
        horizon_client::random_source::set_thread_uniquifier(u)?;
        self.next_entity = e;
        horizon_core::random::RandomSource::set_seed(&mut self.world.random, s);
        reset_join_base(JoinSeq::upcoming().get());
        Ok(())
    }

    pub(super) fn state_digest_tape_load(&mut self) -> Result<(), String> {
        let mut tape = load_tape_from_env()?;
        let dim = Dim::from_id(&tape.dimension);
        if dim.id() != tape.dimension {
            return Err(format!(
                "tape dimension {} is not a known dimension",
                tape.dimension
            ));
        }
        let back = if dim != self.dim {
            match self.enter_command_level(dim) {
                Some(back) => Some(back),
                None if self.dim == dim => None,
                None => {
                    return Err(format!(
                        "cannot open the tape's dimension {}",
                        tape.dimension
                    ));
                }
            }
        } else {
            None
        };
        tape.base = self.world.game_time;
        let mut restored = std::collections::HashSet::new();
        let mut no_random = std::collections::HashSet::new();
        if let Some(initial) = tape.segments.get(&(0, "level".to_string())) {
            restore_random(&mut self.world.random, initial.to);
            restored.insert("level".to_string());
        }
        for handle in self.entity_handles() {
            let uuid =
                with_entity!(self, handle, e => self.persist.uuid_of(e.id()).map(uuid_string));
            let Some(uuid) = uuid else { continue };
            let source = format!("entity:{uuid}");
            let Some(initial) = tape.segments.get(&(0, source.clone())) else {
                continue;
            };
            let has_random = with_entity!(self, handle, e => e.own_random().is_some());
            if has_random {
                with_entity_mut!(self, handle, e => {
                    if let Some(random) = e.own_random_mut() {
                        restore_random(random, initial.to);
                    }
                });
                restored.insert(source);
            } else {
                no_random.insert(source);
            }
        }
        finish_tape_load(tape, &restored, &no_random);
        if let Some(back) = back {
            self.enter_command_level(back);
        }
        Ok(())
    }

    fn tape_replay_tick(&mut self, dim: Dim, handles: &[(EntityHandle, Option<String>)]) {
        let mut entity_words: Vec<(String, Option<(u64, Option<u64>)>)> = Vec::new();
        let mut missing_uuid = false;
        for &(handle, ref uuid) in handles {
            let Some(uuid) = uuid else {
                missing_uuid = true;
                continue;
            };
            let words = with_entity!(self, handle, e => e.own_random().map(random_words));
            entity_words.push((format!("entity:{uuid}"), words));
        }
        let level_actual = random_words(&self.world.random);
        let Some(resync) = replay_tape_check_tick(
            dim.id(),
            self.world.game_time,
            level_actual,
            entity_words,
            missing_uuid,
        ) else {
            return;
        };
        if let Some((_, to)) = resync.iter().find(|(source, _)| source == "level") {
            let to = *to;
            restore_random(&mut self.world.random, to);
        }
        let by_source: std::collections::HashMap<&str, (u64, Option<u64>)> =
            resync.iter().map(|(s, to)| (s.as_str(), *to)).collect();
        for &(handle, ref uuid) in handles {
            let Some(uuid) = uuid else { continue };
            let source = format!("entity:{uuid}");
            let Some(&to) = by_source.get(source.as_str()) else {
                continue;
            };
            with_entity_mut!(self, handle, e => {
                if let Some(random) = e.own_random_mut() {
                    restore_random(random, to);
                }
            });
        }
    }

    fn collect_player_digest_entries(&self, dim: Dim, local: bool) -> Vec<PlayerDigestEntry> {
        let mut entries = Vec::new();
        if let Some(p) = self.player.as_ref().filter(|_| local) {
            entries.push(PlayerDigestEntry {
                sort_key: (0, 0, 0, 0),
                label: "local".to_owned(),
                name: String::new(),
                entity_id: self.own_entity_id(),
                placed: true,
                dead: p.health.health() <= 0.0,
                death_time: 0,
                game_mode: self.mode_id(),
                ticks: p.health.tick_count as u64,
                pos: [p.position.x, p.position.y, p.position.z],
                vel: [p.velocity.x, p.velocity.y, p.velocity.z],
                rot: [self.yaw, self.pitch, p.head_yaw],
                on_ground: p.ground.on_ground,
                is_passenger: p.is_passenger,
                flags: u8::from(p.swimming)
                    | (u8::from(p.flying) << 1)
                    | (u8::from(p.spectator) << 2),
                fire_ticks: p.fire_ticks,
                air: p.air,
                fall_distance: p.fall_distance,
                health: p.health.health(),
                absorption: p.health.absorption(),
                food: p.health.food.food,
                saturation: p.health.food.saturation,
                xp_level: self.experience.level,
                xp_total: self.experience.total,
                score: self.experience.score,
                vehicle: self.riding,
                vehicle_order: 0,
                random: Some(random_words(&p.random)),
            });
        }
        if let Some(host) = &self.lan {
            for g in host.hub.guests.as_slice() {
                if g.dimension != dim.id() {
                    continue;
                }
                let motion = g.motion.as_deref();
                entries.push(PlayerDigestEntry {
                    sort_key: (1, g.uuid, g.entity_id, g.conn),
                    label: format!("guest:{:032x}", g.uuid),
                    name: g.name.clone(),
                    entity_id: g.entity_id,
                    placed: g.placed,
                    dead: g.dead,
                    death_time: g.death_time,
                    game_mode: g.game_mode,
                    ticks: g.ticks,
                    pos: g.position,
                    vel: motion.map_or([0.0; 3], |m| [m.velocity.x, m.velocity.y, m.velocity.z]),
                    rot: [g.yaw, g.pitch, g.head_yaw],
                    on_ground: g.on_ground,
                    is_passenger: motion.is_some_and(|m| m.is_passenger),
                    flags: u8::from(g.sneaking)
                        | (u8::from(g.sprinting) << 1)
                        | (u8::from(g.fall_flying) << 2)
                        | (u8::from(g.sleeping) << 3),
                    fire_ticks: motion.map_or(0, |m| m.fire_ticks),
                    air: motion.map_or(0, |m| m.air),
                    fall_distance: motion.map_or(0.0, |m| m.fall_distance),
                    health: g.health,
                    absorption: motion
                        .map(|m| m.health.absorption())
                        .or(g.saved_absorption)
                        .unwrap_or(0.0),
                    food: g.food,
                    saturation: g.saturation,
                    xp_level: g.xp_level,
                    xp_total: g.xp_total,
                    score: g.score,
                    vehicle: g.vehicle,
                    vehicle_order: g.vehicle_order,
                    random: motion.map(|m| random_words(&m.random)),
                });
            }
        }
        entries
    }

    fn collect_seat_digest_entries(&self, dim: Dim, local: bool) -> Vec<SeatDigestEntry> {
        let mut entries = Vec::new();
        for (&vehicle, slots) in self.persist.passenger_slots.iter() {
            let slot_hashes: Vec<SeatSlotDigest> = slots
                .iter()
                .map(|slot| match slot {
                    PassengerSlot::Live(id) => SeatSlotDigest::Live(*id),
                    PassengerSlot::Saved(tag) => SeatSlotDigest::Saved(hash_tag(tag)),
                })
                .collect();
            entries.push(SeatDigestEntry::PassengerSlots {
                vehicle,
                slots: slot_hashes,
            });
        }
        for m in self.mobs.iter() {
            if m.extra.mount.is_some() || m.extra.rider.is_some() {
                entries.push(SeatDigestEntry::MobSeat {
                    id: m.id,
                    mount: m.extra.mount,
                    order: m.extra.vehicle_order,
                    rider: m.extra.rider,
                });
            }
            if let Some(owner) = m.extra.owner {
                entries.push(SeatDigestEntry::MobOwner { id: m.id, owner });
            }
        }
        if let Some(vehicle) = self.riding.filter(|_| local) {
            entries.push(SeatDigestEntry::PlayerSeat {
                player: "local".to_owned(),
                vehicle,
                order: 0,
            });
        }
        if let Some(host) = &self.lan {
            for g in host.hub.guests.as_slice() {
                if g.dimension == dim.id()
                    && let Some(vehicle) = g.vehicle
                {
                    entries.push(SeatDigestEntry::PlayerSeat {
                        player: format!("guest:{:032x}", g.uuid),
                        vehicle,
                        order: g.vehicle_order,
                    });
                }
            }
        }
        for (&id, obj) in &self.persist.off_level {
            if let OffLevel::Mob(m) = obj
                && let Some(owner) = m.extra.owner
            {
                entries.push(SeatDigestEntry::MobOwner { id, owner });
            }
        }
        for p in self.tridents.iter() {
            if p.owner_uuid.is_some() || p.guest.is_some() {
                entries.push(SeatDigestEntry::ProjectileOwner {
                    id: p.id,
                    owner: None,
                    owner_vehicle: None,
                    owner_uuid: p.owner_uuid,
                    guest: p.guest,
                });
            }
        }
        for p in self.rockets.iter() {
            if p.owner.is_some() || p.owner_uuid.is_some() || p.guest.is_some() {
                entries.push(SeatDigestEntry::ProjectileOwner {
                    id: p.id,
                    owner: p.owner,
                    owner_vehicle: None,
                    owner_uuid: p.owner_uuid,
                    guest: p.guest,
                });
            }
        }
        for p in self.creatures.projectiles.iter() {
            if p.owner.is_some()
                || p.owner_vehicle.is_some()
                || p.owner_uuid.is_some()
                || p.guest.is_some()
            {
                entries.push(SeatDigestEntry::ProjectileOwner {
                    id: p.id,
                    owner: p.owner,
                    owner_vehicle: p.owner_vehicle,
                    owner_uuid: p.owner_uuid,
                    guest: p.guest,
                });
            }
        }
        entries
    }

    fn collect_retained_digest_entries(&self) -> Vec<RetainedDigestEntry> {
        let mut entries = Vec::new();
        for (&id, obj) in &self.persist.off_level {
            let entry = match obj {
                OffLevel::Mob(m) => RetainedDigestEntry::OffLevel {
                    id,
                    kind: "mob",
                    native_type: m.native_type().into_owned(),
                    pos: [m.position.x, m.position.y, m.position.z],
                    vel: [m.velocity.x, m.velocity.y, m.velocity.z],
                    rot: m.rotation(),
                    health_bits: m.health_bits(),
                    removed: m.is_removed(),
                    mount: m.extra.mount,
                    vehicle_order: m.extra.vehicle_order,
                    random: m.own_random().map(random_words),
                },
                OffLevel::Boat(b) => RetainedDigestEntry::OffLevel {
                    id,
                    kind: "boat",
                    native_type: b.native_type().into_owned(),
                    pos: [b.position.x, b.position.y, b.position.z],
                    vel: [b.velocity.x, b.velocity.y, b.velocity.z],
                    rot: b.rotation(),
                    health_bits: b.health_bits(),
                    removed: b.is_removed(),
                    mount: None,
                    vehicle_order: 0,
                    random: b.own_random().map(random_words),
                },
                OffLevel::Cart(c) => RetainedDigestEntry::OffLevel {
                    id,
                    kind: "cart",
                    native_type: c.native_type().into_owned(),
                    pos: [c.position.x, c.position.y, c.position.z],
                    vel: [c.velocity.x, c.velocity.y, c.velocity.z],
                    rot: c.rotation(),
                    health_bits: c.health_bits(),
                    removed: c.is_removed(),
                    mount: None,
                    vehicle_order: 0,
                    random: c.own_random().map(random_words),
                },
            };
            entries.push(entry);
        }
        for (&id, vehicle) in &self.persist.removed_vehicles {
            let (kind, native_type, pos, vel, rot) = match vehicle {
                RemovedVehicle::Boat(b) => (
                    "boat",
                    b.native_type().into_owned(),
                    [b.position.x, b.position.y, b.position.z],
                    [b.velocity.x, b.velocity.y, b.velocity.z],
                    b.rotation(),
                ),
                RemovedVehicle::Cart(c) => (
                    "cart",
                    c.native_type().into_owned(),
                    [c.position.x, c.position.y, c.position.z],
                    [c.velocity.x, c.velocity.y, c.velocity.z],
                    c.rotation(),
                ),
            };
            entries.push(RetainedDigestEntry::RemovedVehicle {
                id,
                kind,
                native_type,
                pos,
                vel,
                rot,
            });
        }
        for target in &self.persist.removals {
            entries.push(RetainedDigestEntry::PendingRemoval(format!("{target:?}")));
        }
        for target in &self.persist.destroying_vehicles {
            entries.push(RetainedDigestEntry::DestroyingVehicle(format!(
                "{target:?}"
            )));
        }
        entries
    }
}
