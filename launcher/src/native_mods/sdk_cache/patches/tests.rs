use super::*;
use historical::Transport;
use horizon_platform::mod_build::api_gen::functions::{Function, ModuleFile};

const FILE: &str = "crates/game/src/lib.rs";
const OLD: &str = "fn tick() {}";
const NEW: &str = "fn tick(){ }";
const PIN: &str = "0123456789012345678901234567890123456789";

fn index_of(body: &str) -> FunctionIndex {
    let mut index = FunctionIndex::default();
    let sha256 = sha256(body.as_bytes());
    index
        .crates
        .entry("game".into())
        .or_default()
        .modules
        .insert(
            "game".into(),
            vec![ModuleFile {
                path: FILE.into(),
                sha256: sha256.clone(),
            }],
        );
    index.functions.insert(
        "game::tick".into(),
        Function {
            module: "game".into(),
            file: FILE.into(),
            span: [0, body.len()],
            signature_hash: String::new(),
            sha256,
        },
    );
    index
}

fn check(
    cache: &Path,
    stop: &dyn Fn() -> Result<(), String>,
    mut fetch: impl FnMut(&str) -> Result<ureq::Response, Transport>,
) -> Result<(), PatchError> {
    let new = tempfile::tempdir().unwrap();
    let path = new.path().join(FILE);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, NEW).unwrap();
    let n: Native = toml::from_str(&format!(
        r#"
        game = "26.4.1"
        horizon = "{PIN}"
        mixins = "{PIN}"
        [[mixin]]
        id = "row"
        kind = "HEAD"
        cancellable = true
        helper = "src/helper.rs"
        target = "game::tick"
    "#
    ))
    .unwrap();
    let mut history = Historical::default();
    compare(
        &n,
        &index_of(OLD),
        &index_of(NEW),
        |current| current.then(|| new.path().to_owned()),
        |file| history.read(cache, PIN, file, true, stop, &mut fetch),
    )
}

fn unverified() -> Result<(), PatchError> {
    Err(PatchError::Refused(Block::Unverified("game::tick".into())))
}

#[test]
fn historical_wrong_file_is_unverified_even_with_the_right_function() {
    let cache = tempfile::tempdir().unwrap();
    let result = check(cache.path(), &|| Ok(()), |_| {
        Ok(ureq::Response::new(200, "OK", &format!("{OLD}// wrong file")).unwrap())
    });
    assert_eq!(result, unverified());
    assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
}

#[test]
fn historical_404_is_unverified_even_if_the_body_matches() {
    let cache = tempfile::tempdir().unwrap();
    let result = check(cache.path(), &|| Ok(()), |_| {
        Ok(ureq::Response::new(404, "Not Found", OLD).unwrap())
    });
    assert_eq!(result, unverified());
}

#[test]
fn historical_transport_failure_allows_a_fresh_attempt() {
    let cache = tempfile::tempdir().unwrap();
    assert_eq!(
        check(cache.path(), &|| Ok(()), |_| Err(Transport)),
        Err(PatchError::Transport)
    );
    assert_eq!(
        check(cache.path(), &|| Ok(()), |url| {
            assert_eq!(
                url,
                format!("https://raw.githubusercontent.com/horizon-rust/horizon/{PIN}/{FILE}")
            );
            Ok(ureq::Response::new(200, "OK", OLD).unwrap())
        }),
        Ok(())
    );
    assert_eq!(check(cache.path(), &|| Ok(()), |_| Err(Transport)), Ok(()));
    fs::write(cache.path().join(sha256(OLD.as_bytes())), NEW).unwrap();
    assert_eq!(
        check(cache.path(), &|| Ok(()), |_| Err(Transport)),
        Err(PatchError::Transport)
    );
}

#[test]
fn historical_stop_during_download_leaves_no_cache_entry() {
    let cache = tempfile::tempdir().unwrap();
    let stopped = std::cell::Cell::new(false);
    let result = check(
        cache.path(),
        &|| {
            if stopped.get() {
                Err("stopped".into())
            } else {
                Ok(())
            }
        },
        |_| {
            stopped.set(true);
            Ok(ureq::Response::new(200, "OK", OLD).unwrap())
        },
    );
    assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
    assert_eq!(result, unverified());
}

#[test]
fn historical_files_stay_under_crates_at_the_full_revision() {
    let cache = tempfile::tempdir().unwrap();
    let mut history = Historical::default();
    for (commit, path) in [
        ("main", FILE),
        (&PIN[..7], FILE),
        (PIN, "/crates/game.rs"),
        (PIN, "crates/../game.rs"),
        (PIN, "crates//game.rs"),
        (PIN, "crates/%2e%2e/game.rs"),
        (PIN, "crates/a\\b.rs"),
        (PIN, "crates/a?b.rs"),
        (PIN, "tools/game.rs"),
    ] {
        let file = ModuleFile {
            path: path.to_owned(),
            sha256: sha256(OLD.as_bytes()),
        };
        assert_eq!(
            history.read(cache.path(), commit, &file, true, &|| Ok(()), |_| Ok(
                ureq::Response::new(200, "OK", OLD).unwrap()
            )),
            Ok(None)
        );
    }
}

#[test]
fn historical_downloads_bound_each_file_and_the_whole_comparison() {
    let cache = tempfile::tempdir().unwrap();
    let mut history = Historical::default();
    for (i, size) in [
        2 * 1024 * 1024 + 1,
        2 * 1024 * 1024,
        2 * 1024 * 1024,
        2 * 1024 * 1024,
    ]
    .into_iter()
    .enumerate()
    {
        let text = i.to_string().repeat(size);
        let file = ModuleFile {
            path: FILE.into(),
            sha256: sha256(text.as_bytes()),
        };
        let got = history
            .read(cache.path(), PIN, &file, true, &|| Ok(()), |_| {
                Ok(ureq::Response::new(200, "OK", &text).unwrap())
            })
            .unwrap();
        assert_eq!(got.is_some(), matches!(i, 1 | 2));
    }
}
