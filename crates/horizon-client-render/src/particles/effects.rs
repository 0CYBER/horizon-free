//! Status effects, spells, coloured dust and glows.
use super::{
    Behaviour, LegacyRandom, Light, Particle, ParticleEngine, ParticleLevel, ParticleOptions,
    ParticleType, RandomSource, Size, sprite_from_age_in, trig,
};
use ParticleType as T;

pub(super) fn heart(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3]) -> Particle {
    let at = if ty == T::AngryVillager {
        [p[0], p[1] + 0.5, p[2]]
    } else {
        p
    };
    let mut q = Particle::moving(r, ty, at, [0.0; 3]);
    q.speed_up_when_y_blocked = true;
    q.friction = 0.86;
    for c in &mut q.velocity {
        *c *= f64::from(0.01f32);
    }
    q.velocity[1] += 0.1;
    q.size *= 1.5;
    q.lifetime = 16;
    q.has_physics = false;
    q.size_curve = Size::GrowIn;
    q
}

pub(super) fn note(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3], v: [f64; 3]) -> Particle {
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.friction = 0.66;
    q.speed_up_when_y_blocked = true;
    for c in &mut q.velocity {
        *c *= f64::from(0.01f32);
    }
    q.velocity[1] += 0.2;
    let color = v[0] as f32;
    // `Mth.sin` (the quantized table) of a float angle.
    let channel = |offset: f32| {
        (trig::sin(f64::from((color + offset) * std::f64::consts::TAU as f32)) * 0.65 + 0.35)
            .max(0.0)
    };
    q.set_color(channel(0.0), channel(0.333_333_34), channel(0.666_666_7));
    q.size *= 1.5;
    q.lifetime = 6;
    q.size_curve = Size::GrowIn;
    q
}

pub(super) fn dust(
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let ty = o.ty;
    let mut q = Particle::moving(r, ty, p, v);
    q.friction = 0.96;
    q.speed_up_when_y_blocked = true;
    for c in &mut q.velocity {
        *c *= f64::from(0.1f32);
    }
    q.size *= 0.75 * o.scale;
    let base = (8.0 / (r.next_double() * 0.8 + 0.2)) as i32;
    q.lifetime = ((base as f32 * o.scale).max(1.0)) as i32;
    let factor = r.next_float() * 0.4 + 0.6;
    let mut randomize = |c: f32| (r.next_float() * 0.2 + 0.8) * c * factor;
    let [red, green, blue, _] = o.color;
    let from = [red, green, blue].map(&mut randomize);
    q.behaviour = if ty == T::DustColorTransition {
        Behaviour::Transition {
            from,
            to: o.to_color.map(randomize),
        }
    } else {
        q.set_color(from[0], from[1], from[2]);
        Behaviour::Animated
    };
    q.size_curve = Size::GrowIn;
    q.set = set;
    q
}

// SculkChargeParticle / SculkChargePopParticle.
pub(super) fn sculk_charge(
    provider: &mut LegacyRandom,
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let ty = o.ty;
    let mut q = Particle::moving(r, ty, p, v);
    q.friction = 0.96;
    q.scale(if ty == T::SculkCharge { 1.5 } else { 1.0 });
    q.has_physics = false;
    q.velocity = v;
    q.light = Light::Block15;
    q.behaviour = Behaviour::Animated;
    q.set = set;
    if ty == T::SculkCharge {
        q.roll = o.scale;
        q.o_roll = o.scale;
        q.lifetime = provider.next_int_bound(12).unwrap_or(0) + 8;
    } else {
        q.lifetime = provider.next_int_bound(4).unwrap_or(0) + 6;
    }
    q
}

// ShriekParticle.
pub(super) fn shriek(r: &mut LegacyRandom, o: &ParticleOptions, p: [f64; 3]) -> Particle {
    let ty = o.ty;
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.size = 0.85;
    q.lifetime = 30;
    q.gravity = 0.0;
    q.velocity = [0.0, 0.1, 0.0];
    q.light = Light::Block15;
    q.size_curve = Size::Shriek;
    q.behaviour = Behaviour::Shriek {
        delay: o.scale as i32,
    };
    q
}

pub(super) fn spell(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let ty = o.ty;
    // SpellParticle: x/z velocity from `SpellParticle.RANDOM`, y from the option.
    let xa = 0.5 - engine.spell_random.next_double();
    let za = 0.5 - engine.spell_random.next_double();
    let mut q = Particle::moving(r, ty, p, [xa, v[1], za]);
    q.friction = 0.96;
    q.gravity = -0.1;
    q.speed_up_when_y_blocked = true;
    q.velocity[1] *= f64::from(0.2f32);
    if v[0] == 0.0 && v[2] == 0.0 {
        q.velocity[0] *= f64::from(0.1f32);
        q.velocity[2] *= f64::from(0.1f32);
    }
    q.size *= 0.75;
    q.lifetime = (8.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    q.has_physics = false;
    // SpellParticle's constructor: setAlpha(0.0F), which also sets originalAlpha.
    // MobEffectProvider sets the option's alpha after it, so an entity
    // effect starts visible and the first tick hides it.
    if engine.close_to_scoping_player(q.position) {
        q.rgba[3] = 0.0;
    }
    match ty {
        T::Witch => {
            let b = engine.random.next_float() * 0.5 + 0.35;
            q.set_color(b, 0.0, b);
        }
        T::EntityEffect => {
            if let Some(ambient) = o.legacy_entity_effect {
                q.set_color(v[0] as f32, v[1] as f32, v[2] as f32);
                // AmbientMobProvider overrides constructor alpha; MobProvider only sets RGB.
                if ambient {
                    q.rgba[3] = 0.15;
                }
            } else {
                q.set_color(o.color[0], o.color[1], o.color[2]);
                q.rgba[3] = o.color[3];
            }
        }
        T::Effect | T::InstantEffect => {
            q.set_color(o.color[0], o.color[1], o.color[2]);
            q.set_power(o.scale);
        }
        _ => {}
    }
    q.behaviour = Behaviour::Spell {
        // The old SpellParticle.tick always eased back to 1, including ambient effects.
        original_alpha: if o.legacy_entity_effect.is_some() {
            1.0
        } else {
            q.rgba[3]
        },
    };
    q.set = set;
    q
}

pub(super) fn dragon_breath(
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let ty = o.ty;
    let mut q = Particle::at(r, ty, p);
    q.friction = 0.96;
    q.velocity = v;
    q.set_color(
        r.next_float() * (0.874_509_8 - 0.717_647_1) + 0.717_647_1,
        0.0,
        r.next_float() * (0.976_470_6 - 0.823_529_4) + 0.823_529_4,
    );
    q.size *= 0.75;
    q.lifetime = (20.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    q.has_physics = false;
    q.size_curve = Size::GrowIn;
    q.behaviour = Behaviour::DragonBreath { hit_ground: false };
    q.set = set;
    q.set_power(o.scale);
    q
}

// GlowParticle and its providers.
pub(super) fn glow(
    pr: &mut LegacyRandom,
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let start = if ty == T::Glow {
        let xa = 0.5 - pr.next_double();
        [xa, v[1], 0.5 - pr.next_double()]
    } else {
        [0.0; 3]
    };
    let mut q = Particle::moving(r, ty, p, start);
    q.friction = 0.96;
    q.speed_up_when_y_blocked = true;
    q.size *= 0.75;
    q.has_physics = false;
    q.light = Light::AgeEmission;
    q.behaviour = Behaviour::Animated;
    q.set = set;
    match ty {
        T::ElectricSpark => {
            q.set_color(1.0, 0.9, 1.0);
            q.velocity = [v[0] * 0.25, v[1] * 0.25, v[2] * 0.25];
            q.lifetime = pr.next_int_bound(2).unwrap_or(0) + 2;
        }
        T::Glow => {
            if pr.next_boolean() {
                q.set_color(0.6, 1.0, 0.8);
            } else {
                q.set_color(0.08, 0.4, 0.4);
            }
            q.velocity[1] *= f64::from(0.2f32);
            if v[0] == 0.0 && v[2] == 0.0 {
                q.velocity[0] *= f64::from(0.1f32);
                q.velocity[2] *= f64::from(0.1f32);
            }
            q.lifetime = (8.0 / (pr.next_double() * 0.8 + 0.2)) as i32;
        }
        T::Scrape => {
            if pr.next_boolean() {
                q.set_color(0.29, 0.58, 0.51);
            } else {
                q.set_color(0.43, 0.77, 0.62);
            }
            q.velocity = [v[0] * 0.01, v[1] * 0.01, v[2] * 0.01];
            q.lifetime = pr.next_int_bound(30).unwrap_or(0) + 10;
        }
        _ => {
            if ty == T::WaxOn {
                q.set_color(0.91, 0.55, 0.08);
            } else {
                q.set_color(1.0, 0.9, 1.0);
            }
            q.velocity = [v[0] * 0.01 / 2.0, v[1] * 0.01, v[2] * 0.01 / 2.0];
            q.lifetime = pr.next_int_bound(30).unwrap_or(0) + 10;
        }
    }
    q
}

// SquidInkParticle (SimpleAnimatedParticle, gravity 0).
pub(super) fn squid_ink(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.friction = 0.92;
    q.size = 0.5;
    if ty == T::GlowSquidInk {
        // ARGB.colorFromFloat(1, 0.2, 0.8, 0.6), back to floats.
        q.set_color(51.0 / 255.0, 204.0 / 255.0, 153.0 / 255.0);
    } else {
        q.set_color(0.0, 0.0, 0.0);
    }
    q.lifetime = (q.size * 12.0 / (r.next_float() * 0.8 + 0.2)) as i32;
    q.has_physics = false;
    q.velocity = v;
    q.light = Light::FullBright;
    q.behaviour = Behaviour::SquidInk;
    q.set = set;
    q
}

// TrialSpawnerDetectionParticle (scale 1.5 from the provider).
pub(super) fn trial_detection(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let scale = 1.5f32;
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.friction = 0.96;
    q.gravity = -0.1;
    q.speed_up_when_y_blocked = true;
    q.velocity[0] *= 0.0;
    q.velocity[1] *= 0.9;
    q.velocity[2] *= 0.0;
    for i in 0..3 {
        q.velocity[i] += v[i];
    }
    q.size *= 0.75 * scale;
    // Mth.randomBetween(random, 0.5, 1.0).
    q.lifetime = ((8.0 / (r.next_float() * (1.0 - 0.5) + 0.5) * scale) as i32).max(1);
    q.light = Light::Block15;
    q.size_curve = Size::GrowIn;
    q.behaviour = Behaviour::Animated;
    q.set = set;
    q
}

pub(super) fn tick_spell(
    engine: &ParticleEngine,
    p: &mut Particle,
    level: &ParticleLevel,
    original_alpha: f32,
) {
    p.base_tick(level);
    engine.sprite_from_age(p);
    // SpellParticle.tick: alpha 0 while close, else eased back to originalAlpha.
    if engine.close_to_scoping_player(p.position) {
        p.rgba[3] = 0.0;
    } else {
        p.rgba[3] += (original_alpha - p.rgba[3]) * 0.05;
    }
}

pub(super) fn tick_squid_ink(sprites: &[Vec<u32>], p: &mut Particle, level: &ParticleLevel) {
    // SimpleAnimatedParticle.tick, then SquidInkParticle's.
    p.base_tick(level);
    sprite_from_age_in(sprites, p);
    let half = |p: &mut Particle| {
        if p.age > p.lifetime / 2 {
            p.rgba[3] = 1.0 - (p.age as f32 - (p.lifetime / 2) as f32) / p.lifetime as f32;
        }
    };
    half(p);
    if !p.removed {
        sprite_from_age_in(sprites, p);
        half(p);
        let b = ParticleLevel::block_at(p.position);
        if level.facts.is_air(level.block(b[0], b[1], b[2])) {
            p.velocity[1] -= f64::from(0.0074f32);
        }
    }
}

pub(super) fn tick_dragon_breath(
    sprites: &[Vec<u32>],
    p: &mut Particle,
    level: &ParticleLevel,
    mut hit_ground: bool,
) {
    if !p.tick_age() {
        return;
    }
    sprite_from_age_in(sprites, p);
    if p.on_ground {
        p.velocity[1] = 0.0;
        hit_ground = true;
    }
    if hit_ground {
        p.velocity[1] += 0.002;
    }
    p.move_by(level, p.velocity);
    if p.position[1] == p.previous[1] {
        p.velocity[0] *= 1.1;
        p.velocity[2] *= 1.1;
    }
    let f = f64::from(p.friction);
    p.velocity[0] *= f;
    p.velocity[2] *= f;
    if hit_ground {
        p.velocity[1] *= f;
    }
    p.behaviour = Behaviour::DragonBreath { hit_ground };
}
