use super::*;
use serde_json::json;
use std::path::PathBuf;

thread_local! {
    pub(super) static PROFILE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

struct Fixture {
    root: PathBuf,
    server: PathBuf,
    export: PathBuf,
    program: PathBuf,
    config: Config,
}

impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("horizon-permissions-{}", api::random_token()));
        let server = root.join("server");
        let export = root.join("export");
        fs::create_dir_all(&server).unwrap();
        fs::create_dir_all(&export).unwrap();
        let program = export.join("engine");
        fs::write(&program, b"mock engine").unwrap();
        fs::write(export.join("helper.so"), b"helper").unwrap();
        fs::write(export.join("audit.dll"), b"code").unwrap();
        fs::write(
            export.join("native-mods.json"),
            json!({
                "mods":[{"id":"audit","version":"1.0"},{"id":"maps","version":"1.0"}],
                "libraries":[{"mod":"audit","file":"audit.dll","sha256":digest(b"code")}]
            })
            .to_string(),
        )
        .unwrap();
        let mut config = Config::default();
        config.engine.path = program.to_str().unwrap().to_owned();
        config.mod_http = serde_json::from_value(json!({
            "audit":{"hosts":["api.example.com","other.example.com:8443","api.example.com"],"local_hosts":["api.example.com"]},
            "maps":{"hosts":["api.example.com"]},
            "absent":{"hosts":["api.example.com"]},
        })).unwrap();
        fs::write(
            server.join(launch::config::FILE),
            toml::to_string(&config).unwrap(),
        )
        .unwrap();
        PROFILE.set(Some(root.clone()));
        Self {
            root,
            server,
            export,
            program,
            config,
        }
    }

    fn review(&self) -> Review {
        Review::inspect(&self.config, &self.program).unwrap()
    }

    fn store(&self) -> Store {
        Store::open(&self.server).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        PROFILE.set(None);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn service(review: &Review) -> String {
    review
        .requests
        .values()
        .find(|req| req.requester == "audit" && !req.local_hosts && req.host == "api.example.com")
        .unwrap()
        .id
        .clone()
}

#[test]
fn web_approval_tracks_engine_and_shared_code_but_not_world_data() {
    let f = Fixture::new();
    let mut state = State::default();
    let reviewed = f.review();
    state
        .decide(&reviewed, "allow", &service(&reviewed))
        .unwrap();
    fs::write(f.server.join("tiles"), b"ordinary save").unwrap();
    assert!(!f.review().approved(&state).is_default());
    fs::write(f.export.join("helper.so"), b"new helper").unwrap();
    let new = f.review();
    assert!(new.approved(&state).is_default());
    fs::write(f.export.join("helper.so"), b"helper").unwrap();
    fs::write(&f.program, b"different executable").unwrap();
    assert!(f.review().approved(&state).is_default());
    fs::write(&f.program, b"mock engine").unwrap();
    let path = f.export.join("native-mods.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["mods"][1]["id"] = json!("different");
    fs::write(path, record.to_string()).unwrap();
    assert!(f.review().approved(&state).is_default());
    fs::write(f.export.join("audit.dll"), b"replaced library").unwrap();
    assert!(Review::inspect(&f.config, &f.program).is_err());
}

#[test]
fn stock_restarts_without_an_owner_profile_or_mod_record() {
    let f = Fixture::new();
    fs::remove_file(f.export.join("native-mods.json")).unwrap();
    fs::write(f.server.join(launch::config::FILE), "").unwrap();
    for profile in [None, Some(f.server.clone())] {
        PROFILE.set(profile);
        for release in ["stock", "upgraded", "upgraded"] {
            fs::write(&f.program, release).unwrap();
            let mut cmd = Command::new(&f.program);
            cmd.env(ENV, "stale");
            prepare(
                &f.server,
                &f.program,
                &Config::load(&f.server).unwrap(),
                &mut cmd,
            );
            assert!(cmd.get_envs().any(|(name, v)| name == ENV && v.is_none()));
            command(&f.server, &["review".into()]).unwrap();
        }
        assert!(!f.server.join(".horizon-server-permissions").exists());
    }
}

#[test]
fn private_state_failure_disables_web_access_without_blocking_execution() {
    let f = Fixture::new();
    PROFILE.set(Some(f.server.clone()));
    let mut cmd = Command::new(&f.program);
    cmd.env(ENV, "stale");
    prepare(&f.server, &f.program, &f.config, &mut cmd);
    assert!(cmd.get_envs().any(|(name, v)| name == ENV && v.is_none()));
    assert!(command(&f.server, &["allow".into(), service(&f.review())]).is_err());
    assert!(!f.server.join(".horizon-server-permissions").exists());
}

#[test]
fn sdk_library_rows_supply_mod_identities_without_a_top_level_list() {
    let f = Fixture::new();
    let path = f.export.join("native-mods.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record.as_object_mut().unwrap().remove("mods");
    fs::write(&path, record.to_string()).unwrap();
    let review = f.review();
    assert!(review.engine.mods.contains("audit"));
    assert_eq!(review.requests.len(), 3);
    assert!(review.requests.values().all(|req| req.requester == "audit"));
    record["mods"] = json!([{"id":"maps"}]);
    fs::write(path, record.to_string()).unwrap();
    assert!(Engine::inspect(&f.program).is_err());
}

#[test]
fn oversized_approval_leaves_the_previous_policy_and_decision_intact() {
    let mut f = Fixture::new();
    f.config.mod_http.0.get_mut("audit").unwrap().hosts = (0..400)
        .map(|i| format!("host-{i}.{}.example.com", "a".repeat(52)))
        .collect();
    let review = f.review();
    let mut state = State::default();
    for key in review.requests.keys() {
        state.decide(&review, "deny", key).unwrap();
        let before = review.policy(&state).unwrap();
        if let Err(error) = state.decide(&review, "allow", key) {
            assert!(error.contains("24 KiB"));
            assert_eq!(state.status(key), "denied");
            assert!(before.is_some());
            assert_eq!(review.policy(&state).unwrap(), before);
            return;
        }
    }
    panic!("test destinations did not reach the handoff limit");
}

#[test]
fn equivalent_host_entries_share_one_decision() {
    let mut f = Fixture::new();
    f.config.mod_http = serde_json::from_value(json!({"audit":{"hosts":[
        "[0:0:0:0:0:0:0:1]:08080", "[::1]:8080",
        "[::ffff:127.0.0.1]:8080", "[::ffff:7f00:1]:8080",
        "API.example.com:0443", "api.example.com:443", "api.example.com"
    ]}}))
    .unwrap();
    let review = f.review();
    assert_eq!(review.requests.len(), 4);
    let mut state = State::default();
    for id in review.requests.keys() {
        state.decide(&review, "allow", id).unwrap();
    }
    let rules = review.approved(&state);
    let audit = rules.rule("audit").unwrap();
    assert!(audit.allow("http://[::1]:8080").is_ok());
    assert!(audit.allow("http://[::ffff:127.0.0.1]:8080").is_ok());
    assert!(audit.allow("http://api.example.com:443").is_ok());
    assert!(audit.allow("http://api.example.com").is_ok());
    let loopback = review
        .requests
        .values()
        .find(|r| r.host == "[::1]:8080")
        .unwrap();
    state.decide(&review, "deny", &loopback.id).unwrap();
    let rules = review.approved(&state);
    assert!(
        rules
            .rule("audit")
            .unwrap()
            .allow("http://[0:0:0:0:0:0:0:1]:8080")
            .is_err()
    );
}

#[test]
fn a_service_grant_does_not_expand_to_another_mod_host_or_local_address() {
    let mut f = Fixture::new();
    let review = f.review();
    assert_eq!(review.requests.len(), 4);
    let mut state = State::default();
    let id = service(&review);
    assert!(review.approved(&state).is_default());
    state.decide(&review, "allow", &id).unwrap();
    let rules = review.approved(&state);
    let audit = rules.rule("audit").unwrap();
    let target = audit.allow("https://api.example.com/path").unwrap();
    assert!(target.may_dial("8.8.8.8".parse().unwrap()));
    assert!(!target.may_dial("127.0.0.1".parse().unwrap()));
    assert!(audit.allow("https://api.example.com:8443").is_err());
    assert!(audit.allow("https://other.example.com:8443").is_err());
    assert!(rules.rule("maps").is_none());
    f.config.mod_http.0.get_mut("audit").unwrap().max_body_kib = 512;
    assert!(f.review().approved(&state).is_default());
    state.decide(&review, "revoke", &id).unwrap();
    assert!(review.approved(&state).is_default());
    state.decide(&review, "deny", &id).unwrap();
    assert_eq!(state.status(&id), "denied");
}

#[test]
fn one_reviewer_one_service_and_revocation_applies_to_an_open_session() {
    let f = Fixture::new();
    let review = f.review();
    let id = service(&review);
    let mut store = f.store();
    let key = store.state.delegate(&review, "alex", &id).unwrap();
    store.save().unwrap();
    drop(store);
    let decide = |key: &str, action: &str, id: &str| {
        let request = json!({"key":key, "action":action, "id":id});
        panel(&f.server, request.to_string().as_bytes())
    };
    let other = review.requests.keys().find(|k| *k != &id).unwrap();
    assert!(decide(&api::random_token(), "allow", &id).is_err());
    assert!(decide(&key, "allow", other).is_err());
    assert!(decide(&key, "unrestricted", &id).is_err());
    assert_eq!(decide(&key, "review", &id).unwrap()["status"], "pending");
    assert_eq!(decide(&key, "allow", &id).unwrap()["status"], "allowed");
    command(&f.server, &["withdraw".into(), "alex".into()]).unwrap();
    assert!(decide(&key, "deny", &id).is_err());
    assert_eq!(f.store().state.status(&id), "allowed");
}

#[test]
fn owner_can_revoke_an_inactive_decision_and_its_keys_before_rollback() {
    let f = Fixture::new();
    let first = f.review();
    let id = service(&first);
    let mut store = f.store();
    store.state.decide(&first, "allow", &id).unwrap();
    let key = store.state.delegate(&first, "alex", &id).unwrap();
    store.save().unwrap();
    drop(store);

    fs::write(&f.program, b"updated engine").unwrap();
    let current = service(&f.review());
    assert_ne!(current, id);
    command(&f.server, &["allow".into(), current.clone()]).unwrap();
    assert!(command(&f.server, &["allow".into(), id.clone()]).is_err());
    command(&f.server, &["revoke".into(), id.clone()]).unwrap();
    assert_eq!(f.store().state.status(&current), "allowed");

    fs::write(&f.program, b"mock engine").unwrap();
    let rollback = f.review();
    assert_eq!(service(&rollback), id);
    let store = f.store();
    assert!(rollback.approved(&store.state).is_default());
    assert!(authorized(&store.state, &key).is_err());
}

#[test]
fn only_current_destination_grants_reach_a_restart() {
    let f = Fixture::new();
    let review = f.review();
    let id = service(&review);
    let owner = |args: &[&str]| {
        command(
            &f.server,
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    };
    let start = || {
        let mut cmd = Command::new(&f.program);
        // Stale launch state must be discarded, including client-only approvals.
        cmd.env(ENV, "stale")
            .env("HORIZON_CLIENT_WEB_GRANTS", "stale")
            .env("HORIZON_CLIENT_WEB_REVIEW", "stale");
        prepare(&f.server, &f.program, &Config::load(&f.server)?, &mut cmd);
        let value = |name: &str| {
            cmd.get_envs()
                .find(|(k, _)| *k == name)
                .and_then(|(_, v)| v)
        };
        assert!(value("HORIZON_CLIENT_WEB_GRANTS").is_none());
        assert!(value("HORIZON_CLIENT_WEB_REVIEW").is_none());
        Ok::<_, String>(
            value(ENV).map(|text| serde_json::from_str::<ModHttp>(text.to_str().unwrap()).unwrap()),
        )
    };
    assert!(start().unwrap().is_none());
    owner(&["allow", &id]).unwrap();
    let rules = start().unwrap().unwrap();
    assert_eq!(rules.0.len(), 1);
    assert_eq!(rules.0["audit"].hosts, ["api.example.com"]);
    assert!(rules.0["audit"].local_hosts.is_empty());
    owner(&["revoke", &id]).unwrap();
    assert!(start().unwrap().is_none());
}

#[test]
fn host_permissions_are_not_imported_from_an_export_or_copied_server() {
    let f = Fixture::new();
    let review = f.review();
    let mut store = f.store();
    store
        .state
        .decide(&review, "allow", &service(&review))
        .unwrap();
    store.save().unwrap();
    drop(store);
    assert_eq!(fs::read_dir(&f.server).unwrap().count(), 1);
    let other = f.root.join("second-server");
    fs::create_dir(&other).unwrap();
    fs::copy(
        f.server.join(launch::config::FILE),
        other.join(launch::config::FILE),
    )
    .unwrap();
    // Even copying a valid decision file into the restored server tree cannot import approvals.
    let source = fs::read_dir(f.root.join(".horizon-server-permissions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    fs::copy(source, other.join("permissions.json")).unwrap();
    let fresh = Store::open(&other).unwrap();
    assert!(review.approved(&fresh.state).is_default());
    assert!(Store::at(&other.join("untrusted"), &other).is_err());
}
