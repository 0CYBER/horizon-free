#[test]
fn api_build_key_ignores_only_the_unused_engine_slice() {
    let dir = tempfile::tempdir().unwrap();
    let package = Package::at(dir.path());
    for slice in [&package.runtime, &package.api] {
        fs::create_dir_all(slice).unwrap();
        fs::write(slice.join("fixture"), b"original").unwrap();
    }
    fs::write(
        package.runtime.join(IDENTITY),
        serde_json::json!({
            "package_format": horizon_platform::mod_package::sdk::PACKAGE_FORMAT,
            "commit": "abc123", "rustc": "", "target": "", "side": "client",
        })
        .to_string(),
    )
    .unwrap();
    let rust = Toolchain {
        dir: dir.path().to_owned(),
        host: &rust_toolchain::hosts()[0],
    };
    let keys = || {
        [Route::Api, Route::Engine, Route::Registry]
            .map(|route| kept_build(&rust, &package, route).unwrap())
    };
    let before = keys();
    // A different instance downloads the engine slice for the same SDK.
    fs::create_dir(&package.engine).unwrap();
    let engine = package.engine.join("fixture");
    fs::write(&engine, b"original").unwrap();
    let added = keys();
    assert_eq!(added[0], before[0]);
    assert_ne!(added[1], before[1]);
    assert_ne!(added[2], before[2]);

    // Refreshing the engine slice must keep invalidating the routes that actually use it.
    fs::write(&engine, b"different length").unwrap();
    let updated = keys();
    assert_eq!(updated[0], added[0]);
    assert_ne!(updated[1], added[1]);
    assert_ne!(updated[2], added[2]);

    // All three compilers depend on the runtime and api slices.
    let mut previous = updated;
    for slice in [&package.runtime, &package.api] {
        fs::write(slice.join("fixture"), b"different length").unwrap();
        let changed = keys();
        for (old, new) in previous.iter().zip(&changed) {
            assert_ne!(old, new);
        }
        previous = changed;
    }

    // An unreadable, unused engine slice must not prevent API-only builds. A regular file
    // at the slice's path produces a read_dir error on all hosts, without relying on permissions.
    fs::rename(&package.engine, dir.path().join("old-engine")).unwrap();
    fs::write(&package.engine, b"not a directory").unwrap();
    assert_eq!(
        kept_build(&rust, &package, Route::Api).unwrap(),
        previous[0]
    );
    assert!(kept_build(&rust, &package, Route::Engine).is_err());
    assert!(kept_build(&rust, &package, Route::Registry).is_err());
}

#[test]
fn a_warm_build_embeds_only_current_staged_files() {
    use crate::native_mods::{self, tests::write_bundle};
    use sha2::{Digest, Sha256};
    use std::fs;

    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let out = tmp.path().join("build");
    write_bundle(
        &source,
        "greeter",
        r#"pub const TABLE: &str = include_str!("../uses.json");"#,
    );
    let table = source.join("uses.json");
    let staged = out.join("staged/greeter");
    let library = out.join("library");
    let build = || {
        let bundle = native_mods::bundle_in(&source).unwrap().unwrap();
        super::prepare_output(&out).unwrap();
        let key = native_mods::package::stage_crate(&bundle, &staged).unwrap();
        super::keep_library(
            library.clone(),
            "greeter".into(),
            Sha256::new_with_prefix(key),
            &[],
            || {
                fs::copy(staged.join("uses.json"), &library)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            },
        )
    };
    fs::write(&table, "[]").unwrap();
    build().unwrap();
    fs::write(&table, "{}").unwrap();
    build().unwrap();
    assert_eq!(fs::read_to_string(&library).unwrap(), "{}");

    let retired = out.join("staged/retired");
    fs::create_dir_all(&retired).unwrap();
    fs::write(retired.join("notice.txt"), "removed mod").unwrap();
    fs::remove_file(table).unwrap();
    assert!(build().is_err(), "a clean build would fail the include");
    assert!(!staged.join("uses.json").exists());
    assert!(!retired.exists());
}

#[test]
fn a_kept_consumer_requires_the_same_links_and_their_builds() {
    use super::{keep_library, Compiled};
    use sha2::{Digest, Sha256};
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let build = |name: &str, source: &str, links: &[&Compiled], output: &str| {
        let path = dir.path().join(name);
        keep_library(
            path.clone(),
            format!("game {name} 1 rust"),
            Sha256::new_with_prefix(source),
            links,
            || fs::write(path, output).map_err(|e| e.to_string()),
        )
        .unwrap()
    };
    let consumer = |links: &[&Compiled], output: &str| {
        let built = build("consumer", "unchanged", links, output);
        fs::read_to_string(built.path).unwrap()
    };

    let library = build("provider", "original", &[], "library");
    assert_eq!(consumer(&[&library], "first"), "first");
    assert_eq!(consumer(&[&library], "unnecessary"), "first");

    // A provider rebuilt from new inputs may emit exactly the same bytes and retain
    // its manifest version. The build change must propagate even through another dylib.
    let bridge = build("bridge", "unchanged", &[&library], "bridge");
    assert_eq!(consumer(&[&bridge], "through bridge"), "through bridge");
    let rebuilt = build("provider", "changed", &[], "library");
    let bridge = build("bridge", "unchanged", &[&rebuilt], "bridge");
    assert_eq!(consumer(&[&bridge], "relinked"), "relinked");

    // Losing the provider output can yield different bytes with the same build stamp.
    fs::remove_file(bridge.path).unwrap();
    let bridge = build("bridge", "unchanged", &[&rebuilt], "new bridge");
    assert_eq!(consumer(&[&bridge], "new bytes"), "new bytes");
    assert_eq!(consumer(&[], "optional absent"), "optional absent");
    fs::write(dir.path().join("consumer"), "damaged").unwrap();
    assert_eq!(consumer(&[], "repaired"), "repaired");
}

#[test]
fn library_command_omits_executable_link_args() {
    let sdk: super::Identity = serde_json::from_value(serde_json::json!({
        "commit": "test", "rustc": "test", "target": "test", "side": "client",
        "link_args": ["-Wl,-stack_size,0x8800000"]
    }))
    .unwrap();
    let rust = super::Toolchain {
        dir: std::path::PathBuf::from("toolchain"),
        host: &super::rust_toolchain::hosts()[0],
    };
    let cmd = super::rustc(
        &rust,
        std::path::Path::new("game"),
        std::path::Path::new("out"),
        "2024",
    );
    let args: Vec<_> = cmd
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(!args.iter().any(|arg| arg.contains(&sdk.link_args[0])));
    assert!(args.iter().any(|arg| arg == "prefer-dynamic"));
    if cfg!(target_os = "macos") {
        assert!(args.iter().any(|arg| arg.contains("@loader_path")));
    }
    if cfg!(target_os = "linux") {
        assert!(args.iter().any(|arg| arg.contains("$ORIGIN")));
    }
}

#[test]
fn library_names_are_case_insensitive_and_entry_lints_are_checked() {
    let mut names = std::collections::HashSet::new();
    super::check_library_name(&mut names, "Example.dll", "one").unwrap();
    assert!(super::check_library_name(&mut names, "example.dll", "two")
        .unwrap_err()
        .contains("two"));
    assert!(super::check_entry_root("#![deny(unsafe_code)]", "safe").is_ok());
    assert!(
        super::check_entry_root("#![forbid(unsafe_code, unused)]", "safe")
            .unwrap_err()
            .contains("safe")
    );
    assert!(super::check_entry_root("// #![forbid(unsafe_code)]", "safe").is_ok());
    let plain = super::check_entry_root("#![forbid(unsafe_code)]", "safe").unwrap_err();
    for root in [
        "#![cfg_attr(feature = \"x\", forbid(unsafe_code))]",
        "#![cfg_attr(all(unix, not(test)), allow(unused), forbid(unsafe_code))]",
        "#![cfg_attr(unix, cfg_attr(test, forbid(unsafe_code)))]",
    ] {
        assert_eq!(
            super::check_entry_root(root, "safe").unwrap_err(),
            plain,
            "{root}"
        );
    }
    assert!(super::check_entry_root("#![cfg_attr(unix, deny(unsafe_code))]", "safe").is_ok());
    assert!(super::check_entry_root("#![cfg_attr(unix, forbid(", "safe").is_ok());
}

#[test]
fn unhashed_metadata_is_found_and_dylib_is_preferred_for_linking() {
    let dir = tempfile::tempdir().unwrap();
    let metadata = dir.path().join("libmod_api.rmeta");
    std::fs::write(&metadata, b"metadata").unwrap();
    assert_eq!(super::library(dir.path(), "mod_api").unwrap(), metadata);
    let dylib = dir.path().join(super::dylib_name("mod_api"));
    std::fs::write(&dylib, b"dylib").unwrap();
    assert_eq!(super::library(dir.path(), "mod_api").unwrap(), dylib);
}

#[test]
fn sdk_without_mod_points_builds_mods_that_do_not_name_it() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["mod_api", "mod_vocab"] {
        std::fs::write(dir.path().join(super::dylib_name(name)), b"dylib").unwrap();
    }
    let libraries = super::sdk_libraries_named(dir.path(), |_| false).unwrap();
    let mut names: Vec<_> = libraries.keys().copied().collect();
    names.sort();
    assert_eq!(names, ["mod_api", "mod_vocab"]);
    let message = super::sdk_libraries_named(dir.path(), |name| name == "mod_points").unwrap_err();
    assert!(message.contains("mod_points"), "{message}");
}

#[test]
fn closure_rlib_refusal_names_the_mod_and_crate() {
    let message = super::refuse_closure_rlib(
        "example",
        "mod_points",
        std::path::Path::new("libmod_points.rlib"),
    )
    .unwrap_err();
    assert!(message.contains("example"), "{message}");
    assert!(message.contains("mod_points"), "{message}");
    assert!(message.contains("rlib"), "{message}");
    assert!(super::refuse_closure_rlib(
        "example",
        "mod_points",
        std::path::Path::new("libmod_points.rmeta")
    )
    .is_ok());
}

use super::*;

#[test]
fn the_route_is_chosen_once_from_the_whole_set() {
    use horizon_platform::mod_package::manifest::{loops, mixin, Internal, Module};
    let folder = super::super::tests::dir("prebuilt-route");
    let write = |name: &str, dependencies: &str| {
        let dir = folder.join(name);
        super::super::tests::write_bundle(&dir, name, "");
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\n[dependencies]\n{dependencies}\n"),
        )
        .unwrap();
        super::super::bundle_in(&dir).unwrap().unwrap()
    };
    let api_only = write(
        "api_only",
        "horizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\nhorizon-mod-points={path='.horizon/sdk/api/crates/horizon-mod-points'}",
    );
    let facade = write(
        "facade",
        "horizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\nhorizon-internals={path='.horizon/sdk/api/crates/horizon-internals'}",
    );
    let registry = write(
        "registry",
        "horizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\nserde='1'",
    );
    let with = |change: &dyn Fn(&mut horizon_platform::mod_package::manifest::Manifest)| {
        let mut bundle = api_only.clone();
        change(&mut bundle.manifest);
        bundle
    };
    let native = |change: &dyn Fn(&mut horizon_platform::mod_package::manifest::Native)| {
        with(&|manifest| change(manifest.native.as_mut().unwrap()))
    };
    let forwarded = || mixin::Forwarded {
        id: "f".into(),
        fields: toml::Table::new(),
    };
    let engine = [
        native(&|n| {
            n.mixin.push(mixin::Mixin {
                id: "m".into(),
                target: "Game::tick".into(),
                kind: mixin::Kind::Head,
                helper: "m.rs".into(),
                fingerprint: None,
                options: toml::Table::new(),
            })
        }),
        native(&|n| {
            n.module.push(Module {
                id: "m".into(),
                file: "game.rs".into(),
                name: "m".into(),
                source: "m.rs".into(),
                visibility: None,
            })
        }),
        native(&|n| n.bridge.push(forwarded())),
        native(&|n| n.state.push(forwarded())),
        native(&|n| {
            n.r#loop.push(
                toml::from_str::<loops::Loop>("id='l'\nloop='x.tick'\nhelper='l.rs'\nwith='L'")
                    .unwrap(),
            )
        }),
        with(&|m| {
            m.internals.push(Internal {
                path: "horizon_client::Game".into(),
                kind: None,
                hash: None,
            })
        }),
        facade,
    ];
    let route = |bundles: &[&super::super::Bundle]| {
        let projects: Vec<_> = bundles
            .iter()
            .map(|bundle| api::Project::read(bundle).unwrap())
            .collect();
        Route::of(&projects)
    };
    assert_eq!(route(&[&api_only, &api_only]), Route::Api);
    assert_eq!(route(&[]), Route::Api);
    for needs in &engine {
        // One mod that needs the engine sends the whole set there, whichever its place.
        assert_eq!(
            route(&[&api_only, needs]),
            Route::Engine,
            "{:?}",
            needs.manifest
        );
        assert_eq!(route(&[needs, &api_only]), Route::Engine);
        assert_eq!(route(&[needs, &registry]), Route::Registry);
    }
    assert_eq!(route(&[&api_only, &registry]), Route::Registry);
    // What ties a mod to its exact build is named by its table.
    let tie = |bundle: &super::super::Bundle| changes_game(&api::Project::read(bundle).unwrap());
    let ties: Vec<_> = engine.iter().map(tie).collect();
    assert_eq!(
        ties,
        [
            Some("[[native.mixin]]"),
            Some("[[native.module]]"),
            Some("[[native.bridge]]"),
            Some("[[native.state]]"),
            Some("[[native.loop]]"),
            Some("internals"),
            Some("internals"),
        ]
    );
    assert_eq!(tie(&api_only), None);
    assert_eq!(tie(&registry), None);
    assert_eq!(Route::Api.inputs(), "api");
    assert_eq!(Route::Engine.inputs(), "engine");
    assert_eq!(Route::Registry.inputs(), "engine");
    assert_eq!(Route::Api.name(), "prebuilt-api");
    assert_eq!(Route::Engine.name(), "prebuilt");
}

#[test]
fn facades_refuse_build_only_crates_and_ambiguous_runtime_metadata() {
    let deps = super::super::tests::dir("prebuilt-facade-eligibility");
    for name in [
        "libfixture_meta-host.rmeta",
        "libfixture_meta-target.rmeta",
        "libbuild_tool-one.rmeta",
        "libhorizon_core-one.rmeta",
    ] {
        fs::write(deps.join(name), b"").unwrap();
    }
    let mut sdk: Identity = serde_json::from_value(serde_json::json!({
        "commit": "test", "rustc": "test", "target": "test", "side": "client",
        "link_args": [], "facade_crates": ["horizon_core"],
    }))
    .unwrap();
    assert_eq!(
        facade_library(&deps, "horizon_core", &sdk).unwrap(),
        deps.join("libhorizon_core-one.rmeta")
    );
    for krate in ["fixture_meta", "build_tool"] {
        let refusal = facade_library(&deps, krate, &sdk).unwrap_err();
        assert!(refusal.contains(krate), "{refusal}");
        assert!(
            refusal.contains("build-only or has ambiguous metadata"),
            "{refusal}"
        );
    }
    // Even an incorrect allowlist cannot make lookup select one of two variants.
    sdk.facade_crates.insert("fixture_meta".into());
    assert!(facade_library(&deps, "fixture_meta", &sdk).is_err());
    fs::remove_dir_all(deps).unwrap();
}

#[test]
fn the_runtime_is_every_shared_library_the_package_records_plus_the_toolchains() {
    let scratch = tempfile::tempdir().unwrap();
    let game = scratch.path();
    // As a package records its runtime slice: shared libraries under deps/ (the engine slots
    // library among them, which no fixed list carried), the identity, the executable and
    // windows-gnu import libraries, which never ship.
    let sdk: Identity = serde_json::from_value(serde_json::json!({
        "commit": "test", "rustc": "test", "target": "test", "side": "client", "link_args": [],
        "slices": {"runtime": [
            "bin/horizon-client.exe", "deps/horizon_engine_slots.dll", "deps/horizon_mod_host.dll",
            "deps/libhorizon_mod_host.dll.a", "deps/libmod_api.so", "deps/mod_points.dylib",
            "horizon-prebuilt.json",
        ], "api": []},
    }))
    .unwrap();
    let recorded = [
        "horizon_engine_slots.dll",
        "horizon_mod_host.dll",
        "libmod_api.so",
        "mod_points.dylib",
    ]
    .map(|name| game.join("deps").join(name));
    for host in rust_toolchain::hosts() {
        let rust = Toolchain {
            dir: scratch.path().join(host.target),
            host,
        };
        let std = rust.target_libdir().unwrap().join("std-test.dll");
        fs::create_dir_all(std.parent().unwrap()).unwrap();
        fs::write(&std, b"").unwrap();
        let mut expected = recorded.to_vec();
        expected.push(std);
        if host.target == rust_toolchain::WINDOWS_X64_TARGET {
            let bin = rust.mingw_bin();
            fs::create_dir_all(&bin).unwrap();
            for name in ["libgcc_s_seh-1.dll", "libwinpthread-1.dll"] {
                assert!(runtime_libraries(&rust, &sdk, game)
                    .unwrap_err()
                    .contains(name));
                let library = bin.join(name);
                fs::write(&library, b"").unwrap();
                expected.push(library);
            }
        }
        assert_eq!(runtime_libraries(&rust, &sdk, game).unwrap(), expected);
    }
    let unsliced: Identity = serde_json::from_value(serde_json::json!({
        "commit": "test", "rustc": "test", "target": "test", "side": "client", "link_args": [],
    }))
    .unwrap();
    let rust = Toolchain {
        dir: scratch.path().to_owned(),
        host: &rust_toolchain::hosts()[0],
    };
    assert!(runtime_libraries(&rust, &unsliced, game).is_err());
}

/// What [`refusal`] says of one mod whose Cargo.toml is `cargo`.
fn refusal_of(cargo: &str) -> Option<Refusal> {
    let name = std::thread::current().name().unwrap().replace(':', "-");
    let dir = super::super::tests::dir(&name);
    super::super::tests::write_bundle(&dir, "example", "");
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname='example-mod'\nversion='1.0.0'\nedition='2024'\n{cargo}\n"),
    )
    .unwrap();
    let bundle = super::super::bundle_in(&dir).unwrap().unwrap();
    project_refusal(&api::Project::read(&bundle).unwrap())
}

#[test]
fn only_the_exact_build_of_the_prebuilt_game_is_accepted() {
    let dir = super::super::tests::dir("prebuilt-exact-build");
    let check = |commit: &str, rustc: &str, target: &str, side: &str| {
        let identity = serde_json::json!({
            "package_format": horizon_platform::mod_package::sdk::PACKAGE_FORMAT,
            "commit": commit, "rustc": rustc, "target": target, "side": side, "link_args": [],
        });
        fs::write(dir.join(IDENTITY), identity.to_string()).unwrap();
        check_identity(&dir, "abc123", "x86_64-pc-windows-gnu", Target::Client)
    };
    let rustc = format!("rustc x\nrelease: {}\nhost: y", rust_toolchain::VERSION);
    let host = "x86_64-pc-windows-gnu";
    assert_eq!(check("abc123", &rustc, host, "client"), Ok(()));
    assert!(check("abc124", &rustc, host, "client").is_err());
    assert!(check("abc123", &rustc, "x86_64-unknown-linux-gnu", "client").is_err());
    assert!(check("abc123", &rustc, host, "server").is_err());
    assert!(check("abc123", "rustc x\nrelease: 0.0.1", host, "client").is_err());
    let longer = format!("release: {}.1", rust_toolchain::VERSION);
    assert!(check("abc123", &longer, host, "client").is_err());
    // A developer's own prebuilt game is used where it is, and only when it is that build.
    if let Some(this) = rust_toolchain::host() {
        assert_eq!(
            check("abc123", &rustc, this.target, "client").is_ok(),
            this.target == host
        );
        // Another build of a developer's own game is refused before anything is laid out.
        assert!(developer("abc124", Target::Client, &dir).is_err());
    }
    fs::remove_file(dir.join(IDENTITY)).unwrap();
    assert!(check_identity(&dir, "abc123", host, Target::Client).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_package_is_laid_out_as_its_slices_and_whole_again() {
    let dir = super::super::tests::dir("prebuilt-lay-out");
    let whole = dir.join("whole");
    let write = |slices: serde_json::Value| {
        let identity = serde_json::json!({
            "package_format": horizon_platform::mod_package::sdk::PACKAGE_FORMAT,
            "commit": "abc123", "rustc": "", "target": "", "side": "client", "link_args": [],
            "slices": slices,
        });
        fs::write(whole.join(IDENTITY), identity.to_string()).unwrap();
    };
    for (name, text) in [
        ("bin/horizon-client", "exe"),
        ("deps/libmod_api-1.rmeta", "api"),
        ("deps/libhorizon_client-1.rlib", "engine"),
        ("points.json", "{}"),
    ] {
        fs::create_dir_all(whole.join(name).parent().unwrap()).unwrap();
        fs::write(whole.join(name), text).unwrap();
    }
    let runtime = serde_json::json!([IDENTITY, "bin/horizon-client"]);
    write(
        serde_json::json!({"runtime": runtime, "api": ["deps/libmod_api-1.rmeta", "points.json"]}),
    );
    let package = lay_out(&whole, &dir.join("linked"), true).unwrap();
    assert_eq!(package, Package::at(&dir.join("linked")));
    let read = |path: PathBuf| fs::read_to_string(path).unwrap();
    assert_eq!(read(package.runtime.join("bin/horizon-client")), "exe");
    assert_eq!(read(package.api.join("deps/libmod_api-1.rmeta")), "api");
    assert_eq!(
        read(package.engine.join("deps/libhorizon_client-1.rlib")),
        "engine"
    );
    assert!(!package.engine.join("points.json").exists());
    // Linking leaves the developer's folder as it was.
    assert_eq!(read(whole.join("bin/horizon-client")), "exe");
    let union = package.whole(&dir.join("union")).unwrap();
    for name in [
        "bin/horizon-client",
        "deps/libmod_api-1.rmeta",
        "deps/libhorizon_client-1.rlib",
        IDENTITY,
    ] {
        assert!(union.join(name).is_file(), "{name}");
    }
    // A listed file that is absent, or a name out of the package, is refused.
    write(serde_json::json!({"runtime": runtime, "api": ["deps/gone.rmeta"]}));
    let error = lay_out(&whole, &dir.join("absent"), true).unwrap_err();
    assert!(error.contains("deps/gone.rmeta"), "{error}");
    write(serde_json::json!({"runtime": runtime, "api": ["../points.json"]}));
    // Even when that file exists, outside the package.
    fs::write(dir.join("points.json"), "{}").unwrap();
    let error = lay_out(&whole, &dir.join("escape"), true).unwrap_err();
    assert!(error.contains("not a plain path"), "{error}");
    write(serde_json::json!(null));
    assert!(lay_out(&whole, &dir.join("none"), true).is_err());
    // Moving (an unpacked download) leaves nothing behind.
    write(
        serde_json::json!({"runtime": runtime, "api": ["deps/libmod_api-1.rmeta", "points.json"]}),
    );
    lay_out(&whole, &dir.join("moved"), false).unwrap();
    assert!(!whole.join("bin/horizon-client").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mods_on_the_mod_api_alone_take_the_prebuilt_game() {
    assert_eq!(
        refusal_of(
            "[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}"
        ),
        None
    );
    assert_eq!(
        refusal_of(
            "build=false\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}"
        ),
        None
    );
    assert_eq!(
        refusal_of(
            "[dependencies.api]\npackage='horizon-mod-api'\npath='.horizon/sdk/api/crates/horizon-mod-api'"
        ),
        None
    );
}

#[test]
fn registry_dependencies_do_not_rebuild_the_game() {
    for cargo in [
        "[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\nserde='1'",
        "[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\n[target.'cfg(unix)'.dependencies]\nlibc='0.2'",
    ] {
        assert_eq!(refusal_of(cargo), None);
    }
}

#[test]
fn what_only_the_author_uses_never_enters_the_build() {
    let api = "horizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'";
    let code = format!(
        "[dependencies]\n{api}}}\nserde='1'\n[target.'cfg(unix)'.dependencies]\nlibc='0.2'\n"
    );
    let tests = format!("[dev-dependencies]\n{api},features=['testing']}}\nserde={{version='1',features=['derive']}}\n[target.'cfg(unix)'.dev-dependencies]\nnix='0.29'\n");
    let cargo = format!("{code}{tests}[profile.release]\nlto=true\n[workspace]\nexclude=['.horizon']\nresolver='2'\n");
    assert_eq!(refusal_of(&cargo), None);
    let mut staged: toml::Table = cargo.parse().unwrap();
    leave_out_unused(&mut staged);
    assert_eq!(staged, code.parse::<toml::Table>().unwrap());
    // A workspace that says more stays in, for the check that refuses it.
    for (workspace, refused) in [
        ("[workspace]", false),
        ("[workspace]\nexclude=['.horizon']", false),
        ("[workspace]\nmembers=['../outside']", true),
        ("[workspace]\ndefault-members=['.']", true),
        ("[workspace.dependencies]\nserde='1'", true),
        ("workspace='../..'", true),
        ("[patch.crates-io]\nserde={path='serde'}", true),
        ("[replace]\n'serde:1.0.0'={path='serde'}", true),
    ] {
        let mut manifest: toml::Table = workspace.parse().unwrap();
        leave_out_unused(&mut manifest);
        let checked = Refusal::check_sections("example", Path::new("Cargo.toml"), &manifest);
        assert_eq!(checked.is_err(), refused, "{workspace}");
    }
}

#[test]
fn anything_the_prebuilt_game_cant_build_names_why() {
    let id = || "example".to_owned();
    for (cargo, reason) in [
        (
            "[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api',features=['testing']}",
            Refusal::Features { mod_id: id() },
        ),
        (
            "[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\n[features]\nextra=['horizon-mod-api/testing']",
            Refusal::Features { mod_id: id() },
        ),
        (
            "[target.'cfg(unix)'.dependencies]\napi={package='horizon-mod-api',path='.horizon/sdk/api/crates/horizon-mod-api',default-features=false}\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}",
            Refusal::Features { mod_id: id() },
        ),
        (
            "build='make.rs'\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}",
            Refusal::BuildScript { mod_id: id() },
        ),
    ] {
        assert_eq!(refusal_of(cargo), Some(reason), "{cargo}");
    }
}

#[test]
fn native_library_features_choose_cargo_and_refuse_unknown_names() {
    use horizon_platform::mod_package::manifest::{Side, MANIFEST};

    let scratch = tempfile::tempdir().unwrap();
    let physics = scratch.path().join("physics");
    let consumer = scratch.path().join("consumer");
    for (dir, id, features) in [
        (
            &physics,
            "physics",
            "[features]\ndefault=['std']\nstd=[]\nsimd=[]\n",
        ),
        (&consumer, "consumer", ""),
    ] {
        super::super::tests::write_bundle(dir, id, "");
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname='{id}'\nversion='1.0.0'\n[dependencies]\nhorizon-mod-api={{path='.horizon/sdk/api/crates/horizon-mod-api'}}\n{features}"),
        )
        .unwrap();
    }
    let manifest = consumer.join(MANIFEST);
    let base = fs::read_to_string(&manifest).unwrap();
    let declare = |feature| {
        fs::write(
            &manifest,
            format!("{base}\n[dependencies]\nphysics={{version='*', features=['{feature}']}}\n"),
        )
        .unwrap();
    };
    let mut library = super::super::bundle_in(&physics).unwrap().unwrap();
    for feature in ["simd", "default", "missing-simd"] {
        declare(feature);
        let user = super::super::bundle_in(&consumer).unwrap().unwrap();
        let projects = [
            api::Project::read(&library).unwrap(),
            api::Project::read(&user).unwrap(),
        ];
        let declared = projects.each_ref().map(|project| {
            dependencies::from_manifest(&project.bundle.manifest.dependencies, Side::Client)
        });
        let reason = refusal(&projects, &declared);
        if feature == "missing-simd" {
            let error = reason.unwrap().to_string();
            for part in ["consumer", "physics", "missing-simd"] {
                assert!(error.contains(part), "{error}");
            }
        } else {
            assert_eq!(reason, None);
            assert_eq!(Route::of(&projects), Route::Registry);
        }
    }
    declare("simd");
    library
        .manifest
        .internals
        .push(horizon_platform::mod_package::manifest::Internal {
            path: "horizon_client::Game".into(),
            kind: None,
            hash: None,
        });
    let project = api::Project::read(&library).unwrap();
    assert!(matches!(
        project_refusal(&project),
        Some(Refusal::Features { .. })
    ));
}

#[test]
fn a_file_is_found_by_name_in_a_sums_listing() {
    let name = "horizon-mixins-x86_64-unknown-linux-gnu.tar.gz";
    let listing = format!("AB12  horizon-mixins-other.tar.gz\ncd34 *{name}\n");
    assert_eq!(expected_sum(&listing, name).as_deref(), Some("cd34"));
    assert_eq!(expected_sum(&listing, "horizon-mixins-x.tar.gz"), None);
}

#[test]
fn an_older_package_names_its_own_format() {
    let dir = super::super::tests::dir("prebuilt-older-format");
    let refusal = |text: &str| {
        fs::write(dir.join(IDENTITY), text).unwrap();
        identity(&dir).err().unwrap()
    };
    let error = refusal(r#"{"format_version": 5}"#);
    assert!(error.contains("SDK format 5 is too old"), "{error}");
    let error = refusal("{}");
    assert!(error.contains("SDK format 0 is too old"), "{error}");
    let newer = horizon_platform::mod_package::sdk::PACKAGE_FORMAT + 1;
    let error = refusal(&format!(r#"{{"package_format": {newer}}}"#));
    assert!(error.contains("update the launcher"), "{error}");
}
