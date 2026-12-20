//! A server player's advancement progress for mods that carry it between servers, read and
//! replaced whole.
use super::{Game, commands::Target, native_server::PlayerRead};
use mod_api::{AdvancementProgress, Identifier, PlayerRef};

impl Game<'_> {
    /// `PlayerAdvancements.save`'s JSON of a player's progress now.
    pub(super) fn player_advancements(&self, player: PlayerRef) -> Option<String> {
        if self.remote.is_some() {
            return None;
        }
        let progress = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => &self.adv.progress,
            PlayerRead::Guest(g) => &g.advancements,
        };
        serde_json::to_string_pretty(
            &progress.to_json(&self.adv.tree, horizon_world::WORLD_DATA_VERSION),
        )
        .ok()
    }
    /// `PlayerAdvancements.getOrStartProgress` for one loaded advancement, sharing the
    /// snapshot builder used by `player_advancement_progress` events.
    pub(super) fn player_advancement_progress(
        &mut self,
        player: PlayerRef,
        id: &Identifier,
    ) -> Option<AdvancementProgress> {
        if self.remote.is_some() {
            return None;
        }
        // The acting player's saved progress loads on first use, as the other
        // progress readers do: a tree filled by `advancement` alone still has
        // empty progress until then, so a completed advancement read as not started.
        if matches!(
            self.player_handle_read(player),
            Some(PlayerRead::Acting { .. })
        ) {
            self.load_advancements();
        }
        let tree = self.advancement_tree();
        let advancement = tree.get(&id.to_string())?;
        let progress = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => &self.adv.progress,
            PlayerRead::Guest(g) => &g.advancements,
        };
        Some(super::advancements::progress_snapshot(
            advancement,
            progress,
        ))
    }
    /// `PlayerAdvancements.reload` from `json`, then a full advancement packet: the player's
    /// visible list is forgotten, so the next update resets the client's tree.
    pub(super) fn player_set_advancements(&mut self, player: PlayerRef, json: &str) -> bool {
        if self.remote.is_some() {
            return false;
        }
        let Ok(value @ serde_json::Value::Object(_)) = serde_json::from_str(json) else {
            return false;
        };
        // A fake player first: its connection id is made up and would pass the check below.
        let conn = match self.player_handle_read(player) {
            Some(PlayerRead::Acting { .. }) if !self.lan_acting_fake => self.lan_acting,
            Some(PlayerRead::Guest(g)) if !g.is_fake() => Some(g.conn),
            _ => None,
        };
        let Some(conn) = conn else {
            return false;
        };
        let tree = self.advancement_tree();
        // An advancement this server has must come with a `criteria` object: a malformed entry would be
        // dropped silently by the read below and the snapshot would still replace the progress.
        if value.as_object().is_some_and(|all| {
            all.iter().any(|(id, entry)| {
                id != "DataVersion"
                    && tree.get(id).is_some()
                    && !entry
                        .get("criteria")
                        .is_some_and(serde_json::Value::is_object)
            })
        }) {
            return false;
        }
        let mut progress = horizon_client::advancements::Progress::from_json(&value);
        // As a reload does: an advancement or a criterion this server lacks is dropped.
        progress.criteria.retain(|id, got| match tree.get(id) {
            Some(a) => {
                got.retain(|name, _| a.criteria.iter().any(|c| &c.name == name));
                true
            }
            None => false,
        });
        // What stays must be a date the client can be told: a number or a text out of range is refused whole.
        if progress
            .criteria
            .values()
            .flat_map(|got| got.values())
            .any(|date| horizon_client::advancements::date_millis(date).is_none())
        {
            return false;
        }
        let set = self.native_as_player_handle(player, |game| {
            game.adv.progress = progress;
            game.adv.changed.clear();
            game.note_replacement();
        });
        if set && let Some(host) = self.lan.as_mut() {
            host.hub.guests.update_connection(conn, |g| {
                g.advancements_loaded = true;
                g.advancements_visible.clear();
            });
        }
        set
    }

    /// Awards a criterion (or all criteria when `criterion` is `None`) of advancement `id`
    /// to `player` (`PlayerAdvancements.award`), in the player's own level so rewards drop
    /// and run where they are.
    pub(super) fn player_award_advancement(
        &mut self,
        player: PlayerRef,
        id: &mod_api::Identifier,
        criterion: Option<&str>,
    ) -> bool {
        let Some((target, index)) = self.advancement_edit(player, id, criterion) else {
            return false;
        };
        self.for_player(target, |game| game.grant_advancement(index, criterion))
            .unwrap_or(false)
    }

    /// Revokes a criterion (or all criteria when `criterion` is `None`) of advancement `id`
    /// from `player` (`PlayerAdvancements.revoke`).
    pub(super) fn player_revoke_advancement(
        &mut self,
        player: PlayerRef,
        id: &mod_api::Identifier,
        criterion: Option<&str>,
    ) -> bool {
        let Some((target, index)) = self.advancement_edit(player, id, criterion) else {
            return false;
        };
        self.for_player(target, |game| game.revoke_advancement(index, criterion))
            .unwrap_or(false)
    }

    /// Where to reach a real server `player` and the index of loaded advancement `id`, whose
    /// `criterion` (when named) it has; None on a client, for a fake, stale or unavailable
    /// player, and for an unknown advancement or criterion.
    fn advancement_edit(
        &mut self,
        player: PlayerRef,
        id: &mod_api::Identifier,
        criterion: Option<&str>,
    ) -> Option<(Target, usize)> {
        if self.remote.is_some() {
            return None;
        }
        let is_fake = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => self.lan_acting_fake,
            PlayerRead::Guest(g) => g.is_fake(),
        };
        if is_fake {
            return None;
        }
        let target = self.native_entity_target(player.entity())?;
        let tree = self.advancement_tree();
        let index = *tree.by_id.get(&id.to_string())?;
        if let Some(name) = criterion
            && !tree.list[index].criteria.iter().any(|c| c.name == name)
        {
            return None;
        }
        Some((target, index))
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;

    /// Progress read as the save writes it goes back in whole; an advancement this server
    /// lacks is dropped, and the client is sent the whole tree again.
    #[test]
    #[ignore = "daily"]
    fn advancements_are_read_and_replaced_whole() {
        with_guests(|game| {
            game.advancement_tree();
            let b = game.player(13).unwrap();
            let json = r#"{"minecraft:story/root":{"criteria":{"crafting_table":"2026-11-11 10:00:00 +0000","dropped_step":"2026-11-11 10:00:00 +0000"},"done":true},"other:gone":{"criteria":{"x":"2026-11-11 10:00:00 +0000"},"done":true},"DataVersion":4000}"#;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(13, |g| g.advancements_visible = vec![true]);
            assert!(game.player_set_advancements(b, json));
            let guests = &game.lan.as_ref().unwrap().hub.guests;
            let g = &guests[guests.connection_index(13).unwrap()];
            assert!(g.advancements.has("minecraft:story/root", "crafting_table"));
            assert!(
                !g.advancements.has("minecraft:story/root", "dropped_step"),
                "a criterion this server lacks"
            );
            assert!(!g.advancements.criteria.contains_key("other:gone"));
            assert!(
                g.advancements_visible.is_empty(),
                "the next update resets the client"
            );
            let read: serde_json::Value =
                serde_json::from_str(&game.player_advancements(b).unwrap()).unwrap();
            assert_eq!(
                read["minecraft:story/root"]["criteria"]["crafting_table"],
                "2026-11-11 10:00:00 +0000"
            );
            assert_eq!(read["minecraft:story/root"]["done"], true);
            assert!(read.get("DataVersion").is_some());
            assert!(!game.player_set_advancements(b, "[1, 2]"));
            // a date that is no date is refused whole, and nothing changes
            for bad in [
                r#"{"minecraft:story/root":{"criteria":{"crafting_table":5}}}"#,
                r#"{"minecraft:story/root":{"criteria":{"crafting_table":"99999999999999999999-01-01 10:00:00 +0000"}}}"#,
                r#"{"minecraft:story/root":{"criteria":{"crafting_table":"soon"}}}"#,
            ] {
                assert!(!game.player_set_advancements(b, bad), "{bad}");
            }
            let guests = &game.lan.as_ref().unwrap().hub.guests;
            let g = &guests[guests.connection_index(13).unwrap()];
            assert!(g.advancements.has("minecraft:story/root", "crafting_table"));
            assert!(!game.player_set_advancements(b, "not json"));
            // a known advancement whose `criteria` is not an object refuses the whole snapshot
            let before = game.player_advancements(b).unwrap();
            for bad in [
                r#"{"minecraft:story/root":{"done":true}}"#,
                r#"{"minecraft:story/root":{"criteria":"x"}}"#,
                r#"{"minecraft:story/root":5}"#,
            ] {
                assert!(!game.player_set_advancements(b, bad), "{bad}");
                assert_eq!(game.player_advancements(b).unwrap(), before, "{bad}");
            }
            assert!(game.player_set_advancements(b, "{}"));
            let guests = &game.lan.as_ref().unwrap().hub.guests;
            let g = &guests[guests.connection_index(13).unwrap()];
            assert!(g.advancements.criteria.is_empty());
        });
    }

    /// A guest's handle is awarded an advancement once and has it revoked; a repeat award and an
    /// advancement this server lacks change nothing.
    #[test]
    #[ignore = "daily"]
    fn an_advancement_is_awarded_once_and_revoked() {
        fn has_root(game: &super::Game<'_>) -> bool {
            let guests = &game.lan.as_ref().unwrap().hub.guests;
            guests[guests.connection_index(13).unwrap()]
                .advancements
                .has("minecraft:story/root", "crafting_table")
        }
        with_guests(|game| {
            game.advancement_tree();
            let b = game.player(13).unwrap();
            let root = mod_api::Identifier::parse("minecraft:story/root").unwrap();
            assert!(game.player_award_advancement(b, &root, None));
            assert!(has_root(game));
            assert!(
                !game.player_award_advancement(b, &root, None),
                "already done"
            );
            assert!(
                !game.player_award_advancement(b, &root, Some("crafting_table")),
                "already granted"
            );
            let unknown = mod_api::Identifier::parse("other:gone").unwrap();
            assert!(!game.player_award_advancement(b, &unknown, None));
            assert!(game.player_revoke_advancement(b, &root, None));
            assert!(!has_root(game));
            assert!(
                !game.player_revoke_advancement(b, &root, None),
                "nothing left to revoke"
            );
        });
    }

    /// Live single-advancement progress reads reflect criteria grants, stored dates,
    /// requirement groups, and completion for guests and the acting player, while
    /// returning `None` for unknown advancement ids and stale player handles.
    #[test]
    #[ignore = "daily"]
    fn player_advancement_progress_reads_live_state() {
        use horizon_client::advancements::Tree;
        use mod_api::{CriterionProgress, Identifier};
        use std::sync::Arc;

        let scratch = std::env::temp_dir().join(format!(
            "horizon-player-adv-progress-{}",
            std::process::id()
        ));
        let adv_dir = scratch.join("data/testmod/advancement");
        std::fs::create_dir_all(&adv_dir).unwrap();
        std::fs::write(
            adv_dir.join("two_step.json"),
            r#"{
                "criteria": {
                    "alpha": {"trigger": "minecraft:impossible"},
                    "beta": {"trigger": "minecraft:impossible"},
                    "gamma": {"trigger": "minecraft:impossible"}
                },
                "requirements": [["alpha", "beta"], ["gamma"]]
            }"#,
        )
        .unwrap();
        let tree = Arc::new(Tree::load(&scratch.join("data")));
        let _ = std::fs::remove_dir_all(&scratch);

        with_guests(|game| {
            game.adv.tree = tree;
            let a = game.player(12).unwrap();
            let b = game.player(13).unwrap();
            let id = Identifier::parse("testmod:two_step").unwrap();
            let missing = Identifier::parse("testmod:missing").unwrap();
            let date1 = "2026-11-11 10:00:00 +0000";
            let date2 = "2026-11-11 10:05:00 +0000";

            // Untouched loaded advancement: all criteria present with obtained_at: None.
            let initial = b.advancement_progress(game, &id).unwrap();
            assert_eq!(
                initial.criteria,
                vec![
                    CriterionProgress::new("alpha".into(), None),
                    CriterionProgress::new("beta".into(), None),
                    CriterionProgress::new("gamma".into(), None),
                ]
            );
            assert_eq!(
                initial.requirements,
                vec![vec!["alpha", "beta"], vec!["gamma"]]
            );
            assert_eq!(initial.completed_requirements, 0);
            assert!(!initial.done);

            // Grant one criterion in the first requirement group -> not yet done.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(13, |g| {
                    assert!(g.advancements.grant("testmod:two_step", "alpha", date1));
                });
            let partial = b.advancement_progress(game, &id).unwrap();
            assert_eq!(
                partial.criteria,
                vec![
                    CriterionProgress::new("alpha".into(), Some(date1.into())),
                    CriterionProgress::new("beta".into(), None),
                    CriterionProgress::new("gamma".into(), None),
                ]
            );
            assert_eq!(partial.completed_requirements, 1);
            assert!(!partial.done);

            // Satisfy the remaining requirement group -> done == true.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(13, |g| {
                    assert!(g.advancements.grant("testmod:two_step", "gamma", date2));
                });
            let complete = b.advancement_progress(game, &id).unwrap();
            assert_eq!(
                complete.criteria,
                vec![
                    CriterionProgress::new("alpha".into(), Some(date1.into())),
                    CriterionProgress::new("beta".into(), None),
                    CriterionProgress::new("gamma".into(), Some(date2.into())),
                ]
            );
            assert_eq!(complete.completed_requirements, 2);
            assert!(complete.done);

            // Revoking a criterion drops completion back to false.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_connection(13, |g| {
                    assert!(g.advancements.revoke("testmod:two_step", "gamma"));
                });
            let revoked = b.advancement_progress(game, &id).unwrap();
            assert_eq!(revoked.completed_requirements, 1);
            assert!(!revoked.done);

            // Acting player reads from live `self.adv.progress`.
            game.as_guest(12, |game| {
                assert!(game.adv.progress.grant("testmod:two_step", "beta", date1));
                assert!(game.adv.progress.grant("testmod:two_step", "gamma", date2));
                let acting = a.advancement_progress(game, &id).unwrap();
                assert_eq!(acting.completed_requirements, 2);
                assert!(acting.done);
                assert_eq!(
                    acting.criteria[1],
                    CriterionProgress::new("beta".into(), Some(date1.into()))
                );
            });

            // Unknown advancement id and stale player handle answer None.
            assert_eq!(b.advancement_progress(game, &missing), None);
            let stale = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(
                    mod_api::WorldEpoch::new(b.entity().epoch().get() + 1),
                    b.entity().id(),
                ),
                b.uuid(),
            );
            assert_eq!(stale.advancement_progress(game, &id), None);
        });
    }
}
