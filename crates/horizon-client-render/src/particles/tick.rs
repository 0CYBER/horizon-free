impl ParticleEngine {
    /// A tick where no emitter follows an entity's live body (tests, fixtures, benches).
    pub fn tick(&mut self, level: &ParticleLevel) {
        self.tick_tracking(level, |_| None);
    }
    /// A tick whose tracking emitters read each followed entity's live body.
    pub fn tick_tracking(
        &mut self,
        level: &ParticleLevel,
        mut tracking_body: impl FnMut(TrackingTarget) -> Option<TrackingBody>,
    ) {
        let mut laps = crate::spans::laps();
        if !self.elder_guardians.is_empty() {
            self.elder_guardians.retain_mut(|left| {
                *left -= 1;
                *left >= 0
            });
        }
        self.polytone_ticks += 1;
        for store in &mut self.polytone_gpu {
            store.expire(self.polytone_ticks);
        }
        // The sounds the packs' custom particles played last tick.
        if let Some(registry) = &self.polytone {
            self.sounds.extend(registry.take_sounds());
        }
        self.tick_starters();
        self.tick_explosions(level);
        if !self.emitters.is_empty() {
            let mut emitters = std::mem::take(&mut self.emitters);
            emitters.retain_mut(|emitter| {
                if let Some(target) = emitter.target {
                    match tracking_body(target) {
                        Some(body) => emitter.body = body,
                        None => emitter.target = None,
                    }
                }
                self.emit(&emitter.options, emitter.body);
                emitter.remaining -= 1;
                emitter.remaining > 0
            });
            self.emitters = emitters;
        }
        laps.lap("tp_emitters");
        let has_live_groups = self.groups.iter().any(|g| !g.particles.is_empty());
        if !self.particles.is_empty() || has_live_groups {
            self.spawned_in_tick = Some(Vec::new());
            if !self.particles.is_empty() {
                let mut particles = std::mem::take(&mut self.particles);
                self.tick_all(&mut particles, level);
                particles.retain(|p| !p.removed);
                self.particles = particles;
            }
            if has_live_groups {
                for handle in 0..self.groups.len() {
                    if self.groups[handle].particles.is_empty() {
                        continue;
                    }
                    let mut particles = std::mem::take(&mut self.groups[handle].particles);
                    for p in &mut particles {
                        self.tick_particle(p, level);
                    }
                    particles.retain(|p| !p.removed);
                    self.groups[handle].particles = particles;
                }
            }
            laps.lap("tp_particles");
            if let Some(spawned) = self.spawned_in_tick.take() {
                for (options, pos, velocity) in spawned {
                    self.add(&options, pos, velocity);
                }
            }
        }
        if !self.pending.is_empty() {
            let mut pending = std::mem::take(&mut self.pending);
            for item in pending.drain(..) {
                match item {
                    PendingParticle::Starter(starter) => {
                        if self.group_has_space(self.starters.len()) {
                            self.starters.push(starter);
                        }
                    }
                    PendingParticle::ElderGuardian => {
                        if self.group_has_space(self.elder_guardians.len()) {
                            self.elder_guardians.push(ELDER_GUARDIAN_LIFETIME);
                        }
                    }
                    PendingParticle::Ordinary(mut p) => {
                        if !self.polytone_joins(&p, level) {
                            continue;
                        }
                        if p.pre_tick {
                            p.pre_tick = false;
                            self.tick_particle(&mut p, level);
                            p.after_constructor_tick();
                        }
                        let live = p.group.map_or(self.particles.len(), |handle| {
                            self.groups[handle as usize].particles.len()
                        });
                        // A scene's own limit first: the level's engine has none, and draws
                        // `group_has_space`'s random exactly as before.
                        if self.live_limit.is_none_or(|limit| self.len() < limit)
                            && self.group_has_space(live)
                        {
                            match p.group {
                                Some(handle) => self.groups[handle as usize].particles.push(p),
                                None => self.particles.push(p),
                            }
                        }
                    }
                }
            }
            // Keep the pending buffer warm across ticks without hoarding after giant spikes.
            if pending.capacity() > 4096 {
                pending.shrink_to(1024);
            }
            if self.pending.is_empty() {
                self.pending = pending;
            } else {
                pending.append(&mut self.pending);
                self.pending = pending;
            }
        }
        laps.lap("tp_added");
    }
    /// `ParticleGroup.add`: each group's last quarter fills with decreasing probability.
    fn group_has_space(&mut self, size: usize) -> bool {
        if size >= MAX_PARTICLES {
            return false;
        }
        if size >= 12288 {
            let free = (MAX_PARTICLES - size) as f32 / 4096.0;
            return self.random.next_float() < free * free;
        }
        true
    }

    fn tick_controlled(&mut self, p: &mut Particle, level: &ParticleLevel) {
        if let Some(mut controller) = p.controller.take() {
            let update = controller.tick(p, level);
            p.controller = Some(controller);
            if let Some(frame) = update.frame {
                self.set_sprite_frame(p, frame);
            }
            if let Some(later) = &mut self.spawned_in_tick {
                later.extend(update.spawned);
            } else {
                for (options, pos, velocity) in update.spawned {
                    self.add(&options, pos, velocity);
                }
            }
        } else {
            p.remove();
        }
    }

    fn tick_particle(&mut self, p: &mut Particle, level: &ParticleLevel) {
        match p.behaviour {
            Behaviour::Base
            | Behaviour::Mod { .. }
            | Behaviour::Animated
            | Behaviour::Snowflake
            | Behaviour::Crit
            | Behaviour::Spark { .. } => {
                let simple = tick_simple(&self.set_sprites, p, level);
                self.finish_simple(p, simple);
            }
            Behaviour::Controlled { .. } => self.tick_controlled(p, level),
            Behaviour::Lava => fluids::tick_lava(self, p, level),
            Behaviour::Drip {
                fluid,
                stage,
                next,
                sound,
            } => fluids::tick_drip(self, p, level, fluid, stage, next, sound),
            Behaviour::WaterDrop => fluids::tick_water_drop(p, level),
            Behaviour::Bubble => fluids::tick_bubble(p, level),
            Behaviour::SulfurBubble {
                y_start,
                y_end,
                size_start,
                y_prev,
            } => fluids::tick_sulfur_bubble(p, level, y_start, y_end, size_start, y_prev),
            Behaviour::NoxiousGas { fade_start } => {
                atmosphere::tick_noxious_gas(&self.set_sprites, p, level, fade_start)
            }
            Behaviour::NoxiousGasCloud => atmosphere::tick_gas_cloud(self, p, level),
            Behaviour::GeyserEruption { water_blocks, aux } => {
                atmosphere::tick_eruption(self, p, level, water_blocks, aux)
            }
            Behaviour::GeyserPlume {
                start_y,
                max_y,
                propulsion,
                spray,
                min_size,
                max_size,
                done,
            } => atmosphere::tick_plume(
                &self.set_sprites,
                p,
                level,
                start_y,
                max_y,
                propulsion,
                spray,
                min_size,
                max_size,
                done,
            ),
            Behaviour::BubbleColumnUp { pop_chance } => {
                fluids::tick_bubble_column(self, p, level, pop_chance)
            }
            Behaviour::BubblePop => fluids::tick_bubble_pop(&self.set_sprites, p, level),
            Behaviour::CurrentDown { angle, radius } => {
                fluids::tick_current_down(p, level, angle, radius)
            }
            Behaviour::SuspendedTown => motion::tick_suspended_town(p, level),
            Behaviour::Portal { start } => motion::tick_portal(p, start),
            Behaviour::ReversePortal => motion::tick_reverse_portal(p),
            Behaviour::FlyTowards { start, .. } => motion::tick_fly_towards(p, start),
            Behaviour::Transition { .. } => {
                p.base_tick(level);
                self.sprite_from_age(p);
            }
            Behaviour::Shriek { delay } => {
                if delay > 0 {
                    p.behaviour = Behaviour::Shriek { delay: delay - 1 };
                } else {
                    p.base_tick(level);
                }
            }
            Behaviour::Vibration {
                dest, rot, pitch, ..
            } => motion::tick_vibration(&self.set_sprites, p, dest, rot, pitch),
            Behaviour::Trail { target } => motion::tick_trail(p, target),
            Behaviour::HugeExplosion => {
                if p.tick_age() {
                    self.sprite_from_age(p);
                }
            }
            Behaviour::GustSeed { scale, delay } => bursts::tick_gust_seed(self, p, scale, delay),
            Behaviour::ExplosionSeed => bursts::tick_explosion_seed(self, p),
            Behaviour::Campfire => atmosphere::tick_campfire(p, level),
            Behaviour::SimpleAnimated { fade } => {
                bursts::tick_simple_animated(&self.set_sprites, p, level, fade)
            }
            Behaviour::Spell { original_alpha } => {
                effects::tick_spell(self, p, level, original_alpha)
            }
            Behaviour::Cloud => atmosphere::tick_cloud(&self.set_sprites, p, level),
            Behaviour::Leaves {
                rot_speed,
                spin,
                wind,
                swirl,
                flow,
                flow_scale,
                swirl_period,
            } => debris::tick_leaves(
                p,
                level,
                rot_speed,
                spin,
                wind,
                swirl,
                flow,
                flow_scale,
                swirl_period,
            ),
            Behaviour::FallingDust { rot_speed } => {
                debris::tick_falling_dust(&self.set_sprites, p, level, rot_speed)
            }
            Behaviour::SquidInk => effects::tick_squid_ink(&self.set_sprites, p, level),
            Behaviour::Firefly => motion::tick_firefly(p, level),
            Behaviour::Wake => fluids::tick_wake(&self.set_sprites, p, level),
            Behaviour::DustPlume => {
                p.gravity *= 0.88;
                p.friction *= 0.92;
                p.base_tick(level);
                self.sprite_from_age(p);
            }
            Behaviour::FlyStraight { start, colors } => motion::tick_fly_straight(p, start, colors),
            Behaviour::Freezing { landed, rot_speed } => {
                debris::tick_freezing(p, level, landed, rot_speed)
            }
            Behaviour::DragonBreath { hit_ground } => {
                effects::tick_dragon_breath(&self.set_sprites, p, level, hit_ground)
            }
        }
    }
}
