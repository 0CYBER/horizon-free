use super::*;
use horizon_client::crash::{ModCall, enter_native_mod};

struct Root(FileRoot);
impl Root {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "horizon-config-files-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(FileRoot {
            path: root,
            bulk: false,
            unlinked: false,
            direct_storage: false,
        })
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0.path);
    }
}

fn path(path: &str) -> ConfigPath {
    ConfigPath::new(path).unwrap()
}

fn as_mod<R>(id: &'static str, f: impl FnOnce() -> R) -> R {
    mod_platform::__private::initialize().unwrap();
    let _call = enter_native_mod(ModCall {
        id,
        hook: "world_load",
        part: None,
    });
    f()
}

#[test]
fn a_mod_writes_reads_lists_and_stats_its_own_files() {
    let root = Root::new("own");
    let root = &root.0;
    as_mod("fd", || {
        assert_eq!(stat(root, &path("fd/state.json")), Ok(None));
        write(root, &path("fd/state.json"), b"{\"a\":1}").unwrap();
        write(root, &path("fd.json"), b"top").unwrap();
        assert_eq!(read(root, &path("fd/state.json")).unwrap(), b"{\"a\":1}");
        assert_eq!(read(root, &path("fd.json")).unwrap(), b"top");
        // A second write replaces the bytes and leaves no temporary file.
        write(root, &path("fd/state.json"), b"{}").unwrap();
        let entries = list(root, &path("fd"), None, 1024).unwrap();
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["state.json"]
        );
        assert_eq!(entries[0].stat.kind, ConfigEntryKind::File);
        assert_eq!(entries[0].stat.len, 2);
        assert!(entries[0].stat.modified_millis > 0);
        assert_eq!(
            stat(root, &path("fd")).unwrap().map(|s| s.kind),
            Some(ConfigEntryKind::Folder)
        );
        assert_eq!(read(root, &path("fd")), Err(ConfigFileError::NotAFile));
        assert_eq!(
            list(root, &path("fd.json"), None, 1024),
            Err(ConfigFileError::NotAFolder)
        );
        assert_eq!(read(root, &path("fd/gone")), Err(ConfigFileError::NotFound));
    });
    assert_eq!(
        fs::read(root.path.join("config/fd/state.json")).unwrap(),
        b"{}"
    );
}

#[test]
fn a_file_named_for_the_mod_cant_block_its_folder_and_list_hides_write_temps() {
    let root = Root::new("folder-name");
    let root = &root.0;
    as_mod("fd", || {
        assert_eq!(
            write(root, &path("fd"), b"x"),
            Err(ConfigFileError::NotAFile)
        );
        assert!(!root.path.join("config/fd").exists());
        write(root, &path("fd/state.json"), b"{}").unwrap();
        // What a crash between the temp file and the rename leaves behind.
        fs::write(root.path.join("config/fd.json.1-0.tmp"), b"half").unwrap();
        fs::write(root.path.join("config/fd/state.json.1-0.tmp"), b"half").unwrap();
        fs::write(root.path.join("config/fd/notes.tmp"), b"mine").unwrap();
        assert_eq!(read(root, &path("fd.json.1-0.tmp")).unwrap(), b"half");
        // `list` leaves out a write's temporary file, not a mod's own `.tmp`.
        let names: Vec<_> = list(root, &path("fd"), None, 1024)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["notes.tmp", "state.json"]);
    });
}

#[test]
fn a_mod_never_reaches_another_mods_files() {
    let root = Root::new("other");
    let root = &root.0;
    as_mod("b", || write(root, &path("b/secret.json"), b"b's").unwrap());
    as_mod("a", || {
        for other in ["b/secret.json", "b.json", "b-common.toml"] {
            let other = path(other);
            assert_eq!(read(root, &other), Err(ConfigFileError::NotOwned));
            assert_eq!(write(root, &other, b"a's"), Err(ConfigFileError::NotOwned));
            assert_eq!(stat(root, &other), Err(ConfigFileError::NotOwned));
        }
        assert_eq!(
            list(root, &path("b"), None, 1024),
            Err(ConfigFileError::NotOwned)
        );
    });
    assert_eq!(
        fs::read(root.path.join("config/b/secret.json")).unwrap(),
        b"b's"
    );
    // Outside any mod's call nothing is anyone's.
    assert_eq!(
        read(root, &path("b/secret.json")),
        Err(ConfigFileError::NoCallingMod)
    );
}

#[test]
fn config_quota_charges_disk_usage_and_only_the_net_replacement_bytes() {
    let root = Root::new("config-quota");
    let root = &root.0;
    let config = root.path.join("config");
    fs::create_dir_all(config.join("fd")).unwrap();
    fs::write(config.join("fd/state.json"), b"old").unwrap();
    fs::write(config.join("fd-common.toml"), b"base").unwrap();
    fs::write(config.join("fd/state.json.1-0.tmp"), b".").unwrap();
    let quota = Quota {
        bytes: 8,
        entries: 12,
    };
    as_mod("fd", || {
        let state = path("fd/state.json");
        write_with_quota(root, &state, b"new", quota).unwrap();
        assert_eq!(
            write_with_quota(root, &state, b"more", quota),
            Err(ConfigFileError::TooLarge)
        );
        assert_eq!(read(root, &state).unwrap(), b"new");

        // Older files remain accessible even when the combined usage is
        // above quota. Reducing the file enough to fit is allowed.
        fs::write(config.join("fd-common.toml"), b"extra").unwrap();
        assert_eq!(read(root, &path("fd-common.toml")).unwrap(), b"extra");
        assert_eq!(stat(root, &state).unwrap().unwrap().len, 3);
        assert_eq!(
            list(root, &path("fd"), None, 10).unwrap()[0].name,
            "state.json"
        );
        assert_eq!(
            write_with_quota(root, &path("fd/cache/item"), b"x", quota),
            Err(ConfigFileError::TooLarge)
        );
        assert!(!config.join("fd/cache").exists());
        write_with_quota(root, &state, b"ok", quota).unwrap();
        assert_eq!(read(root, &state).unwrap(), b"ok");
    });
}

#[test]
fn a_registered_config_write_ignores_the_file_service_quota() {
    let root = Root::new("registered-config-quota");
    let root = &root.0;
    let config = root.path.join("config");
    fs::create_dir_all(config.join("fd")).unwrap();
    fs::write(config.join("fd/state.json"), b"old").unwrap();
    let state = path("fd/state.json");
    as_mod("fd", || {
        // A file-service write over this tiny quota is refused...
        assert_eq!(
            write_with_quota(
                root,
                &state,
                b"new!",
                Quota {
                    bytes: 3,
                    entries: 10,
                }
            ),
            Err(ConfigFileError::TooLarge)
        );
        // ...but the registered-config path ([`write_for`], used by
        // `write_config` for a missing default) is not quota-checked.
        write_for(root, &state, b"new!", "fd").unwrap();
        assert_eq!(read(root, &state).unwrap(), b"new!");
    });
}

#[cfg(unix)]
#[test]
fn an_operator_linked_config_root_is_supported_and_its_bytes_count() {
    let game = Root::new("linked-config");
    let configured = Root::new("configured-config");
    fs::create_dir(configured.0.path.join("fd")).unwrap();
    let file = configured.0.path.join("fd/state.json");
    fs::write(&file, b"old").unwrap();
    std::os::unix::fs::symlink(&configured.0.path, game.0.path.join("config")).unwrap();

    as_mod("fd", || {
        let root = &game.0;
        let state = path("fd/state.json");
        let quota = Quota {
            bytes: 3,
            entries: 3,
        };
        assert_eq!(read(root, &state).unwrap(), b"old");
        assert_eq!(stat(root, &state).unwrap().unwrap().len, 3);
        assert_eq!(
            list(root, &path("fd"), None, 10).unwrap()[0].name,
            "state.json"
        );
        write_with_quota(root, &state, b"new", quota).unwrap();
        assert_eq!(
            write_with_quota(root, &state, b"over", quota),
            Err(ConfigFileError::TooLarge)
        );
    });
    assert_eq!(fs::read(file).unwrap(), b"new");
}

#[test]
fn entry_quota_counts_empty_files_and_missing_parents_before_creating_anything() {
    let root = Root::new("entries");
    let root = &root.0;
    let quota = Quota {
        bytes: 8,
        entries: 3,
    };
    as_mod("fd", || {
        assert_eq!(
            write_with_quota(root, &path("fd/notes/old/index"), b"", quota),
            Err(ConfigFileError::TooLarge)
        );
        assert!(!root.path.join("config").exists());
        let index = path("fd/notes/index");
        write_with_quota(root, &index, b"", quota).unwrap();
        assert_eq!(
            write_with_quota(root, &path("fd/cache/item"), b"", quota),
            Err(ConfigFileError::TooLarge)
        );
        assert!(!root.path.join("config/fd/cache").exists());
        write_with_quota(root, &index, b"ok", quota).unwrap();
        assert_eq!(read(root, &index).unwrap(), b"ok");
    });
}

#[test]
fn bulk_quotas_are_separate_for_each_mod_and_scope() {
    let mut game = Root::new("quota-game");
    let mut first_world = Root::new("quota-world-a");
    let mut second_world = Root::new("quota-world-b");
    let quota = Quota {
        bytes: 3,
        entries: 4,
    };
    for root in [&mut game.0, &mut first_world.0, &mut second_world.0] {
        root.bulk = true;
        as_mod("fd", || {
            write_with_quota(root, &path("map"), b"abc", quota).unwrap();
            assert_eq!(
                write_with_quota(root, &path("note"), b"x", quota),
                Err(ConfigFileError::TooLarge)
            );
        });
    }
    as_mod("other", || {
        write_with_quota(&first_world.0, &path("map"), b"abc", quota).unwrap();
    });
    game.0.bulk = false;
    as_mod("fd", || {
        write_with_quota(&game.0, &path("fd.txt"), b"abc", quota).unwrap();
    });
}

#[test]
fn simultaneous_host_writes_share_one_quota() {
    let root = Root::new("simultaneous");
    let root = &root.0;
    let quota = Quota {
        bytes: 3,
        entries: 4,
    };
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let write = |name: &str| {
            as_mod("fd", || {
                let file = path(name);
                start.wait();
                write_with_quota(root, &file, b"abc", quota)
            })
        };
        let first = scope.spawn(move || write("fd/a"));
        let second = scope.spawn(move || write("fd/b"));
        let results = [first.join().unwrap(), second.join().unwrap()];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(results.contains(&Err(ConfigFileError::TooLarge)));
    });
    as_mod("fd", || {
        assert_eq!(list(root, &path("fd"), None, 10).unwrap().len(), 1);
    });
}

/// The service through a real game and the hooks' own dispatch: a mod
/// saves its registered config from `config_loading` and keeps a file in
/// its folder, the reload poll hands the saved text back, and the same
/// call for another mod's file is refused. In a fresh process, run in a
/// scratch folder, since `config/` is beside the game's working folder.
#[test]
#[ignore = "daily"]
fn a_mod_saves_its_config_through_the_game_and_the_reload_hears_it() {
    use mod_api::{
        self, ConfigLoadingEvent, ConfigReloadingEvent, Hooks, HostSide, ModEntry, Mods,
        RegisterConfigsEvent,
    };
    use std::sync::Mutex;
    static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn heard() -> std::sync::MutexGuard<'static, Vec<String>> {
        HEARD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_config_files::tests::a_mod_saves_its_config_through_the_game_and_the_reload_hears_it",
        "HORIZON_CONFIG_FILES_CHILD",
        &["game"],
    ) {
        return;
    }
    fn files(host: &HostSide) -> &'static dyn ConfigFiles {
        match host {
            HostSide::Server(host) => host.config_files(),
            HostSide::Client(host) => host.config_files(),
        }
    }
    struct Proof;
    #[mod_api::__subscriptions]
    impl Hooks for Proof {
        fn register_configs(&self, _: HostSide, event: &mut RegisterConfigsEvent<'_>) {
            event.configs.push(mod_api::Config::new(
                "proof",
                mod_api::ConfigKind::Common,
                "count = 0\n",
            ));
        }
        fn config_loading(&self, host: HostSide, event: &mut ConfigLoadingEvent<'_>) {
            let files = files(&host);
            heard().push(format!("loading {}", event.config.text.trim()));
            files
                .write(&path("proof-common.toml"), b"count = 1\n")
                .unwrap();
            files.write(&path("proof/state.bin"), &[1, 2, 3]).unwrap();
            assert_eq!(files.read(&path("proof/state.bin")).unwrap(), [1, 2, 3]);
            let other = path("other/secret.json");
            assert_eq!(files.read(&other), Err(ConfigFileError::NotOwned));
            assert_eq!(files.write(&other, b"x"), Err(ConfigFileError::NotOwned));
        }
        fn config_reloading(&self, _: HostSide, event: &mut ConfigReloadingEvent<'_>) {
            heard().push(format!("reloading {}", event.config.text.trim()));
        }
    }
    let mods: Mods = vec![ModEntry::new("proof", Box::new(Proof))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.native_configs_client_start();
            game.native_configs_poll();
        });
    });
    assert_eq!(*heard(), ["loading count = 0", "reloading count = 1"]);
    let config = std::env::current_dir().unwrap().join("config");
    assert_eq!(fs::read(config.join("proof/state.bin")).unwrap(), [1, 2, 3]);
    assert!(!config.join("other").exists());
    // Outside the mod's hooks the service is no one's.
    assert_eq!(
        Game::config_files().read(&path("proof-common.toml")),
        Err(ConfigFileError::NoCallingMod)
    );
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_never_leads_out_of_config() {
    let root = Root::new("link");
    let outside = Root::new("link-outside");
    fs::write(outside.0.path.join("passwd"), b"outside").unwrap();
    let config = root.0.path.join("config");
    fs::create_dir(&config).unwrap();
    std::os::unix::fs::symlink(&outside.0.path, config.join("fd")).unwrap();
    std::os::unix::fs::symlink(outside.0.path.join("passwd"), config.join("fd.json")).unwrap();
    as_mod("fd", || {
        assert_eq!(
            read(&root.0, &path("fd/passwd")),
            Err(ConfigFileError::Symlink)
        );
        assert_eq!(
            write(&root.0, &path("fd/new"), b"x"),
            Err(ConfigFileError::Symlink)
        );
        assert_eq!(
            read(&root.0, &path("fd.json")),
            Err(ConfigFileError::Symlink)
        );
        assert_eq!(
            list(&root.0, &path("fd"), None, 1024),
            Err(ConfigFileError::Symlink)
        );
        write_with_quota(
            &root.0,
            &path("fd-notes"),
            b"x",
            Quota {
                bytes: 1,
                entries: 3,
            },
        )
        .unwrap();
    });
    assert!(!outside.0.path.join("new").exists());
}

#[test]
fn a_file_holds_four_mebibytes_at_most() {
    let root = Root::new("size");
    let root = &root.0;
    let max = vec![b'x'; CONFIG_FILE_MAX as usize];
    as_mod("fd", || {
        write(root, &path("fd/max"), &max).unwrap();
        assert_eq!(read(root, &path("fd/max")).unwrap().len(), max.len());
        let over = [max.as_slice(), b"x"].concat();
        assert_eq!(
            write(root, &path("fd/over"), &over),
            Err(ConfigFileError::TooLarge)
        );
        fs::write(root.path.join("config/fd/over"), &over).unwrap();
        assert_eq!(read(root, &path("fd/over")), Err(ConfigFileError::TooLarge));
    });
}
#[test]
fn bulk_files_are_mod_bound_paged_and_separate_from_settings() {
    let mut root = Root::new("bulk");
    root.0.bulk = true;
    let root = &root.0;
    let settings = root.path.join("horizon-mods/.horizon-mod-data");
    fs::create_dir_all(settings.join("fd")).unwrap();
    fs::write(settings.join("fd/enabled"), b"true").unwrap();
    as_mod("fd", || {
        for name in ["z.bin", "a.bin", "m.bin", "other/secret.bin"] {
            write(root, &path(name), b"tile:42").unwrap();
        }
        assert_eq!(read(root, &path("a.bin")).unwrap(), b"tile:42");
        let first = list(root, &ConfigPath::root(), None, 2).unwrap();
        assert_eq!(
            first.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["a.bin", "m.bin"]
        );
        assert_eq!(first[0].stat.len, 7);
        assert_eq!(first[0].stat.kind, ConfigEntryKind::File);
        let second = list(root, &ConfigPath::root(), Some("m.bin"), 2).unwrap();
        assert_eq!(
            second.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["other", "z.bin"]
        );
        assert!(
            list(root, &ConfigPath::root(), Some("z.bin"), 2)
                .unwrap()
                .is_empty()
        );
        assert_eq!(stat(root, &path("a.bin")).unwrap().unwrap().len, 7);
        assert_eq!(
            list(root, &ConfigPath::root(), None, 0),
            Err(ConfigFileError::InvalidPage)
        );
        assert_eq!(
            list(root, &ConfigPath::root(), None, 1025),
            Err(ConfigFileError::InvalidPage)
        );
        assert_eq!(
            list(root, &ConfigPath::root(), Some("../fd"), 2),
            Err(ConfigFileError::InvalidPage)
        );
        let captured = horizon_world::native_load_context::capture_settings(&settings, ["fd"]);
        assert_eq!(
            captured["fd"]
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>(),
            [("enabled", "true")]
        );
    });
    as_mod("other", || {
        assert_eq!(read(root, &path("a.bin")), Err(ConfigFileError::NotFound));
        assert_eq!(
            read(root, &path("fd/a.bin")),
            Err(ConfigFileError::NotFound)
        );
        write(root, &path("a.bin"), b"other's tile").unwrap();
        assert_eq!(read(root, &path("a.bin")).unwrap(), b"other's tile");
    });
    assert_eq!(
        fs::read(root.path.join("horizon-mod-data/fd/a.bin")).unwrap(),
        b"tile:42"
    );
    assert_eq!(
        read(root, &path("a.bin")),
        Err(ConfigFileError::NoCallingMod)
    );
}

#[test]
fn bulk_cap_exceeds_config_and_refuses_without_partial_replacement() {
    let mut root = Root::new("bulk-cap");
    root.0.bulk = true;
    let root = &root.0;
    as_mod("fd", || {
        let larger_than_config = vec![3; (CONFIG_FILE_MAX + 1) as usize];
        write(root, &path("tile"), &larger_than_config).unwrap();
        assert_eq!(read(root, &path("tile")).unwrap(), larger_than_config);
        write(root, &path("tile"), b"keep").unwrap();
        let over = vec![0; DATA_FILE_MAX as usize + 1];
        assert_eq!(
            write(root, &path("tile"), &over),
            Err(ConfigFileError::TooLarge)
        );
        assert_eq!(read(root, &path("tile")).unwrap(), b"keep");
        assert_eq!(
            write(root, &path("absent"), &over),
            Err(ConfigFileError::TooLarge)
        );
        assert_eq!(stat(root, &path("absent")), Ok(None));
        assert_eq!(list(root, &ConfigPath::root(), None, 10).unwrap().len(), 1);
        fs::File::create(root.path.join("horizon-mod-data/fd/oversized"))
            .unwrap()
            .set_len(DATA_FILE_MAX + 1)
            .unwrap();
        assert_eq!(
            read(root, &path("oversized")),
            Err(ConfigFileError::TooLarge)
        );
    });
}

#[cfg(unix)]
#[test]
fn bulk_links_cannot_reach_another_mod_or_an_external_folder() {
    let mut root = Root::new("bulk-links");
    root.0.bulk = true;
    let outside = Root::new("bulk-links-outside");
    fs::write(outside.0.path.join("secret"), b"outside").unwrap();
    as_mod("other", || {
        write(&root.0, &path("secret"), b"other").unwrap()
    });
    fs::create_dir(root.0.path.join("horizon-mod-data/fd")).unwrap();
    std::os::unix::fs::symlink("../other", root.0.path.join("horizon-mod-data/fd/other")).unwrap();
    std::os::unix::fs::symlink(
        &outside.0.path,
        root.0.path.join("horizon-mod-data/fd/outside"),
    )
    .unwrap();
    as_mod("fd", || {
        for name in ["other/secret", "outside/secret"] {
            assert_eq!(read(&root.0, &path(name)), Err(ConfigFileError::Symlink));
            assert_eq!(
                write(&root.0, &path(name), b"bad"),
                Err(ConfigFileError::Symlink)
            );
            assert_eq!(stat(&root.0, &path(name)), Err(ConfigFileError::Symlink));
        }
        assert!(
            list(&root.0, &ConfigPath::root(), None, 10)
                .unwrap()
                .is_empty()
        );
    });
    assert_eq!(fs::read(outside.0.path.join("secret")).unwrap(), b"outside");
    assert_eq!(
        fs::read(root.0.path.join("horizon-mod-data/other/secret")).unwrap(),
        b"other"
    );
}

#[test]
#[ignore = "daily"]
fn world_bulk_files_survive_save_reload_backup_and_world_deletion() {
    use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
    use crate::game::world_loading::WorldRequest;
    if run_fresh_cases(
        "game::native_config_files::tests::world_bulk_files_survive_save_reload_backup_and_world_deletion",
        "HORIZON_BULK_FILES_CHILD",
        &["game"],
    ) {
        return;
    }
    static WARNINGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct SettingsLog;
    impl log::Log for SettingsLog {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            if record.level() == log::Level::Warn
                && record.target() == "horizon_world::native_load_context"
            {
                WARNINGS.fetch_add(1, Ordering::Relaxed);
            }
        }
        fn flush(&self) {}
    }
    log::set_logger(&SettingsLog).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    let scratch = Root::new("world-lifecycle");
    let saves = scratch.0.path.join("saves");
    let world = saves.join("Bulk World");
    let request = |create: bool| {
        let rules = std::sync::Arc::new(horizon_client::gamerules::RuleRegistry::vanilla());
        let options = horizon_client::title::WorldOptions {
            world_type: horizon_client::save::WorldPreset::Flat,
            rules: horizon_client::gamerules::GameRules::with_registry(rules.clone(), &[]),
            ..Default::default()
        };
        let mut request = WorldRequest::new(
            "Bulk World",
            Some("Bulk World"),
            Some(1),
            true,
            create.then_some(&options),
            rules,
        )
        .unwrap();
        request.save_root = world.clone();
        request
    };
    with_game(|game| {
        game.world_root.clear();
        as_mod("fd", || {
            assert_eq!(
                Game::world_data_files(game).read(&path("tiles/nether/0.bin")),
                Err(ConfigFileError::NoWorld)
            );
        });
        game.load_world(request(true)).unwrap();
        as_mod("fd", || {
            let host: &dyn mod_api::ServerHost = game;
            host.data_files()
                .write(&path("server-cache"), b"game-cache")
                .unwrap();
            host.world_data_files()
                .write(&path("tiles/nether/0.bin"), b"world:42")
                .unwrap();
            assert_eq!(
                host.world_data_files()
                    .read(&path("tiles/nether/0.bin"))
                    .unwrap(),
                b"world:42"
            );
            let settings = Game::mod_data_root();
            fs::create_dir_all(settings.join("fd")).unwrap();
            fs::write(settings.join("fd/enabled"), b"true").unwrap();
            WARNINGS.store(0, Ordering::Relaxed);
            let captured = horizon_world::native_load_context::capture_settings(&settings, ["fd"]);
            assert_eq!(captured["fd"].len(), 1);
            assert_eq!(captured["fd"]["enabled"], "true");
            assert_eq!(WARNINGS.load(Ordering::Relaxed), 0);
        });
        game.save_game().unwrap();
    });
    with_game(|game| {
        game.load_world(request(false)).unwrap();
        as_mod("fd", || {
            let host: &dyn mod_api::ServerHost = game;
            assert_eq!(
                host.world_data_files()
                    .read(&path("tiles/nether/0.bin"))
                    .unwrap(),
                b"world:42"
            );
            assert_eq!(
                host.world_data_files()
                    .list(&path("tiles/nether"), None, 10)
                    .unwrap()[0]
                    .name,
                "0.bin"
            );
        });
    });
    let (backup, _) =
        horizon_client::title::world_management::backup(&saves, "Bulk World").unwrap();
    let mut zip = zip::ZipArchive::new(fs::File::open(backup).unwrap()).unwrap();
    let mut bytes = Vec::new();
    zip.by_name("Bulk World/horizon-mod-data/fd/tiles/nether/0.bin")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, b"world:42");
    horizon_client::title::world_management::delete(&saves, "Bulk World").unwrap();
    assert!(!world.exists());
    as_mod("fd", || {
        assert_eq!(
            Game::data_files().read(&path("server-cache")).unwrap(),
            b"game-cache"
        );
    });
}
#[test]
#[ignore = "daily"]
fn compiled_wasm_bulk_files_use_actual_game_filesystem_roots() {
    use crate::game::native_entity_refs::tests::run_fresh_cases;
    use crate::game::native_guest_turn_tests::with_guests_at;
    if run_fresh_cases(
        "game::native_config_files::tests::compiled_wasm_bulk_files_use_actual_game_filesystem_roots",
        "HORIZON_WASM_BULK_FILES_CHILD",
        &["game"],
    ) {
        return;
    }
    horizon_guest_stack::run_on_guest_stack(|| {
        horizon_mod_wasm::copy_probe::with_load_budget(|| {
            use horizon_mod_package::manifest::Package;
            use horizon_mod_wasm::{WasmPackage, load};
            let package_path = PathBuf::from(std::env::var_os("HORIZON_WASM_FIXTURE").unwrap());
            let manifest = Package::read(&package_path).unwrap().manifest;
            let info = mod_api::PackageInfo::new(
                manifest.id.clone(),
                manifest.version.clone(),
                mod_api::PackageKind::Code,
                mod_api::Side::Both,
                vec![manifest.id.clone()],
                vec![],
            );
            let loaded = load(
                &fs::read(std::env::var_os("HORIZON_WASM_STD").unwrap()).unwrap(),
                vec![WasmPackage {
                    manifest,
                    module: Package::read_wasm(&package_path).unwrap(),
                }],
            );
            assert!(loaded.refused.is_empty(), "{:?}", loaded.refused);
            loaded.initialize(&[info]).unwrap();
            let mods: mod_api::Mods = loaded.into_mods().into();
            mod_platform::testing::with_mods(mods.clone(), || {
                crate::game::api_values::install_parts(&mods).unwrap();
                let base = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
                let root = super::super::mods::content_root(&base, &Default::default()).unwrap();
                with_guests_at(root.prepared().to_owned(), |game| {
                    let world = Root::new("wasm-world");
                    game.world_root = world.0.path.clone();
                    game.set_allow_commands(true);
                    game.build_registries();
                    game.register_native_commands();
                    assert!(game.native_run_command("wasmbulkfiles"));
                    let game_dir = Game::game_dir();
                    assert_eq!(
                        fs::read(game_dir.join("config/wasm_fixture/a.bin")).unwrap(),
                        [0]
                    );
                    assert_eq!(
                        fs::read(game_dir.join("horizon-mod-data/wasm_fixture/wasm_fixture/a.bin"))
                            .unwrap(),
                        [1, 1]
                    );
                    assert_eq!(
                        fs::read(
                            world
                                .0
                                .path
                                .join("horizon-mod-data/wasm_fixture/wasm_fixture/a.bin")
                        )
                        .unwrap(),
                        [2, 2, 2]
                    );
                    as_mod("wasm_fixture", || {
                        let host: &dyn mod_api::ServerHost = game;
                        assert_eq!(
                            host.data_files().read(&path("wasm_fixture/a.bin")).unwrap(),
                            [1, 1]
                        );
                        assert_eq!(
                            host.world_data_files()
                                .read(&path("wasm_fixture/a.bin"))
                                .unwrap(),
                            [2, 2, 2]
                        );
                    });
                    as_mod("other", || {
                        assert_eq!(
                            Game::data_files().read(&path("wasm_fixture/a.bin")),
                            Err(ConfigFileError::NotFound)
                        );
                    });
                    game.world_root.clear();
                    assert!(game.native_run_command("wasmbulkfilesnoworld"));
                });
            });
        });
    });
}

#[test]
fn delete_removes_owned_files_and_refuses_foreign_dirs_and_missing() {
    let config_root = Root::new("delete-config");
    assert_eq!(
        delete(&config_root.0, &path("fd/settings.toml")),
        Err(ConfigFileError::NoCallingMod)
    );
    as_mod("fd", || {
        write(&config_root.0, &path("fd/settings.toml"), b"a = 1").unwrap();
        assert!(
            stat(&config_root.0, &path("fd/settings.toml"))
                .unwrap()
                .is_some()
        );
        assert_eq!(
            delete(&config_root.0, &path("fd")),
            Err(ConfigFileError::NotAFile)
        );
        assert_eq!(
            delete(&config_root.0, &ConfigPath::root()),
            Err(ConfigFileError::NotAFile)
        );
        assert_eq!(
            delete(&config_root.0, &path("other/settings.toml")),
            Err(ConfigFileError::NotOwned)
        );
        delete(&config_root.0, &path("fd/settings.toml")).unwrap();
        assert_eq!(
            stat(&config_root.0, &path("fd/settings.toml")).unwrap(),
            None
        );
        assert_eq!(
            delete(&config_root.0, &path("fd/settings.toml")),
            Err(ConfigFileError::NotFound)
        );
    });

    let mut bulk_root = Root::new("delete-bulk");
    bulk_root.0.bulk = true;
    as_mod("fd", || {
        write(&bulk_root.0, &path("tiles/0_0.bin"), b"tile").unwrap();
        assert_eq!(
            delete(&bulk_root.0, &path("tiles")),
            Err(ConfigFileError::NotAFile)
        );
        assert_eq!(
            delete(&bulk_root.0, &ConfigPath::root()),
            Err(ConfigFileError::NotAFile)
        );
        delete(&bulk_root.0, &path("tiles/0_0.bin")).unwrap();
        assert_eq!(stat(&bulk_root.0, &path("tiles/0_0.bin")).unwrap(), None);
    });
}

#[test]
fn delete_reclaims_quota_for_subsequent_writes() {
    let root = Root::new("delete-quota");
    let quota = Quota {
        bytes: 10,
        entries: 3, // fd/, fd/a.txt, fd/b.txt
    };
    as_mod("fd", || {
        write_with_quota(&root.0, &path("fd/a.txt"), b"123456", quota).unwrap();
        write_with_quota(&root.0, &path("fd/b.txt"), b"1234", quota).unwrap();
        // Both byte budget (10/10) and entry budget (3/3) are full.
        assert_eq!(
            write_with_quota(&root.0, &path("fd/c.txt"), b"x", quota),
            Err(ConfigFileError::TooLarge)
        );
        delete(&root.0, &path("fd/a.txt")).unwrap();
        write_with_quota(&root.0, &path("fd/c.txt"), b"abcdef", quota).unwrap();
        assert_eq!(read(&root.0, &path("fd/c.txt")).unwrap(), b"abcdef");
    });
}
