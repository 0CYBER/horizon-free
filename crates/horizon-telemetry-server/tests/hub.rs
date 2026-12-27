//! The hub's intake through its HTTP interface: votes and bug reports (opened as issues by a fake GitHub).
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
const VOTER: &str = "0b7c3c9e-3f0a-4d8e-9a39-4c1f5a6b7d21";

/// The issues the fake GitHub opened, and whether it is up.
#[derive(Default)]
struct GitHub {
    opened: Mutex<Vec<Issue>>,
    down: Mutex<bool>,
}

struct Hub {
    app: Arc<App>,
    github: Arc<GitHub>,
    day: Arc<AtomicU32>,
}

fn hub(config: Config) -> Hub {
    hub_with_store(config, Store::open(":memory:").unwrap())
}

fn hub_with_store(config: Config, store: Store) -> Hub {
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
    Hub { app, github, day }
}

fn config() -> Config {
    Config {
        hub_posts_per_hour: 1000.0,
        ..Config::default()
    }
}

impl Hub {
    async fn send(&self, req: Request<Body>) -> (StatusCode, Value) {
        let res = router(self.app.clone()).oneshot(req).await.unwrap();
        let code = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (code, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    /// As `post`, counted under `ip` (the `client_ip_header` a trusted proxy sets).
    async fn post_from(&self, path: &str, body: Value, ip: &str) -> (StatusCode, Value) {
        self.send(
            Request::post(path)
                .header("content-type", "application/json")
                .header("cf-connecting-ip", ip)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.send(Request::get(path).body(Body::empty()).unwrap())
            .await
    }
}

fn report(title: &str) -> Value {
    json!({
        "title": title,
        "did": "Opened a new world\nWalked to the sea",
        "happened": "The water is black",
        "expected": "Blue water, as in vanilla",
        "version": "v0.2.57",
        "system": "Windows 11, Ryzen 5 5600, RX 6600",
        "website": "",
    })
}

#[tokio::test]
async fn votes_count_once_per_browser_and_can_be_taken_back() {
    let hub = hub(config());
    let vote = |up: bool, voter: &str| json!({ "item": "smooth-frames", "voter": voter, "up": up });
    assert_eq!(
        hub.post("/hub/vote", vote(true, VOTER)).await,
        (
            StatusCode::OK,
            json!({ "item": "smooth-frames", "votes": 1 })
        )
    );
    assert_eq!(
        hub.post("/hub/vote", vote(true, VOTER)).await.1["votes"],
        1,
        "a second vote changes nothing"
    );
    let other = "f".repeat(32);
    assert_eq!(
        hub.post("/hub/vote", vote(true, &other)).await.1["votes"],
        2
    );
    assert_eq!(
        hub.get("/hub/votes").await,
        (StatusCode::OK, json!({ "votes": { "smooth-frames": 2 } }))
    );
    assert_eq!(
        hub.post("/hub/vote", vote(false, VOTER)).await.1["votes"],
        1
    );
    assert_eq!(
        hub.get("/hub/votes").await.1["votes"]["smooth-frames"],
        1,
        "a vote drops the cached counts"
    );
    for bad in [
        json!({ "item": "Not An Id", "voter": VOTER }),
        json!({ "item": "a", "voter": "short" }),
        json!([]),
    ] {
        assert_eq!(hub.post("/hub/vote", bad).await.0, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn a_report_becomes_an_issue_in_the_bug_template() {
    let hub = hub(config());
    let (code, body) = hub
        .post("/hub/report", report("Water is black on AMD"))
        .await;
    assert_eq!(code, StatusCode::CREATED);
    assert_eq!(
        body["issue"],
        "https://github.com/horizon-rust/horizon/issues/1001"
    );
    let issue = hub.github.opened.lock().unwrap().remove(0);
    assert_eq!(issue.title, "Water is black on AMD");
    assert_eq!(issue.labels, ["bug", "from-website"]);
    for line in [
        "> **What I did:**\n> Opened a new world\n> Walked to the sea",
        "> **What happened:**\n> The water is black",
        "> **What I expected:**\n> Blue water, as in vanilla",
        "> **Horizon version:** v0.2.57",
        "> **OS, CPU, GPU:** Windows 11, Ryzen 5 5600, RX 6600",
        "Reported on playhorizon.dev",
    ] {
        assert!(issue.body.contains(line), "{line}\n---\n{}", issue.body);
    }
    // The same report again (a double click) answers the same issue and opens nothing.
    let (code, again) = hub
        .post("/hub/report", report("Water is black on AMD"))
        .await;
    assert_eq!(
        (code, &again["issue"]),
        (StatusCode::CREATED, &body["issue"])
    );
    assert!(hub.github.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn reports_need_every_template_field_and_skip_bots() {
    let hub = hub(config());
    for empty in ["title", "did", "happened", "expected", "system"] {
        let mut body = report("Water is black on AMD");
        body[empty] = json!("   ");
        let (code, answer) = hub.post("/hub/report", body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{empty}");
        assert!(answer["error"].as_str().unwrap().starts_with(empty));
    }
    let mut bot = report("Cheap watches");
    bot["website"] = json!("https://spam.example");
    assert_eq!(
        hub.post("/hub/report", bot).await,
        (StatusCode::ACCEPTED, json!({ "id": 0 }))
    );
    assert!(hub.github.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_report_github_refused_is_opened_by_the_upkeep() {
    let hub = hub(config());
    *hub.github.down.lock().unwrap() = true;
    let (code, body) = hub
        .post("/hub/report", report("Crash when opening a chest"))
        .await;
    assert_eq!((code, &body["issue"]), (StatusCode::ACCEPTED, &Value::Null));
    hub.app.file_pending();
    assert_eq!(hub.github.opened.lock().unwrap().len(), 0);
    *hub.github.down.lock().unwrap() = false;
    hub.app.file_pending();
    assert_eq!(hub.github.opened.lock().unwrap().len(), 1);
    hub.app.file_pending();
    assert_eq!(hub.github.opened.lock().unwrap().len(), 1, "opened once");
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
            Request::post("/hub/report")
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
    let hub = hub(Config {
        hub_posts_per_hour: 20.0,
        hub_reports_per_day: 3,
        ..config()
    });
    // A burst of a tenth of the hourly rate: two, then refused.
    let bug = |n: u32| report(&format!("Bug number {n}"));
    assert_eq!(hub.post("/hub/report", bug(1)).await.0, StatusCode::CREATED);
    assert_eq!(hub.post("/hub/report", bug(2)).await.0, StatusCode::CREATED);
    assert_eq!(
        hub.post("/hub/report", bug(3)).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );

    let busy = self::hub(Config {
        hub_posts_per_hour: 1000.0,
        hub_reports_per_day: 3,
        ..config()
    });
    for n in 0..3 {
        assert_eq!(
            busy.post("/hub/report", bug(n)).await.0,
            StatusCode::CREATED
        );
    }
    assert_eq!(
        busy.post("/hub/report", bug(9)).await,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "too many today: please try again tomorrow" })
        )
    );
    busy.day.store(DAY + 1, Ordering::SeqCst);
    assert_eq!(
        busy.post("/hub/report", bug(9)).await.0,
        StatusCode::CREATED,
        "a new day"
    );
}

#[tokio::test]
async fn queue_errors_ask_for_a_retry_and_spend_no_address_quota() {
    // A second connection can break and repair the queue without restarting the app.
    let path = "file:hub_queue_errors?mode=memory&cache=shared";
    let hub = hub_with_store(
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
            hub.post("/hub/report", bug.clone()).await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": "try again later" })
            )
        );
    }
    db.execute_batch("DROP TRIGGER reject").unwrap();
    assert_eq!(hub.post("/hub/report", bug).await.0, StatusCode::CREATED);
}

#[tokio::test]
async fn a_failed_claim_does_not_reject_committed_reports_or_block_later_rows() {
    let path = "file:hub_claim_errors?mode=memory&cache=shared";
    let hub = hub_with_store(config(), Store::open(path).unwrap());
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_claim BEFORE UPDATE ON hub_queue
         WHEN NEW.state = 'filing' AND OLD.id = 1
         BEGIN SELECT RAISE(ABORT, 'claim unavailable'); END",
    )
    .unwrap();
    *hub.github.down.lock().unwrap() = true;
    for title in ["Crash when opening a chest", "Crash when breaking a block"] {
        let (status, _) = hub.post("/hub/report", report(title)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    *hub.github.down.lock().unwrap() = false;
    hub.app.file_pending();
    let opened = hub.github.opened.lock().unwrap();
    assert_eq!(opened.len(), 1);
    assert!(opened[0].title.contains("breaking a block"));
}

/// One address can't use up the day's reports for everyone: past its own 3 it is refused while
/// the day still has room, another address still gets through, and the next day it may send
/// again. Sending the same report twice (a double click, a retry) is answered with the first
/// one's entry and spends none of the sender's count, even at the cap.
#[tokio::test]
async fn one_address_cannot_use_up_the_days_reports() {
    let hub = hub(Config {
        hub_reports_per_day: 30,
        reports_per_address_per_day: 3,
        trust_proxy: true,
        client_ip_header: Some("cf-connecting-ip".into()),
        ..config()
    });
    let bug = |n: u32| report(&format!("Bug number {n}"));
    let first = "203.0.113.1";
    let (code, body) = hub.post_from("/hub/report", bug(0), first).await;
    assert_eq!(code, StatusCode::CREATED);
    let id = body["id"].clone();
    let (code, again) = hub.post_from("/hub/report", bug(0), first).await;
    assert_eq!(code, StatusCode::CREATED, "a resubmission");
    assert_eq!(again["id"], id, "the first report's entry, not a new one");
    for n in 1..3 {
        assert_eq!(
            hub.post_from("/hub/report", bug(n), first).await.0,
            StatusCode::CREATED
        );
    }
    assert_eq!(
        hub.post_from("/hub/report", bug(3), first).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let (code, again) = hub.post_from("/hub/report", bug(0), first).await;
    assert_eq!(
        code,
        StatusCode::CREATED,
        "a duplicate at the cap still answers"
    );
    assert_eq!(again["id"], id);
    assert_eq!(
        hub.post_from("/hub/report", bug(3), "203.0.113.2").await.0,
        StatusCode::CREATED,
        "another address, while the day has room"
    );
    assert_eq!(hub.github.opened.lock().unwrap().len(), 4);
    hub.day.store(DAY + 1, Ordering::SeqCst);
    assert_eq!(
        hub.post_from("/hub/report", bug(4), first).await.0,
        StatusCode::CREATED,
        "a new day"
    );
}

#[tokio::test]
async fn old_entries_go_and_reports_never_opened_are_given_up() {
    let hub = hub(config());
    *hub.github.down.lock().unwrap() = true;
    let (_, body) = hub
        .post("/hub/report", report("Crash when opening a chest"))
        .await;
    assert!(body["id"].as_i64().unwrap() > 0);
    hub.day.store(DAY + 8, Ordering::SeqCst);
    hub.app.maintain().unwrap();
    *hub.github.down.lock().unwrap() = false;
    hub.app.file_pending();
    assert!(
        hub.github.opened.lock().unwrap().is_empty(),
        "past a week a report is given up"
    );
}

#[test]
fn entries_past_the_keep_days_are_removed() {
    let mut store = Store::open(":memory:").unwrap();
    let fields = report("Crash when opening a chest")
        .as_object()
        .unwrap()
        .clone();
    store.enqueue("report", DAY, DAY - 1, &fields).unwrap();
    // Looked for duplicates from DAY + 1 only: a second entry, not the first one again.
    store.enqueue("report", DAY + 1, DAY + 1, &fields).unwrap();
    assert_eq!(
        store.expire_queue(DAY + 1, DAY).unwrap(),
        1,
        "the older day goes"
    );
    assert_eq!(store.queued_on("report", DAY).unwrap(), 0);
    assert_eq!(store.queued_on("report", DAY + 1).unwrap(), 1);
}

#[tokio::test]
async fn the_website_may_post_from_the_browser() {
    let hub = hub(config());
    let res = router(hub.app.clone())
        .oneshot(
            Request::options("/hub/report")
                .header("origin", "https://playhorizon.dev")
                .header("access-control-request-method", "POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let header = |name: &str| res.headers()[name].to_str().unwrap().to_owned();
    assert_eq!(
        header("access-control-allow-origin"),
        "https://playhorizon.dev"
    );
    assert_eq!(header("access-control-allow-methods"), "POST");
    assert_eq!(header("access-control-allow-headers"), "content-type");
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
        let hub = Arc::new(Hub {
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
        let client = hub.clone();
        let waiter = runtime.spawn(async move { client.post("/hub/report", bug()).await });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let (code, pending) = runtime.block_on(hub.post("/hub/report", bug()));
        assert_eq!(code, StatusCode::ACCEPTED);
        waiter.abort();
        assert!(runtime.block_on(waiter).unwrap_err().is_cancelled());
        release.send(()).unwrap();
        // Runtime shutdown joins detached blocking work before we try upkeep.
        drop(runtime);

        hub.app.file_pending();
        let expected = if refused { 2 } else { 1 };
        assert_eq!(attempts.load(Ordering::SeqCst), expected);
        let runtime = Builder::new_current_thread().build().unwrap();
        let (code, again) = runtime.block_on(hub.post("/hub/report", bug()));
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
    let hub = Hub {
        app: app.clone(),
        github: Arc::default(),
        day: Arc::new(AtomicU32::new(DAY)),
    };
    let body = report("Crash when opening a chest");
    let first = {
        let app = app.clone();
        let body = body.clone();
        tokio::spawn(async move {
            Hub {
                app,
                github: Arc::default(),
                day: Arc::new(AtomicU32::new(DAY)),
            }
            .post("/hub/report", body)
            .await
        })
    };
    tokio::task::spawn_blocking(move || has_started.recv().unwrap())
        .await
        .unwrap();
    // The same form again while the first waits on GitHub, and the upkeep's round: neither files.
    let (code, second) = hub.post("/hub/report", body).await;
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
    // Once opened, the form sent again answers with that issue.
    let (code, again) = hub
        .post("/hub/report", report("Crash when opening a chest"))
        .await;
    assert_eq!(
        (code, &again["issue"]),
        (StatusCode::CREATED, &first["issue"])
    );
}
