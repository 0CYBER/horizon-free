//! Pillager patrols (`PatrolSpawner`), the raid omen, and raids (`Raids`):
//! their waves, boss bar, victory and the raiders' bookkeeping. The rules are
//! `horizon_client::patrol` and `horizon_client::raid`; this is the game's
//! side of them.
use super::{Dim, Game, creatures::Finalized};
use horizon_client::mobs::villager as mobs_villager;
use horizon_client::{
    effects::{EffectInstance, OmenTick},
    mobs::{
        Mob, Species, raider,
        spawn_rules::{self, SpawnLevel},
        spawn_selection::{Heightmap, NaturalLevel},
    },
    patrol::{GameplayAttributes, Member, PatrolLevel, PatrolSpawner},
    raid::{self, Action, BarName, RaidLevel, RaidPlayer, RaiderInfo, Raids, Spawn},
    random_source,
};
use horizon_core::nbt::Tag;
use horizon_core::{
    geometry::Vec3,
    random::{LegacyRandom, LevelRandom, RandomSource},
};
use horizon_gameplay::village_siege::{SiegeLevel, VillageSiege};
use std::collections::{HashMap, HashSet};

/// Patrol and raid state owned by the game.
#[derive(Default)]
pub(super) struct Raiding {
    patrol: PatrolSpawner,
    siege: VillageSiege,
    /// The raids of the dimension the player is in, and that dimension.
    pub(super) raids: Raids,
    loaded: Option<Dim>,
    /// Raids read before their first raid tick, whose randoms that tick seeds
    /// (their ids and positions in the file).
    unseeded: Option<Vec<(i32, usize)>>,
    /// The last raider hurt each raid's bar has seen (`Raider.hurtServer`).
    bar_hurts: HashMap<i32, u64>,
    /// Standalone levels without world registries use the prepared patrol tracks.
    attributes: std::sync::OnceLock<Box<GameplayAttributes>>,
    /// Beds near each raid's centre, rescanned now and then (`HOME` points
    /// of interest for `RaiderMoveThroughVillageGoal`).
    homes: HashMap<i32, (i64, std::sync::Arc<Vec<[i32; 3]>>)>,
}

/// A level's living raid members, in mob-list order.
pub(super) fn members(mobs: &[Mob], id: i32) -> impl Iterator<Item = &Mob> {
    mobs.iter().filter(move |m| {
        m.alive() && !m.removed && raider::state(m).is_some_and(|s| s.raid_id == Some(id))
    })
}

impl Raiding {
    /// Whether the raids held are level `dim`'s (read, or lent to a region's game).
    pub(super) fn raids_in(&self, dim: Dim) -> bool {
        self.loaded == Some(dim)
    }
    pub(super) fn raids(&self, dimension: &str) -> Option<&Raids> {
        self.loaded
            .filter(|dim| dim.id() == dimension)
            .map(|_| &self.raids)
    }
    pub(super) fn raids_mut(&mut self, dimension: &str) -> Option<&mut Raids> {
        self.loaded
            .filter(|dim| dim.id() == dimension)
            .map(|_| &mut self.raids)
    }
    /// Exchange the level-held parts (`ServerLevel.getRaids`) with another
    /// level's (game/world/levels.rs).
    pub(super) fn swap_level(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.raids, &mut other.raids);
        std::mem::swap(&mut self.loaded, &mut other.loaded);
        std::mem::swap(&mut self.unseeded, &mut other.unseeded);
        std::mem::swap(&mut self.bar_hurts, &mut other.bar_hurts);
        std::mem::swap(&mut self.homes, &mut other.homes);
    }
}

pub(super) use horizon_gameplay::custom_spawner::{section, sections_to_village};

/// The level as a raid sees it, with this tick's village data.
struct Lvl<'a, 'g> {
    game: &'a Game<'g>,
    difficulty: i32,
    centers: &'a HashSet<(i32, i32, i32)>,
}
impl RaidLevel for Lvl<'_, '_> {
    fn difficulty(&self) -> i32 {
        self.difficulty
    }
    fn has_chunk_at(&self, p: [i32; 3]) -> bool {
        self.game.world.chunks.contains_key(&(p[0] >> 4, p[2] >> 4))
    }
    fn has_chunks_at(&self, x0: i32, z0: i32, x1: i32, z1: i32) -> bool {
        (x0 >> 4..=x1 >> 4)
            .all(|cx| (z0 >> 4..=z1 >> 4).all(|cz| self.game.world.chunks.contains_key(&(cx, cz))))
    }
    fn sections_to_village(&self, p: [i32; 3]) -> i32 {
        sections_to_village(self.centers, section(p))
    }
    fn surface_height(&self, x: i32, z: i32) -> i32 {
        self.game.surface_height(x, z)
    }
    /// `ServerLevel.isPositionEntityTicking`: a loaded chunk whose entities
    /// tick (`canPositionTick`) in entity ticking range, not merely loaded.
    fn is_position_entity_ticking(&self, p: [i32; 3]) -> bool {
        self.game.raid_spawn_chunk_ticking(p)
    }
    fn ravager_can_spawn(&self, [x, y, z]: [i32; 3]) -> bool {
        let g = self.game;
        let w = g.mob_world_base(&[]);
        spawn_rules::is_spawn_position_ok("minecraft:ravager", Species::Ravager, &w, x, y, z)
            || w.block_name(x, y - 1, z) == "minecraft:snow"
                && g.res.facts().is_air(g.world.block(x, y, z))
    }
    fn players(&self) -> Vec<RaidPlayer> {
        // The players of the level in place: a server has none of its own.
        self.game
            .level_players()
            .into_iter()
            .map(|p| RaidPlayer {
                uuid: p.uuid,
                position: [p.position.x, p.position.y, p.position.z],
                block: block_of(p.position),
                alive: p.alive,
            })
            .collect()
    }
}

/// The game level as the patrol spawner reads it.
struct PatrolCx<'a, 'g, 'h> {
    level: super::natural_spawning::GameLevel<'a, 'g>,
    centers: HashSet<(i32, i32, i32)>,
    can_spawn: &'h dyn Fn(&Game, [i32; 3]) -> bool,
}
impl SpawnLevel for PatrolCx<'_, '_, '_> {
    fn within_world_border(&self, x: i32, z: i32) -> bool {
        self.level.within_world_border(x, z)
    }
    fn state(&self, x: i32, y: i32, z: i32) -> horizon_world::registry::BlockStateId {
        self.level.state(x, y, z)
    }
    fn facts(&self) -> &horizon_client::blocks::BlockFacts {
        self.level.facts()
    }
    fn mob_data(&self) -> &horizon_client::mobs::data::MobData {
        self.level.mob_data()
    }
    fn block_tag(&self, tag: &str, block: &str) -> bool {
        self.level.block_tag(tag, block)
    }
    fn biome_tag(&self, tag: &str, x: i32, y: i32, z: i32) -> bool {
        self.level.biome_tag(tag, x, y, z)
    }
    fn sky_light(&self, x: i32, y: i32, z: i32) -> i32 {
        self.level.sky_light(x, y, z)
    }
    fn block_light(&self, x: i32, y: i32, z: i32) -> i32 {
        self.level.block_light(x, y, z)
    }
    fn sky_darken(&self) -> i32 {
        SpawnLevel::sky_darken(&self.level)
    }
    fn thundering(&self) -> bool {
        self.level.thundering()
    }
    fn sea_level(&self) -> i32 {
        self.level.sea_level()
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.level.world_surface(x, z)
    }
    fn peaceful(&self) -> bool {
        self.level.peaceful()
    }
    fn dimension_type(&self) -> &horizon_world::dimension_type::DimensionFacts {
        self.level.dimension_type()
    }
    fn surface_slime_chance(&self, x: i32, y: i32, z: i32) -> f32 {
        self.level.surface_slime_chance(x, y, z)
    }
    fn world_seed(&self) -> i64 {
        self.level.world_seed()
    }
    fn player_near(&self, x: f64, y: f64, z: f64, distance: f64) -> bool {
        self.level.player_near(x, y, z, distance)
    }
}
impl PatrolLevel for PatrolCx<'_, '_, '_> {
    fn spawn_patrols(&self) -> bool {
        self.level
            .game
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_PATROLS)
    }
    fn bright_outside(&self) -> bool {
        !self.level.game.dimension_type().has_fixed_time && self.level.game.sky_darken() < 4
    }
    /// `PatrolSpawner.tick` picks from `level.players()`: the local player
    /// and every guest in the level.
    fn patrol_players(&self) -> Vec<([i32; 3], bool)> {
        self.level
            .players
            .iter()
            .map(|p| (block_of(p.position), p.spectator))
            .collect()
    }
    fn sections_to_village(&self, pos: [i32; 3]) -> i32 {
        sections_to_village(&self.centers, section(pos))
    }
    fn has_chunk(&self, cx: i32, cz: i32) -> bool {
        self.level.game.world.chunks.contains_key(&(cx, cz))
    }
    fn can_pillager_patrol_spawn(&self, pos: [i32; 3]) -> bool {
        (self.can_spawn)(self.level.game, pos)
    }
    fn effective_difficulty(&self, pos: [i32; 3]) -> f32 {
        self.level
            .game
            .local_difficulty([f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])])
            .effective
    }
    fn motion_blocking_no_leaves(&self, x: i32, z: i32) -> i32 {
        self.level
            .heightmap(Heightmap::MotionBlockingNoLeaves, x, z)
    }
}

fn block_of(p: Vec3) -> [i32; 3] {
    [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
}

impl Game<'_> {
    /// `Heightmap.Types.WORLD_SURFACE`: the first free block above the
    /// highest non-air one. Cave air and void air are air too (`Heightmap.NOT_AIR`).
    pub(in crate::game) fn surface_height(&self, x: i32, z: i32) -> i32 {
        self.world
            .world_surface(x, z, |state| self.res.facts().is_air(state))
            .max(self.world.shape.min_y)
    }
    /// Process POI removals before either omens or raids look up the village.
    /// The mob pass already logs every block edit for navigation, including
    /// intermediate states when a block is removed and replaced in one tick.
    fn release_removed_village_pois(&mut self) {
        use horizon_client::mobs::villager_brain::{poi_of_state, release_removed_pois};
        use horizon_world::registry::BlockStateId;
        if self.world.path_writes.get_or_insert_default().is_empty() {
            return;
        }
        let removed = {
            let view = self.mob_world_base_without_teams(&[]);
            let mut removed = HashSet::new();
            for &((x, y, z), old, new, _) in self.world.path_writes.as_deref().unwrap_or_default() {
                if let Some(kind) = poi_of_state(&view, BlockStateId(old))
                    && poi_of_state(&view, BlockStateId(new)) != Some(kind)
                {
                    removed.insert([x, y, z]);
                }
            }
            removed
        };
        if !removed.is_empty() {
            for m in &mut self.mobs {
                release_removed_pois(m, &removed);
            }
        }
    }

    /// Every claimed village point of interest (job sites, beds, bells).
    fn village_pois(&self) -> Vec<[i32; 3]> {
        let mut out: Vec<[i32; 3]> = Vec::new();
        self.for_each_village_poi(&self.world, &self.mobs, |p| {
            if !out.contains(&p) {
                out.push(p);
            }
        });
        out
    }
    pub(super) fn difficulty_id(&self) -> i32 {
        use horizon_world::food::Difficulty;
        match self.world.health_rules.difficulty {
            Difficulty::Peaceful => 0,
            Difficulty::Easy => 1,
            Difficulty::Normal => 2,
            Difficulty::Hard => 3,
        }
    }
    fn player_block(&self) -> Option<[i32; 3]> {
        self.player.as_ref().map(|p| block_of(p.position))
    }
    /// A region game's raids as it is lent its part of level `from`: none yet, marked read so the game does not
    /// read the level's file and tick a copy. The raids centred on its ground follow
    /// (game/runtime/region_level_data.rs), and their ids come from the level's one counter.
    pub(super) fn lend_raids_from(&mut self, from: &Game<'_>) {
        if self.raiding.raids_in(from.dim) {
            return;
        }
        let mut raids = Raids::default();
        raids.next_id = from.raiding.raids.next_id;
        raids.dirty = false;
        self.raiding.raids = raids;
        self.raiding.loaded = Some(from.dim);
        self.raiding.unseeded = None;
        self.raiding.bar_hurts.clear();
        self.raiding.homes.clear();
    }
    /// The raids region game `w` started, moved into the level's.
    pub(super) fn take_raids_back(&mut self, w: &mut Game<'_>) {
        let raids = std::mem::take(&mut w.raiding.raids);
        self.raiding.raids.absorb(raids);
        for (id, hurt) in w.raiding.bar_hurts.drain() {
            self.raiding.bar_hurts.insert(id, hurt);
        }
        // Marked not read: a game lent again for another level reads that level's.
        w.raiding.loaded = None;
    }
    pub(super) fn raids_path(&self, dim: Dim) -> std::path::PathBuf {
        horizon_client::save::dimension_dir(&self.world_root, dim.id())
            .join("data/minecraft/raids.dat")
    }
    /// The raids of the player's dimension, seeded (the previous dimension's
    /// saved first).
    pub(super) fn load_raids(&mut self) {
        self.read_raids();
        if let Some(order) = self.raiding.unseeded.take() {
            let seed = random_source::unique_seed();
            self.raiding.raids.seed_loaded(seed, &order);
        }
    }
    /// Reads the raids of the player's dimension from its file (the previous
    /// dimension's saved first), as a level opens (`ServerLevel`'s
    /// constructor). Their own randoms are seeded by `load_raids` on the first
    /// raid tick without drawing from the level's stream.
    pub(super) fn read_raids(&mut self) {
        if self.raiding.loaded == Some(self.dim) {
            return;
        }
        if self.raiding.loaded.is_some() {
            self.save_raids();
        }
        self.raiding.loaded = Some(self.dim);
        self.raiding.bar_hurts.clear();
        self.raiding.homes.clear();
        let (raids, order) = match horizon_client::save::read_saved_dat(&self.raids_path(self.dim))
            .and_then(|tag| tag.get("data").cloned())
        {
            Some(data) => Raids::from_nbt_unseeded(&data),
            None => (Raids::default(), Vec::new()),
        };
        self.raiding.raids = raids;
        self.raiding.unseeded = Some(order);
    }
    /// `Raids` as its dimension's `raids.dat`, when it changed.
    pub(super) fn save_raids(&mut self) {
        let Some(dim) = self.raiding.loaded else {
            return;
        };
        if !self.raiding.raids.dirty || self.remote.is_some() || !self.region_write_allowed() {
            return;
        }
        // With regions on, the file holds every game's raids (game/runtime/region_level_data.rs).
        if self.shares_level_data() {
            let path = self.raids_path(dim);
            if self.write_shared_raids(&path) {
                self.raiding.raids.dirty = false;
            }
            return;
        }
        let tag = horizon_core::nbt::Tag::compound([
            ("data", self.raiding.raids.to_nbt()),
            (
                "DataVersion",
                horizon_core::nbt::Tag::Int(horizon_world::WORLD_DATA_VERSION),
            ),
        ]);
        if self.region_write_allowed()
            && horizon_client::save::write_dat(&self.raids_path(dim), tag).is_ok()
        {
            self.raiding.raids.dirty = false;
        }
    }

    /// `ServerPlayer.raidOmenPosition` belongs to the acting player's data.
    /// Guest turns swap this record in, and it travels with the guest between regions.
    fn remember_raid_omen(&mut self, pos: [i32; 3]) {
        let extra = self
            .level
            .player_extra
            .get_or_insert_with(|| Tag::Compound(Default::default()));
        if let Tag::Compound(map) = extra {
            map.insert("raid_omen_position".into(), Tag::IntArray(pos.to_vec()));
        }
    }

    fn take_raid_omen(&mut self) -> Option<[i32; 3]> {
        let Tag::Compound(map) = self.level.player_extra.as_mut()? else {
            return None;
        };
        let Tag::IntArray(pos) = map.remove(&"raid_omen_position".into())? else {
            return None;
        };
        pos.try_into().ok()
    }

    fn gameplay_attributes(&self) -> &GameplayAttributes {
        self.raiding
            .attributes
            .get_or_init(|| Box::new(GameplayAttributes::load(&self.options.resources)))
    }

    /// `EnvironmentAttributeSystem.getValue`: the dimension, biome and
    /// ordered tracks, each on its own world clock.
    fn gameplay_attribute(&self, key: &str, at: [i32; 3]) -> bool {
        let biome = self
            .world
            .chunks
            .get(&(at[0] >> 4, at[2] >> 4))
            .map(|column| world_biomes!(self).get(column.biome(at[0], at[1], at[2])));
        let Some(env) = self.bound_environment(self.dim) else {
            return self.gameplay_attributes().value(
                key,
                &self.dimension_type().id,
                biome.map_or("", |b| &b.name),
                self.world.day_time,
            );
        };
        let biome = biome.map(|b| &b.attributes);
        let clock = |name: &str| self.named_clock_time(name);
        !matches!(
            env.value_at(key, &clock, self.weather_levels(1.0), biome, biome),
            Some(horizon_world::environment_attributes::Value::Bool(false))
        )
    }

    /// `BadOmenMobEffect` and `RaidOmenMobEffect.applyEffectTick` for the
    /// player's effect tick: Bad Omen inside a village becomes Raid Omen,
    /// whose last tick starts or extends a raid where it began.
    pub(super) fn omen_tick(&mut self, e: &EffectInstance) -> OmenTick {
        if self.spectator() || self.current_staff_vanished() || self.player.is_none() {
            return OmenTick::Continue;
        }
        let Some(pos) = self.player_block() else {
            return OmenTick::Continue;
        };
        self.load_raids();
        match e.id {
            "bad_omen" => {
                self.release_removed_village_pois();
                if self.difficulty_id() != 0
                    && sections_to_village(&self.village_centers(), section(pos)) <= 1
                    && self
                        .raiding
                        .raids
                        .nearby(pos)
                        .is_none_or(|(_, r)| r.omen_level < raid::MAX_OMEN_LEVEL)
                {
                    self.remember_raid_omen(pos);
                    return OmenTick::Add(EffectInstance::new("raid_omen", 600, e.amplifier));
                }
                OmenTick::Continue
            }
            "raid_omen" => match self.take_raid_omen() {
                Some(at) => {
                    self.create_or_extend_raid(at, Some(e.amplifier));
                    OmenTick::Remove
                }
                None => OmenTick::Continue,
            },
            _ => OmenTick::Continue,
        }
    }
    /// The Raid Omen sound when the effect is first added
    /// (`MobEffect.onEffectAdded`: at the player's feet).
    pub(super) fn raid_omen_added(&mut self) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        self.audio
            .play("minecraft:event.mob_effect.raid_omen", Some(at), 1.0, 1.0);
    }
    /// `Raids.createOrExtendRaid`: not for spectators, with the `raids` rule
    /// and where raids may start; the raid centres on the occupied village
    /// points of interest within 64 blocks.
    pub(super) fn create_or_extend_raid(
        &mut self,
        at: [i32; 3],
        amplifier: Option<i32>,
    ) -> Option<i32> {
        if self.spectator()
            || self.current_staff_vanished()
            || !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::RAIDS)
            || !self.gameplay_attribute(horizon_client::patrol::CAN_START_RAID, at)
        {
            return None;
        }
        self.load_raids();
        self.release_removed_village_pois();
        let center = raid::raid_center(at, &self.village_pois());
        // The new raid's own random: `RandomSource.create()`, not the level's.
        let seed = random_source::unique_seed();
        let difficulty = self.difficulty_id();
        if self.raiding.raids.nearby(center).is_none() {
            // A new raid: with regions on, its id is the level's next, whichever game makes it.
            self.reserve_raid_id();
        }
        let (id, triggered) = self
            .raiding
            .raids
            .create_or_extend(center, difficulty, amplifier, seed);
        if triggered {
            self.award_custom_stat("raid_trigger", 1);
            self.trigger_player("minecraft:voluntary_exile");
            if let Some(level) = self.level(self.dim.id()) {
                self.native_raid_state_change(
                    mod_api::RaidRef::new(level, id),
                    center,
                    "triggered",
                );
            }
        }
        Some(id)
    }
    /// The raids of the level in place, once they are read (`read_raids`).
    pub(super) fn raids_in_place(&self) -> Option<&Raids> {
        self.raiding.raids(self.dim.id())
    }
    /// `ServerLevel.getRaidAt`.
    pub(super) fn raiding_nearby(&self, at: [i32; 3]) -> Option<i32> {
        self.raiding.raids.nearby(at).map(|(id, _)| id)
    }
    /// `ServerLevel.getRaidAt(blockPosition())` for `m`: an active raid within
    /// 96 blocks of its block.
    pub(super) fn raid_at_mob(&self, m: &Mob) -> bool {
        self.raiding_nearby(block_of(m.position)).is_some()
    }
    /// The loot facts of a live mob (`drops::loot_entity`), its vehicle, and `Raider.hasRaid`.
    pub(in crate::game) fn mob_loot_entity(&self, m: &Mob) -> horizon_world::loot::LootEntity {
        let mut e =
            horizon_client::mobs::drops::loot_entity(m, self.vehicle_loot_entity(m.extra.mount));
        if e.captain.is_some() && !e.has_raid {
            e.has_raid = self.raid_at_mob(m);
        }
        e.custom_data = Some(self.mob_custom_data(m));
        e.scores = self.known_scores(crate::game::commands::Target::Mob(m.id));
        e
    }
    /// `Entity.get(CUSTOM_DATA)`: the `data` compound of the saved entity
    /// (empty when it has none), as `custom_data_of` answers.
    pub(super) fn mob_custom_data(&self, m: &Mob) -> horizon_core::nbt::Tag {
        horizon_core::nbt::Tag::Compound(
            self.persist
                .raw
                .get(&m.id)
                .and_then(|raw| match raw.get("data") {
                    Some(horizon_core::nbt::Tag::Compound(data)) => Some(data.clone()),
                    _ => None,
                })
                .unwrap_or_default(),
        )
    }
    /// `/raid start`: a raid in the local village at the given omen level.
    /// `RaidCommand.start` reaches it through `Raids.createOrExtendRaid`, so
    /// the player's Raid Omen is absorbed (`Raid.absorbRaidOmen`) before the
    /// command sets the level.
    pub(super) fn raid_command_create(&mut self, at: [i32; 3], omen_level: i32) -> bool {
        self.load_raids();
        let amplifier = self.potions.effects.amplifier("raid_omen");
        let Some(id) = self.create_or_extend_raid(at, amplifier) else {
            return false;
        };
        if let Some(r) = self.raiding.raids.get_mut(id) {
            r.omen_level = omen_level;
        }
        self.raiding.raids.dirty = true;
        true
    }
    pub(super) fn raid_command_stop(&mut self, id: i32) {
        if let Some(center) = self.raiding.raids.stop(id)
            && let Some(level) = self.level(self.dim.id())
        {
            self.native_raid_state_change(mod_api::RaidRef::new(level, id), center, "stopped");
        }
    }
    pub(super) fn raid_set_omen(&mut self, id: i32, level: i32) -> i32 {
        self.raiding.raids.set_omen_level(id, level).unwrap_or(0)
    }
    pub(super) fn raid_glow(&mut self, id: i32) {
        for m in &mut self.mobs {
            if raider::state(m).is_some_and(|s| s.raid_id == Some(id)) {
                m.add_effect("glowing", 1000, 1);
            }
        }
    }
    /// The `/raid check` summary line.
    pub(super) fn raid_status_text(&self, id: i32) -> String {
        let Some(r) = self.raiding.raids.get(id) else {
            return String::new();
        };
        let members: Vec<&Mob> = self.raid_members(id).collect();
        let health: f32 = members.iter().fold(0.0, |a, m| a + m.health);
        // Java's string concatenation of the floats: `20.0`, not `20`.
        format!(
            "Num groups spawned: {} Raid omen level: {} Num mobs: {} Raid health: {} / {}",
            r.groups_spawned,
            r.omen_level,
            members.len(),
            horizon_core::java_number::float_to_string(health),
            horizon_core::java_number::float_to_string(r.total_health)
        )
    }
    /// A raid's members (`groupRaiderMap`): the living raiders it counts.
    pub(super) fn raid_members(&self, id: i32) -> impl Iterator<Item = &Mob> {
        members(&self.mobs, id)
    }
    /// `getHealthOfLivingRaiders`, leaving out one raider.
    fn remaining_raider_health(&self, id: i32, except: Option<u32>) -> f32 {
        self.raid_members(id)
            .filter(|m| Some(m.id) != except)
            .fold(0.0, |a, m| a + m.health)
    }
    /// The bar update the last hurt raider of a raid asked for
    /// (`Raider.hurtServer` runs `updateBossbar` before the damage).
    fn flush_raid_bar(&mut self, id: i32) {
        let seen = self.raiding.bar_hurts.get(&id).copied().unwrap_or(0);
        let last = self
            .raid_members(id)
            .filter_map(|m| raider::state(m).map(|s| (s.hurt_seq, m.id, s.pre_hurt_health)))
            .filter(|h| h.0 > seen)
            .max_by_key(|h| h.0);
        let Some((seq, mob, before)) = last else {
            return;
        };
        let living = self.remaining_raider_health(id, Some(mob)) + before;
        if let Some(r) = self.raiding.raids.get_mut(id) {
            r.update_bossbar(living);
        }
        self.raiding.bar_hurts.insert(id, seq);
    }

    /// The members of every raid, for `Raids.tick`.
    fn raider_infos(&self) -> HashMap<i32, Vec<RaiderInfo>> {
        let mut out: HashMap<i32, Vec<RaiderInfo>> = HashMap::new();
        for m in &self.mobs {
            if !m.alive() || m.removed {
                continue;
            }
            let Some(s) = raider::state(m) else { continue };
            let Some(id) = s.raid_id else { continue };
            let position = block_of(m.position);
            out.entry(id).or_default().push(RaiderInfo {
                id: m.id,
                wave: s.wave,
                health: m.health,
                position,
                tick_count: m.age as i32,
                no_action_time: m.ai.no_action_time,
                ticks_outside: s.ticks_outside_raid,
                removed: false,
                other_dimension: false,
                in_level: true,
                patrol_leader: s.patrol_leader,
            });
        }
        out
    }
    /// Raiders loaded with a `RaidId` join their raid
    /// (`readAdditionalSaveData`: `addWaveMob` without counting health, and
    /// the wave's leader).
    fn register_loaded_raiders(&mut self) {
        let pending: Vec<(u32, i32, i32, f32, bool)> = self
            .mobs
            .iter()
            .filter(|m| m.alive() && !m.removed)
            .filter_map(|m| {
                let s = raider::state(m)?;
                (!s.registered).then_some(())?;
                Some((m.id, s.raid_id?, s.wave, m.health, s.patrol_leader))
            })
            .collect();
        for (mob, id, wave, health, leader) in pending {
            let living = self.remaining_raider_health(id, None);
            let known = match self.raiding.raids.get_mut(id) {
                Some(r) => {
                    r.add_wave_mob(health, false, living);
                    if leader {
                        r.set_leader(wave, mob);
                    }
                    self.raiding.raids.dirty = true;
                    true
                }
                None => false,
            };
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                let s = raider::state_mut(m);
                s.registered = true;
                if !known {
                    s.raid_id = None;
                }
            }
        }
    }
    /// `ServerLevel.tick` for the raids and their raiders.
    pub(super) fn tick_raids(&mut self) {
        // A region's game ticks the raids centred on its ground (game/runtime/region_level_data.rs).
        if self.remote.is_some() {
            return;
        }
        self.load_raids();
        self.release_removed_village_pois();
        self.register_loaded_raiders();
        for id in self.raiding.raids.ids() {
            self.flush_raid_bar(id);
        }
        let centers = self.village_centers();
        let infos = self.raider_infos();
        let old_states: HashMap<_, _> = self
            .raiding
            .raids
            .ids()
            .into_iter()
            .filter_map(|id| {
                self.raiding
                    .raids
                    .get(id)
                    .map(|r| (id, (r.status, r.center)))
            })
            .collect();
        let mut raids = std::mem::take(&mut self.raiding.raids);
        let actions = {
            let lvl = Lvl {
                game: self,
                difficulty: self.difficulty_id(),
                centers: &centers,
            };
            let members = |id: i32| infos.get(&id).cloned().unwrap_or_default();
            raids.tick(
                &lvl,
                self.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::RAIDS),
                &members,
            )
        };
        self.raiding.raids = raids;
        for (id, (old, _)) in old_states {
            if let Some(r) = self.raiding.raids.get(id)
                && r.status != old
                && let Some(level) = self.level(self.dim.id())
            {
                self.native_raid_state_change(
                    mod_api::RaidRef::new(level, id),
                    r.center,
                    r.status.name(),
                );
            }
        }
        for (id, action) in actions {
            self.apply_raid_action(id, action);
        }
        self.sync_raiders(&centers);
        let infos = self.raider_infos();
        self.sync_villager_raids(&infos);
    }
    fn apply_raid_action(&mut self, id: i32, action: Action) {
        match action {
            Action::Spawn { pos, wave, spawns } => self.spawn_wave(id, pos, wave, &spawns),
            Action::Horn { pos, seed } => self.raid_horn(id, pos, seed),
            Action::Remove { id: mob } => {
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                    let s = raider::state_mut(m);
                    s.raid_id = None;
                    s.active_raid = false;
                }
            }
            Action::SetOutside { id: mob, ticks } => {
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                    raider::state_mut(m).ticks_outside_raid = ticks;
                }
            }
            // Raid.tick on a victory: each hero who is still alive.
            Action::Victory { heroes, amplifier } => self.for_each_player(|g| {
                if heroes.contains(&g.acting_uuid()) && !g.spectator() {
                    let mut effect =
                        EffectInstance::new("hero_of_the_village", raid::HERO_DURATION, amplifier);
                    effect.visible = false;
                    g.potions.effects.add(effect);
                    g.award_custom_stat("raid_win", 1);
                    g.trigger_player("minecraft:hero_of_the_village");
                }
            }),
        }
    }
    /// `Raid.playSound`: the horn, 13 blocks from each player toward the wave,
    /// for everyone within 64 blocks or in the raid. One seed for every packet
    /// (`SoundSource.NEUTRAL`, volume 64, pitch 1).
    fn raid_horn(&mut self, id: i32, pos: [i32; 3], seed: i64) {
        // `raidEvent.getPlayers()`: every member of the bar is sent the horn,
        // however far they stand from the wave; everyone else by distance.
        let members: Vec<u128> = self
            .raiding
            .raids
            .get(id)
            .map_or_else(Vec::new, |r| r.bar.players.clone());
        let participating = |uuid: u128| members.contains(&uuid);
        let (rx, rz) = (f64::from(pos[0]) + 0.5, f64::from(pos[2]) + 0.5);
        let local_uuid = horizon_client::lan::playerdata::ints_uuid(self.acting_uuid());
        if let Some(p) = self.player.as_ref()
            && let Some(at) = raid::horn_at(
                [p.position.x, p.position.y, p.position.z],
                rx,
                rz,
                participating(local_uuid),
            )
        {
            // This window only. A positioned `play` would be broadcast to
            // every guest on top of the packet each of them is sent.
            let capture = self.audio.capture.take();
            let neutral = horizon_client::settings::SOUND_SOURCES
                .iter()
                .position(|s| *s == "neutral")
                .unwrap_or(0);
            self.audio
                .play_on(neutral, "minecraft:event.raid.horn", Some(at), 64.0, 1.0);
            self.audio.capture = capture;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let dim = host.hub.config.dimension.clone();
        let spotted: Vec<(u32, u128, [f64; 3], bool)> = host
            .hub
            .guests
            .iter()
            .map(|g| (g.conn, g.uuid, g.position, g.placed && g.dimension == dim))
            .collect();
        let neutral = horizon_client::settings::SOUND_SOURCES
            .iter()
            .position(|s| *s == "neutral")
            .unwrap_or(0) as i32;
        for (conn, uuid, position, here) in spotted {
            if !here {
                continue;
            }
            let Some(at) = raid::horn_at(position, rx, rz, participating(uuid)) else {
                continue;
            };
            let packet =
                host.hub
                    .sound_packet("minecraft:event.raid.horn", at, 64.0, 1.0, neutral, seed);
            host.hub.send_to(conn, &packet);
        }
    }
    /// `Raid.spawnGroup`: a wave of raiders at `pos`, the leader wearing the
    /// banner, ravagers carrying their riders.
    fn spawn_wave(&mut self, raid_id: i32, pos: [i32; 3], wave: i32, spawns: &[Spawn]) {
        let Some(raid) = self.raiding.raids.get(raid_id) else {
            return;
        };
        let (odds, planned_health) = (raid.enchant_odds(), raid.total_health);
        let mut spawned = 0;
        let mut admitted_health = 0.0;
        for sp in spawns {
            let Some((id, health)) =
                self.spawn_raider(sp.kind.entity(), pos, raid_id, wave, sp.leader, odds)
            else {
                continue;
            };
            spawned += 1;
            admitted_health += health;
            if let Some(kind) = sp.rider
                && let Some((rider, health)) =
                    self.spawn_raider(kind.entity(), pos, raid_id, wave, false, odds)
            {
                admitted_health += health;
                self.mount_mob(rider, id);
            }
        }
        // The planner counted the vanilla group before spawn hooks could
        // veto a mob or change its health. Correct just that difference,
        // preserving any removals the hooks made while the wave joined.
        // Even when every spawn succeeded, a join hook may have emptied
        // the bar by discarding earlier members before the last one joined.
        let living = self.remaining_raider_health(raid_id, None);
        if let Some(raid) = self.raiding.raids.get_mut(raid_id) {
            if admitted_health != planned_health {
                raid.total_health += admitted_health - planned_health;
            }
            if raid.total_health > 0.0 {
                raid.update_bossbar(living);
            } else {
                raid.bar.progress = 0.0;
            }
            self.raiding.raids.dirty |= admitted_health != planned_health;
        }
        let added = self.spawn_content_raiders(raid_id, pos, wave, odds);
        self.native_raid_spawn_wave(raid_id, pos, wave, spawned + added);
    }
    fn raid_spawn_chunk_ticking(&self, [x, _, z]: [i32; 3]) -> bool {
        self.world.loaded(x, z) && self.tickets.levels().entity_ticking_at(x, z)
    }
    /// Append content types after vanilla has composed the wave and drawn its
    /// riders. Only an admitted, living mob adds its actual health to the bar.
    fn spawn_content_raiders(
        &mut self,
        raid_id: i32,
        pos: [i32; 3],
        wave: i32,
        odds: f32,
    ) -> usize {
        let Some(raid) = self.raiding.raids.get(raid_id) else {
            return 0;
        };
        let slot = if wave > raid.num_groups {
            7
        } else if (1..=7).contains(&wave) {
            (wave - 1) as usize
        } else {
            return 0;
        };
        let entries = &self.res.rest().raid_waves[slot];
        if entries.is_empty() || !self.raid_spawn_chunk_ticking(pos) {
            return 0;
        }
        let entries = entries.clone();
        let mut added = 0;
        for (kind, count) in entries.iter() {
            let eligible = self
                .res
                .mob_types()
                .get(kind)
                .is_some_and(|t| raider::can_be_leader(t.species));
            for _ in 0..*count {
                let leader = eligible
                    && self
                        .raiding
                        .raids
                        .get(raid_id)
                        .is_some_and(|r| r.leader(wave).is_none());
                let Some((_, health)) = self.spawn_raider(kind, pos, raid_id, wave, leader, odds)
                else {
                    continue;
                };
                let living = self.remaining_raider_health(raid_id, None);
                if let Some(raid) = self.raiding.raids.get_mut(raid_id) {
                    raid.add_wave_mob(health, true, living);
                    self.raiding.raids.dirty = true;
                    added += 1;
                }
            }
        }
        added
    }
    /// `Raid.joinRaid` for a new raider: placed at the block's centre one
    /// above, finalized for an event, its raid buffs applied.
    fn spawn_raider(
        &mut self,
        kind: &str,
        pos: [i32; 3],
        raid_id: i32,
        wave: i32,
        leader: bool,
        odds: f32,
    ) -> Option<(u32, f32)> {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 1.0,
            f64::from(pos[2]) + 0.5,
        ];
        let id = self.spawn_event_mob(kind, at, leader, raider::Reason::Event)?;
        let m = self
            .mobs
            .iter_mut()
            .find(|m| m.id == id && m.alive() && !m.removed)?;
        let s = raider::state_mut(m);
        s.raid_id = Some(raid_id);
        s.wave = wave;
        s.can_join_raid = true;
        s.ticks_outside_raid = 0;
        s.active_raid = true;
        s.registered = true;
        m.on_ground = true;
        let health = m.health;
        self.apply_raid_buffs(id, wave, odds);
        if leader && let Some(raid) = self.raiding.raids.get_mut(raid_id) {
            raid.set_leader(wave, id);
        }
        Some((id, health))
    }
    /// `EntityType.create` then `finalizeSpawn` for a patrol or a raid: the
    /// mob keeps the default rotation; a leader is set before finalizing so
    /// it wears the banner.
    pub(super) fn spawn_event_mob(
        &mut self,
        kind: &str,
        at: [f64; 3],
        leader: bool,
        reason: raider::Reason,
    ) -> Option<u32> {
        let t = self.res.mob_types().get(kind).cloned()?;
        self.next_entity += 1;
        let mut mob = Mob::new(self.next_entity, t, Vec3::new(at[0], at[1], at[2]), 0.0);
        if leader {
            raider::set_patrol_leader(&mut mob, true);
            if reason == raider::Reason::Patrol {
                // findPatrolTarget runs before the mob is placed: the target
                // is around the world origin.
                raider::find_patrol_target_from(&mut mob, [0, 0, 0]);
            }
        }
        let spawn_reason = if reason == raider::Reason::Patrol {
            horizon_client::mobs::spawn_rules::Reason::Patrol
        } else {
            horizon_client::mobs::spawn_rules::Reason::Event
        };
        if self.finalize_with(&mut mob, spawn_reason, None) == Finalized::Cancelled {
            return None;
        }
        let id = mob.id;
        self.mobs.push(mob);
        self.native_mobs_joined(self.mobs.len() - 1, false);
        Some(id)
    }

    /// `VillageSiege.trySpawn`'s zombie. `new Zombie(level)` stands at the
    /// world origin and `finalizeSpawn` runs before it moves, so its gear,
    /// loot pickup, door breaking and leader bonuses roll against the
    /// origin's local difficulty, not the siege spot's (#20758); a baby's
    /// jockey chicken is looked for and placed there too. Then
    /// `snapTo(at, level.random.nextFloat() * 360, 0)`, and it joins the level.
    pub(super) fn spawn_siege_zombie(&mut self, at: [f64; 3]) -> Option<u32> {
        let t = self.res.mob_types().get("minecraft:zombie").cloned()?;
        self.next_entity += 1;
        let mut mob = Mob::new(self.next_entity, t, Vec3::ZERO, 0.0);
        let reason = spawn_rules::Reason::Event;
        if self.finalize_with(&mut mob, reason, None) == Finalized::Cancelled {
            return None;
        }
        let yaw = self.world.random.next_float() * 360.0;
        let p = Vec3::new(at[0], at[1], at[2]);
        (mob.position, mob.previous) = (p, p);
        (
            mob.yaw,
            mob.previous_yaw,
            mob.body_yaw,
            mob.previous_body_yaw,
        ) = (yaw, yaw, yaw, yaw);
        (mob.head_yaw, mob.previous_head_yaw) = (yaw, yaw);
        (mob.head_pitch, mob.previous_head_pitch) = (0.0, 0.0);
        let id = mob.id;
        self.mobs.push(mob);
        self.native_mobs_joined(self.mobs.len() - 1, false);
        Some(id)
    }

    /// Per-tick raid bookkeeping of every raider (and the ravagers they
    /// ride): the raid's state for the goals, joining and recruiting,
    /// the banner of a fallen captain, idle time.
    fn sync_raiders(&mut self, centers: &HashSet<(i32, i32, i32)>) {
        let now = self.world.game_time;
        let golems: HashSet<u32> = self
            .mobs
            .iter()
            .filter(|m| m.species() == Species::IronGolem)
            .map(|m| m.id)
            .collect();
        // Living leaders and carried riders.
        let mut leaders: HashSet<(i32, i32)> = HashSet::new();
        let mut ridden: HashSet<u32> = HashSet::new();
        let mut positions: Vec<(u32, Vec3, bool)> = Vec::new();
        for m in &self.mobs {
            let Some(s) = raider::state(m) else { continue };
            if m.removed || !m.alive() {
                continue;
            }
            if let (Some(id), true) = (s.raid_id, s.patrol_leader) {
                leaders.insert((id, s.wave));
            }
            if let Some(v) = m.extra.mount {
                ridden.insert(v);
            }
            positions.push((m.id, m.position, s.active_raid));
        }
        let banners: Vec<(usize, u32, Vec3)> = self
            .dropped
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                &*e.stack.item == raider::BANNER
                    && e.stack.data().is_some_and(|d| d.ominous_banner)
                    && e.pickup_delay == 0
            })
            .map(|(i, e)| (i, e.id, e.position))
            .collect();
        let mut taken: Vec<usize> = Vec::new();
        let mut collectors: Vec<(usize, u32)> = Vec::new();
        let mut recruit: Vec<(i32, Vec3)> = Vec::new();
        let mut joins: Vec<(u32, i32, f32)> = Vec::new();
        let mut new_leaders: Vec<(i32, i32, u32)> = Vec::new();
        let homes = self.raid_homes();
        for m in &mut self.mobs {
            let species = m.species();
            // Discard leaves health intact until the entity is swept.
            // Never recruit such a mob back into the raid.
            if m.removed || !raider::is_raider(species) {
                continue;
            }
            let alive = m.alive();
            let position = m.position;
            let block = block_of(position);
            let in_village = sections_to_village(centers, section(block)) <= 1;
            let has_rider = ridden.contains(&m.id);
            let target_golem = matches!(m.ai.target, Some(horizon_client::mobs::Who::Mob(t)) if golems.contains(&t));
            let target_player = m.ai.target == Some(horizon_client::mobs::Who::Player);
            let (health, range) = (m.health, m.attrs.follow_range);
            let raids = &mut self.raiding.raids;
            // `ObtainRaidLeaderBannerGoal.cannotPickUpBanner`: the head
            // matches the ominous banner instance (a plain white banner a
            // raider was given does not block the pursuit).
            let wears_banner = raider::wears_ominous_banner(m);
            let s = m.extra.raider.get_or_insert_default();
            s.rider = has_rider;
            s.in_village = in_village;
            // `Vindicator.customServerAiStep` and `Raider.hasRaid` read
            // `ServerLevel.isRaided`; keep it for every raider.
            s.raided = raids.nearby(block).is_some();
            if s.raid_id.is_some_and(|id| raids.get(id).is_none()) {
                s.raid_id = None;
                s.ticks_outside_raid = 0;
            }
            match s.raid_id.and_then(|id| raids.get(id)) {
                Some(r) => {
                    s.active_raid = r.active;
                    s.raid_over = r.is_over();
                    s.raid_loss = r.is_loss();
                    s.raid_center = r.center;
                    s.homes = s.raid_id.and_then(|id| homes.get(&id).cloned());
                }
                None => {
                    s.active_raid = false;
                    s.raid_over = false;
                    s.raid_loss = false;
                    s.homes = None;
                    s.banner_at = None;
                }
            }
            if !alive {
                continue;
            }
            // Raider.aiStep: a raider fighting a player or golem in a raid is
            // never idle. The per-tick growth (+1 serverAiStep, +2
            // Raider.updateNoActionTime) is added by the mob's own step.
            if s.raid_id.is_some() && (target_player || target_golem) {
                m.ai.no_action_time = 0;
            }
            // Raider.aiStep: join the raid the raider stands in.
            if s.raid_id.is_none()
                && s.can_join_raid
                && now % 20 == 0
                && m.ai.no_action_time <= 2400
                && let Some((id, _)) = raids.nearby(block)
            {
                joins.push((m.id, id, health));
            }
            // PathfindToRaidGoal.tick: recruitNearby, only while the goal runs.
            if std::mem::take(&mut s.recruit_due)
                && s.active_raid
                && let Some(id) = s.raid_id
            {
                recruit.push((id, position));
            }
            // ObtainRaidLeaderBannerGoal.
            s.banner_at = None;
            if let Some(id) = s.raid_id
                && s.active_raid
                && !s.raid_over
                && raider::can_be_leader(species)
                && !wears_banner
                && raids.get(id).is_some_and(|r| r.leader(s.wave).is_none())
                && !leaders.contains(&(id, s.wave))
            {
                let in_reach = |(i, _, p): &&(usize, u32, Vec3)| {
                    !taken.contains(i)
                        && (p.x - position.x).abs() <= range
                        && (p.z - position.z).abs() <= range
                        && (p.y - position.y).abs() <= 8.0
                };
                let by_distance = |a: &&(usize, u32, Vec3), b: &&(usize, u32, Vec3)| {
                    a.2.distance_squared(position)
                        .total_cmp(&b.2.distance_squared(position))
                };
                // The unreachable cache only picks the navigation target;
                // a banner next to the raider is still picked up.
                let near = banners
                    .iter()
                    .filter(in_reach)
                    .filter(|(_, item, _)| {
                        !s.unreachable_banners
                            .iter()
                            .any(|&(b, until)| b == *item && now < until)
                    })
                    .min_by(by_distance);
                let nearest = banners.iter().filter(in_reach).min_by(by_distance);
                let adjacent =
                    nearest.filter(|(_, _, p)| p.distance_squared(position) < 1.414 * 1.414);
                if let Some((i, item, p)) = adjacent.or(near) {
                    s.banner_at = Some([p.x, p.y, p.z]);
                    s.banner_item = *item;
                    if p.distance_squared(position) < 1.414 * 1.414 {
                        // pickUpItem: the banner becomes the wave's leader.
                        taken.push(*i);
                        collectors.push((*i, m.id));
                        leaders.insert((id, s.wave));
                        new_leaders.push((id, s.wave, m.id));
                        s.banner_at = None;
                        s.patrol_leader = true;
                        s.patrolling = true;
                        // wear_banner: head id + ominous stack for SetEquipment (arismoko/horizon#4567).
                        raider::wear_banner(m);
                    }
                }
            }
        }
        for (i, mob) in collectors {
            let item = self.dropped[i].clone();
            horizon_gameplay::mob_level::MobLevel::take(self, mob, item.stack.count, item);
        }
        taken.sort_unstable();
        for i in taken.into_iter().rev() {
            self.remove_dropped(i);
        }
        for (id, wave, mob) in new_leaders {
            if let Some(r) = self.raiding.raids.get_mut(id) {
                r.set_leader(wave, mob);
            }
        }
        // PathfindToRaidGoal.recruitNearby: raiders nearby in no active raid
        // join this one at its current wave.
        for (id, at) in recruit {
            for (mid, p, active) in &positions {
                if !active
                    && (p.x - at.x).abs() <= 16.0
                    && (p.y - at.y).abs() <= 16.0
                    && (p.z - at.z).abs() <= 16.0
                    && let Some(m) = self.mobs.iter().find(|m| m.id == *mid)
                    && raider::state(m).is_some_and(|s| s.can_join_raid && s.raid_id != Some(id))
                    && m.alive()
                    && m.ai.no_action_time <= 2400
                {
                    joins.push((*mid, id, m.health));
                }
            }
        }
        for (mob, id, health) in joins {
            self.join_raid(mob, id, health);
        }
    }
    /// `Raid.joinRaid` for a raider already in the world: it counts toward
    /// the bar and takes the raid's current wave.
    fn join_raid(&mut self, mob: u32, id: i32, health: f32) {
        let Some(wave) = self.raiding.raids.get(id).map(|r| r.groups_spawned) else {
            return;
        };
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) else {
            return;
        };
        let s = raider::state_mut(m);
        if s.raid_id == Some(id) {
            return;
        }
        s.raid_id = Some(id);
        s.wave = wave;
        s.can_join_raid = true;
        s.ticks_outside_raid = 0;
        s.registered = true;
        let living = self.remaining_raider_health(id, None);
        if let Some(r) = self.raiding.raids.get_mut(id) {
            r.add_wave_mob(health, true, living);
        }
        self.raiding.raids.dirty = true;
    }
    /// The `HOME` points of interest (the coloured beds' heads and what mods add) within 64
    /// blocks of each raid's centre, rescanned every five seconds.
    fn raid_homes(&mut self) -> HashMap<i32, std::sync::Arc<Vec<[i32; 3]>>> {
        let now = self.world.game_time;
        let ids: Vec<(i32, [i32; 3])> = self
            .raiding
            .raids
            .map
            .iter()
            .filter(|(_, r)| r.active && !r.is_over() && r.started)
            .map(|(id, r)| (*id, r.center))
            .collect();
        self.raiding
            .homes
            .retain(|id, _| ids.iter().any(|(i, _)| i == id));
        for (id, c) in ids {
            if self
                .raiding
                .homes
                .get(&id)
                .is_some_and(|(at, _)| now - at < 100)
            {
                continue;
            }
            let mut beds = Vec::new();
            let mut known: HashMap<u32, bool> = HashMap::new();
            for y in c[1] - 32..=c[1] + 32 {
                for z in c[2] - 64..=c[2] + 64 {
                    for x in c[0] - 64..=c[0] + 64 {
                        let state = self.world.block(x, y, z);
                        if self.res.facts().is_air(state) {
                            continue;
                        }
                        let bed = *known.entry(state.0).or_insert_with(|| {
                            let state = self.pack.assets.registry.state(state);
                            state.and_then(horizon_world::poi::saved_poi)
                                == Some(horizon_world::poi::PoiType::Home)
                        });
                        if bed {
                            beds.push([x, y, z]);
                        }
                    }
                }
            }
            self.raiding
                .homes
                .insert(id, (now, std::sync::Arc::new(beds)));
        }
        self.raiding
            .homes
            .iter()
            .map(|(id, (_, v))| (*id, v.clone()))
            .collect()
    }
    /// A discarded member no longer reaches the periodic sweep. Subtract
    /// its remaining health when the removal commits.
    pub(super) fn raider_removed(&mut self, mob: u32) {
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) else {
            return;
        };
        let Some(state) = m.extra.raider.as_mut() else {
            return;
        };
        let Some(id) = state.raid_id.take() else {
            return;
        };
        state.active_raid = false;
        let (wave, health) = (state.wave, m.health);
        let living = self.remaining_raider_health(id, None);
        if let Some(raid) = self.raiding.raids.get_mut(id) {
            if raid.leader(wave) == Some(mob) {
                raid.remove_leader(wave);
            }
            raid.remove_from_raid(health, true, living);
            if raid.total_health == 0.0 {
                raid.bar.progress = 0.0;
            }
            self.raiding.raids.dirty = true;
        }
    }
    /// `Raider.die`: the wave loses its leader, the killing player becomes
    /// a hero of the village, and the raider leaves the raid (its health
    /// stays in the bar's total).
    pub(super) fn raider_died(&mut self, m: &Mob, by_player: bool, killer: Option<u32>) {
        let Some(s) = raider::state(m) else {
            return;
        };
        let Some(id) = s.raid_id else {
            return;
        };
        let (leader, wave) = (s.patrol_leader, s.wave);
        self.flush_raid_bar(id);
        let living = self.remaining_raider_health(id, Some(m.id));
        let uuid = self.player_uuid_of(killer);
        if let Some(r) = self.raiding.raids.get_mut(id) {
            if leader {
                r.remove_leader(wave);
            }
            if by_player && let Some(uuid) = uuid {
                r.add_hero(uuid);
            }
            r.remove_from_raid(m.health, false, living);
            self.raiding.raids.dirty = true;
        }
        if let Some(dead) = self.mobs.iter_mut().find(|x| x.id == m.id) {
            raider::state_mut(dead).raid_id = None;
        }
    }

    /// What `getRaidAt` tells each villager where it stands (its brain's
    /// `SetRaidStatus`, `ResetRaidStatus`, `ReactToBell` and raid packages
    /// read it).
    fn sync_villager_raids(&mut self, infos: &HashMap<i32, Vec<RaiderInfo>>) {
        let raids = &self.raiding.raids;
        let mut ongoing = Vec::new();
        for m in &mut self.mobs {
            if m.species() != Species::Villager {
                continue;
            }
            let at = block_of(m.position);
            let (status, wave) = match raids.nearby(at) {
                Some((id, r)) => {
                    let alive = infos.get(&id).map_or(0, Vec::len);
                    let wave = r.has_first_wave_spawned() && !r.is_between_waves(alive);
                    let status = if r.is_victory() {
                        mobs_villager::RAID_VICTORY
                    } else if r.is_loss() {
                        mobs_villager::RAID_LOSS
                    } else if wave {
                        mobs_villager::RAID
                    } else {
                        mobs_villager::PRE_RAID
                    };
                    (status, wave)
                }
                None => (mobs_villager::RAID_NONE, false),
            };
            let ext = mobs_villager::ext_mut(m);
            ext.raid = status;
            ext.raid_wave = wave;
            if !m.no_ai && matches!(status, mobs_villager::PRE_RAID | mobs_villager::RAID) {
                ongoing.push(m.id);
            }
        }
        // Villager.customServerAiStep: a 1 in 100 chance each tick, in an
        // ongoing raid, of entity event 42 (`handleEntityEvent` splashes).
        for id in ongoing {
            if self.particles.random().next_int_bound(100) == Ok(0) {
                self.mob_raid_splash(id);
            }
        }
    }
    /// Entity event 42 for villager `id`: the guests get the byte, and this
    /// game draws `AbstractVillager.addParticlesAroundSelf(SPLASH)` itself.
    fn mob_raid_splash(&mut self, id: u32) {
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let at = [m.position.x, m.position.y, m.position.z];
        self.lan_entity_event(id as i32, 42, at);
        self.particles_around_mob(id, "splash", horizon_client::particles::Burst::VILLAGER);
    }

    /// The raid bars a player `uuid` is in (`Raid.getPlayers`): red, notched
    /// in tens. The set is the one `updatePlayers` cached on the last 20-tick
    /// beat, so a viewer joins or leaves it up to 19 ticks late, alive or not
    /// (`validPlayer`'s `isAlive` is only read on a beat). The name is the
    /// translate component the client draws.
    pub(super) fn raid_bars_at(&self, uuid: u128) -> Vec<(i32, Tag, f32)> {
        if self.dim != Dim::Overworld {
            return Vec::new();
        }
        self.raiding
            .raids
            .ids()
            .into_iter()
            .filter_map(|id| self.raiding.raids.get(id).map(|raid| (id, raid)))
            .filter(|(_, raid)| {
                raid.bar.players.contains(&uuid) && raid.bar.visible && !raid.is_stopped()
            })
            .map(|(id, raid)| (id, raid_name_tag(raid.bar.name), raid.bar.progress))
            .collect()
    }
    /// A firework a villager launches to celebrate (`CelebrateVillagersSurvivedRaid`).
    pub(super) fn villager_firework(&mut self, at: [f64; 3], color: usize, flight: u8) {
        let mut stack = horizon_client::items::ItemStack::new("minecraft:firework_rocket", 1);
        stack.data_mut().fireworks = Some((
            flight,
            vec![horizon_client::particles::FireworkExplosion {
                shape: horizon_client::particles::FireworkShape::Burst,
                colors: vec![horizon_client::particles::DYE_FIREWORK_COLORS[color & 15].1],
                fade: Vec::new(),
                trail: false,
                twinkle: false,
            }],
        ));
        let rocket = self.new_rocket(
            Vec3::new(at[0], at[1], at[2]),
            &stack,
            false,
            &mut random_source::entity(),
        );
        self.rockets.push(rocket);
    }
    /// `BehaviorUtils.throwItem`: a hero's gift tossed toward the player.
    pub(super) fn throw_gift(&mut self, table: &str, from: [f64; 3], to: [f64; 3]) {
        let place = self.loot_place_at(from, None);
        let drops = horizon_world::loot::with_native_loot_place(place, || {
            world_items!(self).loot_table(table, false, None, &mut self.world.random)
        });
        let d = Vec3::new(to[0] - from[0], to[1] - from[1], to[2] - from[2]).normalize();
        for stack in drops {
            self.spawn_item(stack, from, [d.x * 0.3, d.y * 0.3, d.z * 0.3], 10);
        }
    }
}

impl Game<'_> {
    /// Sections holding a claimed village point of interest (a job site,
    /// bed or bell a villager has taken): `PoiManager.isVillageCenter`.
    pub(super) fn village_centers(&self) -> HashSet<(i32, i32, i32)> {
        self.village_centers_for(&self.world, &self.mobs)
    }

    /// Sections holding a claimed village point of interest in `world` among `mobs`.
    pub(in crate::game) fn village_centers_for(
        &self,
        world: &horizon_client::world::World,
        mobs: &[horizon_client::mobs::Mob],
    ) -> HashSet<(i32, i32, i32)> {
        let mut out = HashSet::new();
        self.for_each_village_poi(world, mobs, |p| {
            out.insert(section(p));
        });
        out
    }

    /// A piston can remove a POI before the villager forgets it. Use the same
    /// loaded sites for the raid's initial mean and its later village checks.
    /// Outside loaded chunks the block is unknown, so retain the memory.
    fn for_each_village_poi(
        &self,
        world: &horizon_client::world::World,
        mobs: &[Mob],
        mut visit: impl FnMut([i32; 3]),
    ) {
        use horizon_client::mobs::villager_brain::{poi_at, potential_job_site, ticket_current};
        use horizon_world::poi::{PoiIdentity, PoiType};
        let mut mob_world = self.mob_world_base_without_teams(&[]);
        mob_world.world = world;
        for m in mobs {
            if m.species() != Species::Villager || !m.alive() {
                continue;
            }
            for p @ [x, y, z] in [m.extra.home, potential_job_site(m)].into_iter().flatten() {
                if ticket_current(m, p)
                    && (!world.loaded(x, z)
                        || poi_at(&mob_world, x, y, z).is_some_and(PoiIdentity::is_job))
                {
                    visit(p);
                }
            }
            for (pos, kind) in [
                (m.extra.bed, PoiType::Home),
                (m.extra.meeting, PoiType::Meeting),
            ] {
                if let Some(p @ [x, y, z]) = pos
                    && ticket_current(m, p)
                    && (!world.loaded(x, z)
                        || poi_at(&mob_world, x, y, z) == Some(PoiIdentity::Vanilla(kind)))
                {
                    visit(p);
                }
            }
        }
    }

    /// `PatrolSpawner.tick` (`horizon_client::patrol`) on the game level:
    /// the pillagers it accepts are created after the pass, finalized for a
    /// patrol.
    pub(super) fn tick_patrol_spawner(&mut self) {
        self.patrol_pass(PatrolPass::Tick);
    }
    /// A patrol attempt a region was granted: everything `PatrolSpawner.tick` does after its countdown, for the
    /// players this game holds.
    pub(super) fn patrol_attempt(&mut self) {
        self.patrol_pass(PatrolPass::Attempt);
    }
    fn patrol_pass(&mut self, pass: PatrolPass) {
        if self.dim != Dim::Overworld {
            return;
        }
        let biome_ok = |game: &Game, at: [i32; 3]| {
            game.gameplay_attribute(horizon_client::patrol::CAN_PILLAGER_PATROL_SPAWN, at)
        };
        let enemies = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS);
        let mut random = std::mem::replace(
            &mut self.world.random,
            LevelRandom::for_level(LegacyRandom::new(0)),
        );
        let mut members: Vec<Member> = Vec::new();
        let mut due = false;
        let mut spawner = std::mem::take(&mut self.raiding.patrol);
        {
            let level = PatrolCx {
                level: self.natural_level(),
                centers: self.village_centers(),
                can_spawn: &biome_ok,
            };
            let mut spawn = |l: &PatrolCx, m: Member, _: &mut horizon_core::random::LevelRandom| {
                // EntityType.create makes no monsters in peaceful.
                if l.level.game.difficulty_id() == 0 {
                    return false;
                }
                members.push(m);
                true
            };
            match pass {
                PatrolPass::Tick if self.global_mode() => {
                    // The countdown is the level's, counted here once; a region makes the attempt.
                    if spawner.due(
                        enemies,
                        level.spawn_patrols(),
                        || level.bright_outside(),
                        &mut random,
                    ) {
                        due = true;
                    }
                }
                PatrolPass::Tick => spawner.tick(&level, enemies, &mut random, &mut spawn),
                PatrolPass::Attempt => spawner.attempt(&level, &mut random, &mut spawn),
            }
        }
        self.raiding.patrol = spawner;
        self.world.random = random;
        if due {
            let _ = self.grant_spawn(super::global_tick::SpawnerKind::Patrol);
        }
        for m in members {
            let at = [
                f64::from(m.pos[0]),
                f64::from(m.pos[1]),
                f64::from(m.pos[2]),
            ];
            self.spawn_event_mob("minecraft:pillager", at, m.leader, raider::Reason::Patrol);
        }
    }
    /// `VillageSiege.tick`: at midnight one night in ten, 20 zombies spawn
    /// two ticks apart near a village 32 blocks from a player standing in it.
    pub(super) fn tick_village_siege(&mut self) {
        let dim = self.dim;
        if self.global_mode() {
            // The level's night is decided here, once; the first region with a player in a village runs it.
            let tonight = horizon_gameplay::village_siege::night(self);
            let global = std::sync::Arc::clone(&self.regions.global);
            global.set_night(dim, tonight);
            if tonight {
                self.run_siege_night(super::region_tasks::SERVER);
            }
        } else if let Some(region) = self.region_id() {
            let night = self.regions.global.night(dim);
            self.raiding.siege.set_tonight(night.open_to(region));
            if night.open_to(region) {
                self.run_siege_night(region);
            }
        } else {
            horizon_gameplay::village_siege::tick(self);
        }
    }
    /// Tonight's siege, run by `region` once it has claimed the night: its spot is chosen by a player of its
    /// own standing in a village.
    fn run_siege_night(&mut self, region: u64) {
        let dim = self.dim;
        let global = std::sync::Arc::clone(&self.regions.global);
        let abandoned = self.regions.abandoned.clone();
        let mut claim = || global.claim_night(dim, region, abandoned.as_deref());
        horizon_gameplay::village_siege::run_claiming(self, &mut claim);
        if self.raiding.siege.is_over() {
            global.finish_night(dim, abandoned.as_deref());
        }
    }
    /// `ServerLevel.isVillage`: within one section of a village.
    fn is_village(centers: &HashSet<(i32, i32, i32)>, pos: [i32; 3]) -> bool {
        horizon_gameplay::village_siege::is_village(centers, pos)
    }
    /// `VillageSiege.tryToSetupSiege`: the first player standing in a village
    /// picks a spot 32 blocks away (ten tries); true when one stood in a
    /// village, even if no spot was found.
    fn try_to_setup_siege(&mut self) -> bool {
        horizon_gameplay::village_siege::try_to_setup(self)
    }
    /// `VillageSiege.trySpawn`: one zombie, in a random yaw.
    fn try_spawn_siege_zombie(&mut self) {
        horizon_gameplay::village_siege::try_spawn(self);
    }
    /// `VillageSiege.findRandomSpawnPos`: ten tries within 8 blocks of the
    /// spot for a village column where a zombie may spawn.
    fn find_siege_spawn_pos(
        &mut self,
        centers: &HashSet<(i32, i32, i32)>,
        spot: [i32; 3],
    ) -> Option<[f64; 3]> {
        horizon_gameplay::village_siege::find_spawn_pos(self, centers, spot)
    }
    /// A raider's ominous banner (drop chance 2.0: always dropped) and a
    /// patrol captain's ominous bottle (`entities/pillager`).
    /// `OminousBottleAmplifier.onConsume`: Bad Omen for 100 minutes at the
    /// bottle's amplifier, then the dispose sound; the bottle is used up.
    pub(super) fn drink_ominous_bottle(
        &mut self,
        slot: usize,
        stack: &horizon_client::items::ItemStack,
    ) {
        let amplifier = stack.data().and_then(|d| d.ominous_amplifier).unwrap_or(0);
        let mut effect =
            horizon_client::effects::EffectInstance::new("bad_omen", 120_000, i32::from(amplifier));
        effect.visible = false;
        let new = self.potions.effects.get("bad_omen").is_none();
        self.potions.effects.add(effect);
        let eye = self.eye_position().unwrap_or_default();
        // MobEffect.onEffectAdded: Bad Omen's sound when it is new, at the
        // player's feet.
        if new && let Some(p) = self.player.as_ref() {
            let at = [p.position.x, p.position.y, p.position.z];
            self.audio
                .play("minecraft:event.mob_effect.bad_omen", Some(at), 1.0, 1.0);
        }
        self.audio
            .play("minecraft:item.ominous_bottle.dispose", Some(eye), 1.0, 1.0);
        if !self.creative
            && let Some(s) = self.stack_in_mut(slot).as_mut()
        {
            s.count -= 1;
            if s.count == 0 {
                *self.stack_in_mut(slot) = None;
            }
        }
    }
}

/// Which part of `PatrolSpawner.tick` a pass runs.
#[derive(Clone, Copy)]
enum PatrolPass {
    /// The whole function, or its countdown alone while regions are out.
    Tick,
    /// What follows the countdown: a region's granted attempt.
    Attempt,
}

impl SiegeLevel for Game<'_> {
    fn is_village(centers: &HashSet<(i32, i32, i32)>, pos: [i32; 3]) -> bool {
        Game::is_village(centers, pos)
    }
    fn siege(&mut self) -> &mut VillageSiege {
        &mut self.raiding.siege
    }
    fn try_to_setup_siege(&mut self) -> bool {
        Game::try_to_setup_siege(self)
    }
    fn try_spawn_siege_zombie(&mut self) {
        Game::try_spawn_siege_zombie(self);
    }
    fn spawn_siege_zombie(&mut self, at: [f64; 3]) -> Option<u32> {
        Game::spawn_siege_zombie(self, at)
    }
    fn find_siege_spawn_pos(
        &mut self,
        centers: &HashSet<(i32, i32, i32)>,
        spot: [i32; 3],
    ) -> Option<[f64; 3]> {
        Game::find_siege_spawn_pos(self, centers, spot)
    }
}

/// `Raid.raidEvent`'s name: the raid title, the remaining-raiders line, or
/// the victory and defeat lines.
fn raid_name_tag(name: BarName) -> Tag {
    let key = |k: &str| Tag::compound([("translate", Tag::String(k.into()))]);
    match name {
        BarName::Raid => key("event.minecraft.raid"),
        BarName::Victory => key("event.minecraft.raid.victory.full"),
        BarName::Defeat => key("event.minecraft.raid.defeat.full"),
        BarName::Remaining(n) => Tag::compound([
            ("translate", Tag::String("event.minecraft.raid".into())),
            (
                "extra",
                Tag::List(vec![
                    Tag::String(" - ".into()),
                    Tag::compound([
                        (
                            "translate",
                            Tag::String("event.minecraft.raid.raiders_remaining".into()),
                        ),
                        (
                            "with",
                            Tag::List(vec![Tag::String(n.to_string().as_str().into())]),
                        ),
                    ]),
                ]),
            ),
        ]),
    }
}

impl Game<'_> {
    /// Read-only command-harness observation of the existing raid state and inputs.
    pub(in crate::game) fn raid_fixture_state(
        &self,
        op: &serde_json::Value,
    ) -> horizon_client::Result<serde_json::Value> {
        use serde_json::json;
        let id = op["id"].as_i64().ok_or("raid observation: missing id")? as i32;
        let mut state = json!({"id":id,"present":self.raiding.raids.get(id).is_some()});
        if let Some(r) = self.raiding.raids.get(id) {
            state["status"] = json!(r.status.name());
            state["started"] = json!(r.started);
            state["active"] = json!(r.active);
            state["groups_spawned"] = json!(r.groups_spawned);
            state["center"] = json!(r.center);
            // Observe the production answer; never substitute a corrected POI test here.
            state["village"] = json!(Self::is_village(&self.village_centers(), r.center));
            if op["members"].as_bool() == Some(true) {
                state["member_present"] = json!(self.raid_members(id).next().is_some());
            }
        }
        let observe = |m: &Mob| -> horizon_client::Result<serde_json::Value> {
            let uuid = self
                .persist
                .uuids
                .get(&m.id)
                .copied()
                .ok_or("raid observation: actor UUID is not registered")?;
            let tag = horizon_client::entity_nbt::mob_to_nbt(
                m,
                uuid,
                self.persist.raw.get(&m.id),
                Some(&self.pack.assets.registry),
                |other| self.persist.uuid_of(other),
            );
            Ok(json!({"uuid":uuid,"type":m.kind.id,"health":m.health,
                "pos":[m.position.x,m.position.y,m.position.z],"noai":m.no_ai,
                "home":m.extra.bed.map(|p| p.to_vec()).unwrap_or_default(),
                "raid_id":raider::state(m).and_then(|s|s.raid_id).unwrap_or(-1),
                "nbt":horizon_client::snbt::to_snbt(&tag)}))
        };
        let actors = self
            .raid_members(id)
            .map(observe)
            .collect::<horizon_client::Result<Vec<_>>>()?;
        let mut villagers = Vec::new();
        for uuid in op["villagers"]
            .as_array()
            .ok_or("raid observation: missing villagers")?
        {
            let uuid = u128::from_str_radix(
                &uuid
                    .as_str()
                    .ok_or("raid observation: invalid UUID")?
                    .replace('-', ""),
                16,
            )?;
            let Some(super::commands::Target::Mob(id)) = self.target_by_uuid(uuid) else {
                return Err("raid observation: villager UUID missing/wrong type".into());
            };
            let m = self
                .mobs
                .iter()
                .find(|m| m.id == id && m.species() == Species::Villager)
                .ok_or("raid observation: actor is not a villager")?;
            villagers.push(observe(m)?);
        }
        let pos: [i32; 3] =
            std::array::from_fn(|i| op["poi"][i].as_i64().unwrap_or(i64::MIN) as i32);
        let loaded = self.world.loaded(pos[0], pos[2]);
        let live_poi = loaded.then(|| {
            let w = self.mob_world_base(&[]);
            format!(
                "{:?}",
                horizon_client::mobs::villager_brain::poi_at(&w, pos[0], pos[1], pos[2])
            )
        });
        eprintln!(
            "raid input raw: {}",
            json!({"label":op["label"],"id":id,"loaded":loaded,
            "live_poi":live_poi,"claimed_pois":self.village_pois(),
            "raid_nbt":horizon_client::snbt::to_snbt(&self.raiding.raids.to_nbt()),
            "actors":actors,"villagers":villagers})
        );
        Ok(state)
    }
}

#[cfg(test)]
#[path = "tests/bed_loss.rs"]
mod bed_loss_tests;

#[cfg(test)]
#[path = "tests/bar_players.rs"]
mod bar_players_tests;

#[cfg(test)]
#[path = "tests/homes.rs"]
mod homes_tests;
#[cfg(test)]
#[path = "tests/siege_origin.rs"]
mod siege_origin_tests;
#[cfg(test)]
#[path = "tests/walk_to_village.rs"]
mod walk_to_village_tests;

#[cfg(test)]
mod entity_ticking_tests {
    use super::{Dim, Lvl, RaidLevel};
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::{chunk::Chunk, ticket_levels::Sources};
    use std::{collections::HashSet, sync::Arc};

    #[test]
    #[ignore = "daily"]
    fn a_wave_spawns_only_where_entities_tick() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.world
                .chunks
                .insert((6, 0), Arc::new(Chunk::empty(6, 0)));
            // A player in chunk (0, 0) with a simulation distance of 5: chunk
            // (6, 0) is loaded but its entities do not tick.
            game.tickets.update(Some(Sources {
                players: vec![(0, 0)],
                view_distance: 10,
                simulation_distance: 5,
                ..Sources::default()
            }));
            let centers = HashSet::new();
            let level = Lvl {
                game,
                difficulty: 2,
                centers: &centers,
            };
            assert!(level.is_position_entity_ticking([8, 64, 8]));
            assert!(!level.is_position_entity_ticking([6 * 16 + 8, 64, 8]));
            assert!(
                !level.is_position_entity_ticking([-40, 64, 8]),
                "not loaded"
            );
        });
    }

    /// `Raid.findRandomSpawnPos` reads WORLD_SURFACE, which reaches the top of the
    /// level: on the Nether's roof too, and 0 (its lowest Y) where a column is empty.
    #[test]
    #[ignore = "daily"]
    fn a_raid_finds_the_surface_above_the_nether_roof() {
        with_game(|game| {
            game.dim = Dim::Nether;
            game.world.shape = Dim::Nether.shape();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game.pack.assets.registry.default_state("minecraft:stone");
            game.world.set(8, 200, 8, stone.unwrap()).unwrap();
            assert_eq!(game.surface_height(8, 8), 201);
            assert_eq!(game.surface_height(9, 8), 0);
        });
    }
}

#[cfg(test)]
#[path = "tests/omen.rs"]
mod omen_tests;

#[cfg(test)]
#[path = "tests/content.rs"]
mod content_tests;
