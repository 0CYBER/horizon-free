// Sculk block entity ticking, sensor activation, stepping, shrieking, and warden summoning.

impl Game<'_> {
    /// The block entity phase for sculk: vibration tickers and catalysts, in
    /// the order the block entities were added (`Level.tickBlockEntities`).
    pub(super) fn tick_sculk_blocks(&mut self) -> Result<()> {
        self.sculk_prepare();
        self.sculk_sync_index();
        // `ServerLevel.shouldTickBlocksAt` in a block-ticking chunk, from
        // every player's tickets (`update_chunk_tickets`), once the chunk is
        // lit: asked once per chunk, as the sensors share few chunks. Nothing
        // a sculk tick does loads, unloads or lights a chunk or moves a ticket.
        let levels = self.tickets.levels();
        let chunks = &self.world.chunks;
        let pending = &self.world.entities_pending;
        let mut ticking = FxHashMap::<(i32, i32), bool>::default();
        let mut ticks = |cx: i32, cz: i32| {
            *ticking.entry((cx, cz)).or_insert_with(|| {
                levels.block_ticking(cx, cz) && chunks.get(&(cx, cz)).is_some_and(|c| c.lit)
            })
        };
        // The ticking ones in the index's order, with whether the chunks
        // around them tick too. Most sensors and catalysts wait for a
        // vibration or a death: their tick would change nothing, so they
        // are passed over here (a vibration scheduled during these ticks is
        // chosen on the next tick at the earliest, as in vanilla).
        let entities = &self.world.block_entities;
        let due: Vec<((i32, i32, i32), bool)> = self
            .sculk
            .index
            .iter()
            .filter_map(|&key| {
                let (cx, cz) = (key.0 >> 4, key.2 >> 4);
                // `LevelChunk.isTicking`: inside the world border first,
                // then its own chunk's entities loaded too.
                if !self
                    .border
                    .geometry()
                    .is_within_bounds(f64::from(key.0), f64::from(key.2), 0.0)
                    || !ticks(cx, cz)
                    || pending.contains(&(cx, cz))
                    || matches!(entities.get(&key), Some(BlockEntity::Sculk(e)) if e.idle())
                {
                    return None;
                }
                let adjacent = (-1..=1).all(|dx| (-1..=1).all(|dz| ticks(cx + dx, cz + dz)));
                Some((key, adjacent))
            })
            .collect();
        for (key, adjacent) in due {
            self.tick_sculk_block(key, adjacent)?;
        }
        Ok(())
    }
    fn tick_sculk_block(&mut self, key: (i32, i32, i32), adjacent: bool) -> Result<()> {
        // A mod block's sculk template (a catalyst spreading, a sensor's vibrations) is the
        // template's own: it waits while the block's mod is off.
        let state = self.world.block(key.0, key.1, key.2);
        if self.native_authoritative()
            && crate::game::code_block_owners::suppressed(&self.pack.assets.registry, state)
        {
            return Ok(());
        }
        let time = self.world.game_time;
        let Some(entity) = self.sculk_entity(key) else {
            let stored = self.world.block_entities.stored(key);
            self.sculk.index.remove(&stored);
            return Ok(());
        };
        match entity.kind {
            SculkKind::Catalyst => {
                // SculkCatalystBlockEntity.serverTick.
                let mut spreader = std::mem::take(&mut entity.spreader);
                if !spreader.cursors.is_empty() {
                    let origin = BlockPos::new(key.0, key.1, key.2);
                    self.with_level(|b, level, ticks| {
                        b.sculk_update_cursors(level, ticks, &mut spreader, origin, true);
                    });
                    self.process_level_events()?;
                }
                if let Some(e) = self.sculk_entity(key) {
                    // Cursors added while spreading keep their place.
                    let added = std::mem::take(&mut e.spreader);
                    e.spreader = spreader;
                    for c in added.cursors {
                        e.spreader.add_cursor(c);
                    }
                }
            }
            SculkKind::Sensor | SculkKind::Calibrated | SculkKind::Shrieker => {
                let mut tick = entity
                    .vibration
                    .tick(time, adjacent, true, |d| d.floor() as i32);
                // Heard in the listener's stored frame; the particle, the click and the shriek
                // are at its alias nearest the players.
                let stored = key;
                let key = self.in_view(&self.alias_viewers(), stored);
                for info in [
                    tick.started.as_mut().map(|(info, _)| info),
                    tick.resumed.as_mut().map(|(info, _)| info),
                    tick.received.as_mut(),
                ]
                .into_iter()
                .flatten()
                {
                    info.pos[0] += f64::from(key.0 - stored.0);
                    info.pos[2] += f64::from(key.2 - stored.2);
                }
                if let Some((info, travel)) = tick.started {
                    let source = PositionSource::Block([key.0, key.1, key.2]);
                    self.vibration_particle(source, info.pos, center(key), travel);
                }
                if let Some((info, travel)) = tick.resumed {
                    let source = PositionSource::Block([key.0, key.1, key.2]);
                    let dest = center(key);
                    let initial = info.distance.floor() as i32;
                    // `tryReloadVibrationParticle` works in doubles.
                    let alpha = if initial > 0 {
                        1.0 - f64::from(travel) / f64::from(initial)
                    } else {
                        0.0
                    };
                    let current_pos = [
                        info.pos[0] + (dest[0] - info.pos[0]) * alpha,
                        info.pos[1] + (dest[1] - info.pos[1]) * alpha,
                        info.pos[2] + (dest[2] - info.pos[2]) * alpha,
                    ];
                    self.vibration_particle(source, current_pos, dest, travel);
                }
                if let Some(info) = tick.received {
                    self.sculk_receive(key, info)?;
                }
            }
        }
        Ok(())
    }

    // ---- sensors ----

    /// `onReceiveVibration` of a sensor or a shrieker.
    fn sculk_receive(&mut self, key: (i32, i32, i32), info: Info) -> Result<()> {
        let Some(entity) = self.sculk_entity(key) else {
            return Ok(());
        };
        let (kind, radius) = (entity.kind, entity.listener_radius());
        let origin = block_of(info.pos);
        let distance = (dist_sqr(origin, key) as f64).sqrt() as f32;
        let block = match kind {
            SculkKind::Sensor => "minecraft:sculk_sensor",
            SculkKind::Calibrated => "minecraft:calibrated_sculk_sensor",
            SculkKind::Shrieker => "minecraft:sculk_shrieker",
            SculkKind::Catalyst => "minecraft:sculk_catalyst",
        };
        let mut cancel = false;
        self.native_block_receive_game(
            self.dim.id(),
            [key.0, key.1, key.2],
            block,
            info.event,
            &mut cancel,
        );
        if cancel {
            return Ok(());
        }
        match kind {
            SculkKind::Sensor | SculkKind::Calibrated => {
                let state = self.world.block(key.0, key.1, key.2);
                if self.res.behaviours().sculk_sensor_can_activate(state) {
                    let frequency = self.mob_maps().vibration_frequency(info.event);
                    if let Some(e) = self.sculk_entity(key) {
                        e.last_frequency = frequency;
                    }
                    let power = sculk::redstone_strength(distance, radius);
                    self.activate_sensor_by(key, info, power, frequency)?;
                }
            }
            SculkKind::Shrieker => {
                // tryGetPlayer: the projectile's owner, else the source.
                let player = match info.owner {
                    Some(owner) => self.shriek_player(owner, info.owner_uuid),
                    None => info
                        .source
                        .and_then(EventSource::actor)
                        .and_then(|source| self.shriek_player(source, info.source_uuid)),
                };
                self.try_shriek_by(key, player)?;
            }
            SculkKind::Catalyst => {}
        }
        Ok(())
    }
    /// `SculkShriekerBlockEntity.tryGetPlayer`'s
    /// `getControllingPassenger() instanceof ServerPlayer`: a mob counts as a
    /// player only while one steers it (a saddled mount, a pig or strider whose
    /// rider holds its stick), not for a rider on a llama, an unsaddled horse or
    /// a pig without a carrot on a stick.
    fn rides_player(&self, who: Option<Who>) -> bool {
        matches!(who, Some(Who::Mob(id)) if self.mobs.iter().any(|m| m.id == id && equine::controlled(m)))
    }
    /// `SculkShriekerBlockEntity.tryGetPlayer(entity)`: the player `who` is,
    /// or rides, by whose tracker the shriek warns. A served player's events
    /// keep their UUID (`vibration_uuid`); a ridden mob's rider is the player
    /// in place or the served player on it.
    fn shriek_player(&self, who: Who, uuid: Option<[i32; 4]>) -> Option<ShriekPlayer> {
        let guests = self
            .lan
            .as_ref()
            .map_or(&[][..], |host| host.hub.guests.as_slice());
        match who {
            Who::Player => Some(match uuid.map(horizon_client::lan::playerdata::ints_uuid) {
                Some(uuid) if self.lan_acting_uuid != Some(uuid) => guests
                    .iter()
                    .find(|g| g.uuid == uuid)
                    .map_or(ShriekPlayer::Gone, |g| ShriekPlayer::Guest(g.conn)),
                _ => ShriekPlayer::InPlace,
            }),
            Who::Mob(id) if self.rides_player(Some(who)) => Some(
                guests
                    .iter()
                    .find(|g| g.vehicle == Some(id))
                    .filter(|_| self.riding != Some(id))
                    .map_or(ShriekPlayer::InPlace, |g| ShriekPlayer::Guest(g.conn)),
            ),
            Who::Mob(_) => None,
        }
    }
    /// `SculkSensorBlock.activate`.
    ///
    /// The vibration's entity is the source of the events it sets off, so a
    /// projectile's owner rides along with them as well (`new VibrationInfo`
    /// takes `getProjectileOwner` from it again).
    fn activate_sensor(
        &mut self,
        key: (i32, i32, i32),
        source: Option<EventSource>,
        owner: Option<Who>,
        power: i32,
        frequency: i32,
    ) -> Result<()> {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let state = self.world.block(key.0, key.1, key.2);
        let default = if self.kind_of_state(state.0) == KIND_CALIBRATED {
            CALIBRATED_ACTIVE_TICKS
        } else {
            SENSOR_ACTIVE_TICKS
        };
        let mut active_ticks = None;
        self.native_sculk_pulse_length("sensor_active", default, &mut active_ticks);
        self.with_level(|b, level, ticks| {
            b.sculk_sensor_activate(level, ticks, pos, power, active_ticks)
        });
        self.process_level_events()?;
        // tryResonateVibration.
        if (1..=15).contains(&frequency) {
            for direction in Direction::ALL {
                let n = direction.normal();
                let relative = (key.0 + n[0], key.1 + n[1], key.2 + n[2]);
                let state = self.world.block(relative.0, relative.1, relative.2);
                if self.state_is(&self.sculk.tables.resonator, state) {
                    let ctx = self.relay_context(source, Some(state));
                    let ctx = self.with_projectile_owner(ctx, owner);
                    self.post_game_event(
                        sculk::RESONANCE[frequency as usize - 1],
                        center(relative),
                        ctx,
                    );
                    self.audio.play(
                        "minecraft:block.amethyst_block.resonate",
                        Some(center(relative)),
                        1.0,
                        sculk::resonance_pitch(frequency),
                    );
                }
            }
        }
        let ctx = self.relay_context(source, None);
        let ctx = self.with_projectile_owner(ctx, owner);
        self.post_game_event(sculk::TENDRILS_CLICKING, center(key), ctx);
        self.with_level(|b, level, ticks| b.sculk_sensor_click(level, ticks, pos));
        self.process_level_events()
    }
    /// `activate(sourceEntity, ...)` for a vibration the sensor heard:
    /// [`Self::activate_sensor`], whose relayed events keep the source as
    /// `heard` names it (`relay_context`): a served player's UUID after their
    /// turn, a projectile's owner.
    fn activate_sensor_by(
        &mut self,
        key: (i32, i32, i32),
        heard: Info,
        power: i32,
        frequency: i32,
    ) -> Result<()> {
        let outer = self.sculk.heard.replace(heard);
        let activated = self.activate_sensor(key, heard.source, heard.owner, power, frequency);
        self.sculk.heard = outer;
        activated
    }
    /// The context of an event a sensor relays from `source`
    /// (`GameEvent.Context.of(sourceEntity, state)`), still naming the source
    /// the vibration was heard from when `activate_sensor_by` activates for it
    /// (`sculk::relayed_context`).
    fn relay_context(
        &mut self,
        source: Option<EventSource>,
        state: Option<BlockStateId>,
    ) -> Context {
        let ctx = self.event_source_context(source, state);
        match self.sculk.heard.filter(|heard| heard.source == source) {
            Some(heard) => {
                let owner_is_player =
                    heard.owner == Some(Who::Player) || self.rides_player(heard.owner);
                sculk::relayed_context(ctx, &heard, owner_is_player)
            }
            None => ctx,
        }
    }
    /// `SculkSensorBlock.stepOn` and `SculkShriekerBlock.stepOn`: standing on
    /// them is heard (or seen) every tick. `Entity.applyEffectsFromBlocks`
    /// calls `stepOn` for every grounded entity it is called for, not only
    /// for the living: `ItemEntity.tick`, `ExperienceOrb.tick` and
    /// `PrimedTnt.tick` too, and an armor stand's `LivingEntity.aiStep` while
    /// it has physics (`ArmorStand.hasPhysics`). Those tick only in
    /// entity-ticking chunks.
    fn sculk_step_on(&mut self) {
        if self.sculk.index.set.is_empty() {
            return;
        }
        self.sculk_step_on_player();
        let mut standing = std::mem::take(&mut self.sculk.standing_scratch);
        standing.clear();
        for m in &self.mobs {
            if m.alive() && m.on_ground {
                standing.push(Standing::of(Who::Mob(m.id).into(), m.position));
            }
        }
        let ticking = self.entity_ticking_area();
        let ticks_at = |p: Vec3| ticking(p.x.floor() as i32, p.z.floor() as i32);
        for i in self
            .dropped
            .iter()
            .filter(|i| i.on_ground && ticks_at(i.position))
        {
            standing.push(Standing {
                thrower: i.thrower,
                step: self.legacy_on_pos(i.position, i.support.supporting_block),
                ..Standing::of(EventSource::Entity(i.id), i.position)
            });
        }
        for o in self
            .orbs
            .iter()
            .filter(|o| o.on_ground && ticks_at(o.position))
        {
            standing.push(Standing {
                step: self.legacy_on_pos(o.position, o.support.supporting_block),
                ..Standing::of(EventSource::Entity(o.id), o.position)
            });
        }
        for t in self
            .tnts
            .iter()
            .filter(|t| t.on_ground && ticks_at(t.position))
        {
            standing.push(Standing {
                step: self.legacy_on_pos(t.position, t.support.supporting_block),
                ..Standing::of(EventSource::Entity(t.id), t.position)
            });
        }
        for a in self
            .armor_stands
            .iter()
            .filter(|a| !a.marker && !a.no_gravity && a.on_ground && ticks_at(a.position))
        {
            standing.push(Standing::of(EventSource::Entity(a.id), a.position));
        }
        self.sculk_stand_on(&standing);
        standing.clear();
        self.sculk.standing_scratch = standing;
    }
    /// `stepOn` for the player in place: the host, or a guest swapped in
    /// (`guest_server_tick`), as a server has no player of its own.
    pub(super) fn sculk_step_on_player(&mut self) {
        if self.sculk.index.set.is_empty() || self.current_staff_vanished() {
            return;
        }
        if let Some(p) = self.player.as_ref()
            && p.ground.on_ground
        {
            self.sculk_stand_on(&[Standing::of(EventSource::Player, p.position)]);
        }
    }
    fn sculk_stand_on(&mut self, standing: &[Standing]) {
        for &Standing {
            source,
            thrower,
            at,
            step,
        } in standing
        {
            let key = (step.x, step.y, step.z);
            // The listener index is kept by stored position; `key` is where the entity stands.
            if !self
                .sculk
                .index
                .contains(&self.world.block_entities.stored(key))
            {
                continue;
            }
            let state = self.world.block(key.0, key.1, key.2);
            let who = source.actor();
            let is_warden = matches!(who, Some(Who::Mob(id))
                if self.mobs.iter().any(|m| m.id == id && m.species() == Species::Warden));
            match self.kind_of_state(state.0) {
                KIND_SENSOR | KIND_CALIBRATED => {
                    if is_warden || !self.res.behaviours().sculk_sensor_can_activate(state) {
                        continue;
                    }
                    let calibrated = self.kind_of_state(state.0) == KIND_CALIBRATED;
                    if calibrated {
                        let back = self.calibrated_signal(key);
                        if back != 0 && back != 1 {
                            continue;
                        }
                    }
                    let dest = center(key);
                    let d = [at[0] - dest[0], at[1] - dest[1], at[2] - dest[2]];
                    let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32;
                    let time = self.world.game_time;
                    let source_uuid = self.vibration_uuid(who);
                    // Kept in the sensor's stored frame, as `sculk_listen` keeps what it hears.
                    let stored = self.world.block_entities.stored(key);
                    let pos = [
                        at[0] + f64::from(stored.0 - key.0),
                        at[1],
                        at[2] + f64::from(stored.2 - key.2),
                    ];
                    if let Some(e) = self.sculk_entity(key) {
                        // forceScheduleVibration: no isValidVibration, so a
                        // wool item or a dampening entity is heard too.
                        e.vibration.schedule(
                            Info {
                                event: "minecraft:step",
                                distance,
                                pos,
                                source: Some(source),
                                owner: None,
                                source_uuid,
                                owner_uuid: None,
                            },
                            time,
                        );
                    }
                }
                KIND_SHRIEKER => match (who, thrower) {
                    // SculkShriekerBlockEntity.tryGetPlayer: the player, the
                    // player riding a mob, or the player who threw an item,
                    // warning with that player's own tracker.
                    (Some(who), _) => {
                        let player = self.shriek_player(who, None);
                        let _ = self.try_shriek_by(key, player);
                    }
                    (None, Some(uuid)) => {
                        let player = self.shriek_player(Who::Player, Some(uuid));
                        let _ = self.try_shriek_by(key, player);
                    }
                    (None, None) => {}
                },
                _ => {}
            }
        }
    }

    // ---- shriekers ----

    fn can_respond(&self, state: BlockStateId) -> bool {
        use horizon_world::food::Difficulty;
        self.state_property(state, "can_summon") == Some("true")
            && self.world.health_rules.difficulty != Difficulty::Peaceful
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_WARDENS)
    }
    /// `tryShriek(level, player)`: [`Self::try_shriek`], warning with the
    /// tracker of `player` (none: not a player, and nothing happens).
    fn try_shriek_by(&mut self, key: (i32, i32, i32), player: Option<ShriekPlayer>) -> Result<()> {
        self.sculk.shrieker = player.unwrap_or_default();
        let shrieked = self.try_shriek(key, player.is_some());
        self.sculk.shrieker = ShriekPlayer::InPlace;
        shrieked
    }
    /// `SculkShriekerBlockEntity.tryShriek`.
    fn try_shriek(&mut self, key: (i32, i32, i32), by_player: bool) -> Result<()> {
        if !by_player {
            return Ok(());
        }
        let state = self.world.block(key.0, key.1, key.2);
        if self.shrieker_shrieking(state) {
            return Ok(());
        }
        if let Some(e) = self.sculk_entity(key) {
            e.warning_level = 0;
        }
        if !self.can_respond(state) || self.try_to_warn(key) {
            self.shriek(key)?;
        }
        Ok(())
    }
    /// The level's players a shriek may warn (`level.getPlayers`), each with
    /// the tracker of their own and where it is kept: the player in place,
    /// the served players resting in this level, and the trigger wherever
    /// they are (a new tracker for one out of reach).
    fn warned_players(&self, trigger: ShriekPlayer) -> (Vec<sculk::WarnedPlayer>, Vec<Kept>) {
        let mut players = Vec::new();
        let mut kept = Vec::new();
        if let Some(p) = self.player.as_ref()
            && (!self.lan_acting_fake || trigger == ShriekPlayer::InPlace)
        {
            players.push(sculk::WarnedPlayer {
                position: [p.position.x, p.position.y, p.position.z],
                spectator: self.spectator(),
                alive: !p.health.dead_or_dying(),
                trigger: trigger == ShriekPlayer::InPlace,
                tracker: self.sculk.tracker,
            });
            kept.push(Kept::InPlace);
        }
        if let Some(host) = self.lan.as_ref() {
            for (i, g) in host.hub.guests.iter().enumerate() {
                // A record whose turn is running holds another player's tracker.
                if self.lan_guest_swaps.contains(&g.conn) {
                    continue;
                }
                let triggered = trigger == ShriekPlayer::Guest(g.conn);
                if triggered || (g.participates_in_player_simulation() && host.hub.here(g)) {
                    players.push(sculk::WarnedPlayer {
                        position: g.position,
                        spectator: g.spectator(),
                        alive: !g.dead && g.health > 0.0,
                        trigger: triggered,
                        tracker: g.warden,
                    });
                    kept.push(Kept::Guest(i));
                }
            }
        }
        if !players.iter().any(|p| p.trigger) {
            players.push(sculk::WarnedPlayer {
                position: [0.0; 3],
                spectator: false,
                alive: false,
                trigger: true,
                tracker: WardenSpawnTracker::default(),
            });
            kept.push(Kept::Gone);
        }
        (players, kept)
    }
    /// `WardenSpawnTracker.tryWarn(level, pos, player)`: the players near the
    /// shrieker and the one who set it off (`sculk.shrieker`) share the highest
    /// of their own trackers, raised once (`sculk::try_warn_nearby`); the
    /// others keep theirs.
    fn try_to_warn(&mut self, key: (i32, i32, i32)) -> bool {
        let c = center(key);
        let warden_nearby = self.mobs.iter().any(|m| {
            m.species() == Species::Warden
                && m.alive()
                && (m.position.x - c[0]).abs() < 24.0
                && (m.position.y + f64::from(m.height()) / 2.0 - c[1]).abs() < 24.0
                && (m.position.z - c[2]).abs() < 24.0
        });
        let trigger = match self.sculk.shrieker {
            // The acting guest's tracker is the one in place, not in their record.
            ShriekPlayer::Guest(conn) if self.lan_acting == Some(conn) => ShriekPlayer::InPlace,
            // A server has no player of its own.
            ShriekPlayer::InPlace if self.player.is_none() => ShriekPlayer::Gone,
            other => other,
        };
        let (mut players, kept) = self.warned_players(trigger);
        let level = sculk::try_warn_nearby(c, &mut players, warden_nearby);
        if level.is_some() {
            for (player, place) in players.iter().zip(kept) {
                match place {
                    Kept::InPlace => self.sculk.tracker = player.tracker,
                    Kept::Guest(i) => {
                        if let Some(tracker) = self
                            .lan
                            .as_mut()
                            .and_then(|host| host.hub.guests.warden_mut(i))
                        {
                            *tracker = player.tracker;
                        }
                    }
                    Kept::Gone => {}
                }
            }
        }
        match level {
            Some(level) => {
                if let Some(e) = self.sculk_entity(key) {
                    e.warning_level = level;
                }
                true
            }
            None => false,
        }
    }
    /// `SculkShriekerBlockEntity.shriek`.
    fn shriek(&mut self, key: (i32, i32, i32)) -> Result<()> {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let mut shriek_ticks = None;
        self.native_sculk_pulse_length("shrieker", SHRIEKING_TICKS, &mut shriek_ticks);
        self.with_level(|b, level, ticks| b.sculk_shrieker_shriek(level, ticks, pos, shriek_ticks));
        self.process_level_events()?;
        let ctx = self.player_context(None);
        self.post_game_event(sculk::SHRIEK, center(key), ctx);
        Ok(())
    }
    /// The shriek ended (or the block went away while shrieking).
    pub(super) fn shrieker_respond(
        &mut self,
        key: (i32, i32, i32),
        state: BlockStateId,
        warning: i32,
    ) {
        if !(self.can_respond(state) && warning > 0) {
            return;
        }
        if !self.try_summon_warden(key, warning) {
            self.warden_reply_sound(key, warning);
        }
        // `SculkShriekerBlockEntity.shriek`: the source is null.
        self.apply_darkness(center(key), 40.0, None);
    }
    /// A `shrieker_respond` block event.
    pub(super) fn shrieker_block_event(&mut self, pos: BlockPos, state: BlockStateId) {
        let key = (pos.x, pos.y, pos.z);
        let warning = self.sculk_entity(key).map_or(0, |e| e.warning_level);
        self.shrieker_respond(key, state, warning);
    }
    fn warden_reply_sound(&mut self, key: (i32, i32, i32), warning: i32) {
        let sound = match warning {
            1 => "minecraft:entity.warden.nearby_close",
            2 => "minecraft:entity.warden.nearby_closer",
            3 => "minecraft:entity.warden.nearby_closest",
            4 => "minecraft:entity.warden.listening_angry",
            _ => return,
        };
        let r = &mut self.world.random;
        let mut offset = |v: i32| v + r.next_int_bound(21).unwrap_or(0) - 10;
        let at = [
            f64::from(offset(key.0)),
            f64::from(offset(key.1)),
            f64::from(offset(key.2)),
        ];
        self.audio.play(sound, Some(at), 5.0, 1.0);
    }
    /// `SpawnUtil.trySpawnMob(WARDEN, TRIGGERED, level, pos, 20, 5, 6,
    /// ON_TOP_OF_COLLIDER, false)`: every candidate spot creates a warden
    /// (`EntityType.create` draws its yaw from the level random and
    /// `finalizeSpawn` plays its agitated sound), which is discarded when
    /// `checkSpawnObstruction` fails.
    fn try_summon_warden(&mut self, key: (i32, i32, i32), warning: i32) -> bool {
        if warning < 4 {
            return false;
        }
        let Some(kind) = self.res.mob_types().get("minecraft:warden").cloned() else {
            return false;
        };
        for _ in 0..20 {
            let r = &mut self.world.random;
            let dx = r.next_int_bound(11).unwrap_or(0) - 5;
            let dz = r.next_int_bound(11).unwrap_or(0) - 5;
            // `SpawnUtil.trySpawnMob` refuses a candidate outside the
            // world border (the block position itself, margin 0) before
            // it looks for ground or creates the mob, then retries.
            if !self.border.geometry().is_within_bounds(
                f64::from(key.0 + dx),
                f64::from(key.2 + dz),
                0.0,
            ) {
                continue;
            }
            let Some(at) = self.spawn_position(key.0 + dx, key.1 + 6, key.2 + dz, 6) else {
                continue;
            };
            let spot = [
                f64::from(at.0) + 0.5,
                f64::from(at.1),
                f64::from(at.2) + 0.5,
            ];
            let yaw = mod_api::client::camera::wrap_degrees(self.world.random.next_float() * 360.0);
            self.next_entity += 1;
            let mut mob = Mob::new(
                self.next_entity,
                kind.clone(),
                horizon_core::geometry::Vec3::new(spot[0], spot[1], spot[2]),
                yaw,
            );
            // Warden.finalizeSpawn, then Mob.finalizeSpawn's draws from the
            // level random: the follow range bonus and left-handedness.
            let mut events = Vec::new();
            warden::finalize(&mut mob, true, &mut events);
            let _ = self.handle_mob_events(events);
            let r = &mut self.world.random;
            let bonus = r.triangle(0.0, 0.11485000000000001);
            mob.attrs.follow_range += mob.kind.follow_range * bonus;
            mob.update_max_visited_nodes();
            let _left_handed = r.next_float() < 0.05;
            if !self.warden_fits(&mob) {
                continue;
            }
            self.mobs.push(mob);
            self.native_mobs_joined(self.mobs.len() - 1, false);
            return true;
        }
        false
    }
    /// `SpawnUtil.moveToPossibleSpawnPosition` with `ON_TOP_OF_COLLIDER`.
    fn spawn_position(&self, x: i32, y: i32, z: i32, range: i32) -> Option<(i32, i32, i32)> {
        use horizon_client::mobs::data;
        let flags = |b: BlockStateId| self.res.mob_data().state(b);
        let mut search = y;
        let mut above = self.world.block(x, search, z);
        for _ in (-range..=range).rev() {
            search -= 1;
            let current = self.world.block(x, search, z);
            let empty_above = flags(above).top == 0.0;
            let full_top = flags(current).flags & data::STURDY_TOP != 0;
            if empty_above && full_top {
                return Some((x, search + 1, z));
            }
            above = current;
        }
        None
    }
    /// `Warden.checkSpawnObstruction`: no liquid in its box, no living entity
    /// in the way (`isUnobstructed`), and no block collision.
    fn warden_fits(&self, mob: &Mob) -> bool {
        let bounds = mob.bounds();
        let player_blocks = self
            .level_players()
            .iter()
            .any(|p| p.alive && !p.spectator && p.bounds.intersects(bounds));
        if player_blocks
            || self
                .mobs
                .iter()
                .any(|m| !m.removed && m.alive() && m.bounds().intersects(bounds))
        {
            return false;
        }
        let others: Vec<horizon_client::mobs::Seen> = Vec::new();
        let w = self.mob_world_base(&others);
        let min = bounds.min_position();
        let max = bounds.max_position();
        // Level.containsAnyLiquid: floor(min) up to ceil(max), exclusive.
        for x in min.x.floor() as i32..max.x.ceil() as i32 {
            for y in min.y.floor() as i32..max.y.ceil() as i32 {
                for z in min.z.floor() as i32..max.z.ceil() as i32 {
                    if w.fluid(x, y, z) != horizon_client::blocks::Fluid::None {
                        return false;
                    }
                }
            }
        }
        w.no_collision(bounds)
    }
}
