//! Game reports through the HTTP interface, with a fake GitHub for issue filing.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use horizon_telemetry_server::github::{Filer, Issue};
use horizon_telemetry_server::store::Store;
use horizon_telemetry_server::{App, Config, router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const DAY: u32 = 20_741;

/// The issues the fake GitHub opened, and whether it is up.
#[derive(Default)]
struct GitHub {
    opened: Mutex<Vec<Issue>>,
    down: Mutex<bool>,
}

struct Server {
    app: Arc<App>,
    github: Arc<GitHub>,
    day: Arc<AtomicU32>,
}

fn server(config: Config) -> Server {
    server_with_store(config, Store::open(":memory:").unwrap())
}

fn server_with_store(config: Config, store: Store) -> Server {
    let github = Arc::new(GitHub::default());
    let fake = github.clone();
    let filer: Arc<Filer> = Arc::new(move |issue: &Issue| {
        if *fake.down.lock().unwrap() {
            return Err("GitHub answered 502".into());
        }
        let mut opened = fake.opened.lock().unwrap();
        opened.push(Issue {
            title: issue.title.clone(),
            body: issue.body.clone(),
            labels: issue.labels.clone(),
        });
        Ok(format!(
            "https://github.com/horizon-rust/horizon/issues/{}",
            1000 + opened.len()
        ))
    });
    let day = Arc::new(AtomicU32::new(DAY));
    let clock = day.clone();
    let app = App::with_filer(
        store,
        config,
        Box::new(move || clock.load(Ordering::SeqCst)),
        Some(filer),
    );
    Server { app, github, day }
}

fn config() -> Config {
    Config {
        hub_posts_per_hour: 1000.0,
        ..Config::default()
    }
}

impl Server {
    async fn send(&self, req: Request<Body>) -> (StatusCode, Value) {
        let res = router(self.app.clone()).oneshot(req).await.unwrap();
        let code = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (code, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn post(&self, body: Value) -> (StatusCode, Value) {
        self.send(
            Request::post("/v1/report")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    /// As `post`, counted under `ip` (the `client_ip_header` a trusted proxy sets).
    async fn post_from(&self, body: Value, ip: &str) -> (StatusCode, Value) {
        self.send(
            Request::post("/v1/report")
                .header("content-type", "application/json")
                .header("cf-connecting-ip", ip)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }
}

fn report(title: &str) -> Value {
    json!({
        "category": "bug",
        "area": "rendering",
        "title": title,
        "happened": "The water is black",
        "expected": "Blue water, as in vanilla",
        "version": "v0.2.57",
        "system": [["OS", "Windows 11"], ["GPU", "RX 6600"]],
        "name": "steve_",
    })
}

#[tokio::test]
async fn a_report_becomes_an_issue_in_the_bug_template() {
    let server = server(config());
    let (code, body) = server.post(report("Water is black\non AMD")).await;
    assert_eq!(code, StatusCode::CREATED);
    assert_eq!(
        body["issue"],
        "https://github.com/horizon-rust/horizon/issues/1001"
    );
    let issue = server.github.opened.lock().unwrap().remove(0);
    assert_eq!(issue.title, "Water is black on AMD");
    assert_eq!(issue.labels, ["from-game", "bug", "rendering"]);
    for line in [
        "> **What happened:** The water is black",
        "> **What I expected:** Blue water, as in vanilla",
        "**Version:** v0.2.57",
        "| OS | Windows 11 |",
        "| GPU | RX 6600 |",
        "Reported from the game by **steve**",
    ] {
        assert!(issue.body.contains(line), "{line}\n---\n{}", issue.body);
    }
    // The same report again (a double click) answers the same issue and opens nothing.
    let (code, again) = server.post(report("Water is black\non AMD")).await;
    assert_eq!(
        (code, &again["issue"]),
        (StatusCode::CREATED, &body["issue"])
    );
    assert!(server.github.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn performance_reports_keep_the_measurement_and_neutralise_player_links() {
    let server = server(config());
    let body = json!({
        "category": "performance",
        "title": "[t](https://evil.example)",
        "happened": "![x](https://evil.example/p.png) join play.example.org:25565",
        "version": "v0.2.57",
        "measurement": "Median frame time 24 ms",
        "system": [["GPU", "RX 6600"]],
    });
    assert_eq!(server.post(body).await.0, StatusCode::CREATED);
    let issue = server.github.opened.lock().unwrap().remove(0);
    assert_eq!(issue.labels, ["from-game", "perf"]);
    assert!(issue.body.contains("Median frame time 24 ms"));
    assert!(!issue.body.contains("]("), "{}", issue.body);
    assert!(!issue.title.contains("]("), "{}", issue.title);
    assert!(issue.body.contains("play.example.org:25565"));
}

#[tokio::test]
async fn game_reports_allow_a_long_log_within_the_request_limit() {
    let server = server(config());
    let mut body = report("Crash when opening a chest");
    body["log"] = json!("x".repeat(40_000));
    assert_eq!(server.post(body.clone()).await.0, StatusCode::CREATED);
    body["log"] = json!("😀".repeat(40_000));
    assert_eq!(
        server.post(body).await,
        (StatusCode::BAD_REQUEST, json!({"error": "too large"}))
    );
}

#[tokio::test]
async fn bug_reports_need_the_required_fields_and_skip_bots() {
    let server = server(config());
    for empty in ["category", "title", "happened", "version", "system"] {
        let mut body = report("Water is black\non AMD");
        body[empty] = if empty == "system" {
            json!([])
        } else {
            json!("   ")
        };
        let (code, answer) = server.post(body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{empty}");
        assert!(answer["error"].as_str().unwrap().starts_with(empty));
    }
    let mut bot = report("Cheap watches");
    bot["website"] = json!("https://spam.example");
    assert_eq!(
        server.post(bot).await,
        (StatusCode::ACCEPTED, json!({ "id": 0 }))
    );
    assert!(server.github.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_report_github_refused_is_opened_by_the_upkeep() {
    let server = server(config());
    *server.github.down.lock().unwrap() = true;
    let (code, body) = server.post(report("Crash when opening a chest")).await;
    assert_eq!((code, &body["issue"]), (StatusCode::ACCEPTED, &Value::Null));
    server.app.file_pending();
    assert_eq!(server.github.opened.lock().unwrap().len(), 0);
    *server.github.down.lock().unwrap() = false;
    server.app.file_pending();
    assert_eq!(server.github.opened.lock().unwrap().len(), 1);
    server.app.file_pending();
    assert_eq!(server.github.opened.lock().unwrap().len(), 1, "opened once");
}

#[tokio::test]
async fn reports_are_closed_without_a_github_token() {
    let app = App::with_clock(
        Store::open(":memory:").unwrap(),
        Config::default(),
        Box::new(|| DAY),
    );
    let res = router(app)
        .oneshot(
            Request::post("/v1/report")
                .header("content-type", "application/json")
                .body(Body::from(report("Water is black").to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn reports_are_rate_limited_per_address_and_capped_per_day() {
    let server = server(Config {
        hub_posts_per_hour: 20.0,
        game_reports_per_day: 3,
        ..config()
    });
    // A burst of a tenth of the hourly rate: two, then refused.
    let bug = |n: u32| report(&format!("Bug number {n}"));
    assert_eq!(server.post(bug(1)).await.0, StatusCode::CREATED);
    assert_eq!(server.post(bug(2)).await.0, StatusCode::CREATED);
    assert_eq!(server.post(bug(3)).await.0, StatusCode::TOO_MANY_REQUESTS);

    let busy = self::server(Config {
        game_reports_per_day: 3,
        ..config()
    });
    for n in 0..3 {
        assert_eq!(busy.post(bug(n)).await.0, StatusCode::CREATED);
    }
    assert_eq!(
        busy.post(bug(9)).await,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "too many today: please try again tomorrow" })
        )
    );
    busy.day.store(DAY + 1, Ordering::SeqCst);
    assert_eq!(busy.post(bug(9)).await.0, StatusCode::CREATED, "a new day");
}

#[tokio::test]
async fn queue_errors_ask_for_a_retry_and_spend_no_address_quota() {
    // A second connection can break and repair the queue without restarting the app.
    let path = "file:hub_queue_errors?mode=memory&cache=shared";
    let server = server_with_store(
        Config {
            reports_per_address_per_day: 1,
            ..config()
        },
        Store::open(path).unwrap(),
    );
    let db = rusqlite::Connection::open(path).unwrap();
    let bug = report("Crash when opening a chest");
    // Break the daily count, the duplicate lookup alone, then the write.
    for sql in [
        "ALTER TABLE hub_queue RENAME TO unavailable",
        "ALTER TABLE unavailable RENAME TO hub_queue;
         ALTER TABLE hub_queue RENAME COLUMN issue TO missing",
        "ALTER TABLE hub_queue RENAME COLUMN missing TO issue;
         CREATE TRIGGER reject BEFORE INSERT ON hub_queue
         BEGIN SELECT RAISE(ABORT, 'queue unavailable'); END",
    ] {
        db.execute_batch(sql).unwrap();
        assert_eq!(
            server.post(bug.clone()).await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "try again later" })
            )
        );
    }
    db.execute_batch("DROP TRIGGER reject").unwrap();
    assert_eq!(server.post(bug).await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn a_failed_claim_does_not_reject_committed_reports_or_block_later_rows() {
    let path = "file:hub_claim_errors?mode=memory&cache=shared";
    let server = server_with_store(config(), Store::open(path).unwrap());
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_claim BEFORE UPDATE ON hub_queue
         WHEN NEW.state = 'filing' AND OLD.id = 1
         BEGIN SELECT RAISE(ABORT, 'claim unavailable'); END",
    )
    .unwrap();
    *server.github.down.lock().unwrap() = true;
    for title in ["Crash when opening a chest", "Crash when breaking a block"] {
        let (status, _) = server.post(report(title)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    *server.github.down.lock().unwrap() = false;
    server.app.file_pending();
    let opened = server.github.opened.lock().unwrap();
    assert_eq!(opened.len(), 1);
    assert!(opened[0].title.contains("breaking a block"));
}

/// One address can't use up the day's reports for everyone: past its own 3 it is refused while
/// the day still has room, another address still gets through, and the next day it may send
/// again. Sending the same report twice (a double click, a retry) is answered with the first
/// one's entry and spends none of the sender's count, even at the cap.
#[tokio::test]
async fn one_address_cannot_use_up_the_days_reports() {
    let server = server(Config {
        reports_per_address_per_day: 3,
        trust_proxy: true,
        client_ip_header: Some("cf-connecting-ip".into()),
        ..config()
    });
    let bug = |n: u32| report(&format!("Bug number {n}"));
    let first = "203.0.113.1";
    let (code, body) = server.post_from(bug(0), first).await;
    assert_eq!(code, StatusCode::CREATED);
    let id = body["id"].clone();
    let (code, again) = server.post_from(bug(0), first).await;
    assert_eq!(code, StatusCode::CREATED, "a resubmission");
    assert_eq!(again["id"], id, "the first report's entry, not a new one");
    for n in 1..3 {
        assert_eq!(server.post_from(bug(n), first).await.0, StatusCode::CREATED);
    }
    assert_eq!(
        server.post_from(bug(3), first).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let (code, again) = server.post_from(bug(0), first).await;
    assert_eq!(
        code,
        StatusCode::CREATED,
        "a duplicate at the cap still answers"
    );
    assert_eq!(again["id"], id);
    assert_eq!(
        server.post_from(bug(3), "203.0.113.2").await.0,
        StatusCode::CREATED,
        "another address, while the day has room"
    );
    assert_eq!(server.github.opened.lock().unwrap().len(), 4);
    server.day.store(DAY + 1, Ordering::SeqCst);
    assert_eq!(
        server.post_from(bug(4), first).await.0,
        StatusCode::CREATED,
        "a new day"
    );
}

#[tokio::test]
async fn old_entries_go_and_reports_never_opened_are_given_up() {
    let server = server(config());
    *server.github.down.lock().unwrap() = true;
    let (_, body) = server.post(report("Crash when opening a chest")).await;
    assert!(body["id"].as_i64().unwrap() > 0);
    server.day.store(DAY + 8, Ordering::SeqCst);
    server.app.maintain().unwrap();
    *server.github.down.lock().unwrap() = false;
    server.app.file_pending();
    assert!(
        server.github.opened.lock().unwrap().is_empty(),
        "past a week a report is given up"
    );
}

#[tokio::test]
async fn entries_past_the_keep_days_are_removed() {
    let path = "file:report_retention?mode=memory&cache=shared";
    let server = server_with_store(
        Config {
            hub_keep_days: 2,
            ..config()
        },
        Store::open(path).unwrap(),
    );
    let bug = report("Crash when opening a chest");
    let (code, first) = server.post(bug.clone()).await;
    assert_eq!(code, StatusCode::CREATED);
    server.day.store(DAY + 1, Ordering::SeqCst);
    assert_eq!(server.post(bug.clone()).await.1["id"], first["id"]);
    server.day.store(DAY + 2, Ordering::SeqCst);
    let (code, next) = server.post(bug).await;
    assert_eq!(code, StatusCode::CREATED);
    assert_ne!(next["id"], first["id"]);

    server.day.store(DAY + 3, Ordering::SeqCst);
    server.app.maintain().unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    let (count, day): (u32, u32) = db
        .query_row("SELECT count(*), min(day) FROM hub_queue", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!((count, day), (1, DAY + 2));
}

#[test]
fn reopening_an_old_database_only_retries_game_reports() {
    let path = "file:legacy_reports?mode=memory&cache=shared";
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE hub_votes (item TEXT NOT NULL, voter TEXT NOT NULL, PRIMARY KEY (item, voter)) WITHOUT ROWID;
         INSERT INTO hub_votes VALUES ('item', 'voter');
         CREATE TABLE hub_queue (
             id INTEGER PRIMARY KEY, kind TEXT NOT NULL, day INTEGER NOT NULL, created TEXT NOT NULL,
             state TEXT NOT NULL DEFAULT 'new', issue TEXT NOT NULL DEFAULT '', body TEXT NOT NULL
         );",
    ).unwrap();
    db.execute(
        "INSERT INTO hub_queue (kind, day, created, state, body) VALUES
         ('report', ?1, '', 'new', '{}'), ('game', ?1, '', 'filing', ?2)",
        rusqlite::params![DAY, report("Crash when opening a chest").to_string()],
    )
    .unwrap();

    let server = server_with_store(config(), Store::open(path).unwrap());
    server.app.file_pending();
    let opened = server.github.opened.lock().unwrap();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].title, "Crash when opening a chest");
    assert_eq!(opened[0].labels, ["from-game", "bug", "rendering"]);
    let retained: (i64, i64) = db.query_row(
        "SELECT (SELECT count(*) FROM hub_votes), (SELECT count(*) FROM hub_queue WHERE kind = 'report')",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(retained, (1, 1));
}

#[test]
fn cancelling_the_http_waiter_does_not_abandon_the_claim() {
    use std::sync::mpsc;
    use std::time::Duration;
    use tokio::runtime::Builder;

    for refused in [false, true] {
        let (started, ready) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let gate = Mutex::new(gate);
        let attempts = Arc::new(AtomicU32::new(0));
        let counted = attempts.clone();
        let filer: Arc<Filer> = Arc::new(move |_| {
            let attempt = counted.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt == 1 {
                started.send(()).unwrap();
                gate.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                if refused {
                    return Err("GitHub answered 502".into());
                }
            }
            Ok(format!(
                "https://github.com/horizon-rust/horizon/issues/{attempt}"
            ))
        });
        let server = Arc::new(Server {
            app: App::with_filer(
                Store::open(":memory:").unwrap(),
                config(),
                Box::new(|| DAY),
                Some(filer),
            ),
            github: Arc::default(),
            day: Arc::new(AtomicU32::new(DAY)),
        });
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        let bug = || report("Crash when opening a chest");
        let client = server.clone();
        let waiter = runtime.spawn(async move { client.post(bug()).await });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let (code, pending) = runtime.block_on(server.post(bug()));
        assert_eq!(code, StatusCode::ACCEPTED);
        waiter.abort();
        assert!(runtime.block_on(waiter).unwrap_err().is_cancelled());
        release.send(()).unwrap();
        // Runtime shutdown joins detached blocking work before we try upkeep.
        drop(runtime);

        server.app.file_pending();
        let expected = if refused { 2 } else { 1 };
        assert_eq!(attempts.load(Ordering::SeqCst), expected);
        let runtime = Builder::new_current_thread().build().unwrap();
        let (code, again) = runtime.block_on(server.post(bug()));
        assert_eq!(code, StatusCode::CREATED);
        assert_eq!(again["id"], pending["id"]);
        assert_eq!(
            again["issue"],
            format!("https://github.com/horizon-rust/horizon/issues/{expected}")
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_report_sent_twice_while_github_is_slow_opens_one_issue() {
    use std::sync::mpsc;
    // GitHub takes its time: the filer says it started, then waits to be let go.
    let (started, has_started) = mpsc::channel::<()>();
    let (let_go, wait) = mpsc::channel::<()>();
    let (started, wait) = (Mutex::new(started), Mutex::new(wait));
    let calls = Arc::new(AtomicU32::new(0));
    let counted = calls.clone();
    let filer: Arc<Filer> = Arc::new(move |_: &Issue| {
        let n = counted.fetch_add(1, Ordering::SeqCst) + 1;
        started.lock().unwrap().send(()).unwrap();
        wait.lock().unwrap().recv().unwrap();
        Ok(format!(
            "https://github.com/horizon-rust/horizon/issues/{}",
            1000 + n
        ))
    });
    let app = App::with_filer(
        Store::open(":memory:").unwrap(),
        config(),
        Box::new(|| DAY),
        Some(filer),
    );
    let server = Server {
        app: app.clone(),
        github: Arc::default(),
        day: Arc::new(AtomicU32::new(DAY)),
    };
    let body = report("Crash when opening a chest");
    let first = {
        let app = app.clone();
        let body = body.clone();
        tokio::spawn(async move {
            Server {
                app,
                github: Arc::default(),
                day: Arc::new(AtomicU32::new(DAY)),
            }
            .post(body)
            .await
        })
    };
    tokio::task::spawn_blocking(move || has_started.recv().unwrap())
        .await
        .unwrap();
    // The same report again while the first waits on GitHub, and the upkeep's round: neither files.
    let (code, second) = server.post(body).await;
    assert_eq!(
        (code, &second["issue"]),
        (StatusCode::ACCEPTED, &Value::Null)
    );
    let upkeep = app.clone();
    tokio::task::spawn_blocking(move || upkeep.file_pending())
        .await
        .unwrap();
    let_go.send(()).unwrap();
    let (code, first) = first.await.unwrap();
    assert_eq!(code, StatusCode::CREATED);
    assert_eq!(second["id"], first["id"]);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one issue for one report");
    // Once opened, the report sent again answers with that issue.
    let (code, again) = server.post(report("Crash when opening a chest")).await;
    assert_eq!(
        (code, &again["issue"]),
        (StatusCode::CREATED, &first["issue"])
    );
}
