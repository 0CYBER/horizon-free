//! `WanderingTraderSpawner`: every 1200 ticks the spawn delay counts down;
//! when it runs out a trader may appear near the player (or the first
//! meeting POI within 48 blocks), bringing two llamas on leads, and wanders off after two days.
use super::global_tick::SpawnerKind;
use super::{Dim, Game, creatures::Creatures};
use horizon_client::save::{read_saved_dat, write_dat};
use horizon_gameplay::wandering_trader::TraderLevel;

pub(super) use horizon_gameplay::wandering_trader::Spawner;

impl Creatures {
    /// A fresh spawner for a newly opened world.
    pub(super) fn reset_trader(&mut self) {
        self.trader = Spawner::default();
    }
}
impl Game<'_> {
    fn trader_path(&self) -> std::path::PathBuf {
        self.world_root
            .join("data")
            .join("minecraft")
            .join("wandering_trader.dat")
    }
    fn load_trader_data(&mut self) {
        if self.creatures.trader.is_loaded() {
            return;
        }
        let tag = read_saved_dat(&self.trader_path());
        self.creatures
            .trader
            .load(tag.as_ref().and_then(|t| t.get("data")));
    }
    pub(super) fn save_wandering_trader(&mut self) {
        let Some(tag) = self.creatures.trader.to_save() else {
            return;
        };
        if write_dat(&self.trader_path(), tag).is_ok() {
            self.creatures.trader.saved();
        }
    }
    /// `WanderingTraderSpawner.tick`: the data is loaded here, the rest runs in
    /// `horizon_gameplay::wandering_trader`.
    pub(super) fn tick_wandering_trader(&mut self) {
        if self.dim != Dim::Overworld
            || !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_WANDERING_TRADERS)
        {
            return;
        }
        self.load_trader_data();
        let mut trader = std::mem::take(&mut self.creatures.trader);
        if self.global_mode() {
            // With regions out the countdown is the level's, counted here once; the attempt is one region's
            // (game/runtime/global_tick.rs).
            if trader.attempt_due(&mut self.world.random)
                && let Some(true) = self.grant_spawn(SpawnerKind::Trader)
            {
                trader.spawned();
            }
        } else {
            trader.tick(self);
        }
        self.creatures.trader = trader;
    }
    /// The attempt of `WanderingTraderSpawner.tick` once its countdown ran out and the chance was rolled, run for
    /// the players this game holds: true when a trader appeared, or nobody was alive to spawn it near.
    pub(super) fn spawn_trader_attempt(&mut self) -> bool {
        horizon_gameplay::wandering_trader::spawn(self)
    }
    /// `WanderingTraderSpawner.spawn`.
    fn spawn_trader(&mut self) -> bool {
        horizon_gameplay::wandering_trader::spawn(self)
    }
    /// `tryToSpawnLlamaFor`: a trader llama near the trader, on its lead.
    fn spawn_trader_llama(&mut self, trader: u32, radius: i32) {
        horizon_gameplay::wandering_trader::spawn_llama(self, trader, radius);
    }
    /// `findSpawnPositionNear`: ten tries at a column near the reference
    /// where the trader could stand.
    fn find_trader_spawn_near(&mut self, reference: [i32; 3], radius: i32) -> Option<[i32; 3]> {
        horizon_gameplay::wandering_trader::find_spawn_near(self, reference, radius)
    }
    /// `hasEnoughSpace`: no collision shape in the 2 by 3 by 2 box.
    fn trader_has_space(&self, pos: [i32; 3]) -> bool {
        horizon_gameplay::wandering_trader::has_space(&self.world, self.collision, pos)
    }
    /// `PoiManager.find` of a bell (`PoiTypes.MEETING`) within `range` blocks: the first in
    /// chunk order inside the sphere, not the closest.
    fn nearest_bell(&self, from: [i32; 3], range: i32) -> Option<[i32; 3]> {
        horizon_gameplay::wandering_trader::nearest_bell(&self.world, self.res.facts(), from, range)
    }
}

impl TraderLevel for Game<'_> {
    fn spawn_trader(&mut self) -> bool {
        Game::spawn_trader(self)
    }
    fn spawn_trader_llama(&mut self, trader: u32, radius: i32) {
        Game::spawn_trader_llama(self, trader, radius);
    }
    fn find_trader_spawn_near(&mut self, reference: [i32; 3], radius: i32) -> Option<[i32; 3]> {
        Game::find_trader_spawn_near(self, reference, radius)
    }
    fn trader_has_space(&self, pos: [i32; 3]) -> bool {
        Game::trader_has_space(self, pos)
    }
    fn nearest_bell(&self, from: [i32; 3], range: i32) -> Option<[i32; 3]> {
        Game::nearest_bell(self, from, range)
    }
}

#[cfg(test)]
#[path = "tests/wandering_trader_tests.rs"]
mod wandering_trader_tests;
