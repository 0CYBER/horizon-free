//! What a server names, the client keeps only so much of.
use super::tests::{connect_menu_test, spawn_menu_test};
use crate::game::{
    Game, advancements::MOST_REMOTE_ADVANCEMENTS, native_entity_refs::tests::with_game,
};
use horizon_protocol::packets::play::{self, Clientbound as C};

fn cooldown(game: &mut Game<'_>, group: &str, duration: i32) {
    game.handle_packet(C::Cooldown(play::Cooldown {
        group: group.to_owned(),
        duration,
    }))
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_server_cannot_make_cooldown_groups_without_end() {
    with_game(|game| {
        let most = super::apply_packet::MOST_REMOTE_COOLDOWNS;
        for i in 0..=most {
            cooldown(game, &format!("g:{i}"), 100);
        }
        assert_eq!(game.cooldowns.len(), most);
        assert!(!game.cooldowns.is_on_cooldown(&format!("g:{most}")));
        // One already there is still updated and removed, which makes room.
        cooldown(game, "g:1", 200);
        assert!(
            game.cooldowns
                .remaining()
                .any(|(g, t)| &**g == "g:1" && t == 200)
        );
        cooldown(game, "g:0", 0);
        cooldown(game, "g:new", 100);
        assert!(game.cooldowns.is_on_cooldown("g:new"));
        // The game's own cooldowns (a LAN guest's, a mod's) are not the server's to limit.
        game.cooldowns.add("g:own".into(), 100);
        assert!(game.cooldowns.is_on_cooldown("g:own"));
    });
}

fn root(id: String, x: f32) -> play::Advancement {
    play::Advancement {
        id,
        parent: None,
        display: None,
        requirements: Vec::new(),
        telemetry: false,
        x,
        y: 0.0,
    }
}

fn update(game: &mut Game<'_>, reset: bool, added: Vec<play::Advancement>, removed: Vec<String>) {
    game.handle_packet(C::UpdateAdvancements(play::UpdateAdvancements {
        reset,
        added,
        removed,
        progress: Vec::new(),
        show: false,
    }))
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_server_cannot_make_advancements_without_end() {
    with_game(|game| {
        let most = MOST_REMOTE_ADVANCEMENTS;
        let roots = (0..most).map(|i| root(format!("a:{i}"), 0.0)).collect();
        update(game, true, roots, Vec::new());
        assert_eq!(game.adv.tree.list.len(), most);

        update(game, false, vec![root("a:new".into(), 0.0)], Vec::new());
        assert!(!game.adv.tree.by_id.contains_key("a:new"));
        update(game, false, vec![root("a:0".into(), 3.0)], Vec::new());
        assert_eq!(game.adv.tree.list.len(), most);
        assert!(game.adv.tree.by_id.contains_key("a:0"));

        let removed = vec!["a:1".to_owned()];
        update(game, false, vec![root("a:new".into(), 0.0)], removed);
        assert_eq!(game.adv.tree.list.len(), most);
        assert!(game.adv.tree.by_id.contains_key("a:new"));
    });
}

/// One `PlayerInfoUpdate` for the players numbered `ids`, each named `p<id>`.
fn players(game: &mut Game<'_>, actions: u8, ids: std::ops::Range<u128>) {
    let entries = ids.map(|uuid| play::PlayerInfo {
        uuid,
        name: Some(format!("p{uuid}")),
        listed: Some(true),
        ..Default::default()
    });
    game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
        actions,
        entries: entries.collect(),
    }))
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_server_cannot_make_players_without_end() {
    with_game(|game| {
        let _server = connect_menu_test(game);
        spawn_menu_test(game);
        let most = super::apply_packet::MOST_PLAYERS as u128;
        // Chat sessions for players never listed leave the list its room.
        players(game, 2, 100_000..100_001 + most);
        players(game, 1, 1000..1001 + most);
        // One new player twice in one packet, with no room left.
        players(game, 3, 7..8);
        players(game, 3, 7..8);
        let remote = game.remote.as_ref().unwrap();
        assert_eq!(remote.chat_sessions.len() as u128, most);
        assert_eq!(remote.tab_players.len() as u128, most);
        assert!(!remote.tab_players.contains_key(&(1000 + most)));
        // The names go with the list: a player left out has none kept.
        assert_eq!(remote.players.len() as u128, most);
    });
}

#[test]
#[ignore = "daily"]
fn a_hidden_player_past_the_remembered_names_keeps_their_lines_hidden() {
    with_game(|game| {
        let _server = connect_menu_test(game);
        spawn_menu_test(game);
        for i in 0..16_384 {
            game.social_add_player(i, &format!("gone{i}"));
        }
        players(game, 1, 50_000..50_001);
        game.social.hidden.insert(50_000);
        let line = horizon_client::text::Text::literal("<p50000> hello");
        assert!(game.hides_matched_name(&line));
    });
}

#[test]
#[ignore = "daily"]
fn a_server_cannot_grow_the_social_names_or_missing_maps_without_end() {
    with_game(|game| {
        let _server = connect_menu_test(game);
        spawn_menu_test(game);
        for id in 0..100 {
            assert!(game.map(id).is_none());
        }
        assert!(game.maps.missing.is_empty());
        game.social.names = (0..16_384)
            .map(|id| (100_000 + id, String::new()))
            .collect();
        // Added and listed, so the social screen shows them.
        players(game, 1 | 8, 1..3);
        game.social.hidden.insert(2);
        game.social_view();
        assert_eq!(game.social.names.len(), 16_385);
        assert!(game.social.names.contains_key(&2));
    });
}

/// `SocialInteractionsPlayerList.addSeenPlayers`: a player seen in the world stays on the All
/// tab after they leave; one who was only in the player list does not.
#[test]
#[ignore = "daily"]
fn a_seen_player_stays_on_the_social_screen_after_they_leave() {
    with_game(|game| {
        let _server = connect_menu_test(game);
        spawn_menu_test(game);
        players(game, 1 | 8, 1..3);
        let builtin = &game.remote.as_ref().unwrap().builtin;
        let entity_types = builtin.get("minecraft:entity_type").unwrap();
        let kind = entity_types.id("minecraft:player").unwrap();
        game.handle_packet(C::AddEntity(play::AddEntity {
            id: 41,
            uuid: 1,
            kind,
            position: [3.0, 64.0, 3.0],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
        .unwrap();
        assert_eq!(game.social_view().other_players, 2);
        let worn = "entity/player/slim/alex".to_owned();
        game.remote.as_mut().unwrap().skins.insert(1, worn.clone());
        game.handle_packet(C::PlayerInfoRemove(play::PlayerInfoRemove {
            uuids: vec![1, 2],
        }))
        .unwrap();
        let view = game.social_view();
        assert_eq!(view.other_players, 1);
        let rows: Vec<_> = view.entries.iter().map(|e| (&*e.name, e.removed)).collect();
        assert_eq!(rows, [("p1", true)]);
        assert_eq!(game.remote.as_ref().unwrap().seen_players[&1].skin, worn);
    });
}
