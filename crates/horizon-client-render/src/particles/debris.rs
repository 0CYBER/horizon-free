//! Terrain and item crumbs, freezing particles, falling dust and leaves.
use super::{
    Behaviour, LegacyRandom, Particle, ParticleEngine, ParticleLevel, ParticleOptions,
    ParticleType, RandomSource, Size, Sprite, sprite_from_age_in,
};
use ParticleType as T;

pub(super) fn terrain(
    pr: &mut LegacyRandom,
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
) -> Option<Particle> {
    let ty = o.ty;
    let (sprite, tint) = o.block.clone()?;
    let mut q = Particle::terrain(r, p, v, sprite, tint);
    q.ty = ty;
    if ty == T::BlockCrumble {
        q.velocity = [0.0; 3];
        q.lifetime = pr.next_int_bound(10).unwrap_or(0) + 1;
    } else if ty == T::DustPillar {
        q.velocity = [
            pr.next_gaussian() / 30.0,
            v[1] + pr.next_gaussian() / 2.0,
            pr.next_gaussian() / 30.0,
        ];
        q.lifetime = pr.next_int_bound(20).unwrap_or(0) + 20;
    }
    Some(q)
}

pub(super) fn falling_dust(
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    set: Option<u32>,
) -> Option<Particle> {
    let ty = o.ty;
    let &(_, tint) = o.block.as_ref()?;
    let mut q = Particle::at(r, ty, p);
    q.set_color(
        ((tint >> 16) & 255) as f32 / 255.0,
        ((tint >> 8) & 255) as f32 / 255.0,
        (tint & 255) as f32 / 255.0,
    );
    q.size *= 0.674_999_95;
    let base = (32.0 / (r.next_float() * 0.8 + 0.2)) as i32;
    q.lifetime = ((base as f32 * 0.9) as i32).max(1);
    let rot_speed = (r.next_float() - 0.5) * 0.1;
    q.roll = r.next_float() * std::f32::consts::TAU;
    q.size_curve = Size::GrowIn;
    q.behaviour = Behaviour::FallingDust { rot_speed };
    q.set = set;
    Some(q)
}

pub(super) fn freezing(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    // FreezingParticle calls the moving SingleQuadParticle constructor
    // before replacing the initial velocity. Its random draws still
    // determine the quad size and the particle's subsequent drift.
    let mut q = Particle::moving(r, ty, p, v);
    for (i, scale) in [1.0, 0.25, 1.0].into_iter().enumerate() {
        q.velocity[i] = f64::from((r.next_float() * 2.0 - 1.0) * 0.01 * scale);
    }
    q.gravity = 0.125;
    q.friction = 1.0;
    q.size *= 0.809_999_94;
    let base = (32.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    q.lifetime = ((base as f32 * 0.9) as i32).max(10);
    let rot_speed = (r.next_float() - 0.5) * 0.1;
    q.roll = rot_speed * 5.0;
    q.sprite = engine.sprite_from_set_index(set);
    q.behaviour = Behaviour::Freezing {
        rot_speed,
        landed: false,
    };
    // FreezingParticle.Provider picks one sprite at birth (`sprites.get(random)`) and keeps it: no
    // set, so the age-based pick doesn't replace it.
    q
}

pub(super) fn leaves(r: &mut LegacyRandom, o: &ParticleOptions, p: [f64; 3]) -> Particle {
    let ty = o.ty;
    let (fall, side, swirl, flow, scale, start) = if ty == T::CherryLeaves {
        (0.25f32, 2.0f32, false, true, 1.0f32, 0.0f32)
    } else {
        (0.07, 10.0, true, false, 2.0, 0.021)
    };
    let mut q = Particle::at(r, ty, p);
    let rot_speed = (if r.next_boolean() { -30.0f32 } else { 30.0 }).to_radians();
    let spin = (if r.next_boolean() { -5.0f32 } else { 5.0 }).to_radians();
    q.lifetime = 300;
    q.gravity = fall * 1.2 * 0.0025;
    let s = scale * if r.next_boolean() { 0.05 } else { 0.075 };
    q.size = s;
    q.set_size(s, s);
    q.friction = 1.0;
    q.velocity[1] = -f64::from(start);
    let pr = r.next_float();
    let flow_scale = [
        f64::from(pr * 60.0).to_radians().cos() * f64::from(side),
        f64::from(pr * 60.0).to_radians().sin() * f64::from(side),
    ];
    let swirl_period = f64::from(1000.0 + pr * 3000.0).to_radians();
    if ty == T::TintedLeaves {
        q.set_color(o.color[0], o.color[1], o.color[2]);
    }
    q.behaviour = Behaviour::Leaves {
        rot_speed,
        spin,
        wind: side,
        swirl,
        flow,
        flow_scale,
        swirl_period,
    };
    q
}

// BreakingItemParticle: a crumb of the item's sprite.
pub(super) fn item(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let ty = o.ty;
    let sprite = if ty == T::SulfurCubeGoo {
        set.map_or(Sprite::Index(u32::MAX), |s| {
            Sprite::Index(engine.set_sprites[s as usize][0])
        })
    } else {
        // ItemStackRenderState.pickParticleMaterial.
        let layers: &[String] = match ty {
            T::Item => o.item.as_deref().unwrap_or(&[]),
            _ => engine.item_sprites.get(&ty).map_or(&[], Vec::as_slice),
        };
        if layers.is_empty() {
            Sprite::Index(u32::MAX)
        } else {
            let i = engine
                .random
                .next_int_bound(layers.len() as i32)
                .unwrap_or(0);
            Sprite::Named(layers[i as usize].clone())
        }
    };
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.sprite = sprite;
    q.gravity = 1.0;
    q.size /= 2.0;
    let uo = r.next_float() * 3.0;
    let vo = r.next_float() * 3.0;
    q.uv = [(uo + 1.0) / 4.0, vo / 4.0, uo / 4.0, (vo + 1.0) / 4.0];
    // A supplied RGB tint multiplies the crumb's colour, like the
    // coloured providers' `o.color`; the default white leaves
    // ordinary crumbs unchanged, and a colour outside `0.0..=1.0`
    // (NaN included) is not applied at all.
    if o.color[..3].iter().all(|c| (0.0..=1.0).contains(c)) {
        for i in 0..3 {
            q.rgba[i] *= o.color[i];
        }
    }
    if ty == T::Item {
        for i in 0..3 {
            q.velocity[i] = q.velocity[i] * f64::from(0.1f32) + v[i];
        }
    }
    q
}

// BlockMarker: the block's particle sprite, half a block wide, 80 ticks.
pub(super) fn block_marker(
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
) -> Option<Particle> {
    let ty = o.ty;
    let (sprite, _) = o.block.clone()?;
    let mut q = Particle::at(r, ty, p);
    q.sprite = Sprite::Named(sprite);
    q.gravity = 0.0;
    q.lifetime = 80;
    q.has_physics = false;
    q.size = 0.5;
    Some(q)
}

pub(super) fn tick_leaves(
    p: &mut Particle,
    level: &ParticleLevel,
    mut rot_speed: f32,
    spin: f32,
    wind: f32,
    swirl: bool,
    flow: bool,
    flow_scale: [f64; 2],
    swirl_period: f64,
) {
    p.previous = p.position;
    let lifetime = p.lifetime;
    p.lifetime -= 1;
    if lifetime <= 0 {
        p.removed = true;
    }
    if !p.removed {
        let alive = (300 - p.lifetime) as f32;
        let relative = (alive / 300.0).min(1.0);
        let (mut xa, mut za) = (0.0f64, 0.0f64);
        if flow {
            let factor = f64::from(relative).powf(1.25);
            xa += flow_scale[0] * factor;
            za += flow_scale[1] * factor;
        }
        if swirl {
            let rel = f64::from(relative);
            let (sin, cos) = (rel * swirl_period).sin_cos();
            xa += rel * cos * f64::from(wind);
            za += rel * sin * f64::from(wind);
        }
        p.velocity[0] += xa * f64::from(0.0025f32);
        p.velocity[2] += za * f64::from(0.0025f32);
        p.velocity[1] -= f64::from(p.gravity);
        rot_speed += spin / 20.0;
        p.o_roll = p.roll;
        p.roll += rot_speed / 20.0;
        p.move_by(level, p.velocity);
        if p.on_ground || p.lifetime < 299 && (p.velocity[0] == 0.0 || p.velocity[2] == 0.0) {
            p.removed = true;
        }
        if !p.removed {
            let f = f64::from(p.friction);
            for c in &mut p.velocity {
                *c *= f;
            }
            // FallingParticle.tick increments age at the end (26.4).
            p.age += 1;
        }
    }
    p.behaviour = Behaviour::Leaves {
        rot_speed,
        spin,
        wind,
        swirl,
        flow,
        flow_scale,
        swirl_period,
    };
}

fn fall(p: &mut Particle, level: &ParticleLevel) {
    p.move_by(level, p.velocity);
    p.velocity[1] -= f64::from(0.003f32);
    p.velocity[1] = p.velocity[1].max(f64::from(-0.14f32));
}

pub(super) fn tick_falling_dust(
    sprites: &[Vec<u32>],
    p: &mut Particle,
    level: &ParticleLevel,
    rot_speed: f32,
) {
    if !p.tick_age() {
        return;
    }
    sprite_from_age_in(sprites, p);
    p.o_roll = p.roll;
    p.roll += std::f32::consts::PI * rot_speed * 2.0;
    if p.on_ground {
        p.o_roll = 0.0;
        p.roll = 0.0;
    }
    fall(p, level);
}

pub(super) fn tick_freezing(
    p: &mut Particle,
    level: &ParticleLevel,
    mut landed: bool,
    rot_speed: f32,
) {
    if !p.tick_age() {
        return;
    }
    p.o_roll = p.roll;
    p.roll += std::f32::consts::PI * rot_speed * 2.0 * ((f64::from(p.age) / -8.0).exp() as f32);
    if p.on_ground && !landed {
        p.lifetime = p.age + 20;
        landed = true;
    }
    fall(p, level);
    p.behaviour = Behaviour::Freezing { rot_speed, landed };
}
