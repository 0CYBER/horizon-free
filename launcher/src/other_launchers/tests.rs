use super::*;
use serde_json::json;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-other-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn an_instance_name_is_read_as_its_launcher_wrote_it() {
    let name = |line: &str| ini_value(&format!("[General]\nname={line}\n"), "name").unwrap();
    assert_eq!(name("My Fabric"), "My Fabric");
    assert_eq!(name(r#""Create, but cozy""#), "Create, but cozy");
    assert_eq!(name(r#""a \"quoted\" name; 2""#), r#"a "quoted" name; 2"#);
    assert_eq!(name(r"C:\\Games"), r"C:\Games");
    assert_eq!(name(r"\x41f\x430\x43a \xd83d\xde00"), "Пак 😀");
    // MultiMC escapes a hash; a lone quote is part of the name.
    assert_eq!(name(r"Pack \#1"), "Pack #1");
    assert_eq!(name(r#"12" screen"#), r#"12" screen"#);
}

#[test]
fn prism_and_multimc_instances() {
    let root = scratch("prism");
    let fabric = root.join("instances/Fabric 1.21.1");
    write(
        &fabric.join("instance.cfg"),
        "[General]\nInstanceType=OneSix\nname=My Fabric\niconKey=default\n",
    );
    let pack = json!({"formatVersion": 1, "components": [
        {"uid": "org.lwjgl3", "version": "3.3.3", "dependencyOnly": true},
        {"uid": "net.minecraft", "version": "1.21.1", "important": true},
        {"uid": "net.fabricmc.intermediary", "version": "1.21.1"},
        {"uid": "net.fabricmc.fabric-loader", "version": "0.16.9"}
    ]});
    write(&fabric.join("mmc-pack.json"), &pack.to_string());
    write(&fabric.join("minecraft/mods/sodium.jar"), "jar");
    // MultiMC's game folder, and no instance.cfg: the folder's name.
    let old = root.join("instances/old");
    write(
        &old.join("mmc-pack.json"),
        &json!({"components": [{"uid": "net.minecraft", "version": "1.12.2"},
            {"uid": "net.minecraftforge", "version": "14.23.5.2860"}]})
        .to_string(),
    );
    fs::create_dir_all(old.join(".minecraft")).unwrap();
    // Not an instance.
    fs::create_dir_all(root.join("instances/_MMC_TEMP")).unwrap();

    let found = prism_instances(&root, "Prism Launcher");
    assert_eq!(
        found,
        [
            Found {
                launcher: "Prism Launcher",
                name: "My Fabric".into(),
                minecraft: Some("1.21.1".into()),
                loader: Some(Loader {
                    name: "fabric",
                    version: "0.16.9".into()
                }),
                game: fabric.join("minecraft"),
                shared: false,
            },
            Found {
                launcher: "Prism Launcher",
                name: "old".into(),
                minecraft: Some("1.12.2".into()),
                loader: Some(Loader {
                    name: "forge",
                    version: "14.23.5.2860".into()
                }),
                game: old.join(".minecraft"),
                shared: false,
            },
        ]
    );
    assert_eq!(in_folder(&fabric, None)[0].name, "My Fabric");
    // The launcher's folder and its instances folder find the same instances, never taken for
    // the CurseForge app's Instances (one name where case is ignored).
    let games = |found: &[Found]| -> Vec<(String, PathBuf)> {
        found
            .iter()
            .map(|f| (f.name.clone(), f.game.clone()))
            .collect()
    };
    assert_eq!(games(&in_folder(&root, None)), games(&found));
    assert_eq!(
        games(&in_folder(&root.join("instances"), None)),
        games(&found)
    );
    // The loader comes along at the same version.
    assert_eq!(
        loader(&found[0]),
        Some(crate::loaders::Loader {
            kind: crate::loaders::Kind::Fabric,
            version: "0.16.9".into()
        })
    );
    assert_eq!(
        loader(&found[1]).map(|l| (l.kind, l.version)),
        Some((crate::loaders::Kind::Forge, "14.23.5.2860".into()))
    );
    assert_eq!(in_folder(&root.join("instances"), Some("MultiMC")).len(), 2);
    let named = root.join("MultiMC/instances/old");
    fs::create_dir_all(named.parent().unwrap()).unwrap();
    fs::rename(&old, &named).unwrap();
    assert_eq!(in_folder(&named, None)[0].launcher, "MultiMC");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn official_launcher_profiles() {
    let root = scratch("official");
    let custom = root.join("custom");
    let profiles = json!({"profiles": {
        "a": {"type": "latest-release", "lastVersionId": "latest-release", "name": ""},
        "b": {"type": "custom", "name": "Fabric", "lastVersionId": "fabric-loader-0.16.9-1.21.1",
              "gameDir": custom.to_string_lossy()},
        "c": {"type": "custom", "name": "Old Forge", "lastVersionId": "1.20.1-forge-47.3.0"},
        "d": {"type": "custom", "name": "", "lastVersionId": "1.21.4"},
        "e": {"type": "custom", "name": "Broken"}
    }});
    write(&root.join("launcher_profiles.json"), &profiles.to_string());
    let profile = |id: &str, parent: &str| {
        let file = root.join(format!("versions/{id}/{id}.json"));
        write(
            &file,
            &json!({"id": id, "inheritsFrom": parent}).to_string(),
        );
    };
    profile("fabric-loader-0.16.9-1.21.1", "1.21.1");
    profile("1.20.1-forge-47.3.0", "1.20.1");

    let found = in_folder(&root, None);
    let short: Vec<_> = found
        .iter()
        .map(|f| {
            (
                f.name.as_str(),
                f.minecraft.as_deref().unwrap(),
                f.loader.as_ref().map(|l| (l.name, l.version.as_str())),
                f.shared,
            )
        })
        .collect();
    assert_eq!(
        short,
        [
            ("1.21.4", "1.21.4", None, true),
            ("Fabric", "1.21.1", Some(("fabric", "0.16.9")), false),
            ("Latest release", "latest", None, true),
            ("Old Forge", "1.20.1", Some(("forge", "47.3.0")), true),
        ]
    );
    assert_eq!(found[1].game, custom);
    assert_eq!(found[0].game, root);
    let _ = fs::remove_dir_all(&root);
}

/// A profile may name any game folder, but one from an archive must not carry the player's
/// home, a folder above the launcher's, or a folder the game never ran in into an instance.
#[test]
fn a_profile_naming_a_folder_that_is_no_game_folder_is_left_out() {
    let base = scratch("game-dirs");
    let home = base.join("home");
    let root = home.join("Downloads/pack");
    let elsewhere = base.join("Games/modded");
    write(&elsewhere.join("saves/World/level.dat"), "level");
    let relative = root.join("instances/a");
    write(&relative.join("options.txt"), "version:4786");
    let other_launcher = base.join("Other/.minecraft");
    write(&other_launcher.join("launcher_profiles.json"), "{}");
    write(&other_launcher.join("saves/W/level.dat"), "level");
    let empty = base.join("Empty");
    fs::create_dir_all(&empty).unwrap();
    let secrets = home.join(".ssh");
    write(&secrets.join("config"), "Host *");
    let at = |p: &Path| p.to_string_lossy().into_owned();
    let new = base.join("New");
    let dirs = [
        ("Elsewhere", at(&elsewhere)),
        ("Relative", "instances/a".into()),
        ("Other launcher", at(&other_launcher)),
        ("Not yet played", at(&new)),
        ("Picked, empty", at(&empty)),
        ("Home", at(&home)),
        ("Above home", at(&base)),
        ("Above the launcher", at(&home.join("Downloads"))),
        ("Climbing", "../../.ssh".into()),
        ("Root", "/".into()),
        ("No game", at(&secrets)),
    ];
    let profiles: serde_json::Map<String, Value> = dirs
        .iter()
        .map(|(name, dir)| {
            let profile = json!({"type": "custom", "name": name, "lastVersionId": "1.21.1",
                "gameDir": dir});
            (name.to_string(), profile)
        })
        .collect();
    write(
        &root.join("launcher_profiles.json"),
        &json!({ "profiles": profiles }).to_string(),
    );
    let found = official_profiles_in(&root, Some(&home));
    let listed: Vec<(&str, &Path, bool)> = found
        .iter()
        .map(|f| (f.name.as_str(), f.game.as_path(), f.shared))
        .collect();
    assert_eq!(
        listed,
        [
            ("Elsewhere", elsewhere.as_path(), false),
            ("Not yet played", new.as_path(), false),
            ("Other launcher", other_launcher.as_path(), true),
            ("Picked, empty", empty.as_path(), false),
            ("Relative", relative.as_path(), false),
        ]
    );
    let _ = fs::remove_dir_all(&base);
}

/// A game folder that holds the new instance's folder (a profile naming the folder Horizon keeps
/// its instances in) copies everything but that: copying it would never end.
#[test]
fn copying_leaves_out_the_folder_it_copies_into() {
    let root = scratch("into-itself");
    let game = root.join("game");
    write(&game.join("saves/World/level.dat"), "level");
    let to = game.join("horizon/instances/new");
    copy_game(&source(&game), &to).unwrap();
    assert!(to.join("saves/World/level.dat").is_file());
    assert!(!to.join("horizon").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn copies_an_instance_but_only_what_a_shared_folder_holds_for_one() {
    let root = scratch("copy");
    let game = root.join("game");
    for f in [
        "saves/World/level.dat",
        "mods/a.jar",
        "kubejs/startup.js",
        "options.txt",
        "logs/latest.log",
        "versions/1.21.1/1.21.1.jar",
        "launcher_profiles.json",
    ] {
        write(&game.join(f), f);
    }
    let mut found = Found {
        launcher: "Prism Launcher",
        name: "x".into(),
        minecraft: Some("1.21.1".into()),
        loader: None,
        game: game.clone(),
        shared: false,
    };
    let listed = |dir: &Path| {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let own = root.join("own");
    copy_game(&found, &own).unwrap();
    assert_eq!(
        listed(&own),
        [
            "kubejs",
            "launcher_profiles.json",
            "mods",
            "options.txt",
            "saves",
            "versions"
        ]
    );
    assert_eq!(
        fs::read_to_string(own.join("saves/World/level.dat")).unwrap(),
        "saves/World/level.dat"
    );

    found.shared = true;
    let shared = root.join("shared");
    copy_game(&found, &shared).unwrap();
    assert_eq!(listed(&shared), ["mods", "options.txt", "saves"]);
    // The other launcher's folder is left as it was.
    assert!(game.join("logs/latest.log").is_file());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shared_import_follows_filesystem_name_case() {
    let root = scratch("shared-case");
    let mut found = source(&root.join("game"));
    found.shared = true;
    let files = [
        "Saves/World/level.dat",
        "Mods/example.jar",
        "Config/example.cfg",
        "ResourcePacks/example.zip",
        "ShaderPacks/example.zip",
        "Screenshots/example.png",
        "Options.txt",
        "Servers.dat",
        "OptionsShaders.txt",
    ];
    for f in files {
        write(&found.game.join(f), f);
    }
    write(&found.game.join("Versions/example.jar"), "launcher data");
    write(&found.game.join("launcher_profiles.json"), "{}");

    // On a volume distinguishing the names, the separate lowercase mods
    // folder is an instance folder, but the uppercase one is not.
    let aliases = found.game.join("mods").is_dir();
    if !aliases {
        write(&found.game.join("mods/other.jar"), "other");
    }
    let to = root.join("to");
    copy_game(&found, &to).unwrap();
    for f in files {
        if aliases {
            assert_eq!(
                fs::read_to_string(to.join(f)).as_deref().ok(),
                Some(f),
                "{f}"
            );
            assert_eq!(
                fs::read_to_string(to.join(f.to_ascii_lowercase()))
                    .as_deref()
                    .ok(),
                Some(f),
                "{f} should also be accessible by its usual lowercase name",
            );
            let name = f.split('/').next().unwrap();
            assert!(fs::read_dir(&to)
                .unwrap()
                .any(|entry| entry.unwrap().file_name() == name));
        } else {
            assert!(!to.join(f).exists(), "{f}");
        }
        assert_eq!(fs::read_to_string(found.game.join(f)).unwrap(), f);
    }
    if !aliases {
        assert_eq!(
            fs::read_to_string(to.join("mods/other.jar")).unwrap(),
            "other"
        );
    }
    assert!(!to.join("Versions").exists());
    assert!(!to.join("launcher_profiles.json").exists());
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn shared_import_ignores_unreadable_case_variants() {
    use std::os::unix::fs::PermissionsExt;

    let root = scratch("shared-case-unreadable");
    let mut found = source(&root.join("game"));
    found.shared = true;
    let alias = found.game.join("Options.txt");
    let canonical = found.game.join("options.txt");
    write(&alias, "unrelated");
    if canonical.exists() {
        // This is the actual options file, not an unrelated entry.
        let _ = fs::remove_dir_all(&root);
        return;
    }
    fs::set_permissions(&alias, fs::Permissions::from_mode(0o000)).unwrap();
    let first = root.join("first");
    let first_result = copy_game(&found, &first);

    // Also cover a distinct lowercase entry and the existing saves lookup.
    write(&canonical, "canonical");
    let saves = found.game.join("Saves");
    fs::create_dir(&saves).unwrap();
    fs::set_permissions(&saves, fs::Permissions::from_mode(0o000)).unwrap();
    let second = root.join("second");
    let second_result = copy_game(&found, &second);

    fs::set_permissions(&alias, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&saves, fs::Permissions::from_mode(0o700)).unwrap();
    first_result.unwrap();
    second_result.unwrap();
    for to in [&first, &second] {
        assert!(!to.join("Options.txt").exists());
        assert!(!to.join("Saves").exists());
    }
    assert_eq!(
        fs::read_to_string(second.join("options.txt")).unwrap(),
        "canonical"
    );
    assert_eq!(fs::read_to_string(&alias).unwrap(), "unrelated");

    // Different directory entries for the same regular file still match.
    fs::hard_link(&canonical, found.game.join("OPTIONS.TXT")).unwrap();
    let third = root.join("third");
    copy_game(&found, &third).unwrap();
    assert_eq!(
        fs::read_to_string(third.join("OPTIONS.TXT")).unwrap(),
        "canonical"
    );
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn shared_import_does_not_open_case_variant_fifo() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    const CHILD: &str = "HORIZON_TEST_SHARED_FIFO_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let mut found = source(&root.join("game"));
        found.shared = true;
        let to = root.join("to");
        copy_game(&found, &to).unwrap();
        assert!(!to.join("Mods").exists());
        if found.game.join("mods").is_dir() {
            assert_eq!(
                fs::read_to_string(to.join("mods/example.jar")).unwrap(),
                "mod"
            );
        }
        write(&root.join("child-ok"), "ok");
        return;
    }

    let root = scratch("shared-case-fifo");
    let game = root.join("game");
    fs::create_dir_all(&game).unwrap();
    assert!(Command::new("mkfifo")
        .arg(game.join("Mods"))
        .status()
        .unwrap()
        .success());
    if !game.join("mods").exists() {
        write(&game.join("mods/example.jar"), "mod");
    }

    // Opening the pipe for reading would block with no writer. Keep the
    // regression bounded even on a broken implementation.
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            "other_launchers::tests::shared_import_does_not_open_case_variant_fifo",
            "--nocapture",
        ])
        .env(CHILD, &root)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let child_ok = root.join("child-ok").is_file();
    let _ = fs::remove_dir_all(&root);
    assert!(
        child_ok && status.is_some_and(|s| s.success()),
        "shared import blocked or failed: {status:?}"
    );
}

fn source(game: &Path) -> Found {
    Found {
        launcher: OFFICIAL,
        name: "x".into(),
        minecraft: Some("1.21.1".into()),
        loader: None,
        game: game.to_owned(),
        shared: false,
    }
}

#[test]
fn import_refuses_an_open_world_and_leaves_the_source_alone() {
    let root = scratch("world-lock");
    let found = source(&root.join("game"));
    let world = found.game.join("saves/World");
    let to = root.join("to");
    write(&world.join("level.dat"), "level");
    let lock = crate::worlds::lock_world(&world).unwrap();
    let error = copy_game(&found, &to).unwrap_err();
    assert!(error.to_string().contains("open in the game"), "{error}");
    assert!(!to.join("saves/World/level.dat").exists());
    drop(lock);

    write(&found.game.join("saves/Other/level.dat"), "other");
    copy_game(&found, &to).unwrap();
    assert!(to.join("saves/World/level.dat").is_file());
    assert!(!to.join("saves/World/session.lock").exists());
    assert!(world.join("session.lock").is_file());
    assert!(to.join("saves/Other/level.dat").is_file());
    assert!(!found.game.join("saves/Other/session.lock").exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn import_locks_the_saves_folder_even_when_its_case_differs() {
    let root = scratch("saves-case");
    let found = source(&root.join("game"));
    let world = found.game.join("Saves/World");
    write(&world.join("level.dat"), "level");
    if found.game.join("saves").is_dir() {
        let _lock = crate::worlds::lock_world(&world).unwrap();
        let error = copy_game(&found, &root.join("to")).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn import_reads_a_closed_world_with_a_read_only_lock() {
    let root = scratch("readonly-lock");
    let found = source(&root.join("game"));
    let world = found.game.join("saves/World");
    let file = world.join("session.lock");
    write(&world.join("level.dat"), "level");
    write(&file, "lock");
    let original = fs::metadata(&file).unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&file, read_only).unwrap();
    let to = root.join("to");
    let copied = copy_game(&found, &to);
    fs::set_permissions(&file, original).unwrap();
    copied.unwrap();
    assert_eq!(
        fs::read_to_string(to.join("saves/World/level.dat")).unwrap(),
        "level"
    );
    assert!(!to.join("saves/World/session.lock").exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn only_a_missing_game_folder_counts_as_an_empty_import() {
    let root = scratch("missing-game");
    let found = source(&root.join("game"));
    let to = root.join("to");
    copy_game(&found, &to).unwrap();
    write(&found.game, "not a directory");
    assert!(copy_game(&found, &to).is_err());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_source_with_an_unfinished_install_is_refused() {
    let root = scratch("copy-pending");
    let game = root.join("game");
    write(&game.join("saves/World/level.dat"), "level");
    write(&game.join("mod-browser/pending/mod-browser.json"), "{}");
    let found = source(&game);
    let to = root.join("to");
    let e = copy_game(&found, &to).unwrap_err();
    assert!(e.to_string().contains("unfinished mod install"), "{e}");
    assert!(!to.exists(), "nothing was copied");
    // The source is intact, so recovering it and importing again works.
    assert!(game.join("mod-browser/pending/mod-browser.json").is_file());
    // A committed leftover (manifest already published, journal only) has
    // its files in place and copies normally.
    fs::remove_file(game.join("mod-browser/pending/mod-browser.json")).unwrap();
    write(&game.join("mod-browser/pending/moves.json"), "[]");
    copy_game(&found, &to).unwrap();
    assert!(to.join("saves/World/level.dat").is_file());
    assert!(!to.join("mod-browser").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn curseforge_and_modrinth_app_instances_are_their_game_folders() {
    let root = scratch("apps");
    let curseforge = root.join("Documents/curseforge/minecraft");
    write(&curseforge.join("Instances/All the Mods/mods/a.jar"), "jar");
    write(
        &curseforge.join("Instances/All the Mods/minecraftinstance.json"),
        "{}",
    );
    write(&curseforge.join("Instances/All the Mods/.curseclient"), "");
    fs::create_dir_all(curseforge.join("Instances/empty")).unwrap();
    let modrinth = root.join("data/ModrinthApp");
    write(
        &modrinth.join("profiles/Fabulously Optimized/options.txt"),
        "",
    );

    let folders = Folders {
        home: root.clone(),
        data: root.join("data"),
        config: root.join("config"),
    };
    let found = scan(Os::MacOs, &folders);
    let short: Vec<_> = found
        .iter()
        .map(|f| (f.launcher, f.name.as_str(), f.minecraft.is_none(), f.shared))
        .collect();
    assert_eq!(
        short,
        [
            (MODRINTH_APP, "Fabulously Optimized", true, false),
            (CURSEFORGE, "All the Mods", true, false),
        ]
    );
    let pack = curseforge.join("Instances/All the Mods");
    assert_eq!(in_folder(&curseforge, None), [found[1].clone()]);
    assert_eq!(in_folder(&pack, None), [found[1].clone()]);
    // The app's Instances folder itself, the one it shows the player, finds the same.
    assert_eq!(
        in_folder(&curseforge.join("Instances"), None),
        [found[1].clone()]
    );
    // A folder of game folders with none of the app's files is not taken for it.
    let plain = root.join("plain");
    write(&plain.join("world/options.txt"), "");
    assert_eq!(in_folder(&plain, None), []);
    assert_eq!(in_folder(&modrinth, None), [found[0].clone()]);

    // The app's own files stay behind.
    let to = root.join("copy");
    copy_game(&found[1], &to).unwrap();
    assert!(to.join("mods/a.jar").is_file());
    assert!(!to.join("minecraftinstance.json").exists() && !to.join(".curseclient").exists());

    let err = import(&found[1], "x", None).unwrap_err();
    assert_eq!(
        err,
        "the CurseForge app doesn't say which Minecraft version All the Mods plays here: name \
         it with --minecraft."
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn atlauncher_instances_are_read_from_their_instance_json() {
    // Synthetic folders holding only the fields four real instance.json files agree on.
    let root = scratch("atl");
    let forge = json!({"id": "1.20.1", "launcher": {"name": "My Pack", "pack": "Minecraft",
        "loaderVersion": {"version": "47.3.12", "rawVersion": "1.20.1-47.3.12",
            "recommended": false, "type": "Forge"}}});
    let neo = json!({"id": "1.21.1", "launcher": {"name": "Neo",
        "loaderVersion": {"version": "21.1.219", "type": "NeoForge"}}});
    let plain = json!({"id": "1.21.1", "launcher": {"name": ""}});
    let unknown = json!({"id": "1.20.1", "launcher": {"name": "Odd",
        "loaderVersion": {"version": "1", "type": "SomethingElse"}}});
    for (dir, doc) in [
        ("Pack1", &forge),
        ("Neo", &neo),
        ("Plain", &plain),
        ("Odd", &unknown),
    ] {
        write(
            &root.join("instances").join(dir).join("instance.json"),
            &doc.to_string(),
        );
    }
    write(&root.join("instances/Pack1/mods/a.jar"), "x");
    write(&root.join("instances/NotOne/readme.txt"), "x");
    write(
        &root.join("instances/NoLauncher/instance.json"),
        r#"{"id": "1.20.1"}"#,
    );
    write(
        &root.join("instances/NoId/instance.json"),
        r#"{"launcher": {"name": "x"}}"#,
    );
    let found = atlauncher_instances(&root);
    let names: Vec<_> = found.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["My Pack", "Neo", "Odd", "Plain"]);
    let pack = &found[0];
    assert_eq!(pack.launcher, "ATLauncher");
    assert_eq!(pack.minecraft.as_deref(), Some("1.20.1"));
    assert_eq!(pack.loader.as_ref().unwrap().name, "forge");
    assert_eq!(pack.loader.as_ref().unwrap().version, "47.3.12");
    assert_eq!(pack.game, root.join("instances/Pack1"));
    assert_eq!(found[1].loader.as_ref().unwrap().name, "neoforge");
    assert!(found[2].loader.is_none());
    assert!(found[3].loader.is_none());
    assert_eq!(in_folder(&root, None).len(), 4);
    assert_eq!(in_folder(&root.join("instances"), None).len(), 4);
    assert_eq!(in_folder(&root.join("instances/Pack1"), None).len(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn atlauncher_loader_types_match_whatever_the_case() {
    for (kind, want) in [
        ("fabric", "fabric"),
        ("Quilt", "quilt"),
        ("NEOFORGE", "neoforge"),
    ] {
        let launcher = json!({"loaderVersion": {"type": kind, "version": "1.0"}});
        assert_eq!(atlauncher_loader(&launcher).unwrap().name, want);
    }
    assert!(atlauncher_loader(&json!({"loaderVersion": {"type": "Forge"}})).is_none());
    assert!(atlauncher_loader(&json!({})).is_none());
}

#[test]
fn curseforge_instances_read_their_version_and_loader() {
    let root = scratch("cf-target");
    let instance = |name: &str, files: &[(&str, &str)]| {
        let dir = root.join("Instances").join(name);
        fs::create_dir_all(dir.join("mods")).unwrap();
        for (file, text) in files {
            write(&dir.join(file), text);
        }
    };
    instance(
        "fabric",
        &[(
            "minecraftinstance.json",
            r#"{"gameVersion": "1.21.5", "baseModLoader": {"name": "fabric-0.16.14-1.21.5"}}"#,
        )],
    );
    instance(
        "neo",
        &[(
            "minecraftinstance.json",
            r#"{"gameVersion": "1.21.1", "baseModLoader": {"name": "neoforge-21.1.133"}}"#,
        )],
    );
    instance(
        "manifest",
        &[(
            "manifest.json",
            r#"{"minecraft": {"version": "1.20.1", "modLoaders": [{"id": "forge-47.2.0", "primary": true}]}}"#,
        )],
    );
    instance("neither", &[]);
    instance("broken", &[("minecraftinstance.json", "{ not json")]);
    instance(
        "unknown",
        &[(
            "minecraftinstance.json",
            r#"{"gameVersion": "1.12.2", "baseModLoader": {"name": "liteloader-1.0"}}"#,
        )],
    );
    instance(
        "vanilla",
        &[("minecraftinstance.json", r#"{"gameVersion": "1.21.4"}"#)],
    );
    let found = curseforge_instances(&root);
    let by = |name: &str| found.iter().find(|f| f.name == name).unwrap();
    let loader = |name, version: &str| {
        Some(Loader {
            name,
            version: version.into(),
        })
    };
    assert_eq!(by("fabric").minecraft.as_deref(), Some("1.21.5"));
    assert_eq!(by("fabric").loader, loader("fabric", "0.16.14"));
    assert_eq!(by("neo").minecraft.as_deref(), Some("1.21.1"));
    assert_eq!(by("neo").loader, loader("neoforge", "21.1.133"));
    assert_eq!(by("manifest").minecraft.as_deref(), Some("1.20.1"));
    assert_eq!(by("manifest").loader, loader("forge", "47.2.0"));
    assert_eq!(by("unknown").minecraft.as_deref(), Some("1.12.2"));
    assert_eq!(by("unknown").loader, None);
    assert_eq!(by("vanilla").minecraft.as_deref(), Some("1.21.4"));
    assert_eq!(by("vanilla").loader, None);
    for name in ["neither", "broken"] {
        assert_eq!(
            (by(name).minecraft.clone(), by(name).loader.clone()),
            (None, None)
        );
    }
    // Without a recorded version, a version is still asked for; with one, it is not.
    assert!(import(by("neither"), "x", None)
        .unwrap_err()
        .contains("--minecraft"));
    // The Instances folder itself reads all of them the same way.
    let all = in_folder(&root.join("Instances"), None);
    assert_eq!(all, found);
    // A folder pointing at one instance reads it the same way.
    let one = in_folder(&root.join("Instances/neo"), None);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].minecraft.as_deref(), Some("1.21.1"));
    assert_eq!(one[0].loader, loader("neoforge", "21.1.133"));
    // The Modrinth App's profiles are left as they were.
    let profile = root.join("profiles/p");
    write(
        &profile.join("minecraftinstance.json"),
        r#"{"gameVersion": "1.21.1"}"#,
    );
    fs::create_dir_all(profile.join("mods")).unwrap();
    let modrinth = modrinth_app_profiles(&root);
    assert_eq!(modrinth[0].minecraft, None);
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn copying_an_instance_leaves_its_links_behind() {
    let root = scratch("links");
    let private = root.join("private.txt");
    fs::write(&private, "secret").unwrap();
    let game = root.join("game");
    fs::create_dir_all(game.join("config")).unwrap();
    fs::write(game.join("servers.dat"), "own").unwrap();
    std::os::unix::fs::symlink(&private, game.join("options.txt")).unwrap();
    std::os::unix::fs::symlink(&private, game.join("config/inner.txt")).unwrap();
    std::os::unix::fs::symlink(&root, game.join("saves")).unwrap();
    let found = Found {
        launcher: "Prism Launcher",
        name: "x".into(),
        minecraft: None,
        loader: None,
        game,
        shared: false,
    };
    let to = root.join("to");
    copy_game(&found, &to).unwrap();
    assert_eq!(fs::read_to_string(to.join("servers.dat")).unwrap(), "own");
    assert!(to.join("config").is_dir());
    for gone in ["options.txt", "config/inner.txt", "saves"] {
        assert!(to.join(gone).symlink_metadata().is_err(), "{gone}");
    }
    let _ = fs::remove_dir_all(&root);
}
