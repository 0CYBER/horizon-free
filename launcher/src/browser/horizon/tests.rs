//! The registry source against the sample index of `horizon_platform::mod_package::index`
//! (`crates/horizon-mod-package/tests/index/`), its files served from disk.
use super::super::Support;
use super::*;
use crate::game_shader_api::tests::with_game;
use crate::test_lock::poison_lock;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/horizon-mod-package/tests/index")
}

/// The sample index with its files on disk, as a local test registry lists them.
pub(super) fn sample() -> Index {
    let text = fs::read_to_string(fixtures().join("index-v1.json")).unwrap();
    let mut index = Index::parse(&text).unwrap();
    for p in &mut index.projects {
        for v in &mut p.versions {
            let path = fixtures().join(&v.file.name);
            v.file.url = format!("file://{}", path.canonicalize().unwrap_or(path).display());
        }
    }
    index
}

pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horizon-launcher-registry-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn hud(index: &Index) -> Project {
    project_of(index, index.project("coords_hud").unwrap()).unwrap()
}

/// Installs the sample's checked content mod, as a modpack does.
fn put(index: &Index, files: &Files, home: &Path) -> Result<Vec<installed::Entry>, String> {
    let p = index.project("coords_hud").unwrap();
    install_version(index, files, p, &p.versions[0], home, &|_, _| {}).map(|e| vec![e])
}

#[test]
fn native_registry_entries_are_mods_that_say_they_run_native_code() {
    assert_eq!(kind_of(&index::Kind::NativeMod), Some(Kind::Mod));
    let mut index = sample();
    index.projects[0].kind = index::Kind::NativeMod;
    index.projects[0].versions[0].file.name = "coords_hud-0.1.0.hmod".into();
    let found = search(&index, &Query::new("", Kind::Mod));
    assert!(found.iter().any(|p| p.id == index.projects[0].id));
    let entry = |file: &str| {
        serde_json::from_value::<installed::Entry>(serde_json::json!({
            "source": "horizon", "project": "p", "slug": "p", "title": "P", "kind": "mod",
            "version": "1", "number": "1", "file": file, "checksum": "", "page": ""
        }))
        .unwrap()
    };
    assert_eq!(
        mod_id(&entry("horizon-native-mods/veinminer.hmod")),
        Some("veinminer")
    );
    assert_eq!(mod_id(&entry("horizon-mods/zoom.hmod")), Some("zoom"));
}

#[test]
fn build_filter_keeps_a_native_mod_made_for_another_build_until_its_check() {
    let mut index = sample();
    let mut native = index.projects[0].clone();
    native.kind = index::Kind::NativeMod;
    native.id = "zoom".into();
    native.downloads = 1_000_000;
    native.versions[0].api = format!("native-1/{}/{}", "a".repeat(40), "b".repeat(40));
    index.projects.push(native);

    let mut q = Query::new("", Kind::Mod);
    q.limit = 1;
    // Without an installed build the pin is still useful.
    let found = search(&index, &q);
    assert_eq!(found[0].built_for().as_deref(), Some("Built for aaaaaaa"));
    q.plays = Some(crate::native_fit::Plays {
        revision: "a".repeat(40),
    });
    assert_eq!(search(&index, &q)[0].id, "zoom");
    q.plays = Some(crate::native_fit::Plays {
        revision: "c".repeat(40),
    });
    // It may fit all the same: the page checks it.
    assert_eq!(search(&index, &q)[0].id, "zoom");
    q.filters.works_on = false;
    assert_eq!(search(&index, &q)[0].id, "zoom");
}

#[test]
fn unfiltered_shaders_show_their_api_without_allowing_an_incompatible_install() {
    with_game(&["0.2"], || {
        let mut index = sample();
        let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
        let mut newer = glow.versions[0].clone();
        newer.api = "0.1".into();
        glow.versions.insert(0, newer);
        let mut q = Query::new("", Kind::Shader);
        assert_eq!(
            search(&index, &q)[0].built_for().as_deref(),
            Some("Shader API 0.2")
        );
        index
            .projects
            .iter_mut()
            .find(|p| p.id == "glow")
            .unwrap()
            .versions
            .truncate(1);
        assert!(search(&index, &q).is_empty());
        q.filters.works_on = false;
        let found = search(&index, &q);
        assert_eq!(found[0].built_for().as_deref(), Some("Shader API 0.1"));
        assert!(!found[0].support().installable());
    });
}

#[test]
fn unfiltered_shaders_skip_revoked_versions_across_api_lines() {
    with_game(&["0.2"], || {
        let mut index = sample();
        let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
        glow.versions[0].api = "0.3".into();
        let mut revoked = glow.versions[0].clone();
        revoked.api = "0.1".into();
        revoked.file.sha256 = "1".repeat(64);
        index.revoked.push(index::Revoked {
            id: glow.id.clone(),
            sha256: Some(revoked.file.sha256.clone()),
            reason: "Test.".into(),
            date: String::new(),
        });
        glow.versions.insert(0, revoked);
        let mut unknown = glow.versions[1].clone();
        unknown.api = "0.4".into();
        unknown.capabilities = vec!["game-read".to_string()].into();
        glow.versions.insert(1, unknown);
        let mut q = Query::new("", Kind::Shader);
        assert!(search(&index, &q).is_empty());
        q.filters.works_on = false;
        let found = search(&index, &q);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].built_for().as_deref(), Some("Shader API 0.3"));
        assert!(!found[0].support().installable());
        assert!(found[0].blocked.as_deref().unwrap().contains("0.3"));

        index.revoked.last_mut().unwrap().sha256 = None;
        assert!(search(&index, &q).is_empty());
    });
}

#[test]
fn only_horizons_own_projects_go_without_the_not_endorsed_line() {
    let mut p = sample().projects[0].clone();
    p.authors = vec!["Horizon".into()];
    p.source = "https://github.com/horizon-rust/horizon-mod-zoom".into();
    assert!(official(&p));
    p.source = "https://github.com/someone/horizon-mod-zoom".into();
    assert!(!official(&p), "the name alone doesn't make it official");
    p.authors = vec!["levzzz5154".into()];
    assert!(!official(&p));
}

#[test]
fn only_horizons_own_projects_say_they_come_from_horizon() {
    let mut index = sample();
    let id = index.projects[0].id.clone();
    index.projects[0].authors = vec!["levzzz5154".into()];
    index.projects[0].source = "https://github.com/levzzz5154/horizon-mod-zoom".into();
    assert!(!official_in(Some(&index), &id), "a contributor's project");
    index.projects[0].authors = vec!["Horizon".into()];
    index.projects[0].source = "https://github.com/horizon-rust/horizon-mod-zoom".into();
    assert!(official_in(Some(&index), &id));
    assert!(!official_in(Some(&index), "not_listed"));
    assert!(!official_in(None, &id), "no index read yet");
}

#[test]
fn searches_by_kind_and_words() {
    let index = sample();
    let found = |text: &str, kind| -> Vec<String> {
        search(&index, &Query::new(text, kind))
            .into_iter()
            .map(|p| p.id)
            .collect()
    };
    assert_eq!(found("", Kind::Mod), ["coords_hud"]);
    assert_eq!(found("coordinates HUD", Kind::Mod), ["coords_hud"]);
    assert!(found("zoom", Kind::Mod).is_empty());
    // Modpacks under Modpacks; a kind this launcher can't install yet (a world) never.
    assert_eq!(found("", Kind::Modpack), ["cozy"]);
    assert!(found("skyblock", Kind::ResourcePack).is_empty());
    assert_eq!(found("", Kind::Shader), ["glow"]);
    // The index's download counts, most downloaded first (of native mods: the browser lists them).
    let mut counted = index.clone();
    counted.projects[0].kind = index::Kind::NativeMod;
    counted.projects[0].versions[0].file.name = "coords_hud-0.1.0.hmod".into();
    counted.projects.push(index::Project {
        id: "zoom".into(),
        name: "Zoom".into(),
        downloads: 12_345,
        ..counted.projects[0].clone()
    });
    counted.projects[0].downloads = 80;
    let first = search(&counted, &Query::new("", Kind::Mod));
    let order: Vec<(&str, u64)> = first.iter().map(|p| (p.id.as_str(), p.downloads)).collect();
    assert_eq!(order, [("zoom", 12_345), ("coords_hud", 80)]);
    // Newest orders by the day a project's first version came out, Updated by its latest.
    let mut dated = counted;
    let base = dated.projects[0].versions[0].clone();
    let version_on = |day: &str| index::Version {
        native_binaries: Vec::new(),
        published: day.into(),
        ..base.clone()
    };
    dated.projects[0].versions = vec![version_on("2026-09-01"), version_on("2026-01-01")];
    let zoom = dated.projects.iter().position(|p| p.id == "zoom").unwrap();
    dated.projects[zoom].versions = vec![version_on("2026-05-01")];
    let sorted = |sort| -> Vec<String> {
        let mut q = Query::new("", Kind::Mod);
        q.filters.sort = Some(sort);
        search(&dated, &q).into_iter().map(|p| p.id).collect()
    };
    assert_eq!(
        sorted(super::super::details::Sort::Newest),
        ["zoom", "coords_hud"]
    );
    assert_eq!(
        sorted(super::super::details::Sort::Updated),
        ["coords_hud", "zoom"]
    );
    assert_eq!(
        sorted(super::super::details::Sort::Downloads),
        ["zoom", "coords_hud"]
    );
    let p = hud(&index);
    assert_eq!(p.support(), super::super::Support::Works);
    assert_eq!(p.page, "https://playhorizon.dev/mods/coords_hud");
}

#[test]
fn update_rejects_a_changed_kind_without_removing_the_installed_file() {
    let mut index = sample();
    let home = scratch("changed-kind");
    put(&index, &Files::LOCAL, &home).unwrap();
    let project = index
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap();
    project.kind = index::Kind::NativeMod;
    let path = home.join("horizon-mods/coords_hud.hmod");
    let before = fs::read(&path).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let p = index.project("coords_hud").unwrap();
    let error =
        install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap_err();
    assert!(error.contains("different installed kind"), "{error}");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    fs::remove_dir_all(&home).unwrap();
}

/// A tracked native mod `coords_hud` 0.0.9 in `horizon-native-mods/`, as an update finds one.
fn installed_native(index: &Index, home: &Path) -> PathBuf {
    put(index, &Files::LOCAL, home).unwrap();
    let mut list = installed::Installed::load(home).unwrap();
    fs::remove_file(home.join(&list.entries[0].file)).unwrap();
    let file = "horizon-native-mods/coords_hud.hmod".to_owned();
    let path = home.join(&file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let manifest = format!(
        "id='coords_hud'\nname='HUD'\nversion='0.0.9'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let files: &[(&str, &[u8])] = &[
        ("Cargo.toml", b"[package]\nname='hud'\nversion='1'\n"),
        ("src/lib.rs", b"pub fn hooks() {}"),
    ];
    let bytes = horizon_platform::mod_package::Package::write_files(&manifest, files).unwrap();
    fs::write(&path, bytes).unwrap();
    list.entries[0].checksum = format!("SHA-256:{}", index::sha256_file(&path).unwrap());
    list.entries[0].version = "0.0.9".into();
    list.entries[0].number = "0.0.9".into();
    list.entries[0].file = file;
    list.save(home).unwrap();
    path
}

#[test]
fn a_native_mod_that_became_wasm_replaces_its_native_file() {
    let index = sample();
    let home = scratch("native-to-wasm");
    let old = installed_native(&index, &home);
    let p = index.project("coords_hud").unwrap();
    install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
    assert!(!old.exists(), "the native file is gone");
    assert!(home.join("horizon-mods/coords_hud.hmod").is_file());
    let list = installed::Installed::load(&home).unwrap();
    assert_eq!(list.entries.len(), 1);
    assert_eq!(list.entries[0].file, "horizon-mods/coords_hud.hmod");
    assert_eq!(list.entries[0].version, p.versions[0].version);
    fs::remove_dir_all(&home).unwrap();
}

/// The pin goes even when the replaced mod was switched off. In its own launcher folders,
/// since it installs versions and pins one.
#[test]
fn replacing_a_switched_off_native_mod_ends_the_native_build() {
    const CHILD: &str = "HORIZON_TEST_SWITCHED_OFF_NATIVE";
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let root = scratch("switched-off-native");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "browser::horizon::tests::replacing_a_switched_off_native_mod_ends_the_native_build",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
            .env("HORIZON_HOME", root.join("game"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        fs::remove_dir_all(&root).unwrap();
        return;
    };
    let base = "nightly-2026-11-21-aaaaaaa";
    let record = serde_json::json!({
        "base": base, "horizon": "a".repeat(40), "target": "client", "mods": [], "left_out": []
    });
    for tag in [base, "native-old"] {
        let dir = crate::backend::version_dir(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(crate::backend::COMPLETE), "").unwrap();
        if tag != base {
            fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
        }
    }
    let index = sample();
    let home = root.join("game");
    fs::create_dir_all(&home).unwrap();
    installed_native(&index, &home);
    java::set_enabled(&home, "coords_hud", false).unwrap();
    let id = crate::instances::DEFAULT;
    let pinned = || {
        let all = crate::instances::list();
        all.into_iter().find(|i| i.id == id).unwrap()
    };
    crate::instances::use_version_for(id, "native-old").unwrap();
    assert_eq!(pinned().home, home);
    assert_eq!(pinned().version.as_deref(), Some("native-old"));
    let p = index.project("coords_hud").unwrap();
    // As the launcher installs: `install_version` leaves the pins alone.
    let pick = Pick::default();
    install_planned(&index, &Files::LOCAL, p, &home, pick, || Ok(()), &|_, _| {}).unwrap();
    assert!(!home.join("horizon-native-mods/coords_hud.hmod").exists());
    assert_eq!(pinned().version.as_deref(), Some(base));
}

#[test]
fn a_native_file_changed_by_hand_is_not_replaced_by_wasm() {
    let index = sample();
    let home = scratch("native-to-wasm-edited");
    let old = installed_native(&index, &home);
    let mut list = installed::Installed::load(&home).unwrap();
    list.entries[0].checksum = format!("SHA-256:{}", "0".repeat(64));
    list.save(&home).unwrap();
    let before = fs::read(&old).unwrap();
    let p = index.project("coords_hud").unwrap();
    let error =
        install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap_err();
    assert!(error.contains("changed by hand"), "{error}");
    assert_eq!(fs::read(&old).unwrap(), before);
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn installed_kind_comes_from_the_archive_not_its_folder() {
    for native in [false, true] {
        let mut index = sample();
        let home = scratch(if native {
            "native-in-content"
        } else {
            "content-in-native"
        });
        put(&index, &Files::LOCAL, &home).unwrap();
        let mut list = installed::Installed::load(&home).unwrap();
        let old = home.join(&list.entries[0].file);
        let folder = if native {
            "horizon-mods"
        } else {
            "horizon-native-mods"
        };
        fs::create_dir_all(home.join(folder)).unwrap();
        let file = format!("{folder}/misplaced.hmod");
        let path = home.join(&file);
        if native {
            let manifest = format!(
                "id='coords_hud'\nname='HUD'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                "a".repeat(40),
                "b".repeat(40)
            );
            let files: &[(&str, &[u8])] = &[
                ("Cargo.toml", b"[package]\nname='hud'\nversion='1'\n"),
                ("src/lib.rs", b"pub fn hooks() {}"),
            ];
            fs::write(
                &path,
                horizon_platform::mod_package::Package::write_files(&manifest, files).unwrap(),
            )
            .unwrap();
            index::native::Bundle::read(&path).unwrap();
            index
                .projects
                .iter_mut()
                .find(|p| p.id == "coords_hud")
                .unwrap()
                .kind = index::Kind::NativeMod;
        } else {
            fs::copy(&old, &path).unwrap();
        }
        list.entries[0].file = file;
        list.save(&home).unwrap();
        let p = index.project("coords_hud").unwrap();
        let result = install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {});
        assert!(result.is_ok(), "{result:?}");
        assert!(path.is_file());
        fs::remove_dir_all(home).unwrap();
    }
}

#[test]
fn corrupt_installed_archive_is_not_treated_as_content() {
    let index = sample();
    let home = scratch("corrupt-installed");
    put(&index, &Files::LOCAL, &home).unwrap();
    let path = home.join("horizon-mods/coords_hud.hmod");
    fs::write(&path, b"not a zip").unwrap();
    let before = fs::read(&path).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let p = index.project("coords_hud").unwrap();
    let error =
        install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap_err();
    assert!(error.contains("Cannot inspect installed"), "{error}");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn removing_native_mod_does_not_remove_a_separate_content_file() {
    let index = sample();
    let home = scratch("native-remove");
    put(&index, &Files::LOCAL, &home).unwrap();
    let mut list = installed::Installed::load(&home).unwrap();
    list.entries[0].file = "horizon-native-mods/coords_hud.hmod".into();
    list.save(&home).unwrap();
    fs::create_dir_all(home.join("horizon-native-mods")).unwrap();
    fs::write(home.join("horizon-native-mods/coords_hud.hmod"), "").unwrap();
    installed::remove(&home, "coords_hud").unwrap();
    assert!(home.join("horizon-mods/coords_hud.hmod").is_file());
    assert!(!home.join("horizon-native-mods/coords_hud.hmod").exists());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn companions_group_under_their_primary_card() {
    let mut index = sample();
    {
        let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
        glow.companion_of = Some("coords_hud".into());
        glow.downloads = 30;
    }
    index
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap()
        .downloads = 70;
    // The primary's kind lists one card, with the group's downloads.
    let found = search(&index, &Query::new("", Kind::Mod));
    assert_eq!(
        found.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["coords_hud"]
    );
    assert_eq!(found[0].downloads, 100);
    // The companion's kind lists none of its own, even showing everything.
    assert!(search(&index, &Query::new("", Kind::Shader)).is_empty());
    let mut everything = Query::new("", Kind::Shader);
    everything.everything = true;
    assert!(search(&index, &everything).is_empty());
    // The companion's own words find the primary's card in its kind.
    assert_eq!(
        search(&index, &Query::new("glow", Kind::Mod))
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["coords_hud"]
    );
    // Each companion is still its own project, looked up by id as before.
    assert_eq!(
        companion_projects_in(&index, "coords_hud")
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["glow"]
    );
    let body = details_body(&index, index.project("coords_hud").unwrap());
    assert!(body.contains("## Components"), "{body}");
    assert!(
        body.contains(&format!("Soft Glow (shader) 1.0.0 for {GAME}")),
        "{body}"
    );
    let body = details_body(&index, index.project("glow").unwrap());
    assert!(body.starts_with("Part of Coordinates HUD."), "{body}");
    // A group stays listed while any member supports the game: with the
    // primary's only version gone, the companion's keeps the card.
    let mut unavailable = sample();
    unavailable
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap()
        .versions
        .clear();
    unavailable
        .projects
        .iter_mut()
        .find(|p| p.id == "glow")
        .unwrap()
        .companion_of = Some("coords_hud".into());
    assert_eq!(
        search(&unavailable, &Query::new("", Kind::Mod))
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["coords_hud"]
    );
    // A primary whose version for this game is taken down still lists the
    // group when a companion installs; the card reads as usable.
    with_game(&["0.2"], || {
        let mut taken_down = sample();
        taken_down
            .projects
            .iter_mut()
            .find(|p| p.id == "glow")
            .unwrap()
            .companion_of = Some("coords_hud".into());
        let sha = taken_down
            .projects
            .iter()
            .find(|p| p.id == "coords_hud")
            .unwrap()
            .versions[0]
            .file
            .sha256
            .clone();
        taken_down.revoked.push(index::Revoked {
            id: "coords_hud".into(),
            sha256: Some(sha),
            reason: "Test.".into(),
            date: String::new(),
        });
        let found = search(&taken_down, &Query::new("", Kind::Mod));
        assert_eq!(
            found.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["coords_hud"]
        );
        assert!(found[0].support().installable(), "{:?}", found[0].support());
        assert!(found[0].blocked.is_none(), "{:?}", found[0].blocked);
    });
}

#[test]
fn searches_by_category_and_tag() {
    let mut index = sample();
    let glow = index.projects.iter().position(|p| p.id == "glow").unwrap();
    index.projects[glow].categories = vec!["fantasy".into(), "bloom".into()];
    index.projects[glow].tags = vec!["sunset".into()];
    let found = |text: &str, categories: &[&str]| -> Vec<String> {
        let mut q = Query::new(text, Kind::Shader);
        q.filters.categories = categories.iter().map(|c| c.to_string()).collect();
        search(&index, &q).into_iter().map(|p| p.id).collect()
    };
    assert_eq!(found("", &["bloom"]), ["glow"]);
    assert_eq!(found("", &["bloom", "fantasy"]), ["glow"]);
    assert!(
        found("", &["bloom", "pbr"]).is_empty(),
        "every category asked"
    );
    assert_eq!(found("sunset", &[]), ["glow"], "tags are searched");
    assert!(found("dawn", &[]).is_empty());
    let tagged = |tags: &[&str]| -> Vec<String> {
        let mut q = Query::new("", Kind::Shader);
        q.filters.tags = tags.iter().map(|t| t.to_string()).collect();
        search(&index, &q).into_iter().map(|p| p.id).collect()
    };
    assert_eq!(tagged(&["sunset"]), ["glow"]);
    assert!(tagged(&["sunset", "dawn"]).is_empty(), "every tag asked");
    // The filter offers the kind's own list: a resolution for resource packs, not for shaders.
    let shader = Registry.tags(Kind::Shader).unwrap().categories;
    assert!(shader.iter().any(|c| c.name == "path-tracing"));
    let packs = Registry.tags(Kind::ResourcePack).unwrap().categories;
    assert!(packs.iter().any(|c| c.name == "16x"));
    assert!(!shader.iter().any(|c| c.name == "16x"));
}

#[test]
fn the_tag_filter_offers_the_kinds_tags_most_used_first() {
    let mut index = sample();
    let at = |index: &Index, id: &str| index.projects.iter().position(|p| p.id == id).unwrap();
    let glow = at(&index, "glow");
    index.projects[glow].tags = vec![
        "sunset".into(),
        "cozy".into(),
        "sunset".into(),
        "Not Plain".into(),
    ];
    assert_eq!(
        tags_of(&index, Kind::Shader),
        ["cozy", "sunset"],
        "ties by name"
    );
    let mut dusk = index.projects[glow].clone();
    dusk.id = "dusk".into();
    dusk.tags = vec!["sunset".into()];
    index.projects.push(dusk);
    let hud = at(&index, "coords_hud");
    index.projects[hud].tags = vec!["pvp".into()];
    assert_eq!(tags_of(&index, Kind::Shader), ["sunset", "cozy"]);
    assert_eq!(tags_of(&index, Kind::Mod), ["pvp"], "each kind its own");
    assert!(tags_of(&index, Kind::DataPack).is_empty());
}

fn write_archive(path: &Path, files: &[(&str, &str)]) {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for &(name, text) in files {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

/// A data pack zip with one function, and the registry project that lists it.
fn data_pack(index: &mut Index, dir: &Path) -> Project {
    let path = dir.join("lanterns-1.0.0.zip");
    write_archive(
        &path,
        &[
            (
                "pack.mcmeta",
                r#"{"pack": {"description": "Lanterns", "pack_format": 94}}"#,
            ),
            ("data/lanterns/function/light.mcfunction", "say lit"),
        ],
    );
    let base = index.project("glow").unwrap().clone();
    let mut version = base.versions[0].clone();
    version.version = "1.0.0".into();
    version.api = "94".into();
    version.side = None;
    version.capabilities = Default::default();
    version.requires.clear();
    version.file = index::File {
        name: "lanterns-1.0.0.zip".into(),
        url: format!("file://{}", path.display()),
        size: fs::metadata(&path).unwrap().len(),
        sha256: index::sha256_file(&path).unwrap(),
        signature: None,
    };
    index.projects.push(index::Project {
        id: "lanterns".into(),
        kind: index::Kind::DataPack,
        name: "Lanterns".into(),
        key: None,
        versions: vec![version],
        ..base
    });
    project_of(index, index.project("lanterns").unwrap()).unwrap()
}

#[test]
fn a_registry_data_pack_is_checked_then_goes_into_a_world() {
    let dir = scratch("datapack");
    let mut index = sample();
    let p = data_pack(&mut index, &dir);
    assert_eq!(p.kind, Kind::DataPack);
    assert_eq!(p.support(), super::super::Support::Works);
    let found: Vec<String> = search(&index, &Query::new("", Kind::DataPack))
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(found, ["lanterns"]);
    // Not into the game folder: into a world.
    assert!(install_from(&index, &Files::LOCAL, &p, &dir.join("home"), &|_, _| {}).is_err());
    let (zip, number) =
        fetch_datapack_from(&index, &Files::LOCAL, &p, &dir.join("dl"), &|_| {}).unwrap();
    assert_eq!(number, "1.0.0");
    let world = dir.join("world");
    let pack = crate::datapacks::add(&world, &zip).unwrap();
    assert!(world.join("datapacks").join(&pack.file).is_file());

    // A file other than the one the index lists never gets there.
    let mut changed = index.clone();
    let at = changed.projects.len() - 1;
    changed.projects[at].versions[0].file.sha256 = "0".repeat(64);
    let e =
        fetch_datapack_from(&changed, &Files::LOCAL, &p, &dir.join("dl2"), &|_| {}).unwrap_err();
    assert!(e.contains("checksum") || e.contains("SHA-256"), "{e}");
    // Nor one taken down.
    index.revoked.push(index::Revoked {
        id: "lanterns".into(),
        sha256: None,
        reason: "Test.".into(),
        date: String::new(),
    });
    let e = fetch_datapack_from(&index, &Files::LOCAL, &p, &dir.join("dl3"), &|_| {}).unwrap_err();
    assert_eq!(e, "Lanterns was taken down: Test.");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn screenshots_are_the_gallery_from_the_registry_only() {
    let mut p = sample().projects[0].clone();
    assert!(gallery_of(&p).is_empty());
    let pages = "https://horizon-rust.github.io/horizon-mods/screenshots/coords_hud";
    p.screenshots = vec![
        format!("{pages}/b.png"),
        "https://example.com/tracker.png".into(),
        format!("{pages}/a.jpg"),
    ];
    let urls: Vec<String> = gallery_of(&p).into_iter().map(|i| i.url).collect();
    assert_eq!(urls, [format!("{pages}/b.png"), format!("{pages}/a.jpg")]);
}

#[test]
fn installs_combined_native_content_as_one_hmod() {
    let home = scratch("native-content-install");
    let archive = home.join("source.hmod");
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    write_archive(
        &archive,
        &[
            (
                "Cargo.toml",
                "[package]\nname='coords_hud'\nversion='0.1.0'\n",
            ),
            ("src/lib.rs", "fn hook() {}"),
            (
                "horizon-mod.toml",
                &format!(
                    "id='coords_hud'\nname='Sound proof'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='{GAME}'\nhorizon='{a}'\nmixins='{b}'\n"
                ),
            ),
            ("assets/coords_hud/sounds.json", "{}"),
        ],
    );
    let bytes = fs::read(&archive).unwrap();
    let mut index = sample();
    let p = &mut index.projects[0];
    p.kind = index::Kind::NativeMod;
    p.key = None;
    let v = &mut p.versions[0];
    v.api = format!("native-1/{a}/{b}");
    v.version = "0.1.0".into();
    v.game = GAME.into();
    v.side = None;
    v.requires.clear();
    v.capabilities = Default::default();
    v.file.name = "coords_hud.hmod".into();
    v.file.url = format!("file://{}", archive.display());
    v.file.size = bytes.len() as u64;
    v.file.sha256 = index::sha256(&bytes);
    v.file.signature = None;
    let p = &index.projects[0];
    let entry =
        install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
    assert_eq!(entry.file, "horizon-native-mods/coords_hud.hmod");
    assert_eq!(mod_id(&entry), Some("coords_hud"));
    let bundle = index::native::Bundle::read(&home.join(&entry.file)).unwrap();
    assert_eq!(bundle.files["assets/coords_hud/sounds.json"], b"{}");
    assert_eq!(crate::native_status::enabled(&home).len(), 1);
    installed::remove(&home, "coords_hud").unwrap();
    assert!(!home.join(entry.file).exists());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn installs_checked_turns_on_and_removes() {
    let index = sample();
    let home = scratch("install");
    let p = hud(&index);
    let done = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap();
    assert_eq!(done[0].file, "horizon-mods/coords_hud.hmod");
    assert!(done[0].skipped.is_empty());
    assert_eq!(done[0].verdict.as_deref(), Some("Verified"));
    assert_eq!(
        done[0].checksum,
        "SHA-256:f891bde88f4b841fd35c4f3305bc8904b671ebe9d5ad28d5aecc57e8b23fc3ce"
    );
    assert!(home.join("horizon-mods/coords_hud.hmod").is_file());
    let list = fs::read_to_string(home.join("horizon-mods.txt")).unwrap();
    assert_eq!(list, "mod.coords_hud:true\n");
    assert_eq!(
        fs::read_dir(home.join("mod-browser/downloads"))
            .unwrap()
            .count(),
        0
    );
    // Installed already: nothing to do.
    let again = put(&index, &Files::LOCAL, &home).unwrap();
    assert_eq!(again, done);

    let mut revoked = index.clone();
    revoked.revoked.push(index::Revoked {
        id: "coords_hud".into(),
        sha256: None,
        reason: "Test.".into(),
        date: String::new(),
    });
    let said = turn_off_revoked(&revoked, &home);
    assert_eq!(said, ["Coordinates HUD was taken down and is off: Test."]);
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        ""
    );

    installed::remove(&home, "coords_hud").unwrap();
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    assert!(installed::Installed::load(&home)
        .unwrap()
        .entries
        .is_empty());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn executable_content_is_refused_without_installing_or_skipping_code() {
    use std::io::Write;
    let home = scratch("executable");
    let path = home.join("executable.hmod");
    fs::copy(fixtures().join("coords_hud-0.1.0.hmod"), &path).unwrap();
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut zip = zip::ZipWriter::new_append(file).unwrap();
    zip.start_file("mod.wasm", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"\0asm").unwrap();
    zip.finish().unwrap();
    let mut index = sample();
    let p = &mut index.projects[0];
    p.key = None;
    let v = &mut p.versions[0];
    v.file.url = format!("file://{}", path.display());
    v.file.size = fs::metadata(&path).unwrap().len();
    v.file.sha256 = index::sha256_file(&path).unwrap();
    v.file.signature = None;
    let e = put(&index, &Files::LOCAL, &home).unwrap_err();
    assert_eq!(e, "mod.wasm needs a [wasm] section");
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    assert!(installed::Installed::load(&home)
        .unwrap()
        .entries
        .is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn installs_a_shader_pack_into_shaderpacks() {
    // Said here: otherwise the folder goes by whichever game other tests, or an earlier run, left
    // installed in the tests' shared home, and one that says no shader API gets no shader pack.
    with_game(&["0.2"], installs_and_removes_a_shader_pack);
}

fn installs_and_removes_a_shader_pack() {
    let index = sample();
    let home = scratch("shader");
    let p = project_of(&index, index.project("glow").unwrap()).unwrap();
    assert_eq!(p.support(), super::super::Support::Works);
    let done = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap();
    assert_eq!(done[0].file, "shaderpacks/glow-1.0.0.hshader");
    assert_eq!(done[0].kind, Kind::Shader);
    assert!(home.join("shaderpacks/glow-1.0.0.hshader").is_file());
    // Not a mod: nothing turns on in horizon-mods.txt; the game's Shader Packs page picks it.
    assert!(!home.join("horizon-mods.txt").exists());

    let mut revoked = index.clone();
    revoked.revoked.push(index::Revoked {
        id: "glow".into(),
        sha256: None,
        reason: "Test.".into(),
        date: String::new(),
    });
    let said = turn_off_revoked(&revoked, &home);
    assert_eq!(said, ["Soft Glow was taken down: Test. Remove it."]);

    installed::remove(&home, "glow").unwrap();
    assert!(!home.join("shaderpacks/glow-1.0.0.hshader").exists());
    // A file of the same name the registry didn't put there is left alone.
    fs::write(home.join("shaderpacks/glow-1.0.0.hshader"), b"mine").unwrap();
    let e = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap_err();
    assert_eq!(
        e,
        "shaderpacks/glow-1.0.0.hshader is already there: move it away first."
    );
    fs::remove_dir_all(&home).unwrap();
}

/// The browser's versions of `id`, as `Registry::versions` gives them.
fn versions_of(index: &Index, id: &str) -> Vec<Version> {
    let p = index.project(id).unwrap();
    p.versions.iter().map(|v| version_of(index, p, v)).collect()
}

/// A shader pack whose every version is for a shader API the installed game doesn't serve is
/// marked, and neither picked nor downloaded (#17245).
#[test]
#[ignore = "daily"]
fn shader_packs_for_another_shader_api_are_marked_and_not_installed() {
    with_game(&["0.2"], marked_and_not_installed);
}

fn marked_and_not_installed() {
    let mut index = sample();
    let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
    glow.versions[0].api = "0.1".into();
    let versions = versions_of(&index, "glow");
    assert_eq!(
        versions[0].blocked.as_deref(),
        Some("needs shader API 0.1; this Horizon serves 0.2")
    );
    assert!(super::super::pick(Kind::Shader, &versions, true).is_none());
    let p = index.project("glow").unwrap();
    assert_eq!(
        newest(&index, p).unwrap_err(),
        "Soft Glow needs shader API 0.1; this Horizon serves 0.2."
    );
    assert!(installable(&index, p).is_none());
    let home = scratch("shader-api");
    let project = project_of(&index, p).unwrap();
    // The card, the CLI and MCP give this answer. As everything that can't be installed here,
    // it is left out of the list, and listed last with `everything`.
    let marked =
        super::super::Support::No("Made for shader API 0.1: this Horizon serves 0.2.".into());
    assert_eq!(project.support(), marked);
    assert!(search(&index, &Query::new("", Kind::Shader)).is_empty());
    let everything = Query {
        everything: true,
        ..Query::new("", Kind::Shader)
    };
    let listed = search(&index, &everything);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].support(), marked);
    // Not counted as a mod for the earlier mod system by the note above the list.
    assert!(matches!(
        blocked(&index, p),
        Some(Blocked::OtherShaderApi(_))
    ));
    let e = install_from(&index, &Files::LOCAL, &project, &home, &|_, _| {}).unwrap_err();
    assert_eq!(
        e,
        "Soft Glow needs shader API 0.1; this Horizon serves 0.2."
    );
    assert!(!home.join("mod-browser").exists(), "nothing was downloaded");
    assert!(!home.join("shaderpacks").exists());
    fs::remove_dir_all(&home).unwrap();
}

/// A newer version that asks for a capability this Horizon doesn't know is passed over by an
/// install, as the page and automatic updates pass it over (`installable`): Install takes the
/// newest version the game can load, and says why when there is none.
#[test]
fn install_passes_over_a_newer_version_this_horizon_cant_load() {
    let mut index = sample();
    let entry = index
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap();
    entry.versions[0].game = GAME.into();
    let loadable = entry.versions[0].version.clone();
    let mut newer = entry.versions[0].clone();
    newer.version = "9.0.0".into();
    newer.capabilities = vec!["game-read".to_string()].into();
    newer.file.sha256 = "1".repeat(64);
    entry.versions.insert(0, newer);
    let p = index.project("coords_hud").unwrap();
    assert_eq!(installable(&index, p).unwrap().version, loadable);
    assert_eq!(newest(&index, p).unwrap().version, loadable);
    let home = scratch("unknown-capability");
    let done = install_from(&index, &Files::LOCAL, &hud(&index), &home, &|_, _| {}).unwrap();
    assert_eq!(done[0].version, loadable);
    fs::remove_dir_all(&home).unwrap();
    let mut only = index.clone();
    only.projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap()
        .versions
        .truncate(1);
    let e = newest(&only, only.project("coords_hud").unwrap()).unwrap_err();
    assert!(e.contains("earlier mod system (game-read)"), "{e}");
}

/// A newer version for a shader API the installed game doesn't serve above one for a line it
/// does: the one that runs is picked, installed and updated to.
#[test]
#[ignore = "daily"]
fn a_shader_pack_offers_its_newest_version_for_this_shader_api() {
    with_game(&["0.2"], offers_its_newest_version_for_the_games_shader_api);
}

fn offers_its_newest_version_for_the_games_shader_api() {
    let mut index = sample();
    let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
    let mut old_api = glow.versions[0].clone();
    old_api.version = "1.1.0".into();
    old_api.api = "0.1".into();
    old_api.file.sha256 = "1".repeat(64);
    glow.versions.insert(0, old_api);
    let versions = versions_of(&index, "glow");
    let picked = super::super::pick(Kind::Shader, &versions, true).unwrap();
    assert_eq!(picked.number, "1.0.0");
    let p = index.project("glow").unwrap();
    assert_eq!(newest(&index, p).unwrap().version, "1.0.0");
    assert_eq!(installable(&index, p).unwrap().version, "1.0.0");
    let home = scratch("shader-api-mixed");
    let project = project_of(&index, p).unwrap();
    assert_eq!(project.support(), super::super::Support::Works);
    let done = install_from(&index, &Files::LOCAL, &project, &home, &|_, _| {}).unwrap();
    assert_eq!(done[0].version, "1.0.0");
    fs::remove_dir_all(&home).unwrap();
}

/// A registry shader pack made for shader API 0.1 on disk, as the registry's 13 packs are:
/// `glow`'s only version, or its newest above the sample's 0.2 one.
fn glow_for_0_1(index: &mut Index, dir: &Path, only: bool) {
    let path = dir.join("glow-0.9.0.hshader");
    write_archive(
        &path,
        &[
            (
                horizon_shader_api::MANIFEST,
                "schema = 1\nid = \"glow\"\nname = \"Soft Glow\"\nversion = \"0.9.0\"\napi = \"0.1\"\n\
             [[post]]\nfile = \"post.wgsl\"\n",
            ),
            (
                "post.wgsl",
                "fn post(input: PostInput) -> vec4<f32> { return input.color; }\n",
            ),
        ],
    );
    let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
    let mut version = glow.versions[0].clone();
    version.version = "0.9.0".into();
    version.api = "0.1".into();
    version.file = index::File {
        name: "glow-0.9.0.hshader".into(),
        url: format!("file://{}", path.display()),
        size: fs::metadata(&path).unwrap().len(),
        sha256: index::sha256_file(&path).unwrap(),
        signature: None,
    };
    if only {
        glow.versions.clear();
    }
    glow.versions.insert(0, version);
}

/// What the browser, an install and an automatic update make of `glow` in `index`: the version
/// each takes (an install really downloads and checks it), or the reason the card gives.
fn glow_taken(index: &Index, name: &str) -> Result<String, String> {
    let p = index.project("glow").unwrap();
    let project = project_of(index, p).unwrap();
    let home = scratch(name);
    let installed = install_from(index, &Files::LOCAL, &project, &home, &|_, _| {});
    let versions = versions_of(index, "glow");
    let picked = super::super::pick(Kind::Shader, &versions, true);
    let listed = search(index, &Query::new("", Kind::Shader)).len() == 1;
    let taken = match (installed, project.support()) {
        (Ok(done), super::super::Support::Works) => {
            let version = done[0].version.clone();
            assert!(home.join(&done[0].file).is_file());
            // The three places agree: the card, the picked version, the install, the update.
            assert_eq!(picked.unwrap().number, version);
            assert_eq!(newest(index, p).unwrap().version, version);
            assert_eq!(installable(index, p).unwrap().version, version);
            assert!(listed);
            Ok(version)
        }
        (Err(refused), super::super::Support::No(why)) => {
            assert!(picked.is_none() && installable(index, p).is_none() && !listed);
            assert!(newest(index, p).is_err());
            assert!(!home.join("mod-browser").exists(), "nothing was downloaded");
            assert!(
                refused.starts_with("Soft Glow needs shader API "),
                "{refused}"
            );
            Err(why)
        }
        other => panic!("the card and the install disagree: {other:?}"),
    };
    fs::remove_dir_all(&home).unwrap();
    taken
}

/// The launcher offers and installs a shader pack for the game it installed, not for the build
/// it is itself (#17527): a game that serves 0.1 and 0.2, one that serves only 0.2 (main since
/// #15886), and the Nightly of 2026-11-13, whose `--launch-api` says 0.1. The 0.1 file goes
/// through the index's checks although this launcher's own checker can't read it.
#[test]
#[ignore = "daily"]
fn shader_packs_are_offered_for_the_shader_api_the_installed_game_serves() {
    let dir = scratch("shader-api-game");
    let only_0_2 = sample();
    let (mut only_0_1, mut mixed) = (sample(), sample());
    glow_for_0_1(&mut only_0_1, &dir, true);
    glow_for_0_1(&mut mixed, &dir, false);
    let taken = |game: &[&str], index: &Index| with_game(game, || glow_taken(index, "taken"));
    let ok = |version: &str| Ok(version.to_owned());
    let made_for = |api: &str, served: &str| {
        Err(format!(
            "Made for shader API {api}: this Horizon serves {served}."
        ))
    };

    let both = ["0.1", "0.2"];
    assert_eq!(taken(&both, &only_0_1), ok("0.9.0"));
    assert_eq!(taken(&both, &only_0_2), ok("1.0.0"));
    assert_eq!(taken(&both, &mixed), ok("0.9.0"));

    assert_eq!(taken(&["0.2"], &only_0_1), made_for("0.1", "0.2"));
    assert_eq!(taken(&["0.2"], &only_0_2), ok("1.0.0"));
    assert_eq!(taken(&["0.2"], &mixed), ok("1.0.0"));

    assert_eq!(taken(&["0.1"], &only_0_1), ok("0.9.0"));
    assert_eq!(taken(&["0.1"], &only_0_2), made_for("0.2", "0.1"));
    assert_eq!(taken(&["0.1"], &mixed), ok("0.9.0"));

    // A game that gave no answer: the launcher's own line, as before.
    assert_eq!(glow_taken(&only_0_1, "taken"), made_for("0.1", "0.2"));
    fs::remove_dir_all(&dir).unwrap();
}

/// Two instances playing different games: what is installed into one, updated in it and marked
/// in its pack list goes by the game that instance plays, not by the selected instance's
/// (#17527). In its own launcher folders, since it installs versions and makes an instance.
#[test]
fn a_shader_pack_goes_by_the_game_of_the_instance_it_is_for() {
    const CHILD: &str = "HORIZON_TEST_TWO_GAMES";
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let root = scratch("two-games");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "browser::horizon::tests::a_shader_pack_goes_by_the_game_of_the_instance_it_is_for",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
            .env("HORIZON_HOME", root.join("game"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_NO_AUDIO", "1")
            .env("HORIZON_LAUNCHER_TRASH", root.join("trash"))
            .env("HORIZON_LAUNCHER_CLIPBOARD", root.join("clipboard"))
            .env("HORIZON_LAUNCHER_DESKTOP", root.join("desktop"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        fs::remove_dir_all(&root).unwrap();
        return;
    };
    use crate::game_shader_api::tests::answers;
    // The selected instance plays the launcher's version, the newest: a game from main. The
    // other one keeps the Nightly of 2026-11-13.
    answers("nightly-2026-11-13-9f42064", &["0.1"]);
    answers("nightly-2026-11-16-aaaaaaa", &["0.2"]);
    let selected = crate::instances::selected();
    crate::instances::create("Kept", None).unwrap();
    let kept = crate::instances::edit("Kept", |meta| {
        meta.version = Some("nightly-2026-11-13-9f42064".into());
    })
    .unwrap();
    assert_ne!(kept.home, selected.home);
    assert_eq!(crate::game_shader_api::served(), ["0.2"]);

    let for_0_2 = sample();
    let mut for_0_1 = sample();
    glow_for_0_1(&mut for_0_1, &root, true);
    let install = |index: &Index, home: &Path| {
        let project = project_of(index, index.project("glow").unwrap()).unwrap();
        let done = install_from(index, &Files::LOCAL, &project, home, &|_, _| {});
        done.map(|done| done[0].version.clone())
    };
    assert_eq!(
        install(&for_0_2, &kept.home).unwrap_err(),
        "Soft Glow needs shader API 0.2; this Horizon serves 0.1."
    );
    {
        // An operation on one folder that reaches into another (an instance's command that
        // installs into another profile): each folder goes by its own game, and the outer
        // one's comes back.
        use crate::game_shader_api::{for_home, served};
        let _outer = for_home(&selected.home);
        assert_eq!(served(), ["0.2"]);
        assert_eq!(install(&for_0_1, &kept.home).unwrap(), "0.9.0");
        assert_eq!(served(), ["0.2"]);
        let inner = for_home(&kept.home);
        let same = for_home(&kept.home);
        assert_eq!(served(), ["0.1"]);
        drop(same);
        assert_eq!(served(), ["0.1"]);
        drop(inner);
        assert_eq!(served(), ["0.2"]);
    }
    assert_eq!(
        install(&for_0_1, &selected.home).unwrap_err(),
        "Soft Glow needs shader API 0.1; this Horizon serves 0.2."
    );
    assert_eq!(install(&for_0_2, &selected.home).unwrap(), "1.0.0");

    // An installed game that didn't say its lines (too slow at its first start, say): no shader
    // pack goes in by the launcher's own line, not even one refused as made for another game,
    // and the next install asks it again and goes by its answer.
    let quiet = "nightly-2026-11-17-bbbbbbb";
    fs::create_dir_all(crate::backend::version_dir(quiet)).unwrap();
    fs::write(crate::backend::version_dir(quiet).join(".installed"), "").unwrap();
    crate::instances::create("Quiet", None).unwrap();
    let quiet_home = crate::instances::edit("Quiet", |meta| meta.version = Some(quiet.into()))
        .unwrap()
        .home;
    assert_eq!(
        install(&for_0_1, &quiet_home).unwrap_err(),
        "Soft Glow: the installed game didn't say which shader API it serves. Try again."
    );
    assert!(
        !quiet_home.join("mod-browser").exists(),
        "nothing was downloaded"
    );
    crate::game_shader_api::tests::will_say(quiet, &["0.1"]);
    assert_eq!(install(&for_0_1, &quiet_home).unwrap(), "0.9.0");

    // A newer version for 0.2 comes out: the instance on the Nightly stays on its 0.1 version.
    let mut newer = sample();
    glow_for_0_1(&mut newer, &root, false);
    newer
        .projects
        .iter_mut()
        .find(|p| p.id == "glow")
        .unwrap()
        .versions
        .swap(0, 1);
    let play = auto::Context { in_pack: false };
    let report = auto::run_with(&newer, &Files::LOCAL, &kept.home, &play, &|_, _| {});
    assert_eq!(report, auto::Report::default());
    assert!(kept.home.join("shaderpacks/glow-0.9.0.hshader").is_file());
    // Its pack list doesn't mark the pack its game runs.
    let listed = crate::packs::list(&kept.home, crate::packs::Kind::Shader);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].unsupported, None);

    let native = "native-blocked-shader-test";
    let base = "nightly-2026-11-18-ccccccc";
    crate::instances::create("Native", None).unwrap();
    let native_home = crate::instances::edit("Native", |meta| meta.version = Some(native.into()))
        .unwrap()
        .home;
    crate::instances::select("Native").unwrap();
    assert!(crate::game_shader_api::said().is_ok());

    // The disabled mod is compiled into the native build, and its base is absent.
    let mods = native_home.join("horizon-mods.txt");
    fs::write(&mods, "mod.tick:false\n").unwrap();
    answers(native, &["0.2"]);
    fs::write(
        crate::backend::version_dir(native).join("native-mods.json"),
        serde_json::json!({
            "base": base,
            "horizon": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "target": "client",
            "mods": [{"id": "tick", "version": "1.0"}],
        })
        .to_string(),
    )
    .unwrap();
    let unsaid = "the installed game didn't say which shader API it serves. Try again";
    assert_eq!(
        install(&for_0_2, &native_home).unwrap_err(),
        format!("Soft Glow: {unsaid}.")
    );
    assert_eq!(crate::game_shader_api::said().unwrap_err(), unsaid);
    assert!(!native_home.join("shaderpacks").exists());
    assert!(!native_home.join("mod-browser").exists());
    assert!(!native_home.join(installed::MANIFEST).exists());
    assert_eq!(fs::read_to_string(mods).unwrap(), "mod.tick:false\n");

    // Once the base can be played, installations go by its shader API.
    answers(base, &["0.1"]);
    assert!(crate::game_shader_api::said().is_ok());
    assert_eq!(install(&for_0_1, &native_home).unwrap(), "0.9.0");
}

/// A shader pack for this build's shader API, and a shaders/-folder pack (which names none), are
/// left as they were.
#[test]
fn shader_packs_for_this_shader_api_are_offered_as_before() {
    let mut index = sample();
    let versions = versions_of(&index, "glow");
    assert_eq!(versions[0].blocked, None);
    let support = |index: &Index| {
        project_of(index, index.project("glow").unwrap())
            .unwrap()
            .support()
    };
    assert_eq!(support(&index), super::super::Support::Works);
    let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
    glow.kind = index::Kind::ShaderPack;
    glow.versions[0].api = String::new();
    assert_eq!(versions_of(&index, "glow")[0].blocked, None);
    assert_eq!(support(&index), super::super::Support::Works);
}

#[test]
fn refuses_a_changed_file_a_taken_id_and_local_files_from_the_real_registry() {
    let index = sample();

    let home = scratch("tampered");
    let mut tampered = index.clone();
    let cozy = tampered.projects[1].versions[0].file.url.clone();
    tampered.projects[0].versions[0].file.url = cozy;
    let e = put(&tampered, &Files::LOCAL, &home).unwrap_err();
    assert!(e.contains("larger than its source says"), "{e}");
    assert!(!home.join("horizon-mods").exists());

    let e = put(&index, &Files::default(), &home).unwrap_err();
    assert!(e.contains("file servers"), "{e}");

    fs::create_dir_all(home.join("horizon-mods/coords_hud")).unwrap();
    let e = put(&index, &Files::LOCAL, &home).unwrap_err();
    assert!(e.contains("already in horizon-mods"), "{e}");

    let mut taken_down = index.clone();
    taken_down.revoked.push(index::Revoked {
        id: "coords_hud".into(),
        sha256: Some(index.projects[0].versions[0].file.sha256.clone()),
        reason: "Test.".into(),
        date: String::new(),
    });
    let e = put(&taken_down, &Files::LOCAL, &home).unwrap_err();
    assert_eq!(e, "Coordinates HUD was taken down: Test.");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn registry_versions_run_when_made_for_this_game() {
    use super::super::{pick, support};
    let v = |game: &str| vec![game.to_owned()];
    let horizon = vec![LOADER.to_owned()];
    assert_eq!(support(Kind::Mod, &v(GAME), &horizon), Support::Works);
    assert!(!support(Kind::Mod, &v("26.2"), &horizon).installable());
    let index = sample();
    let versions = |id: &str| -> Vec<Version> {
        let p = index.project(id).unwrap();
        p.versions
            .iter()
            .map(|x| version_of(&index, p, x))
            .collect()
    };
    assert_eq!(
        pick(Kind::Modpack, &versions("cozy"), false)
            .unwrap()
            .number,
        "1.0.0"
    );
    let hud = versions("coords_hud");
    assert!(hud[0].blocked.is_none());
    assert_eq!(pick(Kind::Mod, &hud, false).unwrap().number, "0.1.0");
}

#[test]
fn the_hidden_mod_count_excludes_incompatible_shaders() {
    let mut index = sample();
    let mut old = index.project("coords_hud").unwrap().clone();
    old.versions[0].game = GAME.into();
    old.versions[0].capabilities = vec!["game-read".to_string()].into();
    let mut shader = old.clone();
    shader.id = "old_shader".into();
    shader.kind = index::Kind::Shader;
    index.projects = vec![old, shader];
    index.left_out.clear();
    with_game(&[], || assert_eq!(mods_left_out(&index), 1));
}

#[test]
fn a_project_made_for_the_earlier_mod_system_says_it_cant_be_installed() {
    let mut index = sample();
    let hud = index
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap();
    hud.versions[0].game = GAME.into();
    hud.versions[0].capabilities = vec!["game-read".to_string()].into();
    let p = project_of(&index, index.project("coords_hud").unwrap()).unwrap();
    assert!(!p.support().installable());
    assert!(p.support().reason().unwrap().contains("earlier mod system"));
    // Beside a mod that installs, with fewer downloads:
    let mut other = index.project("coords_hud").unwrap().clone();
    other.id = "lanterns_plus".into();
    other.versions[0].capabilities = Default::default();
    other.downloads = 0;
    index.projects.push(other);
    index
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap()
        .downloads = 1_000_000;
    let ids = |everything: bool| -> Vec<String> {
        let mut q = Query::new("", Kind::Mod);
        q.everything = everything;
        search(&index, &q).into_iter().map(|p| p.id).collect()
    };
    // The list leaves it out, as the note above it says.
    assert!(!ids(false).iter().any(|id| id == "coords_hud"));
    // Asked for everything, it comes after what installs, despite its downloads.
    let order = ids(true);
    let at = |id: &str| order.iter().position(|o| o == id).unwrap();
    assert!(at("lanterns_plus") < at("coords_hud"), "{order:?}");
    // The same project with a version this Horizon can use installs as before.
    let mut fine = sample();
    fine.projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap()
        .versions[0]
        .game = GAME.into();
    let p = project_of(&fine, fine.project("coords_hud").unwrap()).unwrap();
    assert!(p.blocked.is_none());
}

#[test]
fn a_summary_the_registry_cut_mid_word_ends_on_a_whole_word() {
    let cut = format!("{} and tools at the crafti", "x".repeat(SUMMARY_CUT - 24));
    assert_eq!(cut.chars().count(), SUMMARY_CUT);
    assert!(summary(&cut).ends_with(" at the…"), "{}", summary(&cut));
    // Whole sentences, and short ones, stay as written.
    let whole = format!("{}.", "x ".repeat(SUMMARY_CUT / 2));
    assert_eq!(summary(&whole), whole);
    assert_eq!(summary("A short one"), "A short one");
}

#[test]
fn owner_links_only_take_github_logins() {
    for ok in ["Stink-O", "ludovic111", "a"] {
        assert!(github_login(ok), "{ok}");
    }
    for bad in [
        "",
        "-x",
        "x-",
        "a--b",
        "bad login",
        "a/b",
        "x?y=1",
        &"a".repeat(40),
    ] {
        assert!(!github_login(bad), "{bad}");
    }
}

#[test]
fn ratings_keep_only_what_is_well_formed() {
    let text = r#"{"projects": {
        "zoom": {"average": 4.25, "count": 12},
        "minimap": {"average": 9, "count": 3},
        "keystrokes": {"average": 3, "count": 0},
        "Bad Id": {"average": 4, "count": 1},
        "fps_overlay": {"average": "5", "count": 1}
    }}"#;
    let ratings = parse_ratings(text);
    assert_eq!(
        ratings.into_iter().collect::<Vec<_>>(),
        [(
            "zoom".to_owned(),
            Rating {
                average: 4.25,
                count: 12
            }
        )]
    );
    assert!(parse_ratings("not json").is_empty());
    assert!(parse_ratings(r#"{"projects": []}"#).is_empty());
    assert_eq!(
        rate_url("zoom"),
        "https://playhorizon.dev/api/mods/auth/login?back=/mods/zoom"
    );
}

#[test]
fn a_project_is_starred_on_the_repository_its_source_is_in() {
    let repo = |s: &str| github_repo(s);
    let daybreak = Some("https://github.com/hildlabs/horizon-shaders".to_owned());
    // A folder of it, a trailing slash, `.git`, a query or an anchor: the same repository.
    for source in [
        "https://github.com/hildlabs/horizon-shaders",
        "https://github.com/hildlabs/horizon-shaders/tree/main/pack",
        "https://github.com/hildlabs/horizon-shaders/",
        "https://github.com/hildlabs/horizon-shaders.git",
        "https://github.com/hildlabs/horizon-shaders?tab=readme",
        "https://github.com/hildlabs/horizon-shaders#readme",
    ] {
        assert_eq!(repo(source), daybreak, "{source:?}");
    }
    assert_eq!(
        repo("https://github.com/horizon-rust/horizon.v2_mods"),
        Some("https://github.com/horizon-rust/horizon.v2_mods".to_owned())
    );
    // Not GitHub, no repository, or a name GitHub doesn't allow: no star button.
    for source in [
        "https://gitlab.com/hildlabs/horizon-shaders",
        "http://github.com/hildlabs/horizon-shaders",
        "https://github.com.evil.example/hildlabs/horizon-shaders",
        "https://github.com/hildlabs",
        "https://github.com/hildlabs/",
        "https://github.com/-hildlabs/horizon-shaders",
        "https://github.com/hildlabs/..",
        "https://github.com/hildlabs/horizon shaders",
        "",
    ] {
        assert_eq!(repo(source), None, "{source:?}");
    }
}

/// A zip in the native format this Horizon retired (`horizon-native.json`, as `zoom` 2.0.0 was).
fn retired_native(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_archive(
        path,
        &[
            ("horizon-native.json", "{}"),
            ("mixins/coords_hud/horizon-mixin.toml", "{}"),
        ],
    );
}

/// The browser's list holding `coords_hud` at `version` in `file`, turned on.
fn old_entry(home: &Path, file: &str, version: &str) -> Vec<installed::Entry> {
    let entry = serde_json::json!({
        "source": "horizon", "project": "coords_hud", "slug": "coords_hud",
        "title": "Coordinates HUD", "kind": "mod", "version": version, "number": version,
        "file": file, "checksum": "SHA-256:00", "page": ""
    });
    let list = installed::Installed {
        entries: vec![serde_json::from_value(entry).unwrap()],
    };
    list.save(home).unwrap();
    java::set_enabled(home, "coords_hud", true).unwrap();
    list.entries
}

/// An id that was a native mod and came back as a plain mod (`zoom` 3.0.0): the player's
/// entry from then points into `horizon-native-mods/`, at a file that is gone or in the retired
/// native format. Installing the mod replaces that entry, so its row reads the new file. So does
/// an entry of the very version installed whose file is gone: it is downloaded again.
#[test]
fn a_stale_native_entry_is_replaced_by_the_mod_the_id_became() {
    let index = sample();
    let p = hud(&index);
    let current = &index.project("coords_hud").unwrap().versions[0].version;
    let native = "horizon-native-mods/coords_hud.hmod";
    for (case, old, version, retired) in [
        ("gone", native, "0.0.1", false),
        ("retired", native, "0.0.1", true),
        (
            "same-version-gone",
            "horizon-mods/coords_hud.hmod",
            current.as_str(),
            false,
        ),
    ] {
        let home = scratch(&format!("stale-native-{case}"));
        if retired {
            retired_native(&home.join(old));
        }
        old_entry(&home, old, version);

        let done = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap();
        assert_eq!(done[0].file, "horizon-mods/coords_hud.hmod");
        let list = installed::Installed::load(&home).unwrap().entries;
        assert_eq!(list, done);
        let package = horizon_platform::mod_package::Package::read(&home.join(&list[0].file));
        assert_eq!(package.unwrap().manifest.id, "coords_hud");
        assert!(!home.join(native).exists());
        assert!(java::is_enabled(&home, "coords_hud"));
        assert!(crate::native_status::enabled(&home).is_empty());
        fs::remove_dir_all(&home).unwrap();
    }
}

/// A zip at `path` holding `name` with `text`: an archive this Horizon can't read as a mod.
fn outdated(path: &Path, name: &str, text: &str) -> Vec<u8> {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    write_archive(path, &[(name, text)]);
    assert!(horizon_platform::mod_package::Package::read(path).is_err());
    fs::read(path).unwrap()
}

/// As `zoom` 1.0.0's manifest was, made for the earlier mod system.
const EARLIER: &str = "id = \"coords_hud\"\nversion = \"0.0.1\"\ncapabilities = [\"render\"]\n";
const HUD: &str = "horizon-mods/coords_hud.hmod";

/// [`old_entry`] for [`HUD`], with the checksum of the file that is there.
fn old_entry_checked(home: &Path) -> Vec<installed::Entry> {
    let mut list = installed::Installed {
        entries: old_entry(home, HUD, "0.0.1"),
    };
    let hash = index::sha256_file(&home.join(HUD)).unwrap();
    list.entries[0].checksum = format!("SHA-256:{hash}");
    list.save(home).unwrap();
    list.entries
}

/// The files moved aside in `horizon-mods/`.
fn backups(home: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(home.join("horizon-mods"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains(".hmod.replaced-"))
        .collect();
    found.sort();
    found
}

/// An entry from the earlier mod system (as `zoom` 1.0.0 was) names a `.hmod` right where the new
/// file goes, an archive this Horizon can't read as a mod. Installing the mod replaces it, and
/// the old file is kept beside it, though the entry's checksum names it. A file there that is
/// no archive at all is refused as before and stays.
#[test]
fn an_outdated_mod_file_is_replaced_by_the_new_version() {
    let index = sample();
    let p = hud(&index);

    let home = scratch("stale-outdated");
    let old = home.join(HUD);
    let before = outdated(&old, "horizon-mod.toml", EARLIER);
    old_entry_checked(&home);

    let done = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap();
    assert_eq!(done[0].file, HUD);
    assert_eq!(installed::Installed::load(&home).unwrap().entries, done);
    let package = horizon_platform::mod_package::Package::read(&old).unwrap();
    assert_eq!(package.manifest.version, done[0].version);
    assert!(java::is_enabled(&home, "coords_hud"));
    let kept = backups(&home);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(fs::read(&kept[0]).unwrap(), before);
    fs::remove_dir_all(&home).unwrap();

    let home = scratch("stale-not-an-archive");
    let old = home.join(HUD);
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, "not an archive").unwrap();
    let list = old_entry(&home, HUD, "0.0.1");
    let e = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap_err();
    assert!(e.contains("Cannot inspect installed"), "{e}");
    assert_eq!(fs::read(&old).unwrap(), b"not an archive");
    assert_eq!(installed::Installed::load(&home).unwrap().entries, list);
    fs::remove_dir_all(&home).unwrap();
}

/// An archive at the entry's path that the entry's checksum doesn't name (a file the player put
/// there) isn't lost: it is moved aside under a name the game doesn't load, and stays.
#[test]
fn an_unrelated_archive_where_the_mod_goes_is_kept_beside_it() {
    let index = sample();
    let p = hud(&index);
    let home = scratch("stale-outdated-unrelated");
    let before = outdated(&home.join(HUD), "notes.txt", "mine");
    old_entry(&home, HUD, "0.0.1");

    let done = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap();
    assert_eq!(installed::Installed::load(&home).unwrap().entries, done);
    assert!(horizon_platform::mod_package::Package::read(&home.join(HUD)).is_ok());
    let kept = backups(&home);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(fs::read(&kept[0]).unwrap(), before);
    let loaded = horizon_platform::mod_package::manifest::find(&home.join("horizon-mods"));
    assert_eq!(loaded, [home.join(HUD)]);
    fs::remove_dir_all(&home).unwrap();
}

/// The list can't be saved once the new file is in: the old file comes back to its place, with
/// its entry, and nothing of the install is left.
#[test]
fn a_failed_save_puts_the_outdated_file_back() {
    let index = sample();
    let p = hud(&index);
    let home = scratch("stale-outdated-save-fails");
    let before = outdated(&home.join(HUD), "horizon-mod.toml", EARLIER);
    let list = old_entry_checked(&home);
    fs::create_dir_all(home.join("mod-browser/downloads")).unwrap();

    // Read but not replaced: held without delete sharing on Windows, in a folder that takes no
    // new file on Unix.
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(home.join("mod-browser.json"))
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&home, fs::Permissions::from_mode(0o555)).unwrap();
        if fs::write(home.join("probe"), "").is_ok() {
            eprintln!("skipped: permissions don't stop this user (root?)");
            fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
            fs::remove_dir_all(&home).unwrap();
            return;
        }
    }
    let e = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap_err();
    #[cfg(windows)]
    drop(held);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(e.contains("mod-browser.json"), "{e}");
    assert_eq!(fs::read(home.join(HUD)).unwrap(), before);
    assert_eq!(backups(&home), Vec::<PathBuf>::new());
    assert_eq!(installed::Installed::load(&home).unwrap().entries, list);
    fs::remove_dir_all(&home).unwrap();
}

/// `horizon-mods` is a link (a junction on Windows) to a folder outside the game folder: the
/// outdated file behind it is not replaced or moved.
#[test]
fn an_outdated_file_behind_a_linked_mod_folder_is_left_alone() {
    let index = sample();
    let p = hud(&index);
    let home = scratch("stale-outdated-linked-folder");
    let outside = scratch("stale-outdated-linked-folder-outside");
    let before = outdated(
        &outside.join("coords_hud.hmod"),
        "horizon-mod.toml",
        EARLIER,
    );
    let link = home.join("horizon-mods");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
    #[cfg(windows)]
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([&link, &outside])
        .output()
        .is_ok_and(|o| o.status.success());
    if !made {
        eprintln!("skipped: this account can't make folder links");
        fs::remove_dir_all(&home).unwrap();
        fs::remove_dir_all(&outside).unwrap();
        return;
    }
    let list = old_entry_checked(&home);

    let e = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap_err();
    assert!(e.contains("leads outside the game folder"), "{e}");
    assert_eq!(fs::read(outside.join("coords_hud.hmod")).unwrap(), before);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(installed::Installed::load(&home).unwrap().entries, list);
    let downloads = home.join("mod-browser/downloads");
    assert_eq!(fs::read_dir(downloads).map_or(0, |d| d.count()), 0);
    // The link itself goes, never what it points at.
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    fs::remove_dir_all(&home).unwrap();
    fs::remove_dir_all(&outside).unwrap();
}

/// Two files moved aside in the same second get two names, and an earlier one is never
/// written over.
#[test]
fn a_backup_name_is_never_taken_twice() {
    let home = scratch("backup-names");
    let file = home.join("coords_hud.hmod");
    let first = reserve_backup(&file, 7).unwrap();
    fs::write(&first, "earlier").unwrap();
    let second = reserve_backup(&file, 7).unwrap();
    let third = reserve_backup(&file, 7).unwrap();
    assert_eq!(first, home.join("coords_hud.hmod.replaced-7"));
    assert_eq!(second, home.join("coords_hud.hmod.replaced-7-1"));
    assert_eq!(third, home.join("coords_hud.hmod.replaced-7-2"));
    assert_eq!(fs::read(&first).unwrap(), b"earlier");
    fs::remove_dir_all(&home).unwrap();
}

/// A retired native file the launcher can't read right now (another program holds it, or no
/// permission) is not taken for gone or retired: the install refuses, as before, and leaves the
/// file and the list as they were.
#[test]
fn an_old_native_file_that_cannot_be_read_is_left_alone() {
    let index = sample();
    let p = hud(&index);
    let home = scratch("stale-native-unreadable");
    let old = home.join("horizon-native-mods/coords_hud.hmod");
    retired_native(&old);
    let before = fs::read(&old).unwrap();
    let list = old_entry(&home, "horizon-native-mods/coords_hud.hmod", "0.0.1");

    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&old)
            .unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&old, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&old).is_ok() {
            eprintln!("skipped: permissions don't stop this user (root?)");
            fs::set_permissions(&old, fs::Permissions::from_mode(0o644)).unwrap();
            fs::remove_dir_all(&home).unwrap();
            return;
        }
    }
    let e = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap_err();
    #[cfg(windows)]
    drop(held);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&old, fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert!(e.contains("Cannot inspect installed"), "{e}");
    assert_eq!(fs::read(&old).unwrap(), before);
    assert_eq!(installed::Installed::load(&home).unwrap().entries, list);
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    fs::remove_dir_all(&home).unwrap();
}

/// An old entry whose path is a link to a retired native file elsewhere: the install refuses,
/// and neither the link nor what it points at is removed.
#[test]
fn a_linked_old_native_file_is_left_alone() {
    let index = sample();
    let p = hud(&index);
    let home = scratch("stale-native-link");
    let real = home.join("elsewhere/coords_hud.hmod");
    retired_native(&real);
    let before = fs::read(&real).unwrap();
    let link = home.join("horizon-native-mods/coords_hud.hmod");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&real, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&real, &link);
    if let Err(e) = made {
        eprintln!("skipped: this account can't make links: {e}");
        fs::remove_dir_all(&home).unwrap();
        return;
    }
    let list = old_entry(&home, "horizon-native-mods/coords_hud.hmod", "0.0.1");

    let e = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap_err();
    assert!(e.contains("Cannot inspect installed"), "{e}");
    assert_eq!(fs::read(&real).unwrap(), before);
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(installed::Installed::load(&home).unwrap().entries, list);
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    let downloads = home.join("mod-browser/downloads");
    assert_eq!(fs::read_dir(downloads).map_or(0, |d| d.count()), 0);
    fs::remove_dir_all(&home).unwrap();
}

/// An old entry whose path is not a regular file (here a folder; a pipe is never opened) isn't
/// taken for a retired archive: the install refuses and the folder stays as it was.
#[test]
fn an_old_native_path_that_is_not_a_file_is_left_alone() {
    let index = sample();
    let p = hud(&index);
    let home = scratch("stale-native-folder");
    let old = home.join("horizon-native-mods/coords_hud.hmod");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("horizon-native.json"), b"{}").unwrap();
    let list = old_entry(&home, "horizon-native-mods/coords_hud.hmod", "0.0.1");

    let e = install_from(&index, &Files::LOCAL, &p, &home, &|_, _| {}).unwrap_err();
    assert!(e.contains("Cannot inspect installed"), "{e}");
    assert_eq!(fs::read(old.join("horizon-native.json")).unwrap(), b"{}");
    assert_eq!(installed::Installed::load(&home).unwrap().entries, list);
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    fs::remove_dir_all(&home).unwrap();
}

/// The registry list's bases in these tests.
const BASES: [&str; 2] = [
    "https://dl.playhorizon.dev/{tag}/{file}",
    "https://second.example.org/r/{tag}/{file}",
];

fn registry_list(seq: u64, text: &str) -> horizon_release_sign::dist::List {
    use horizon_release_sign::dist;
    dist::List {
        epoch: 1,
        seq,
        digest: String::new(),
        issued_at: None,
        body: dist::Body::Registry(dist::Registry {
            index: dist::Pin {
                sha256: horizon_release_sign::sha256_hex(text.as_bytes()),
                size: text.len() as u64,
            },
            bases: BASES.iter().map(|b| b.to_string()).collect(),
        }),
        bytes: Vec::new(),
    }
}

fn verified_list(seq: u64, text: &str) -> list::Verified {
    list::Verified::of(&registry_list(seq, text)).unwrap()
}

/// The launcher's read of the index `list` pins, into `home`.
fn index_from(
    home: &Path,
    list: &horizon_release_sign::dist::List,
    get: &list::Get<'_>,
) -> Result<String, String> {
    let list = list::Verified::of(list)?;
    let now = holds(|| Ok(list.clone()));
    list::text(home, &list, get, &now)
}

/// An operation's read after a refresh, into `home`.
fn index_in(
    records: &Path,
    anchor: &horizon_release_sign::dist_store::Anchor,
    built_in: &[String],
    home: &Path,
    get: &list::Get<'_>,
) -> Result<String, String> {
    let fresh = std::time::Duration::ZERO;
    let refresh = || {
        horizon_release_sign::dist_store::refresh(records, anchor, built_in, |url, cap| {
            get(url, cap as u64)
        })
        .map(drop)
    };
    let now = store(records, anchor);
    list::current_in(&refresh, &now, home, fresh).and_then(|v| list::text(home, &v, get, &now))
}

/// The registry list the store in `records` holds, given under its shared lock, as the launcher's own store gives it.
fn store<'a>(
    records: &'a Path,
    anchor: &'a horizon_release_sign::dist_store::Anchor,
) -> impl Fn(&mut dyn FnMut(Result<list::Verified, String>)) + 'a {
    move |then| {
        horizon_release_sign::dist_store::with_snapshot(records, anchor, |snapshot| {
            then(list::Verified::in_snapshot(snapshot))
        })
    }
}

/// A store that holds what `read` gives, each time it is read.
fn holds(
    read: impl Fn() -> Result<list::Verified, String>,
) -> impl Fn(&mut dyn FnMut(Result<list::Verified, String>)) {
    move |then| then(read())
}

/// What `before_play` reads for `home`, without the network.
fn kept_in(
    records: &Path,
    anchor: &horizon_release_sign::dist_store::Anchor,
    home: &Path,
) -> Result<String, String> {
    list::sync_in(&store(records, anchor), home, home).map(|(_, text)| text)
}

fn object_url(base: &str, text: &str) -> String {
    horizon_release_sign::dist::fill(
        base,
        "objects",
        &horizon_release_sign::sha256_hex(text.as_bytes()),
    )
}

#[test]
fn the_index_comes_by_the_lists_pin_and_is_kept_by_digest() {
    let home = tempfile::tempdir().unwrap();
    let text = fs::read_to_string(fixtures().join("index-v1.json")).unwrap();
    let list = registry_list(4, &text);
    let asked = Mutex::new(Vec::new());
    let get = |url: &str, max: u64| {
        asked.lock().unwrap().push((url.to_owned(), max));
        Ok(text.clone().into_bytes())
    };
    assert_eq!(index_from(home.path(), &list, &get).unwrap(), text);
    assert_eq!(
        *asked.lock().unwrap(),
        [(object_url(BASES[0], &text), text.len() as u64)]
    );
    // The game's read, and the old path written for older games.
    assert_eq!(index::record::read(home.path(), None).unwrap(), text);
    assert_eq!(fs::read_to_string(home.path().join(CACHE)).unwrap(), text);
    // A copy whose index file went is written again, not only read past.
    let sha = horizon_release_sign::sha256_hex(text.as_bytes());
    fs::remove_file(index::record::index_path(home.path(), &sha)).unwrap();
    assert_eq!(index_from(home.path(), &list, &get).unwrap(), text);
    assert_eq!(index::record::read(home.path(), None).unwrap(), text);
    // Kept: no second fetch.
    let offline = |_: &str, _: u64| -> Result<Vec<u8>, String> { panic!("fetched again") };
    assert_eq!(index_from(home.path(), &list, &offline).unwrap(), text);
}

#[test]
fn other_bytes_from_a_base_are_refused_and_the_next_base_tried() {
    let home = tempfile::tempdir().unwrap();
    let text = String::from("{\"projects\": []}");
    let list = registry_list(1, &text);
    let second = object_url(BASES[1], &text);
    let get = |url: &str, _: u64| match url == second {
        true => Ok(text.clone().into_bytes()),
        false => Ok(text.replace('[', "(").into_bytes()),
    };
    assert_eq!(index_from(home.path(), &list, &get).unwrap(), text);
    let bad = tempfile::tempdir().unwrap();
    let wrong = |_: &str, _: u64| Ok(b"{\"projects\": [1]}".to_vec());
    let e = index_from(bad.path(), &list, &wrong).unwrap_err();
    assert!(e.contains("serves another file"), "{e}");
    assert!(index::record::read(bad.path(), None).is_err());
    assert!(!bad.path().join(CACHE).exists());
}

#[test]
fn the_old_cache_is_never_read() {
    let home = tempfile::tempdir().unwrap();
    let text = String::from("{\"projects\": []}");
    fs::create_dir_all(home.path().join("mod-browser")).unwrap();
    fs::write(home.path().join(CACHE), &text).unwrap();
    let down = |url: &str, _: u64| -> Result<Vec<u8>, String> { Err(format!("{url} is down")) };
    let e = index_from(home.path(), &registry_list(1, &text), &down).unwrap_err();
    assert!(e.contains("is down"), "{e}");
}

#[test]
fn an_index_larger_than_the_cap_is_never_fetched() {
    let home = tempfile::tempdir().unwrap();
    let mut list = registry_list(1, "{}");
    if let horizon_release_sign::dist::Body::Registry(r) = &mut list.body {
        r.index.size = index::record::MAX_INDEX + 1;
    }
    let never = |_: &str, _: u64| -> Result<Vec<u8>, String> { panic!("fetched") };
    assert!(index_from(home.path(), &list, &never)
        .unwrap_err()
        .contains("larger"));
}

/// A file or an image passes the list's bases only under them, and only for the registry's own downloads and images.
#[test]
fn files_and_images_may_come_from_the_lists_bases_only() {
    let v = verified_list(1, "{}");
    let listed = |url: &str| v.allows(url);
    let file = |url: &str| FileRef {
        url: url.into(),
        name: "a.hmod".into(),
        size: 3,
        sha512: None,
        sha256: Some("ab".into()),
        sha1: None,
        primary: true,
    };
    for good in [
        "https://dl.playhorizon.dev/mods/releases/a/a.hmod",
        "https://second.example.org/r/objects/a.hmod",
    ] {
        assert_eq!(download::refuse_from(&file(good), &listed), None, "{good}");
        // A Modrinth or CurseForge download gains nothing from the list.
        assert!(download::refuse(&file(good)).is_some(), "{good}");
    }
    for bad in [
        "https://second.example.org/x/a.hmod",
        "https://second.example.org/rr/a.hmod",
        "https://second.example.org/r/../x/a.hmod",
        "https://second.example.org/r/%2E%2E/x/a.hmod",
        "https://second.example.org/r/..%2Fx/a.hmod",
        "https://second.example.org/r/..%5cx/a.hmod",
        "https://second.example.org/r/.\\../x/a.hmod",
        "https://dl.playhorizon.dev.evil.example/a.hmod",
        "http://dl.playhorizon.dev/mods/a.hmod",
        "https://playhorizon.dev/a.hmod",
    ] {
        assert!(
            download::refuse_from(&file(bad), &listed).is_some(),
            "{bad}"
        );
    }
    let icon = "https://second.example.org/r/icons/coords_hud.png";
    let text = fs::read_to_string(fixtures().join("index-v1.json"))
        .unwrap()
        .replace(
            "https://horizon-rust.github.io/horizon-mods/icons/coords_hud.png?v=565b7c33f72f",
            icon,
        );
    let loaded = Loaded {
        index: Arc::new(Index::parse(&text).unwrap()),
        files: Files {
            local: false,
            list: Some(v.clone()),
        },
        at: Instant::now(),
    };
    assert!(names_image(&loaded, icon));
    // Under a base but not the index's, or the index's but not under a base.
    assert!(!names_image(
        &loaded,
        "https://second.example.org/r/icons/other.png"
    ));
    assert!(!names_image(
        &loaded,
        "https://horizon-rust.github.io/horizon-mods/icons/cozy.png?v=565b7c33f72f"
    ));
    let unlisted = Loaded {
        files: Files::default(),
        ..loaded
    };
    assert!(!names_image(&unlisted, icon));
    assert!(super::super::images::refuse(icon).is_some());
    assert!(super::super::images::refuse(
        "https://horizon-rust.github.io/horizon-mods/icons/a.png"
    )
    .is_none());
    assert!(
        super::super::images::refuse("https://ludovic111.github.io/horizon-mods/icons/a.png")
            .is_some()
    );
}

/// A test root and its registry key, and the signed files a base serves for them: `roles-1.json` and a registry list
/// pinning `text` (the index), by URL.
struct Served {
    anchor: horizon_release_sign::dist_store::Anchor<'static>,
    files: HashMap<String, Vec<u8>>,
}

/// A test root and registry key.
fn keys() -> (
    horizon_release_sign::SigningKey,
    horizon_release_sign::SigningKey,
) {
    let key = || horizon_release_sign::SigningKey::generate().unwrap().0;
    (key(), key())
}

fn served(text: &str) -> Served {
    served_by(&keys(), 1, text)
}

/// [`served`] by these keys, the registry list at `seq`.
fn served_by(
    (root, registry): &(
        horizon_release_sign::SigningKey,
        horizon_release_sign::SigningKey,
    ),
    seq: u64,
    text: &str,
) -> Served {
    use horizon_release_sign::{dist, dist_store, SigningKey};
    let roles = serde_json::json!({
        "root": {"keys": [root.public_base64()], "threshold": 1},
        "releases": [], "launcher": [], "registry": [registry.public_base64()],
        "floors": {"releases": 0, "registry": 0},
    });
    let list = serde_json::json!({
        "index": {"sha256": horizon_release_sign::sha256_hex(text.as_bytes()), "size": text.len()},
        "bases": BASES,
    });
    let envelope = |kind: dist::Kind, seq: u64, body: serde_json::Value, key: &SigningKey| {
        let payload =
            dist::make_payload(kind, 1, seq, "2026-12-07", body.to_string().as_bytes()).unwrap();
        let mut envelope = dist::Envelope::new(&payload);
        envelope.sign(kind, key).unwrap();
        envelope.to_bytes()
    };
    let at = |file: &str| dist::fill(BASES[0], "dist", file);
    let files = HashMap::from([
        (
            at("roles-1.json"),
            envelope(dist::Kind::Roles, 1, roles, root),
        ),
        (
            at("registry.json"),
            envelope(dist::Kind::Registry, seq, list, registry),
        ),
        (object_url(BASES[0], text), text.as_bytes().to_vec()),
    ]);
    let anchor = dist_store::Anchor {
        root: dist::Root::new(vec![root.public()], 1).unwrap(),
        chain: &[],
    };
    Served { anchor, files }
}

impl Served {
    /// The bases' answer to `url`, within its cap, and whether an index was asked for.
    fn get<'a>(
        &'a self,
        objects: &'a Mutex<usize>,
    ) -> impl Fn(&str, u64) -> Result<Vec<u8>, String> + 'a {
        move |url, cap| {
            if url.contains("/objects/") {
                *objects.lock().unwrap() += 1;
            }
            match self.files.get(url) {
                Some(bytes) if bytes.len() as u64 <= cap => Ok(bytes.clone()),
                Some(_) => Err(format!("{url} is over its cap")),
                None => Err(format!("{url} answered 404")),
            }
        }
    }
}

fn built_in() -> Vec<String> {
    vec![BASES[0].to_owned()]
}

#[test]
fn the_index_comes_through_the_refreshed_store() {
    let (records, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let text = String::from("{\"projects\": []}");
    let s = served(&text);
    let objects = Mutex::new(0);
    let got = index_in(
        records.path(),
        &s.anchor,
        &built_in(),
        home.path(),
        &s.get(&objects),
    );
    assert_eq!(got.unwrap(), text);
    assert_eq!(*objects.lock().unwrap(), 1);
    assert_eq!(
        kept_in(records.path(), &s.anchor, home.path()).unwrap(),
        text
    );
    assert_eq!(index::record::read(home.path(), None).unwrap(), text);
}

/// No verified list: nothing is fetched or read, whatever the game folder holds (a copy, the old cache).
#[test]
fn without_a_verified_list_nothing_is_read_or_fetched() {
    let (records, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let text = String::from("{\"projects\": []}");
    let mut s = served(&text);
    s.files.retain(|url, _| url.contains("/objects/"));
    let copy = index::record::Record {
        epoch: 1,
        seq: 1,
        index: index::record::Pin {
            sha256: horizon_release_sign::sha256_hex(text.as_bytes()),
            size: text.len() as u64,
        },
    };
    index::record::store(home.path(), &copy, text.as_bytes()).unwrap();
    fs::write(home.path().join(CACHE), &text).unwrap();
    let objects = Mutex::new(0);
    assert!(index_in(
        records.path(),
        &s.anchor,
        &built_in(),
        home.path(),
        &s.get(&objects)
    )
    .is_err());
    assert!(kept_in(records.path(), &s.anchor, home.path()).is_err());
    assert_eq!(*objects.lock().unwrap(), 0);
}

/// A registry record that verified once and is damaged now blocks the index, offline and after a refresh.
#[test]
fn a_damaged_registry_record_fails_closed() {
    let (records, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let text = String::from("{\"projects\": []}");
    let s = served(&text);
    let objects = Mutex::new(0);
    index_in(
        records.path(),
        &s.anchor,
        &built_in(),
        home.path(),
        &s.get(&objects),
    )
    .unwrap();
    let state = horizon_release_sign::dist_store::state_dir(records.path(), &s.anchor);
    fs::write(
        state.join("registry.json"),
        "{\"payload\": \"\", \"signatures\": []}",
    )
    .unwrap();
    let e = kept_in(records.path(), &s.anchor, home.path()).unwrap_err();
    assert!(e.contains("registry"), "{e}");
    // The game stops reading the copy too.
    let e = index::record::read(home.path(), None).unwrap_err();
    assert!(e.contains("open the launcher"), "{e}");
    assert!(index_in(
        records.path(),
        &s.anchor,
        &built_in(),
        home.path(),
        &s.get(&objects)
    )
    .is_err());
    assert_eq!(*objects.lock().unwrap(), 1);
}

/// A warm launcher reads the local snapshot at each operation: when another writer moved the store on, the next
/// operation goes by the new pin; when the store fails closed, nothing is kept.
#[test]
fn a_warm_index_follows_the_store_at_the_next_operation() {
    let (records, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (records, home) = (records.path(), home.path());
    let keys = keys();
    let empty = String::from("{\"schema\": 1, \"projects\": []}");
    let fixture = fs::read_to_string(fixtures().join("index-v1.json")).unwrap();
    let (one, two) = (served_by(&keys, 1, &empty), served_by(&keys, 2, &fixture));
    let objects = Mutex::new(0);
    let slot = Mutex::new(None);
    let operation = |s: &Served| {
        from_list(
            &slot,
            list::verified(home, &store(records, &s.anchor)),
            |l| list::text(home, l, &s.get(&objects), &store(records, &s.anchor)),
        )
    };
    let refresh = |s: &Served| {
        horizon_release_sign::dist_store::refresh(records, &s.anchor, &built_in(), |url, cap| {
            s.get(&objects)(url, cap as u64)
        })
    };
    refresh(&one).unwrap();
    let first = operation(&one).unwrap();
    assert!(first.index.projects.is_empty());
    assert!(Arc::ptr_eq(&first.index, &operation(&one).unwrap().index));
    // Another launcher refreshes the store meanwhile.
    refresh(&two).unwrap();
    let next = operation(&two).unwrap();
    let pin = &next.files.list.as_ref().unwrap().pin;
    assert_eq!(
        pin.sha256,
        horizon_release_sign::sha256_hex(fixture.as_bytes())
    );
    assert!(next.index.project("coords_hud").is_some());
    assert_eq!(index::record::read(home, None).unwrap(), fixture);
    let state = horizon_release_sign::dist_store::state_dir(records, &two.anchor);
    fs::write(
        state.join("registry.json"),
        "{\"payload\": \"\", \"signatures\": []}",
    )
    .unwrap();
    assert!(operation(&two).is_err());
    assert!(slot.lock().unwrap().is_none());
    assert!(index::record::read(home, None).is_err());
}

#[test]
fn a_poisoned_index_slot_recovers_for_the_next_operation() {
    let slot = Mutex::new(None);
    let text = String::from("{\"schema\": 1, \"projects\": []}");
    let first = from_list(&slot, Ok(verified_list(1, &text)), |_| Ok(text.clone())).unwrap();
    assert!(Arc::ptr_eq(
        &first.index,
        &known_index_in(&slot).expect("the index just loaded")
    ));
    assert!(!listed_image_in(&slot, "https://example.invalid/icon.png"));
    poison_lock(&slot);
    // Still pinned by the same list: the kept index is read back through the recovered lock,
    // by the readers that never ask the network as well as by the next operation.
    assert!(Arc::ptr_eq(
        &first.index,
        &known_index_in(&slot).expect("the kept index survives the poison")
    ));
    let again = from_list(&slot, Ok(verified_list(1, &text)), |_| {
        panic!("must not refetch")
    })
    .unwrap();
    assert!(Arc::ptr_eq(&first.index, &again.index));
    // A new list refetches and replaces the slot through the recovered lock too.
    let next = from_list(&slot, Ok(verified_list(2, &text)), |_| Ok(text.clone())).unwrap();
    assert!(!Arc::ptr_eq(&first.index, &next.index));
    // And a failed operation empties it instead of crashing.
    assert!(from_list(&slot, Err("no list".into()), |_| unreachable!()).is_err());
    assert!(slot.lock().unwrap_or_else(|e| e.into_inner()).is_none());
}

/// `before_play`'s copy: every game folder the launcher starts gets the verified pin and index, from the launcher's
/// own game folder when it has none, replacing an older copy.
#[test]
fn every_game_folder_gets_the_verified_copy() {
    let (records, main) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let text = String::from("{\"projects\": []}");
    let s = served(&text);
    let objects = Mutex::new(0);
    index_in(
        records.path(),
        &s.anchor,
        &built_in(),
        main.path(),
        &s.get(&objects),
    )
    .unwrap();
    let (fresh, old) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let before = String::from("{\"projects\": [], \"left_out\": []}");
    let pin = verified_list(0, &before).pin;
    let copy = index::record::Record {
        epoch: 1,
        seq: 0,
        index: pin,
    };
    index::record::store(old.path(), &copy, before.as_bytes()).unwrap();
    for home in [fresh.path(), old.path()] {
        let verify = store(records.path(), &s.anchor);
        let (_, got) = list::sync_in(&verify, main.path(), home).unwrap();
        assert_eq!(got, text);
        assert_eq!(index::record::read(home, None).unwrap(), text);
    }
    assert_eq!(*objects.lock().unwrap(), 1);
}

/// A pin whose index went between the snapshot and the read is tried once more on a fresh snapshot; gone again, the
/// folder's copy is cleared. Never the old cache.
#[test]
fn a_pruned_pin_is_tried_once_more_on_a_fresh_snapshot() {
    let (main, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (old, new) = (
        String::from("{\"projects\": []}"),
        String::from("{\"projects\":[]}"),
    );
    let newer = verified_list(2, &new);
    let record = index::record::Record {
        epoch: 1,
        seq: 2,
        index: newer.pin.clone(),
    };
    index::record::store(main.path(), &record, new.as_bytes()).unwrap();
    let reads = std::cell::Cell::new(0);
    let verify = holds(|| {
        reads.set(reads.get() + 1);
        Ok(match reads.get() {
            1 => verified_list(1, &old),
            _ => newer.clone(),
        })
    });
    let (got, text) = list::sync_in(&verify, main.path(), home.path()).unwrap();
    // The second read, and the store read again before the copy is written.
    assert_eq!((got, text, reads.get()), (newer.clone(), new.clone(), 3));
    fs::write(home.path().join(CACHE), &old).unwrap();
    let gone = holds(|| Ok(verified_list(1, &old)));
    assert!(list::sync_in(&gone, main.path(), home.path()).is_err());
    assert!(index::record::read(home.path(), None).is_err());
    let none = holds(|| Err("no list".to_string()));
    assert!(list::sync_in(&none, main.path(), home.path()).is_err());
}

/// `before_play` makes the copy first, in a folder with no registry installs too.
#[test]
fn before_play_syncs_a_folder_without_registry_installs() {
    let home = tempfile::tempdir().unwrap();
    let synced = std::cell::Cell::new(false);
    before_play_with(home.path(), |h| {
        synced.set(h == home.path());
        None
    });
    assert!(synced.get());
}

/// An operation that read its list before the store moved on never writes that list into a game folder: the copy is
/// the store's record then, or none.
#[test]
fn an_older_operation_never_writes_its_list_back() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (old, new) = (
        String::from("{\"projects\": []}"),
        String::from("{\"projects\":[]}"),
    );
    let (older, newer) = (verified_list(1, &old), verified_list(2, &new));
    let serve = |text: &String| {
        let bytes = text.clone().into_bytes();
        move |_: &str, _: u64| Ok(bytes.clone())
    };
    let store_holds_newer = holds(|| Ok(newer.clone()));
    // Another launcher stored the newer list, and its copy.
    list::text(home, &newer, &serve(&new), &store_holds_newer).unwrap();
    // This operation still holds the older list: it reads it, and leaves the copy at the store's record.
    let got = list::text(home, &older, &serve(&old), &store_holds_newer).unwrap();
    assert_eq!(got, old);
    assert_eq!(index::record::read(home, None).unwrap(), new);
    // The store holds nothing now (superseded, or taken down): the copy goes, and the older list isn't written.
    let refused = holds(|| Err("superseded".to_string()));
    list::text(home, &older, &serve(&old), &refused).unwrap();
    assert!(index::record::read(home, None).is_err());
    // Over no copy, the older list still isn't written.
    list::text(home, &older, &serve(&old), &store_holds_newer).unwrap();
    assert!(index::record::read(home, None).is_err());
    // An older operation that can't fetch its index leaves the store's record in place: a clear goes by the same check.
    list::text(home, &newer, &serve(&new), &store_holds_newer).unwrap();
    let offline = |_: &str, _: u64| Err("offline".to_string());
    assert!(list::text(home, &older, &offline, &store_holds_newer).is_err());
    assert_eq!(index::record::read(home, None).unwrap(), new);
}

/// The store's shared lock is held from the read under the game folder's lock until the copy is written: a refresh
/// meanwhile commits only after it, and the next operation moves the copy on.
#[test]
fn a_refresh_commits_only_after_the_copy_is_written() {
    let (records, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (records, home) = (records.path(), home.path());
    let keys = keys();
    let (old, new) = (
        String::from("{\"projects\": []}"),
        String::from("{\"projects\":[]}"),
    );
    let (one, two) = (served_by(&keys, 1, &old), served_by(&keys, 2, &new));
    let objects = Mutex::new(0);
    let refresh = |s: &Served| {
        horizon_release_sign::dist_store::refresh(records, &s.anchor, &built_in(), |url, cap| {
            s.get(&objects)(url, cap as u64)
        })
        .map(drop)
    };
    refresh(&one).unwrap();
    let first = list::verified(home, &store(records, &one.anchor)).unwrap();
    let (landed, waited) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let (started, held, two) = (
            std::cell::Cell::new(false),
            store(records, &one.anchor),
            &two,
        );
        let writing = |then: &mut dyn FnMut(Result<list::Verified, String>)| {
            held(&mut |list| {
                let first = !started.replace(true);
                if first {
                    let landed = landed.clone();
                    scope.spawn(move || landed.send(refresh(two)).unwrap());
                    let early = waited.recv_timeout(Duration::from_millis(500));
                    assert!(
                        early.is_err(),
                        "a refresh committed while the copy was written"
                    );
                }
                then(list);
                if first {
                    // Written before the store's lock is let go, with the refresh still waiting.
                    assert_eq!(index::record::read(home, None).unwrap(), old);
                    assert!(
                        waited.try_recv().is_err(),
                        "a refresh committed before the write"
                    );
                }
            })
        };
        list::text(home, &first, &one.get(&objects), &writing).unwrap();
        assert!(started.get());
        assert_eq!(index::record::read(home, None).unwrap(), old);
        waited
            .recv_timeout(Duration::from_secs(30))
            .unwrap()
            .unwrap();
    });
    let now = store(records, &two.anchor);
    let second = list::verified(home, &now).unwrap();
    assert_ne!(second, first);
    assert_eq!(
        list::text(home, &second, &two.get(&objects), &now).unwrap(),
        new
    );
    assert_eq!(index::record::read(home, None).unwrap(), new);
}

#[test]
fn a_published_mod_installs_its_required_manifest_dependency_first() {
    let home = scratch("published-dependency");
    let archive = home.join("overlay.hmod");
    write_archive(
        &archive,
        &[(
            "horizon-mod.toml",
            "id='overlay'\nname='Overlay'\nversion='0.1.0'\napi='0.2'\nside='client'\n\
          capabilities=['registries']\n[dependencies]\ncoords_hud='*'\nextra={version='*',optional=true}",
        )],
    );
    let mut index = sample();
    let mut overlay = index.project("coords_hud").unwrap().clone();
    overlay.id = "overlay".into();
    overlay.name = "Overlay".into();
    overlay.key = None;
    let v = &mut overlay.versions[0];
    let facts = index::inspect(&overlay.kind, &archive).unwrap();
    v.dependencies = facts.dependencies;
    v.optional_dependencies = facts.optional_dependencies;
    v.file = index::File {
        name: "overlay.hmod".into(),
        url: format!("file://{}", archive.display()),
        size: fs::metadata(&archive).unwrap().len(),
        sha256: index::sha256_file(&archive).unwrap(),
        signature: None,
    };
    index.projects.push(overlay);
    let p = index.project("overlay").unwrap();
    let project = project_of(&index, p).unwrap();
    let v = version_of(&index, p, &p.versions[0]);
    assert_eq!(v.required, ["coords_hud"]);
    assert_eq!(v.dependencies[0].kind, DependencyKind::Required);
    assert_eq!(v.dependencies[0].name.as_deref(), Some("Coordinates HUD"));
    assert_eq!(v.dependencies[1].kind, DependencyKind::Optional);
    assert_eq!(v.dependencies[1].id, "extra");
    assert_eq!(v.dependencies[1].version_req.as_deref(), Some("*"));
    assert_eq!(details_dependencies(&index, p), v.dependencies);
    let done = install_from(&index, &Files::LOCAL, &project, &home, &|_, _| {}).unwrap();
    assert_eq!(done.len(), 2);
    assert_eq!(done[0].project, "coords_hud");
    assert!(done[0].dependency);
    assert!(home.join(&done[0].file).is_file());
    assert_eq!(done[1].required_deps, ["coords_hud"]);
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn plan_install_resolves_transitively_skips_installed_handles_cycles_and_enforces_max_depth() {
    let base = sample();
    let template = base.project("coords_hud").unwrap().clone();
    let make_mod = |id: &str, name: &str, requires: &[&str]| -> index::Project {
        let mut p = template.clone();
        p.id = id.into();
        p.name = name.into();
        p.versions[0].version = "1.0.0".into();
        p.versions[0].requires = requires
            .iter()
            .map(|r| index::Requirement {
                id: (*r).into(),
                version: "1.0.0".into(),
                sha256: String::new(),
            })
            .collect();
        p
    };

    // 1. Transitive chain: app -> mid -> core
    let mut index = base.clone();
    index.projects = vec![
        make_mod("app", "App", &["mid"]),
        make_mod("mid", "Mid", &["core"]),
        make_mod("core", "Core Lib", &[]),
    ];
    let home = scratch("dep-plan");
    let empty = installed::Installed::default();
    let planned: Vec<(String, bool)> = {
        let app = index.project("app").unwrap();
        let mut planner = InstallPlanner::new(&index, &home, &empty);
        planner.add(app, &app.versions[0], false, 0).unwrap();
        planner
            .steps
            .iter()
            .map(|s| (s.project.id.clone(), s.dependency))
            .collect()
    };
    assert_eq!(
        planned,
        [
            ("core".into(), true),
            ("mid".into(), true),
            ("app".into(), false)
        ]
    );

    // Structured dependencies resolve project names from the index.
    let deps = dependencies_of(&index, &index.project("mid").unwrap().versions[0]);
    assert_eq!(
        deps,
        vec![Dependency {
            id: "core".into(),
            name: Some("Core Lib".into()),
            kind: DependencyKind::Required,
            version_req: Some("1.0.0".into()),
        }]
    );

    // 2. Skip already-installed dependency only when version, digest, file, and enabled state match.
    let core_file = home.join("horizon-mods/core.hmod");
    fs::create_dir_all(core_file.parent().unwrap()).unwrap();
    fs::copy(fixtures().join("coords_hud-0.1.0.hmod"), &core_file).unwrap();
    java::set_enabled(&home, "core", true).unwrap();
    let core_sha = index.project("core").unwrap().versions[0]
        .file
        .sha256
        .clone();
    let already = installed::Installed {
        entries: vec![installed::Entry {
            source: SourceId::Horizon,
            project: "core".into(),
            slug: "core".into(),
            title: "Core Lib".into(),
            kind: Kind::Mod,
            version: "1.0.0".into(),
            number: "1.0.0".into(),
            file: "horizon-mods/core.hmod".into(),
            checksum: format!("SHA-256:{core_sha}"),
            page: String::new(),
            dependency: false,
            verdict: None,
            skipped: Vec::new(),
            namespaces: Vec::new(),
            required_deps: Vec::new(),
            pinned_deps: Default::default(),
        }],
    };
    let planned: Vec<(String, bool)> = {
        let app = index.project("app").unwrap();
        let mut planner = InstallPlanner::new(&index, &home, &already);
        planner.add(app, &app.versions[0], false, 0).unwrap();
        planner
            .steps
            .iter()
            .map(|s| (s.project.id.clone(), s.dependency))
            .collect()
    };
    assert_eq!(planned, [("mid".into(), true), ("app".into(), false)]);

    // Mismatched installed version or digest is NOT skipped.
    let mut wrong_ver = installed::Installed {
        entries: already.entries.clone(),
    };
    wrong_ver.entries[0].version = "0.9.0".into();
    let planned_wrong_ver: Vec<(String, bool)> = {
        let app = index.project("app").unwrap();
        let mut planner = InstallPlanner::new(&index, &home, &wrong_ver);
        planner.add(app, &app.versions[0], false, 0).unwrap();
        planner
            .steps
            .iter()
            .map(|s| (s.project.id.clone(), s.dependency))
            .collect()
    };
    assert_eq!(
        planned_wrong_ver,
        [
            ("core".into(), true),
            ("mid".into(), true),
            ("app".into(), false)
        ]
    );

    // Conflicting versions of the same dependency (app -> left -> core 1.0, app -> right -> core 2.0) are rejected.
    let mut core_multi = make_mod("core", "Core Lib", &[]);
    let mut core_v2 = core_multi.versions[0].clone();
    core_v2.version = "2.0.0".into();
    core_multi.versions.push(core_v2);
    let left = make_mod("left", "Left", &["core"]);
    let mut right = make_mod("right", "Right", &["core"]);
    right.versions[0].requires[0].version = "2.0.0".into();
    let app_conflict = make_mod("app", "App", &["left", "right"]);
    let mut conflict_index = base;
    conflict_index.projects = vec![app_conflict, left, right, core_multi];
    let row = &versions_of(&conflict_index, "app")[0];
    let why = row.blocked.as_deref().unwrap();
    assert!(
        why.contains("Core Lib 2.0.0") && why.contains("1.0.0"),
        "{why}"
    );
    assert!(!project_of(&conflict_index, &conflict_index.projects[0])
        .unwrap()
        .support()
        .installable());
    let err = {
        let app = conflict_index.project("app").unwrap();
        let mut planner = InstallPlanner::new(&conflict_index, &home, &empty);
        planner.add(app, &app.versions[0], false, 0).unwrap_err()
    };
    assert_eq!(err, why);
    // A compatible older release of Right keeps the queued Core Lib 1.0.0.
    let mut older_right = conflict_index.projects[2].versions[0].clone();
    older_right.version = "1.0.0".into();
    older_right.requires[0].version = "^1".into();
    conflict_index.projects[2].versions[0].version = "1.1.0".into();
    conflict_index.projects[2].versions.push(older_right);
    let app = &conflict_index.projects[0];
    let mut planner = InstallPlanner::new(&conflict_index, &home, &empty);
    planner
        .add(app, newest(&conflict_index, app).unwrap(), false, 0)
        .unwrap();
    let planned = planner
        .steps
        .iter()
        .map(|s| (s.project.id.as_str(), s.version.version.as_str()));
    assert_eq!(
        planned.collect::<Vec<_>>(),
        [
            ("core", "1.0.0"),
            ("left", "1.0.0"),
            ("right", "1.0.0"),
            ("app", "1.0.0"),
        ]
    );

    // Exact sha256 pin mismatch fails without falling back to a version-only match.
    let mut bad_pin = index.clone();
    bad_pin.projects[0].versions[0].requires[0].sha256 = "0".repeat(64);
    let err = {
        let app = bad_pin.project("app").unwrap();
        let mut planner = InstallPlanner::new(&bad_pin, &home, &empty);
        planner.add(app, &app.versions[0], false, 0).unwrap_err()
    };
    assert!(err.contains("isn't in Horizon's registry"), "{err}");

    // 3. Cycle protection: a -> b -> a terminates cleanly.
    index.projects = vec![
        make_mod("a", "Mod A", &["b"]),
        make_mod("b", "Mod B", &["a"]),
    ];
    let planned: Vec<(String, bool)> = {
        let mod_a = index.project("a").unwrap();
        let mut planner = InstallPlanner::new(&index, &home, &empty);
        planner.add(mod_a, &mod_a.versions[0], false, 0).unwrap();
        planner
            .steps
            .iter()
            .map(|s| (s.project.id.clone(), s.dependency))
            .collect()
    };
    assert_eq!(planned, [("b".into(), true), ("a".into(), false)]);

    // 4. MAX_DEPTH = 4 enforcement: depth 5 chain fails.
    index.projects = vec![
        make_mod("m0", "M0", &["m1"]),
        make_mod("m1", "M1", &["m2"]),
        make_mod("m2", "M2", &["m3"]),
        make_mod("m3", "M3", &["m4"]),
        make_mod("m4", "M4", &["m5"]),
        make_mod("m5", "M5", &[]),
    ];
    let err = {
        let m0 = index.project("m0").unwrap();
        let mut planner = InstallPlanner::new(&index, &home, &empty);
        planner.add(m0, &m0.versions[0], false, 0).unwrap_err()
    };
    assert!(err.contains("too deep"), "{err}");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn plan_install_honours_a_mods_version_requirement() {
    let base = sample();
    let template = base.project("coords_hud").unwrap().clone();
    let sha = template.versions[0].file.sha256.clone();
    let mod_with = |id: &str, versions: &[&str], requires: &[(&str, &str)]| {
        let mut p = template.clone();
        p.id = id.into();
        p.name = id.into();
        p.versions = versions
            .iter()
            .map(|v| {
                let mut w = template.versions[0].clone();
                w.version = (*v).into();
                w.requires = requires
                    .iter()
                    .map(|(r, version)| index::Requirement {
                        id: (*r).into(),
                        version: (*version).into(),
                        sha256: String::new(),
                    })
                    .collect();
                w
            })
            .collect();
        p
    };
    let planned = |index: &Index, installed: &installed::Installed, home: &Path| {
        let app = index.project("app").unwrap();
        let mut planner = InstallPlanner::new(index, home, installed);
        planner.add(app, &app.versions[0], false, 0).unwrap();
        planner
            .steps
            .iter()
            .map(|s| (s.project.id.clone(), s.version.version.clone()))
            .collect::<Vec<_>>()
    };
    let core = mod_with("core", &["2.0.0", "1.9.0", "1.5.0"], &[]);
    let installed_entry = |version: &str| installed::Entry {
        source: SourceId::Horizon,
        project: "core".into(),
        slug: "core".into(),
        title: "core".into(),
        kind: Kind::Mod,
        version: version.into(),
        number: version.into(),
        file: "horizon-mods/core.hmod".into(),
        checksum: format!("SHA-256:{sha}"),
        page: String::new(),
        dependency: false,
        verdict: None,
        skipped: Vec::new(),
        namespaces: Vec::new(),
        required_deps: Vec::new(),
        pinned_deps: Default::default(),
    };
    let with_core_file = |home: &Path| {
        let f = home.join("horizon-mods/core.hmod");
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::copy(fixtures().join("coords_hud-0.1.0.hmod"), &f).unwrap();
    };

    // A manifest-style requirement ("^1", no file hash) resolves the newest version
    // satisfying it, not the newest version overall.
    let index = {
        let mut i = base.clone();
        i.projects = vec![mod_with("app", &["1.0.0"], &[("core", "^1")]), core.clone()];
        i
    };
    let home = scratch("dep-req-newest");
    let empty = installed::Installed::default();
    assert_eq!(
        planned(&index, &empty, &home),
        [
            ("core".into(), "1.9.0".into()),
            ("app".into(), "1.0.0".into())
        ]
    );
    fs::remove_dir_all(&home).unwrap();

    // An installed, enabled version satisfying the requirement is kept, not replaced by the newest.
    let home = scratch("dep-req-installed");
    with_core_file(&home);
    java::set_enabled(&home, "core", true).unwrap();
    let already = installed::Installed {
        entries: vec![installed_entry("1.5.0")],
    };
    assert_eq!(
        planned(&index, &already, &home),
        [("app".into(), "1.0.0".into())]
    );
    // When the installed satisfying dependency is switched off, the planner schedules it so
    // installation turns it back on instead of leaving the dependent broken.
    java::set_enabled(&home, "core", false).unwrap();
    assert_eq!(
        planned(&index, &already, &home),
        [
            ("core".into(), "1.5.0".into()),
            ("app".into(), "1.0.0".into()),
        ]
    );
    fs::remove_dir_all(&home).unwrap();

    // Short version strings like "1.5" satisfy "^1" just like `parse_version` in manifests.
    let short_index = {
        let mut i = base.clone();
        i.projects = vec![
            mod_with("app", &["1.0.0"], &[("core", "^1")]),
            mod_with("core", &["2", "1.5"], &[]),
        ];
        i
    };
    let home = scratch("dep-req-short-ver");
    assert_eq!(
        planned(&short_index, &empty, &home),
        [
            ("core".into(), "1.5".into()),
            ("app".into(), "1.0.0".into()),
        ]
    );
    fs::remove_dir_all(&home).unwrap();

    // Two requirements satisfied by the installed version plan it once, with no conflict:
    // left wants ^1, right wants >=1.5 <2; the newest (^1) would be 1.9.0 for one of them.
    let index = {
        let mut i = base.clone();
        i.projects = vec![
            mod_with("app", &["1.0.0"], &[("left", "^1"), ("right", "^1")]),
            mod_with("left", &["1.0.0"], &[("core", "^1")]),
            mod_with("right", &["1.0.0"], &[("core", ">=1.5, <2")]),
            core.clone(),
        ];
        i
    };
    let home = scratch("dep-req-selected");
    with_core_file(&home);
    java::set_enabled(&home, "core", true).unwrap();
    assert_eq!(
        planned(&index, &already, &home),
        [
            ("left".into(), "1.0.0".into()),
            ("right".into(), "1.0.0".into()),
            ("app".into(), "1.0.0".into()),
        ]
    );
    fs::remove_dir_all(&home).unwrap();

    // The first requirement allows Core 2, but the later dependency needs Core 1.
    // The planner must select the same compatible graph that the browser offered.
    let mut siblings = base.clone();
    siblings.projects = vec![
        mod_with("app", &["1.0.0"], &[("core", "*"), ("lib", "*")]),
        mod_with("lib", &["1.0.0"], &[("core", "^1")]),
        core.clone(),
    ];
    let home = scratch("dep-req-siblings");
    assert!(newest(&siblings, &siblings.projects[0]).is_ok());
    assert_eq!(
        planned(&siblings, &empty, &home),
        [
            ("core".into(), "1.9.0".into()),
            ("lib".into(), "1.0.0".into()),
            ("app".into(), "1.0.0".into()),
        ]
    );
    fs::remove_dir_all(&home).unwrap();

    // A requirement nothing satisfies, and one that does not parse, fail before any install.
    for (name, want) in [("dep-req-none", "^3"), ("dep-req-bad", "not a req!!")] {
        let index = {
            let mut i = base.clone();
            i.projects = vec![mod_with("app", &["1.0.0"], &[("core", want)]), core.clone()];
            i
        };
        let home = scratch(name);
        let app = index.project("app").unwrap();
        let mut planner = InstallPlanner::new(&index, &home, &empty);
        let err = planner.add(app, &app.versions[0], false, 0).unwrap_err();
        assert!(
            err.contains(want)
                && err.contains(if want == "^3" {
                    "No published file"
                } else {
                    "isn't in Horizon's registry"
                }),
            "{err}"
        );
        fs::remove_dir_all(&home).unwrap();
    }
}

#[test]
fn details_dependencies_uses_newest_installable_version() {
    let mut index = sample();
    let template = index.project("coords_hud").unwrap().clone();
    let mut core = template.clone();
    core.id = "core".into();
    core.name = "Core Lib".into();
    let mut new_lib = template.clone();
    new_lib.id = "new_lib".into();
    new_lib.name = "New Lib".into();

    let mut app = template.clone();
    app.id = "app".into();
    app.name = "App".into();
    let mut v2_other_game = template.versions[0].clone();
    v2_other_game.version = "2.0.0".into();
    v2_other_game.game = "99.9".into();
    v2_other_game.dependencies = vec![index::Requirement {
        id: "new_lib".into(),
        version: "^1".into(),
        sha256: String::new(),
    }];
    let mut v1_installable = template.versions[0].clone();
    v1_installable.version = "1.0.0".into();
    v1_installable.dependencies = vec![index::Requirement {
        id: "core".into(),
        version: "^1".into(),
        sha256: String::new(),
    }];
    app.versions = vec![v2_other_game, v1_installable];
    index.projects = vec![app, core, new_lib];

    let deps = details_dependencies(&index, index.project("app").unwrap());
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].id, "core");
    assert_eq!(deps[0].name.as_deref(), Some("Core Lib"));
}

#[test]
fn blocked_registry_releases_name_the_provider_and_skip_to_an_older_in_range_build() {
    let mut index = sample();
    let mut app = index.projects[0].clone();
    app.versions[0].dependencies.push(index::Requirement {
        id: "library".into(),
        version: "^1".into(),
        sha256: String::new(),
    });
    let mut lib = index.projects[0].clone();
    lib.name = "Library".into();
    lib.id = "library".into();
    let release = |number: &str| {
        let mut v = lib.versions[0].clone();
        v.version = number.into();
        v.file.sha256 = index::sha256(number.as_bytes());
        v
    };
    let (new, withdrawn, older) = (release("2.0.0"), release("1.9.0"), release("1.5.0"));
    index.projects = vec![app];
    let blocked = |index: &Index, expected: &str| {
        let p = &index.projects[0];
        let row = version_of(index, p, &p.versions[0]);
        let why = row.blocked.as_deref().unwrap();
        assert!(why.contains(expected) && why.contains("^1"), "{why}");
        assert_eq!(project_of(index, p).unwrap().blocked, row.blocked);
        assert!(newest(index, p).unwrap_err().contains(why));
        assert!(super::super::pick(Kind::Mod, &[row], true).is_none());
    };
    blocked(&index, "Not in Horizon's registry");
    lib.versions = vec![new];
    index.projects.push(lib);
    blocked(&index, "No published file");
    index.revoked.push(index::Revoked {
        id: "library".into(),
        sha256: Some(withdrawn.file.sha256.clone()),
        reason: "unsafe".into(),
        date: String::new(),
    });
    index.projects[1].versions.push(withdrawn);
    blocked(&index, "Taken down: unsafe");

    let p = &index.projects[0];
    let mut available = p.versions[0].clone();
    available.version = "0.0.9".into();
    available.dependencies.clear();
    available.optional_dependencies = p.versions[0].dependencies.clone();
    index.projects[0].versions.push(available);
    let p = &index.projects[0];
    let rows = versions_of(&index, &p.id);
    assert_eq!(
        super::super::pick(Kind::Mod, &rows, true).unwrap().id,
        "0.0.9"
    );
    let deps = details_dependencies(&index, p);
    assert_eq!(deps[0].kind, DependencyKind::Optional);
    assert_eq!(deps[0].name.as_deref(), Some("Library"));
    assert_eq!(deps[0].version_req.as_deref(), Some("^1"));

    index.projects[1].versions.push(older);
    let p = &index.projects[0];
    let home = tempfile::tempdir().unwrap();
    let empty = installed::Installed::default();
    let mut planner = InstallPlanner::new(&index, home.path(), &empty);
    planner
        .add(p, newest(&index, p).unwrap(), false, 0)
        .unwrap();
    assert_eq!(planner.steps[0].project.id, "library");
    assert_eq!(planner.steps[0].version.version, "1.5.0");
}

#[test]
fn collection_checks_its_own_pins_not_unrelated_versions_of_a_provider() {
    let mut index = sample();
    let mut lib = index.projects[0].clone();
    lib.id = "library".into();
    lib.name = "Library".into();
    lib.versions[0].version = "1.0.0".into();
    let mut other = lib.versions[0].clone();
    other.version = "2.0.0".into();
    other.file.sha256 = "b".repeat(64);
    index.projects[0].versions[0]
        .dependencies
        .push(index::Requirement {
            id: "library".into(),
            version: "^1".into(),
            sha256: String::new(),
        });
    let wrong = index::Requirement {
        id: lib.id.clone(),
        version: other.version.clone(),
        sha256: other.file.sha256.clone(),
    };
    lib.versions.insert(0, other);
    index.projects.push(lib);
    let blocked = |index: &Index, expected: &str| {
        let pack = index.project("cozy").unwrap();
        let card = project_of(index, pack).unwrap();
        let why = card.blocked.unwrap();
        assert!(
            why.contains("Library ^1") && why.contains(expected),
            "{why}"
        );
        let rows = versions_of(index, "cozy");
        assert_eq!(rows[0].blocked.as_ref(), Some(&why));
        assert!(super::super::pick(Kind::Modpack, &rows, true).is_none());
        assert!(newest(index, pack).unwrap_err().contains(&why));
    };
    blocked(&index, "doesn't include");
    index.projects[1].versions[0].requires.push(wrong);
    blocked(&index, "2.0.0");
    let lib = index.project("library").unwrap();
    let right = index::Requirement {
        id: lib.id.clone(),
        version: lib.versions[1].version.clone(),
        sha256: lib.versions[1].file.sha256.clone(),
    };
    index.projects[1].versions[0].requires[1] = right;
    assert!(newest(&index, index.project("cozy").unwrap()).is_ok());
}

#[test]
fn older_registry_packs_remain_selectable_with_a_warning() {
    use super::super::pick;
    let index = sample();
    let mut p = index.project("coords_hud").unwrap().clone();
    p.versions[0].game = "26.3".into();
    for kind in [index::Kind::ResourcePack, index::Kind::DataPack] {
        p.kind = kind;
        let project = project_of(&index, &p).unwrap();
        assert!(matches!(project.support(), Support::Partial(_)));
        let versions = [version_of(&index, &p, &p.versions[0])];
        assert_eq!(
            pick(project.kind, &versions, false).unwrap().game_versions,
            ["26.3"]
        );
    }
}

#[test]
fn search_page_reports_total_before_slicing() {
    let mut index = sample();
    let base = index.projects[0].clone();
    index.projects = (0..5)
        .map(|i| {
            let mut p = base.clone();
            p.id = format!("mod_{i}");
            p.name = format!("Mod {i}");
            p.downloads = (5 - i) as u64;
            p
        })
        .collect();

    let mut query = Query::new("", Kind::Mod);
    query.limit = 2;

    let p0 = search_page(&index, &query);
    assert_eq!(p0.total, Some(5));
    assert_eq!(p0.projects.len(), 2);
    assert_eq!(p0.next_offset, Some(2));

    query.offset = 2;
    let p1 = search_page(&index, &query);
    assert_eq!(p1.total, Some(5));
    assert_eq!(p1.projects.len(), 2);
    assert_eq!(p1.next_offset, Some(4));

    query.offset = 4;
    let p2 = search_page(&index, &query);
    assert_eq!(p2.total, Some(5));
    assert_eq!(p2.projects.len(), 1);
    assert_eq!(p2.next_offset, None);
}

#[test]
fn works_with_my_build_hides_incompatible_wasm_mods_and_unfiltered_blocks_install() {
    let mut index = sample();
    let template = index.project("coords_hud").unwrap().clone();

    // A pre-Dec-7 Wasm mod whose newest version imports removed clipboard calls and whose
    // previous version uses the pre-named-calls legacy transport (the `zoom` case).
    let mut broken_wasm = template.clone();
    broken_wasm.id = "zoom".into();
    broken_wasm.name = "Zoom".into();
    broken_wasm.downloads = 10_000;
    let mut v_denied = template.versions[0].clone();
    v_denied.version = "3.0.3".into();
    v_denied.game = "26.3".into();
    v_denied.wasm = Some(index::Wasm {
        denied_calls: vec!["ClientHost::clipboard_text".into()],
        unused_denied_calls: Vec::new(),
        legacy_transport: false,
        sdk: None,
    });
    let mut v_legacy = template.versions[0].clone();
    v_legacy.version = "3.0.2".into();
    v_legacy.game = "26.3".into();
    v_legacy.wasm = Some(index::Wasm {
        denied_calls: Vec::new(),
        unused_denied_calls: Vec::new(),
        legacy_transport: true,
        sdk: None,
    });
    broken_wasm.versions = vec![v_denied, v_legacy];

    // A compatible Wasm mod carried over from 26.3 stays visible and installable.
    let mut clean_wasm = template.clone();
    clean_wasm.id = "clean_wasm".into();
    clean_wasm.name = "Clean Wasm".into();
    clean_wasm.downloads = 50;
    clean_wasm.versions[0].game = "26.3".into();
    clean_wasm.versions[0].wasm = Some(index::Wasm::default());

    index.projects = vec![template, broken_wasm, clean_wasm];

    // Default ("Works with my build" on) hides the incompatible Wasm mod.
    let works_query = Query::new("", Kind::Mod);
    assert!(works_query.filters.works_on);
    let visible: Vec<String> = search(&index, &works_query)
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert!(visible.iter().any(|id| id == "coords_hud"), "{visible:?}");
    assert!(visible.iter().any(|id| id == "clean_wasm"), "{visible:?}");
    assert!(!visible.iter().any(|id| id == "zoom"), "{visible:?}");

    // Turning "Works with my build" off lists it last as blocked and non-installable.
    let mut unfiltered = Query::new("", Kind::Mod);
    unfiltered.filters.works_on = false;
    let all = search(&index, &unfiltered);
    let zoom_card = all.iter().find(|p| p.id == "zoom").unwrap();
    assert_eq!(all.last().unwrap().id, "zoom");
    match zoom_card.support() {
        Support::No(reason) => {
            assert!(reason.contains("ClientHost::clipboard_text"), "{reason}");
        }
        other => panic!("expected Support::No for incompatible Wasm mod, got {other:?}"),
    }
    let zoom = index.project("zoom").unwrap();
    assert!(newest(&index, zoom).is_err());
    let versions: Vec<_> = zoom
        .versions
        .iter()
        .map(|v| version_of(&index, zoom, v))
        .collect();
    assert!(versions[0].blocked.is_some());
    assert!(versions[1].blocked.is_some());
}

#[test]
fn version_picker_skips_incompatible_wasm_and_install_checks_legacy_index_downloads() {
    let mut index = sample();
    let template = index.project("coords_hud").unwrap().clone();

    // Newest version is incompatible Wasm; older version is compatible -> pick the older one.
    let mut mixed = template.clone();
    mixed.id = "mixed_wasm".into();
    mixed.name = "Mixed Wasm".into();
    let mut v_bad = template.versions[0].clone();
    v_bad.version = "2.0.0".into();
    v_bad.wasm = Some(index::Wasm {
        denied_calls: vec!["ClientHost::set_clipboard_text".into()],
        unused_denied_calls: Vec::new(),
        legacy_transport: false,
        sdk: None,
    });
    let mut v_good = template.versions[0].clone();
    v_good.version = "1.0.0".into();
    v_good.wasm = Some(index::Wasm::default());
    mixed.versions = vec![v_bad, v_good];
    assert_eq!(
        installable(&index, &mixed).map(|v| v.version.as_str()),
        Some("1.0.0")
    );
    assert_eq!(newest(&index, &mixed).unwrap().version, "1.0.0");

    // Even when an older `index.json` omits `wasm`, installing a downloaded `.hmod` that
    // imports a denied Wasm call is refused before writing to `horizon-mods/`.
    let dir = scratch("wasm-legacy-index-install");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let module = wasm_importing("ClientHost::clipboard_text#00000000000000ff");
    let manifest = format!(
        "id = \"bad_wasm\"\nname = \"Bad Wasm\"\nversion = \"1.0.0\"\napi = \"0.2\"\n\
         capabilities = [\"registries\"]\n[wasm]\nsha512 = \"{}\"\ntoolchain = \"1.99.1\"\n\
         built_with = \"test\"\n",
        horizon_platform::mod_package::manifest::sha512_of(&module)
    );
    let hmod_bytes =
        horizon_platform::mod_package::Package::write_files(&manifest, &[("mod.wasm", &module)])
            .unwrap();
    let hmod_path = dir.join("bad_wasm-1.0.0.hmod");
    fs::write(&hmod_path, &hmod_bytes).unwrap();

    let mut bad_project = template;
    bad_project.id = "bad_wasm".into();
    bad_project.name = "Bad Wasm".into();
    bad_project.key = None;
    let mut v = bad_project.versions[0].clone();
    v.version = "1.0.0".into();
    v.api = "0.2".into();
    v.side = Some(mod_vocab::Side::Client);
    v.capabilities = vec![horizon_platform::mod_package::Capability::Registries].into();
    v.game = GAME.into();
    v.wasm = None; // Simulates an older `index.json` built before `wasm` metadata existed.
    v.file = index::File {
        name: "bad_wasm-1.0.0.hmod".into(),
        url: format!("file://{}", hmod_path.display()),
        size: hmod_bytes.len() as u64,
        sha256: index::sha256(&hmod_bytes),
        signature: None,
    };
    bad_project.versions = vec![v];
    index.projects = vec![bad_project];

    let project = project_of(&index, &index.projects[0]).unwrap();
    let err = install_from(&index, &Files::LOCAL, &project, &home, &|_, _| {}).unwrap_err();
    assert!(err.contains("ClientHost::clipboard_text"), "{err}");
    assert!(!home.join("horizon-mods/bad_wasm.hmod").exists());

    // Reusing an already-installed incompatible version with an older index must also refuse
    // before re-enabling the mod.
    fs::create_dir_all(home.join("horizon-mods")).unwrap();
    fs::write(home.join("horizon-mods/bad_wasm.hmod"), &hmod_bytes).unwrap();
    java::set_enabled(&home, "bad_wasm", false).unwrap();
    let entry = serde_json::json!({
        "source": "horizon",
        "project": "bad_wasm",
        "slug": "bad_wasm",
        "title": "Bad Wasm",
        "kind": "mod",
        "version": "1.0.0",
        "number": "1.0.0",
        "file": "horizon-mods/bad_wasm.hmod",
        "checksum": format!("SHA-256:{}", index::sha256(&hmod_bytes)),
        "page": ""
    });
    installed::Installed {
        entries: vec![serde_json::from_value(entry).unwrap()],
    }
    .save(&home)
    .unwrap();
    let reuse_err = install_from(&index, &Files::LOCAL, &project, &home, &|_, _| {}).unwrap_err();
    assert!(
        reuse_err.contains("ClientHost::clipboard_text"),
        "{reuse_err}"
    );
    assert!(
        !java::is_enabled(&home, "bad_wasm"),
        "reused incompatible Wasm mod must not be re-enabled"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn project_and_versions_explain_releases_blocked_by_missing_dependency_build() {
    let mut index = sample();
    let template = index.project("coords_hud").unwrap().clone();

    let mut lib = template.clone();
    lib.id = "core_lib".into();
    lib.name = "Core Lib".into();
    lib.versions[0].version = "2.0.0".into();
    lib.versions[0].game = "99.1".into(); // future game, no build for GAME

    let mut app = template.clone();
    app.id = "dep_app".into();
    app.name = "Dep App".into();
    app.downloads = 10;
    app.versions[0].version = "1.0.0".into();
    app.versions[0].game = GAME.into();
    app.versions[0].dependencies = vec![index::Requirement {
        id: "core_lib".into(),
        version: "^2.0".into(),
        sha256: String::new(),
    }];

    index.projects = vec![template, lib, app];

    // With "Works with my build" enabled, the blocked mod is hidden from search results.
    let works_query = Query::new("", Kind::Mod);
    let visible: Vec<String> = search(&index, &works_query)
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert!(!visible.iter().any(|id| id == "dep_app"), "{visible:?}");

    // With "Works with my build" off, it appears last with the missing-dependency explanation.
    let mut unfiltered = Query::new("", Kind::Mod);
    unfiltered.filters.works_on = false;
    let all = search(&index, &unfiltered);
    let card = all.iter().find(|p| p.id == "dep_app").unwrap();
    match card.support() {
        crate::browser::Support::No(reason) => {
            assert!(reason.contains("Core Lib"), "{reason}");
            assert!(reason.contains("^2.0"), "{reason}");
        }
        other => panic!("expected Support::No for missing dependency build, got {other:?}"),
    }

    // Both `newest` and `version_of` explain the missing dependency and disable install.
    let app_ref = index.project("dep_app").unwrap();
    let err = newest(&index, app_ref).unwrap_err();
    assert!(err.contains("Core Lib") && err.contains("^2.0"), "{err}");
    let ver = version_of(&index, app_ref, &app_ref.versions[0]);
    let blocked = ver.blocked.as_deref().expect("release must be blocked");
    assert!(
        blocked.contains("Core Lib") && blocked.contains("^2.0"),
        "{blocked}"
    );
}

#[test]
fn staged_install_activates_mod_with_dependency_or_leaves_previous_set_untouched() {
    let dir = scratch("staged-mod-deps");
    let home = dir.join("home");
    let files_dir = dir.join("files");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&files_dir).unwrap();

    let build_hmod = |id: &str, name: &str, version: &str, deps: &[(&str, &str)]| {
        let mut manifest = format!(
            "id = \"{id}\"\nname = \"{name}\"\nversion = \"{version}\"\napi = \"{}\"\ncapabilities = [\"registries\"]\n",
            horizon_platform::mod_package::manifest::API
        );
        if !deps.is_empty() {
            manifest.push_str("[dependencies]\n");
            for (dep_id, dep_ver) in deps {
                manifest.push_str(&format!("{dep_id} = \"{dep_ver}\"\n"));
            }
        }
        let bytes = horizon_platform::mod_package::Package::write_files(&manifest, &[]).unwrap();
        let path = files_dir.join(format!("{id}-{version}.hmod"));
        fs::write(&path, &bytes).unwrap();
        (path, bytes)
    };

    let (core_v1_path, core_v1_bytes) = build_hmod("core_lib", "Core Lib", "1.0.0", &[]);
    let (core_v2_path, core_v2_bytes) = build_hmod("core_lib", "Core Lib", "2.0.0", &[]);
    let (app_path, app_bytes) = build_hmod("app_mod", "App Mod", "1.0.0", &[("core_lib", "^2")]);

    let template = sample().project("coords_hud").unwrap().clone();
    let make_version = |ver: &str, path: &Path, bytes: &[u8], deps: Vec<index::Requirement>| {
        let mut v = template.versions[0].clone();
        v.version = ver.into();
        v.api = horizon_platform::mod_package::manifest::API.into();
        v.side = Some(mod_vocab::Side::Client);
        v.capabilities = vec![horizon_platform::mod_package::Capability::Registries].into();
        v.game = GAME.into();
        v.requires.clear();
        v.dependencies = deps;
        v.wasm = None;
        v.file = index::File {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            url: format!("file://{}", path.display()),
            size: bytes.len() as u64,
            sha256: index::sha256(bytes),
            signature: None,
        };
        v
    };

    let mut core_proj = template.clone();
    core_proj.id = "core_lib".into();
    core_proj.name = "Core Lib".into();
    core_proj.key = None;
    core_proj.versions = vec![
        make_version("2.0.0", &core_v2_path, &core_v2_bytes, vec![]),
        make_version("1.0.0", &core_v1_path, &core_v1_bytes, vec![]),
    ];

    let app_dep = vec![index::Requirement {
        id: "core_lib".into(),
        version: "^2".into(),
        sha256: String::new(),
    }];
    let mut app_proj = template.clone();
    app_proj.id = "app_mod".into();
    app_proj.name = "App Mod".into();
    app_proj.key = None;
    app_proj.versions = vec![make_version("1.0.0", &app_path, &app_bytes, app_dep)];

    // A different release in the registry cannot satisfy an edge between
    // two staged members. This batch pins Core 1, but App requires Core 2.
    let mut pinned = sample();
    pinned.projects = vec![app_proj.clone(), core_proj.clone()];
    let steps = [(0, 0), (1, 1)].map(|(i, j)| StagedStep {
        project: &pinned.projects[i],
        version: &pinned.projects[i].versions[j],
        as_dependency: None,
        allow_explicit_target: false,
        staged: None,
    });
    let why = install_staged(
        &pinned,
        &Files::LOCAL,
        &steps,
        &home,
        |_, _| Ok(None),
        || Ok(()),
        &|_, _| {},
    )
    .unwrap_err();
    assert!(
        why.contains("Core Lib ^2") && why.contains("1.0.0"),
        "{why}"
    );
    assert!(!home.join("horizon-mods/app_mod.hmod").exists());

    // 1. Fresh install where `app_mod` fails verification after `core_lib` succeeds:
    // neither mod may be written, enabled, or recorded in mod-browser.json.
    let mut bad_app_proj = app_proj.clone();
    let bad_path = files_dir.join("app_mod-bad.hmod");
    fs::write(&bad_path, b"corrupted-zip-bytes").unwrap();
    bad_app_proj.versions[0].file.url = format!("file://{}", bad_path.display());

    let mut failing_index = sample();
    failing_index.projects = vec![bad_app_proj.clone(), core_proj.clone()];
    let app_browser = project_of(&failing_index, &failing_index.projects[0]).unwrap();
    assert!(install_from(
        &failing_index,
        &Files::LOCAL,
        &app_browser,
        &home,
        &|_, _| {}
    )
    .is_err());
    assert!(!home.join("horizon-mods/core_lib.hmod").exists());
    assert!(!home.join("horizon-mods/app_mod.hmod").exists());
    assert!(!java::is_enabled(&home, "core_lib"));
    assert!(!java::is_enabled(&home, "app_mod"));
    assert!(installed::Installed::load(&home)
        .unwrap()
        .entries
        .is_empty());

    // 2. Existing working set (`core_lib` 1.0.0): installing `app_mod` (which needs
    // upgrading `core_lib` to 2.0.0) fails when `app_mod` fails verification, leaving
    // `core_lib` 1.0.0 completely untouched.
    let mut core_v1_only = core_proj.clone();
    core_v1_only.versions = vec![core_proj.versions[1].clone()];
    let mut v1_index = sample();
    v1_index.projects = vec![core_v1_only];
    let core_browser = project_of(&v1_index, &v1_index.projects[0]).unwrap();
    install_from(&v1_index, &Files::LOCAL, &core_browser, &home, &|_, _| {}).unwrap();
    assert_eq!(
        fs::read(home.join("horizon-mods/core_lib.hmod")).unwrap(),
        core_v1_bytes
    );

    assert!(install_from(
        &failing_index,
        &Files::LOCAL,
        &app_browser,
        &home,
        &|_, _| {}
    )
    .is_err());
    assert_eq!(
        fs::read(home.join("horizon-mods/core_lib.hmod")).unwrap(),
        core_v1_bytes,
        "failed staged install must not replace previously installed dependency"
    );
    assert!(!home.join("horizon-mods/app_mod.hmod").exists());
    assert!(java::is_enabled(&home, "core_lib"));
    assert!(!java::is_enabled(&home, "app_mod"));
    let after_fail = installed::Installed::load(&home).unwrap();
    assert_eq!(after_fail.entries.len(), 1);
    assert_eq!(after_fail.entries[0].version, "1.0.0");

    // The same upgrade cannot introduce a library made for an earlier game.
    let mut earlier_library = sample();
    earlier_library.projects = vec![app_proj.clone(), core_proj.clone()];
    earlier_library.projects[1].versions[0].game = "26.2".into();
    let app = &earlier_library.projects[0];
    let core = &earlier_library.projects[1];
    assert!(fits_explicitly(&earlier_library, core, &core.versions[0]));
    let app_browser = project_of(&earlier_library, app).unwrap();
    let no_download =
        |_: &str, _: f32| panic!("an earlier dependency must be refused before download");
    let why = install_from(
        &earlier_library,
        &Files::LOCAL,
        &app_browser,
        &home,
        &no_download,
    )
    .unwrap_err();
    assert!(
        why.contains("Core Lib ^2") && why.contains("2.0.0"),
        "{why}"
    );
    assert_eq!(
        installed::Installed::load(&home).unwrap().entries,
        after_fail.entries
    );
    assert_eq!(
        fs::read(home.join("horizon-mods/core_lib.hmod")).unwrap(),
        core_v1_bytes
    );
    assert!(!home.join("horizon-mods/app_mod.hmod").exists());

    // 3. Valid staged install activates both `core_lib` 2.0.0 and `app_mod` 1.0.0 together.
    let mut ok_index = sample();
    ok_index.projects = vec![app_proj, core_proj];
    let app_browser = project_of(&ok_index, &ok_index.projects[0]).unwrap();
    let done = install_from(&ok_index, &Files::LOCAL, &app_browser, &home, &|_, _| {}).unwrap();
    assert_eq!(done.len(), 2);
    assert_eq!(
        fs::read(home.join("horizon-mods/core_lib.hmod")).unwrap(),
        core_v2_bytes
    );
    assert_eq!(
        fs::read(home.join("horizon-mods/app_mod.hmod")).unwrap(),
        app_bytes
    );
    assert!(java::is_enabled(&home, "core_lib"));
    assert!(java::is_enabled(&home, "app_mod"));
    let after_ok = installed::Installed::load(&home).unwrap();
    assert_eq!(
        after_ok
            .find(SourceId::Horizon, "core_lib")
            .unwrap()
            .version,
        "2.0.0"
    );
    assert_eq!(
        after_ok.find(SourceId::Horizon, "app_mod").unwrap().version,
        "1.0.0"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_mods_update_never_steps_an_installed_dependency_back() {
    let base = sample();
    let template = base.project("coords_hud").unwrap();
    let sha = template.versions[0].file.sha256.clone();
    let project = |id: &str, versions: &[(&str, Option<&str>)]| {
        let mut p = template.clone();
        (p.id, p.name) = (id.into(), id.into());
        let version = |&(version, core): &(&str, Option<&str>)| index::Version {
            version: version.into(),
            requires: Vec::new(),
            dependencies: core
                .map(|range| index::Requirement {
                    id: "core".into(),
                    version: range.into(),
                    sha256: String::new(),
                })
                .into_iter()
                .collect(),
            ..template.versions[0].clone()
        };
        p.versions = versions.iter().map(version).collect();
        p
    };
    let mut index = base.clone();
    index.projects = vec![
        project("app", &[("2.0.0", Some("^1")), ("1.0.0", None)]),
        project("core", &[("2.0.0", None), ("1.0.0", None)]),
    ];
    let home = scratch("dependency-back");
    let folder = home.join(java::MODS_DIR);
    fs::create_dir_all(&folder).unwrap();
    let installed_at = |id: &str, version: &str| {
        let file = format!("{id}.hmod");
        fs::copy(fixtures().join("coords_hud-0.1.0.hmod"), folder.join(&file)).unwrap();
        java::set_enabled(&home, id, true).unwrap();
        installed::Entry {
            source: SourceId::Horizon,
            project: id.into(),
            slug: id.into(),
            title: id.into(),
            kind: Kind::Mod,
            version: version.into(),
            number: version.into(),
            file: format!("{}/{file}", java::MODS_DIR),
            checksum: format!("SHA-256:{sha}"),
            page: String::new(),
            dependency: false,
            verdict: None,
            skipped: Vec::new(),
            namespaces: Vec::new(),
            required_deps: Vec::new(),
            pinned_deps: Default::default(),
        }
    };
    let installed = installed::Installed {
        entries: vec![installed_at("app", "1.0.0"), installed_at("core", "2.0.0")],
    };
    let mut planner = InstallPlanner::new(&index, &home, &installed);
    let app = index.project("app").unwrap();
    let refused = planner.add(app, &app.versions[0], false, 0).unwrap_err();
    assert!(
        refused.contains("app needs core ^1") && refused.contains("core 2.0.0"),
        "{refused}"
    );
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn plan_install_accepts_dependency_targeting_previous_game() {
    let Some(&(prev_game, _)) = index::PREVIOUS_GAMES.iter().find(|&&(_, to)| to == GAME) else {
        return;
    };
    let mut index = sample();
    let template = index.project("coords_hud").unwrap().clone();
    let mut core = template.clone();
    core.id = "core_prev".into();
    core.name = "Core Prev".into();
    core.versions[0].version = "1.2.0".into();
    core.versions[0].game = prev_game.into();
    core.versions[0].api = horizon_platform::mod_package::manifest::API.into();

    let mut app = template;
    app.id = "app_curr".into();
    app.name = "App Curr".into();
    app.versions[0].version = "1.0.0".into();
    app.versions[0].game = GAME.into();
    app.versions[0].dependencies = vec![index::Requirement {
        id: "core_prev".into(),
        version: "^1".into(),
        sha256: String::new(),
    }];
    index.projects = vec![app, core];

    let home = scratch("dep-prev-game");
    let empty = installed::Installed::default();
    let app_ref = index.project("app_curr").unwrap();
    let mut planner = InstallPlanner::new(&index, &home, &empty);
    planner
        .add(app_ref, &app_ref.versions[0], false, 0)
        .unwrap();
    let ids: Vec<&str> = planner
        .steps
        .iter()
        .map(|s| s.project.id.as_str())
        .collect();
    assert_eq!(ids, ["core_prev", "app_curr"]);
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn update_never_offers_an_older_version_in_place_of_one_that_still_runs() {
    let dir = scratch("update-older");
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let mut index = sample();
    let mut template = index.project("coords_hud").unwrap().clone();
    template.key = None;
    template.versions.truncate(1);
    let version = |id: &str, version: &str, dependencies: Vec<index::Requirement>| {
        let mut manifest = format!(
            "id = \"{id}\"\nname = \"{id}\"\nversion = \"{version}\"\napi = \"{}\"\ncapabilities = [\"registries\"]\n",
            horizon_platform::mod_package::manifest::API
        );
        if !dependencies.is_empty() {
            manifest.push_str("[dependencies]\n");
        }
        for d in &dependencies {
            manifest.push_str(&format!("{} = \"{}\"\n", d.id, d.version));
        }
        let bytes = horizon_platform::mod_package::Package::write_files(&manifest, &[]).unwrap();
        let path = dir.join(format!("{id}-{version}.hmod"));
        fs::write(&path, &bytes).unwrap();
        let mut v = template.versions[0].clone();
        v.version = version.into();
        v.api = horizon_platform::mod_package::manifest::API.into();
        v.side = Some(mod_vocab::Side::Client);
        v.capabilities = vec![horizon_platform::mod_package::Capability::Registries].into();
        v.game = GAME.into();
        v.requires.clear();
        v.dependencies = dependencies;
        v.wasm = None;
        v.file = index::File {
            name: format!("{id}-{version}.hmod"),
            url: format!("file://{}", path.display()),
            size: bytes.len() as u64,
            sha256: index::sha256(&bytes),
            signature: None,
        };
        v
    };
    let needs = |id: &str| {
        vec![index::Requirement {
            id: id.into(),
            version: "^1".into(),
            sha256: String::new(),
        }]
    };
    let project = |id: &str, versions: Vec<index::Version>| {
        let mut p = template.clone();
        p.id = id.into();
        p.name = id.into();
        p.versions = versions;
        p
    };
    index.projects = vec![
        project(
            "app",
            vec![
                version("app", "2.0.0", needs("core")),
                version("app", "1.0.0", vec![]),
            ],
        ),
        project("core", vec![version("core", "1.0.0", vec![])]),
    ];
    let app = project_of(&index, &index.projects[0]).unwrap();
    install_from(&index, &Files::LOCAL, &app, &home, &|_, _| {}).unwrap();
    let entry = installed::Installed::load(&home)
        .unwrap()
        .find(SourceId::Horizon, "app")
        .unwrap()
        .clone();
    assert_eq!(entry.version, "2.0.0");
    let offer = |index: &Index| {
        update_from(index, &Files::LOCAL, &home, &entry)
            .unwrap()
            .map(|v| v.number)
    };
    assert_eq!(offer(&index), None);

    // Its dependency was taken down: a new install takes 1.0.0, but 2.0.0 still runs here.
    let taken_down = |index: &Index, id: &str, version: usize| index::Revoked {
        id: id.into(),
        sha256: Some(
            index.project(id).unwrap().versions[version]
                .file
                .sha256
                .clone(),
        ),
        reason: "broken".into(),
        date: "2026-12-22".into(),
    };
    let revoked = taken_down(&index, "core", 0);
    index.revoked.push(revoked);
    assert_eq!(
        installable(&index, &index.projects[0]).unwrap().version,
        "1.0.0"
    );
    assert_eq!(offer(&index), None);
    // Nor in place of a file changed by hand.
    let file = home.join(&entry.file);
    let ours = fs::read(&file).unwrap();
    fs::write(&file, b"changed by hand").unwrap();
    assert_eq!(offer(&index), None);
    fs::write(&file, ours).unwrap();

    // A newer one is still offered.
    let mut newer = index.clone();
    newer.projects[0]
        .versions
        .insert(0, version("app", "3.0.0", vec![]));
    assert_eq!(offer(&newer).as_deref(), Some("3.0.0"));

    // Nor for a native mod.
    let mut native = index.clone();
    native.projects[0].kind = index::Kind::NativeMod;
    let listed = installable(&native, &native.projects[0]);
    assert_eq!(listed.unwrap().version, "1.0.0");
    assert_eq!(offer(&native), None);

    // The installed build itself was taken down: the one that works stands in for it.
    let revoked = taken_down(&index, "app", 0);
    index.revoked.push(revoked);
    assert_eq!(offer(&index).as_deref(), Some("1.0.0"));
    let _ = fs::remove_dir_all(&dir);
}

pub(super) fn wasm_importing(import: &str) -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    let mut section = |id: u8, body: &[u8]| {
        out.push(id);
        let mut len = body.len();
        loop {
            let mut byte = (len & 0x7f) as u8;
            len >>= 7;
            if len != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if len == 0 {
                break;
            }
        }
        out.extend_from_slice(body);
    };
    let encode_str = |s: &str, buf: &mut Vec<u8>| {
        buf.push(s.len() as u8);
        buf.extend_from_slice(s.as_bytes());
    };
    // Custom section `dylink.0` with MemInfo(0, 0, 0, 0).
    let mut dylink = Vec::new();
    encode_str("dylink.0", &mut dylink);
    dylink.extend_from_slice(&[1, 4, 0, 0, 0, 0]);
    section(0, &dylink);
    // Type section: 1 func type `() -> ()`.
    section(1, &[1, 0x60, 0, 0]);
    // Import section: `env::memory` (memory 1) + `the named Horizon import` (func 0).
    let mut imports = vec![2];
    encode_str("env", &mut imports);
    encode_str("memory", &mut imports);
    imports.extend_from_slice(&[0x02, 0x00, 0x01]);
    encode_str("horizon", &mut imports);
    encode_str(import, &mut imports);
    imports.extend_from_slice(&[0x00, 0x00]);
    section(2, &imports);
    // Function section: 3 functions of type 0.
    section(3, &[3, 0, 0, 0]);
    // Export section: `horizon_layout` (1), `horizon_in` (2), `horizon_hook` (3).
    let mut exports = vec![3];
    for (idx, name) in [
        (1u8, "horizon_layout"),
        (2, "horizon_in"),
        (3, "horizon_hook"),
    ] {
        encode_str(name, &mut exports);
        exports.extend_from_slice(&[0x00, idx]);
    }
    section(7, &exports);
    // Code section: 3 empty bodies.
    section(10, &[3, 2, 0, 0x0b, 2, 0, 0x0b, 2, 0, 0x0b]);
    out
}
