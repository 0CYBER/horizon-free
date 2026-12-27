use super::*;

fn target(name: &str) -> Target {
    Target::Instance {
        id: "own:雪 \"$() %;".into(),
        name: name.into(),
    }
}

fn offline(lib: &Library, target: &Target, remove: bool) -> Result<Outcome> {
    lib.change(
        target,
        remove,
        None,
        || Ok(false),
        |_| panic!("unexpected handoff"),
    )
}

fn setup(dir: &Path) -> PathBuf {
    let path = dir.join(".local/share/Steam/userdata/401/config");
    fs::create_dir_all(&path).unwrap();
    path.join("shortcuts.vdf")
}

fn library(home: &Path) -> Library<'_> {
    Library {
        home,
        exe: Path::new("/Games/Steam Deck/Horizon"),
        dir: home,
    }
}

#[test]
fn shortcuts_keep_their_ids_and_custom_fields_through_rename_and_removal() {
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    let path = setup(lib.home);
    let read = || fs::read(&path).unwrap();
    let game = target("雪 / $HOME \"a\";\nExec=oops");
    offline(&lib, &game, false).unwrap();
    let first = read();
    let shown = String::from_utf8_lossy(&first);
    assert!(shown.contains("Horizon — 雪 / $HOME \"a\"; Exec=oops\0"));
    assert!(shown.contains("Exe\0\"/Games/Steam Deck/Horizon\"\0"));
    assert!(shown.contains("StartDir\0\"/Games/Steam Deck\"\0"));
    assert!(shown.contains("LaunchOptions\0play --steam-instance=b3duOumbqiAiJCgpICU7\0"));
    offline(&lib, &game, false).unwrap();
    assert_eq!(read(), first);
    // A user-added binary field, custom artwork path and tag in Steam.
    let mut custom = first.clone();
    let end = custom.len() - 4;
    custom.splice(
        end..,
        b"\x01qui\0custom\0\x08\x02future\0\xff\0\0\0\x08\x08\x08"
            .iter()
            .copied(),
    );
    fs::write(&path, &custom).unwrap();
    offline(&lib, &target("Creative"), false).unwrap();
    let changed = read();
    let mut expected = custom.clone();
    let start = expected.windows(8).position(|w| w == b"AppName\0").unwrap() + 8;
    let end = expected[start..].iter().position(|b| *b == 0).unwrap() + start;
    expected.splice(start..end, "Horizon — Creative".bytes());
    assert_eq!(changed, expected);
    let other = Target::Instance {
        id: "own:b".into(),
        name: "Other".into(),
    };
    offline(&lib, &other, false).unwrap();
    offline(&lib, &Target::Launcher, false).unwrap();
    assert!(String::from_utf8_lossy(&read()).contains("LaunchOptions\0--steam-launcher\0"));
    offline(&lib, &other, true).unwrap();
    offline(&lib, &Target::Launcher, true).unwrap();
    assert_eq!(read(), changed);
    offline(&lib, &game, true).unwrap();
    assert_eq!(read(), b"\x00shortcuts\x00\x08\x08");
    assert!(fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|e| e.path().extension().is_some_and(|s| s == "bak")
            && fs::read(e.path()).unwrap() == custom));
}

#[test]
fn another_instance_can_use_a_renamed_instances_old_name() {
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    let path = setup(lib.home);
    offline(&lib, &target("Survival"), false).unwrap();
    offline(&lib, &target("Creative"), false).unwrap();
    let renamed = fs::read(&path).unwrap();
    let other = Target::Instance {
        id: "own:b".into(),
        name: "Survival".into(),
    };
    offline(&lib, &other, false).unwrap();
    let both = fs::read(&path).unwrap();
    assert!(both.starts_with(&renamed[..renamed.len() - 2]));
    assert!(String::from_utf8_lossy(&both).contains("Horizon — Survival"));
    offline(&lib, &other, true).unwrap();
    assert_eq!(fs::read(path).unwrap(), renamed);
}

#[test]
fn import_is_requested_once_and_never_writes_a_running_clients_library() {
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    let path = setup(lib.home);
    let game = target("Survival\nExec=other");
    lib.change(
        &game,
        false,
        None,
        || Ok(true),
        |desktop| {
            let file = fs::read_to_string(desktop)?;
            assert_eq!(
                file.lines()
                    .filter(|line| line.starts_with("Exec="))
                    .collect::<Vec<_>>(),
                ["Exec=\"/Games/Steam Deck/Horizon\" play --steam-instance=b3duOumbqiAiJCgpICU7"]
            );
            Ok(())
        },
    )
    .unwrap();
    for remove in [false, true] {
        assert!(lib
            .change(&game, remove, None, || Ok(true), |_| panic!())
            .is_err());
    }
    assert!(!path.exists());
}

#[test]
fn no_profile_or_more_than_one_never_picks_a_library() {
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    assert!(matches!(
        offline(&lib, &Target::Launcher, false),
        Err(Problem::Missing)
    ));
    let first = setup(lib.home);
    let second = lib.home.join(".local/share/Steam/userdata/803/config");
    fs::create_dir_all(&second).unwrap();
    let Outcome::Choose(names) = offline(&lib, &Target::Launcher, false).unwrap() else {
        panic!()
    };
    assert_eq!(names, ["401", "803"]);
    assert!(!first.exists());
    lib.change(
        &Target::Launcher,
        false,
        Some("803"),
        || Ok(false),
        |_| panic!(),
    )
    .unwrap();
    assert!(!first.exists());
    assert!(second.join("shortcuts.vdf").is_file());
}

#[test]
fn a_descriptor_inherited_during_an_edit_does_not_block_the_next_edit() {
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    let path = setup(lib.home);
    let file = File::open(path.parent().unwrap()).unwrap();
    // Like a concurrent fork before exec, a duplicate shares the open file description.
    let inherited = file.try_clone().unwrap();
    let lock = lock_profile(file).unwrap();
    assert!(matches!(
        offline(&lib, &Target::Launcher, false),
        Err(Problem::Conflict)
    ));
    assert!(!path.exists());
    drop(lock);
    offline(&lib, &Target::Launcher, false).unwrap();
    assert!(path.exists());
    drop(inherited);
}

#[test]
fn an_unreadable_or_changing_library_is_not_overwritten() {
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    let path = setup(lib.home);
    let dir = path.parent().unwrap();
    let broken = b"\0shortcuts\0\0";
    fs::write(&path, broken).unwrap();
    assert!(matches!(
        offline(&lib, &Target::Launcher, false),
        Err(Problem::Format)
    ));
    assert!(publish(dir, Some(broken), b"new", || Ok(true)).is_err());
    assert_eq!(fs::read(&path).unwrap(), broken);
    assert!(publish(dir, Some(broken), b"new", || {
        fs::write(&path, b"other")?;
        Ok(false)
    })
    .is_err());
    assert_eq!(fs::read(&path).unwrap(), b"other");
    let lock = File::open(dir).unwrap();
    lock.lock().unwrap();
    assert!(matches!(
        offline(&lib, &Target::Launcher, false),
        Err(Problem::Conflict)
    ));
    drop(lock);
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(dir.join("missing"), &path).unwrap();
    assert!(offline(&lib, &Target::Launcher, false).is_err());
    assert!(path.is_symlink());
}

#[test]
fn keep_a_foreign_game_byte_for_byte_and_reject_truncation_or_an_id_collision() {
    // Independent binary KeyValues fixture with mixed case, controller settings,
    // a non-UTF8 field and a custom icon outside Horizon's directory.
    let other = b"\x00shortcuts\0\x000\0\x02appid\0\x01\x02\x03\x84\x01appname\0Other\0\x01exe\0\"/bin/other\"\0\x01icon\0/custom.png\0\x01launchoptions\0--custom\0\x02AllowDesktopConfig\0\0\0\0\0\x01extra\0\xff\0\x00tags\0\x010\0Favorite\0\x08\x08\x08\x08";
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    let path = setup(lib.home);
    fs::write(&path, other).unwrap();
    offline(&lib, &Target::Launcher, false).unwrap();
    let added = fs::read(&path).unwrap();
    assert!(added.starts_with(&other[..other.len() - 2]));
    offline(&lib, &Target::Launcher, true).unwrap();
    assert_eq!(fs::read(&path).unwrap(), other);
    let entry = Target::Launcher.entry(lib.exe, lib.dir).unwrap();
    for length in 0..other.len() {
        assert!(vdf::edit(Some(&other[..length]), &entry, false).is_err());
    }
    let mut conflicting = other.to_vec();
    let start = conflicting
        .windows(6)
        .position(|w| w == b"appid\0")
        .unwrap()
        + 6;
    let app = added.windows(6).rposition(|w| w == b"appid\0").unwrap() + 6;
    conflicting[start..start + 4].copy_from_slice(&added[app..app + 4]);
    fs::write(&path, &conflicting).unwrap();
    assert!(matches!(
        offline(&lib, &Target::Launcher, false),
        Err(Problem::Conflict)
    ));
    assert_eq!(fs::read(&path).unwrap(), conflicting);
}

#[test]
fn a_replaced_launcher_at_the_same_path_needs_no_new_shortcut() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let exe = home.join("Horizon Launcher");
    fs::write(&exe, "before").unwrap();
    let lib = Library {
        home,
        exe: &exe,
        dir: home,
    };
    let path = setup(home);
    offline(&lib, &Target::Launcher, false).unwrap();
    let old = fs::read(&path).unwrap();
    let update = home.join("next");
    fs::write(&update, "after").unwrap();
    fs::rename(update, &exe).unwrap();
    offline(&lib, &Target::Launcher, false).unwrap();
    assert_eq!(fs::read(path).unwrap(), old);
}

#[test]
fn unsafe_targets_and_failed_live_imports_leave_the_library_alone() {
    let root = tempfile::tempdir().unwrap();
    let lib = library(root.path());
    let path = setup(lib.home);
    for exe in [
        "relative",
        "/Games/\"unquoted",
        "/Games/$(other)",
        "/Games/\nExec=other",
        "/Games/%command%",
    ] {
        assert!(matches!(
            Target::Launcher.entry(Path::new(exe), lib.dir),
            Err(Problem::Path)
        ));
    }
    let add = |fail| {
        lib.change(
            &Target::Launcher,
            false,
            None,
            || Ok(true),
            |_| {
                if fail {
                    Err(Problem::Running)
                } else {
                    Ok(())
                }
            },
        )
    };
    assert!(matches!(add(true), Err(Problem::Running)));
    assert!(add(false).is_ok());
    assert!(!path.exists());
    offline(&lib, &Target::Launcher, false).unwrap();
    let first = fs::read(&path).unwrap();
    let moved = Library {
        exe: Path::new("/Games/Another"),
        ..lib
    };
    for remove in [false, true] {
        assert!(matches!(
            offline(&moved, &Target::Launcher, remove),
            Err(Problem::Conflict)
        ));
    }
    assert_eq!(fs::read(path).unwrap(), first);
}

#[test]
fn steam_reports_a_failed_hook_but_preserves_the_games_exit_code() {
    let run = |hook: &str, status: &str| {
        let mut game = std::process::Command::new("/bin/sh");
        game.args(["-c", r#"exit "$1""#, "game", status]);
        let launch = crate::launch::Launch {
            pre_launch: hook.into(),
            ..Default::default()
        };
        play(game, &launch, |mut cmd| {
            Ok(cmd.output().unwrap().status.code().unwrap())
        })
    };
    assert!(run("exit 7", "0").unwrap_err().contains('7'));
    assert_eq!(run(r#"test "$1" = /bin/sh"#, "7").unwrap(), 7);
    assert_eq!(run("true", "0").unwrap(), 0);
    assert_eq!(run("", "7").unwrap(), 7);
}
