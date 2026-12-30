//! Client particle engine (`ParticleEngine`, `Particle`, `SingleQuadParticle`)
//! and the vanilla particle types players see most: block crumbs, smoke,
//! flames, lava pops, drips, splashes and rain, bubbles, portal and enchant
//! glyphs, crits, hearts, villager particles, explosions, campfire smoke,
//! notes, redstone dust, totem, end rod, biome ash and spores, falling leaves,
//! spells and dragon breath. Constructors, ticks, sizes, colours and light
//! follow the vanilla classes; sprite sets come from `particles/*.json`.
use crate::{
    blocks::{BlockFacts, Fluid},
    fast_hash::FxHashMap,
    gfx::{ParticleQuad, ParticleQuads},
    hud::Rect,
    mesher::Vertex,
    world::World,
};
use glam::{DVec3, Quat, Vec3 as FVec3};
use horizon_assets::resource_source::ResourceSource;
use horizon_core::{
    geometry::{Aabb, Axis, Vec3, trig},
    random::{LegacyRandom, RandomSource},
};
use horizon_world::block_collision::BlockCollisionRegistry;
mod options;
use mod_api::{ParticleBlend, ParticleProvider};
pub use options::ParticleOptions;
use std::{
    array,
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

pub use horizon_client_core::particle_type::ParticleType;
pub use horizon_items::firework::{DYE_FIREWORK_COLORS, FireworkExplosion, FireworkShape};
mod atmosphere;
mod bursts;
mod collide;
mod debris;
mod effects;
mod explosions;
mod fluids;
pub use explosions::ExplosionParticle;
mod groups;
pub mod hooks;
mod mod_behaviour;
mod motion;
mod native;
mod spawn;
pub use groups::register_particle_groups;
use mod_behaviour::{ModBehaviour, mod_curve};
pub use native::{ParticleController, ParticleUpdate, register_particle_providers};
use spawn::next_double_between;
pub mod polytone;
mod polytone_gpu;
mod polytone_model;
mod simple;
use simple::{PARALLEL_MIN, parallel_threads, sprite_from_age_in, tick_simple};

#[derive(Clone, Debug)]
enum Sprite {
    /// Index into the engine's sprite table.
    Index(u32),
    /// An atlas sprite by name (block textures for terrain particles).
    Named(String),
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    Fixed,
    /// `quadSize * clamp((age + a) / lifetime * 32, 0, 1)`.
    GrowIn,
    Flame,
    Lava,
    Portal,
    ReversePortal,
    /// `ShriekParticle.getQuadSize`.
    Shriek,
    /// `FireworkParticles.OverlayParticle.getQuadSize`: a sine pulse.
    Flash,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Light {
    World,
    FullBright,
    /// `LightCoordsUtil.withBlock(light, 15)`.
    Block15,
    /// `addSmoothBlockEmission` with the age fraction.
    AgeEmission,
    /// `addSmoothBlockEmission` with the age fraction to the fourth power.
    AgeEmission4,
    /// `FireflyParticle.getLightCoords`: block light fading in and out, no sky.
    Firefly,
    /// A Polytone particle's `light_level`: block light at least this level.
    MinBlock(u8),
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Behaviour {
    Base,
    Controlled {
        translucent: bool,
    },
    Mod {
        size: [f32; 2],
        alpha: [f32; 2],
    },
    /// BaseAshSmokeParticle / Explode / Dust / Snowflake / EmissiveRising: base tick, sprite from age.
    Animated,
    Lava,
    Drip {
        fluid: Fluid,
        stage: DripStage,
        next: Option<ParticleType>,
        sound: Option<&'static str>,
    },
    WaterDrop,
    Bubble,
    /// `SulfurBubbleParticle`: rises three blocks through still water,
    /// growing to 0.15.
    SulfurBubble {
        y_start: f64,
        y_end: f64,
        size_start: f32,
        y_prev: f64,
    },
    /// `NoxiousGasParticle`: fades out from `fade_start` ticks of age.
    NoxiousGas {
        fade_start: f32,
    },
    /// `NoxiousGasCloudParticle`: every second tick, a gas particle where the
    /// gas reaches.
    NoxiousGasCloud,
    /// `GeyserEruptionParticle`: the base puffs, the plume and the poofs of
    /// one eruption; `aux` is the speed its provider was given.
    GeyserEruption {
        water_blocks: i32,
        aux: [f64; 3],
    },
    /// `GeyserPlumeParticle`: shoots up `plumeHeight` blocks, then falls back.
    GeyserPlume {
        start_y: f64,
        max_y: f64,
        propulsion: f32,
        spray: [f32; 2],
        min_size: f32,
        max_size: f32,
        done: bool,
    },
    BubblePop,
    BubbleColumnUp {
        pop_chance: f32,
    },
    CurrentDown {
        angle: f32,
        radius: f32,
    },
    SuspendedTown,
    Portal {
        start: [f64; 3],
    },
    ReversePortal,
    FlyTowards {
        start: [f64; 3],
        alpha: [f32; 4],
    },
    Crit,
    HugeExplosion,
    ExplosionSeed,
    /// `GustSeedParticle`: three gusts around it every `delay + 1` ticks.
    GustSeed {
        scale: f64,
        delay: i32,
    },
    Campfire,
    SimpleAnimated {
        fade: Option<[f32; 3]>,
    },
    /// FireworkParticles.SparkParticle.
    Spark {
        fade: Option<[f32; 3]>,
        trail: bool,
        twinkle: bool,
    },
    Spell {
        original_alpha: f32,
    },
    Cloud,
    Snowflake,
    /// `FreezingParticle`: a snowflake that spins as it falls, then lies on
    /// the ground for 20 ticks.
    Freezing {
        rot_speed: f32,
        landed: bool,
    },
    Leaves {
        rot_speed: f32,
        spin: f32,
        wind: f32,
        swirl: bool,
        flow: bool,
        flow_scale: [f64; 2],
        swirl_period: f64,
    },
    FallingDust {
        rot_speed: f32,
    },
    DragonBreath {
        hit_ground: bool,
    },
    /// `ShriekParticle`: waits `delay` ticks, then rises.
    Shriek {
        delay: i32,
    },
    /// `VibrationSignalParticle`: flies to a listener.
    Vibration {
        dest: [f64; 3],
        rot: f32,
        rot_o: f32,
        pitch: f32,
        pitch_o: f32,
    },
    /// `DustColorTransitionParticle`: from one colour to the other.
    Transition {
        from: [f32; 3],
        to: [f32; 3],
    },
    /// `TrailParticle`: eases towards its target over its lifetime.
    Trail {
        target: [f64; 3],
    },
    /// `SquidInkParticle`: `SimpleAnimatedParticle`, sinking through air.
    SquidInk,
    /// `FireflyParticle`: wanders, fading in and out, gone inside blocks.
    Firefly,
    /// `WakeParticle` (fishing): grows and cycles four sprites.
    Wake,
    /// `DustPlumeParticle`: gravity and friction decay every tick.
    DustPlume,
    /// `FlyStraightTowardsParticle`: from its start along its motion back to
    /// the start, the colour moving from one to the other.
    FlyStraight {
        start: [f64; 3],
        colors: [u32; 2],
    },
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum DripStage {
    Hang,
    CoolingHang,
    Fall,
    FallAndLand,
    Land,
}

/// A native mod's sprite set: its handle in `set_sprites`, the behaviour its JSON declares,
/// the provider that moves its particles, if a mod registered one, and the render group they
/// draw in, if a mod listed the type in one. Resolved at load, so a spawn, a tick and a draw
/// never look a provider or a group up by name.
#[derive(Clone)]
struct ModSet {
    set: u32,
    behaviour: Option<ModBehaviour>,
    provider: Option<Arc<dyn ParticleProvider>>,
    /// The handle of the registered group (`groups::registered`), none for the built-in one.
    group: Option<u32>,
}

/// One live particle (`Particle` + `SingleQuadParticle` state).
#[derive(Clone, Debug)]
pub struct Particle {
    pub ty: ParticleType,
    pub position: [f64; 3],
    pub previous: [f64; 3],
    pub velocity: [f64; 3],
    bb: Aabb,
    bb_width: f32,
    bb_height: f32,
    pub on_ground: bool,
    has_physics: bool,
    /// Particles that move without collision (`move` overridden).
    free_move: bool,
    stopped_by_collision: bool,
    removed: bool,
    pub age: i32,
    pub lifetime: i32,
    pub gravity: f32,
    friction: f32,
    speed_up_when_y_blocked: bool,
    /// `quadSize`.
    pub size: f32,
    pub rgba: [f32; 4],
    roll: f32,
    o_roll: f32,
    sprite: Sprite,
    /// Age-driven sprite set (`setSpriteFromAge`).
    set: Option<u32>,
    /// A mod particle's `loop` animation: ticks per sprite, 0 for none.
    frame_ticks: u16,
    /// Sub-rectangle of the sprite (u0, v0, u1, v1) in 0..1.
    pub uv: [f32; 4],
    size_curve: Size,
    light: Light,
    behaviour: Behaviour,
    no_render: bool,
    /// Ticked once when created (`CritParticle` constructor).
    pre_tick: bool,
    /// A Polytone particle with physics, which joins only where its box is clear of blocks.
    spawn_check: bool,
    /// `Particle.random`: the particle's own generator (`RandomSource.create()`).
    random: LegacyRandom,
    controller: Option<Box<dyn native::Controller>>,
    /// A resource pack's Polytone custom particle type, for its `limit` and `exclusion_radius`.
    polytone_type: Option<std::sync::Arc<str>>,
    /// A Polytone model particle's faces, drawn instead of its sprite quad.
    model: Option<std::sync::Arc<polytone_model::ParticleModel>>,
    /// How a Polytone custom particle's quad turns (`rotation_mode`).
    orientation: polytone_gpu::Orientation,
    /// Blended additively (a Polytone `additive_translucent` particle).
    additive: bool,
    /// The registered render group this particle belongs to, none for the built-in group.
    group: Option<u32>,
}
fn aabb_at(p: [f64; 3], w: f32, h: f32) -> Aabb {
    let w = f64::from(w) / 2.0;
    Aabb::new(
        Vec3::new(p[0] - w, p[1], p[2] - w),
        Vec3::new(p[0] + w, p[1] + f64::from(h), p[2] + w),
    )
}
/// ClientLevel.addBreakingParticles placement, using local outline boxes.
pub fn breaking_position(
    random: &mut impl RandomSource,
    pos: [i32; 3],
    face: [i32; 3],
    boxes: &[[f64; 6]],
) -> Option<[f64; 3]> {
    let mut bounds = *boxes.first()?;
    for b in &boxes[1..] {
        for i in 0..3 {
            bounds[i] = bounds[i].min(b[i]);
            bounds[i + 3] = bounds[i + 3].max(b[i + 3]);
        }
    }
    // Vanilla consumes all three doubles before replacing the hit-face coordinate.
    let mut p = array::from_fn(|i| {
        f64::from(pos[i])
            + random.next_double() * (bounds[i + 3] - bounds[i] - f64::from(0.2f32))
            + f64::from(0.1f32)
            + bounds[i]
    });
    for i in 0..3 {
        match face[i] {
            -1 => p[i] = f64::from(pos[i]) + bounds[i] - f64::from(0.1f32),
            1 => p[i] = f64::from(pos[i]) + bounds[i + 3] + f64::from(0.1f32),
            _ => {}
        }
    }
    Some(p)
}

/// A burst of particles about an entity's box (`around_self`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Burst {
    pub count: u32,
    /// Scale of the Gaussian speeds; `None` spawns them at rest without drawing any.
    pub speed: Option<f64>,
    /// Added to `getRandomY()`.
    pub y: f64,
}
impl Burst {
    /// `AbstractVillager.addParticlesAroundSelf`.
    pub const VILLAGER: Self = Self {
        count: 5,
        speed: Some(0.02),
        y: 1.0,
    };
    /// `TamableAnimal`/`AbstractHorse.spawnTamingParticles`,
    /// `Ocelot.spawnTrustingParticles`, `Animal`'s entity event 18.
    pub const TAMING: Self = Self {
        count: 7,
        speed: Some(0.02),
        y: 0.5,
    };
    /// `Allay`'s entity event 18: three `spawnHeartParticle`.
    pub const ALLAY: Self = Self {
        count: 3,
        speed: Some(0.02),
        y: 0.5,
    };
    /// `Dolphin.addParticlesAroundSelf`.
    pub const DOLPHIN: Self = Self {
        count: 7,
        speed: Some(0.01),
        y: 0.2,
    };
    /// `AbstractHorse.handleEating`'s growth particle.
    pub const HORSE_EATING: Self = Self {
        count: 1,
        speed: None,
        y: 0.5,
    };
}
/// The particle bursts entity events show on the client: the particle and
/// burst of `handleEntityEvent(event)` for the entity type `entity`.
pub fn entity_event_burst(entity: &str, event: u8) -> Option<(&'static str, Burst)> {
    let entity = entity.strip_prefix("minecraft:").unwrap_or(entity);
    let tamable = matches!(
        entity,
        "wolf" | "cat" | "parrot" | "nautilus" | "zombie_nautilus"
    );
    let horse = matches!(
        entity,
        "horse"
            | "donkey"
            | "mule"
            | "llama"
            | "trader_llama"
            | "camel"
            | "camel_husk"
            | "skeleton_horse"
            | "zombie_horse"
    );
    Some(match (entity, event) {
        ("villager", 12) => ("heart", Burst::VILLAGER),
        ("villager", 13) => ("angry_villager", Burst::VILLAGER),
        ("villager", 14) => ("happy_villager", Burst::VILLAGER),
        ("villager", 42) => ("splash", Burst::VILLAGER),
        ("allay", 18) => ("heart", Burst::ALLAY),
        ("dolphin", 38) => ("happy_villager", Burst::DOLPHIN),
        ("ocelot", 41) => ("heart", Burst::TAMING),
        ("ocelot", 40) => ("smoke", Burst::TAMING),
        (_, 7) if tamable || horse => ("heart", Burst::TAMING),
        (_, 6) if tamable || horse => ("smoke", Burst::TAMING),
        (_, 18) if !matches!(entity, "villager" | "allay") => ("heart", Burst::TAMING),
        _ => return None,
    })
}

/// Particles about an entity's box, as `AbstractVillager.addParticlesAroundSelf`,
/// `Animal`'s love hearts (entity event 18), `TamableAnimal` and
/// `AbstractHorse.spawnTamingParticles`, `Ocelot.spawnTrustingParticles`,
/// `Allay`'s hearts and `Dolphin.addParticlesAroundSelf` place them: `count`
/// times three Gaussian speeds scaled by `speed` (none drawn without one), then
/// `getRandomX(1.0)`, `getRandomY() + y` and `getRandomZ(1.0)`.
pub fn around_self(
    random: &mut impl RandomSource,
    feet: [f64; 3],
    width: f64,
    height: f64,
    burst: Burst,
    mut emit: impl FnMut([f64; 3], [f64; 3]),
) {
    for _ in 0..burst.count {
        let v = burst.speed.map_or([0.0; 3], |s| {
            [
                random.next_gaussian() * s,
                random.next_gaussian() * s,
                random.next_gaussian() * s,
            ]
        });
        let p = [
            feet[0] + width * ((2.0 * random.next_double() - 1.0) * 1.0),
            feet[1] + height * random.next_double() + burst.y,
            feet[2] + width * ((2.0 * random.next_double() - 1.0) * 1.0),
        ];
        emit(p, v);
    }
}

/// `LivingEntity.handleEntityEvent(46)`: 128 `ParticleTypes.PORTAL` samples
/// from the entity's old position (`xo`, `yo`, `zo`) to its current one,
/// spread across the bounding box (`getBbWidth() * 2` on x and z, `getBbHeight`
/// on y). The speeds are `(nextFloat() - 0.5) * 0.2`.
pub fn living_teleport_particles(
    random: &mut impl RandomSource,
    from: [f64; 3],
    to: [f64; 3],
    width: f64,
    height: f64,
    mut emit: impl FnMut([f64; 3], [f64; 3]),
) {
    for i in 0..128 {
        let d = i as f64 / 127.0;
        let velocity = [0; 3].map(|_| f64::from((random.next_float() - 0.5) * 0.2));
        let position = [
            from[0] + d * (to[0] - from[0]) + (random.next_double() - 0.5) * width * 2.0,
            from[1] + d * (to[1] - from[1]) + random.next_double() * height,
            from[2] + d * (to[2] - from[2]) + (random.next_double() - 0.5) * width * 2.0,
        ];
        emit(position, velocity);
    }
}

/// ClientLevel.addDestroyBlockEffect placement and pre-constructor velocities.
pub fn destroy_positions(
    pos: [i32; 3],
    boxes: &[[f64; 6]],
    mut emit: impl FnMut([f64; 3], [f64; 3]),
) {
    for b in boxes {
        let widths: [f64; 3] = array::from_fn(|i| (b[i + 3] - b[i]).min(1.0));
        let counts: [usize; 3] =
            widths.map(|w| crate::fast_round::ceil_f64_to_i32(w / 0.25).max(2) as usize);
        for x in 0..counts[0] {
            for y in 0..counts[1] {
                for z in 0..counts[2] {
                    let cells = [x, y, z];
                    let relative: [f64; 3] =
                        array::from_fn(|i| (cells[i] as f64 + 0.5) / counts[i] as f64);
                    emit(
                        array::from_fn(|i| f64::from(pos[i]) + (relative[i] * widths[i] + b[i])),
                        relative.map(|v| v - 0.5),
                    );
                }
            }
        }
    }
}

/// `LivingEntity.spawnItemParticles(stack, count)` (eating, drinking, an item
/// breaking): `count` crumbs in front of the eyes, thrown up and forwards,
/// both turned by the pitch and yaw in degrees.
pub fn item_use_particles(
    random: &mut impl RandomSource,
    pitch: f32,
    yaw: f32,
    position: [f64; 3],
    eye_y: f64,
    count: u32,
    mut emit: impl FnMut([f64; 3], [f64; 3]),
) {
    let (x_rot, y_rot) = (-pitch * trig::DEG_TO_RAD, -yaw * trig::DEG_TO_RAD);
    for _ in 0..count {
        let d = Vec3::new(
            (f64::from(random.next_float()) - 0.5) * 0.1,
            f64::from(random.next_float()) * 0.1 + 0.1,
            0.0,
        )
        .rotate_x(x_rot)
        .rotate_y(y_rot);
        let y = f64::from(-random.next_float()) * 0.6 - 0.3;
        let p = Vec3::new((f64::from(random.next_float()) - 0.5) * 0.3, y, 0.6)
            .rotate_x(x_rot)
            .rotate_y(y_rot);
        emit(
            [p.x + position[0], p.y + eye_y, p.z + position[2]],
            [d.x, d.y + 0.05, d.z],
        );
    }
}

/// `ParticleUtils.spawnParticlesOnBlockFaces(level, pos, particle, UniformInt.of(3, 5))`
/// (level events 3002 without an axis, 3003 wax on, 3004 wax off, 3005 scrape):
/// three to five particles on each face, in `Direction.values()` order, moving
/// along the face at up to half a block a tick.
pub fn on_block_faces(
    random: &mut impl RandomSource,
    pos: [i32; 3],
    emit: impl FnMut([f64; 3], [f64; 3]),
) {
    on_block_faces_between(random, pos, 3, 5, emit);
}
/// `ParticleUtils.spawnParticlesOnBlockFaces` with `UniformInt.of(min, max)`
/// particles per face (3009 sniffer egg cracks use 3 to 6).
pub fn on_block_faces_between(
    random: &mut impl RandomSource,
    pos: [i32; 3],
    min: i32,
    max: i32,
    mut emit: impl FnMut([f64; 3], [f64; 3]),
) {
    const FACES: [[i32; 3]; 6] = [
        [0, -1, 0],
        [0, 1, 0],
        [0, 0, -1],
        [0, 0, 1],
        [-1, 0, 0],
        [1, 0, 0],
    ];
    for face in FACES {
        let count = random.next_int_bound(max - min + 1).unwrap_or(0) + min;
        for _ in 0..count {
            // getRandomSpeedRanges, then spawnParticleOnFace with step factor 0.55.
            let speed: [f64; 3] = array::from_fn(|_| next_double_between(random, -0.5, 0.5));
            let mut p = [0.0; 3];
            let mut v = [0.0; 3];
            for i in 0..3 {
                let center = f64::from(pos[i]) + 0.5;
                if face[i] == 0 {
                    p[i] = center + next_double_between(random, -0.5, 0.5);
                    v[i] = speed[i];
                } else {
                    p[i] = center + f64::from(face[i]) * 0.55;
                }
            }
            emit(p, v);
        }
    }
}
/// `ParticleUtils.spawnParticlesAlongAxis(axis, level, pos, 0.125, particle,
/// UniformInt.of(min, max))` (`count` is the range; level event 3002 on a
/// lightning rod uses 10 to 19): sparks along the rod, moving along it.
/// `axis` is 0, 1, 2 for X, Y, Z.
pub fn along_axis(
    random: &mut impl RandomSource,
    axis: usize,
    pos: [i32; 3],
    (min, max): (i32, i32),
    mut emit: impl FnMut([f64; 3], [f64; 3]),
) {
    let count = random.next_int_bound(max - min + 1).unwrap_or(0) + min;
    for _ in 0..count {
        let p: [f64; 3] = array::from_fn(|i| {
            f64::from(pos[i])
                + 0.5
                + next_double_between(random, -1.0, 1.0) * if i == axis { 0.5 } else { 0.125 }
        });
        let v: [f64; 3] = array::from_fn(|i| {
            if i == axis {
                next_double_between(random, -1.0, 1.0)
            } else {
                0.0
            }
        });
        emit(p, v);
    }
}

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
            additive: false,
            group: None,
        }
    }
    /// The normal age/removal test and previous pose, without vanilla motion.
    /// Returns false when this tick expires the particle.
    pub fn advance_age(&mut self) -> bool {
        self.previous = self.position;
        self.o_roll = self.roll;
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

/// A particle's fields as the parity probe reports them.
#[derive(Clone, Debug)]
pub struct ParticleSnapshot {
    pub age: i32,
    pub lifetime: i32,
    pub removed: bool,
    pub on_ground: bool,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub previous: [f64; 3],
    /// `SingleQuadParticle` state; `None` for `NoRenderParticle`s.
    pub quad: Option<QuadSnapshot>,
}
/// `SingleQuadParticle` state at a render.
#[derive(Clone, Debug)]
pub struct QuadSnapshot {
    /// `getQuadSize` at partial ticks 0 and 0.5.
    pub size: [f32; 2],
    pub rgba: [f32; 4],
    /// `roll`, `oRoll`.
    pub roll: [f32; 2],
    pub sprite: String,
    /// `getU0`, `getU1`, `getV0`, `getV1` within the sprite.
    pub uv: [f32; 4],
    /// `getLightCoords(0.5)` over full sky light and no block light.
    pub light: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrackingTarget {
    LocalPlayer,
    Entity(i32),
}

/// The entity position and current dimensions that `getX/Y/Z(double)` use.
#[derive(Clone, Copy)]
pub struct TrackingBody {
    pub feet: [f64; 3],
    pub width: f64,
    pub height: f64,
}

struct TrackingEmitter {
    options: ParticleOptions,
    target: Option<TrackingTarget>,
    body: TrackingBody,
    remaining: u32,
}

/// World access for particle physics.
pub struct ParticleLevel<'a> {
    pub world: &'a World,
    pub facts: &'a BlockFacts,
    pub collision: &'a BlockCollisionRegistry,
    /// Local player feet position and vertical velocity (`PlayerCloudParticle`).
    pub player: Option<([f64; 3], f64)>,
    pub cached_chunk: std::cell::Cell<Option<((i32, i32), Option<&'a crate::chunk::Chunk>)>>,
}
impl<'a> ParticleLevel<'a> {
    #[inline(always)]
    pub(crate) fn block_at(p: [f64; 3]) -> [i32; 3] {
        [
            crate::fast_round::floor_f64_to_i32(p[0]),
            crate::fast_round::floor_f64_to_i32(p[1]),
            crate::fast_round::floor_f64_to_i32(p[2]),
        ]
    }
    #[inline(always)]
    pub fn block(&self, x: i32, y: i32, z: i32) -> horizon_world::registry::BlockStateId {
        let (cx, cz) = (x >> 4, z >> 4);
        let chunk = match self.cached_chunk.get() {
            Some(((ccx, ccz), c)) if ccx == cx && ccz == cz => c,
            _ => {
                let c = self.world.chunks.get(&(cx, cz)).map(|c| c.as_ref());
                self.cached_chunk.set(Some(((cx, cz), c)));
                c
            }
        };
        chunk.map_or(self.world.air, |c| c.block(x & 15, y, z & 15))
    }
    /// The fluid at a block without reading the block above for its height.
    #[inline]
    fn fluid_kind(&self, b: [i32; 3]) -> Fluid {
        let state = self.block(b[0], b[1], b[2]);
        if state == self.world.air {
            return Fluid::None;
        }
        self.facts.get(state).fluid
    }
    /// The fluid at a block and `FluidState.getHeight`.
    #[inline]
    fn fluid(&self, b: [i32; 3]) -> (Fluid, f64) {
        let state = self.block(b[0], b[1], b[2]);
        if state == self.world.air {
            return (Fluid::None, 0.0);
        }
        self.fluid_of(state, b)
    }
    #[inline]
    fn fluid_of(&self, state: horizon_world::registry::BlockStateId, b: [i32; 3]) -> (Fluid, f64) {
        let s = self.facts.get(state);
        if s.fluid == Fluid::None {
            return (Fluid::None, 0.0);
        }
        let above = self.facts.get(self.block(b[0], b[1] + 1, b[2]));
        let h = if above.fluid == s.fluid {
            1.0
        } else {
            f64::from(s.fluid_level) / 9.0
        };
        (s.fluid, h)
    }
    /// The fluid at a block and whether it is a source (`FluidState.isSource`).
    #[inline]
    pub(crate) fn fluid_source(&self, b: [i32; 3]) -> (Fluid, bool) {
        let state = self.block(b[0], b[1], b[2]);
        if state == self.world.air {
            return (Fluid::None, false);
        }
        let s = self.facts.get(state);
        (s.fluid, s.fluid_level == 8 && !s.fluid_falling)
    }
    /// `getCollisionShape(...).max(Y, x, z)` for cached shapes.
    #[allow(dead_code)]
    #[inline]
    fn collision_top(&self, b: [i32; 3], fx: f64, fz: f64) -> f64 {
        self.collision_top_of(self.block(b[0], b[1], b[2]), fx, fz)
    }
    /// `getCollisionShape(...).max(Y, x, z)` for cached shapes of `state`.
    #[inline]
    fn collision_top_of(
        &self,
        state: horizon_world::registry::BlockStateId,
        fx: f64,
        fz: f64,
    ) -> f64 {
        match self.collision.cached_shapes().cached_shape(state) {
            Ok(Some(shape)) if !shape.is_empty() => shape.max_at(Axis::Y, fx, fz),
            Ok(Some(_)) => 0.0,
            _ if self.facts.get(state).full_collision => 1.0,
            _ => 0.0,
        }
    }
}

/// One `particlesToAdd` FIFO across render groups: admission shares the engine RNG.
#[allow(
    clippy::large_enum_variant,
    reason = "inline ordinary particles avoid an allocation per spawn"
)]
enum PendingParticle {
    Ordinary(Particle),
    Starter(Starter),
    ElderGuardian,
}

impl PendingParticle {
    fn ordinary(&self) -> Option<&Particle> {
        match self {
            Self::Ordinary(particle) => Some(particle),
            _ => None,
        }
    }
}

/// `ParticleEngine` plus the sprite sets of `ParticleResources`.
pub struct ParticleEngine {
    particles: Vec<Particle>,
    /// The mods' registered render groups, indexed by their handle: each keeps its own live
    /// particles, drawn after `particles`.
    groups: Vec<groups::Group>,
    /// The registered groups as this engine was built (`register_particle_groups`), which each
    /// type's group handle indexes; resolved at every load.
    group_defs: &'static [mod_api::ParticleGroup],
    pending: Vec<PendingParticle>,
    /// Particle spawns deferred until all live particles have ticked.
    spawned_in_tick: Option<Vec<(ParticleOptions, [f64; 3], [f64; 3])>>,
    /// `ParticleEngine.random`, handed to every `ParticleProvider`.
    random: LegacyRandom,
    /// `ClientLevel.random` as particle constructors use it (`level.getRandom()`).
    level_random: LegacyRandom,
    /// `SpellParticle.RANDOM`.
    spell_random: LegacyRandom,
    /// The local player's eye while it looks through a spyglass in first person.
    scope_eye: Option<[f64; 3]>,
    /// Seeds for each particle's own random (`RandomSource.create()`).
    seeds: LegacyRandom,
    /// When set, particles ask the level for other particles here instead
    /// (type, position, velocity), as the parity probe's stand-in level does.
    pub requested: Option<Vec<(ParticleOptions, [f64; 3], [f64; 3])>>,
    /// When set, `create` records every particle the level is asked for here and
    /// makes none: no particle's own random is drawn and no sprite is picked, so a
    /// parity probe compares exactly what a block, fluid or entity asked for.
    pub created_requests: Option<Vec<(ParticleOptions, [f64; 3], [f64; 3])>>,
    names: Vec<String>,
    rects: Vec<Option<Rect>>,
    /// Each named sprite, and whether `SingleQuadParticle.Layer.bySprite` puts
    /// it on the translucent layer (a texel with 0 < alpha < 255).
    atlas: HashMap<String, (Rect, bool)>,
    sets: FxHashMap<ParticleType, u32>,
    /// A native mod's sprite sets, by namespaced particle name.
    mod_sets: FxHashMap<String, ModSet>,
    /// The code providers of mods' particle types, by name: `register_particle_providers`' registrations as
    /// this engine was built, applied to `mod_sets` at every load.
    providers: BTreeMap<String, Arc<dyn ParticleProvider>>,
    set_sprites: Vec<Vec<u32>>,
    /// How many live particles it takes to tick them on several threads (`tick_all`), and how many threads.
    parallel_min: usize,
    parallel_threads: usize,
    /// Resource packs' Polytone custom particle types (#11486).
    polytone: Option<std::sync::Arc<polytone::Registry>>,
    /// Vanilla particle types a pack replaces with a custom one of the same id
    /// (`assets/minecraft/polytone/custom_particles/rain.json` is `minecraft:rain`).
    polytone_overrides: FxHashMap<ParticleType, String>,
    /// The packs' GPU particles' records, one store per type, and the ticks they count in.
    polytone_gpu: Vec<polytone_gpu::Store>,
    polytone_ticks: u64,
    /// The last frame's additively blended quads (`take_additive`).
    additive: Mutex<Vec<Vertex>>,
    /// Fast flag tracking whether `additive` holds unconsumed vertices so vanilla frames skip locking.
    has_additive: AtomicBool,
    /// Lazily-allocated 512-entry generation-stamped block-light cache reused across dense frames.
    dense_light_cache: Mutex<Option<DenseLightCache>>,
    emitters: Vec<TrackingEmitter>,
    /// Camera position for the 32-block spawn limiter.
    pub camera: [f64; 3],
    /// The Particles option (`ParticleStatus`): 0 all, 1 decreased, 2 minimal.
    pub particle_level: u8,
    /// The most live particles (`len`) this engine keeps: a new one past it is not
    /// added. None, the level's engine, has only each group's own limit; a mod screen's
    /// scene sets its own.
    pub live_limit: Option<usize>,
    /// FireworkParticles.Starter instances.
    starters: Vec<Starter>,
    elder_guardians: Vec<i32>,
    /// `ClientExplosionTracker` tracked explosions pending debris generation.
    tracked_explosions: Vec<explosions::TrackedExplosion>,
    /// Local sounds requested by particles (dripstone drips, firework bursts):
    /// (event, position, volume, pitch, distanceDelay).
    pub sounds: Vec<(&'static str, [f64; 3], f32, f32, bool)>,
    /// How many of each type were made (indexed by `ParticleType` discriminant,
    /// in `ALL` order), for `horizon-ctl status`: `made` builds the by-name map
    /// on demand, so a spawn's cost is one array increment, not a tree search.
    made_counts: [u64; ParticleType::ALL.len()],
    /// The item particles' sprites (`BreakingItemParticle`'s slime ball, snowball
    /// and cobweb models, resolved for the ground), one per model layer.
    pub item_sprites: HashMap<ParticleType, Vec<String>>,
    /// The client's loop context, for `client_particle_added`; None on a
    /// server and in a screen scene, where the hook is never asked.
    loop_context: Option<horizon_world::native_load_context::LoopContext>,
}
/// `ElderGuardianParticle.lifetime`.
pub const ELDER_GUARDIAN_LIFETIME: i32 = 30;

/// `ParticleGroup.MAX_PARTICLES` (per render group): no more of a group live
/// at once, however many a tick adds.
pub const MAX_PARTICLES: usize = 16384;
/// `ParticleLimit.SPORE_BLOSSOM`, the only limited particle.
const SPORE_BLOSSOM_LIMIT: usize = 1000;
const PARTICLE_LIGHT_CACHE_SIZE: usize = 64;
const DENSE_LIGHT_CACHE_THRESHOLD: usize = 32;
const SMALL_LIGHT_CACHE_SIZE: usize = 16;
const DENSE_LIGHT_CACHE_SIZE: usize = 512;
const MAX_INITIAL_PARTICLE_QUADS: usize = 256;

#[derive(Clone, Copy)]
struct CachedParticleLight {
    block: [i32; 3],
    packed: u8,
}

struct ParticleLightCache {
    entries: [Option<CachedParticleLight>; PARTICLE_LIGHT_CACHE_SIZE],
}

impl Default for ParticleLightCache {
    fn default() -> Self {
        Self {
            entries: [None; PARTICLE_LIGHT_CACHE_SIZE],
        }
    }
}

impl ParticleLightCache {
    #[inline]
    fn get(&mut self, block: [i32; 3], light_at: &dyn Fn([i32; 3]) -> u8) -> u8 {
        let hash = (block[0] as u32).wrapping_mul(73_856_093)
            ^ (block[1] as u32).wrapping_mul(19_349_663)
            ^ (block[2] as u32).wrapping_mul(83_492_791);
        let slot = hash as usize & (PARTICLE_LIGHT_CACHE_SIZE - 1);
        if let Some(entry) = self.entries[slot]
            && entry.block == block
        {
            return entry.packed;
        }
        let packed = light_at(block);
        self.entries[slot] = Some(CachedParticleLight { block, packed });
        packed
    }
}

#[derive(Clone, Copy)]
struct LightCacheSlot {
    block: [i32; 3],
    generation: u16,
    packed: u8,
}

impl LightCacheSlot {
    const EMPTY: Self = Self {
        block: [0; 3],
        generation: 0,
        packed: 0,
    };
}

/// Reusable 512-entry direct-mapped block-light cache cleared in O(1) via a
/// per-frame generation stamp, lazily allocated only on dense particle frames.
struct DenseLightCache {
    entries: Box<[LightCacheSlot]>,
    generation: u16,
}

impl DenseLightCache {
    fn new() -> Self {
        Self {
            entries: vec![LightCacheSlot::EMPTY; DENSE_LIGHT_CACHE_SIZE].into_boxed_slice(),
            generation: 0,
        }
    }

    fn begin_frame(&mut self) -> (&mut [LightCacheSlot], u16) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            for entry in &mut self.entries {
                entry.generation = 0;
            }
            self.generation = 1;
        }
        (&mut self.entries, self.generation)
    }
}

struct FrameLightCache<'a> {
    entries: &'a mut [LightCacheSlot],
    mask: usize,
    generation: u16,
    last_block: [i32; 3],
    last_packed: u8,
    has_last: bool,
}

impl<'a> FrameLightCache<'a> {
    #[inline]
    fn new(entries: &'a mut [LightCacheSlot], generation: u16) -> Self {
        debug_assert!(entries.len().is_power_of_two());
        let mask = entries.len() - 1;
        Self {
            entries,
            mask,
            generation,
            last_block: [0; 3],
            last_packed: 0,
            has_last: false,
        }
    }

    #[inline(always)]
    fn get(&mut self, block: [i32; 3], light_at: &dyn Fn([i32; 3]) -> u8) -> u8 {
        if self.has_last && self.last_block == block {
            return self.last_packed;
        }
        let hash = (block[0] as u32).wrapping_mul(73_856_093)
            ^ (block[1] as u32).wrapping_mul(19_349_663)
            ^ (block[2] as u32).wrapping_mul(83_492_791);
        let slot = ((hash ^ (hash >> 9)) as usize) & self.mask;
        if let Some(entry) = self.entries.get_mut(slot) {
            if entry.generation == self.generation && entry.block == block {
                self.last_block = block;
                self.last_packed = entry.packed;
                self.has_last = true;
                return entry.packed;
            }
            let packed = light_at(block);
            *entry = LightCacheSlot {
                block,
                generation: self.generation,
                packed,
            };
            self.last_block = block;
            self.last_packed = packed;
            self.has_last = true;
            return packed;
        }
        light_at(block)
    }
}

mod view_cull;
use view_cull::{PARTICLE_FRUSTUM_OFFSET, ParticleSectionFrustumCache, SectionFrustumResult};

fn below_half_pixel(radius: f64, distance_squared: f64, pixel_focal_length: f32) -> bool {
    let projected_limit = 4.0 * radius * f64::from(pixel_focal_length);
    radius.is_finite()
        && radius >= 0.0
        && distance_squared.is_finite()
        && distance_squared > 0.0
        && pixel_focal_length.is_finite()
        && pixel_focal_length > 0.0
        && projected_limit.is_finite()
        && projected_limit * projected_limit < distance_squared
}

impl ParticleEngine {
    pub fn new(
        root: &ResourceSource,
        atlas: &HashMap<String, Rect>,
        translucent: &HashSet<String>,
    ) -> Self {
        let mut engine = Self {
            particles: Vec::new(),
            groups: groups::Group::all(groups::registered()),
            group_defs: groups::registered(),
            pending: Vec::new(),
            spawned_in_tick: None,
            random: LegacyRandom::new(0x7061_7274),
            level_random: LegacyRandom::new(0x6c65_7665),
            spell_random: LegacyRandom::new(0x7370_656c),
            scope_eye: None,
            seeds: LegacyRandom::new(0x7365_6564),
            requested: None,
            created_requests: None,
            names: Vec::new(),
            rects: Vec::new(),
            atlas: HashMap::new(),
            sets: FxHashMap::default(),
            mod_sets: FxHashMap::default(),
            providers: native::registered().clone(),
            set_sprites: Vec::new(),
            parallel_min: PARALLEL_MIN,
            live_limit: None,
            parallel_threads: parallel_threads(),
            polytone: None,
            polytone_overrides: FxHashMap::default(),
            polytone_gpu: Vec::new(),
            polytone_ticks: 0,
            additive: Mutex::default(),
            has_additive: AtomicBool::new(false),
            dense_light_cache: Mutex::new(None),
            emitters: Vec::new(),
            starters: Vec::new(),
            elder_guardians: Vec::new(),
            tracked_explosions: Vec::new(),
            camera: [0.0; 3],
            particle_level: 0,
            sounds: Vec::new(),
            made_counts: [0; ParticleType::ALL.len()],
            item_sprites: HashMap::new(),
            loop_context: None,
        };
        engine.reload(root, atlas, translucent);
        engine
    }
    /// `onResourceManagerReload`: sprite rects and sets come from the
    /// reloaded atlas and pack; a live particle keeps drawing its sprite by
    /// name or index.
    pub fn reload(
        &mut self,
        root: &ResourceSource,
        atlas: &HashMap<String, Rect>,
        translucent: &HashSet<String>,
    ) {
        // Controllers' numeric sprite-set handles belong to this resource
        // generation. Discard them rather than selecting another set after reload.
        self.particles.retain(|p| p.controller.is_none());
        for group in &mut self.groups {
            group.particles.retain(|p| p.controller.is_none());
        }
        self.pending
            .retain(|p| p.ordinary().is_none_or(|p| p.controller.is_none()));
        self.atlas = atlas
            .iter()
            .map(|(name, &rect)| (name.clone(), (rect, translucent.contains(name))))
            .collect();
        self.rects = self
            .names
            .iter()
            .map(|name| self.atlas.get(name).map(|&(rect, _)| rect))
            .collect();
        self.sets.clear();
        self.mod_sets.clear();
        self.set_sprites.clear();
        self.item_sprites.clear();
        self.load_sprites(root);
        for name in self.providers.keys() {
            if !self.mod_sets.contains_key(name) {
                log::warn!("Particle provider {name} has no particles/<path>.json sprite set");
            }
        }
        self.resolve_groups();
    }
    /// Gives each type a registered group lists the group's handle, once per load. A type no
    /// sprite set matches, or another group lists already, is logged and left out.
    fn resolve_groups(&mut self) {
        for (handle, group) in self.group_defs.iter().enumerate() {
            for name in &group.particles {
                match self.mod_sets.get_mut(name) {
                    Some(set) if set.group.is_none() => set.group = Some(handle as u32),
                    Some(_) => log::warn!(
                        "Particle {name} is in another particle group already; left out of {}",
                        group.id
                    ),
                    None => log::warn!(
                        "Particle {name} of group {} has no particles/<path>.json sprite set",
                        group.id
                    ),
                }
            }
        }
    }
    /// The sprite sets of every `particles/*.json` under `root`: vanilla's own
    /// and a native mod's (`assets/<namespace>/particles/<name>.json`).
    fn load_sprites(&mut self, root: &ResourceSource) {
        for ns in root.namespaces("assets") {
            if ns != "minecraft" {
                self.load_mod_sprites(root, &ns);
            }
        }
        for &ty in ParticleType::ALL {
            let Ok(bytes) = root.read(&format!("assets/minecraft/particles/{}.json", ty.name()))
            else {
                continue;
            };
            let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            let sprites: Vec<u32> = json["textures"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|t| t.as_str())
                        .map(|t| {
                            self.intern(&format!("particle/{}", t.trim_start_matches("minecraft:")))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !sprites.is_empty() {
                self.sets.insert(ty, self.set_sprites.len() as u32);
                self.set_sprites.push(sprites);
            }
        }
    }
    /// A namespace's particle JSONs that vanilla has no type for: each becomes
    /// one sprite set under `<ns>:<file name>`.
    fn load_mod_sprites(&mut self, root: &ResourceSource, ns: &str) {
        let prefix = format!("assets/{ns}/particles/");
        for path in root.list(&prefix) {
            let Some(stem) = path
                .strip_prefix(&prefix)
                .and_then(|p| p.strip_suffix(".json"))
            else {
                continue;
            };
            let key = format!("{ns}:{stem}");
            if ParticleType::from_name(&key).is_some() {
                continue;
            }
            let Ok(bytes) = root.read(&path) else {
                continue;
            };
            let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            let behaviour = json.get("horizon:behaviour").and_then(|value| {
                let behaviour = ModBehaviour::parse(value);
                if behaviour.is_none() {
                    log::warn!("Invalid particle behaviour in {}", path);
                }
                behaviour
            });
            let sprites: Vec<u32> = json["textures"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|t| t.as_str())
                        .map(|t| {
                            // A texture is `<ns>:<path>` (bare means
                            // `minecraft:`), and the atlas names a sprite
                            // `<ns>:particle/<path>` — `minecraft`'s own
                            // without its namespace.
                            let name = match t.split_once(':') {
                                Some(("minecraft", path)) => format!("particle/{path}"),
                                Some((ns, path)) => format!("{ns}:particle/{path}"),
                                None => format!("particle/{t}"),
                            };
                            self.intern(&name)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !sprites.is_empty() {
                let provider = self.providers.get(&key).cloned();
                self.mod_sets.insert(
                    key,
                    ModSet {
                        set: self.set_sprites.len() as u32,
                        behaviour,
                        provider,
                        group: None,
                    },
                );
                self.set_sprites.push(sprites);
            }
        }
    }
    fn intern(&mut self, name: &str) -> u32 {
        if let Some(i) = self.names.iter().position(|n| n == name) {
            return i as u32;
        }
        self.names.push(name.to_owned());
        self.rects.push(self.atlas.get(name).map(|&(rect, _)| rect));
        (self.names.len() - 1) as u32
    }
    pub fn len(&self) -> usize {
        self.particles.len() + self.groups.iter().map(|g| g.particles.len()).sum::<usize>()
    }
    pub fn is_empty(&self) -> bool {
        self.particles.is_empty() && self.groups.iter().all(|g| g.particles.is_empty())
    }
    /// The live particles `len` counts: the engine's own, then each group's.
    pub fn live(&self) -> impl Iterator<Item = &Particle> {
        self.particles
            .iter()
            .chain(self.groups.iter().flat_map(|g| g.particles.iter()))
    }
    /// The live particles of the groups this engine holds, as `ParticleEngine.countParticles`
    /// counts them: ordinary particles, firework starters (`NO_RENDER`) and elder guardian
    /// apparitions (`ELDER_GUARDIANS`). Queued particles and tracking emitters are not counted.
    pub fn group_count(&self) -> usize {
        self.len() + self.starters.len() + self.elder_guardians.len()
    }
    /// `ParticleEngine.clearParticles`, for the groups this engine holds: the live
    /// particles, firework starters, elder guardians, queued particles and tracking emitters.
    /// Gives back the room a burst of particles left ([`horizon_core::room`]).
    pub fn trim(&mut self) {
        let live = self.particles.len();
        horizon_core::room::vec(&mut self.particles, live);
        for group in &mut self.groups {
            let live = group.particles.len();
            horizon_core::room::vec(&mut group.particles, live);
        }
    }
    pub fn clear(&mut self) {
        self.emitters.clear();
        self.particles.clear();
        for group in &mut self.groups {
            group.particles.clear();
        }
        self.starters.clear();
        self.elder_guardians.clear();
        self.pending.clear();
    }
    /// `VibrationSignalParticle`'s body: the signal leaves `from` aimed at the
    /// listener at `to` and lands there in `ticks`.
    fn vibration_particle(from: [f64; 3], to: [f64; 3], ticks: i32) -> Particle {
        let mut q = Particle::blank(ParticleType::Vibration, from);
        q.size = 0.3;
        q.lifetime = ticks;
        q.has_physics = false;
        q.light = Light::Block15;
        let d = [from[0] - to[0], from[1] - to[1], from[2] - to[2]];
        let rot = d[0].atan2(d[2]) as f32;
        let pitch = d[1].atan2((d[0] * d[0] + d[2] * d[2]).sqrt()) as f32;
        q.behaviour = Behaviour::Vibration {
            dest: to,
            rot,
            rot_o: rot,
            pitch,
            pitch_o: pitch,
        };
        q
    }
    /// A vibration signal flying from `from` to `to` in `ticks`
    /// (`VibrationParticleOption`), as the client's own vibration system
    /// (`VibrationSystem.Ticker`) spawns one.
    pub fn vibration(&mut self, from: [f64; 3], to: [f64; 3], ticks: i32) {
        let mut q = Self::vibration_particle(from, to, ticks);
        q.set = self.set_of(ParticleType::Vibration);
        self.pending.push(PendingParticle::Ordinary(q));
    }
    /// `ParticleEngine.add` (via `particlesToAdd`, applied on the next tick).
    pub fn push(&mut self, particle: Particle) {
        self.pending.push(PendingParticle::Ordinary(particle));
    }
    /// Create a named billboard with custom compiled behavior and no vanilla
    /// motion. Like `add`, respects camera distance and the Particles setting.
    /// Configure its public fields, then `push` it to the ordinary engine queue.
    /// Missing sprite sets return None. The constructor has the ordinary
    /// stationary SingleQuadParticle random size/lifetime and no velocity draws.
    pub fn controlled<C: ParticleController>(
        &mut self,
        name: &str,
        position: [f64; 3],
        translucent: bool,
        controller: C,
    ) -> Option<Particle> {
        let minimal = self.calculate_particle_level(false) == 2;
        let distance: f64 = position
            .iter()
            .zip(self.camera)
            .map(|(p, c)| (p - c).powi(2))
            .sum();
        if minimal || !distance.is_finite() || distance > 1024.0 {
            return None;
        }
        let entry = self.mod_sets.get(name)?;
        let (set, group) = (entry.set, entry.group);
        let mut random = LegacyRandom::new(self.seeds.next_long());
        let mut particle = Particle::at(&mut random, ParticleType::Smoke, position);
        particle.random = random;
        particle.set = Some(set);
        particle.group = group;
        particle.sprite = Sprite::Index(*self.set_sprites.get(set as usize)?.first()?);
        particle.behaviour = Behaviour::Controlled { translucent };
        particle.controller = Some(Box::new(controller));
        Some(particle)
    }
    /// The quads the last render blends additively (`RenderPipelines` additive, src alpha and
    /// one), for the frame's additive pass.
    pub fn take_additive(&self) -> Vec<Vertex> {
        if !self.has_additive.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        std::mem::take(&mut *self.additive.lock().unwrap_or_else(|e| e.into_inner()))
    }
    /// Live GPU particle records (spawns, before `area` spreads them), for tests and status.
    pub fn polytone_gpu_records(&self) -> usize {
        self.polytone_gpu.iter().map(polytone_gpu::Store::len).sum()
    }
    /// Choose a frame from this particle's declared sprite set.
    pub fn set_sprite_frame(&self, particle: &mut Particle, frame: usize) {
        if let Some(sprites) = particle.set.and_then(|s| self.set_sprites.get(s as usize))
            && !sprites.is_empty()
        {
            particle.sprite = Sprite::Index(sprites[frame.min(sprites.len() - 1)]);
        }
    }
    /// Random generator shared by particle constructors and spawners.
    pub fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    /// `ClientLevel.random` as client effects use it (`LevelEventHandler`).
    pub fn level_random(&mut self) -> &mut LegacyRandom {
        &mut self.level_random
    }
    /// A named type takes precedence over its vanilla placeholder (Smoke).
    fn polytone_name<'a>(&'a self, options: &'a ParticleOptions) -> Option<&'a str> {
        options
            .mod_particle
            .as_deref()
            .or_else(|| self.polytone_overrides.get(&options.ty).map(String::as_str))
    }
    /// `ClientLevel.addParticle`: dropped beyond 32 blocks of the camera unless
    /// the type overrides the limiter, and thinned by the Particles option.
    pub fn add(&mut self, options: &ParticleOptions, p: [f64; 3], v: [f64; 3]) {
        self.add_with(options, p, v, false, false);
    }
    /// `ClientLevel.addParticle(particle, overrideLimiter, alwaysShow, ...)`
    /// (`doAddParticle`). `always_show` is `addAlwaysVisibleParticle`'s flag.
    #[horizon_mod_api_macros::replaceable]
    pub fn add_with(
        &mut self,
        options: &ParticleOptions,
        p: [f64; 3],
        v: [f64; 3],
        override_limiter: bool,
        always_show: bool,
    ) {
        let c = self.camera;
        let d2 = (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2);
        if let Some(requested) = &mut self.requested {
            requested.push((options.clone(), p, v));
            return;
        }
        let minimal = self.calculate_particle_level(always_show) == 2;
        let range = options
            .polytone_seed
            .as_ref()
            .and_then(|seed| seed.max_distance)
            .unwrap_or(32.0);
        if override_limiter
            || options.ty.override_limiter()
            || (d2 <= range * range && !minimal)
            || self
                .polytone
                .as_ref()
                .and_then(|registry| registry.get(self.polytone_name(options)?))
                .is_some_and(|def| def.force_spawn)
        {
            self.create(options, p, v);
        }
    }
    /// `NoxiousGasCloudParticle.spawnNoxiousGasParticle`: the gas, as an
    /// always visible particle (`ClientLevel.addAlwaysVisibleParticle`).
    fn spawn_noxious_gas_particle(&mut self, pos: [f64; 3]) {
        self.add_with(
            &ParticleOptions::simple(ParticleType::NoxiousGas),
            pos,
            [0.0; 3],
            false,
            true,
        );
    }
    /// `ClientLevel.calculateParticleLevel`: minimal still shows one in ten
    /// always-visible particles as decreased, and decreased drops a third.
    fn calculate_particle_level(&mut self, always_show: bool) -> u8 {
        let mut level = self.particle_level.min(2);
        if always_show && level == 2 && self.level_random.next_int_bound(10).unwrap_or(0) == 0 {
            level = 1;
        }
        if level == 1 && self.level_random.next_int_bound(3).unwrap_or(0) == 0 {
            level = 2;
        }
        level
    }
    /// `LevelEventHandler.singleBlockTeleportationParticles` towards
    /// `BlockUtil.unpackDifferenceInPosition(from, data, radius)`: the dragon
    /// egg's event 2015 packs offsets within (16, 8, 16), a consumable's
    /// teleport (2017) within (127, 127, 127).
    pub fn block_teleportation(&mut self, from: [i32; 3], data: i32, radius: [i32; 3]) {
        let to = [
            from[0].wrapping_add(((data >> 16) & 255) - radius[0]),
            from[1].wrapping_add(((data >> 8) & 255) - radius[1]),
            from[2].wrapping_add((data & 255) - radius[2]),
        ]
        .map(f64::from);
        let from = from.map(f64::from);
        let options = ParticleOptions::simple(ParticleType::Portal);
        for _ in 0..128 {
            let r = &mut self.level_random;
            let t = r.next_double();
            let velocity = array::from_fn(|_| f64::from((r.next_float() - 0.5) * 0.2));
            let position = [
                to[0] + t * (from[0] - to[0]) + (r.next_double() - 0.5) + 0.5,
                to[1] + t * (from[1] - to[1]) + r.next_double() - 0.5,
                to[2] + t * (from[2] - to[2]) + (r.next_double() - 0.5) + 0.5,
            ];
            self.add(&options, position, velocity);
        }
    }
    /// `LevelEventHandler.levelEvent` 2018: an enderman's portal trail from
    /// where it was (`from`) to where it went, which `data` packs within
    /// (127, 127, 127). 128 portal particles along the way, spread about the
    /// width and height of an enderman.
    pub fn enderman_teleportation(&mut self, from: [i32; 3], data: i32, particle_level: u8) {
        // EntityTypes.ENDERMAN's dimensions.
        const WIDTH: f64 = 0.6_f32 as f64;
        const HEIGHT: f64 = 2.9_f32 as f64;
        let to = [
            from[0].wrapping_add(((data >> 16) & 255) - 127),
            from[1].wrapping_add(((data >> 8) & 255) - 127),
            from[2].wrapping_add((data & 255) - 127),
        ]
        .map(f64::from);
        let from = from.map(f64::from);
        let options = ParticleOptions::simple(ParticleType::Portal);
        for _ in 0..128 {
            let r = &mut self.level_random;
            let t = r.next_double();
            let velocity = array::from_fn(|_| f64::from((r.next_float() - 0.5) * 0.2));
            // Mth.lerp(t, to, from).
            let position = [
                to[0] + t * (from[0] - to[0]) + (r.next_double() - 0.5) * WIDTH * 2.0,
                to[1] + t * (from[1] - to[1]) + r.next_double() * HEIGHT,
                to[2] + t * (from[2] - to[2]) + (r.next_double() - 0.5) * WIDTH * 2.0,
            ];
            // The option roll shares the level random and precedes the distance check.
            let limited = match particle_level {
                1 => r.next_int_bound(3).unwrap_or(0) == 0,
                2 => true,
                _ => false,
            };
            if !limited {
                self.add(&options, position, velocity);
            }
        }
    }
    /// `LlamaSpit.recreateFromPacket`: seven spit particles thrown ahead of a
    /// new spit, each faster than the last along x and z.
    pub fn llama_spit_burst(&mut self, at: [f64; 3], movement: [f64; 3]) {
        for i in 0..7 {
            let k = 0.4 + 0.1 * f64::from(i);
            self.add(
                &ParticleOptions::simple(ParticleType::Spit),
                at,
                [movement[0] * k, movement[1], movement[2] * k],
            );
        }
    }
    /// `ParticleEngine.createTrackingEmitter` (crits): 16 tries per tick for
    /// three ticks inside a quarter of the entity's box, ticked once at creation.
    pub fn tracking_emitter(
        &mut self,
        options: ParticleOptions,
        target: TrackingTarget,
        body: TrackingBody,
    ) {
        self.tracking_emitter_for(options, target, body, 3);
    }
    /// `createTrackingEmitter(entity, type, lifetime)`.
    pub fn tracking_emitter_for(
        &mut self,
        options: ParticleOptions,
        target: TrackingTarget,
        body: TrackingBody,
        life: u32,
    ) {
        self.emit(&options, body);
        if life > 1 {
            self.emitters.push(TrackingEmitter {
                options,
                target: Some(target),
                body,
                remaining: life - 1,
            });
        }
    }
    /// Vanilla keeps the old entity reference until the emitter expires. Keep
    /// its final body if it leaves the level, even when the id is paired again.
    pub fn detach_tracking_target(
        &mut self,
        target: TrackingTarget,
        mut last_body: impl FnMut() -> Option<TrackingBody>,
    ) {
        for emitter in &mut self.emitters {
            if emitter.target == Some(target) {
                emitter.body = last_body().unwrap_or(emitter.body);
                emitter.target = None;
            }
        }
    }
    /// `TrackingEmitter.tick`: the spawn attempts use the tracked entity's
    /// current feet and dimensions.
    fn emit(&mut self, options: &ParticleOptions, body: TrackingBody) {
        let TrackingBody {
            feet,
            width,
            height,
        } = body;
        for _ in 0..16 {
            let r = &mut self.random;
            let xa = f64::from(r.next_float() * 2.0 - 1.0);
            let ya = f64::from(r.next_float() * 2.0 - 1.0);
            let za = f64::from(r.next_float() * 2.0 - 1.0);
            if xa * xa + ya * ya + za * za <= 1.0 {
                let p = [
                    feet[0] + width * (xa / 4.0),
                    feet[1] + height * (0.5 + ya / 4.0),
                    feet[2] + width * (za / 4.0),
                ];
                self.add(options, p, [xa, ya + 0.2, za]);
            }
        }
    }
    /// Set each frame to the local player's eye while it scopes in first person.
    pub fn set_scope_eye(&mut self, eye: Option<[f64; 3]>) {
        self.scope_eye = eye;
    }
    /// `SpellParticle.isCloseToScopingPlayer`: within 3 blocks of that eye.
    fn close_to_scoping_player(&self, pos: [f64; 3]) -> bool {
        self.scope_eye.is_some_and(|eye| {
            (eye[0] - pos[0]).powi(2) + (eye[1] - pos[1]).powi(2) + (eye[2] - pos[2]).powi(2) <= 9.0
        })
    }
    /// How many particles of each type were made so far, by registry name.
    pub fn made(&self) -> std::collections::BTreeMap<&'static str, u64> {
        ParticleType::ALL
            .iter()
            .zip(&self.made_counts)
            .filter(|&(_, &count)| count > 0)
            .map(|(ty, &count)| (ty.name(), count))
            .collect()
    }
    /// Parity probes: seed the provider (`ParticleEngine.random`), level and
    /// `SpellParticle.RANDOM` generators.
    pub fn seed_randoms(&mut self, provider: i64, level: i64, spell: i64) {
        self.random = LegacyRandom::new(provider);
        self.level_random = LegacyRandom::new(level);
        self.spell_random = LegacyRandom::new(spell);
    }
    /// Seeds each new particle's own random from `seed` (a screen scene's tick), so the
    /// same ticks give the same particles whatever the engine made before.
    pub fn seed_particle_randoms(&mut self, seed: i64) {
        self.seeds = LegacyRandom::new(seed);
    }
    /// Parity probes: the next long of the provider, level and spell generators.
    pub fn next_randoms(&mut self) -> [i64; 3] {
        [
            self.random.next_long(),
            self.level_random.next_long(),
            self.spell_random.next_long(),
        ]
    }
    /// Parity probes: `ParticleProvider.createParticle` with the particle's own
    /// random seeded `seed`, ticked in its constructor where vanilla does.
    pub fn probe_create(
        &mut self,
        options: &ParticleOptions,
        p: [f64; 3],
        v: [f64; 3],
        seed: i64,
        level: &ParticleLevel,
    ) -> Option<Particle> {
        let mut particle = self.make(options, p, v, seed)?;
        if particle.pre_tick {
            particle.pre_tick = false;
            self.tick_particle(&mut particle, level);
            particle.after_constructor_tick();
        }
        Some(particle)
    }
    /// Parity probes: `Particle.tick`.
    pub fn probe_tick(&mut self, particle: &mut Particle, level: &ParticleLevel) {
        self.tick_particle(particle, level);
    }
    /// Parity probes: the state vanilla's particle fields hold.
    pub fn snapshot(&self, p: &Particle) -> ParticleSnapshot {
        let sprite = match &p.sprite {
            Sprite::Index(i) => self.names.get(*i as usize).map_or_else(
                || "-".to_owned(),
                |n| n.strip_prefix("particle/").unwrap_or(n).to_owned(),
            ),
            Sprite::Named(n) => n.clone(),
        };
        let (sky, block) = p.light_coords(0.5, 240, 0);
        ParticleSnapshot {
            age: p.age,
            lifetime: p.lifetime,
            removed: p.removed,
            on_ground: p.on_ground,
            position: p.position,
            velocity: p.velocity,
            previous: p.previous,
            quad: (!p.no_render).then(|| QuadSnapshot {
                size: [p.quad_size(0.0), p.quad_size(0.5)],
                rgba: p.rgba,
                roll: [p.roll, p.o_roll],
                sprite,
                uv: [p.uv[0], p.uv[2], p.uv[1], p.uv[3]],
                light: block | sky << 16,
            }),
        }
    }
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

    /// The particles that `entries` name, as lights: where each is this frame, its entry's colour
    /// as RGB and reach, and its alpha as the intensity.
    pub fn lights(
        &self,
        entries: &[horizon_shader_api::manifest::ParticleLight],
        partial: f32,
    ) -> Vec<([f64; 3], u32, f32, f32)> {
        if self.particles.is_empty() || entries.is_empty() {
            return Vec::new();
        }
        let mut shining: smallvec::SmallVec<[(ParticleType, u32, f32); 16]> =
            smallvec::SmallVec::new();
        let mut mask = 0u128;
        let mut has_high = false;
        for e in entries {
            let [r, g, b] = e.color.map(|c| (c.clamp(0.0, 1.0) * 255.0) as u32);
            let rgb = (r << 16) | (g << 8) | b;
            for name in &e.particles {
                let Some(ty) = ParticleType::from_name(name) else {
                    continue;
                };
                shining.push((ty, rgb, e.reach));
                let idx = ty as usize;
                if idx < 128 {
                    mask |= 1u128 << idx;
                } else {
                    has_high = true;
                }
            }
        }
        if shining.is_empty() {
            return Vec::new();
        }
        let f = f64::from(partial);
        let mut out = Vec::new();
        for p in &self.particles {
            let idx = p.ty as usize;
            let maybe_shining = if idx < 128 {
                (mask & (1u128 << idx)) != 0
            } else {
                has_high
            };
            if maybe_shining
                && p.rgba[3] > 0.0
                && let Some(&(_, rgb, reach)) = shining.iter().find(|&&(ty, ..)| ty == p.ty)
            {
                let at = [
                    p.previous[0] + (p.position[0] - p.previous[0]) * f,
                    p.previous[1] + (p.position[1] - p.previous[1]) * f,
                    p.previous[2] + (p.position[2] - p.previous[2]) * f,
                ];
                out.push((at, rgb, reach, p.rgba[3].clamp(0.0, 1.0)));
            }
        }
        out
    }

    /// Camera-facing quads (`QuadParticleRenderState.renderRotatedQuad`), turned by
    /// `Camera.rotation()`: `rotationYXZ(PI - yRot, -xRot, 0)`.
    pub fn render(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
    ) {
        self.render_in_view(camera, base, partial, None, light_at, out);
    }

    /// Render particles after rejecting view-frustum misses and any particles
    /// the caller proves hidden behind opaque terrain.
    pub fn render_culled(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        pixel_focal_length: f32,
        culling_enabled: bool,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        occluded: impl FnMut([f64; 3], [f64; 3]) -> bool,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
    ) {
        self.render_quads_culled(
            camera,
            base,
            partial,
            pixel_focal_length,
            culling_enabled,
            frustum,
            occluded,
            light_at,
            out,
            None,
        );
    }

    /// [`Self::render_culled`], with `quads` (when given) taking the frame's quads that are not
    /// additive as records instead of `out` their vertices, for the renderer to expand
    /// (`Renderer::stage_particle_quads`). `quads.cut` is `out`'s length before: where they go.
    pub fn render_quads_culled(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        pixel_focal_length: f32,
        culling_enabled: bool,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        mut occluded: impl FnMut([f64; 3], [f64; 3]) -> bool,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
        quads: Option<&mut ParticleQuads>,
    ) {
        if !culling_enabled {
            self.render_quads_in_view(camera, base, partial, frustum, light_at, out, quads);
            return;
        }
        self.render_inner::<true>(
            camera,
            base,
            partial,
            pixel_focal_length,
            frustum,
            &mut occluded,
            light_at,
            out,
            quads,
        );
    }

    /// Every live particle in draw order: the built-in group's, then each registered group's in
    /// registration order, with the blend that group sets (none for the built-in group).
    #[allow(dead_code)]
    fn drawn(&self) -> impl Iterator<Item = (&Particle, Option<ParticleBlend>)> {
        self.particles.iter().map(|p| (p, None)).chain(
            self.groups
                .iter()
                .flat_map(|g| g.particles.iter().map(|p| (p, Some(g.blend)))),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn render_slice<'s, const CULL: bool>(
        &'s self,
        particles: &'s [Particle],
        blend: Option<ParticleBlend>,
        camera: DVec3,
        basis: BillboardBasis,
        partial: f32,
        pixel_focal_length: f32,
        has_focal: bool,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        view: Option<&crate::gfx::JoinedFrusta>,
        section_cache: &mut Option<ParticleSectionFrustumCache>,
        occluded: &mut dyn FnMut([f64; 3], [f64; 3]) -> bool,
        light_cache: &mut FrameLightCache<'_>,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
        additive_guard: &mut Option<MutexGuard<'s, Vec<Vertex>>>,
        additive_cleared: &mut bool,
        quads: &mut Option<&mut ParticleQuads>,
    ) {
        let partial_f64 = f64::from(partial);
        let mut last_named: Option<(&'s str, Option<(Rect, bool)>)> = None;
        let mut out_reserved = false;
        for (idx, p) in particles.iter().enumerate() {
            if p.no_render {
                continue;
            }
            if let Some(view) = view
                && !view_cull::in_view(view, p, camera)
            {
                continue;
            }
            match p.behaviour {
                // SparkParticle.extract: twinkling sparks blink after a third of their life.
                Behaviour::Spark { twinkle: true, .. }
                    if p.age >= p.lifetime / 3 && ((p.age + p.lifetime) / 3) % 2 != 0 =>
                {
                    continue;
                }
                Behaviour::Shriek { delay } if delay > 0 => continue,
                _ => {}
            }
            let culled_geometry = if CULL {
                let wx = p.previous[0] + (p.position[0] - p.previous[0]) * partial_f64;
                let wy = p.previous[1] + (p.position[1] - p.previous[1]) * partial_f64;
                let wz = p.previous[2] + (p.position[2] - p.previous[2]) * partial_f64;
                let center = FVec3::new(
                    (wx - camera.x) as f32,
                    (wy - camera.y) as f32,
                    (wz - camera.z) as f32,
                );
                let size = p.quad_size(partial);
                // Every generated quad vertex is sqrt(2) * size from its center,
                // including the rotated two-quad particle types.
                let radius = f64::from(size.abs()) * std::f64::consts::SQRT_2 + 0.05;
                if let Some(frustum) = frustum {
                    if let Some(section_cache) = section_cache.as_mut() {
                        match section_cache.result([wx, wy, wz], camera, radius, frustum) {
                            SectionFrustumResult::Outside => continue,
                            SectionFrustumResult::Intersects
                                if !frustum.intersects_sphere(center, radius as f32) =>
                            {
                                continue;
                            }
                            SectionFrustumResult::Inside | SectionFrustumResult::Intersects => {}
                        }
                    } else if !frustum.intersects_sphere(center, radius as f32) {
                        continue;
                    }
                }
                if has_focal
                    && below_half_pixel(
                        radius,
                        f64::from(center.length_squared()),
                        pixel_focal_length,
                    )
                {
                    continue;
                }
                if occluded(
                    [wx - radius, wy - radius, wz - radius],
                    [wx + radius, wy + radius, wz + radius],
                ) {
                    continue;
                }
                Some((center, size))
            } else {
                None
            };
            // `SubmitNodeCollection.submitQuadParticleGroup`: the translucent
            // layer draws after translucent terrain, so a crumb of stained
            // glass cannot hide the glass behind it (`getLayer`).
            let (r, sprite_translucent) = match &p.sprite {
                Sprite::Index(i) => {
                    let Some(rect) = self.rects.get(*i as usize).copied().flatten() else {
                        continue;
                    };
                    let translucent = if p.additive || blend.is_some() {
                        false
                    } else {
                        p.ty.translucent_layer()
                            || matches!(p.behaviour, Behaviour::Controlled { translucent: true })
                            || matches!(p.behaviour, Behaviour::Mod { alpha, .. } if alpha != [1.0; 2])
                    };
                    (rect, translucent)
                }
                Sprite::Named(name) => {
                    let found = match last_named {
                        Some((prev, cached)) if prev == name.as_str() => cached,
                        _ => {
                            let entry = self.atlas.get(name).copied();
                            last_named = Some((name.as_str(), entry));
                            entry
                        }
                    };
                    let Some((rect, translucent)) = found else {
                        continue;
                    };
                    (rect, translucent)
                }
            };
            let (center, size) = culled_geometry.unwrap_or_else(|| {
                let wx = p.previous[0] + (p.position[0] - p.previous[0]) * partial_f64;
                let wy = p.previous[1] + (p.position[1] - p.previous[1]) * partial_f64;
                let wz = p.previous[2] + (p.position[2] - p.previous[2]) * partial_f64;
                (
                    FVec3::new(
                        (wx - camera.x) as f32,
                        (wy - camera.y) as f32,
                        (wz - camera.z) as f32,
                    ),
                    p.quad_size(partial),
                )
            });
            let mut alpha = p.rgba[3];
            // OverlayParticle.extract: the flash fades as it pulses.
            if p.ty == ParticleType::Flash {
                alpha = 0.6 - (p.age as f32 + partial - 1.0) * 0.25 * 0.5;
            }
            let mut rgb = [p.rgba[0], p.rgba[1], p.rgba[2]];
            match p.behaviour {
                Behaviour::FlyTowards { alpha: la, .. } => {
                    alpha = lifetime_alpha(la, p.age, p.lifetime, partial);
                }
                // ShriekParticle.extract: two tilted quads, fading out.
                Behaviour::Shriek { .. } => {
                    alpha = 1.0 - ((p.age as f32 + partial) / p.lifetime as f32).clamp(0.0, 1.0);
                }
                // DustColorTransitionParticle.lerpColors.
                Behaviour::Transition { from, to } => {
                    let t = (p.age as f32 + partial) / (p.lifetime as f32 + 1.0);
                    rgb = [
                        from[0] + (to[0] - from[0]) * t,
                        from[1] + (to[1] - from[1]) * t,
                        from[2] + (to[2] - from[2]) * t,
                    ];
                }
                _ => {}
            }
            let light = particle_light(p, partial, light_cache, light_at);
            let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
            let color = (c(alpha) << 24) | (c(rgb[2]) << 16) | (c(rgb[1]) << 8) | c(rgb[0]);
            let additive = p.additive || blend == Some(ParticleBlend::Additive);
            let overlay = if additive {
                crate::gfx::ADDITIVE_PARTICLE_OVERLAY
            } else if match blend {
                Some(ParticleBlend::Opaque) => false,
                Some(ParticleBlend::Translucent) => true,
                Some(_) | None => sprite_translucent,
            } {
                crate::gfx::TRANSLUCENT_PARTICLE_OVERLAY
            } else {
                0
            };
            let layer_hdr = overlay | (u32::from(hdr_tier(p.ty)) << 16);
            // A Polytone model's faces have corners of their own, which no record holds: from the
            // first one on, the frame's quads are vertices again, those recorded so far first, so
            // the stream keeps its order.
            if p.model.is_some()
                && !additive
                && let Some(records) = quads.take()
            {
                records.expand_into(out);
            }
            let target: &mut Vec<Vertex> = if additive {
                additive_guard.get_or_insert_with(|| {
                    let mut guard = self.additive.lock().unwrap_or_else(|e| e.into_inner());
                    if !*additive_cleared {
                        guard.clear();
                        *additive_cleared = true;
                    }
                    guard
                })
            } else {
                if !out_reserved {
                    out_reserved = true;
                    let remaining = particles.len() - idx;
                    let est_quads = if !CULL && frustum.is_none() {
                        remaining
                    } else {
                        (remaining / 2).max(1)
                    };
                    out.reserve(est_quads.min(MAX_INITIAL_PARTICLE_QUADS) * 4);
                }
                out
            };
            // A Polytone model particle: its model's faces, scaled by its size and turned as
            // its quad would be.
            if let Some(model) = &p.model {
                let rotation = particle_rotation(p, center, partial, basis.base);
                target.reserve(model.quads.len() * 4);
                for quad in &model.quads {
                    let Some(&(r, _)) = self.atlas.get(&quad.sprite) else {
                        continue;
                    };
                    let (du, dv) = (r.u1 - r.u0, r.v1 - r.v0);
                    let verts = array::from_fn::<_, 4, _>(|i| Vertex {
                        normal: [0; 4],
                        pos: (center + rotation * (quad.corners[i] * size)).to_array(),
                        uv: [r.u0 + du * quad.uv[i][0], r.v0 + dv * quad.uv[i][1]],
                        layer: layer_hdr,
                        color,
                        light,
                        glint_uv: [0.0, 0.0],
                    });
                    target.extend_from_slice(&verts);
                }
                continue;
            }
            // A quad that is not additive goes to the renderer as a record while it takes them.
            let mut target = QuadTarget {
                vertices: target,
                records: if additive { None } else { quads.as_deref_mut() },
            };
            let target = &mut target;
            let (du, dv) = (r.u1 - r.u0, r.v1 - r.v0);
            let uv = [
                r.u0 + du * p.uv[0],
                r.v0 + dv * p.uv[1],
                r.u0 + du * p.uv[2],
                r.v0 + dv * p.uv[3],
            ];
            match p.behaviour {
                Behaviour::Shriek { .. } => {
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_rotation_x(-std::f32::consts::FRAC_PI_3),
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_euler(
                            glam::EulerRot::YXZ,
                            -std::f32::consts::PI,
                            std::f32::consts::FRAC_PI_3,
                            0.0,
                        ),
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                }
                // VibrationSignalParticle.extract: two quads along the flight.
                Behaviour::Vibration {
                    rot,
                    rot_o,
                    pitch,
                    pitch_o,
                    ..
                } => {
                    let sway =
                        ((p.age as f32 + partial - std::f32::consts::TAU) * 0.05).sin() * 2.0;
                    let lerped_rot = rot_o + (rot - rot_o) * partial;
                    let lerped_pitch =
                        pitch_o + (pitch - pitch_o) * partial + std::f32::consts::FRAC_PI_2;
                    let q_sway = Quat::from_rotation_y(sway);
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_rotation_y(lerped_rot)
                            * Quat::from_rotation_x(-lerped_pitch)
                            * q_sway,
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                    emit_rotated_quad(
                        target,
                        center,
                        Quat::from_rotation_y(-std::f32::consts::PI + lerped_rot)
                            * Quat::from_rotation_x(lerped_pitch)
                            * q_sway,
                        size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                }
                _ if p.orientation != polytone_gpu::Orientation::Camera => {
                    let rotation = particle_rotation(p, center, partial, basis.base);
                    emit_rotated_quad(target, center, rotation, size, uv, layer_hdr, color, light);
                }
                _ if p.roll != 0.0 => {
                    let (sin, cos) = (p.o_roll + (p.roll - p.o_roll) * partial).sin_cos();
                    let a = cos + sin;
                    let b = cos - sin;
                    let d0 = (basis.right * a - basis.up * b) * size;
                    let d1 = (basis.right * b + basis.up * a) * size;
                    emit_quad(target, center, d0, d1, uv, layer_hdr, color, light);
                }
                _ => {
                    emit_quad(
                        target,
                        center,
                        basis.c0 * size,
                        basis.c1 * size,
                        uv,
                        layer_hdr,
                        color,
                        light,
                    );
                }
            }
        }
    }

    fn render_inner<const CULL: bool>(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        pixel_focal_length: f32,
        frustum: Option<&crate::gfx::JoinedFrusta>,
        occluded: &mut dyn FnMut([f64; 3], [f64; 3]) -> bool,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
        mut quads: Option<&mut ParticleQuads>,
    ) {
        if let Some(records) = quads.as_deref_mut() {
            records.clear();
            records.cut = out.len() as u32;
        }
        let live_count = self.len();
        let has_gpu = self.polytone_gpu.iter().any(|store| store.len() > 0);
        if live_count == 0 && !has_gpu {
            if self.has_additive.swap(false, Ordering::AcqRel) {
                self.additive
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
            }
            return;
        }
        let mut additive_cleared = !self.has_additive.swap(false, Ordering::AcqRel);
        let mut additive_guard: Option<MutexGuard<'_, Vec<Vertex>>> = None;

        if live_count > 0 {
            let mut small_light = [LightCacheSlot::EMPTY; SMALL_LIGHT_CACHE_SIZE];
            let mut dense_guard = (live_count > DENSE_LIGHT_CACHE_THRESHOLD).then(|| {
                self.dense_light_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
            });
            let mut light_cache = if let Some(guard) = dense_guard.as_mut() {
                let cache = guard.get_or_insert_with(DenseLightCache::new);
                let (entries, generation) = cache.begin_frame();
                FrameLightCache::new(entries, generation)
            } else {
                FrameLightCache::new(&mut small_light, 1)
            };
            // For single-group particle counts (up to MAX_PARTICLES), testing the
            // sphere directly against the frustum planes in registers is faster
            // than hashing a 3 KiB section cache (and avoids zeroing it per frame).
            let mut section_cache = (CULL && frustum.is_some() && live_count > MAX_PARTICLES)
                .then(ParticleSectionFrustumCache::default);
            let view = frustum.map(|f| f.pulled_back(PARTICLE_FRUSTUM_OFFSET));
            let basis = BillboardBasis::new(base);
            let has_focal = pixel_focal_length.is_finite() && pixel_focal_length > 0.0;
            if !self.particles.is_empty() {
                self.render_slice::<CULL>(
                    &self.particles,
                    None,
                    camera,
                    basis,
                    partial,
                    pixel_focal_length,
                    has_focal,
                    frustum,
                    view.as_ref(),
                    &mut section_cache,
                    occluded,
                    &mut light_cache,
                    light_at,
                    out,
                    &mut additive_guard,
                    &mut additive_cleared,
                    &mut quads,
                );
            }
            for group in &self.groups {
                if !group.particles.is_empty() {
                    self.render_slice::<CULL>(
                        &group.particles,
                        Some(group.blend),
                        camera,
                        basis,
                        partial,
                        pixel_focal_length,
                        has_focal,
                        frustum,
                        view.as_ref(),
                        &mut section_cache,
                        occluded,
                        &mut light_cache,
                        light_at,
                        out,
                        &mut additive_guard,
                        &mut additive_cleared,
                        &mut quads,
                    );
                }
            }
        }
        if has_gpu {
            let mut gpu_light_cache = ParticleLightCache::default();
            let additive = additive_guard.get_or_insert_with(|| {
                let mut guard = self.additive.lock().unwrap_or_else(|e| e.into_inner());
                if !additive_cleared {
                    guard.clear();
                    additive_cleared = true;
                }
                guard
            });
            for store in &self.polytone_gpu {
                if store.len() > 0 {
                    store.render(
                        &self.atlas,
                        camera,
                        base,
                        self.polytone_ticks,
                        partial,
                        &mut gpu_light_cache,
                        light_at,
                        out,
                        additive,
                    );
                }
            }
        }
        let produced_additive = additive_guard.as_ref().is_some_and(|v| !v.is_empty());
        drop(additive_guard);
        if !additive_cleared {
            self.additive
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        } else if produced_additive {
            self.has_additive.store(true, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy)]
struct BillboardBasis {
    right: FVec3,
    up: FVec3,
    c0: FVec3,
    c1: FVec3,
    base: Quat,
}

impl BillboardBasis {
    #[inline]
    fn new(base: Quat) -> Self {
        Self {
            right: base * FVec3::X,
            up: base * FVec3::Y,
            c0: base * FVec3::new(1.0, -1.0, 0.0),
            c1: base * FVec3::new(1.0, 1.0, 0.0),
            base,
        }
    }
}

#[inline]
fn particle_rotation(p: &Particle, center: FVec3, partial: f32, base: Quat) -> Quat {
    if p.orientation != polytone_gpu::Orientation::Camera {
        // A custom particle's `movement_aligned` quad has its texture's top against
        // its motion (measured in Java: a light ray rising toward the noon sun hangs
        // below the leaves it starts at); a GPU particle's has it along its motion.
        let velocity = -FVec3::new(
            p.velocity[0] as f32,
            p.velocity[1] as f32,
            p.velocity[2] as f32,
        );
        let roll = p.o_roll + (p.roll - p.o_roll) * partial;
        polytone_gpu::orient(p.orientation, center, velocity, roll, base)
    } else if p.roll != 0.0 {
        base * Quat::from_rotation_z(p.o_roll + (p.roll - p.o_roll) * partial)
    } else {
        base
    }
}

#[inline(always)]
fn particle_light(
    p: &Particle,
    partial: f32,
    light_cache: &mut FrameLightCache<'_>,
    light_at: &dyn Fn([i32; 3]) -> u8,
) -> u32 {
    match p.light {
        Light::World => {
            let packed = light_cache.get(ParticleLevel::block_at(p.position), light_at);
            u32::from(packed & 0xF0) | (u32::from(packed & 0x0F) << 12)
        }
        Light::FullBright => 240 | (240 << 8),
        Light::Block15 => {
            let packed = light_cache.get(ParticleLevel::block_at(p.position), light_at);
            u32::from(packed & 0xF0) | (240 << 8)
        }
        Light::Firefly => {
            let block_light =
                (255.0 * fade_amount(p.lifetime_progress(p.age as f32 + partial), 0.1, 0.3)) as u32;
            block_light << 8
        }
        _ => {
            let packed = light_cache.get(ParticleLevel::block_at(p.position), light_at);
            let (sky_light, block_light) = p.light_coords(
                partial,
                u32::from(packed & 0xF0),
                u32::from(packed & 0x0F) * 16,
            );
            sky_light | (block_light << 8)
        }
    }
}

/// Where a particle's quads go: its vertices, or records for the renderer to expand.
struct QuadTarget<'a> {
    vertices: &'a mut Vec<Vertex>,
    records: Option<&'a mut ParticleQuads>,
}

/// One quad with corners `center ± d0` and `center ± d1` ([`ParticleQuad`]): a record where the
/// target takes them for its layer, its vertices otherwise.
#[inline(always)]
fn emit_quad(
    target: &mut QuadTarget<'_>,
    center: FVec3,
    d0: FVec3,
    d1: FVec3,
    uv: [f32; 4],
    layer: u32,
    color: u32,
    light: u32,
) {
    let quad = ParticleQuad {
        center: center.to_array(),
        layer,
        d0: d0.to_array(),
        color,
        d1: d1.to_array(),
        light,
        uv,
    };
    match target
        .records
        .as_deref_mut()
        .and_then(|records| records.list(layer))
    {
        Some(list) => list.push(quad),
        None => target.vertices.extend_from_slice(&quad.vertices()),
    }
}

#[inline]
fn emit_rotated_quad(
    target: &mut QuadTarget<'_>,
    center: FVec3,
    rotation: Quat,
    size: f32,
    uv: [f32; 4],
    layer: u32,
    color: u32,
    light: u32,
) {
    let d0 = rotation * FVec3::new(1.0, -1.0, 0.0) * size;
    let d1 = rotation * FVec3::new(1.0, 1.0, 0.0) * size;
    emit_quad(target, center, d0, d1, uv, layer, color, light);
}
/// How brightly particle `ty` shines in HDR output, as `mesher::hdr_tier`: flames,
/// glowing drops and fireworks, not their smoke.
fn hdr_tier(ty: ParticleType) -> u8 {
    use ParticleType as P;
    match ty {
        P::Flame
        | P::SoulFireFlame
        | P::CopperFireFlame
        | P::SmallFlame
        | P::Lava
        | P::DrippingLava
        | P::FallingLava
        | P::LandingLava
        | P::DrippingDripstoneLava
        | P::FallingDripstoneLava => crate::mesher::INCANDESCENT,
        P::DrippingObsidianTear | P::FallingObsidianTear | P::LandingObsidianTear => {
            crate::mesher::LOW
        }
        // FireworkParticles: the sparks and the flash of the burst.
        P::Firework | P::Flash => crate::mesher::BRIGHT,
        _ => 0,
    }
}
/// `Particle.LifetimeAlpha.currentAlphaForAge`.
fn lifetime_alpha(a: [f32; 4], age: i32, lifetime: i32, partial: f32) -> f32 {
    let t = ((age as f32 + partial) / lifetime as f32 - a[2]) / (a[3] - a[2]);
    if (a[0] - a[1]).abs() < 1.0e-5 {
        a[0]
    } else {
        a[0] + (a[1] - a[0]) * t.clamp(0.0, 1.0)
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

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tick_bench;
