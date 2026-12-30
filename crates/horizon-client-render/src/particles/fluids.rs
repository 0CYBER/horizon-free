//! Drips, splashes, bubbles and currents.
use super::{
    Behaviour, DripStage, Fluid, LegacyRandom, Light, Particle, ParticleEngine, ParticleLevel,
    ParticleOptions, ParticleType, RandomSource, Size, Sprite, sprite_from_age_in,
};
use ParticleType as T;

pub(super) fn lava(r: &mut LegacyRandom, ty: ParticleType, p: [f64; 3]) -> Particle {
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.gravity = 0.75;
    q.friction = 0.999;
    q.velocity[0] *= f64::from(0.8f32);
    q.velocity[1] *= f64::from(0.8f32);
    q.velocity[2] *= f64::from(0.8f32);
    q.velocity[1] = f64::from(r.next_float() * 0.4 + 0.05);
    q.size *= r.next_float() * 2.0 + 0.2;
    q.lifetime = (16.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    q.size_curve = Size::Lava;
    q.light = Light::Block15;
    q.behaviour = Behaviour::Lava;
    q
}

pub(super) fn drip(
    engine: &mut ParticleEngine,
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    set: Option<u32>,
) -> Particle {
    // The provider picks the sprite first (`sprite.get(random)`).
    let sprite = engine.sprite_from_set_index(set);
    let mut q = Particle::at(r, ty, p);
    q.sprite = sprite;
    q.set_size(0.01, 0.01);
    q.gravity = 0.06;
    let water = [0.2, 0.3, 1.0];
    let lava = [1.0, 0.285_714_3, 0.083_333_336];
    let tear = [0.511_718_75, 0.031_25, 0.890_625];
    let (fluid, stage, next, color, sound) = match ty {
        T::DrippingWater => (
            Fluid::Water,
            DripStage::Hang,
            Some(T::FallingWater),
            Some(water),
            None,
        ),
        T::FallingWater => (
            Fluid::Water,
            DripStage::FallAndLand,
            Some(T::Splash),
            Some(water),
            None,
        ),
        T::DrippingLava => (
            Fluid::Lava,
            DripStage::CoolingHang,
            Some(T::FallingLava),
            None,
            None,
        ),
        T::FallingLava => (
            Fluid::Lava,
            DripStage::FallAndLand,
            Some(T::LandingLava),
            Some(lava),
            None,
        ),
        T::LandingLava => (Fluid::Lava, DripStage::Land, None, Some(lava), None),
        T::DrippingHoney => (
            Fluid::None,
            DripStage::Hang,
            Some(T::FallingHoney),
            Some([0.622, 0.508, 0.082]),
            None,
        ),
        T::FallingHoney => (
            Fluid::None,
            DripStage::FallAndLand,
            Some(T::LandingHoney),
            Some([0.582, 0.448, 0.082]),
            Some("minecraft:block.beehive.drip"),
        ),
        T::LandingHoney => (
            Fluid::None,
            DripStage::Land,
            None,
            Some([0.522, 0.408, 0.082]),
            None,
        ),
        T::FallingNectar => (
            Fluid::None,
            DripStage::Fall,
            None,
            Some([0.92, 0.782, 0.72]),
            None,
        ),
        T::FallingSporeBlossom => (
            Fluid::None,
            DripStage::Fall,
            None,
            Some([0.32, 0.5, 0.22]),
            None,
        ),
        T::DrippingObsidianTear => (
            Fluid::None,
            DripStage::Hang,
            Some(T::FallingObsidianTear),
            Some(tear),
            None,
        ),
        T::FallingObsidianTear => (
            Fluid::None,
            DripStage::FallAndLand,
            Some(T::LandingObsidianTear),
            Some(tear),
            None,
        ),
        T::LandingObsidianTear => (Fluid::None, DripStage::Land, None, Some(tear), None),
        T::DrippingDripstoneWater => (
            Fluid::Water,
            DripStage::Hang,
            Some(T::FallingDripstoneWater),
            Some(water),
            None,
        ),
        T::FallingDripstoneWater => (
            Fluid::Water,
            DripStage::FallAndLand,
            Some(T::Splash),
            Some(water),
            Some("minecraft:block.pointed_dripstone.drip_water"),
        ),
        T::DrippingDripstoneLava => (
            Fluid::Lava,
            DripStage::CoolingHang,
            Some(T::FallingDripstoneLava),
            None,
            None,
        ),
        _ => (
            Fluid::Lava,
            DripStage::FallAndLand,
            Some(T::LandingLava),
            Some(lava),
            Some("minecraft:block.pointed_dripstone.drip_lava"),
        ),
    };
    match stage {
        DripStage::Hang | DripStage::CoolingHang => {
            q.gravity *= 0.02;
            q.lifetime = 40;
        }
        DripStage::FallAndLand => {
            q.lifetime = (64.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32
        }
        DripStage::Land => q.lifetime = (16.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32,
        DripStage::Fall => {}
    }
    match ty {
        T::FallingHoney | T::FallingObsidianTear => q.gravity = 0.01,
        T::DrippingHoney | T::DrippingObsidianTear => {
            q.gravity *= 0.01;
            q.lifetime = 100;
        }
        // Lifetimes the providers draw from their own random.
        T::LandingHoney => {
            q.lifetime = (128.0 / (f64::from(engine.random.next_float()) * 0.8 + 0.2)) as i32
        }
        T::LandingObsidianTear => {
            q.lifetime = (28.0 / (f64::from(engine.random.next_float()) * 0.8 + 0.2)) as i32
        }
        T::FallingNectar => {
            q.lifetime = (16.0 / (f64::from(engine.random.next_float()) * 0.8 + 0.2)) as i32;
            q.gravity = 0.007;
        }
        T::FallingSporeBlossom => {
            q.lifetime = (64.0 / (r.next_float() * (0.9 - 0.1) + 0.1)) as i32;
            q.gravity = 0.005;
        }
        _ => {}
    }
    // Since 26.4 the lava providers set `isGlowing`, like the tears.
    if fluid == Fluid::Lava
        || matches!(
            ty,
            T::DrippingObsidianTear | T::FallingObsidianTear | T::LandingObsidianTear
        )
    {
        q.light = Light::Block15;
    }
    if let Some(c) = color {
        q.set_color(c[0], c[1], c[2]);
    }
    q.behaviour = Behaviour::Drip {
        fluid,
        stage,
        next,
        sound,
    };
    q
}

pub(super) fn water_drop(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
) -> Particle {
    // WaterDropParticle.
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.velocity[0] *= f64::from(0.3f32);
    q.velocity[1] = f64::from(r.next_float() * 0.2 + 0.1);
    q.velocity[2] *= f64::from(0.3f32);
    q.set_size(0.01, 0.01);
    q.gravity = 0.06;
    q.lifetime = (8.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    if ty == T::Splash {
        q.gravity = 0.04;
        if v[1] == 0.0 && (v[0] != 0.0 || v[2] != 0.0) {
            q.velocity = [v[0], 0.1, v[2]];
        }
    }
    q.behaviour = Behaviour::WaterDrop;
    q
}

pub(super) fn bubble(
    r: &mut LegacyRandom,
    o: &ParticleOptions,
    p: [f64; 3],
    v: [f64; 3],
) -> Particle {
    let ty = o.ty;
    let mut q = Particle::at(r, ty, p);
    q.set_size(0.02, 0.02);
    q.size *= r.next_float() * 0.6 + 0.2;
    for i in 0..3 {
        q.velocity[i] = v[i] * f64::from(0.2f32) + f64::from((r.next_float() * 2.0 - 1.0) * 0.02);
    }
    if ty == T::Bubble {
        q.lifetime = (8.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
        q.behaviour = Behaviour::Bubble;
    } else {
        q.gravity = -0.125;
        q.friction = 0.85;
        q.lifetime = (40.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
        q.behaviour = Behaviour::BubbleColumnUp {
            pop_chance: o.scale,
        };
    }
    q
}

pub(super) fn sulfur_bubble(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.gravity = -0.04;
    q.friction = 0.85;
    q.set_size(0.02, 0.02);
    q.velocity[0] = v[0] * f64::from(0.2f32) + f64::from((r.next_float() * 2.0 - 1.0) * 0.02);
    // The provider passes `yAux` as `za`, so the Z speed comes from Y.
    q.velocity[2] = v[1] * f64::from(0.2f32) + f64::from((r.next_float() * 2.0 - 1.0) * 0.02);
    let size_start = 0.02 + 0.02 * r.next_float();
    q.size = size_start;
    q.lifetime = i32::MAX;
    q.behaviour = Behaviour::SulfurBubble {
        y_start: p[1],
        y_end: p[1] + 4.0 - 1.0,
        size_start,
        y_prev: p[1],
    };
    q
}

pub(super) fn bubble_pop(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::at(r, ty, p);
    q.lifetime = 4;
    q.gravity = 0.008;
    q.velocity = v;
    q.behaviour = Behaviour::BubblePop;
    q.set = set;
    q
}

pub(super) fn current_down(r: &mut LegacyRandom, o: &ParticleOptions, p: [f64; 3]) -> Particle {
    let ty = o.ty;
    let mut q = Particle::at(r, ty, p);
    q.lifetime = (r.next_float() * 60.0) as i32 + 30;
    q.has_physics = false;
    q.velocity = [0.0, -0.05, 0.0];
    q.set_size(0.02, 0.02);
    q.size *= r.next_float() * 0.6 + 0.2;
    q.gravity = 0.002;
    q.behaviour = Behaviour::CurrentDown {
        angle: 0.0,
        radius: o.scale,
    };
    q
}

// WakeParticle.
pub(super) fn wake(
    r: &mut LegacyRandom,
    ty: ParticleType,
    p: [f64; 3],
    v: [f64; 3],
    set: Option<u32>,
) -> Particle {
    let mut q = Particle::moving(r, ty, p, [0.0; 3]);
    q.velocity[0] *= f64::from(0.3f32);
    q.velocity[1] = f64::from(r.next_float() * 0.2 + 0.1);
    q.velocity[2] *= f64::from(0.3f32);
    q.set_size(0.01, 0.01);
    q.lifetime = (8.0 / (f64::from(r.next_float()) * 0.8 + 0.2)) as i32;
    q.gravity = 0.0;
    q.velocity = v;
    q.behaviour = Behaviour::Wake;
    q.set = set;
    q
}

pub(super) fn tick_lava(engine: &mut ParticleEngine, p: &mut Particle, level: &ParticleLevel) {
    p.base_tick(level);
    if !p.removed && p.random.next_float() > p.age as f32 / p.lifetime as f32 {
        engine.add(
            &ParticleOptions::simple(ParticleType::Smoke),
            p.position,
            p.velocity,
        );
    }
}

pub(super) fn tick_drip(
    engine: &mut ParticleEngine,
    p: &mut Particle,
    level: &ParticleLevel,
    fluid: Fluid,
    stage: DripStage,
    next: Option<ParticleType>,
    sound: Option<&'static str>,
) {
    p.previous = p.position;
    // preMoveUpdate
    if stage == DripStage::CoolingHang {
        p.rgba[0] = 1.0;
        p.rgba[1] = 16.0 / (40 - p.lifetime + 16) as f32;
        p.rgba[2] = 4.0 / (40 - p.lifetime + 8) as f32;
    }
    let lifetime = p.lifetime;
    p.lifetime -= 1;
    if lifetime <= 0 {
        p.removed = true;
        if matches!(stage, DripStage::Hang | DripStage::CoolingHang)
            && let Some(next) = next
        {
            engine.add(&ParticleOptions::simple(next), p.position, p.velocity);
        }
    }
    if p.removed {
        return;
    }
    p.velocity[1] -= f64::from(p.gravity);
    p.move_by(level, p.velocity);
    // postMoveUpdate
    match stage {
        DripStage::Hang | DripStage::CoolingHang => {
            for c in &mut p.velocity {
                *c *= 0.02;
            }
        }
        DripStage::Fall if p.on_ground => p.removed = true,
        DripStage::FallAndLand if p.on_ground => {
            p.removed = true;
            if let Some(next) = next {
                engine.add(&ParticleOptions::simple(next), p.position, [0.0; 3]);
            }
            if let Some(sound) = sound {
                let volume = p.random.next_float() * 0.7 + 0.3;
                engine.sounds.push((sound, p.position, volume, 1.0, false));
            }
        }
        _ => {}
    }
    if p.removed {
        return;
    }
    for c in &mut p.velocity {
        *c *= f64::from(0.98f32);
    }
    if fluid != Fluid::None {
        let b = ParticleLevel::block_at(p.position);
        let (f, height) = level.fluid(b);
        if f == fluid && p.position[1] < f64::from(b[1]) + height {
            p.removed = true;
        }
    }
}

pub(super) fn tick_water_drop(p: &mut Particle, level: &ParticleLevel) {
    if !p.tick_countdown() {
        return;
    }
    p.velocity[1] -= f64::from(p.gravity);
    p.move_by(level, p.velocity);
    for c in &mut p.velocity {
        *c *= f64::from(0.98f32);
    }
    if p.on_ground {
        p.removed |= p.random.next_float() < 0.5;
        p.velocity[0] *= f64::from(0.7f32);
        p.velocity[2] *= f64::from(0.7f32);
    }
    let b = ParticleLevel::block_at(p.position);
    let state = level.block(b[0], b[1], b[2]);
    if state != level.world.air {
        let top = level.collision_top_of(
            state,
            p.position[0] - f64::from(b[0]),
            p.position[2] - f64::from(b[2]),
        );
        let offset = if top >= 1.0 {
            top
        } else {
            top.max(level.fluid_of(state, b).1)
        };
        if offset > 0.0 && p.position[1] < f64::from(b[1]) + offset {
            p.removed = true;
        }
    }
}

pub(super) fn tick_bubble(p: &mut Particle, level: &ParticleLevel) {
    if !p.tick_countdown() {
        return;
    }
    p.velocity[1] += 0.002;
    p.move_by(level, p.velocity);
    for c in &mut p.velocity {
        *c *= f64::from(0.85f32);
    }
    if level.fluid_kind(ParticleLevel::block_at(p.position)) != Fluid::Water {
        p.removed = true;
    }
}

pub(super) fn tick_sulfur_bubble(
    p: &mut Particle,
    level: &ParticleLevel,
    y_start: f64,
    y_end: f64,
    size_start: f32,
    y_prev: f64,
) {
    p.base_tick(level);
    let (fluid, source) = level.fluid_source(ParticleLevel::block_at(p.position));
    if !(fluid == Fluid::Water && source) || p.position[1] >= y_end || p.position[1] <= y_prev {
        p.removed = true;
    }
    // randomHorizontalWiggling, then a second, horizontal move.
    let wiggle = |r: &mut LegacyRandom| {
        let f = r.next_float() * 0.003;
        f64::from(if r.next_boolean() { f } else { -f }) * 0.5
    };
    p.velocity[0] += wiggle(&mut p.random);
    p.velocity[2] += wiggle(&mut p.random);
    p.move_by(level, [p.velocity[0], 0.0, p.velocity[2]]);
    let progress = ((p.position[1] - y_start) / (y_end - y_start)) as f32;
    p.size = size_start + progress * (0.15 - size_start);
    p.behaviour = Behaviour::SulfurBubble {
        y_start,
        y_end,
        size_start,
        y_prev: p.position[1],
    };
}

pub(super) fn tick_bubble_column(
    engine: &mut ParticleEngine,
    p: &mut Particle,
    level: &ParticleLevel,
    pop_chance: f32,
) {
    p.base_tick(level);
    if !p.removed && level.fluid_kind(ParticleLevel::block_at(p.position)) != Fluid::Water {
        p.removed = true;
        if engine.level_random.next_float() < pop_chance {
            engine.add_with(
                &ParticleOptions::simple(ParticleType::BubblePop),
                p.position,
                [0.0; 3],
                false,
                true,
            );
            engine.sounds.push((
                "minecraft:block.bubble_column.bubble_pop",
                p.position,
                1.0,
                1.0,
                false,
            ));
        }
    }
}

pub(super) fn tick_bubble_pop(sprites: &[Vec<u32>], p: &mut Particle, level: &ParticleLevel) {
    if !p.tick_age() {
        return;
    }
    p.velocity[1] -= f64::from(p.gravity);
    p.move_by(level, p.velocity);
    sprite_from_age_in(sprites, p);
}

pub(super) fn tick_current_down(p: &mut Particle, level: &ParticleLevel, angle: f32, radius: f32) {
    if !p.tick_age() {
        return;
    }
    p.velocity[0] += f64::from(radius * angle.cos());
    p.velocity[2] += f64::from(radius * angle.sin());
    p.velocity[0] *= 0.07;
    p.velocity[2] *= 0.07;
    p.move_by(level, p.velocity);
    if level.fluid_kind(ParticleLevel::block_at(p.position)) != Fluid::Water || p.on_ground {
        p.removed = true;
    }
    p.behaviour = Behaviour::CurrentDown {
        angle: angle + 0.08,
        radius,
    };
}

pub(super) fn tick_wake(sprites: &[Vec<u32>], p: &mut Particle, level: &ParticleLevel) {
    p.previous = p.position;
    let life = 60 - p.lifetime;
    let lifetime = p.lifetime;
    p.lifetime -= 1;
    if lifetime <= 0 {
        p.removed = true;
        return;
    }
    p.velocity[1] -= f64::from(p.gravity);
    p.move_by(level, p.velocity);
    for c in &mut p.velocity {
        *c *= f64::from(0.98f32);
    }
    let size = life as f32 * 0.001;
    p.set_size(size, size);
    // SpriteSet.get(life % 4, 4).
    if let Some(set) = p.set {
        let sprites = &sprites[set as usize];
        let index = (life % 4) as usize * (sprites.len() - 1) / 4;
        p.sprite = Sprite::Index(sprites[index]);
    }
}
