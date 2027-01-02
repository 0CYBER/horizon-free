use crate::game::{Dim, Game, region_map::RegionId};
use horizon_client::{
    command::args::{Coordinates, Selector},
    scoreboard_cmd::Holder,
};
use horizon_core::random::RandomSource;
use horizon_gameplay::commands::region_scatter::{RegionScatterHost, RosterPlayer};

impl RegionScatterHost for Game<'_> {
    fn other_games(&self) -> bool {
        Game::other_games(self)
    }
    fn queue_id(&self) -> RegionId {
        Game::queue_id(self)
    }
    fn source_dim(&self) -> Dim {
        self.command_source.map_or(self.dim, |s| s.dimension)
    }
    fn source_position(&self) -> [f64; 3] {
        Game::source_position(self)
    }
    fn resolve_coords(&self, c: &Coordinates) -> [f64; 3] {
        Game::resolve_coords(self, c)
    }
    fn chunk_owner(&self, dim: Dim, chunk: (i32, i32)) -> RegionId {
        self.regions.tasks.owner(dim, chunk)
    }
    fn live_regions(&self) -> Vec<RegionId> {
        self.regions.tasks.live()
    }
    fn may_send_on(&self) -> bool {
        self.regions.remote_source.as_ref().is_none_or(|s| s.routed)
    }
    fn in_scatter(&self) -> bool {
        self.exec.in_scatter
    }
    fn remote_hops(&self) -> u8 {
        self.regions.remote_source.as_ref().map_or(0, |s| s.hops)
    }
    fn has_roster_others(&self) -> bool {
        self.lan.as_ref().is_some_and(|h| h.hub.has_roster_others())
    }
    fn roster_others(&self) -> Vec<RosterPlayer> {
        self.lan
            .as_ref()
            .map(|h| {
                h.hub
                    .roster_others_list()
                    .into_iter()
                    .filter_map(|e| {
                        let place = e.place?;
                        Some(RosterPlayer {
                            uuid: e.uuid,
                            dimension: place.dimension.to_string(),
                            name: e.info.name.unwrap_or_default(),
                            position: place.position,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    fn pinned(&self, s: &Selector) -> Option<Vec<u128>> {
        Game::pinned(self, s)
    }
    fn pinned_holders(&self, s: &Selector) -> Option<Vec<Holder>> {
        Game::pinned_holders(self, s)
    }
    fn push_pin(&mut self, s: Selector, uuids: Vec<u128>) {
        self.exec.pins.push((s, uuids));
    }
    fn existing_holder_pins(&self) -> Vec<(Selector, Vec<Holder>)> {
        self.exec.holder_pins.clone()
    }
    fn has_target_uuid(&self, uuid: u128) -> bool {
        self.target_in_loaded_levels(uuid).is_some()
    }
    fn has_named_player(&self, name: &str) -> bool {
        self.player_named(name).is_some()
    }
    fn remote_player_uuid(&self, s: &Selector) -> Option<u128> {
        self.remote_player_of(s).map(|(uuid, _)| uuid)
    }
    fn select_player_positions(&mut self, s: &Selector) -> Vec<(u128, [f64; 3])> {
        self.select(s)
            .into_iter()
            .filter_map(|t| Some((self.pick_uuid(t)?, self.target_position(t)?)))
            .collect()
    }
    fn select_holders(&mut self, s: &Selector) -> Vec<Holder> {
        self.select(s)
            .into_iter()
            .filter_map(|t| self.holder_for(t))
            .collect()
    }
    fn holder_for_uuid(&mut self, uuid: u128) -> Option<Holder> {
        self.target_in_loaded_levels(uuid)
            .and_then(|t| self.holder_for(t))
    }
    fn random_next_int_bound(&mut self, bound: i32) -> i32 {
        self.world.random.next_int_bound(bound).unwrap_or(0)
    }
}
