//! Smoke, rising flames, gas, geysers and clouds.
use super::{
    Behaviour, LegacyRandom, Light, Particle, ParticleEngine, ParticleLevel, ParticleOptions,
    ParticleType, RandomSource, Size, pick_random_particle_spawn_point, sprite_from_age_in,
};
use ParticleType as T;

pub(super) fn smoke(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Option<Particle> {
    let ty = o.ty;
    // BaseAshSmokeParticle(dir, xa, scale, colorRandom, maxLifetime, gravity, hasPhysics).
    let (dir, scale, color_random, max_lifetime, gravity, physics, vel) = match ty {
        T::Smoke | T::WhiteSmoke => ([0.1, 0.1, 0.1], 1.0, 0.3, 8, -0.1, true, v),
        T::LargeSmoke => ([0.1, 0.1, 0.1], 2.5, 0.3, 8, -0.1, true, v),
        T::Ash => ([0.1, -0.1, 0.1], 1.0, 0.5, 20, 0.1, false, [0.0; 3]),
        // DustPlumeParticle: ya + 0.15F.
        T::DustPlume => (
            [0.7, 0.6, 0.7],
            1.0,
            0.5,
            7,
            0.5,
            false,
            [v[0], v[1] + f64::from(0.15f32), v[2]],
        ),
        // NoxiousGasParticle.Provider: scale 3.
        T::NoxiousGas => ([0.1, 0.1, 0.1], 3.0, 0.3, 5, -0.02, true, v),
        // GeyserBaseParticle: the burst impulse scales every axis.
        T::GeyserBase | T::GeyserPoof => {
            let (water_blocks, burst_impulse_base) = o.geyser?;
            let burst_impulse = burst_impulse_base + 0.25 * water_blocks as f32;
            (
                [f64::from(burst_impulse); 3],
                3.0 + 0.125 * water_blocks as f32,
                0.0,
                0,
                0.0,
                true,
                v,
            )
        }
        _ => {
            // WhiteAshParticle.Provider draws the motion; since 26.4
            // the x/z draws are `randomDirection` (2F * nextFloat - 1F).
            let pr = &mut engine.random;
            let dir = |pr: &mut LegacyRandom| f64::from(2.0 * pr.next_float() - 1.0);
            let xa = dir(pr) * -1.9 * dir(pr) * 0.1;
            let ya = f64::from(pr.next_float()) * -0.5 * f64::from(pr.next_float()) * 0.1 * 5.0;
            let za = dir(pr) * -1.9 * dir(pr) * 0.1;
            ([0.1, -0.1, 0.1], 1.0, 0.0, 20, 0.0125, false, [xa, ya, za])
        }
    };
    // GeyserBaseParticle.Provider: a random spot half a block
    // around the point, a fifth of a block up (the provider's
    // random, as float arithmetic added to the double position).
    let p = if matches!(ty, T::GeyserBase | T::GeyserPoof) {
        let pr = &mut engine.random;
        let x = p[0] + f64::from((pr.next_float() - 0.5) * 0.5);
        let y = p[1] + f64::from((pr.next_float() - 0.5) * 0.5) + f64::from(0.2f32);
        let z = p[2] + f64::from((pr.next_float() - 0.5) * 0.5);
        [x, y, z]
    } else {
        p
    };
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.friction = 0.96;
    q.gravity = gravity;
    q.speed_up_when_y_blocked = true;
    for i in 0..3 {
        q.velocity[i] = q.velocity[i] * f64::from(dir[i] as f32) + vel[i];
    }
    let col = r.next_float() * color_random;
    q.set_color(col, col, col);
    q.size *= 0.75 * scale;
    q.lifetime = ((f64::from(max_lifetime) / (f64::from(r.next_float()) * 0.8 + 0.2)
        * f64::from(scale)) as i32)
        .max(1);
    q.has_physics = physics;
    if matches!(ty, T::WhiteSmoke | T::WhiteAsh) {
        q.set_color(186.0 / 255.0, 177.0 / 255.0, 194.0 / 255.0);
    }
    q.size_curve = Size::GrowIn;
    q.behaviour = Behaviour::Animated;
    if ty == T::DustPlume {
        let shift = r.next_float() * 0.2;
        q.set_color(
            186.0 / 255.0 - shift,
            177.0 / 255.0 - shift,
            194.0 / 255.0 - shift,
        );
        q.behaviour = Behaviour::DustPlume;
    }
    match ty {
        // NoxiousGasParticle: white, living `6 / (0.5 to 1) * 3`
        // ticks, fading out over its second half.
        T::NoxiousGas => {
            q.set_color(1.0, 1.0, 1.0);
            q.lifetime = (6.0 / (f64::from(r.next_float()) * 0.5 + 0.5) * f64::from(3.0f32)) as i32;
            q.behaviour = Behaviour::NoxiousGas {
                fade_start: q.lifetime as f32 / 2.0,
            };
        }
        // GeyserBaseParticle: white, only ever rising, 20 to 25 ticks.
        T::GeyserBase | T::GeyserPoof => {
            q.friction = 0.725;
            q.set_color(1.0, 1.0, 1.0);
            q.velocity[1] = q.velocity[1].abs();
            let lifetime_factor = 0.8 + 0.2 * engine.level_random.next_float();
            q.lifetime = (25.0 * lifetime_factor) as i32;
        }
        _ => {}
    }
    q.set = set;
    Some(q)
}

// NoxiousGasCloudParticle: lives 20 ticks, draws nothing itself.
pub(super) fn gas_cloud(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3]) -> Particle {
    let mut q = Particle::base_at(r, ty, p);
    q.lifetime = 20;
    q.no_render = true;
    q.behaviour = Behaviour::NoxiousGasCloud;
    q
}

// GeyserEruptionParticle: lives 20 ticks, draws nothing itself.
pub(super) fn eruption(
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
) -> Option<Particle> {
    let ty = o.ty;
    let (water_blocks, _) = o.geyser?;
    let mut q = Particle::base_at(r, ty, p);
    q.lifetime = 20;
    q.no_render = true;
    q.behaviour = Behaviour::GeyserEruption {
        water_blocks,
        aux: v,
    };
    Some(q)
}

// GeyserPlumeParticle, after its provider's random placement.
pub(super) fn plume(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Option<Particle> {
    let ty = o.ty;
    let (water_blocks, _) = o.geyser?;
    let pr = &mut engine.random;
    let at = [
        p[0] + f64::from((pr.next_float() - 0.5) * 0.2),
        p[1] + f64::from(pr.next_float()),
        p[2] + f64::from((pr.next_float() - 0.5) * 0.2),
    ];
    let plume_height = 5 * water_blocks.max(1);
    let mut q = Particle::moving(r, ty, at, v);
    q.has_physics = true;
    q.speed_up_when_y_blocked = true;
    q.lifetime = plume_height * 5;
    q.velocity[1] = 0.0;
    let level = &mut engine.level_random;
    let spray = [
        (level.next_float() - 0.5) * 0.2,
        (level.next_float() - 0.5) * 0.2,
    ];
    q.friction = 1.0;
    let propulsion = (if water_blocks == 1 { 1.5 } else { 1.0 }) * plume_height as f32 * 1.45;
    q.gravity = -propulsion;
    let initial_size = q.size * 0.75;
    let min_size = initial_size * (2.0 + plume_height as f32 / 8.0);
    let max_size = initial_size * (3.0 + plume_height as f32 / 8.0);
    q.size = min_size;
    q.behaviour = Behaviour::GeyserPlume {
        start_y: at[1],
        max_y: at[1] + f64::from(plume_height) - 1.0,
        propulsion,
        spray,
        min_size,
        max_size,
        done: false,
    };
    q.set = set;
    Some(q)
}

pub(super) fn rising(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    // RisingParticle.
    let mut q = Particle::moving(r, ty, p, v);
    q.friction = 0.96;
    for i in 0..3 {
        q.velocity[i] = q.velocity[i] * f64::from(0.01f32) + v[i];
    }
    for i in 0..3 {
        q.position[i] += f64::from((r.next_float() - r.next_float()) * 0.05);
    }
    // RisingParticle moves x/y/z but not the bounding box.
    q.previous = p;
    q.lifetime = (8.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32 + 4;
    if matches!(ty, T::Soul | T::SculkSoul) {
        q.scale(1.5);
        q.behaviour = Behaviour::Animated;
        q.set = set;
        if ty == T::SculkSoul {
            q.light = Light::Block15;
        }
    } else {
        q.free_move = true;
        q.size_curve = Size::Flame;
        q.light = Light::AgeEmission;
        if ty == T::SmallFlame {
            q.scale(0.5);
        }
    }
    q
}

pub(super) fn poof(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    if ty != T::Snowflake {
        q.gravity = -0.1;
        q.friction = 0.9;
    } else {
        q.gravity = 0.225;
        q.friction = 1.0;
    }
    for i in 0..3 {
        q.velocity[i] = v[i] + f64::from((r.next_float() * 2.0 - 1.0) * 0.05);
    }
    if ty != T::Snowflake {
        let col = r.next_float() * 0.3 + 0.7;
        q.set_color(col, col, col);
        q.size = 0.1 * (r.next_float() * r.next_float() * 6.0 + 1.0);
    } else {
        q.size = 0.1 * (r.next_float() * r.next_float() + 1.0);
    }
    q.lifetime = (16.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32 + 2;
    q.behaviour = if ty == T::Snowflake {
        Behaviour::Snowflake
    } else {
        Behaviour::Animated
    };
    // SpitParticle: ExplodeParticle falling at gravity 0.5.
    if ty == T::Spit {
        q.gravity = 0.5;
    }
    if ty == T::Snowflake {
        q.set_color(0.923, 0.964, 0.999);
    }
    q.set = set;
    q
}

pub(super) fn campfire(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.scale(3.0);
    q.set_size(0.25, 0.25);
    q.lifetime = r.next_int_bound(50).unwrap_or(0)
        + if ty == T::CampfireSignalSmoke {
            280
        } else {
            80
        };
    q.gravity = 3.0e-6;
    q.velocity = [v[0], v[1] + f64::from(r.next_float() / 500.0), v[2]];
    q.rgba[3] = if ty == T::CampfireSignalSmoke {
        0.95
    } else {
        0.9
    };
    q.behaviour = Behaviour::Campfire;
    q
}

pub(super) fn cloud(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.friction = 0.96;
    for i in 0..3 {
        q.velocity[i] = q.velocity[i] * f64::from(0.1f32) + v[i];
    }
    let col = 1.0 - r.next_float() * 0.3;
    q.set_color(col, col, col);
    q.size *= 1.875;
    let base = (8.0 / (f64::from(r.next_float()) * 0.8 + 0.3)) as i32;
    q.lifetime = ((base as f32 * 2.5).max(1.0)) as i32;
    q.has_physics = false;
    if ty == T::Sneeze {
        q.set_color(0.22, 1.0, 0.53);
        q.rgba[3] = 0.4;
    }
    q.size_curve = Size::GrowIn;
    q.behaviour = Behaviour::Cloud;
    q.set = set;
    q
}

pub(super) fn tick_noxious_gas(
    sprites: &[Vec<u32>],
    p: &mut Particle,
    level: &ParticleLevel,
    fade_start: f32,
) {
    p.base_tick(level);
    sprite_from_age_in(sprites, p);
    if p.age as f32 > fade_start {
        p.rgba[3] = (p.lifetime as f32 - (p.age as f32 - fade_start)) / p.lifetime as f32;
    }
}

pub(super) fn tick_gas_cloud(engine: &mut ParticleEngine, p: &mut Particle, level: &ParticleLevel) {
    p.base_tick(level);
    if p.age % 2 == 0 {
        let source = ParticleLevel::block_at(p.position);
        let spawn = pick_random_particle_spawn_point(&mut engine.level_random, source);
        if crate::potent_sulfur::can_be_reached_by_noxious_gas(level, source, spawn) {
            engine.spawn_noxious_gas_particle(spawn);
        }
    }
}

pub(super) fn tick_eruption(
    engine: &mut ParticleEngine,
    p: &mut Particle,
    level: &ParticleLevel,
    water_blocks: i32,
    aux: [f64; 3],
) {
    p.base_tick(level);
    if p.age % 2 == 0 {
        let base = ParticleOptions::geyser_base(ParticleType::GeyserBase, water_blocks, 1.5);
        for _ in 0..2 {
            engine.add(&base, p.position, aux);
        }
    }
    let plume = ParticleOptions::geyser(ParticleType::GeyserPlume, water_blocks);
    for _ in 0..water_blocks + 2 {
        engine.add(&plume, p.position, aux);
    }
    if p.age % 10 == 0 {
        let poof = ParticleOptions::geyser_base(ParticleType::GeyserPoof, water_blocks, 2.0);
        for _ in 0..20 {
            engine.add(&poof, p.position, aux);
        }
    }
}

pub(super) fn tick_plume(
    sprites: &[Vec<u32>],
    p: &mut Particle,
    level: &ParticleLevel,
    start_y: f64,
    max_y: f64,
    propulsion: f32,
    spray: [f32; 2],
    min_size: f32,
    max_size: f32,
    mut done: bool,
) {
    p.base_tick(level);
    if !done && (p.velocity[1] < 0.0 || p.position[1] > max_y || p.position[1] == p.previous[1]) {
        p.lifetime = p.lifetime.min(p.age + 5);
        p.friction = 0.0;
        done = true;
    }
    let y_progress_linear = ((p.position[1] - start_y) / (max_y - start_y)).clamp(0.0, 1.0);
    let y_progress_exponential = horizon_core::jmath::pow(y_progress_linear, 3.0);
    p.gravity = propulsion * y_progress_exponential as f32 * 0.12;
    p.velocity[0] = y_progress_linear * f64::from(spray[0]);
    p.velocity[2] = y_progress_linear * f64::from(spray[1]);
    sprite_from_age_in(sprites, p);
    p.size = min_size + (y_progress_linear * f64::from(max_size - min_size)) as f32;
    p.behaviour = Behaviour::GeyserPlume {
        start_y,
        max_y,
        propulsion,
        spray,
        min_size,
        max_size,
        done,
    };
}

pub(super) fn tick_campfire(p: &mut Particle, level: &ParticleLevel) {
    p.previous = p.position;
    let age = p.age;
    p.age += 1;
    if age < p.lifetime && p.rgba[3] > 0.0 {
        let r = &mut p.random;
        let dx = r.next_float() / 5000.0 * if r.next_boolean() { 1.0 } else { -1.0 };
        p.velocity[0] += f64::from(dx);
        let dz = r.next_float() / 5000.0 * if r.next_boolean() { 1.0 } else { -1.0 };
        p.velocity[2] += f64::from(dz);
        p.velocity[1] -= f64::from(p.gravity);
        p.move_by(level, p.velocity);
        if p.age >= p.lifetime - 60 && p.rgba[3] > 0.01 {
            p.rgba[3] -= 0.015;
        }
    } else {
        p.removed = true;
    }
}

pub(super) fn tick_cloud(sprites: &[Vec<u32>], p: &mut Particle, level: &ParticleLevel) {
    p.base_tick(level);
    if !p.removed {
        sprite_from_age_in(sprites, p);
        if let Some((player, vy)) = level.player {
            let d2 = (player[0] - p.position[0]).powi(2)
                + (player[1] - p.position[1]).powi(2)
                + (player[2] - p.position[2]).powi(2);
            if d2 < 4.0 && p.position[1] > player[1] {
                let y = p.position[1] + (player[1] - p.position[1]) * 0.2;
                p.velocity[1] += (vy - p.velocity[1]) * 0.2;
                p.set_pos([p.position[0], y, p.position[2]]);
            }
        }
    }
}
