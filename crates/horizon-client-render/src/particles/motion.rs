//! Suspended particles, portals, signals and targeted flight.
use super::{
    Behaviour, LegacyRandom, Light, Particle, ParticleEngine, ParticleLevel, ParticleOptions,
    ParticleType, RandomSource, Size, fade_amount, sprite_from_age_in,
};
use ParticleType as T;

pub(super) fn suspended(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    set: Option<u32>,
) -> Particle {
    // SuspendedParticle; the providers draw motion, then the sprite.
    let below = [p[0], p[1] - 0.125, p[2]];
    let pr = &mut engine.random;
    let vel = match ty {
        T::CrimsonSpore => [
            pr.next_gaussian() * f64::from(1.0e-6f32),
            pr.next_gaussian() * f64::from(1.0e-4f32),
            pr.next_gaussian() * f64::from(1.0e-6f32),
        ],
        T::WarpedSpore => [
            0.0,
            f64::from(pr.next_float()) * -1.9 * f64::from(pr.next_float()) * 0.1,
            0.0,
        ],
        _ => [0.0, f64::from(-0.8f32), 0.0],
    };
    let sprite = engine.sprite_from_set_index(set);
    let mut q = if ty == T::Underwater {
        let mut q = Particle::at(r, ty, below);
        q.set_size(0.01, 0.01);
        q.size *= r.next_float() * 0.6 + 0.2;
        q
    } else {
        let mut q = Particle::moving(r, ty, below, vel);
        q.set_size(0.01, 0.01);
        q.size *= r.next_float() * 0.6 + 0.6;
        q
    };
    q.lifetime = (16.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    q.has_physics = false;
    q.friction = 1.0;
    q.gravity = 0.0;
    match ty {
        T::Underwater => q.set_color(0.4, 0.4, 0.7),
        T::CrimsonSpore => q.set_color(0.9, 0.4, 0.5),
        T::WarpedSpore => {
            q.set_color(0.1, 0.1, 0.3);
            q.set_size(0.001, 0.001);
        }
        _ => {
            q.lifetime = engine.random.next_int_bound(501).unwrap_or(0) + 500;
            q.gravity = 0.01;
            q.set_color(0.32, 0.5, 0.22);
        }
    }
    q.sprite = sprite;
    q
}

pub(super) fn portal(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3], v: [f64; 3]) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.velocity = v;
    q.size = 0.1 * (r.next_float() * 0.2 + 0.5);
    let br = r.next_float() * 0.6 + 0.4;
    q.set_color(br * 0.9, br * 0.3, br);
    q.lifetime = (r.next_float() * 10.0) as i32 + 40;
    q.free_move = true;
    q.light = Light::AgeEmission4;
    if ty == T::Portal {
        q.size_curve = Size::Portal;
        q.behaviour = Behaviour::Portal { start: p };
    } else {
        q.size *= 1.5;
        q.lifetime = (r.next_float() * 2.0) as i32 + 60;
        q.size_curve = Size::ReversePortal;
        q.behaviour = Behaviour::ReversePortal;
    }
    q
}

pub(super) fn fly_towards(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    let alpha = if ty == T::VaultConnection {
        [0.0, 0.6, 0.25, 1.0]
    } else {
        [1.0, 1.0, 0.0, 1.0]
    };
    q.rgba[3] = alpha[0];
    q.velocity = v;
    let start = [p[0] + v[0], p[1] + v[1], p[2] + v[2]];
    q.previous = start;
    q.set_pos(start);
    q.position = start;
    q.size = 0.1 * (r.next_float() * 0.5 + 0.2);
    let br = r.next_float() * 0.6 + 0.4;
    q.set_color(0.9 * br, 0.9 * br, br);
    q.has_physics = false;
    q.lifetime = (r.next_float() * 10.0) as i32 + 30;
    q.free_move = true;
    q.light = if ty == T::VaultConnection {
        Light::Block15
    } else {
        Light::AgeEmission4
    };
    q.behaviour = Behaviour::FlyTowards { start: p, alpha };
    if ty == T::VaultConnection {
        q.scale(1.5);
    }
    q
}

pub(super) fn suspended_town(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    // SuspendedTownParticle; the provider picks the sprite first.
    let sprite = engine.sprite_from_set_index(set);
    let mut q = Particle::moving(r, ty, p, v);
    q.sprite = sprite;
    let br = r.next_float() * 0.1 + 0.2;
    q.set_color(br, br, br);
    q.set_size(0.02, 0.02);
    q.size *= r.next_float() * 0.6 + 0.5;
    for c in &mut q.velocity {
        *c *= f64::from(0.02f32);
    }
    q.lifetime = (20.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    q.free_move = true;
    q.behaviour = Behaviour::SuspendedTown;
    match ty {
        T::HappyVillager | T::EggCrack => q.set_color(1.0, 1.0, 1.0),
        T::Composter => {
            q.set_color(1.0, 1.0, 1.0);
            q.lifetime = 3 + engine.level_random.next_int_bound(5).unwrap_or(0);
        }
        T::Dolphin => {
            q.set_color(0.3, 0.5, 1.0);
            q.rgba[3] = 1.0 - engine.random.next_float() * 0.7;
            q.lifetime /= 2;
        }
        _ => {}
    }
    q
}

// VibrationSignalParticle.Provider: `VibrationParticleOption` carries
// the listener the signal flies to and its arrival time; the sprite
// is the set's own draw from the engine's random.
pub(super) fn vibration(
    engine: &mut ParticleEngine,
    o: &ParticleOptions,
    p: [f64; 3],
    set: Option<u32>,
) -> Option<Particle> {
    let (_, dest, ticks) = o.vibration.as_ref()?;
    let mut q = ParticleEngine::vibration_particle(p, *dest, *ticks);
    q.set = set;
    q.sprite = engine.sprite_from_set_index(set);
    Some(q)
}

// FireflyParticle; the provider draws its motion, sprite and lifetime.
pub(super) fn firefly(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let pr = &mut engine.random;
    let xa = 0.5 - pr.next_double();
    let ya = if pr.next_boolean() { v[1] } else { -v[1] };
    let za = 0.5 - pr.next_double();
    let sprite = engine.sprite_from_set_index(set);
    let mut q = Particle::moving(r, ty, p, [xa, ya, za]);
    q.sprite = sprite;
    q.speed_up_when_y_blocked = true;
    q.friction = 0.96;
    q.size *= 0.75;
    q.velocity[1] *= f64::from(0.8f32);
    q.velocity[0] *= f64::from(0.8f32);
    q.velocity[2] *= f64::from(0.8f32);
    q.lifetime = engine
        .random
        .next_int_between_inclusive(200, 300)
        .unwrap_or(200);
    q.scale(1.5);
    q.rgba[3] = 0.0;
    q.light = Light::Firefly;
    q.behaviour = Behaviour::Firefly;
    q
}

// FlyStraightTowardsParticle.OminousSpawnProvider.
pub(super) fn ominous_spawning(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let sprite = engine.sprite_from_set_index(set);
    let mut q = Particle::at(r, ty, p);
    q.sprite = sprite;
    q.velocity = v;
    let start = [p[0] + v[0], p[1] + v[1], p[2] + v[2]];
    q.previous = start;
    q.position = start;
    q.size = 0.1 * (r.next_float() * 0.5 + 0.2);
    q.has_physics = false;
    q.free_move = true;
    q.lifetime = (r.next_float() * 5.0) as i32 + 25;
    q.light = Light::Block15;
    q.behaviour = Behaviour::FlyStraight {
        start: p,
        colors: [0xFF45_AEFE, 0xFFFF_FFFF],
    };
    // Mth.randomBetween(level.getRandom(), 3, 5).
    let s = engine.level_random.next_float() * (5.0 - 3.0) + 3.0;
    q.scale(s);
    q
}

// SimpleVerticalParticle.
pub(super) fn vertical(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
) -> Particle {
    let mut q = Particle::moving(r, ty, p, v);
    q.velocity = v;
    q.gravity = 0.0;
    q.velocity[1] += if ty == T::ResetMobGrowth { 0.03 } else { -0.03 };
    q.size *= r.next_float() * 0.6 + 0.5;
    q.lifetime = 8;
    q
}

pub(super) fn trail(
    level_random: &mut LegacyRandom,
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
) -> Option<Particle> {
    let ty = o.ty;
    let (target, duration) = o.trail?;
    let mut q = Particle::moving(r, ty, p, v);
    let jitter = |r: &mut LegacyRandom| 0.875 + r.next_float() * 0.25;
    let (jr, jg, jb) = (jitter(r), jitter(r), jitter(r));
    // `ARGB.scaleRGB` on the 8-bit channels.
    let scaled = |c: f32, s: f32| {
        ((crate::fast_round::round_f32_to_i32(c * 255.0) as f32 * s) as i32).clamp(0, 255) as f32
            / 255.0
    };
    q.set_color(
        scaled(o.color[0], jr),
        scaled(o.color[1], jg),
        scaled(o.color[2], jb),
    );
    q.size = 0.26;
    q.lifetime = if o.legacy_trail_lifetime {
        level_random.next_int_bound(40).unwrap_or(0) + 10
    } else {
        duration
    };
    q.has_physics = false;
    q.free_move = true;
    q.light = Light::FullBright;
    q.behaviour = Behaviour::Trail { target };
    Some(q)
}

pub(super) fn tick_suspended_town(p: &mut Particle, level: &ParticleLevel) {
    if !p.tick_countdown() {
        return;
    }
    p.move_by(level, p.velocity);
    for c in &mut p.velocity {
        *c *= 0.99;
    }
}

pub(super) fn tick_portal(p: &mut Particle, start: [f64; 3]) {
    if !p.tick_age() {
        return;
    }
    let a = p.age as f32 / p.lifetime as f32;
    let pos = 1.0 - (-a + a * a * 2.0);
    p.position = [
        start[0] + p.velocity[0] * f64::from(pos),
        start[1] + p.velocity[1] * f64::from(pos) + f64::from(1.0 - a),
        start[2] + p.velocity[2] * f64::from(pos),
    ];
}

pub(super) fn tick_reverse_portal(p: &mut Particle) {
    if !p.tick_age() {
        return;
    }
    let m = f64::from(p.age as f32 / p.lifetime as f32);
    for i in 0..3 {
        p.position[i] += p.velocity[i] * m;
    }
}

pub(super) fn tick_fly_towards(p: &mut Particle, start: [f64; 3]) {
    if !p.tick_age() {
        return;
    }
    let pos = 1.0 - p.age as f32 / p.lifetime as f32;
    let mut pp = 1.0 - pos;
    pp *= pp;
    pp *= pp;
    p.position = [
        start[0] + p.velocity[0] * f64::from(pos),
        start[1] + p.velocity[1] * f64::from(pos) - f64::from(pp * 1.2),
        start[2] + p.velocity[2] * f64::from(pos),
    ];
}

pub(super) fn tick_vibration(
    sprites: &[Vec<u32>],
    p: &mut Particle,
    dest: [f64; 3],
    rot: f32,
    pitch: f32,
) {
    if !p.tick_age() {
        return;
    }
    let remaining = p.lifetime - p.age;
    if remaining > 0 {
        let alpha = 1.0 / f64::from(remaining);
        for i in 0..3 {
            p.position[i] += (dest[i] - p.position[i]) * alpha;
        }
    }
    let d = [
        p.position[0] - dest[0],
        p.position[1] - dest[1],
        p.position[2] - dest[2],
    ];
    p.behaviour = Behaviour::Vibration {
        dest,
        rot: d[0].atan2(d[2]) as f32,
        rot_o: rot,
        pitch: d[1].atan2((d[0] * d[0] + d[2] * d[2]).sqrt()) as f32,
        pitch_o: pitch,
    };
    sprite_from_age_in(sprites, p);
}

pub(super) fn tick_trail(p: &mut Particle, target: [f64; 3]) {
    if !p.tick_age() {
        return;
    }
    // `Mth.lerp(1.0 / ticksRemaining, x, target)`, infinite on the last tick.
    let alpha = 1.0 / f64::from(p.lifetime - p.age);
    for i in 0..3 {
        p.position[i] += alpha * (target[i] - p.position[i]);
    }
}

pub(super) fn tick_firefly(p: &mut Particle, level: &ParticleLevel) {
    p.base_tick(level);
    let b = ParticleLevel::block_at(p.position);
    if !level.facts.is_air(level.block(b[0], b[1], b[2])) {
        p.removed = true;
    } else {
        p.rgba[3] = fade_amount(p.lifetime_progress(p.age as f32), 0.3, 0.5);
        if p.random.next_float() > 0.95 || p.age == 1 {
            let r = &mut p.random;
            let mut speed = || f64::from(-0.05f32 + 0.1 * r.next_float());
            p.velocity = [speed(), speed(), speed()];
        }
    }
}

pub(super) fn tick_fly_straight(p: &mut Particle, start: [f64; 3], colors: [u32; 2]) {
    if !p.tick_age() {
        return;
    }
    let normalized = p.age as f32 / p.lifetime as f32;
    let along = 1.0 - normalized;
    for i in 0..3 {
        p.position[i] = start[i] + p.velocity[i] * f64::from(along);
    }
    // ARGB.srgbLerp: Mth.lerpInt on each 8-bit channel.
    let lerp = |shift: u32| {
        let (a, b) = (
            (colors[0] >> shift & 255) as i32,
            (colors[1] >> shift & 255) as i32,
        );
        (a + crate::fast_round::floor_f32_to_i32(normalized * (b - a) as f32)) as f32 / 255.0
    };
    p.set_color(lerp(16), lerp(8), lerp(0));
    p.rgba[3] = lerp(24);
}
