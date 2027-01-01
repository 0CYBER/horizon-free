use super::super::wasm::tests::{on_build, on_build_for_game, registry, registry_of, NEW, OLD};
use super::super::{install_version, Files};
use super::*;
use std::fs;

fn report(mods: Mods) -> String {
    use crate::held_update::{lines, Check, State, Waiting};
    let check = Check {
        on: "old".into(),
        to: "new".into(),
        mods,
        worlds: vec![],
    };
    lines(&Waiting {
        id: "fixture".into(),
        name: "Fixture".into(),
        on: check.on.clone(),
        to: check.to.clone(),
        state: State::Ask(check),
    })
    .join("\n")
}

/// Writes content mod `id`, which needs `versions` of `on`, and turns it on.
fn needs(home: &Path, id: &str, on: &str, versions: &str) {
    let manifest = format!(
        "id = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n[dependencies]\n{on} = \"{versions}\"\n"
    );
    let bytes = Package::write_files(&manifest, &[]).unwrap();
    fs::write(home.join(format!("horizon-mods/{id}.hmod")), bytes).unwrap();
    crate::browser::java::set_enabled(home, id, true).unwrap();
}

#[test]
fn a_build_that_refuses_an_installed_mod_names_the_version_that_fits_or_leaves_it_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = registry(dir.path());
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let loaded = |index: &index::Index| {
        let index = index.clone();
        move || {
            Ok(Loaded {
                index: std::sync::Arc::new(index.clone()),
                files: Files::LOCAL,
                at: std::time::Instant::now(),
            })
        }
    };
    let check = |index: &index::Index| check_from(&home, true, false, loaded(index)).unwrap();
    on_build(dir.path(), OLD, || {
        let p = &index.projects[0];
        install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
        needs(&home, "addon", "coords_hud", "*");
        let mods = check(&index);
        assert!(report(mods.clone()).contains("addon: Fits"));
        assert_eq!((mods.total, mods.fitting, mods.unfit), (2, vec![], vec![]));
    });
    let file = home.join("horizon-mods/coords_hud.hmod");
    let ours = fs::read(&file).unwrap();
    on_build(dir.path(), NEW, || {
        let mods = check(&index);
        assert_eq!(mods.unfit, []);
        // The build sees the Wasm dependency graph it will actually play, while
        // the installed version is unchanged until the transaction commits.
        let out = tempfile::tempdir().unwrap();
        native_after_from(&home, true, &mods, &loaded(&index), out.path(), &|| Ok(())).unwrap();
        let staged = out.path().join("horizon-mods/coords_hud.hmod");
        assert_eq!(Package::read(&staged).unwrap().manifest.version, "2.0.0");
        assert_eq!(fs::read(&file).unwrap(), ours);
        let fitting = &mods.fitting[0];
        assert_eq!(
            (fitting.from.as_str(), fitting.to.as_str(), fitting.drops),
            ("1.0.0", "2.0.0", false)
        );
    });
    // Without a version that fits, the mod is left out, and with it the one that needs it.
    index.projects[0].versions.remove(0);
    on_build(dir.path(), NEW, || {
        let mods = check(&index);
        assert_eq!(mods.fitting, []);
        let ids: Vec<_> = mods.unfit.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["coords_hud", "addon"]);
        assert!(mods.unfit[1].why.contains("doesn't fit"));
        // One that is turned off isn't asked about.
        crate::browser::java::set_enabled(&home, "coords_hud", false).unwrap();
        assert_eq!(check(&index).unfit, []);
    });
    assert_eq!(fs::read(&file).unwrap(), ours);
}

#[test]
fn an_older_version_is_never_taken_along_with_the_game() {
    let dir = tempfile::tempdir().unwrap();
    let index = registry(dir.path());
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let p = &index.projects[0];
    on_build(dir.path(), NEW, || {
        install_version(&index, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
    });
    on_build(dir.path(), OLD, || {
        let mods = check_from(&home, true, false, || {
            Ok(Loaded {
                index: std::sync::Arc::new(index.clone()),
                files: Files::LOCAL,
                at: std::time::Instant::now(),
            })
        })
        .unwrap();
        assert_eq!(mods.fitting, []);
        assert_eq!(mods.unfit[0].id, "coords_hud");
    });
}

#[test]
fn an_unpacked_mod_must_fit_before_its_instance_can_follow_the_new_build() {
    let dir = tempfile::tempdir().unwrap();
    let index = registry(dir.path());
    let home = dir.path().join("profile");
    let project = home.join("horizon-mods/checkout");
    fs::create_dir_all(&project).unwrap();
    let source = dir.path().join(&index.projects[0].versions[1].file.name);
    zip::ZipArchive::new(fs::File::open(source).unwrap())
        .unwrap()
        .extract(&project)
        .unwrap();
    crate::browser::java::set_enabled(&home, "coords_hud", true).unwrap();
    let check = || check_from(&home, true, true, || Err("offline".into())).unwrap();
    on_build(dir.path(), OLD, || {
        let mods = check();
        assert_eq!(mods.total, 1);
        assert!(mods.unfit.is_empty());
    });
    on_build(dir.path(), NEW, || {
        let mods = check();
        assert!(mods.fitting.is_empty());
        assert_eq!(mods.unfit[0].id, "coords_hud");
    });
}

/// An outage leaves open whether a mod that doesn't load has a version that does: that is no
/// "left out", and the registry's next answer decides.
#[test]
fn a_registry_outage_is_not_a_mod_without_a_version_that_fits() {
    use horizon_release_sign::dist;
    let dir = tempfile::tempdir().unwrap();
    let mut index = registry(dir.path());
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    on_build(dir.path(), OLD, || {
        let p = &index.projects[0];
        install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
    });
    let check = |index: &index::Index, files: Files| {
        check_from(&home, true, false, || {
            Ok(Loaded {
                index: std::sync::Arc::new(index.clone()),
                files: files.clone(),
                at: std::time::Instant::now(),
            })
        })
    };
    on_build(dir.path(), NEW, || {
        let refused = check_from(&home, true, false, || Err("no connection".into())).unwrap_err();
        assert!(refused.contains("no connection"), "{refused}");
        assert_eq!(check(&index, Files::LOCAL).unwrap().fitting.len(), 1);
        // The registry answers, but nothing answers for the version's file.
        index.projects[0].versions[0].file.url = "https://127.0.0.1:1/coords_hud.hmod".into();
        let list = dist::List {
            epoch: 1,
            seq: 1,
            digest: String::new(),
            issued_at: None,
            body: dist::Body::Registry(dist::Registry {
                index: dist::Pin {
                    sha256: String::new(),
                    size: 0,
                },
                bases: vec!["https://127.0.0.1:1/{file}".into()],
            }),
            bytes: Vec::new(),
        };
        let files = Files {
            local: false,
            list: Some(super::super::list::Verified::of(&list).unwrap()),
        };
        let refused = check(&index, files).unwrap_err();
        assert!(refused.contains("No connection"), "{refused}");
        // An answer without such a version decides: it is left out.
        index.projects[0].versions.remove(0);
        let mods = check(&index, Files::LOCAL).unwrap();
        assert_eq!(mods.unfit[0].id, "coords_hud");
        assert_eq!(mods.fitting, []);
    });
}

/// The versions that come along with a game update are installed all together or not at all, and a
/// mod that needs one that failed is left out with it.
#[test]
fn a_failed_version_leaves_every_file_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = registry(dir.path());
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    on_build(dir.path(), OLD, || {
        let p = &index.projects[0];
        install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
        needs(&home, "addon", "coords_hud", "*");
    });
    let file = home.join("horizon-mods/coords_hud.hmod");
    let ours = fs::read(&file).unwrap();
    let load = |index: &index::Index| {
        Ok(Loaded {
            index: std::sync::Arc::new(index.clone()),
            files: Files::LOCAL,
            at: std::time::Instant::now(),
        })
    };
    on_build(dir.path(), NEW, || {
        let mods = check_from(&home, true, false, || load(&index)).unwrap();
        let install = |index: &index::Index, shown: &Mods, before: Before<'_>| {
            install_all(
                &home,
                true,
                shown,
                &|| load(index),
                before,
                &|_, _| {},
                &|| Ok(()),
            )
        };
        let never = |_: &Mods| panic!("nothing to install");
        // The worlds' backup fails, after the download and before any change.
        let full = || NotInstalled::Stopped("no space".into());
        assert_eq!(install(&index, &mods, &|_| Err(full())), Err(full()));
        assert_eq!(fs::read(&file).unwrap(), ours);
        // The file is gone: no backup is made for nothing.
        let url = index.projects[0].versions[0].file.url.clone();
        index.projects[0].versions[0].file.url = "file:///nowhere/coords_hud.hmod".into();
        let Err(NotInstalled::Failed(failed)) = install(&index, &mods, &never) else {
            panic!("didn't fail");
        };
        assert_eq!(failed[0].0, "coords_hud");
        assert_eq!(fs::read(&file).unwrap(), ours);
        let left = without(&home, &mods, &failed).unwrap();
        assert_eq!(left.fitting, []);
        let ids: Vec<_> = left.unfit.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["coords_hud", "addon"]);
        // Going on without it is a plan of its own, also once the version could be had again.
        index.projects[0].versions[0].file.url = url;
        assert_eq!(install(&index, &left, &|_| Ok(())), Ok(()));
        // A missing compatibility list can leave the same failed replacement untested.
        let mut unknown = mods.clone();
        unknown
            .checked
            .iter_mut()
            .find(|m| m.id == "coords_hud")
            .unwrap()
            .untested = true;
        let skipped = without(&home, &unknown, &failed).unwrap();
        assert_eq!(install(&index, &skipped, &|_| Ok(())), Ok(()));
        assert_eq!(fs::read(&file).unwrap(), ours);

        // Only what the player was shown is installed, over what it was shown for.
        for change in [
            |m: &mut Fitting| m.to = "1.9.0".into(),
            |m: &mut Fitting| m.from = "0.9.0".into(),
            |m: &mut Fitting| m.sha256 = "0".repeat(64),
        ] {
            let mut other = mods.clone();
            change(&mut other.fitting[0]);
            let done = install(&index, &other, &never);
            assert_eq!(done, Err(NotInstalled::Changed(Box::new(mods.clone()))));
        }
        assert_eq!(fs::read(&file).unwrap(), ours);
        install(&index, &mods, &|_| Ok(())).unwrap();
        assert_ne!(fs::read(&file).unwrap(), ours);
    });
}

type Before<'a> = &'a dyn Fn(&Mods) -> Result<(), NotInstalled>;

#[test]
fn follower_distinguishes_verified_older_native_mods_from_legacy_pairs() {
    use super::super::fit::tests::{on_build, package_for_game, uses};

    let dir = tempfile::tempdir().unwrap();
    for (game, needs_consent) in [("26.2", true), ("26.3", false)] {
        let root = dir.path().join(game);
        let home = root.join("profile");
        let native = home.join(crate::native_mods::INSTALLED);
        fs::create_dir_all(&native).unwrap();
        package_for_game(
            "coords_hud",
            &root,
            "1.0.0",
            uses("fn:give", "same"),
            "",
            game,
        );
        fs::rename(root.join("1.0.0.hmod"), native.join("coords_hud.hmod")).unwrap();
        crate::browser::java::set_enabled(&home, "coords_hud", true).unwrap();

        on_build(&root, "same", || {
            let plan = check_from(&home, true, true, || {
                panic!("an installed mod already fits")
            })
            .unwrap();
            assert!(plan.fitting.is_empty());
            assert!(plan.unfit.is_empty());
            assert_eq!(plan.unchanged().count(), 1);
            assert_eq!(
                plan.earlier_releases().next().map(|(_, game)| game),
                needs_consent.then_some(game)
            );
        });
    }
}

#[test]
fn follower_uses_the_target_release_for_content_and_wasm_consent() {
    let dir = tempfile::tempdir().unwrap();
    for wasm in [false, true] {
        let root = dir.path().join(if wasm { "wasm" } else { "content" });
        let home = root.join("profile");
        fs::create_dir_all(&home).unwrap();
        let mut index = registry_of(&root, false, [("1.0.0", NEW)]);
        let project = &mut index.projects[0];
        let source = &mut project.versions[0];
        source.game = "26.3".into();
        if !wasm {
            let manifest = "id='coords_hud'\nname='HUD'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n";
            let bytes = Package::write_files(manifest, &[]).unwrap();
            fs::write(root.join(&source.file.name), &bytes).unwrap();
            source.file.size = bytes.len() as u64;
            source.file.sha256 = index::sha256(&bytes);
        }
        let project = &index.projects[0];
        let source = &project.versions[0];
        on_build(&root, NEW, || {
            install_version(&index, &Files::LOCAL, project, source, &home, &|_, _| {}).unwrap();
        });
        crate::browser::java::set_enabled(&home, "coords_hud", true).unwrap();

        let load = || {
            Ok(Loaded {
                index: std::sync::Arc::new(index.clone()),
                files: Files::LOCAL,
                at: std::time::Instant::now(),
            })
        };
        for (target, later) in [("26.4.1", false), ("27.1", true)] {
            on_build_for_game(&root, NEW, target, || {
                let plan = check_from(&home, true, true, load).unwrap();
                assert_eq!(plan.unchanged().count(), 1);
                assert_eq!(
                    plan.earlier_releases().next().map(|(_, game)| game),
                    later.then_some("26.3"),
                );
            });
        }
    }
}

/// Adds content mod `library` to the registry, which loads on both builds, and makes `coords_hud`
/// 2.0.0 need its 2.0.0. Both are installed in `home` as 1.0.0.
fn with_library(dir: &Path, index: &mut index::Index, home: &Path) {
    let mut library = index.projects[0].clone();
    library.id = "library".into();
    library.name = "Library".into();
    for v in library.versions.iter_mut() {
        let manifest = format!(
            "id = \"library\"\nname = \"Library\"\nversion = \"{}\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n",
            v.version
        );
        let bytes = Package::write_files(&manifest, &[]).unwrap();
        v.file.name = format!("library-{}.hmod", v.version);
        let path = dir.join(&v.file.name);
        fs::write(&path, &bytes).unwrap();
        v.file.url = format!("file://{}", path.display());
        v.file.size = bytes.len() as u64;
        v.file.sha256 = index::sha256(&bytes);
    }
    index.projects[0].versions[0].requires = vec![index::Requirement {
        id: "library".into(),
        version: "2.0.0".into(),
        sha256: library.versions[0].file.sha256.clone(),
    }];
    index.projects.push(library);
    on_build(dir, OLD, || {
        for p in &index.projects[..] {
            if ["coords_hud", "library"].contains(&p.id.as_str()) {
                let old = &p.versions[1];
                install_version(index, &Files::LOCAL, p, old, home, &|_, _| {}).unwrap();
            }
        }
    });
}

/// A library that a fitting version replaces is part of what the player is asked, and goes with
/// the mod that needs it.
#[test]
fn a_library_that_is_replaced_too_is_part_of_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = registry(dir.path());
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    with_library(dir.path(), &mut index, &home);
    on_build(dir.path(), NEW, || {
        let load = || {
            Ok(Loaded {
                index: std::sync::Arc::new(index.clone()),
                files: Files::LOCAL,
                at: std::time::Instant::now(),
            })
        };
        let mods = check_from(&home, true, false, load).unwrap();
        let mut planned: Vec<_> = (mods.fitting.iter())
            .map(|m| (m.id.as_str(), m.from.as_str(), m.to.as_str(), m.wanted))
            .collect();
        planned.sort();
        let both = [
            ("coords_hud", "1.0.0", "2.0.0", true),
            ("library", "1.0.0", "2.0.0", false),
        ];
        assert_eq!(planned, both);
        let failed = [("coords_hud".to_owned(), "no space".to_owned())];
        assert_eq!(without(&home, &mods, &failed).unwrap().fitting, []);
        // A plan that didn't say so isn't what the player agreed to.
        let mut untold = mods.clone();
        untold.fitting.retain(|m| m.wanted);
        let done = install_all(
            &home,
            true,
            &untold,
            &load,
            &|_| panic!(),
            &|_, _| {},
            &|| Ok(()),
        );
        assert_eq!(done, Err(NotInstalled::Changed(Box::new(mods))));
    });
}

/// The build's SDK is here, but not what tells whether the game code the mod changes is the same:
/// that isn't known, and no reason to move on.
#[test]
fn a_mod_that_cannot_be_compared_now_is_not_taken_to_load() {
    use super::super::fit::tests::{game_data, native_table, PIN, PLAYED};
    use crate::native_mods::sdk_cache::LocalFit;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("profile");
    let mods = home.join(crate::native_mods::INSTALLED);
    fs::create_dir_all(&mods).unwrap();
    let uses = serde_json::json!({
        "schema": horizon_platform::mod_package::mod_surface::uses::USES_SCHEMA,
        "made_for": PIN,
        "entries": [{"id": "game:fn:game::tick", "hash": "right"}],
    });
    native_table(dir.path(), "1.0.0", Some(uses.to_string()));
    fs::copy(dir.path().join("1.0.0.hmod"), mods.join("coords_hud.hmod")).unwrap();
    crate::browser::java::set_enabled(&home, "coords_hud", true).unwrap();
    let check = |archive: Option<&[u8]>| {
        let mut found = None;
        crate::game_shader_api::tests::with_game(&[], || {
            let sdk = dir.path().join(format!("sdk-{}", archive.is_some()));
            let build = LocalFit::registry_sdk(&sdk, PLAYED, "same", archive);
            if archive.is_some() {
                let data = horizon_platform::mod_package::build_data::ARCHIVE;
                fs::remove_file(sdk.join("kept").join(PLAYED).join(data)).unwrap();
            }
            let target = crate::game_shader_api::wasm_target().unwrap();
            target.plays_native(build);
            let follower = check_from(&home, true, true, || Err("no connection".into())).unwrap();
            assert!(report(follower).contains("HUD: it changes the game's own code"));
            found = Some(check_from(&home, true, false, || {
                Err("no connection".into())
            }));
        });
        found.unwrap()
    };
    assert!(check(Some(&game_data())).is_err());
    // A build published without it never can tell: that is asked.
    assert_eq!(check(None).unwrap().unfit[0].id, "coords_hud");
}

/// No published SDK means untested. Leave the file and its dependents alone.
#[test]
fn a_wasm_mod_from_an_unpublished_sdk_is_untested() {
    let unpublished = "3333333333333333333333333333333333333333";
    let dir = tempfile::tempdir().unwrap();
    let versions = [("2.0.0", unpublished), ("1.0.0", unpublished)];
    let index = registry_of(dir.path(), false, versions);
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    on_build(dir.path(), NEW, || {
        let p = &index.projects[0];
        install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
        let load = || {
            Ok(Loaded {
                index: std::sync::Arc::new(index.clone()),
                files: Files::LOCAL,
                at: std::time::Instant::now(),
            })
        };
        let mods = check_from(&home, true, false, load).unwrap();
        assert_eq!(mods.fitting, []);
        assert!(mods.unfit.is_empty());
        assert!(report(mods).contains("Not tested with this game"));
    });
}

/// The game doesn't start with a requirement broken: a version that would break one of another mod
/// isn't taken.
#[test]
fn a_version_another_mod_cannot_be_used_with_is_not_planned() {
    // What `addon` needs, and what is left out for it.
    let cases: [(&str, &str, &[&str]); 3] = [
        ("library", ">=1", &[]),
        ("library", "^1", &["coords_hud"]),
        ("coords_hud", "^1", &["coords_hud", "addon"]),
    ];
    for (on, versions, left) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut index = registry(dir.path());
        let home = dir.path().join("profile");
        fs::create_dir_all(&home).unwrap();
        with_library(dir.path(), &mut index, &home);
        needs(&home, "addon", on, versions);
        on_build(dir.path(), NEW, || {
            let load = || {
                Ok(Loaded {
                    index: std::sync::Arc::new(index.clone()),
                    files: Files::LOCAL,
                    at: std::time::Instant::now(),
                })
            };
            let mods = check_from(&home, true, false, load).unwrap();
            let unfit: Vec<_> = mods.unfit.iter().map(|m| m.id.as_str()).collect();
            assert_eq!(unfit, left, "{on} {versions}");
            let replaced = if left.is_empty() { 2 } else { 0 };
            assert_eq!(mods.fitting.len(), replaced, "{on} {versions}");
        });
    }
}

/// A native build is made from a copy that already has the new versions: until it is there, what is
/// installed stays, and then the same files are installed.
#[test]
fn a_native_build_gets_the_new_versions_before_the_game_folder_does() {
    use super::super::fit::tests::{native, on_build};
    let dir = tempfile::tempdir().unwrap();
    let mut index = native(dir.path(), "2.0.0", "new");
    let mut older = native(dir.path(), "1.0.0", "old").projects.remove(0);
    index.projects[0].versions.push(older.versions.remove(0));
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    on_build(dir.path(), "old", || {
        let p = &index.projects[0];
        install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
    });
    let folder = home.join(crate::native_mods::INSTALLED);
    fs::write(folder.join("broken.hmod"), "broken").unwrap();
    let file = folder.join("coords_hud.hmod");
    let ours = fs::read(&file).unwrap();
    let load = || {
        Ok(Loaded {
            index: std::sync::Arc::new(index.clone()),
            files: Files::LOCAL,
            at: std::time::Instant::now(),
        })
    };
    on_build(dir.path(), "new", || {
        let mods = check_from(&home, true, false, load).unwrap();
        assert_eq!(mods.fitting[0].to, "2.0.0");
        let out = tempfile::tempdir().unwrap();
        native_after_from(&home, true, &mods, &load, out.path(), &|| Ok(())).unwrap();
        assert_eq!(fs::read(&file).unwrap(), ours);
        let copies = out.path().join(crate::native_mods::INSTALLED);
        assert_eq!(fs::read(copies.join("broken.hmod")).unwrap(), b"broken");
        let new = fs::read(copies.join("coords_hud.hmod")).unwrap();
        assert_ne!(new, ours);
        assert!(crate::browser::java::is_enabled(out.path(), "coords_hud"));
        // Turning the copies off, as a refused permission does, leaves the installed ones on.
        crate::browser::java::set_enabled(out.path(), "coords_hud", false).unwrap();
        assert!(crate::browser::java::is_enabled(&home, "coords_hud"));

        install_all(&home, true, &mods, &load, &|_| Ok(()), &|_, _| {}, &|| {
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&file).unwrap(), new);
    });
}

#[test]
fn a_native_mod_that_became_wasm_is_left_out_of_the_native_build() {
    use super::super::fit::tests::{native, on_build};
    let dir = tempfile::tempdir().unwrap();
    let older = native(dir.path(), "1.0.0", "old");
    // The registry now lists only the WebAssembly release; the native ones are archived.
    let index = registry_of(dir.path(), false, [("2.0.0", NEW)]);
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    on_build(dir.path(), "old", || {
        let p = &older.projects[0];
        install_version(&older, &Files::LOCAL, p, &p.versions[0], &home, &|_, _| {}).unwrap();
    });
    let load = || {
        Ok(Loaded {
            index: std::sync::Arc::new(index.clone()),
            files: Files::LOCAL,
            at: std::time::Instant::now(),
        })
    };
    on_build(dir.path(), "new", || {
        let mods = check_from(&home, true, false, load).unwrap();
        assert_eq!(mods.fitting[0].to, "2.0.0");
        let out = tempfile::tempdir().unwrap();
        native_after_from(&home, true, &mods, &load, out.path(), &|| Ok(())).unwrap();
        let native = out.path().join(crate::native_mods::INSTALLED);
        assert!(!native.join("coords_hud.hmod").exists());
        let wasm = out
            .path()
            .join(horizon_platform::mod_package::mod_list::DIR);
        assert!(wasm.join("coords_hud.hmod").is_file());
    });
}

/// A library a new version needs can be installed already and only be turned off: the build takes
/// that file, turned on.
#[test]
fn a_native_build_gets_a_library_that_was_turned_off() {
    use super::super::fit::tests::{native, native_of, on_build};
    let dir = tempfile::tempdir().unwrap();
    let mut index = native(dir.path(), "2.0.0", "new");
    let older = native(dir.path(), "1.0.0", "old").projects.remove(0);
    index.projects[0].versions.extend(older.versions);
    let library = native_of("library", dir.path(), "3.0.0", "new")
        .projects
        .remove(0);
    index.projects[0].versions[0].requires = vec![index::Requirement {
        id: "library".into(),
        version: "3.0.0".into(),
        sha256: library.versions[0].file.sha256.clone(),
    }];
    index.projects.push(library);
    let home = dir.path().join("profile");
    fs::create_dir_all(&home).unwrap();
    let install = |at: usize, version: usize| {
        let p = &index.projects[at];
        install_version(
            &index,
            &Files::LOCAL,
            p,
            &p.versions[version],
            &home,
            &|_, _| {},
        )
        .unwrap();
    };
    let last = index.projects.len() - 1;
    on_build(dir.path(), "old", || install(0, 1));
    on_build(dir.path(), "new", || install(last, 0));
    crate::browser::java::set_enabled(&home, "library", false).unwrap();
    let load = || {
        Ok(Loaded {
            index: std::sync::Arc::new(index.clone()),
            files: Files::LOCAL,
            at: std::time::Instant::now(),
        })
    };
    on_build(dir.path(), "new", || {
        let mods = check_from(&home, true, false, load).unwrap();
        let out = tempfile::tempdir().unwrap();
        let after = native_after_from(&home, true, &mods, &load, out.path(), &|| Ok(())).unwrap();
        let mut ids: Vec<_> = after
            .iter()
            .map(|(id, version, _)| (&**id, &**version))
            .collect();
        ids.sort();
        assert_eq!(ids, [("coords_hud", "2.0.0"), ("library", "3.0.0")]);
        assert!(!crate::browser::java::is_enabled(&home, "library"));
    });
}

#[test]
fn a_new_required_edge_stops_a_switch_planned_with_the_old_graph() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("profile");
    fs::create_dir_all(home.join("horizon-mods")).unwrap();
    let index = registry(dir.path());
    let load = || {
        Ok(Loaded {
            index: std::sync::Arc::new(index.clone()),
            files: Files::LOCAL,
            at: std::time::Instant::now(),
        })
    };
    on_build(dir.path(), OLD, || {
        let p = &index.projects[0];
        install_version(&index, &Files::LOCAL, p, &p.versions[1], &home, &|_, _| {}).unwrap();
        needs(&home, "map", "coords_hud", "*");
        needs(&home, "pins", "coords_hud", "*");
        let plan = check_from(&home, true, false, load).unwrap();
        needs(&home, "pins", "map", "*");
        assert!(matches!(
            install_all(&home, true, &plan, &load, &|_| Ok(()), &|_, _| {}, &|| Ok(
                ()
            )),
            Err(NotInstalled::Changed(_))
        ));
    });
}

#[test]
fn stopping_native_staging_does_not_cancel_an_independent_mod_check() {
    use super::super::fit::tests::{game_data, native, PLAYED};
    use crate::native_mods::{sdk_cache::LocalFit, CANCELLED, INSTALLED};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("profile");
    let mods = home.join(INSTALLED);
    fs::create_dir_all(&mods).unwrap();
    native(dir.path(), "1.0.0", "right");
    fs::copy(dir.path().join("1.0.0.hmod"), mods.join("coords_hud.hmod")).unwrap();
    crate::browser::java::set_enabled(&home, "coords_hud", true).unwrap();
    let stage = tempfile::tempdir().unwrap();
    let registry = || Err("offline".to_owned());
    let check = |cancelled: bool| {
        let sdk = dir.path().join(format!("sdk-{cancelled}"));
        let build = LocalFit::registry_sdk(&sdk, PLAYED, "same", Some(&game_data()));
        crate::game_shader_api::wasm_target()
            .unwrap()
            .plays_native(build);
        if cancelled {
            let result = native_after_from(
                &home,
                true,
                &Mods::default(),
                &registry,
                stage.path(),
                &|| Err(CANCELLED.into()),
            );
            assert_eq!(result, Err(NotInstalled::Stopped(CANCELLED.into())));
            assert!(!stage.path().join(INSTALLED).exists());
        } else {
            let plan = check_from(&home, true, false, registry).unwrap();
            assert!(plan.unfit.is_empty() && plan.total == 1);
        }
    };
    crate::game_shader_api::tests::with_game(&[], || check(true));
    crate::game_shader_api::tests::with_game(&[], || check(false));
}

#[test]
fn historical_stop_before_the_final_switch_keeps_the_instance() {
    let home = tempfile::tempdir().unwrap();
    let result = install_all(
        home.path(),
        true,
        &Mods::default(),
        &|| panic!(),
        &|_| Ok(()),
        &|_, _| {},
        &|| Err("Stopped".into()),
    );
    assert_eq!(result, Err(NotInstalled::Stopped("Stopped".into())));
}

#[test]
fn raw_game_dependencies_warn_instead_of_waiting_for_a_build_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mods = home.join(crate::native_mods::INSTALLED);
    fs::create_dir_all(&mods).unwrap();
    let manifest = format!(
        "id='hud'\nname='HUD'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
        "a".repeat(40), "b".repeat(40)
    );
    let files: &[(&str, &[u8])] = &[
        ("Cargo.toml", b"[package]\nname='hud'\nversion='1.0.0'\n[dependencies]\nhorizon-mod-api='1'\nraw={package='horizon-internals', version='1'}\n"),
        ("src/lib.rs", b"pub fn hooks() {}"),
    ];
    fs::write(
        mods.join("hud.hmod"),
        Package::write_files(&manifest, files).unwrap(),
    )
    .unwrap();
    crate::browser::java::set_enabled(home, "hud", true).unwrap();
    let plan = check_from(home, true, true, || Err("offline".into())).unwrap();
    assert!(plan.patch("hud"));
    assert!(plan.fitting.is_empty());
    assert!(plan.unfit.is_empty());
}
