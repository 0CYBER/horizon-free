use super::*;
use std::fs;
use std::path::PathBuf;

const NOV_21: &str = "nightly-2026-11-21-aaaaaaa";
const NOV_22: &str = "nightly-2026-11-22-bbbbbbb";
const NOV_23: &str = "nightly-2026-11-23-ccccccc";
const NOV_24: &str = "nightly-2026-11-24-ddddddd";

/// Runs `test` again in its own process with its own homes; None in the process that started it.
fn own_home(test: &str) -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("HORIZON_TEST_HELD") {
        return Some(root.into());
    }
    let root = tempfile::tempdir().unwrap();
    assert!(std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--include-ignored",
            "--exact",
            &format!("held_update::tests::{test}")
        ])
        .env("HORIZON_TEST_HELD", root.path())
        .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
        .env("HORIZON_HOME", root.path().join("game"))
        .env(
            "HORIZON_LAUNCHER_LOCATION_FILE",
            root.path().join("location.json")
        )
        .status()
        .unwrap()
        .success());
    None
}

fn publish(tag: &str) {
    before_install(tag).unwrap();
    let dir = backend::version_dir(tag);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(backend::COMPLETE), "").unwrap();
}

/// `NOV_21` installed, and two own instances: `modded`, with the mod `ores` on, and `plain`.
fn two_instances(root: &Path) -> PathBuf {
    let own = root.join("game").join("instances");
    let modded = own.join("modded");
    fs::create_dir_all(modded.join("horizon-mods")).unwrap();
    fs::create_dir_all(own.join("plain")).unwrap();
    fs::write(modded.join("horizon-mods/ores.hmod"), "ores").unwrap();
    fs::write(modded.join("horizon-mods.txt"), "mod.ores:true\n").unwrap();
    publish(NOV_21);
    modded
}

fn plays(id: &str) -> String {
    instances::find(id).unwrap().resolve_version(None).unwrap()
}

fn unfit(id: &str) -> Unfit {
    Unfit {
        retry: false,
        id: id.into(),
        name: id.into(),
        version: "1.0".into(),
        why: "it uses the game's internals".into(),
    }
}

fn fitting(id: &str) -> Fitting {
    Fitting {
        id: id.into(),
        name: id.into(),
        from: "1.0".into(),
        to: "1.1".into(),
        wanted: true,
        ..Fitting::default()
    }
}

fn mods(fitting: Vec<Fitting>, unfit: Vec<Unfit>) -> Mods {
    Mods {
        total: 3,
        fitting,
        unfit,
        ..Mods::default()
    }
}

#[test]
fn an_instance_with_mods_moves_only_once_they_are_known_to_load() {
    let Some(root) = own_home("an_instance_with_mods_moves_only_once_they_are_known_to_load")
    else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    assert_eq!(plays("plain"), NOV_22);
    assert_eq!(plays("modded"), NOV_21);
    // Cleaning up old builds spares the one it stays on.
    let kept = instances::protected_versions(&backend::installed(), &backend::Settings::load());
    assert!(kept.unwrap().contains(&NOV_21.to_owned()));

    // Offline: it stays, and why is said.
    let waiting = settle_with(|_, _| Err("no connection".into()));
    assert_eq!(waiting[0].state, State::Unknown("no connection".into()));
    assert!(lines(&waiting[0]).join("\n").contains("no connection"));
    assert_eq!(plays("modded"), NOV_21);

    // Everything loads: it moves without a question.
    assert_eq!(settle_with(|_, _| Ok(Mods::default())), []);
    assert_eq!(plays("modded"), NOV_22);
}

#[test]
fn a_fitting_mod_from_an_earlier_release_keeps_the_nightly_hold_until_accepted() {
    let Some(root) =
        own_home("a_fitting_mod_from_an_earlier_release_keeps_the_nightly_hold_until_accepted")
    else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    let mut waiting = settle_with(|_, _| {
        Ok(Mods {
            total: 1,
            checked: vec![Checked {
                id: "ores".into(),
                name: "Ores".into(),
                version: "1.0.0".into(),
                earlier_game: Some("26.2".into()),
                ..Checked::default()
            }]
            .into(),
            ..Mods::default()
        })
    });
    let waiting = waiting.pop().expect("the earlier release needs a decision");
    assert!(lines(&waiting)
        .join("\n")
        .contains("Made for Minecraft 26.2"));
    let State::Ask(check) = waiting.state else {
        panic!("the player wasn't asked to keep the earlier release");
    };
    assert_eq!(plays("modded"), NOV_21);
    assert!(check.mods.fitting.is_empty());
    assert!(check.mods.unfit.is_empty());
    let before = fs::read(home.join("horizon-mods/ores.hmod")).unwrap();
    let outcome = update_with("modded", &check, |_, mods, before| before(mods)).unwrap();
    assert!(matches!(outcome, Outcome::Done));
    assert_eq!(plays("modded"), NOV_22);
    assert_eq!(
        fs::read(home.join("horizon-mods/ores.hmod")).unwrap(),
        before
    );
}

#[test]
fn an_unreadable_inventory_preserves_the_hold_and_stay_until_it_can_be_checked() {
    let Some(root) =
        own_home("an_unreadable_inventory_preserves_the_hold_and_stay_until_it_can_be_checked")
    else {
        return;
    };
    let home = two_instances(&root);
    let switches = home.join("horizon-mods.txt");
    fs::write(&switches, [0xff]).unwrap();
    publish(NOV_22);
    assert_eq!(plays("plain"), NOV_22);
    assert_eq!(plays("modded"), NOV_21);
    stay("modded", NOV_22).unwrap();
    let unknown = |path: &Path| {
        let waiting = settle();
        assert!(matches!(&waiting[0].state, State::Unknown(why)
            if why.contains(&path.display().to_string())));
        assert_eq!(plays("modded"), NOV_21);
        assert_eq!(
            instances::find("modded").unwrap().held.stayed.as_deref(),
            Some(NOV_22)
        );
    };
    unknown(&switches);
    fs::write(&switches, "mod.ores:true\n").unwrap();
    fs::remove_dir_all(home.join("horizon-mods")).unwrap();
    for folder in ["horizon-mods", crate::native_mods::INSTALLED] {
        let path = home.join(folder);
        fs::write(&path, "not a directory").unwrap();
        unknown(&path);
        fs::remove_file(path).unwrap();
    }
    assert!(settle().is_empty());
    assert_eq!(plays("modded"), NOV_22);
}

#[test]
fn staying_is_remembered_for_that_build_and_a_newer_one_asks_again() {
    let Some(root) = own_home("staying_is_remembered_for_that_build_and_a_newer_one_asks_again")
    else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let check = |_: &Path, _: &str| Ok(mods(vec![], vec![unfit("ores")]));
    let state = |check: &dyn Fn(&Path, &str) -> Result<Mods, String>| {
        settle_with(check).pop().map(|w| (w.to, w.state))
    };
    assert!(matches!(state(&check), Some((to, State::Ask(_))) if to == NOV_22));
    stay("modded", NOV_22).unwrap();
    assert!(matches!(state(&check), Some((_, State::Stayed(_)))));
    assert_eq!(plays("modded"), NOV_21);

    publish(NOV_23);
    assert!(matches!(state(&check), Some((to, State::Ask(_))) if to == NOV_23));
    assert_eq!(plays("modded"), NOV_21);
    // An author's update that fits ends the wait, whatever was answered.
    stay("modded", NOV_23).unwrap();
    assert_eq!(state(&|_, _| Ok(Mods::default())), None);
    assert_eq!(plays("modded"), NOV_23);
}

#[test]
fn updating_anyway_keeps_the_mods_and_asks_only_about_new_ones_later() {
    let Some(root) = own_home("updating_anyway_keeps_the_mods_and_asks_only_about_new_ones_later")
    else {
        return;
    };
    let modded = two_instances(&root);
    publish(NOV_22);
    let both = || mods(vec![fitting("maps"), fitting("tools")], vec![unfit("ores")]);
    let Some(State::Ask(check)) = settle_with(|_, _| Ok(both())).pop().map(|w| w.state) else {
        panic!("not asked");
    };
    // A version that was promised can't be installed: nothing moves, and nothing was agreed to.
    let before = instances::find("modded").unwrap().held;
    let failing = |_: &Path, _: &Mods, _: Before<'_>| {
        let failed = vec![("tools".to_owned(), "no space".to_owned())];
        Err(NotInstalled::Failed(failed))
    };
    let Ok(Outcome::Failed(failed)) = update_with("modded", &check, failing) else {
        panic!("didn't fail");
    };
    assert_eq!(failed.said, ["tools wasn't updated: no space"]);
    assert_eq!(plays("modded"), NOV_21);
    assert_eq!(instances::find("modded").unwrap().held, before);
    assert!(matches!(
        settle_with(|_, _| Ok(both()))[0].state,
        State::Ask(_)
    ));
    // Going on without it is the player's own choice, with the other version still installed.
    let left_out: Vec<_> = failed
        .plan
        .mods
        .unfit
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(left_out, ["ores", "tools"]);
    let done = update_with("modded", &failed.plan, |_, mods, before| {
        assert_eq!(mods.fitting, [fitting("maps")]);
        before(mods)
    });
    assert_eq!(done, Ok(Outcome::Done));
    assert_eq!(plays("modded"), NOV_22);
    assert!(modded.join("horizon-mods/ores.hmod").is_file());

    // The same mods still don't load on the next build: that was answered.
    publish(NOV_23);
    let known = || Ok(mods(vec![], vec![unfit("ores"), unfit("tools")]));
    assert_eq!(settle_with(|_, _| known()), []);
    assert_eq!(plays("modded"), NOV_23);
    // Another one that stops loading wasn't.
    publish(NOV_24);
    let waiting = settle_with(|_, _| Ok(mods(vec![], vec![unfit("ores"), unfit("maps")])));
    assert!(matches!(waiting[0].state, State::Ask(_)));
    assert_eq!(plays("modded"), NOV_23);
    // Choosing the newest build by hand ends the hold.
    instances::use_version_for("modded", NOV_24).unwrap();
    assert_eq!(plays("modded"), NOV_24);
}

/// The release list says `tag` came out on Nov 21 at `time`.
fn came_out(tag: &str, time: &str) {
    nightly::note_published(&[backend::Release {
        tag: tag.into(),
        name: String::new(),
        body: String::new(),
        date: "2026-11-21".into(),
        time: time.into(),
        asset: None,
        withdrawn: false,
        prerelease: false,
        nightly: Some("nightly".into()),
        minecraft: None,
    }]);
}

#[test]
fn a_second_nightly_of_the_same_day_is_asked_about_too() {
    let Some(root) = own_home("a_second_nightly_of_the_same_day_is_asked_about_too") else {
        return;
    };
    // Later that day each, with a tag that sorts lower.
    let (evening, night) = ("nightly-2026-11-21-2222222", "nightly-2026-11-21-1111111");
    came_out(NOV_21, "08:00");
    two_instances(&root);
    came_out(evening, "18:00");
    publish(evening);
    assert_eq!(plays("plain"), evening);
    assert_eq!(plays("modded"), NOV_21);
    assert_eq!(settle_with(|_, _| Ok(Mods::default())), []);
    assert_eq!(plays("modded"), evening);

    // Its time is only known once it is installed.
    publish(night);
    assert_eq!(plays("plain"), evening);
    came_out(night, "23:00");
    assert_eq!(plays("plain"), night);
    assert_eq!(plays("modded"), evening);
}

#[test]
fn a_mod_that_fits_again_is_asked_about_when_it_breaks_later() {
    let Some(root) = own_home("a_mod_that_fits_again_is_asked_about_when_it_breaks_later") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let broken = || Ok(mods(vec![], vec![unfit("ores")]));
    let Some(State::Ask(check)) = settle_with(|_, _| broken()).pop().map(|w| w.state) else {
        panic!("not asked");
    };
    update_with("modded", &check, |_, mods, before| before(mods)).unwrap();
    publish(NOV_23);
    assert_eq!(settle_with(|_, _| Ok(Mods::default())), []);
    assert_eq!(plays("modded"), NOV_23);
    publish(NOV_24);
    let waiting = settle_with(|_, _| broken());
    assert!(matches!(waiting[0].state, State::Ask(_)));
    assert_eq!(plays("modded"), NOV_23);
}

#[test]
fn a_build_is_not_installed_when_the_hold_cannot_be_saved() {
    let Some(root) = own_home("a_build_is_not_installed_when_the_hold_cannot_be_saved") else {
        return;
    };
    two_instances(&root);
    let store = root.join("launcher/instances.json");
    fs::write(&store, "damaged").unwrap();
    let release = backend::Release {
        tag: NOV_22.into(),
        name: String::new(),
        body: String::new(),
        date: String::new(),
        time: String::new(),
        asset: None,
        withdrawn: false,
        prerelease: false,
        nightly: None,
        minecraft: None,
    };
    let refused = backend::install(&release, |_| {}).unwrap_err();
    assert!(refused.contains("wasn't installed"), "{refused}");
    // Once it can be, the next try holds the instance.
    fs::remove_file(&store).unwrap();
    publish(NOV_22);
    assert_eq!(plays("modded"), NOV_21);
}

/// Going on is the player's answer to what a check found: without one there is nothing to answer.
#[test]
fn a_check_that_could_not_be_made_never_lets_the_instance_go() {
    let Some(root) = own_home("a_check_that_could_not_be_made_never_lets_the_instance_go") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    for without_failed in [false, true] {
        let offline = |_: &Path, _: &str| Err("no connection".to_owned());
        let said = update_named_with("modded", without_failed, offline, &|_, _| {}).unwrap_err();
        assert!(said.contains("no connection"), "{said}");
        assert_eq!(plays("modded"), NOV_21);
    }
}

/// The versions of `maps` the browser's list in `home` has.
fn list_maps(home: &Path, version: &str) {
    let list = serde_json::json!({"entries": [{
        "source": "horizon", "project": "maps", "slug": "maps", "title": "Maps", "kind": "mod",
        "version": version, "number": version, "file": "horizon-mods/maps.hmod",
        "checksum": "SHA-256:00", "page": "",
    }]});
    fs::write(home.join("mod-browser.json"), list.to_string()).unwrap();
}

#[test]
fn an_update_cut_short_is_finished_or_taken_back_at_the_next_start() {
    let Some(root) = own_home("an_update_cut_short_is_finished_or_taken_back_at_the_next_start")
    else {
        return;
    };
    let modded = two_instances(&root);
    list_maps(&modded, "1.0");
    publish(NOV_22);
    let found = |_: &Path, _: &str| Ok(mods(vec![fitting("maps")], vec![unfit("ores")]));
    let Some(State::Ask(check)) = settle_with(found).pop().map(|w| w.state) else {
        panic!("not asked");
    };
    let record = modded.join("mod-browser/update.json");
    let cut = |placed: bool| {
        let update = || {
            update_with("modded", &check, |home, mods, before| {
                before(mods).unwrap();
                if placed {
                    list_maps(home, "1.1");
                }
                panic!("cut short")
            })
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(update)).unwrap_err();
        assert!(record.is_file());
        finish_started();
        assert!(!record.exists());
    };
    let held = instances::find("modded").unwrap().held;
    // Before the files change: the instance is held as it was.
    cut(false);
    assert_eq!(plays("modded"), NOV_21);
    assert_eq!(instances::find("modded").unwrap().held, held);
    // After, but the power went before the move was on disk: it is made up for.
    let store = root.join("launcher/instances.json");
    let before_move = fs::read(&store).unwrap();
    let lost = || {
        update_with("modded", &check, |home, mods, before| {
            before(mods).unwrap();
            list_maps(home, "1.1");
            panic!("cut short")
        })
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(lost)).unwrap_err();
    fs::write(&store, &before_move).unwrap();
    finish_started();
    assert_eq!(plays("modded"), NOV_22);
    fs::write(&store, before_move).unwrap();
    list_maps(&modded, "1.0");
    // After: it is on the new build with them.
    cut(true);
    assert_eq!(plays("modded"), NOV_22);
    let without = instances::find("modded").unwrap().held.without;
    assert_eq!(without, ["ores 1.0"]);
}

/// Saves `folder` in `home` as the world `name`, last played with the mod `ores`.
fn world(home: &Path, folder: &str, name: &str) -> PathBuf {
    use horizon_platform::world::nbt::{self, Tag};
    let dir = home.join("saves").join(folder);
    fs::create_dir_all(&dir).unwrap();
    let text = |s: &str| Tag::String(s.into());
    let list = Tag::List(vec![Tag::compound([("ModId", text("ores"))])]);
    let root = nbt::NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("Data", Tag::compound([("LevelName", text(name))])),
            ("fml", Tag::compound([("LoadingModList", list)])),
        ]),
    };
    let bytes = nbt::write_named(&root, nbt::Limits::default()).unwrap();
    fs::write(dir.join("level.dat"), bytes).unwrap();
    dir
}

#[test]
fn incomplete_world_metadata_keeps_the_working_build_selected() {
    let Some(root) = own_home("incomplete_world_metadata_keeps_the_working_build_selected") else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    let drops = |_: &Path, _: &str| {
        let mut ores = fitting("ores");
        ores.drops = true;
        Ok(mods(vec![ores], vec![]))
    };
    // No saves at preview time. A damaged save appears before the switch.
    let check = judge(&instances::find("modded").unwrap(), NOV_21, NOV_22, drops).unwrap();
    assert!(check.worlds.is_empty());
    let dir = world(&home, "mine", "Mine");
    let dat = dir.join("level.dat");
    let old = dir.join("level.dat_old");
    fs::rename(&dat, &old).unwrap();
    fs::write(&dat, b"damaged").unwrap();
    let error = update_with("modded", &check, |_, mods, before| before(mods)).unwrap_err();
    assert!(error.contains(&dat.display().to_string()), "{error}");
    assert_eq!(plays("modded"), NOV_21);
    assert!(!home.join("backups").exists());

    // A readable main file does not rule out additional mods in the backup.
    fs::remove_file(&dat).unwrap();
    assert_eq!(
        world_names(&at_stake(&home, &check.mods).unwrap()),
        ["Mine"]
    );
    fs::rename(&old, &dat).unwrap();
    fs::write(&old, b"damaged").unwrap();
    let waiting = settle_with(drops);
    assert!(
        matches!(&waiting[0].state, State::Unknown(why) if why.contains(&old.display().to_string()))
    );
    assert_eq!(plays("modded"), NOV_21);
    assert_eq!(world_names(&worlds::list(&home)), ["Mine"]);

    // Without a content loss, the broken save does not hold up the update.
    assert!(settle_with(|_, _| Ok(Mods::default())).is_empty());
    assert_eq!(plays("modded"), NOV_22);
}

/// The worlds are listed again right before the backup: one made since the check is asked about
/// first, one renamed since is still backed up, and one that can't be stops the update.
#[test]
fn a_world_at_stake_is_backed_up_or_nothing_is_updated() {
    let Some(root) = own_home("a_world_at_stake_is_backed_up_or_nothing_is_updated") else {
        return;
    };
    let modded = two_instances(&root);
    publish(NOV_22);
    world(&modded, "hills", "Hollow Hills");
    let found = |_: &Path, _: &str| Ok(mods(vec![], vec![unfit("ores")]));
    let Some(State::Ask(check)) = settle_with(found).pop().map(|w| w.state) else {
        panic!("not asked");
    };
    assert_eq!(world_names(&check.worlds), ["Hollow Hills"]);
    let try_it = |check: &Check| update_with("modded", check, |_, mods, before| before(mods));

    let lakes = world(&modded, "lakes", "Lakes");
    let Ok(Outcome::Changed(now)) = try_it(&check) else {
        panic!("not asked again");
    };
    let mut names = world_names(&now.worlds);
    names.sort();
    assert_eq!(names, ["Hollow Hills", "Lakes"]);
    assert_eq!(plays("modded"), NOV_21);
    assert!(!modded.join("backups").exists());
    fs::remove_dir_all(&lakes).unwrap();

    world(&modded, "hills", "Renamed");
    let lock = modded.join("saves/hills/session.lock");
    fs::create_dir(&lock).unwrap();
    let refused = try_it(&check).unwrap_err();
    assert!(refused.contains("Renamed"), "{refused}");
    assert_eq!(plays("modded"), NOV_21);
    fs::remove_dir(&lock).unwrap();
    assert_eq!(try_it(&check), Ok(Outcome::Done));
    assert_eq!(plays("modded"), NOV_22);
    assert_eq!(fs::read_dir(modded.join("backups")).unwrap().count(), 1);
}

#[test]
fn renaming_an_instance_keeps_the_answer_to_stay() {
    let Some(root) = own_home("renaming_an_instance_keeps_the_answer_to_stay") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    stay("modded", NOV_22).unwrap();
    instances::edit("modded", |meta| meta.name = Some("Other".into())).unwrap();
    assert_eq!(plays("modded"), NOV_21);
}

/// Trying again does what was tried, not what a check found meanwhile; the window shows what going
/// on without the failed mod does.
#[test]
fn trying_again_keeps_the_plan_that_was_shown() {
    let plan = |mods| Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods,
        worlds: Vec::new(),
    };
    let tried = plan(mods(vec![fitting("maps")], vec![]));
    let left = plan(mods(vec![], vec![unfit("maps")]));
    let failed = Failed {
        said: vec!["maps".into()],
        count: 1,
        plan: left.clone(),
    };
    let again = Again::of("modded", &tried, Outcome::Failed(failed)).unwrap();
    assert_eq!((&again.check, again.shown()), (&tried, &left));
    // A plan that changed is shown as it is now, and that is what the next yes is for.
    let again = Again::of("modded", &tried, Outcome::Changed(left.clone())).unwrap();
    assert_eq!((&again.check, again.shown()), (&left, &left));
    assert_eq!(Again::of("modded", &tried, Outcome::Done), None);
}

/// The player picks a build for the instance while the update's mods are downloaded: nothing is
/// installed for the build it was going to.
#[test]
fn a_version_picked_during_the_download_stops_the_update() {
    let Some(root) = own_home("a_version_picked_during_the_download_stops_the_update") else {
        return;
    };
    let modded = two_instances(&root);
    list_maps(&modded, "1.0");
    publish(NOV_22);
    let found = |_: &Path, _: &str| Ok(mods(vec![fitting("maps")], vec![]));
    let Some(State::Ask(check)) = settle_with(found).pop().map(|w| w.state) else {
        panic!("not asked");
    };
    let list = fs::read(modded.join("mod-browser.json")).unwrap();
    let done = update_with("modded", &check, |home, mods, before| {
        instances::use_version_for("modded", NOV_21).unwrap();
        before(mods)?;
        list_maps(home, "1.1");
        Ok(())
    });
    assert!(done.is_err(), "{done:?}");
    assert_eq!(fs::read(modded.join("mod-browser.json")).unwrap(), list);
    assert_eq!(plays("modded"), NOV_21);
    assert!(!modded.join("mod-browser/update.json").exists());
}

/// The new mods and the new build come together, whichever of the two can't be saved.
#[test]
fn mods_and_build_never_disagree_after_a_failed_update() {
    let Some(root) = own_home("mods_and_build_never_disagree_after_a_failed_update") else {
        return;
    };
    let modded = two_instances(&root);
    list_maps(&modded, "1.0");
    publish(NOV_22);
    let found = |_: &Path, _: &str| Ok(mods(vec![fitting("maps")], vec![unfit("ores")]));
    let Some(State::Ask(check)) = settle_with(found).pop().map(|w| w.state) else {
        panic!("not asked");
    };
    let held = instances::find("modded").unwrap().held;
    let list = fs::read(modded.join("mod-browser.json")).unwrap();
    let as_before = || {
        assert_eq!(fs::read(modded.join("mod-browser.json")).unwrap(), list);
        assert_eq!(plays("modded"), NOV_21);
        assert_eq!(instances::find("modded").unwrap().held, held);
        assert!(!modded.join("mod-browser/update.json").exists());
    };
    // The build can't be saved.
    let store = root.join("launcher/instances.json");
    let saved = fs::read(&store).unwrap();
    let done = update_with("modded", &check, |home, mods, before| {
        fs::write(&store, "damaged").unwrap();
        before(mods)?;
        list_maps(home, "1.1");
        Ok(())
    });
    assert!(done.is_err(), "{done:?}");
    fs::write(&store, saved).unwrap();
    as_before();
    // The mod files can't be put in place.
    let done = update_with("modded", &check, |_, mods, before| {
        before(mods)?;
        Err(NotInstalled::Stopped("no space".into()))
    });
    assert_eq!(done, Err("no space".into()));
    as_before();
}

/// An instance gets its first mod while a new build downloads: it is asked about like any other.
#[cfg(target_os = "linux")]
#[test]
fn a_mod_turned_on_during_a_build_download_holds_the_instance() {
    let Some(root) = own_home("a_mod_turned_on_during_a_build_download_holds_the_instance") else {
        return;
    };
    two_instances(&root);
    let plain = root.join("game/instances/plain");
    before_install(NOV_22).unwrap();
    crate::native_mods::tests::on_step(move |step| {
        if step == "downloaded" {
            fs::create_dir_all(plain.join("horizon-mods")).unwrap();
            fs::write(plain.join("horizon-mods/maps.hmod"), "maps").unwrap();
            crate::browser::java::set_enabled(&plain, "maps", true).unwrap();
        }
        Ok(())
    });
    crate::native_mods::tests::install_release(NOV_22, "new").unwrap();
    assert_eq!(plays("plain"), NOV_21);
}

/// The removed default instance gets no new build unasked either: it is held back when it returns.
#[test]
fn the_removed_default_is_held_back_when_it_returns() {
    let Some(root) = own_home("the_removed_default_is_held_back_when_it_returns") else {
        return;
    };
    let modded = two_instances(&root);
    fs::remove_file(modded.join("horizon-mods.txt")).unwrap();
    let home = root.join("game");
    fs::create_dir_all(home.join("horizon-mods")).unwrap();
    fs::write(home.join("horizon-mods/maps.hmod"), "maps").unwrap();
    fs::write(home.join("horizon-mods.txt"), "mod.maps:true\n").unwrap();
    assert_eq!(plays("horizon"), NOV_21);
    instances::delete("horizon").unwrap();
    publish(NOV_22);
    assert!(instances::removed_default().is_some());
    // The build it was played in is spared until then.
    let kept = instances::protected_versions(&backend::installed(), &backend::Settings::load());
    assert!(kept.unwrap().contains(&NOV_21.to_owned()));
    instances::restore_default().unwrap();
    assert_eq!(plays("horizon"), NOV_21);
    let broken = |_: &Path, _: &str| Ok(mods(vec![], vec![unfit("maps")]));
    let waiting = settle_with(broken);
    let asked = waiting.iter().find(|w| w.id == "horizon").unwrap();
    assert!(matches!(asked.state, State::Ask(_)));
}

/// A build that arrives while an instance moves to the one before it wasn't checked with its mods.
#[test]
fn a_build_installed_while_an_instance_moves_is_asked_about() {
    let Some(root) = own_home("a_build_installed_while_an_instance_moves_is_asked_about") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    // The next build's last look at the instances comes before the move is saved, and the build
    // itself after it.
    before_install(NOV_23).unwrap();
    assert_eq!(settle_with(|_, _| Ok(Mods::default())), []);
    assert_eq!(plays("modded"), NOV_22);
    let dir = backend::version_dir(NOV_23);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(backend::COMPLETE), "").unwrap();
    assert_eq!(plays("plain"), NOV_23);
    assert_eq!(plays("modded"), NOV_22);
    let waiting = settle_with(|_, _| Ok(mods(vec![], vec![unfit("ores")])));
    assert!(matches!(waiting[0].state, State::Ask(_)));
}

/// A native build and the mods that change with it come together, with the worlds backed up, or
/// the instance keeps both what it played and its mods.
#[test]
fn a_native_build_and_its_mods_come_together_or_not_at_all() {
    let Some(root) = own_home("a_native_build_and_its_mods_come_together_or_not_at_all") else {
        return;
    };
    let modded = two_instances(&root);
    list_maps(&modded, "1.0");
    publish(NOV_22);
    world(&modded, "hills", "Hollow Hills");
    let lakes = world(&modded, "lakes", "Lakes");
    let built = "native-new";
    // What `built` was made of, by its record.
    let made_of = |mods: serde_json::Value| {
        let dir = backend::version_dir(built);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(backend::COMPLETE), "").unwrap();
        let record = serde_json::json!({"mods": mods, "left_out": []});
        fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
    };
    made_of(serde_json::json!([]));
    let after = NativeAfter {
        home: tempfile::tempdir().unwrap(),
        mods: Vec::new(),
    };
    let check = Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods: mods(vec![fitting("maps")], vec![unfit("ores")]),
        worlds: worlds::list(&modded),
    };
    let list = || fs::read_to_string(modded.join("mod-browser.json")).unwrap();
    let (as_listed, record) = (list(), modded.join("mod-browser/update.json"));
    // Held back from the newer build, or on an older native build.
    for version in [None, Some("native-old".to_owned())] {
        instances::edit("modded", |meta| meta.version = version.clone()).unwrap();
        if version.is_none() {
            instances::edit("modded", |meta| meta.held.on = Some(NOV_21.into())).unwrap();
        }
        let was = instances::find("modded").unwrap();
        let same = || {
            let now = instances::find("modded").unwrap();
            assert_eq!(
                (now.version, now.held),
                (was.version.clone(), was.held.clone())
            );
            assert_eq!(list(), as_listed);
            assert!(!record.exists());
        };
        let switch = |install: &dyn Fn(&Path, &Mods, Before<'_>) -> Result<(), NotInstalled>| {
            switch_native_with(&was, &check, &after, &BackUp::Ask, built, install)
        };
        // The mod files can't be put in place.
        let failed = switch(&|_, mods, before| {
            before(mods)?;
            assert_eq!(
                instances::find("modded").unwrap().version.as_deref(),
                Some(built)
            );
            Err(NotInstalled::Stopped("no space".into()))
        });
        assert_eq!(failed, Err("no space".into()));
        same();
        // The player chose Latest in between: neither the version nor the hold comes back.
        let chose = switch(&|_, mods, before| {
            before(mods)?;
            instances::edit("modded", |meta| meta.version = None).unwrap();
            Err(NotInstalled::Stopped("no space".into()))
        });
        assert_eq!(chose, Err("no space".into()));
        let now = instances::find("modded").unwrap();
        assert_eq!((now.version, now.held.on), (None, None));
        instances::edit("modded", |meta| meta.version = was.version.clone()).unwrap();
        instances::edit("modded", |meta| meta.held = was.held.clone()).unwrap();
        // The launcher ends in between.
        let cut = std::panic::AssertUnwindSafe(|| {
            switch(&|_, mods, before| {
                before(mods).unwrap();
                panic!("cut short")
            })
        });
        std::panic::catch_unwind(cut).unwrap_err();
        assert!(record.is_file());
        finish_started();
        same();
        // The mods are in place, but the power went before the instance's move was on disk.
        let store = root.join("launcher/instances.json");
        let before_move = fs::read(&store).unwrap();
        let cut = std::panic::AssertUnwindSafe(|| {
            switch(&|home, mods, before| {
                before(mods).unwrap();
                list_maps(home, "1.1");
                panic!("cut short")
            })
        });
        std::panic::catch_unwind(cut).unwrap_err();
        fs::write(&store, &before_move).unwrap();
        finish_started();
        let now = instances::find("modded").unwrap();
        assert_eq!(now.version.as_deref(), Some(built));
        assert!(!record.exists());
        fs::write(&store, before_move).unwrap();
        list_maps(&modded, "1.0");
    }
    let place = |home: &Path, mods: &Mods, before: Before<'_>| {
        before(mods)?;
        list_maps(home, "1.1");
        Ok(())
    };
    let done = |after: &NativeAfter| {
        let was = instances::find("modded").unwrap();
        switch_native_with(&was, &check, after, &BackUp::Ask, built, place)
    };
    // Another native mod was turned on while it was built, or it was made of another file.
    let native = modded.join(crate::native_mods::INSTALLED);
    fs::create_dir_all(&native).unwrap();
    fs::write(native.join("gems.hmod"), "gems").unwrap();
    assert_eq!(done(&after), Err(changed().into()));
    fs::remove_file(native.join("gems.hmod")).unwrap();
    made_of(serde_json::json!([{"id": "maps", "version": "1.1", "sha256": "other"}]));
    let maps = NativeAfter {
        home: tempfile::tempdir().unwrap(),
        mods: vec![("maps".into(), "1.1".into(), Some("asked".into()))],
    };
    assert_eq!(done(&maps), Err(changed().into()));
    assert_eq!(list(), as_listed);
    made_of(serde_json::json!([]));

    // The player picked another version meanwhile.
    let was = instances::find("modded").unwrap();
    instances::use_version_for("modded", NOV_21).unwrap();
    assert!(switch_native_with(&was, &check, &after, &BackUp::Ask, built, place).is_err());
    assert_eq!(plays("modded"), NOV_21);
    assert_eq!(list(), as_listed);

    fs::remove_dir_all(modded.join("backups")).unwrap();
    let was = instances::find("modded").unwrap();
    // One the build stopped on, for a mod that didn't compile, was agreed to as well.
    let worlds = check.worlds.clone();
    let hills = worlds.iter().filter(|w| w.path != lakes).cloned().collect();
    let plan = Check {
        worlds: hills,
        ..check.clone()
    };
    let agreed = |worlds: &[World]| {
        let pairs: Vec<_> = worlds
            .iter()
            .map(|w| (w, vec!["ores".to_owned()]))
            .collect();
        BackUp::shown(&pairs)
    };
    let refused = switch_native_with(&was, &plan, &after, &agreed(&worlds), built, place);
    assert_eq!(
        refused,
        Err(changed().into()),
        "a world the plan didn't name"
    );
    // Saved without such a mod, it is only backed up because that was agreed to.
    let mods = mods(vec![fitting("maps")], vec![]);
    let plan = Check {
        mods,
        worlds: Vec::new(),
        ..check
    };
    switch_native_with(&was, &plan, &after, &agreed(&worlds), built, place).unwrap();
    let now = instances::find("modded").unwrap();
    assert_eq!(now.version.as_deref(), Some(built));
    assert!(list().contains("1.1"));
    assert!(!record.exists());
    assert_eq!(fs::read_dir(modded.join("backups")).unwrap().count(), 2);
}

/// A rollback is one write, so a crash can't leave an instance on Latest without its hold.
#[test]
fn one_edit_brings_back_the_version_and_its_hold() {
    let Some(root) = own_home("one_edit_brings_back_the_version_and_its_hold") else {
        return;
    };
    two_instances(&root);
    let hold = instances::Held {
        previous_native: None,
        native_follows: None,
        on: Some(NOV_21.into()),
        stayed: Some(NOV_22.into()),
        without: vec!["ores 1.0".into()],
    };
    let started = Started {
        held: hold.clone(),
        mods: Vec::new(),
        build: Some((None, "native-new".into())),
        then: None,
        unpinned: None,
    };
    instances::edit("modded", |meta| meta.version = Some("native-new".into())).unwrap();
    // As the one edit of a rollback does it, whatever comes after.
    let now = instances::edit("modded", |meta| take_back(meta, &started)).unwrap();
    assert_eq!((now.version, now.held), (None, hold));
    // A choice of the player's still ends the hold.
    let now = instances::edit("modded", |meta| meta.version = Some(NOV_21.into())).unwrap();
    assert_eq!(now.held.on, None);
}

/// While the permission question is open, the instance can be moved or
/// deleted: the update it was asked for is then refused.
#[test]
fn an_update_is_only_for_the_instance_as_it_was() {
    let Some(root) = own_home("an_update_is_only_for_the_instance_as_it_was") else {
        return;
    };
    two_instances(&root);
    instances::edit("modded", |meta| meta.version = Some("native-old".into())).unwrap();
    let was = instances::find("modded").unwrap();
    assert_eq!(unchanged(&was), Ok(()));
    instances::edit("modded", |meta| meta.name = Some("Renamed".into())).unwrap();
    assert_eq!(
        unchanged(&was),
        Ok(()),
        "a new name changes nothing it plays"
    );

    instances::edit("modded", |meta| meta.version = Some(NOV_21.into())).unwrap();
    assert!(unchanged(&was).is_err());
    instances::edit("modded", |meta| meta.version = was.version.clone()).unwrap();
    assert_eq!(unchanged(&was), Ok(()));
    fs::remove_dir_all(&was.home).unwrap();
    assert!(unchanged(&was).is_err());
}

#[test]
fn a_patch_warns_without_holding_back_otherwise_ready_mods() {
    let Some(root) = own_home("a_patch_warns_without_holding_back_otherwise_ready_mods") else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    world(&home, "hills", "Hollow Hills");
    let found = |_: &Path, _: &str| {
        Ok(Mods {
            total: 2,
            checked: vec![
                Checked {
                    id: "ores".into(),
                    name: "Ores".into(),
                    version: "1".into(),
                    patch: true,
                    untested: true,
                    earlier_game: None,
                },
                Checked {
                    id: "maps".into(),
                    name: "Maps".into(),
                    version: "1".into(),
                    patch: false,
                    untested: true,
                    earlier_game: None,
                },
            ]
            .into(),
            trials: vec![("ores".into(), "1".into())],
            ..Mods::default()
        })
    };
    let blocked = |p: &Path, tag: &str| {
        let mut mods = found(p, tag)?;
        mods.unfit.push(unfit("maps"));
        Ok(mods)
    };
    let State::Ask(check) = settle_with(blocked).pop().unwrap().state else {
        panic!("a patch must not hide another mod's refusal")
    };
    assert_eq!(check.worlds, [], "no backup for a mod that is only tried");
    stay("modded", NOV_22).unwrap();
    assert!(matches!(settle_with(blocked)[0].state, State::Stayed(_)));
    assert_eq!(plays("modded"), NOV_21);
    let note = lines(&settle_with(found)[0]).join("\n");
    assert_eq!(plays("modded"), NOV_22);
    assert!(
        note.contains("Ores: it changes the game's own code")
            && note.contains("Not tested with this game: Maps"),
        "{note}"
    );
}

#[test]
fn an_update_asks_about_a_tried_mod_only_when_the_build_dropped_it() {
    let Some(root) = own_home("an_update_asks_about_a_tried_mod_only_when_the_build_dropped_it")
    else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    let folder = home.join(crate::native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("memo.hmod");
    native_status::tests::write_memo_bundle(&file, "1", std::time::SystemTime::now());
    fs::write(home.join("horizon-mods.txt"), "mod.memo:true\n").unwrap();
    let sha = native_status::digest_of_archive(&file).unwrap();
    crate::native_mods::tests::save_world(&home, "Hollow Hills", "memo");
    let was = instances::find("modded").unwrap();
    let plan = judge(&was, NOV_21, NOV_22, |_, _| {
        Ok(Mods {
            total: 1,
            trials: vec![("memo".into(), "1".into())],
            ..Mods::default()
        })
    })
    .unwrap();
    let built = "native-tried";
    let dir = backend::version_dir(built);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(backend::COMPLETE), "").unwrap();
    let after = NativeAfter {
        home: tempfile::tempdir().unwrap(),
        mods: native_status::enabled_now(&home),
    };
    assert_eq!(after.mods, [("memo".into(), "1".into(), Some(sha.clone()))]);
    let check = plan.for_native().unwrap();
    let memo = serde_json::json!([{"id": "memo", "version": "1", "sha256": sha, "trial": true}]);
    let tried = serde_json::json!({"mods": memo, "left_out": []});
    let dropped = serde_json::json!({"mods": [], "left_out": memo});
    let switch = |record: &serde_json::Value, agreed: &BackUp| {
        fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
        switch_native_with(&was, &check, &after, agreed, built, |_, mods, before| {
            before(mods)
        })
    };
    // Left out of the build, with a world the build didn't ask about.
    assert_eq!(switch(&dropped, &BackUp::Ask), Err(changed().into()));
    assert_eq!(plays("modded"), NOV_21);
    assert!(!home.join("backups").exists());
    // Nor when the worlds can't be read.
    let (saves, aside) = (home.join("saves"), home.join("aside"));
    fs::rename(&saves, &aside).unwrap();
    fs::write(&saves, "").unwrap();
    assert!(switch(&dropped, &BackUp::Ask).is_err());
    assert_eq!(plays("modded"), NOV_21);
    // The same unreadable saves need no check when the trial succeeded.
    switch(&tried, &BackUp::Ask).unwrap();
    fs::remove_file(&saves).unwrap();
    fs::rename(&aside, &saves).unwrap();
    let now = instances::find("modded").unwrap();
    assert_eq!(now.version.as_deref(), Some(built));
    assert!(!home.join("backups").exists());
    // Left out, and the player agreed.
    instances::edit("modded", |meta| {
        meta.version = was.version.clone();
        meta.held = was.held.clone();
    })
    .unwrap();
    let worlds = worlds::list(&home);
    let agreed = BackUp::shown(&[(&worlds[0], vec!["memo".into()])]);
    // Not for this mod, or its world is gone from the saves.
    let other = BackUp::shown(&[(&worlds[0], vec!["maps".into()])]);
    assert_eq!(switch(&dropped, &other), Err(changed().into()));
    fs::rename(&saves, &aside).unwrap();
    assert_eq!(switch(&dropped, &agreed), Err(changed().into()));
    fs::rename(&aside, &saves).unwrap();
    switch(&dropped, &agreed).unwrap();
    assert_eq!(fs::read_dir(home.join("backups")).unwrap().count(), 1);
}

/// The plan named the world for another mod: the one the build dropped is still asked about.
#[test]
fn a_world_the_plan_named_is_not_agreed_to_for_a_mod_the_build_dropped() {
    let Some(root) =
        own_home("a_world_the_plan_named_is_not_agreed_to_for_a_mod_the_build_dropped")
    else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    fs::write(home.join("horizon-mods.txt"), "").unwrap();
    world(&home, "hills", "Hollow Hills");
    let was = instances::find("modded").unwrap();
    let built = "native-dropped";
    let dir = backend::version_dir(built);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(backend::COMPLETE), "").unwrap();
    let after = NativeAfter {
        home: tempfile::tempdir().unwrap(),
        mods: Vec::new(),
    };
    let switch = |planned: &str| {
        // `ores` is in the world and was left out by the build; its row has no digest, so the
        // record names no installed file.
        fs::write(
            dir.join("native-mods.json"),
            r#"{"mods":[],"left_out":[{"id":"ores"}]}"#,
        )
        .unwrap();
        let check = Check {
            on: NOV_21.into(),
            to: NOV_22.into(),
            mods: mods(
                vec![Fitting {
                    drops: true,
                    ..fitting("ores")
                }],
                vec![unfit(planned)],
            ),
            worlds: worlds::list(&home),
        };
        switch_native_with(
            &was,
            &check,
            &after,
            &BackUp::Ask,
            built,
            |_, mods, before| before(mods),
        )
    };
    assert_eq!(switch("maps"), Err(changed().into()));
    assert!(!home.join("backups").exists());
    switch("ores").unwrap();
    assert_eq!(fs::read_dir(home.join("backups")).unwrap().count(), 1);
}

#[test]
fn the_worlds_of_an_update_are_named_with_what_happens_to_their_mods() {
    let home = tempfile::tempdir().unwrap();
    world(home.path(), "hills", "Hollow Hills");
    let text = |mods| {
        let worlds = at_stake(home.path(), &mods).unwrap();
        worlds_text(&Check {
            on: NOV_21.into(),
            to: NOV_22.into(),
            mods,
            worlds,
        })
    };
    let off = text(mods(vec![], vec![unfit("ores")]));
    assert!(
        off.contains("without ores") && off.contains("Hollow Hills"),
        "{off}"
    );
    // Another version of it that drops content is warned about too.
    let other = Fitting {
        drops: true,
        ..fitting("ores")
    };
    let dropped = text(mods(vec![other], vec![]));
    assert!(dropped.contains("Hollow Hills"), "{dropped}");
}

#[test]
fn the_way_back_belongs_to_the_instance_even_after_another_retry() {
    let Some(root) = own_home("the_way_back_belongs_to_the_instance_even_after_another_retry")
    else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let mut was = instances::find("modded").unwrap();
    let mut plain = instances::find("plain").unwrap();
    for tag in ["native-first", "native-retried"] {
        let dir = backend::version_dir(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(backend::COMPLETE), "").unwrap();
        let record = serde_json::json!({"mods":[{"id":"ores","sha256":"a","version":"1","trial":true}],
            "left_out":[],"base":NOV_22,"horizon":"b".repeat(40),"target":"client",
            "external_source":false,"rules":crate::native_mods::RULES});
        fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
        assert!(play_native(&was, tag).unwrap());
        assert!(play_native(&plain, tag).unwrap());
        was = instances::find("modded").unwrap();
        plain = instances::find("plain").unwrap();
        let failed = |i| {
            crate::native_mods::Recovery::after_exit(i, tag, None, &Default::default()).unwrap()
        };
        assert_eq!(failed(&was).previous(&was).as_deref(), Some(NOV_21));
        assert_eq!(failed(&plain).previous(&plain), None);
        assert!(!failed(&was).applies(&plain));
    }
}

#[test]
fn only_a_single_named_package_failure_automatically_retries() {
    let Some(root) = own_home("only_a_single_named_package_failure_automatically_retries") else {
        return;
    };
    two_instances(&root);
    let mut instance = instances::find("modded").unwrap();
    let tag = "native-first";
    instance.version = Some(tag.into());
    let dir = backend::version_dir(tag);
    fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({"mods":[{"id":"ores","sha256":"a","version":"1","trial":true},
        {"id":"trees","sha256":"b","version":"2","trial":true}],
        "left_out":[],"base":NOV_22,"target":"client",
        "external_source":false,"rules":crate::native_mods::RULES});
    fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
    // Use the host's actual rejection, including its final instruction.
    let error = horizon_platform::mod_package::runtime::Runtime::load(
        &dir.join("game"),
        &[mod_vocab::__private::native::BuiltMod {
            id: "ores",
            version: "1",
            side: mod_vocab::Side::Client,
        }],
    )
    .unwrap_err();
    let log = format!("Horizon: {error}")
        .lines()
        .map(str::to_owned)
        .collect();
    assert!(
        crate::native_mods::Recovery::after_exit(&instance, tag, Some(1), &log)
            .unwrap()
            .automatic()
    );
    let retry = |lines: &[&str]| {
        let log = std::iter::once("Horizon: Compiled native mods cannot be loaded:")
            .chain(lines.iter().copied())
            .map(str::to_owned)
            .collect();
        crate::native_mods::Recovery::after_exit(&instance, tag, Some(1), &log)
            .unwrap()
            .automatic()
    };
    assert!(retry(&["ores 1: missing package", ""]));
    assert!(retry(&[
        "trees 2 (Client) requires its code package at path; found trees 1 (Client)"
    ]));
    assert!(!retry(&["ores 1: missing", "trees 2: missing"]));
    assert!(!retry(&["ores 0: missing"]));
}

#[test]
fn an_update_without_a_native_build_cannot_commit_a_trial() {
    let Some(root) = own_home("an_update_without_a_native_build_cannot_commit_a_trial") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let was = instances::find("modded").unwrap();
    let check = judge(&was, NOV_21, NOV_22, |_, _| {
        Ok(Mods {
            total: 1,
            trials: vec![("ores".into(), "1".into())],
            ..Mods::default()
        })
    })
    .unwrap();
    let update = update_with(&was.id, &check, |_, mods, before| before(mods));
    assert_eq!(plays("modded"), NOV_21);
    assert!(update.is_err());
}

#[test]
fn an_unknown_start_leaves_the_choice_open_and_rollback_plays_the_old_base() {
    let Some(root) =
        own_home("an_unknown_start_leaves_the_choice_open_and_rollback_plays_the_old_base")
    else {
        return;
    };
    let home = two_instances(&root);
    fs::remove_file(home.join("horizon-mods/ores.hmod")).unwrap();
    let folder = home.join(crate::native_mods::INSTALLED);
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("memo.hmod");
    native_status::tests::write_memo_bundle(&path, "1", std::time::SystemTime::now());
    fs::write(home.join("horizon-mods.txt"), "mod.memo:true\n").unwrap();
    let hash = native_status::digest_of_archive(&path).unwrap();
    publish(NOV_22);
    let select = |i: &Instance, tag: &str, base: &str, trial: bool| {
        let dir = backend::version_dir(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(backend::COMPLETE), "").unwrap();
        let record = serde_json::json!({"mods":[{"id":"memo","version":"1","sha256":hash,"trial":trial}],
            "base":base,"horizon":"a".repeat(40),"target":"client","external_source":false,
            "rules":crate::native_mods::RULES,"left_out":[],"startup_retry":!trial,"trial_build":trial});
        fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
        assert!(native_status::trial_current(&home, tag));
        assert!(play_native(i, tag).unwrap());
        instances::find("modded").unwrap()
    };
    let before = instances::find("modded").unwrap();
    assert_eq!(plays("modded"), NOV_21);
    let tried = select(&before, "native-tried", NOV_22, true);
    let recovery = crate::native_mods::Recovery::after_exit(
        &tried,
        "native-tried",
        Some(1),
        &Default::default(),
    )
    .unwrap();
    assert!(!recovery.automatic());
    assert_eq!(recovery.clone().retry().0, NOV_22);
    let previous = recovery.previous(&tried).unwrap();
    assert_eq!(previous, NOV_21);
    assert_eq!(plays("modded"), "native-tried");
    assert_eq!(native_status::enabled_now(&home).len(), 1);
    let (base, agreed) = recovery.go_back(previous);
    assert!(agreed.current_for_retry(&home));
    let restored = select(&tried, "native-restored", &base, false);
    assert_eq!(plays("modded"), "native-restored");
    assert_eq!(crate::native_mods::playing(&restored), NOV_21);
    assert_eq!(native_status::digest_of_archive(&path), Some(hash));
}

#[test]
fn a_failed_download_before_a_trial_offers_both_plans() {
    let home = tempfile::tempdir().unwrap();
    world(home.path(), "hills", "Hollow Hills");
    let check = Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods: Mods {
            total: 2,
            trials: vec![("sparkles".into(), "1".into())],
            fitting: vec![fitting("ores")],
            ..Mods::default()
        },
        worlds: Vec::new(),
    };
    let staged = native_after_with(home.path(), &check, |_, _, _, _| {
        Err(NotInstalled::Failed(vec![(
            "ores".into(),
            "offline".into(),
        )]))
    })
    .unwrap();
    let NativePlan::Failed(failure) = staged else {
        panic!("unexpected build")
    };
    let retry = Again::of("modded", &check, Outcome::Failed(*failure)).unwrap();
    assert_eq!(retry.check, check);
    assert_eq!(retry.shown().mods.trials, check.mods.trials);
    assert!(retry.shown().mods.fitting.is_empty());
    assert_eq!(retry.shown().mods.unfit[0].id, "ores");
    assert_eq!(world_names(&retry.shown().worlds), ["Hollow Hills"]);
}

#[test]
fn historical_transport_offers_retry_before_changing_a_held_instance() {
    let Some(root) = own_home("historical_transport_offers_retry_before_changing_a_held_instance")
    else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    // A previous decision to skip a version is not consent to skip a failed check.
    instances::edit("modded", |m| m.held.without = vec!["ores 1.0".into()]).unwrap();
    let before = instances::find("modded").unwrap().held;
    let waiting = settle_with(|_, _| {
        Ok(mods(
            vec![],
            vec![Unfit {
                retry: true,
                ..unfit("ores")
            }],
        ))
    });
    assert!(
        matches!(waiting.first().map(|w|&w.state),Some(State::Ask(c)) if c.mods.retry() && c.mods.unfit[0].id=="ores")
    );
    assert_eq!(plays("modded"), NOV_21);
    assert_eq!(instances::find("modded").unwrap().held, before);
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        "mod.ores:true\n"
    );
}

#[test]
fn historical_transport_needs_explicit_cli_consent_to_skip() {
    let Some(root) = own_home("historical_transport_needs_explicit_cli_consent_to_skip") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let interrupted = |_: &Path, _: &str| {
        Ok(mods(
            vec![],
            vec![Unfit {
                retry: true,
                ..unfit("ores")
            }],
        ))
    };
    let why = update_named_with("modded", false, interrupted, &|_, _| {}).unwrap_err();
    assert!(
        why.contains("--without-failed") && why.contains("ores"),
        "{why}"
    );
    assert_eq!(plays("modded"), NOV_21);
}

#[test]
fn historical_retry_with_other_trials_directs_the_player_to_the_window() {
    let Some(root) =
        own_home("historical_retry_with_other_trials_directs_the_player_to_the_window")
    else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let waiting = settle_with(|_, _| {
        Ok(Mods {
            trials: vec![("hud".into(), "1".into())],
            ..mods(
                vec![],
                vec![Unfit {
                    retry: true,
                    ..unfit("ores")
                }],
            )
        })
    });
    let shown = lines(&waiting[0]).join("\n");
    assert!(
        shown.contains("launcher window") && !shown.contains("--without-failed"),
        "{shown}"
    );
}

#[test]
fn historical_exclusion_cannot_turn_into_a_trial_at_the_switch() {
    let Some(root) = own_home("historical_exclusion_cannot_turn_into_a_trial_at_the_switch") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let was = instances::find("modded").unwrap();
    let plan = judge(&was, NOV_21, NOV_22, |_, _| {
        Ok(mods(vec![], vec![unfit("ores")]))
    })
    .unwrap();
    let new_trial = Mods {
        trials: vec![("ores".into(), "1.0".into())],
        ..Mods::default()
    };
    let result = if let Some(check) = plan.for_native() {
        let after = NativeAfter {
            home: tempfile::tempdir().unwrap(),
            mods: vec![],
        };
        switch_native_with(
            &was,
            &check,
            &after,
            &BackUp::Ask,
            "native-unshown",
            |_, _, _| Err(NotInstalled::Changed(Box::new(new_trial.clone()))),
        )
    } else {
        Ok(())
    };
    assert_eq!(result, Err(changed().into()));
    assert_eq!(plays("modded"), NOV_21);
}

#[test]
fn historical_trial_in_the_built_record_needs_consent_even_if_the_files_match() {
    let Some(root) =
        own_home("historical_trial_in_the_built_record_needs_consent_even_if_the_files_match")
    else {
        return;
    };
    let home = two_instances(&root);
    list_maps(&home, "1.0");
    publish(NOV_22);
    let was = instances::find("modded").unwrap();
    let built = "native-recovered";
    let dir = backend::version_dir(built);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(backend::COMPLETE), "").unwrap();
    fs::write(
        dir.join("native-mods.json"),
        r#"{"mods":[{"id":"maps","version":"1.1","sha256":"same","trial":true}],"left_out":[]}"#,
    )
    .unwrap();
    let check = Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods: mods(vec![fitting("maps")], vec![]),
        worlds: vec![],
    };
    let after = NativeAfter {
        home: tempfile::tempdir().unwrap(),
        mods: vec![("maps".into(), "1.1".into(), Some("same".into()))],
    };
    let result = switch_native_with(
        &was,
        &check,
        &after,
        &BackUp::Ask,
        built,
        |_, mods, before| before(mods),
    );
    assert_eq!(result, Err(changed().into()));
    assert_eq!(plays("modded"), NOV_21);
}

#[test]
fn a_missing_held_build_can_be_reinstalled_without_losing_the_hold() {
    let Some(root) = own_home("a_missing_held_build_can_be_reinstalled_without_losing_the_hold")
    else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    fs::remove_dir_all(backend::version_dir(NOV_21)).unwrap();
    let i = instances::find("modded").unwrap();
    assert!(i.resolve_version(None).unwrap_err().contains(NOV_21));
    assert_eq!(i.missing_pin(&backend::installed()), Some(NOV_21));
    assert_eq!(held_back(&i), Some((NOV_21.into(), NOV_22.into())));
    publish(NOV_23);
    let target = instances::manual_install_target("modded".into()).unwrap();
    publish(NOV_21);
    instances::finish_manual_install(&target, NOV_21).unwrap();
    assert_eq!(plays("modded"), NOV_21);
    assert!(instances::find("modded").unwrap().follows_horizon());
    settle_with(|_, _| Ok(Mods::default()));
    assert_eq!(plays("modded"), NOV_23);
}

#[test]
fn a_missing_held_build_never_advances_to_an_older_nightly() {
    let Some(root) = own_home("a_missing_held_build_never_advances_to_an_older_nightly") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    settle_with(|_, _| Ok(Mods::default()));
    fs::remove_dir_all(backend::version_dir(NOV_22)).unwrap();
    assert!(settle_with(|_, _| Ok(Mods::default())).is_empty());
    assert!(instances::find("modded")
        .unwrap()
        .resolve_version(None)
        .is_err());
}

#[test]
fn replacing_a_mod_during_a_check_discards_the_result() {
    let Some(root) = own_home("replacing_a_mod_during_a_check_discards_the_result") else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    settle_with(|_, _| {
        fs::write(home.join("horizon-mods/ores.hmod"), "gems").unwrap();
        Ok(Mods::default())
    });
    assert_eq!(plays("modded"), NOV_21);
    settle_with(|_, _| Ok(Mods::default()));
    assert_eq!(plays("modded"), NOV_22);
}

#[test]
fn a_damaged_stay_choice_keeps_the_working_build() {
    let Some(root) = own_home("a_damaged_stay_choice_keeps_the_working_build") else {
        return;
    };
    two_instances(&root);
    publish(NOV_22);
    let path = root.join("launcher/instances.json");
    let mut store: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    store["instances"]["modded"]["held"]["stayed"] = true.into();
    fs::write(path, store.to_string()).unwrap();
    assert_eq!(plays("modded"), NOV_21);
}

#[test]
fn offline_recovery_of_a_missing_build_backs_up_before_moving() {
    let Some(root) = own_home("offline_recovery_of_a_missing_build_backs_up_before_moving") else {
        return;
    };
    let home = two_instances(&root);
    publish(NOV_22);
    world(&home, "mine", "Mine");
    assert!(recover_missing("modded", NOV_21, NOV_22).is_err());
    fs::remove_dir_all(backend::version_dir(NOV_21)).unwrap();
    let waiting = settle_with(|_, _| Err("offline".into()));
    assert!(matches!(waiting[0].state, State::Unknown(_)));
    assert!(instances::find("modded")
        .unwrap()
        .resolve_version(None)
        .is_err());
    let backups = home.join("backups");
    fs::write(&backups, "occupied").unwrap();
    assert!(recover_missing("modded", NOV_21, NOV_22).is_err());
    assert_eq!(
        instances::find("modded").unwrap().held.on.as_deref(),
        Some(NOV_21)
    );
    fs::remove_file(&backups).unwrap();
    publish(NOV_23);
    assert!(recover_missing("modded", NOV_21, NOV_22).is_err());
    recover_missing("modded", NOV_21, NOV_23).unwrap();
    assert_eq!(plays("modded"), NOV_23);
    let path = fs::read_dir(backups)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut backup = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    assert!(backup.by_name("mine/level.dat").is_ok());
    assert_eq!(
        fs::read(home.join("horizon-mods/ores.hmod")).unwrap(),
        b"ores"
    );
}

#[test]
fn same_day_recovery_without_publication_times_needs_confirmation() {
    let Some(root) = own_home("same_day_recovery_without_publication_times_needs_confirmation")
    else {
        return;
    };
    let home = two_instances(&root);
    let other = "nightly-2026-11-21-2222222";
    publish(other);
    fs::remove_dir_all(backend::version_dir(NOV_21)).unwrap();
    world(&home, "mine", "Mine");
    let waiting = settle_with(|_, _| Ok(Mods::default()));
    assert!(matches!(
        waiting.as_slice(),
        [Waiting {
            state: State::Unknown(_),
            ..
        }]
    ));
    assert!(update_named_with("modded", false, |_, _| Ok(Mods::default()), &|_, _| {}).is_err());
    assert_eq!(
        instances::find("modded").unwrap().held.on.as_deref(),
        Some(NOV_21)
    );
    assert!(!home.join("backups").exists());
    recover_missing("modded", NOV_21, other).unwrap();
    assert_eq!(plays("modded"), other);
    assert_eq!(fs::read_dir(home.join("backups")).unwrap().count(), 1);
}

/// A native build of `base`, with its record.
fn built_on(tag: &str, base: &str) {
    let dir = backend::version_dir(tag);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(backend::COMPLETE), "").unwrap();
    let record = serde_json::json!({
        "base": base, "horizon": "a".repeat(40), "target": "client", "mods": [], "left_out": []
    });
    fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
}

/// The launcher's build pins `built` for `modded`, as it does after compiling it.
fn build_pins(built: &str) {
    let instance = instances::find("modded").unwrap();
    assert!(play_native(&instance, built).unwrap());
}

#[test]
fn an_update_that_leaves_no_native_mod_keeps_the_choice_of_version_and_the_worlds() {
    let Some(root) =
        own_home("an_update_that_leaves_no_native_mod_keeps_the_choice_of_version_and_the_worlds")
    else {
        return;
    };
    let modded = two_instances(&root);
    publish(NOV_22);
    built_on("native-old", NOV_21);
    let hills = world(&modded, "hills", "Hollow Hills");
    let saved = fs::read(hills.join("level.dat")).unwrap();
    let store = root.join("launcher/instances.json");
    // Built by a follower of the channel, then by one whose player had picked the version.
    for follower in [true, false] {
        list_maps(&modded, "1.0");
        instances::edit("modded", |meta| {
            meta.version = (!follower).then(|| NOV_21.to_owned());
            meta.held = instances::Held::default();
        })
        .unwrap();
        build_pins("native-old");
        let was = instances::find("modded").unwrap();
        assert_eq!(was.held.native_follows.is_some(), follower);
        let check = Check {
            on: NOV_21.into(),
            to: NOV_22.into(),
            mods: mods(vec![fitting("maps")], vec![unfit("ores")]),
            worlds: worlds::list(&modded),
        };
        let after = NativeAfter {
            home: tempfile::tempdir().unwrap(),
            mods: Vec::new(),
        };
        assert!(needs_no_build(&was, &check, &after));
        let moved_to = (
            (!follower).then(|| NOV_22.to_owned()),
            follower.then(|| NOV_22.to_owned()),
        );
        let now = || {
            let now = instances::find("modded").unwrap();
            (now.version, now.held.on)
        };
        let same = || {
            let now = instances::find("modded").unwrap();
            assert_eq!(
                (now.version, now.held),
                (was.version.clone(), was.held.clone())
            );
            assert!(!modded.join("mod-browser/update.json").exists());
            assert_eq!(fs::read(hills.join("level.dat")).unwrap(), saved);
        };
        // A world that can't be backed up stops it before anything changes.
        let lock = hills.join("session.lock");
        // The last round's backup leaves the file.
        let _ = fs::remove_file(&lock);
        fs::create_dir(&lock).unwrap();
        let refused = switch_unbuilt_with(&was, &check, |_, mods, before| before(mods));
        assert!(refused.unwrap_err().contains("Hollow Hills"));
        same();
        fs::remove_dir(&lock).unwrap();
        // The files can't be put in place.
        let failed = switch_unbuilt_with(&was, &check, |_, mods, before| {
            before(mods)?;
            assert_eq!(now(), moved_to);
            Err(NotInstalled::Stopped("no space".into()))
        });
        assert_eq!(failed, Err("no space".into()));
        same();
        // The launcher ends before they are.
        let cut = std::panic::AssertUnwindSafe(|| {
            switch_unbuilt_with(&was, &check, |_, mods, before| {
                before(mods).unwrap();
                panic!("cut short")
            })
        });
        std::panic::catch_unwind(cut).unwrap_err();
        finish_started();
        same();
        // The files are in place, but the instance's move never reached the disk.
        let before_move = fs::read(&store).unwrap();
        let cut = std::panic::AssertUnwindSafe(|| {
            switch_unbuilt_with(&was, &check, |home, mods, before| {
                before(mods).unwrap();
                list_maps(home, "1.1");
                panic!("cut short")
            })
        });
        std::panic::catch_unwind(cut).unwrap_err();
        fs::write(&store, before_move).unwrap();
        finish_started();
        assert_eq!(now(), moved_to);
        assert!(!modded.join("mod-browser/update.json").exists());
        assert_eq!(fs::read(hills.join("level.dat")).unwrap(), saved);
        assert!(fs::read_dir(modded.join("backups")).unwrap().count() > 0);
    }
}

#[test]
fn a_native_mod_turned_on_since_the_check_stops_the_update_without_a_build() {
    let Some(root) =
        own_home("a_native_mod_turned_on_since_the_check_stops_the_update_without_a_build")
    else {
        return;
    };
    let modded = two_instances(&root);
    list_maps(&modded, "1.0");
    publish(NOV_22);
    built_on("native-old", NOV_21);
    build_pins("native-old");
    let was = instances::find("modded").unwrap();
    let check = Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods: mods(vec![fitting("maps")], Vec::new()),
        worlds: Vec::new(),
    };
    let native = modded.join(crate::native_mods::INSTALLED);
    fs::create_dir_all(&native).unwrap();
    fs::write(native.join("gems.hmod"), "gems").unwrap();
    let refused = switch_unbuilt_with(&was, &check, |_, mods, before| before(mods));
    assert_eq!(refused, Err(changed().into()));
    let now = instances::find("modded").unwrap();
    assert_eq!((now.version, now.held), (was.version, was.held));
}

#[test]
fn a_native_pin_with_no_native_mod_left_is_released_without_moving_the_worlds() {
    let Some(root) =
        own_home("a_native_pin_with_no_native_mod_left_is_released_without_moving_the_worlds")
    else {
        return;
    };
    let modded = two_instances(&root);
    publish(NOV_22);
    built_on("native-old", NOV_21);
    let native = modded.join(crate::native_mods::INSTALLED);
    fs::create_dir_all(&native).unwrap();
    let pinned = |version: Option<&str>| {
        instances::edit("modded", |meta| {
            meta.version = version.map(str::to_owned);
            meta.held = instances::Held::default();
        })
        .unwrap();
    };
    let release = || {
        instances::release_native_pins(&modded).unwrap();
        let now = instances::find("modded").unwrap();
        (now.version.clone(), now.follows_horizon())
    };
    pinned(None);
    build_pins("native-old");
    fs::write(native.join("gems.hmod"), "gems").unwrap();
    assert_eq!(release(), (Some("native-old".into()), false), "one is left");
    fs::remove_file(native.join("gems.hmod")).unwrap();
    assert_eq!(release(), (None, true));
    assert_eq!(plays("modded"), NOV_21);
    // The player's own version, before the build.
    pinned(Some(NOV_21));
    build_pins("native-old");
    assert_eq!(release(), (Some(NOV_21.into()), false));
    // A follower who then picked the native build itself.
    pinned(None);
    build_pins("native-old");
    instances::use_version_for("modded", "native-old").unwrap();
    assert_eq!(release(), (Some(NOV_21.into()), false));
    // A pin from before this was recorded.
    pinned(Some("native-old"));
    assert_eq!(release(), (Some(NOV_21.into()), false));
}

#[test]
fn a_move_finished_at_the_next_start_still_follows_the_channel() {
    let Some(root) = own_home("a_move_finished_at_the_next_start_still_follows_the_channel") else {
        return;
    };
    two_instances(&root);
    built_on("native-new", NOV_21);
    let started = Started {
        held: instances::Held::default(),
        mods: Vec::new(),
        build: Some((None, "native-new".into())),
        then: None,
        unpinned: None,
    };
    go_on("modded", &started).unwrap();
    let now = instances::find("modded").unwrap();
    assert_eq!(now.version.as_deref(), Some("native-new"));
    assert_eq!(now.held.native_follows.as_deref(), Some("native-new"));
}

#[test]
fn picking_the_native_build_again_stops_a_pending_update() {
    let Some(root) = own_home("picking_the_native_build_again_stops_a_pending_update") else {
        return;
    };
    let modded = two_instances(&root);
    publish(NOV_22);
    built_on("native-old", NOV_21);
    build_pins("native-old");
    let was = instances::find("modded").unwrap();
    // The same version, but now the player's own choice.
    instances::use_version_for("modded", "native-old").unwrap();
    assert!(unchanged(&was).is_err());
    assert!(!play_native(&was, "native-old").unwrap());
    let check = Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods: mods(vec![fitting("maps")], Vec::new()),
        worlds: Vec::new(),
    };
    list_maps(&modded, "1.0");
    let refused = switch_unbuilt_with(&was, &check, |_, mods, before| before(mods));
    assert!(refused.is_err());
    let now = instances::find("modded").unwrap();
    assert_eq!(now.version.as_deref(), Some("native-old"));
    assert_eq!(now.held.native_follows, None);
}

#[test]
fn stopping_after_the_backups_leaves_the_native_build() {
    let Some(root) = own_home("stopping_after_the_backups_leaves_the_native_build") else {
        return;
    };
    let modded = two_instances(&root);
    list_maps(&modded, "1.0");
    publish(NOV_22);
    built_on("native-old", NOV_21);
    build_pins("native-old");
    let was = instances::find("modded").unwrap();
    let check = Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods: mods(vec![fitting("maps")], Vec::new()),
        worlds: Vec::new(),
    };
    crate::native_mods::cancel();
    let refused = switch_unbuilt_with(&was, &check, |_, mods, before| before(mods));
    crate::native_mods::arm_cancel();
    assert_eq!(refused, Err(crate::native_mods::CANCELLED.to_owned()));
    let now = instances::find("modded").unwrap();
    assert_eq!((now.version, now.held), (was.version, was.held));
    assert!(!modded.join("mod-browser/update.json").exists());
}

#[test]
fn recovery_keeps_a_native_build_picked_again_before_it() {
    let Some(root) = own_home("recovery_keeps_a_native_build_picked_again_before_it") else {
        return;
    };
    let modded = two_instances(&root);
    list_maps(&modded, "1.0");
    publish(NOV_22);
    built_on("native-old", NOV_21);
    build_pins("native-old");
    let was = instances::find("modded").unwrap();
    let check = Check {
        on: NOV_21.into(),
        to: NOV_22.into(),
        mods: mods(vec![fitting("maps")], Vec::new()),
        worlds: Vec::new(),
    };
    // The files are in place, but the instance's move never reached the disk.
    let store = root.join("launcher/instances.json");
    let before_move = fs::read(&store).unwrap();
    let cut = std::panic::AssertUnwindSafe(|| {
        switch_unbuilt_with(&was, &check, |home, mods, before| {
            before(mods).unwrap();
            list_maps(home, "1.1");
            panic!("cut short")
        })
    });
    std::panic::catch_unwind(cut).unwrap_err();
    fs::write(&store, before_move).unwrap();
    instances::use_version_for("modded", "native-old").unwrap();
    finish_started();
    let now = instances::find("modded").unwrap();
    assert_eq!(now.version.as_deref(), Some("native-old"));
    assert_eq!(now.held.native_follows, None);
}
