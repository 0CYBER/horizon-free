//! What players send from the hub (playhorizon.dev/hub) for the maintainers: bug reports.
//! roadmap/README.md documents it for Kira and the website.
//!
//! - `POST /hub/report`: a bug report, opened at once as a GitHub issue (labels `bug`, `from-website`) in
//!   the template Kira's `/report` uses (`github`). Kept and tried again by the upkeep if GitHub fails.
//! - `POST /v1/report`: a bug or performance report from the game, opened the same way in its own template
//!   (`game_report`), with its own daily cap.
//!
//! Roadmap suggestions come only from #horizon-ideas posts on Discord (Kira), not from here.
//!
//! Stored: reports as their text, for `hub_keep_days`. Never an IP address.
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::hub::{answer, json_body, refuse};
use crate::store::Store;
use crate::{App, game_report, github, take, utc_now};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS hub_queue (
    id INTEGER PRIMARY KEY, kind TEXT NOT NULL, day INTEGER NOT NULL, created TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'new', issue TEXT NOT NULL DEFAULT '', body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS hub_queue_kind ON hub_queue (kind, state, id);
-- A report the server was filing when it stopped (Store::claim) is filed again.
UPDATE hub_queue SET state = 'new' WHERE state = 'filing';
";

/// Days the upkeep keeps trying to open a report's issue.
const RETRY_DAYS: u32 = 7;

/// A queued report awaiting an issue: its row id, kind and fields.
type UnfiledReport = (i64, String, Map<String, Value>);

/// A field's rules: its name, whether it is needed, its length in characters, whether it may hold lines.
struct Field(&'static str, bool, std::ops::RangeInclusive<usize>, bool);

/// A bug report: the `#horizon-bugs` template's fields.
const REPORT: &[Field] = &[
    Field("title", true, 5..=120, false),
    Field("did", true, 3..=2000, true),
    Field("happened", true, 3..=2000, true),
    Field("expected", true, 3..=2000, true),
    Field("version", false, 0..=60, false),
    Field("system", true, 3..=200, false),
    Field("name", false, 0..=64, false),
];

/// Text as stored: no control characters but line breaks (where allowed), trimmed.
pub(crate) fn clean(text: &str, lines: bool) -> String {
    let text = text.replace("\r\n", "\n");
    let kept: String = text
        .chars()
        .map(|c| if !lines && c == '\n' { ' ' } else { c })
        .filter(|c| !c.is_control() || (lines && *c == '\n'))
        .collect();
    kept.trim().to_owned()
}

/// The request's fields checked against `rules`: the cleaned object, or what is wrong.
fn fields(body: &Value, rules: &[Field]) -> Result<Map<String, Value>, String> {
    let object = body.as_object().ok_or("send a JSON object")?;
    let mut out = Map::new();
    for Field(name, needed, length, lines) in rules {
        let text = match object.get(*name) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => clean(s, *lines),
            Some(_) => return Err(format!("{name} is text")),
        };
        if text.is_empty() && !needed {
            continue;
        }
        if !length.contains(&text.chars().count()) {
            return Err(format!(
                "{name}: {} to {} characters",
                length.start(),
                length.end()
            ));
        }
        out.insert((*name).to_owned(), Value::String(text));
    }
    Ok(out)
}

fn queued_on(db: &Connection, kind: &str, day: u32) -> rusqlite::Result<u32> {
    db.query_row(
        "SELECT count(*) FROM hub_queue WHERE kind = ?1 AND day = ?2",
        params![kind, day],
        |r| r.get(0),
    )
}

fn find_same(
    db: &Connection,
    kind: &str,
    since: u32,
    body: &str,
) -> rusqlite::Result<Option<(i64, Option<String>)>> {
    db.query_row(
        "SELECT id, NULLIF(issue, '') FROM hub_queue WHERE kind = ?1 AND body = ?2 AND day >= ?3 LIMIT 1",
        params![kind, body, since],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

fn insert_report(db: &Connection, kind: &str, day: u32, body: &str) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO hub_queue (kind, day, created, body) VALUES (?1, ?2, ?3, ?4)",
        params![kind, day, utc_now(), body],
    )?;
    Ok(db.last_insert_rowid())
}

fn report_body(fields: &Map<String, Value>) -> String {
    serde_json::to_string(fields).expect("JSON fields with string keys")
}

impl Store {
    /// How many entries of `kind` came in on `day`.
    pub fn queued_on(&self, kind: &str, day: u32) -> rusqlite::Result<u32> {
        queued_on(&self.db, kind, day)
    }

    /// Queues an entry: its id, and its issue when the same text already came in since `since` and was
    /// opened (a double click, a form sent twice).
    pub fn enqueue(
        &mut self,
        kind: &str,
        day: u32,
        since: u32,
        body: &Map<String, Value>,
    ) -> rusqlite::Result<(i64, Option<String>)> {
        let body = report_body(body);
        let tx = self.db.transaction()?;
        if let Some(same) = find_same(&tx, kind, since, &body)? {
            return Ok(same);
        }
        let id = insert_report(&tx, kind, day, &body)?;
        tx.commit()?;
        Ok((id, None))
    }

    /// Reports (the website's and the game's) whose issue isn't open yet, from `since` on: id, kind and fields.
    pub fn unfiled(&self, since: u32) -> rusqlite::Result<Vec<UnfiledReport>> {
        let mut statement = self.db.prepare(
            "SELECT id, kind, body FROM hub_queue WHERE kind IN ('report', 'game') AND state = 'new' AND day >= ?1 ORDER BY id",
        )?;
        let rows = statement.query_map([since], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
            ))
        })?;
        rows.collect()
    }

    /// Takes a report for filing: true for exactly one caller, while it is `new`. A second identical
    /// request (a double click) finds the row with no issue yet while the first waits on GitHub, and
    /// the upkeep looks at the same `new` rows; without the claim each opened an issue of its own.
    pub fn claim(&mut self, id: i64) -> rusqlite::Result<bool> {
        Ok(self.db.execute(
            "UPDATE hub_queue SET state = 'filing' WHERE id = ?1 AND state = 'new'",
            [id],
        )? == 1)
    }

    /// Gives a claimed report back after GitHub refused it, for the upkeep to try again.
    pub fn release(&mut self, id: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE hub_queue SET state = 'new' WHERE id = ?1 AND state = 'filing'",
            [id],
        )?;
        Ok(())
    }

    /// Marks a report as opened: `issue` is its URL.
    pub fn filed(&mut self, id: i64, issue: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE hub_queue SET state = 'filed', issue = ?2 WHERE id = ?1",
            params![id, issue],
        )?;
        Ok(())
    }

    /// Reports from before `retry_from` that never got an issue are given up; entries before `oldest_day`
    /// go.
    pub fn expire_queue(&mut self, oldest_day: u32, retry_from: u32) -> rusqlite::Result<usize> {
        self.db.execute(
            "UPDATE hub_queue SET state = 'failed' WHERE kind IN ('report', 'game') AND state = 'new' AND day < ?1",
            [retry_from],
        )?;
        self.db
            .execute("DELETE FROM hub_queue WHERE day < ?1", [oldest_day])
    }
}

impl App {
    /// The same for bug reports, a much smaller bucket.
    fn allow_post(&self, address: u64) -> bool {
        take(
            &self.hub_post_buckets,
            self.config.hub_posts_per_hour,
            address,
        )
    }

    /// Keep the cap checks and insertion together. Only a committed new row spends
    /// address quota; neither a duplicate nor a failed write needs a refund.
    fn queue_report(
        &self,
        kind: &'static str,
        per_day: u32,
        address: u64,
        fields: &Map<String, Value>,
    ) -> Result<(i64, Option<String>), QueueError> {
        let body = report_body(fields);
        let mut store = self.store();
        let today = (self.today)();
        let tx = store.db.transaction()?;
        if queued_on(&tx, kind, today)? >= per_day {
            return Err(QueueError::Everyone);
        }
        if let Some(same) = find_same(&tx, kind, today.saturating_sub(1), &body)? {
            return Ok(same);
        }
        let mut sent = self.reports_sent.lock().unwrap_or_else(|e| e.into_inner());
        sent.roll(today);
        let key = (kind, address);
        let count = sent.counts.get(&key).copied();
        if count.unwrap_or(0) >= self.config.reports_per_address_per_day
            || (count.is_none() && sent.counts.len() >= crate::MAX_BUCKETS)
        {
            return Err(QueueError::Address);
        }
        let id = insert_report(&tx, kind, today, &body)?;
        tx.commit()?;
        *sent.counts.entry(key).or_default() += 1;
        Ok((id, None))
    }

    /// Forgets the report counts of earlier days (`maintain`).
    pub(crate) fn forget_reports_sent(&self) {
        let today = (self.today)();
        self.reports_sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .roll(today);
    }

    /// Opens the reports whose issue isn't open yet (the upkeep calls it off the async workers; it blocks).
    /// Skip individual claim errors, but stop on a GitHub failure until the next round.
    pub fn file_pending(&self) {
        let Some(filer) = &self.filer else { return };
        let since = (self.today)().saturating_sub(RETRY_DAYS);
        let pending = match self.store().unfiled(since) {
            Ok(pending) => pending,
            Err(e) => {
                eprintln!("horizon-telemetry-server: could not read pending reports: {e}");
                return;
            }
        };
        for (id, kind, fields) in pending {
            if let Filing::Failed = self.file_report(filer.as_ref(), id, &kind, &fields) {
                return;
            }
        }
    }

    /// The blocking job owns the claim through settlement, even if its HTTP waiter
    /// goes away. The store is unlocked while GitHub answers.
    fn file_report(
        &self,
        filer: &github::Filer,
        id: i64,
        kind: &str,
        fields: &Map<String, Value>,
    ) -> Filing {
        match self.store().claim(id) {
            Ok(true) => {}
            Ok(false) => return Filing::Skipped,
            Err(e) => {
                eprintln!("horizon-telemetry-server: could not claim report {id}: {e}");
                return Filing::Skipped;
            }
        }
        let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            filer(&issue_for(kind, fields))
        }))
        .unwrap_or_else(|_| Err("issue filer panicked".into()));
        match opened {
            Ok(url) => {
                // Never release a successful filing, even if SQLite failed to record it.
                if let Err(e) = self.store().filed(id, &url) {
                    eprintln!(
                        "horizon-telemetry-server: report {id} opened as {url}, not marked: {e}"
                    );
                }
                Filing::Opened(url)
            }
            Err(e) => {
                eprintln!("horizon-telemetry-server: report {id} not opened yet: {e}");
                if let Err(e) = self.store().release(id) {
                    eprintln!("horizon-telemetry-server: could not release report {id}: {e}");
                }
                Filing::Failed
            }
        }
    }

    /// The intake's share of `maintain`: entries past `hub_keep_days` go, reports never opened after
    /// [`RETRY_DAYS`] are given up.
    pub(crate) fn expire_intake(&self) -> rusqlite::Result<usize> {
        let today = (self.today)();
        self.store().expire_queue(
            today.saturating_sub(self.config.hub_keep_days),
            today.saturating_sub(RETRY_DAYS),
        )
    }
}

/// The issue for a queued report of `kind`: the game's template or the website's.
fn issue_for(kind: &str, fields: &Map<String, Value>) -> github::Issue {
    if kind == game_report::KIND {
        game_report::issue(fields)
    } else {
        github::issue(fields)
    }
}

/// Reports queued today, by (kind, hashed address). Only one day's counts are held: rolling
/// to a new day clears them, so stale days never share the map with today's.
#[derive(Default)]
pub(crate) struct ReportsSent {
    day: u32,
    counts: std::collections::HashMap<(&'static str, u64), u32>,
}

impl ReportsSent {
    fn roll(&mut self, today: u32) {
        if self.day != today {
            self.day = today;
            self.counts.clear();
        }
    }
}

enum Filing {
    Opened(String),
    Skipped,
    Failed,
}

enum QueueError {
    Everyone,
    Address,
    Storage(rusqlite::Error),
}

impl From<rusqlite::Error> for QueueError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error)
    }
}

/// How a kind of report is taken: its queue kind, its fields' check, its daily cap and largest body.
struct Intake {
    kind: &'static str,
    check: fn(&Value) -> Result<Map<String, Value>, String>,
    per_day: u32,
    max_body: usize,
}

/// The website's form: the `#horizon-bugs` template's fields.
fn website_fields(body: &Value) -> Result<Map<String, Value>, String> {
    fields(body, REPORT)
}

/// `POST /hub/report` `{"title", "did", "happened", "expected", "version"?, "system", "name"?}`: 201
/// `{"id", "issue"}` once the issue is open, 202 `{"id", "issue": null}` when GitHub failed and the upkeep
/// will try again; 503 when reports are off (no GitHub token).
pub async fn report(State(app): State<Arc<App>>, req: Request) -> Response {
    let intake = Intake {
        kind: "report",
        check: website_fields,
        per_day: app.config.hub_reports_per_day,
        max_body: crate::hub::MAX_BODY,
    };
    open(app, req, intake).await
}

/// `POST /v1/report`: a report from the game, its fields as `game_report::check` reads them
/// (docs/telemetry.md "Bug reports from the game"). Answers as `POST /hub/report` does.
pub async fn game(State(app): State<Arc<App>>, req: Request) -> Response {
    let intake = Intake {
        kind: game_report::KIND,
        check: game_report::check,
        per_day: app.config.game_reports_per_day,
        max_body: game_report::MAX_BODY,
    };
    open(app, req, intake).await
}

/// Takes a report and opens its issue (both routes).
async fn open(app: Arc<App>, req: Request, intake: Intake) -> Response {
    let Some(filer) = app.filer.clone() else {
        return refuse(
            &app,
            StatusCode::SERVICE_UNAVAILABLE,
            "reports are closed here: use GitHub or Discord",
        );
    };
    let address = app.hashed(&req);
    if !app.allow_post(address) {
        return refuse(&app, StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let body = match json_body(req, intake.max_body).await {
        Ok(body) => body,
        Err(e) => return refuse(&app, StatusCode::BAD_REQUEST, e),
    };
    // People leave the hidden field empty; thank form-filling bots and drop the report.
    if body["website"].as_str().is_some_and(|s| !s.is_empty()) {
        return answer(&app, StatusCode::ACCEPTED, json!({ "id": 0 }));
    }
    let fields = match (intake.check)(&body) {
        Ok(fields) => fields,
        Err(e) => return refuse(&app, StatusCode::BAD_REQUEST, &e),
    };
    let kind = intake.kind;
    let result = crate::blocking(&app, move |app| {
        let (id, mut issue) = app.queue_report(kind, intake.per_day, address, &fields)?;
        if issue.is_none()
            && let Filing::Opened(url) = app.file_report(filer.as_ref(), id, kind, &fields)
        {
            issue = Some(url);
        }
        Ok((id, issue))
    })
    .await;
    match result {
        Ok(Ok((id, issue))) => {
            let code = if issue.is_some() {
                StatusCode::CREATED
            } else {
                StatusCode::ACCEPTED
            };
            answer(&app, code, json!({ "id": id, "issue": issue }))
        }
        Ok(Err(QueueError::Everyone)) => refuse(
            &app,
            StatusCode::SERVICE_UNAVAILABLE,
            "too many today: please try again tomorrow",
        ),
        Ok(Err(QueueError::Address)) => refuse(
            &app,
            StatusCode::TOO_MANY_REQUESTS,
            "you have sent the reports one address may send today: please try again tomorrow",
        ),
        Ok(Err(QueueError::Storage(e))) => {
            eprintln!("horizon-telemetry-server: could not store a {kind}: {e}");
            refuse(&app, StatusCode::SERVICE_UNAVAILABLE, "try again later")
        }
        Err(_) => refuse(&app, StatusCode::SERVICE_UNAVAILABLE, "try again later"),
    }
}
