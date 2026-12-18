use super::*;
use serde_json::{json, Value};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA2: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn link(text: &str) -> Link {
    parse(text).unwrap()
}

#[test]
fn links_name_a_repository_release_ref_or_commit() {
    let plain = link("https://github.com/acme/zoom");
    assert_eq!(
        (plain.owner.as_str(), plain.repo.as_str(), plain.target),
        ("acme", "zoom", Target::Latest)
    );
    assert_eq!(link("https://github.com/acme/zoom.git/").repo, "zoom");
    assert_eq!(
        link("https://github.com/acme/zoom/releases").target,
        Target::Latest
    );
    assert_eq!(
        link("https://github.com/acme/zoom/releases/tag/v1.2.0").target,
        Target::Tag("v1.2.0".into())
    );
    // A branch name keeps its slashes.
    assert_eq!(
        link("https://github.com/acme/zoom/tree/feature/x?tab=1").target,
        Target::Ref("feature/x".into())
    );
    assert_eq!(
        link("https://github.com/acme/zoom/commit/ABCDEF1").target,
        Target::Commit("abcdef1".into())
    );
}

#[test]
fn links_that_are_not_github_repositories_are_refused() {
    for bad in [
        "",
        "acme/zoom",
        "http://github.com/acme/zoom",
        "https://gitlab.com/acme/zoom",
        "https://github.com/acme",
        "https://github.com/acme/zoom/issues/3",
        "https://github.com/acme/zoom/commit/not-hex",
        "https://github.com/acme/zoom/tree/a..b",
        "https://github.com/../zoom",
        "https://github.com/acme/zo om",
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

/// A recorded API: the JSON each path answers, 404 for the rest.
fn recorded(answers: Vec<(&'static str, Value)>) -> impl Fn(&str) -> Result<Option<Value>, String> {
    move |path| {
        Ok(answers
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, v)| v.clone()))
    }
}

fn release(tag: &str, assets: Value) -> Value {
    json!({ "tag_name": tag, "assets": assets })
}

fn asset(name: &str, digest: Option<&str>) -> Value {
    json!({
        "name": name,
        "browser_download_url": format!("https://github.com/acme/zoom/releases/download/v1/{name}"),
        "digest": digest,
    })
}

#[test]
fn a_repository_resolves_to_its_latest_releases_hmod_and_commit() {
    let digest = format!("sha256:{}", "AB".repeat(32));
    let api = recorded(vec![
        (
            "repos/acme/zoom/releases/latest",
            release(
                "v1",
                json!([asset("zoom.zip", None), asset("zoom-1.hmod", Some(&digest))]),
            ),
        ),
        ("repos/acme/zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/acme/zoom"), &api).unwrap();
    assert_eq!(
        (found.tag.as_deref(), found.commit.as_str()),
        (Some("v1"), SHA)
    );
    let file = found.asset.unwrap();
    assert_eq!(file.name, "zoom-1.hmod");
    assert_eq!(file.sha256, Some("ab".repeat(32)));
}

#[test]
fn a_release_with_no_hmod_falls_back_to_its_commit() {
    let api = recorded(vec![
        (
            "repos/acme/zoom/releases/latest",
            release("v1", json!([asset("zoom.zip", None)])),
        ),
        ("repos/acme/zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/acme/zoom"), &api).unwrap();
    assert_eq!(found.asset, None);
    assert_eq!(found.commit, SHA);
}

#[test]
fn an_asset_from_another_host_is_ignored() {
    let evil = json!({ "name": "x.hmod", "browser_download_url": "https://evil.example/x.hmod" });
    let api = recorded(vec![
        (
            "repos/acme/zoom/releases/latest",
            release("v1", json!([evil])),
        ),
        ("repos/acme/zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    assert_eq!(
        resolve(&link("https://github.com/acme/zoom"), &api)
            .unwrap()
            .asset,
        None
    );
}

/// GitHub answers a link whatever its letter case, and spells a release's files its own way
/// (#18167).
#[test]
fn a_link_in_another_letter_case_still_takes_the_releases_hmod() {
    let other = json!({
        "name": "other.hmod",
        "browser_download_url": "https://github.com/acme/zoom-fork/releases/download/v1/other.hmod",
    });
    let api = recorded(vec![
        (
            "repos/Acme/Zoom/releases/latest",
            release("v1", json!([other, asset("zoom-1.hmod", None)])),
        ),
        ("repos/Acme/Zoom/commits/v1", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/Acme/Zoom"), &api).unwrap();
    assert_eq!(found.tag.as_deref(), Some("v1"));
    // Another repository's file is still not this one's.
    assert_eq!(
        found.asset.map(|file| file.name).as_deref(),
        Some("zoom-1.hmod")
    );
}

#[test]
fn no_release_resolves_the_default_branch_to_a_commit() {
    let api = recorded(vec![
        ("repos/acme/zoom", json!({ "default_branch": "dev/main" })),
        ("repos/acme/zoom/commits/dev/main", json!({ "sha": SHA })),
    ]);
    let found = resolve(&link("https://github.com/acme/zoom"), &api).unwrap();
    assert_eq!(
        (&found.tag, &found.asset, found.commit.as_str()),
        (&None, &None, SHA)
    );
    assert_eq!(found.label(), "acme/zoom @ 0123456");
    assert_eq!(
        found.source_url(),
        format!("https://github.com/acme/zoom/tree/{SHA}")
    );
}

#[test]
fn refs_and_short_commits_become_full_commits_and_unknown_ones_say_so() {
    let api = recorded(vec![
        ("repos/acme/zoom/commits/feature/x", json!({ "sha": SHA })),
        ("repos/acme/zoom/commits/abcdef1", json!({ "sha": SHA2 })),
        ("repos/acme/zoom/releases/tags/v9", Value::Null),
    ]);
    let commit = |url: &str| resolve(&link(url), &api).map(|r| r.commit);
    assert_eq!(
        commit("https://github.com/acme/zoom/tree/feature/x"),
        Ok(SHA.into())
    );
    assert_eq!(
        commit("https://github.com/acme/zoom/commit/abcdef1"),
        Ok(SHA2.into())
    );
    let err = commit("https://github.com/acme/zoom/tree/gone").unwrap_err();
    assert!(err.contains("no commit, tag or branch gone"), "{err}");
    // A tag with no release is a commit.
    assert!(commit("https://github.com/acme/zoom/releases/tag/v9").is_err());
}

#[test]
fn a_rate_limit_is_said_plainly() {
    let limited = |_: &str| Err(RATE_LIMIT.to_string());
    let err = resolve(&link("https://github.com/acme/zoom"), &limited).unwrap_err();
    assert!(
        err.contains("rate limit") && err.contains("Try again"),
        "{err}"
    );
}

fn tree(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gh-mods-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn project(root: &Path, id: &str, horizon: &str) {
    write(
        &root.join("horizon-mod.toml"),
        &format!(
            "id='{id}'\nname='{id}'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{horizon}'\nmixins='{SHA2}'\n"
        ),
    );
    write(
        &root.join("Cargo.toml"),
        "[package]\nname='cargo-name'\nversion='9.0.0'\n",
    );
    write(&root.join("src/lib.rs"), "pub fn hooks() {}");
}

#[test]
fn mod_folders_are_found_wherever_they_are_and_not_searched_inside() {
    let root = tree("find");
    project(&root.join("zoom"), "zoom", SHA);
    project(&root.join("keys"), "keys", SHA);
    project(&root.join("target/debug"), "built", SHA);
    project(&root.join(".git/x"), "hidden", SHA);
    // Stop at the mod root, not arbitrary nested crates inside its source.
    write(
        &root.join("zoom/src/nested/horizon-mod.toml"),
        "not a package",
    );
    let ids: Vec<String> = find_mods(&root)
        .unwrap()
        .into_iter()
        .map(|b| b.manifest.id)
        .collect();
    assert_eq!(ids, ["keys", "zoom"]);
    assert!(find_mods(&tree("empty")).unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_mod_folder_packs_into_a_bundle_the_registry_checks_accept() {
    let root = tree("pack");
    project(&root, "zoom", SHA);
    write(&root.join("src/zoom.rs"), "pub fn f() {}");
    write(&root.join("data/zoom/a.json"), "{}");
    write(&root.join("README.md"), "# Zoom");
    write(&root.join("data/zoom/table.bin"), "t");
    write(&root.join("LICENSE"), "MIT");
    write(&root.join("logo.png"), "not shipped");
    let bundle = &find_mods(&root).unwrap()[0];
    let bytes = pack(bundle).unwrap();
    assert_eq!(bytes, pack(bundle).unwrap(), "the same files pack the same");
    let packed = checked(&bytes, &tree("pack-output")).unwrap();
    assert_eq!(
        (packed.id.as_str(), packed.version.as_str()),
        ("zoom", "0.1.0")
    );
    assert_eq!(packed.sha256, sha256(&bytes));
    let read = horizon_platform::mod_package::index::native::Bundle::read(&packed.file).unwrap();
    for shipped in [
        "src/zoom.rs",
        "data/zoom/a.json",
        "README.md",
        "data/zoom/table.bin",
        "LICENSE",
    ] {
        assert!(read.files.contains_key(shipped), "{shipped}");
    }
    assert!(!read.files.keys().any(|n| n.contains("logo")));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_mod_with_no_exact_horizon_commit_is_refused_at_read_boundary() {
    let root = tree("unpinned");
    project(&root, "zoom", "main");
    let err = find_mods(&root).unwrap_err();
    assert!(err.contains("exact revisions"), "{err}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_flat_hmod_keeps_its_pins_and_ships_only_selected_files() {
    let root = tree("unpacked");
    project(&root, "zoom", SHA);
    write(&root.join("assets/zoom/lang/en_us.json"), "{}");
    let bundle = &find_mods(&root).unwrap()[0];
    assert_eq!(bundle.manifest.native.as_ref().unwrap().mixins, SHA2);
    let packed = checked(&pack(bundle).unwrap(), &tree("unpacked-out")).unwrap();
    let read = horizon_platform::mod_package::index::native::Bundle::read(&packed.file).unwrap();
    assert_eq!(read.manifest.id, "zoom");
    assert!(read.files.contains_key("assets/zoom/lang/en_us.json"));
    let native = read.manifest.native.unwrap();
    assert_eq!(
        (native.horizon.as_str(), native.mixins.as_str()),
        (SHA, SHA2)
    );
    write(&root.join("assets/minecraft/lang/en_us.json"), "{}");
    assert!(pack(bundle).is_err());
    fs::remove_dir_all(root.join("assets/minecraft")).unwrap();
    write(&root.join("evil.exe"), "MZ");
    let again = checked(&pack(bundle).unwrap(), &tree("unpacked-out2")).unwrap();
    assert_eq!(again.sha256, packed.sha256);
    write(&root.join("horizon-mixin.toml"), "[mod]\nid='zoom'\n");
    assert!(find_mods(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}

fn packed(id: &str) -> Packed {
    Packed {
        id: id.into(),
        version: "0.1.0".into(),
        file: PathBuf::new(),
        sha256: String::new(),
        requirements: Vec::new(),
    }
}

#[test]
fn several_mods_list_and_ask_which() {
    let two = [packed("keys"), packed("zoom")];
    let err = choose(&two, None, false).unwrap_err();
    assert!(err.contains("keys, zoom") && err.contains("--all"), "{err}");
    assert_eq!(choose(&two, Some("zoom"), false).unwrap()[0].id, "zoom");
    assert_eq!(choose(&two, None, true).unwrap().len(), 2);
    assert!(choose(&two, Some("map"), false).is_err());
    assert_eq!(choose(&two[..1], None, false).unwrap()[0].id, "keys");
}

#[test]
fn installing_records_the_origin_and_updates_follow_releases_or_the_head() {
    let home = tree("install");
    let source = tree("install-src");
    project(&source, "zoom", SHA);
    let bytes = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let ready = checked(&bytes, &source.join("out")).unwrap();
    let found = Resolved {
        owner: "acme".into(),
        repo: "zoom".into(),
        tag: None,
        commit: SHA.into(),
        asset: None,
    };
    let kept = ready.file.clone();
    let origin = install(&home, &found, &ready).unwrap();
    assert!(!kept.exists());
    assert_eq!(origin.label(), "acme/zoom @ 0123456");
    assert_eq!(origin.sha256, sha256(&bytes));
    assert_eq!(self::origin(&home, "zoom"), Some(origin.clone()));
    assert_eq!(origins(&home), vec![origin.clone()]);
    assert!(java::is_enabled(&home, "zoom"));
    // A commit's mod follows the default branch's head.
    assert_eq!(origin.follows().target, Target::Head);
    let newer = Resolved {
        commit: SHA2.into(),
        ..found.clone()
    };
    assert!(is_update(&origin, &newer));
    assert!(!is_update(&origin, &found));
    // A release's mod follows the latest release.
    let release = Origin {
        tag: Some("v1".into()),
        asset: Some("zoom.hmod".into()),
        ..origin.clone()
    };
    assert_eq!(release.label(), "acme/zoom @ v1");
    assert_eq!(release.follows().target, Target::Latest);
    let v2 = Resolved {
        tag: Some("v2".into()),
        ..found.clone()
    };
    assert!(is_update(&release, &v2));
    assert!(!is_update(
        &release,
        &Resolved {
            tag: Some("v1".into()),
            ..found
        }
    ));
    // A file that isn't from GitHub is never replaced.
    write(&home.join(INSTALLED).join("keys.hmod"), "x");
    let other = Packed {
        id: "keys".into(),
        ..packed("keys")
    };
    assert!(install(&home, &newer, &other)
        .unwrap_err()
        .contains("not from GitHub"));
    assert!(remove(&home, "zoom").unwrap());
    assert!(!remove(&home, "zoom").unwrap());
    assert!(!home.join(INSTALLED).join("zoom.hmod").exists());
    assert!(!java::is_enabled(&home, "zoom"));
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(source);
}

fn req(id: &str, text: &str) -> Requirement {
    Requirement::new(id, text).unwrap()
}

fn mnode(id: &str, version: &str, requirements: Vec<Requirement>) -> Node {
    Node {
        id: id.into(),
        version: version.into(),
        sha256: None,
        requirements,
    }
}

fn minstalled(id: &str, version: &str, enabled: bool) -> InstalledMod {
    InstalledMod {
        id: id.into(),
        version: version.into(),
        enabled,
        sha256: None,
        requirements: Vec::new(),
    }
}

struct FakeCatalogue(Vec<(String, Vec<CatalogueVersion>)>);

impl Catalogue for FakeCatalogue {
    fn versions(&self, id: &str) -> Result<Option<Vec<CatalogueVersion>>, String> {
        Ok(self
            .0
            .iter()
            .find(|(name, _)| name == id)
            .map(|(_, versions)| versions.clone()))
    }
}

fn cver(version: &str, sha256: &str, requirements: Vec<Requirement>) -> CatalogueVersion {
    CatalogueVersion {
        version: version.into(),
        sha256: sha256.into(),
        requirements,
    }
}

#[test]
fn missing_deps_resolve_transitively_dependencies_first_newest_matching() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1"), req("keys", "*")]);
    let keys = mnode("keys", "0.1.0", vec![]);
    let catalogue = FakeCatalogue(vec![
        (
            "lib".into(),
            vec![
                cver("2.0.0", "sha-lib2", vec![]),
                cver("1.5.0", "sha-lib15", vec![req("core", "^1")]),
                cver("0.9.0", "sha-lib09", vec![]),
            ],
        ),
        ("core".into(), vec![cver("1.2.0", "sha-core12", vec![])]),
    ]);
    let plan = resolve_plan(&[zoom, keys], &[], &[], &catalogue).unwrap();
    assert_eq!(
        plan.install,
        vec![
            ResolvedDep {
                id: "core".into(),
                version: "1.2.0".into(),
                sha256: "sha-core12".into(),
            },
            ResolvedDep {
                id: "lib".into(),
                version: "1.5.0".into(),
                sha256: "sha-lib15".into(),
            },
        ]
    );
    assert!(plan.enable.is_empty());
}

#[test]
fn enabled_installed_satisfies_and_disabled_installed_is_turned_on() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1"), req("off", "^2")]);
    let home_mods = vec![
        minstalled("lib", "1.4.0", true),
        minstalled("off", "2.1.0", false),
    ];
    let catalogue = FakeCatalogue(vec![]);
    let plan = resolve_plan(&[zoom], &home_mods, &[], &catalogue).unwrap();
    assert!(plan.install.is_empty(), "{plan:?}");
    assert_eq!(
        plan.enable,
        vec![TurnOn {
            id: "off".into(),
            version: "2.1.0".into(),
        }]
    );
    assert!(plan.needs_approval());
}

#[test]
fn an_enabled_installed_mod_is_assumed_and_its_own_requirements_resolve() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1")]);
    let lib = InstalledMod {
        requirements: vec![req("core", "^1")],
        ..minstalled("lib", "1.4.0", true)
    };
    let catalogue = FakeCatalogue(vec![(
        "core".into(),
        vec![cver("1.2.0", "sha-core12", vec![])],
    )]);
    let plan = resolve_plan(&[zoom], &[lib], &[], &catalogue).unwrap();
    assert_eq!(
        plan.assumed,
        vec![TurnOn {
            id: "lib".into(),
            version: "1.4.0".into(),
        }]
    );
    assert_eq!(
        plan.install,
        vec![ResolvedDep {
            id: "core".into(),
            version: "1.2.0".into(),
            sha256: "sha-core12".into(),
        }]
    );
    assert!(plan.enable.is_empty(), "{plan:?}");
}

#[test]
fn version_mismatch_unknown_and_unmatched_are_refused() {
    let zoom = |deps: Vec<Requirement>| vec![mnode("zoom", "0.1.0", deps)];
    let empty = FakeCatalogue(vec![]);
    let err = resolve_plan(
        &zoom(vec![req("lib", "^1")]),
        &[minstalled("lib", "0.9.0", true)],
        &[],
        &empty,
    )
    .unwrap_err();
    assert!(
        err.contains("zoom requires lib ^1") && err.contains("installed version is 0.9.0"),
        "{err}"
    );
    let err = resolve_plan(
        &zoom(vec![req("off", "^2")]),
        &[minstalled("off", "1.0.0", false)],
        &[],
        &empty,
    )
    .unwrap_err();
    assert!(err.contains("installed and turned off"), "{err}");
    let err = resolve_plan(&zoom(vec![req("ghost", "*")]), &[], &[], &empty).unwrap_err();
    assert!(err.contains("ghost") && err.contains("registry"), "{err}");
    let catalogue = FakeCatalogue(vec![("lib".into(), vec![cver("2.0.0", "sha", vec![])])]);
    let err = resolve_plan(&zoom(vec![req("lib", "^1")]), &[], &[], &catalogue).unwrap_err();
    assert!(
        err.contains("no matching version") && err.contains("lib"),
        "{err}"
    );
}

#[test]
fn cycles_among_selected_and_through_the_registry_are_refused() {
    let a = mnode("a", "1.0.0", vec![req("b", "*")]);
    let b = mnode("b", "1.0.0", vec![req("a", "*")]);
    let err = resolve_plan(&[a, b], &[], &[], &FakeCatalogue(vec![])).unwrap_err();
    assert!(
        err.contains("cycle") && err.contains("a -> b -> a"),
        "{err}"
    );
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "*")]);
    let catalogue = FakeCatalogue(vec![(
        "lib".into(),
        vec![cver("1.0.0", "sha-lib", vec![req("zoom", "*")])],
    )]);
    let err = resolve_plan(&[zoom], &[], &[], &catalogue).unwrap_err();
    assert!(
        err.contains("cycle") && err.contains("zoom -> lib -> zoom"),
        "{err}"
    );
}

#[test]
fn a_registry_pin_takes_its_exact_version_and_file_or_refuses() {
    let pin = Requirement::exact("core", "1.2.0", "sha-core-pin").unwrap();
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "*")]);
    let catalogue = FakeCatalogue(vec![
        ("lib".into(), vec![cver("1.0.0", "sha-lib", vec![pin])]),
        (
            "core".into(),
            vec![
                cver("1.3.0", "sha-core-new", vec![]),
                cver("1.2.0", "sha-core-pin", vec![]),
            ],
        ),
    ]);
    let plan = resolve_plan(std::slice::from_ref(&zoom), &[], &[], &catalogue).unwrap();
    assert_eq!(
        plan.install.last().unwrap(),
        &ResolvedDep {
            id: "lib".into(),
            version: "1.0.0".into(),
            sha256: "sha-lib".into(),
        }
    );
    assert!(plan
        .install
        .iter()
        .any(|d| d.id == "core" && d.version == "1.2.0" && d.sha256 == "sha-core-pin"));
    let catalogue = FakeCatalogue(vec![
        (
            "lib".into(),
            vec![cver(
                "1.0.0",
                "sha-lib",
                vec![Requirement::exact("core", "1.2.0", "sha-core-pin").unwrap()],
            )],
        ),
        ("core".into(), vec![cver("1.2.0", "sha-wrong", vec![])]),
    ]);
    let err = resolve_plan(&[zoom], &[], &[], &catalogue).unwrap_err();
    assert!(err.contains("no matching version"), "{err}");
}

#[test]
fn a_second_requirement_on_the_same_dep_is_checked_against_the_pick() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1")]);
    let keys = mnode("keys", "0.1.0", vec![req("lib", "^2")]);
    let catalogue = FakeCatalogue(vec![(
        "lib".into(),
        vec![cver("1.5.0", "sha-lib15", vec![])],
    )]);
    let err = resolve_plan(&[zoom, keys], &[], &[], &catalogue).unwrap_err();
    assert!(err.contains("keys requires lib ^2"), "{err}");
}

#[test]
fn manifest_requirements_skip_optional_and_server_only_deps() {
    let manifest = horizon_platform::mod_package::Manifest::parse(
        "id='zoom'\nname='Zoom'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n[dependencies]\nlib='^1'\nopt={version='^1',optional=true}\nsrv={version='^1',side='server'}\ncli={version='^2',side='client'}\n",
    )
    .unwrap();
    let got = requirements_of(&manifest);
    let ids: Vec<&str> = got.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["cli", "lib"]);
    assert_eq!(got[1].requirement.to_string(), "^1");
}

#[test]
fn a_packed_mod_carries_its_manifest_requirements() {
    let root = tree("packed-deps");
    project(&root, "zoom", SHA);
    let manifest = std::fs::read_to_string(root.join("horizon-mod.toml")).unwrap();
    write(
        &root.join("horizon-mod.toml"),
        &format!("{manifest}\n[dependencies]\nlib='^1'\nopt={{version='^1',optional=true}}\n"),
    );
    let bundle = &find_mods(&root).unwrap()[0];
    let packed = checked(&pack(bundle).unwrap(), &tree("packed-deps-out")).unwrap();
    assert_eq!(packed.requirements.len(), 1);
    assert_eq!(packed.requirements[0].id, "lib");
    assert_eq!(packed.requirements[0].requirement.to_string(), "^1");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn installed_mods_reports_what_the_game_finds_and_what_is_on() {
    let home = tree("installed-mods");
    let source = tree("installed-mods-src");
    project(&source, "zoom", SHA);
    let bytes = pack(&find_mods(&source).unwrap()[0]).unwrap();
    let file = home.join(INSTALLED).join("zoom.hmod");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, &bytes).unwrap();
    write(&home.join("horizon-mods.txt"), "mod.zoom:true\n");
    let found = installed_mods(&home);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].id, "zoom");
    assert_eq!(found[0].version, "0.1.0");
    assert!(found[0].enabled);
    assert_eq!(found[0].sha256.as_deref(), Some(sha256(&bytes).as_str()));
    fs::write(home.join("horizon-mods.txt"), "mod.zoom:false\n").unwrap();
    assert!(!installed_mods(&home)[0].enabled);
    fs::remove_dir_all(home).unwrap();
    fs::remove_dir_all(source).unwrap();
}

#[test]
fn plan_with_fetcher_resolves_transitive_requirements_from_fetched_manifests() {
    let zoom = mnode("zoom", "0.1.0", vec![req("lib", "^1")]);
    let catalogue = FakeCatalogue(vec![
        ("lib".into(), vec![cver("1.0.0", "sha-lib1", vec![])]),
        ("core".into(), vec![cver("1.2.0", "sha-core12", vec![])]),
    ]);
    let mut fetched_ids = Vec::new();
    let plan = plan_with_fetcher(&[zoom], &[], &catalogue, |dep| {
        fetched_ids.push(dep.id.clone());
        Ok(match dep.id.as_str() {
            "lib" => vec![req("core", "^1")],
            _ => Vec::new(),
        })
    })
    .unwrap();
    assert_eq!(fetched_ids, ["lib", "core"]);
    assert_eq!(
        plan.install,
        vec![
            ResolvedDep {
                id: "core".into(),
                version: "1.2.0".into(),
                sha256: "sha-core12".into(),
            },
            ResolvedDep {
                id: "lib".into(),
                version: "1.0.0".into(),
                sha256: "sha-lib1".into(),
            },
        ]
    );
}

#[test]
fn install_planned_rolls_back_registry_enable_and_first_mod_when_second_fails() {
    let home = tree("planned-rollback");
    let source = tree("planned-rollback-src");
    // Pre-existing disabled mod that the plan will turn on.
    project(&source.join("off"), "off", SHA);
    let off_bytes = pack(&find_mods(&source.join("off")).unwrap()[0]).unwrap();
    let off_file = home.join(INSTALLED).join("off.hmod");
    fs::create_dir_all(off_file.parent().unwrap()).unwrap();
    fs::write(&off_file, &off_bytes).unwrap();
    java::set_enabled(&home, "off", false).unwrap();

    // First selected mod commits cleanly; second points to a missing file so commit fails.
    project(&source.join("zoom"), "zoom", SHA);
    let zoom_bytes = pack(&find_mods(&source.join("zoom")).unwrap()[0]).unwrap();
    let zoom = checked(&zoom_bytes, &source.join("out")).unwrap();
    let missing_keys = Packed {
        id: "keys".into(),
        version: "0.1.0".into(),
        file: source.join("does-not-exist.hmod"),
        sha256: String::new(),
        requirements: Vec::new(),
    };
    let found = Resolved {
        owner: "acme".into(),
        repo: "pack".into(),
        tag: None,
        commit: SHA.into(),
        asset: None,
    };
    let plan = Plan {
        install: vec![ResolvedDep {
            id: "lib".into(),
            version: "1.0.0".into(),
            sha256: "sha-lib1".into(),
        }],
        enable: vec![TurnOn {
            id: "off".into(),
            version: "0.1.0".into(),
        }],
        assumed: Vec::new(),
    };

    let err = install_planned_with(
        &home,
        &found,
        &[zoom, missing_keys],
        &plan,
        &|_, _| {},
        |id, version, sha, home, _| {
            let rel = format!("{INSTALLED}/{id}.hmod");
            write(&home.join(&rel), "registry-dep");
            let entry = crate::browser::installed::Entry {
                source: crate::browser::SourceId::Horizon,
                project: id.into(),
                slug: id.into(),
                title: id.into(),
                kind: crate::browser::Kind::Mod,
                version: version.into(),
                number: version.into(),
                file: rel,
                checksum: format!("SHA-256:{sha}"),
                page: String::new(),
                dependency: true,
                verdict: None,
                skipped: Vec::new(),
                namespaces: Vec::new(),
                required_deps: Vec::new(),
            };
            let mut list = crate::browser::installed::Installed::load(home)?;
            list.entries.push(entry.clone());
            list.save(home)?;
            Ok(vec![entry])
        },
    )
    .unwrap_err();

    assert!(err.contains("Nothing was installed."), "{err}");
    assert!(!home.join(INSTALLED).join("zoom.hmod").exists());
    assert!(origin(&home, "zoom").is_none());
    assert!(!java::is_enabled(&home, "zoom"));
    assert!(!java::is_enabled(&home, "off"));
    assert!(!home.join(INSTALLED).join("lib.hmod").exists());
    assert!(crate::browser::installed::Installed::load(&home)
        .unwrap()
        .find(crate::browser::SourceId::Horizon, "lib")
        .is_none());
    let _ = fs::remove_dir_all(home);
    let _ = fs::remove_dir_all(source);
}

#[test]
fn rollback_reports_remove_file_failures_on_fresh_installs() {
    let home = tree("rollback-remove-err");
    // A directory at the mod's file path makes fs::remove_file fail on every platform.
    let stuck_file = home.join(INSTALLED).join("zoom.hmod");
    fs::create_dir_all(&stuck_file).unwrap();
    let origin_file = origin_path(&home, "zoom");
    write(&origin_file, "{}");
    java::set_enabled(&home, "zoom", true).unwrap();

    let problems = rollback(
        &home,
        &[GithubPrior {
            id: "zoom".into(),
            file: stuck_file.clone(),
            backup: None,
            origin: None,
            enabled: false,
        }],
        &[],
        &[],
        &[],
    );
    assert!(
        problems.iter().any(|p| p.contains("zoom")),
        "expected removal failure to be reported, got {problems:?}"
    );
    assert!(!origin_file.exists(), "origin should still be cleaned up");
    assert!(!java::is_enabled(&home, "zoom"));
    let _ = fs::remove_dir_all(home);
}
