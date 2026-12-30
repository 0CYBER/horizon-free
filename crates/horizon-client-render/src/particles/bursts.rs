//! Impacts, gusts, explosions and bright animated sparks.
use super::{
    Behaviour, LegacyRandom, Light, Particle, ParticleEngine, ParticleLevel, ParticleOptions,
    ParticleType, RandomSource, Size, sprite_from_age_in,
};
use ParticleType as T;

pub(super) fn crit(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3], v: [f64; 3]) -> Particle {
    let vel = if ty == T::DamageIndicator {
        [v[0], v[1] + 1.0, v[2]]
    } else {
        v
    };
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.friction = 0.7;
    q.gravity = 0.5;
    for i in 0..3 {
        q.velocity[i] = q.velocity[i] * f64::from(0.1f32) + vel[i] * 0.4;
    }
    let col = r.next_float() * 0.3 + 0.6;
    q.set_color(col, col, col);
    q.size *= 0.75;
    q.lifetime = ((6.0 / (f64::from(r.next_float()) * 0.8 + 0.6)) as i32).max(1);
    q.has_physics = false;
    q.size_curve = Size::GrowIn;
    q.behaviour = Behaviour::Crit;
    q.pre_tick = true;
    q
}

pub(super) fn explosion(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.lifetime = 6 + r.next_int_bound(4).unwrap_or(0);
    let col = r.next_float() * 0.6 + 0.4;
    q.set_color(col, col, col);
    q.size = 2.0 * (1.0 - v[0] as f32 * 0.5);
    if ty == T::SonicBoom {
        // SonicBoomParticle.
        q.lifetime = 16;
        q.size = 1.5;
    }
    q.light = Light::FullBright;
    q.behaviour = Behaviour::HugeExplosion;
    q.set = set;
    q
}

pub(super) fn explosion_seed(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3]) -> Particle {
    let mut q = Particle::base_moving(r, ty, p, [0.0; 3]);
    q.lifetime = 8;
    q.no_render = true;
    q.behaviour = Behaviour::ExplosionSeed;
    q
}

// GustParticle: a still, bright, opaque quad that animates over
// its 12 to 15 ticks; the small one is scaled to 15%.
pub(super) fn gust(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.lifetime = 12 + r.next_int_bound(4).unwrap_or(0);
    q.size = 1.0;
    q.set_size(1.0, 1.0);
    if ty == T::SmallGust {
        q.scale(0.15);
    }
    q.light = Light::FullBright;
    q.behaviour = Behaviour::HugeExplosion;
    q.set = set;
    q
}

pub(super) fn gust_seed(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3]) -> Particle {
    let mut q = Particle::base_moving(r, ty, p, [0.0; 3]);
    let (scale, lifetime, delay) = if ty == T::GustEmitterLarge {
        (3.0, 7, 0)
    } else {
        (1.0, 3, 2)
    };
    q.lifetime = lifetime;
    q.no_render = true;
    q.behaviour = Behaviour::GustSeed { scale, delay };
    q
}

// FireworkParticles.SparkProvider (a rocket's trail).
pub(super) fn spark(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.velocity = v;
    q.gravity = 0.1;
    q.friction = 0.91;
    q.size *= 0.75;
    q.lifetime = 48 + r.next_int_bound(12).unwrap_or(0);
    q.rgba[3] = 0.99;
    q.light = Light::FullBright;
    q.behaviour = Behaviour::Spark {
        fade: None,
        trail: false,
        twinkle: false,
    };
    q.set = set;
    q
}

pub(super) fn simple_animated(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.friction = 0.91;
    q.gravity = if ty == T::TotemOfUndying {
        1.25
    } else {
        0.0125
    };
    q.velocity = v;
    q.size *= 0.75;
    q.lifetime = 60 + r.next_int_bound(12).unwrap_or(0);
    let mut fade = None;
    if ty == T::TotemOfUndying {
        q.friction = 0.6;
        if r.next_int_bound(4).unwrap_or(1) == 0 {
            q.set_color(
                0.6 + r.next_float() * 0.2,
                0.6 + r.next_float() * 0.3,
                r.next_float() * 0.2,
            );
        } else {
            q.set_color(
                0.1 + r.next_float() * 0.2,
                0.4 + r.next_float() * 0.3,
                r.next_float() * 0.2,
            );
        }
    } else {
        fade = Some([
            0xF2 as f32 / 255.0,
            0xDE as f32 / 255.0,
            0xC9 as f32 / 255.0,
        ]);
        q.free_move = true;
    }
    q.light = Light::FullBright;
    q.behaviour = Behaviour::SimpleAnimated { fade };
    q.set = set;
    q
}

// AttackSweepParticle: `xAux` shrinks it; still, bright, animated over 4 ticks.
pub(super) fn sweep(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.lifetime = 4;
    let col = r.next_float() * 0.6 + 0.4;
    q.set_color(col, col, col);
    q.size = 1.0 - v[0] as f32 * 0.5;
    q.light = Light::FullBright;
    q.behaviour = Behaviour::HugeExplosion;
    q.set = set;
    q
}

// FireworkParticles.OverlayParticle: the flash of an explosion.
pub(super) fn flash(r: &mut LegacyRandom, o: &ParticleOptions, p: [f64; 3]) -> Particle {
    let ty = o.ty;
    let mut q = Particle::at(r, ty, p);
    q.lifetime = 4;
    q.set_color(o.color[0], o.color[1], o.color[2]);
    q.rgba[3] = o.color[3];
    q.size_curve = Size::Flash;
    q
}

fn emit_burst(
    engine: &mut ParticleEngine,
    p: &mut Particle,
    options: &ParticleOptions,
    count: i32,
    scale: f64,
) {
    for _ in 0..count {
        let r = &mut p.random;
        let at = [
            p.position[0] + (r.next_double() - r.next_double()) * scale,
            p.position[1] + (r.next_double() - r.next_double()) * scale,
            p.position[2] + (r.next_double() - r.next_double()) * scale,
        ];
        let f = f64::from(p.age as f32 / p.lifetime as f32);
        engine.add(options, at, [f, 0.0, 0.0]);
    }
}

pub(super) fn tick_gust_seed(
    engine: &mut ParticleEngine,
    p: &mut Particle,
    scale: f64,
    delay: i32,
) {
    if p.age % (delay + 1) == 0 {
        let gust = ParticleOptions::simple(ParticleType::Gust);
        emit_burst(engine, p, &gust, 3, scale);
    }
    let age = p.age;
    p.age += 1;
    if age == p.lifetime {
        p.removed = true;
    }
}

pub(super) fn tick_explosion_seed(engine: &mut ParticleEngine, p: &mut Particle) {
    let explosion = ParticleOptions::simple(ParticleType::Explosion);
    emit_burst(engine, p, &explosion, 6, 4.0);
    p.age += 1;
    if p.age == p.lifetime {
        p.removed = true;
    }
}

pub(super) fn tick_simple_animated(
    sprites: &[Vec<u32>],
    p: &mut Particle,
    level: &ParticleLevel,
    fade: Option<[f32; 3]>,
) {
    p.base_tick(level);
    sprite_from_age_in(sprites, p);
    if p.age > p.lifetime / 2 {
        p.rgba[3] = 1.0 - (p.age as f32 - (p.lifetime / 2) as f32) / p.lifetime as f32;
        if let Some(f) = fade {
            for i in 0..3 {
                p.rgba[i] += (f[i] - p.rgba[i]) * 0.2;
            }
        }
    }
}
