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
fn bolt_instance(b: &Bolt) -> horizon_client::gfx::lightning::Bolt {
    horizon_client::gfx::lightning::Bolt {
        at: b.at,
        seed: b.seed,
    }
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
    pub(in crate::game) fn life(&self) -> i32 {
        self.life
    }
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
    /// (already filtered to random-ticking chunks), drawing from the level
    /// random in chunk order. Used when no serial spawn attempts interleave
    /// with the rolls (`spawn_mobs` off, the parallel pass, or a region game).
    pub(super) fn thunder_pass(&mut self, chunks: &[(i32, i32)]) {
        let spawned_from = self.bolts.len();
        for &(cx, cz) in chunks {
            if self.world.random.next_int_bound(100_000).unwrap_or(1) != 0 {
                continue;
            }
            self.thunder_strike_chunk(cx, cz);
        }
        self.tick_fresh_bolts(spawned_from);
    }
    /// The strike half of `ServerLevel.tickThunder` after the 1-in-100,000
    /// roll for chunk `(cx, cz)` succeeds.
    pub(super) fn thunder_strike_chunk(&mut self, cx: i32, cz: i32) {
        // getBlockRandomPos(minX, 0, minZ, 15)
        let (x, z) = thunder_strike_column(&mut self.block_ticks, cx, cz);
        let Some(pos) = self.lightning_target(x, z) else {
            return;
        };
        let p = BlockPos::new(pos[0], pos[1], pos[2]);
        if !self.with_level(|b, level, _| b.is_raining_at(level, p)) {
            return;
        }
        // Skeleton trap: the local effective difficulty / 100
        // (`getCurrentDifficultyAt(pos)`).
        let difficulty = f64::from(
            self.local_difficulty([f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])])
                .effective,
        );
        let below = self.world.block(pos[0], pos[1] - 1, pos[2]);
        let trap = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
            && self.world.random.next_double() < difficulty * 0.01
            && !self.in_lightning_rods_tag(below);
        if !self.lightning_strike_allowed(None, pos, "weather") {
            return;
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
    /// A weather bolt joins before this tick's entity ticks, so its first
    /// tick (sound, fire, rod) is this tick's, not the next: tick the bolts
    /// spawned since `spawned_from`, under the same lease `tick_bolts` takes.
    pub(super) fn tick_fresh_bolts(&mut self, spawned_from: usize) {
        if self.bolts.len() > spawned_from {
            let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
            let mut fresh: Vec<Bolt> = self.bolts.drain(spawned_from..).collect();
            fresh.retain_mut(|b| self.tick_one_bolt(b));
            self.bolts.extend(fresh);
        }
    }
    /// Whether `state` belongs to the world's `#minecraft:lightning_rods`, data packs
    /// included (`BlockTags.LIGHTNING_RODS` for skeleton traps, `channeling.json` for
    /// trident channeling).
    pub(in crate::game) fn in_lightning_rods_tag(
        &self,
        state: horizon_world::registry::BlockStateId,
    ) -> bool {
        self.items()
            .block_tags
            .get("minecraft:lightning_rods")
            .is_some_and(|rods| rods.contains(&*self.res.facts().get(state).name))
    }
    /// `ServerLevel.findLightningRod`: `PoiManager.findClosest` over the
    /// lightning rod points of interest (`saved_poi`, covering vanilla rods and mod POI
    /// extensions) within 128 blocks of `center` whose block is the top (`WORLD_SURFACE`)
    /// of its column; the strike lands one above it. Horizon keeps no point-of-interest
    /// index, so this scans the loaded chunks the way `/locate poi` does.
    fn find_lightning_rod(&self, center: [i32; 3]) -> Option<[i32; 3]> {
        const RANGE: i32 = 128;
        let facts = self.res.facts();
        let registry = &self.pack.assets.registry;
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
                            registry
                                .state(horizon_world::registry::BlockStateId(state))
                                .is_some_and(|s| {
                                    horizon_world::poi::saved_poi(s)
                                        == Some(horizon_world::poi::PoiType::LightningRod)
                                })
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
        if !self
            .res
            .behaviours()
            .data(state)
            .is(horizon_world::level::classes::Class::LightningRod)
        {
            return;
        }
        let registry = &self.pack.assets.registry;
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
    /// `Entity.thunderHit` for the living mob `id` as hit by bolt `bolt`
    /// striking at `at`: None when the entity is not live before or after
    /// `entity_struck_by_lightning`, Some(false) when that hook cancelled the
    /// hit, Some(true) when the hit ran. `converted` and `powered` hold the
    /// bolt's once-per-bolt conversions and charged creepers; with `burn`
    /// false, fire ticks the base hit added are restored.
    pub(in crate::game) fn thunder_hit_mob(
        &mut self,
        id: u32,
        bolt: u32,
        at: [f64; 3],
        converted: &mut Vec<u32>,
        powered: &mut Vec<u32>,
        burn: bool,
    ) -> Option<bool> {
        self.mobs.iter().position(|m| m.id == id && m.alive())?;
        if !self.lightning_may_strike(id, bolt) {
            return Some(false);
        }
        let index = self.mobs.iter().position(|m| m.id == id && m.alive())?;
        let peaceful = self.ui.difficulty == 0;
        // LivingConversionEvent.Pre: a canceled conversion leaves the mob to
        // the lightning's fire and damage, as `super.thunderHit`.
        let outcome = match self.mobs[index].species() {
            Species::Pig if !peaceful => Some("minecraft:zombified_piglin"),
            Species::Villager if !peaceful => Some("minecraft:witch"),
            _ => None,
        };
        if let Some(outcome) = outcome {
            let old = self.mobs[index].clone();
            let params = horizon_client::mobs::conversion::Params {
                keep_equipment: false,
                preserve_can_pick_up_loot: old.species() == Species::Pig,
            };
            if let Some(new_id) = self.convert_to(&old, outcome, params, false, |_, _| {}) {
                if !burn && let Some(new) = self.mobs.iter_mut().find(|m| m.id == new_id) {
                    new.fire_ticks = old.fire_ticks;
                }
                return Some(true);
            }
        }
        let index = self.mobs.iter().position(|m| m.id == id && m.alive())?;
        let damage = Damage {
            kind: DamageKind::LightningBolt,
            attacker: None,
            from: Some(at),
            attacker_species: None,
            direct: false,
            direct_on_fire: false,
        };
        let m = &mut self.mobs[index];
        let mob_at = [m.position.x, m.position.y, m.position.z];
        match m.species() {
            Species::Mooshroom => {
                if !converted.contains(&m.id) {
                    converted.push(m.id);
                    m.extra.variant = 1 - m.extra.variant.min(1);
                    self.audio
                        .play("minecraft:entity.mooshroom.convert", Some(mob_at), 2.0, 1.0);
                }
                return Some(true);
            }
            Species::Turtle => {
                m.damage(
                    crate::game::entity::damage_level_of!(self),
                    f32::MAX,
                    damage,
                );
                return Some(true);
            }
            Species::Creeper => {
                m.extra.charged = true;
                powered.push(m.id);
            }
            // CopperGolem.thunderHit (after Entity.thunderHit's fire and
            // damage): once per bolt, an oxidized golem goes back one step
            // and its weathering timer (or wax, -2) is reset to -1.
            Species::CopperGolem if !converted.contains(&m.id) => {
                converted.push(m.id);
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
        let fire_ticks = m.fire_ticks;
        m.fire_ticks += 1;
        if m.fire_ticks == 0 {
            m.ignite_for_ticks(160);
        }
        m.damage(crate::game::entity::damage_level_of!(self), 5.0, damage);
        self.settle_creaking_hurt(id);
        if !burn && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            m.fire_ticks = fire_ticks;
        }
        Some(true)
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
        let bolt = b.id;
        let mut struck = Vec::new();
        let mut powered = Vec::new();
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
            let id = self.mobs[i].id;
            struck.push(self.mob_entity(&self.mobs[i]));
            b.hit.push(id);
            let _ = self.thunder_hit_mob(id, bolt, at, &mut b.converted, &mut powered, true);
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
        let source = horizon_client::health::HurtSource {
            damage_type: "minecraft:lightning_bolt",
            causing: bolt as i32,
            direct: bolt as i32,
            position: Some(at),
        };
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
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(id, &kind, source, vanilla) {
                        self.hurt_boat(i, 5.0, false);
                    }
                }
                EntityHandle::Cart(i) => {
                    let (id, kind) = (self.carts[i].id, self.carts[i].kind.id());
                    let vanilla = self.saved_refuses_damage(id, "minecraft:lightning_bolt", false);
                    if !self.native_nonliving_invulnerable(id, kind, source, vanilla) {
                        self.hurt_cart(i, 5.0, false, false, CartHit::default());
                    }
                }
                EntityHandle::Orb(i) => {
                    let id = self.orbs[i].id;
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
        self.bolts_in_range(camera).map(bolt_instance).collect()
    }

    /// The bolts this frame draws: [`Self::bolt_instances`] but for those a mod hid.
    pub(super) fn drawn_bolts(
        &self,
        camera: glam::DVec3,
    ) -> Vec<horizon_client::gfx::lightning::Bolt> {
        self.bolts_in_range(camera)
            .filter(|b| !self.render_canceled(b.id))
            .map(bolt_instance)
            .collect()
    }

    fn bolts_in_range(&self, camera: glam::DVec3) -> impl Iterator<Item = &Bolt> {
        let range = 64.0 * self.view_scale();
        self.bolts
            .iter()
            .filter(move |b| glam::DVec3::from(b.at).distance_squared(camera) < range * range)
    }

    /// The mods' render hooks of each bolt. Bolts have a pass of their own, so this runs with the
    /// frame's other entities, whose geometry what a mod draws joins.
    pub(super) fn bolt_render_hooks(
        &self,
        camera: glam::DVec3,
        partial: f32,
        out: &mut Vec<horizon_client::mesher::Vertex>,
    ) {
        for b in self.bolts_in_range(camera) {
            if self.mod_entity_pre(camera, out, || {
                let at = b.at.into();
                super::native_thing_draw::Thing::new(
                    b.id,
                    "minecraft:lightning_bolt",
                    partial,
                    at,
                    at,
                )
                .lit(horizon_client::block_entity_render::vertex_light(0xFF))
            }) {
                self.mod_entity_post(camera, out);
            }
        }
    }
}

impl Game<'_> {
    /// `EntityStruckByLightningEvent`, before `thunderHit` on entity `entity`
    /// from bolt `bolt`: false when a mod cancelled the hit. The entity still
    /// counts as struck (`hitEntities`).
    pub(in crate::game) fn lightning_may_strike(&mut self, entity: u32, bolt: u32) -> bool {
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
#[path = "lightning/tests.rs"]
mod tests;

// A conversion keeps the old mob's state; lives here for the lightning's.
#[cfg(test)]
#[path = "tests/mob_conversion_state_tests.rs"]
mod mob_conversion_state_tests;
