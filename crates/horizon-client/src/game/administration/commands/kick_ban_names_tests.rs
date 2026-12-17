//! `/kick` and `/ban-ip` name their players as vanilla does
//! (`Player.getDisplayName`: the team's formatting, the `/tell` click, the
//! entity hover and the name a shift-click inserts), and `IpBanList.isBanned`
//! is `StoredUserList.contains`: an entry with an `expires` date that has
//! passed still bans its address until it is removed.
use super::*;
use crate::game::native_machines::tests::server_game;
use horizon_client::server::user_lists::{BanList, IpBanList, OpList, WhiteList};
use std::sync::{Arc, Mutex};

/// A hosted world with one guest, "Guest", at 1.2.3.4.
fn host_game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    let _rx = crate::game::lan::world_spawn_sync_tests::host_for(&mut game);
    game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
        guest.name = "Guest".into();
        guest.address = "1.2.3.4:25565".parse().unwrap();
    });
    game
}

/// `DedicatedPlayerList`'s ban files in a scratch folder.
fn lists(dir: &std::path::Path) -> Arc<Mutex<crate::game::dedicated::Lists>> {
    Arc::new(Mutex::new(crate::game::dedicated::Lists {
        ops: OpList::new(dir.join("ops.json")),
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

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One dedicated command, parsed from the dedicated tree (the process-wide one
/// stays integrated for the other tests).
fn run_dedicated(game: &mut Game<'_>, command: &str) -> R<i32> {
    game.options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
    let dispatcher = horizon_client::command::vanilla::build_for(false, true);
    game.ui.registries.permission = 4;
    let parsed = dispatcher.parse(command, &game.ui.registries);
    let (ctx, _) = parsed.executable().expect("a dedicated command");
    let (root, ctx) = (parsed.context.clone(), ctx.clone());
    game.run_chain(&root, &ctx)
}

fn on_a_red_team(game: &mut Game<'_>) {
    assert!(game.run_command("team add red"));
    assert!(game.run_command("team modify red color red"));
    assert!(game.run_command("team join red Guest"));
}

#[test]
#[ignore = "daily"]
fn kick_names_the_player_as_their_team_does() {
    let mut resources = None;
    let mut game = host_game(&mut resources);
    on_a_red_team(&mut game);
    game.chat_capture = Some(Vec::new());
    assert!(game.run_command("kick Guest"));
    let lines = game.chat_capture.take().unwrap();
    let line = lines
        .iter()
        .find(|l| l.translation_key() == Some("commands.kick.success"))
        .unwrap_or_else(|| panic!("no kick reply in {lines:?}"));
    // KickCommand.kickPlayers: player.getDisplayName().
    let shown = &line.component()["with"][0];
    assert_eq!(shown["color"], "red", "{shown}");
    // PlayerTeam.formatNameForTeam: the team's prefix, the name, its suffix.
    assert_eq!(shown["extra"][1]["text"], "Guest", "{shown}");
    assert_eq!(shown["click_event"]["command"], "/tell Guest ", "{shown}");
    assert_eq!(
        shown["hover_event"]["uuid"],
        horizon_protocol::crypto::uuid_string(1),
        "{shown}"
    );
}

#[test]
#[ignore = "daily"]
fn ban_ip_names_the_players_it_kicks_as_their_team_does() {
    let mut resources = None;
    let mut game = host_game(&mut resources);
    let dir = scratch("ban-ip-names");
    game.server_lists = Some(lists(&dir));
    on_a_red_team(&mut game);
    game.chat_capture = Some(Vec::new());
    assert_eq!(run_dedicated(&mut game, "ban-ip 1.2.3.4").unwrap(), 1);
    let lines = game.chat_capture.take().unwrap();
    let line = lines
        .iter()
        .find(|l| l.translation_key() == Some("commands.banip.info"))
        .unwrap_or_else(|| panic!("no ban-ip info line in {lines:?}"));
    // BanIpCommands.banIp: EntitySelector.joinNames(players), which is
    // ComponentUtils.formatList(players, Entity::getDisplayName): one player
    // is their display name itself, not a component wrapping it.
    let shown = &line.component()["with"][1];
    assert_eq!(shown["color"], "red", "{shown}");
    assert_eq!(shown["extra"][1]["text"], "Guest", "{shown}");
    assert_eq!(shown["click_event"]["command"], "/tell Guest ", "{shown}");
    assert_eq!(
        shown["hover_event"]["uuid"],
        horizon_protocol::crypto::uuid_string(1),
        "{shown}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
#[ignore = "daily"]
fn an_expired_ip_ban_still_bans_the_address_until_it_is_removed() {
    let mut resources = None;
    let mut game = host_game(&mut resources);
    let dir = scratch("ban-ip-expired");
    std::fs::write(
        dir.join("banned-ips.json"),
        r#"[{"ip": "1.2.3.4", "created": "2020-01-01 00:00:00 +0000", "source": "Server", "expires": "2020-01-02 00:00:00 +0000"}]"#,
    )
    .unwrap();
    let lists = lists(&dir);
    lists.lock().unwrap().ip_bans.load().unwrap();
    game.server_lists = Some(lists);
    // BanIpCommands.banIp: `list.isBanned(ip)` is `StoredUserList.contains`,
    // which does not drop expired entries the way `get` does.
    let failed = run_dedicated(&mut game, "ban-ip 1.2.3.4").expect_err("already banned");
    assert_eq!(failed.key, "commands.banip.failed");
    let file = std::fs::read_to_string(dir.join("banned-ips.json")).unwrap();
    assert!(
        file.contains("2020-01-02"),
        "the entry is left as it was: {file}"
    );
    // PardonIpCommand.unban sees it too, and removes it.
    assert_eq!(run_dedicated(&mut game, "pardon-ip 1.2.3.4").unwrap(), 1);
    let file = std::fs::read_to_string(dir.join("banned-ips.json")).unwrap();
    assert!(!file.contains("1.2.3.4"), "{file}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A command block's and a command minecart's sources are named sources
/// (`CommandBlockEntity.createCommandSourceStack` names its stack with the
/// block's `getName()`, `@` when unnamed; a minecart's stack is its entity's):
/// a ban they make records that name, not the acting player's.
#[test]
#[ignore = "daily"]
fn a_command_block_and_minecart_ban_in_their_own_names() {
    use crate::game::minecarts::{CartKind, Minecart};
    use horizon_core::geometry::Vec3;
    let mut resources = None;
    let mut game = host_game(&mut resources);
    let dir = scratch("ban-source-names");
    game.server_lists = Some(lists(&dir));
    let guest = NameAndId {
        id: 1,
        name: "Guest".into(),
    };
    let dim = game.dim;
    let source = |entity, block, cart| crate::game::commands::execute::Source {
        entity,
        pos: [0.5, 100.5, 0.5],
        rot: [0.0, 0.0],
        eyes: false,
        silent: false,
        store: None,
        dimension: dim,
        origin_dimension: dim,
        origin_player: false,
        level: None,
        block,
        cart,
        block_name: None,
    };
    // The block: unnamed, its name is "@".
    game.world.block_entities.insert(
        (0, 100, 0),
        horizon_client::containers::BlockEntity::CommandBlock(Box::default()),
    );
    game.command_source = Some(source(None, Some((0, 100, 0)), None));
    assert_eq!(run_dedicated(&mut game, "ban @a[name=Guest]").unwrap(), 1);
    let ban = game
        .server_lists
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .bans
        .get(&guest)
        .cloned()
        .expect("the guest is banned");
    assert_eq!(ban.source, "@", "the block's own name, not the player's");
    // The minecart: its entity name, the type's description when unnamed.
    game.carts
        .push(Minecart::new(77, CartKind::CommandBlock, Vec3::ZERO));
    game.command_source = Some(source(Some(Target::Cart(77)), None, Some(77)));
    assert_eq!(run_dedicated(&mut game, "ban-ip 1.2.3.4").unwrap(), 1);
    let ip_ban = game
        .server_lists
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .ip_bans
        .get(&"1.2.3.4".to_string())
        .cloned()
        .expect("the address is banned");
    assert_eq!(ip_ban.source, "Minecart with Command Block");
    game.command_source = None;
    std::fs::remove_dir_all(&dir).ok();
}

/// `execute in` keeps the issuing block and its origin level while putting
/// the named level in place, so a ban made from there still records the
/// block's own name — not the block (if any) at the same coordinates in the
/// level now in place, and not the server fallback.
#[test]
#[ignore = "daily"]
fn a_command_block_ban_keeps_its_name_after_execute_in() {
    use horizon_core::nbt::Tag;
    fn named(custom: &str) -> horizon_client::containers::BlockEntity {
        horizon_client::containers::BlockEntity::CommandBlock(Box::new(
            horizon_client::command_block::CommandBlock {
                custom_name: Some(Tag::String(custom.into())),
                ..Default::default()
            },
        ))
    }
    let mut resources = None;
    let mut game = host_game(&mut resources);
    let dir = scratch("ban-source-names-cross-dimension");
    game.server_lists = Some(lists(&dir));
    let guest = NameAndId {
        id: 1,
        name: "Guest".into(),
    };
    let overworld = game.dim;
    game.world
        .block_entities
        .insert((0, 100, 0), named("AdminBlock"));
    // `execute in minecraft:the_nether`: the nether level is in place and
    // the overworld (the block's origin) is parked.
    let back = game
        .enter_command_level(crate::game::Dim::Nether)
        .expect("the nether level opens");
    assert_eq!(back, overworld);
    assert_eq!(game.dim, crate::game::Dim::Nether);
    // A different command block at the same coordinates in the nether.
    game.world.block_entities.insert((0, 100, 0), named("Decoy"));
    game.command_source = Some(crate::game::commands::execute::Source {
        entity: None,
        pos: [0.5, 100.5, 0.5],
        rot: [0.0, 0.0],
        eyes: false,
        silent: false,
        store: None,
        dimension: crate::game::Dim::Nether,
        origin_dimension: overworld,
        origin_player: false,
        level: Some(crate::game::Dim::Nether),
        block: Some((0, 100, 0)),
        cart: None,
        block_name: None,
    });
    assert_eq!(run_dedicated(&mut game, "ban @a[name=Guest]").unwrap(), 1);
    let ban = game
        .server_lists
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .bans
        .get(&guest)
        .cloned()
        .expect("the guest is banned");
    assert_eq!(
        ban.source, "AdminBlock",
        "the issuing block in its origin level, not the nether decoy at the same coordinates"
    );
    game.command_source = None;
    game.enter_command_level(back);
    std::fs::remove_dir_all(&dir).ok();
}

/// A command block's source carries the name it was created with
/// (`BaseCommandBlock`'s constant names provider), so a function that
/// destroys the issuing block before banning still records that name,
/// not the "Server" fallback a live lookup at ban time would give.
#[test]
#[ignore = "daily"]
fn a_command_block_ban_keeps_the_name_it_was_created_with() {
    use horizon_core::nbt::Tag;
    let mut resources = None;
    let mut game = host_game(&mut resources);
    let dir = scratch("ban-source-names-captured");
    game.server_lists = Some(lists(&dir));
    let guest = NameAndId {
        id: 1,
        name: "Guest".into(),
    };
    let dim = game.dim;
    game.world.block_entities.insert(
        (0, 100, 0),
        horizon_client::containers::BlockEntity::CommandBlock(Box::new(
            horizon_client::command_block::CommandBlock {
                custom_name: Some(Tag::String("AdminBlock".into())),
                ..Default::default()
            },
        )),
    );
    let block_name = crate::game::commands::execute::capture_block_name(
        horizon_client::text::Text::literal("AdminBlock"),
    );
    // The issuing block is gone by the time the ban runs (a function's
    // first line destroyed it): a live lookup finds nothing there.
    game.world.block_entities.remove(&(0, 100, 0));
    game.command_source = Some(crate::game::commands::execute::Source {
        entity: None,
        pos: [0.5, 100.5, 0.5],
        rot: [0.0, 0.0],
        eyes: false,
        silent: false,
        store: None,
        dimension: dim,
        origin_dimension: dim,
        origin_player: false,
        level: None,
        block: Some((0, 100, 0)),
        cart: None,
        block_name: Some(block_name),
    });
    assert_eq!(run_dedicated(&mut game, "ban @a[name=Guest]").unwrap(), 1);
    let ban = game
        .server_lists
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .bans
        .get(&guest)
        .cloned()
        .expect("the guest is banned");
    assert_eq!(
        ban.source, "AdminBlock",
        "the captured name, not the server fallback"
    );
    game.command_source = None;
    std::fs::remove_dir_all(&dir).ok();
}
