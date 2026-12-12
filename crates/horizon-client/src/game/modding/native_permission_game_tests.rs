//! Permission nodes against a real server world: `operator_level` for online and offline players,
//! and `player_hide_node` with the answers the game keeps per viewer.

use super::native_guest_turn_tests::with_guests;
use horizon_client::server::user_lists::{
    BanList, IpBanList, NameAndId, OpEntry, OpList, WhiteList,
};
use mod_api::{NodeDefault, PermissionLevel, PermissionNode, PermissionValueType};
use std::sync::{Arc, Mutex};

fn set_level(game: &mut super::Game<'_>, conn: u32, level: u8) {
    let host = game.lan.as_mut().unwrap();
    host.hub
        .update_guest(conn, |guest| guest.permission = level)
        .unwrap();
}

/// A dedicated server's operator list, in the scratch folder `dir`, naming `uuid` at `level`.
fn ops_listing(
    dir: &std::path::Path,
    uuid: u128,
    level: i32,
) -> Arc<Mutex<crate::game::dedicated::Lists>> {
    let mut ops = OpList::new(dir.join("ops.json"));
    ops.add(OpEntry {
        user: NameAndId {
            id: uuid,
            name: "Dana".to_owned(),
        },
        level,
        bypasses_player_limit: false,
    });
    Arc::new(Mutex::new(crate::game::dedicated::Lists {
        ops,
        white: WhiteList::new(dir.join("whitelist.json")),
        bans: BanList::new(dir.join("banned-players.json")),
        ip_bans: IpBanList::new(dir.join("banned-ips.json")),
        use_whitelist: false,
        enforce_whitelist: false,
        op_level: 4,
        player_idle_timeout: 0,
        stop: false,
        autosave: true,
        whitelist_bypass: Vec::new(),
    }))
}

/// Starts the built-in handler with one Boolean node, `test.admin`, granted from level 3.
fn admin_node(game: &mut super::Game<'_>) -> mod_api::PermissionNode {
    let node = mod_api::PermissionNode::new("test.admin", mod_api::PermissionValueType::Boolean);
    let mut service = super::permission_service::PermissionService::new();
    service.set_level_source(game.permission_query_state.level_source(|_| None));
    service
        .register_node(
            node.clone(),
            mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
        )
        .unwrap();
    service.finish_gathering(None);
    game.permission_service = service;
    node
}

/// A server mod that declares a node, then panics before it returns.
struct PanicsWhileDeclaring;

#[mod_api::__subscriptions]
impl mod_api::Hooks for PanicsWhileDeclaring {
    fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
        let node = mod_api::PermissionNode::new("test.half", mod_api::PermissionValueType::Boolean);
        event
            .nodes
            .add(
                node,
                mod_api::NodeDefault::Level(mod_api::PermissionLevel::All),
            )
            .unwrap();
        panic!("a mod's gather failed after a declaration");
    }
}

/// A gather that panics part-way leaves the server running with no node kept: every query is
/// refused, the half-declared node included.
#[test]
#[ignore = "daily"]
fn a_gather_that_panics_keeps_no_node_and_refuses_every_query() {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "panicker",
        Box::new(PanicsWhileDeclaring),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = super::native_machines::tests::server_game(&mut resources);
        game.gather_permission_nodes("");
        let half = mod_api::PermissionNode::new("test.half", mod_api::PermissionValueType::Boolean);
        assert_eq!(
            game.permission_query(&half, 0xb0b, &[]),
            Err(mod_api::PermissionError::HandlerFailed)
        );
    });
}

/// A server mod that names a permission handler, then panics before it returns.
struct PanicsWhileNamingAHandler;

#[mod_api::__subscriptions]
impl mod_api::Hooks for PanicsWhileNamingAHandler {
    fn permission_gather_handler(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::PermissionGatherHandlerEvent<'_>,
    ) {
        event.handlers.push("panicky.policy".to_owned());
        panic!("a mod's handler gather failed after naming one");
    }
}

/// A handler gather that panics part-way leaves the server running and every query refused.
#[test]
#[ignore = "daily"]
fn a_handler_gather_that_panics_refuses_every_query() {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "panicker",
        Box::new(PanicsWhileNamingAHandler),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = super::native_machines::tests::server_game(&mut resources);
        game.gather_permission_nodes("panicky.policy");
        let node = mod_api::PermissionNode::new("test.any", mod_api::PermissionValueType::Boolean);
        assert_eq!(
            game.permission_query(&node, 0xb0b, &[]),
            Err(mod_api::PermissionError::HandlerFailed)
        );
    });
}

#[test]
#[ignore = "daily"]
fn operator_level_reads_online_players_live_and_offline_ones_from_the_operator_lists() {
    with_guests(|game| {
        set_level(game, 13, 2);
        assert_eq!(game.operator_level(13), Some(2));
        // Offline: the world's operators (a LAN or single-player server)...
        game.lan.as_mut().unwrap().hub.ops.insert(0xb0b, 3);
        assert_eq!(game.operator_level(0xb0b), Some(3));
        // The built-in handler grants by the same level: an admins' node is the offline op's.
        let admin = admin_node(game);
        assert_eq!(
            game.permission_query(&admin, 0xb0b, &[]),
            Ok(mod_api::PermissionValue::Boolean(true))
        );
        assert_eq!(
            game.permission_query(&admin, 0xca401, &[]),
            Ok(mod_api::PermissionValue::Boolean(false))
        );
        // ...and a dedicated server's ops.json.
        let scratch = tempfile::tempdir().unwrap();
        game.server_lists = Some(ops_listing(scratch.path(), 0xd0d, 4));
        assert_eq!(game.operator_level(0xd0d), Some(4));
        // A UUID no list names is level 0.
        assert_eq!(game.operator_level(0xca401), Some(0));
    });
}

#[test]
#[ignore = "daily"]
fn the_world_owner_is_online_at_the_level_its_world_allows() {
    use super::native_permissions::PermissionHost;
    with_guests(|game| {
        let owner = 0x0dd_u128;
        game.lan.as_mut().unwrap().hub.singleplayer_owner = Some(owner);
        let admin = admin_node(game);
        game.set_allow_commands(true);
        // Online, so a handler is told so, at the level its world allows.
        assert_eq!(game.online_level(owner), Some(4));
        assert_eq!(game.operator_level(owner), Some(4));
        assert_eq!(
            game.permission_query(&admin, owner, &[]),
            Ok(mod_api::PermissionValue::Boolean(true))
        );
        game.set_allow_commands(false);
        assert_eq!(game.online_level(owner), Some(0));
        assert_eq!(game.operator_level(owner), Some(0));
        assert_eq!(
            game.permission_query(&admin, owner, &[]),
            Ok(mod_api::PermissionValue::Boolean(false))
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_node_hidden_player_is_seen_by_whom_the_node_grants_until_a_resend_asks_again() {
    with_guests(|game| {
        let node = PermissionNode::new("staff.see", PermissionValueType::Boolean);
        let levels = game.permission_query_state.level_source(|_| None);
        game.permission_service.set_level_source(levels);
        game.permission_service
            .register_node(node.clone(), NodeDefault::Level(PermissionLevel::Admins))
            .unwrap();
        game.permission_service.finish_gathering(None);
        set_level(game, 13, 3);
        let (hidden, viewer) = (game.player(12).unwrap(), game.player(13).unwrap());
        assert!(game.player_hide_node(hidden, Some(&node)));
        assert_eq!(game.player_sees(viewer, hidden), Ok(true));
        // Below the node's level now, the viewer keeps its answer until its tree is resent.
        set_level(game, 13, 0);
        assert_eq!(game.player_sees(viewer, hidden), Ok(true));
        game.player_resend_command_tree(viewer).unwrap();
        assert_eq!(game.player_sees(viewer, hidden), Ok(false));
        // Shown again to everyone.
        assert!(game.player_hide_node(hidden, None));
        assert_eq!(game.player_sees(viewer, hidden), Ok(true));
        let integer = PermissionNode::new("staff.see", PermissionValueType::Integer);
        assert!(!game.player_hide_node(hidden, Some(&integer)));
    });
}

#[test]
#[ignore = "daily"]
fn showing_a_node_hide_again_leaves_a_plain_level_hide_alone() {
    with_guests(|game| {
        let (hidden, viewer) = (game.player(12).unwrap(), game.player(13).unwrap());
        set_level(game, 13, 0);
        assert!(game.player_hide(hidden, Some(3)));
        assert_eq!(game.player_sees(viewer, hidden), Ok(false));
        assert!(game.player_hide_node(hidden, None));
        assert_eq!(game.player_sees(viewer, hidden), Ok(false));
    });
}
