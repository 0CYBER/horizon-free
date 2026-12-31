use super::*;
use crate::browser::horizon::tests::sample;
use horizon_platform::mod_package::mod_surface::uses;
use std::io::Write;

const ID: &str = "coords_hud";
pub(in super::super) const PLAYED: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";
pub(in super::super) const PIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MIXINS: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn browser(index: Index, build: LocalFit) -> Browser {
    Browser {
        loaded: Loaded {
            index: Arc::new(index),
            files: Files::LOCAL,
            at: Instant::now(),
        },
        build: Some(build),
        others: std::cell::OnceCell::from(BTreeMap::new()),
    }
}

pub(in super::super) fn uses(id: &str, hash: &str) -> Option<String> {
    let entries = serde_json::json!([{"id":id, "hash":hash}]);
    let table = serde_json::json!({"schema":uses::USES_SCHEMA, "made_for":PIN, "entries":entries});
    Some(table.to_string())
}

/// A mod that changes the game's own code, which must be the code of hash `hash`.
pub(in super::super) fn native(dir: &Path, version: &str, hash: &str) -> Index {
    native_table(dir, version, uses(LocalFit::TEST_GAME_CODE, hash))
}

/// [`native`] as mod `id`.
pub(in super::super) fn native_of(id: &str, dir: &Path, version: &str, hash: &str) -> Index {
    package_of(id, dir, version, uses(LocalFit::TEST_GAME_CODE, hash), "")
}

/// A mod that only uses the mod API, of hash `hash`: when that changed, only a compile can tell.
fn api_only(dir: &Path, version: &str, hash: &str) -> Index {
    package(dir, version, uses("fn:give", hash), "")
}

pub(in super::super) fn native_table(dir: &Path, version: &str, table: Option<String>) -> Index {
    let mixin = "[[native.mixin]]\nid='m'\ntarget='game::tick'\nkind='HEAD'\nhelper='src/m.rs'\n";
    package(dir, version, table, mixin)
}

fn package(dir: &Path, version: &str, table: Option<String>, mixin: &str) -> Index {
    package_of(ID, dir, version, table, mixin)
}

fn package_of(id: &str, dir: &Path, version: &str, table: Option<String>, mixin: &str) -> Index {
    package_for_game(id, dir, version, table, mixin, GAME)
}

pub(in super::super) fn package_for_game(
    id: &str,
    dir: &Path,
    version: &str,
    table: Option<String>,
    mixin: &str,
    game: &str,
) -> Index {
    let mut index = sample();
    let p = &mut index.projects[0];
    p.kind = index::Kind::NativeMod;
    p.key = None;
    p.id = id.into();
    let v = &mut p.versions[0];
    let path = dir.join(format!("{version}.hmod"));
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    for (name, text) in [
        ("Cargo.toml", format!("[package]\nname='{id}'\nversion='{version}'\n[dependencies]\nhorizon-mod-api={{ path = '.horizon/sdk/api/crates/horizon-mod-api' }}\n")),
        ("src/lib.rs", "compile_error!(\"the browser must not compile me\");".into()),
        ("horizon-mod.toml", format!("id='{id}'\nname='HUD'\nversion='{version}'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='{game}'\nhorizon='{PIN}'\nmixins='{MIXINS}'\n{mixin}")),
        ("src/m.rs", String::new()),
    ].into_iter().chain(table.map(|text| (uses::USES_FILE, text))) {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    v.api = format!("native-1/{PIN}/{MIXINS}");
    v.version = version.into();
    v.game = game.into();
    v.side = None;
    v.capabilities = Default::default();
    v.requires.clear();
    v.file.name = "hud.hmod".into();
    // The index drops a URL that isn't `file:///`, as a Windows path's `C:\` would be.
    let slashed = path.display().to_string().replace('\\', "/");
    v.file.url = format!("file:///{}", slashed.trim_start_matches('/'));
    v.file.size = fs::metadata(&path).unwrap().len();
    v.file.sha256 = index::sha256_file(&path).unwrap();
    v.file.signature = None;
    index::check_file(
        &index,
        &index.projects[0],
        &index.projects[0].versions[0],
        &path,
    )
    .unwrap();
    index
}

#[test]
fn discovery_leaves_earlier_releases_for_the_open_project() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut index = package_for_game(ID, root, "0.9.4", uses("fn:give", "same"), "", "26.1");
    let other = package_for_game(
        "some_other_mod",
        root,
        "0.9.5",
        uses("fn:give", "same"),
        "",
        "26.2",
    );
    index.projects.extend(other.projects);
    let page = browser(index, LocalFit::for_registry_test(root, PLAYED, "same"));
    for (id, number, game) in [(ID, "0.9.4", "26.1"), ("some_other_mod", "0.9.5", "26.2")] {
        assert!(page.offer(id).is_none());
        assert!(page.about(id, true).is_none());
        // Opening offers the exact release before checking its file, even while it is absent.
        fs::remove_file(root.join(format!("{number}.hmod"))).unwrap();
        let opened = page.about_opened(id, true).unwrap();
        assert_eq!(opened.verdict, Verdict::Untested);
        assert_eq!(
            opened.offer.unwrap().earlier_release(),
            Some((number, game))
        );
    }
}

#[test]
fn an_open_project_can_offer_each_earlier_release_alongside_its_current_offer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut index = api_only(root, "1.0.0", "same");
    for (number, game) in [("0.9.6", "26.2"), ("0.9.5", "26.1")] {
        let earlier = package_for_game(ID, root, number, uses("fn:give", "same"), "", game);
        index.projects[0]
            .versions
            .extend(earlier.projects.into_iter().next().unwrap().versions);
        // These rows are metadata only. The downloads are deferred to the player's choice.
        fs::remove_file(root.join(format!("{number}.hmod"))).unwrap();
    }
    let page = browser(index, LocalFit::for_registry_test(root, PLAYED, "same"));
    let discovery = page.about(ID, true).unwrap();
    let opened = page.about_opened(ID, true).unwrap();
    assert_eq!(opened.offer, discovery.offer);
    assert_eq!(opened.offer.as_ref().unwrap().0.version, "1.0.0");
    let index = &page.loaded.index;
    let p = &index.projects[0];
    for earlier in &p.versions[1..] {
        let mut row = version_of(index, p, earlier);
        assert!(discovery.earlier_offer(&row).is_none());
        let offer = opened.earlier_offer(&row).unwrap();
        assert_eq!(
            offer.earlier_release(),
            Some((earlier.version.as_str(), earlier.game.as_str()))
        );
        assert_eq!(offer.0.sha256, earlier.file.sha256);
        row.files[0].sha256 = Some("f".repeat(64));
        assert!(opened.earlier_offer(&row).is_none());
    }
}

#[test]
fn an_earlier_native_release_is_checked_before_explicit_install_and_reenable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let home = root.join("profile");
    fs::create_dir_all(&home).unwrap();
    let index = package_for_game(ID, root, "0.9.6", uses("fn:give", "original"), "", "26.1");
    let p = &index.projects[0];
    let install = || {
        install_planned(
            &index,
            &Files::LOCAL,
            p,
            &home,
            Pick {
                exact: Some(&p.versions[0]),
                back: None,
            },
            || Ok(()),
            &|_, _| {},
        )
    };
    on_build(root, "different", || {
        assert!(install().is_err());
        assert!(installed::Installed::load(&home)
            .unwrap()
            .entries
            .is_empty());
    });
    on_build(root, "original", || {
        assert!(
            install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).is_err()
        );
        install().unwrap();
    });
    let path = home
        .join(crate::native_mods::INSTALLED)
        .join(format!("{ID}.hmod"));
    let original = fs::read(&path).unwrap();
    on_build(root, "different-again", || {
        assert!(install().is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
    });
}

#[test]
fn a_verified_gap_becomes_offerable_without_installing_and_the_cache_tracks_file_build_and_sdk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut page = browser(
        native(root, "1.0.0", "match"),
        LocalFit::for_registry_test(root, PLAYED, "match"),
    );
    let initial = page.about(ID, false).unwrap();
    assert!(initial.checking && initial.offer.is_none());
    assert_eq!(initial.verdict, Verdict::Unchecked);
    assert!(page.offer(ID).is_none());
    let checked = page.about(ID, true).unwrap();
    assert_eq!(checked.verdict, Verdict::Fits);
    let offer = checked.offer.unwrap();
    assert!(offer.native());
    assert!(!root.join("horizon-native-mods").exists());
    fs::remove_file(root.join("1.0.0.hmod")).unwrap();
    assert_eq!(page.offer(ID).as_ref(), Some(&offer));
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Fits);
    let original = page.build.replace(LocalFit::for_registry_test(
        &root.join("new"),
        OTHER,
        "match",
    ));
    assert!(page.offer(ID).is_none());
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Unchecked);
    page.build = Some(LocalFit::for_registry_test(
        &root.join("replacement"),
        PLAYED,
        "other",
    ));
    assert!(page.offer(ID).is_none());
    page.build = original;
    assert_eq!(page.offer(ID).as_ref(), Some(&offer));
    page.loaded.index = Arc::new(native(root, "1.0.0", "changed"));
    assert!(page.offer(ID).is_none());
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Incompatible);
    fs::remove_file(root.join("1.0.0.hmod")).unwrap();
    assert_eq!(
        page.about(ID, false).unwrap().verdict,
        Verdict::Incompatible
    );
}

#[test]
fn the_newest_release_that_fits_is_offered_and_rows_distinguish_all_three_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut index = native(root, "2.0.0", "changed");
    let mut old = package(
        root,
        "1.2.0",
        uses(LocalFit::TEST_GAME_CODE, "right"),
        "[[native.mixin]]\nid='m'\ntarget='game::tick'\nkind='HEAD'\nhelper='src/m.rs'\n\
         [dependencies]\nextra={version='^3',optional=true}\n",
    )
    .projects
    .remove(0)
    .versions
    .remove(0);
    old.optional_dependencies = index::inspect(&index::Kind::NativeMod, &root.join("1.2.0.hmod"))
        .unwrap()
        .optional_dependencies;
    let mut revoked = old.clone();
    revoked.version = "3.0.0".into();
    revoked.file.sha256 = "f".repeat(64);
    index.revoked.push(index::Revoked {
        id: ID.into(),
        sha256: Some(revoked.file.sha256.clone()),
        reason: "withdrawn".into(),
        date: "2026-10-10".into(),
    });
    let versions = &mut index.projects[0].versions;
    versions.insert(0, revoked);
    versions.push(old.clone());
    old.api = format!("native-1/{OTHER}/{MIXINS}");
    old.version = "0.9.0".into();
    versions.push(old);
    let page = browser(index, LocalFit::for_registry_test(root, PLAYED, "right"));
    assert!(page.about(ID, false).unwrap().checking);
    let result = page.about(ID, true).unwrap();
    assert_eq!(result.verdict, Verdict::Fits);
    assert_eq!(result.offer.as_ref().unwrap().0.version, "1.2.0");
    assert_eq!(result.dependencies[0].kind, DependencyKind::Optional);
    assert_eq!(result.dependencies[0].id, "extra");
    assert_eq!(result.dependencies[0].version_req.as_deref(), Some("^3"));
    assert_eq!(page.offer(ID), result.offer);
    let said = "Installs 1.2.0, the newest version that fits this game";
    assert!(result.lines.iter().any(|line| line == said));
    let index = &page.loaded.index;
    let p = index.project(ID).unwrap();
    let row = |i| version_of(index, p, &p.versions[i]);
    let report = result.report(&row(1)).unwrap();
    assert_eq!(report.target, "Built for aaaaaaa");
    let details = report.details();
    assert!(details.contains("Fits: aaaaaaa"), "{details}");
    assert!(
        details.contains("Doesn't fit: 1111111 (selected)"),
        "{details}"
    );
    assert!(details.contains("Unchecked: 2222222"), "{details}");
    assert_eq!(result.report(&row(2)).unwrap().verdict, Verdict::Fits);
    assert_eq!(result.report(&row(3)).unwrap().verdict, Verdict::Unchecked);
    assert_eq!(result.report(&row(0)).unwrap().verdict, Verdict::Unchecked);
}

#[test]
fn failed_verification_is_not_a_verdict_and_revocation_overrides_a_cached_fit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut page = browser(
        native(root, "3.1.0", "same"),
        LocalFit::for_registry_test(root, PLAYED, "same"),
    );
    let path = root.join("3.1.0.hmod");
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, vec![0; bytes.len()]).unwrap();
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Unchecked);
    fs::write(&path, bytes).unwrap();
    assert!(page.about(ID, true).unwrap().offer.is_some());
    Arc::make_mut(&mut page.loaded.index).projects[0].key = sample().projects[0].key.clone();
    assert!(page.offer(ID).is_none());
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Unchecked);
    let index = Arc::make_mut(&mut page.loaded.index);
    index.projects[0].key = None;
    index.revoked.push(index::Revoked {
        id: ID.into(),
        sha256: None,
        reason: "withdrawn".into(),
        date: "2026-10-10".into(),
    });
    assert!(page.offer(ID).is_none());
}

#[test]
fn an_exact_pin_needs_no_download_but_an_unverified_source_or_damaged_surface_cannot_fill_a_gap() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut page = browser(
        native(root, "1.5.0", "valid"),
        LocalFit::for_registry_test(root, PLAYED, "valid"),
    );
    page.loaded.files = Files::default();
    assert!(!page.about(ID, false).unwrap().checking);
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Unchecked);
    page.loaded.files = Files::LOCAL;
    fs::write(
        root.join("kept").join(PLAYED).join("surface.json"),
        "invalid",
    )
    .unwrap();
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Unchecked);
    fs::remove_file(root.join("1.5.0.hmod")).unwrap();
    page.build = Some(LocalFit::for_registry_test(root, PIN, "different"));
    let about = page.about(ID, false).unwrap();
    assert!(!about.checking);
    assert!(about.offer.unwrap().native());

    let legacy = package_for_game(ID, root, "1.6.0", None, "", "26.3");
    let p = &legacy.projects[0];
    let v = &p.versions[0];
    let offline = LocalFit::published(root, PIN, "different", None, false);
    assert_eq!(known(p, v, PIN, None, None, None), Verdict::Fits);
    assert_eq!(
        fits(p, v, &offline, || panic!(
            "an exact legacy pin needs no download"
        ))
        .unwrap(),
        Some(Verdict::Fits)
    );
}

#[test]
fn a_missing_broken_or_foreign_uses_table_is_not_a_proven_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let mut page = browser(
        sample(),
        LocalFit::for_registry_test(dir.path(), PLAYED, "same"),
    );
    let foreign = serde_json::json!({"schema":uses::USES_SCHEMA,"made_for":OTHER,"entries":[]});
    for table in [None, Some("bad json".into()), Some(foreign.to_string())] {
        page.loaded.index = Arc::new(native_table(dir.path(), "4.0.0", table));
        let result = page.about(ID, true).unwrap();
        assert_eq!(result.verdict, Verdict::Unchecked);
        assert!(result.offer.is_none() && !result.checking);
        let p = page.loaded.index.project(ID).unwrap();
        let row = version_of(&page.loaded.index, p, &p.versions[0]);
        assert_eq!(result.report(&row).unwrap().verdict, Verdict::Unchecked);
    }
}

/// USTAR + xz: the four build-data files for [`PLAYED`], with game::tick = "right".
pub(in super::super) fn game_data() -> Vec<u8> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    STANDARD.decode("/Td6WFoAAATm1rRGAgAhARYAAAB0L+Wj4Cf/ANpdADMdSf+pYfsTCEx6/NS1x9gg3trWrAmozP+Z0oZ4SABlLQqtlZzW2IaerAbqzAVQJkrrBU6OULx9ySUtpCImUs6qvHZyvbh19TagvZwQHquc8VG9RzqTCVa5cpwuxZ2HZKYUOPXSTZR0JOETgilikKP8UMXqDN632vgBcqQx7XXDYFKdkJe8wAZ26IJ7qjwHIXZ674E65emTi/TBhVDr2Dqi0X9CWmZrC8+x13BcILeSW04KyFDTClmWlX4NmrgNvBm/3BK4FEOy+8uWuDtNqdi/bPALff9kwosAAAAAl+FtlJh38rYAAfYBgFAAAOKfG7yxxGf7AgAAAAAEWVo=").unwrap()
}

#[test]
fn game_code_answers_come_from_the_signed_archive_not_a_same_length_edit() {
    use horizon_platform::mod_package::build_data::{ARCHIVE, FUNCTIONS};
    let archive = game_data();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bundle = |hash: &str| {
        native_table(
            root,
            "4.1.0",
            Some(
                serde_json::json!({
                    "schema":uses::USES_SCHEMA,"made_for":PIN,
                    "entries":[{"id":"game:fn:game::tick","hash":hash}]
                })
                .to_string(),
            ),
        )
    };
    let build = || LocalFit::registry_sdk(root, PLAYED, "same", Some(&archive));
    let mut page = browser(bundle("wrong"), build());
    let retry = build();
    let sdk = root.join("kept").join(PLAYED);
    let extracted = sdk.join("build-data").join(FUNCTIONS);
    let text = fs::read_to_string(&extracted).unwrap();
    fs::write(&extracted, text.replace("right", "wrong")).unwrap();
    let kept = sdk.join(ARCHIVE);
    assert_eq!(fs::read(&kept).unwrap(), archive);
    fs::write(&kept, vec![0; archive.len()]).unwrap();
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Unchecked);
    assert!(page.offer(ID).is_none());
    fs::write(&kept, archive).unwrap();
    page.build = Some(retry);
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Incompatible);
    page.loaded.index = Arc::new(bundle("right"));
    assert!(page.about(ID, true).unwrap().offer.is_some());
}

#[test]
fn palette_caps_ranked_actions_not_raw_matches_and_keeps_removals() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = native(dir.path(), "5.0.0", "palette");
    let template = index.projects.remove(0);
    index.projects = (0..10)
        .map(|i| {
            let mut p = template.clone();
            p.name = format!("HUD {i}");
            p.id = format!("hud_{i}");
            p.downloads = 100 - i;
            if i >= 5 {
                p.versions[0].api = format!("native-1/{PLAYED}/{MIXINS}");
            }
            p
        })
        .collect();
    let page = browser(
        index,
        LocalFit::for_registry_test(dir.path(), PLAYED, "palette"),
    );
    let (found, offers) = page.palette("hud", &["hud_4".to_owned()].into());
    assert_eq!(
        found.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["hud_4", "hud_5", "hud_6", "hud_7"]
    );
    assert!(!offers.contains_key("hud_4"));
    assert!(offers["hud_5"].native());
}

#[test]
fn install_rechecks_the_pin_after_download_before_publishing() {
    use crate::{backend, instances};
    const CHILD: &str = "HORIZON_TEST_REGISTRY_PIN";
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "browser::horizon::fit::tests::install_rechecks_the_pin_after_download_before_publishing",
            ])
            .env(CHILD, root)
            .env("HORIZON_HOME", root.join("game"))
            .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
            .env("HORIZON_LAUNCHER_LOCATION_FILE", root.join("location.json"))
            .env("HORIZON_MOD_INDEX", root.join("registry.json"))
            .status()
            .unwrap()
            .success());
        // Libtest also exits successfully when an exact filter selects no test.
        assert!(root
            .join("game")
            .join(crate::native_mods::INSTALLED)
            .join("coords_hud.hmod")
            .is_file());
        return;
    };
    let needs = "[dependencies]\nhud_library='^0.4'\n";
    let mut index = package(&root, "5.1.0", uses("fn:give", "unused"), needs);
    index.projects.truncate(1);
    let library = |v| package_of("hud_library", &root, v, uses("fn:give", "unused"), "");
    let mut newer = library("0.5.0").projects.remove(0);
    let library = library("0.4.0");
    newer.versions.push(library.projects[0].versions[0].clone());
    index.projects.push(newer);
    index.projects[0].versions[0].dependencies = vec![index::Requirement {
        id: "hud_library".into(),
        version: "^0.4".into(),
        sha256: String::new(),
    }];
    fs::write(
        root.join("registry.json"),
        serde_json::to_vec(&index).unwrap(),
    )
    .unwrap();
    let first = "developer-first";
    let second = "developer-second";
    for (tag, revision) in [(first, PIN), (second, OTHER)] {
        let dir = backend::version_dir(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(backend::COMPLETE), "").unwrap();
        fs::write(
            dir.join("developer.json"),
            serde_json::json!({"revision":revision}).to_string(),
        )
        .unwrap();
    }
    let id = instances::selected().id;
    let select = |tag: &str| instances::pin_installed_version(&id, Some(tag)).unwrap();
    let instance = select(first);
    let offer = Browser::new(Some(&instance)).unwrap().offer(ID).unwrap();
    let home = &instance.home;
    let never = |old: &installed::Entry, number: &str| Some(only_older(old, number));
    let error = install(&offer, home, &never, &|_, _| {
        select(second);
    })
    .unwrap_err();
    assert!(error.contains("game build changed"), "{error}");
    assert_eq!(instances::selected().version.as_deref(), Some(second));
    assert!(installed::Installed::load(home).unwrap().entries.is_empty());
    assert!(!home
        .join(crate::native_mods::INSTALLED)
        .join("coords_hud.hmod")
        .exists());
    select(first);
    let installed = install(&offer, home, &|_, _| None, &|_, _| {}).unwrap();
    // With the library it needs, before it.
    let names: Vec<_> = installed.iter().map(|e| e.project.as_str()).collect();
    assert_eq!(names, ["hud_library", ID]);
    assert!(installed.iter().all(|e| home.join(&e.file).is_file()));
    // A newer library than it takes is never replaced for it: only for the library itself can the
    // player go back.
    let newest = project_of(&index, &index.projects[1]).unwrap();
    installed::install(&Registry, &newest, true, home, &|_, _| {}).unwrap();
    let error = install(&offer, home, &|_, _| None, &|_, _| {}).unwrap_err();
    assert!(error.contains("0.5.0") && error.contains("^0.4"), "{error}");
    let entries = installed::Installed::load(home).unwrap().entries;
    let library = entries.iter().find(|e| e.project == "hud_library");
    assert_eq!(library.unwrap().version, "0.5.0");
    assert_eq!(instances::selected().version.as_deref(), Some(first));
}

#[test]
fn a_carried_wasm_release_needs_its_file_before_we_can_say_it_fits() {
    let mut index = sample();
    let p = &mut index.projects[0];
    let v = &mut p.versions[0];
    v.game = "26.1".into();
    v.wasm = Some(index::Wasm {
        sdk: Some(PLAYED.into()),
        ..Default::default()
    });
    let verdict = known(
        p,
        &p.versions[0],
        PLAYED,
        None,
        Some(manifest::API),
        Some(GAME),
    );
    assert_eq!(verdict, Verdict::Untested);
    assert!(verdict.installs());
}

#[test]
fn a_content_mod_needs_the_selected_builds_api_not_a_package_or_a_registry_build_listing() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = sample();
    let p = &mut index.projects[0];
    p.versions[0].file.url = "file:///not-downloaded.hmod".into();
    for (number, wasm) in [
        ("0.0.2", None),
        (
            "0.0.1",
            Some(index::Wasm {
                sdk: Some(PLAYED.into()),
                ..Default::default()
            }),
        ),
    ] {
        let mut earlier = p.versions[0].clone();
        earlier.version = number.into();
        earlier.game = "26.2".into();
        earlier.wasm = wasm;
        p.versions.push(earlier);
    }
    let mut page = browser(
        index,
        LocalFit::for_registry_test(dir.path(), PLAYED, "same"),
    );
    let result = page.about(ID, true).unwrap();
    assert_eq!(result.verdict, Verdict::Fits);
    assert!(!result.offer.unwrap().native());
    assert!(result
        .lines
        .iter()
        .any(|line| line == "Built for content API 0.2"));
    let p = &page.loaded.index.projects[0];
    let opened = page.about_opened(ID, true).unwrap();
    for earlier in &p.versions[1..] {
        let row = version_of(&page.loaded.index, p, earlier);
        let offer = opened.earlier_offer(&row).expect("earlier release");
        assert_eq!(
            Offer::for_earlier(p, earlier, page.build.as_ref().unwrap()).as_ref(),
            Some(offer)
        );
    }
    page.build.as_mut().unwrap().content_api = Some("0.1".into());
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Incompatible);
    assert!(page.offer(ID).is_none());
    let opened = page.about_opened(ID, true).unwrap();
    assert!(opened.offer.is_none());
    for earlier in &p.versions[1..] {
        let row = version_of(&page.loaded.index, p, earlier);
        assert_eq!(opened.report(&row).unwrap().verdict, Verdict::Incompatible);
        assert!(opened.earlier_offer(&row).is_none());
        // The same check at publication refuses a formerly matching offer, even
        // when the selected commit and the archive's index entry are unchanged.
        assert!(Offer::for_earlier(p, earlier, page.build.as_ref().unwrap()).is_none());
    }
    page.build.as_mut().unwrap().content_api = None;
    let opened = page.about_opened(ID, true).unwrap();
    for earlier in &p.versions[1..] {
        let row = version_of(&page.loaded.index, p, earlier);
        assert_eq!(opened.report(&row).unwrap().verdict, Verdict::Unchecked);
        assert!(opened.earlier_offer(&row).is_none());
        assert!(Offer::for_earlier(p, earlier, page.build.as_ref().unwrap()).is_none());
    }
    page.build = None;
    assert_eq!(page.about(ID, true).unwrap().verdict, Verdict::Unchecked);
}

/// `versions` as releases of one native mod, newest first.
fn releases(dir: &Path, versions: &[(&str, &str)]) -> Index {
    let mut index = native(dir, versions[0].0, versions[0].1);
    index.projects.truncate(1);
    for (version, hash) in &versions[1..] {
        let mut older = native(dir, version, hash).projects.remove(0);
        index.projects[0].versions.push(older.versions.remove(0));
    }
    index
}

#[test]
fn a_mod_only_its_compile_can_judge_is_offered_until_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let build = || LocalFit::for_registry_test(root, PLAYED, "now");
    let offered = |page: &Browser| {
        let about = page.about(ID, true).unwrap();
        (about.verdict, about.offer.map(|offer| offer.0.version))
    };
    // What it uses changed, or its package doesn't say what it uses.
    for (version, table) in [
        ("9.1.0", uses("fn:give", "before")),
        ("9.0.0", None),
        ("9.0.1", Some("bad json".into())),
    ] {
        let mut page = browser(package(root, version, table, ""), build());
        assert_eq!(offered(&page), (Verdict::Untested, Some(version.into())));
        // The game was built with it once, without success.
        let tried = page.build.as_mut().unwrap();
        tried.not_built = vec![(ID.into(), version.into())];
        assert_eq!(offered(&page), (Verdict::Incompatible, None));
        // That says nothing about another version.
        page.build.as_mut().unwrap().not_built = vec![(ID.into(), "8.9.0".into())];
        assert_eq!(offered(&page).0, Verdict::Untested);
    }
    // An older version that is known to fit comes first, then the newest that may.
    let with = |versions: &[(&str, &str)]| {
        let mut index = api_only(root, versions[0].0, versions[0].1);
        for (version, hash) in &versions[1..] {
            let mut older = api_only(root, version, hash).projects.remove(0);
            index.projects[0].versions.push(older.versions.remove(0));
        }
        browser(index, build())
    };
    let page = with(&[("9.4.0", "before"), ("9.3.0", "now")]);
    assert_eq!(offered(&page), (Verdict::Fits, Some("9.3.0".into())));
    let mut page = with(&[("9.6.0", "before"), ("9.5.0", "before")]);
    assert_eq!(offered(&page), (Verdict::Untested, Some("9.6.0".into())));
    page.build.as_mut().unwrap().not_built = vec![(ID.into(), "9.6.0".into())];
    assert_eq!(offered(&page), (Verdict::Untested, Some("9.5.0".into())));
}

#[test]
fn an_update_never_promises_an_untested_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let index = api_only(dir.path(), "7.0.0", "gone");
    let home = dir.path().join("profile");
    let installed = installed::Installed::load(&home).unwrap();
    let mut planner = InstallPlanner::new(&index, &home, &installed);
    let folder = tempfile::tempdir().unwrap();
    planner.downloads = Some(Downloads {
        files: &Files::LOCAL,
        folder: folder.path(),
        progress: &|_, _| {},
        paths: HashMap::new(),
        unanswered: Default::default(),
    });
    let p = &index.projects[0];
    on_build(dir.path(), "here", || {
        assert!(planner.choose(p, None, false).unwrap().is_some());
        planner.only_compared = true;
        assert!(planner.choose(p, None, false).is_err());
        let installed = &p.versions[0];
        assert!(planner
            .choose_native(p, &[installed], Some(installed))
            .is_err());
    });
}

#[test]
fn an_update_can_keep_an_enabled_trial_dependency_by_version() {
    keep_trial_dependency(false);
}

#[test]
fn an_update_can_keep_an_enabled_trial_dependency_by_checksum() {
    keep_trial_dependency(true);
}

fn keep_trial_dependency(pinned: bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut index = api_only(dir.path(), "7.0.0", "gone");
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let item = project_of(&index, &index.projects[0]).unwrap();
    let v = &index.projects[0].versions[0];
    let mut app = index.projects[0].clone();
    app.id = "app".into();
    app.versions[0].dependencies = vec![index::Requirement {
        id: ID.into(),
        version: if pinned {
            v.version.clone()
        } else {
            "^7".into()
        },
        sha256: if pinned {
            v.file.sha256.clone()
        } else {
            String::new()
        },
    }];
    index.projects.push(app);
    on_build(dir.path(), "here", || {
        install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap();
        let installed = installed::Installed::load(&home).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let update = || {
            let mut planner = InstallPlanner::new(&index, &home, &installed);
            planner.only_compared = true;
            planner.downloads = Some(Downloads {
                files: &Files::LOCAL,
                folder: folder.path(),
                progress: &|_, _| {},
                paths: HashMap::new(),
                unanswered: Default::default(),
            });
            let app = index.projects.last().unwrap();
            planner.add(app, &app.versions[0], false, 0)?;
            Ok::<_, String>(
                planner
                    .steps
                    .into_iter()
                    .map(|s| s.project.id.clone())
                    .collect::<Vec<_>>(),
            )
        };
        java::set_enabled(&home, ID, true).unwrap();
        assert_eq!(update().unwrap(), ["app"]);
        java::set_enabled(&home, ID, false).unwrap();
        assert!(update().is_err());
    });
}

#[test]
fn an_untested_mod_installs_and_stays_until_a_newer_or_a_fitting_version_comes() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = api_only(dir.path(), "7.3.0", "gone");
    let mut older = api_only(dir.path(), "7.2.0", "gone").projects.remove(0);
    index.projects[0].versions.push(older.versions.remove(0));
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let item = project_of(&index, &index.projects[0]).unwrap();
    let entry = || installed::Installed::load(&home).unwrap().entries.remove(0);
    on_build(dir.path(), "here", || {
        let done = install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap();
        assert_eq!(done[0].version, "7.3.0");
        let offer = update_from(&index, &Files::LOCAL, &home, &entry()).unwrap();
        assert!(offer.is_none(), "it runs as far as anyone knows");
        // Needed by another mod, it is kept too, though an older version is known to fit.
        let mut both = index.clone();
        let mut fits = api_only(dir.path(), "7.1.0", "here").projects.remove(0);
        both.projects[0].versions.push(fits.versions.remove(0));
        let installed = installed::Installed::load(&home).unwrap();
        let mut planner = InstallPlanner::new(&both, &home, &installed);
        let folder = tempfile::tempdir().unwrap();
        planner.downloads = Some(Downloads {
            files: &Files::LOCAL,
            folder: folder.path(),
            progress: &|_, _| {},
            paths: HashMap::new(),
            unanswered: Default::default(),
        });
        let p = &both.projects[0];
        let kept = planner.choose(p, None, true).unwrap();
        assert_eq!(kept.unwrap().version, "7.3.0");
        let new = planner.choose(p, None, false).unwrap();
        assert_eq!(new.unwrap().version, "7.1.0");
        // The next version is known to fit.
        let mut newer = index.clone();
        let mut next = api_only(dir.path(), "7.4.0", "here").projects.remove(0);
        newer.projects[0]
            .versions
            .insert(0, next.versions.remove(0));
        let offer = update_from(&newer, &Files::LOCAL, &home, &entry()).unwrap();
        assert_eq!(offer.unwrap().number, "7.4.0");
    });
}

/// Runs `run` as an operation on a game of build [`PLAYED`] whose API is `hash`.
pub(in super::super) fn on_build(dir: &Path, hash: &str, run: impl FnOnce()) {
    crate::game_shader_api::tests::with_game(&[], || {
        let target = crate::game_shader_api::wasm_target().unwrap();
        target.plays_native(LocalFit::for_registry_test(&dir.join(hash), PLAYED, hash));
        run()
    });
}

#[test]
fn installing_and_updating_take_the_newest_release_that_fits_the_game() {
    let dir = tempfile::tempdir().unwrap();
    let mods = |name: &str| {
        let folder = dir.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        folder
    };
    let index = releases(
        &mods("files"),
        &[("6.3.0", "new"), ("6.2.0", "old"), ("6.1.0", "old")],
    );
    let home = mods("profile");
    let item = project_of(&index, &index.projects[0]).unwrap();
    let install = || install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {});
    let entry = || installed::Installed::load(&home).unwrap().entries.remove(0);
    let offer = || update_from(&index, &Files::LOCAL, &home, &entry()).map(|v| v.map(|v| v.number));
    on_build(dir.path(), "neither", || {
        let error = install().unwrap_err();
        assert!(error.starts_with("No version of "), "{error}");
        assert!(installed::Installed::load(&home)
            .unwrap()
            .entries
            .is_empty());
    });
    on_build(dir.path(), "old", || {
        assert_eq!(install().unwrap()[0].version, "6.2.0");
        // The newest doesn't fit and the installed one does: nothing to offer.
        assert_eq!(offer().unwrap(), None);
    });
    // What the search leaves out is what was shown not to fit.
    let mut query = Query::new("", Kind::Mod);
    query.plays = Some(crate::native_fit::Plays {
        revision: PLAYED.into(),
    });
    let listed = |query: &Query| !search(&index, query).is_empty();
    on_build(dir.path(), "neither", || assert!(!listed(&query)));
    on_build(dir.path(), "old", || assert!(listed(&query)));
    // The game moved on: the newest fits it now.
    on_build(dir.path(), "new", || {
        assert_eq!(offer().unwrap().as_deref(), Some("6.3.0"));
        assert_eq!(install().unwrap()[0].version, "6.3.0");
        assert_eq!(offer().unwrap(), None);
    });
    // And back: the installed one doesn't fit any more, an older one does. It is on offer, but
    // an update never goes back to it: only an install the player asked for does.
    on_build(dir.path(), "old", || {
        assert_eq!(offer().unwrap().as_deref(), Some("6.2.0"));
        assert!(goes_back(&entry(), "6.2.0") && !goes_back(&entry(), "6.4.0"));
        let p = &index.projects[0];
        let forward = |refusal: Refusal<'_>| {
            let files = &Files::LOCAL;
            let pick = Pick {
                exact: None,
                back: Some(refusal),
            };
            install_planned(&index, files, p, &home, pick, || Ok(()), &|_, _| {})
        };
        let error = forward(&|old, number| Some(only_older(old, number))).unwrap_err();
        assert!(error.contains("6.2.0 does, but it is older"), "{error}");
        // The command line says how to ask for it.
        let command = go_back_command(&p.id, Some("Sky"));
        let ask =
            |old: &installed::Entry, number: &str| Some(asks_to_go_back(old, number, &command));
        let error = forward(&ask).unwrap_err();
        let asked = format!(
            "mods install {} --source horizon --go-back --instance \"Sky\"",
            p.id
        );
        assert!(
            error.contains("6.3.0") && error.contains("6.2.0"),
            "{error}"
        );
        assert!(error.ends_with(&asked), "{error}");
        assert_eq!(entry().version, "6.3.0");
        assert_eq!(install().unwrap()[0].version, "6.2.0");
    });
    on_build(dir.path(), "neither", || assert!(offer().is_err()));
}

#[test]
fn an_earlier_native_release_does_not_reuse_an_earlier_operation_answer() {
    let dir = tempfile::tempdir().unwrap();
    let here = dir.path();
    let mut index = package_for_game(
        ID,
        here,
        "8.1.0",
        uses("hook:player_logged_in", "test-hook"),
        "",
        "26.1",
    );
    let fallback = api_only(here, "8.0.0", "here").projects.remove(0);
    index.projects[0].versions.extend(fallback.versions);
    let home = here.join("profile");
    fs::create_dir_all(&home).unwrap();
    let item = project_of(&index, &index.projects[0]).unwrap();

    on_build(here, "here", || {
        let installed = install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap();
        assert_eq!(installed[0].version, "8.0.0");
        let entry = &installed[0];
        assert!(update_from(&index, &Files::LOCAL, &home, entry)
            .unwrap()
            .is_none());

        // A previously cached answer cannot authorize the exact choice when its historical
        // evidence is unavailable to this operation.
        let target = crate::game_shader_api::wasm_target().unwrap();
        let build = target.native().unwrap();
        let p = &index.projects[0];
        let v = &p.versions[0];
        let sdk = build.sdk_id();
        let key = Key::new(p, v, &build.commit, sdk.as_deref());
        assert_eq!(check(&key, || Some(Verdict::Fits)), Some(Verdict::Fits));
        assert_eq!(
            known(p, v, &build.commit, sdk.as_deref(), None, Some(GAME)),
            Verdict::Unchecked
        );
        assert_eq!(
            fits(p, v, build, || Ok(here.join("8.1.0.hmod"))).unwrap(),
            Some(Verdict::Unchecked)
        );
        let selected = install_planned(
            &index,
            &Files::LOCAL,
            p,
            &home,
            Pick {
                exact: Some(v),
                back: None,
            },
            || Ok(()),
            &|_, _| {},
        );
        assert!(selected.is_err());
        let current = installed::Installed::load(&home).unwrap().entries.remove(0);
        assert_eq!(current.version, "8.0.0");
    });
}

#[test]
fn a_launcher_legacy_pair_does_not_reuse_a_native_verdict_for_a_later_minecraft() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let index = package_for_game(
        ID,
        root,
        "8.1.0",
        uses("hook:player_logged_in", "test-hook"),
        "",
        "26.3",
    );
    let build =
        LocalFit::published_for_game(&root.join("target"), PLAYED, "same", None, true, "27.1");
    let p = &index.projects[0];
    let v = &p.versions[0];
    let sdk = build.sdk_id();
    let key = Key::new(p, v, &build.commit, sdk.as_deref());
    assert_eq!(check(&key, || Some(Verdict::Fits)), Some(Verdict::Fits));
    assert_eq!(
        known(p, v, &build.commit, sdk.as_deref(), None, Some("27.1")),
        Verdict::Unchecked
    );
    assert_eq!(
        fits(p, v, &build, || Ok(root.join("8.1.0.hmod"))).unwrap(),
        Some(Verdict::Unchecked)
    );
}

#[test]
fn a_damaged_download_or_an_unknown_build_never_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let index = releases(dir.path(), &[("7.1.0", "gone"), ("7.0.0", "here")]);
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let item = project_of(&index, &index.projects[0]).unwrap();
    let install = || install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {});
    let newest = dir.path().join("7.1.0.hmod");
    let bytes = fs::read(&newest).unwrap();
    fs::write(&newest, vec![0; bytes.len()]).unwrap();
    on_build(dir.path(), "here", || {
        assert!(install().is_err());
        assert!(installed::Installed::load(&home)
            .unwrap()
            .entries
            .is_empty());
    });
    fs::write(&newest, bytes).unwrap();
    // No SDK to compare with: nothing is installed unchecked, as the Mods page offers nothing.
    crate::game_shader_api::tests::with_game(&[], || {
        let error = install().unwrap_err();
        assert!(error.starts_with("Couldn't check whether"), "{error}");
        assert!(installed::Installed::load(&home)
            .unwrap()
            .entries
            .is_empty());
        // A version the player names is still theirs to install.
        let p = &index.projects[0];
        install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
    });
}

#[test]
fn an_unreadable_or_unknown_release_is_neither_a_misfit_nor_a_reason_to_go_back() {
    let dir = tempfile::tempdir().unwrap();
    // The newest can't be read, and an older one is made for this very build.
    let mut index = releases(dir.path(), &[("3.1.0", "gone"), ("3.0.0", "gone")]);
    index.projects[0].versions[1].api = format!("native-1/{PLAYED}/{MIXINS}");
    fs::write(dir.path().join("3.1.0.hmod"), "damaged").unwrap();
    let build = || LocalFit::for_registry_test(dir.path(), PLAYED, "here");
    let about = browser(index, build()).about(ID, true).unwrap();
    assert!(about.offer.is_none() && about.verdict == Verdict::Unchecked);
    // The newest doesn't fit, and an older one doesn't say.
    let mut index = releases(dir.path(), &[("2.1.0", "gone")]);
    let silent = native_table(dir.path(), "2.0.0", None).projects.remove(0);
    index.projects[0]
        .versions
        .extend(silent.versions.into_iter().take(1));
    let about = browser(index, build()).about(ID, true).unwrap();
    assert_eq!(about.verdict, Verdict::Unchecked);
    // Neither does: the page says so, and what to do.
    let index = releases(dir.path(), &[("1.1.0", "gone"), ("1.0.0", "gone")]);
    let about = browser(index, build()).about(ID, true).unwrap();
    assert_eq!(about.verdict, Verdict::Incompatible);
    let said = about.lines.last().unwrap();
    assert!(said.starts_with("No version of "), "{said}");
}

#[test]
fn a_native_mod_changed_by_hand_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let index = releases(dir.path(), &[("5.1.0", "same"), ("5.0.0", "same")]);
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let p = &index.projects[0];
    let item = project_of(&index, p).unwrap();
    on_build(dir.path(), "same", || {
        let old =
            install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
        let file = home.join(&old.file);
        // The player's own build of the same mod.
        let theirs = dir.path().join("theirs");
        fs::create_dir_all(&theirs).unwrap();
        native(&theirs, "5.0.5", "same");
        fs::copy(theirs.join("5.0.5.hmod"), &file).unwrap();
        let before = fs::read(&file).unwrap();
        assert_eq!(
            update_from(&index, &Files::LOCAL, &home, &old)
                .unwrap()
                .map(|v| v.number),
            None
        );
        let error = install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap_err();
        assert!(error.contains("changed by hand"), "{error}");
        assert_eq!(fs::read(&file).unwrap(), before);
    });
}

#[test]
fn a_release_past_the_bound_leaves_the_answer_open() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..=MOST_COMPARED)
        .rev()
        .map(|n| format!("4.{n}.0"))
        .collect();
    let mut list: Vec<_> = names.iter().map(|name| (name.as_str(), "gone")).collect();
    list.last_mut().unwrap().1 = "here";
    let index = releases(dir.path(), &list);
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let item = project_of(&index, &index.projects[0]).unwrap();
    let mut query = Query::new("", Kind::Mod);
    query.plays = Some(crate::native_fit::Plays {
        revision: PLAYED.into(),
    });
    on_build(dir.path(), "here", || {
        let error = install_from(&index, &Files::LOCAL, &item, &home, &|_, _| {}).unwrap_err();
        assert!(error.contains("Older ones weren't checked"), "{error}");
        assert!(!search(&index, &query).is_empty());
    });
    let page = browser(
        index,
        LocalFit::for_registry_test(dir.path(), PLAYED, "here"),
    );
    let about = page.about(ID, true).unwrap();
    assert_eq!(about.verdict, Verdict::Unchecked);
}

#[test]
fn an_older_release_made_for_the_game_is_found_without_comparing_all_between() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..20).rev().map(|n| format!("8.{n}.0")).collect();
    let list: Vec<_> = names.iter().map(|name| (name.as_str(), "gone")).collect();
    let mut index = releases(dir.path(), &list);
    let versions = &mut index.projects[0].versions;
    versions[19].api = format!("native-1/{PLAYED}/{MIXINS}");
    // Never read: an exact pin needs no file, and the others are past the bound.
    for v in &versions[MOST_COMPARED..] {
        fs::remove_file(dir.path().join(format!("{}.hmod", v.version))).unwrap();
    }
    let page = browser(index, LocalFit::for_registry_test(dir.path(), PLAYED, "x"));
    let about = page.about(ID, true).unwrap();
    assert_eq!(about.offer.unwrap().0.version, "8.0.0");
}

#[test]
fn a_build_never_compared_with_fetches_its_sdk_once_asked() {
    let dir = tempfile::tempdir().unwrap();
    // The SDK is kept in the launcher's own folder: another process, with its own.
    const CHILD: &str = "HORIZON_TEST_REGISTRY_SDK";
    if std::env::var_os(CHILD).is_none() {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "browser::horizon::fit::tests::a_build_never_compared_with_fetches_its_sdk_once_asked",
            ])
            .env(CHILD, "1")
            .env("HORIZON_HOME", dir.path().join("game"))
            .env("HORIZON_LAUNCHER_HOME", dir.path().join("launcher"))
            .env("HORIZON_LAUNCHER_LOCATION_FILE", dir.path().join("location.json"))
            .status()
            .unwrap()
            .success());
        return;
    }
    let page = browser(
        native(dir.path(), "9.0.0", "same"),
        LocalFit::published(dir.path(), PLAYED, "same", None, false),
    );
    let before = page.about(ID, false).unwrap();
    assert!(before.checking && before.offer.is_none());
    page.prepare();
    fs::remove_dir_all(dir.path().join("server")).unwrap();
    page.prepare();
    assert!(page.about(ID, true).unwrap().offer.is_some());
}

#[test]
fn cached_registry_labels_follow_the_launchers_language() {
    use crate::i18n::{set, Language};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // The launcher's language belongs to the whole process.
    const CHILD: &str = "HORIZON_TEST_REGISTRY_LANGUAGE";
    if std::env::var_os(CHILD).is_none() {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "browser::horizon::fit::tests::cached_registry_labels_follow_the_launchers_language",
            ])
            .env(CHILD, "1")
            .env("HORIZON_HOME", root.join("game"))
            .env("HORIZON_LAUNCHER_HOME", root.join("launcher"))
            .env("HORIZON_LAUNCHER_LOCATION_FILE", root.join("location.json"))
            .status()
            .unwrap()
            .success());
        return;
    }

    let page = browser(
        releases(root, &[("2.0.0", "changed"), ("1.1.0", "same")]),
        LocalFit::for_registry_test(root, PLAYED, "same"),
    );
    let index = &page.loaded.index;
    let p = index.project(ID).unwrap();
    let project = project_of(index, p).unwrap();
    let version = version_of(index, p, &p.versions[1]);
    let mut about = page.about(ID, true).unwrap();
    let original = about.report(&version).unwrap().clone();
    let offer = about.offer.clone().unwrap();
    assert_eq!(offer.0.version, "1.1.0");
    fs::remove_file(root.join("1.1.0.hmod")).unwrap();
    fs::remove_file(root.join("2.0.0.hmod")).unwrap();

    for language in [Language::Chinese, Language::French, Language::English] {
        set(language);
        about.refresh_language();
        let target = trf("Built for {build}", &[("build", "aaaaaaa")]);
        if language != Language::English {
            assert_ne!(target, original.target);
        }
        let report = about.report(&version).unwrap();
        assert_eq!(project.built_for().unwrap(), target);
        assert_eq!(report.target, target);
        assert!(report
            .details()
            .contains(&trf("{build} (selected)", &[("build", "1111111")])));
        assert!(about.lines.iter().any(|line| line == tr("Made by Horizon")));
        assert!(about.lines.contains(&target));
        assert!(about.lines.contains(&trf(
            "Installs {version}, the newest version that fits this game",
            &[("version", "1.1.0")],
        )));
        assert_eq!(about.offer.as_ref(), Some(&offer));
    }
}
