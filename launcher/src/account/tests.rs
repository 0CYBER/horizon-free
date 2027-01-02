//! The sign-in chain against a local mock of the Microsoft, Xbox Live and Minecraft endpoints
//! (recorded response shapes, mock tokens only), and the keychain abstraction in memory.
use super::*;
use crate::test_lock::poison_lock;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

const UUID: &str = "069a79f444e94726a5befca90e38aaf5";

/// What the mock answers and what it was asked.
#[derive(Default)]
struct Mock {
    /// Polls left before the token endpoint stops saying authorization_pending.
    pending: usize,
    /// Polls the token endpoint drops without an answer first (a flaky connection).
    dropped: usize,
    /// Polls the token endpoint answers 503 temporarily_unavailable first (Microsoft busy).
    busy: usize,
    xerr: Option<u64>,
    owns_game: bool,
    /// Entitlements calls so far / the first call that owns the game (tests
    /// where the selected account no longer owns it but another does).
    entitlement_calls: usize,
    owns_from_call: usize,
    /// The profile endpoint answers as the splitscreen partner (uuid `c`).
    partner_profile: bool,
    /// Scripted profile replies, followed by the normal account.
    profile_statuses: std::collections::VecDeque<u16>,
    /// What `launcher/login` answers instead of a token (an older service, an outage).
    launcher_login_refused: Option<u16>,
    /// Mojang's session server refuses `join` (the token was revoked since it was renewed).
    join_refused: bool,
    /// Rejects this `Authorization` header with 401 on `mcstore` / `profile`.
    reject_token: Option<String>,
    /// Every request: method, path and body.
    log: Vec<(String, String, String)>,
}

fn reply(status: u16, body: Value) -> (u16, String) {
    (status, body.to_string())
}

fn route(mock: &mut Mock, method: &str, path: &str, auth: &str, body: &str) -> (u16, String) {
    let form = |key: &str| {
        body.split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.replace('+', " ").replace("%3A", ":").replace("%20", " "))
    };
    match (method, path) {
        ("POST", "/ms/devicecode") => {
            assert_eq!(form("client_id").as_deref(), Some("test-client"));
            assert_eq!(form("scope").as_deref(), Some(SCOPE));
            reply(
                200,
                json!({"user_code": "ABCD-EFGH", "device_code": "dev-1", "verification_uri": "https://www.microsoft.com/link", "expires_in": 900, "interval": 1}),
            )
        }
        ("POST", "/ms/token") => match form("grant_type").as_deref() {
            Some("urn:ietf:params:oauth:grant-type:device_code") if mock.dropped > 0 => {
                mock.dropped -= 1;
                (0, String::new())
            }
            Some("urn:ietf:params:oauth:grant-type:device_code") if mock.busy > 0 => {
                mock.busy -= 1;
                reply(503, json!({"error": "temporarily_unavailable"}))
            }
            Some("urn:ietf:params:oauth:grant-type:device_code") if mock.pending > 0 => {
                mock.pending -= 1;
                reply(400, json!({"error": "authorization_pending"}))
            }
            Some("urn:ietf:params:oauth:grant-type:device_code") => {
                assert_eq!(form("device_code").as_deref(), Some("dev-1"));
                reply(
                    200,
                    json!({"access_token": "ms-access-1", "refresh_token": "ms-refresh-1", "expires_in": 3600}),
                )
            }
            Some("refresh_token") if form("refresh_token").as_deref() == Some("ms-refresh-1") => {
                reply(
                    200,
                    json!({"access_token": "ms-access-2", "refresh_token": "ms-refresh-2"}),
                )
            }
            _ => reply(400, json!({"error": "invalid_grant"})),
        },
        ("POST", "/xbl") => {
            let v: Value = serde_json::from_str(body).unwrap();
            assert!(v["Properties"]["RpsTicket"]
                .as_str()
                .unwrap()
                .starts_with("d=ms-access-"));
            assert_eq!(v["RelyingParty"], "http://auth.xboxlive.com");
            reply(
                200,
                json!({"Token": "xbl-token", "DisplayClaims": {"xui": [{"uhs": "uhs-1"}]}}),
            )
        }
        ("POST", "/xsts") => {
            let v: Value = serde_json::from_str(body).unwrap();
            assert_eq!(v["Properties"]["UserTokens"][0], "xbl-token");
            assert_eq!(v["RelyingParty"], "rp://api.minecraftservices.com/");
            match mock.xerr {
                Some(code) => reply(401, json!({"Identity": "0", "XErr": code, "Message": ""})),
                None => reply(
                    200,
                    json!({"Token": "xsts-token", "DisplayClaims": {"xui": [{"uhs": "uhs-1", "xid": "2535400000000000"}]}}),
                ),
            }
        }
        ("POST", "/mc/launcher/login") => {
            let v: Value = serde_json::from_str(body).unwrap();
            assert_eq!(v["xtoken"], "XBL3.0 x=uhs-1;xsts-token");
            assert_eq!(v["platform"], "PC_LAUNCHER");
            match mock.launcher_login_refused {
                Some(status) => reply(
                    status,
                    json!({"path": "/launcher/login", "error": "UNAUTHORIZED"}),
                ),
                None => reply(
                    200,
                    json!({"access_token": "mc-token", "token_type": "Bearer", "expires_in": 86400}),
                ),
            }
        }
        ("POST", "/mc/authentication/login_with_xbox") => {
            let v: Value = serde_json::from_str(body).unwrap();
            assert_eq!(v["identityToken"], "XBL3.0 x=uhs-1;xsts-token");
            reply(
                200,
                json!({"username": "mock", "access_token": "mc-token", "token_type": "Bearer", "expires_in": 86400}),
            )
        }
        ("GET", "/mc/entitlements/mcstore") => {
            if mock.reject_token.as_deref() == Some(auth) {
                return reply(401, json!({"error": "Unauthorized"}));
            }
            assert_eq!(auth, "Bearer mc-token");
            let call = mock.entitlement_calls;
            mock.entitlement_calls += 1;
            let items = if mock.owns_game && call >= mock.owns_from_call {
                json!([{"name": "product_minecraft", "signature": "x"}, {"name": "game_minecraft", "signature": "x"}])
            } else {
                json!([])
            };
            reply(200, json!({"items": items, "signature": "x", "keyId": "1"}))
        }
        ("GET", "/mc/minecraft/profile") => {
            let status = mock.profile_statuses.pop_front().unwrap_or(200);
            if status == 404 {
                return reply(
                    status,
                    json!({"path": "/minecraft/profile", "errorType": "NOT_FOUND", "error": "NOT_FOUND"}),
                );
            }
            let (pid, pname) = if mock.partner_profile {
                ("c", "Cal")
            } else {
                (UUID, "Notch")
            };
            reply(
                status,
                json!({
                    "id": pid, "name": pname,
                    "skins": [{"id": "s1", "state": "ACTIVE", "url": "http://textures.minecraft.net/texture/abc", "variant": "SLIM"}],
                    "capes": [{"id": "c1", "state": "INACTIVE", "url": "http://textures.minecraft.net/texture/cape1", "alias": "Migrator"},
                              {"id": "c2", "state": "ACTIVE", "url": "http://textures.minecraft.net/texture/cape2", "alias": "Vanilla"}],
                }),
            )
        }
        ("POST", "/session/session/minecraft/join") => {
            let v: Value = serde_json::from_str(body).unwrap();
            if mock.join_refused {
                return reply(403, json!({"error": "ForbiddenOperationException"}));
            }
            assert_eq!(v["accessToken"], "mc-token");
            assert_eq!(
                (v["selectedProfile"].as_str(), v["serverId"].as_str()),
                (Some(UUID), Some("svc-42"))
            );
            (204, String::new())
        }
        _ => reply(404, json!({"error": "NotFound"})),
    }
}

/// A one-thread HTTP/1.1 server: one request per connection.
fn serve(mock: Arc<Mutex<Mock>>) -> Endpoints {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let (method, path) = (
                parts.next().unwrap_or("").to_owned(),
                parts.next().unwrap_or("").to_owned(),
            );
            let (mut length, mut auth) = (0, String::new());
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end();
                if header.is_empty() {
                    break;
                }
                let (k, v) = header.split_once(':').unwrap();
                match k.to_ascii_lowercase().as_str() {
                    "content-length" => length = v.trim().parse().unwrap(),
                    "authorization" => auth = v.trim().to_owned(),
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let (status, text) = {
                let mut m = mock.lock().unwrap();
                // A bare `GET /` is a local tool probing every new port (T3 Code does, on the Mac
                // mini), not the launcher: no endpoint here is the root.
                if (method.as_str(), path.as_str()) != ("GET", "/") {
                    m.log.push((method.clone(), path.clone(), body.clone()));
                }
                route(&mut m, &method, &path, &auth, &body)
            };
            // Status 0: close the connection without an answer.
            if status == 0 {
                continue;
            }
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    Endpoints {
        microsoft: format!("{base}/ms"),
        xbox_user: format!("{base}/xbl"),
        xsts: format!("{base}/xsts"),
        minecraft: format!("{base}/mc"),
    }
}

fn mock(f: impl FnOnce(&mut Mock)) -> (Arc<Mutex<Mock>>, Endpoints) {
    let mut m = Mock {
        owns_game: true,
        ..Default::default()
    };
    f(&mut m);
    let m = Arc::new(Mutex::new(m));
    let ep = serve(m.clone());
    (m, ep)
}

#[test]
fn the_whole_chain() {
    let (m, ep) = mock(|m| m.pending = 2);
    let code = device_code(&ep, "test-client").unwrap();
    assert_eq!(
        (code.user_code.as_str(), code.verification_uri.as_str()),
        ("ABCD-EFGH", "https://www.microsoft.com/link")
    );
    let ms = wait_for_sign_in(&ep, "test-client", &code, &|| false).unwrap();
    let (account, secrets) = finish_sign_in(&ep, ms).unwrap();
    assert_eq!(
        account,
        Account {
            uuid: UUID.into(),
            name: "Notch".into(),
            skin: Some((
                "http://textures.minecraft.net/texture/abc".into(),
                "slim".into()
            )),
            cape: Some("http://textures.minecraft.net/texture/cape2".into()),
        }
    );
    assert_eq!(secrets.minecraft_token, "mc-token");
    assert_eq!(secrets.xuid.as_deref(), Some("2535400000000000"));
    assert!(secrets.minecraft_expires_at > now() + 80000);
    // Two pending polls, then the token; then Xbox, XSTS, Minecraft, entitlements, profile.
    let paths: Vec<String> = m
        .lock()
        .unwrap()
        .log
        .iter()
        .map(|(_, p, _)| p.clone())
        .collect();
    assert_eq!(
        paths,
        [
            "/ms/devicecode",
            "/ms/token",
            "/ms/token",
            "/ms/token",
            "/xbl",
            "/xsts",
            "/mc/launcher/login",
            "/mc/entitlements/mcstore",
            "/mc/minecraft/profile"
        ]
    );
    assert!(!format!("{secrets:?}").contains("mc-token"));
}

#[test]
fn login_with_xbox_signs_in_when_launcher_login_refuses() {
    for status in [401, 404, 503] {
        let (m, ep) = mock(|m| m.launcher_login_refused = Some(status));
        let ms = MsTokens {
            access: "ms-access-1".into(),
            refresh: "r".into(),
        };
        let (account, secrets) = finish_sign_in(&ep, ms).unwrap();
        assert_eq!(account.uuid, UUID);
        assert_eq!(secrets.minecraft_token, "mc-token");
        // The same owner check follows, with the token login_with_xbox gave.
        assert!(secrets.owns);
        let paths: Vec<String> = m
            .lock()
            .unwrap()
            .log
            .iter()
            .map(|(_, p, _)| p.clone())
            .collect();
        assert_eq!(
            paths[2..],
            [
                "/mc/launcher/login",
                "/mc/authentication/login_with_xbox",
                "/mc/entitlements/mcstore",
                "/mc/minecraft/profile"
            ]
        );
    }
    // Either way, an account that doesn't own the game is refused.
    let (_, ep) = mock(|m| {
        m.launcher_login_refused = Some(503);
        m.owns_game = false;
    });
    let ms = MsTokens {
        access: "ms-access-1".into(),
        refresh: "r".into(),
    };
    assert_eq!(finish_sign_in(&ep, ms).unwrap_err(), DOES_NOT_OWN);
}

fn plain_account(uuid: &str, name: &str) -> Account {
    Account {
        uuid: uuid.into(),
        name: name.into(),
        skin: None,
        cape: None,
    }
}

fn notch() -> Account {
    plain_account(UUID, "Notch")
}

/// A signed-in account's secrets: a token good for two hours, and the last ownership answer.
fn secrets(token: &str, owns: bool) -> Secrets {
    Secrets {
        refresh_token: "ms-refresh-1".into(),
        sign_in_required: false,
        minecraft_token: token.into(),
        minecraft_expires_at: now() + 7200,
        xuid: None,
        owns,
        // Never answered: Play asks the services, as before the answer was kept.
        owns_checked_at: 0,
    }
}

/// Nothing listens there: every request fails as with no network.
fn offline() -> Endpoints {
    let port = refused_port();
    Endpoints {
        microsoft: format!("http://127.0.0.1:{port}/ms"),
        xbox_user: format!("http://127.0.0.1:{port}/xbl"),
        xsts: format!("http://127.0.0.1:{port}/xsts"),
        minecraft: format!("http://127.0.0.1:{port}/mc"),
    }
}

#[test]
fn refresh_only_when_the_token_runs_out() {
    let (m, ep) = mock(|_| {});
    let Check::Owns(_, kept) = check(
        &ep,
        Some("test-client"),
        &notch(),
        secrets("mc-token", true),
    ) else {
        panic!("owns");
    };
    assert_eq!(kept.refresh_token, "ms-refresh-1");
    // Entitlements and profile only: the token had two hours left.
    assert_eq!(m.lock().unwrap().log.len(), 2);
    let stale = Secrets {
        minecraft_expires_at: now() + 60,
        ..kept.clone()
    };
    let Check::Owns(renewed_account, renewed) = check(&ep, Some("test-client"), &notch(), stale)
    else {
        panic!("owns");
    };
    assert_eq!(
        (
            renewed.refresh_token.as_str(),
            renewed.minecraft_token.as_str()
        ),
        ("ms-refresh-2", "mc-token")
    );
    assert!(renewed_account.skin.is_some());
    let revoked = Secrets {
        refresh_token: "revoked".into(),
        minecraft_expires_at: 0,
        ..kept
    };
    assert!(matches!(
        check(&ep, Some("test-client"), &notch(), revoked),
        Check::NoAnswer(e, s) if e == SIGN_IN_AGAIN && s.owns
    ));
}

/// An accounts.json with Notch signed in and playing, his secrets in `store`.
fn signed_in(store: &MemoryStore, secrets: &Secrets) -> Accounts {
    let mut accounts = Accounts::default();
    accounts.add(store, notch(), secrets).unwrap();
    accounts
}

/// An accounts.json that is never there: a refresh in these tests saves no profile, and never
/// touches the developer's own launcher data.
fn nowhere() -> PathBuf {
    std::env::temp_dir()
        .join(format!(
            "horizon-launcher-no-accounts-{}",
            std::process::id()
        ))
        .join("accounts.json")
}

fn kept(store: &MemoryStore) -> Secrets {
    secrets_in(store, UUID).unwrap()
}

/// A partner whose renewed token the keychain refuses to keep still gets a
/// session this launch — and the loss is said, not silent.
#[test]
fn a_partner_whose_renewed_token_wont_save_is_said_so() {
    let _guard = unsaved_guard();
    let _ = take_unsaved();
    let (_, ep) = mock(|m| m.partner_profile = true);
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let cal = plain_account("c", "Cal");
    let expired = Secrets {
        minecraft_expires_at: 0,
        ..secrets("old", true)
    };
    accounts.add(&store, cal, &expired).unwrap();
    accounts.selected = Some(UUID.into());
    let refusing = Refusing(store);
    let dir = std::env::temp_dir().join(format!("hz-split-unsaved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let env = account_sessions(&ep, Some("test-client"), &refusing, &dir, &mut accounts);
    let list: Vec<Value> = serde_json::from_str(&env[0].1).unwrap();
    let cal = list.iter().find(|entry| entry["uuid"] == "c").unwrap();
    assert!(
        cal.get("file").is_some(),
        "the session is still handed over: {cal}"
    );
    let said = take_unsaved().expect("the failed keep is reported");
    assert!(
        said.starts_with("Cal's renewed sign-in couldn't be saved"),
        "{said}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Several failed saves in one launch accumulate: taking shows them all,
/// once, joined — a later partner's notice does not replace the selected
/// account's.
#[test]
fn unsaved_notices_accumulate_until_taken() {
    let _guard = unsaved_guard();
    let _ = take_unsaved();
    note_unsaved("one".into());
    note_unsaved("two".into());
    assert_eq!(take_unsaved().as_deref(), Some("one\ntwo"));
    assert_eq!(take_unsaved(), None);
}

/// What `file` holds once the launcher has started `game`, if it is there.
fn started_with(game: &mut std::process::Command, file: &Path) -> Option<String> {
    crate::backend::starting(game, |_| Ok(std::fs::read_to_string(file).ok())).unwrap()
}

/// #29064: preparing a game can take longer than its session file lasts, so the file is written
/// as the game it was made for starts.
#[test]
fn a_session_file_is_written_as_its_game_starts() {
    let home = tempfile::tempdir().unwrap();
    let pass = Launch {
        session: Some((notch(), secrets("mc-token", true))),
        ..Launch::default()
    };
    let file = session_file(home.path(), pass, Vec::new()).file.unwrap();
    let mut another = std::process::Command::new("game");
    assert_eq!(started_with(&mut another, &file), None);
    let mut game = std::process::Command::new("game");
    game.arg("--session-file").arg(&file);
    assert!(started_with(&mut game, &file).unwrap().contains("mc-token"));
}

/// The disk can fill up, or the folder go, while the game is prepared.
#[test]
fn a_game_whose_session_file_cannot_be_written_does_not_start() {
    let home = tempfile::tempdir().unwrap();
    let pass = Launch {
        session: Some((notch(), secrets("mc-token", true))),
        ..Launch::default()
    };
    let file = session_file(home.path(), pass, Vec::new()).file.unwrap();
    std::fs::remove_dir_all(home.path().join("sessions")).unwrap();
    let mut game = std::process::Command::new("game");
    game.arg("--session-file").arg(&file);
    let mut started = false;
    let result = crate::backend::starting(&mut game, |_| {
        started = true;
        Ok(())
    });
    assert!(!started);
    let error = result.unwrap_err();
    assert!(error.contains(&*file.to_string_lossy()), "{error}");
}

#[test]
fn splitscreen_gets_the_other_accounts_that_still_hold() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let expired = Secrets {
        minecraft_expires_at: 0,
        ..secrets("old", true)
    };
    for (name, uuid, s) in [
        ("Bea", "b", secrets("bea-token", true)),
        ("Cal", "c", expired),
        ("Dan", "d", secrets("dan-token", false)),
    ] {
        accounts.add(&store, plain_account(uuid, name), &s).unwrap();
    }
    accounts.selected = Some(UUID.into());
    let dir = std::env::temp_dir().join(format!("hz-split-sessions-{}", std::process::id()));
    // No network: Cal can't be renewed and Dan doesn't own the game; neither stops the launch.
    let env = account_sessions(&offline(), Some("test-client"), &store, &dir, &mut accounts);
    let (key, json) = &env[0];
    assert_eq!(*key, "HORIZON_ACCOUNT_SESSIONS");
    let list: Vec<Value> = serde_json::from_str(json).unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0]["name"], "Bea");
    assert_eq!(list[1]["name"], "Cal");
    assert!(list[1]["skipped"]
        .as_str()
        .unwrap()
        .contains("Sign in again"));
    assert!(list[1].get("file").is_none());
    assert_eq!(list[2]["name"], "Dan");
    assert!(list[2]["skipped"].as_str().unwrap().contains("ownership"));
    assert!(!json.contains("access_token") && !json.contains("dan-token"));
    let path = PathBuf::from(list[0]["file"].as_str().unwrap());
    let file = started_with(std::process::Command::new("game").env(key, json), &path).unwrap();
    assert!(file.contains("bea-token") && !file.contains("mc-token"));
    // Only the Minecraft token goes: the refresh token stays in the keychain.
    assert!(!file.contains("ms-refresh-1"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600, "only the player reads it");
        assert_eq!(mode(&dir), 0o700, "nor lists the folder");
    }
    let _ = std::fs::remove_dir_all(&dir);
    // Alone: nothing.
    let mut alone = signed_in(&store, &secrets("mc-token", true));
    let env = account_sessions(&offline(), Some("test-client"), &store, &dir, &mut alone);
    assert!(env.is_empty());
    // Only for a game whose Splitscreen setting is on.
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!splitscreen_on(&dir));
    std::fs::write(
        dir.join("horizon-extras.txt"),
        "zoom:false\nsplitscreen:false\n",
    )
    .unwrap();
    assert!(!splitscreen_on(&dir));
    std::fs::write(
        dir.join("horizon-extras.txt"),
        "zoom:false\nsplitscreen:true\n",
    )
    .unwrap();
    assert!(splitscreen_on(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn splitscreen_never_hands_over_an_account_sent_back_to_sign_in() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    // A token with hours left, for an account the services sent back to sign-in (a refused
    // refresh, or a token that now names another profile).
    let refused = Secrets {
        sign_in_required: true,
        ..secrets("other-profile-token", true)
    };
    let eve = plain_account("e", "Eve");
    accounts.add(&store, eve, &refused).unwrap();
    accounts.selected = Some(UUID.into());
    let dir = std::env::temp_dir().join(format!("hz-split-refused-{}", std::process::id()));
    // With time to renew, and out of time: never offered either way.
    for deadline in [
        std::time::Instant::now() + std::time::Duration::from_secs(10),
        std::time::Instant::now(),
    ] {
        let env = account_sessions_until(
            &offline(),
            Some("test-client"),
            &store,
            &dir,
            &mut accounts,
            deadline,
        );
        let list: Vec<Value> = serde_json::from_str(&env[0].1).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["name"], "Eve");
        assert!(list[0].get("file").is_none());
        assert!(list[0]["skipped"]
            .as_str()
            .unwrap()
            .contains("Sign in again"));
    }
    let written = std::fs::read_dir(&dir).map_or(0, |d| d.count());
    assert_eq!(written, 0, "no session file for it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unread_session_files_go_once_the_game_would_refuse_them() {
    let dir = std::env::temp_dir().join(format!("hz-session-reap-{}", std::process::id()));
    let secrets = secrets("not-a-real-token", true);
    let waiting = write_session_file(&dir, &notch(), &secrets).unwrap();
    let stale = write_session_file(&dir, &notch(), &secrets).unwrap();
    let read = write_session_file(&dir, &notch(), &secrets).unwrap();
    // A game that never started: its file is past the age the game takes.
    std::fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(300))
        .unwrap();
    // A game that started took its file (and deleted it).
    std::fs::remove_file(&read).unwrap();
    let mut unread = vec![waiting.clone(), stale.clone(), read];
    reap(&mut unread, SESSION_FILE_LIFE);
    assert!(waiting.exists(), "a game may still take it");
    assert!(!stale.exists(), "no token left behind");
    assert_eq!(unread, std::slice::from_ref(&waiting));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_owner_plays_with_a_session() {
    let (_, ep) = mock(|_| {});
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let pass = launch(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    let (account, session) = pass.session.unwrap();
    assert_eq!(
        (account.name.as_str(), session.minecraft_token.as_str()),
        ("Notch", "mc-token")
    );
    assert!(pass.owner.is_some() && pass.offline.is_none());
    // The profile as the services have it now (the skin is new).
    assert!(accounts.selected().unwrap().skin.is_some());
}

/// A keychain that reads but refuses to keep anything new (#3249).
struct Refusing(MemoryStore);
impl SecretStore for Refusing {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        Err("the keyring is locked".into())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.delete(key)
    }
    fn persistent(&self) -> bool {
        true
    }
    fn operations(&self) -> &Mutex<()> {
        self.0.operations()
    }
}

/// `UNSAVED` is one process-global slot: tests that produce or drain it hold
/// this for their whole sequence, or a parallel test eats their notice.
static UNSAVED_LOCK: Mutex<()> = Mutex::new(());

fn unsaved_guard() -> std::sync::MutexGuard<'static, ()> {
    UNSAVED_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn a_renewed_sign_in_the_keychain_refuses_still_plays_and_says_so() {
    let _guard = unsaved_guard();
    let (_, ep) = mock(|_| {});
    let store = MemoryStore::default();
    let stale = Secrets {
        minecraft_expires_at: now() + 60,
        ..secrets("old-token", true)
    };
    let mut accounts = signed_in(&store, &stale);
    let refusing = Refusing(store);
    let pass = launch(&ep, Some("test-client"), &refusing, &mut accounts).unwrap();
    assert_eq!(pass.session.unwrap().1.minecraft_token, "mc-token");
    #[cfg(not(target_os = "macos"))]
    let said = "Notch's renewed sign-in couldn't be saved in the keychain (the keyring is \
                locked): you may have to sign in again next time.";
    #[cfg(target_os = "macos")]
    let said = "Notch's renewed sign-in couldn't be saved in the secrets file (the keyring is locked). You may have to sign in again next time.";
    assert_eq!(pass.unsaved.as_deref(), Some(said));
    assert_eq!(take_unsaved().as_deref(), Some(said));
    assert_eq!(take_unsaved(), None, "said once");
    // Nothing to save, nothing to say.
    let recent = Secrets {
        owns_checked_at: now(),
        ..secrets("mc-token", true)
    };
    let mut accounts = signed_in(&refusing.0, &recent);
    let pass = launch(&ep, Some("test-client"), &refusing, &mut accounts).unwrap();
    assert!(pass.unsaved.is_none());
}

#[test]
fn a_no_from_the_services_blocks_at_once() {
    let (_, ep) = mock(|m| m.owns_game = false);
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    assert!(accounts.has_owner(&store));
    assert_eq!(
        launch(&ep, Some("test-client"), &store, &mut accounts).unwrap_err(),
        NoOwner::default()
    );
    // The answer is kept beside the tokens: offline now, it still says no.
    assert!(!kept(&store).owns && !accounts.has_owner(&store));
    assert_eq!(
        launch(&offline(), Some("test-client"), &store, &mut accounts).unwrap_err(),
        NoOwner::default()
    );
    assert_eq!(
        NoOwner::default().to_string(),
        "Sign in with a Microsoft account that owns Minecraft: Java Edition to play."
    );
    assert_eq!(
        NoOwner::default().in_window(),
        "Sign in with a Microsoft account that owns Minecraft: Java Edition to play. Open Settings and sign in under Account."
    );
}

#[test]
fn no_network_never_blocks_a_past_owner() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let pass = launch(&offline(), Some("test-client"), &store, &mut accounts).unwrap();
    // Plays, offline, and says why.
    assert!(pass.session.is_none() && pass.owner.is_none());
    assert!(pass.offline.unwrap().contains("Could not reach"));
    // A token to renew with no network, or a build without sign-in: the same.
    let stale = Secrets {
        minecraft_expires_at: 0,
        ..secrets("mc-token", true)
    };
    let mut accounts = signed_in(&store, &stale);
    assert!(launch(&offline(), Some("test-client"), &store, &mut accounts).is_ok());
    assert!(launch(&offline(), None, &store, &mut accounts).is_ok());
    // An account that never passed doesn't pass offline.
    let mut accounts = signed_in(&store, &secrets("mc-token", false));
    assert!(launch(&offline(), Some("test-client"), &store, &mut accounts).is_err());
}

#[test]
fn accounts_from_before_the_gate_owned_the_game_at_sign_in() {
    let old = r#"{"refresh_token":"r","minecraft_token":"t","minecraft_expires_at":1,"xuid":null}"#;
    assert!(serde_json::from_str::<Secrets>(old).unwrap().owns);
}

#[test]
fn any_owner_opens_the_gate_and_the_one_who_plays_brings_the_session() {
    let (m, ep) = mock(|_| {});
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    // A second account, no longer in the keychain, plays.
    accounts.accounts.push(plain_account("other", "Alex"));
    accounts.selected = Some("other".into());
    let pass = launch(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    assert!(pass.session.is_none());
    assert!(pass
        .offline
        .unwrap()
        .starts_with("Alex is no longer signed in"));
    assert_eq!(pass.owner.unwrap().0.name, "Notch");
    // Nobody selected (a download's gate): the gate asks afresh even though Notch's answer
    // of a moment ago is trusted for Play, and no session comes back.
    accounts.selected = None;
    m.lock().unwrap().log.clear();
    let pass = launch_fresh(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    assert!(pass.session.is_none() && pass.offline.is_none());
    assert_eq!(pass.owner.unwrap().0.name, "Notch");
    assert_eq!(
        m.lock()
            .unwrap()
            .log
            .iter()
            .map(|(_, p, _)| p.as_str())
            .collect::<Vec<_>>(),
        ["/mc/entitlements/mcstore", "/mc/minecraft/profile"],
        "asked again now, as a download requires"
    );
    // No account at all.
    assert!(launch(&ep, Some("test-client"), &store, &mut Accounts::default()).is_err());
}

#[test]
fn offline_names_play_only_beside_an_owner() {
    let store = MemoryStore::default();
    let mut accounts = Accounts::default();
    let refused = accounts.play_as(&store, Player::Offline("Builder_1".into()));
    assert_eq!(refused.unwrap_err(), OFFLINE_NEEDS_OWNER);
    assert!(accounts.offline.is_empty());
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    accounts
        .play_as(&store, Player::Offline("Builder_1".into()))
        .unwrap();
    // Signing the last owner out keeps the name, which no longer plays.
    accounts.remove(&store, UUID).unwrap();
    assert_eq!(accounts.offline, ["Builder_1"]);
    assert_eq!(accounts.player(), Player::Offline("Builder_1".into()));
    assert!(!accounts.has_owner(&store));
    let (_, ep) = mock(|_| {});
    assert!(launch(&ep, Some("test-client"), &store, &mut accounts).is_err());
    assert!(accounts
        .play_as(&store, Player::Offline("Builder_2".into()))
        .is_err());
}

#[test]
fn the_games_own_name_plays_with_the_look_kept_for_it() {
    // The name the game makes up keeps its look under `skins::GAME_LOOK`, so "New name" (which
    // replaces the name) doesn't lose the skin the player picked.
    let mut accounts = Accounts::default();
    assert_eq!(accounts.look_key(), Some(crate::skins::GAME_LOOK));
    // An offline name brings its own look.
    accounts.offline = vec!["Builder_1".into()];
    accounts.offline_selected = Some("Builder_1".into());
    assert_eq!(accounts.look_key(), Some("Builder_1"));
    // The game's name again: the reserved look, whatever name it has today.
    accounts.offline_selected = None;
    assert_eq!(accounts.look_key(), Some(crate::skins::GAME_LOOK));
    // A Microsoft account's skin comes from the game, not from a look the launcher keeps.
    let store = MemoryStore::default();
    let accounts = signed_in(&store, &secrets("mc-token", true));
    assert_eq!(accounts.look_key(), None);
}

#[test]
fn the_developer_option_off_is_the_owner_gate() {
    let store = MemoryStore::default();
    let mut accounts = Accounts::default();
    let refused = accounts.play_as_with(&store, Player::Offline("Builder_1".into()), false);
    assert_eq!(refused.unwrap_err(), OFFLINE_NEEDS_OWNER);
    assert_eq!(accounts, Accounts::default());
    let (_, ep) = mock(|m| m.owns_game = false);
    let refused = launch_for_game(&ep, Some("test-client"), &store, &mut accounts, false);
    assert_eq!(refused.unwrap_err(), NoOwner::default());
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let refused = launch_for_game(&ep, Some("test-client"), &store, &mut accounts, false);
    assert_eq!(refused.unwrap_err(), NoOwner::default());
}

/// The gate trusts this launch's verdict, not the keychain copy a failed
/// save left behind — in both directions.
#[test]
fn the_owner_gate_trusts_this_launch_when_the_save_fails() {
    let _guard = unsaved_guard();
    let _ = take_unsaved();
    // Cached not-owner, services say Owns, keychain refuses the save: the
    // pass holds a session, so the game still plays (with the warning).
    let (_, ep) = mock(|_| {});
    let store = MemoryStore::default();
    let stale = Secrets {
        minecraft_expires_at: now() + 60,
        ..secrets("old-token", false)
    };
    let mut accounts = signed_in(&store, &stale);
    let refusing = Refusing(store);
    let pass = launch_for_game(&ep, Some("test-client"), &refusing, &mut accounts, false).unwrap();
    assert!(pass.session.is_some(), "the verified session plays");
    assert!(pass.unsaved.is_some(), "and says the save failed");
    let _ = take_unsaved();

    // Selected account just got a No from the services (its cached copy still
    // says owns, the save of the new answer failed), another account owns:
    // the gate refuses for the selected account instead of trusting the cache.
    let (_m, ep) = mock(|m| m.owns_from_call = 1);
    let store = MemoryStore::default();
    let stale = Secrets {
        minecraft_expires_at: now() + 60,
        ..secrets("old-token", true)
    };
    let mut accounts = signed_in(&store, &stale);
    store
        .set(
            "other",
            &serde_json::to_string(&secrets("mc-token", true)).unwrap(),
        )
        .unwrap();
    accounts.accounts.push(plain_account("other", "Alex"));
    let refusing = Refusing(store);
    let refused =
        launch_for_game(&ep, Some("test-client"), &refusing, &mut accounts, false).unwrap_err();
    assert!(
        refused.to_string().starts_with("This account doesn't own"),
        "{refused}"
    );
    let _ = take_unsaved();
}

#[test]
fn the_developer_option_plays_offline_names_without_an_owner() {
    let store = MemoryStore::default();
    let mut accounts = Accounts::default();
    accounts
        .play_as_with(&store, Player::Offline("Builder_1".into()), true)
        .unwrap();
    assert_eq!(accounts.player(), Player::Offline("Builder_1".into()));
    assert_eq!(accounts.name_arg(), Some("Builder_1"));
    // The game starts offline: no request, no session, and no owner to download the game for.
    let (m, ep) = mock(|_| {});
    let pass = launch_for_game(&ep, Some("test-client"), &store, &mut accounts, true).unwrap();
    assert!(pass.session.is_none() && pass.owner.is_none() && pass.offline.is_none());
    assert!(m.lock().unwrap().log.is_empty());
    // Beside an account the services say doesn't own the game: the same, still no owner.
    let (_, ep) = mock(|m| m.owns_game = false);
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    accounts
        .play_as_with(&store, Player::Offline("Builder_1".into()), true)
        .unwrap();
    let pass = launch_for_game(&ep, Some("test-client"), &store, &mut accounts, true).unwrap();
    assert!(pass.session.is_none() && pass.owner.is_none());
    assert!(!accounts.has_owner(&store));
    // A real owner is still found and brings what it brings without the option.
    let (_, ep) = mock(|_| {});
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let pass = launch_for_game(&ep, Some("test-client"), &store, &mut accounts, true).unwrap();
    assert_eq!(pass.owner.unwrap().0.name, "Notch");
}

#[test]
fn an_owned_profile_can_appear_on_the_second_read() {
    let (_, ep) = mock(|m| m.profile_statuses = [404].into());
    let ms = MsTokens {
        access: "ms-access-1".into(),
        refresh: "r".into(),
    };
    let (account, secrets) = finish_sign_in(&ep, ms).unwrap();
    assert_eq!(account.uuid, UUID);
    assert!(secrets.owns);
}

#[test]
fn an_error_response_cannot_supply_a_profile() {
    let (_, ep) = mock(|m| m.profile_statuses = [503].into());
    let ms = MsTokens {
        access: "ms-access-1".into(),
        refresh: "r".into(),
    };
    assert!(finish_sign_in(&ep, ms).is_err());
}

#[test]
fn refusals_have_messages() {
    let tokens = || MsTokens {
        access: "ms-access-1".into(),
        refresh: "r".into(),
    };
    for (code, expected) in [
        (2148916233, "no Xbox profile"),
        (2148916235, "not available in your country or region"),
        (2148916236, "adult verification"),
        (2148916237, "adult verification"),
        (2148916238, "child account"),
        (9999999, "Xbox Live refused the sign-in"),
    ] {
        let (_, ep) = mock(|m| m.xerr = Some(code));
        let refused = finish_sign_in(&ep, tokens()).unwrap_err();
        assert!(refused.contains(expected), "{code}: {refused}");
        assert!(
            refused.contains(&code.to_string()),
            "{code} missing from {refused}"
        );
        if code == 2148916238 {
            assert!(
                refused.contains("https://account.microsoft.com/family"),
                "{refused}"
            );
        }
    }
    let (_, ep) = mock(|m| m.owns_game = false);
    assert_eq!(finish_sign_in(&ep, tokens()).unwrap_err(), DOES_NOT_OWN);
    let (_, ep) = mock(|m| m.profile_statuses = [404, 404].into());
    let refused = finish_sign_in(&ep, tokens()).unwrap_err();
    assert!(
        refused.contains("404") && refused.contains("minecraft.net"),
        "{refused}"
    );
    assert_eq!(
        oauth_error(&json!({"error": "authorization_declined"})),
        "Sign-in was declined in the browser."
    );
    // Nothing listening: a message with the kind of failure, not a URL.
    let refused = refused_port();
    let closed = Endpoints {
        microsoft: format!("http://127.0.0.1:{refused}/ms"),
        ..offline()
    };
    assert_eq!(
        device_code(&closed, "x").unwrap_err(),
        "Could not reach Microsoft: the connection was refused. Check your internet connection."
    );
}

#[test]
fn a_dropped_poll_does_not_end_the_sign_in() {
    let (_, ep) = mock(|m| m.dropped = 1);
    let code = device_code(&ep, "test-client").unwrap();
    assert!(wait_for_sign_in(&ep, "test-client", &code, &|| false).is_ok());
}

#[test]
fn a_busy_microsoft_does_not_end_the_sign_in() {
    let (_, ep) = mock(|m| m.busy = 1);
    let code = device_code(&ep, "test-client").unwrap();
    assert!(wait_for_sign_in(&ep, "test-client", &code, &|| false).is_ok());
}

#[test]
fn an_expired_code_never_reaches_the_token_endpoint() {
    let (m, ep) = mock(|_| {});
    let mut code = device_code(&ep, "test-client").unwrap();
    code.expires_at = now();
    assert_eq!(
        wait_for_sign_in(&ep, "test-client", &code, &|| false).unwrap_err(),
        "The sign-in code expired. Start again."
    );
    assert!(!m
        .lock()
        .unwrap()
        .log
        .iter()
        .any(|(_, path, _)| path == "/ms/token"));
}

#[test]
fn cancelling_stops_the_wait() {
    let (_, ep) = mock(|m| m.pending = 100);
    let code = device_code(&ep, "test-client").unwrap();
    assert_eq!(
        wait_for_sign_in(&ep, "test-client", &code, &|| true).unwrap_err(),
        "Sign-in cancelled."
    );
}

#[test]
fn accounts_keep_secrets_in_the_store_only() {
    let store = MemoryStore::default();
    let mut accounts = Accounts::default();
    let account = notch();
    let secrets = Secrets {
        refresh_token: "r".into(),
        sign_in_required: false,
        minecraft_token: "mc-secret".into(),
        minecraft_expires_at: 1,
        xuid: None,
        owns: true,
        owns_checked_at: 0,
    };
    accounts.add(&store, account.clone(), &secrets).unwrap();
    assert_eq!(accounts.selected(), Some(&account));
    assert_eq!(accounts.find("notch"), Some(&account));
    assert_eq!(
        accounts.find("069a79f4-44e9-4726-a5be-fca90e38aaf5"),
        Some(&account)
    );
    let saved = serde_json::to_string(&accounts).unwrap();
    assert!(!saved.contains("mc-secret") && !saved.contains("\"r\""));
    assert!(store.get(UUID).unwrap().unwrap().contains("mc-secret"));
    accounts.remove(&store, UUID).unwrap();
    assert_eq!(
        (accounts.selected(), store.get(UUID).unwrap()),
        (None, None)
    );
    assert!(!store.persistent());
}

/// Credential Manager can require several items for one sign-in. Uses a disposable test key.
#[cfg(target_os = "windows")]
#[test]
#[ignore = "writes to the OS keychain"]
fn system_keychain_keeps_long_secrets() {
    let key = "test-long-secret";
    let secret = format!("{{\"refresh_token\":\"{}\"}}", "r".repeat(3000));
    SystemStore.set(key, &secret).unwrap();
    assert_eq!(SystemStore.get(key).unwrap(), Some(secret.clone()));
    SystemStore.delete(key).unwrap();
    assert_eq!(SystemStore.get(key).unwrap(), None);
}

#[test]
fn long_secrets_split_into_keychain_sized_pieces() {
    // Mixed 1-, 2- and 4-byte characters, so the cuts land inside some of them.
    let secret = "aé🔑".repeat(300);
    let pieces = split_secret(&secret);
    assert!(pieces.len() > 1);
    assert_eq!(pieces.concat(), secret);
    for piece in &pieces {
        assert!(piece.len() <= PIECE);
        assert!(piece.encode_utf16().count() * 2 <= 2560);
    }
    assert_eq!(split_secret("short"), vec!["short"]);
}

/// Keychain items in memory; writes fail once `room` items are kept, as a full Credential Manager
/// refuses new items while it still overwrites the ones it has.
struct FullItems {
    items: Mutex<HashMap<String, String>>,
    room: usize,
}
impl Items for FullItems {
    fn read(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.items.lock().unwrap().get(key).cloned())
    }
    fn write(&self, key: &str, piece: &str) -> Result<(), String> {
        let mut items = self.items.lock().unwrap();
        if !items.contains_key(key) && items.len() >= self.room {
            return Err(credential_manager_says(8).unwrap().into());
        }
        items.insert(key.into(), piece.into());
        Ok(())
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        Ok(self.items.lock().unwrap().remove(key).is_some())
    }
}

#[test]
fn a_secret_the_keychain_cant_finish_keeps_the_old_one() {
    let items = FullItems {
        items: Mutex::default(),
        room: 2,
    };
    let old = "o".repeat(PIECE + 1);
    set_pieces(&items, UUID, &old).unwrap();
    assert_eq!(get_pieces(&items, UUID).unwrap(), Some(old.clone()));
    // A renewal three pieces long: the first two overwrite, the third finds the store full.
    let new = "n".repeat(2 * PIECE + 1);
    let said = set_pieces(&items, UUID, &new).unwrap_err();
    assert_eq!(said, CREDENTIAL_MANAGER_FULL);
    assert_eq!(get_pieces(&items, UUID).unwrap(), Some(old));
    // A sign-in into a full store keeps nothing, and says why.
    let full = FullItems {
        items: Mutex::default(),
        room: 0,
    };
    assert_eq!(
        set_pieces(&full, UUID, "s").unwrap_err(),
        CREDENTIAL_MANAGER_FULL
    );
    assert_eq!(get_pieces(&full, UUID).unwrap(), None);
    // Room again: the longer secret replaces the old one whole.
    let items = FullItems { room: 3, ..items };
    set_pieces(&items, UUID, &new).unwrap();
    assert_eq!(get_pieces(&items, UUID).unwrap(), Some(new));
    set_pieces(&items, UUID, "short").unwrap();
    assert_eq!(get_pieces(&items, UUID).unwrap(), Some("short".into()));
    assert_eq!(items.items.lock().unwrap().len(), 1);
}

/// Items that answer `left` removals, then refuse them, as a keychain denying a delete does.
struct RefusedDeletes {
    items: Mutex<HashMap<String, String>>,
    left: Mutex<usize>,
}
impl Items for RefusedDeletes {
    fn read(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.items.lock().unwrap().get(key).cloned())
    }
    fn write(&self, key: &str, piece: &str) -> Result<(), String> {
        self.items.lock().unwrap().insert(key.into(), piece.into());
        Ok(())
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        let mut left = self.left.lock().unwrap();
        if *left == 0 {
            return Err("the keychain refused the delete".into());
        }
        *left -= 1;
        Ok(self.items.lock().unwrap().remove(key).is_some())
    }
}

#[test]
fn a_refused_delete_puts_the_split_secret_back() {
    let old = "o".repeat(2 * PIECE + 1);
    let pieces: Vec<String> = split_secret(&old).iter().map(|p| p.to_string()).collect();
    // Windows' set_pieces rolls a refused leftover delete back.
    let items = RefusedDeletes {
        items: Mutex::new(
            pieces
                .iter()
                .enumerate()
                .map(|(n, p)| (piece_key(UUID, n), p.clone()))
                .collect(),
        ),
        left: Mutex::new(0),
    };
    assert!(set_pieces(&items, UUID, "shorter").is_err());
    assert_eq!(get_pieces(&items, UUID).unwrap(), Some(old));
}

/// The keys `has_owner` asked for, in order.
struct Reading<'a>(&'a MemoryStore, Mutex<Vec<String>>);
impl SecretStore for Reading<'_> {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.1.lock().unwrap().push(key.into());
        self.0.get(key)
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        self.0.set(key, secret)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.delete(key)
    }
    fn persistent(&self) -> bool {
        false
    }
    fn operations(&self) -> &Mutex<()> {
        self.0.operations()
    }
}

#[test]
fn has_owner_asks_the_selected_account_first() {
    let store = MemoryStore::default();
    // The owner is second in the list but selected: its item alone is read.
    let mut accounts = Accounts::default();
    accounts
        .add(
            &store,
            plain_account("other", "Other"),
            &secrets("x-token", false),
        )
        .unwrap();
    accounts
        .add(&store, notch(), &secrets("mc-token", true))
        .unwrap();
    let reading = Reading(&store, Mutex::default());
    assert!(accounts.has_owner(&reading));
    assert_eq!(*reading.1.lock().unwrap(), vec![UUID]);
}

#[test]
fn has_owner_asks_later_accounts_lazily() {
    let store = MemoryStore::default();
    // The selected account doesn't own it; the first of the rest does, and the last (whose
    // read could ask a keychain) is never read.
    let mut accounts = Accounts::default();
    for (uuid, owns) in [("a", false), ("b", true), ("c", false)] {
        store
            .set(
                uuid,
                &serde_json::to_string(&secrets("token", owns)).unwrap(),
            )
            .unwrap();
        accounts.accounts.push(plain_account(uuid, uuid));
    }
    accounts.selected = Some("a".into());
    let reading = Reading(&store, Mutex::default());
    assert!(accounts.has_owner(&reading));
    assert_eq!(*reading.1.lock().unwrap(), vec!["a", "b"]);
}

#[test]
fn credential_manager_error_8_says_the_store_is_full() {
    let said = credential_manager_says(8).unwrap();
    assert!(said.contains("Credential Manager is full"));
    assert!(said.contains("Windows Credentials"));
    // Other codes keep the keyring crate's own words.
    assert_eq!(credential_manager_says(5), None);
    assert_eq!(credential_manager_says(1312), None);
}

/// `account refresh` ends right after, and a renewed sign-in only in its memory with it.
#[test]
fn a_command_is_not_ready_with_a_sign_in_nobody_can_use_after_it() {
    let status = |state| session::Status {
        state,
        expires_at: None,
        message: "before".into(),
    };
    let unkept = || Some("Alex: not kept".to_string());
    let ready = status(session::State::Ready).after_this_process(unkept());
    assert_eq!(ready.state, session::State::Retry);
    assert_eq!(ready.message, "Alex: not kept");
    let needs = status(session::State::OwnershipRequired).after_this_process(unkept());
    assert_eq!(needs.state, session::State::OwnershipRequired);
    assert_eq!(needs.message, "before\nAlex: not kept");
    let kept = status(session::State::Ready).after_this_process(None);
    assert_eq!(kept.state, session::State::Ready);
}

#[test]
fn session_files_are_private_and_complete() {
    let dir = std::env::temp_dir().join(format!("horizon-launcher-session-{}", std::process::id()));
    let account = notch();
    let secrets = Secrets {
        refresh_token: "r".into(),
        sign_in_required: false,
        minecraft_token: "mc-token".into(),
        minecraft_expires_at: 1,
        xuid: Some("25".into()),
        owns: true,
        owns_checked_at: 0,
    };
    let path = write_session_file(&dir, &account, &secrets).unwrap();
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        v,
        json!({"name": "Notch", "uuid": UUID, "access_token": "mc-token", "user_type": "msa", "xuid": "25"})
    );
    // The refresh token never leaves the keychain.
    assert!(!v.to_string().contains("\"r\""));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let other = write_session_file(&dir, &account, &secrets).unwrap();
    assert_ne!(path, other);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn client_id_is_configuration() {
    // The run-time variable overrides; empty means not configured.
    std::env::set_var("HORIZON_MSA_CLIENT_ID", " ");
    assert_eq!(client_id(), None);
    std::env::set_var(
        "HORIZON_MSA_CLIENT_ID",
        "00000000-1111-2222-3333-444444444444",
    );
    assert_eq!(
        client_id().as_deref(),
        Some("00000000-1111-2222-3333-444444444444")
    );
    std::env::remove_var("HORIZON_MSA_CLIENT_ID");
}

#[test]
fn offline_names_switch_with_accounts() {
    let store = MemoryStore::default();
    store
        .set("abc", &serde_json::to_string(&secrets("t", true)).unwrap())
        .unwrap();
    let mut a = Accounts {
        accounts: vec![plain_account("abc", "Ludo")],
        selected: Some("abc".into()),
        ..Accounts::default()
    };
    assert_eq!(a.player(), Player::Microsoft("abc".into()));
    assert_eq!(a.name_arg(), None);
    a.play_as(&store, Player::Offline("Builder_1".into()))
        .unwrap();
    assert_eq!(a.player(), Player::Offline("Builder_1".into()));
    assert_eq!(a.name_arg(), Some("Builder_1"));
    // Kept once, as first written, whatever the case.
    a.play_as(&store, Player::Offline("builder_1".into()))
        .unwrap();
    assert_eq!(a.offline, ["Builder_1"]);
    assert_eq!(a.name_arg(), Some("Builder_1"));
    assert!(a.add_offline("no spaces").is_err());
    assert!(a.add_offline("ab").is_err());
    assert!(a.add_offline("seventeen_letters").is_err());
    a.play_as(&store, Player::Microsoft("abc".into())).unwrap();
    assert_eq!(a.name_arg(), None, "an account plays with its own name");
    assert!(a.play_as(&store, Player::Microsoft("zzz".into())).is_err());
    a.play_as(&store, Player::Offline("Builder_1".into()))
        .unwrap();
    // Forgetting drops the look and the name's skin and cape files too.
    let dir = std::env::temp_dir().join(format!("horizon-accounts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (skin, cape) = crate::skins::files(&dir, "builder_1");
    std::fs::write(&skin, b"skin").unwrap();
    std::fs::write(&cape, b"cape").unwrap();
    a.looks.insert(
        "builder_1".into(),
        crate::skins::Look {
            skin: true,
            cape: true,
            ..crate::skins::Look::default()
        },
    );
    a.remove_offline("BUILDER_1", &dir).unwrap();
    assert_eq!(a.player(), Player::GameName);
    assert!(a.looks.is_empty() && !skin.exists() && !cape.exists());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(a.remove_offline("Builder_1", &dir).is_err());
    // An accounts.json from before offline names reads as it was, and writes nothing new.
    let old: Accounts = serde_json::from_str(r#"{"accounts":[],"selected":null}"#).unwrap();
    assert_eq!(old.player(), Player::GameName);
    assert_eq!(
        serde_json::to_string(&old).unwrap(),
        r#"{"accounts":[],"selected":null}"#
    );
}

#[test]
fn a_java_instance_without_an_account_plays_offline() {
    let player = offline_player("Builder_1");
    assert_eq!(player.name, "Builder_1");
    assert_eq!(
        player.uuid,
        format!(
            "{:032x}",
            horizon_platform::protocol::offline_uuid("Builder_1")
        )
    );
    assert_eq!(player.token, "0");
    assert!(player.offline);
    assert!(player.xuid.is_empty());
}

#[test]
fn the_java_edition_plays_as_an_owner_even_offline() {
    let (_, ep) = mock(|_| {});
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let player = java_player_with(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    assert_eq!(
        (
            player.name.as_str(),
            player.uuid.as_str(),
            player.token.as_str()
        ),
        ("Notch", UUID, "mc-token")
    );
    // No network: the last token of an account that owned the game.
    let player = java_player_with(&offline(), Some("test-client"), &store, &mut accounts).unwrap();
    assert_eq!(player.token, "mc-token");
    // Never for an account that doesn't own it.
    let mut accounts = signed_in(&store, &secrets("mc-token", false));
    assert_eq!(
        java_player_with(&offline(), Some("test-client"), &store, &mut accounts).unwrap_err(),
        NoOwner::default().to_string()
    );
}

/// A secrets file of the test's own, gone first.
fn secrets_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-secrets-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("launcher").join(SECRETS_FILE)
}

fn remove_secrets_dir(path: &Path) {
    let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
}

/// The files beside the secrets file, by name.
fn files_beside(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn the_secrets_file_keeps_sign_ins_across_starts() {
    let path = secrets_file("starts");
    let store = FileStore::new(path.clone());
    assert!(store.persistent());
    assert_eq!(store.get(UUID).unwrap(), None);
    let signed_in = secrets("mc-secret", true);
    let mut accounts = Accounts::default();
    accounts.add(&store, notch(), &signed_in).unwrap();
    // The next start reads the same file.
    let again = FileStore::new(path.clone());
    let read = secrets_in(&again, UUID).expect("kept across starts");
    assert_eq!(
        (read.minecraft_token, read.refresh_token, read.owns),
        (signed_in.minecraft_token, signed_in.refresh_token, true)
    );
    // Never in accounts.json.
    assert!(!serde_json::to_string(&accounts)
        .unwrap()
        .contains("mc-secret"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only the player reads it");
    }
    // No temporary file left behind.
    assert_eq!(
        files_beside(&path),
        [
            "account-secrets.json",
            "account-secrets.key",
            "account-secrets.lock",
            "account-session.lock",
        ]
    );
    // Signing the last account out removes the file.
    accounts.remove(&again, UUID).unwrap();
    assert_eq!(again.get(UUID).unwrap(), None);
    assert!(!path.exists());
    again.delete(UUID).unwrap();
    remove_secrets_dir(&path);
}

#[test]
fn a_broken_secrets_file_is_an_error_that_never_shows_it() {
    let path = secrets_file("broken");
    let store = FileStore::new(path.clone());
    // Cut short, and a lone string: serde's own messages quote the latter.
    for broken in [
        "{\"a\":\"leaked-secret",
        "\"leaked-secret\"",
        "[\"leaked-secret\"]",
    ] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let sealed = store.seal(broken.as_bytes()).unwrap();
        std::fs::write(&path, &sealed).unwrap();
        let said = store.get("a").unwrap_err();
        assert!(!said.contains("leaked-secret"), "{said}");
        assert!(said.contains("line 1"), "{said}");
        // Never written over: the secrets in it aren't lost in silence.
        assert!(store.set("c", "four").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), sealed);
    }
    remove_secrets_dir(&path);
}

#[test]
fn the_secrets_file_is_never_plain_text() {
    let path = secrets_file("sealed");
    let store = FileStore::new(path.clone());
    store.set("a", "kept-secret").unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(super::SEALED));
    assert!(
        !bytes.windows(11).any(|w| w == b"kept-secret"),
        "the secret is encrypted"
    );
    assert_eq!(store.get("a").unwrap().as_deref(), Some("kept-secret"));
    // Plain JSON, or one byte changed in the sealed file: refused, never quoted, never written over.
    let mut changed = bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    for other in [b"{\"a\":\"leaked-secret\"}".to_vec(), changed] {
        std::fs::write(&path, &other).unwrap();
        let said = store.get("a").unwrap_err();
        assert!(!said.contains("leaked-secret"), "{said}");
        assert!(said.contains("Remove it and sign in again"), "{said}");
        assert!(store.set("c", "four").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), other);
    }
    remove_secrets_dir(&path);
}

#[test]
fn the_key_takes_the_install_secret_beside_the_file() {
    let path = secrets_file("install");
    let store = FileStore::new(path.clone());
    store.set("a", "kept-secret").unwrap();
    let secret = path.with_extension("key");
    assert_eq!(std::fs::read(&secret).unwrap().len(), 32);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&secret).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only the player reads it");
    }
    // The same file in another install's folder, with a secret of its own: unreadable there.
    let other = secrets_file("install-other");
    let elsewhere = FileStore::new(other.clone());
    elsewhere.set("b", "other-secret").unwrap();
    std::fs::copy(&path, &other).unwrap();
    let said = elsewhere.get("a").unwrap_err();
    assert!(said.contains("Remove it and sign in again"), "{said}");
    // Without its secret, the file can't be read either: no key is left to work out.
    std::fs::remove_file(&secret).unwrap();
    assert!(store.get("a").is_err());
    assert!(!secret.exists(), "a read never makes a new secret");
    remove_secrets_dir(&path);
    remove_secrets_dir(&other);
}

#[test]
fn a_file_sealed_under_the_old_key_is_read_and_sealed_again() {
    use chacha20poly1305::{aead::Aead, KeyInit};
    let path = secrets_file("format1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // As launchers before format 2 wrote it.
    let nonce = [7u8; 12];
    let sealed = chacha20poly1305::ChaCha20Poly1305::new(&super::file_key_v1())
        .encrypt(&nonce.into(), &b"{\"a\":\"old-secret\"}"[..])
        .unwrap();
    std::fs::write(&path, [b"HZSECv1\n".as_slice(), &nonce, &sealed].concat()).unwrap();
    let store = FileStore::new(path.clone());
    assert_eq!(store.get("a").unwrap().as_deref(), Some("old-secret"));
    // Sealed again at once, under the install's secret, and still read.
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"HZSECv2\n"));
    assert!(path.with_extension("key").exists());
    assert_eq!(
        FileStore::new(path.clone()).get("a").unwrap().as_deref(),
        Some("old-secret")
    );
    remove_secrets_dir(&path);
}

#[test]
fn a_cached_secrets_file_sees_an_external_overwrite_of_the_same_length() {
    let path = secrets_file("cache-overwrite");
    let store = FileStore::new(path.clone());
    store.set("a", "first").unwrap();
    assert_eq!(store.get("a").unwrap().as_deref(), Some("first"));
    // Another process (or an external edit) replaces the sealed file with one of the same
    // length, without going through this instance.
    let mut other = std::collections::BTreeMap::new();
    other.insert("a".to_string(), "other".to_string());
    let sealed = store.seal(&serde_json::to_vec(&other).unwrap()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap().len(), sealed.len());
    std::fs::write(&path, &sealed).unwrap();
    assert_eq!(store.get("a").unwrap().as_deref(), Some("other"));
    remove_secrets_dir(&path);
}

#[cfg(unix)]
#[test]
fn a_cached_secrets_file_sees_a_same_length_overwrite_with_the_mtime_kept() {
    let path = secrets_file("cache-overwrite-mtime");
    let store = FileStore::new(path.clone());
    store.set("a", "first").unwrap();
    assert_eq!(store.get("a").unwrap().as_deref(), Some("first"));
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut other = std::collections::BTreeMap::new();
    other.insert("a".to_string(), "other".to_string());
    let sealed = store.seal(&serde_json::to_vec(&other).unwrap()).unwrap();
    std::fs::write(&path, &sealed).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(store.get("a").unwrap().as_deref(), Some("other"));
    remove_secrets_dir(&path);
}

#[test]
fn a_cached_secrets_file_sees_another_stores_change() {
    let path = secrets_file("cache-two-stores");
    let first = FileStore::new(path.clone());
    let second = FileStore::new(path.clone());
    first.set("a", "one").unwrap();
    assert_eq!(first.get("a").unwrap().as_deref(), Some("one"));
    second.set("a", "two").unwrap();
    assert_eq!(first.get("a").unwrap().as_deref(), Some("two"));
    second.delete("a").unwrap();
    assert_eq!(first.get("a").unwrap(), None);
    remove_secrets_dir(&path);
}

#[cfg(unix)]
#[test]
fn a_failed_save_keeps_the_cached_secrets_file_at_its_last_good_state() {
    use std::os::unix::fs::PermissionsExt;
    let path = secrets_file("failed-save");
    let store = FileStore::new(path.clone());
    store.set("a", "old").unwrap();
    assert_eq!(store.get("a").unwrap().as_deref(), Some("old"));
    let dir = path.parent().unwrap().to_path_buf();
    let permissions = std::fs::metadata(&dir).unwrap().permissions();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let set = store.set("a", "new");
    let delete = store.delete("a");
    std::fs::set_permissions(&dir, permissions).unwrap();
    assert!(set.is_err(), "a read-only folder refuses the new file");
    assert!(
        delete.is_err(),
        "a read-only folder refuses removing the file"
    );
    assert_eq!(store.get("a").unwrap().as_deref(), Some("old"));
    // Writable again: a failed save didn't leave the cache holding a value it never wrote.
    store.set("a", "new").unwrap();
    assert_eq!(store.get("a").unwrap().as_deref(), Some("new"));
    remove_secrets_dir(&path);
}

#[cfg(unix)]
#[test]
fn a_failed_reseal_still_reads_the_old_file_and_seals_it_when_able() {
    use chacha20poly1305::{aead::Aead, KeyInit};
    use std::os::unix::fs::PermissionsExt;
    let path = secrets_file("failed-reseal");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let nonce = [7u8; 12];
    let sealed = chacha20poly1305::ChaCha20Poly1305::new(&super::file_key_v1())
        .encrypt(&nonce.into(), &b"{\"a\":\"old-secret\"}"[..])
        .unwrap();
    std::fs::write(&path, [b"HZSECv1\n".as_slice(), &nonce, &sealed].concat()).unwrap();
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .unwrap();
    let dir = path.parent().unwrap().to_path_buf();
    let permissions = std::fs::metadata(&dir).unwrap().permissions();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let store = FileStore::new(path.clone());
    assert_eq!(store.get("a").unwrap().as_deref(), Some("old-secret"));
    assert_eq!(store.get("a").unwrap().as_deref(), Some("old-secret"));
    assert!(std::fs::read(&path).unwrap().starts_with(b"HZSECv1\n"));
    std::fs::set_permissions(&dir, permissions).unwrap();
    assert_eq!(store.get("a").unwrap().as_deref(), Some("old-secret"));
    assert!(std::fs::read(&path).unwrap().starts_with(b"HZSECv2\n"));
    assert!(path.with_extension("key").exists());
    remove_secrets_dir(&path);
}

#[test]
fn statuses_and_has_owner_read_many_accounts_from_the_file() {
    let path = secrets_file("statuses-batch");
    let store = FileStore::new(path.clone());
    let rows = [
        ("a", secrets("one", true)),
        (
            "b",
            Secrets {
                sign_in_required: true,
                ..secrets("two", true)
            },
        ),
        (
            "c",
            Secrets {
                owns: false,
                ..secrets("three", true)
            },
        ),
    ];
    let mut accounts = Accounts::default();
    for (uuid, saved) in &rows {
        store
            .set(uuid, &serde_json::to_string(saved).unwrap())
            .unwrap();
        accounts.accounts.push(Account {
            uuid: (*uuid).into(),
            name: (*uuid).to_uppercase(),
            skin: None,
            cape: None,
        });
    }
    accounts.selected = Some("c".into());
    let uuids: Vec<String> = rows.iter().map(|(uuid, _)| (*uuid).into()).collect();
    let statuses = session::statuses(&store, &uuids);
    let states: Vec<session::State> = statuses.iter().map(|status| status.state).collect();
    assert_eq!(
        states,
        [
            session::State::Ready,
            session::State::SignInRequired,
            session::State::OwnershipRequired
        ]
    );
    // `c` is selected and doesn't own the game; `a` does, found in the batch of the rest.
    assert!(accounts.has_owner(&store));
    remove_secrets_dir(&path);
}

const WRITER: &str = "HORIZON_TEST_SECRETS_WRITER";

/// One of the processes [`processes_sharing_the_secrets_file_lose_nothing`] starts: does nothing
/// unless it gives the file and the writer's number.
#[test]
#[ignore = "a child process of processes_sharing_the_secrets_file_lose_nothing"]
fn secrets_file_writer() {
    let Some(spec) = std::env::var_os(WRITER) else {
        return;
    };
    let spec = spec.into_string().unwrap();
    let (w, path) = spec.split_once(':').unwrap();
    let store = FileStore::new(PathBuf::from(path));
    for i in 0..25 {
        store
            .set(&format!("{w}-{i}"), &format!("secret-{w}-{i}"))
            .unwrap();
    }
    if w == "0" {
        store.delete("signed-out").unwrap();
    }
}

#[test]
fn processes_sharing_the_secrets_file_lose_nothing() {
    let path = secrets_file("processes");
    FileStore::new(path.clone()).set("signed-out", "x").unwrap();
    let exe = std::env::current_exe().unwrap();
    let writers: Vec<_> = (0..6)
        .map(|w| {
            std::process::Command::new(&exe)
                .args([
                    "--ignored",
                    "--exact",
                    "account::tests::secrets_file_writer",
                    "--test-threads=1",
                ])
                .env(WRITER, format!("{w}:{}", path.display()))
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut writer in writers {
        assert!(writer.wait().unwrap().success());
    }
    let store = FileStore::new(path.clone());
    for w in 0..6 {
        for i in 0..25 {
            assert_eq!(
                store.get(&format!("{w}-{i}")).unwrap(),
                Some(format!("secret-{w}-{i}"))
            );
        }
    }
    assert_eq!(store.get("signed-out").unwrap(), None);
    assert_eq!(
        files_beside(&path),
        [
            "account-secrets.json",
            "account-secrets.key",
            "account-secrets.lock"
        ]
    );
    remove_secrets_dir(&path);
}

/// A keychain that can be away (a Secret Service that didn't start, a dismissed unlock prompt),
/// refuse some keys, or hold every call while `prompt` is held (an unlock prompt left open).
#[derive(Default)]
struct Keychain {
    kept: MemoryStore,
    away: std::sync::atomic::AtomicBool,
    refuses: Mutex<Vec<String>>,
    prompt: Mutex<()>,
    /// Calls that reached it: each one could have been a prompt.
    asked: std::sync::atomic::AtomicUsize,
    /// Run once, right after the next call it didn't answer.
    after_away: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Run once, while it takes the next secret.
    while_taking: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Keychain {
    fn answer(&self) -> Result<(), String> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        drop(self.prompt.lock().unwrap());
        if self.away.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some(then) = self.after_away.lock().unwrap().take() {
                then();
            }
            return Err("The name org.freedesktop.secrets was not provided".into());
        }
        Ok(())
    }
    fn set_away(&self, away: bool) {
        self.away.store(away, std::sync::atomic::Ordering::Relaxed);
    }
    fn asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// One keychain seen by several launchers.
struct Shared(Arc<Keychain>);

impl SecretStore for Shared {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.answer()?;
        self.0.kept.get(key)
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        self.0.answer()?;
        if self.0.refuses.lock().unwrap().iter().any(|k| k == key) {
            return Err("the keychain is full".into());
        }
        if let Some(meanwhile) = self.0.while_taking.lock().unwrap().take() {
            meanwhile();
        }
        self.0.kept.set(key, secret)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.answer()?;
        self.0.kept.delete(key)
    }
    fn persistent(&self) -> bool {
        true
    }
    fn operations(&self) -> &Mutex<()> {
        self.0.kept.operations()
    }
}

/// A launcher starting with this keychain and secrets file.
fn launcher_with(keychain: &Arc<Keychain>, path: &Path) -> Layered {
    Layered::new(
        Box::new(Shared(keychain.clone())),
        FileStore::new(path.to_path_buf()),
    )
}

#[test]
fn game_mode_cannot_read_a_desktop_only_sign_in() {
    let path = secrets_file("desktop-only");
    let wallet = Arc::new(Keychain::default());
    let mut accounts = signed_in(&wallet.kept, &secrets("desktop", true));
    wallet.set_away(true);
    let game = launcher_with(&wallet, &path);
    let refused = launch(&offline(), Some("test-client"), &game, &mut accounts).unwrap_err();
    assert!(refused.keyring.unwrap().contains("org.freedesktop.secrets"));
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn game_mode_keeps_only_the_chosen_account_across_starts_and_renewals() {
    let path = secrets_file("game-mode");
    let list = path.with_file_name("accounts.json");
    let wallet = Arc::new(Keychain::default());
    let mut accounts = signed_in(
        &wallet.kept,
        &Secrets {
            minecraft_expires_at: 0,
            ..secrets("expired", true)
        },
    );
    accounts.save_to(&list).unwrap();
    wallet.kept.set("other", "desktop-only").unwrap();
    let desktop = launcher_with(&wallet, &path);
    desktop.choose(UUID, true, &list).unwrap();
    assert!(wallet.kept.get(UUID).unwrap().is_none());
    assert!(desktop.file.entry("other").unwrap().is_none());
    let (_, ep) = mock(|_| {});
    for away in [true, false, true, false] {
        wallet.set_away(away);
        let store = launcher_with(&wallet, &path);
        if away {
            assert!(store.get("other").is_err());
        }
        let pass = launch(&ep, Some("test-client"), &store, &mut accounts).unwrap();
        assert!(pass.session.is_some());
        assert_eq!(
            secrets_in(&store, UUID).unwrap().refresh_token,
            "ms-refresh-2"
        );
    }
    // A desktop refresh must keep the preference too, even on a handle
    // created before the choice was made.
    desktop
        .set(
            UUID,
            &serde_json::to_string(&secrets("rotated", true)).unwrap(),
        )
        .unwrap();
    wallet.set_away(true);
    let game = launcher_with(&wallet, &path);
    assert_eq!(secrets_in(&game, UUID).unwrap().minecraft_token, "rotated");
    assert!(game.choose(UUID, false, &list).is_err());
    wallet.set_away(false);
    let back = launcher_with(&wallet, &path);
    back.choose(UUID, false, &list).unwrap();
    assert!(!path.exists());
    assert_eq!(
        secrets_in(&wallet.kept, UUID).unwrap().minecraft_token,
        "rotated"
    );
    remove_secrets_dir(&path);
}

#[test]
fn game_mode_keeps_a_refusal_and_sign_out_clears_the_choice() {
    let path = secrets_file("game-mode-logout");
    let list = path.with_file_name("accounts.json");
    let wallet = Arc::new(Keychain::default());
    let accounts = signed_in(
        &wallet.kept,
        &Secrets {
            refresh_token: "revoked".into(),
            ..secrets("expired", true)
        },
    );
    accounts.save_to(&list).unwrap();
    let desktop = launcher_with(&wallet, &path);
    desktop.choose(UUID, true, &list).unwrap();
    let (_, ep) = mock(|_| {});
    let status = session::refresh_with(&ep, Some("test-client"), &desktop, &notch(), &list);
    assert_eq!(status.state, session::State::SignInRequired);
    wallet.set_away(true);
    let game = launcher_with(&wallet, &path);
    assert_eq!(
        session::status(&game, UUID).state,
        session::State::SignInRequired
    );
    Accounts::sign_out_from(&game, UUID, &list).unwrap();
    assert!(desktop.choose(UUID, true, &list).is_err());
    wallet.set_away(false);
    let back = launcher_with(&wallet, &path);
    assert!(back.get(UUID).unwrap().is_none());
    back.set(UUID, "new sign-in").unwrap();
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn game_mode_skips_only_its_entry_during_a_mixed_wallet_handover() {
    let path = secrets_file("game-mode-batch");
    let list = path.with_file_name("accounts.json");
    let wallet = Arc::new(Keychain::default());
    let accounts = signed_in(&wallet.kept, &secrets("chosen", true));
    accounts.save_to(&list).unwrap();
    let desktop = launcher_with(&wallet, &path);
    desktop.choose(UUID, true, &list).unwrap();
    // In the same file, a different account should migrate and a sign-out
    // should remove its previous keyring item on the next desktop start.
    wallet.kept.set("signed-out", "old").unwrap();
    desktop.file.put("other", "parked").unwrap();
    desktop.file.put("signed-out", SIGNED_OUT).unwrap();
    let back = launcher_with(&wallet, &path);
    assert_eq!(wallet.kept.get("other").unwrap().as_deref(), Some("parked"));
    assert!(wallet.kept.get("signed-out").unwrap().is_none());
    assert!(wallet.kept.get(UUID).unwrap().is_none());
    assert!(accounts.has_owner(&back));
    wallet.set_away(true);
    let game = launcher_with(&wallet, &path);
    assert!(accounts.has_owner(&game));
    assert_eq!(secrets_in(&game, UUID).unwrap().minecraft_token, "chosen");
    remove_secrets_dir(&path);
}

#[test]
fn the_keychain_takes_back_what_the_file_kept_while_it_was_away() {
    let path = secrets_file("recovery");
    let keychain = Arc::new(Keychain::default());
    // A is signed in while the keychain answers: no file.
    launcher_with(&keychain, &path)
        .set("A", "secret-a")
        .unwrap();
    assert!(!path.exists());
    // A start the keychain misses: B goes to the file, and A can't be read.
    keychain.set_away(true);
    let missed = launcher_with(&keychain, &path);
    missed.set("B", "secret-b").unwrap();
    assert!(missed.get("A").is_err());
    assert_eq!(missed.get("B").unwrap(), Some("secret-b".into()));
    // The keychain is back: the next start hands it B, and the file is gone.
    keychain.set_away(false);
    let back = launcher_with(&keychain, &path);
    assert_eq!(
        (
            keychain.kept.get("A").unwrap(),
            keychain.kept.get("B").unwrap()
        ),
        (Some("secret-a".into()), Some("secret-b".into()))
    );
    assert_eq!(back.get("B").unwrap(), Some("secret-b".into()));
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn a_launcher_on_the_file_keeps_working_after_another_hands_it_to_the_keychain() {
    let path = secrets_file("running");
    let keychain = Arc::new(Keychain::default());
    keychain.set_away(true);
    let running = launcher_with(&keychain, &path);
    running.set("A", "secret-a").unwrap();
    // The keychain comes back and a second launcher (or the CLI) starts.
    keychain.set_away(false);
    let second = launcher_with(&keychain, &path);
    assert!(!path.exists());
    // The first one still reads, renews and signs out.
    assert_eq!(running.get("A").unwrap(), Some("secret-a".into()));
    running.set("A", "renewed-a").unwrap();
    assert_eq!(second.get("A").unwrap(), Some("renewed-a".into()));
    running.delete("A").unwrap();
    assert_eq!(
        (second.get("A").unwrap(), keychain.kept.get("A").unwrap()),
        (None, None)
    );
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn launchers_started_on_an_old_file_find_it_after_another_hands_it_over() {
    let path = secrets_file("inherited");
    // A previous run kept A in the file.
    FileStore::new(path.clone()).set("A", "secret-a").unwrap();
    // Two launchers start while the keychain is away: their hand-overs fail. One reads A then.
    let keychain = Arc::new(Keychain::default());
    keychain.set_away(true);
    let read_before = launcher_with(&keychain, &path);
    let never_read = launcher_with(&keychain, &path);
    assert_eq!(read_before.get("A").unwrap(), Some("secret-a".into()));
    // The keychain is back and a third launcher hands A over.
    keychain.set_away(false);
    launcher_with(&keychain, &path);
    assert!(!path.exists());
    // Both running launchers still read A.
    assert_eq!(read_before.get("A").unwrap(), Some("secret-a".into()));
    assert_eq!(never_read.get("A").unwrap(), Some("secret-a".into()));
    remove_secrets_dir(&path);
}

#[test]
fn a_hand_over_by_another_process_right_after_a_start_missed_the_keychain() {
    let path = secrets_file("inherited-race");
    FileStore::new(path.clone()).set("A", "secret-a").unwrap();
    let keychain = Arc::new(Keychain::default());
    keychain.set_away(true);
    // The moment this start's hand-over fails, the keychain is back and another process hands A
    // over (the keychain takes it, the file lets it go), before this start has done anything else.
    *keychain.after_away.lock().unwrap() = Some(Box::new({
        let (keychain, path) = (keychain.clone(), path.clone());
        move || {
            keychain.set_away(false);
            keychain.kept.set("A", "secret-a").unwrap();
            FileStore::new(path).delete("A").unwrap();
        }
    }));
    let started = launcher_with(&keychain, &path);
    assert!(!path.exists());
    assert_eq!(started.get("A").unwrap(), Some("secret-a".into()));
    remove_secrets_dir(&path);
}

#[test]
fn a_secret_renewed_in_the_file_during_the_hand_over_is_found_after_the_next() {
    let path = secrets_file("renewed-in-file");
    let file = FileStore::new(path.clone());
    file.set("A", "old-a").unwrap();
    file.set("B", "secret-b").unwrap();
    let keychain = Arc::new(Keychain::default());
    // While this start hands A over, a launcher on the file renews A there; then the keychain
    // refuses B, and this run stops asking it.
    *keychain.while_taking.lock().unwrap() = Some(Box::new({
        let path = path.clone();
        move || FileStore::new(path).set("A", "renewed-a").unwrap()
    }));
    keychain.refuses.lock().unwrap().push("B".into());
    let started = launcher_with(&keychain, &path);
    assert_eq!(keychain.kept.get("A").unwrap(), Some("old-a".into()));
    // Another start hands both over: this run, which hasn't read A since, still reads both, the
    // renewed A.
    keychain.refuses.lock().unwrap().clear();
    launcher_with(&keychain, &path);
    assert!(!path.exists());
    assert_eq!(
        (started.get("A").unwrap(), started.get("B").unwrap()),
        (Some("renewed-a".into()), Some("secret-b".into()))
    );
    remove_secrets_dir(&path);
}

#[test]
fn a_move_the_keychain_half_refuses_then_a_sign_out_leaves_no_copy() {
    let path = secrets_file("half");
    let keychain = Arc::new(Keychain::default());
    keychain.set_away(true);
    let away = launcher_with(&keychain, &path);
    away.set("A", "secret-a").unwrap();
    away.set("B", "secret-b").unwrap();
    // Back, but it refuses B: A moves, B stays in the file.
    keychain.set_away(false);
    keychain.refuses.lock().unwrap().push("B".into());
    let back = launcher_with(&keychain, &path);
    assert_eq!(
        (
            keychain.kept.get("A").unwrap(),
            keychain.kept.get("B").unwrap()
        ),
        (Some("secret-a".into()), None)
    );
    assert_eq!(back.get("B").unwrap(), Some("secret-b".into()));
    // A signs out on that run, which stopped asking the keychain: no launcher reads A again...
    back.delete("A").unwrap();
    assert_eq!(back.get("A").unwrap(), None);
    // (A start where the keychain still refuses B then reads A as "away": no secret either.)
    assert_eq!(
        launcher_with(&keychain, &path).get("A").ok().flatten(),
        None
    );
    // ...and the keychain's copy goes at the first start it takes everything.
    keychain.refuses.lock().unwrap().clear();
    let later = launcher_with(&keychain, &path);
    assert_eq!(
        (keychain.kept.get("A").unwrap(), later.get("B").unwrap()),
        (None, Some("secret-b".into()))
    );
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn a_keychain_waiting_on_a_prompt_never_holds_the_file_up() {
    let path = secrets_file("prompt");
    let keychain = Arc::new(Keychain::default());
    keychain.set_away(true);
    launcher_with(&keychain, &path)
        .set("B", "secret-b")
        .unwrap();
    keychain.set_away(false);
    // An unlock prompt nobody answers yet, while one launcher signs A in.
    let prompt = keychain.prompt.lock().unwrap();
    let asked = keychain.asked();
    let signing_in = {
        let (keychain, path) = (keychain.clone(), path.clone());
        std::thread::spawn(move || {
            Layered {
                keychain: Box::new(Shared(keychain)),
                file: FileStore::new(path),
                away: Default::default(),
                parked: Default::default(),
            }
            .set("A", "secret-a")
        })
    };
    while keychain.asked() == asked {
        std::thread::sleep(Duration::from_millis(1));
    }
    // Another process still reads and writes the file meanwhile.
    let (done, said) = std::sync::mpsc::channel();
    let other = path.clone();
    std::thread::spawn(move || {
        let file = FileStore::new(other);
        let _ = done.send((file.get("B"), file.set("C", "secret-c")));
    });
    let (read, written) = said
        .recv_timeout(Duration::from_secs(10))
        .expect("the file waited on the keychain's prompt");
    assert_eq!((read.unwrap(), written), (Some("secret-b".into()), Ok(())));
    // The prompt is answered: A goes to the keychain, B and C are still in the file.
    drop(prompt);
    signing_in.join().unwrap().unwrap();
    let file = FileStore::new(path.clone());
    assert_eq!(keychain.kept.get("A").unwrap(), Some("secret-a".into()));
    assert_eq!(
        (
            file.get("A").unwrap(),
            file.get("B").unwrap(),
            file.get("C").unwrap()
        ),
        (None, Some("secret-b".into()), Some("secret-c".into()))
    );
    remove_secrets_dir(&path);
}

/// A start handing the file's A to the keychain, held up mid-way by an unlock prompt, while a
/// launcher already running does `meanwhile` to A. The running one waits for the hand-over instead
/// of racing it, and goes on once the prompt is answered.
fn hand_over_racing(
    name: &str,
    meanwhile: impl FnOnce(&Layered) + Send + 'static,
) -> (Arc<Keychain>, PathBuf) {
    let path = secrets_file(name);
    let keychain = Arc::new(Keychain::default());
    // Started before the file had anything: it asked the keychain nothing.
    let running = launcher_with(&keychain, &path);
    // A run the keychain missed kept A in the file.
    FileStore::new(path.clone()).set("A", "old-a").unwrap();
    let prompt = keychain.prompt.lock().unwrap();
    let asked = keychain.asked();
    let starting = {
        let (keychain, path) = (keychain.clone(), path.clone());
        std::thread::spawn(move || drop(launcher_with(&keychain, &path)))
    };
    while keychain.asked() == asked {
        std::thread::sleep(Duration::from_millis(1));
    }
    let racing = std::thread::spawn(move || meanwhile(&running));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        keychain.asked(),
        asked + 1,
        "the running launcher reached the keychain during the hand-over"
    );
    drop(prompt);
    starting.join().unwrap();
    racing.join().unwrap();
    (keychain, path)
}

#[test]
fn a_hand_over_never_brings_back_an_account_signed_out_meanwhile() {
    let (keychain, path) = hand_over_racing("race-sign-out", |running| {
        running.delete("A").unwrap();
    });
    assert_eq!(keychain.kept.get("A").unwrap(), None);
    assert_eq!(launcher_with(&keychain, &path).get("A").unwrap(), None);
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn a_hand_over_never_writes_over_a_token_renewed_meanwhile() {
    let (keychain, path) = hand_over_racing("race-renewal", |running| {
        running.set("A", "renewed-a").unwrap();
    });
    assert_eq!(keychain.kept.get("A").unwrap(), Some("renewed-a".into()));
    assert_eq!(
        launcher_with(&keychain, &path).get("A").unwrap(),
        Some("renewed-a".into())
    );
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn a_batched_hand_over_settles_what_it_handed_and_keeps_the_rest() {
    let path = secrets_file("batch-half");
    let file = FileStore::new(path.clone());
    for key in ["A", "B", "C", "D"] {
        file.set(key, &format!("secret-{key}")).unwrap();
    }
    file.put("signed-out", SIGNED_OUT).unwrap();
    let keychain = Arc::new(Keychain::default());
    keychain.kept.set("signed-out", "old-copy").unwrap();
    keychain.refuses.lock().unwrap().push("C".into());
    let started = launcher_with(&keychain, &path);
    // A and B were handed before C was refused; the batch settlement removed only them.
    assert_eq!(keychain.kept.get("A").unwrap(), Some("secret-A".into()));
    assert_eq!(keychain.kept.get("B").unwrap(), Some("secret-B".into()));
    assert_eq!(keychain.kept.get("C").unwrap(), None);
    assert_eq!(
        keychain.kept.get("signed-out").unwrap(),
        Some("old-copy".into())
    );
    let remaining = FileStore::new(path.clone());
    assert_eq!(remaining.get("A").unwrap(), None);
    assert_eq!(remaining.get("B").unwrap(), None);
    assert_eq!(remaining.get("C").unwrap().as_deref(), Some("secret-C"));
    assert_eq!(remaining.get("D").unwrap().as_deref(), Some("secret-D"));
    assert_eq!(
        remaining.get("signed-out").unwrap().as_deref(),
        Some(SIGNED_OUT)
    );
    assert_eq!(started.get("C").unwrap().as_deref(), Some("secret-C"));
    // The next start hands the rest over and removes the file.
    keychain.refuses.lock().unwrap().clear();
    let later = launcher_with(&keychain, &path);
    assert!(!path.exists());
    assert_eq!(keychain.kept.get("signed-out").unwrap(), None);
    assert_eq!(keychain.kept.get("C").unwrap(), Some("secret-C".into()));
    assert_eq!(later.get("C").unwrap().as_deref(), Some("secret-C"));
    assert_eq!(started.get("C").unwrap().as_deref(), Some("secret-C"));
    remove_secrets_dir(&path);
}

#[cfg(unix)]
#[test]
fn a_failed_batched_hand_over_write_keeps_every_key_for_the_next_start() {
    use std::os::unix::fs::PermissionsExt;
    let path = secrets_file("batch-fail-write");
    let file = FileStore::new(path.clone());
    file.set("A", "secret-a").unwrap();
    file.set("B", "secret-b").unwrap();
    let keychain = Arc::new(Keychain::default());
    let dir = path.parent().unwrap().to_path_buf();
    let permissions = std::fs::metadata(&dir).unwrap().permissions();
    *keychain.while_taking.lock().unwrap() = Some(Box::new(move || {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    }));
    let started = launcher_with(&keychain, &path);
    let dir = path.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, permissions).unwrap();
    // Both secrets reached the keychain, but the one settlement write failed: the file still holds
    // both, so nothing is lost and the next start can settle them.
    assert_eq!(keychain.kept.get("A").unwrap(), Some("secret-a".into()));
    assert_eq!(keychain.kept.get("B").unwrap(), Some("secret-b".into()));
    assert_eq!(started.get("A").unwrap().as_deref(), Some("secret-a"));
    let remaining = FileStore::new(path.clone());
    assert_eq!(remaining.get("A").unwrap().as_deref(), Some("secret-a"));
    assert_eq!(remaining.get("B").unwrap().as_deref(), Some("secret-b"));
    let later = launcher_with(&keychain, &path);
    assert!(!path.exists());
    assert_eq!(later.get("A").unwrap().as_deref(), Some("secret-a"));
    assert_eq!(later.get("B").unwrap().as_deref(), Some("secret-b"));
    remove_secrets_dir(&path);
}

#[test]
fn the_secrets_file_counts_only_sign_ins() {
    let path = secrets_file("counts");
    let file = FileStore::new(path.clone());
    assert!(!file.holds_secrets());
    file.put("A", SIGNED_OUT).unwrap();
    assert!(!file.holds_secrets(), "a sign-out mark alone");
    file.put("B", "secret-b").unwrap();
    assert!(file.holds_secrets());
    std::fs::write(&path, "{\"B\":\"secret-b").unwrap();
    assert!(!file.holds_secrets(), "a file that can't be read");
    remove_secrets_dir(&path);
}

#[test]
fn a_dismissed_prompt_is_asked_once_a_run() {
    let path = secrets_file("dismissed");
    FileStore::new(path.clone()).set("A", "secret-a").unwrap();
    let keychain = Arc::new(Keychain::default());
    keychain.set_away(true);
    // The start asks once to hand A over; nothing after asks again.
    let run = launcher_with(&keychain, &path);
    assert_eq!(keychain.asked(), 1);
    run.set("B", "secret-b").unwrap();
    run.set("A", "renewed-a").unwrap();
    assert_eq!(run.get("A").unwrap(), Some("renewed-a".into()));
    assert!(run.get("never-signed-in").is_err());
    run.delete("B").unwrap();
    assert_eq!(run.get("B").unwrap(), None);
    assert_eq!(keychain.asked(), 1);
    remove_secrets_dir(&path);
}

/// A keyring that never answers until the test lets it go: a stuck Secret Service daemon
/// (#12179).
struct Silent {
    hung: Arc<Mutex<()>>,
    asked: Arc<std::sync::atomic::AtomicUsize>,
}

impl Silent {
    fn answer(&self) {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        drop(self.hung.lock().unwrap());
    }
}

impl SecretStore for Silent {
    fn get(&self, _: &str) -> Result<Option<String>, String> {
        self.answer();
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        self.answer();
        Ok(())
    }
    fn delete(&self, _: &str) -> Result<(), String> {
        self.answer();
        Ok(())
    }
    fn persistent(&self) -> bool {
        true
    }
}

/// How long the tests' keyrings get: short, the behaviour is the same as with [`KEYCHAIN_WAIT`].
const SILENT_WAIT: Duration = Duration::from_millis(300);

/// A launcher's store with an account lock of its own. [`Layered`] takes the process-wide one,
/// which any test running beside this one can hold, and a Play behind a held lock says something
/// else about a silent keyring than one that isn't.
struct OwnLock(Layered, Mutex<()>);

impl SecretStore for OwnLock {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        self.0.set(key, secret)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.delete(key)
    }
    fn persistent(&self) -> bool {
        self.0.persistent()
    }
    fn operations(&self) -> &Mutex<()> {
        &self.1
    }
}

#[test]
fn a_keyring_that_never_answers_ends_play_with_what_is_wrong() {
    let path = secrets_file("silent");
    let hung = Arc::new(Mutex::new(()));
    let held = hung.lock().unwrap();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let keyring = Silent {
        hung: hung.clone(),
        asked: asked.clone(),
    };
    let launcher = Layered::new(
        Box::new(Bounded::new(keyring, SILENT_WAIT)),
        FileStore::new(path.clone()),
    );
    let store = Arc::new(OwnLock(launcher, Mutex::default()));
    let mut accounts = signed_in(&MemoryStore::default(), &secrets("mc-token", true));
    let started = Instant::now();
    // The window's sign-in check at start-up asks first, and holds the account lock meanwhile.
    let checking = {
        let store = store.clone();
        std::thread::spawn(move || session::status_with_progress(store.as_ref(), UUID, &|_| {}))
    };
    while asked.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    // Then Play, behind it.
    let (done, played) = std::sync::mpsc::channel();
    {
        let store = store.clone();
        std::thread::spawn(move || {
            let _ = done.send(launch(
                &offline(),
                Some("test-client"),
                store.as_ref(),
                &mut accounts,
            ));
        });
    }
    let refused = played
        .recv_timeout(Duration::from_secs(10))
        .expect("Play waited on the keyring forever")
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5));
    let status = checking.join().unwrap();
    assert_eq!(status.state, session::State::Retry);
    // Not "sign in with an account that owns Minecraft": the player is signed in.
    let said = format!(
        "Can't read Notch's sign-in: {}",
        keyring_no_answer(SILENT_WAIT)
    );
    assert_eq!(refused.keyring.as_deref(), Some(said.as_str()));
    assert_eq!(
        (refused.to_string(), refused.in_window()),
        (said.clone(), said)
    );
    // The next start asks the keyring again, and says it didn't answer.
    let restarted = Layered::new(
        Box::new(Bounded::new(
            Silent {
                hung: hung.clone(),
                asked: asked.clone(),
            },
            SILENT_WAIT,
        )),
        FileStore::new(path.clone()),
    );
    let restarted = OwnLock(restarted, Mutex::default());
    let mut accounts = signed_in(&MemoryStore::default(), &secrets("mc-token", true));
    let refused = launch(&offline(), Some("test-client"), &restarted, &mut accounts).unwrap_err();
    assert_eq!(
        refused.keyring,
        Some(format!(
            "Can't read Notch's sign-in: {}",
            keyring_no_answer(SILENT_WAIT)
        ))
    );
    drop(held);
    remove_secrets_dir(&path);
}

#[test]
fn a_keyring_given_up_on_is_not_asked_again_until_it_answers() {
    let hung = Arc::new(Mutex::new(()));
    let held = hung.lock().unwrap();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let keyring = Bounded::new(
        Silent {
            hung: hung.clone(),
            asked: asked.clone(),
        },
        SILENT_WAIT,
    );
    let started = Instant::now();
    assert_eq!(keyring.get("A"), Err(keyring_no_answer(SILENT_WAIT)));
    assert!(started.elapsed() >= SILENT_WAIT);
    // Still stuck: the next calls fail at once, without a second call piling up behind it.
    let again = Instant::now();
    assert_eq!(
        keyring.set("A", "secret-a"),
        Err(keyring_no_answer(SILENT_WAIT))
    );
    assert!(again.elapsed() < SILENT_WAIT);
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    // It answers at last: it is asked again, and its answers come back.
    drop(held);
    let deadline = Instant::now() + Duration::from_secs(10);
    while keyring.delete("A").is_err() {
        assert!(Instant::now() < deadline, "the late answer never counted");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(keyring.get("A"), Ok(None));
}

/// What a read of a [`SecretStore`] ends with.
type Found = Result<Option<String>, String>;

/// A wallet that holds each read until the test answers it.
#[derive(Default)]
struct Prompts {
    waiting: Mutex<HashMap<String, std::sync::mpsc::Sender<Found>>>,
    asked: std::sync::atomic::AtomicUsize,
    /// Answers every read at once.
    open: std::sync::atomic::AtomicBool,
}

impl Prompts {
    fn answer(&self, key: &str, answer: Found) {
        let read = self.waiting.lock().unwrap().remove(key).unwrap();
        read.send(answer).unwrap();
    }
    fn asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

struct SharedPrompts(Arc<Prompts>);

impl SecretStore for SharedPrompts {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0
            .asked
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.0.open.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(Some(format!("secret-{key}")));
        }
        let (answer, read) = std::sync::mpsc::channel();
        self.0.waiting.lock().unwrap().insert(key.into(), answer);
        read.recv().unwrap()
    }
    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn delete(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn persistent(&self) -> bool {
        true
    }
}

/// Waits until `done`, for what a keyring thread does after it got its answer.
fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A launcher whose two reads at the start, of A and B, both wait on the wallet's prompt and were
/// given up on.
struct TwoReads {
    wallet: Arc<Prompts>,
    calls: Arc<Mutex<Calls>>,
    late: &'static std::sync::atomic::AtomicU64,
    run: Layered,
    path: PathBuf,
}

impl TwoReads {
    fn start(name: &str) -> Self {
        let path = secrets_file(name);
        let wallet = Arc::new(Prompts::default());
        let late: &'static _ = Box::leak(Box::default());
        let bounded = Bounded::wallet(SharedPrompts(wallet.clone()), SILENT_WAIT, late);
        let calls = bounded.calls.clone();
        let run = Layered::new(Box::new(bounded), FileStore::new(path.clone()));
        std::thread::scope(|reads| {
            for key in ["A", "B"] {
                let run = &run;
                reads.spawn(move || {
                    assert_eq!(run.get(key), Err(keyring_no_answer(SILENT_WAIT)));
                });
            }
        });
        assert_eq!(wallet.asked(), 2);
        Self {
            wallet,
            calls,
            late,
            run,
            path,
        }
    }
    fn late(&self) -> u64 {
        self.late.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn answer(&self, key: &str, answer: Found) {
        let before = self.calls.lock().unwrap().running;
        self.wallet.answer(key, answer);
        until("the read ends", || {
            self.calls.lock().unwrap().running < before
        });
    }
}

#[test]
fn a_wallet_unlocked_late_is_read_again_once_every_waiting_read_has_ended() {
    for (first, last) in [("A", "B"), ("B", "A")] {
        let start = TwoReads::start(&format!("late-{first}"));
        // Reading again now would only find the other read still waiting.
        start.answer(first, Ok(Some("a secret".into())));
        assert_eq!(start.late(), 0, "{last} is still waiting");
        assert!(start.run.get(first).is_err());
        start.answer(last, Ok(Some("a secret".into())));
        assert_eq!(start.late(), 1, "nothing waits any more");
        start
            .wallet
            .open
            .store(true, std::sync::atomic::Ordering::SeqCst);
        for key in ["A", "B"] {
            assert_eq!(start.run.get(key), Ok(Some(format!("secret-{key}"))));
        }
        // Renewals go to the wallet again, not to the file.
        start.run.set("A", "renewed").unwrap();
        assert!(!start.path.exists());
        assert_eq!(start.late(), 1);
        remove_secrets_dir(&start.path);
    }
}

#[test]
fn a_prompt_dismissed_late_is_not_shown_again_whatever_else_answered() {
    let dismissed = || Err("the prompt was dismissed".to_string());
    for refused_first in [true, false] {
        let start = TwoReads::start(&format!("dismissed-late-{refused_first}"));
        if refused_first {
            start.answer("A", dismissed());
            start.answer("B", Ok(None));
        } else {
            start.answer("B", Ok(None));
            start.answer("A", dismissed());
        }
        assert_eq!(start.late(), 0);
        assert_eq!(start.run.get("A"), dismissed());
        assert!(start.run.get("B").is_err());
        assert_eq!(start.wallet.asked(), 2, "no third prompt");
        remove_secrets_dir(&start.path);
    }
}

#[test]
fn a_late_answer_waits_for_a_read_not_given_up_on_yet() {
    let wallet = Arc::new(Prompts::default());
    let late: &'static std::sync::atomic::AtomicU64 = Box::leak(Box::default());
    let count = || late.load(std::sync::atomic::Ordering::SeqCst);
    let wait = Duration::from_secs(1);
    let run = Bounded::wallet(SharedPrompts(wallet.clone()), wait, late);
    std::thread::scope(|reads| {
        let first = reads.spawn(|| run.get("A"));
        std::thread::sleep(wait / 2);
        let second = reads.spawn(|| run.get("B"));
        assert_eq!(first.join().unwrap(), Err(keyring_no_answer(wait)));
        wallet.answer("A", Ok(None));
        until("the first read ends", || {
            run.calls.lock().unwrap().stuck == 0
        });
        assert_eq!(count(), 0, "the second read is under way");
        wallet.answer("B", Ok(None));
        assert_eq!(second.join().unwrap(), Ok(None));
    });
    until("the window hears of it", || count() == 1);
}

#[test]
fn only_the_wallet_counts_late_answers_and_keeps_a_late_refusal() {
    // The Windows keychain, and the Tailscale token's: each call stands alone there.
    let keychain = Arc::new(Prompts::default());
    let run = Bounded::new(SharedPrompts(keychain.clone()), SILENT_WAIT);
    let before = late_answers();
    for answer in [Ok(None), Err("denied".to_string())] {
        assert_eq!(run.get("A"), Err(keyring_no_answer(SILENT_WAIT)));
        keychain.answer("A", answer);
        until("the read ends", || run.calls.lock().unwrap().running == 0);
        // A sign-in saved next isn't refused for a read denied before it.
        assert_eq!(run.set("B", "secret-b"), Ok(()));
    }
    assert_eq!(late_answers(), before);
}

#[test]
fn signing_out_while_the_keychain_is_away_forgets_its_copy() {
    let path = secrets_file("sign-out");
    let keychain = Arc::new(Keychain::default());
    launcher_with(&keychain, &path)
        .set("A", "secret-a")
        .unwrap();
    keychain.set_away(true);
    let away = launcher_with(&keychain, &path);
    away.delete("A").unwrap();
    assert_eq!(away.get("A").unwrap(), None);
    // The keychain's copy goes at the first start it answers, and the file with it.
    keychain.set_away(false);
    let back = launcher_with(&keychain, &path);
    assert_eq!(
        (back.get("A").unwrap(), keychain.kept.get("A").unwrap()),
        (None, None)
    );
    assert!(!path.exists());
    remove_secrets_dir(&path);
}

#[test]
fn manual_refresh_renews_a_fresh_token_without_selecting_another_account() {
    let store = MemoryStore::default();
    let accounts = signed_in(&store, &secrets("original-minecraft", true));
    let (m, ep) = mock(|_| {});
    let status = session::refresh_with(&ep, Some("test-client"), &store, &notch(), &nowhere());
    assert_eq!(status.state, session::State::Ready);
    let saved = kept(&store);
    assert_eq!(saved.refresh_token, "ms-refresh-2");
    assert_eq!(saved.minecraft_token, "mc-token");
    assert_eq!(accounts.selected.as_deref(), Some(UUID));
    assert_eq!(
        m.lock()
            .unwrap()
            .log
            .iter()
            .filter(|(_, path, _)| path == "/ms/token")
            .count(),
        1
    );
    let public = serde_json::to_string(&status).unwrap();
    for secret in ["ms-refresh-2", "mc-token", "original-minecraft"] {
        assert!(!public.contains(secret));
    }
}

#[test]
fn a_refresh_saves_a_renewed_profile_and_leaves_an_unchanged_one() {
    let store = MemoryStore::default();
    let accounts = signed_in(&store, &secrets("original-minecraft", true));
    let (_, ep) = mock(|_| {});
    let dir = std::env::temp_dir().join(format!("horizon-launcher-refresh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("accounts.json");
    accounts.save_to(&file).unwrap();
    // The services' profile has a skin and a cape now; the saved one has neither.
    let refreshed = session::refresh_account_tracked(
        &ep,
        Some("test-client"),
        &store,
        &notch(),
        &file,
        true,
        &|_| {},
    );
    assert_eq!(refreshed.status.state, session::State::Ready);
    assert!(refreshed.profile_changed, "the saved profile changed");
    let saved = Accounts::load_from(&file);
    let account = saved.find(UUID).unwrap();
    assert!(account.skin.is_some() && account.cape.is_some());
    assert_eq!(saved.selected.as_deref(), Some(UUID));
    // Already the services' profile: the file is not written again.
    let text = serde_json::to_string(&saved).unwrap();
    std::fs::write(&file, &text).unwrap();
    let renewed = saved.find(UUID).unwrap().clone();
    let unchanged = session::refresh_account_tracked(
        &ep,
        Some("test-client"),
        &store,
        &renewed,
        &file,
        false,
        &|_| {},
    );
    assert_eq!(unchanged.status.state, session::State::Ready);
    assert!(
        !unchanged.profile_changed,
        "an unchanged profile does not reload accounts"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_refresh_that_cannot_save_its_profile_does_not_report_a_change() {
    use std::os::unix::fs::PermissionsExt;
    let store = MemoryStore::default();
    let accounts = signed_in(&store, &secrets("original-minecraft", true));
    let (_, ep) = mock(|_| {});
    let dir = std::env::temp_dir().join(format!(
        "horizon-launcher-refresh-fail-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("accounts.json");
    accounts.save_to(&file).unwrap();
    let saved = Accounts::load_from(&file);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let refreshed = session::refresh_account_tracked(
        &ep,
        Some("test-client"),
        &store,
        &notch(),
        &file,
        true,
        &|_| {},
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(refreshed.status.state, session::State::Ready);
    assert!(
        !refreshed.profile_changed,
        "a failed save leaves the profile as it was"
    );
    assert_eq!(Accounts::load_from(&file), saved);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn revoked_refresh_is_remembered_until_a_successful_sign_in() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(
        &store,
        &Secrets {
            refresh_token: "revoked".into(),
            ..secrets("old-minecraft", true)
        },
    );
    let (m, ep) = mock(|_| {});
    let status = session::refresh_with(&ep, Some("test-client"), &store, &notch(), &nowhere());
    assert_eq!(status.state, session::State::SignInRequired);
    let requests = m.lock().unwrap().log.len();
    let _ = session::refresh_with(&ep, Some("test-client"), &store, &notch(), &nowhere());
    let pass = launch(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    assert!(pass.session.is_none());
    assert_eq!(pass.offline.as_deref(), Some(SIGN_IN_AGAIN));
    assert_eq!(m.lock().unwrap().log.len(), requests);
    assert_eq!(
        session::status(&store, UUID).state,
        session::State::SignInRequired
    );
    accounts
        .add(&store, notch(), &secrets("new-minecraft", true))
        .unwrap();
    assert_eq!(session::status(&store, UUID).state, session::State::Ready);
}

#[test]
fn a_connection_failure_is_retryable_and_keeps_the_saved_sign_in() {
    let store = MemoryStore::default();
    let _accounts = signed_in(&store, &secrets("still-usable", true));
    let before = store.get(UUID).unwrap();
    let status = session::refresh_with(
        &offline(),
        Some("test-client"),
        &store,
        &notch(),
        &nowhere(),
    );
    assert_eq!(status.state, session::State::Retry);
    assert_eq!(store.get(UUID).unwrap(), before);
    assert!(!kept(&store).sign_in_required);
}

struct Fixed(Vec<SocketAddr>);

impl ureq::Resolver for Fixed {
    fn resolve(&self, _: &str) -> std::io::Result<Vec<SocketAddr>> {
        Ok(self.0.clone())
    }
}

#[test]
fn addresses_alternate_families_starting_with_the_first() {
    let v6 = |n: u16| SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], n));
    let v4 = |n: u16| SocketAddr::from(([127, 0, 0, 1], n));
    assert_eq!(
        interleave(vec![v6(1), v6(2), v6(3), v4(4), v4(5)]),
        vec![v6(1), v4(4), v6(2), v4(5), v6(3)]
    );
    assert_eq!(interleave(vec![v4(1), v6(2)]), vec![v4(1), v6(2)]);
    assert_eq!(
        interleave(vec![v4(1), v4(2), v4(3), v6(4), v6(5)]),
        vec![v4(1), v6(4), v4(2), v6(5), v4(3)]
    );
    assert_eq!(interleave(vec![v4(1), v4(2)]), vec![v4(1), v4(2)]);
    assert_eq!(interleave(vec![v6(1), v6(2)]), vec![v6(1), v6(2)]);
    assert!(interleave(Vec::new()).is_empty());
}

#[test]
fn a_dead_ipv6_address_falls_back_to_ipv4() {
    // Loopback only: a closed IPv6 port stands for the broken route, a local listener for the host's
    // IPv4 address. Both IPv6 answers come first, as a resolver lists them.
    let dead = |p: u16| SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], p));
    let closed = TcpListener::bind("[::1]:0")
        .map(|l| l.local_addr().unwrap().port())
        .unwrap_or(9);
    let live = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = live.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = live.accept().unwrap();
        let mut line = String::new();
        BufReader::new(conn.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        conn.write_all(
            b"HTTP/1.1 200 OK
Content-Length: 2
Connection: close

ok",
        )
        .unwrap();
    });
    let addrs = vec![
        dead(closed),
        dead(closed),
        SocketAddr::from(([127, 0, 0, 1], port)),
    ];
    let agent = builder().resolver(Interleaved(Fixed(addrs))).build();
    let body = agent
        .get("http://horizon.test/")
        .call()
        .unwrap()
        .into_string()
        .unwrap();
    assert_eq!(body, "ok");
    server.join().unwrap();
}

#[test]
fn a_rotated_microsoft_credential_survives_a_later_service_failure() {
    let store = MemoryStore::default();
    let _accounts = signed_in(&store, &secrets("old-minecraft", true));
    let (_, ep) = mock(|m| m.xerr = Some(2148916238));
    let status = session::refresh_with(&ep, Some("test-client"), &store, &notch(), &nowhere());
    assert_eq!(status.state, session::State::Retry);
    assert_eq!(kept(&store).refresh_token, "ms-refresh-2");
    assert_eq!(kept(&store).minecraft_token, "old-minecraft");
}

#[test]
fn expiry_is_refreshable_and_a_missing_credential_needs_sign_in() {
    let store = MemoryStore::default();
    assert_eq!(
        session::status(&store, UUID).state,
        session::State::SignInRequired
    );
    let mut accounts = signed_in(
        &store,
        &Secrets {
            minecraft_expires_at: 0,
            ..secrets("expired", true)
        },
    );
    assert_eq!(
        session::status(&store, UUID).state,
        session::State::NeedsRefresh
    );
    let (_, ep) = mock(|_| {});
    assert!(launch(&ep, Some("test-client"), &store, &mut accounts)
        .unwrap()
        .session
        .is_some());
    assert_eq!(session::status(&store, UUID).state, session::State::Ready);
}

#[test]
fn refresh_serializes_with_sign_out_and_cannot_restore_a_deleted_credential() {
    let store = Arc::new(MemoryStore::default());
    let dir = std::env::temp_dir().join(format!(
        "horizon-launcher-refresh-sign-out-{}",
        std::process::id()
    ));
    let file = dir.join("accounts.json");
    signed_in(&store, &secrets("old-minecraft", true))
        .save_to(&file)
        .unwrap();
    let (_, ep) = mock(|_| {});
    let refresh_store = store.clone();
    let refresh = std::thread::spawn(move || {
        session::refresh_with(
            &ep,
            Some("test-client"),
            &*refresh_store,
            &notch(),
            &nowhere(),
        )
    });
    Accounts::sign_out_from(&*store, UUID, &file).unwrap();
    let _ = refresh.join().unwrap();
    assert!(store.get(UUID).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refresh_and_sign_out_share_the_secrets_file_without_a_stale_cache() {
    let path = secrets_file("refresh-sign-out");
    let dir = path.parent().unwrap().parent().unwrap().to_path_buf();
    let accounts_path = dir.join("accounts.json");
    let store = Arc::new(FileStore::new(path.clone()));
    let mut accounts = Accounts::default();
    accounts
        .add(&*store, notch(), &secrets("old-minecraft", true))
        .unwrap();
    accounts.save_to(&accounts_path).unwrap();
    // A cached read before another store signs out must not hide the sign-out.
    assert_eq!(session::status(&*store, UUID).state, session::State::Ready);
    let other = FileStore::new(path.clone());
    Accounts::sign_out_from(&other, UUID, &accounts_path).unwrap();
    assert_eq!(store.get(UUID).unwrap(), None);
    assert_eq!(
        session::status(&*store, UUID).state,
        session::State::SignInRequired
    );
    // Interleaved refresh: whichever operation takes the account lock first, the sign-out wins
    // and the refresh never restores the credential.
    accounts
        .add(&*store, notch(), &secrets("old-minecraft", true))
        .unwrap();
    accounts.save_to(&accounts_path).unwrap();
    let (_, ep) = mock(|_| {});
    let refresh_store = store.clone();
    let refresh = std::thread::spawn(move || {
        session::refresh_with(
            &ep,
            Some("test-client"),
            &*refresh_store,
            &notch(),
            &nowhere(),
        )
    });
    let signed_out = Accounts::sign_out_from(&other, UUID, &accounts_path).unwrap();
    let _ = refresh.join().unwrap();
    assert_eq!(store.get(UUID).unwrap(), None);
    assert!(signed_out.accounts.is_empty());
    remove_secrets_dir(&path);
}

/// A memory store that tells when an operation is about to wait for its lock.
struct Signalling(MemoryStore, std::sync::mpsc::Sender<()>);
impl SecretStore for Signalling {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        self.0.set(key, secret)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.delete(key)
    }
    fn persistent(&self) -> bool {
        self.0.persistent()
    }
    fn operations(&self) -> &Mutex<()> {
        let _ = self.1.send(());
        self.0.operations()
    }
}

/// Two sign-outs that both wait behind another account operation: both accounts are gone after,
/// and the one that plays still does.
#[test]
fn sign_outs_waiting_on_the_lock_do_not_undo_each_other() {
    let (reached, waiting) = std::sync::mpsc::channel();
    let store = Arc::new(Signalling(MemoryStore::default(), reached));
    let dir = std::env::temp_dir().join(format!(
        "horizon-launcher-two-sign-outs-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("accounts.json");
    let mut accounts = signed_in(&store.0, &secrets("mc-token", true));
    for uuid in ["first", "second"] {
        store.set(uuid, "{}").unwrap();
        accounts.accounts.push(Account {
            uuid: uuid.into(),
            ..notch()
        });
    }
    accounts.save_to(&file).unwrap();

    let holding = store.0.operations().lock().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    for uuid in ["first", "second"] {
        let (tx, store, file) = (tx.clone(), store.clone(), file.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Accounts::sign_out_from(&*store, uuid, &file).map(|_| ()));
        });
    }
    for _ in 0..2 {
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    drop(holding);
    for _ in 0..2 {
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(Ok(())));
    }

    let saved = Accounts::load_from(&file);
    let uuids: Vec<&str> = saved.accounts.iter().map(|a| a.uuid.as_str()).collect();
    assert_eq!(uuids, [UUID]);
    assert_eq!(saved.selected.as_deref(), Some(UUID));
    assert_eq!(store.get("first").unwrap(), None);
    assert_eq!(store.get("second").unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn signing_out_the_account_that_plays_selects_the_next_one() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let alex = plain_account("other", "Alex");
    accounts
        .add(&store, alex, &secrets("mc-token", true))
        .unwrap();
    accounts.remove(&store, "other").unwrap();
    assert_eq!(accounts.selected(), Some(&notch()));
}

/// An account list that can't be read stays as it is, and so does the credential.
#[test]
fn a_sign_out_from_an_unreadable_list_changes_nothing() {
    let store = MemoryStore::default();
    store.set(UUID, "{}").unwrap();
    let dir = std::env::temp_dir().join(format!(
        "horizon-launcher-unreadable-sign-out-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("accounts.json");
    let cut = r#"{"accounts": [{"uuid": "#;
    std::fs::write(&file, cut).unwrap();
    assert!(Accounts::sign_out_from(&store, UUID, &file).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), cut);
    assert_eq!(store.get(UUID).unwrap().as_deref(), Some("{}"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A keyring that names an account lock file, as the system's does; what it keeps is in a file,
/// so that processes share it.
struct SystemLike(FileStore, PathBuf);

impl SecretStore for SystemLike {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        self.0.set(key, secret)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.delete(key)
    }
    fn persistent(&self) -> bool {
        true
    }
    fn lock_file(&self) -> Option<PathBuf> {
        Some(self.1.clone())
    }
}

/// The Linux launcher's store over such a keyring, its files in `dir`.
fn linux_launcher(dir: &Path) -> Layered {
    let keyring = SystemLike(
        FileStore::new(dir.join("keyring").join(SECRETS_FILE)),
        dir.join("account-session.lock"),
    );
    Layered::new(Box::new(keyring), FileStore::new(dir.join(SECRETS_FILE)))
}

#[test]
fn launcher_processes_take_turns_at_an_account() {
    // The other process is this test again, told the folder and whether to find the account busy.
    const OTHER: &str = "HORIZON_TEST_OTHER_LAUNCHER";
    if let Ok(spec) = std::env::var(OTHER) {
        let (busy, dir) = spec.split_once(':').unwrap();
        let launcher = linux_launcher(Path::new(dir));
        let taken = session::lock_within(&launcher, Some(Duration::ZERO));
        assert_eq!(
            taken.err().as_deref(),
            (busy == "busy").then_some(session::BUSY)
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let other = |busy: &str| {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "account::tests::launcher_processes_take_turns_at_an_account",
            ])
            .env(OTHER, format!("{busy}:{}", dir.path().display()))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
    };
    let launcher = linux_launcher(dir.path());
    // Held as a renewal, a sign-out or a launch holds it.
    let renewing = session::lock(&launcher).unwrap();
    other("busy");
    drop(renewing);
    other("free");
}

#[test]
fn a_damaged_saved_sign_in_is_not_overwritten_or_exposed() {
    let store = MemoryStore::default();
    store.set(UUID, "damaged-secret-contents").unwrap();
    let status = session::refresh_with(
        &offline(),
        Some("test-client"),
        &store,
        &notch(),
        &nowhere(),
    );
    assert_eq!(status.state, session::State::SignInRequired);
    assert_eq!(
        store.get(UUID).unwrap().as_deref(),
        Some("damaged-secret-contents")
    );
    assert!(!serde_json::to_string(&status)
        .unwrap()
        .contains("damaged-secret-contents"));
}

#[test]
fn an_unreadable_keychain_is_retryable_without_any_write() {
    struct Locked;
    impl SecretStore for Locked {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            Err("locked-keychain-details".into())
        }
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            panic!("must not overwrite an unreadable credential")
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            panic!("must not delete an unreadable credential")
        }
        fn persistent(&self) -> bool {
            false
        }
    }
    let status = session::refresh_with(
        &offline(),
        Some("test-client"),
        &Locked,
        &notch(),
        &nowhere(),
    );
    assert_eq!(status.state, session::State::Retry);
    assert!(!status.message.contains("locked-keychain-details"));
}

#[test]
fn targeted_sign_in_rejects_another_identity_without_writing_or_selecting_it() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("original", true));
    let before = store.get(UUID).unwrap();
    let mut wrong = notch();
    wrong.uuid = "11111111111111111111111111111111".into();
    wrong.name = "OtherPlayer".into();
    let err = accept_sign_in(
        &mut accounts,
        &store,
        Some(&notch()),
        wrong.clone(),
        &secrets("wrong", true),
        &|| false,
        &|_| {},
    )
    .unwrap_err();
    assert!(err.contains("OtherPlayer") && err.contains("Notch"));
    assert_eq!(store.get(UUID).unwrap(), before);
    assert!(store.get(&wrong.uuid).unwrap().is_none());
    assert_eq!(accounts.accounts, vec![notch()]);
    assert_eq!(accounts.selected.as_deref(), Some(UUID));
}

#[test]
fn targeted_sign_in_preserves_the_selected_account_or_offline_name() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("old", true));
    let mut other = notch();
    other.uuid = "11111111111111111111111111111111".into();
    accounts
        .add(&store, other.clone(), &secrets("other", true))
        .unwrap();
    accept_sign_in(
        &mut accounts,
        &store,
        Some(&notch()),
        notch(),
        &secrets("renewed", true),
        &|| false,
        &|_| {},
    )
    .unwrap();
    assert_eq!(accounts.selected.as_deref(), Some(other.uuid.as_str()));
    assert_eq!(kept(&store).minecraft_token, "renewed");
    accounts.selected = None;
    accounts.offline_selected = Some("Builder".into());
    accept_sign_in(
        &mut accounts,
        &store,
        Some(&notch()),
        notch(),
        &secrets("renewed-again", true),
        &|| false,
        &|_| {},
    )
    .unwrap();
    assert!(accounts.selected.is_none());
    assert_eq!(accounts.offline_selected.as_deref(), Some("Builder"));
}

#[test]
fn cancelled_or_removed_targeted_sign_in_keeps_credentials_unchanged() {
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("original", true));
    let before = store.get(UUID).unwrap();
    assert!(accept_sign_in(
        &mut accounts,
        &store,
        Some(&notch()),
        notch(),
        &secrets("new", true),
        &|| true,
        &|_| {}
    )
    .is_err());
    assert_eq!(store.get(UUID).unwrap(), before);
    accounts.accounts.clear();
    assert!(accept_sign_in(
        &mut accounts,
        &store,
        Some(&notch()),
        notch(),
        &secrets("new", true),
        &|| false,
        &|_| {}
    )
    .is_err());
    assert_eq!(store.get(UUID).unwrap(), before);
}

#[test]
fn refresh_reports_real_service_steps_in_order() {
    use session::Phase::*;
    let store = MemoryStore::default();
    let _accounts = signed_in(&store, &secrets("old", true));
    let (_, ep) = mock(|_| {});
    let phases = std::cell::RefCell::new(Vec::new());
    let status = session::refresh_account(
        &ep,
        Some("test-client"),
        &store,
        &notch(),
        &nowhere(),
        true,
        &|phase| phases.borrow_mut().push(phase),
    );
    assert_eq!(status.state, session::State::Ready);
    assert_eq!(
        *phases.borrow(),
        [Queued, Keychain, Microsoft, Xbox, Minecraft, Ownership, Profile, Saving]
    );
    let mut accounts = signed_in(&store, &secrets("old", true));
    let (account, secrets) = finish_sign_in_with_progress(
        &ep,
        MsTokens {
            access: "ms-access-1".into(),
            refresh: "fresh".into(),
        },
        &|phase| phases.borrow_mut().push(phase),
    )
    .unwrap();
    accept_sign_in(
        &mut accounts,
        &store,
        Some(&notch()),
        account,
        &secrets,
        &|| false,
        &|phase| phases.borrow_mut().push(phase),
    )
    .unwrap();
    assert_eq!(
        &phases.borrow()[8..],
        &[Xbox, Minecraft, Ownership, Profile, Saving]
    );
}

#[test]
fn a_status_read_gives_up_behind_a_long_operation() {
    let store = MemoryStore::default();
    let held = session::lock(&store).unwrap();
    let start = std::time::Instant::now();
    let busy = session::lock_within(&store, Some(std::time::Duration::from_millis(150)));
    assert!(busy.is_err(), "a held lock must not be taken twice");
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    // Another memory store (another test running beside this one) has its own lock.
    let other = MemoryStore::default();
    assert!(session::lock_within(&other, Some(std::time::Duration::ZERO)).is_ok());
    drop(held);
    assert!(session::lock_within(&store, Some(std::time::Duration::from_secs(5))).is_ok());
}

#[test]
fn a_poisoned_memory_store_and_operation_lock_recover() {
    let store = MemoryStore::default();
    store.set("kept", "secret").unwrap();
    poison_lock(&store.0);
    assert_eq!(store.get("kept").unwrap().as_deref(), Some("secret"));
    store.set("next", "secret2").unwrap();
    assert_eq!(store.get("next").unwrap().as_deref(), Some("secret2"));
    store.delete("kept").unwrap();
    assert!(store.get("kept").unwrap().is_none());
    // The operation lock carries no state of its own: a poisoned one is taken again
    // instead of failing every later account operation until the launcher restarts.
    poison_lock(&store.1);
    drop(session::lock(&store).unwrap());
    assert!(session::lock_within(&store, Some(std::time::Duration::ZERO)).is_ok());
}

#[test]
fn a_launch_as_another_account_leaves_the_selected_one() {
    let store = MemoryStore::default();
    // Notch is signed in, owns the game and is selected; Alex is listed but no longer has
    // tokens in the keychain.
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let alex = "0f22b7ed5e3d4a2c9bfe2f6f8f1f6a01";
    accounts.accounts.push(plain_account(alex, "Alex"));
    // This launch plays as Alex: Notch's ownership opens the gate, and it is Alex who is told
    // to sign in again, so Alex played. Notch is still the one `account select` picked.
    let pass = launch_as(
        &offline(),
        Some("test-client"),
        &store,
        &mut accounts,
        &Player::Microsoft(alex.into()),
    )
    .unwrap();
    assert!(pass.session.is_none());
    assert!(pass
        .offline
        .unwrap()
        .starts_with("Alex is no longer signed in"));
    assert_eq!(accounts.player(), Player::Microsoft(UUID.into()));
    // An account that isn't in the launcher is refused, and changes nothing either.
    let gone = launch_as(
        &offline(),
        Some("test-client"),
        &store,
        &mut accounts,
        &Player::Microsoft("not-signed-in".into()),
    );
    assert_eq!(gone.unwrap_err(), "That account isn't signed in.");
    assert_eq!(accounts.player(), Player::Microsoft(UUID.into()));
}

#[test]
fn splitscreen_stops_renewing_other_accounts_once_out_of_time() {
    // A sign-in service that never answers: any request would hang the test.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x", silent.local_addr().unwrap());
    let ep = Endpoints {
        microsoft: url.clone(),
        xbox_user: url.clone(),
        xsts: url.clone(),
        minecraft: url,
    };
    let store = MemoryStore::default();
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let expired = Secrets {
        minecraft_expires_at: 0,
        ..secrets("old", true)
    };
    let cal = plain_account("c", "Cal");
    accounts.add(&store, cal, &expired).unwrap();
    accounts.selected = Some(UUID.into());
    let dir = std::env::temp_dir().join(format!("hz-split-late-{}", std::process::id()));
    let start = std::time::Instant::now();
    let env = account_sessions_until(
        &ep,
        Some("test-client"),
        &store,
        &dir,
        &mut accounts,
        std::time::Instant::now(),
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "no request started"
    );
    let list: Vec<Value> = serde_json::from_str(&env[0].1).unwrap();
    assert!(list[0]["skipped"]
        .as_str()
        .unwrap()
        .contains("Sign in again"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A service's account check: the launcher renews the account, then tells Mojang's session server
/// it joins the id the service gave.
#[test]
fn joining_a_service_id_tells_mojangs_session_server() {
    let (m, ep) = mock(|_| {});
    let session = ep.minecraft.replace("/mc", "/session");
    let store = MemoryStore::default();
    signed_in(&store, &secrets("mc-token", true));
    session::join_server_with(
        &ep,
        &session,
        Some("test-client"),
        &store,
        &notch(),
        &nowhere(),
        "svc-42",
    )
    .unwrap();
    let joins = {
        let m = m.lock().unwrap();
        m.log.iter().filter(|(_, p, _)| p.contains("/join")).count()
    };
    assert_eq!(joins, 1);
    // Mojang refuses: the error says to sign in again.
    m.lock().unwrap().join_refused = true;
    let refused = session::join_server_with(
        &ep,
        &session,
        Some("test-client"),
        &store,
        &notch(),
        &nowhere(),
        "svc-42",
    );
    assert!(refused.unwrap_err().contains("Sign in again"));
}

/// A launch loads the accounts, asks the services for a while, then saves: a sign-in or sign-out
/// made meanwhile stays, and only the names and skins it renewed are written.
#[test]
fn a_launch_saving_late_keeps_sign_ins_and_outs_made_meanwhile() {
    let store = MemoryStore::default();
    let dir = std::env::temp_dir().join(format!("horizon-launcher-late-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("accounts.json");
    let mut before = signed_in(&store, &secrets("mc-token", true));
    before.accounts.push(plain_account("gone", "Leaving"));
    before.save_to(&file).unwrap();
    // The launch's copy, with Notch's new skin.
    let mut renewed = Accounts::load_from(&file);
    renewed.accounts[0].skin = Some(("https://textures.example/notch".into(), "classic".into()));
    // Meanwhile: one account signs out, another signs in.
    let mut now = Accounts::load_from(&file);
    now.accounts.retain(|a| a.uuid != "gone");
    now.accounts.push(plain_account("new", "Arriving"));
    now.save_to(&file).unwrap();
    renewed.save_renewed_to(&store, &file).unwrap();
    let saved = Accounts::load_from(&file);
    let uuids: Vec<&str> = saved.accounts.iter().map(|a| a.uuid.as_str()).collect();
    assert_eq!(uuids, [UUID, "new"]);
    assert!(
        saved.find(UUID).unwrap().skin.is_some(),
        "the renewed skin is kept"
    );
    assert_eq!(saved.selected.as_deref(), Some(UUID));
    // Written whole through a new file: nothing else is left beside it.
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, [std::ffi::OsString::from("accounts.json")]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Saving a launch's renewed profiles waits on the accounts lock only when a profile actually
/// changed: a trusted Play beside a background renewal renews nothing, so it saves nothing and
/// does not wait for that renewal; a changed name or skin is still saved under the lock.
#[test]
fn save_renewed_skips_the_lock_when_nothing_changed() {
    let store = Arc::new(MemoryStore::default());
    let dir = std::env::temp_dir().join(format!(
        "horizon-launcher-save-unchanged-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("accounts.json");
    let accounts = signed_in(&store, &secrets("mc-token", true));
    accounts.save_to(&file).unwrap();

    let holding = session::lock(&*store).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = store.clone();
    let unchanged = accounts.clone();
    let path = file.clone();
    std::thread::spawn(move || {
        let _ = tx.send(unchanged.save_renewed_to(&*shared, &path));
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Ok(())),
        "nothing changed: no wait on the lock another operation holds"
    );

    let mut changed = accounts.clone();
    changed.accounts[0].skin = Some(("https://textures.example/notch".into(), "classic".into()));
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = store.clone();
    let path = file.clone();
    std::thread::spawn(move || {
        let _ = tx.send(changed.save_renewed_to(&*shared, &path));
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_millis(500)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout),
        "a changed profile still waits for the synchronized save"
    );
    drop(holding);
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(Ok(())));
    assert!(
        Accounts::load_from(&file).accounts[0].skin.is_some(),
        "the changed profile was saved"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An "owns the game" answer younger than a day, with a token that needs no renewal, starts Play
/// without asking the services, and the gate says to ask again once the game runs; an older one
/// is asked again at Play. A "no" from that later check blocks the next Play.
#[test]
fn a_recent_ownership_answer_is_trusted_for_a_day() {
    let (m, ep) = mock(|_| {});
    let store = MemoryStore::default();
    let paths = || -> Vec<String> {
        let log = std::mem::take(&mut m.lock().unwrap().log);
        log.into_iter().map(|(_, p, _)| p).collect()
    };
    let recent = Secrets {
        owns_checked_at: now() - 3600,
        ..secrets("mc-token", true)
    };
    let mut accounts = signed_in(&store, &recent);
    let pass = launch(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    assert!(paths().is_empty(), "nothing asked");
    assert_eq!(pass.recheck.as_deref(), Some(UUID));
    assert!(
        pass.owner.is_none(),
        "a trusted answer plays, it does not download"
    );
    assert_eq!(pass.session.unwrap().1.minecraft_token, "mc-token");

    let old = Secrets {
        owns_checked_at: now() - 25 * 3600,
        ..secrets("mc-token", true)
    };
    let mut accounts = signed_in(&store, &old);
    let pass = launch(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    assert_eq!(
        paths(),
        ["/mc/entitlements/mcstore", "/mc/minecraft/profile"]
    );
    assert!(pass.recheck.is_none());
    assert!(
        kept(&store).owns_checked_at + 60 > now(),
        "the answer's time kept"
    );

    // The check after the game started says no: the next Play is refused.
    m.lock().unwrap().owns_game = false;
    let status = session::refresh_account(
        &ep,
        Some("test-client"),
        &store,
        &notch(),
        &nowhere(),
        false,
        &|_| {},
    );
    assert_eq!(status.state, session::State::OwnershipRequired);
    assert_eq!(
        paths(),
        ["/mc/entitlements/mcstore"],
        "no renewal it didn't need"
    );
    assert_eq!(
        launch(&ep, Some("test-client"), &store, &mut accounts).unwrap_err(),
        NoOwner::default()
    );
}

/// A trusted kept "yes" lets Play start, but downloading Mojang's files needs the services'
/// current yes: the fresh gate asks again, and a fresh "no" refuses the download (and is kept).
#[test]
fn a_trusted_answer_does_not_authorize_a_download() {
    let (m, ep) = mock(|_| {});
    let store = MemoryStore::default();
    let recent = Secrets {
        owns_checked_at: now() - 3600,
        ..secrets("mc-token", true)
    };
    let mut accounts = signed_in(&store, &recent);
    let pass = launch_fresh(&ep, Some("test-client"), &store, &mut accounts).unwrap();
    assert_eq!(pass.owner.unwrap().0.name, "Notch");
    assert!(
        pass.recheck.is_none(),
        "asked now, nothing to recheck later"
    );
    assert_eq!(
        m.lock()
            .unwrap()
            .log
            .iter()
            .map(|(_, p, _)| p.as_str())
            .collect::<Vec<_>>(),
        ["/mc/entitlements/mcstore", "/mc/minecraft/profile"],
        "the services were asked despite the trusted answer"
    );

    m.lock().unwrap().owns_game = false;
    assert_eq!(
        launch_fresh(&ep, Some("test-client"), &store, &mut accounts).unwrap_err(),
        NoOwner::default(),
        "a fresh no refuses the download"
    );
    assert!(!kept(&store).owns, "the fresh no was kept");
}

/// Play doesn't wait for another account operation (a renewal in the background) when its own
/// token needs none: it reads the keychain beside it.
#[test]
fn play_does_not_wait_for_a_renewal_its_token_does_not_need() {
    let store = Arc::new(MemoryStore::default());
    let recent = Secrets {
        owns_checked_at: now(),
        ..secrets("mc-token", true)
    };
    let mut accounts = signed_in(&store, &recent);
    let _renewal = session::lock(&*store).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = store.clone();
    std::thread::spawn(move || {
        let pass = launch(&offline(), Some("test-client"), &*shared, &mut accounts);
        let _ = tx.send(pass.map(|p| p.session.is_some()));
    });
    let played = rx.recv_timeout(Duration::from_secs(10));
    assert_eq!(played, Ok(Ok(true)), "it played with its session at once");
}

/// But an answer too old to trust is not used beside another operation's lock: Play waits for
/// it, asks the services under the lock, and saves the "no" over the kept "yes".
#[test]
fn play_waits_beside_a_renewal_when_its_ownership_answer_is_stale() {
    let (m, ep) = mock(|m| m.owns_game = false);
    let store = Arc::new(MemoryStore::default());
    // Owns, with a fresh token, but the answer was never asked in the trust window.
    let mut accounts = signed_in(&store, &secrets("mc-token", true));
    let renewal = session::lock(&*store).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = store.clone();
    std::thread::spawn(move || {
        let pass = launch(&ep, Some("test-client"), &*shared, &mut accounts);
        let _ = tx.send(pass.map(|p| p.session.is_some()));
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_millis(500)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout),
        "it waits for the operation holding the keychain"
    );
    drop(renewal);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Err(NoOwner::default())),
        "the services' no refuses this Play"
    );
    assert!(!kept(&store).owns, "the no was saved over the kept yes");
    let _ = m;
}

/// The launcher renews a usable token in the background once it has less than six hours left,
/// not before, and never one that needs a new sign-in.
#[test]
fn tokens_renew_in_the_background_under_six_hours_left() {
    let at = now();
    let left = |secs: u64, state| session::Status {
        state,
        expires_at: Some(at + secs),
        message: String::new(),
    };
    assert!(session::renew_ahead(
        &left(5 * 3600, session::State::Ready),
        at
    ));
    assert!(!session::renew_ahead(
        &left(7 * 3600, session::State::Ready),
        at
    ));
    assert!(session::renew_ahead(
        &left(60, session::State::NeedsRefresh),
        at
    ));
    assert!(!session::renew_ahead(
        &left(60, session::State::SignInRequired),
        at
    ));
    assert!(!session::renew_ahead(
        &left(60, session::State::OwnershipRequired),
        at
    ));
    // A transient failure kept its expiry: re-inspected on the periodic check while the
    // token is inside the renewal window, so it can recover. With no expiry read the status
    // came from a keychain/lock failure, not the network: never due, or the periodic check
    // would re-read (and re-prompt to unlock) the keychain every `RENEW_CHECK_EVERY`.
    assert!(session::renew_ahead(
        &left(5 * 3600, session::State::Retry),
        at
    ));
    assert!(!session::renew_ahead(
        &session::Status {
            state: session::State::Retry,
            expires_at: None,
            message: String::new(),
        },
        at
    ));
    assert!(!session::renew_ahead(
        &left(7 * 3600, session::State::Retry),
        at
    ));
}

/// A listener that answers its one connection with `reply`, stops writing and waits for the
/// launcher to hang up; then it and its thread end. Its port.
fn answering(reply: &'static [u8]) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(reply);
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let _ = stream.read_to_end(&mut Vec::new());
        }
    });
    port
}

/// A listener that answers a TLS handshake with plain HTTP, as a broken proxy or a captive portal
/// would. Its port.
fn not_tls() -> u16 {
    answering(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
}

/// A loopback port nothing listens on. Holding one instead doesn't work everywhere: macOS drops connections
/// to a socket that is only bound, and Linux can give a held connection's port to another peer.
fn refused_port() -> u16 {
    1
}

/// What a secret looks like in the log: as text, or as the decimal bytes ureq prints a cut-off
/// header line in.
fn leaks(text: &str) -> bool {
    text.contains("SECRET") || text.contains("83, 69, 67, 82, 69, 84")
}

#[test]
fn a_failed_handshake_says_the_secure_connection_failed() {
    let url = format!("https://127.0.0.1:{}/xsts?code=SECRET", not_tls());
    assert_eq!(
        send(
            request_to("POST", &url),
            Some(Body::Json(json!({"token": "SECRET"}))),
            "Xbox Live"
        )
        .unwrap_err(),
        "Could not reach Xbox Live: the secure connection failed. Check your internet connection."
    );
}

#[test]
fn the_card_and_the_log_never_have_the_url() {
    let refused = refused_port();
    let urls = [
        format!("https://127.0.0.1:{}/xsts?code=SECRET", not_tls()),
        format!("http://127.0.0.1:{refused}/ms/token?code=SECRET"),
    ];
    for url in urls {
        let Err(ureq::Error::Transport(e)) = request_to("GET", &url).inner.call() else {
            panic!("{url} answered");
        };
        let (shown, logged) = transport_failure("Xbox Live", &e);
        for text in [&shown, &logged] {
            assert!(
                !text.contains("SECRET")
                    && !text.contains("code=")
                    && !text.contains("/ms")
                    && !text.contains("/xsts")
            );
            assert!(!text.contains("127.0.0.1"), "{text}");
        }
        assert!(
            logged.starts_with("could not reach Xbox Live: "),
            "{logged}"
        );
        assert!(
            logged.len() > "could not reach Xbox Live: ".len() + 10,
            "{logged}"
        );
    }
}

#[test]
fn each_transport_failure_has_its_clause() {
    use std::io::{Error as IoError, ErrorKind as Io};
    use ureq::rustls::{CertificateError as Cert, Error as Tls};
    use ureq::ErrorKind as K;
    let tls = |e: Tls| IoError::new(Io::InvalidData, e);
    let cases = [
        (
            K::Dns,
            Some("resolve dns name 'x:443'"),
            Some(IoError::other("no such host")),
            Some("the server's address could not be found (DNS)"),
        ),
        (
            K::ConnectionFailed,
            Some("Connect error"),
            Some(Io::ConnectionRefused.into()),
            Some("the connection was refused"),
        ),
        (
            K::ConnectionFailed,
            Some("Connect error"),
            Some(Io::ConnectionReset.into()),
            Some("the connection was reset"),
        ),
        (
            K::Io,
            None,
            Some(Io::ConnectionAborted.into()),
            Some("the connection closed unexpectedly"),
        ),
        (
            K::ConnectionFailed,
            Some("Connect error"),
            Some(Io::TimedOut.into()),
            Some("the connection timed out"),
        ),
        (
            K::Io,
            None,
            Some(Io::WouldBlock.into()),
            Some("the connection timed out"),
        ),
        (
            K::ConnectionFailed,
            Some("Connect error"),
            Some(IoError::other("unreachable")),
            Some("the connection failed"),
        ),
        (
            K::ConnectionFailed,
            Some("tls connection init failed"),
            Some(Io::UnexpectedEof.into()),
            Some("the secure connection was cut off"),
        ),
        (
            K::ConnectionFailed,
            Some("tls connection init failed"),
            Some(tls(Tls::InvalidCertificate(Cert::UnknownIssuer))),
            Some("the secure connection was refused (certificate not trusted)"),
        ),
        (
            K::ConnectionFailed,
            Some("tls connection init failed"),
            Some(tls(Tls::InvalidCertificate(Cert::Expired))),
            Some("the secure connection was refused (certificate out of date; check your clock)"),
        ),
        (
            K::ConnectionFailed,
            Some("tls connection init failed"),
            Some(tls(Tls::DecryptError)),
            Some("the secure connection failed"),
        ),
        (
            K::ProxyConnect,
            None,
            None,
            Some("the proxy could not connect"),
        ),
        (
            K::ProxyUnauthorized,
            None,
            None,
            Some("the proxy requires authentication or rejected its credentials"),
        ),
        (
            K::InvalidProxyUrl,
            None,
            None,
            Some("the proxy setting is not valid"),
        ),
        (K::Io, None, Some(IoError::other("broken")), None),
        (K::BadStatus, Some("Status line not ASCII"), None, None),
        (K::TooManyRedirects, None, None, None),
    ];
    for (kind, message, io, clause) in cases {
        let mut causes: Vec<&(dyn std::error::Error + 'static)> = Vec::new();
        if let Some(io) = &io {
            causes.push(io);
            if let Some(inner) = io.get_ref() {
                causes.push(inner);
            }
        }
        assert_eq!(
            reason(kind, message, &causes),
            clause,
            "{kind:?} {message:?} {io:?}"
        );
    }
}

#[test]
fn an_untrusted_certificate_reaches_the_card_through_the_io_error() {
    let io = std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        ureq::rustls::Error::InvalidCertificate(ureq::rustls::CertificateError::UnknownIssuer),
    );
    let ureq::Error::Transport(e) = ureq::Error::from(io) else {
        unreachable!()
    };
    let (shown, logged) = transport_failure("Xbox Live", &e);
    assert_eq!(
        shown,
        "Could not reach Xbox Live: the secure connection was refused (certificate not trusted). Check your internet connection."
    );
    assert_eq!(
        logged,
        "could not reach Xbox Live: Io; io=InvalidData; tls=UnknownIssuer"
    );
}

/// The transport error a request to `url` through `agent` ends in.
fn transport_error(agent: &ureq::Agent, url: &str) -> ureq::Transport {
    match agent.post(url).call() {
        Err(ureq::Error::Transport(e)) => e,
        other => panic!("{url}: {other:?}"),
    }
}

#[test]
fn a_cut_off_header_never_reaches_the_log() {
    // A response that ends inside a header line: ureq quotes the line's bytes in its error.
    let port = answering(b"HTTP/1.1 302 Found\r\nLocation: https://example.com/?code=SECRET");
    let e = transport_error(
        &builder().build(),
        &format!("http://127.0.0.1:{port}/ms/token"),
    );
    let (shown, logged) = transport_failure("Microsoft", &e);
    assert!(!leaks(&shown) && !leaks(&logged), "{shown} / {logged}");
    assert_eq!(logged, "could not reach Microsoft: Io; io=InvalidInput");
}

#[test]
fn a_certificate_for_another_name_never_reaches_the_log() {
    use ureq::rustls::pki_types::ServerName;
    // webpki lists the certificate's names, URI names too, and rustls prints them.
    let mismatch = ureq::rustls::Error::InvalidCertificate(
        ureq::rustls::CertificateError::NotValidForNameContext {
            expected: ServerName::try_from("xsts.auth.xboxlive.com").unwrap(),
            presented: vec!["https://example.com/?code=SECRET".into()],
        },
    );
    let io = std::io::Error::new(std::io::ErrorKind::InvalidData, mismatch);
    let ureq::Error::Transport(e) = ureq::Error::from(io) else {
        unreachable!()
    };
    let (shown, logged) = transport_failure("XSTS", &e);
    assert!(!leaks(&shown) && !leaks(&logged), "{shown} / {logged}");
    assert_eq!(
        logged,
        "could not reach XSTS: Io; io=InvalidData; tls=NotValidForName"
    );
}

#[test]
fn a_proxy_setting_s_query_never_reaches_the_log() {
    // ureq keeps a port-less proxy address's query in its host, and quotes it when DNS fails.
    let agent = builder()
        .proxy(ureq::Proxy::new("http://proxy.invalid?code=SECRET").unwrap())
        .resolver(|_: &str| -> std::io::Result<Vec<std::net::SocketAddr>> {
            Err(std::io::ErrorKind::NotFound.into())
        })
        .build();
    let e = transport_error(&agent, "http://example.com/xsts");
    let (shown, logged) = transport_failure("XSTS", &e);
    assert!(!leaks(&shown) && !leaks(&logged), "{shown} / {logged}");
    assert_eq!(
        shown,
        "Could not reach XSTS: the server's address could not be found (DNS). Check your internet connection."
    );
    assert_eq!(logged, "could not reach XSTS: Dns; io=NotFound");
}

#[test]
fn a_closed_stderr_still_gives_the_card() {
    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
    let refused = refused_port();
    let url = format!("http://127.0.0.1:{refused}/ms/token");
    assert_eq!(
        send_logging_to(&mut Closed, request_to("POST", &url), None, "Microsoft").unwrap_err(),
        "Could not reach Microsoft: the connection was refused. Check your internet connection."
    );
}

#[test]
fn an_unknown_oauth_code_is_never_shown() {
    let unknown = json!({"error": "SECRET_code", "error_description": "SECRET"});
    assert_eq!(oauth_error(&unknown), "Microsoft sign-in failed.");
    // The known codes keep their own messages.
    assert_eq!(
        oauth_error(&json!({"error": "expired_token"})),
        "The sign-in code expired. Start again."
    );
}

#[test]
fn a_service_host_on_this_computer_points_at_the_hosts_file() {
    // `localhost` resolves to this computer only, as a service host the hosts file sends here.
    // The system's answer, its IPv4 addresses only: the port is held on 127.0.0.1, and on `::1`
    // another program may listen on the same number.
    let url = format!("http://localhost:{}/ms/token", refused_port());
    let ipv4 = |netloc: &str| -> std::io::Result<Vec<SocketAddr>> {
        let addrs = ureq::Resolver::resolve(&System, netloc)?;
        Ok(addrs.into_iter().filter(SocketAddr::is_ipv4).collect())
    };
    let file = if cfg!(windows) {
        r"C:\Windows\System32\drivers\etc\hosts"
    } else {
        "/etc/hosts"
    };
    assert_eq!(
        send(request_through(ipv4, None, "POST", &url), None, "Microsoft").unwrap_err(),
        format!(
            "Could not reach Microsoft: localhost resolves to this computer. Check the hosts file \
             ({file}) and any DNS blocker or VPN."
        )
    );
}

/// A resolver that answers every name with `addr` and counts how often it is asked.
fn counting(addr: SocketAddr) -> (impl ureq::Resolver, Arc<std::sync::atomic::AtomicUsize>) {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let resolver = move |_: &str| -> std::io::Result<Vec<SocketAddr>> {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(vec![addr])
    };
    (resolver, calls)
}

#[test]
fn the_hint_comes_from_the_addresses_the_request_tried() {
    let here = SocketAddr::from(([127, 0, 0, 1], refused_port()));
    let (resolver, calls) = counting(here);
    let request = request_through(resolver, None, "POST", "http://xsts.test/xsts/authorize");
    assert_eq!(
        send(request, None, "XSTS").unwrap_err(),
        format!(
            "Could not reach XSTS: xsts.test resolves to this computer. Check the hosts file \
             ({}) and any DNS blocker or VPN.",
            if cfg!(windows) {
                r"C:\Windows\System32\drivers\etc\hosts"
            } else {
                "/etc/hosts"
            }
        )
    );
    // The request's own lookup, and none after the failure.
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn a_request_through_a_proxy_gets_no_hosts_file_hint() {
    // The proxy is refused; its address is loopback, but the service's name was never looked up.
    let port = refused_port();
    let (resolver, _) = counting(SocketAddr::from(([127, 0, 0, 1], port)));
    let proxy = ureq::Proxy::new(format!("http://127.0.0.1:{port}")).unwrap();
    let request = request_through(
        resolver,
        Some(proxy),
        "POST",
        "http://xsts.test/xsts/authorize",
    );
    assert_eq!(
        send(request, None, "XSTS").unwrap_err(),
        "Could not reach XSTS: the connection was refused. Check your internet connection."
    );
}

#[test]
fn only_a_host_name_resolving_here_alone_blames_the_hosts_file() {
    let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    for here in [
        ["127.0.0.1"],
        ["127.5.6.7"],
        ["::1"],
        ["0.0.0.0"],
        ["::"],
        ["::ffff:127.0.0.1"],
        ["::ffff:0.0.0.0"],
    ] {
        assert!(points_here(&here.map(ip)), "{here:?}");
    }
    assert!(points_here(&[ip("127.0.0.1"), ip("::1")]));
    // A routable address keeps the usual wording, even next to a loopback one.
    assert!(!points_here(&[ip("20.190.160.1")]));
    assert!(!points_here(&[ip("127.0.0.1"), ip("20.190.160.1")]));
    assert!(!points_here(&[]));
    // An address is used as it is: the hosts file isn't involved.
    let refused = format!("http://127.0.0.1:{}/ms/token", refused_port());
    assert_eq!(
        send(request_to("POST", &refused), None, "Microsoft").unwrap_err(),
        "Could not reach Microsoft: the connection was refused. Check your internet connection."
    );
}

/// A request to `first.test`, whose server redirects to `other.test`; `other` is what the
/// resolver does with that name.
fn redirected(
    other: impl Fn() -> std::io::Result<Vec<SocketAddr>> + Send + Sync + 'static,
) -> Request {
    let server = SocketAddr::from((
        [127, 0, 0, 1],
        answering(
            b"HTTP/1.1 302 Found\r\nLocation: http://other.test/x\r\nContent-Length: 0\r\n\r\n",
        ),
    ));
    let resolver = move |netloc: &str| -> std::io::Result<Vec<SocketAddr>> {
        if netloc.starts_with("first.test:") {
            Ok(vec![server])
        } else {
            other()
        }
    };
    request_through(resolver, None, "GET", "http://first.test/start")
}

#[test]
fn a_redirect_to_a_local_host_gives_no_hint_for_the_first() {
    let refused = SocketAddr::from(([127, 0, 0, 1], refused_port()));
    assert_eq!(
        send(redirected(move || Ok(vec![refused])), None, "XSTS").unwrap_err(),
        "Could not reach XSTS: the connection was refused. Check your internet connection."
    );
}

#[test]
fn a_redirect_that_fails_its_lookup_leaves_no_earlier_one() {
    let missing = || Err(std::io::ErrorKind::NotFound.into());
    assert_eq!(
        send(redirected(missing), None, "XSTS").unwrap_err(),
        "Could not reach XSTS: the server's address could not be found (DNS). Check your internet \
         connection."
    );
}

#[test]
fn unexpired_token_returning_401_is_refreshed_and_retried() {
    let (m, ep) = mock(|m| {
        m.owns_game = true;
        m.reject_token = Some("Bearer stale-token".into());
    });
    let account = notch();
    let secrets = Secrets {
        refresh_token: "ms-refresh-1".into(),
        sign_in_required: false,
        minecraft_token: "stale-token".into(),
        minecraft_expires_at: now() + 86_400,
        xuid: Some("xuid-1".into()),
        owns: true,
        owns_checked_at: 0,
    };
    let Check::Owns(got, renewed) =
        check_with(&ep, Some("test-client"), &account, secrets, false, &|_| {})
    else {
        panic!("expected Check::Owns after 401 refresh");
    };
    assert_eq!(got.uuid, UUID);
    assert_eq!(renewed.minecraft_token, "mc-token");
    let log = &m.lock().unwrap().log;
    assert!(log.iter().any(|(_, p, _)| p == "/ms/token"));
    assert_eq!(
        log.iter()
            .filter(|(_, p, _)| p == "/mc/entitlements/mcstore")
            .count(),
        2
    );
}

mod mac_file {
    use super::*;
    use session::State;

    #[test]
    fn sign_in_and_renewal_survive_a_new_build_without_keychain() {
        let path = secrets_file("mac-update");
        let store = FileStore::new(path.clone());
        let token = crate::tailscale::TOKEN_KEY;
        assert_eq!(store.get(token), Ok(None));
        let mut accounts = Accounts::default();
        accounts
            .add(&store, notch(), &secrets("first", true))
            .unwrap();
        store.set(token, "api-token").unwrap();
        let next = FileStore::new(path.clone());
        assert_eq!(session::status(&next, UUID).state, State::Ready);
        assert_eq!(next.get(token).unwrap().as_deref(), Some("api-token"));
        let (_, ep) = mock(|_| {});
        assert_eq!(
            session::refresh_with(&ep, Some("test-client"), &next, &notch(), &nowhere()).state,
            State::Ready
        );
        assert_eq!(
            secrets_in(&store, UUID).unwrap().minecraft_token,
            "mc-token"
        );
        next.delete(token).unwrap();
        accounts.remove(&next, UUID).unwrap();
        assert_eq!(store.get(UUID), Ok(None));
        assert_eq!(store.get(token), Ok(None));
        remove_secrets_dir(&path);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn listed_account_without_a_file_entry_needs_its_own_sign_in() {
        let path = secrets_file("mac-missing");
        let store = FileStore::new(path.clone());
        let mut accounts = signed_in(&MemoryStore::default(), &secrets("old", true));
        let status = &session::statuses(&store, &[UUID.into()])[0];
        assert_eq!(status.state, State::SignInRequired);
        assert_eq!(
            status.message,
            "Sign in again because the launcher now saves sign-ins differently on Mac."
        );
        assert!(!accounts.has_owner(&store));
        let ep = offline();
        assert_eq!(
            launch_for_game(&ep, None, &store, &mut accounts, false)
                .unwrap_err()
                .to_string(),
            status.message
        );
        let other = plain_account("other", "Alex");
        accounts
            .add(&store, other, &secrets("other", true))
            .unwrap();
        accounts
            .play_as(&store, Player::Microsoft(UUID.into()))
            .unwrap();
        assert!(accounts.has_owner(&store));
        assert_eq!(
            launch_as(
                &ep,
                None,
                &store,
                &mut accounts,
                &Player::Microsoft(UUID.into())
            )
            .unwrap_err(),
            status.message
        );
        assert_eq!(
            java_player_with(&ep, None, &store, &mut accounts).unwrap_err(),
            status.message
        );
        accounts
            .add(
                &store,
                notch(),
                &Secrets {
                    owns_checked_at: now(),
                    ..secrets("new", true)
                },
            )
            .unwrap();
        let next = FileStore::new(path.clone());
        assert_eq!(accounts.accounts.len(), 2);
        assert_eq!(session::status(&next, UUID).state, State::Ready);
        let session = launch_for_game(&ep, None, &next, &mut accounts, false)
            .unwrap()
            .session
            .unwrap();
        assert_eq!(session.0.uuid, UUID);
        assert_eq!(session.1.minecraft_token, "new");
        remove_secrets_dir(&path);
    }
}
