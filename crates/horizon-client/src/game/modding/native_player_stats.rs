//! A player's statistics and recipe book for native server mods, through a
//! `PlayerRef` (docs/modding/src/how-to/native-mods.md): `ServerStatsCounter` and
//! `ServerRecipeBook`. Reads return None for a stale handle or a player who
//! isn't online here. Writes return false (or None) for those, for a dead
//! player, and, inside another player's turn, for anyone but that player.
use super::{Game, stats::Stats};
use mod_api::{PlayerRef, StatType};

use super::native_namespaced_id::namespaced;

impl Game<'_> {
    /// Whether `player` still names the same player on this server.
    pub(super) fn native_player_current(&self, player: PlayerRef) -> bool {
        self.player_handle_read(player).is_some()
    }
    /// The guest record `player` reads from outside their turn, or None
    /// when their state is in the game (they act, or they are the host).
    pub(super) fn native_player_resting(
        &self,
        player: PlayerRef,
    ) -> Option<&horizon_client::lan::guest::Guest> {
        match self.player_handle_read(player)? {
            super::native_server::PlayerRead::Guest(guest) => Some(guest),
            super::native_server::PlayerRead::Acting { .. } => None,
        }
    }
    /// The player's statistics, where they are kept now.
    fn native_player_stats(&self, player: PlayerRef) -> Option<Option<&Stats>> {
        if !self.native_player_current(player) {
            return None;
        }
        Some(match self.native_player_resting(player) {
            Some(g) => self.lan.as_ref()?.play.get(&g.conn).map(|p| &p.stats),
            None => Some(&self.stats),
        })
    }

    /// The value of statistic `stat_type` for `key` (`minecraft:stone`,
    /// `minecraft:jump`...), as `ServerStatsCounter.getValue`: 0 when never
    /// counted.
    pub(super) fn player_stat(
        &self,
        player: PlayerRef,
        stat_type: StatType,
        key: &str,
    ) -> Option<i32> {
        let ty = stat_type.path();
        let stats = self.native_player_stats(player)?;
        Some(stats.map_or(0, |s| s.get(ty, &namespaced(key))))
    }
    /// `Player.awardStat(stat, amount)`: adds `amount`, as the game does
    /// for its own counts, so `player_stat_award` hears it and may rewrite or cancel
    /// it, and scoreboard criteria follow. False for a player it can't
    /// reach.
    pub(super) fn player_award_stat(
        &mut self,
        player: PlayerRef,
        stat_type: StatType,
        key: &str,
        amount: i32,
    ) -> bool {
        let ty = stat_type.path();
        let key = namespaced(key);
        self.native_player_current(player)
            && self.native_as_player_handle(player, |game| game.award_stat(ty, &key, amount))
    }
    /// `Player.resetStat`: sets the statistic back to 0, which scoreboard
    /// criteria follow. False for a player it can't reach.
    pub(super) fn player_reset_stat(
        &mut self,
        player: PlayerRef,
        stat_type: StatType,
        key: &str,
    ) -> bool {
        let ty = stat_type.path();
        let key = namespaced(key);
        self.native_player_current(player)
            && self.native_as_player_handle(player, |game| game.stats.reset(ty, &key))
    }

    /// `ServerStatsCounter.toJson` of all the player's statistics.
    pub(super) fn player_statistics(&self, player: PlayerRef) -> Option<String> {
        if self.remote.is_some() {
            return None;
        }
        let json = match self.native_player_stats(player)? {
            Some(stats) => stats.to_json(),
            None => Stats::default().to_json(),
        };
        serde_json::to_string(&json).ok()
    }
    /// The most a stats file may be for `offline_player_statistics` to read it.
    const OFFLINE_STATS_LIMIT: u64 = 4 << 20;

    /// The statistics file of the player `uuid` (`players/stats/<uuid>.json`), upgraded as it is
    /// read (`ServerStatsCounter.parse`, like `Stats::read`), read strictly as
    /// `player_set_statistics` takes a snapshot and written out as `player_statistics` does.
    pub(super) fn offline_player_statistics(&self, uuid: u128) -> Option<String> {
        if self.remote.is_some() {
            return None;
        }
        let path = super::stats::player_json(
            &self.world_root,
            "stats",
            horizon_client::lan::playerdata::uuid_ints(uuid),
        );
        if std::fs::metadata(&path).ok()?.len() > Self::OFFLINE_STATS_LIMIT {
            return None;
        }
        let json = super::stats::read_stats_json(&path)?;
        serde_json::to_string(&Stats::from_snapshot(&json)?.to_json()).ok()
    }
    /// `ServerStatsCounter.parseLocal`'s counters of `json` in place of the player's own,
    /// each set as `StatsCounter.setValue` sets it.
    pub(super) fn player_set_statistics(&mut self, player: PlayerRef, json: &str) -> bool {
        if self.remote.is_some() {
            return false;
        }
        let Ok(value @ serde_json::Value::Object(_)) = serde_json::from_str(json) else {
            return false;
        };
        // Checked whole first: a snapshot with a missing `stats`, a malformed entry or a number that does not fit
        // changes nothing (`{"stats":{}}` is the explicit reset).
        let Some(snapshot) = Stats::from_snapshot(&value) else {
            return false;
        };
        self.native_player_current(player)
            && self.native_as_player_handle(player, |game| game.stats.replace(snapshot))
    }

    /// Whether the player's recipe book knows `recipe`
    /// (`ServerRecipeBook.contains`).
    pub(super) fn player_has_discovered_recipe(
        &self,
        player: PlayerRef,
        recipe: &str,
    ) -> Option<bool> {
        if !self.native_player_current(player) {
            return None;
        }
        let id = namespaced(recipe);
        Some(match self.native_player_resting(player) {
            Some(g) => g.recipe_book.recipes.contains(&id),
            None => self.level.recipe_book.recipes.contains(&id),
        })
    }
    /// Every recipe the player's recipe book knows (`ServerRecipeBook.recipes`), qualified ids in
    /// order. None for a player it can't reach.
    pub(super) fn player_discovered_recipes(&self, player: PlayerRef) -> Option<Vec<String>> {
        if !self.native_player_current(player) {
            return None;
        }
        let book = match self.native_player_resting(player) {
            Some(g) => &g.recipe_book.recipes,
            None => &self.level.recipe_book.recipes,
        };
        Some(book.iter().cloned().collect())
    }
    /// `ServerPlayer.awardRecipes`, as `/recipe give` does: the recipes
    /// unlock in the player's book, with their toasts and the
    /// `player_recipe_discovered` hook, and the client hears of them.
    /// Unknown ids are skipped. The number of recipe displays added, None
    /// for a player it can't reach.
    pub(super) fn player_award_recipes(
        &mut self,
        player: PlayerRef,
        recipes: &[&str],
    ) -> Option<i32> {
        self.native_player_change_recipes(player, true, recipes)
    }
    /// `ServerPlayer.resetRecipes`, as `/recipe take` does. The number of
    /// recipe displays taken out, None for a player it can't reach.
    pub(super) fn player_reset_recipes(
        &mut self,
        player: PlayerRef,
        recipes: &[&str],
    ) -> Option<i32> {
        self.native_player_change_recipes(player, false, recipes)
    }
    fn native_player_change_recipes(
        &mut self,
        player: PlayerRef,
        give: bool,
        recipes: &[&str],
    ) -> Option<i32> {
        if !self.native_player_current(player) {
            return None;
        }
        // `awardRecipes` takes recipes the server has: an id no recipe has
        // would otherwise go into the book.
        let index = &self.stations().recipe_index;
        let ids: Vec<String> = recipes
            .iter()
            .map(|r| namespaced(r))
            .filter(|id| index.contains(id))
            .collect();
        let mut count = 0;
        self.native_as_player_handle(player, |game| {
            count = game.change_recipes(give, &ids);
        })
        .then_some(count)
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use mod_api::StatType;

    #[test]
    #[ignore = "daily"]
    fn a_resting_guest_reads_from_their_own_record() {
        use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
        use horizon_protocol::packets::configuration::ClientInformation;
        use std::sync::{Arc, atomic::AtomicI32, mpsc};

        with_game(|game| {
            let settings = super::super::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            };
            let net = NetConfig {
                announce: false,
                ..NetConfig::lan(0, "StatsTest".into(), 2)
            };
            let config = HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 10,
                simulation_distance: 10,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            };
            game.lan_host(settings, net, config).unwrap();
            let (tx, _rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: 1,
                    uuid: 123,
                    name: "guest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                20,
                [0.0; 3],
                8,
            );
            guest.placed = true;
            guest.recipe_book.recipes.insert("minecraft:stick".into());
            let host = game.lan.as_mut().unwrap();
            host.hub.guests.push(guest);
            let mut play = super::super::lan_actions::GuestPlay::default();
            play.stats.add("custom", "minecraft:jump", 7);
            host.play.insert(1, play);
            game.stats.add("custom", "minecraft:jump", 3);

            let player = game.player(123).unwrap();
            let jump = |game: &super::Game<'_>| game.player_stat(player, StatType::Custom, "jump");
            assert_eq!(jump(game), Some(7));
            assert_eq!(
                game.player_has_discovered_recipe(player, "stick"),
                Some(true)
            );
            assert_eq!(
                game.player_has_discovered_recipe(player, "minecraft:diamond_pickaxe"),
                Some(false)
            );
            assert_eq!(
                game.player_discovered_recipes(player),
                Some(vec!["minecraft:stick".to_string()])
            );
            // In the guest's turn their state is in the game.
            game.lan_acting_uuid = Some(123);
            game.lan_acting_entity = Some(20);
            assert_eq!(jump(game), Some(3));
            game.lan_acting_uuid = None;
            game.lan_acting_entity = None;
            // A guest without play state yet has counted nothing.
            game.lan.as_mut().unwrap().play.remove(&1);
            assert_eq!(jump(game), Some(0));
        });
    }

    /// A stats file is read by UUID, whole and strictly, and written out as `player_statistics`
    /// writes them; a missing, malformed, partly valid or oversized file is None.
    #[test]
    #[ignore = "daily"]
    fn offline_statistics_are_read_from_the_stats_file() {
        with_game(|game| {
            let dir =
                std::env::temp_dir().join(format!("horizon-offline-stats-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            game.world_root = dir.clone();
            let path = super::super::stats::player_json(&dir, "stats", [0, 0, 0, 7]);
            assert_eq!(game.offline_player_statistics(7), None, "no file yet");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                r#"{"stats":{"minecraft:custom":{"minecraft:jump":9},"minecraft:killed":{"minecraft:zombie":1},"minecraft:mined":{}},"DataVersion":4000}"#,
            )
            .unwrap();
            let read: serde_json::Value =
                serde_json::from_str(&game.offline_player_statistics(7).unwrap()).unwrap();
            assert_eq!(read["stats"]["minecraft:custom"]["minecraft:jump"], 9);
            assert_eq!(read["stats"]["minecraft:killed"]["minecraft:zombie"], 1);
            assert!(
                read["stats"].get("minecraft:mined").is_none(),
                "empty types are left out"
            );
            assert_eq!(read["DataVersion"], horizon_world::WORLD_DATA_VERSION);
            // An older file is upgraded as it is read: 1.16.5's `play_one_minute` (2586) is
            // 1.17's `play_time` (V2710).
            std::fs::write(
                &path,
                r#"{"stats":{"minecraft:custom":{"minecraft:play_one_minute":40}},"DataVersion":2586}"#,
            )
            .unwrap();
            let read: serde_json::Value =
                serde_json::from_str(&game.offline_player_statistics(7).unwrap()).unwrap();
            assert_eq!(read["stats"]["minecraft:custom"]["minecraft:play_time"], 40);
            assert!(
                read["stats"]["minecraft:custom"]
                    .get("minecraft:play_one_minute")
                    .is_none(),
                "the old key is upgraded away: {read}"
            );
            assert_eq!(game.offline_player_statistics(8), None, "another UUID");
            for bad in [
                "not json",
                "[]",
                r#"{"DataVersion":1}"#,
                r#"{"stats":{"minecraft:custom":{"minecraft:jump":"x"}}}"#,
                r#"{"stats":{"minecraft:custom":{"minecraft:jump":4294967297}}}"#,
            ] {
                std::fs::write(&path, bad).unwrap();
                assert_eq!(game.offline_player_statistics(7), None, "{bad}");
            }
            std::fs::write(&path, vec![b' '; (4 << 20) + 1]).unwrap();
            assert_eq!(game.offline_player_statistics(7), None, "over 4 MiB");
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// All statistics read as the stats file has them go back in whole: one the text lacks
    /// is 0 again, each change is reset then set for the scoreboard criteria, and the client
    /// is told on its next request.
    #[test]
    #[ignore = "daily"]
    fn statistics_are_read_and_replaced_whole() {
        super::super::native_guest_turn_tests::with_guests(|game| {
            let mut play = super::super::lan_actions::GuestPlay::default();
            play.stats.add("custom", "minecraft:jump", 7);
            play.stats.add("mined", "minecraft:stone", 2);
            play.stats.take_dirty();
            play.stats.events.clear();
            game.lan.as_mut().unwrap().play.insert(13, play);
            let b = game.player(13).unwrap();
            let read: serde_json::Value =
                serde_json::from_str(&game.player_statistics(b).unwrap()).unwrap();
            assert_eq!(read["stats"]["minecraft:custom"]["minecraft:jump"], 7);
            assert_eq!(read["DataVersion"], horizon_world::WORLD_DATA_VERSION);
            let json = r#"{"stats":{"minecraft:custom":{"minecraft:jump":9},"minecraft:killed":{"minecraft:zombie":1}},"DataVersion":4000}"#;
            assert!(game.player_set_statistics(b, json));
            assert_eq!(game.player_stat(b, StatType::Custom, "jump"), Some(9));
            assert_eq!(game.player_stat(b, StatType::Mined, "stone"), Some(0));
            assert_eq!(game.player_stat(b, StatType::Killed, "zombie"), Some(1));
            // The turn hands the events to the scoreboard as it ends (`turns.rs`).
            let stats = &mut game.lan.as_mut().unwrap().play.get_mut(&13).unwrap().stats;
            assert!(stats.events.is_empty());
            let mut dirty = stats.take_dirty();
            dirty.sort();
            assert_eq!(dirty.len(), 3, "{dirty:?}");
            let read: serde_json::Value =
                serde_json::from_str(&game.player_statistics(b).unwrap()).unwrap();
            assert_eq!(read["stats"]["minecraft:killed"]["minecraft:zombie"], 1);
            assert!(read["stats"].get("minecraft:mined").is_none());
            assert!(!game.player_set_statistics(b, "[]"));
            assert!(!game.player_set_statistics(b, "not json"));
            // a snapshot that is not whole changes nothing: no `stats`, a malformed entry, a number that
            // does not fit; `{"stats":{}}` is the explicit reset
            let before = game.player_statistics(b).unwrap();
            for bad in [
                r#"{}"#,
                r#"{"DataVersion":1}"#,
                r#"{"stats":{"minecraft:custom":{"minecraft:jump":"x"}}}"#,
                r#"{"stats":{"minecraft:custom":{"minecraft:jump":4294967297}}}"#,
                r#"{"stats":{"minecraft:custom":7}}"#,
            ] {
                assert!(!game.player_set_statistics(b, bad), "{bad}");
                assert_eq!(game.player_statistics(b).unwrap(), before, "{bad}");
            }
            assert!(game.player_set_statistics(b, r#"{"stats":{}}"#));
            let read: serde_json::Value =
                serde_json::from_str(&game.player_statistics(b).unwrap()).unwrap();
            assert_eq!(read["stats"], serde_json::json!({}));
            assert_eq!(game.player_stat(b, StatType::Custom, "jump"), Some(0));
        });
    }

    /// Each changed statistic is reset then set for the scoreboard criteria; unchanged ones
    /// are not touched.
    #[test]
    fn a_replaced_statistic_is_reset_then_set_for_the_criteria() {
        let mut stats = super::Stats::default();
        stats.add("custom", "minecraft:jump", 7);
        stats.add("custom", "minecraft:walk_one_cm", 3);
        stats.add("mined", "minecraft:stone", 2);
        stats.events.clear();
        let json = serde_json::json!({"stats": {"minecraft:custom": {
            "minecraft:jump": 9, "minecraft:walk_one_cm": 3}}});
        stats.replace(super::Stats::from_json(&json));
        let (custom, mined) = ("minecraft:custom".to_owned(), "minecraft:mined".to_owned());
        let (jump, stone) = ("minecraft:jump".to_owned(), "minecraft:stone".to_owned());
        assert_eq!(
            stats.events,
            [
                (custom.clone(), jump.clone(), None),
                (custom, jump, Some(9)),
                (mined, stone, None),
            ]
        );
    }
}
