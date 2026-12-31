use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

/// Runs `command` as the console does and returns whether it worked and every message it printed.
fn console(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.as_console_in_overworld(|g| g.run_command(command));
    let said = game.chat_capture.take().unwrap_or_default();
    let said = said
        .iter()
        .map(|t| t.component().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    (ok, said)
}

/// `MinecraftServer.createCommandSourceStack`: the console's source has no entity and is named "Server"
/// (an RCON client's, `RconConsoleSource`, "Rcon"): `/me` says so, and `teammsg`, which needs an entity,
/// refuses it (`permissions.requires.entity`) instead of running as the player in place.
#[test]
#[ignore = "daily"]
fn the_console_runs_as_the_server_not_the_player_in_place() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    let (ok, said) = console(&mut game, "me waves");
    assert!(
        ok && said.contains("chat.type.emote") && said.contains("\"Server\""),
        "{said}"
    );
    game.rcon_source = true;
    let (ok, said) = console(&mut game, "me waves");
    assert!(ok && said.contains("\"Rcon\""), "{said}");
    game.rcon_source = false;
    let (ok, said) = console(&mut game, "teammsg hi");
    assert!(
        !ok && said.contains("permissions.requires.entity"),
        "{said}"
    );
    // The console's source is put back after each line.
    assert!(game.command_source.is_none());
}

/// `say` at the console: the message goes through `MessageArgument`, as a player's does. A selector
/// becomes the names it selects (none for the console's own `@s`), and a bad one fails the command
/// instead of reaching the players as the text that was typed.
#[test]
#[ignore = "daily"]
fn the_consoles_say_resolves_and_checks_its_selectors() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut resources = None;
    let res = resources.insert(loaded.resources);
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert_eq!(
        game.console_say_message("say hello"),
        Ok("hello".to_owned())
    );
    assert_eq!(
        game.console_say_message("say hello @s")
            .map(|m| m.trim_end().to_owned()),
        Ok("hello".to_owned())
    );
    let (ok, _) = console(&mut game, "summon pig 0 80 0 {NoAI:1b}");
    assert!(ok);
    assert_eq!(
        game.console_say_message("say hi @e[type=pig]"),
        Ok("hi Pig".to_owned())
    );
    let failed = game
        .console_say_message("say @e[type=nothing]")
        .expect_err("an unknown entity type fails the command");
    assert_eq!(
        failed.first().map(|t| t.plain()).as_deref(),
        Some("Invalid or unknown entity type 'minecraft:nothing'")
    );
}
