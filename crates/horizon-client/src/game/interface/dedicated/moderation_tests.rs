// Included in dedicated/tests.rs to keep test paths unchanged.

#[test]
fn entities_section_is_off_by_default_and_keeps_the_other_settings_keys() {
    use super::{EntitySettings, parse_entities};
    assert_eq!(parse_entities(""), Ok(EntitySettings::default()));
    assert_eq!(
        parse_entities(
            "[entities]\nvillager_lobotomize = true\nvillager_lobotomize_check_interval = 40\n"
        ),
        Ok(EntitySettings {
            villager_lobotomize: true,
            villager_lobotomize_check_interval: 40,
            ..EntitySettings::default()
        })
    );
    assert_eq!(
        parse_entities("[entities]\ndab = true\nmax_collisions = 8\nvillager_lobotomize = true\n"),
        Ok(EntitySettings {
            villager_lobotomize: true,
            ..EntitySettings::default()
        })
    );
    let tuned = parse_entities(
        "[entities]\ndespawn_range_hard = 80\ndespawn_range_soft = 28\n\
         [entities.spawn_limits]\nmonster = 35\nambient = 0\n",
    )
    .unwrap();
    assert_eq!(tuned.despawn_range_hard, Some(80));
    assert_eq!(tuned.despawn_range_soft, Some(28));
    assert_eq!(tuned.spawn_limits.monster, Some(35));
    assert_eq!(tuned.spawn_limits.ambient, Some(0));
    assert_eq!(tuned.spawn_limits.creature, None);

    for bad in [
        "[entities]\nvillager_lobotomize_check_interval = 0\n",
        "[entities.spawn_limits]\nunknown_category = 5\n",
        "[entities.spawn_limits]\nmonster = 10001\n",
        "[entities]\ndespawn_range_hard = 80\ndespawn_range_soft = 80\n",
        "[entities]\ndespawn_range_hard = 0\n",
    ] {
        assert!(parse_entities(bad).is_err(), "expected error for:\n{bad}");
    }
}

#[test]
fn rolling_restart_accepts_the_loader_property_until_the_supervisor_upgrades() {
    let compatibility = "[properties]\ndisable_vanilla_chunk_loaders = true\n[exploits]\ndisable_rail_duplication = true\n";
    let settings = super::parse_exploits(compatibility).unwrap();
    assert!(settings.disable_vanilla_chunk_loaders && settings.disable_rail_duplication);
    let explicit = format!("{compatibility}disable_vanilla_chunk_loaders = false\n");
    assert!(
        !super::parse_exploits(&explicit)
            .unwrap()
            .disable_vanilla_chunk_loaders
    );
}

#[test]
fn exploits_section_defaults_to_vanilla_and_refuses_unknown_keys() {
    use super::parse_exploits;
    use horizon_server_files::exploits::Exploits;
    assert_eq!(parse_exploits(""), Ok(Exploits::default()));
    assert_eq!(
        parse_exploits("[exploits]\ndisable_rail_duplication = true\n"),
        Ok(Exploits {
            disable_rail_duplication: true,
            disable_carpet_duplication: false,
            disable_gravity_block_duplication: false,
            disable_tnt_duplication: false,
            disable_vanilla_chunk_loaders: false,
        })
    );
    assert_eq!(
        parse_exploits(
            "[exploits]\ndisable_rail_duplication = true\ndisable_carpet_duplication = true\ndisable_gravity_block_duplication = true\ndisable_tnt_duplication = true\ndisable_vanilla_chunk_loaders = true\n"
        ),
        Ok(Exploits {
            disable_rail_duplication: true,
            disable_carpet_duplication: true,
            disable_gravity_block_duplication: true,
            disable_tnt_duplication: true,
            disable_vanilla_chunk_loaders: true,
        })
    );
    for bad in [
        "[exploits]\ndisable_rail_duplication = \"no\"\n",
        "[exploits]\ndisable_unknown_duplication = true\n",
    ] {
        assert!(parse_exploits(bad).is_err(), "expected error for:\n{bad}");
    }
}

/// A bypass-prefix player is admitted at login and must not be kicked as
/// unlisted; a plain unlisted player is still both refused and kickable.
#[test]
fn a_bypass_player_is_not_kicked_as_unlisted() {
    let dir = std::env::temp_dir().join(format!("horizon-kick-bypass-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let lists = Lists {
        ops: super::OpList::new(dir.join("ops.json")),
        white: super::WhiteList::new(dir.join("whitelist.json")),
        bans: super::BanList::new(dir.join("banned-players.json")),
        ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
        use_whitelist: true,
        enforce_whitelist: true,
        op_level: 4,
        player_idle_timeout: 0,
        stop: false,
        autosave: true,
        whitelist_bypass: vec!["00000000-0000-0000-0000-000000000001".into()],
    };
    let bridge = NameAndId {
        id: 1,
        name: "Bridge".into(),
    };
    let plain = NameAndId {
        id: 2,
        name: "Plain".into(),
    };
    assert!(lists.whitelisted(&bridge), "login admits by bypass");
    assert!(
        lists.listed_for_kick(&bridge),
        "the kick spares the same player"
    );
    assert!(!lists.whitelisted(&plain));
    assert!(!lists.listed_for_kick(&plain));
    let _ = fs::remove_dir_all(&dir);
}

/// The kick itself (not only its predicate): with enforce-whitelist on, a
/// bypass guest stays connected while an unlisted guest is kicked.
#[test]
#[ignore = "daily"]
fn enforce_whitelist_kick_spares_bypass_guests() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let dir =
            std::env::temp_dir().join(format!("horizon-kick-bypass-path-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let lists = super::Lists {
            ops: super::OpList::new(dir.join("ops.json")),
            white: super::WhiteList::new(dir.join("whitelist.json")),
            bans: super::BanList::new(dir.join("banned-players.json")),
            ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: true,
            enforce_whitelist: true,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: vec![horizon_protocol::crypto::uuid_string(12)],
        };
        let lists = std::sync::Arc::new(std::sync::Mutex::new(lists));
        game.kick_unlisted_players(&lists);
        let guests = &game.lan.as_ref().unwrap().hub.guests;
        let bypassed = guests.iter().find(|g| g.uuid == 12).unwrap();
        let plain = guests.iter().find(|g| g.uuid == 13).unwrap();
        assert!(!bypassed.disconnect_pending, "the bypass guest is spared");
        assert!(plain.disconnect_pending, "the unlisted guest is kicked");
        let _ = fs::remove_dir_all(&dir);
    });
}

#[test]
fn whitelist_bypass_file_takes_uuid_prefixes_and_refuses_junk() {
    let ok =
        parse_whitelist_bypass("# Bedrock\n00000000-0000-0000-0009-  # floodgate\n\n").unwrap();
    assert_eq!(ok, vec!["00000000-0000-0000-0009-".to_owned()]);
    assert!(
        parse_whitelist_bypass("0-").is_err(),
        "a short prefix would match nearly everyone"
    );
    assert!(parse_whitelist_bypass("not-a-uuid-at-all").is_err());
}

/// ServerGamePacketListenerImpl.tick: a player idle past `player-idle-timeout` minutes is kicked,
/// unless the End poem is showing (`ServerPlayer.wonGame`), which sends no action.
#[test]
fn a_player_watching_the_end_credits_is_not_kicked_for_idling() {
    use super::idles_out;
    // 5 minutes: 6000 ticks. One more is over the limit.
    assert!(!idles_out(6000, 5, false));
    assert!(idles_out(6001, 5, false));
    assert!(!idles_out(6001, 5, true));
    assert!(!idles_out(1_000_000, 5, true));
    // The credits are over (won_game false again): the same idle time kicks.
    assert!(idles_out(1_000_000, 5, false));
    // 0 or less: no timeout.
    assert!(!idles_out(1_000_000, 0, false));
    assert!(!idles_out(1_000_000, -3, false));
}

/// Vanilla's words, with how far behind the server is in milliseconds and in whole ticks.
#[test]
fn the_overload_warning_reads_as_vanilla_s() {
    let tick = std::time::Duration::from_millis(50);
    assert_eq!(
        overload_warning(std::time::Duration::from_millis(13_027), tick),
        "Can't keep up! Is the server overloaded? Running 13027ms or 260 ticks behind"
    );
}

/// MinecraftServer.tickServer: a tick only counts toward pause-when-empty with no player and
/// no `/tick sprint` running (`ServerTickRateManager.isSprinting`); a sprint on an empty server
/// keeps the count at 0, so it is never paused, and the count starts again after it.
#[test]
fn a_sprint_on_an_empty_server_does_not_count_toward_the_pause() {
    let pause_after = 60 * 20;
    let mut empty_ticks = 0;
    // One server tick: (players, a `/pregen` task, a `/tick sprint`) -> paused.
    let tick = |empty_ticks: &mut i32, players, pregen, sprinting| {
        super::count_empty_tick(empty_ticks, pause_after, players, pregen, sprinting)
    };
    for _ in 0..2000 {
        assert!(!tick(&mut empty_ticks, 0, false, true));
    }
    assert_eq!(empty_ticks, 0);
    // The sprint ended: 1200 empty ticks later the server pauses, not before.
    for n in 1..=pause_after {
        assert_eq!(
            tick(&mut empty_ticks, 0, false, false),
            n == pause_after,
            "tick {n}"
        );
    }
    // A sprint that starts while paused resumes the server at once.
    assert!(!tick(&mut empty_ticks, 0, false, true));
    assert_eq!(empty_ticks, 0);
    // A player, or a `/pregen` task, resets the count too.
    empty_ticks = 5;
    assert!(!tick(&mut empty_ticks, 1, false, false));
    assert_eq!(empty_ticks, 0);
    empty_ticks = 5;
    assert!(!tick(&mut empty_ticks, 0, true, false));
    assert_eq!(empty_ticks, 0);
    // pause-when-empty-seconds=0 never pauses and leaves the count alone.
    empty_ticks = 5;
    assert!(!super::count_empty_tick(
        &mut empty_ticks,
        0,
        0,
        false,
        false
    ));
    assert_eq!(empty_ticks, 5);
}

/// An empty server gives its memory back 5 s after the last player left and again at 30 s,
/// then no more until someone has been on again (the loop then starts from None).
#[test]
fn an_empty_server_gives_memory_back_twice() {
    let left = Instant::now();
    let at = |s: u64| left + Duration::from_secs(s);
    let due = |given_back, s| super::give_back_due(Some(left), given_back, at(s));
    assert!(!due(0, 4));
    assert!(due(0, 5));
    assert!(!due(1, 29));
    assert!(due(1, 30));
    assert!(!due(2, 3600));
    assert!(!super::give_back_due(None, 0, at(3600)));
}

/// A `/pregen` task on an empty server: no pass runs under it, however long it takes, and both
/// run once it is over.
#[test]
fn a_pregeneration_puts_off_giving_memory_back() {
    let start = Instant::now();
    let (mut since, mut given_back) = (None, 0);
    let mut due = |busy, s| {
        let now = start + Duration::from_secs(s);
        let due = super::empty_pass_due(&mut since, &mut given_back, busy, now);
        given_back += usize::from(due);
        due
    };
    assert!(!due(false, 0));
    assert!(due(false, 5));
    for s in 6..600 {
        assert!(!due(true, s), "second {s}");
    }
    assert!(!due(false, 600));
    assert!(due(false, 605));
    assert!(due(false, 630));
    assert!(!due(false, 4000));
}

/// A `panic!("literal")` carries a `&str`, a formatted one a `String`; anything else is
/// named as unknown, so the crash line is never empty.
#[test]
fn a_panic_payload_is_read_as_text() {
    let literal = std::panic::catch_unwind(|| panic!("a literal")).unwrap_err();
    assert_eq!(panic_message(literal.as_ref()), "a literal");
    let n = 3;
    let formatted = std::panic::catch_unwind(|| panic!("tick {n}")).unwrap_err();
    assert_eq!(panic_message(formatted.as_ref()), "tick 3");
    let other = std::panic::catch_unwind(|| std::panic::panic_any(7_u8)).unwrap_err();
    assert_eq!(panic_message(other.as_ref()), "unknown panic");
}

const LOGIN: &str = "Player[/127.0.0.1:0] logged in with entity id 2 at (0.5, 115.0, 0.5)";
const WARNING: &str = "Authentication warning";
const READY: &str = "horizon-console-log-ready\n";
const CHILD_HOME: &str = "HORIZON_TEST_CONSOLE_LOG_HOME";

fn assert_log_lines(text: &str) {
    let expected = [
        format!("] [Server thread/INFO]: {LOGIN}"),
        format!("] [User Authenticator #1/WARN]: {WARNING}"),
    ];
    assert_eq!(text.lines().count(), expected.len());
    for (line, suffix) in text.lines().zip(expected) {
        assert!(line.starts_with('['));
        assert!(chrono::NaiveTime::parse_from_str(&line[1..9], "%H:%M:%S").is_ok());
        assert_eq!(&line[9..], suffix);
    }
}

#[test]
#[ignore = "daily"]
fn console_logging_survives_closed_stdout() {
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        horizon_client::logging::init(std::path::Path::new(&home), "Server thread");
        // Let the parent close the real stdout pipe only after libtest's startup output.
        io::stdout().write_all(READY.as_bytes()).unwrap();
        io::stdout().flush().unwrap();
        io::stdin().read_exact(&mut [0]).unwrap();
        std::thread::Builder::new()
            .name("Server thread".into())
            .spawn(|| {
                let captured = capture_log(|| {
                    log("INFO", LOGIN);
                    log_from("User Authenticator #1", "WARN", WARNING);
                });
                assert_eq!(captured, [LOGIN, WARNING]);
                horizon_client::logging::flush();
            })
            .unwrap()
            .join()
            .unwrap();
        // Libtest's final status also writes to stdout; only the game logger is under test.
        std::process::exit(0);
    }

    for closed_stdout in [false, true] {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!(
            "horizon-console-log-test-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir(&home).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "game::dedicated::tests::console_logging_survives_closed_stdout",
                "--nocapture",
            ])
            .env(CHILD_HOME, &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        loop {
            let mut line = String::new();
            assert!(
                stdout.read_line(&mut line).unwrap() > 0,
                "child was not ready"
            );
            if line.ends_with(READY) {
                break;
            }
        }
        if closed_stdout {
            drop(stdout); // No reader remains: the next console write gets EPIPE.
        } else {
            child.stdout = Some(stdout.into_inner());
        }
        child.stdin.take().unwrap().write_all(&[1]).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "closed_stdout={closed_stdout}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if !closed_stdout {
            assert_log_lines(std::str::from_utf8(&output.stdout).unwrap());
        }
        assert_log_lines(&fs::read_to_string(home.join("logs/latest.log")).unwrap());
        fs::remove_dir_all(home).unwrap();
    }
}

/// One stop signal ends a dedicated server's search for its world spawn, though the terrain
/// never comes (this fixture streams none), and leaves no spawn. In a process of its own: the
/// signals are counted for the whole process, and a second one ends it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
#[ignore = "daily"]
fn a_stop_signal_ends_the_search_for_the_world_spawn() {
    const CHILD: &str = "HORIZON_TEST_SPAWN_STOP_CHILD";
    const RETURNED: &str = "the search ended";
    if std::env::var_os(CHILD).is_some() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.execution_role =
                crate::game::execution_role::ExecutionRole::DedicatedServer;
            game.level.spawn = None;
            game.level.world_spawn = None;
            horizon_threads::catch_stop_signals();
            let asked = std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                let sent = Command::new("kill")
                    .args(["-TERM", &std::process::id().to_string()])
                    .status()
                    .unwrap();
                assert!(sent.success());
            });
            game.settle_spawn().unwrap();
            assert_eq!(horizon_threads::stop_requests(), 1, "it ended on its own");
            asked.join().unwrap();
            assert_eq!((game.level.spawn, game.level.world_spawn), (None, None));
            println!("{RETURNED}");
        });
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            "game::dedicated::tests::a_stop_signal_ends_the_search_for_the_world_spawn",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the signal did not end the search");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains(RETURNED),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `BanPlayerCommands.banPlayers` skips a player who `isBanned`, and `BanIpCommands.banIp` refuses an
/// address that is: the console's `/ban` and `/ban-ip` of one banned already change nothing (the first
/// reason stays, and the console hears "Nothing changed"), whatever reason they give.
#[test]
fn the_console_does_not_ban_again_who_is_banned_already() {
    let dir = std::env::temp_dir().join(format!("horizon-console-ban-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut lists = Lists {
        ops: super::OpList::new(dir.join("ops.json")),
        white: super::WhiteList::new(dir.join("whitelist.json")),
        bans: BanList::new(dir.join("banned-players.json")),
        ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
        use_whitelist: false,
        enforce_whitelist: false,
        op_level: 4,
        player_idle_timeout: 0,
        stop: false,
        autosave: true,
        whitelist_bypass: Vec::new(),
    };
    let alpha = NameAndId {
        id: 0x5ca1ab1e,
        name: "Alpha".into(),
    };
    assert!(lists.ban(&alpha, "Server", Some("cheating".into())));
    assert!(!lists.ban(&alpha, "Server", Some("again".into())));
    assert!(!lists.ban(&alpha, "Server", None));
    let reason = lists.bans.get(&alpha).and_then(|b| b.reason.clone());
    assert_eq!(reason.as_deref(), Some("cheating"));
    assert!(lists.ban_ip("1.2.3.4", Some("spam".into())));
    assert!(!lists.ban_ip("1.2.3.4", Some("more spam".into())));
    let reason = lists
        .ip_bans
        .get(&"1.2.3.4".to_owned())
        .and_then(|b| b.reason.clone());
    assert_eq!(reason.as_deref(), Some("spam"));
    let _ = fs::remove_dir_all(&dir);
}

/// The warning follows the legacy file, not the mods installed: an installed `punishments`
/// that hasn't imported it yet (the mod moves the file once it has) still leaves players
/// unmuted, and a file with no active mute left needs nothing.
#[test]
fn old_mutes_are_reported_while_the_file_holds_active_ones_whatever_is_installed() {
    let dir = std::env::temp_dir().join(format!("horizon-mutes-left-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mutes = dir.join("chat-filter-mutes.json");
    let bans = BanList::new(dir.join("banned-players.json"));
    let now = horizon_server_files::duration::now_millis();
    let punishments = |id: &str| id == "punishments";
    let nothing = |_: &str| false;
    fs::write(
        &mutes,
        r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000007","name":"Ann","until":null},
                     {"uuid":"00000000-0000-0000-0000-000000000008","name":"Bo","until":1}]}"#,
    )
    .unwrap();
    for installed in [&punishments as &dyn Fn(&str) -> bool, &nothing] {
        let warning = removed_moderation_warning(&mutes, &bans, now, installed).expect("warned");
        assert!(warning.contains("chat-filter-mutes.json"), "{warning}");
    }
    fs::write(
        &mutes,
        r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000008","name":"Bo","until":1}]}"#,
    )
    .unwrap();
    assert_eq!(
        removed_moderation_warning(&mutes, &bans, now, nothing),
        None
    );
    // No file (moved away by the mod, or never written): nothing to say.
    assert_eq!(
        removed_moderation_warning(&dir.join("absent.json"), &bans, now, nothing),
        None
    );
    fs::remove_dir_all(dir).unwrap();
}

/// An old mutes file the server can't read is reported, with the error: only a missing file
/// means there are no old mutes.
#[test]
fn an_old_mutes_file_that_cant_be_read_is_reported() {
    let dir = std::env::temp_dir().join(format!("horizon-mutes-unread-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // A folder where the file should be: reading it fails, and not with `NotFound`.
    let mutes = dir.join("chat-filter-mutes.json");
    fs::create_dir_all(&mutes).unwrap();
    let bans = BanList::new(dir.join("banned-players.json"));
    let now = horizon_server_files::duration::now_millis();
    let warning = removed_moderation_warning(&mutes, &bans, now, |_: &str| false)
        .expect("an unreadable file warns");
    assert!(warning.contains("can't read ("), "{warning}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn old_mutes_and_temporary_bans_are_reported_until_punishments_is_installed() {
    let dir = std::env::temp_dir().join(format!("horizon-moved-bans-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mutes = dir.join("chat-filter-mutes.json");
    let mut bans = BanList::new(dir.join("banned-players.json"));
    let now = 1_800_000_000_000;
    let mut ban = |id: u128, by: &str, expires: Option<i64>| {
        let user = NameAndId {
            id,
            name: format!("p{id}"),
        };
        bans.add(BanEntry::new(user, Some(by.into()), expires, None));
    };
    // Neither a permanent ban nor an ended one is old data.
    ban(1, "Alex", None);
    ban(2, "Alex", Some(now - 1));
    let installed = |id: &str| id == "chat_guard";
    assert_eq!(
        removed_moderation_warning(&mutes, &bans, now, installed),
        None
    );

    fs::write(
        &mutes,
        r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000007","name":"Ann","until":null}]}"#,
    )
    .unwrap();
    let warning = removed_moderation_warning(&mutes, &bans, now, installed).unwrap();
    assert!(warning.contains("punishments"), "{warning}");
    assert!(warning.contains("chat-filter-mutes.json"), "{warning}");
    assert!(warning.contains(". Left in place for it: "), "{warning}");
    assert!(!warning.contains("temporary ban"), "{warning}");

    bans.add(BanEntry::new(
        NameAndId {
            id: 4,
            name: "p4".into(),
        },
        Some("Server".into()),
        Some(now + 60_000),
        None,
    ));
    let warning = removed_moderation_warning(&mutes, &bans, now, installed).unwrap();
    assert!(warning.contains("1 temporary ban(s)"), "{warning}");
    // With the mod the bans are its own to read; the mutes it hasn't imported are still told.
    let installed = |id: &str| id == "punishments";
    let warning = removed_moderation_warning(&mutes, &bans, now, installed).unwrap();
    assert!(!warning.contains("temporary ban"), "{warning}");
    // The data stays for the mod to import.
    assert!(mutes.exists());
    fs::remove_dir_all(dir).unwrap();
}

/// Every temporary ban still running is told, whoever its free-form source names: a ban naming
/// an installed mod may be the old `/tempban`'s all the same.
#[test]
fn every_running_temporary_ban_is_told_whatever_its_source_names() {
    let dir = std::env::temp_dir().join(format!("horizon-any-source-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut bans = BanList::new(dir.join("banned-players.json"));
    let now = 1_800_000_000_000;
    bans.add(BanEntry::new(
        NameAndId {
            id: 5,
            name: "p5".into(),
        },
        Some("chat_guard".into()),
        Some(now + 60_000),
        None,
    ));
    let installed = |id: &str| id == "chat_guard";
    let warning =
        removed_moderation_warning(&dir.join("chat-filter-mutes.json"), &bans, now, installed)
            .expect("warned");
    assert!(warning.contains("1 temporary ban(s)"), "{warning}");
    // Such a ban may be another mod's: the advice is for the old `/tempban`'s.
    assert!(
        warning.contains("if these came from the old /tempban, install the punishments"),
        "{warning}"
    );
    fs::remove_dir_all(dir).unwrap();
}

/// A temporary ban the old `/tempban` wrote (a vanilla entry with `expires`) holds after a
/// restart, read back from `banned-players.json` with no mod, and one whose end has passed
/// doesn't.
#[test]
fn a_legacy_temporary_ban_holds_after_a_restart_and_then_ends() {
    use horizon_server_files::user_lists::format_date;
    let dir = std::env::temp_dir().join(format!("horizon-legacy-tempban-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // The file keeps whole seconds; an hour either side of now leaves the clock no say.
    let now = now_millis() / 1000 * 1000;
    let entry = |id: u8, name: &str, end: i64| {
        format!(
            r#"{{"uuid":"00000000-0000-0000-0000-00000000000{id}","name":"{name}","created":"{}","source":"Op","expires":"{}","reason":"griefing"}}"#,
            format_date(now - 7_200_000),
            format_date(end)
        )
    };
    fs::write(
        dir.join("banned-players.json"),
        format!(
            "[{},{}]",
            entry(1, "Steve", now + 3_600_000),
            entry(2, "Alex", now - 3_600_000)
        ),
    )
    .unwrap();
    // The restart: a fresh list loads the file.
    let mut lists = Lists {
        ops: super::OpList::new(dir.join("ops.json")),
        white: super::WhiteList::new(dir.join("whitelist.json")),
        bans: BanList::new(dir.join("banned-players.json")),
        ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
        use_whitelist: false,
        enforce_whitelist: false,
        op_level: 4,
        player_idle_timeout: 0,
        stop: false,
        autosave: true,
        whitelist_bypass: Vec::new(),
    };
    lists.bans.load().unwrap();
    let address: std::net::SocketAddr = "127.0.0.1:25565".parse().unwrap();
    let steve = NameAndId {
        id: 1,
        name: "Steve".into(),
    };
    assert!(
        lists.can_login(address, &steve).is_some(),
        "held after the restart"
    );
    let alex = NameAndId {
        id: 2,
        name: "Alex".into(),
    };
    assert!(lists.can_login(address, &alex).is_none(), "ended on time");
    fs::remove_dir_all(dir).unwrap();
}

/// A temporary ban (a mod's `player_ban_until`) keeps the player out and says when it ends;
/// once it has ended, or after `/pardon`, they come in.
#[test]
fn a_temporarily_banned_player_is_refused_with_the_end_until_it_has_passed() {
    let dir = std::env::temp_dir().join(format!("horizon-can-login-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut lists = Lists {
        ops: super::OpList::new(dir.join("ops.json")),
        white: super::WhiteList::new(dir.join("whitelist.json")),
        bans: BanList::new(dir.join("banned-players.json")),
        ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
        use_whitelist: false,
        enforce_whitelist: false,
        op_level: 4,
        player_idle_timeout: 0,
        stop: false,
        autosave: true,
        whitelist_bypass: Vec::new(),
    };
    // Every translation key and string in a message, in the order they come.
    fn words(tag: &super::Tag, out: &mut Vec<String>) {
        match tag {
            super::Tag::String(s) => out.push(s.to_string_lossy()),
            super::Tag::List(items) => items.iter().for_each(|t| words(t, out)),
            super::Tag::Compound(_) => {
                for key in ["translate", "with", "extra"] {
                    if let Some(t) = tag.get(key) {
                        words(t, out);
                    }
                }
            }
            _ => {}
        }
    }
    let message = |tag: Option<super::Tag>| {
        let mut out = Vec::new();
        words(&tag.expect("a refusal"), &mut out);
        out.join(" | ")
    };
    let address: std::net::SocketAddr = "127.0.0.1:25565".parse().unwrap();
    let user = |id: u128, name: &str| NameAndId {
        id,
        name: name.into(),
    };
    let ban = |user: &NameAndId, expires: Option<i64>| {
        BanEntry::new(
            user.clone(),
            Some("Op".into()),
            expires,
            Some("griefing".into()),
        )
    };
    let (steve, alex, dee) = (user(1, "Steve"), user(2, "Alex"), user(3, "Dee"));
    // Free until banned.
    assert!(lists.can_login(address, &steve).is_none());
    // A ban for an hour: refused, with the reason and when it ends.
    lists.bans.add(ban(&steve, Some(now_millis() + 3_600_000)));
    let refused = message(lists.can_login(address, &steve));
    assert!(
        refused.contains("multiplayer.disconnect.banned.reason"),
        "{refused}"
    );
    assert!(
        refused.contains("multiplayer.disconnect.banned.expiration"),
        "{refused}"
    );
    assert!(refused.contains("griefing"), "{refused}");
    // A permanent ban is refused with no end.
    lists.bans.add(ban(&alex, None));
    let refused = message(lists.can_login(address, &alex));
    assert!(!refused.contains("expiration"), "{refused}");
    // A ban that has ended lets the player in, and the list drops it.
    lists.bans.add(ban(&dee, Some(now_millis() - 1_000)));
    assert!(lists.can_login(address, &dee).is_none());
    assert!(!lists.bans.contains(&dee));
    // `/pardon` lifts the hour's ban.
    assert!(lists.bans.remove(&steve));
    assert!(lists.can_login(address, &steve).is_none());
    fs::remove_dir_all(dir).unwrap();
}

/// The login check asks every spelling of the address: an ended entry in one doesn't hide a
/// ban for good in another.
#[test]
fn an_ended_spelling_of_an_address_still_refuses_its_login() {
    for (ended, forever) in [
        ("::ffff:203.0.113.7", "203.0.113.7"),
        ("0:0:0:0:0:0:0:1", "::1"),
    ] {
        let dir = std::env::temp_dir().join(format!("horizon-ip-spellings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut lists = Lists {
            ops: super::OpList::new(dir.join("ops.json")),
            white: super::WhiteList::new(dir.join("whitelist.json")),
            bans: BanList::new(dir.join("banned-players.json")),
            ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        };
        let ip_ban = |address: &str, expires: Option<i64>| {
            BanEntry::new(address.to_owned(), None, expires, None)
        };
        lists
            .ip_bans
            .add(ip_ban(ended, Some(now_millis() - 60_000)));
        lists.ip_bans.add(ip_ban(forever, None));
        let eve = NameAndId {
            id: 5,
            name: "Eve".into(),
        };
        let address = std::net::SocketAddr::new(ended.parse().unwrap(), 25565);
        assert!(
            lists.can_login(address, &eve).is_some(),
            "{ended} / {forever}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
