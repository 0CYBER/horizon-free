//! The sample index (`tests/index/index-v1.json`, the one docs/modding/src/reference/registry-index.md
//! shows) and its files: `coords_hud-0.1.0.hmod`, signed with the throwaway
//! key `test.pub` (Ed25519/Blake2b via OpenSSL; its private key was deleted),
//! `cozy-1.0.0.hpack`, unsigned, and `glow-1.0.0.hshader`, unsigned
//! (`horizon-shader new --template post`, then `horizon-shader pack`).
use super::*;
use std::path::PathBuf;

const OTHER_KEY: &str = "RWSe8ZD+cTOAqNd/jnXTmDtoKp0c0HxkGMrBBWcWQeEkPmcHB+XkaE9S";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/index")
}

fn sample() -> Index {
    Index::parse(&std::fs::read_to_string(fixtures().join("index-v1.json")).unwrap()).unwrap()
}

fn check(index: &Index, id: &str, file: &Path) -> Result<Trust, String> {
    let p = index.project(id).unwrap();
    check_file(index, p, &p.versions[0], file)
}

#[test]
fn reads_the_sample_and_keeps_unknown_kinds() {
    let index = sample();
    assert_eq!(index.schema, SCHEMA);
    let kinds: Vec<&str> = index.projects.iter().map(|p| p.kind.name()).collect();
    assert_eq!(kinds, ["mod", "modpack", "shader", "world"]);
    assert_eq!(index.projects[3].kind, Kind::Other("world".into()));
    let hud = index.project("coords_hud").unwrap();
    assert_eq!(
        hud.versions[0].capabilities.known(),
        [Capability::Registries]
    );
    // What CI writes reads back the same.
    let text = serde_json::to_string(&index).unwrap();
    let again = Index::parse(&text).unwrap();
    assert_eq!(again, index);
    // Download counts: the publish job adds them; none is left out.
    assert_eq!(hud.downloads, 0);
    assert!(!text.contains("downloads"));
    let counted = text.replacen("\"versions\"", "\"downloads\":12345,\"versions\"", 1);
    assert_eq!(Index::parse(&counted).unwrap().projects[0].downloads, 12345);
    // GitHub stars: the same, the source repository's.
    assert_eq!(hud.stars, 0);
    assert!(!text.contains("\"stars\""));
    let starred = text.replacen("\"versions\"", "\"stars\":42,\"versions\"", 1);
    assert_eq!(Index::parse(&starred).unwrap().projects[0].stars, 42);
}

#[test]
fn companion_packages_group_under_their_primary() {
    let mut index = sample();
    let glow = index.projects.iter_mut().find(|p| p.id == "glow").unwrap();
    glow.companion_of = Some("coords_hud".into());
    index.check().unwrap();
    fn ids<'a>(ps: &[&'a Project]) -> Vec<&'a str> {
        ps.iter().map(|p| p.id.as_str()).collect()
    }
    let hud = index.project("coords_hud").unwrap();
    assert_eq!(ids(&index.group_of(hud)), ["coords_hud", "glow"]);
    assert_eq!(ids(&index.companions_of("coords_hud")), ["glow"]);
    assert!(index.companions_of("glow").is_empty());
    let glow = index.project("glow").unwrap();
    assert_eq!(ids(&index.group_of(glow)), ["coords_hud", "glow"]);
    assert_eq!(index.primary_project(glow).id, "coords_hud");
    // Written only when set, and read back the same.
    let text = serde_json::to_string(&index).unwrap();
    assert!(text.contains("\"companion_of\":\"coords_hud\""), "{text}");
    assert_eq!(Index::parse(&text).unwrap(), index);
    assert!(
        !serde_json::to_string(&sample())
            .unwrap()
            .contains("companion_of")
    );

    let broken = |edit: &dyn Fn(&mut Index)| {
        let mut index = sample();
        edit(&mut index);
        index.check().unwrap_err()
    };
    fn set<'a>(id: &'a str, primary: &'a str) -> impl Fn(&mut Index) + 'a {
        move |i: &mut Index| {
            i.projects
                .iter_mut()
                .find(|p| p.id == id)
                .unwrap()
                .companion_of = Some(primary.to_string());
        }
    }
    let e = broken(&set("glow", "glow"));
    assert!(e.contains("its own id"), "{e}");
    let e = broken(&set("glow", "missing"));
    assert!(e.contains("not in the index"), "{e}");
    let e = broken(&set("glow", "Coords"));
    assert!(e.contains("is not a project id"), "{e}");
    // No chains (and so no cycles): a companion cannot be a primary.
    let e = broken(&|i| {
        set("glow", "cozy")(i);
        set("cozy", "coords_hud")(i);
    });
    assert!(e.contains("itself a companion"), "{e}");
    // Group membership needs the same publisher on both entries.
    let e = broken(&|i| {
        set("glow", "coords_hud")(i);
        i.projects
            .iter_mut()
            .find(|p| p.id == "glow")
            .unwrap()
            .owners = vec!["someone".into()];
    });
    assert!(e.contains("does not share an owner"), "{e}");

    // A reader drops a link that no longer holds; the package itself stays.
    let mut index = sample();
    set("glow", "missing")(&mut index);
    let parsed = Index::parse(&serde_json::to_string(&index).unwrap()).unwrap();
    let glow = parsed.project("glow").unwrap();
    assert_eq!(glow.companion_of, None);
    assert!(parsed.installable(glow, &glow.versions[0].game).is_some());
}

#[test]
fn a_pack_can_pin_a_compatible_shader_but_not_a_world() {
    let index = sample();
    let pack = index.project("cozy").unwrap();
    let mut version = pack.versions[0].clone();
    for (id, allowed) in [("glow", true), ("skyblock_start", false)] {
        let pinned = &index.project(id).unwrap().versions[0];
        version.requires.push(Requirement {
            id: id.into(),
            version: pinned.version.clone(),
            sha256: pinned.file.sha256.clone(),
        });
        let missing = index.missing_dependency(pack, &version, &version.game);
        assert_eq!(missing.is_none(), allowed, "{id}: {missing:?}");
        version.requires.pop();
    }
}

#[test]
fn an_unknown_capability_blocks_its_version_and_the_pack_that_pins_it() {
    // LF whatever the checkout made of it (Git for Windows' core.autocrlf), for the edit below.
    let text = std::fs::read_to_string(fixtures().join("index-v1.json"))
        .unwrap()
        .replace("\r\n", "\n");
    let old = text.replacen(
        "\"registries\"\n          ],",
        "\"registries\", \"game-read\"\n          ],",
        1,
    );
    assert_ne!(old, text, "the fixture's capability list moved");
    let index = Index::parse(&old).unwrap();
    assert_eq!(index.projects.len(), sample().projects.len());
    let hud = index.project("coords_hud").unwrap();
    let listed = &hud.versions[0].capabilities;
    assert_eq!(listed.known(), [Capability::Registries]);
    assert_eq!(listed.unknown(), ["game-read"]);
    assert!(listed.unsupported().unwrap().contains("game-read"));
    assert!(index.installable(hud, "26.4.1").is_none());
    let pack = index.project("cozy").unwrap();
    let version = &pack.versions[0];
    assert!(index.installable(pack, &version.game).is_none());
    let blocked = index
        .missing_dependency(pack, version, &version.game)
        .unwrap();
    assert_eq!(blocked.id, "coords_hud");
    assert_eq!(
        blocked.reason,
        DependencyFailure::Incompatible("0.1.0".into())
    );
    let shader = index.project("glow").unwrap();
    assert!(
        index
            .installable(shader, &shader.versions[0].game)
            .is_some()
    );
    // Written back, the unknown name stays.
    let again = Index::parse(&serde_json::to_string(&index).unwrap()).unwrap();
    assert_eq!(again, index);
}

#[test]
fn files_pass_against_their_entries() {
    let index = sample();
    let hmod = fixtures().join("coords_hud-0.1.0.hmod");
    assert_eq!(check(&index, "coords_hud", &hmod), Ok(Trust::Verified));
    let hpack = fixtures().join("cozy-1.0.0.hpack");
    assert_eq!(check(&index, "cozy", &hpack), Ok(Trust::Unsigned));
    let hshader = fixtures().join("glow-1.0.0.hshader");
    assert_eq!(check(&index, "glow", &hshader), Ok(Trust::Unsigned));
    let world = index.project("skyblock_start").unwrap();
    let e = check_file(&index, world, &world.versions[0], &hpack).unwrap_err();
    assert!(e.contains("bytes"), "{e}");
}

#[test]
fn a_changed_file_key_or_manifest_is_refused() {
    let index = sample();
    let dir = std::env::temp_dir().join(format!("horizon-index-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let hmod = fixtures().join("coords_hud-0.1.0.hmod");
    let mut bytes = std::fs::read(&hmod).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    let tampered = dir.join("coords_hud-0.1.0.hmod");
    std::fs::write(&tampered, &bytes).unwrap();
    let e = check(&index, "coords_hud", &tampered).unwrap_err();
    assert!(e.contains("SHA-256"), "{e}");

    let mut other_key = index.clone();
    other_key.projects[0].key = Some(OTHER_KEY.into());
    let e = check(&other_key, "coords_hud", &hmod).unwrap_err();
    assert!(e.contains("key"), "{e}");

    let mut more_caps = index.clone();
    more_caps.projects[0].versions[0].capabilities = Default::default();
    let e = check(&more_caps, "coords_hud", &hmod).unwrap_err();
    assert!(e.contains("isn't what the index lists"), "{e}");

    let mut revoked = index.clone();
    revoked.revoked.push(Revoked {
        id: "coords_hud".into(),
        sha256: None,
        reason: "Test.".into(),
        date: String::new(),
    });
    let e = check(&revoked, "coords_hud", &hmod).unwrap_err();
    assert!(e.contains("taken down: Test."), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn revocations_match_by_hash_or_by_id() {
    let index = sample();
    let ones = "1".repeat(64);
    assert!(index.revoked("bad_mod", &ones).is_some());
    assert!(index.revoked("bad_mod", &"2".repeat(64)).is_none());
    assert!(index.revoked("coords_hud", &ones).is_none());
}

#[test]
fn refuses_broken_indexes() {
    let text = std::fs::read_to_string(fixtures().join("index-v1.json")).unwrap();
    let newer = text.replacen("\"schema\": 1", "\"schema\": 2", 1);
    assert!(Index::parse(&newer).unwrap_err().contains("schema 2"));
    let changed = r#"{"projects":{},"schema":2}"#;
    assert!(
        Index::parse(changed)
            .unwrap_err()
            .contains("update Horizon")
    );
    let broken = |edit: &dyn Fn(&mut Index)| {
        let mut index = sample();
        edit(&mut index);
        index.check().unwrap_err()
    };
    let e = broken(&|i| {
        let twin = i.projects[0].clone();
        i.projects.push(twin)
    });
    assert!(e.contains("listed twice"), "{e}");
    let e = broken(&|i| i.projects[0].versions[0].file.url = "http://example.org/x.hmod".into());
    assert!(e.contains("https"), "{e}");
    // A local test registry may list files on disk; the published one may not.
    let local = text.replace(
        "https://github.com/horizon-rust/horizon-mods/releases/download/coords_hud-0.1.0/",
        "file:///tmp/",
    );
    let published = Index::parse(&local).unwrap();
    assert!(published.project("coords_hud").is_none());
    assert!(
        published
            .left_out
            .iter()
            .any(|l| l.reason.contains("https"))
    );
    assert!(Index::parse_local(&local).unwrap().left_out.is_empty());
    let e = broken(&|i| i.projects[0].versions[0].file.name = "../coords_hud.hmod".into());
    assert!(e.contains("plain file name"), "{e}");
    let e = broken(&|i| i.projects[0].versions[0].file.name = "coords_hud.zip".into());
    assert!(e.contains("plain file name"), "{e}");
    let e = broken(&|i| i.projects[0].versions[0].file.signature = None);
    assert!(e.contains("unsigned"), "{e}");
    let e = broken(&|i| i.projects[0].key = Some("not a key".into()));
    assert!(e.contains("key"), "{e}");
    let e = broken(&|i| i.projects[1].versions[0].requires[0].version = "9.9".into());
    assert!(e.contains("not in the index"), "{e}");
    let e = broken(&|i| i.projects[1].versions[0].requires[0].sha256 = "2".repeat(64));
    assert!(e.contains("another file"), "{e}");
    let e = broken(&|i| i.projects[0].id = "Coords".into());
    assert!(e.contains("is not"), "{e}");
}

/// `index` as the registry would publish it, read back.
fn reread(index: &Index) -> Index {
    Index::parse(&serde_json::to_string(index).unwrap()).unwrap()
}

#[test]
fn reader_never_accepts_a_truncated_index() {
    let mut bytes = br#"{"schema":1}"#.to_vec();
    bytes.resize(record::MAX_INDEX as usize, b' ');
    let text = read_index_text(bytes.as_slice()).unwrap();
    assert!(Index::parse(&text).unwrap().projects.is_empty());
    drop(text);
    bytes.push(b' ');
    assert!(read_index_text(bytes.as_slice()).is_err());
    assert!(Index::parse_local(std::str::from_utf8(&bytes).unwrap()).is_err());
}

#[test]
fn an_oversized_requirement_list_leaves_unrelated_projects_usable() {
    let mut index = sample();
    let req = index.projects[1].versions[0].requires[0].clone();
    index.projects[0].versions[0].dependencies = vec![req; 1025];
    assert!(index.check().unwrap_err().contains("too many requirements"));
    let kept = reread(&index);
    assert!(kept.project("coords_hud").is_none());
    assert!(kept.project("cozy").is_none());
    assert!(kept.project("glow").is_some());
    kept.check().unwrap();
}

#[test]
fn dependency_cycles_are_kept_unless_a_required_version_disappears() {
    let mut index = sample();
    // cozy already pins coords_hud. The reverse edge is an unpinned dependency.
    index.projects[0].versions[0]
        .dependencies
        .push(Requirement {
            id: "cozy".into(),
            version: "*".into(),
            sha256: String::new(),
        });
    index.check().unwrap();
    assert_eq!(reread(&index), index);

    index.projects[1].versions[0].requires[0].sha256 = "a".repeat(64);
    let kept = reread(&index);
    assert!(kept.project("cozy").is_none());
    assert!(kept.project("coords_hud").is_none());
    assert!(kept.project("glow").is_some());
}

#[test]
fn a_range_survives_until_its_last_provider_is_left_out() {
    let mut index = sample();
    let dependency = |id: &str| Requirement {
        id: id.to_owned(),
        version: "^1".into(),
        sha256: String::new(),
    };
    // cozy pins coords_hud, which accepts either glow build. Both glow builds
    // share a version range, but only the first initially needs a missing mod.
    index.projects[0].versions[0].dependencies = vec![dependency("glow")];
    let mut other = index.projects[2].versions[0].clone();
    other.version = "1.1".into();
    index.projects[2].versions[0].dependencies = vec![dependency("missing")];
    index.projects[2].versions.push(other);
    let kept = reread(&index);
    assert_eq!(kept.project("glow").unwrap().versions[0].version, "1.1");
    assert!(kept.project("cozy").is_some());
    kept.check().unwrap();

    index.projects[2].versions[1].dependencies = vec![dependency("missing")];
    let kept = reread(&index);
    assert_eq!(kept.projects.len(), 1);
    assert_eq!(kept.projects[0].id, "skyblock_start");
    kept.check().unwrap();
}

/// The sample with a native mod published under the retired `.hnmod` extension, as the live
/// registry still lists some.
fn with_hnmod() -> Index {
    let mut index = sample();
    let mut native = index.projects[0].clone();
    native.id = "accurate_block_placement".into();
    native.kind = Kind::NativeMod;
    native.versions[0].file.name = "accurate_block_placement-1.0.0.hnmod".into();
    index.projects.push(native);
    index
}

#[test]
fn a_project_with_no_usable_version_is_left_out_and_the_rest_loads() {
    let index = reread(&with_hnmod());
    let ids: Vec<&str> = index.projects.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["coords_hud", "cozy", "glow", "skyblock_start"]);
    let reasons: Vec<(&str, Option<&str>)> = index
        .left_out
        .iter()
        .map(|l| (l.id.as_str(), l.version.as_deref()))
        .collect();
    assert_eq!(
        reasons,
        [
            ("accurate_block_placement", Some("0.1.0")),
            ("accurate_block_placement", None)
        ]
    );
    assert!(index.left_out[0].reason.contains("plain file name"));
}

#[test]
fn a_bad_version_is_left_out_and_its_project_keeps_the_others() {
    let mut index = with_hnmod();
    let native = index.projects.last_mut().unwrap();
    let mut good = native.versions[0].clone();
    good.version = "0.0.9".into();
    good.file.name = "accurate_block_placement-0.0.9.hmod".into();
    native.versions.push(good);
    let index = reread(&index);
    let native = index.project("accurate_block_placement").unwrap();
    let kept: Vec<&str> = native.versions.iter().map(|v| v.version.as_str()).collect();
    assert_eq!(kept, ["0.0.9"]);
    assert_eq!(index.left_out.len(), 1);
    assert_eq!(index.left_out[0].version.as_deref(), Some("0.1.0"));
}

#[test]
fn a_modpack_whose_mod_was_left_out_is_left_out_too() {
    let mut index = sample();
    index.projects[0].versions[0].file.url = "http://example.org/coords_hud.hmod".into();
    let index = reread(&index);
    assert!(index.project("coords_hud").is_none());
    assert!(index.project("cozy").is_none());
    assert!(index.project("glow").is_some());
    let cozy = index.left_out.iter().find(|l| l.id == "cozy").unwrap();
    assert!(cozy.reason.contains("not in the index"), "{}", cozy.reason);
}

#[test]
fn manifest_requirements_keep_the_declared_version_requirement() {
    let m = crate::Manifest::parse(
        "id='user'\nname='User'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n\
         [dependencies]\nlib='^1.0'\nfoo={version='*',optional=true}",
    )
    .unwrap();
    let (reqs, optional) = manifest_requirements(&m);
    assert_eq!(optional[0].id, "foo");
    assert_eq!(optional[0].version, "*");
    assert!(optional[0].sha256.is_empty());
    assert_eq!(reqs.len(), 1, "optional dependencies are not requirements");
    assert_eq!(reqs[0].id, "lib");
    assert!(reqs[0].sha256.is_empty(), "unpinned: no particular file");
    let req = semver::VersionReq::parse(&reqs[0].version).unwrap();
    assert!(req.matches(&semver::Version::parse("1.5.0").unwrap()));
    assert!(!req.matches(&semver::Version::parse("2.0.0").unwrap()));
}

#[test]
fn optional_metadata_is_bounded_and_cannot_relabel_a_required_edge() {
    let mut index = sample();
    let r = Requirement {
        id: "glow".into(),
        version: "^1".into(),
        sha256: String::new(),
    };
    index.projects[0].versions[0].dependencies.push(r.clone());
    index.projects[0].versions[0]
        .optional_dependencies
        .push(r.clone());
    assert!(
        index
            .check()
            .unwrap_err()
            .contains("invalid optional dependency")
    );
    index.projects[0].versions[0].optional_dependencies = vec![r; 1024];
    assert!(index.check().unwrap_err().contains("too many requirements"));
}

#[test]
fn a_mods_unpinned_requirement_needs_a_satisfying_version_in_the_index() {
    let mut index = sample();
    index.projects[0].versions[0].dependencies = vec![Requirement {
        id: "glow".into(),
        version: "^1".into(),
        sha256: String::new(),
    }];
    let kept = reread(&index);
    assert!(
        kept.project("coords_hud").is_some(),
        "glow 1.0.0 satisfies ^1"
    );
    // Short versions like "1" (valid in manifests via `parse_version`) also satisfy "^1".
    let mut short = index.clone();
    short
        .projects
        .iter_mut()
        .find(|p| p.id == "glow")
        .unwrap()
        .versions[0]
        .version = "1".into();
    let kept_short = reread(&short);
    assert!(
        kept_short.project("coords_hud").is_some(),
        "short version 1 satisfies ^1"
    );
    kept_short.check().unwrap();
    assert!(
        kept.project("coords_hud").unwrap().versions[0]
            .requires
            .is_empty(),
        "mod dependencies stay out of `requires` so older launchers do not drop the mod"
    );
    kept.check().unwrap();

    index.projects[0].versions[0].dependencies[0].version = "^9".into();
    let gone = reread(&index);
    assert!(gone.project("coords_hud").is_none());
    assert!(
        gone.left_out
            .iter()
            .any(|l| l.id == "coords_hud"
                && l.reason.contains("no version in the index satisfies")),
        "{:?}",
        gone.left_out
    );
    gone.check().unwrap();
}

#[test]
fn browser_can_explain_missing_providers_but_drops_invalid_edges() {
    let mut index = sample();
    index.projects[0].versions[0]
        .dependencies
        .push(Requirement {
            id: "absent".into(),
            version: "^1".into(),
            sha256: String::new(),
        });
    let text = serde_json::to_string(&index).unwrap();
    let browser = Index::parse_for_browser(&text, false).unwrap();
    for id in ["coords_hud", "cozy"] {
        let p = browser.project(id).unwrap();
        assert!(browser.installable(p, "26.4.1").is_none());
        let missing = browser
            .missing_dependency(p, &p.versions[0], "26.4.1")
            .unwrap();
        assert_eq!(missing.id, "absent");
        assert_eq!(missing.reason, DependencyFailure::Unlisted);
    }
    assert!(browser.check().is_err());
    index.projects[0].versions[0].dependencies[0].version = "?".into();
    let text = serde_json::to_string(&index).unwrap();
    let browser = Index::parse_for_browser(&text, false).unwrap();
    assert!(browser.project("coords_hud").is_none());
    assert!(
        browser
            .installable(browser.project("cozy").unwrap(), "26.4.1")
            .is_none()
    );
}

#[test]
fn the_browser_names_a_missing_provider_even_at_the_end_of_a_long_chain() {
    let mut index = sample();
    let template = index.projects[0].clone();
    index.projects = (0..33)
        .map(|i| {
            let mut p = template.clone();
            p.id = format!("p{i}");
            p.versions[0].dependencies = vec![Requirement {
                id: if i == 32 {
                    "absent".into()
                } else {
                    format!("p{}", i + 1)
                },
                version: "*".into(),
                sha256: String::new(),
            }];
            p
        })
        .collect();
    let browser = Index::parse_for_browser(&serde_json::to_string(&index).unwrap(), false).unwrap();
    let root = browser.project("p0").unwrap();
    assert!(browser.installable(root, "26.4.1").is_none());
    let missing = browser
        .missing_dependency(root, &root.versions[0], "26.4.1")
        .unwrap();
    assert_eq!(missing.id, "absent");
    assert_eq!(missing.reason, DependencyFailure::Unlisted);
}

#[test]
fn a_mod_whose_unpinned_dependency_was_left_out_is_left_out_too() {
    let mut index = sample();
    index.projects[0].versions[0].dependencies = vec![Requirement {
        id: "glow".into(),
        version: "^1".into(),
        sha256: String::new(),
    }];
    index.projects[2].versions[0].file.url = "http://example.org/glow.hshader".into();
    let index = reread(&index);
    assert!(index.project("glow").is_none());
    assert!(
        index.project("coords_hud").is_none(),
        "a version naming a left-out dependency goes too"
    );
    assert!(
        index
            .left_out
            .iter()
            .any(|l| l.id == "coords_hud" && l.reason.contains("not in the index")),
        "{:?}",
        index.left_out
    );
    index.check().unwrap();
}

#[test]
fn mod_facts_tolerate_legacy_index_without_dependencies_and_verify_populated_dependencies() {
    let mut index = sample();
    let project = &mut index.projects[0];
    let facts = Facts {
        id: Some(project.id.clone()),
        version: Some(project.versions[0].version.clone()),
        api: project.versions[0].api.clone(),
        side: project.versions[0].side,
        capabilities: project.versions[0].capabilities.known().to_vec(),
        dependencies: vec![Requirement {
            id: "glow".into(),
            version: "^1".into(),
            sha256: String::new(),
        }],
        ..Facts::default()
    };
    // Legacy index entry (published before `dependencies` existed) leaves it empty: still accepted.
    assert!(project.versions[0].dependencies.is_empty());
    facts.matches(project, &project.versions[0]).unwrap();

    // Populated matching `dependencies` passes; mismatched `dependencies` fails.
    project.versions[0].dependencies = facts.dependencies.clone();
    facts.matches(project, &project.versions[0]).unwrap();

    project.versions[0].dependencies[0].id = "other_mod".into();
    assert!(facts.matches(project, &project.versions[0]).is_err());
}

#[test]
fn an_id_listed_twice_leaves_out_both() {
    let mut index = sample();
    let twin = index.projects[2].clone();
    index.projects.push(twin);
    let index = reread(&index);
    assert!(index.project("glow").is_none());
    let twice = index
        .left_out
        .iter()
        .filter(|l| l.reason.contains("listed twice"));
    assert_eq!(twice.count(), 2);
}

#[test]
fn only_text_that_is_not_an_index_fails_to_load() {
    assert!(Index::parse("{\"schema\": 1, \"projects\": [{}]}").is_err());
    assert!(Index::parse("not json").is_err());
    // Odd values a mod's author controls never panic the reader.
    let mut index = with_hnmod();
    index.projects[0].versions[0].version = String::new();
    index.projects[0].id = "Ünïcode ✓".into();
    index.projects[2].versions[0].file.name = String::new();
    let index = reread(&index);
    assert!(index.left_out.len() >= 3);
}

#[test]
fn resource_packs_need_a_pack_mcmeta() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("horizon-index-rp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pack = |files: &[(&str, &str)]| {
        let path = dir.join("look.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    };
    let meta = r#"{"pack": {"description": "Look", "min_format": 75, "max_format": 75}}"#;
    assert_eq!(
        check_resource_pack(&pack(&[("pack.mcmeta", meta)])),
        Ok("75".into())
    );
    let oversized = format!("{meta}{}", " ".repeat((1 << 20) + 1 - meta.len()));
    let e = check_resource_pack(&pack(&[("pack.mcmeta", &oversized)])).unwrap_err();
    assert!(e.contains("pack.mcmeta") && e.contains("over"), "{e}");
    let e = check_resource_pack(&pack(&[("assets/x.png", "")])).unwrap_err();
    assert!(e.contains("missing"), "{e}");
    let e = check_resource_pack(&pack(&[("pack.mcmeta", "{}")])).unwrap_err();
    assert!(e.contains("\"pack\""), "{e}");
    let e = check_resource_pack(&pack(&[("pack.mcmeta", meta), ("../x", "")])).unwrap_err();
    assert!(e.contains("plain path"), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn data_packs_and_shader_folder_packs_are_read_by_their_content() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("horizon-index-dp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut n = 0;
    let mut pack = |files: &[&str]| {
        n += 1;
        let path = dir.join(format!("{n}.zip"));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for name in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            let text = if *name == "pack.mcmeta" {
                r#"{"pack": {"description": "D", "pack_format": 94}}"#
            } else {
                ""
            };
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    };
    let data = pack(&["pack.mcmeta", "data/x/function/a.mcfunction"]);
    assert_eq!(inspect(&Kind::DataPack, &data).unwrap().api, "94");
    assert_eq!(zip_kind(&data), Kind::DataPack);
    let looks = pack(&["pack.mcmeta", "assets/x/textures/a.png"]);
    let e = inspect(&Kind::DataPack, &looks).unwrap_err();
    assert!(e.contains("data/"), "{e}");
    assert_eq!(zip_kind(&looks), Kind::ResourcePack);
    let no_meta = pack(&["data/x/function/a.mcfunction"]);
    assert!(
        inspect(&Kind::DataPack, &no_meta)
            .unwrap_err()
            .contains("missing")
    );
    let shaders = pack(&["shaders/composite.fsh", "shaders/lang/en_us.lang"]);
    assert_eq!(inspect(&Kind::ShaderPack, &shaders).unwrap().api, "");
    assert_eq!(zip_kind(&shaders), Kind::ShaderPack);
    let e = inspect(&Kind::ShaderPack, &looks).unwrap_err();
    assert!(e.contains("shaders/"), "{e}");
    let sneaky = pack(&["shaders/a.fsh", "../../x"]);
    assert!(
        inspect(&Kind::ShaderPack, &sneaky)
            .unwrap_err()
            .contains("plain path")
    );
    // Both are zips, and a reader from before them keeps them as unknown kinds.
    for kind in [Kind::DataPack, Kind::ShaderPack] {
        assert_eq!(kind.extension(), Some("zip"));
        assert!(open(&kind).is_ok());
        assert_eq!(Kind::from(kind.name().to_owned()), kind);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_newest_unrevoked_version_for_this_game_is_installed() {
    let mut index = sample();
    let mut newer = index.projects[0].versions[0].clone();
    newer.version = "0.2.0".into();
    newer.file.sha256 = "2".repeat(64);
    index.projects[0].versions.insert(0, newer);
    let p = index.project("coords_hud").unwrap();
    assert_eq!(index.installable(p, "26.4.1").unwrap().version, "0.2.0");
    assert_eq!(index.installable(p, "26.3"), None);
    index.revoked.push(Revoked {
        id: "coords_hud".into(),
        sha256: Some("2".repeat(64)),
        reason: "Test.".into(),
        date: String::new(),
    });
    let p = index.project("coords_hud").unwrap();
    assert_eq!(index.installable(p, "26.4.1").unwrap().version, "0.1.0");
    index.revoked.last_mut().unwrap().sha256 = None;
    let p = index.project("coords_hud").unwrap();
    assert_eq!(index.installable(p, "26.4.1"), None);
}

/// The shader pack `glow` with one version per API line in `apis`, newest first, each named
/// after its line.
fn glow_for(index: &Index, apis: &[&str]) -> Project {
    let mut glow = index.project("glow").unwrap().clone();
    let base = glow.versions[0].clone();
    glow.versions = apis
        .iter()
        .map(|api| Version {
            version: format!("for-{api}"),
            api: (*api).to_owned(),
            ..base.clone()
        })
        .collect();
    glow
}

/// A game gets the newest shader pack version made for a shader API line it serves: one that
/// serves 0.1 and 0.2, one that serves only 0.2 (main since #15886), and the Nightly of
/// 2026-11-13, which says 0.1.
#[test]
fn a_shader_pack_version_is_for_a_line_the_game_serves() {
    let index = sample();
    let picked = |apis: &[&str], served: &[&str]| {
        let glow = glow_for(&index, apis);
        index
            .installable_for(&glow, "26.4.1", served)
            .map(|v| v.api.clone())
    };
    for (served, only_01, only_02, mixed) in [
        (&["0.1", "0.2"][..], Some("0.1"), Some("0.2"), Some("0.1")),
        (&["0.2"][..], None, Some("0.2"), Some("0.2")),
        (&["0.1"][..], Some("0.1"), None, Some("0.1")),
    ] {
        assert_eq!(picked(&["0.1"], served).as_deref(), only_01, "{served:?}");
        assert_eq!(picked(&["0.2"], served).as_deref(), only_02, "{served:?}");
        assert_eq!(
            picked(&["0.1", "0.2"], served).as_deref(),
            mixed,
            "{served:?}"
        );
    }
    // What this build itself serves is the answer where nothing names a game (the game's own
    // mod list), and only shader packs are asked.
    let old = glow_for(&index, &["0.1"]);
    assert_eq!(index.installable(&old, "26.4.1"), None);
    let hud = index.project("coords_hud").unwrap();
    assert!(index.installable_for(hud, "26.4.1", &["0.1"]).is_some());
    assert!(!needs_other_shader_api(hud, &hud.versions[0], &["0.1"]));
}

/// A `.hshader` of `files`, stored as they are: a pack this build's own packer wouldn't take.
fn hshader(path: &Path, files: &[(&str, &str)]) {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

/// A shader pack for a line the game serves and this build doesn't: this build's checker can't
/// read it, so the file's size, hash and declared id, version and line are what is held.
#[test]
fn a_shader_pack_for_a_line_only_the_game_serves_keeps_the_index_s_checks() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = |id: &str| {
        format!(
            "schema = 1\nid = \"{id}\"\nname = \"Glow\"\nversion = \"for-0.1\"\napi = \"0.1\"\n\
             [[post]]\nfile = \"post.wgsl\"\n"
        )
    };
    let listed = |index: &Index, path: &Path| {
        let mut glow = glow_for(index, &["0.1"]);
        glow.versions[0].file.size = std::fs::metadata(path).unwrap().len();
        glow.versions[0].file.sha256 = sha256_file(path).unwrap();
        glow
    };
    let index = sample();
    let good = dir.path().join("glow.hshader");
    let post = "fn post(input: PostInput) -> vec4<f32> { return input.color; }\n";
    hshader(
        &good,
        &[
            (horizon_shader_api::MANIFEST, &manifest("glow")),
            ("post.wgsl", post),
        ],
    );
    let glow = listed(&index, &good);
    let v = &glow.versions[0];
    assert_eq!(
        check_file_for(&index, &glow, v, &good, &["0.1"]),
        Ok(Trust::Unsigned)
    );
    assert_eq!(
        check_file_for(&index, &glow, v, &good, &["0.1", "0.2"]),
        Ok(Trust::Unsigned)
    );
    // A game that doesn't serve the line, and this build: the file goes to this build's check.
    for refused in [
        check_file_for(&index, &glow, v, &good, &["0.2"]),
        check_file(&index, &glow, v, &good),
    ] {
        let e = refused.unwrap_err();
        assert!(
            e.contains("needs shader API 0.1; this Horizon serves 0.2"),
            "{e}"
        );
    }
    let mut changed = glow.clone();
    changed.versions[0].file.sha256 = "0".repeat(64);
    let e = check_file_for(&index, &changed, &changed.versions[0], &good, &["0.1"]).unwrap_err();
    assert!(e.contains("SHA-256"), "{e}");

    let other = dir.path().join("other.hshader");
    hshader(
        &other,
        &[
            (horizon_shader_api::MANIFEST, &manifest("other")),
            ("post.wgsl", post),
        ],
    );
    let glow = listed(&index, &other);
    let e = check_file_for(&index, &glow, &glow.versions[0], &other, &["0.1"]).unwrap_err();
    assert!(e.contains("isn't what the index lists"), "{e}");

    let escaping = dir.path().join("escaping.hshader");
    hshader(
        &escaping,
        &[
            (horizon_shader_api::MANIFEST, &manifest("glow")),
            ("../post.wgsl", post),
        ],
    );
    let glow = listed(&index, &escaping);
    let e = check_file_for(&index, &glow, &glow.versions[0], &escaping, &["0.1"]).unwrap_err();
    assert!(e.contains("is not a plain path"), "{e}");
}

#[test]
fn shader_packs_pass_the_game_s_own_check() {
    let manifest = "schema = 1\nid = \"glow\"\nname = \"Glow\"\nversion = \"1.0.0\"\napi = \"0.2\"\n\
                    [[post]]\nfile = \"post.wgsl\"\n";
    let pack = |post: &str| {
        let files = [
            (horizon_shader_api::MANIFEST, manifest),
            ("post.wgsl", post),
        ]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
        horizon_shader_api::Pack::from_files(files)
            .unwrap()
            .package()
            .unwrap()
    };
    let dir = std::env::temp_dir().join(format!("horizon-mods-shader-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("glow-1.0.0.hshader");
    std::fs::write(
        &good,
        pack("fn post(input: PostInput) -> vec4<f32> { return input.color; }\n"),
    )
    .unwrap();
    let bad = dir.join("bad.hshader");
    std::fs::write(
        &bad,
        pack("fn post(input: PostInput) -> vec4<f32> { return input.color }\n"),
    )
    .unwrap();
    let facts = inspect(&Kind::Shader, &good);
    let refused = inspect(&Kind::Shader, &bad).unwrap_err();
    let not_a_pack = inspect(&Kind::Shader, &fixtures().join("cozy-1.0.0.hpack")).unwrap_err();
    std::fs::remove_dir_all(&dir).unwrap();
    let facts = facts.unwrap();
    assert_eq!(
        (
            facts.id.as_deref(),
            facts.version.as_deref(),
            facts.api.as_str()
        ),
        (Some("glow"), Some("1.0.0"), "0.2")
    );
    assert!(refused.contains("post.wgsl:1:"), "{refused}");
    assert!(
        not_a_pack.contains(horizon_shader_api::MANIFEST),
        "{not_a_pack}"
    );
    assert_eq!(Kind::Shader.extension(), Some("hshader"));
    assert!(open(&Kind::Shader).is_ok());
}

#[test]
fn only_mod_api_candidates_extend_beyond_the_two_pack_migrations() {
    let index = sample();
    let mut project = index.project("coords_hud").unwrap().clone();
    for source in ["26.4", "26.3"] {
        project.versions[0].game = source.into();
        project.kind = Kind::Mod;
        assert!(index.installable(&project, "26.4.1").is_some(), "{source}");
    }
    project.versions[0].game = "26.2".into();
    assert!(index.installable(&project, "26.4.1").is_none());
    assert!(project.versions[0].targets_explicitly(&project.kind, "26.4.1"));
    project.versions[0].game = "26.3".into();
    for kind in [
        Kind::Mod,
        Kind::NativeMod,
        Kind::ShaderPack,
        Kind::ResourcePack,
        Kind::DataPack,
    ] {
        project.kind = kind;
        assert!(
            index.installable(&project, "26.4.1").is_some(),
            "{:?}",
            project.kind
        );
        assert!(index.installable(&project, "26.5").is_none());
        assert_eq!(
            project.versions[0].targets_explicitly(&project.kind, "26.5"),
            project.kind == Kind::Mod
        );
    }
    project.kind = Kind::Modpack;
    assert!(index.installable(&project, "26.4.1").is_none());
    project.kind = Kind::Mod;
    project.versions[0].api = "0.1".into();
    assert!(index.installable(&project, "26.4.1").is_none());
    let mut shader = glow_for(&index, &["0.1"]);
    shader.versions[0].game = "26.3".into();
    assert!(index.installable_for(&shader, "26.4.1", &["0.2"]).is_none());
    assert!(index.installable_for(&shader, "26.4.1", &["0.1"]).is_some());
}

#[test]
fn the_signed_hud_is_a_candidate_for_explicit_selection_on_its_content_api() {
    let mut index = sample();
    let path = fixtures().join("coords_hud-0.1.0.hmod");
    let old = std::fs::read(&path).unwrap();
    for game in ["26.5", "27.1.2", "30.10"] {
        let p = index.project("coords_hud").unwrap();
        assert!(index.installable(p, game).is_none());
        let v = p
            .versions
            .iter()
            .find(|v| v.targets_explicitly(&p.kind, game))
            .unwrap();
        assert_eq!(check_file(&index, p, v, &path).unwrap(), Trust::Verified);
        assert_eq!(
            crate::Package::read(&path).unwrap().manifest.id,
            "coords_hud"
        );
    }
    assert_eq!(old, std::fs::read(&path).unwrap());
    let p = index.project("coords_hud").unwrap();
    for game in [
        "26.4",
        "1.21.11",
        "26.5-pre1",
        "027.1",
        "27..1",
        "27.2.0.0",
        "27",
        "dev",
    ] {
        assert!(
            !p.versions
                .iter()
                .any(|v| v.targets_explicitly(&p.kind, game)),
            "{game}"
        );
    }
    let v = &mut index.projects[0].versions[0];
    v.api = "0.1".into();
    assert!(!v.targets_explicitly(&Kind::Mod, "27.1"));
    v.api = format!("native-1/{}/{}", "a".repeat(40), "b".repeat(40));
    assert!(!v.targets(&Kind::NativeMod, "27.1"));
    assert!(v.targets_explicitly(&Kind::NativeMod, "27.1"));
    assert!(v.native_binary("other", "x86_64-pc-windows-msvc").is_err());
    v.api = "native-1/truncated".into();
    assert!(!v.targets_explicitly(&Kind::NativeMod, "27.1"));
}

/// A zip of `files` in `dir`, numbered like the pack helpers above.
fn notice_bundle(dir: &Path, n: usize, files: &[(&str, &str)]) -> PathBuf {
    use std::io::Write;
    let path = dir.join(format!("notice-{n}.zip"));
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    path
}

#[test]
fn a_permissive_licence_without_its_notice_warns_and_with_it_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut n = 0;
    let mut bundle = |files: &[(&str, &str)]| {
        n += 1;
        notice_bundle(dir.path(), n, files)
    };
    let plain = [("assets/x/lang/en_us.json", "{}")];
    // Every licence that requires its notice warns when the bundle has none.
    for licence in [
        "MIT",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "Apache-2.0",
        "ISC",
        "zlib",
    ] {
        let warning = license_notice_warning(licence, &bundle(&plain)).unwrap();
        assert!(warning.contains("warning"), "{warning}");
        assert!(warning.contains(licence), "{warning}");
    }
    // A notice file silences it, under any of the three names.
    for name in [
        "LICENSE",
        "LICENSE.md",
        "COPYING",
        "NOTICE.txt",
        "LICENSE-MIT",
        "LICENSE_MIT",
    ] {
        let files = [(name, "the text"), ("assets/x/lang/en_us.json", "{}")];
        assert_eq!(
            license_notice_warning("MIT", &bundle(&files)),
            None,
            "{name}"
        );
    }
    // The licence's own text in a source or text file silences it too.
    for (licence, name, text) in [
        (
            "MIT",
            "src/lib.rs",
            "// Copyright (c) 2026 Acme\n\
             // Permission is hereby granted, free of charge, to any person obtaining a copy\n",
        ),
        (
            "BSD-3-Clause",
            "README.md",
            "Redistribution and use in source and binary forms, with or without modification.\n",
        ),
        (
            "Apache-2.0",
            "src/main.rs",
            "// Licensed under the Apache License, Version 2.0 (the \"License\").\n",
        ),
        (
            "ISC",
            "src/lib.rs",
            "Permission to use, copy, modify, and/or distribute this software for any purpose \
             with or without fee is hereby granted.\n",
        ),
        // The older ISC wording, without "and/or".
        (
            "ISC",
            "src/lib.rs",
            "Permission to use, copy, modify, and distribute this software for any purpose \
             with or without fee is hereby granted, provided that the above copyright notice \
             and this permission notice appear in all copies.\n",
        ),
        (
            "zlib",
            "src/lib.rs",
            "This software is provided 'as-is', without any express or implied warranty.\n",
        ),
    ] {
        assert_eq!(
            license_notice_warning(licence, &bundle(&[(name, text)])),
            None,
            "{licence}"
        );
    }
    // A licence name alone is not the notice: a manifest saying `license = "MIT"` warns.
    let manifest = bundle(&[("horizon-mod.toml", "id = \"x\"\nlicense = \"MIT\"\n")]);
    assert!(license_notice_warning("MIT", &manifest).is_some());
    // Lookalike asset names are not notice files, binary or not.
    for name in ["license_plate.png", "notice_board.json", "LICENSE.png"] {
        let files = [(name, "{}")];
        assert!(
            license_notice_warning("MIT", &bundle(&files)).is_some(),
            "{name}"
        );
    }
}

#[test]
fn only_a_permissive_licence_in_the_expression_warns() {
    let dir = tempfile::tempdir().unwrap();
    let bare = notice_bundle(dir.path(), 1, &[("assets/x/lang/en_us.json", "{}")]);
    // An expression naming a permissive licence warns, whichever side it is on.
    for licence in [
        "MIT OR Apache-2.0",
        "(MIT OR GPL-3.0-only)",
        "Apache-2.0 WITH LLVM-exception",
    ] {
        let warning = license_notice_warning(licence, &bare).unwrap();
        assert!(warning.contains(licence), "{warning}");
    }
    // Copyleft, proprietary and undeclared licences never warn.
    for licence in [
        "GPL-3.0-only",
        "LGPL-2.1-or-later",
        "LicenseRef-Proprietary",
        "",
    ] {
        assert_eq!(license_notice_warning(licence, &bare), None, "{licence}");
    }
    // The Apache text silences an `MIT OR Apache-2.0` bundle: either side's notice is in it.
    let apache = notice_bundle(
        dir.path(),
        2,
        &[(
            "src/lib.rs",
            "// Licensed under the Apache License, Version 2.0.\n",
        )],
    );
    assert_eq!(license_notice_warning("MIT OR Apache-2.0", &apache), None);
    // The MIT text opens its warranty like zlib's does, but it is not zlib's notice.
    let mit = notice_bundle(
        dir.path(),
        3,
        &[(
            "src/lib.rs",
            "// Permission is hereby granted, free of charge, to any person obtaining a copy\n\
             // THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED.\n",
        )],
    );
    assert_eq!(license_notice_warning("MIT", &mit), None);
    assert!(license_notice_warning("zlib", &mit).is_some());
}

#[test]
fn wasm_metadata_is_inspected_and_filtered_from_index() {
    let dir = tempfile::tempdir().unwrap();
    let dylink = r#"(@custom "dylink.0" "\01\04\00\00\00\00")"#;
    let exports = r#"(func (export "horizon_layout")) (func (export "horizon_in")) (func (export "horizon_hook"))"#;
    let write_wasm_hmod = |file: &str, version: &str, imports: &str, uses: Option<&[u8]>| {
        let module = wat::parse_str(format!(
            r#"(module {dylink} (import "env" "memory" (memory 1)) {imports} {exports})"#
        ))
        .unwrap();
        let manifest = format!(
            "id = \"zoom\"\nname = \"Zoom\"\nversion = \"{version}\"\napi = \"0.2\"\n\
             capabilities = [\"registries\"]\n[wasm]\nsha512 = \"{}\"\ntoolchain = \"1.99.1\"\n",
            crate::manifest::sha512_of(&module)
        );
        // Source that names no call at all: it never stands in for the list.
        let mut files: Vec<(&str, &[u8])> = vec![
            ("mod.wasm", &module),
            ("Cargo.toml", b"[package]\nname = 'zoom'\n"),
            ("src/lib.rs", b"fn other() {}"),
        ];
        if let Some(uses) = uses {
            files.push((mod_surface::uses::USES_FILE, uses));
        }
        let bytes = Package::write_files(&manifest, &files).unwrap();
        let path = dir.path().join(file);
        std::fs::write(&path, bytes).unwrap();
        path
    };

    let uses_json = serde_json::json!({
        "schema": mod_surface::uses::USES_SCHEMA,
        "made_for": "abc1234",
        "entries": [],
    })
    .to_string();
    let uses_clipboard = serde_json::json!({
        "schema": mod_surface::uses::USES_SCHEMA,
        "made_for": "abc1234",
        "entries": [{"id": "method:ClientHost::clipboard_text", "hash": "00"}],
    })
    .to_string();
    const CLIPBOARD: &str = r#"(import "horizon" "host" (func))
           (import "horizon" "Host::level#00000000000000ff" (func))
           (import "horizon" "ClientHost::clipboard_text#00000000000000ff" (func))"#;
    let denied = write_wasm_hmod(
        "zoom-3.0.3.hmod",
        "3.0.3",
        CLIPBOARD,
        Some(uses_clipboard.as_bytes()),
    );
    let linked_only = write_wasm_hmod(
        "zoom-3.0.6.hmod",
        "3.0.6",
        CLIPBOARD,
        Some(uses_json.as_bytes()),
    );
    let legacy = write_wasm_hmod(
        "zoom-3.0.2.hmod",
        "3.0.2",
        r#"(import "horizon" "host" (func))"#,
        None,
    );
    let logging_only = write_wasm_hmod(
        "zoom-3.0.5.hmod",
        "3.0.5",
        r#"(import "horizon" "host" (func))
           (import "horizon" "host_reply" (func))"#,
        Some(uses_json.as_bytes()),
    );
    let clean = write_wasm_hmod(
        "zoom-3.0.4.hmod",
        "3.0.4",
        r#"(import "horizon" "host" (func))
           (import "horizon" "Host::level#00000000000000ff" (func))"#,
        None,
    );

    let denied_facts = inspect(&Kind::Mod, &denied).unwrap();
    assert_eq!(
        denied_facts.wasm,
        Some(Wasm {
            denied_calls: vec!["ClientHost::clipboard_text".into()],
            unused_denied_calls: Vec::new(),
            legacy_transport: false,
            sdk: Some("abc1234".into()),
        })
    );
    // Every mod of an older SDK links the call. One whose source never uses it is refused only by a
    // game that judges a mod by its imports.
    let linked_only_facts = inspect(&Kind::Mod, &linked_only).unwrap().wasm.unwrap();
    assert_eq!(
        linked_only_facts.denied_calls,
        ["ClientHost::clipboard_text"]
    );
    assert_eq!(linked_only_facts.incompatible_with(true), None);
    assert!(linked_only_facts.incompatible_with(false).is_some());
    let legacy_facts = inspect(&Kind::Mod, &legacy).unwrap();
    assert_eq!(
        legacy_facts.wasm,
        Some(Wasm {
            denied_calls: Vec::new(),
            unused_denied_calls: Vec::new(),
            legacy_transport: true,
            sdk: None,
        })
    );
    let logging_only_facts = inspect(&Kind::Mod, &logging_only).unwrap();
    assert_eq!(
        logging_only_facts.wasm,
        Some(Wasm {
            denied_calls: Vec::new(),
            unused_denied_calls: Vec::new(),
            legacy_transport: false,
            sdk: Some("abc1234".into()),
        })
    );
    assert_eq!(
        logging_only_facts.wasm.as_ref().unwrap().incompatible(),
        None
    );
    // A package that doesn't say what it uses, or not readably, counts as using all it imports.
    for uses in [None, Some(&b"{"[..])] {
        let unlisted = write_wasm_hmod("zoom-3.0.7.hmod", "3.0.7", CLIPBOARD, uses);
        assert!(Package::used_calls(&unlisted).is_none());
        let facts = inspect(&Kind::Mod, &unlisted).unwrap().wasm.unwrap();
        assert!(facts.incompatible_with(true).is_some());
        assert!(facts.incompatible_with(false).is_some());
    }
    let clean_facts = inspect(&Kind::Mod, &clean).unwrap();
    assert_eq!(clean_facts.wasm, Some(Wasm::default()));

    let mut index = sample();
    let base = index.project("coords_hud").unwrap().clone();
    let make_version = |ver: &str, path: &Path, wasm: Option<Wasm>| Version {
        version: ver.into(),
        api: "0.2".into(),
        side: Some(Side::Client),
        capabilities: vec![Capability::Registries].into(),
        game: "26.3".into(),
        wasm,
        file: File {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            url: format!(
                "https://github.com/horizon-rust/horizon-mods/releases/download/zoom-{ver}/zoom-{ver}.hmod"
            ),
            size: std::fs::metadata(path).unwrap().len(),
            sha256: sha256_file(path).unwrap(),
            signature: None,
        },
        ..base.versions[0].clone()
    };
    let project = Project {
        id: "zoom".into(),
        name: "Zoom".into(),
        key: None,
        versions: vec![
            make_version("3.0.3", &denied, denied_facts.wasm.clone()),
            make_version("3.0.2", &legacy, legacy_facts.wasm.clone()),
            make_version("3.0.4", &clean, clean_facts.wasm.clone()),
        ],
        ..base
    };
    index.projects.push(project);

    // Round-trip preserves `wasm` on Wasm versions and omits it on non-Wasm versions.
    let json = serde_json::to_string(&index).unwrap();
    let reparsed = Index::parse(&json).unwrap();
    assert_eq!(reparsed, index);
    assert!(
        reparsed.project("coords_hud").unwrap().versions[0]
            .wasm
            .is_none()
    );

    // `installable` skips both denied-call and legacy-transport versions and picks the clean one.
    let zoom = reparsed.project("zoom").unwrap();
    assert_eq!(
        reparsed
            .installable(zoom, "26.4.1")
            .map(|v| v.version.as_str()),
        Some("3.0.4")
    );

    // Backward compatibility: an older index entry omitting `wasm` still passes `check_file`.
    let mut legacy_entry = zoom.versions[2].clone();
    legacy_entry.wasm = None;
    check_file(&reparsed, zoom, &legacy_entry, &clean).unwrap();
}

#[test]
fn missing_dependency_flags_releases_whose_required_dependency_has_no_installable_build() {
    let mut index = sample();
    let template = index.project("coords_hud").unwrap().clone();

    let mut lib = template.clone();
    lib.id = "core_lib".into();
    lib.name = "Core Lib".into();
    lib.versions[0].version = "2.0.0".into();
    lib.versions[0].game = "27.1".into(); // future release, not installable for 26.4.1

    let mut app = template.clone();
    app.id = "my_app".into();
    app.name = "My App".into();
    app.versions[0].game = "26.4.1".into();
    app.versions[0].dependencies = vec![Requirement {
        id: "core_lib".into(),
        version: "^2.0".into(),
        sha256: String::new(),
    }];

    index.projects = vec![lib, app];
    let app_ref = index.project("my_app").unwrap();
    assert_eq!(
        index.missing_dependency(app_ref, &app_ref.versions[0], "26.4.1"),
        Some(MissingDependency {
            id: "core_lib".into(),
            name: Some("Core Lib".into()),
            version: "^2.0".into(),
            reason: DependencyFailure::Incompatible("2.0.0".into()),
        })
    );
    assert!(index.installable(app_ref, "26.4.1").is_none());

    // Once the dependency ships an installable build in range, the dependent becomes installable.
    let mut good_lib_v = index.projects[0].versions[0].clone();
    good_lib_v.version = "2.1.0".into();
    good_lib_v.game = "26.4.1".into();
    index.projects[0].versions.insert(0, good_lib_v);
    let app_ref = index.project("my_app").unwrap();
    assert_eq!(
        index.missing_dependency(app_ref, &app_ref.versions[0], "26.4.1"),
        None
    );
    assert_eq!(
        index
            .installable(app_ref, "26.4.1")
            .map(|v| v.version.as_str()),
        Some(app_ref.versions[0].version.as_str())
    );

    // Revoking the only matching build of the dependency flags the dependent again.
    let lib_sha = index.projects[0].versions[0].file.sha256.clone();
    index.revoked.push(Revoked {
        id: "core_lib".into(),
        sha256: Some(lib_sha),
        reason: "broken".into(),
        date: "2026-12-22".into(),
    });
    let app_ref = index.project("my_app").unwrap();
    assert!(
        index
            .missing_dependency(app_ref, &app_ref.versions[0], "26.4.1")
            .is_some()
    );
    assert!(index.installable(app_ref, "26.4.1").is_none());
}

#[test]
fn missing_dependency_checks_cycles_and_shares_completed_answers() {
    let mut index = sample();
    let template = index.project("coords_hud").unwrap().clone();
    let release = |id: &str, version: &str, game: &str, needs: &[(&str, &str)]| {
        let mut p = template.clone();
        p.id = id.into();
        p.name = id.into();
        p.versions.truncate(1);
        p.versions[0].version = version.into();
        p.versions[0].game = game.into();
        p.versions[0].file.sha256 = sha256(format!("{id} {version}").as_bytes());
        p.versions[0].dependencies = needs
            .iter()
            .map(|(id, version)| Requirement {
                id: (*id).into(),
                version: (*version).into(),
                sha256: String::new(),
            })
            .collect();
        p
    };

    // A/1 needs B, which needs an A/2 that has no build for this game.
    let mut a = release("a", "1.0.0", "26.4.1", &[("b", "^1")]);
    let future = release("a", "2.0.0", "27.1", &[]).versions.remove(0);
    a.versions.push(future);
    index.projects = vec![a, release("b", "1.0.0", "26.4.1", &[("a", "^2")])];
    assert!(index.installable(&index.projects[0], "26.4.1").is_none());

    // A failed candidate queued core 2. The older candidate needs core 1
    // instead: the queued version from the discarded branch must not leak.
    let mut lib = release("lib", "1.1.0", "26.4.1", &[("core", "^2"), ("gone", "*")]);
    let older = release("lib", "1.0.0", "26.4.1", &[("core", "^1")]);
    lib.versions.extend(older.versions);
    let mut core = release("core", "2.0.0", "26.4.1", &[]);
    core.versions
        .extend(release("core", "1.0.0", "26.4.1", &[]).versions);
    index.projects = vec![release("app", "1", "26.4.1", &[("lib", "^1")]), lib, core];
    assert!(index.installable(&index.projects[0], "26.4.1").is_some());

    // A requirement in a later sibling narrows App's original choice. Core 1
    // satisfies both unless another installation already pinned Core 2.
    let mut core = release("core", "2.0.0", "26.4.1", &[]);
    core.versions
        .extend(release("core", "1.0.0", "26.4.1", &[]).versions);
    index.projects = vec![
        release("app", "1", "26.4.1", &[("core", "*"), ("lib", "*")]),
        release("lib", "1.0.0", "26.4.1", &[("core", "^1")]),
        core,
    ];
    let app = &index.projects[0];
    assert!(index.installable(app, "26.4.1").is_some());
    let fixed = HashMap::from([("core", &index.projects[2].versions[0])]);
    let missing = index
        .missing_dependency_with(app, &app.versions[0], &|_, _| true, Some(&fixed))
        .unwrap();
    assert_eq!(missing.id, "core");
    assert_eq!(missing.reason, DependencyFailure::Conflict("2.0.0".into()));

    // Two shared dependencies a level: 2^30 paths, each build checked once.
    index.projects = (0..60)
        .map(|i| {
            let next = [format!("p{}", i / 2 * 2 + 2), format!("p{}", i / 2 * 2 + 3)];
            let needs: Vec<(&str, &str)> = next
                .iter()
                .filter(|_| i < 58)
                .map(|id| (id.as_str(), ""))
                .collect();
            release(&format!("p{i}"), "1.0.0", "26.4.1", &needs)
        })
        .collect();
    assert!(index.installable(&index.projects[0], "26.4.1").is_some());
}

#[test]
fn check_release_dependencies_rejects_missing_unsatisfied_and_revoked_providers() {
    let dir = std::env::temp_dir().join(format!("horizon-dep-precheck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let lib_sha = "1".repeat(64);
    let lib_entry = registry::Entry {
        id: "core_lib".into(),
        kind: Kind::Mod,
        repo: None,
        name: "Core Lib".into(),
        summary: "Library".into(),
        description: String::new(),
        authors: vec!["Horizon".into()],
        owners: vec!["horizon".into()],
        owner_ids: Vec::new(),
        companion_of: None,
        license: "MIT".into(),
        source: "https://github.com/horizon-rust/core-lib".into(),
        icon: None,
        categories: Vec::new(),
        tags: Vec::new(),
        screenshots: Vec::new(),
        key: None,
        versions: vec![registry::EntryVersion {
            native_binaries: Vec::new(),
            version: "1.2.0".into(),
            published: "2026-12-01".into(),
            game: "26.4.1".into(),
            file: "core_lib-1.2.0.hmod".into(),
            sha256: lib_sha.clone(),
            signature: None,
            changelog: String::new(),
        }],
    };
    let mut version = sample().projects[0].versions[0].clone();
    version.dependencies = vec![Requirement {
        id: "core_lib".into(),
        version: "^1.0".into(),
        sha256: String::new(),
    }];

    // Missing provider is rejected.
    let err = registry::check_release_dependencies(&dir, &[], &[], &version).unwrap_err();
    assert!(err.contains("not in the registry"), "{err}");

    // Present, non-revoked provider in range passes.
    registry::check_release_dependencies(&dir, std::slice::from_ref(&lib_entry), &[], &version)
        .unwrap();

    // Out-of-range version requirement is rejected.
    version.dependencies[0].version = "^2.0".into();
    let err =
        registry::check_release_dependencies(&dir, std::slice::from_ref(&lib_entry), &[], &version)
            .unwrap_err();
    assert!(err.contains("no published version"), "{err}");

    // Revoked matching provider is rejected.
    version.dependencies[0].version = "^1.0".into();
    let revoked = vec![Revoked {
        id: "core_lib".into(),
        sha256: Some(lib_sha),
        reason: "security".into(),
        date: "2026-12-22".into(),
    }];
    let err = registry::check_release_dependencies(
        &dir,
        std::slice::from_ref(&lib_entry),
        &revoked,
        &version,
    )
    .unwrap_err();
    assert!(err.contains("taken down"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}
