//! Lightning (`ServerLevel.tickThunder`, `LightningBolt`): strikes on the
//! highest motion-blocking block or a living entity under open sky nearby,
//! skeleton trap horses, fire, `thunderHit`, lightning rods, sky flash,
//! sounds, and advancement triggers.
use horizon_client::{
    advancements::EntityView,
    items::Items,
    mobs::{Damage, DamageKind, Mob, Species, conversion},
    random_source,
    world::World,
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::{EntityRandom, RandomSource},
};
use horizon_items::blocks::BlockFacts;
use horizon_world::{
    level::Ticks,
    registry::{BlockRegistry, BlockStateId},
};

/// A live lightning bolt in a level.
pub struct Bolt {
    /// The entity id a server's players know it by (0 until it has one).
    pub id: u32,
    /// The UUID an NBT summon gave it (`Entity.load`'s `UUID`): while the
    /// bolt lives another summon carrying it is refused as a duplicate.
    /// None for a bolt no compound named (weather, trident, channelled).
    pub uuid: Option<[i32; 4]>,
    pub at: [f64; 3],
    life: i32,
    flashes: i32,
    seed: i64,
    /// The bolt's own random (`Entity.random`): its seed, flashes, flash
    /// timing, fire spots and thunder pitch draw from it, never the level's.
    random: EntityRandom,
    visual_only: bool,
    /// Mooshrooms and copper golems change once per bolt.
    converted: Vec<u32>,
    /// The mobs it has struck (`hitEntities`).
    hit: Vec<u32>,
    /// The dropped items in the strike box (`hitEntities` holds every entity).
    hit_items: Vec<u32>,
    /// Items a cushion dropped under it, spared for 20 ticks
    /// (`Cushion.dropItem`: `setInvulnerableTime(20)`).
    spared: Vec<u32>,
    /// Blocks it set on fire (`blocksSetOnFire`).
    fires: i32,
    /// The player who channelled it (`LightningBolt.cause`): `Some(None)` for
    /// the host, `Some(Some(conn))` for a guest.
    pub cause: Option<Option<u32>>,
}

impl Bolt {
    /// Construct a fresh lightning bolt using the vanilla constructor RNG order (`seed`, `flashes`).
    pub fn new(id: u32, at: [f64; 3], visual_only: bool) -> Self {
        let mut random = EntityRandom::own(random_source::entity());
        let seed = random.next_long();
        let flashes = random.next_int_bound(3).unwrap_or(0) + 1;
        Self {
            id,
            uuid: None,
            at,
            life: 2,
            flashes,
            seed,
            random,
            visual_only,
            converted: Vec::new(),
            hit: Vec::new(),
            hit_items: Vec::new(),
            spared: Vec::new(),
            fires: 0,
            cause: None,
        }
    }

    /// Remaining life ticks of this bolt.
    pub fn life(&self) -> i32 {
        self.life
    }

    /// Branching-geometry random seed of this bolt.
    pub fn seed(&self) -> i64 {
        self.seed
    }

    /// Number of blocks this bolt set on fire (`blocksSetOnFire`).
    pub fn fires(&self) -> i32 {
        self.fires
    }

    /// A spent bolt at `at`, for tests that call `thunder_hit` directly.
    pub fn struck_at(id: u32, at: [f64; 3]) -> Self {
        Self {
            id,
            uuid: None,
            at,
            life: 0,
            flashes: 0,
            seed: 0,
            random: EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
            visual_only: false,
            converted: Vec::new(),
            hit: Vec::new(),
            hit_items: Vec::new(),
            spared: Vec::new(),
            fires: 0,
            cause: None,
        }
    }
}

/// Minimal player geometry for [`players_to_strike`].
pub struct StrikePlayer {
    pub alive: bool,
    pub position: Vec3,
    pub bounds: Aabb,
}

/// The box `LightningBolt.tick` collects the `LightningStrikeTrigger` bystanders from: 15 blocks
/// around the bolt, 15 down and `6 + 15` up.
pub fn in_viewer_box(bolt: [f64; 3], p: [f64; 3]) -> bool {
    (p[0] - bolt[0]).abs() <= 15.0
        && (p[2] - bolt[2]).abs() <= 15.0
        && p[1] >= bolt[1] - 15.0
        && p[1] <= bolt[1] + 21.0
}

/// Whether `p` falls inside the bolt's strike box (`thunderHit` reaches 3 blocks, 9 up).
pub fn viewer_struck(at: [f64; 3], p: [f64; 3]) -> bool {
    (p[0] - at[0]).abs() <= 3.0
        && (p[2] - at[2]).abs() <= 3.0
        && p[1] >= at[1] - 3.0
        && p[1] <= at[1] + 9.0
}

/// `thunderHit` AABB around strike position `at`.
pub fn strike_box(at: [f64; 3]) -> Aabb {
    Aabb::new(
        Vec3::new(at[0] - 3.0, at[1] - 3.0, at[2] - 3.0),
        Vec3::new(at[0] + 3.0, at[1] + 9.0, at[2] + 3.0),
    )
}

/// Whether an entity standing at `p` (half width `w`, height `h`) meets `strike`.
pub fn entity_meets_strike(strike: Aabb, p: [f64; 3], w: f64, h: f64) -> bool {
    strike.intersects(Aabb::new(
        Vec3::new(p[0] - w, p[1], p[2] - w),
        Vec3::new(p[0] + w, p[1] + h, p[2] + w),
    ))
}

/// `ServerLevel.tickThunder` -> `Level.getBlockRandomPos(minX, 0, minZ, 15)`:
/// picks the strike column from the level's separate `randValue` LCG.
pub fn thunder_strike_column(ticks: &mut Ticks, cx: i32, cz: i32) -> (i32, i32) {
    let r = ticks.block_random_pos(cx * 16, 0, cz * 16, 15);
    (r.x, r.z)
}

/// The block an entity's feet are in (`Entity.blockPosition`).
pub fn block_position(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}

/// `findLightningTargetAround`'s search box:
/// `AABB.encapsulatingFullBlocks(center, center.atY(level.getMaxY() + 1)).inflate(3)`.
pub fn lightning_search_box([x, top, z]: [i32; 3], max_y: i32) -> Aabb {
    Aabb::new(
        Vec3::new(f64::from(x - 3), f64::from(top - 3), f64::from(z - 3)),
        Vec3::new(f64::from(x + 4), f64::from(max_y + 5), f64::from(z + 4)),
    )
}

/// The players `findLightningTargetAround` may strike: each of `players` that
/// is alive (`isAlive`: spectators too), whose box meets `search`, under open
/// sky at its block position (`sees_sky`).
pub fn players_to_strike(
    players: impl IntoIterator<Item = StrikePlayer>,
    search: Aabb,
    sees_sky: impl Fn([i32; 3]) -> bool,
) -> Vec<[i32; 3]> {
    players
        .into_iter()
        .filter(|p| p.alive && search.intersects(p.bounds))
        .map(|p| block_position(p.position))
        .filter(|p| sees_sky(*p))
        .collect()
}

/// `ServerLevel.isThundering` with `Level.canHaveWeather`.
pub fn thundering_now(
    rain: f32,
    thunder: f32,
    sky_light: bool,
    has_ceiling: bool,
    is_end: bool,
    world_debug: bool,
) -> bool {
    let weather = sky_light && !has_ceiling && !is_end;
    rain > 0.2 && thunder > 0.9 && weather && !world_debug
}

/// Whether `state` belongs to the world's `#minecraft:lightning_rods`.
pub fn in_lightning_rods_tag(items: &Items, facts: &BlockFacts, state: BlockStateId) -> bool {
    items
        .block_tags
        .get("minecraft:lightning_rods")
        .is_some_and(|rods| rods.contains(&*facts.get(state).name))
}

/// `ServerLevel.findLightningRod`: closest lightning-rod POI within 128 blocks of `center`
/// at the top (`WORLD_SURFACE`) of its column; the strike lands one above it.
pub fn find_lightning_rod(
    world: &World,
    facts: &BlockFacts,
    registry: &BlockRegistry,
    center: [i32; 3],
) -> Option<[i32; 3]> {
    const RANGE: i32 = 128;
    let mut is_rod: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
    let mut best: Option<(i64, [i32; 3])> = None;
    let (cx0, cz0) = ((center[0] - RANGE) >> 4, (center[2] - RANGE) >> 4);
    let (cx1, cz1) = ((center[0] + RANGE) >> 4, (center[2] + RANGE) >> 4);
    for cx in cx0..=cx1 {
        for cz in cz0..=cz1 {
            let Some(chunk) = world.chunks.get(&(cx, cz)) else {
                continue;
            };
            for (i, section) in chunk.sections.iter().enumerate() {
                let mut rod = |state: u32| {
                    *is_rod.entry(state).or_insert_with(|| {
                        registry.state(BlockStateId(state)).is_some_and(|s| {
                            horizon_world::poi::saved_poi(s)
                                == Some(horizon_world::poi::PoiType::LightningRod)
                        })
                    })
                };
                if !section.blocks.maybe_has(&mut rod) {
                    continue;
                }
                let base_y = world.bottom_y() + 16 * i as i32;
                for j in 0..4096 {
                    if !rod(section.get(j)) {
                        continue;
                    }
                    let p = [
                        cx * 16 + (j & 15) as i32,
                        base_y + (j >> 8) as i32,
                        cz * 16 + ((j >> 4) & 15) as i32,
                    ];
                    let d = [p[0] - center[0], p[1] - center[1], p[2] - center[2]]
                        .map(|d| i64::from(d) * i64::from(d))
                        .iter()
                        .sum::<i64>();
                    if d > i64::from(RANGE * RANGE) || best.is_some_and(|(b, _)| d >= b) {
                        continue;
                    }
                    let surface = world.world_surface(p[0], p[2], |s| facts.is_air(s));
                    if p[1] == surface - 1 {
                        best = Some((d, p));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| [p[0], p[1] + 1, p[2]])
}

/// Level event 3002 spark axis for a lightning rod's `facing` property.
pub fn rod_spark_axis(facing: Option<&str>) -> i32 {
    match facing {
        Some("east" | "west") => 0,
        Some("north" | "south") => 2,
        _ => 1,
    }
}

/// Host surface required by lightning gameplay ticks, targeting, fire, and hits.
pub trait LightningHost {
    fn world(&self) -> &World;
    fn world_mut(&mut self) -> &mut World;
    fn block_ticks_mut(&mut self) -> &mut Ticks;
    fn facts(&self) -> &BlockFacts;
    fn registry(&self) -> &BlockRegistry;
    fn bolts(&self) -> &[Bolt];
    fn bolts_mut(&mut self) -> &mut Vec<Bolt>;
    fn is_remote(&self) -> bool;
    fn difficulty(&self) -> u8;
    fn spawn_mobs_rule(&self) -> bool;
    fn is_raining_at(&mut self, pos: BlockPos) -> bool;
    fn local_effective_difficulty(&self, pos: [f64; 3]) -> f32;
    fn in_lightning_rods_tag(&self, state: BlockStateId) -> bool;
    fn lightning_strike_allowed(
        &mut self,
        player: Option<u128>,
        pos: [i32; 3],
        cause: &str,
    ) -> bool;
    fn spawn_trap_horse(&mut self, at: [f64; 3]);
    fn motion_blocking_top(&mut self, x: i32, z: i32) -> i32;
    fn living_strike_candidates(&self, search: Aabb) -> Vec<[i32; 3]>;
    fn post_lightning_strike_event(&mut self, at: [f64; 3]);
    fn increment_lightning_seen(&mut self, index: usize);
    fn take_entity_id(&mut self) -> u32;
    fn can_spread_fire_around(&mut self, origin: BlockPos) -> bool;
    fn fire_state_if_survives(&mut self, at: BlockPos) -> Option<BlockStateId>;
    fn block_ignite_allowed(&mut self, at: BlockPos, cause: &'static str) -> bool;
    fn level_set_block(&mut self, pos: [i32; 3], state: BlockStateId);
    fn play_sound(&mut self, sound: &str, pos: [f64; 3], volume: f32, pitch: f32);
    fn set_sky_flash(&mut self);
    fn is_lightning_rod_block(&self, state: BlockStateId) -> bool;
    fn schedule_rod_unpower_and_update(&mut self, pos: BlockPos, state: BlockStateId);
    fn level_event_at(&mut self, event: i32, pos: [i32; 3], data: i32);
    fn thunder_strike_chunk(&mut self, cx: i32, cz: i32);
    fn tick_fresh_bolts(&mut self, spawned_from: usize);
    fn lightning_target(&mut self, x: i32, z: i32) -> Option<[i32; 3]>;
    fn find_lightning_rod(&self, center: [i32; 3]) -> Option<[i32; 3]>;
    fn spawn_bolt(&mut self, at: [f64; 3], visual_only: bool);
    fn tick_one_bolt(&mut self, b: &mut Bolt) -> bool;
    fn bolt_fire(&mut self, at: [f64; 3], extra: i32, random: &mut EntityRandom) -> i32;
    fn strike_rod(&mut self, at: [f64; 3]);
    fn bolt_clear_copper(&mut self, at: [f64; 3]);
    fn trigger_channeled_lightning_for_cause(&mut self, cause: Option<u32>, struck: &[EntityView]);
    fn lightning_strike_triggers(&mut self, b: &Bolt);
    fn thunder_hit(&mut self, b: &mut Bolt) -> Vec<EntityView>;
    fn lightning_may_strike(&mut self, entity: u32, bolt: u32) -> bool;
    fn mobs(&self) -> &[Mob];
    fn mob_mut(&mut self, index: usize) -> &mut Mob;
    fn mob_by_id_mut(&mut self, id: u32) -> Option<&mut Mob>;
    fn convert_struck_mob(
        &mut self,
        old: &Mob,
        outcome: &str,
        params: conversion::Params,
    ) -> Option<u32>;
    fn damage_mob(&mut self, index: usize, amount: f32, damage: Damage);
    fn force_meta(&mut self, id: u32, index: u8);
    fn settle_creaking_hurt(&mut self, id: u32);
}

/// `ServerChunkCache.tickSpawningChunk`'s thunder rolls over `chunks`
/// (already filtered to random-ticking chunks), drawing from the level
/// random in chunk order.
pub fn thunder_pass<H: LightningHost + ?Sized>(host: &mut H, chunks: &[(i32, i32)]) {
    let spawned_from = host.bolts().len();
    for &(cx, cz) in chunks {
        if host.world_mut().random.next_int_bound(100_000).unwrap_or(1) != 0 {
            continue;
        }
        host.thunder_strike_chunk(cx, cz);
    }
    host.tick_fresh_bolts(spawned_from);
}

/// The strike half of `ServerLevel.tickThunder` after the 1-in-100,000
/// roll for chunk `(cx, cz)` succeeds.
pub fn thunder_strike_chunk<H: LightningHost + ?Sized>(host: &mut H, cx: i32, cz: i32) {
    let (x, z) = thunder_strike_column(host.block_ticks_mut(), cx, cz);
    let Some(pos) = host.lightning_target(x, z) else {
        return;
    };
    let p = BlockPos::new(pos[0], pos[1], pos[2]);
    if !host.is_raining_at(p) {
        return;
    }
    let difficulty = f64::from(host.local_effective_difficulty([
        f64::from(pos[0]),
        f64::from(pos[1]),
        f64::from(pos[2]),
    ]));
    let below = host.world().block(pos[0], pos[1] - 1, pos[2]);
    let trap = host.spawn_mobs_rule()
        && host.world_mut().random.next_double() < difficulty * 0.01
        && !host.in_lightning_rods_tag(below);
    if !host.lightning_strike_allowed(None, pos, "weather") {
        return;
    }
    if trap {
        let at = [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])];
        host.spawn_trap_horse(at);
    }
    let at = [
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]),
        f64::from(pos[2]) + 0.5,
    ];
    host.spawn_bolt(at, trap);
}

/// A weather bolt joins before this tick's entity ticks, so its first tick runs now.
pub fn tick_fresh_bolts<H: LightningHost + ?Sized>(host: &mut H, spawned_from: usize) {
    if host.bolts().len() > spawned_from {
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let mut fresh: Vec<Bolt> = host.bolts_mut().drain(spawned_from..).collect();
        fresh.retain_mut(|b| host.tick_one_bolt(b));
        host.bolts_mut().extend(fresh);
    }
}

/// `findLightningTargetAround`: closest lightning rod, else a living entity under open sky,
/// else the top of the column.
pub fn lightning_target<H: LightningHost + ?Sized>(
    host: &mut H,
    x: i32,
    z: i32,
) -> Option<[i32; 3]> {
    if !host.world().loaded(x, z) {
        return None;
    }
    let top_y = host.motion_blocking_top(x, z);
    if let Some(rod) = host.find_lightning_rod([x, top_y, z]) {
        return Some(rod);
    }
    let search = lightning_search_box([x, top_y, z], host.world().top_y() - 1);
    let candidates = host.living_strike_candidates(search);
    if !candidates.is_empty() {
        let i = host
            .world_mut()
            .random
            .next_int_bound(candidates.len() as i32)
            .unwrap_or(0) as usize;
        return Some(candidates[i]);
    }
    Some([x, top_y, z])
}

/// Spawn a server lightning bolt at `at`.
pub fn spawn_bolt<H: LightningHost + ?Sized>(host: &mut H, at: [f64; 3], visual_only: bool) {
    host.post_lightning_strike_event(at);
    host.increment_lightning_seen(0);
    let id = host.take_entity_id();
    host.bolts_mut().push(Bolt::new(id, at, visual_only));
}

/// `ClientLevel.addEntity` for a server's lightning bolt: on a client it only flashes,
/// sounds and draws.
pub fn spawn_remote_bolt<H: LightningHost + ?Sized>(host: &mut H, id: u32, at: [f64; 3]) {
    host.bolts_mut().retain(|b| b.id != id);
    host.increment_lightning_seen(0);
    host.bolts_mut().push(Bolt::new(id, at, true));
}

/// `LightningBolt.spawnFire`: fire at the strike point and `extra` random neighbours.
pub fn bolt_fire<H: LightningHost + ?Sized>(
    host: &mut H,
    at: [f64; 3],
    extra: i32,
    random: &mut EntityRandom,
) -> i32 {
    let mut set = 0;
    let base = [
        at[0].floor() as i32,
        at[1].floor() as i32,
        at[2].floor() as i32,
    ];
    let origin = BlockPos::new(base[0], base[1], base[2]);
    if !host.can_spread_fire_around(origin) {
        return 0;
    }
    let mut spots = vec![base];
    for _ in 0..extra {
        let mut d = || random.next_int_bound(3).unwrap_or(1) - 1;
        spots.push([base[0] + d(), base[1] + d(), base[2] + d()]);
    }
    for p in spots {
        let state = host.world().block(p[0], p[1], p[2]);
        if !host.facts().is_air(state) {
            continue;
        }
        let at = BlockPos::new(p[0], p[1], p[2]);
        if let Some(fire) = host.fire_state_if_survives(at) {
            if !host.block_ignite_allowed(at, "lightning") {
                continue;
            }
            host.level_set_block(p, fire);
            set += 1;
        }
    }
    set
}

/// `LightningBolt.tick` for every bolt.
pub fn tick_bolts<H: LightningHost + ?Sized>(host: &mut H) {
    let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
    let mut bolts = std::mem::take(host.bolts_mut());
    bolts.retain_mut(|b| host.tick_one_bolt(b));
    bolts.append(host.bolts_mut());
    *host.bolts_mut() = bolts;
}

/// One bolt's tick (`LightningBolt.tick`); false once it is done.
pub fn tick_one_bolt<H: LightningHost + ?Sized>(host: &mut H, b: &mut Bolt) -> bool {
    if b.life == 2 {
        let pitch = 0.8 + b.random.next_float() * 0.2;
        host.play_sound(
            "minecraft:entity.lightning_bolt.thunder",
            b.at,
            10000.0,
            pitch,
        );
        let pitch = 0.5 + b.random.next_float() * 0.2;
        host.play_sound("minecraft:entity.lightning_bolt.impact", b.at, 2.0, pitch);
        if !b.visual_only {
            if host.difficulty() >= 2 {
                let set = host.bolt_fire(b.at, 4, &mut b.random);
                b.fires += set;
            }
            host.strike_rod(b.at);
        }
        if !host.is_remote() {
            host.bolt_clear_copper(b.at);
        }
    }
    b.life -= 1;
    if b.life < 0 {
        if b.flashes == 0 {
            host.lightning_strike_triggers(b);
            return false;
        }
        if b.life < -b.random.next_int_bound(10).unwrap_or(0) {
            b.flashes -= 1;
            b.life = 1;
            b.seed = b.random.next_long();
            if !b.visual_only {
                let set = host.bolt_fire(b.at, 0, &mut b.random);
                b.fires += set;
            }
        }
    }
    if b.life >= 0 {
        host.set_sky_flash();
        if !b.visual_only {
            let struck = host.thunder_hit(b);
            if let Some(cause) = b.cause {
                host.trigger_channeled_lightning_for_cause(cause, &struck);
            }
        }
    }
    true
}

/// `LightningRodBlock.onLightningStrike`: powered for 8 ticks with level event 3002 along the rod.
pub fn strike_rod<H: LightningHost + ?Sized>(host: &mut H, at: [f64; 3]) {
    let p = [
        at[0].floor() as i32,
        (at[1] - 1.0e-6).floor() as i32,
        at[2].floor() as i32,
    ];
    let state = host.world().block(p[0], p[1], p[2]);
    if !host.is_lightning_rod_block(state) {
        return;
    }
    if let Some(mut s) = host.registry().state(state).cloned() {
        s.properties.insert("powered".into(), "true".into());
        if let Some(powered) = host.registry().id(&s) {
            host.level_set_block(p, powered);
            host.schedule_rod_unpower_and_update(BlockPos::new(p[0], p[1], p[2]), state);
        }
        let axis = rod_spark_axis(s.properties.get("facing").map(String::as_str));
        host.level_event_at(3002, p, axis);
    }
}

/// `Entity.thunderHit` for living mob `id` struck by bolt `bolt` at `at`.
pub fn thunder_hit_mob<H: LightningHost + ?Sized>(
    host: &mut H,
    id: u32,
    bolt: u32,
    at: [f64; 3],
    converted: &mut Vec<u32>,
    powered: &mut Vec<u32>,
    burn: bool,
) -> Option<bool> {
    host.mobs().iter().position(|m| m.id == id && m.alive())?;
    if !host.lightning_may_strike(id, bolt) {
        return Some(false);
    }
    let index = host.mobs().iter().position(|m| m.id == id && m.alive())?;
    let peaceful = host.difficulty() == 0;
    let outcome = match host.mobs()[index].species() {
        Species::Pig if !peaceful => Some("minecraft:zombified_piglin"),
        Species::Villager if !peaceful => Some("minecraft:witch"),
        _ => None,
    };
    if let Some(outcome) = outcome {
        let old = host.mobs()[index].clone();
        let params = conversion::Params {
            keep_equipment: false,
            preserve_can_pick_up_loot: old.species() == Species::Pig,
        };
        if let Some(new_id) = host.convert_struck_mob(&old, outcome, params) {
            if !burn && let Some(new) = host.mob_by_id_mut(new_id) {
                new.fire_ticks = old.fire_ticks;
            }
            return Some(true);
        }
    }
    let index = host.mobs().iter().position(|m| m.id == id && m.alive())?;
    let damage = Damage {
        kind: DamageKind::LightningBolt,
        attacker: None,
        from: Some(at),
        attacker_species: None,
        direct: false,
        direct_on_fire: false,
    };
    let species = host.mobs()[index].species();
    let mob_at = {
        let m = &host.mobs()[index];
        [m.position.x, m.position.y, m.position.z]
    };
    match species {
        Species::Mooshroom => {
            if !converted.contains(&id) {
                converted.push(id);
                let m = host.mob_mut(index);
                m.extra.variant = 1 - m.extra.variant.min(1);
                host.play_sound("minecraft:entity.mooshroom.convert", mob_at, 2.0, 1.0);
            }
            return Some(true);
        }
        Species::Turtle => {
            host.damage_mob(index, f32::MAX, damage);
            return Some(true);
        }
        Species::Creeper => {
            host.mob_mut(index).extra.charged = true;
            powered.push(id);
        }
        Species::CopperGolem if !converted.contains(&id) => {
            converted.push(id);
            let m = host.mob_mut(index);
            if m.extra.variant > 0 {
                m.extra.vector[0] = -1.0;
                m.extra.variant =
                    horizon_client::mobs::copper_golem::weather_previous(m.extra.variant);
                host.force_meta(id, 16);
            }
        }
        _ => {}
    }
    let fire_ticks = {
        let m = host.mob_mut(index);
        let fire_ticks = m.fire_ticks;
        m.fire_ticks += 1;
        if m.fire_ticks == 0 {
            m.ignite_for_ticks(160);
        }
        fire_ticks
    };
    host.damage_mob(index, 5.0, damage);
    host.settle_creaking_hurt(id);
    if !burn && let Some(m) = host.mob_by_id_mut(id) {
        m.fire_ticks = fire_ticks;
    }
    Some(true)
}

/// Accessors for a bolt's hit/conversion/spare tracking lists used by `thunder_hit`.
impl Bolt {
    pub fn record_hit_mob(&mut self, id: u32) {
        self.hit.push(id);
    }
    pub fn was_mob_hit(&self, id: u32) -> bool {
        self.hit.contains(&id)
    }
    pub fn record_hit_item(&mut self, id: u32) {
        self.hit_items.push(id);
    }
    pub fn was_item_hit(&self, id: u32) -> bool {
        self.hit_items.contains(&id)
    }
    pub fn extend_spared(&mut self, ids: impl IntoIterator<Item = u32>) {
        self.spared.extend(ids);
    }
    pub fn is_spared(&self, id: u32) -> bool {
        self.spared.contains(&id)
    }
    pub fn converted_mut(&mut self) -> &mut Vec<u32> {
        &mut self.converted
    }
    pub fn hit_mobs_mut(&mut self) -> &mut Vec<u32> {
        &mut self.hit
    }
}

#[cfg(test)]
mod tests;
