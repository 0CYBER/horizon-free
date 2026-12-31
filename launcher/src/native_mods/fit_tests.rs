use super::*;
use crate::native_mods::tests::{dir, write_bundle};
use std::rc::Rc;

const OTHER_BUILD: &str = "cccccccccccccccccccccccccccccccccccccccc";

/// A surface holding free functions (id, hash).
fn surface(functions: &[(&str, &str)]) -> mod_surface::Surface {
    let functions: Vec<_> = functions
        .iter()
        .map(|(id, hash)| {
            serde_json::json!({"id": id, "hash": hash, "signature": "fn f()", "wasm": true})
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "schema": mod_surface::SCHEMA, "hash": "s", "functions": functions,
    }))
    .unwrap()
}

/// A mod made for its bundle's pin whose table (when `uses` is given) lists those items.
fn project_dir(name: &str, uses: Option<&[(&str, &str)]>, made_for: Option<&str>) -> PathBuf {
    let dir = dir(name);
    write_bundle(&dir, "greeter", "");
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='greeter'\nversion='0.1.0'\n[dependencies]\nhorizon-mod-api={ path = '.horizon/sdk/api/crates/horizon-mod-api' }\n",
    )
    .unwrap();
    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let pin = bundle.native().horizon.clone();
    if let Some(uses) = uses {
        let entries: Vec<_> = uses
            .iter()
            .map(|(id, hash)| serde_json::json!({"id": id, "hash": hash}))
            .collect();
        let table = serde_json::json!({
            "schema": uses::USES_SCHEMA,
            "made_for": made_for.unwrap_or(&pin),
            "entries": entries,
        });
        std::fs::write(dir.join(uses::USES_FILE), table.to_string()).unwrap();
    }
    dir
}

use std::path::{Path, PathBuf};

fn judged(dir: &Path, build: &str, target: &mod_surface::Surface) -> Verdict {
    let bundle = crate::native_mods::bundle_in(dir).unwrap().unwrap();
    let project = api::Project::read(&bundle).unwrap();
    let target = Rc::new(target.clone());
    judge(&project, build, &mut || Ok(target.clone())).unwrap()
}

fn pin(dir: &Path) -> String {
    let bundle = crate::native_mods::bundle_in(dir).unwrap().unwrap();
    bundle.native().horizon.clone()
}

#[test]
fn a_mod_fits_a_build_where_what_it_uses_is_unchanged() {
    let dir = project_dir("fit-fits", Some(&[("fn:give", "h1")]), None);
    // Something it doesn't use changed, and something new came: it still fits.
    let target = surface(&[("fn:give", "h1"), ("fn:other", "h9"), ("fn:new", "n")]);
    assert_eq!(
        judged(&dir, OTHER_BUILD, &target),
        Verdict::Fits {
            made_for: pin(&dir)
        }
    );
    // On the build it was made for, no test runs.
    assert_eq!(judged(&dir, &pin(&dir), &surface(&[])), Verdict::MadeFor);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_copy_a_build_makes_is_judged_by_the_same_table() {
    let dir = project_dir("fit-copied", Some(&[("fn:give", "h1")]), None);
    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let copy = crate::native_mods::tests::dir("fit-copied-to");
    crate::native_mods::package::copy(&bundle, &copy).unwrap();
    let target = surface(&[("fn:give", "h1")]);
    assert_eq!(
        judged(&copy, OTHER_BUILD, &target),
        Verdict::Fits {
            made_for: pin(&dir)
        }
    );
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(copy).unwrap();
}

#[test]
fn uses_table_changes_and_removal_invalidate_the_installed_build() {
    use crate::native_mods::{package, source_digest, version_for, Profile, Target};

    let dir = project_dir("fit-build-key", Some(&[("fn:give", "h1")]), None);
    let target = surface(&[("fn:give", "h2")]);
    let original = std::fs::read(dir.join(uses::USES_FILE)).unwrap();
    // The build hashes and judges its incoming copy, including requested mods it leaves out.
    let snapshot = |name: &str| {
        let copy = crate::native_mods::tests::dir(name);
        let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
        package::copy(&bundle, &copy).unwrap();
        let copied = crate::native_mods::bundle_in(&copy).unwrap().unwrap();
        let digest = source_digest(&copied).unwrap();
        let version = version_for(
            OTHER_BUILD,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            Profile::Optimized,
            Target::Client,
            None,
            None,
            &[copied],
        )
        .unwrap();
        let verdict = judged(&copy, OTHER_BUILD, &target);
        std::fs::remove_dir_all(copy).unwrap();
        (version, digest, verdict)
    };
    let excluded = snapshot("fit-build-key-excluded");
    assert!(matches!(&excluded.2, Verdict::Untested { misfits, .. } if !misfits.is_empty()));
    assert_eq!(snapshot("fit-build-key-unchanged"), excluded);

    // Same manifest, sources and table length; only a compatibility fingerprint changes.
    let changed = String::from_utf8(original.clone())
        .unwrap()
        .replace("\"h1\"", "\"h2\"");
    std::fs::write(dir.join(uses::USES_FILE), changed).unwrap();
    let included = snapshot("fit-build-key-included");
    assert!(matches!(included.2, Verdict::Fits { .. }));
    assert_ne!(
        included.0, excluded.0,
        "a mod that fits must not reuse a build that left it out"
    );
    assert_eq!(included.1, excluded.1, "compiler inputs did not change");
    assert_eq!(snapshot("fit-build-key-changed-stable"), included);

    std::fs::remove_file(dir.join(uses::USES_FILE)).unwrap();
    let absent = snapshot("fit-build-key-absent");
    assert!(matches!(&absent.2, Verdict::Untested { misfits, .. } if misfits.is_empty()));
    assert_ne!(absent.0, included.0, "table presence decides inclusion");
    assert_ne!(absent.0, excluded.0, "a removed table is a different input");
    assert_eq!(absent.1, included.1);
    assert_eq!(snapshot("fit-build-key-absent-stable"), absent);

    // The same complete inputs select the same build, independent of the incoming path.
    std::fs::write(dir.join(uses::USES_FILE), original).unwrap();
    assert_eq!(snapshot("fit-build-key-restored"), excluded);
    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let tool = crate::native_mods::tests::dir("fit-build-key-tool");
    package::copy_tool_input(&bundle, &tool).unwrap();
    assert!(!tool.join(uses::USES_FILE).exists());
    assert_eq!(
        std::fs::read(tool.join("src/lib.rs")).unwrap(),
        std::fs::read(dir.join("src/lib.rs")).unwrap()
    );
    std::fs::remove_dir_all(tool).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_changed_or_removed_item_it_uses_is_named() {
    let dir = project_dir(
        "fit-misfit",
        Some(&[("fn:give", "h1"), ("hook:player_logged_in", "h2")]),
        None,
    );
    let target = surface(&[("fn:give", "h1-changed")]);
    let verdict = judged(&dir, OTHER_BUILD, &target);
    // It may still compile, so the build tries it.
    assert!(verdict.usable());
    let Verdict::Untested { made_for, misfits } = verdict else {
        panic!("a changed item fits");
    };
    assert_eq!(made_for, pin(&dir));
    let said: Vec<String> = misfits.iter().map(change).collect();
    assert_eq!(
        said,
        [
            "the function give (changed)",
            "the hook player_logged_in (removed)"
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn without_a_list_for_its_pin_only_a_mods_compile_can_tell() {
    let none = project_dir("fit-no-list", None, None);
    let target = surface(&[("fn:give", "h1")]);
    assert_eq!(
        judged(&none, OTHER_BUILD, &target),
        Verdict::Untested {
            made_for: pin(&none),
            misfits: Vec::new(),
        }
    );
    // A list made for another build than the mod's pin says nothing about this one.
    let stale = project_dir(
        "fit-stale-list",
        Some(&[("fn:give", "h1")]),
        Some("dddddddddddddddddddddddddddddddddddddddd"),
    );
    assert_eq!(
        judged(&stale, OTHER_BUILD, &target),
        Verdict::Untested {
            made_for: pin(&stale),
            misfits: Vec::new(),
        }
    );
    // A list that does not read is no list: never a panic, never "fits".
    std::fs::write(
        none.join(uses::USES_FILE),
        b"{\"schema\": 1, \"made_for\": 3}",
    )
    .unwrap();
    assert_eq!(
        judged(&none, OTHER_BUILD, &target),
        Verdict::Untested {
            made_for: pin(&none),
            misfits: Vec::new(),
        }
    );
    std::fs::remove_dir_all(none).unwrap();
    std::fs::remove_dir_all(stale).unwrap();
}

#[test]
fn a_mod_that_changes_game_code_is_exact_whatever_its_list_says() {
    let dir = project_dir("fit-exact", Some(&[("fn:give", "h1")]), None);
    let manifest = dir.join(crate::native_mods::NATIVE_MANIFEST);
    let text = std::fs::read_to_string(&manifest).unwrap()
        + "[[native.module]]\nid = \"m\"\nfile = \"game.rs\"\nname = \"m\"\nsource = \"src/m.rs\"\n";
    std::fs::write(&manifest, text).unwrap();
    std::fs::write(dir.join("src/m.rs"), "pub fn m() {}").unwrap();
    let target = surface(&[("fn:give", "h1")]);
    assert_eq!(
        judged(&dir, OTHER_BUILD, &target),
        Verdict::Exact {
            made_for: pin(&dir),
            age: Age::Unknown,
            why: "[[native.module]]"
        }
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn at_most_five_changes_are_named_then_how_many_more() {
    let misfits: Vec<Misfit> = (0..7)
        .map(|n| Misfit {
            id: format!("fn:f{n}"),
            change: Change::Removed,
        })
        .collect();
    let said = changes(&misfits);
    assert!(said.contains("f4"), "{said}");
    assert!(!said.contains("f5"), "{said}");
    assert!(
        said.ends_with("and 2 more (all of them are in the build log)"),
        "{said}"
    );
    assert_eq!(changes(&misfits[..1]), "the function f0 (removed)");
}

/// #24312: the card text says what changed without where the mod builds
/// it; the locations stay in the full `change` text the build log gets.
#[test]
fn card_changes_carry_no_build_locations() {
    let misfits = vec![
        Misfit {
            id: "type:com.example.Config".into(),
            change: Change::NotBuildable {
                at: "src/core/src/jitter.rs:41".into(),
            },
        },
        Misfit {
            id: "type:com.example.Widget".into(),
            change: Change::Fields {
                gained: vec!["size".into()],
                at: "src/client.rs:390".into(),
            },
        },
    ];
    let card = changes(&misfits);
    assert!(!card.contains("jitter.rs"), "{card}");
    assert!(!card.contains("client.rs"), "{card}");
    assert!(!card.contains("builds it"), "{card}");
    assert!(
        card.contains("can no longer be built with a literal"),
        "{card}"
    );
    assert!(card.contains("gained size"), "{card}");
    // The log text keeps the locations.
    assert!(
        change(&misfits[0]).contains("jitter.rs:41"),
        "{}",
        change(&misfits[0])
    );
    assert!(
        change(&misfits[1]).contains("client.rs:390"),
        "{}",
        change(&misfits[1])
    );
}

#[test]
fn every_message_names_the_mod_the_builds_and_the_worlds() {
    let made_for = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
    let misfit = |age| Verdict::DoesNotFit {
        made_for: made_for.clone(),
        age,
        misfits: vec![
            Misfit {
                id: "hook:player_logged_in".into(),
                change: Change::Changed,
            },
            Misfit {
                id: "method:ServerHost::give_item".into(),
                change: Change::Removed,
            },
        ],
    };
    let build = "nightly-2026-11-13 (afe471c)";
    let expected = "Greeter isn't compatible with nightly-2026-11-13 (afe471c).\nMade for another Horizon version; this instance \
         runs nightly-2026-11-13 (afe471c). Since then the game changed 2 things Greeter uses; details are in the \
         build log.\nThe game will be built without Greeter, which stays installed. Ask its author for an update \
         made for this game.";
    for age in [Age::Older, Age::Unknown] {
        assert_eq!(refusal("Greeter", &misfit(age), build), expected);
    }
    let fits = Verdict::Fits {
        made_for: made_for.clone(),
    };
    assert_eq!(
        line("Greeter", &fits, build),
        "Made for another Horizon version. Fits this game too."
    );
    assert!(fits.usable() && Verdict::MadeFor.usable() && !misfit(Age::Unknown).usable());
    assert_eq!(
        worlds_at_stake(
            "Greeter",
            "nightly-2026-11-20 (9a8b7c6)",
            &["Home".into(), "Test island".into()]
        ),
        "Greeter doesn't fit nightly-2026-11-20 (9a8b7c6).\n2 of your worlds use Greeter: “Home” \
         and “Test island”. Opening them without Greeter removes its blocks and what they hold, \
         for good."
    );
    assert!(worlds_at_stake("Greeter", build, &["Home".into()]).contains("One of your worlds"));
}

/// #24312: several mods that don't fit read as one grouped refusal, not
/// one paragraph per mod.
#[test]
fn several_unfit_mods_get_one_grouped_refusal() {
    let mods: Vec<(String, Verdict)> = ["Earshot", "Greeter"]
        .into_iter()
        .map(|name| {
            (
                name.to_string(),
                Verdict::DoesNotFit {
                    made_for: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                    age: Age::Older,
                    misfits: vec![Misfit {
                        id: "hook:player_logged_in".into(),
                        change: Change::Changed,
                    }],
                },
            )
        })
        .collect();
    let said = refusal_grouped(&mods, "the Dec 13 update");
    assert!(
        said.starts_with("2 mods aren't compatible with the Dec 13 update."),
        "{said}"
    );
    assert!(
        said.contains("Earshot (another Horizon version) and Greeter (another Horizon version) haven't been updated"),
        "{said}"
    );
    assert!(said.contains("Details are in the build log."), "{said}");
    assert!(
        said.contains("built without them; they stay installed"),
        "{said}"
    );
    assert_eq!(said.matches("aren't compatible").count(), 1, "{said}");
}

/// #24312: mods made for the same newer build get the update direction,
/// not the ask-the-author remedy.
#[test]
fn grouped_newer_mods_get_the_update_direction() {
    let mods: Vec<(String, Verdict)> = ["Earshot", "Greeter"]
        .into_iter()
        .map(|name| {
            (
                name.to_string(),
                Verdict::DoesNotFit {
                    made_for: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                    age: Age::Newer,
                    misfits: vec![Misfit {
                        id: "hook:player_logged_in".into(),
                        change: Change::Changed,
                    }],
                },
            )
        })
        .collect();
    let said = refusal_grouped(&mods, "the Dec 13 update");
    assert!(
        said.starts_with("2 mods aren't compatible with the Dec 13 update."),
        "{said}"
    );
    assert!(
        said.contains(
            "were made for another Horizon version, which is newer than the Dec 13 update"
        ),
        "{said}"
    );
    assert!(
        said.contains("Update this instance to another Horizon version to use it"),
        "{said}"
    );
    assert!(!said.contains("Ask their authors"), "{said}");
}

#[test]
fn mods_made_for_a_newer_build_tell_the_player_to_update_the_instance() {
    let build = "the Nov 13 update";
    let made_for = OTHER_BUILD.to_owned();
    let age = Age::Newer;
    let directions = "Update this instance to another Horizon version to use it: instance settings, Installation, Game version.";
    let misfit = Misfit {
        id: "hook:player_logged_in".into(),
        change: Change::Changed,
    };
    for (count, expected) in [(1, "One thing Greeter uses"), (2, "2 things Greeter uses")] {
        let verdict = Verdict::DoesNotFit {
            made_for: made_for.clone(),
            misfits: vec![misfit.clone(); count],
            age,
        };
        let message = refusal("Greeter", &verdict, build);
        assert!(
            message.contains("newer than the Nov 13 update"),
            "{message}"
        );
        assert!(message.contains(expected), "{message}");
        assert!(message.ends_with(directions), "{message}");
        assert!(!message.contains("Since then"), "{message}");
        assert!(!message.contains("Ask its author"), "{message}");
    }
    for verdict in [
        Verdict::Exact {
            made_for: made_for.clone(),
            why: "internals",
            age,
        },
        Verdict::NoList {
            made_for,
            why: None,
            age,
        },
    ] {
        let message = refusal("Greeter", &verdict, build);
        assert!(message.ends_with(directions), "{message}");
        assert!(!message.contains("author"), "{message}");
    }
}

#[test]
fn an_update_says_how_many_mods_fit_and_which_will_be_switched_off() {
    let build = "nightly-2026-11-20 (9a8b7c6)";
    assert_eq!(
        update_summary(build, 1, &[], &[]),
        "Move to nightly-2026-11-20 (9a8b7c6)? Your native mod fits it."
    );
    assert_eq!(
        update_summary(build, 4, &[], &[]),
        "Move to nightly-2026-11-20 (9a8b7c6)? All 4 of your native mods fit it."
    );
    let misfit = Verdict::DoesNotFit {
        made_for: OTHER_BUILD.into(),
        age: Age::Unknown,
        misfits: vec![Misfit {
            id: "hook:player_logged_in".into(),
            change: Change::Changed,
        }],
    };
    let off = [LeftOut {
        id: "Greeter".into(),
        version: "1.0".into(),
        why: update_why(&misfit),
    }];
    assert_eq!(
        update_summary(build, 4, &off, &[]),
        "Move to nightly-2026-11-20 (9a8b7c6)? 1 of your 4 native mods doesn't fit.\nGreeter does \
         not: the hook player_logged_in (changed). It will be switched off until its author makes a version that fits."
    );
    // One that may not compile there is named, and doesn't count as fitting.
    let summary = update_summary(build, 4, &off, &["Torches".into()]);
    assert!(
        summary
            .starts_with("Move to nightly-2026-11-20 (9a8b7c6)? 1 of your 4 native mods doesn't fit. 2 native mods fit. 1 native mod will be tried."),
        "{summary}"
    );
    assert!(
        summary.lines().any(|line| line.starts_with("Torches")),
        "{summary}"
    );
    let exact = Verdict::Exact {
        made_for: OTHER_BUILD.into(),
        age: Age::Unknown,
        why: "[[native.mixin]]",
    };
    assert_eq!(short(&exact), "it changes the game's own code");
}

#[test]
fn the_update_preview_distinguishes_trials_from_refusals() {
    let off = ["Greeter", "Torches"].map(|id| LeftOut {
        id: id.into(),
        version: "1".into(),
        why: Why::Unfit("a hook changed".into()),
    });
    let trials = ["Fog", "Stars", "Rain", "Clouds"].map(String::from);
    for (total, refused, trying, expected) in [
        (0, 0, 0, "Move to Nightly?"),
        (1, 0, 1, "Move to Nightly? Your native mod will be tried."),
        (
            4,
            0,
            4,
            "Move to Nightly? All 4 of your native mods will be tried.",
        ),
        (
            5,
            1,
            4,
            "Move to Nightly? 1 of your 5 native mods doesn't fit. The other 4 will be tried.",
        ),
        (
            3,
            2,
            1,
            "Move to Nightly? 2 of your 3 native mods don't fit. The other mod will be tried.",
        ),
        (
            3,
            0,
            2,
            "Move to Nightly? 1 native mod fits. 2 native mods will be tried.",
        ),
    ] {
        let summary = update_summary("Nightly", total, &off[..refused], &trials[..trying]);
        assert_eq!(summary.lines().next(), Some(expected));
    }
}

#[test]
fn an_update_that_is_still_too_old_directs_the_player_to_the_mods_build() {
    let verdict = Verdict::Exact {
        made_for: OTHER_BUILD.into(),
        age: Age::Newer,
        why: "internals",
    };
    let off = [LeftOut {
        id: "Greeter".into(),
        version: "1.0".into(),
        why: update_why(&verdict),
    }];
    assert_eq!(
        update_summary("the Nov 20 update", 1, &off, &[]),
        "Move to the Nov 20 update? Your native mod doesn't fit.\nGreeter does not: it uses the game's internals. It will be switched off. To use it, update this instance to the version it was made for."
    );
}

#[test]
fn update_preview_follows_dependencies_to_the_root_exclusion() {
    let off = [
        ("addon", Why::Needs("bridge".into())),
        ("bridge", Why::Needs("core".into())),
        ("core", Why::Newer("its API differs".into())),
        ("old-addon", Why::Needs("old-core".into())),
        ("old-core", Why::Unfit("its API differs".into())),
        ("cycle-a", Why::Needs("cycle-b".into())),
        ("cycle-b", Why::Needs("cycle-a".into())),
        ("missing-addon", Why::Needs("missing-core".into())),
    ]
    .map(|(id, why)| LeftOut {
        id: id.into(),
        version: "1.0".into(),
        why,
    });
    let summary = update_summary("the Nov 20 update", off.len(), &off, &[]);
    for (id, reason) in [
        ("addon", "it needs bridge, which doesn't fit"),
        ("bridge", "it needs core, which doesn't fit"),
    ] {
        let expected = format!(
            "{id} does not: {reason}. It will be switched off. core was made for a newer game build than this update offers."
        );
        assert!(summary.lines().any(|line| line == expected), "{summary}");
    }
    for id in ["old-addon", "cycle-a", "cycle-b", "missing-addon"] {
        assert!(
            summary.lines().any(|line| line.starts_with(id)
                && line.ends_with(
                    "It will be switched off until its author makes a version that fits."
                )),
            "{summary}"
        );
    }
}

#[test]
fn a_world_stop_keeps_the_instance_update_directions_without_forecasting_the_build() {
    let verdict = Verdict::NoList {
        made_for: OTHER_BUILD.into(),
        why: None,
        age: Age::Newer,
    };
    let Route::Unfit {
        pending_actions, ..
    } = unfit_route("Greeter", &verdict, "the Nov 20 update")
    else {
        panic!("a newer exact-build mod should be unfit");
    };
    assert_eq!(
        pending_actions,
        "The build is stopped until you choose under Native mod build; Greeter stays on until then. Update this instance to another Horizon version to use it: instance settings, Installation, Game version."
    );
}

#[test]
fn the_worlds_buttons_and_the_stopped_mod_say_what_is_so() {
    assert_eq!(
        back_up_and_build(1, false),
        "Back up this world & build without them"
    );
    assert_eq!(
        back_up_and_build(3, false),
        "Back up these worlds & build without them"
    );
    assert_eq!(
        back_up_and_build(1, true),
        "Back up this world & play without them"
    );
    assert_eq!(
        back_up_and_build(2, true),
        "Back up these worlds & play without them"
    );
    assert_eq!(back_up_and_update(1), "Back up this world and update");
    assert_eq!(back_up_and_update(2), "Back up these worlds and update");
    assert_eq!(
        actions_pending("Greeter", None),
        "The build is stopped until you choose under Native mod build; Greeter stays on until then."
    );
    assert!(did_not_build_pending("Greeter").contains("stays on until you choose"));
    assert!(did_not_build_last("Greeter").contains("didn't build on this game the last time"));
}

#[test]
fn mixins_loops_and_internals_fit_while_declared_game_code_fingerprints_match() {
    let dir = project_dir(
        "fit-game-code",
        Some(&[
            ("fn:give", "h1"),
            ("game:fn:game::tick", "fn_h1"),
            ("game:loop:block_entities.tick", "loop_h1"),
            ("game:internal:fn:game::helper", "int_h1"),
        ]),
        None,
    );
    let manifest = dir.join(crate::native_mods::NATIVE_MANIFEST);
    let text = std::fs::read_to_string(&manifest).unwrap()
        + "[[native.mixin]]\nid = \"m\"\ntarget = \"game::tick\"\nkind = \"HEAD\"\nhelper = \"src/m.rs\"\n"
        + "[[native.loop]]\nid = \"l\"\nloop = \"block_entities.tick\"\nhelper = \"src/l.rs\"\nwith = \"MyLoop\"\n"
        + "[[internals]]\nkind = \"fn\"\npath = \"game::helper\"\nhash = \"int_h1\"\n";
    std::fs::write(&manifest, text).unwrap();
    std::fs::write(dir.join("src/m.rs"), "").unwrap();
    std::fs::write(dir.join("src/l.rs"), "").unwrap();

    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let project = api::Project::read(&bundle).unwrap();
    let target = surface(&[("fn:give", "h1")]);
    let matching = std::collections::BTreeMap::from([
        ("game:fn:game::tick".to_owned(), "fn_h1".to_owned()),
        (
            "game:loop:block_entities.tick".to_owned(),
            "loop_h1".to_owned(),
        ),
        (
            "game:internal:fn:game::helper".to_owned(),
            "int_h1".to_owned(),
        ),
    ]);
    assert_eq!(
        judge_with_game(
            &project,
            OTHER_BUILD,
            &mut || Ok(std::rc::Rc::new(target.clone())),
            &matching
        )
        .unwrap(),
        Verdict::Fits {
            made_for: pin(&dir)
        }
    );

    // Changing one game-code fingerprint yields DoesNotFit naming the game function.
    let mut changed = matching.clone();
    changed.insert("game:fn:game::tick".to_owned(), "fn_h2".to_owned());
    let verdict = judge_with_game(
        &project,
        OTHER_BUILD,
        &mut || Ok(std::rc::Rc::new(target.clone())),
        &changed,
    )
    .unwrap();
    assert_eq!(
        verdict,
        Verdict::DoesNotFit {
            made_for: pin(&dir),
            age: Age::Unknown,
            misfits: vec![Misfit {
                id: "game:fn:game::tick".into(),
                change: Change::Changed,
            }],
        }
    );
    assert_eq!(item("game:fn:game::tick"), "the game function game::tick");
    assert_eq!(
        item("game:internal:fn:game::helper"),
        "the game internal game::helper"
    );
    assert_eq!(
        item("game:loop:block_entities.tick"),
        "the game loop block_entities.tick"
    );

    // A uses.json missing the declared game:* entries yields NoList with why = Some("game-code").
    let partial = project_dir("fit-game-code-missing", Some(&[("fn:give", "h1")]), None);
    let pmanifest = partial.join(crate::native_mods::NATIVE_MANIFEST);
    let ptext = std::fs::read_to_string(&pmanifest).unwrap()
        + "[[native.mixin]]\nid = \"m\"\ntarget = \"game::tick\"\nkind = \"HEAD\"\nhelper = \"src/m.rs\"\n";
    std::fs::write(&pmanifest, ptext).unwrap();
    std::fs::write(partial.join("src/m.rs"), "").unwrap();
    let pbundle = crate::native_mods::bundle_in(&partial).unwrap().unwrap();
    let pproject = api::Project::read(&pbundle).unwrap();
    assert_eq!(
        judge_with_game(
            &pproject,
            OTHER_BUILD,
            &mut || Ok(std::rc::Rc::new(target.clone())),
            &matching
        )
        .unwrap(),
        Verdict::NoList {
            made_for: pin(&partial),
            why: Some("game-code"),
            age: Age::Unknown,
        }
    );

    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(partial).unwrap();
}

#[test]
fn a_mixin_target_written_with_its_lifetime_is_checked_against_its_function() {
    let dir = project_dir(
        "fit-mixin-lifetime",
        Some(&[("game:fn:game::Game::tick", "fn_h1")]),
        None,
    );
    let manifest = dir.join(crate::native_mods::NATIVE_MANIFEST);
    let text = std::fs::read_to_string(&manifest).unwrap()
        + "[[native.mixin]]\nid = \"m\"\ntarget = \"game::Game<'_>::tick\"\nkind = \"HEAD\"\nhelper = \"src/m.rs\"\n";
    std::fs::write(&manifest, text).unwrap();
    std::fs::write(dir.join("src/m.rs"), "").unwrap();

    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let project = api::Project::read(&bundle).unwrap();
    let matching = std::collections::BTreeMap::from([(
        "game:fn:game::Game::tick".to_owned(),
        "fn_h1".to_owned(),
    )]);
    let verdict = judge_with_game(
        &project,
        OTHER_BUILD,
        &mut || Ok(std::rc::Rc::new(surface(&[]))),
        &matching,
    )
    .unwrap();
    assert_eq!(
        verdict,
        Verdict::Fits {
            made_for: pin(&dir)
        }
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mixin_with_raw_internals_dependency_is_exact_internals() {
    let dir = project_dir(
        "fit-mixin-raw-internals",
        Some(&[("fn:give", "h1"), ("game:fn:game::tick", "fn_h1")]),
        None,
    );
    let manifest = dir.join(crate::native_mods::NATIVE_MANIFEST);
    let text = std::fs::read_to_string(&manifest).unwrap()
        + "[[native.mixin]]\nid = \"m\"\ntarget = \"game::tick\"\nkind = \"HEAD\"\nhelper = \"src/m.rs\"\n";
    std::fs::write(&manifest, text).unwrap();
    std::fs::write(dir.join("src/m.rs"), "").unwrap();
    let cargo = dir.join("Cargo.toml");
    let cargo_text = std::fs::read_to_string(&cargo).unwrap()
        + "horizon-internals = { path = \".horizon/sdk/api/crates/horizon-internals\" }\n";
    std::fs::write(&cargo, cargo_text).unwrap();

    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let project = api::Project::read(&bundle).unwrap();
    let target = surface(&[("fn:give", "h1")]);
    let matching =
        std::collections::BTreeMap::from([("game:fn:game::tick".to_owned(), "fn_h1".to_owned())]);
    assert_eq!(
        judge_with_game(
            &project,
            OTHER_BUILD,
            &mut || Ok(std::rc::Rc::new(target.clone())),
            &matching,
        )
        .unwrap(),
        Verdict::Exact {
            made_for: pin(&dir),
            why: "internals",
            age: Age::Unknown,
        }
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn judge_all_loads_build_data_game_fingerprints_for_mixin_mod() {
    use horizon_platform::mod_package::{build_data, sdk};

    let dir = project_dir(
        "fit-judge-all-mixin",
        Some(&[("fn:give", "h1"), ("game:fn:game::tick", "fn_h1")]),
        None,
    );
    let manifest = dir.join(crate::native_mods::NATIVE_MANIFEST);
    let text = std::fs::read_to_string(&manifest).unwrap()
        + "[[native.mixin]]\nid = \"m\"\ntarget = \"game::tick\"\nkind = \"HEAD\"\nhelper = \"src/m.rs\"\n";
    std::fs::write(&manifest, text).unwrap();
    std::fs::write(dir.join("src/m.rs"), "").unwrap();
    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let project = api::Project::read(&bundle).unwrap();

    let make_sdk = |commit: &str, fn_hash: &str| {
        let root = tempfile::tempdir().unwrap();
        let base_dir = root.path().join("base");
        let tag_dir = base_dir.join(format!("sdk-{commit}"));
        std::fs::create_dir_all(&tag_dir).unwrap();

        let surf_bytes = serde_json::to_vec(&surface(&[("fn:give", "h1")])).unwrap();
        std::fs::write(tag_dir.join("surface.json"), &surf_bytes).unwrap();

        let fn_json = format!(
            r#"{{"schema":1,"build":{{"commit":"{commit}"}},"functions":{{"game::tick":{{"sha256":"{fn_hash}"}}}}}}"#
        );
        let sdk_dir = root.path().join("sdk").join(commit);
        let bd_dir = sdk_dir.join("build-data");
        std::fs::create_dir_all(&bd_dir).unwrap();
        std::fs::write(bd_dir.join(build_data::FUNCTIONS), &fn_json).unwrap();
        std::fs::write(sdk_dir.join("surface.json"), &surf_bytes).unwrap();
        let stamp_json = serde_json::json!({
            "index": "test-index",
            "asset": build_data::ARCHIVE,
            "files": { build_data::FUNCTIONS: fn_json.len() as u64 },
        });
        std::fs::write(
            sdk_dir.join("build-data.stamp"),
            serde_json::to_vec(&stamp_json).unwrap(),
        )
        .unwrap();

        let mut assets = std::collections::BTreeMap::new();
        assets.insert(
            "surface.json".to_owned(),
            sdk::Asset {
                sha256: horizon_release_sign::sha256_hex(&surf_bytes),
                size: surf_bytes.len() as u64,
                kind: sdk::Kind::Surface,
                codec: sdk::Codec::None,
                target: None,
                side: None,
            },
        );
        assets.insert(
            build_data::ARCHIVE.to_owned(),
            sdk::Asset {
                sha256: "0".repeat(64),
                size: 1,
                kind: sdk::Kind::BuildData,
                codec: sdk::Codec::Xz,
                target: None,
                side: None,
            },
        );
        let index = sdk::Index {
            schema: sdk::SCHEMA,
            build: sdk::Build {
                commit: commit.to_owned(),
                game: "26.3".to_owned(),
                date: "2026-11-24".to_owned(),
                nightly: None,
            },
            package_format: 1,
            toolchain: sdk::Toolchain {
                rust: "1.88.0".to_owned(),
            },
            content_api: "0.2".to_owned(),
            surface: sdk::Surface {
                hash: "h".to_owned(),
                previous: None,
                source: None,
                changes: vec![],
                notes: vec![],
            },
            mixins: sdk::Mixins {
                rev: "0".repeat(40),
                patch: "0".repeat(64),
            },
            assets,
            skipped_assets: Default::default(),
            inputs: sdk::inputs(),
        };
        (
            root,
            sdk_cache::Sdk::test_sdk(index, sdk_dir),
            sdk_cache::Base::test_base(base_dir),
        )
    };

    let (_r1, matching_sdk, matching_base) = make_sdk(OTHER_BUILD, "fn_h1");
    let verdicts =
        super::super::judge_all(&[project], &matching_sdk, &matching_base, true, &|| Ok(()))
            .unwrap();
    assert_eq!(
        verdicts,
        vec![(
            "greeter".to_owned(),
            Verdict::Fits {
                made_for: pin(&dir)
            }
        )]
    );

    let project = api::Project::read(&bundle).unwrap();
    let (_r2, changed_sdk, changed_base) = make_sdk(OTHER_BUILD, "fn_h2");
    let verdicts =
        super::super::judge_all(&[project], &changed_sdk, &changed_base, true, &|| Ok(())).unwrap();
    assert_eq!(
        verdicts,
        vec![(
            "greeter".to_owned(),
            Verdict::DoesNotFit {
                made_for: pin(&dir),
                age: Age::Unknown,
                misfits: vec![Misfit {
                    id: "game:fn:game::tick".into(),
                    change: Change::Changed,
                }],
            }
        )]
    );

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_api_source_with_matching_uses_can_cross_the_game_upgrade() {
    let dir = project_dir("fit-previous", Some(&[("fn:give", "h1")]), None);
    let verdict = |game: &str, api: &str, hash: &str| {
        let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
        let project = api::Project::read(&bundle).unwrap();
        judge_with_game_loader(
            &project,
            OTHER_BUILD,
            game,
            api,
            &mut || Ok(Rc::new(surface(&[("fn:give", hash)]))),
            &mut |_| panic!("a mod using no hooks needs no other SDK"),
            &mut || panic!("cross-game fit must never use game-code fingerprints"),
        )
        .unwrap()
    };
    for game in ["26.4.1", "26.5", "28.2.1"] {
        assert!(matches!(verdict(game, "0.2", "h1"), Verdict::Fits { .. }));
    }
    assert!(matches!(
        verdict("26.2", "0.2", "h1"),
        Verdict::Exact { .. }
    ));
    assert!(matches!(
        verdict("26.5", "0.3", "h1"),
        Verdict::Exact { .. }
    ));
    assert!(matches!(
        verdict("26.5", "0.2", "h2"),
        Verdict::DoesNotFit { .. }
    ));
    let path = dir.join("horizon-mod.toml");
    let base = std::fs::read_to_string(&path).unwrap();
    for row in [
        "[[native.mixin]]\nid='m'\ntarget='game::tick'\nkind='HEAD'\nhelper='src/m.rs'\n",
        "[[internals]]\nkind='fn'\npath='game::helper'\nhash='int_h1'\n",
    ] {
        std::fs::write(&path, format!("{base}\n{row}")).unwrap();
        assert!(matches!(
            verdict("26.4.1", "0.2", "h1"),
            Verdict::Exact { .. }
        ));
        assert!(matches!(
            verdict("27.1", "0.2", "h1"),
            Verdict::Exact { .. }
        ));
    }
    std::fs::write(&path, base).unwrap();
    std::fs::remove_file(dir.join(uses::USES_FILE)).unwrap();
    assert!(matches!(
        verdict("27.1", "0.2", "h1"),
        Verdict::NoList { .. }
    ));
    assert!(matches!(
        verdict("26.4.1", "0.2", "h1"),
        Verdict::Untested { .. }
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cross_game_hook_history_can_be_missing_but_cancellation_propagates() {
    let dir = project_dir(
        "fit-hook-history",
        Some(&[("hook:player_logged_in", "h1")]),
        None,
    );
    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let project = api::Project::read(&bundle).unwrap();
    let target: mod_surface::Surface = serde_json::from_value(serde_json::json!({
        "schema": mod_surface::SCHEMA, "hash": "s",
        "hooks": [{
            "id": "hook:player_logged_in", "hash": "h1", "version": 2,
            "side": "server", "contract": "listen", "arguments": [],
        }],
    }))
    .unwrap();
    let verdict = |history: Result<Option<mod_surface::Surface>, sdk_cache::Refusal>| {
        judge_with_game_loader(
            &project,
            OTHER_BUILD,
            "26.5",
            &bundle.manifest.api,
            &mut || Ok(Rc::new(target.clone())),
            &mut |made_for| {
                assert_eq!(made_for, bundle.native().horizon);
                history.clone()
            },
            &mut || panic!("cross-game fit must never use game-code fingerprints"),
        )
    };
    assert!(matches!(verdict(Ok(None)), Ok(Verdict::NoList { .. })));
    assert!(matches!(
        verdict(Ok(Some(target.clone()))),
        Ok(Verdict::Fits { .. })
    ));
    assert_eq!(
        verdict(Err(sdk_cache::Refusal::Cancelled)),
        Err(sdk_cache::Refusal::Cancelled)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_patch_without_verified_inputs_explains_which_build_it_cannot_check() {
    let dir = project_dir("patch-missing-sdk", None, None);
    let path = dir.join("horizon-mod.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}\n[[native.mixin]]\nid='m'\ntarget='game::tick'\nkind='HEAD'\nhelper='src/m.rs'\n")).unwrap();
    let verdict = judged(&dir, OTHER_BUILD, &surface(&[]));
    let bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
    let project = api::Project::read(&bundle).unwrap();
    let verdict = trial(&project, OTHER_BUILD, &bundle.native().game, verdict, |n| {
        Err(horizon_platform::patch_fit::Refusal::Unverified(n.horizon.clone()).into())
    });
    assert!(!verdict.usable());
    assert!(line("greeter", &verdict, "next").contains("verify"));
    std::fs::remove_dir_all(dir).unwrap();
}

mod patches {
    use super::*;
    use horizon_platform::{
        mod_build::api_gen::functions::{CrateModules, Function, FunctionIndex, ModuleFile},
        mod_package::manifest::Native,
        patch_fit::{check, Refusal},
    };
    use sha2::{Digest, Sha256};

    const FIRST: &str = "fn tick(x:u32){ run(x); }";
    const SECOND: &str = "fn tick(x:u32,){ run(x); flush(); }";

    fn patch(kind: &str, options: &str) -> Native {
        toml::from_str(&format!("game='26.4.1'\nhorizon='{}'\nmixins='{}'\n[[mixin]]\nid='row'\nkind='{kind}'\nhelper='src/helper.rs'\ntarget='game::tick'\n{options}", "a".repeat(40),"b".repeat(40))).unwrap()
    }

    fn fixture(text: &str) -> (tempfile::TempDir, FunctionIndex) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("game.rs"), text).unwrap();
        let sha256 = format!("{:x}", Sha256::digest(text.as_bytes()));
        let mut index = FunctionIndex::default();
        index.crates.insert(
            "horizon_client".into(),
            CrateModules {
                library: "horizon_client".into(),
                modules: [(
                    "horizon_client::game".into(),
                    vec![ModuleFile {
                        path: "game.rs".into(),
                        sha256: sha256.clone(),
                    }],
                )]
                .into(),
            },
        );
        index.functions.insert(
            "game::tick".into(),
            Function {
                module: "horizon_client::game".into(),
                file: "game.rs".into(),
                span: [0, text.len()],
                signature_hash: String::new(),
                sha256,
            },
        );
        (dir, index)
    }

    fn compare(n: &Native, after: &str) -> Result<(), Refusal> {
        let (a, old) = fixture(FIRST);
        let (b, new) = fixture(after);
        check(n, &old, &new, |current| {
            Some(if current { b.path() } else { a.path() }.to_owned())
        })
    }

    #[test]
    fn hooks_can_try_a_new_body_with_the_same_parameters() {
        for kind in ["HEAD", "RETURN"] {
            assert_eq!(compare(&patch(kind, ""), SECOND), Ok(()));
            assert_eq!(
                compare(&patch(kind, ""), "fn tick(x:u64){run(x);}"),
                Err(Refusal::Signature("game::tick".into()))
            );
        }
    }

    #[test]
    fn a_cancelling_hook_cannot_skip_a_new_guard() {
        let n = patch("HEAD", "cancellable=true");
        assert_eq!(
            compare(&n, "/// docs\nfn tick(x:u32,){ /* note */ run(x,); }"),
            Ok(())
        );
        assert_eq!(
            compare(&n, "fn tick(x:u32){if valid(x){run(x);}}"),
            Err(Refusal::Body("game::tick".into()))
        );
    }

    #[test]
    fn an_overwrite_requires_the_exact_pinned_span() {
        let n = patch(
            "OVERWRITE",
            &format!("fingerprint='{:x}'", Sha256::digest(FIRST.as_bytes())),
        );
        assert_eq!(compare(&n, FIRST), Ok(()));
        assert!(matches!(compare(&n, SECOND), Err(Refusal::Body(_))));
    }

    #[test]
    fn a_second_match_invalidates_the_selected_call() {
        let n = patch("BEFORE_CALL", "selector='run'\nrequire=1\nordinal=0");
        assert_eq!(compare(&n, SECOND), Ok(()));
        assert_eq!(
            compare(&n, "fn tick(x:u32){run(0);run(x);}"),
            Err(Refusal::Site("game::tick".into()))
        );
    }

    #[test]
    fn a_changed_expression_cannot_move_a_modifier() {
        let n = patch(
            "MODIFY_EXPRESSION_VALUE",
            "selector='run(x)'\nrequire=1\nordinal=0",
        );
        assert_eq!(compare(&n, SECOND), Ok(()));
        assert!(matches!(
            compare(&n, "fn tick(x:u32){run(x+1);}"),
            Err(Refusal::Site(_))
        ));
    }

    #[test]
    fn adding_a_module_allows_an_unrelated_change_but_never_shadows_a_module() {
        let n = patch(
            "RETURN",
            "[[module]]\nid='m'\nname='helper'\nfile='game.rs'\nsource='src/m.rs'",
        );
        assert_eq!(compare(&n, SECOND), Ok(()));
        let (_, old) = fixture(FIRST);
        let mut new = old.clone();
        new.crates
            .get_mut("horizon_client")
            .unwrap()
            .modules
            .insert("horizon_client::game::helper".into(), vec![]);
        assert!(matches!(
            check(&n, &old, &new, |_| None),
            Err(Refusal::Module(_))
        ));
    }

    #[test]
    fn an_inline_module_cannot_be_shadowed_by_a_patch() {
        let mut n = patch(
            "HEAD",
            "[[module]]\nid='m'\nname='helper'\nfile='game.rs'\nsource='src/m.rs'",
        );
        n.mixin.clear();
        assert!(matches!(
            compare(&n, "mod helper { pub fn from_game() {} }"),
            Err(Refusal::Module(_))
        ));
    }

    #[test]
    fn a_bridge_stays_strict_even_beside_a_return_hook() {
        let n = patch(
            "RETURN",
            "[[bridge]]\nid='b'\nkind='INVOKE'\ntarget='game::tick'",
        );
        assert_eq!(compare(&n, FIRST), Ok(()));
        assert!(matches!(compare(&n, SECOND), Err(Refusal::Body(_))));
    }

    #[test]
    fn changed_source_must_match_the_verified_index() {
        let (a, old) = fixture(FIRST);
        let (_, new) = fixture(SECOND);
        assert!(matches!(
            check(&patch("HEAD", ""), &old, &new, |_| Some(
                a.path().to_owned()
            )),
            Err(Refusal::Unverified(_))
        ));
    }

    #[test]
    fn a_patch_without_a_list_is_only_tried_within_its_game() {
        let dir = project_dir("trial-patch", None, None);
        let mut bundle = crate::native_mods::bundle_in(&dir).unwrap().unwrap();
        let n = bundle.manifest.native.as_mut().unwrap();
        n.mixin = patch("HEAD", "").mixin;
        let p = api::Project::read(&bundle).unwrap();
        let v = judge(&p, OTHER_BUILD, &mut || panic!()).unwrap();
        let tried = trial(&p, OTHER_BUILD, &bundle.native().game, v.clone(), |n| {
            compare(n, SECOND).map_err(Into::into)
        });
        assert!(matches!(tried, Verdict::Untested { .. }));
        assert_eq!(
            trial(&p, OTHER_BUILD, "another game", v.clone(), |_| panic!()),
            v
        );
        let off = trial(&p, OTHER_BUILD, &bundle.native().game, v, |n| {
            compare(n, "fn tick(){}").map_err(Into::into)
        });
        assert!(!off.usable());
        assert!(line("mod", &off, "next").contains("game::tick"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn historical_offline_preview_does_not_send_players_to_mod_authors() {
    let left = LeftOut {
        id: "hud".into(),
        version: "1".into(),
        why: Why::Unfit("Try again".into()),
    };
    let text = update_preview("Nightly", 1, &[left], &[], true);
    assert!(
        text.contains("Try again")
            && text.contains("hud")
            && !text.contains("author")
            && !text.contains("doesn't fit"),
        "{text}"
    );
}
