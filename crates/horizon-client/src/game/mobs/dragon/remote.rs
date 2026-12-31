// LAN dragon state, status output, spawning, and remote-client dragon simulation.

impl Game<'_> {
    /// The dragons with an id above `after` as guests track them
    /// (`EnderDragon.getAddEntityPacket` and the synched data that differs from
    /// the defaults: its health, defined as 1, and `DATA_PHASE`, defined as
    /// hovering). Vanilla pairs it with no attribute instances.
    pub(super) fn lan_dragon_states(
        &self,
        after: u32,
    ) -> impl Iterator<Item = horizon_client::lan::entity::EntityState> + '_ {
        self.dragon
            .iter()
            .filter(move |d| d.id != 0 && d.id > after)
            .map(|d| self.lan_dragon_state(d))
    }
    fn lan_dragon_state(&self, d: &Dragon) -> horizon_client::lan::entity::EntityState {
        use horizon_protocol::entity_data::serializer;
        let meta = d.lan_meta(self.entity_silent(d.id));
        horizon_client::lan::entity::EntityState {
            id: d.id as i32,
            uuid: super::lan::entity_uuid(d.id),
            kind: "minecraft:ender_dragon".to_owned(),
            position: [d.position.x, d.position.y, d.position.z],
            yaw: d.yaw,
            pitch: 0.0,
            head_yaw: d.yaw,
            on_ground: false,
            velocity: [d.velocity.x, d.velocity.y, d.velocity.z],
            acceleration_power: None,
            minecart_steps: None,
            data: 0,
            meta,
            forced_meta: [0; 4],
            // Back at their defaults the values leave `meta`, and the clients
            // still hold the old ones.
            defaults: vec![
                (4, serializer::BOOLEAN, Value::Bool(false)),
                (9, serializer::FLOAT, Value::Float(1.0)),
                (15, serializer::BYTE, Value::Byte(0)),
                (16, serializer::INT, Value::Int(10)),
            ],
            equipment: Vec::new(),
            attributes: Vec::new(),
            precise: false,
            vertical_collision: false,
            horizontal_collision: false,
            needs_sync: false,
            sync_position: false,
            stepped: true,
            idle: false,
            bare: false,
            ..Default::default()
        }
    }
}
impl Game<'_> {
    /// The dragon and fight for `horizon-ctl status`.
    pub(super) fn dragon_status(&self) -> serde_json::Value {
        serde_json::json!({
            "dragon": self.dragon.as_ref().map(|d| serde_json::json!({
                "id": d.id,
                "position": [d.position.x, d.position.y, d.position.z],
                "health": d.health,
                "phase": d.phase.id(),
                "death_time": d.death_time,
                // The player it strafes: "host", or the guest's entity id.
                "strafing": match &d.phase {
                    Phase::Strafe { player: Some(FightWho::Host), .. } => serde_json::json!("host"),
                    Phase::Strafe { player: Some(FightWho::Guest(conn)), .. } => serde_json::json!(
                        self.lan.as_ref().and_then(|h| h.hub.guest(*conn)).map(|g| g.entity_id)
                    ),
                    _ => serde_json::Value::Null,
                },
            })),
            "players": self.fight.players,
            "crystals": self.crystals.len(),
            // The tracked id (0 until tracked) and position of each crystal.
            "crystal_list": self.crystals.iter().map(|c| serde_json::json!({
                "id": c.id,
                "position": [c.position.x, c.position.y, c.position.z],
            })).collect::<Vec<_>>(),
            "alive_crystals": self.fight.alive_crystals,
            "killed": self.fight.killed,
            "exit_portal": self.fight.exit_portal,
            "respawn": self.fight.respawn.map(|(s, t)| format!("{} {t}", s.name())),
        })
    }
}

/// The dragon on a server's client (`ClientPacketListener.handleAddEntity`
/// and the client side of `EnderDragon.aiStep`): the server flies it and
/// sends its moves, health and phase; the client flaps its wings, keeps
/// its flight history and places its parts, so it can be drawn and hit.
impl Game<'_> {
    /// `Mob.playAmbientSound` when EntityType.spawn places a dragon.
    pub(super) fn dragon_spawn_ambient(&mut self, id: u32) -> bool {
        let Some(d) = self.dragon.get_mut(id) else {
            return false;
        };
        let at = [d.position.x, d.position.y, d.position.z];
        let pitch = (d.random.next_float() - d.random.next_float()) * 0.2 + 1.0;
        self.audio.play(
            "minecraft:entity.ender_dragon.ambient",
            Some(at),
            5.0,
            pitch,
        );
        true
    }

    /// `EntityType.create` for an egg dragon, or `SummonCommand.createEntity` without NBT.
    /// Unlike the End fight's dragon, this
    /// one is not the fight's (`EnderDragon.aiStep` adopts it only when its UUID is the fight's),
    /// so it can be spawned in any dimension, beside any other dragon.
    pub(super) fn spawn_dragon_spawned(&mut self, at: [f64; 3], site: SpawnSite) -> Option<u32> {
        let position = Vec3::new(at[0], at[1], at[2]);
        // SummonCommand loads absent Rotation as zero before finalization. Only
        // EntityType.create's egg placement draws a random snapTo yaw.
        // Diverges from upstream: shared mod finalization also admits command dragons.
        let yaw = match site {
            SpawnSite::Finalizing(horizon_client::mobs::spawn_rules::Reason::Command) => 0.0,
            _ => horizon_client::camera::wrap_degrees(self.world.random.next_float() * 360.0),
        };
        let finalized = match site {
            SpawnSite::Finalizing(reason) => {
                self.finalize_spawn_at("minecraft:ender_dragon", at, reason, None)
                    .0
            }
            SpawnSite::Plain | SpawnSite::Raw => Finalized::Done,
        };
        let left_handed = match finalized {
            Finalized::Cancelled => return None,
            Finalized::Skipped => false,
            Finalized::Done => Dragon::finalize_spawn_left_handed(&mut self.world.random),
        };
        // The dragon's own random (`Entity.random`), not the level's.
        let seed = random_source::unique_seed();
        let mut dragon = Dragon::new(position, yaw, seed);
        dragon.left_handed = left_handed;
        dragon.join = horizon_client::join_seq::JoinSeq::next();
        dragon.id = self.next_entity + 1;
        self.next_entity += 9;
        let id = dragon.id;
        self.dragon.push(dragon);
        self.with_dragon(id, |game| game.place_dragon_parts());
        self.native_joins_flush(false, id).then_some(id)
    }

    /// `handleAddEntity` for `minecraft:ender_dragon`. Its constructor
    /// sets the full health and the hovering phase until the server's
    /// synched data says otherwise.
    pub(super) fn spawn_remote_dragon(&mut self, id: i32, position: [f64; 3], yaw: f32) {
        let at = Vec3::new(position[0], position[1], position[2]);
        let mut d = Dragon::new(at, yaw, i64::from(id));
        d.id = id as u32;
        d.phase = Phase::from_id(10);
        d.join = horizon_client::join_seq::JoinSeq::next();
        // `ClientLevel.addEntity` first removes an entity that has the id.
        self.remove_resident_dragon(d.id);
        self.dragon.push(d);
        self.with_dragon(id as u32, |game| {
            game.place_dragon_parts();
            if let Some(d) = game.dragon.as_mut() {
                for part in &mut d.parts {
                    part.1 = part.0;
                }
            }
        });
    }
    /// The remote dragon, if `id` is it or one of its parts.
    fn remote_dragon_mut(&mut self, id: i32) -> Option<&mut Dragon> {
        let uid = u32::try_from(id).ok()?;
        let owner = self
            .dragon
            .get(uid)
            .map(|dragon| dragon.id)
            .or_else(|| self.dragon.part_source(uid).map(|(dragon, _)| dragon.id))?;
        self.dragon.get_mut(owner)
    }
    /// `ClientPacketListener.handleSetEntityData`: Entity.DATA_SILENT,
    /// LivingEntity.DATA_HEALTH_ID and EnderDragon.DATA_PHASE
    /// (`onSyncedDataUpdated` sets the phase).
    pub(super) fn remote_dragon_data(&mut self, id: i32, values: &[(u8, i32, Value)]) {
        if let Some(d) = self.remote_dragon_mut(id) {
            d.apply_remote_data(values);
        }
    }
    /// `handleSetEntityMotion`: the velocity its wings flap by.
    pub(super) fn remote_dragon_motion(&mut self, id: i32, velocity: [f64; 3]) {
        if let Some(d) = self.remote_dragon_mut(id) {
            d.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        }
    }
    /// `handleHurtAnimation` and `handleDamageEvent`: the red flash.
    pub(super) fn remote_dragon_hurt(&mut self, id: i32) {
        if let Some(d) = self.remote_dragon_mut(id) {
            // `LivingEntity.handleDamageEvent`: the red flash. Its sound is the
            // server's (`playHurtSound`); a client plays one only for its own player.
            d.hurt_time = 10;
        }
    }
    /// `handleRemoveEntities`.
    pub(super) fn remove_remote_dragon(&mut self, id: i32) {
        if let Ok(id) = u32::try_from(id) {
            self.remove_resident_dragon(id);
        }
    }
    /// One client tick of the dragon. `lerp`: the step toward its last
    /// sent position and yaw (LivingEntity's interpolation), and the
    /// steps left including this one.
    pub(super) fn tick_remote_dragon(&mut self, lerp: Option<([f64; 3], Option<f32>, u32)>) {
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        d.previous = d.position;
        d.previous_yaw = d.yaw;
        d.previous_body_yaw = d.body_yaw;
        d.previous_head_yaw = d.head_yaw;
        d.old_flap = d.flap;
        d.ticks += 1;
        d.hurt_time = (d.hurt_time - 1).max(0);
        for part in &mut d.parts {
            part.1 = part.0;
        }
        if let Some((target, yaw, steps)) = lerp {
            let n = f64::from(steps.max(1));
            d.position = Vec3::new(
                d.position.x + (target[0] - d.position.x) / n,
                d.position.y + (target[1] - d.position.y) / n,
                d.position.z + (target[2] - d.position.z) / n,
            );
            if let Some(yaw) = yaw {
                d.yaw += wrap(yaw - d.yaw) / steps.max(1) as f32;
            }
        }
        if !d.alive() {
            // EnderDragon.tickDeath on a client: it rises, and bursts
            // from tick 180 to 200; the server removes it.
            d.death_time += 1;
            let (t, p) = (d.death_time, d.position);
            // `EnderDragon.aiStep` still growls when the phase is not sitting.
            let sitting = d.phase.sitting();
            if (180..=200).contains(&t) {
                let r = &mut d.random;
                let o = [
                    f64::from((r.next_float() - 0.5) * 8.0),
                    f64::from((r.next_float() - 0.5) * 4.0),
                    f64::from((r.next_float() - 0.5) * 8.0),
                ];
                self.particles.add(
                    &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                    [p.x + o[0], p.y + 2.0 + o[1], p.z + o[2]],
                    [0.0; 3],
                );
            }
            if let Some(d) = self.dragon.as_mut() {
                // deathMove is new Vec3(0.0, 0.1F, 0.0): the float widened.
                let rise = f64::from(0.1_f32);
                d.position.y += rise;
                for part in &mut d.parts {
                    part.0.y += rise;
                }
            }
            // `EnderDragon.aiStep` after `tickDeath`: the client growl is
            // before the `isDeadOrDying` branch, then a dead dragon adds
            // `ParticleTypes.EXPLOSION` every tick. Both use the risen spot.
            // `!isSilent() && !isSitting() && --growlTime < 0`: a silent
            // dragon doesn't count down.
            let mut growl = None;
            if let Some(d) = self.dragon.as_mut()
                && !d.silent
                && !sitting
            {
                d.growl -= 1;
                if d.growl < 0 {
                    // `this.random`: pitch, then `nextInt(200)`, before the puff.
                    let pitch = 0.8 + d.random.next_float() * 0.3;
                    d.growl = 200 + d.random.next_int_bound(200).unwrap_or(0);
                    growl = Some(([d.position.x, d.position.y, d.position.z], pitch));
                }
            }
            if let Some((at, pitch)) = growl {
                self.audio
                    .play("minecraft:entity.ender_dragon.growl", Some(at), 2.5, pitch);
            }
            let Some(d) = self.dragon.as_mut() else {
                return;
            };
            let p = d.position;
            let r = &mut d.random;
            let o = [
                f64::from((r.next_float() - 0.5) * 8.0),
                f64::from((r.next_float() - 0.5) * 4.0),
                f64::from((r.next_float() - 0.5) * 8.0),
            ];
            self.particles.add(
                &ParticleOptions::simple(ParticleType::Explosion),
                [p.x + o[0], p.y + 2.0 + o[1], p.z + o[2]],
                [0.0; 3],
            );
            return;
        }
        // processFlappingMovement and onFlap: its wing beats, and their sound
        // (`!isSilent()`, before the pitch's draw).
        // Mth.cos(flapTime * 6.2831855F); flapSpeed's `(float) Math.pow(2.0, movement.y)`.
        let flap_was = trig::cos(f64::from(d.old_flap * std::f32::consts::TAU));
        let v = d.velocity;
        let mut flap_speed = 0.2 / (((v.x * v.x + v.z * v.z).sqrt() as f32) * 10.0 + 1.0);
        flap_speed *= 2f64.powf(v.y) as f32;
        d.flap += if d.phase.sitting() { 0.1 } else { flap_speed };
        let flap_now = trig::cos(f64::from(d.flap * std::f32::consts::TAU));
        let at = [d.position.x, d.position.y, d.position.z];
        if !d.silent && flap_was <= -0.3 && flap_now >= -0.3 {
            let pitch = 0.8 + self.world.random.next_float() * 0.3;
            self.audio
                .play("minecraft:entity.ender_dragon.flap", Some(at), 5.0, pitch);
        }
        let d = self.dragon.as_mut().expect("dragon");
        // aiStep: `!isSilent() && !isSitting() && --growlTime < 0`.
        if !d.silent && !d.phase.sitting() {
            d.growl -= 1;
            if d.growl < 0 {
                d.growl = 200 + d.random.next_int_bound(200).unwrap_or(0);
                let pitch = 0.8 + self.world.random.next_float() * 0.3;
                self.audio
                    .play("minecraft:entity.ender_dragon.growl", Some(at), 2.5, pitch);
            }
        }
        // checkCrystals' search runs on a client too (the healing beam).
        let d = self.dragon.as_mut().expect("dragon");
        if d.random.next_int_bound(10).unwrap_or(1) == 0 {
            let p = d.position;
            let nearest = self.nearest_crystal_to(p);
            self.dragon.as_mut().expect("dragon").nearest_crystal = nearest;
        }
        let d = self.dragon.as_mut().expect("dragon");
        d.yaw = wrap(d.yaw);
        // EnderDragon.aiStep on a client with isNoAi, as on the server.
        if d.no_ai {
            d.flap = 0.5;
            return;
        }
        d.record();
        self.remote_dragon_phase_tick();
        self.place_dragon_parts();
    }
    /// `DragonLandingPhase.doClientTick`, `DragonSittingFlamingPhase.doClientTick`,
    /// `DragonDeathPhase.doClientTick` and `DragonSittingAttackingPhase.doClientTick`,
    /// which `EnderDragon.aiStep` runs on a client. The first two breathe
    /// dragon breath from the head (their `look.yRot(...)` results are thrown
    /// away in vanilla, so every puff leaves along the same line), the third
    /// puffs an explosion every 10 ticks and the last growls on every tick.
    fn remote_dragon_phase_tick(&mut self) {
        let look = self.dragon_look_normalised();
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        let head = d.parts[0].0;
        let head_y = head.y + PART_SIZES[0].1 * 0.5;
        let motion = d.velocity;
        let at = [d.position.x, d.position.y, d.position.z];
        // `flameTicks`: the client copy's own counter, advanced before it is read.
        if let Phase::Flaming { ticks } = &mut d.phase {
            *ticks += 1;
        }
        let puffs = breath_puffs(
            &d.phase,
            look,
            [head.x, head_y, head.z],
            [motion.x, motion.y, motion.z],
            &mut d.random,
        );
        let mut emitter = None;
        let mut growl = None;
        match &mut d.phase {
            Phase::Dying { time, .. } => {
                // `DragonDeathPhase.doClientTick`: `time++ % 10` (old time
                // tested), so a puff on the first dying tick and every ten.
                if *time % 10 == 0 {
                    let o = dying_puff_offset(&mut d.random);
                    emitter = Some([at[0] + o[0], at[1] + 2.0 + o[1], at[2] + o[2]]);
                }
                *time += 1;
            }
            Phase::Attacking { .. } => {
                growl = Some(0.8 + d.random.next_float() * 0.3);
            }
            _ => {}
        }
        let breath = ParticleOptions::simple(ParticleType::DragonBreath);
        for (p, v) in puffs {
            self.particles.add(&breath, p, v);
        }
        if let Some(p) = emitter {
            self.particles.add(
                &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                p,
                [0.0; 3],
            );
        }
        if let Some(pitch) = growl {
            self.audio
                .play("minecraft:entity.ender_dragon.growl", Some(at), 2.5, pitch);
        }
    }
    /// The dragon's parts as a server's client attacks them: the server's
    /// ids for `EnderDragonPart`s follow the dragon's.
    pub(super) fn remote_dragon_part_hit(
        &self,
        eye: [f64; 3],
        dir: [f64; 3],
        reach: f64,
    ) -> Option<(i32, f64, [f64; 3])> {
        self.dragon
            .iter()
            .filter(|d| d.alive() && d.id != 0)
            .filter_map(|d| {
                d.parts
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !self.crosshair_skips(d.id + 1 + *i as u32))
                    .filter_map(|(i, part)| {
                        let b = d.part_box(i);
                        super::ray_box(eye, dir, reach, b).map(|t| {
                            (
                                (d.id + 1 + i as u32) as i32,
                                t,
                                [part.0.x, part.0.y, part.0.z],
                            )
                        })
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }
}
