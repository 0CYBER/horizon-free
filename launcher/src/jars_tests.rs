use super::*;
use horizon_platform::mod_package::manifest::collect_jar_requirements;
use sha2::Digest;
use std::{cell::Cell, io::Write, path::PathBuf};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "launcher-jars-{}-{nonce}-{serial}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn source(seed: &[u8]) -> (JarRef, Vec<u8>) {
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    zip.start_file(
        "assets/example/test.txt",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(seed).unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let jar = JarRef::new(
        "example".into(),
        "1".into(),
        format!("{:x}", sha2::Sha512::digest(&bytes)),
    )
    .unwrap();
    (jar, bytes)
}

/// The jars in cache folder `dir`, not the list of their hashes beside them.
fn cached_jars(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|e| e.as_ref().unwrap().path().extension() == Some("jar".as_ref()))
        .count()
}

fn requirements(jars: &[JarRef]) -> Vec<JarRequirement> {
    collect_jar_requirements([("example", jars)]).unwrap()
}

fn package(root: &Path, id: &str, jars: Vec<JarRef>, native: bool) -> PathBuf {
    let path = root.join(id);
    fs::create_dir_all(&path).unwrap();
    let mut text =
        format!("id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n");
    if native {
        text.push_str(&format!(
            "[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
            "a".repeat(40),
            "b".repeat(40)
        ));
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(
            path.join("Cargo.toml"),
            "[package]\nname='not_the_mod_identity'\nversion='9.9.9'\n",
        )
        .unwrap();
        fs::write(path.join("src/lib.rs"), "pub fn hooks() {}\n").unwrap();
    }
    for jar in jars {
        text.push_str(&format!(
            "[[jar]]\nid='{}'\nversion='{}'\nsha512='{}'\n",
            jar.id(),
            jar.version(),
            jar.sha512()
        ));
    }
    fs::write(path.join("horizon-mod.toml"), text).unwrap();
    path
}

#[test]
fn isolated_launch_copies_only_verified_native_dependencies_without_updating_the_cache() {
    let home = Scratch::new();
    let run = Scratch::new();
    let program = run.0.join("game");
    fs::write(&program, b"").unwrap();
    let mut cmd = std::process::Command::new(program);
    cmd.current_dir(&run.0)
        .args(["--agent-session", "rendered"]);
    let cache = home.0.join("jars");
    fs::create_dir(&cache).unwrap();
    let (extra, bytes) = source(b"unrelated");
    fs::write(extra.cache_path(&cache), bytes).unwrap();
    package(&home.0.join(mod_list::DIR), "personal", vec![extra], false);
    assert!(stage_isolated(&cmd, &home.0).unwrap().is_none());
    let (jar, bytes) = source(b"required");
    package(
        &run.0.join(mod_list::NATIVE_DIR),
        "owned",
        vec![jar.clone()],
        true,
    );
    let path = jar.cache_path(&cache);
    let failure = || {
        serde_json::from_str::<serde_json::Value>(&stage_isolated(&cmd, &home.0).unwrap_err())
            .unwrap()
    };
    let missing = failure();
    assert_eq!(missing["error"], "jar_unavailable");
    assert_eq!(missing["required_by"][0], "owned");
    assert_eq!(missing["jar"]["sha512"], jar.sha512());
    fs::write(&path, &bytes).unwrap();
    let staged = stage_isolated(&cmd, &home.0).unwrap().unwrap();
    assert_eq!(fs::read_dir(staged.path()).unwrap().count(), 1);
    fs::write(&path, b"changed").unwrap();
    assert_eq!(fs::read(jar.cache_path(staged.path())).unwrap(), bytes);
    assert_eq!(failure()["error"], "jar_hash_mismatch");
    assert_eq!(fs::read(&path).unwrap(), b"changed");
    assert!(!cache.join(HASHES).exists());
    #[cfg(unix)]
    {
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(jar.cache_path(staged.path()), &path).unwrap();
        assert!(stage_isolated(&cmd, &home.0).is_err());
    }
}

#[test]
fn pruning_requires_a_complete_scan_and_no_retained_build_owner() {
    let home = Scratch::new();
    let (jar, bytes) = source(b"retained");
    let cache = home.0.join("jars");
    fs::create_dir_all(&cache).unwrap();
    let path = jar.cache_path(&cache);
    fs::write(&path, bytes).unwrap();
    let builds = home.0.join("builds");
    let mods = builds.join("old").join(mod_list::NATIVE_DIR);
    let owner = package(&mods, "previous", vec![jar.clone()], true);
    let prune = || prune_in(&home.0, std::slice::from_ref(&jar), &[&builds]);
    prune();
    assert!(path.exists());
    fs::remove_dir_all(owner).unwrap();
    let unreadable = mods.join("broken.hmod");
    fs::write(&unreadable, b"not a package").unwrap();
    prune();
    assert!(path.exists());
    fs::remove_file(unreadable).unwrap();
    prune();
    assert!(!path.exists());
}

#[test]
fn a_jar_that_pins_a_url_is_downloaded_from_it_after_consent() {
    let home = Scratch::new();
    let (jar, bytes) = source(b"pinned");
    let url = "https://edge.forgecdn.net/files/1/2/example-1.jar";
    let pinned = jar.clone().with_url(url.into()).unwrap();
    let jars = requirements(std::slice::from_ref(&pinned));
    let asked = Cell::new(0);
    prepare_with(
        &home.0,
        &jars,
        &BTreeSet::new(),
        Permission::Ask(&|jars: &[&JarRef]| {
            asked.set(jars.len());
            true
        }),
        |_| panic!("a pinned url needs no metadata lookup"),
        |fetched, host, jar, dest| {
            assert_eq!(fetched, url);
            assert_eq!(host, "edge.forgecdn.net");
            assert_eq!(jar.sha512(), pinned.sha512());
            fs::write(dest, &bytes).map_err(|error| error.to_string())
        },
    )
    .unwrap();
    assert_eq!(asked.get(), 1, "a pinned jar is still asked for");
    assert_eq!(
        fs::read(pinned.cache_path(&home.0.join("jars"))).unwrap(),
        bytes
    );
}

#[test]
fn conflicting_metadata_for_one_exact_hash_is_refused_across_mods() {
    let (jar, _) = source(b"shared");
    for (id, version) in [("other", "1"), ("example", "2")] {
        let conflicting = JarRef::new(id.into(), version.into(), jar.sha512().into()).unwrap();
        let error = collect_jar_requirements([
            ("alpha", std::slice::from_ref(&jar)),
            ("beta", std::slice::from_ref(&conflicting)),
        ])
        .unwrap_err();
        assert_eq!(*error.first, jar);
        assert_eq!(*error.second, conflicting);
    }
}

#[test]
fn cache_hits_are_offline_and_corrupt_files_are_not_silently_replaced() {
    let home = Scratch::new();
    let (jar, bytes) = source(b"cache");
    let cache = home.0.join("jars");
    fs::create_dir_all(&cache).unwrap();
    let path = cache.join(format!("{}.jar", jar.sha512()));
    fs::write(&path, bytes).unwrap();
    prepare_with(
        &home.0,
        &requirements(std::slice::from_ref(&jar)),
        &BTreeSet::new(),
        Permission::Refuse,
        |_| panic!("cache hit must not use the network"),
        |_, _, _, _| panic!("download"),
    )
    .unwrap();
    fs::write(&path, b"corrupt").unwrap();
    let error = prepare_with(
        &home.0,
        &requirements(&[jar]),
        &BTreeSet::new(),
        Permission::Allow,
        |_| panic!("corrupt cache must fail"),
        |_, _, _, _| panic!("download"),
    )
    .unwrap_err();
    assert!(matches!(error, PrepareError::HashMismatch { .. }));
    assert_eq!(fs::read(path).unwrap(), b"corrupt");
}

/// A cached jar is hashed once: while its size and time stay, Play reads the hash it remembered
/// (here, of bytes since swapped behind its back with the time put back); a jar that changed is
/// hashed again and refused when it no longer matches.
#[test]
fn cached_jars_are_hashed_once_until_they_change() {
    let home = Scratch::new();
    let (jar, bytes) = source(b"cache");
    let cache = home.0.join("jars");
    fs::create_dir_all(&cache).unwrap();
    let path = jar.cache_path(&cache);
    fs::write(&path, &bytes).unwrap();
    let prepare = || {
        prepare_with(
            &home.0,
            &requirements(std::slice::from_ref(&jar)),
            &BTreeSet::new(),
            Permission::Refuse,
            |_| panic!("cache hit must not use the network"),
            |_, _, _, _| panic!("download"),
        )
    };
    prepare().unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let same_size = vec![b'x'; bytes.len()];
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    (&file).write_all(&same_size).unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    prepare().expect("the remembered hash, not a new one");
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(modified + std::time::Duration::from_secs(5))
        .unwrap();
    drop(file);
    let error = prepare().unwrap_err();
    assert!(
        matches!(&error, PrepareError::HashMismatch { actual, .. } if *actual == format!("{:x}", sha2::Sha512::digest(&same_size))),
        "{error}"
    );
}

#[test]
fn all_missing_hashes_share_one_consent_and_each_download_once() {
    let home = Scratch::new();
    let (a, first) = source(b"first");
    let (b, second) = source(b"second");
    let prompts = Cell::new(0);
    let ask = |jars: &[&JarRef]| {
        prompts.set(prompts.get() + 1);
        assert_eq!(jars.len(), 2);
        true
    };
    let lookups = Cell::new(0);
    let mut downloads = 0;
    let jars = collect_jar_requirements([
        ("alpha", [a.clone()].as_slice()),
        ("beta", [b, a.clone()].as_slice()),
    ])
    .unwrap();
    assert_eq!(
        jars.iter().find(|r| r.jar == a).unwrap().owners,
        ["alpha", "beta"]
    );
    prepare_with(
        &home.0,
        &jars,
        &BTreeSet::new(),
        Permission::Ask(&ask),
        |missing| {
            assert_eq!(prompts.get(), 1, "consent precedes metadata requests");
            lookups.set(lookups.get() + 1);
            assert_eq!(missing.len(), 2);
            Ok(missing
                .iter()
                .map(|jar| (jar.sha512().to_owned(), jar.sha512().to_owned()))
                .collect())
        },
        |url, host, jar, dest| {
            assert_eq!(url, jar.sha512());
            assert_eq!(
                host, "cdn.modrinth.com",
                "a looked-up jar keeps Modrinth's host"
            );
            downloads += 1;
            fs::write(
                dest,
                if jar.sha512() == a.sha512() {
                    &first
                } else {
                    &second
                },
            )
            .map_err(|e| e.to_string())
        },
    )
    .unwrap();
    assert_eq!(prompts.get(), 1);
    assert_eq!(lookups.get(), 1);
    assert_eq!(downloads, 2);
    assert_eq!(cached_jars(&home.0.join("jars")), 2);
    fs::remove_file(a.cache_path(&home.0.join("jars"))).unwrap();
    let refusal = prepare_with(
        &home.0,
        &jars,
        &BTreeSet::new(),
        Permission::Refuse,
        |_| panic!("a shared missing jar must refuse before lookup"),
        |_, _, _, _| panic!("a shared missing jar must refuse before downloads"),
    )
    .unwrap_err();
    let PrepareError::Refused { missing } = &refusal else {
        panic!("expected the shared typed missing-file payload");
    };
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].owners, ["alpha", "beta"]);
    assert_eq!(missing[0].jar, a);
    assert_eq!(missing[0].path, a.cache_path(&home.0.join("jars")));
    assert!(refusal.to_string().contains("alpha, beta: example 1:"));
}

#[test]
fn one_unresolved_hash_refuses_the_whole_batch_before_any_download() {
    let home = Scratch::new();
    let (first, _) = source(b"available");
    let (second, _) = source(b"unavailable");
    let error = prepare_with(
        &home.0,
        &requirements(&[first.clone(), second.clone()]),
        &BTreeSet::new(),
        Permission::Allow,
        |missing| {
            assert_eq!(missing.len(), 2);
            Ok(BTreeMap::from([(
                first.sha512().into(),
                "exact.jar".into(),
            )]))
        },
        |_, _, _, _| panic!("an incomplete lookup must not download any file"),
    )
    .unwrap_err();
    let PrepareError::Download { jar, path, .. } = error else {
        panic!("the unresolved file must be named");
    };
    assert_eq!(*jar, second);
    assert_eq!(
        path,
        home.0.join("jars").join(format!("{}.jar", second.sha512()))
    );
    assert!(!home.0.join("jars").exists());
}

#[test]
fn headless_refusal_is_actionable_and_never_contacts_modrinth() {
    let home = Scratch::new();
    let (jar, _) = source(b"missing");
    let expected = format!("{}.jar", jar.sha512());
    let error = prepare_with(
        &home.0,
        &requirements(&[jar]),
        &BTreeSet::new(),
        Permission::Refuse,
        |_| panic!("headless refusal must be offline"),
        |_, _, _, _| panic!("download"),
    )
    .unwrap_err();
    assert!(matches!(&error, PrepareError::Refused { missing } if missing.len() == 1));
    assert!(error.to_string().contains("--allow-jar-downloads"));
    assert!(error.to_string().contains(&expected));
    assert!(!home.0.join("jars").exists());
}

#[test]
fn declined_consent_and_missing_or_failed_lookup_never_download() {
    let home = Scratch::new();
    let (jar, _) = source(b"missing");
    let ask = |_: &[&JarRef]| false;
    let error = prepare_with(
        &home.0,
        &requirements(std::slice::from_ref(&jar)),
        &BTreeSet::new(),
        Permission::Ask(&ask),
        |_| panic!("declined consent must not contact Modrinth"),
        |_, _, _, _| panic!("declined"),
    )
    .unwrap_err();
    assert!(matches!(error, PrepareError::Refused { .. }));
    for result in [Ok(BTreeMap::new()), Err("transport failed".to_owned())] {
        let consented = Cell::new(false);
        let ask = |_: &[&JarRef]| {
            consented.set(true);
            true
        };
        let expected = if result.is_err() {
            "transport failed"
        } else {
            "no exact file"
        };
        let error = prepare_with(
            &home.0,
            &requirements(std::slice::from_ref(&jar)),
            &BTreeSet::new(),
            Permission::Ask(&ask),
            |_| {
                assert!(consented.get());
                result.clone()
            },
            |_, _, _, _| panic!("lookup failed"),
        )
        .unwrap_err();
        let reason = match (&result, error) {
            (Ok(_), PrepareError::Download { reason, .. })
            | (Err(_), PrepareError::Lookup { reason, .. }) => reason,
            _ => panic!("metadata and per-file lookup failures must remain distinct"),
        };
        assert!(reason.contains(expected));
    }
    assert!(!home.0.join("jars").exists());
}

#[test]
fn failed_metadata_lookup_names_every_missing_jar_but_not_cache_hits() {
    let first = JarRef::new("first".into(), "2".into(), "a".repeat(128)).unwrap();
    let second = JarRef::new("second".into(), "3".into(), "b".repeat(128)).unwrap();
    for with_cache_hit in [false, true] {
        let home = Scratch::new();
        let cache = home.0.join("jars");
        let (cached, bytes) = source(b"already cached");
        let cached_path = cache.join(format!("{}.jar", cached.sha512()));
        let mut jars = vec![first.clone(), second.clone()];
        if with_cache_hit {
            fs::create_dir_all(&cache).unwrap();
            fs::write(&cached_path, &bytes).unwrap();
            jars.insert(0, cached);
        }
        let jars = requirements(&jars);
        let prompts = Cell::new(0);
        let ask = |missing: &[&JarRef]| {
            prompts.set(prompts.get() + 1);
            assert_eq!(missing, &[&first, &second]);
            true
        };
        let lookups = Cell::new(0);
        let error = prepare_with(
            &home.0,
            &jars,
            &BTreeSet::new(),
            Permission::Ask(&ask),
            |missing| {
                assert_eq!(prompts.get(), 1);
                assert_eq!(missing, &[&first, &second]);
                lookups.set(lookups.get() + 1);
                Err("transport failed".into())
            },
            |_, _, _, _| panic!("failed metadata must not download any file"),
        )
        .unwrap_err();
        let display = error.to_string();
        let PrepareError::Lookup { missing, reason } = error else {
            panic!("a failed batch must not be attributed to a single jar");
        };
        assert_eq!(prompts.get(), 1);
        assert_eq!(lookups.get(), 1);
        assert_eq!(reason, "transport failed");
        assert!(display.starts_with(
            "Jar metadata lookup failed: transport failed. Put the original files at these exact cache paths, then retry:\n"
        ));
        assert_eq!(missing.len(), 2);
        for (entry, jar) in missing.iter().zip([&first, &second]) {
            let path = cache.join(format!("{}.jar", jar.sha512()));
            assert_eq!(&entry.jar, jar);
            assert_eq!(entry.owners, ["example"]);
            assert_eq!(entry.path, path);
            let line = format!(
                "example: {} {}: {}",
                jar.id(),
                jar.version(),
                path.display()
            );
            assert!(display.lines().any(|actual| actual == line));
        }
        assert!(!display.contains(&cached_path.display().to_string()));
        if with_cache_hit {
            assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
            assert_eq!(fs::read(cached_path).unwrap(), bytes);
        } else {
            assert!(!cache.exists());
        }
    }
}

#[test]
fn final_launch_combines_only_enabled_content_dev_and_adjacent_native_candidates() {
    use horizon_platform::mod_package::mod_list::{DIR, FILE, NATIVE_DIR};
    use std::process::Command;
    let root = Scratch::new();
    let game = root.0.join("game");
    let bin = root.0.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let program = bin.join("horizon-client");
    fs::write(&program, b"synthetic executable placeholder: never run").unwrap();
    let (shared, shared_bytes) = source(b"shared");
    let (dev, dev_bytes) = source(b"dev");
    let (excluded, _) = source(b"must not fetch");
    package(&game.join(DIR), "plain", vec![shared.clone()], false);
    package(&game.join(NATIVE_DIR), "other", vec![shared.clone()], false);
    package(&game.join(DIR), "disabled", vec![excluded.clone()], false);
    package(&game.join(NATIVE_DIR), "next_build", vec![excluded], true);
    package(&bin.join(NATIVE_DIR), "built", vec![shared.clone()], true);
    let dev_path = package(&root.0.join("external"), "dev", vec![dev.clone()], false);
    fs::write(
        game.join(FILE),
        "mod.plain:true\nmod.other:true\nmod.disabled:false\nmod.next_build:true\n",
    )
    .unwrap();
    fs::write(
        bin.join("native-mods.json"),
        r#"{"mods":[{"id":"next_build"}]}"#,
    )
    .unwrap();
    let mut command = Command::new(&program);
    command
        .current_dir(&root.0)
        .env("HORIZON_HOME", root.0.join("wrong-cache"))
        .args(["--game-dir", "game", "--home", "cache", "--dev-mod"])
        .arg(dev_path);
    let error = prepare_launch(
        &mut command,
        &Default::default(),
        Permission::headless(false),
    )
    .unwrap_err();
    let LaunchError::Prepare(PrepareError::Refused { missing }) = error else {
        panic!("expected typed refusal for just the active data candidates");
    };
    let hashes: std::collections::BTreeSet<_> = missing.iter().map(|m| m.jar.sha512()).collect();
    assert_eq!(
        hashes,
        [shared.sha512(), dev.sha512()].into_iter().collect()
    );
    for jar in &missing {
        assert_eq!(
            jar.path,
            root.0
                .join("cache/jars")
                .join(format!("{}.jar", jar.jar.sha512()))
        );
    }
    fs::create_dir_all(root.0.join("cache/jars")).unwrap();
    for (jar, bytes) in [(&shared, shared_bytes), (&dev, dev_bytes)] {
        fs::write(
            root.0
                .join("cache/jars")
                .join(format!("{}.jar", jar.sha512())),
            bytes,
        )
        .unwrap();
    }
    prepare_launch(
        &mut command,
        &Default::default(),
        Permission::headless(false),
    )
    .unwrap();
    assert!(!root.0.join("wrong-cache").exists());
    assert_eq!(cached_jars(&root.0.join("cache/jars")), 2);

    // Dedicated remainder and the wrapper's final environment use the very same cache policy.
    let mut server = Command::new(&program);
    server
        .current_dir(&game)
        .env("HORIZON_HOME", root.0.join("wrong-cache"))
        .args(["--dedicated", "--nogui"]);
    let mut launch = crate::launch::Launch::default();
    launch.env.insert(
        "HORIZON_HOME".into(),
        root.0.join("cache").to_str().unwrap().into(),
    );
    prepare_launch(&mut server, &launch, Permission::headless(false)).unwrap();
}

#[test]
fn information_requests_do_not_read_packages_or_create_a_cache() {
    let root = Scratch::new();
    for flag in ["--help", "-h", "--launch-api"] {
        let mut command = std::process::Command::new(root.0.join("not-installed"));
        command
            .current_dir(&root.0)
            .env("HORIZON_HOME", root.0.join("cache"))
            .args([flag, "--missing-value"]);
        prepare_launch(
            &mut command,
            &Default::default(),
            Permission::headless(false),
        )
        .unwrap();
        assert!(!root.0.join("cache").exists());
    }
}

#[test]
fn a_dedicated_server_never_fetches_a_jar_that_takes_no_data_while_play_does() {
    use horizon_platform::mod_package::mod_list::{DIR, FILE};
    use std::process::Command;
    let root = Scratch::new();
    let game = root.0.join("game");
    let program = root.0.join("horizon-client");
    fs::write(&program, b"synthetic executable placeholder: never run").unwrap();
    let (jar, _) = source(b"assets only");
    let path = package(&game.join(DIR), "art", Vec::new(), false);
    let manifest = path.join("horizon-mod.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str(&format!(
        "[[jar]]\nid='{}'\nversion='{}'\nsha512='{}'\ntake=['assets/example']\n",
        jar.id(),
        jar.version(),
        jar.sha512()
    ));
    fs::write(&manifest, text).unwrap();
    fs::write(game.join(FILE), "mod.art:true\n").unwrap();
    let command = |args: &[&str]| {
        let mut command = Command::new(&program);
        command
            .current_dir(&game)
            .env("HORIZON_HOME", root.0.join("cache"))
            .args(args);
        command
    };
    for args in [&["--dedicated", "--nogui"][..], &["--headless"]] {
        prepare_launch(
            &mut command(args),
            &Default::default(),
            Permission::headless(false),
        )
        .unwrap();
    }
    assert!(!root.0.join("cache/jars").exists());
    let error = prepare_launch(
        &mut command(&[]),
        &Default::default(),
        Permission::headless(false),
    )
    .unwrap_err();
    let LaunchError::Prepare(PrepareError::Refused { missing }) = error else {
        panic!("expected play to need the client-only jar, got {error:?}");
    };
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].jar, jar);
}

/// A native build made before an OVERWRITE mixin had to pin its target's fingerprint (#20554)
/// still starts: the mod it compiled is not refused by the newer rule at launch (#21360). A new
/// build reads the same package under every rule and refuses it.
#[test]
fn an_older_builds_unpinned_overwrite_mixin_does_not_stop_its_launch() {
    use horizon_platform::mod_package::mod_list::NATIVE_DIR;
    let root = Scratch::new();
    let game = root.0.join("game");
    let bin = root.0.join("bin");
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let program = bin.join("horizon-client");
    fs::write(&program, b"synthetic executable placeholder: never run").unwrap();
    let built = package(&bin.join(NATIVE_DIR), "aerobatica", Vec::new(), true);
    let manifest = built.join("horizon-mod.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str(
        "[[native.mixin]]
id='turn-handler'
target='game::Game::tick'
kind='OVERWRITE'
helper='src/lib.rs'
",
    );
    fs::write(&manifest, text).unwrap();
    let mut command = std::process::Command::new(&program);
    command
        .current_dir(&game)
        .env("HORIZON_HOME", root.0.join("cache"));
    prepare_launch(
        &mut command,
        &Default::default(),
        Permission::headless(false),
    )
    .unwrap();
    let error = horizon_platform::mod_package::Package::read(&built)
        .err()
        .unwrap();
    assert!(
        error.contains("E_MIXIN_INVALID: aerobatica:turn-handler: invalid fingerprint"),
        "{error}"
    );
}

#[test]
fn registry_owned_jars_download_unprompted_while_other_jars_prompt_alone() {
    let home = Scratch::new();
    let (reg_jar, reg_bytes) = source(b"registry-only");
    let (shared_jar, shared_bytes) = source(b"shared-with-registry");
    let (other_jar, other_bytes) = source(b"non-registry-only");
    let registry_owners = BTreeSet::from(["reg_mod".to_owned()]);

    // (a) Registry-owned jars (including one shared with another mod) download unprompted.
    let reg_only = collect_jar_requirements([
        ("reg_mod", [reg_jar.clone(), shared_jar.clone()].as_slice()),
        ("local_mod", [shared_jar.clone()].as_slice()),
    ])
    .unwrap();
    let mut downloads = 0;
    prepare_with(
        &home.0,
        &reg_only,
        &registry_owners,
        Permission::Ask(&|_| panic!("registry-owned jars must not prompt")),
        |missing| {
            assert_eq!(missing.len(), 2);
            Ok(missing
                .iter()
                .map(|j| (j.sha512().to_owned(), j.sha512().to_owned()))
                .collect())
        },
        |_, _, jar, dest| {
            downloads += 1;
            let bytes = if jar.sha512() == reg_jar.sha512() {
                &reg_bytes
            } else {
                &shared_bytes
            };
            fs::write(dest, bytes).map_err(|e| e.to_string())
        },
    )
    .unwrap();
    assert_eq!(downloads, 2);

    // (b) When a non-registry jar is also missing, only the non-registry jar is named in the prompt.
    let home2 = Scratch::new();
    let mixed = collect_jar_requirements([
        ("reg_mod", [reg_jar.clone()].as_slice()),
        ("local_mod", [other_jar.clone()].as_slice()),
    ])
    .unwrap();
    let prompts = Cell::new(0);
    let decline = |jars: &[&JarRef]| {
        prompts.set(prompts.get() + 1);
        assert_eq!(jars, &[&other_jar]);
        false
    };
    let error = prepare_with(
        &home2.0,
        &mixed,
        &registry_owners,
        Permission::Ask(&decline),
        |_| panic!("declined prompt must not contact Modrinth"),
        |_, _, _, _| panic!("declined prompt must not download"),
    )
    .unwrap_err();
    assert_eq!(prompts.get(), 1);
    let PrepareError::Refused { missing } = error else {
        panic!("expected refusal, got {error:?}");
    };
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].jar, other_jar);

    let prompts = Cell::new(0);
    let accept = |jars: &[&JarRef]| {
        prompts.set(prompts.get() + 1);
        assert_eq!(jars, &[&other_jar]);
        true
    };
    let mut downloaded = BTreeSet::new();
    prepare_with(
        &home2.0,
        &mixed,
        &registry_owners,
        Permission::Ask(&accept),
        |missing| {
            assert_eq!(missing.len(), 2);
            Ok(missing
                .iter()
                .map(|j| (j.sha512().to_owned(), j.sha512().to_owned()))
                .collect())
        },
        |_, _, jar, dest| {
            downloaded.insert(jar.sha512().to_owned());
            let bytes = if jar.sha512() == reg_jar.sha512() {
                &reg_bytes
            } else {
                &other_bytes
            };
            fs::write(dest, bytes).map_err(|e| e.to_string())
        },
    )
    .unwrap();
    assert_eq!(prompts.get(), 1);
    assert_eq!(
        downloaded,
        BTreeSet::from([reg_jar.sha512().to_owned(), other_jar.sha512().to_owned()])
    );
}

#[test]
fn launch_registry_owners_comes_only_from_present_horizon_mod_entries() {
    use crate::browser::{installed, Kind, SourceId};
    let root = Scratch::new();
    let game = root.0.join("game");
    assert!(launch::registry_owners(&game).is_empty());
    assert!(!game.exists(), "missing game dir must not be created");

    fs::create_dir_all(game.join("horizon-mods")).unwrap();
    fs::create_dir_all(game.join("resourcepacks")).unwrap();
    fs::write(game.join("horizon-mods/reg_mod.hmod"), b"zip").unwrap();
    fs::write(game.join("horizon-mods/modrinth_mod.hmod"), b"zip").unwrap();
    fs::write(game.join("resourcepacks/pack.zip"), b"zip").unwrap();

    let entry = |source, project: &str, kind, file: &str| installed::Entry {
        source,
        project: project.into(),
        slug: project.into(),
        title: project.into(),
        kind,
        version: "1.0.0".into(),
        number: "1.0.0".into(),
        file: file.into(),
        checksum: String::new(),
        page: String::new(),
        dependency: false,
        verdict: None,
        skipped: Vec::new(),
        namespaces: Vec::new(),
        required_deps: Vec::new(),
        pinned_deps: Default::default(),
    };
    installed::Installed {
        entries: vec![
            entry(
                SourceId::Horizon,
                "reg_mod",
                Kind::Mod,
                "horizon-mods/reg_mod.hmod",
            ),
            entry(
                SourceId::Horizon,
                "missing_mod",
                Kind::Mod,
                "horizon-mods/missing_mod.hmod",
            ),
            entry(
                SourceId::Horizon,
                "pack",
                Kind::ResourcePack,
                "resourcepacks/pack.zip",
            ),
            entry(
                SourceId::Modrinth,
                "modrinth_mod",
                Kind::Mod,
                "horizon-mods/modrinth_mod.hmod",
            ),
        ],
    }
    .save(&game)
    .unwrap();

    assert_eq!(
        launch::registry_owners(&game),
        BTreeSet::from(["reg_mod".to_owned()])
    );
}
