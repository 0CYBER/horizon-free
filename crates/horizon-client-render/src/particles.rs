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

mod view_cull;
use view_cull::{PARTICLE_FRUSTUM_OFFSET, ParticleSectionFrustumCache, SectionFrustumResult};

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
    /// Per-axis Euler rotation `(x_rot, y_rot, z_rot)` in radians and its previous-tick
    /// value for `Orientation::Euler`.
    euler_rot: [f32; 3],
    o_euler_rot: [f32; 3],
    /// World-space render offset (`offset: [x, y, z]`) applied when drawing and culling.
    render_offset: [f32; 3],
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
}

include!("particles/placement.rs");
include!("particles/particle.rs");
include!("particles/factory.rs");
include!("particles/tick.rs");
include!("particles/render.rs");

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tick_bench;
