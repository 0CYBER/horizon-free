use super::*;

/// The edit screen's boxes are re-made at the build's size and its
/// buttons laid out once per build: a GUI scale change moves them with no
/// draw, and a minecart's screen opening over a block's at the same size
/// gets its own buttons. The rectangles are
/// `AbstractCommandBlockEditScreen.init` and `addExtraControls` worked by
/// hand for the test's 1280x720 window.
#[test]
#[ignore = "daily"]
fn the_edit_screen_is_laid_out_by_the_build() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.title = None;
        // 1280x720 at GUI scale 3 is 427x240.
        game.settings.gui_scale = 3;
        let block = CommandBlock::default;
        game.open_edit_screen((0, 0, 0), None, block(), Mode::Redstone, false);
        assert_eq!(game.screen, Screen::CommandBlock);
        game.build_screen();
        let boxes = |game: &Game<'_>| {
            let s = game.command_block_screen.as_ref().unwrap();
            let (i, p) = (&s.command.input, &s.previous);
            ([i.x, i.y, i.width, i.height], [p.x, p.y, p.width, p.height])
        };
        let buttons = |game: &Game<'_>, w, h| {
            game.built_command_block(w, h)
                .map(|layout| layout.buttons.clone())
        };
        assert_eq!(boxes(game), ([63, 50, 300, 20], [63.0, 135.0, 276.0, 20.0]));
        assert_eq!(
            buttons(game, 427.0, 240.0),
            Some(vec![
                (Button::Output, 343.0, 135.0, 20.0),
                (Button::Mode, 59.0, 165.0, 100.0),
                (Button::Conditional, 163.0, 165.0, 100.0),
                (Button::Auto, 267.0, 165.0, 100.0),
                (Button::Done, 59.0, 192.0, 150.0),
                (Button::Cancel, 217.0, 192.0, 150.0),
            ])
        );
        // A minecart's screen at the same size: no mode switches, and the
        // output toggle lower.
        game.open_edit_screen((0, 0, 0), Some(7), block(), Mode::Redstone, false);
        game.build_screen();
        assert_eq!(
            buttons(game, 427.0, 240.0),
            Some(vec![
                (Button::Output, 343.0, 150.0, 20.0),
                (Button::Done, 59.0, 192.0, 150.0),
                (Button::Cancel, 217.0, 192.0, 150.0),
            ])
        );
        // GUI scale 1 (1280x720): the build moves both boxes and the buttons.
        game.settings.gui_scale = 1;
        game.build_screen();
        assert_eq!(
            boxes(game),
            ([490, 50, 300, 20], [490.0, 150.0, 276.0, 20.0])
        );
        assert_eq!(
            buttons(game, 1280.0, 720.0),
            Some(vec![
                (Button::Output, 770.0, 150.0, 20.0),
                (Button::Done, 486.0, 312.0, 150.0),
                (Button::Cancel, 644.0, 312.0, 150.0),
            ])
        );
    });
}

#[test]
#[ignore = "daily"]
fn mode_switch_preserves_command_entity_output_and_state() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let pos = (1, 64, 1);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let old = game
            .pack
            .assets
            .registry
            .default_state("minecraft:command_block")
            .unwrap();
        game.world.set(pos.0, pos.1, pos.2, old).unwrap();
        let mut command = CommandBlock::default();
        command.set_command("say preserved");
        command.powered = true;
        command.last_output = Some(Text::literal("previous output"));
        game.world
            .block_entities
            .insert(pos, BlockEntity::CommandBlock(Box::new(command)));
        for (mode, conditional) in [
            (Mode::Sequence, false),
            (Mode::Auto, false),
            (Mode::Redstone, false),
            (Mode::Redstone, true),
        ] {
            game.apply_command_block(&CommandBlockEdit {
                pos,
                command: "say updated".into(),
                track_output: true,
                mode,
                conditional,
                auto: false,
            });
            let entity = game
                .command_block(pos)
                .expect("state change kept the instance");
            assert_eq!(entity.command, "say updated");
            assert_eq!(entity.last_output_string(), "previous output");
            assert!(entity.powered);
            assert_eq!(game.block_state_at(pos).unwrap().name, mode.block());
            assert_eq!(
                game.block_state_at(pos).unwrap().properties["conditional"],
                conditional.to_string()
            );
        }
    });
}

/// `BaseCommandBlock.performCommand`: a command that throws reaches the
/// written crash report with `Command` and `Name` (only
/// `getName().getString()`) — the panic hook snapshots details when the
/// panic begins, so they must be set before the command runs — and the
/// throw resumes; a command that merely returns keeps its result and
/// clears both details.
#[test]
fn a_throwing_command_writes_its_name_and_command_to_the_crash_report() {
    // The detail list is the crash backend's; entering a mod scope is
    // what installs it outside a running game.
    let _runtime =
        mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
            id: "command-block-test",
            hook: "test",
            part: None,
        });
    horizon_client::crash::clear_detail("Command");
    horizon_client::crash::clear_detail("Name");
    let successes = Game::executing_command_block("fine".to_owned(), "say fine", || 3);
    assert_eq!(successes, 3);
    let details = mod_platform::content::crash::details();
    assert!(
        !details.iter().any(|(k, _)| *k == "Command" || *k == "Name"),
        "an ordinary result leaves no crash details: {details:?}"
    );
    // The installed panic hook, on a server thread, writing its report
    // to a scratch home: the file the game would deliver.
    static HOOK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _hook = HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().to_path_buf();
    let previous = std::panic::take_hook();
    horizon_client::crash::install(home.clone(), "client");
    let joined = std::thread::Builder::new()
        .name(horizon_client::crash::INTEGRATED_SERVER_THREAD.into())
        .spawn(|| {
            let _runtime =
                mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
                    id: "command-block-test",
                    hook: "test",
                    part: None,
                });
            Game::executing_command_block("@".to_owned(), "say boom", || panic!("command exploded"))
        })
        .unwrap()
        .join();
    std::panic::set_hook(previous);
    assert!(joined.is_err(), "the throw resumes out of the guard");
    horizon_client::crash::clear_detail("Command");
    horizon_client::crash::clear_detail("Name");
    let reports: Vec<_> = std::fs::read_dir(home.join("crash-reports"))
        .unwrap()
        .map(|p| p.unwrap().path())
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");
    let text = std::fs::read_to_string(&reports[0]).unwrap();
    assert!(text.contains("command exploded"), "{text}");
    assert!(text.contains("\tCommand: say boom"), "{text}");
    assert!(text.contains("\tName: @"), "{text}");
}

/// `BaseCommandBlock.sendSystemMessage` stamps the output and calls
/// `onUpdated`: with output tracking on, the block enters the update
/// log LAN guests are sent; with it off, nothing is stamped or sent.
#[test]
#[ignore = "daily"]
fn command_block_output_marks_the_block_updated_for_guests() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:command_block")
            .unwrap();
        let place = |game: &mut Game<'_>, pos: Pos, track_output: bool| {
            game.world.set(pos.0, pos.1, pos.2, state).unwrap();
            let command = CommandBlock {
                track_output,
                ..Default::default()
            };
            game.world
                .block_entities
                .insert(pos, BlockEntity::CommandBlock(Box::new(command)));
        };
        place(game, (1, 64, 1), true);
        place(game, (2, 64, 1), false);
        game.world.block_log = Some(Vec::new());
        game.command_block_output((1, 64, 1), Text::literal("hello"));
        game.command_block_output((2, 64, 1), Text::literal("ignored"));
        let log = game.world.block_log.clone().unwrap();
        assert_eq!(log, [(1, 64, 1)], "only the tracked block is sent");
        let stamped = game.command_block((1, 64, 1)).unwrap();
        assert!(
            stamped.last_output_string().contains("hello"),
            "the tracked block keeps its stamped output"
        );
        assert!(
            game.command_block((2, 64, 1))
                .unwrap()
                .last_output
                .is_none(),
            "the untracked block stamps nothing"
        );
    });
}

/// Placing a block whose item carried automatic data takes the loaded-data
/// path: an unpowered, non-chain automatic block schedules its first tick
/// before the neighbour signal is taken (a signal beside it schedules no
/// second tick), while a chain block and a carried-powered block stay
/// unscheduled. The scheduled tick then runs the command.
#[test]
#[ignore = "daily"]
fn a_placed_automatic_block_carrying_data_runs_on_the_next_tick() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let place = |game: &mut Game<'_>, pos: Pos, block: &str, auto: bool, powered: bool| {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            game.world.set(pos.0, pos.1, pos.2, state).unwrap();
            let mut command = CommandBlock::default();
            command.set_command("say placed");
            command.auto = auto;
            command.powered = powered;
            game.world
                .block_entities
                .insert(pos, BlockEntity::CommandBlock(Box::new(command)));
            game.command_block_placed(pos, false);
        };
        let pending = |game: &Game<'_>, pos: Pos| {
            let state = game.world.block(pos.0, pos.1, pos.2);
            let kind =
                horizon_core::ticks::TickTypeId(u32::from(game.res.behaviours().block(state).0));
            game.block_ticks
                .blocks
                .has_scheduled(BlockPos::new(pos.0, pos.1, pos.2), kind)
        };
        let auto_pos = (1, 64, 1);
        let chain_pos = (3, 64, 1);
        let powered_pos = (5, 64, 1);
        let signalled_pos = (8, 64, 1);
        place(game, auto_pos, "minecraft:command_block", true, false);
        place(
            game,
            chain_pos,
            "minecraft:chain_command_block",
            true,
            false,
        );
        place(game, powered_pos, "minecraft:command_block", true, true);
        let redstone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:redstone_block")
            .unwrap();
        game.world.set(9, 64, 1, redstone).unwrap();
        place(game, signalled_pos, "minecraft:command_block", true, false);
        assert!(
            pending(game, auto_pos),
            "carried automatic data schedules a first tick"
        );
        assert!(!pending(game, chain_pos), "chain blocks stay unscheduled");
        assert!(
            !pending(game, powered_pos),
            "carried-powered blocks stay unscheduled"
        );
        assert!(
            pending(game, signalled_pos),
            "an automatic block beside a signal still ticks"
        );
        let at_signalled = BlockPos::new(signalled_pos.0, signalled_pos.1, signalled_pos.2);
        assert_eq!(
            game.block_ticks
                .blocks
                .all_queued()
                .filter(|tick| tick.pos == at_signalled)
                .count(),
            1,
            "the rising signal does not double-schedule an automatic block"
        );
        // The tick placement scheduled runs the command on the next tick.
        game.world.game_time += 1;
        game.command_block_tick(BlockPos::new(auto_pos.0, auto_pos.1, auto_pos.2));
        game.command_block_tick(at_signalled);
        assert_eq!(game.command_block(auto_pos).unwrap().success_count, 1);
        assert_eq!(game.command_block(signalled_pos).unwrap().success_count, 1);
        assert_eq!(game.command_block(chain_pos).unwrap().success_count, 0);
        assert_eq!(game.command_block(powered_pos).unwrap().success_count, 0);
    });
}

#[test]
fn a_minecart_screen_has_no_mode_buttons_and_a_lower_output_row() {
    let cart = CommandBlockScreen::buttons(400.0, 240.0, true);
    let kinds: Vec<_> = cart.iter().map(|b| b.0).collect();
    assert!(kinds == [Button::Output, Button::Done, Button::Cancel]);
    // MinecartCommandBlockEditScreen.getPreviousY.
    assert_eq!(cart[0].2, 150.0);
    let block = CommandBlockScreen::buttons(400.0, 240.0, false);
    assert_eq!(block.len(), 6);
    assert_eq!(block[0].2, 135.0);
    // Done and Cancel sit at the same height on both.
    assert_eq!(cart[1].2, block[4].2);
}
