use super::content::pack_play_command;
use super::*;

#[test]
fn direct_pack_plays_inherit_the_launchers_no_ai_choice() {
    const CHILD: &str = "HORIZON_TEST_PACK_NO_AI";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--include-ignored",
                "--exact",
                "cli::tests::direct_pack_plays_inherit_the_launchers_no_ai_choice",
            ])
            .current_dir(folder)
            .env(CHILD, folder)
            .env("HORIZON_HOME", folder.join("game"))
            .env("HORIZON_LAUNCHER_HOME", folder.join("launcher"))
            .env(
                "HORIZON_LAUNCHER_LOCATION_FILE",
                folder.join("location.json"),
            )
            .env("XDG_DATA_HOME", folder.join("data"))
            .env("XDG_CONFIG_HOME", folder.join("config"))
            .env("HORIZON_LAUNCHER_TRASH", folder.join("trash"))
            .env("HORIZON_LAUNCHER_CLIPBOARD", folder.join("clipboard"))
            .env("HORIZON_LAUNCHER_DESKTOP", folder.join("desktop"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_NO_AUDIO", "1");
        assert!(child.status().unwrap().success());
        return;
    };
    let root = PathBuf::from(root);

    use horizon_launcher::{browser::horizon::pack as registry_pack, modpacks};
    use std::{ffi::OsStr, fs};
    let put = |path: &Path, text: &str| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let game = backend::game_home();
    assert_eq!(game, root.join("game"));
    assert_eq!(backend::data_dir(), root.join("launcher"));
    const PIN: &str = "nightly-2026-11-21-aaaaaaa";
    const NEWER: &str = "nightly-2026-11-22-bbbbbbb";
    for tag in [PIN, NEWER] {
        let dir = backend::version_dir(tag);
        put(&dir.join(".installed"), "");
        // A stand-in for the command's game program. Never executed.
        put(
            &dir.join(format!("horizon-client{}", std::env::consts::EXE_SUFFIX)),
            "",
        );
    }
    let settings = backend::Settings {
        game_args: "--creative".into(),
        ..Default::default()
    };
    settings.save().unwrap();
    let port = modpacks::ports_dir().join("family");
    let registry = registry_pack::packs_dir().join("quiet");
    let java_pack = horizon_port_pack::import::Pack {
        name: "Family".into(),
        ..Default::default()
    };
    put(
        &port.join("pack.json"),
        &serde_json::to_string(&java_pack).unwrap(),
    );
    // A data-pack-only port is playable, without any native mods.
    put(
        &port.join("home/new-world-datapacks/fixture/pack.mcmeta"),
        r#"{"pack":{"description":"A fixture","pack_format":1}}"#,
    );
    put(
        &registry.join("pack.json"),
        r#"{"id":"quiet","name":"Quiet","version":"1.0","sha256":"00","mods":[]}"#,
    );
    put(&game.join("telemetry/consent.json"), r#"{"version":1}"#);
    backend::set_no_ai(true).unwrap();

    for (work, slug, id) in [
        (&port, "family", "port:family"),
        (&registry, "quiet", "pack:quiet"),
    ] {
        let home = work.join("home");
        let file = home.join(horizon_platform::no_ai::FILE);
        instances::use_version_for(id, PIN).unwrap();
        instances::edit_id(id, |meta| meta.launch.wrapper = "fixture-wrapper".into()).unwrap();

        let seed = || {
            put(&file, "agentControl:true\nnoAi:false\n");
            put(&home.join("telemetry/consent.json"), r#"{"version":0}"#);
        };
        let check = |cmd: &Command| {
            assert_eq!(cmd.get_current_dir(), Some(home.as_path()));
            assert!(cmd
                .get_envs()
                .any(|(key, value)| key == "HORIZON_HOME" && value == Some(home.as_os_str())));
            assert!(horizon_platform::no_ai::is_on(&home));
            assert!(fs::read_to_string(&file)
                .unwrap()
                .contains("agentControl:true"));
            assert_eq!(
                fs::read_to_string(home.join("telemetry/consent.json")).unwrap(),
                r#"{"version":1}"#
            );
        };
        // Both the pack's own Play button and the ordinary instance Play use
        // the actual GUI profile, keeping its pin, quick-play args and vars.
        for pack in [Some(work.clone()), None] {
            seed();
            let mut found = backend::PlayFound::default();
            let ready = crate::developer_play::command(
                crate::developer_play::Plan {
                    tag: PIN.into(),
                    instance_id: Some(id.into()),
                    pack,
                    joining: None,
                    quick_play: Some(("--world", "Fixture world".into())),
                },
                Ok(Some(account::GameSession::default())),
                &mut found,
            )
            .unwrap();
            assert_eq!(ready.run.as_deref(), Some(id));
            assert_eq!(ready.launch.wrapper, "fixture-wrapper");
            let mut cmd = ready.cmd;
            (ready.profile)(&mut cmd).unwrap();
            check(&cmd);
            assert!(cmd
                .get_envs()
                .any(|(key, value)| key == "INST_ID" && value == Some(OsStr::new(id))));
            let args: Vec<_> = cmd.get_args().collect();
            assert!(args.ends_with(&[
                OsStr::new("--world"),
                OsStr::new("Fixture world"),
                OsStr::new("--creative")
            ]));
        }
        // The direct CLI pack play also applies the real profile. Only the
        // client/account gate is replaced by a stand-in command; no game starts.
        for (version, expected) in [(None, PIN), (Some(NEWER), NEWER)] {
            seed();
            let (cmd, recheck) = pack_play_command(slug, version, |tag| {
                assert_eq!(tag, expected);
                let mut cmd = Command::new("fixture-game");
                cmd.arg("--account-fixture");
                Ok((cmd, Some("fixture-recheck".into())))
            })
            .unwrap();
            check(&cmd);
            assert_eq!(recheck.as_deref(), Some("fixture-recheck"));
            assert_eq!(cmd.get_args().next(), Some(OsStr::new("--account-fixture")));
        }
        assert!(backend::no_ai());
    }
}

#[test]
fn export_help_discloses_saved_server_addresses() {
    for flag in ["-h", "--help"] {
        let help = Cli::try_parse_from(["horizon-launcher", "instance", "export", flag])
            .err()
            .expect("the help flag should display help");
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        let text = help.to_string();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            text.contains("Multiplayer server list, including its addresses"),
            "{flag} omitted the export disclosure: {text}"
        );
    }
}

/// The `docs/hosting.md` headless sequence (section 2) must keep parsing: a renamed
/// subcommand or flag there breaks a host following the guide, so it fails here first.
#[test]
fn documented_headless_hosting_commands_parse() {
    let commands: &[&[&str]] = &[
        &["horizon-launcher", "install", "latest"],
        &["horizon-launcher", "account", "sign-in"],
        &["horizon-launcher", "prepare", "--download"],
        &["horizon-launcher", "servers", "set-up"],
        &[
            "horizon-launcher",
            "servers",
            "create",
            "--name",
            "My server",
            "--player",
            "Alex",
            "--accept-eula",
        ],
        &[
            "horizon-launcher",
            "servers",
            "run",
            "My server",
            "--",
            "start",
        ],
    ];
    for args in commands {
        Cli::try_parse_from(args.iter().copied()).unwrap_or_else(|e| {
            panic!("documented command {args:?} no longer parses (docs/hosting.md section 2): {e}")
        });
    }
}

#[test]
fn attached_preserves_real_process_codes_and_unix_signals() {
    let mut codes = vec![0, 37];
    #[cfg(unix)]
    codes.push(143);
    #[cfg(windows)]
    codes.push(0xFEDC_BA98u32 as i32);
    for code in codes {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--include-ignored",
                "--exact",
                "cli::tests::attached_status_actor",
                "--nocapture",
            ])
            .env("HORIZON_CLI_STATUS_ROLE", "wrapper")
            .env("HORIZON_CLI_STATUS_CODE", code.to_string())
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_NO_AUDIO", "1")
            .current_dir(root.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit());
        for (key, folder) in [
            ("HORIZON_HOME", "logs"),
            ("HORIZON_LAUNCHER_HOME", "launcher"),
            ("XDG_DATA_HOME", "xdg-data"),
            ("XDG_CONFIG_HOME", "xdg-config"),
            ("HORIZON_LAUNCHER_TRASH", "trash"),
            ("HORIZON_LAUNCHER_CLIPBOARD", "clipboard"),
            ("HORIZON_LAUNCHER_DESKTOP", "desktop"),
        ] {
            command.env(key, root.path().join(folder));
        }
        assert_eq!(command.status().unwrap().code(), Some(code));
    }
}

#[test]
fn attached_status_actor() {
    let Ok(role) = std::env::var("HORIZON_CLI_STATUS_ROLE") else {
        return;
    };
    let code: i32 = std::env::var("HORIZON_CLI_STATUS_CODE")
        .unwrap()
        .parse()
        .unwrap();
    if role == "child" {
        assert!(std::env::var_os(horizon_platform::mod_package::holder::ENV).is_none());
        assert!(std::env::var_os(horizon_platform::mod_package::holder::ENTRY).is_none());
        use std::io::IsTerminal;
        let shape = format!(
            "{}:{}:{}",
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal()
        );
        assert_eq!(shape, std::env::var("HORIZON_CLI_STDIO_SHAPE").unwrap());
        #[cfg(unix)]
        if code == 143 {
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_DFL);
                libc::raise(libc::SIGTERM);
            }
            panic!("SIGTERM did not terminate the actor");
        }
        std::process::exit(code);
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--include-ignored",
            "--exact",
            "cli::tests::attached_status_actor",
            "--nocapture",
        ])
        .env("HORIZON_CLI_STATUS_ROLE", "child");
    command.env(
        "HORIZON_CLI_STDIO_SHAPE",
        format!(
            "{}:{}:{}",
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal()
        ),
    );
    assert_eq!(attached(command).unwrap(), code);
    std::process::exit(code);
}

#[test]
fn completions_cover_each_shell_and_nested_commands() {
    for shell in [
        clap_complete::Shell::Bash,
        clap_complete::Shell::Zsh,
        clap_complete::Shell::Fish,
        clap_complete::Shell::Elvish,
        clap_complete::Shell::PowerShell,
    ] {
        let shell_name = shell.to_string();
        let args = ["horizon-launcher", "completions", shell_name.as_str()].map(str::to_owned);
        let cli = Cli::try_parse_from(args).unwrap();
        assert!(matches!(cli.command, Some(Cmd::Completions { .. })));
        let mut output = Vec::new();
        clap_complete::generate(shell, &mut command(), "horizon-launcher", &mut output);
        let script = String::from_utf8(output).unwrap();
        assert!(script.contains("horizon-launcher"));
        assert!(script.contains("versions"));
        assert!(script.contains("multiplayer"));
    }
    assert!(Cli::try_parse_from(["horizon-launcher", "completions"]).is_err());
    assert!(Cli::try_parse_from(["horizon-launcher", "completions", "unknown"]).is_err());
}

#[test]
fn settings_accepts_german_and_chinese() {
    use crate::i18n::Language;
    let mut settings = backend::Settings::default();
    for (code, language) in [("de", Language::German), ("zh", Language::Chinese)] {
        set_setting(&mut settings, "language", code).unwrap();
        assert_eq!(settings.language, Some(language));
    }
    assert_eq!(
        set_setting(&mut settings, "language", "xx").unwrap_err(),
        "xx: say system or a language code such as en, fr or de"
    );
    set_setting(&mut settings, "language", "system").unwrap();
    assert_eq!(settings.language, None);
}

#[test]
fn settings_trim_the_value_before_storing_it() {
    // A whitespace-only proxy clears the setting, as the GUI stores it.
    let mut settings = backend::Settings {
        proxy: Some("http://127.0.0.1:8080".into()),
        ..backend::Settings::default()
    };
    set_setting(&mut settings, "proxy", "   ").unwrap();
    assert_eq!(settings.proxy, None);
    set_setting(&mut settings, "proxy", "  http://127.0.0.1:8080  ").unwrap();
    assert_eq!(settings.proxy.as_deref(), Some("http://127.0.0.1:8080"));
    // Folder settings trim; whitespace clears; padded default resets.
    set_setting(&mut settings, "minecraft-dir", "  /somewhere  ").unwrap();
    assert_eq!(
        settings.minecraft_dir.as_deref(),
        Some(std::path::Path::new("/somewhere"))
    );
    set_setting(&mut settings, "minecraft-dir", "   ").unwrap();
    assert_eq!(settings.minecraft_dir, None);
    set_setting(&mut settings, "server-dir", "/servers").unwrap();
    assert_eq!(
        settings.server_dir.as_deref(),
        Some(std::path::Path::new("/servers"))
    );
    set_setting(&mut settings, "server-dir", "  default  ").unwrap();
    assert_eq!(settings.server_dir, None);
    // Padded numbers and on/off parse like their trimmed forms.
    set_setting(&mut settings, "keep-versions", " 10 ").unwrap();
    assert_eq!(settings.keep_versions, Some(10));
    set_setting(&mut settings, "cache-limit-gib", " 25 ").unwrap();
    assert_eq!(settings.cache_limit_gib, Some(25));
    set_setting(&mut settings, "install-new-versions", " on ").unwrap();
    assert_eq!(settings.install_new_versions, Some(true));
}

fn run_play_case(test: &str, marker: &str) {
    let root = tempfile::tempdir().unwrap();
    assert!(Command::new(std::env::current_exe().unwrap())
        .args(["--include-ignored", "--exact", test])
        .env(marker, "1")
        .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
        .env("HORIZON_HOME", root.path().join("game"))
        .env(
            "HORIZON_LAUNCHER_LOCATION_FILE",
            root.path().join("location.json")
        )
        .status()
        .unwrap()
        .success());
}

#[test]
fn play_refuses_unreadable_instance_metadata_after_migration() {
    if std::env::var_os("HORIZON_TEST_PLAY_STORE").is_none() {
        run_play_case(
            "cli::tests::play_refuses_unreadable_instance_metadata_after_migration",
            "HORIZON_TEST_PLAY_STORE",
        );
        return;
    }
    backend::Settings {
        instance_versions_migrated: true,
        ..backend::Settings::default()
    }
    .save()
    .unwrap();
    let data = backend::data_dir();
    let store = data.join("instances.json");
    let old = "nightly-2026-11-21-aaaaaaa";
    let new = "nightly-2026-11-22-bbbbbbb";
    for tag in [old, new] {
        let version = backend::version_dir(tag);
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(version.join(".installed"), "").unwrap();
    }
    instances::pin_installed_version(instances::DEFAULT, Some(old)).unwrap();
    let saved = std::fs::read(&store).unwrap();
    assert_eq!(
        instances::for_launch_id(instances::DEFAULT)
            .unwrap()
            .resolve_version(None)
            .unwrap(),
        old
    );
    std::fs::write(&store, b"{broken").unwrap();
    // Channel conversion must check the store even after the global migration.
    assert!(instances::absorb_held_selection()
        .unwrap_err()
        .contains("instances.json"));
    for argv in [
        vec!["horizon-launcher", "play"],
        vec!["horizon-launcher", "play", "--instance", "Horizon"],
    ] {
        let command = Cli::try_parse_from(argv).unwrap().command.unwrap();
        assert!(execute(command, false)
            .unwrap_err()
            .contains("instances.json"));
    }
    assert!(instances::for_launch_id(instances::DEFAULT)
        .unwrap_err()
        .contains("instances.json"));
    std::fs::write(&store, saved).unwrap();
    assert_eq!(
        instances::for_launch(None)
            .unwrap()
            .resolve_version(None)
            .unwrap(),
        old
    );
}

#[test]
fn plain_play_refuses_a_saved_pack_that_is_no_longer_discoverable() {
    if std::env::var_os("HORIZON_TEST_PLAY_SELECTED_PACK").is_none() {
        run_play_case(
            "cli::tests::plain_play_refuses_a_saved_pack_that_is_no_longer_discoverable",
            "HORIZON_TEST_PLAY_SELECTED_PACK",
        );
        return;
    }
    let game = backend::game_home();
    let pack = game.join("horizon-packs/quiet");
    let manifest = pack.join("pack.json");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(
        &manifest,
        r#"{"id":"quiet","name":"Quiet","version":"1.0","sha256":"00","mods":[]}"#,
    )
    .unwrap();
    for home in [game, pack.join("home")] {
        let world = home.join("saves/Family");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"same name in both homes").unwrap();
    }
    let id = "pack:quiet";
    backend::Settings {
        instance: Some(id.into()),
        instance_versions_migrated: true,
        ..backend::Settings::default()
    }
    .save()
    .unwrap();
    assert_eq!(instances::for_launch(None).unwrap().id, id);
    std::fs::write(manifest, b"{broken").unwrap();
    let command = Cli::try_parse_from(["horizon-launcher", "play", "--world", "Family"])
        .unwrap()
        .command
        .unwrap();
    assert!(execute(command, false).unwrap_err().contains(id));
}

#[test]
fn account_refresh_is_available_without_a_session_export() {
    for extra in [None, Some("--json")] {
        let parse = |action| {
            Cli::try_parse_from(
                ["horizon-launcher", "account", action, "Alex"]
                    .into_iter()
                    .chain(extra),
            )
        };
        assert!(parse("session").is_err());
        let cli = parse("refresh").unwrap();
        assert_eq!(cli.json, extra.is_some());
        assert!(matches!(
            cli.command,
            Some(Cmd::Account { action: Some(AccountCmd::Refresh { who }) }) if who == "Alex"
        ));
    }
}

#[test]
fn play_takes_an_account_for_one_launch() {
    let cli = Cli::try_parse_from(["horizon-launcher", "play", "--account", "Alex"]).unwrap();
    match cli.command {
        Some(Cmd::Play { account, .. }) => assert_eq!(account.as_deref(), Some("Alex")),
        _ => panic!("not play"),
    }
}

#[test]
fn play_takes_extra_arguments_that_start_with_hyphens() {
    let cli = Cli::try_parse_from([
        "horizon-launcher",
        "play",
        "--arg",
        "--server-thread",
        "--arg",
        "40",
    ])
    .unwrap();
    match cli.command {
        Some(Cmd::Play { arg, .. }) => assert_eq!(arg, ["--server-thread", "40"]),
        _ => panic!("expected play"),
    }
}

#[test]
fn game_args_takes_one_line_that_starts_with_hyphens() {
    let cli = Cli::try_parse_from([
        "horizon-launcher",
        "game-args",
        "--server-thread --render-distance 40",
    ])
    .unwrap();
    match cli.command {
        Some(Cmd::GameArgs { args }) => {
            assert_eq!(
                args.as_deref(),
                Some("--server-thread --render-distance 40")
            );
        }
        _ => panic!("expected game-args"),
    }
}

#[test]
fn window_sizes() {
    assert_eq!(instance::parse_window("1280x720"), Ok(Some((1280, 720))));
    assert_eq!(
        instance::parse_window(" 1920 × 1080 "),
        Ok(Some((1920, 1080)))
    );
    assert_eq!(instance::parse_window("Default"), Ok(None));
    assert!(instance::parse_window("0x720").is_err());
    assert!(instance::parse_window("big").is_err());
}

#[test]
fn github_update_approvals_apply_to_one_mod_only() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from([&["horizon-launcher", "mods", "update-github"], args].concat())
    };
    assert!(parse(&["--approve-dependency", "a@1:enable"]).is_err());
    assert!(parse(&["zoom", "--check", "--approve-dependency", "a@1:enable"]).is_err());
    parse(&[
        "zoom",
        "--approve-dependency",
        "a@1:enable",
        "--approve-dependency",
        "b@2:enable",
    ])
    .unwrap();
}

#[test]
fn mods_commands_name_their_instance() {
    let parse = |args: &[&str]| {
        let cli = Cli::try_parse_from([&["horizon-launcher", "mods"], args].concat()).unwrap();
        match cli.command {
            Some(Cmd::Mods { action }) => action,
            _ => panic!("expected mods"),
        }
    };
    match parse(&["install", "fresh-animations", "--instance", "Skyblock"]) {
        Some(ModsCmd::Install {
            project, instance, ..
        }) => assert_eq!(
            (project.as_str(), instance.as_deref()),
            ("fresh-animations", Some("Skyblock"))
        ),
        _ => panic!("expected mods install"),
    }
    assert!(matches!(
        parse(&["list"]),
        Some(ModsCmd::List { instance: None })
    ));
    assert!(parse(&[]).is_none());
    match parse(&[
        "add-github",
        "https://github.com/a/b",
        "--mod",
        "zoom",
        "--all",
    ]) {
        Some(ModsCmd::AddGithub {
            url,
            mod_id,
            all,
            trust_native_code,
            ..
        }) => assert_eq!(
            (url.as_str(), mod_id.as_deref(), all, trust_native_code),
            ("https://github.com/a/b", Some("zoom"), true, false)
        ),
        _ => panic!("expected mods add-github"),
    }
    assert!(matches!(
        parse(&["update-github", "--check"]),
        Some(ModsCmd::UpdateGithub {
            check: true,
            id: None,
            ..
        })
    ));
    // Search names one for a Java instance's version and loader; Check reads none: checks
    // are shared.
    assert!(matches!(
        parse(&["search", "x", "--instance", "A"]),
        Some(ModsCmd::Search { instance: Some(i), .. }) if i == "A"
    ));
    assert!(
        Cli::try_parse_from(["horizon-launcher", "mods", "check", "x", "--instance", "A"]).is_err()
    );
}

#[test]
fn native_build_sync_is_explicit_and_never_selects_an_instance() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            [
                &["horizon-launcher", "native-build", "--sync-internals"],
                args,
            ]
            .concat(),
        )
    };
    assert!(matches!(
        parse(&["mod", "--trust-native-code"]).unwrap().command,
        Some(Cmd::NativeBuild {
            sync_internals: true,
            folder: Some(_),
            ..
        })
    ));
    assert!(parse(&[]).is_err());
    for args in [
        ["mod", "--instance", "A"],
        ["mod", "--server-output", "out"],
        ["mod", "--profile", "developer"],
    ] {
        assert!(parse(&args).is_err());
    }
}

#[test]
fn native_build_export_mode_needs_a_folder_and_refuses_an_instance() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            [
                &["horizon-launcher", "native-build", "--trust-native-code"],
                args,
            ]
            .concat(),
        )
    };
    // Export mode: a mod folder and an output folder.
    match parse(&["mods", "--server-output", "engine-out"])
        .unwrap()
        .command
    {
        Some(Cmd::NativeBuild {
            folder,
            server_output,
            instance,
            version,
            update,
            profile,
            ..
        }) => {
            assert_eq!(folder.as_deref(), Some(Path::new("mods")));
            assert_eq!(server_output.as_deref(), Some(Path::new("engine-out")));
            assert_eq!(instance, None);
            assert_eq!(version, None);
            assert!(!update);
            assert_eq!(profile, None);
        }
        _ => panic!("expected native-build"),
    }
    assert!(matches!(
        parse(&[
            "mods",
            "--server-output",
            "engine-out",
            "--allow-jar-downloads"
        ])
        .unwrap()
        .command,
        Some(Cmd::NativeBuild {
            allow_jar_downloads: true,
            ..
        })
    ));
    assert!(parse(&["mods", "--allow-jar-downloads"]).is_err());
    // Backing up worlds is for an instance's build; a server export switches nothing off.
    assert!(matches!(
        parse(&["--back-up-worlds"]).unwrap().command,
        Some(Cmd::NativeBuild {
            back_up_worlds: true,
            ..
        })
    ));
    assert!(parse(&["mods", "--server-output", "engine-out", "--back-up-worlds"]).is_err());
    // The mod folder is explicit in export mode: no default from an instance.
    assert!(parse(&["--server-output", "engine-out"]).is_err());
    // Export mode never touches an instance.
    assert!(parse(&["mods", "--server-output", "engine-out", "--instance", "A"]).is_err());
    // Export mode accepts an explicit version and profile; a version
    // and --update refuse each other, as in the game mode.
    match parse(&[
        "mods",
        "--server-output",
        "engine-out",
        "--version",
        "v2026.10.13",
        "--profile",
        "optimized",
    ])
    .unwrap()
    .command
    {
        Some(Cmd::NativeBuild {
            version,
            update,
            profile,
            ..
        }) => {
            assert_eq!(version.as_deref(), Some("v2026.10.13"));
            assert!(!update);
            assert_eq!(profile, Some(native_mods::Profile::Optimized));
        }
        _ => panic!("expected native-build"),
    }
    // --update on its own: the newest installed release or Nightly, never a native build.
    match parse(&["mods", "--server-output", "engine-out", "--update"])
        .unwrap()
        .command
    {
        Some(Cmd::NativeBuild { update, .. }) => assert!(update),
        _ => panic!("expected native-build"),
    }
    // A version refuses --update, as in the game mode.
    assert!(parse(&[
        "mods",
        "--server-output",
        "engine-out",
        "--version",
        "v2026.10.13",
        "--update"
    ])
    .is_err());
    assert!(parse(&["mods", "--allow-version-mismatch"]).is_err());
    // The game mode is unchanged: an instance build without --server-output.
    assert!(matches!(
        parse(&["--instance", "A"]).unwrap().command,
        Some(Cmd::NativeBuild { instance: Some(i), server_output: None, .. }) if i == "A"
    ));
}

#[test]
fn export_mode_base_is_an_installed_release_not_a_native_build() {
    // The export mode picks the newest installed release or Nightly, never a native build
    // (`native-*`), and `--update` changes nothing when it already is the newest.
    let installed = vec![
        "v2026.10.13".to_string(),
        "v2026.09.01".to_string(),
        "native-2b03c1".to_string(),
    ];
    for update in [false, true] {
        assert_eq!(
            native_mods::base_for(None, &installed, update).as_deref(),
            Some("v2026.10.13")
        );
    }
    assert_eq!(native_mods::base_for(None, &[], false), None);
}

#[test]
fn native_build_timings_and_verbose_parse_and_refuse_json_modes() {
    let parse = |args: &[&str]| -> Result<Cli, String> {
        let cli = Cli::try_parse_from(args).map_err(|e| e.to_string())?;
        validate_cli(&cli)?;
        Ok(cli)
    };
    assert!(matches!(
        parse(&["horizon-launcher", "native-build", "--timings", "--verbose"])
            .unwrap()
            .command,
        Some(Cmd::NativeBuild {
            timings: true,
            verbose: true,
            ..
        })
    ));
    assert!(matches!(
        parse(&[
            "horizon-launcher",
            "native-build",
            "mods",
            "--server-output",
            "engine-out",
            "--timings",
            "-v",
        ])
        .unwrap()
        .command,
        Some(Cmd::NativeBuild {
            timings: true,
            verbose: true,
            server_output: Some(_),
            ..
        })
    ));
    for conflicting in [
        &["horizon-launcher", "--json", "native-build", "--timings"][..],
        &["horizon-launcher", "native-build", "--json", "--timings"][..],
        &["horizon-launcher", "--json", "native-build", "--verbose"][..],
        &["horizon-launcher", "native-build", "--json", "-v"][..],
        &[
            "horizon-launcher",
            "native-build",
            "--sync-internals",
            "mod",
            "--timings",
        ][..],
        &[
            "horizon-launcher",
            "native-build",
            "--sync-internals",
            "mod",
            "--verbose",
        ][..],
        &[
            "horizon-launcher",
            "native-build",
            "--sync-internals",
            "mod",
            "-v",
        ][..],
        &[
            "horizon-launcher",
            "native-build",
            "--catalog",
            "--catalog-output",
            "out",
            "mod",
            "--timings",
        ][..],
        &[
            "horizon-launcher",
            "native-build",
            "--catalog",
            "--catalog-output",
            "out",
            "mod",
            "--verbose",
        ][..],
        &[
            "horizon-launcher",
            "native-build",
            "--catalog",
            "--catalog-output",
            "out",
            "mod",
            "-v",
        ][..],
    ] {
        assert!(
            parse(conflicting).is_err(),
            "expected conflict for {conflicting:?}"
        );
    }
}
