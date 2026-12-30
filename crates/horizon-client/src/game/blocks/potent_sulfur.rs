//! Potent sulfur geysers: the tickers `PotentSulfurBlock.getTicker` gives
//! `PotentSulfurBlockEntity` by the block's state. The server's make living
//! entities near the gas nauseous, count a dormant or erupting geyser down to
//! its next change of state and push the entities an eruption throws up. The
//! client's draw the gas clouds and the eruption's plume, play its sound and
//! push the local player, who moves on its own client and not on the server.
use super::{Game, potions::mob_effect_id};
use horizon_client::{
    Result,
    block_entities::Pos,
    containers::BlockEntity,
    effects::EffectInstance,
    join_seq::{JoinList, ListStamp},
    lan::geysers::Blow,
    mobs::{Mob, seen_grid::SeenGrid},
    particles::{ParticleLevel, ParticleOptions, ParticleType as T},
    potent_sulfur::{
        can_be_reached_by_noxious_gas, find_noxious_gas_source_block, unobstructed_block_count,
    },
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::{PositionalRandom, RandomSource, XoroshiroRandom},
};
use horizon_world::{level::flags, registry::BlockStateId};

/// The mobs' boxes for one block entity pass, built when a geyser's gas first
/// looks for mobs and kept until the mob list's next write (a spawner's mob, a
/// launch), so every geyser of the pass reads its neighbours, not every mob.
#[derive(Default)]
pub(super) struct PassMobs {
    grid: Option<(ListStamp, SeenGrid)>,
}
impl PassMobs {
    /// The list was written without moving, adding or removing a mob.
    fn wrote(&mut self, mobs: &JoinList<Mob>) {
        if let Some((stamp, _)) = &mut self.grid {
            *stamp = mobs.stamp();
        }
    }
}

/// `PotentSulfurBlockEntity.GEYSER_SALT`.
const GEYSER_SALT: i64 = -904_011_478;
/// `PotentSulfurBlockEntity.EFFECT_APPLICATION_FREQUENCY_TICKS`.
const EFFECT_APPLICATION_FREQUENCY_TICKS: i64 = 10;
/// `PotentSulfurBlockEntity.EFFECT_DURATION_IN_TICKS`.
const EFFECT_DURATION_IN_TICKS: i32 = 80;
/// `PotentSulfurBlockEntity.PARTICLE_FREQUENCY_TICKS`.
const PARTICLE_FREQUENCY_TICKS: i64 = 20;
/// `PotentSulfurBlockEntity.SOUND_FREQUENCY_TICKS`.
const SOUND_FREQUENCY_TICKS: i64 = 40;
/// `SoundEvents.GEYSER_ERUPTION_ACTIVE`.
const GEYSER_ERUPTION_ACTIVE: &str = "minecraft:block.potent_sulfur.geyser_eruption_active";
/// `SoundEvents.GEYSER_CONTINUOUS_ACTIVE`.
const GEYSER_CONTINUOUS_ACTIVE: &str =
    "minecraft:block.potent_sulfur.geyser_continuous_eruption_active";

/// `PotentSulfurState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Geyser {
    Dry,
    Wet,
    Dormant,
    Erupting,
    Continuous,
}

/// `PotentSulfurBlockEntity.geyserPositional`: the random of the sulfur block
/// at `pos`, forked from the level seed and the geyser salt.
fn geyser_positional(seed: i64, pos: Pos) -> XoroshiroRandom {
    let mut base = XoroshiroRandom::new(seed ^ GEYSER_SALT);
    base.fork_positional()
        .at(BlockPos::new(pos.0, pos.1, pos.2))
}

/// `PotentSulfurBlockEntity.getNearbyLivingEntities`: the box of the source
/// block grown 2.5 blocks sideways.
fn nearby_living_area(source: [i32; 3]) -> Aabb {
    let [x, y, z] = source.map(f64::from);
    Aabb::new(
        Vec3::new(x - 2.5, y, z - 2.5),
        Vec3::new(x + 1.0 + 2.5, y + 1.0, z + 1.0 + 2.5),
    )
}

/// The box `PotentSulfurBlockEntity.LAUNCH_ENTITY_TICKER` pushes entities in:
/// the block above the sulfur, `expandTowards` the unobstructed height.
fn launch_area(pos: Pos, height: i32) -> Aabb {
    let (x, y, z) = (f64::from(pos.0), f64::from(pos.1 + 1), f64::from(pos.2));
    let up = f64::from(height - 1);
    let (min_y, max_y) = if up < 0.0 {
        (y + up, y + 1.0)
    } else {
        (y, y + 1.0 + up)
    };
    Aabb::new(Vec3::new(x, min_y, z), Vec3::new(x + 1.0, max_y, z + 1.0))
}

/// `PotentSulfurBlockEntity.applyNauseaEffect` on a mob that passed the
/// `canBeAffected` ask.
fn apply_nausea_effect_to_mob(mob: &mut Mob) {
    if let Some(nausea) = mob_effect_id("nausea") {
        mob.add_effect(nausea, EFFECT_DURATION_IN_TICKS, 0);
    }
}

impl Game<'_> {
    /// The `potent_sulfur_state` of the block at `pos`, with its block state.
    fn potent_sulfur_state(&self, pos: Pos) -> Option<(BlockStateId, Geyser)> {
        let state = self.world.block(pos.0, pos.1, pos.2);
        let value = self
            .pack
            .assets
            .registry
            .state(state)?
            .properties
            .get("potent_sulfur_state")?;
        let geyser = match value.as_str() {
            "dry" => Geyser::Dry,
            "wet" => Geyser::Wet,
            "dormant" => Geyser::Dormant,
            "erupting" => Geyser::Erupting,
            "continuous" => Geyser::Continuous,
            _ => return None,
        };
        Some((state, geyser))
    }

    /// `PotentSulfurBlockEntity.findNoxiousGasSourceBlock` of the sulfur at
    /// `pos`.
    fn potent_sulfur_source(&self, pos: Pos) -> Option<[i32; 3]> {
        let level = ParticleLevel {
            world: &self.world,
            facts: self.res.facts(),
            collision: self.collision,
            player: None,
            cached_chunk: std::cell::Cell::new(None),
        };
        find_noxious_gas_source_block(&level, [pos.0, pos.1, pos.2])
    }

    /// `PotentSulfurBlock.getTicker` on the server, for the block entity at
    /// `pos`: a wet block gives nausea; a dormant one counts down, then gives
    /// nausea; an erupting one pushes entities, then counts down; a continuous
    /// one pushes entities. A dry block has no ticker. The push itself may
    /// already have run among the moving pistons (`launch_potent_sulfur`,
    /// recorded in `geyser_early_launches`); a block entity pass on its own
    /// (no moving pistons that tick) still launches here.
    pub(super) fn tick_potent_sulfur(&mut self, pos: Pos, ticker: (Pos, u32)) -> Result<()> {
        let Some((state, geyser)) = self.potent_sulfur_state(pos) else {
            return Ok(());
        };
        let launched_early = self
            .geyser_early_launches
            .iter()
            .any(|&(t, time)| t == ticker && time == self.world.game_time);
        match geyser {
            Geyser::Dry => {}
            Geyser::Wet => self.server_nausea_effect_ticker(pos),
            Geyser::Dormant => {
                self.server_waiting_countdown_ticker(pos, state, geyser)?;
                self.server_nausea_effect_ticker(pos);
            }
            Geyser::Erupting => {
                if !launched_early {
                    self.launch_entity_ticker(pos);
                }
                self.server_waiting_countdown_ticker(pos, state, geyser)?;
            }
            Geyser::Continuous => {
                if !launched_early {
                    self.launch_entity_ticker(pos);
                }
            }
        }
        Ok(())
    }

    /// Whether the geyser at `pos` has the push in its ticker
    /// (`LAUNCH_ENTITY_TICKER`): erupting or continuous.
    pub(super) fn launches(&self, pos: Pos) -> bool {
        matches!(
            self.potent_sulfur_state(pos),
            Some((_, Geyser::Erupting | Geyser::Continuous))
        )
    }

    /// The push of an erupting or continuous geyser at `pos`
    /// (`LAUNCH_ENTITY_TICKER`), which `tick_moving_pistons` runs among the
    /// tick's moving pistons, in join order. Checked again here: a piston
    /// ticked before it may have changed its state since the pass began.
    pub(super) fn launch_potent_sulfur(&mut self, pos: Pos) {
        if self.launches(pos) {
            self.launch_entity_ticker(pos);
        }
    }

    /// `PotentSulfurBlockEntity.SERVER_NAUSEA_EFFECT_TICKER`: every 10 ticks,
    /// the living entities near the source block that its gas reaches (at
    /// their eyes) get nausea for 4 seconds.
    fn server_nausea_effect_ticker(&mut self, pos: Pos) {
        if self.world.game_time % EFFECT_APPLICATION_FREQUENCY_TICKS != 0 {
            return;
        }
        let Some(source) = self.potent_sulfur_source(pos) else {
            return;
        };
        let area = nearby_living_area(source);
        for player in self.fight_players_in(area) {
            self.as_fight_player(player, |g| g.apply_nausea_effect_to_player(source));
        }
        let mut near = Vec::new();
        if !self.mobs_in_pass(area, &mut near) {
            near.extend(0..self.mobs.len() as u32);
        }
        let level = ParticleLevel {
            world: &self.world,
            facts: self.res.facts(),
            collision: self.collision,
            player: None,
            cached_chunk: std::cell::Cell::new(None),
        };
        // The gas reads blocks only, so the mobs it reaches can be found
        // before any gets its effect.
        near.retain(|&j| {
            let mob = &self.mobs[j as usize];
            mob.alive()
                && mob.bounds().intersects(area)
                && can_be_reached_by_noxious_gas(
                    &level,
                    source,
                    [mob.position.x, mob.eye_y(), mob.position.z],
                )
        });
        if near.is_empty() {
            return;
        }
        let reached: Vec<_> = near
            .into_iter()
            .map(|j| {
                let m = &self.mobs[j as usize];
                (m.id, m.kind.id.clone())
            })
            .collect();
        for (id, kind) in reached {
            if self.can_be_affected(Some(id as i32), &kind, "nausea")
                && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
            {
                apply_nausea_effect_to_mob(m);
            }
        }
        // Applicability listeners can move or remove mobs: never acknowledge their
        // writes against the pre-hook grid.
        if let Some(pass) = self.pass_mobs.as_mut() {
            pass.grid = None;
        }
    }

    /// The slots of the mobs whose box may meet `area`, from a grid kept for
    /// the block entity pass; false outside the pass: scan them all.
    fn mobs_in_pass(&mut self, area: Aabb, out: &mut Vec<u32>) -> bool {
        let Some(pass) = self.pass_mobs.as_mut() else {
            return false;
        };
        let mobs = &self.mobs;
        if pass
            .grid
            .as_ref()
            .is_none_or(|(stamp, _)| *stamp != mobs.stamp())
        {
            pass.grid = Some((mobs.stamp(), SeenGrid::new(mobs.iter().map(Mob::bounds))));
        }
        pass.grid
            .as_ref()
            .is_some_and(|(_, grid)| grid.candidates(area, out))
    }

    /// `PotentSulfurBlockEntity.applyNauseaEffect` on the player acting (a
    /// guest is swapped in as the player) when the gas reaches their eyes;
    /// spectators are not affected.
    fn apply_nausea_effect_to_player(&mut self, source: [i32; 3]) {
        if self.spectator() {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let eye = [
            p.position.x,
            p.position.y + f64::from(p.dimensions.eye_height),
            p.position.z,
        ];
        let reached = {
            let level = ParticleLevel {
                world: &self.world,
                facts: self.res.facts(),
                collision: self.collision,
                player: None,
                cached_chunk: std::cell::Cell::new(None),
            };
            can_be_reached_by_noxious_gas(&level, source, eye)
        };
        if reached {
            // MobEffectInstance(NAUSEA, 80, 0, true, true).
            let mut nausea = EffectInstance::new("nausea", EFFECT_DURATION_IN_TICKS, 0);
            nausea.ambient = true;
            self.add_player_effect(nausea);
        }
    }

    /// `PotentSulfurBlockEntity.SERVER_WAITING_COUNTDOWN_TICKER`: every second
    /// the countdown runs down; a dormant geyser waits `10 * (water - 1)` plus
    /// 15 to 30, an erupting one `water - 1` plus 1 or 2, and at zero the
    /// block turns erupting (dormant) or dormant (erupting). `state` is the
    /// block state the tick began with.
    fn server_waiting_countdown_ticker(
        &mut self,
        pos: Pos,
        state: BlockStateId,
        geyser: Geyser,
    ) -> Result<()> {
        if self.world.game_time % 20 != 0 {
            return Ok(());
        }
        let Some(source) = self.potent_sulfur_source(pos) else {
            return Ok(());
        };
        let Some(BlockEntity::PotentSulfur(sulfur)) = self.world.block_entities.get_mut(&pos)
        else {
            return Ok(());
        };
        if sulfur.waiting_countdown <= 0 {
            let water_blocks = source[1] - pos.1 - 1;
            let mut positional = geyser_positional(self.level.seed, pos);
            sulfur.waiting_countdown = if geyser == Geyser::Dormant {
                10 * (water_blocks - 1)
                    + positional.next_int_between_inclusive(15, 30).unwrap_or(15)
            } else {
                positional.next_int();
                water_blocks - 1 + positional.next_int_between_inclusive(1, 2).unwrap_or(1)
            };
        }
        if sulfur.waiting_countdown > 0 {
            sulfur.waiting_countdown -= 1;
        }
        if sulfur.waiting_countdown != 0 {
            return Ok(());
        }
        let to_set = if geyser == Geyser::Dormant {
            "erupting"
        } else {
            "dormant"
        };
        let registry = &self.pack.assets.registry;
        let Some(mut next) = registry.state(state).cloned() else {
            return Ok(());
        };
        next.properties
            .insert("potent_sulfur_state".into(), to_set.into());
        let Some(next) = registry.id(&next) else {
            return Ok(());
        };
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        self.with_level(|b, level, ticks| b.set_block(level, ticks, at, next, flags::UPDATE_ALL));
        self.world.mark_dirty((pos.0 >> 4, pos.2 >> 4));
        if to_set == "dormant" {
            self.post_block_game_event(
                "minecraft:block_deactivate",
                [pos.0, pos.1, pos.2],
                None,
                Some(state),
            );
        }
        self.process_level_events()
    }

    /// `PotentSulfurBlockEntity.LAUNCH_ENTITY_TICKER` on the server: mobs, items,
    /// primed TNT, projectiles, boats and minecarts in the geyser's column with less than
    /// `0.3 + 0.1 * water` upward speed get 0.2 more, unless they ride
    /// something or are of a type geysers do not move. Guests keep their
    /// client's launch motion, but their fall distance is capped here too.
    fn launch_entity_ticker(&mut self, pos: Pos) {
        let Some(source) = self.potent_sulfur_source(pos) else {
            return;
        };
        let water_blocks = source[1] - pos.1 - 1;
        let level = ParticleLevel {
            world: &self.world,
            facts: self.res.facts(),
            collision: self.collision,
            player: None,
            cached_chunk: std::cell::Cell::new(None),
        };
        let height = unobstructed_block_count(&level, [pos.0, pos.1 + 1, pos.2], water_blocks);
        let area = launch_area(pos, height);
        let limit = f64::from(0.3f32) + f64::from(water_blocks) * 0.1;
        if let Some(host) = &mut self.lan {
            // The guests' clients push themselves; the replay of their moves does as they do.
            let (hub, blow) = (&mut host.hub, Blow { area, limit });
            hub.geysers
                .blew(&hub.config.dimension, pos, blow, hub.ticks);
            for i in 0..host.hub.guests.len() {
                let guest = &host.hub.guests[i];
                // Entity.checkFallDistanceAccumulation comes before the
                // velocity exclusions for flying and riding. Horizon does not
                // simulate guest travel; use the last accepted vertical movement
                // as the guest's delta movement, as for the server elytra check.
                if host.hub.here(guest)
                    && !guest.dead
                    && !guest.spectator()
                    && guest.known_movement[1] > -0.5
                    && guest
                        .motion
                        .as_ref()
                        .is_some_and(|p| !p.health.dead_or_dying() && p.fall_distance > 1.0)
                    && guest.bounds().intersects(area)
                    && let Some(player) = host.hub.guests.motion_mut(guest.conn)
                {
                    player.fall_distance = 1.0;
                }
            }
        }
        let push = f64::from(0.2f32);
        let mut near = Vec::new();
        if !self.mobs_in_pass(area, &mut near) {
            near.extend(0..self.mobs.len() as u32);
        }
        near.retain(|&j| {
            let m = &self.mobs[j as usize];
            m.alive() && m.bounds().intersects(area)
        });
        let tags = &self.res.stations().enchantments.entity_tags;
        let immune = tags.get("minecraft:not_affected_by_geysers");
        for &j in &near {
            let mob = &mut self.mobs[j as usize];
            // Entity.checkFallDistanceAccumulation.
            if mob.velocity.y > -0.5 && mob.fall_distance > 1.0 {
                mob.fall_distance = 1.0;
            }
            if !mob.extra.passenger
                && !immune.is_some_and(|t| t.contains(&mob.kind.id))
                && mob.velocity.y < limit
            {
                mob.velocity.y += push;
            }
        }
        // A push changes velocities, not boxes: the grid still holds.
        if !near.is_empty()
            && let Some(pass) = self.pass_mobs.as_mut()
        {
            pass.wrote(&self.mobs);
        }
        for item in self
            .dropped
            .iter_mut()
            .filter(|i| i.bounds().intersects(area))
        {
            if item.velocity.y < limit {
                item.velocity.y += push;
            }
        }
        for tnt in self.tnts.iter_mut().filter(|t| t.bounds().intersects(area)) {
            if tnt.velocity.y < limit {
                tnt.velocity.y += push;
            }
        }
        // Every entity in the column is launched (`getEntitiesOfClass(Entity.class)`):
        // a projectile in flight or at rest, a boat and a minecart too.
        self.creatures.projectiles.for_each_mut(|p| {
            if p.bounds().intersects(area) && p.velocity.y < limit {
                p.velocity.y += push;
                p.needs_sync = true;
            }
        });
        self.boats.for_each_mut(|boat| {
            if boat.bounds().intersects(area) && boat.velocity.y < limit {
                boat.velocity.y += push;
            }
        });
        self.carts.for_each_mut(|cart| {
            if cart.bounds().intersects(area) && cart.velocity.y < limit {
                cart.velocity.y += push;
            }
        });
    }

    /// `PotentSulfurBlockEntity.LAUNCH_ENTITY_TICKER` on the client: the local
    /// player in the column, unless spectating, flying or riding. Run among
    /// the moving pistons by `launch_geyser` when the push already ran there
    /// this tick (stamped in `geyser_early_launches`); otherwise here.
    pub(super) fn launch_local_player_ticker(&mut self, pos: Pos) {
        let Some(source) = self.potent_sulfur_source(pos) else {
            return;
        };
        let water_blocks = source[1] - pos.1 - 1;
        let height = {
            let level = ParticleLevel {
                world: &self.world,
                facts: self.res.facts(),
                collision: self.collision,
                player: None,
                cached_chunk: std::cell::Cell::new(None),
            };
            unobstructed_block_count(&level, [pos.0, pos.1 + 1, pos.2], water_blocks)
        };
        let area = launch_area(pos, height);
        let (spectator, riding) = (self.spectator(), self.riding.is_some());
        let Some(p) = self.player.as_mut() else {
            return;
        };
        if spectator || p.health.dead_or_dying() || !p.bounds().intersects(area) {
            return;
        }
        // Entity.checkFallDistanceAccumulation.
        if p.velocity.y > -0.5 && p.fall_distance > 1.0 {
            p.fall_distance = 1.0;
        }
        if !p.flying && !riding && p.velocity.y < f64::from(0.3f32) + f64::from(water_blocks) * 0.1
        {
            p.velocity.y += f64::from(0.2f32);
        }
    }

    /// `PotentSulfurBlockEntity.spawnGeyserParticle`: the eruption particle at
    /// the bottom of the source block, as high as the water column is deep.
    fn spawn_geyser_particle(&mut self, sulfur: Pos, source: [i32; 3]) {
        let water_blocks = source[1] - sulfur.1 - 1;
        self.particles.add(
            &ParticleOptions::geyser(T::Geyser, water_blocks),
            [
                f64::from(source[0]) + 0.5,
                f64::from(source[1]),
                f64::from(source[2]) + 0.5,
            ],
            [0.0; 3],
        );
    }

    /// `PotentSulfurBlockEntity.spawnNoxiousGasCloudParticle` at the centre of
    /// the source block.
    fn spawn_noxious_gas_cloud_particle(&mut self, source: [i32; 3]) {
        self.particles.add(
            &ParticleOptions::simple(T::NoxiousGasCloud),
            source.map(|c| f64::from(c) + 0.5),
            [0.0; 3],
        );
    }

    /// `PotentSulfurBlock.getTicker` on the client, for the block entity at
    /// `pos`: a wet or dormant geyser releases gas clouds every second; an
    /// erupting or continuous one shows its plume every second (from its last
    /// eruption event), plays its sound every two, and pushes the local
    /// player.
    pub(super) fn client_tick_potent_sulfur(&mut self, pos: Pos) {
        let Some((_, geyser)) = self.potent_sulfur_state(pos) else {
            return;
        };
        let time = self.world.game_time;
        // The player's push already ran among the moving pistons this tick
        // (`launch_geyser`, stamped): the plume and sound still tick here,
        // the push does not run again after the piston pushes.
        let launched_early = self
            .geyser_early_launches
            .iter()
            .any(|&(t, at)| t.0 == pos && at == time);
        // PotentSulfurBlockEntity.setLevel.
        let eruption_tick = match self.world.block_entities.get_mut(&pos) {
            Some(BlockEntity::PotentSulfur(sulfur)) => {
                if sulfur.eruption_tick == -1 {
                    sulfur.eruption_tick = time;
                }
                sulfur.eruption_tick
            }
            _ => return,
        };
        match geyser {
            Geyser::Dry => {}
            // CLIENT_NOXIOUS_GAS_TICKER.
            Geyser::Wet | Geyser::Dormant => {
                if time % PARTICLE_FREQUENCY_TICKS == 0
                    && let Some(source) = self.potent_sulfur_source(pos)
                {
                    self.spawn_noxious_gas_cloud_particle(source);
                }
            }
            // CLIENT_GEYSER_PLUME_TICKER, then LAUNCH_ENTITY_TICKER.
            Geyser::Erupting | Geyser::Continuous => {
                if let Some(source) = self.potent_sulfur_source(pos) {
                    let eruption_time = time - eruption_tick;
                    if eruption_time % PARTICLE_FREQUENCY_TICKS == 0 {
                        self.spawn_geyser_particle(pos, source);
                    }
                    if eruption_time % SOUND_FREQUENCY_TICKS == 0 {
                        let sound = if geyser == Geyser::Erupting {
                            GEYSER_ERUPTION_ACTIVE
                        } else {
                            GEYSER_CONTINUOUS_ACTIVE
                        };
                        let at = source.map(|c| f64::from(c) + 0.5);
                        // playLocalSound: guests play their own.
                        self.audio.play_unshared(sound, Some(at), 1.0, 1.0);
                    }
                }
                if !launched_early {
                    self.launch_local_player_ticker(pos);
                }
            }
        }
    }

    /// `ClientLevel.tickBlockEntities` for the potent sulfur of a server's
    /// level: every one the client knows ticks.
    pub(super) fn tick_remote_potent_sulfur(&mut self) {
        let keys: Vec<Pos> = self
            .world
            .block_entities
            .listed(horizon_client::block_entities::Listed::PotentSulfur)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            self.client_tick_potent_sulfur(key);
        }
    }

    /// `PotentSulfurBlock.triggerEvent`: the eruption block event stamps the
    /// game time the plume counts from; false when `pos` holds no potent
    /// sulfur block entity.
    pub(super) fn potent_sulfur_eruption_event(&mut self, pos: Pos) -> bool {
        let time = self.world.game_time;
        match self.world.block_entities.get_mut(&pos) {
            Some(BlockEntity::PotentSulfur(sulfur)) => {
                sulfur.eruption_tick = time;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod pass_tests {
    use super::*;
    use horizon_core::random::LegacyRandom;

    /// The mobs whose box meets `area`, by walking them all.
    fn scan(game: &Game<'_>, area: Aabb) -> Vec<u32> {
        (0..game.mobs.len() as u32)
            .filter(|&j| game.mobs[j as usize].bounds().intersects(area))
            .collect()
    }
    /// The same from the pass's grid.
    fn from_grid(game: &mut Game<'_>, area: Aabb) -> Vec<u32> {
        let mut near = Vec::new();
        assert!(
            game.mobs_in_pass(area, &mut near),
            "a small area reads the grid"
        );
        near.retain(|&j| game.mobs[j as usize].bounds().intersects(area));
        near
    }

    /// A nausea listener can change another mob's spatial membership. The next
    /// geyser in the same pass must see that write, not bless the old grid.
    #[test]
    #[ignore = "daily"]
    fn nausea_listener_moving_a_mob_invalidates_the_pass_grid() {
        use mod_api::{Hooks, MobEffectApplicableEvent, ModEntry, ServerHost};

        struct MoveMob(mod_api::EntityRef);
        #[mod_api::__subscriptions]
        impl Hooks for MoveMob {
            fn mob_effect_applicable(
                &self,
                host: &mut dyn ServerHost,
                event: &mut MobEffectApplicableEvent,
            ) -> Option<mod_api::EffectApplicable> {
                if event.entity.entity().id() == 1 {
                    assert!(self.0.teleport_to(host, [33.5, 64.0, 1.5], None));
                }
                None
            }
        }

        crate::game::native_entity_refs::tests::with_game(|game| {
            for x in [0, 2, 4] {
                game.world.chunks.insert(
                    (x, 0),
                    std::sync::Arc::new(horizon_client::chunk::Chunk::empty(x, 0)),
                );
            }
            let water = game
                .pack
                .assets
                .registry
                .default_state("minecraft:water")
                .unwrap();
            // Water under each zombie's eyes; the source is the air at y=65.
            for x in [1, 33] {
                game.world.set(x, 64, 1, water).unwrap();
            }
            game.world.game_time = 10;
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(1, kind.clone(), Vec3::new(1.5, 64.0, 1.5), 0.0));
            game.mobs
                .push(Mob::new(2, kind.clone(), Vec3::new(65.5, 64.0, 1.5), 0.0));
            // The six-block-wide nausea query, expanded by the zombie's width
            // plus SeenGrid's margin, spans a few eight-block grid columns.
            // Populate distinct distant columns so candidates uses the grid
            // rather than its small-population scan fallback. Keep mob 2 in slot 1.
            for i in 0..64u32 {
                game.mobs.push(Mob::new(
                    i + 3,
                    kind.clone(),
                    Vec3::new(256.5 + f64::from(i) * 8.0, 64.0, 256.5),
                    0.0,
                ));
            }
            let moved = game.entity(2).unwrap();
            let mods: mod_api::Mods =
                vec![ModEntry::new("move-on-nausea", Box::new(MoveMob(moved)))].into();
            mod_platform::testing::with_mods(mods, || {
                game.pass_mobs = Some(PassMobs::default());
                game.server_nausea_effect_ticker((1, 63, 1));
                assert_eq!(game.mobs[1].position, Vec3::new(33.5, 64.0, 1.5));
                assert!(game.mobs[1].extra.effects.is_empty());
                let second_area = nearby_living_area([33, 65, 1]);
                assert_eq!(
                    from_grid(game, second_area),
                    vec![1],
                    "the second geyser finds the moved mob"
                );
                game.server_nausea_effect_ticker((33, 63, 1));
                assert!(
                    !game.mobs[1].extra.effects.is_empty(),
                    "the second geyser applies nausea"
                );
            });
        });
    }

    /// The grid of a block entity pass finds every mob a scan finds, in the
    /// same order, however the mob list changed between two geysers.
    #[test]
    #[ignore = "daily"]
    fn the_pass_grid_finds_what_a_scan_finds() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let kinds = ["minecraft:zombie", "minecraft:chicken", "minecraft:ravager"];
            let kinds: Vec<_> = kinds
                .iter()
                .map(|k| game.res.mob_types().get(*k).cloned().unwrap())
                .collect();
            let mut rng = LegacyRandom::new(8645);
            let place = |rng: &mut LegacyRandom| {
                let mut at = || f64::from(rng.next_int_bound(4000).unwrap()) / 100.0 - 20.0;
                Vec3::new(at(), 64.0 + at() / 8.0, at())
            };
            for id in 0..60u32 {
                let kind = kinds[id as usize % kinds.len()].clone();
                game.mobs.push(Mob::new(id + 1, kind, place(&mut rng), 0.0));
            }
            let areas: Vec<Aabb> = (0..40)
                .map(|i| {
                    let c = place(&mut rng);
                    // Geyser columns one block wide, and wider gas boxes.
                    let (w, h) = if i % 2 == 0 { (1.0, 6.0) } else { (5.0, 9.0) };
                    Aabb::new(c, Vec3::new(c.x + w, c.y + h, c.z + w))
                })
                .collect();
            game.pass_mobs = Some(PassMobs::default());
            let check = |game: &mut Game<'_>, what: &str| {
                for &area in &areas {
                    assert_eq!(from_grid(game, area), scan(game, area), "{what}");
                }
            };
            check(game, "as built");
            game.mobs[7].position = areas[0].center();
            check(game, "a mob moved into a geyser");
            let kind = kinds[2].clone();
            game.mobs
                .insert(0, Mob::new(100, kind, areas[1].center(), 0.0));
            check(game, "a mob added in front");
            game.mobs.retain(|m| m.id % 5 != 0);
            check(game, "some removed");
            // A geyser's own write leaves the boxes as they were.
            game.mobs[3].velocity.y += 0.2;
            game.pass_mobs.as_mut().unwrap().wrote(&game.mobs);
            check(game, "a push");
        });
    }
}
