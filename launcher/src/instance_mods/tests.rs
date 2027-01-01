use super::*;

fn read(home: &Path, java_instance: bool) -> Vec<ModRow> {
    read_reporting(home, java_instance, |_| {}).unwrap()
}

#[test]
fn a_fingerprint_change_defers_rereads_until_it_settles() {
    let mut mods = InstanceMods::default();
    let now = Instant::now();
    // A background fingerprint change starts the settle window.
    mods.observe_fingerprint("a".to_string(), now);
    assert_eq!(mods.settle_remaining(now), Some(FINGERPRINT_SETTLE));
    assert_eq!(
        mods.settle_remaining(now + FINGERPRINT_SETTLE / 2),
        Some(FINGERPRINT_SETTLE - FINGERPRINT_SETTLE / 2)
    );
    assert_eq!(mods.settle_remaining(now + FINGERPRINT_SETTLE), None);
    // Another change restarts the window; explicit invalidation ends it.
    mods.observe_fingerprint("b".to_string(), now + FINGERPRINT_SETTLE / 2);
    assert_eq!(
        mods.settle_remaining(now + FINGERPRINT_SETTLE),
        Some(FINGERPRINT_SETTLE / 2)
    );
    mods.invalidate();
    assert_eq!(mods.settle_remaining(now + FINGERPRINT_SETTLE), None);
    // A toggle or install end calls invalidate() before the next draw observes the new
    // fingerprint; the read stays due immediately until begin_read() consumes the flag.
    let toggle_at = now + FINGERPRINT_SETTLE;
    mods.observe_fingerprint("c".to_string(), toggle_at);
    assert_eq!(mods.settle_remaining(toggle_at), None);
    assert_eq!(mods.begin_read(), "c");
    // After begin_read() consumes force_read, later background writes settle again.
    let later = toggle_at + Duration::from_millis(10);
    mods.observe_fingerprint("d".to_string(), later);
    assert_eq!(mods.settle_remaining(later), Some(FINGERPRINT_SETTLE));
}

#[test]
fn failed_icon_ids_wait_out_the_retry_delay_then_become_due_again() {
    let now = Instant::now();
    let mut icons = ProjectIcons::default();
    let ids = vec!["done".to_string(), "pending".to_string()];
    assert_eq!(icons.todo(ids.clone(), now), ids);
    // The first id's chunk completed (it may have no icon); the rest failed.
    icons.failed(&ids, 1, now);
    assert!(
        icons
            .todo(ids.clone(), now + Duration::from_secs(1))
            .is_empty(),
        "the render a failure triggers must not re-ask at once"
    );
    assert_eq!(
        icons.todo(ids, now + ICON_RETRY_DELAY + Duration::from_secs(1)),
        ["pending"],
        "only the unfinished id is retried, and only after the delay"
    );
}

struct TestHome(PathBuf);

impl TestHome {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is before Unix epoch")
            .as_nanos();
        loop {
            let home = std::env::temp_dir().join(format!(
                "instance-mods-refresh-{}-{timestamp}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&home) {
                Ok(()) => return Self(home),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("create test home {}: {error}", home.display()),
            }
        }
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn package_rows_cache_content_and_code_icons_and_preserve_refusals() {
    use std::io::{Cursor, Write};

    let scratch = TestHome::new();
    let home = &scratch.0;
    std::fs::create_dir_all(home.join("mods")).unwrap();
    std::fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 8, image::Rgba([35, 180, 145, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let pin = "a".repeat(40);
    let mut entries = Vec::new();
    for (id, code, tracked, icon) in [
        ("content", false, true, Some(png.as_slice())),
        ("tracked_code", true, true, Some(png.as_slice())),
        ("local_code", true, false, Some(png.as_slice())),
        ("no_icon", false, true, None),
        ("broken", true, false, Some(b"not a PNG".as_slice())),
    ] {
        let folder = if code { native_mods::INSTALLED } else { "mods" };
        let file = format!("{folder}/{id}.hmod");
        let mut manifest = format!(
            "id = '{id}'\nname = '{id}'\nversion = '1'\napi = '0.2'\ncapabilities = ['registries']\n"
        );
        if code {
            manifest += &format!("[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n");
            if id == "tracked_code" || id == "local_code" {
                manifest = manifest.replace(
                    "[native]",
                    &format!(
                    "internals = [{{path = 'horizon_client::game::Game', hash = '{}'}}]\n[native]",
                    "b".repeat(64)
                ),
                );
            }
        }
        let mut zip = zip::ZipWriter::new(std::fs::File::create(home.join(&file)).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("horizon-mod.toml", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        if code {
            zip.start_file("Cargo.toml", options).unwrap();
            zip.write_all(b"[package]\nname = 'other'\nversion = '9'\n")
                .unwrap();
            zip.start_file("src/lib.rs", options).unwrap();
            zip.write_all(b"pub fn hooks() {}\n").unwrap();
        }
        if let Some(icon) = icon {
            zip.start_file("icon.png", options).unwrap();
            zip.write_all(icon).unwrap();
        }
        zip.finish().unwrap();
        if tracked {
            entries.push(serde_json::from_value(serde_json::json!({"source":"horizon","project":id,"slug":id,"title":id,"kind":"mod","version":"1","number":"1","file":file,"checksum":"","page":""})).unwrap());
        }
    }
    installed::Installed { entries }.save(home).unwrap();
    let rows = read(home, false);
    assert_eq!(rows.len(), 5, "tracked native rows must not be duplicated");
    for id in ["content", "tracked_code", "local_code"] {
        let row = rows.iter().find(|r| r.name == id).unwrap();
        assert!(row.icon.is_some(), "{id} must show its package icon");
        assert!(row.error.is_none(), "{id}: {:?}", row.error);
        let expected: &[&str] = if id == "content" {
            &[]
        } else {
            &["horizon_client::game::Game"]
        };
        assert_eq!(row.internals, expected);
    }
    let no_icon = rows.iter().find(|r| r.name == "no_icon").unwrap();
    assert!(no_icon.icon.is_none() && no_icon.error.is_none());
    let broken = rows.iter().find(|r| r.name == "broken").unwrap();
    assert!(broken.icon.is_none());
    assert!(broken.error.as_ref().unwrap().contains("icon.png"));
    assert!(
        broken.native.is_some(),
        "invalid files must remain removable"
    );
}

#[test]
fn a_retired_hnmod_row_says_why_and_asks_for_no_build() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let installed = home.join(native_mods::INSTALLED);
    std::fs::create_dir_all(&installed).unwrap();
    std::fs::write(installed.join("teem_client-0.1.0.hnmod"), b"old format").unwrap();
    let rows = read(home, false);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].error.as_deref(),
        Some("Old format (.hnmod): ask its author to republish it as .hmod")
    );
    assert!(!native_status::asks_for_build(
        rows.iter().filter_map(|r| r.native.as_ref())
    ));
    // No switch, permission prompt or route menu: each could switch `mod.teem_client-0.1.0`.
    assert!(!rows[0].has_switch());
}

#[test]
fn installed_mods_reports_names_before_the_last_package_is_read() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let dir = home.join(native_mods::INSTALLED);
    std::fs::create_dir_all(&dir).unwrap();
    let entries = (0..70)
        .map(|i| {
            let id = format!("mod{i:02}");
            serde_json::from_value(serde_json::json!({
                "source": "horizon", "project": id, "slug": id, "title": id,
                "kind": "mod", "version": "1", "number": "1", "checksum": "", "page": "",
                "file": format!("horizon-native-mods/{id}.hmod")
            }))
            .unwrap()
        })
        .collect();
    installed::Installed { entries }.save(home).unwrap();

    let mut names = Vec::new();
    let rows = read_reporting(home, false, |name| {
        if names.is_empty() {
            // This package arrives as soon as the first mod is shown.
            std::fs::write(dir.join("mod69.hmod"), b"present").unwrap();
        }
        names.push(name.to_owned());
    })
    .unwrap();
    assert_eq!(names.len(), 70);
    assert_eq!(rows.len(), 70);
    assert!(
        !rows.iter().find(|r| r.name == "mod69").unwrap().missing,
        "the first mod was only reported after all 70 packages had been read"
    );
}

#[test]
fn native_mod_changes_during_read_trigger_a_fresh_read() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let installed = home.join(native_mods::INSTALLED);
    std::fs::create_dir_all(&installed).unwrap();
    std::fs::write(installed.join("first.hmod"), b"unreadable").unwrap();

    let mut mods = InstanceMods {
        home: Some(home.clone()),
        ..InstanceMods::default()
    };
    mods.observe_fingerprint(native_status::fingerprint(home, None), Instant::now());
    assert!(!mods.fresh);
    let read_fingerprint = mods.begin_read();
    let old_list = read(home, false);
    assert_eq!(old_list.len(), 1);

    std::fs::write(installed.join("second.hmod"), b"unreadable").unwrap();
    mods.observe_fingerprint(native_status::fingerprint(home, None), Instant::now());
    assert!(!mods.fresh);
    assert!(mods.reading, "the first read must still be pending");

    mods.complete_read(home, &read_fingerprint, old_list);
    let another_read_needed = !mods.fresh && !mods.reading;
    if another_read_needed {
        let read_fingerprint = mods.begin_read();
        mods.complete_read(home, &read_fingerprint, read(home, false));
    }
    let final_files: Vec<_> = mods.list.iter().map(|row| row.file.as_str()).collect();
    let final_listing_is_fresh = mods.fresh
        && final_files.contains(&"horizon-native-mods/first.hmod")
        && final_files.contains(&"horizon-native-mods/second.hmod");
    assert!(
        another_read_needed && final_listing_is_fresh,
        "a native change during a read must leave another read needed and deliver both files; another_read_needed={another_read_needed}, fresh={}, files={final_files:?}",
        mods.fresh
    );
}

#[test]
fn a_failed_read_is_reported_and_retried_after_invalidation() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    std::fs::write(home.join("mod-browser.json"), "{").unwrap();
    let error = read_reporting(home, true, |_| {}).err().unwrap();
    assert!(error.contains("mod-browser.json"), "{error}");

    let mut mods = InstanceMods {
        home: Some(home.clone()),
        ..InstanceMods::default()
    };
    // A Java instance's fingerprint names its manifest and jars, so a
    // repaired manifest is a change even with no launcher action.
    mods.observe_fingerprint(java_fingerprint(home), Instant::now());
    let read_fingerprint = mods.begin_read();
    assert_eq!(
        mods.fail_read(home, &read_fingerprint, error.clone()),
        Some(error.clone())
    );
    assert!(!mods.fresh && !mods.reading);
    assert_eq!(mods.failed.as_deref(), Some(error.as_str()));
    assert!(mods.list.is_empty());

    std::fs::write(home.join("mod-browser.json"), "{\"entries\":[]}").unwrap();
    assert_ne!(java_fingerprint(home), mods.fingerprint);
    mods.observe_fingerprint(java_fingerprint(home), Instant::now());
    assert!(mods.failed.is_none(), "a changed fingerprint retries");

    let read_fingerprint = mods.begin_read();
    mods.complete_read(
        home,
        &read_fingerprint,
        read_reporting(home, true, |_| {}).unwrap(),
    );
    assert!(mods.fresh && mods.failed.is_none());
}

#[test]
fn horizon_mods_include_local_native_files_without_duplicating_registry_rows() {
    let home = std::env::temp_dir().join(format!("instance-native-mods-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
    for id in ["local", "registry"] {
        std::fs::write(
            home.join(native_mods::INSTALLED).join(format!("{id}.hmod")),
            b"unreadable",
        )
        .unwrap();
    }
    let entry: installed::Entry = serde_json::from_value(serde_json::json!({"source":"horizon","project":"registry","slug":"registry","title":"Registry mod","kind":"mod","version":"1","number":"1","file":"horizon-native-mods/registry.hmod","checksum":"","page":""})).unwrap();
    installed::Installed {
        entries: vec![entry],
    }
    .save(&home)
    .unwrap();
    java::set_enabled(&home, "local", false).unwrap();
    java::set_enabled(&home, "registry", true).unwrap();
    let rows = read(&home, false);
    let seen: Vec<_> = rows
        .iter()
        .map(|r| (r.name.as_str(), r.on, r.native.is_some()))
        .collect();
    assert_eq!(
        seen,
        [("local", false, true), ("Registry mod", true, false)]
    );
    assert!(
        read(&home, true).is_empty(),
        "native mods stay out of Java instances"
    );
    std::fs::remove_dir_all(home).unwrap();
}

fn entry(project: &str, file: &str) -> installed::Entry {
    serde_json::from_value(serde_json::json!({"source":"horizon","project":project,"slug":project,"title":project,"kind":"mod","version":"1","number":"1","file":file,"checksum":"","page":""})).unwrap()
}

/// A name the system refuses with an error other than "not found".
fn unreadable_name() -> String {
    if cfg!(windows) {
        "horizon-mods/bad?name.hmod".into()
    } else {
        format!("horizon-mods/{}.hmod", "n".repeat(300))
    }
}

#[test]
fn a_row_whose_file_is_not_found_is_missing_and_any_other_error_fails() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    std::fs::create_dir_all(home.join("horizon-mods")).unwrap();
    installed::Installed {
        entries: vec![
            entry("gone", "horizon-mods/gone.hmod"),
            entry("refused", &unreadable_name()),
        ],
    }
    .save(home)
    .unwrap();
    let rows = read(home, false);
    let gone = rows.iter().find(|r| r.name == "gone").unwrap();
    assert!(gone.missing && gone.error.is_none(), "{:?}", gone.error);
    let refused = rows.iter().find(|r| r.name == "refused").unwrap();
    assert!(!refused.missing, "only NotFound counts as missing");
    assert!(
        refused.error.is_some(),
        "another error keeps the failed row"
    );
}

/// Every path under `home` and each file's bytes, but the list and the lock beside it.
fn tree(home: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut seen = Vec::new();
    let mut todo = vec![home.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for f in std::fs::read_dir(dir).unwrap().flatten() {
            let path = f.path();
            let name = path.strip_prefix(home).unwrap().to_path_buf();
            if name == Path::new("mod-browser.json") || name == Path::new(".mod-browser.lock") {
                continue;
            }
            if path.is_dir() {
                todo.push(path);
                seen.push((name, None));
            } else {
                seen.push((name, Some(std::fs::read(&path).unwrap())));
            }
        }
    }
    seen.sort();
    seen
}

#[test]
fn selection_ticks_unticks_and_prunes_rows_that_left_the_list() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let mods = home.join("horizon-mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("alpha.hmod"), b"alpha").unwrap();
    std::fs::write(mods.join("beta.hmod"), b"beta").unwrap();
    let rows = read(home, false);
    assert_eq!(rows.len(), 2);
    let mut selected = HashSet::new();
    toggle_selected(&mut selected, &rows[0].file);
    toggle_selected(&mut selected, &rows[1].file);
    toggle_selected(&mut selected, &rows[1].file);
    assert_eq!(selected, HashSet::from([rows[0].file.clone()]));
    // A ticked row that left the list drops out; the rest stays ticked.
    toggle_selected(&mut selected, &rows[1].file);
    assert_eq!(
        prune_selected(&selected, &rows[..1]),
        HashSet::from([rows[0].file.clone()])
    );
    assert!(prune_selected(&selected, &[]).is_empty());
}

#[test]
fn pruning_one_of_two_selected_disarms_remove_confirmation() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let dir = home.join("horizon-mods");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("alpha.hmod"), b"alpha").unwrap();
    std::fs::write(dir.join("beta.hmod"), b"beta").unwrap();
    let rows = read(home, false);
    let mut mods = InstanceMods {
        home: Some(home.clone()),
        list: rows.clone(),
        selected: HashSet::from([rows[0].file.clone(), rows[1].file.clone()]),
        confirm_remove_selected: true,
        ..InstanceMods::default()
    };
    let fingerprint = mods.fingerprint.clone();
    mods.complete_read(home, &fingerprint, rows[..1].to_vec());
    assert!(!mods.confirm_remove_selected);
    assert_eq!(mods.selected, HashSet::from([rows[0].file.clone()]));
}

#[test]
fn selected_missing_row_becoming_present_disarms_remove_confirmation() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let back = entry("back", "horizon-mods/back.hmod");
    installed::Installed {
        entries: vec![back],
    }
    .save(home)
    .unwrap();
    let missing = read(home, false);
    assert!(missing[0].missing);
    std::fs::create_dir_all(home.join("horizon-mods")).unwrap();
    std::fs::write(home.join("horizon-mods/back.hmod"), b"back").unwrap();
    let present = read(home, false);
    assert!(!present[0].missing);
    let file = missing[0].file.clone();
    let mut mods = InstanceMods {
        home: Some(home.clone()),
        list: missing,
        selected: HashSet::from([file.clone()]),
        confirm_remove_selected: true,
        ..InstanceMods::default()
    };
    mods.complete_read(home, "", present);
    assert!(!mods.confirm_remove_selected);
    assert_eq!(mods.selected, HashSet::from([file]));
}

#[test]
fn untick_disarms_confirmation_only_for_a_selected_file() {
    let mut mods = InstanceMods::default();
    mods.selected.insert("mods/a.jar".to_string());
    mods.confirm_remove_selected = true;
    mods.untick("mods/b.jar");
    assert!(mods.confirm_remove_selected);
    assert_eq!(mods.selected, HashSet::from(["mods/a.jar".to_string()]));
    mods.untick("mods/a.jar");
    assert!(!mods.confirm_remove_selected);
    assert!(mods.selected.is_empty());
}

#[test]
fn java_rows_resolve_the_actual_file_of_a_disabled_jar() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let dir = home.join("mods");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("zeta-1.0.jar"), b"not a zip").unwrap();
    std::fs::write(dir.join("alpha-2.0.jar.disabled"), b"not a zip").unwrap();
    let rows = read(home, true);
    let disabled = rows.iter().find(|r| r.name == "alpha-2.0").unwrap();
    assert_eq!(
        (disabled.file.as_str(), disabled.on, disabled.actual_file()),
        (
            "mods/alpha-2.0.jar",
            false,
            "mods/alpha-2.0.jar.disabled".to_string()
        )
    );
    let enabled = rows.iter().find(|r| r.name == "zeta-1.0").unwrap();
    assert_eq!(
        (enabled.file.as_str(), enabled.on, enabled.actual_file()),
        ("mods/zeta-1.0.jar", true, "mods/zeta-1.0.jar".to_string())
    );
}

#[test]
fn remove_missing_drops_only_missing_entries_and_touches_no_mod_file() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let mods = home.join("horizon-mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("kept.hmod"), b"kept").unwrap();
    std::fs::write(mods.join("stray.hmod"), b"stray").unwrap();
    std::fs::write(
        home.join("horizon-mods.txt"),
        "mod.gone:true
",
    )
    .unwrap();
    let kept = entry("kept", "horizon-mods/kept.hmod");
    let refused = entry("refused", &unreadable_name());
    installed::Installed {
        entries: vec![
            entry("gone", "horizon-mods/gone.hmod"),
            kept.clone(),
            refused.clone(),
        ],
    }
    .save(home)
    .unwrap();
    let rows = read(home, false);
    let all: Vec<&ModRow> = rows.iter().collect();
    let before = tree(home);

    let done = forget_missing(home, &all);
    assert_eq!(
        (done.dropped, done.changed, done.first_error),
        (1, vec![], None)
    );
    assert_eq!(
        installed::Installed::load(home).unwrap().entries,
        [kept, refused.clone()]
    );
    assert_eq!(tree(home), before, "no file is written, moved or deleted");
    assert_eq!(
        forget_missing(home, &all),
        Forgotten {
            changed: vec!["gone".into()],
            ..Forgotten::default()
        },
        "an entry already gone is not removed twice"
    );
    // Another error than "not found" keeps the entry, whatever the row said.
    assert_eq!(installed::forget_missing(home, &refused), Ok(false));
    assert_eq!(installed::Installed::load(home).unwrap().entries.len(), 2);
}

#[test]
fn a_missing_row_whose_file_comes_back_keeps_the_file_and_its_entry() {
    let scratch = TestHome::new();
    let home = &scratch.0;
    let mods = home.join("horizon-mods");
    std::fs::create_dir_all(&mods).unwrap();
    let back = entry("back", "horizon-mods/back.hmod");
    installed::Installed {
        entries: vec![back.clone()],
    }
    .save(home)
    .unwrap();
    let rows = read(home, false);
    assert!(rows[0].missing);
    // The drive or the file returns between the list's read and the click.
    std::fs::write(mods.join("back.hmod"), b"back").unwrap();

    let done = forget_missing(home, &[&rows[0]]);
    assert_eq!(
        (done.dropped, done.changed, done.first_error),
        (0, vec!["back".to_string()], None)
    );
    assert_eq!(std::fs::read(mods.join("back.hmod")).unwrap(), b"back");
    assert_eq!(installed::Installed::load(home).unwrap().entries, [back]);
}

#[test]
fn a_hmod_copied_by_hand_into_horizon_mods_is_listed_with_its_switch() {
    use std::io::Write;
    let scratch = TestHome::new();
    let home = &scratch.0;
    let folder = home.join(horizon_platform::mod_package::mod_list::DIR);
    std::fs::create_dir_all(&folder).unwrap();
    // The file name isn't the id: the on/off list is keyed by the manifest's. A copy with a
    // tracked mod's id and two copies with one id switch nothing; the unreadable native
    // `ruby.hmod` below gives no id, so the valid `ruby` copy keeps its switch.
    for (file, id) in [
        ("tracked", "tracked"),
        ("my-build", "handmade"),
        ("copy-of-tracked", "tracked"),
        ("valid-ruby", "ruby"),
        ("twin-a", "twin"),
        ("twin-b", "twin"),
    ] {
        let mut zip = zip::ZipWriter::new(
            std::fs::File::create(folder.join(format!("{file}.hmod"))).unwrap(),
        );
        zip.start_file("horizon-mod.toml", zip::write::SimpleFileOptions::default())
            .unwrap();
        let manifest = format!(
            "id = '{id}'\nname = '{id}'\nversion = '1.4'\napi = '0.2'\ncapabilities = ['registries']\n"
        );
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    let entry: installed::Entry = serde_json::from_value(serde_json::json!({"source":"horizon","project":"tracked","slug":"tracked","title":"Tracked mod","kind":"mod","version":"1","number":"1.4","file":"horizon-mods/tracked.hmod","checksum":"","page":""})).unwrap();
    installed::Installed {
        entries: vec![entry],
    }
    .save(home)
    .unwrap();
    // Unreadable, so its id is only its file name: it keeps its build role, not a switch.
    let native = home.join(native_mods::INSTALLED);
    std::fs::create_dir_all(&native).unwrap();
    std::fs::write(native.join("ruby.hmod"), b"unreadable").unwrap();
    std::fs::write(home.join("horizon-mods.txt"), "mod.handmade:true\n").unwrap();
    let rows = read(home, false);
    let seen: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.file.as_str(),
                r.on,
                r.kind.as_ref().map(|(kind, _)| *kind),
                r.native_id(),
                r.has_switch(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (
                "horizon-mods/my-build.hmod",
                true,
                Some(ModKind::Content),
                None,
                true
            ),
            (
                "horizon-native-mods/ruby.hmod",
                false,
                Some(ModKind::Native),
                Some("ruby"),
                false
            ),
            (
                "horizon-mods/valid-ruby.hmod",
                false,
                Some(ModKind::Content),
                None,
                true
            ),
            (
                "horizon-mods/copy-of-tracked.hmod",
                false,
                Some(ModKind::Content),
                None,
                false
            ),
            (
                "horizon-mods/tracked.hmod",
                false,
                Some(ModKind::Content),
                None,
                true
            ),
            (
                "horizon-mods/twin-a.hmod",
                false,
                Some(ModKind::Content),
                None,
                false
            ),
            (
                "horizon-mods/twin-b.hmod",
                false,
                Some(ModKind::Content),
                None,
                false
            ),
        ]
    );
    let local = rows[0]
        .native
        .as_ref()
        .expect("removable like a local native file");
    assert!(local.origin.is_none());
    assert!(
        !native_status::asks_for_build(
            rows.iter()
                .filter_map(|r| r.native.as_ref())
                .filter(|n| !n.native())
        ),
        "a content mod needs no native build"
    );
}

#[test]
fn a_java_instance_lists_its_jars_on_and_off() {
    let home = std::env::temp_dir().join(format!("instance-mods-{}", std::process::id()));
    let mods = home.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("zeta-1.0.jar"), b"not a zip").unwrap();
    std::fs::write(mods.join("alpha-2.0.jar.disabled"), b"not a zip").unwrap();
    std::fs::write(mods.join("notes.txt"), b"").unwrap();
    let rows = read(&home, true);
    let seen: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.on)).collect();
    assert_eq!(seen, [("alpha-2.0", false), ("zeta-1.0", true)]);
    switch_jar(&home, "mods/alpha-2.0.jar", true).unwrap();
    assert!(read(&home, true).iter().all(|r| r.on));
    let _ = std::fs::remove_dir_all(&home);
}

/// Two installed native mods, the second also tracked by the browser, and native mods allowed.
/// Their manifests can't be read as projects, so their routes are found without the network.
pub(crate) fn two_native_mods() {
    use horizon_launcher::browser::installed::{Entry, Installed};
    use std::io::Write;

    let home = instances::selected().home;
    let folder = home.join(native_mods::INSTALLED);
    std::fs::create_dir_all(&folder).unwrap();
    for id in ["first", "second"] {
        let pin = "a".repeat(40);
        let manifest = format!(
            "id = '{id}'\nname = '{id}'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
        );
        let file = std::fs::File::create(folder.join(format!("{id}.hmod"))).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        for (name, text) in [
            ("horizon-mod.toml", manifest.as_str()),
            ("Cargo.toml", "not a manifest"),
            ("src/lib.rs", "pub fn hooks() {}\n"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    std::fs::write(
        home.join("horizon-mods.txt"),
        "mod.first:true\nmod.second:true\n",
    )
    .unwrap();
    let installed = Installed {
        entries: vec![Entry {
            source: SourceId::Horizon,
            project: "second".into(),
            slug: "second".into(),
            title: "second".into(),
            kind: horizon_launcher::browser::Kind::Mod,
            version: "1".into(),
            number: "1".into(),
            file: format!("{}/second.hmod", native_mods::INSTALLED),
            checksum: String::new(),
            page: String::new(),
            dependency: false,
            verdict: None,
            skipped: Vec::new(),
            namespaces: Vec::new(),
            required_deps: Vec::new(),
            pinned_deps: Default::default(),
        }],
    };
    std::fs::write(
        home.join("mod-browser.json"),
        serde_json::to_vec(&installed).unwrap(),
    )
    .unwrap();
    let mut settings = backend::Settings::load();
    settings.native_mods_allowed_at = Some(1);
    settings.save().unwrap();
}

#[gpui::test]
fn a_switch_keeps_the_native_routes_while_they_are_checked_again(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "HORIZON_SWITCH_ROUTES_TEST";
    if std::env::var_os(CHILD).is_none() {
        crate::launcher_messages::tests::run_status_test(
            "instance_mods::tests::a_switch_keeps_the_native_routes_while_they_are_checked_again",
            CHILD,
            "Player",
        );
        return;
    }
    two_native_mods();
    let (launcher, cx) = cx.add_window_view(Launcher::new);
    cx.run_until_parked();
    launcher.update(cx, |this, cx| this.native_routes(cx));
    cx.run_until_parked();
    let (home, before) = launcher.update(cx, |this, cx| {
        assert_eq!(this.native_routes(cx).mods.len(), 2);
        let home = this.mods.home();
        let before = native_status::fingerprint(&home, None);
        (home, before)
    });
    horizon_launcher::browser::java::set_enabled(&home, "second", false).unwrap();
    // The window's copy of the folder's fingerprint is read again after a moment.
    let changed = (0..50).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        native_status::fingerprint(&home, None) != before
    });
    assert!(changed, "the switch never reached the fingerprint");
    launcher.update(cx, |this, cx| {
        assert_eq!(this.native_routes(cx).mods.len(), 2);
    });
}

#[gpui::test]
fn a_switch_puts_no_confirmation_on_the_page(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "HORIZON_SWITCH_PLATE_TEST";
    if std::env::var_os(CHILD).is_none() {
        crate::launcher_messages::tests::run_status_test(
            "instance_mods::tests::a_switch_puts_no_confirmation_on_the_page",
            CHILD,
            "Player",
        );
        return;
    }
    two_native_mods();
    let (launcher, cx) = cx.add_window_view(Launcher::new);
    launcher.update(cx, |this, cx| this.instance_mods_count(cx));
    cx.run_until_parked();
    launcher.update(cx, |this, cx| {
        this.instance_mods_count(cx);
        let row = (this.instance_mods.list.iter())
            .find(|row| row.entry.is_some())
            .cloned()
            .expect("the tracked mod is listed");
        this.switch_mod(&row);
        assert!(this.mods_busy_plate().is_empty(), "{:?}", this.mods.message);
        let id = row.entry.as_ref().unwrap().project.clone();
        let home = this.mods.home();
        assert!(!horizon_launcher::browser::java::is_enabled(&home, &id));
        assert_eq!(
            crate::glass_toast::said(),
            Some(format!("{id} is off. The game reads this when it starts."))
        );
    });
}

#[gpui::test]
fn a_switch_that_fails_says_so_without_moving_the_page(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "HORIZON_SWITCH_FAILED_TEST";
    if std::env::var_os(CHILD).is_none() {
        crate::launcher_messages::tests::run_status_test(
            "instance_mods::tests::a_switch_that_fails_says_so_without_moving_the_page",
            CHILD,
            "Player",
        );
        return;
    }
    two_native_mods();
    let (launcher, cx) = cx.add_window_view(Launcher::new);
    launcher.update(cx, |this, cx| this.instance_mods_count(cx));
    cx.run_until_parked();
    launcher.update(cx, |this, cx| {
        this.instance_mods_count(cx);
        let row = (this.instance_mods.list.iter())
            .find(|row| row.entry.is_some())
            .cloned()
            .expect("the tracked mod is listed");
        // Something else holds the folder, so the switch can't happen. It is another thread:
        // this one could take its own lock again.
        let home = this.mods.home();
        let (held, is_held) = std::sync::mpsc::channel();
        let (done, is_done) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _lock = horizon_launcher::browser::try_lock_home(&home).unwrap();
            held.send(()).unwrap();
            let _ = is_done.recv();
        });
        is_held.recv().unwrap();
        this.switch_mod(&row);
        drop(done);
        holder.join().unwrap();
        assert!(this.mods_busy_plate().is_empty(), "{:?}", this.mods.message);
        // Nothing changed, so the row isn't drawn switched, even for a moment.
        let drawn = (this.instance_mods.list.iter())
            .find(|drawn| drawn.file == row.file)
            .unwrap();
        assert_eq!(drawn.on, row.on);
        assert_eq!(
            crate::glass_toast::said().as_deref(),
            Some(tr("Wait for the current operation to finish."))
        );
    });
}

#[gpui::test]
fn a_switched_off_native_mod_keeps_its_route_for_when_it_returns(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "HORIZON_SWITCH_BACK_TEST";
    if std::env::var_os(CHILD).is_none() {
        crate::launcher_messages::tests::run_status_test(
            "instance_mods::tests::a_switched_off_native_mod_keeps_its_route_for_when_it_returns",
            CHILD,
            "Player",
        );
        return;
    }
    two_native_mods();
    let (launcher, cx) = cx.add_window_view(Launcher::new);
    cx.run_until_parked();
    launcher.update(cx, |this, cx| this.native_routes(cx));
    cx.run_until_parked();
    let (home, before) = launcher.update(cx, |this, cx| {
        assert_eq!(this.native_routes(cx).mods.len(), 2);
        let home = this.mods.home();
        let before = native_status::fingerprint(&home, None);
        (home, before)
    });
    horizon_launcher::browser::java::set_enabled(&home, "second", false).unwrap();
    let changed = (0..50).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        native_status::fingerprint(&home, None) != before
    });
    assert!(changed, "the switch never reached the fingerprint");
    // The folder is read again without the mod that is now off.
    launcher.update(cx, |this, cx| this.native_routes(cx));
    cx.run_until_parked();
    launcher.update(cx, |this, cx| {
        let routes = this.native_routes(cx);
        assert!(routes.mods.iter().any(|(id, _)| id == "second"));
    });
}

#[gpui::test]
fn a_mod_that_is_off_shows_no_route(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "HORIZON_OFF_ROUTE_TEST";
    if std::env::var_os(CHILD).is_none() {
        crate::launcher_messages::tests::run_status_test(
            "instance_mods::tests::a_mod_that_is_off_shows_no_route",
            CHILD,
            "Player",
        );
        return;
    }
    two_native_mods();
    let (launcher, cx) = cx.add_window_view(Launcher::new);
    launcher.update(cx, |this, cx| this.instance_mods_count(cx));
    cx.run_until_parked();
    launcher.update(cx, |this, cx| {
        this.instance_mods_count(cx);
        let row = (this.instance_mods.list.iter())
            .find(|row| row.entry.is_some())
            .cloned()
            .expect("the tracked mod is listed");
        assert_eq!(
            row.route_chip_id(),
            row.entry.as_ref().map(|e| e.project.as_str())
        );
        this.switch_mod(&row);
        let off = (this.instance_mods.list.iter())
            .find(|drawn| drawn.file == row.file)
            .unwrap();
        assert!(!off.on);
        assert_eq!(off.route_chip_id(), None);
    });
}

#[gpui::test]
fn a_local_mod_switch_that_fails_says_so_without_moving_the_page(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "HORIZON_LOCAL_SWITCH_FAILED_TEST";
    if std::env::var_os(CHILD).is_none() {
        crate::launcher_messages::tests::run_status_test(
            "instance_mods::tests::a_local_mod_switch_that_fails_says_so_without_moving_the_page",
            CHILD,
            "Player",
        );
        return;
    }
    two_native_mods();
    let (launcher, cx) = cx.add_window_view(Launcher::new);
    launcher.update(cx, |this, cx| this.instance_mods_count(cx));
    cx.run_until_parked();
    launcher.update(cx, |this, cx| {
        this.instance_mods_count(cx);
        let row = (this.instance_mods.list.iter())
            .find(|row| row.native.is_some())
            .cloned()
            .expect("the untracked mod is listed");
        let native = row.native.clone().unwrap();
        let home = this.mods.home();
        let (held, is_held) = std::sync::mpsc::channel();
        let (done, is_done) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _lock = horizon_launcher::browser::try_lock_home(&home).unwrap();
            held.send(()).unwrap();
            let _ = is_done.recv();
        });
        is_held.recv().unwrap();
        this.switch_native_mod(&native, row.on);
        drop(done);
        holder.join().unwrap();
        assert!(this.mods_busy_plate().is_empty(), "{:?}", this.mods.message);
        assert_eq!(
            crate::glass_toast::said().as_deref(),
            Some(tr("Wait for the current operation to finish."))
        );
        let drawn = (this.instance_mods.list.iter())
            .find(|drawn| drawn.file == row.file)
            .unwrap();
        assert_eq!(drawn.on, row.on);

        // The switch itself fails too: the folder's list of mods can't be written.
        let list = this.mods.home().join("horizon-mods.txt");
        std::fs::remove_file(&list).unwrap();
        std::fs::create_dir(&list).unwrap();
        crate::glass_toast::say("something else");
        this.switch_native_mod(&native, row.on);
        assert!(this.mods_busy_plate().is_empty(), "{:?}", this.mods.message);
        assert_ne!(
            crate::glass_toast::said().as_deref(),
            Some("something else")
        );
    });
}

/// Hand-put files in `horizon-mods/`, listed, with the game having refused `a` and been unable to
/// compare `b` on version `one`.
fn answered_about_two_files(home: &Path) -> InstanceMods {
    let folder = home.join("horizon-mods");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.hmod"), b"a").unwrap();
    std::fs::write(folder.join("b.hmod"), b"b").unwrap();
    let mut mods = InstanceMods {
        list: read(home, false),
        fingerprint: "first".into(),
        ..InstanceMods::default()
    };
    let asked = mods.begin_wasm_check("one").expect("nothing was asked yet");
    assert_eq!(asked, ["horizon-mods/a.hmod", "horizon-mods/b.hmod"]);
    mods.refused
        .insert("horizon-mods/a.hmod".into(), "why".into());
    mods.unchecked.insert("horizon-mods/b.hmod".into());
    mods
}

/// What is shown now of `a` and `b`.
fn shown(mods: &InstanceMods) -> (bool, bool) {
    (
        mods.refused.contains_key("horizon-mods/a.hmod"),
        mods.unchecked.contains("horizon-mods/b.hmod"),
    )
}

#[test]
fn a_switch_keeps_what_the_game_said_of_unchanged_files_until_it_answers_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut mods = answered_about_two_files(dir.path());
    // Nothing changed: nothing to ask.
    assert_eq!(mods.begin_wasm_check("one"), None);
    // A switch changes the folder, not the files; a second may come before the answer.
    for fingerprint in ["switched off", "switched on"] {
        mods.fingerprint = fingerprint.into();
        assert_eq!(mods.begin_wasm_check("one").map(|f| f.len()), Some(2));
        assert_eq!(shown(&mods), (true, true), "{fingerprint}");
    }
}

#[test]
fn what_the_game_said_of_a_replaced_or_removed_file_is_dropped_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut mods = answered_about_two_files(dir.path());
    std::fs::write(dir.path().join("horizon-mods/a.hmod"), b"another a").unwrap();
    mods.list = read(dir.path(), false);
    mods.fingerprint = "a replaced".into();
    mods.begin_wasm_check("one");
    assert_eq!(shown(&mods), (false, true));

    std::fs::remove_file(dir.path().join("horizon-mods/b.hmod")).unwrap();
    mods.list = read(dir.path(), false);
    mods.fingerprint = "b removed".into();
    mods.begin_wasm_check("one");
    assert_eq!(shown(&mods), (false, false));
}

#[test]
fn what_one_game_said_is_not_shown_for_another() {
    let dir = tempfile::tempdir().unwrap();
    let mut mods = answered_about_two_files(dir.path());
    mods.begin_wasm_check("two");
    assert_eq!(shown(&mods), (false, false));
}
