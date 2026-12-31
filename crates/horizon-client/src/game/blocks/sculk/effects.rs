// Darkness/night-vision blending, sculk catalysts, and vibration/shriek/dig particles.

impl Game<'_> {
    // ---- darkness ----

    /// The darkness effect's blend, where this game ticks the player in its
    /// own level (a server's client ticks it in `tick_client_effects`).
    fn tick_darkness_blend(&mut self) {
        self.sculk.darkness = darkness_blend_tick(&self.potions.effects, self.sculk.darkness);
    }
    /// `LivingEntity.getEffectBlendFactor` for darkness: its blend at the partial tick, and
    /// nothing once the effect is gone, though the blend is only dropped at the next tick.
    pub(super) fn darkness_blend(&self, partial: f32) -> f32 {
        if self.potions.effects.get("darkness").is_none() {
            return 0.0;
        }
        let (previous, current) = self.sculk.darkness;
        previous + (current - previous) * partial
    }
    /// The fog's view of the darkness effect, while it is on.
    pub(super) fn darkness_fog(&self) -> Option<f32> {
        self.potions
            .effects
            .get("darkness")
            .map(|_| self.darkness_blend(self.clock.fraction() as f32))
    }
    /// `LightmapRenderStateExtractor`: (brightness taken off the gamma
    /// option, the pulsing light scale).
    pub(super) fn darkness_lighting(&self, partial: f32) -> (f32, f32) {
        let scale = self.darkness_scale(partial);
        let modifier = self.darkness_blend(partial) * scale;
        let pulse = ((self.visual_ticks() as f32 - partial) * std::f32::consts::PI * 0.025).cos()
            * 0.45
            * modifier;
        (modifier, pulse.max(0.0) * scale)
    }

    /// The Darkness Pulsing option, then `darkness_scale` listeners' answer while darkness is
    /// drawn.
    fn darkness_scale(&self, partial: f32) -> f32 {
        let option = self.settings.file.double("darknessEffectScale") as f32;
        if !mod_api::__private::listened(mod_api::HookId::DarknessScale)
            || self.darkness_blend(partial) <= 0.0
        {
            return option;
        }
        let mut scale = option;
        self.native_darkness_scale(partial, &mut scale);
        // NaN is in no range, so it is refused too.
        if (0.0..=1.0).contains(&scale) {
            scale
        } else {
            option
        }
    }

    /// `GameRenderer.nightVisionScale` for a night vision effect of `duration`
    /// ticks, then `night_vision_scale` listeners' answer.
    pub(in crate::game) fn night_vision_scale(&self, duration: i32, partial: f32) -> f32 {
        // MobEffectInstance.endsWithin(200); -1 is infinite.
        let vanilla = if !(0..=200).contains(&duration) {
            1.0
        } else {
            0.7 + ((duration as f32 - partial) * std::f32::consts::PI * 0.2).sin() * 0.3
        };
        if !mod_api::__private::listened(mod_api::HookId::NightVisionScale) {
            return vanilla;
        }
        let mut scale = vanilla;
        self.native_night_vision_scale(partial, &mut scale);
        // NaN is in no range, so it is refused too.
        if (0.0..=1.0).contains(&scale) {
            scale
        } else {
            vanilla
        }
    }

    /// `LightmapRenderStateExtractor`: the night vision effect's intensity
    /// (`GameRenderer.nightVisionScale`), or conduit power's water vision.
    pub(in crate::game) fn night_vision_intensity(&self, partial: f32) -> f32 {
        use mod_api::client::fog::FogType;
        if let Some(e) = self.potions.effects.get("night_vision") {
            return self.night_vision_scale(e.duration, partial);
        }
        if self.potions.effects.get("conduit_power").is_some()
            && let Some(eye) = self.eye_position()
        {
            let in_water = self.camera_fog_type(eye) == FogType::Water;
            return self.fog.water_vision(in_water);
        }
        0.0
    }

    /// `Warden.applyDarknessAround` / `MobEffectUtil.addEffectToPlayersAround`:
    /// a player allied to `source` (the warden; none for a shrieker) is spared.
    pub(super) fn apply_darkness(&mut self, at: [f64; 3], radius: f64, source: Option<u32>) {
        self.for_each_player(|g| {
            let allied = source.is_some_and(|id| {
                horizon_client::scoreboard::teams_allied(g.mob_team(id), g.player_team())
            });
            if !allied {
                g.darkness_on_player(at, radius);
            }
        });
    }
    fn darkness_on_player(&mut self, at: [f64; 3], radius: f64) {
        if self.creative || self.spectator() {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let d = [
            p.position.x - at[0],
            p.position.y - at[1],
            p.position.z - at[2],
        ];
        if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] >= radius * radius {
            return;
        }
        if let Some(active) = self.potions.effects.get("darkness")
            && active.duration > warden::DARKNESS_REAPPLY - 1
        {
            return;
        }
        // `new MobEffectInstance(DARKNESS, 260, 0, false, false)`: no
        // particles and no icon (#11385).
        let effect =
            horizon_client::effects::EffectInstance::new("darkness", warden::DARKNESS_DURATION, 0)
                .with_flags(false, false);
        self.potions.effects.add(effect);
    }

    // ---- catalysts ----

    /// `SculkCatalystBlockEntity.CatalystListener.handleGameEvent` for the
    /// death of a mob: the nearest catalyst within 8 blocks takes its
    /// experience. Returns whether it was consumed.
    pub(super) fn catalyst_takes_experience(
        &mut self,
        at: [f64; 3],
        experience: impl FnOnce(&mut Self) -> u32,
    ) -> bool {
        // GameEventDispatcher: catalysts are BY_DISTANCE listeners, handled
        // nearest first (exact distance to the block centre); a tie keeps the
        // order they were visited in: chunk x, chunk z, section y, then the
        // order they registered in. The first one takes the experience.
        let source = block_of(at);
        let alias = self.world.chunks.alias().clone();
        let mut candidates: Vec<(f64, (i32, i32, i32), usize, (i32, i32, i32))> = Vec::new();
        for (order, key) in self.sculk.index.iter().copied().enumerate() {
            // The catalyst at its alias nearest the death: the index keeps stored positions.
            let (nx, nz) = alias.nearest_block(key.0, key.2, &[[at[0], at[2]]]);
            let near = (nx, key.1, nz);
            if dist_sqr(source, near) > 64 {
                continue;
            }
            let is_catalyst = matches!(
                self.world.block_entities.get(&key),
                Some(BlockEntity::Sculk(e)) if e.kind == SculkKind::Catalyst
            );
            if is_catalyst {
                let c = center(near);
                let d = (at[0] - c[0]).powi(2) + (at[1] - c[1]).powi(2) + (at[2] - c[2]).powi(2);
                candidates.push((d, (near.0 >> 4, near.2 >> 4, near.1 >> 4), order, key));
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let nearest = candidates.first().map(|c| (c.3, ()));
        let Some((key, _)) = nearest else {
            return false;
        };
        let xp = experience(self);
        if xp > 0 {
            // sourcePosition.relative(UP, 0.5)
            let start = BlockPos::new(source[0], (at[1] + 0.5).floor() as i32, source[2]);
            if let Some(e) = self.sculk_entity(key) {
                e.spreader.add_cursors(start, xp as i32);
            }
        }
        self.catalyst_bloom(key);
        true
    }
    fn catalyst_bloom(&mut self, key: (i32, i32, i32)) {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let mut bloom_ticks = None;
        self.native_sculk_pulse_length("catalyst_bloom", PULSE_TICKS, &mut bloom_ticks);
        self.with_level(|b, level, ticks| b.sculk_catalyst_bloom(level, ticks, pos, bloom_ticks));
        self.native_sculk_bloom(self.dim.id(), [key.0, key.1, key.2]);
        let _ = self.process_level_events();
        let c = center(key);
        let options = ParticleOptions::simple(ParticleType::SculkSoul);
        for _ in 0..2 {
            // Client-side (LevelEventHandler / particles): the client random.
            let r = self.particles.random();
            let p = [
                c[0] + r.next_gaussian() * 0.2,
                c[1] + 0.65,
                c[2] + r.next_gaussian() * 0.2,
            ];
            self.particles.add(&options, p, [0.0; 3]);
        }
        let pitch = 0.6 + self.world.random.next_float() * 0.4;
        self.audio
            .play("minecraft:block.sculk_catalyst.bloom", Some(c), 2.0, pitch);
    }

    // ---- particles ----

    /// `LevelEvent` 3006: charge cursors moving over sculk, or popping.
    pub(super) fn sculk_charge_event(&mut self, pos: BlockPos, data: i32) {
        let c = center((pos.x, pos.y, pos.z));
        let count = data >> 6;
        if count > 0 {
            // Client-side (LevelEventHandler / particles): the client random.
            let r = self.particles.random();
            if r.next_float() < 0.3 + count as f32 * 0.1 {
                let volume = 0.15 + 0.02 * (count * count) as f32 * r.next_float();
                let pitch = 0.4 + 0.3 * count as f32 * r.next_float();
                self.audio
                    .play("minecraft:block.sculk.charge", Some(c), volume, pitch);
            }
            let face_data = data & 63;
            let faces: Vec<(Direction, f32, f64)> = if face_data == 0 {
                Direction::ALL
                    .into_iter()
                    .map(|d| {
                        let roll = if d == Direction::Down {
                            std::f32::consts::PI
                        } else {
                            0.0
                        };
                        let factor = if matches!(d, Direction::Up | Direction::Down) {
                            0.65
                        } else {
                            0.57
                        };
                        (d, roll, factor)
                    })
                    .collect()
            } else {
                horizon_world::level::sculk::unpack_faces(face_data)
                    .into_iter()
                    .map(|d| {
                        let roll = if d == Direction::Up {
                            std::f32::consts::PI
                        } else {
                            0.0
                        };
                        (d, roll, 0.35)
                    })
                    .collect()
            };
            for (direction, roll, factor) in faces {
                let repetitions = self
                    .particles
                    .random()
                    .next_int_bound(count + 1)
                    .unwrap_or(0);
                for _ in 0..repetitions {
                    self.spawn_particle_on_face(pos, direction, roll, factor);
                }
            }
        } else {
            self.audio
                .play("minecraft:block.sculk.charge", Some(c), 1.0, 1.0);
            let solid = self
                .res
                .facts()
                .get(self.world.block(pos.x, pos.y, pos.z))
                .full_collision;
            let (particles, spread) = if solid { (40, 0.45f32) } else { (20, 0.25f32) };
            let options = ParticleOptions::simple(ParticleType::SculkChargePop);
            for _ in 0..particles {
                // Client-side (LevelEventHandler / particles): the client random.
                let r = self.particles.random();
                let v = [
                    2.0 * r.next_float() - 1.0,
                    2.0 * r.next_float() - 1.0,
                    2.0 * r.next_float() - 1.0,
                ];
                let at = [
                    c[0] + f64::from(v[0] * spread),
                    c[1] + f64::from(v[1] * spread),
                    c[2] + f64::from(v[2] * spread),
                ];
                let speed = [
                    f64::from(v[0] * 0.07),
                    f64::from(v[1] * 0.07),
                    f64::from(v[2] * 0.07),
                ];
                self.particles.add(&options, at, speed);
            }
        }
    }
    /// `ParticleUtils.spawnParticleOnFace` for a sculk charge.
    fn spawn_particle_on_face(&mut self, pos: BlockPos, face: Direction, roll: f32, factor: f64) {
        let c = center((pos.x, pos.y, pos.z));
        let step = face.normal();
        // Client-side (LevelEventHandler / particles): the client random.
        let r = self.particles.random();
        let mut jitter = || r.next_double() - 0.5;
        let mut at = [0.0; 3];
        for i in 0..3 {
            at[i] = c[i]
                + if step[i] == 0 {
                    jitter()
                } else {
                    f64::from(step[i]) * factor
                };
        }
        let mut speed = [0.0; 3];
        for i in 0..3 {
            let s = (r.next_double() * 2.0 - 1.0) * f64::from(0.005f32);
            speed[i] = if step[i] == 0 { s } else { 0.0 };
        }
        self.particles
            .add(&ParticleOptions::sculk_charge(roll), at, speed);
    }
    /// `LevelEventHandler.levelEvent` 3007: ten shrieks and a local sound.
    pub(super) fn shriek_event(&mut self, pos: BlockPos) {
        let top = f64::from(pos.y) + 0.5;
        for i in 0..10 {
            self.particles.add(
                &ParticleOptions::shriek(i * 5),
                [f64::from(pos.x) + 0.5, top, f64::from(pos.z) + 0.5],
                [0.0; 3],
            );
        }
        let state = self.world.block(pos.x, pos.y, pos.z);
        if self.state_property(state, "waterlogged") != Some("true") {
            let pitch = 0.6 + self.particles.random().next_float() * 0.4;
            self.audio.play_unshared(
                "minecraft:block.sculk_shrieker.shriek",
                Some([f64::from(pos.x) + 0.5, top, f64::from(pos.z) + 0.5]),
                2.0,
                pitch,
            );
        }
    }

    /// `ServerLevel.sendParticles(new VibrationParticleOption(...), origin,
    /// 1, 0, 0, 0, 0)` from `VibrationSystem.Ticker.trySelectAndScheduleVibration`:
    /// the window draws it when it is a client, and every player within 32
    /// blocks is sent it.
    fn vibration_particle(
        &mut self,
        source: PositionSource,
        from: [f64; 3],
        to: [f64; 3],
        ticks: i32,
    ) {
        let options = ParticleOptions::vibration(source, to, ticks);
        if self.options.execution_role.is_client() {
            self.particles.vibration(from, to, ticks);
        }
        self.lan_send_particles(super::lan_particles::QueuedParticle {
            dimension: self.dim.id(),
            options: options.into(),
            state: None,
            at: from,
            spread: [0.0; 3],
            speed: [0.0; 3],
            count: 1,
            randomization: 0,
            force: false,
        });
    }
    /// A vibration travelling to a warden or allay (`MobEvent::Vibration`).
    pub(super) fn mob_vibration_particle(
        &mut self,
        source: horizon_protocol::entity_data::PositionSource,
        from: [f64; 3],
        to: [f64; 3],
        ticks: i32,
    ) {
        let source = super::lan_particles::particle_position_source(&source);
        self.vibration_particle(source, from, to, ticks);
    }
    /// `Warden.clientDiggingParticles`: thirty crumbs of the block underfoot.
    pub(super) fn warden_dig_particles(&mut self, at: [f64; 3]) {
        let below = (
            at[0].floor() as i32,
            (at[1] - 0.2).floor() as i32,
            at[2].floor() as i32,
        );
        let state = self.world.block(below.0, below.1, below.2);
        let Some((sprite, tint)) = self.particle_sprite(state, [below.0, below.1, below.2]) else {
            return;
        };
        for _ in 0..30 {
            // Client-side (LevelEventHandler / particles): the client random.
            let r = self.particles.random();
            let off = |v: f32| f64::from(v * 1.4 - 0.7);
            let p = [
                at[0] + off(r.next_float()),
                at[1],
                at[2] + off(r.next_float()),
            ];
            let particle =
                horizon_client::particles::Particle::terrain(r, p, [0.0; 3], sprite.clone(), tint);
            self.particles.push(particle);
        }
    }
}

/// `MobEffects.DARKNESS`'s `setBlendDuration(22)`: its fade in, its fade out,
/// and how long before the end the fade out starts.
const DARKNESS_BLEND: i32 = 22;

/// `MobEffectInstance.BlendState.hasEffect` for the darkness effect.
fn darkness_target(e: &EffectInstance) -> f32 {
    if e.ends_within(DARKNESS_BLEND) {
        0.0
    } else {
        1.0
    }
}

/// `MobEffectInstance.BlendState.tick` for the darkness effect: from the
/// (previous, current) factors, the next ones. It fades in and out over 22
/// ticks; with no darkness it is gone.
pub(in crate::game) fn darkness_blend_tick(
    effects: &PlayerEffects,
    (_, current): (f32, f32),
) -> (f32, f32) {
    let next = match effects.get("darkness") {
        Some(e) => {
            let step = 1.0 / DARKNESS_BLEND as f32;
            current + (darkness_target(e) - current).clamp(-step, step)
        }
        None => 0.0,
    };
    (current, next)
}

/// A new darkness instance's `BlendState`: from nothing, or, when the server
/// asked for no blending, at once (`MobEffectInstance.skipBlending`'s
/// `BlendState.setImmediate`).
pub(super) fn darkness_blend_added(e: &EffectInstance, blend: bool) -> (f32, f32) {
    let factor = if blend { 0.0 } else { darkness_target(e) };
    (factor, factor)
}
