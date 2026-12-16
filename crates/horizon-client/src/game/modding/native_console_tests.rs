//! The console for native mods: logged lines reach `console_line`, and a command's feedback
//! comes back from `run_command_with_output`.
use super::native_console::console_log_text;
use super::native_guest_turn_tests::with_guests;
use horizon_client::logging;
use mod_api::{
    CommandResult, ConsoleLevel, ConsoleLineEvent, ConsoleLineV2Event, ConsoleLogRefusal, Hooks,
    ServerHost,
};
use std::sync::{Arc, Mutex};

/// Records the probe lines it hears through `console_line` and through
/// `console_line_v2` (with `dropped`), and logs a line of its own for each
/// `console_line` line.
struct Mirror(
    Arc<Mutex<Vec<(String, String, String)>>>,
    Arc<Mutex<Vec<(String, String, String, u64)>>>,
);

#[mod_api::__subscriptions]
impl Hooks for Mirror {
    fn console_line(&self, _: &mut dyn ServerHost, event: &mut ConsoleLineEvent<'_>) {
        if event.message.starts_with("console probe") {
            self.0.lock().unwrap().push((
                event.level.to_owned(),
                event.thread.to_owned(),
                event.message.to_owned(),
            ));
            log::info!("console probe echo");
        }
    }

    fn console_line_v2(&self, _: &mut dyn ServerHost, event: &mut ConsoleLineV2Event<'_>) {
        if event.message.starts_with("console probe") {
            self.1.lock().unwrap().push((
                event.level.to_owned(),
                event.thread.to_owned(),
                event.message.to_owned(),
                event.dropped,
            ));
        }
    }
}

#[test]
#[ignore = "daily"]
fn logged_lines_reach_a_listener_but_not_its_own() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let heard_v2 = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "mirror",
        Box::new(Mirror(heard.clone(), heard_v2.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.native_console_lines();
            logging::write_as("Server thread", log::Level::Warn, "console probe 1");
            logging::write_as("Server thread", log::Level::Info, "console probe 2");
            game.native_console_lines();
            game.native_console_lines();
            {
                let mut heard = heard.lock().unwrap();
                assert_eq!(
                    *heard,
                    [
                        (
                            "WARN".into(),
                            "Server thread".into(),
                            "console probe 1".into()
                        ),
                        (
                            "INFO".into(),
                            "Server thread".into(),
                            "console probe 2".into()
                        ),
                    ]
                );
                heard.clear();
            }
            {
                let mut heard_v2 = heard_v2.lock().unwrap();
                assert_eq!(
                    *heard_v2,
                    [
                        (
                            "WARN".into(),
                            "Server thread".into(),
                            "console probe 1".into(),
                            0
                        ),
                        (
                            "INFO".into(),
                            "Server thread".into(),
                            "console probe 2".into(),
                            0
                        ),
                    ]
                );
                heard_v2.clear();
            }
            // Under flood, the earliest `TAP_LINES` lines are retained for both
            // hooks and the overflow count is reported once on the first
            // `console_line_v2` event, never leaking into the next batch.
            for i in 0..logging::TAP_LINES + 4 {
                logging::write_as(
                    "Server thread",
                    log::Level::Info,
                    &format!("console probe flood {i}"),
                );
            }
            game.native_console_lines();
            {
                let mut heard = heard.lock().unwrap();
                assert_eq!(heard.len(), logging::TAP_LINES);
                assert_eq!(heard[0].2, "console probe flood 0");
                assert_eq!(
                    heard.last().unwrap().2,
                    format!("console probe flood {}", logging::TAP_LINES - 1)
                );
                heard.clear();
            }
            {
                let mut heard_v2 = heard_v2.lock().unwrap();
                assert_eq!(heard_v2.len(), logging::TAP_LINES);
                assert_eq!(heard_v2[0].2, "console probe flood 0");
                assert_eq!(heard_v2[0].3, 4);
                assert_eq!(
                    heard_v2.last().unwrap().2,
                    format!("console probe flood {}", logging::TAP_LINES - 1)
                );
                assert!(heard_v2[1..].iter().all(|(_, _, _, dropped)| *dropped == 0));
                heard_v2.clear();
            }
            logging::write_as(
                "Server thread",
                log::Level::Info,
                "console probe after flood",
            );
            game.native_console_lines();
            {
                let heard = heard.lock().unwrap();
                assert_eq!(
                    *heard,
                    [(
                        "INFO".into(),
                        "Server thread".into(),
                        "console probe after flood".into()
                    )]
                );
            }
            let heard_v2 = heard_v2.lock().unwrap();
            assert_eq!(
                *heard_v2,
                [(
                    "INFO".into(),
                    "Server thread".into(),
                    "console probe after flood".into(),
                    0
                )]
            );
        });
    });
}

/// The console's feedback comes back as plain text with the result of `run_command`. A command
/// that ran and failed is `ran: false` with its message, and one leading slash is dropped.
#[test]
#[ignore = "daily"]
fn a_captured_command_returns_its_feedback() {
    with_guests(|game| {
        let result = game.native_run_command_with_output("/time query gametime");
        assert!(result.success);
        assert_eq!(result.feedback.len(), 1, "{result:?}");
        assert!(
            result.feedback[0].starts_with("The game time is"),
            "{result:?}"
        );
        let result = game.native_run_command_with_output(" time query gametime ");
        assert!(result.success && result.feedback.len() == 1, "{result:?}");
        let result = game.native_run_command_with_output("gamerule nosuchrule");
        assert!(!result.success);
        assert!(!result.feedback.is_empty());
        assert!(game.chat_capture.is_none(), "the outer capture is put back");
        // The same line through `run_command`'s path answers as the captured one does.
        assert!(game.native_run_command("time query gametime"));
        assert!(!game.native_run_command("gamerule nosuchrule"));
    });
}

/// The dedicated console's own commands are not reached: they answer as a command that failed.
#[test]
#[ignore = "daily"]
fn the_dedicated_consoles_own_commands_are_not_reached() {
    with_guests(|game| {
        for line in ["stop", "op nobody", "whitelist list", "ban nobody"] {
            let result = game.native_run_command_with_output(line);
            assert!(!result.success, "{line}: {result:?}");
            assert!(!result.feedback.is_empty(), "{line}");
        }
    });
}

/// A blank line (empty, spaces, a lone slash, a slash and spaces) and no server open to players
/// run nothing and answer as `run_command` does: `ran` false and no lines.
#[test]
#[ignore = "daily"]
fn a_blank_line_or_no_server_runs_nothing() {
    with_guests(|game| {
        for blank in ["", "   ", "/", " / ", "/   "] {
            assert_eq!(
                game.native_run_command_with_output(blank),
                CommandResult::default(),
                "{blank:?}"
            );
        }
        assert!(game.chat_capture.is_none(), "nothing was captured");
        let host = game.lan.take();
        assert_eq!(
            game.native_run_command_with_output("time query gametime"),
            CommandResult::default()
        );
        assert!(!game.native_run_command("time query gametime"));
        game.lan = host;
        assert!(
            game.native_run_command_with_output("time query gametime")
                .success
        );
    });
}

/// The lines kept are capped: at most `MAX_FEEDBACK_LINES` lines, none above `MAX_FEEDBACK_LINE_BYTES` bytes, cut
/// at a character boundary (the line below ends in a three-byte character on the cap).
#[test]
fn the_feedback_kept_is_capped() {
    use horizon_client::text::Text;
    let long = Text::literal(format!(
        "ab{}",
        "\u{20ac}".repeat(super::native_console::MAX_FEEDBACK_LINE_BYTES)
    ));
    let many: Vec<Text> = std::iter::once(long)
        .chain(
            (1..super::native_console::MAX_FEEDBACK_LINES + 40)
                .map(|n| Text::literal(format!("line {n}"))),
        )
        .collect();
    let kept = super::native_console::capped_lines(&many);
    assert_eq!(kept.len(), 256);
    assert_eq!(super::native_console::MAX_FEEDBACK_LINE_BYTES, 4096);
    // "ab" and 1364 whole euro signs (4094 bytes) fit; a 1365th would pass 4096.
    assert_eq!(kept[0].len(), 2 + 1364 * 3);
    assert!(kept[0].starts_with("ab\u{20ac}"));
    assert_eq!(kept[1], "line 1");
    assert_eq!(kept[255], "line 255");
}

/// A call made while another capture is open captures its own lines, and the outer capture
/// keeps what it had and goes on.
#[test]
#[ignore = "daily"]
fn a_nested_capture_leaves_the_outer_one_as_it_was() {
    with_guests(|game| {
        let outer = game
            .chat_capture
            .replace(vec![horizon_client::text::Text::literal("outer line")]);
        let result = game.native_run_command_with_output("time query gametime");
        assert!(result.success && result.feedback.len() == 1, "{result:?}");
        let kept: Vec<String> = game
            .chat_capture
            .take()
            .unwrap()
            .iter()
            .map(|t| t.plain())
            .collect();
        assert_eq!(kept, ["outer line"]);
        game.chat_capture = outer;
    });
}

/// The prefix, the empty and over-long mod id refusals and the 4096-byte cut, with literal values.
#[test]
fn console_log_text_prefixes_the_mod_and_refuses_bad_ids() {
    assert_eq!(
        console_log_text("coregen", "undo done"),
        Ok("[coregen] undo done".to_owned())
    );
    assert_eq!(
        console_log_text("", "undo done"),
        Err(ConsoleLogRefusal::EmptyModId)
    );
    assert_eq!(
        console_log_text(&"m".repeat(65), "x"),
        Err(ConsoleLogRefusal::ModIdTooLong)
    );
    assert!(console_log_text(&"m".repeat(64), "x").is_ok());
    // A control character in the id is refused; in the line it becomes a space (one log line).
    assert_eq!(
        console_log_text("a\n[server] x", "y"),
        Err(ConsoleLogRefusal::InvalidModId)
    );
    assert_eq!(
        console_log_text("a\r", "y"),
        Err(ConsoleLogRefusal::InvalidModId)
    );
    assert_eq!(
        console_log_text("m", "one\ntwo\r\nthree\u{1b}x"),
        Ok("[m] one two  three x".to_owned())
    );
    // 4095 bytes of `a`, then `é` (2 bytes): the cut at 4096 falls inside `é`, so 4095 bytes stay.
    let line = format!("{}é", "a".repeat(4095));
    assert_eq!(
        console_log_text("m", &line),
        Ok(format!("[m] {}", "a".repeat(4095)))
    );
}

/// A line logged through `console_log` reaches the log once, at its level, with the prefix.
#[test]
#[ignore = "daily"]
fn console_log_writes_one_prefixed_line_at_its_level() {
    with_guests(|game| {
        // The `log` macros reach the tap only through the installed logger; a test process has none until
        // something starts it (idempotent: a second call keeps the first logger).
        let home =
            std::env::temp_dir().join(format!("horizon-console-log-test-{}", std::process::id()));
        logging::init(&home, "main");
        logging::set_tap(true);
        assert_eq!(
            game.native_console_log("coregen", ConsoleLevel::Warn, "undo done"),
            Ok(())
        );
        let lines = logging::take_tapped().lines;
        logging::set_tap(false);
        let found: Vec<log::Level> = lines
            .iter()
            .filter(|line| line.message == "[coregen] undo done")
            .map(|line| line.level)
            .collect();
        assert_eq!(found, [log::Level::Warn]);
    });
}

/// `run_console_command` reaches the dedicated console's own commands (the ones the game's
/// dispatcher does not have) with their feedback, and hands any other line to the dispatcher as
/// `run_command_with_output` does.
#[test]
#[ignore = "daily"]
fn the_console_command_reaches_the_dedicated_consoles_own_commands() {
    with_guests(|game| {
        let dir = std::env::temp_dir().join(format!("console-builtin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lists = console_lists(&dir);
        game.server_lists = Some(lists.clone());
        // A line that is not the console's own goes to the dispatcher.
        let result = game.native_run_console_command("time query gametime");
        assert!(result.success, "{result:?}");
        assert!(
            result.feedback[0].starts_with("The game time is"),
            "{result:?}"
        );
        assert!(
            !game
                .native_run_console_command("gamerule nosuchrule")
                .success
        );
        // The report commands need the tick loop and are not run from a mod.
        let result = game.native_run_console_command("horizon-report");
        assert!(result.success && !result.feedback.is_empty(), "{result:?}");
        assert!(!lists.lock().unwrap().stop);
        // A dedicated-server-less game has no console of its own: the line is the dispatcher's,
        // which knows no `horizon-report`.
        game.server_lists = None;
        assert!(!game.native_run_console_command("horizon-report").success);
        let _ = std::fs::remove_dir_all(dir);
    });
}

/// The lists a dedicated console holds, kept in `dir`.
fn console_lists(dir: &std::path::Path) -> Arc<Mutex<crate::game::dedicated::Lists>> {
    use horizon_client::server::user_lists::{BanList, IpBanList, OpList, WhiteList};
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

/// What the dedicated console logs for `line`.
fn logged(
    game: &mut crate::game::Game<'_>,
    lists: &Arc<Mutex<crate::game::dedicated::Lists>>,
    line: &str,
) -> Vec<String> {
    crate::game::dedicated::capture_log(|| {
        game.console_builtin(None, lists, line, true);
    })
}

/// A command with a secret usage reaches the console as `run`, and a failed line is never
/// written into the log: not for a usage a mod parsed, not for an alias, and not for a line the
/// dispatcher refuses before the mods (a tab where it wants a space). Another usage of the same
/// root answers to the alias too.
#[test]
#[ignore = "daily"]
fn a_failed_secret_line_is_logged_without_its_text() {
    struct Keys(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Keys {
        fn register_commands(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::RegisterCommandsEvent<'_>,
        ) {
            event.commands.push(
                mod_api::Command::op("key set <k:word>", 4)
                    .secret_input()
                    .alias("k"),
            );
            event.commands.push(mod_api::Command::op("key show", 4));
            event.commands.push(mod_api::Command::op("plain", 4));
        }

        fn run_mod_command(
            &self,
            _: &mut dyn ServerHost,
            event: &mut mod_api::RunModCommandEvent<'_>,
        ) -> mod_api::Flow {
            let text = match event.command.argument("k") {
                Some(mod_api::CommandArgumentValue::String(k)) => k.clone(),
                _ => event.command.literals.join(" "),
            };
            self.0.lock().unwrap().push(text);
            mod_api::Flow::Cancel
        }
    }
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "keys",
        Box::new(Keys(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.build_registries();
            game.register_native_commands();
            let dir = std::env::temp_dir().join(format!("console-secret-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let lists = console_lists(&dir);
            // Lines that run: the mod hears the secret, the log does not.
            for line in ["key set hunter2", "k set hunter3", "k show", "key show"] {
                let lines = logged(game, &lists, line);
                assert!(
                    lines.iter().all(|l| !l.contains("hunter")),
                    "{line}: {lines:?}"
                );
            }
            assert_eq!(
                *heard.lock().unwrap(),
                ["hunter2", "hunter3", "k show", "key show"]
            );
            // Lines that fail: the log holds the notice and nothing typed.
            for line in [
                "key set",
                "key set hunter2 extra",
                "k set hunter4 extra",
                "  key set hunter5 extra",
                "key\tset hunter6",
                "k\tset hunter7 extra",
            ] {
                let lines = logged(game, &lists, line);
                assert_eq!(
                    lines,
                    [format!(
                        "System chat: {}",
                        crate::game::native_server::SECRET_INPUT_FAILED
                    )],
                    "{line:?}"
                );
            }
            // A root with no secret usage still shows the parser's text.
            let lines = logged(game, &lists, "plain extra");
            assert!(lines.iter().any(|l| l.contains("plain")), "{lines:?}");
            let _ = std::fs::remove_dir_all(dir);
        });
    });
}
