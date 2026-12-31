impl ParticleEngine {
    /// `SpriteSet.get(random)`.
    #[allow(dead_code)]
    #[inline]
    fn sprite_from_set(&mut self, ty: ParticleType) -> Sprite {
        self.sprite_from_set_index(self.set_of(ty))
    }
    /// `SpriteSet.get(random)` from an already-resolved sprite set index.
    #[inline]
    fn sprite_from_set_index(&mut self, set: Option<u32>) -> Sprite {
        match set {
            Some(set) => {
                let sprites = &self.set_sprites[set as usize];
                Sprite::Index(
                    sprites[self
                        .random
                        .next_int_bound(sprites.len() as i32)
                        .unwrap_or(0) as usize],
                )
            }
            None => Sprite::Index(u32::MAX),
        }
    }
    #[inline]
    fn set_of(&self, ty: ParticleType) -> Option<u32> {
        self.sets.get(&ty).copied()
    }
    #[allow(dead_code)]
    fn first(&self, ty: ParticleType) -> Sprite {
        self.set_of(ty).map_or(Sprite::Index(u32::MAX), |s| {
            Sprite::Index(self.set_sprites[s as usize][0])
        })
    }
    /// `SingleQuadParticle.setSpriteFromAge`.
    fn sprite_from_age(&self, p: &mut Particle) {
        sprite_from_age_in(&self.set_sprites, p);
    }

    /// A native mod's SimpleParticleType: vanilla's TextureSheetParticle with
    /// the sprite set its `particles/<name>.json` names, no tint, 20..40 ticks.
    fn make_native(
        &self,
        name: &str,
        o: &ParticleOptions,
        p: [f64; 3],
        v: [f64; 3],
        seed: i64,
    ) -> Option<Particle> {
        let entry = self.mod_sets.get(name)?;
        let (set, behaviour, provider, group) = (
            entry.set,
            entry.behaviour,
            entry.provider.clone(),
            entry.group,
        );
        let mut r = LegacyRandom::new(seed);
        let mut q = Particle::moving(&mut r, ParticleType::Smoke, p, v);
        q.ty = ParticleType::Smoke;
        q.gravity = 0.0;
        q.rgba = [1.0; 4];
        q.lifetime = 20 + r.next_int_bound(20).unwrap_or(0);
        q.set = Some(set);
        q.group = group;
        let sprites = &self.set_sprites[set as usize];
        q.sprite =
            Sprite::Index(sprites[r.next_int_bound(sprites.len() as i32).unwrap_or(0) as usize]);
        if let Some(behaviour) = behaviour {
            behaviour.apply(&mut q, v, &mut r);
            if behaviour.starts_on_first_sprite() {
                q.sprite = Sprite::Index(sprites[0]);
            }
        }
        if let Some(provider) = provider {
            // The declared values seed the particle; the provider owns its tick from here.
            // Its sprite is chosen by frame, so the set stays attached.
            let frame = sprites
                .iter()
                .position(|&s| matches!(q.sprite, Sprite::Index(i) if i == s))
                .unwrap_or(0);
            q.set = Some(set);
            q.behaviour = Behaviour::Controlled { translucent: true };
            q.controller = Some(Box::new(native::Provided::new(
                provider,
                frame as u32,
                o.data,
            )));
        }
        Some(q)
    }

    #[allow(clippy::too_many_lines)]
    /// `ParticleProvider.createParticle`: provider draws use the engine's
    /// random, constructor and tick draws the particle's own (seeded `seed`).
    fn make(
        &mut self,
        o: &ParticleOptions,
        p: [f64; 3],
        v: [f64; 3],
        seed: i64,
    ) -> Option<Particle> {
        use ParticleType as T;
        let ty = o.ty;
        // A pack's custom particle: a new type, or one replacing the vanilla type of its id.
        if let Some(registry) = &self.polytone
            && let Some(name) = self.polytone_name(o)
            && let Some(def) = registry.get(name)
        {
            let (registry, def, name) = (registry.clone(), def.clone(), name.to_owned());
            let particle = polytone::make(self, &registry, &name, &def, o, p, v, seed)?;
            if def.gpu.is_some() {
                // A GPU particle is only a record: it never becomes an engine particle.
                let now = self.polytone_ticks;
                let store = match self.polytone_gpu.iter().position(|s| s.is(&def)) {
                    Some(i) => &mut self.polytone_gpu[i],
                    None => {
                        self.polytone_gpu.push(polytone_gpu::Store::new(&def)?);
                        self.polytone_gpu.last_mut()?
                    }
                };
                store.spawn(&particle, now, seed as u64);
                return None;
            }
            return Some(particle);
        }
        if let Some(name) = &o.mod_particle {
            return self.make_native(name.as_ref(), o, p, v, seed);
        }
        // `ElderGuardianParticle$Provider`: a model apparition in the
        // ELDER_GUARDIANS group, not a sprite quad, so it queues like the
        // curse game event's apparition instead of an ordinary particle.
        if ty == T::ElderGuardian {
            self.pending.push(PendingParticle::ElderGuardian);
            return None;
        }
        let set = self.set_of(ty);
        let mut local = LegacyRandom::new(seed);
        let r = &mut local;
        let mut particle = match ty {
            T::Block | T::BlockCrumble | T::DustPillar => {
                debris::terrain(&mut self.random, r, o, p, v)?
            }
            T::FallingDust => debris::falling_dust(r, o, p, set)?,
            T::Smoke
            | T::LargeSmoke
            | T::WhiteSmoke
            | T::Ash
            | T::WhiteAsh
            | T::DustPlume
            | T::NoxiousGas
            | T::GeyserBase
            | T::GeyserPoof => atmosphere::smoke(self, r, o, p, v, set)?,
            T::NoxiousGasCloud => atmosphere::gas_cloud(r, ty, p),
            T::Geyser => atmosphere::eruption(r, o, p, v)?,
            T::GeyserPlume => atmosphere::plume(self, r, o, p, v, set)?,
            T::Flame
            | T::SoulFireFlame
            | T::CopperFireFlame
            | T::SmallFlame
            | T::Soul
            | T::SculkSoul => atmosphere::rising(r, ty, p, v, set),
            T::Lava => fluids::lava(r, ty, p),
            T::DrippingWater
            | T::FallingWater
            | T::DrippingLava
            | T::FallingLava
            | T::LandingLava
            | T::DrippingHoney
            | T::FallingHoney
            | T::LandingHoney
            | T::FallingNectar
            | T::FallingSporeBlossom
            | T::DrippingObsidianTear
            | T::FallingObsidianTear
            | T::LandingObsidianTear
            | T::DrippingDripstoneWater
            | T::FallingDripstoneWater
            | T::DrippingDripstoneLava
            | T::FallingDripstoneLava => fluids::drip(self, r, ty, p, set),
            T::Rain | T::Splash => fluids::water_drop(r, ty, p, v),
            T::Bubble | T::BubbleColumnUp => fluids::bubble(r, o, p, v),
            T::SulfurBubbles => fluids::sulfur_bubble(r, ty, p, v),
            T::BubblePop => fluids::bubble_pop(r, ty, p, v, set),
            T::CurrentDown => fluids::current_down(r, o, p),
            T::Underwater | T::CrimsonSpore | T::WarpedSpore | T::SporeBlossomAir => {
                motion::suspended(self, r, ty, p, set)
            }
            T::Portal | T::ReversePortal => motion::portal(r, ty, p, v),
            T::Enchant | T::Nautilus | T::VaultConnection => motion::fly_towards(r, ty, p, v),
            T::Crit | T::EnchantedHit | T::DamageIndicator => bursts::crit(r, ty, p, v),
            T::Heart | T::AngryVillager => effects::heart(r, ty, p),
            T::HappyVillager | T::Composter | T::Mycelium | T::Dolphin | T::EggCrack => {
                motion::suspended_town(self, r, ty, p, v, set)
            }
            T::Freezing => debris::freezing(self, r, ty, p, v, set),
            T::Poof | T::Snowflake | T::Spit => atmosphere::poof(r, ty, p, v, set),
            T::Explosion | T::SonicBoom => bursts::explosion(r, ty, p, v, set),
            T::ExplosionEmitter => bursts::explosion_seed(r, ty, p),
            T::Gust | T::SmallGust => bursts::gust(r, ty, p, set),
            T::GustEmitterLarge | T::GustEmitterSmall => bursts::gust_seed(r, ty, p),
            T::CampfireCosySmoke | T::CampfireSignalSmoke => atmosphere::campfire(r, ty, p, v),
            T::Note => effects::note(r, ty, p, v),
            T::Dust | T::DustColorTransition => effects::dust(r, o, p, v, set),
            T::SculkCharge | T::SculkChargePop => {
                effects::sculk_charge(&mut self.random, r, o, p, v, set)
            }
            T::Vibration => motion::vibration(self, o, p, set)?,
            T::Shriek => effects::shriek(r, o, p),
            T::Firework => bursts::spark(r, ty, p, v, set),
            T::TotemOfUndying | T::EndRod => bursts::simple_animated(r, ty, p, v, set),
            T::CherryLeaves
            | T::PaleOakLeaves
            | T::TintedLeaves
            | T::RedPoplarLeaves
            | T::OrangePoplarLeaves
            | T::YellowPoplarLeaves => debris::leaves(r, o, p),
            T::Effect
            | T::InstantEffect
            | T::EntityEffect
            | T::Witch
            | T::Infested
            | T::TrialOmen
            | T::RaidOmen => effects::spell(self, r, o, p, v, set),
            T::Cloud | T::Sneeze => atmosphere::cloud(r, ty, p, v, set),
            T::DragonBreath => effects::dragon_breath(r, o, p, v, set),
            T::SweepAttack => bursts::sweep(r, ty, p, v, set),
            T::Glow | T::WaxOn | T::WaxOff | T::ElectricSpark | T::Scrape => {
                effects::glow(&mut self.random, r, ty, p, v, set)
            }
            T::SquidInk | T::GlowSquidInk => effects::squid_ink(r, ty, p, v, set),
            T::Item | T::ItemSlime | T::ItemSnowball | T::ItemCobweb | T::SulfurCubeGoo => {
                debris::item(self, r, o, p, v, set)
            }
            T::Flash => bursts::flash(r, o, p),
            T::Firefly => motion::firefly(self, r, ty, p, v, set),
            T::TrialSpawnerDetection | T::TrialSpawnerDetectionOminous => {
                effects::trial_detection(r, ty, p, v, set)
            }
            T::OminousSpawning => motion::ominous_spawning(self, r, ty, p, v, set),
            T::Fishing => fluids::wake(r, ty, p, v, set),
            T::PauseMobGrowth | T::ResetMobGrowth => motion::vertical(r, ty, p, v),
            T::BlockMarker => debris::block_marker(r, o, p)?,
            // Queued as `PendingParticle::ElderGuardian` above.
            T::ElderGuardian => return None,
            T::Trail => motion::trail(&mut self.level_random, r, o, p, v)?,
        };
        if particle.set.is_some() {
            self.sprite_from_age(&mut particle);
        } else if matches!(particle.sprite, Sprite::Index(u32::MAX)) {
            particle.sprite = self.sprite_from_set_index(set);
        }
        particle.random = local;
        Some(particle)
    }

    /// `ParticleEngine.tick`: tick live particles, then admit queued ones.
    /// A firework spark (`SparkParticle`: gravity 0.1, friction 0.91, 3/4 size,
    /// 48..59 ticks).
    fn spark(
        &mut self,
        at: [f64; 3],
        v: [f64; 3],
        rgba: [f32; 4],
        fade: Option<[f32; 3]>,
        trail: bool,
        twinkle: bool,
    ) -> Particle {
        let mut local = LegacyRandom::new(self.seeds.next_long());
        let mut q = Particle::at(&mut local, ParticleType::Firework, at);
        q.velocity = v;
        q.gravity = 0.1;
        q.friction = 0.91;
        q.size *= 0.75;
        q.lifetime = 48 + local.next_int_bound(12).unwrap_or(0);
        q.random = local;
        q.rgba = [rgba[0], rgba[1], rgba[2], 0.99];
        q.light = Light::FullBright;
        q.behaviour = Behaviour::Spark {
            fade,
            trail,
            twinkle,
        };
        q.set = self.set_of(ParticleType::Firework);
        self.sprite_from_age(&mut q);
        q
    }
    /// Queue an elder guardian apparition, admitted with the other particles after ticking.
    pub fn elder_guardian(&mut self) {
        self.pending.push(PendingParticle::ElderGuardian);
    }
    /// Ticks left for each admitted `ElderGuardianParticle`, for its model renderer.
    pub fn elder_guardians(&self) -> &[i32] {
        &self.elder_guardians
    }
    /// ClientLevel.createFireworks: queue a Starter (or poofs without explosions).
    /// Like other particles it is admitted after the next tick, without being aged.
    pub fn fireworks(
        &mut self,
        at: [f64; 3],
        v: [f64; 3],
        explosions: Vec<FireworkExplosion>,
        camera: [f64; 3],
        play_sound: bool,
    ) {
        if explosions.is_empty() {
            for _ in 0..self.random.next_int_bound(3).unwrap_or(0) + 2 {
                let g = |r: &mut LegacyRandom| r.next_gaussian() * 0.05;
                let (vx, vz) = (g(&mut self.random), g(&mut self.random));
                self.add(
                    &ParticleOptions::simple(ParticleType::Poof),
                    at,
                    [vx, 0.005, vz],
                );
            }
            return;
        }
        let twinkle = explosions.iter().any(|e| e.twinkle);
        let lifetime = explosions.len() as i32 * 2 - 1 + if twinkle { 15 } else { 0 };
        let far = (0..3).map(|i| (at[i] - camera[i]).powi(2)).sum::<f64>() >= 256.0;
        self.pending.push(PendingParticle::Starter(Starter {
            at,
            v,
            explosions,
            life: 0,
            lifetime,
            twinkle_delay: twinkle,
            sound: play_sound.then_some(far),
        }));
    }
    fn tick_starters(&mut self) {
        if self.starters.is_empty() {
            return;
        }
        let mut starters = std::mem::take(&mut self.starters);
        starters.retain_mut(|s| {
            if s.life == 0 && s.sound.is_some() {
                let large = s.explosions.len() >= 3
                    || s.explosions
                        .iter()
                        .any(|e| e.shape == FireworkShape::LargeBall);
                let sound = match (large, s.sound == Some(true)) {
                    (true, true) => "minecraft:entity.firework_rocket.large_blast_far",
                    (true, false) => "minecraft:entity.firework_rocket.large_blast",
                    (false, true) => "minecraft:entity.firework_rocket.blast_far",
                    (false, false) => "minecraft:entity.firework_rocket.blast",
                };
                let pitch = 0.95 + self.random.next_float() * 0.1;
                self.sounds.push((sound, s.at, 20.0, pitch, true));
            }
            if s.life % 2 == 0 && ((s.life / 2) as usize) < s.explosions.len() {
                let e = &s.explosions[(s.life / 2) as usize];
                // DyeColor.BLACK.getFireworkColor without colours.
                let colors: &[u32] = if e.colors.is_empty() {
                    &[0x1E1B1B]
                } else {
                    &e.colors
                };
                match e.shape {
                    FireworkShape::SmallBall => self.spark_ball(s, 0.25, 2, colors, e),
                    FireworkShape::LargeBall => self.spark_ball(s, 0.5, 4, colors, e),
                    FireworkShape::Star => self.spark_shape(s, 0.5, &STAR, colors, e, false),
                    FireworkShape::Creeper => self.spark_shape(s, 0.5, &CREEPER, colors, e, true),
                    FireworkShape::Burst => {
                        let g = |r: &mut LegacyRandom| r.next_gaussian();
                        let (bx, bz) = (g(&mut self.random) * 0.05, g(&mut self.random) * 0.05);
                        for _ in 0..70 {
                            let xa = s.v[0] * 0.5 + g(&mut self.random) * 0.15 + bx;
                            let za = s.v[2] * 0.5 + g(&mut self.random) * 0.15 + bz;
                            let ya = s.v[1] * 0.5 + self.random.next_double() * 0.5;
                            self.spark_from(s, [xa, ya, za], colors, e);
                        }
                    }
                }
                // The flash: ColorParticleOption.create(FLASH, first colour), alpha 0.
                let c = colors[0];
                let rgba = [
                    ((c >> 16) & 255) as f32 / 255.0,
                    ((c >> 8) & 255) as f32 / 255.0,
                    (c & 255) as f32 / 255.0,
                    ((c >> 24) & 255) as f32 / 255.0,
                ];
                let flash = ParticleOptions::colored(ParticleType::Flash, rgba);
                self.create(&flash, s.at, [0.0; 3]);
            }
            s.life += 1;
            if s.life > s.lifetime {
                if s.twinkle_delay && s.sound.is_some() {
                    let sound = if s.sound == Some(true) {
                        "minecraft:entity.firework_rocket.twinkle_far"
                    } else {
                        "minecraft:entity.firework_rocket.twinkle"
                    };
                    let pitch = 0.9 + self.random.next_float() * 0.15;
                    self.sounds.push((sound, s.at, 20.0, pitch, true));
                }
                false
            } else {
                true
            }
        });
        if self.starters.is_empty() {
            self.starters = starters;
        } else {
            starters.append(&mut self.starters);
            self.starters = starters;
        }
    }
    /// Starter.createParticle: a random colour and fade colour.
    fn spark_from(&mut self, s: &Starter, v: [f64; 3], colors: &[u32], e: &FireworkExplosion) {
        let rgb = |c: u32| {
            [
                ((c >> 16) & 255) as f32 / 255.0,
                ((c >> 8) & 255) as f32 / 255.0,
                (c & 255) as f32 / 255.0,
            ]
        };
        let c = colors[self.random.next_int_bound(colors.len() as i32).unwrap_or(0) as usize];
        let fade = (!e.fade.is_empty()).then(|| {
            rgb(e.fade[self.random.next_int_bound(e.fade.len() as i32).unwrap_or(0) as usize])
        });
        let [r, g, b] = rgb(c);
        let p = self.spark(s.at, v, [r, g, b, 0.99], fade, e.trail, e.twinkle);
        self.pending.push(PendingParticle::Ordinary(p));
    }
    fn spark_ball(
        &mut self,
        s: &Starter,
        speed: f64,
        steps: i32,
        colors: &[u32],
        e: &FireworkExplosion,
    ) {
        for y in -steps..=steps {
            for x in -steps..=steps {
                let mut z = -steps;
                while z <= steps {
                    let d = |r: &mut LegacyRandom| (r.next_double() - r.next_double()) * 0.5;
                    let xa = f64::from(x) + d(&mut self.random);
                    let ya = f64::from(y) + d(&mut self.random);
                    let za = f64::from(z) + d(&mut self.random);
                    let len = (xa * xa + ya * ya + za * za).sqrt() / speed
                        + self.random.next_gaussian() * 0.05;
                    self.spark_from(s, [xa / len, ya / len, za / len], colors, e);
                    if y != -steps && y != steps && x != -steps && x != steps {
                        z += steps * 2 - 1;
                    }
                    z += 1;
                }
            }
        }
    }
    fn spark_shape(
        &mut self,
        s: &Starter,
        speed: f64,
        coords: &[[f64; 2]],
        colors: &[u32],
        e: &FireworkExplosion,
        flat: bool,
    ) {
        let (sx, sy) = (coords[0][0], coords[0][1]);
        self.spark_from(s, [sx * speed, sy * speed, 0.0], colors, e);
        let base = f64::from(self.random.next_float() * std::f32::consts::PI);
        let modifier = if flat { 0.034 } else { 0.34 };
        for step in 0..3 {
            let angle = base + f64::from(step as f32 * std::f32::consts::PI) * modifier;
            let (mut ox, mut oy) = (sx, sy);
            for c in &coords[1..] {
                let (tx, ty) = (c[0], c[1]);
                let mut sub = 0.25;
                while sub <= 1.0 {
                    let mut xa = (ox + (tx - ox) * sub) * speed;
                    let ya = (oy + (ty - oy) * sub) * speed;
                    let za = xa * angle.sin();
                    xa *= angle.cos();
                    for flip in [-1.0, 1.0] {
                        self.spark_from(s, [xa * flip, ya, za * flip], colors, e);
                    }
                    sub += 0.25;
                }
                (ox, oy) = (tx, ty);
            }
        }
    }
}

struct Starter {
    at: [f64; 3],
    v: [f64; 3],
    explosions: Vec<FireworkExplosion>,
    life: i32,
    lifetime: i32,
    twinkle_delay: bool,
    /// `FireworkParticles.Starter.playSound`, with `isFarAwayFromCamera` when
    /// it plays: `None` for a silent rocket.
    sound: Option<bool>,
}
const STAR: [[f64; 2]; 6] = [
    [0.0, 1.0],
    [0.3455, 0.309],
    [0.9511, 0.309],
    [0.379_591_836_734_693_9, -0.126_530_612_244_897_95],
    [0.612_244_897_959_183_7, -0.804_081_632_653_061_2],
    [0.0, -0.359_183_673_469_387_73],
];
const CREEPER: [[f64; 2]; 12] = [
    [0.0, 0.2],
    [0.2, 0.2],
    [0.2, 0.6],
    [0.6, 0.6],
    [0.6, 0.2],
    [0.2, 0.2],
    [0.2, 0.0],
    [0.4, 0.0],
    [0.4, -0.6],
    [0.2, -0.6],
    [0.2, -0.4],
    [0.0, -0.4],
];
