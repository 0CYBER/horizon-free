impl Particle {
    /// `Particle(level, x, y, z)` + `SingleQuadParticle` (no initial velocity).
    fn at(random: &mut LegacyRandom, ty: ParticleType, p: [f64; 3]) -> Self {
        let mut particle = Self::base_at(random, ty, p);
        particle.size = 0.1 * (random.next_float() * 0.5 + 0.5) * 2.0;
        particle
    }
    /// `Particle(level, x, y, z)` without `SingleQuadParticle` (`NoRenderParticle`).
    fn base_at(random: &mut LegacyRandom, ty: ParticleType, p: [f64; 3]) -> Self {
        let mut particle = Self::blank(ty, p);
        particle.lifetime = (4.0 / (random.next_float() * 0.9 + 0.1)) as i32;
        particle
    }
    fn blank(ty: ParticleType, p: [f64; 3]) -> Self {
        Self {
            ty,
            position: p,
            previous: p,
            velocity: [0.0; 3],
            bb: aabb_at(p, 0.2, 0.2),
            bb_width: 0.2,
            bb_height: 0.2,
            on_ground: false,
            has_physics: true,
            free_move: false,
            stopped_by_collision: false,
            removed: false,
            age: 0,
            lifetime: 0,
            gravity: 0.0,
            friction: 0.98,
            speed_up_when_y_blocked: false,
            size: 0.0,
            rgba: [1.0; 4],
            roll: 0.0,
            o_roll: 0.0,
            sprite: Sprite::Index(u32::MAX),
            set: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            size_curve: Size::Fixed,
            light: Light::World,
            behaviour: Behaviour::Base,
            no_render: false,
            pre_tick: false,
            spawn_check: false,
            frame_ticks: 0,
            random: LegacyRandom::new(0),
            controller: None,
            polytone_type: None,
            model: None,
            orientation: polytone_gpu::Orientation::Camera,
            euler_rot: [0.0; 3],
            o_euler_rot: [0.0; 3],
            render_offset: [0.0; 3],
            additive: false,
            group: None,
        }
    }
    /// The normal age/removal test and previous pose, without vanilla motion.
    /// Returns false when this tick expires the particle.
    pub fn advance_age(&mut self) -> bool {
        self.previous = self.position;
        self.o_roll = self.roll;
        self.o_euler_rot = self.euler_rot;
        let alive = self.age < self.lifetime;
        self.age = self.age.saturating_add(1);
        self.removed |= !alive;
        alive
    }
    pub fn remove(&mut self) {
        self.removed = true;
    }
    /// Hide geometry while retaining the particle's lifetime and controller.
    pub fn set_visible(&mut self, visible: bool) {
        self.no_render = !visible;
    }
    /// The particle's own random, distinct from the engine and level generators.
    pub fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    pub fn set_full_bright(&mut self, full_bright: bool) {
        self.light = if full_bright {
            Light::FullBright
        } else {
            Light::World
        };
    }
    /// `Particle(level, x, y, z, xa, ya, za)`: jittered, normalized initial velocity.
    fn moving(random: &mut LegacyRandom, ty: ParticleType, p: [f64; 3], v: [f64; 3]) -> Self {
        let mut particle = Self::base_moving(random, ty, p, v);
        particle.size = 0.1 * (random.next_float() * 0.5 + 0.5) * 2.0;
        particle
    }
    /// `Particle(level, x, y, z, xa, ya, za)` without `SingleQuadParticle`.
    fn base_moving(random: &mut LegacyRandom, ty: ParticleType, p: [f64; 3], v: [f64; 3]) -> Self {
        let lifetime = (4.0 / (random.next_float() * 0.9 + 0.1)) as i32;
        let mut d = [
            v[0] + f64::from((random.next_float() * 2.0 - 1.0) * 0.4),
            v[1] + f64::from((random.next_float() * 2.0 - 1.0) * 0.4),
            v[2] + f64::from((random.next_float() * 2.0 - 1.0) * 0.4),
        ];
        let speed = f64::from((random.next_float() + random.next_float() + 1.0) * 0.15);
        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        for (i, c) in d.iter_mut().enumerate() {
            *c = *c / length * speed * f64::from(0.4f32);
            if i == 1 {
                *c += f64::from(0.1f32);
            }
        }
        let mut particle = Self::blank(ty, p);
        particle.lifetime = lifetime;
        particle.velocity = d;
        particle
    }
    /// `TerrainParticle(level, x, y, z, xa, ya, za, state)`: a crumb from a
    /// random quarter of the block's particle sprite, tinted like the block.
    pub fn terrain(
        random: &mut LegacyRandom,
        position: [f64; 3],
        velocity: [f64; 3],
        sprite: String,
        tint: u32,
    ) -> Self {
        let mut p = Self::moving(random, ParticleType::Block, position, velocity);
        p.sprite = Sprite::Named(sprite);
        p.gravity = 1.0;
        let c = |shift: u32| 0.6 * ((tint >> shift) & 255) as f32 / 255.0;
        p.rgba = [c(16), c(8), c(0), 1.0];
        p.size /= 2.0;
        let uo = random.next_float() * 3.0;
        let vo = random.next_float() * 3.0;
        // getU0 = (uo + 1) / 4, getU1 = uo / 4: the crumb is mirrored horizontally.
        p.uv = [(uo + 1.0) / 4.0, vo / 4.0, uo / 4.0, (vo + 1.0) / 4.0];
        p
    }
    /// What `CritParticle`'s providers do once its constructor has ticked it.
    fn after_constructor_tick(&mut self) {
        match self.ty {
            // MagicProvider.
            ParticleType::EnchantedHit => {
                self.rgba[0] *= 0.3;
                self.rgba[1] *= 0.8;
            }
            // DamageIndicatorProvider.
            ParticleType::DamageIndicator => self.lifetime = 20,
            _ => {}
        }
    }
    /// `Particle.setPower`.
    pub fn set_power(&mut self, power: f32) {
        let power = f64::from(power);
        self.velocity[0] *= power;
        self.velocity[1] = (self.velocity[1] - f64::from(0.1f32)) * power + f64::from(0.1f32);
        self.velocity[2] *= power;
    }
    /// `SingleQuadParticle.scale` (quad and collision box).
    pub fn scale(&mut self, scale: f32) {
        self.size *= scale;
        self.set_size(0.2 * scale, 0.2 * scale);
    }
    fn set_size(&mut self, w: f32, h: f32) {
        if w != self.bb_width || h != self.bb_height {
            self.bb_width = w;
            self.bb_height = h;
            let min = self.bb.min_position();
            let max = self.bb.max_position();
            let nx = (min.x + max.x - f64::from(w)) / 2.0;
            let nz = (min.z + max.z - f64::from(w)) / 2.0;
            self.bb = Aabb::new(
                Vec3::new(nx, min.y, nz),
                Vec3::new(nx + f64::from(w), min.y + f64::from(h), nz + f64::from(w)),
            );
        }
    }
    fn set_pos(&mut self, p: [f64; 3]) {
        self.position = p;
        self.bb = aabb_at(p, self.bb_width, self.bb_height);
    }
    fn set_location_from_bb(&mut self) {
        let (min, max) = (self.bb.min_position(), self.bb.max_position());
        self.position = [(min.x + max.x) / 2.0, min.y, (min.z + max.z) / 2.0];
    }
    fn set_color(&mut self, r: f32, g: f32, b: f32) {
        self.rgba[0] = r;
        self.rgba[1] = g;
        self.rgba[2] = b;
    }
    pub fn is_alive(&self) -> bool {
        !self.removed
    }
    /// `Particle.move` with `Entity.collideBoundingBox` against block collision shapes.
    fn move_by(&mut self, level: &ParticleLevel, d: [f64; 3]) {
        if self.free_move {
            self.bb = self.bb.move_by(Vec3::new(d[0], d[1], d[2]));
            self.set_location_from_bb();
            return;
        }
        if self.stopped_by_collision {
            return;
        }
        let original = d;
        let mut moved = d;
        let length2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        if self.has_physics && length2 != 0.0 && length2 < 100.0 * 100.0 {
            moved = level.collide(self.bb, d);
        }
        if moved != [0.0; 3] {
            self.bb = self.bb.move_by(Vec3::new(moved[0], moved[1], moved[2]));
            self.set_location_from_bb();
        }
        if original[1].abs() >= f64::from(1.0e-5f32) && moved[1].abs() < f64::from(1.0e-5f32) {
            self.stopped_by_collision = true;
        }
        self.on_ground = original[1] != moved[1] && original[1] < 0.0;
        if original[0] != moved[0] {
            self.velocity[0] = 0.0;
        }
        if original[2] != moved[2] {
            self.velocity[2] = 0.0;
        }
    }
    /// Remember the last position and test the pre-increment age, without
    /// advancing roll (unlike the public controller's `advance_age`).
    fn tick_age(&mut self) -> bool {
        self.previous = self.position;
        let age = self.age;
        self.age += 1;
        if age >= self.lifetime {
            self.removed = true;
            return false;
        }
        true
    }

    /// Countdown particles consume lifetime instead of advancing age.
    fn tick_countdown(&mut self) -> bool {
        self.previous = self.position;
        let lifetime = self.lifetime;
        self.lifetime -= 1;
        if lifetime <= 0 {
            self.removed = true;
            return false;
        }
        true
    }

    /// `Particle.tick`.
    fn base_tick(&mut self, level: &ParticleLevel) {
        if !self.tick_age() {
            return;
        }
        self.velocity[1] -= 0.04 * f64::from(self.gravity);
        self.move_by(level, self.velocity);
        if self.speed_up_when_y_blocked && self.position[1] == self.previous[1] {
            self.velocity[0] *= 1.1;
            self.velocity[2] *= 1.1;
        }
        let f = f64::from(self.friction);
        for c in &mut self.velocity {
            *c *= f;
        }
        if self.on_ground {
            self.velocity[0] *= f64::from(0.7f32);
            self.velocity[2] *= f64::from(0.7f32);
        }
    }
    /// `getLightCoords(a)` from the world's smooth sky and block light (0..=240).
    #[inline(always)]
    fn light_coords(&self, partial: f32, sky: u32, block: u32) -> (u32, u32) {
        match self.light {
            Light::World => (sky, block),
            Light::FullBright => (240, 240),
            Light::Block15 => (sky, 240),
            Light::AgeEmission => {
                let t = ((self.age as f32 + partial) / self.lifetime as f32).clamp(0.0, 1.0);
                (sky, (block + (t * 240.0) as u32).min(240))
            }
            Light::AgeEmission4 => {
                let b = self.age as f32 / self.lifetime as f32;
                let b = (b * b) * (b * b);
                (sky, (block + (b.clamp(0.0, 1.0) * 240.0) as u32).min(240))
            }
            Light::MinBlock(level) => (sky, block.max(u32::from(level) * 16)),
            Light::Firefly => (
                0,
                (255.0 * fade_amount(self.lifetime_progress(self.age as f32 + partial), 0.1, 0.3))
                    as u32,
            ),
        }
    }
    #[inline(always)]
    fn quad_size(&self, a: f32) -> f32 {
        match self.size_curve {
            Size::Fixed => self.size,
            Size::GrowIn => {
                let t = (self.age as f32 + a) / self.lifetime as f32;
                self.size * (t * 32.0).clamp(0.0, 1.0)
            }
            Size::Flame => {
                let t = (self.age as f32 + a) / self.lifetime as f32;
                self.size * (1.0 - t * t * 0.5)
            }
            Size::Lava => {
                let t = (self.age as f32 + a) / self.lifetime as f32;
                self.size * (1.0 - t * t)
            }
            Size::Portal => {
                let s = 1.0 - (self.age as f32 + a) / self.lifetime as f32;
                self.size * (1.0 - s * s)
            }
            Size::ReversePortal => {
                self.size * (1.0 - (self.age as f32 + a) / (self.lifetime as f32 * 1.5))
            }
            Size::Shriek => {
                let t = (self.age as f32 + a) / self.lifetime as f32;
                self.size * (t * 0.75).clamp(0.0, 1.0)
            }
            Size::Flash => {
                7.1 * trig::sin(f64::from(
                    (self.age as f32 + a - 1.0) * 0.25 * std::f64::consts::PI as f32,
                ))
            }
        }
    }
    /// `FireflyParticle.getLifetimeProgress`.
    fn lifetime_progress(&self, age: f32) -> f32 {
        (age / self.lifetime as f32).clamp(0.0, 1.0)
    }
}
/// `NoxiousGasCloudParticle.pickRandomParticleSpawnPoint`: a point up to three
/// blocks from the centre of `center_block` in a random horizontal direction,
/// a quarter block lower, from the level's random.
fn pick_random_particle_spawn_point(random: &mut LegacyRandom, center_block: [i32; 3]) -> [f64; 3] {
    let dx = f64::from(random.next_float() - 0.5);
    let dz = f64::from(random.next_float() - 0.5);
    // Vec3.normalize.
    let length = (dx * dx + dz * dz).sqrt();
    let (dx, dz) = if length < f64::from(1.0e-5f32) {
        (0.0, 0.0)
    } else {
        (dx / length, dz / length)
    };
    let distance = f64::from(random.next_float() * 3.0);
    [
        f64::from(center_block[0]) + 0.5 + dx * distance,
        f64::from(center_block[1]) + 0.5 - 0.25,
        f64::from(center_block[2]) + 0.5 + dz * distance,
    ]
}
/// `FireflyParticle.getFadeAmount`.
fn fade_amount(progress: f32, fade_in: f32, fade_out: f32) -> f32 {
    if progress >= 1.0 - fade_in {
        (1.0 - progress) / fade_in
    } else if progress <= fade_out {
        progress / fade_out
    } else {
        1.0
    }
}
