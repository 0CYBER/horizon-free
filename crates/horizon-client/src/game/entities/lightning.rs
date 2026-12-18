//! Lightning (`ServerLevel.tickThunder`, `LightningBolt`,
//! `LightningBoltRenderer`): strikes on the highest motion-blocking block or
//! a living entity under open sky nearby, skeleton trap horses, fire,
//! `thunderHit` (damage and burning, charged creepers, zombified piglins,
//! witches, mooshroom colours, turtles, burnt items), lightning rods, the sky
//! flash, the sounds and the branching additive bolt.
use super::{
    Game,
    commands::Target,
    entity::{
        Entity as _, EntityHandle, ThunderHit, entity_lists_of, for_each_entity, with_entity,
    },
    minecarts::CartHit,
};
use horizon_client::advancements::EntityView;
use horizon_client::mobs::{Damage, DamageKind, Species};
use horizon_client::random_source;

use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::{EntityRandom, RandomSource},
};
use horizon_world::level::Ticks;

pub(super) struct Bolt {
    /// The entity id a server's players know it by (0 until it has one).
    pub id: u32,
    /// The UUID an NBT summon gave it (`Entity.load`'s `UUID`): while the
    /// bolt lives another summon carrying it is refused as a duplicate.
    /// None for a bolt no compound named (weather, trident, channelled).
    pub(super) uuid: Option<[i32; 4]>,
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
/// The box `LightningBolt.tick` collects the `LightningStrikeTrigger` bystanders from: 15 blocks
/// around the bolt, 15 down and `6 + 15` up.
fn in_viewer_box(bolt: [f64; 3], p: [f64; 3]) -> bool {
    (p[0] - bolt[0]).abs() <= 15.0
        && (p[2] - bolt[2]).abs() <= 15.0
        && p[1] >= bolt[1] - 15.0
        && p[1] <= bolt[1] + 21.0
}

/// `ServerLevel.tickThunder` -> `Level.getBlockRandomPos(minX, 0, minZ, 15)`:
/// picks the strike column from the level's separate `randValue` LCG.
fn thunder_strike_column(ticks: &mut Ticks, cx: i32, cz: i32) -> (i32, i32) {
    let r = ticks.block_random_pos(cx * 16, 0, cz * 16, 15);
    (r.x, r.z)
}

/// The block an entity's feet are in (`Entity.blockPosition`).
fn block_position(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}

/// `findLightningTargetAround`'s search box:
/// `AABB.encapsulatingFullBlocks(center, center.atY(level.getMaxY() + 1)).inflate(3)`,
/// with `center` the column's motion-blocking top and `max_y` the level's
/// highest block Y (`Level.getMaxY`). It spans `[x - 3, x + 4)`, `[top - 3,
/// max_y + 5)` and `[z - 3, z + 4)`.
fn lightning_search_box([x, top, z]: [i32; 3], max_y: i32) -> Aabb {
    Aabb::new(
        Vec3::new(f64::from(x - 3), f64::from(top - 3), f64::from(z - 3)),
        Vec3::new(f64::from(x + 4), f64::from(max_y + 5), f64::from(z + 4)),
    )
}

/// The players `findLightningTargetAround` may strike: each of `players` that
/// is alive (`isAlive`: spectators too), whose box meets `search`, under open
/// sky at its block position (`sees_sky`). `players` are the level's
/// (`level_players_iter`): a server has none of its own.
fn players_to_strike(
    players: impl IntoIterator<Item = super::natural_spawning::LevelPlayer>,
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

#[cfg(test)]
impl Bolt {
    /// A spent bolt at `at`, for tests that call `thunder_hit` directly.
    pub(in crate::game) fn struck_at(id: u32, at: [f64; 3]) -> Self {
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

impl Game<'_> {
    /// `ServerLevel.isThundering` with `Level.canHaveWeather`: rain level
    /// over 0.2 and thunder over 0.9, under open sky (sky light, no
    /// ceiling, not the End), outside a debug world.
    pub(super) fn thundering_now(&self) -> bool {
        let (rain, thunder) = self.world.weather.levels(1.0);
        let weather = self.world.shape.sky_light
            && !self.world.shape.has_ceiling
            && self.dim != super::Dim::End;
        rain > 0.2 && thunder > 0.9 && weather && !self.world_debug
    }
    /// A region game's thunder rolls: its own spawning chunks (within 128
    /// blocks of its players) in entity ticking range, as
    /// [`Self::tick_thunder`] always did here. The server game's pass rolls
    /// thunder inside its spawning pass ([`Self::thunder_pass`] there); a
    /// region's chunks are not that pass's candidates, so the region still
    /// rolls its own, over the same filtered candidates.
    pub(super) fn tick_thunder(&mut self) {
        if !self.thundering_now() {
            return;
        }
        let mut scratch = std::mem::take(&mut self.spawn_scratch);
        self.spawning_chunks(&self.level_players(), &mut scratch);
        let levels = self.tickets.levels();
        scratch
            .candidates
            .retain(|&(x, z)| levels.random_ticking(x, z));
        let chunks = std::mem::take(&mut scratch.candidates);
        self.spawn_scratch = scratch;
        self.thunder_pass(&chunks);
    }
    /// `ServerChunkCache.tickSpawningChunk`'s thunder rolls over `chunks`
    /// (the spawning pass's shuffled candidates, already filtered to
    /// random-ticking chunks), drawing from the level random in chunk
    /// order, so a strike and its trap draw take their vanilla place in
    /// that stream and land before the pass's spawns. The per-chunk
    /// interleave with spawning itself stays grouped: the pass's spawns
    /// run as one loop after every chunk's roll here.
    pub(super) fn thunder_pass(&mut self, chunks: &[(i32, i32)]) {
        let spawned_from = self.bolts.len();
        for &(cx, cz) in chunks {
            if self.world.random.next_int_bound(100_000).unwrap_or(1) != 0 {
                continue;
            }
            // getBlockRandomPos(minX, 0, minZ, 15)
            let (x, z) = thunder_strike_column(&mut self.block_ticks, cx, cz);
            let Some(pos) = self.lightning_target(x, z) else {
                continue;
            };
            let p = BlockPos::new(pos[0], pos[1], pos[2]);
            if !self.with_level(|b, level, _| b.is_raining_at(level, p)) {
                continue;
            }
            // Skeleton trap: the local effective difficulty / 100
            // (`getCurrentDifficultyAt(pos)`).
            let difficulty = f64::from(
                self.local_difficulty([f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])])
                    .effective,
            );
            let below = &self
                .res
                .facts()
                .get(self.world.block(pos[0], pos[1] - 1, pos[2]))
                .name;
            let trap = self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
                && self.world.random.next_double() < difficulty * 0.01
                && !below.ends_with("lightning_rod");
            if !self.lightning_strike_allowed(None, pos, "weather") {
                continue;
            }
            if trap {
                let at = [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])];
                // ServerLevel.tickChunk: a trap horse waits for a player.
                if let Some(id) = self.spawn_mob_raw("minecraft:skeleton_horse", at, false)
                    && let Some(h) = self.mobs.iter_mut().find(|m| m.id == id)
                {
                    h.extra.trap = true;
                    h.extra.age = 0;
                }
            }
            let at = [
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]),
                f64::from(pos[2]) + 0.5,
            ];
            self.spawn_bolt(at, trap);
        }
        // A weather bolt joins before this tick's entity ticks, so its
        // first tick (sound, fire, rod) is this tick's, not the next:
        // tick the bolts this pass spawned now, under the same lease
        // `tick_bolts` takes.
        if self.bolts.len() > spawned_from {
            let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
            let mut fresh: Vec<Bolt> = self.bolts.drain(spawned_from..).collect();
            fresh.retain_mut(|b| self.tick_one_bolt(b));
            self.bolts.extend(fresh);
        }
    }
    /// `ServerLevel.findLightningRod`: `PoiManager.findClosest` over the
    /// lightning rod points of interest within 128 blocks of `center` whose
    /// block is the top (`WORLD_SURFACE`) of its column; the strike lands one
    /// above it. Horizon keeps no point-of-interest index, so this scans the
    /// loaded chunks the way `/locate poi` does.
    fn find_lightning_rod(&self, center: [i32; 3]) -> Option<[i32; 3]> {
        const RANGE: i32 = 128;
        let facts = self.res.facts();
        let mut is_rod: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
        let mut best: Option<(i64, [i32; 3])> = None;
        let (cx0, cz0) = ((center[0] - RANGE) >> 4, (center[2] - RANGE) >> 4);
        let (cx1, cz1) = ((center[0] + RANGE) >> 4, (center[2] + RANGE) >> 4);
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                let Some(chunk) = self.world.chunks.get(&(cx, cz)) else {
                    continue;
                };
                for (i, section) in chunk.sections.iter().enumerate() {
                    let mut rod = |state: u32| {
                        *is_rod.entry(state).or_insert_with(|| {
                            facts
                                .get(horizon_world::registry::BlockStateId(state))
                                .name
                                .ends_with("lightning_rod")
                        })
                    };
                    if !section.blocks.maybe_has(&mut rod) {
                        continue;
                    }
                    let base_y = self.world.bottom_y() + 16 * i as i32;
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
                        let surface = self.world.world_surface(p[0], p[2], |s| facts.is_air(s));
                        if p[1] == surface - 1 {
                            best = Some((d, p));
                        }
                    }
                }
            }
        }
        best.map(|(_, p)| [p[0], p[1] + 1, p[2]])
    }
    /// `findLightningTargetAround`: the closest lightning rod, else a living
    /// entity under open sky in the column (3 blocks around), else the top of
    /// the column.
    pub(in crate::game) fn lightning_target(&mut self, x: i32, z: i32) -> Option<[i32; 3]> {
        if !self.world.loaded(x, z) {
            return None;
        }
        let top =
            self.with_level(|b, level, _| b.motion_blocking_top(level, BlockPos::new(x, 0, z)));
        if let Some(rod) = self.find_lightning_rod([x, top.y, z]) {
            return Some(rod);
        }
        let sees_sky = |g: &Self, p: [i32; 3]| g.world.light(p[0], p[1], p[2]) >> 4 == 15;
        let search = lightning_search_box([x, top.y, z], self.world.top_y() - 1);
        let mut candidates: Vec<[i32; 3]> = self
            .mobs
            .iter()
            .filter(|m| m.alive() && search.intersects(m.bounds()))
            .map(|m| block_position(m.position))
            .filter(|p| sees_sky(self, *p))
            .collect();
        // The players are living entities too: every one in the level, as a
        // server has no player of its own, only the ones it serves.
        candidates.extend(players_to_strike(self.level_players_iter(), search, |p| {
            sees_sky(self, p)
        }));
        // `ArmorStand extends LivingEntity`: `getEntitiesOfClass` includes a
        // stand in the box like any other living entity.
        candidates.extend(
            self.armor_stands
                .iter()
                .filter(|s| s.health > 0.0 && search.intersects(s.bounds()))
                .map(|s| block_position(s.position))
                .filter(|p| sees_sky(self, *p)),
        );
        if !candidates.is_empty() {
            let i = self
                .world
                .random
                .next_int_bound(candidates.len() as i32)
                .unwrap_or(0) as usize;
            return Some(candidates[i]);
        }
        Some([x, top.y, z])
    }
    pub(super) fn spawn_bolt(&mut self, at: [f64; 3], visual_only: bool) {
        // LightningBolt.tick: the LIGHTNING_STRIKE game event is posted for
        // every server bolt; visualOnly only suppresses the fire it spawns.
        let ctx = horizon_client::sculk::Context::default();
        self.post_game_event("minecraft:lightning_strike", at, ctx);
        // The LightningBolt constructor: `seed`, then `flashes`.
        let mut random = EntityRandom::own(random_source::entity());
        let seed = random.next_long();
        let flashes = random.next_int_bound(3).unwrap_or(0) + 1;
        self.lightning_seen[0] += 1;
        let id = self.take_entity_id();
        self.bolts.push(Bolt {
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
        });
    }
    pub(super) fn lightning_strike_allowed(
        &mut self,
        player: Option<u128>,
        pos: [i32; 3],
        cause: &str,
    ) -> bool {
        let mut cancel = false;
        self.native_lightning_strike(player, pos, cause, &mut cancel);
        !cancel
    }
    /// `ClientLevel.addEntity` for a server's lightning bolt: on a client it
    /// only flashes, sounds and draws (`LightningBolt.tick` off the server).
    pub(super) fn spawn_remote_bolt(&mut self, id: u32, at: [f64; 3]) {
        self.bolts.retain(|b| b.id != id);
        // The client's own copy, constructed as on the server.
        let mut random = EntityRandom::own(random_source::entity());
        let seed = random.next_long();
        let flashes = random.next_int_bound(3).unwrap_or(0) + 1;
        self.lightning_seen[0] += 1;
        self.bolts.push(Bolt {
            id,
            uuid: None,
            at,
            life: 2,
            flashes,
            seed,
            random,
            visual_only: true,
            converted: Vec::new(),
            hit: Vec::new(),
            hit_items: Vec::new(),
            spared: Vec::new(),
            fires: 0,
            cause: None,
        });
    }
    /// `spawnFire`: fire at the strike point and `extra` random neighbours
    /// (from the bolt's own `random`), wherever `BaseFireBlock.getState` fire
    /// can survive, when a player is within the fire-spread radius. Returns how
    /// many blocks it set on fire.
    fn bolt_fire(&mut self, at: [f64; 3], extra: i32, random: &mut EntityRandom) -> i32 {
        let mut set = 0;
        let base = [
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        ];
        // ServerLevel.canSpreadFireAround at the bolt: no fire at all, and no
        // draws for the extra sources, away from every player (#11376).
        let origin = BlockPos::new(base[0], base[1], base[2]);
        if !self.with_level(|_, level, _| {
            horizon_world::level::LevelAccess::can_spread_fire_around(level, origin)
        }) {
            return 0;
        }
        let mut spots = vec![base];
        for _ in 0..extra {
            let mut d = || random.next_int_bound(3).unwrap_or(1) - 1;
            spots.push([base[0] + d(), base[1] + d(), base[2] + d()]);
        }
        for p in spots {
            let state = self.world.block(p[0], p[1], p[2]);
            if !self.res.facts().is_air(state) {
                continue;
            }
            // BaseFireBlock.getState and FireBlock/SoulFireBlock.canSurvive.
            let at = BlockPos::new(p[0], p[1], p[2]);
            let fire = self.with_level(|b, level, ticks| {
                let fire = b.fire_state_for(level, ticks, at);
                b.can_survive(level, ticks, at, fire).then_some(fire)
            });
            if let Some(fire) = fire {
                if !self.native_block_ignite_allowed(at, "lightning") {
                    continue;
                }
                let _ = self.level_set(p, fire);
                set += 1;
            }
        }
        set
    }
    /// `LightningBolt.tick` for every bolt.
    pub(super) fn tick_bolts(&mut self) {
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let mut bolts = std::mem::take(&mut self.bolts);
        bolts.retain_mut(|b| self.tick_one_bolt(b));
        bolts.append(&mut self.bolts);
        self.bolts = bolts;
    }
    /// One bolt's tick (`LightningBolt.tick`); false once it is done.
    fn tick_one_bolt(&mut self, b: &mut Bolt) -> bool {
            if b.life == 2 {
                // A client's bolt draws the pitches from its own random. Here one
                // bolt stands for both copies, and both randoms are unseeded.
                let pitch = 0.8 + b.random.next_float() * 0.2;
                self.audio.play(
                    "minecraft:entity.lightning_bolt.thunder",
                    Some(b.at),
                    10000.0,
                    pitch,
                );
                let pitch = 0.5 + b.random.next_float() * 0.2;
                self.audio.play(
                    "minecraft:entity.lightning_bolt.impact",
                    Some(b.at),
                    2.0,
                    pitch,
                );
                if !b.visual_only {
                    // Only Normal and Hard start fires with the strike itself.
                    if self.ui.difficulty >= 2 {
                        let set = self.bolt_fire(b.at, 4, &mut b.random);
                        b.fires += set;
                    }
                    self.strike_rod(b.at);
                }
                // LightningBolt.tick runs clearCopperOnLightningStrike for
                // every server bolt, a skeleton trap's visual one included;
                // a client's copy of a server bolt (spawn_remote_bolt) only
                // flashes.
                if self.remote.is_none() {
                    self.bolt_clear_copper(b.at);
                }
            }
            b.life -= 1;
            if b.life < 0 {
                if b.flashes == 0 {
                    self.lightning_strike_triggers(b);
                    return false;
                }
                if b.life < -b.random.next_int_bound(10).unwrap_or(0) {
                    b.flashes -= 1;
                    b.life = 1;
                    b.seed = b.random.next_long();
                    if !b.visual_only {
                        let set = self.bolt_fire(b.at, 0, &mut b.random);
                        b.fires += set;
                    }
                }
            }
            if b.life >= 0 {
                if self.flash == 0 {
                    self.lightning_seen[1] += 1;
                }
                self.flash = 2;
                if !b.visual_only {
                    let struck = self.thunder_hit(b);
                    if let Some(cause) = b.cause {
                        let who = cause.map_or(Target::Player, Target::Guest);
                        self.for_player(who, |g| g.trigger_channeled_lightning(&struck));
                    }
                }
            }
            true
    }
    /// `LightningRodBlock.onLightningStrike`: powered for 8 ticks.
    fn strike_rod(&mut self, at: [f64; 3]) {
        let p = [
            at[0].floor() as i32,
            (at[1] - 1.0e-6).floor() as i32,
            at[2].floor() as i32,
        ];
        let state = self.world.block(p[0], p[1], p[2]);
        if !self.res.facts().get(state).name.ends_with("lightning_rod") {
            return;
        }
        let registry = self.pack.assets.registry;
        if let Some(mut s) = registry.state(state).cloned() {
            s.properties.insert("powered".into(), "true".into());
            if let Some(powered) = registry.id(&s) {
                let _ = self.level_set(p, powered);
                self.with_level(|b, level, ticks| {
                    // `level.scheduleTick(pos, this, 8)`: the unpowering. A rod struck
                    // is the same block as before, so its placement does not schedule
                    // it, and without this it stayed powered for good.
                    b.schedule_tick(level, ticks, BlockPos::new(p[0], p[1], p[2]), 8);
                    // `updateNeighbours`: unconditional; the experiments only decide
                    // whether the update carries an orientation.
                    b.lightning_rod_update_neighbors(
                        level,
                        ticks,
                        BlockPos::new(p[0], p[1], p[2]),
                        state,
                    );
                });
            }
            // Level event 3002 with the rod's axis: sparks along it.
            let axis = match s.properties.get("facing").map(String::as_str) {
                Some("east" | "west") => 0,
                Some("north" | "south") => 2,
                _ => 1,
            };
            self.level_event_at(3002, p, axis);
        }
    }
    /// `LightningBolt.clearCopperOnLightningStrike` at the block the bolt struck.
    fn bolt_clear_copper(&mut self, at: [f64; 3]) {
        let p = BlockPos::new(
            at[0].floor() as i32,
            (at[1] - 1.0e-6).floor() as i32,
            at[2].floor() as i32,
        );
        self.with_level(|b, level, ticks| b.lightning_clear_copper(level, ticks, p));
        let _ = self.process_level_events();
    }
    /// `LightningStrikeTrigger` at the bolt's discard: every player within 256
    /// blocks, with the mobs in its 30-block box that it did not hit.
    fn lightning_strike_triggers(&mut self, b: &Bolt) {
        let at = b.at;
        let bolt = EntityView {
            kind: "minecraft:lightning_bolt".into(),
            position: at,
            blocks_set_on_fire: b.fires,
            ..Default::default()
        };
        let viewers: Vec<EntityView> = self
            .mobs
            .iter()
            .filter(|m| m.alive() && !b.hit.contains(&m.id))
            .filter(|m| in_viewer_box(at, [m.position.x, m.position.y, m.position.z]))
            .map(|m| self.mob_entity(m))
            .collect();
        // The item entities in the box are viewers too (`getEntities` is every entity).
        let mut viewers = viewers;
        viewers.extend(
            self.dropped
                .iter()
                .filter(|e| !b.hit_items.contains(&e.id))
                .filter(|e| in_viewer_box(at, [e.position.x, e.position.y, e.position.z]))
                .map(|e| self.item_entity_view(e)),
        );
        // The players are entities in that box too, unless the bolt struck
        // them (`thunderHit` reaches 3 blocks, 9 up: `hitEntities`).
        let struck = |p: [f64; 3]| {
            (p[0] - at[0]).abs() <= 3.0
                && (p[2] - at[2]).abs() <= 3.0
                && p[1] >= at[1] - 3.0
                && p[1] <= at[1] + 9.0
        };
        self.for_each_player(|g| {
            let Some(p) = g.player.as_ref().filter(|p| !p.health.dead_or_dying()) else {
                return;
            };
            let pos = [p.position.x, p.position.y, p.position.z];
            if in_viewer_box(at, pos) && !struck(pos) {
                viewers.push(g.player_entity_for("minecraft:lightning_strike"));
            }
        });
        self.for_each_player(|g| {
            let Some(p) = g.player.as_ref().map(|p| p.position) else {
                return;
            };
            let d2 = (p.x - at[0]).powi(2) + (p.y - at[1]).powi(2) + (p.z - at[2]).powi(2);
            if d2 < 256.0 * 256.0 {
                g.trigger_lightning_strike(&bolt, &viewers);
            }
        });
    }
    /// How many entities of `stage` the strike reaches: one loop per list over
    /// the borrowed slices, where a kind that takes no stage folds away, so a
    /// stage nobody is in is skipped without walking the handles.
    fn thunder_count(&self, strike: Aabb, stage: ThunderHit) -> usize {
        let lists = entity_lists_of!(self);
        let mut n = 0;
        for_each_entity!(lists, e => {
            if e.thunder_hit() == stage && strike.intersects(e.thunder_bounds()) {
                n += 1;
            }
        });
        n
    }
    /// Whether the strike reaches `h` and its kind takes `stage`.
    fn thunder_struck(&self, h: EntityHandle, strike: Aabb, stage: ThunderHit) -> bool {
        with_entity!(self, h, e => e.thunder_hit() == stage && strike.intersects(e.thunder_bounds()))
    }
    /// `thunderHit` for entities whose box meets the strike box, 3 blocks
    /// around and up to 9 above (`getEntities(this, AABB)` tests boxes, not
    /// positions). Returns the mobs in that box before the hit, as
    /// `CHANNELED_LIGHTNING` counts them. Boats, minecarts and experience
    /// orbs are hit too (`VehicleEntity.hurtServer` adds 5 x 10 > 40 and
    /// destroys them; an orb has 5 health).
    pub(in crate::game) fn thunder_hit(&mut self, b: &mut Bolt) -> Vec<EntityView> {
        let at = b.at;
        let strike = Aabb::new(
            Vec3::new(at[0] - 3.0, at[1] - 3.0, at[2] - 3.0),
            Vec3::new(at[0] + 3.0, at[1] + 9.0, at[2] + 3.0),
        );
        // Whether the box of an entity standing at `p` (half width `w`,
        // height `h`) meets the strike box.
        let meets = move |p: [f64; 3], w: f64, h: f64| {
            strike.intersects(Aabb::new(
                Vec3::new(p[0] - w, p[1], p[2] - w),
                Vec3::new(p[0] + w, p[1] + h, p[2] + w),
            ))
        };
        let damage = Damage {
            kind: DamageKind::Generic,
            attacker: None,
            from: Some(b.at),
            attacker_species: None,
            direct: false,
            direct_on_fire: false,
        };
        let bolt = b.id;
        let mut struck = Vec::new();
        let mut powered = Vec::new();
        let peaceful = self.ui.difficulty == 0;
        let mut left = self.thunder_count(strike, ThunderHit::Mob);
        for h in self.entity_handles() {
            if left == 0 {
                break;
            }
            let EntityHandle::Mob(i) = h else { continue };
            if !self.thunder_struck(h, strike, ThunderHit::Mob) {
                continue;
            }
            left -= 1;
            struck.push(self.mob_entity(&self.mobs[i]));
            // LivingConversionEvent.Pre: a canceled conversion leaves the
            // mob to the lightning's fire and damage, as `super.thunderHit`.
            let outcome = match self.mobs[i].species() {
                Species::Pig if !peaceful => Some("minecraft:zombified_piglin"),
                Species::Villager if !peaceful => Some("minecraft:witch"),
                _ => None,
            };
            b.hit.push(self.mobs[i].id);
            if !self.lightning_may_strike(self.mobs[i].id, bolt) {
                continue;
            }
            if let Some(outcome) = outcome {
                let old = self.mobs[i].clone();
                let params = horizon_client::mobs::conversion::Params {
                    keep_equipment: false,
                    preserve_can_pick_up_loot: old.species() == Species::Pig,
                };
                if self
                    .convert_to(&old, outcome, params, false, |_, _| {})
                    .is_some()
                {
                    continue;
                }
            }
            let m = &mut self.mobs[i];
            let at = [m.position.x, m.position.y, m.position.z];
            match m.species() {
                Species::Mooshroom => {
                    if !b.converted.contains(&m.id) {
                        b.converted.push(m.id);
                        m.extra.variant = 1 - m.extra.variant.min(1);
                        self.audio
                            .play("minecraft:entity.mooshroom.convert", Some(at), 2.0, 1.0);
                    }
                    continue;
                }
                Species::Turtle => {
                    m.damage(
                        crate::game::entity::damage_level_of!(self),
                        f32::MAX,
                        damage,
                    );
                    continue;
                }
                Species::Creeper => {
                    m.extra.charged = true;
                    powered.push(m.id);
                }
                // CopperGolem.thunderHit (after Entity.thunderHit's fire and
                // damage): once per bolt, an oxidized golem goes back one step
                // and its weathering timer (or wax, -2) is reset to -1.
                Species::CopperGolem if !b.converted.contains(&m.id) => {
                    b.converted.push(m.id);
                    if m.extra.variant > 0 {
                        m.extra.vector[0] = -1.0;
                        m.extra.variant =
                            horizon_client::mobs::copper_golem::weather_previous(m.extra.variant);
                        self.persist.force_meta(m.id, 16);
                    }
                }
                _ => {}
            }
            // Entity.thunderHit: burning (8 seconds) and 5 lightning damage.
            m.fire_ticks += 1;
            if m.fire_ticks == 0 {
                m.ignite_for_ticks(160);
            }

            let id = m.id;
            m.damage(crate::game::entity::damage_level_of!(self), 5.0, damage);
            self.settle_creaking_hurt(id);
        }
        for entity in powered {
            self.native_creeper_power(entity, [at[0], at[1], at[2]]);
        }
        // Cushion.thunderHit: a cushion whose box meets the strike box breaks and drops its item
        // (the bolt is no player, so no creative spare). Last first, since
        // break_cushion removes the entry.
        for i in (0..self.cushions.len()).rev() {
            let (lo, hi) = self.cushions[i].bounds();
            if strike.intersects(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )) && self.lightning_may_strike(self.cushions[i].id, bolt)
            {
                let before = self.dropped.len();
                self.break_cushion(i, false);
                b.spared.extend(self.dropped[before..].iter().map(|e| e.id));
            }
        }
        // Vehicles, then orbs: `VehicleEntity.hurtServer` for 5 damage (x 10
        // over the 40 a vehicle takes) destroys them. Lightning is no fire
        // source, so a TNT cart does not prime. `ExperienceOrb.hurtServer`:
        // 5 damage off 5 health. Last first, since each removes its entry.
        let mut left = self.thunder_count(strike, ThunderHit::Vehicle)
            + self.thunder_count(strike, ThunderHit::Orb);
        for h in self.entity_handles_rev() {
            if left == 0 {
                break;
            }
            if !self.thunder_struck(h, strike, ThunderHit::Vehicle)
                && !self.thunder_struck(h, strike, ThunderHit::Orb)
            {
                continue;
            }
            left -= 1;
            if !self.lightning_may_strike(with_entity!(self, h, e => e.id()), bolt) {
                continue;
            }
            match h {
                EntityHandle::Boat(i) => {
                    let id = self.boats[i].id;
                    let kind = self.boats[i].entity_type();
                    let source = horizon_client::health::HurtSource {
                        damage_type: "minecraft:lightning_bolt",
                        causing: bolt as i32,
                        direct: bolt as i32,
                        position: Some(at),
                    };
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(id, &kind, source, vanilla) {
                        self.hurt_boat(i, 5.0, false);
                    }
                }
                EntityHandle::Cart(i) => {
                    let (id, kind) = (self.carts[i].id, self.carts[i].kind.id());
                    let source = horizon_client::health::HurtSource {
                        damage_type: "minecraft:lightning_bolt",
                        causing: bolt as i32,
                        direct: bolt as i32,
                        position: Some(at),
                    };
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(id, kind, source, vanilla) {
                        self.hurt_cart(i, 5.0, false, false, CartHit::default());
                    }
                }
                EntityHandle::Orb(i) => {
                    let id = self.orbs[i].id;
                    let source = horizon_client::health::HurtSource {
                        damage_type: "minecraft:lightning_bolt",
                        causing: bolt as i32,
                        direct: bolt as i32,
                        position: Some(at),
                    };
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(
                        id,
                        "minecraft:experience_orb",
                        source,
                        vanilla,
                    ) && self.orbs[i].hurt(5.0)
                    {
                        self.orbs.remove(i);
                    }
                }
                _ => {}
            }
        }
        self.native_leaves_flush();
        // Every player in the box, the server's players too (0.6 x 1.8).
        let strike_players = move |g: &mut Self| {
            if let Some(p) = g.player.as_ref().map(|p| p.position)
                && meets([p.x, p.y, p.z], 0.3, 1.8)
                && g.lightning_may_strike(g.own_entity_id() as u32, bolt)
            {
                if let Some(p) = g.player.as_mut() {
                    p.fire_ticks += 1;
                    if p.fire_ticks == 0
                        && let Err(error) = p.ignite_for_ticks(160)
                    {
                        g.error = Some(error.into());
                    }
                }
                g.hurt_player_by("minecraft:lightning_bolt", 5.0);
            }
        };
        strike_players(self);
        self.each_guest_hit(strike_players);
        // Items run Entity.thunderHit, then the shared ItemEntity hurt path.
        let mut left = self.thunder_count(strike, ThunderHit::Item);
        for h in self.entity_handles_rev() {
            if left == 0 {
                break;
            }
            let EntityHandle::Item(i) = h else { continue };
            if !self.thunder_struck(h, strike, ThunderHit::Item) {
                continue;
            }
            left -= 1;
            let e = &self.dropped[i];
            b.hit_items.push(e.id);
            if !self.lightning_may_strike(e.id, bolt) {
                continue;
            }
            let e = &mut self.dropped[i];
            e.fire_ticks += 1;
            if e.fire_ticks == 0 {
                e.fire_ticks = 160;
            }
            // Cushion spare stands in for vanilla's invulnerableTime window.
            if e.age < 20 && b.spared.contains(&e.id) {
                continue;
            }
            let id = e.id;
            self.hurt_item_entity(
                id,
                5.0,
                "minecraft:lightning_bolt",
                Some(Target::Other(bolt)),
                None,
                Some(at),
            );
        }
        self.native_leaves_flush();
        struck
    }
    /// `LightningBolt.shouldRenderAtSqrDistance`: a bolt is drawn within 64
    /// blocks times the view scale of the camera, and past that only its sky
    /// flash and thunder remain. Simulation-order render inputs; seeded
    /// geometry lives in the renderer.
    pub(super) fn bolt_instances(
        &self,
        camera: glam::DVec3,
    ) -> Vec<horizon_client::gfx::lightning::Bolt> {
        let range = 64.0 * self.view_scale();
        self.bolts
            .iter()
            .filter(|b| {
                let at = glam::DVec3::new(b.at[0], b.at[1], b.at[2]);
                at.distance_squared(camera) < range * range
            })
            .map(|b| horizon_client::gfx::lightning::Bolt {
                at: b.at,
                seed: b.seed,
            })
            .collect()
    }
}

impl Game<'_> {
    /// `EntityStruckByLightningEvent`, before `thunderHit` on entity `entity`
    /// from bolt `bolt`: false when a mod cancelled the hit. The entity still
    /// counts as struck (`hitEntities`).
    fn lightning_may_strike(&mut self, entity: u32, bolt: u32) -> bool {
        if !self.native_authoritative()
            || !mod_api::__private::listened(mod_api::HookId::EntityStruckByLightning)
        {
            return true;
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return true;
        };
        let mut cancel = false;
        self.native_entity_struck_by_lightning(
            mod_api::EntityRef::new(epoch, entity),
            mod_api::EntityRef::new(epoch, bolt),
            &mut cancel,
        );
        !cancel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::entities::ArmorStand;
    use horizon_client::mobs::{Anim, Brain, Mob, MobType, Part, Species};
    use horizon_core::geometry::Vec3;
    use horizon_core::random::LegacyRandom;
    use mod_api::{self, ServerHost};
    use std::sync::Arc;

    /// `LightningBolt.spawnFire` places nothing, and draws no extra sources,
    /// unless `canSpreadFireAround` passes at the bolt (#11376).
    #[test]
    #[ignore = "daily"]
    fn a_bolt_away_from_players_starts_no_fire() {
        use horizon_client::gamerules::Value;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let air = game.res.facts().air;
            game.world.set(8, 64, 8, stone).unwrap();
            let bolt = [8.5, 65.0, 8.5];
            // (radius, player's x): fires expected at the strike.
            for (radius, player_x, fires) in [
                (128, 12.5, true),
                (1, 12.5, false),
                (0, 8.5, false),
                (-1, 1000.0, true),
            ] {
                game.world.set(8, 65, 8, air).unwrap();
                game.ui
                    .rules
                    .set("fire_spread_radius_around_player", Value::Int(radius));
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::new(player_x, 65.0, 8.5),
                    )
                    .unwrap(),
                );
                let random = game.world.random.clone();
                let mut bolt_random = EntityRandom::own(LegacyRandom::new(0));
                let set = game.bolt_fire(bolt, 4, &mut bolt_random);
                let burning = game.world.block(8, 65, 8) != air;
                assert_eq!((set > 0, burning), (fires, fires), "radius {radius}");
                if !fires {
                    // Neither the bolt nor level RNG draws when fire is disallowed.
                    assert_eq!(bolt_random.next_long(), LegacyRandom::new(0).next_long());
                    let mut before = random;
                    assert_eq!(game.world.random.next_long(), before.next_long());
                }
            }
        });
    }

    /// `LightningRodBlock.onLightningStrike` updates the neighbours of the block
    /// in front of the rod whether or not redstone experiments are on (#14371):
    /// a wire beside that block is strongly powered by the struck rod.
    #[test]
    #[ignore = "daily"]
    fn a_struck_rod_updates_the_wire_beside_the_block_behind_it() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let registry = game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let wire = registry.default_state("minecraft:redstone_wire").unwrap();
        let mut rod = registry
            .state(registry.default_state("minecraft:lightning_rod").unwrap())
            .cloned()
            .unwrap();
        rod.properties.insert("facing".into(), "up".into());
        let rod = registry.id(&rod).unwrap();
        // The rod on stone at (8, 64, 8); wire on stone beside that block.
        game.world.set(8, 64, 8, stone).unwrap();
        game.world.set(9, 63, 8, stone).unwrap();
        game.world.set(9, 64, 8, wire).unwrap();
        game.world.set(8, 65, 8, rod).unwrap();
        assert!(
            !game
                .level
                .enabled_features
                .iter()
                .any(|feature| feature == "minecraft:redstone_experiments")
        );
        game.strike_rod([8.5, 66.0, 8.5]);
        let power = registry
            .state(game.world.block(9, 64, 8))
            .unwrap()
            .properties
            .get("power")
            .cloned();
        assert_eq!(power.as_deref(), Some("15"));
    }

    #[test]
    fn viewer_box_reaches_15_around_and_down_and_21_up() {
        let bolt = [0.0, 64.0, 0.0];
        assert!(in_viewer_box(bolt, [15.0, 49.0, -15.0]));
        assert!(in_viewer_box(bolt, [0.0, 85.0, 0.0]));
        assert!(!in_viewer_box(bolt, [0.0, 85.5, 0.0]));
        assert!(!in_viewer_box(bolt, [0.0, 48.5, 0.0]));
        assert!(!in_viewer_box(bolt, [15.5, 64.0, 0.0]));
    }

    /// `findLightningTargetAround` picks among the living entities whose box
    /// meets its search box, players included. A server has no player of its
    /// own, so a player it serves, standing in the open beside the column,
    /// must be a target, or natural lightning never strikes a player there.
    /// A dead one, one under a roof, one whose box stays 4 blocks off and one
    /// whose box stays more than 3 below the column's top are not; one whose
    /// centre is outside but whose box reaches into the search box is.
    #[test]
    fn lightning_can_strike_the_players_a_server_serves() {
        use super::super::natural_spawning::LevelPlayer;
        let served = |x: f64, y: f64, alive: bool| {
            let position = Vec3::new(x, y, 0.5);
            LevelPlayer {
                uuid: 1,
                position,
                // A player's 0.6 x 1.8 box, so the test can tell a box from
                // its centre.
                bounds: Aabb::new(Vec3::new(x - 0.3, y, 0.2), Vec3::new(x + 0.3, y + 1.8, 0.8)),
                alive,
                creative: false,
                spectator: false,
            }
        };
        // The column at (0, 0) tops out at 64; a roof covers (1, 64, 0).
        let open = |p: [i32; 3]| p != [1, 64, 0];
        let search = lightning_search_box([0, 64, 0], 319);
        assert_eq!(
            players_to_strike([served(2.5, 64.0, true)], search, open),
            vec![[2, 64, 0]]
        );
        // 4.2 is more than 3 blocks from the column, but the player's box
        // starts at 3.9, inside `[x - 3, x + 4)`.
        assert_eq!(
            players_to_strike([served(4.2, 64.0, true)], search, open),
            vec![[4, 64, 0]]
        );
        let players = [
            served(2.5, 64.0, false),
            served(1.5, 64.0, true),
            served(4.5, 64.0, true),
            served(0.5, 58.0, true),
            served(-2.5, 61.0, true),
            // Feet below `top - 3`, but the box reaches up to 61.8, into
            // the search box.
            served(0.5, 60.0, true),
        ];
        assert_eq!(
            players_to_strike(players, search, open),
            vec![[-3, 61, 0], [0, 60, 0]]
        );
    }

    /// A stand is a `LivingEntity`: `findLightningTargetAround` includes it,
    /// and its box decides, not its centre. Place one whose centre is 3.7
    /// blocks from the column but whose box still reaches into the search
    /// box; the bolt must land on the stand's block, not the column top.
    #[test]
    #[ignore = "daily"]
    fn lightning_targets_an_armor_stand_by_its_box() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        // A one-block column at (8, 8) tops out at 64.
        game.world.set(8, 63, 8, stone).unwrap();
        game.armor_stands
            .push(ArmorStand::new(1, Vec3::new(11.7, 64.0, 8.5), 0.0));
        assert_eq!(game.lightning_target(8, 8), Some([11, 64, 8]));
    }

    #[test]
    #[ignore = "daily"]
    fn conversion_post_reads_original_and_lightning_outcome() {
        use mod_api::{
            EntityJoinLevelEvent, EquipmentSlot, Flow, Hooks, LivingConversionPostEvent,
            LivingConversionPreEvent,
        };
        use mod_platform::__private::install;
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };

        #[derive(Debug)]
        struct SeenConversion {
            old: Option<String>,
            outcome: Option<String>,
            weapon: Option<String>,
            mushrooms: usize,
        }
        struct Observer {
            seen: Arc<Mutex<Vec<SeenConversion>>>,
            pre: Arc<AtomicUsize>,
            cancel_cow: Arc<AtomicBool>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn living_conversion_pre(
                &self,
                _: &mut dyn ServerHost,
                _: &mut LivingConversionPreEvent<'_>,
            ) -> Flow {
                self.pre.fetch_add(1, Ordering::SeqCst);
                Flow::Continue
            }
            fn entity_join_level(
                &self,
                _: &mut dyn ServerHost,
                event: &mut EntityJoinLevelEvent<'_>,
            ) -> Flow {
                if event.kind == "minecraft:cow" && self.cancel_cow.load(Ordering::SeqCst) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
            fn living_conversion_post(
                &self,
                host: &mut dyn ServerHost,
                event: &mut LivingConversionPostEvent<'_>,
            ) {
                let old = host
                    .entity(event.entity)
                    .and_then(|entity| entity.kind(host).map(|kind| kind.id(host)));
                let outcome = host.entity(event.converted);
                let weapon = outcome
                    .and_then(|entity| host.living(entity))
                    .and_then(|living| living.equipment(host, EquipmentSlot::MainHand))
                    .map(|stack| {
                        mod_api::__private::item_key_id(stack.item())
                            .unwrap()
                            .to_string()
                    });
                let mushrooms = host
                    .level("minecraft:overworld")
                    .and_then(|level| {
                        level.entities_in(host, [-10.0, 60.0, -10.0], [20.0, 70.0, 20.0])
                    })
                    .unwrap()
                    .into_iter()
                    .filter_map(|entity| host.item_entity(entity))
                    .filter_map(|item| item.stack(host))
                    .filter(|stack| {
                        mod_api::__private::item_key_id(stack.item())
                            .unwrap()
                            .ends_with("mushroom")
                    })
                    .count();
                self.seen.lock().unwrap().push(SeenConversion {
                    old,
                    outcome: outcome.and_then(|entity| entity.kind(host).map(|kind| kind.id(host))),
                    weapon,
                    mushrooms,
                });
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let pre = Arc::new(AtomicUsize::new(0));
        let cancel_cow = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = Arc::from([mod_api::ModEntry::new(
            "lightning-observer",
            Box::new(Observer {
                seen: seen.clone(),
                pre: pre.clone(),
                cancel_cow: cancel_cow.clone(),
            }),
        )]);
        install(mods);
        super::super::native_entity_refs::tests::with_game(|game| {
            let piglin_type = game
                .res
                .mob_types()
                .get("minecraft:piglin")
                .unwrap()
                .clone();
            game.next_entity += 1;
            let mut old = Mob::new(
                game.next_entity,
                piglin_type,
                Vec3::new(100.0, 64.0, 100.0),
                0.0,
            );
            old.removed = true; // The tick loop has already taken this mob out.
            let converted = game
                .convert_to(
                    &old,
                    "minecraft:zombified_piglin",
                    horizon_client::mobs::conversion::Params::KEEP_ALL,
                    false,
                    |_, _| {},
                )
                .unwrap();
            assert!(game.entity(old.id).is_none());
            assert!(
                game.mobs
                    .iter()
                    .find(|mob| mob.id == converted)
                    .unwrap()
                    .has_effect("minecraft:nausea")
            );

            let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.next_entity += 1;
            let pig_id = game.next_entity;
            game.mobs.push(Mob::new(
                pig_id,
                pig_type.clone(),
                Vec3::new(0.0, 64.0, 0.0),
                0.0,
            ));
            game.ui.difficulty = 2;
            let mut bolt = Bolt {
                id: 0,
                uuid: None,
                at: [0.0, 64.0, 0.0],
                life: 0,
                flashes: 0,
                seed: 0,
                random: EntityRandom::own(LegacyRandom::new(0)),
                visual_only: false,
                converted: Vec::new(),
                hit: Vec::new(),
                hit_items: Vec::new(),
                spared: Vec::new(),
                fires: 0,
                cause: None,
            };
            game.thunder_hit(&mut bolt);
            assert!(game.entity(pig_id).is_none());
            let mushroom_type = game
                .res
                .mob_types()
                .get("minecraft:mooshroom")
                .unwrap()
                .clone();
            for (x, player) in [(5, true), (10, false)] {
                game.next_entity += 1;
                let id = game.next_entity;
                game.mobs.push(Mob::new(
                    id,
                    mushroom_type.clone(),
                    Vec3::new(f64::from(x) + 0.5, 64.0, 0.5),
                    0.0,
                ));
                if player {
                    game.inventory[game.selected] =
                        Some(horizon_client::items::ItemStack::new("minecraft:shears", 1));
                    assert!(
                        game.interact_mob(Some(super::super::InteractTarget {
                            id: id as i32,
                            location: [0.0; 3]
                        }))
                        .unwrap()
                    );
                } else {
                    assert!(game.shear_entity((x, 64, 0)).unwrap());
                }
            }
            assert_eq!(pre.load(Ordering::SeqCst), 4);
            {
                let seen = seen.lock().unwrap();
                assert_eq!(seen.len(), 4);
                assert_eq!(seen[2].mushrooms, 5);
                assert_eq!(seen[3].mushrooms, 10);
            }
            cancel_cow.store(true, Ordering::SeqCst);
            game.next_entity += 1;
            let old_id = game.next_entity;
            let old = Mob::new(old_id, mushroom_type, Vec3::new(15.0, 64.0, 0.0), 0.0);
            game.mobs.push(old.clone());
            game.next_entity += 1;
            let rider_id = game.next_entity;
            let mut rider = Mob::new(rider_id, pig_type, Vec3::new(15.0, 64.0, 0.0), 0.0);
            rider.extra.mount = Some(old_id);
            game.mobs.push(rider);
            assert!(
                game.convert_to(
                    &old,
                    "minecraft:cow",
                    horizon_client::mobs::conversion::Params::KEEP_ALL,
                    false,
                    |_, _| {}
                )
                .is_none()
            );
            assert_eq!(
                game.mobs
                    .iter()
                    .find(|m| m.id == rider_id)
                    .unwrap()
                    .extra
                    .mount,
                Some(old_id)
            );
            assert!(!game.mobs.iter().find(|m| m.id == old_id).unwrap().removed);
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 4);
            assert_eq!(seen[0].old.as_deref(), Some("minecraft:piglin"));
            assert_eq!(
                seen[0].outcome.as_deref(),
                Some("minecraft:zombified_piglin")
            );
            assert_eq!(seen[1].old.as_deref(), Some("minecraft:pig"));
            assert_eq!(
                seen[1].outcome.as_deref(),
                Some("minecraft:zombified_piglin")
            );
            assert!(matches!(
                seen[1].weapon.as_deref(),
                Some("minecraft:golden_sword" | "minecraft:golden_spear")
            ));
        });
    }

    /// `ServerLevel.tickThunder` picks its strike column from `Level.randValue`
    /// (`Ticks::block_random_pos`), using bits `2..=5` for X and `10..=13` for Z
    /// rather than drawing from `Level.random`.
    #[test]
    fn thunder_strike_column_uses_block_random_pos_lcg_bits() {
        let mut ticks = Ticks::new(12345);
        let mut expected_lcg = 12345i32;
        for (cx, cz) in [(0, 0), (-3, 5), (12, -8)] {
            expected_lcg = expected_lcg.wrapping_mul(3).wrapping_add(1_013_904_223);
            let r = expected_lcg >> 2;
            let expected = (cx * 16 + (r & 15), cz * 16 + ((r >> 8) & 15));
            assert_eq!(thunder_strike_column(&mut ticks, cx, cz), expected);
        }
    }

    /// #11375: the thunder rolls draw from the spawning pass's level random
    /// in chunk order (one roll per chunk, a strike column from the
    /// `randValue` LCG only on a hit), never from the world's own stream.
    #[test]
    #[ignore = "daily"]
    fn thunder_rolls_draw_from_the_pass_random_in_chunk_order() {
        use horizon_core::random::{LegacyRandom, LevelRandom};
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        // A seed whose first roll hits (0 of 100000) and second misses.
        let mut seed = 0;
        loop {
            let mut probe = LevelRandom::for_level(LegacyRandom::new(seed));
            if probe.next_int_bound(100_000) == Ok(0)
                && probe.next_int_bound(100_000) != Ok(0)
            {
                break;
            }
            seed += 1;
        }
        let mut reference = LevelRandom::for_level(LegacyRandom::new(seed));
        assert_eq!(reference.next_int_bound(100_000), Ok(0));
        assert_ne!(reference.next_int_bound(100_000), Ok(0));
        game.world.random = LevelRandom::for_level(LegacyRandom::new(seed));
        let before = game.block_ticks.random_tick_value;
        game.thunder_pass(&[(0, 0), (1, 0)]);
        assert_eq!(
            game.block_ticks.random_tick_value,
            before
                .wrapping_mul(3)
                .wrapping_add(1_013_904_223),
            "one strike column drawn, for the hit chunk only"
        );
        assert_eq!(
            game.world.random.next_int_bound(1 << 30),
            reference.next_int_bound(1 << 30),
            "the level random advanced by exactly the two rolls"
        );
    }

    /// #11375 follow-up: a weather bolt spawned by the pass ticks in the
    /// same server tick (life 2 -> 1: sound and fire), not the next one,
    /// as it did when `tickThunder` ran just before the bolt ticks.
    #[test]
    #[ignore = "daily"]
    fn a_weather_bolt_ticks_in_the_tick_it_spawned() {
        use horizon_core::random::{LegacyRandom, LevelRandom};
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let mut seed = 0;
        loop {
            let mut probe = LevelRandom::for_level(LegacyRandom::new(seed));
            if probe.next_int_bound(100_000) == Ok(0) {
                break;
            }
            seed += 1;
        }
        game.world.random = LevelRandom::for_level(LegacyRandom::new(seed));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.world.weather = horizon_client::world::Weather {
            clear_time: 0,
            rain_time: 6000,
            thunder_time: 6000,
            raining: true,
            thundering: true,
            rain_level: (1.0, 1.0),
            thunder_level: (1.0, 1.0),
        };
        // `is_raining_at` needs the worldgen features installed and a rain
        // biome under the strike column, as in the rain tests' fixture.
        game.install_live_features();
        let plains = u32::from(game.res.biomes().id("minecraft:plains"));
        let chunk = std::sync::Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap());
        for section in &mut chunk.sections {
            let section = std::sync::Arc::make_mut(section);
            for i in 0..64 {
                section.biomes.set(i, plains);
            }
        }
        game.thunder_pass(&[(0, 0)]);
        assert_eq!(game.bolts.len(), 1, "the hit roll spawned a weather bolt");
        assert_eq!(
            game.bolts[0].life, 1,
            "the bolt already took its first tick in the spawning tick"
        );
    }
    /// `Pig.thunderHit`: striking a pig with lightning converts it to a zombified
    /// piglin while preserving age (#7510).
    #[test]
    fn a_baby_pig_hit_by_lightning_becomes_a_baby_zombified_piglin() {
        let make_pig = |baby: bool| {
            let kind = Arc::new(MobType {
                shadow: None,
                id: "minecraft:pig".into(),
                species: Species::Pig,
                width: 0.9,
                height: 0.9,
                eye_height: 0.85,
                category: "creature".into(),
                max_health: 10.0,
                speed: 0.25,
                flying_speed: 0.02,
                attack_damage: 0.0,
                attack_knockback: 0.0,
                follow_range: 16.0,
                step_height: 0.6,
                armor: 0.0,
                armor_toughness: 0.0,
                knockback_resistance: 0.0,
                jump_strength: 0.42,
                spawn_reinforcements: 0.0,
                attributes: Default::default(),
                item_stack_limits: Default::default(),
                attribute_bounds: Default::default(),
                gravity: 0.08,
                safe_fall_distance: 3.0,
                fall_damage_multiplier: 1.0,
                water_efficiency: 0.0,
                water_slowdown: 0.8,
                air_speed: 0.02,
                baby_scale: 0.5,
                head_rot_speed: 10.0,
                max_head_x_rot: 40.0,
                max_head_y_rot: 75.0,
                ambient_interval: 80,
                flags: Default::default(),
                model: Arc::new(Part {
                    name: "root".into(),
                    pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    polygons: Vec::new(),
                    children: Vec::new(),
                }),
                layers: Default::default(),
                texture: String::new(),
                brain: Brain::Passive,
                anim: Anim::Quadruped,
                sounds: ["", "", ""],
                sound_overrides: Default::default(),
                food: Default::default(),
                tempt: Default::default(),
                passenger_attachments: Vec::new(),
            });
            let mut pig = Mob::new(1, kind, Vec3::ZERO, 45.0);
            if baby {
                pig.extra.age = -24000;
            }
            pig
        };

        let adult_pig = make_pig(false);
        assert!(!adult_pig.is_baby());
        let baby_pig = make_pig(true);
        assert!(baby_pig.is_baby());
        let mut kind = (*adult_pig.kind).clone();
        kind.species = Species::ZombifiedPiglin;
        kind.id = "minecraft:zombified_piglin".into();
        let params = horizon_client::mobs::conversion::Params {
            keep_equipment: false,
            preserve_can_pick_up_loot: true,
        };
        for (pig, baby) in [(&adult_pig, false), (&baby_pig, true)] {
            let mut zombified = Mob::new(2, Arc::new(kind.clone()), Vec3::ZERO, 0.0);
            let mut pig = pig.clone();
            horizon_client::mobs::conversion::single(&pig, &mut zombified, params);
            horizon_client::mobs::conversion::pig_thunder_hit(&mut pig, &mut zombified);
            assert_eq!(zombified.is_baby(), baby);
            assert_eq!(zombified.yaw, 45.0);
            assert!(zombified.persistent);
        }
    }

    /// Spares the entity whose id it holds, and logs each (entity, bolt) asked.
    struct Spare(u32, Arc<std::sync::Mutex<Vec<(u32, u32)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Spare {
        fn entity_struck_by_lightning(
            &self,
            _: &mut dyn ServerHost,
            e: &mut mod_api::EntityStruckByLightningEvent,
        ) -> mod_api::Flow {
            self.1.lock().unwrap().push((e.entity.id(), e.bolt.id()));
            if e.entity.id() == self.0 {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    /// `EntityStruckByLightningEvent`: each struck pig is asked with the bolt;
    /// the spared one stays a pig, the other becomes a zombified piglin, and
    /// both still count as hit.
    #[test]
    #[ignore = "daily"]
    fn a_mod_spares_one_pig_from_the_bolt() {
        let heard = Arc::default();
        let (spared, struck) = (900, 901);
        let mods = vec![mod_api::ModEntry::new(
            "spare",
            Box::new(Spare(spared, Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.options.dedicated = Some(Vec::new());
                game.ui.difficulty = 2;
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                for (id, x) in [(spared, 0.0), (struck, 1.0)] {
                    game.mobs
                        .push(Mob::new(id, pig.clone(), Vec3::new(x, 64.0, 0.0), 0.0));
                }
                let mut bolt = Bolt {
                    id: 77,
                    uuid: None,
                    at: [0.5, 64.0, 0.5],
                    life: 0,
                    flashes: 0,
                    seed: 0,
                    random: EntityRandom::own(LegacyRandom::new(0)),
                    visual_only: false,
                    converted: Vec::new(),
                    hit: Vec::new(),
                    hit_items: Vec::new(),
                    spared: Vec::new(),
                    fires: 0,
                    cause: None,
                };
                game.thunder_hit(&mut bolt);
                let kind = |game: &Game<'_>, id| {
                    game.mobs
                        .iter()
                        .find(|m| m.id == id && !m.removed)
                        .map(|m| m.species())
                };
                assert_eq!(kind(game, spared), Some(Species::Pig));
                assert_eq!(kind(game, struck), None, "converted");
                let spared_pig = game
                    .mobs
                    .iter()
                    .find(|m| m.id == spared && !m.removed)
                    .unwrap();
                assert!(spared_pig.fire_ticks <= 0, "no fire");
                let mut heard = heard.lock().unwrap().clone();
                heard.sort();
                assert_eq!(heard, [(spared, 77), (struck, 77)]);
                bolt.hit.sort();
                assert_eq!(bolt.hit, [spared, struck]);
            });
        });
    }
}

// A conversion keeps the old mob's state; lives here for the lightning's.
#[cfg(test)]
#[path = "tests/mob_conversion_state_tests.rs"]
mod mob_conversion_state_tests;
