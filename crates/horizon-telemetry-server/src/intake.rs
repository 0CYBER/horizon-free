//! `POST /v1/report` opens game reports as GitHub issues. The upkeep retries failed filings.
//! Reports stay in the original queue for `hub_keep_days`. Sender addresses are never stored.
use std::hash::BuildHasher;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::store::Store;
use crate::{App, game_report, github, json_response, peer, take, utc_now};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS hub_queue (
    id INTEGER PRIMARY KEY, kind TEXT NOT NULL, day INTEGER NOT NULL, created TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'new', issue TEXT NOT NULL DEFAULT '', body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS hub_queue_kind ON hub_queue (kind, state, id);
-- A report the server was filing when it stopped (Store::claim) is filed again.
UPDATE hub_queue SET state = 'new' WHERE kind = 'game' AND state = 'filing';
";

/// Days the upkeep keeps trying to open a report's issue.
const RETRY_DAYS: u32 = 7;

/// A game report awaiting an issue, with its row id and fields.
type UnfiledReport = (i64, Map<String, Value>);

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

fn queued_on(db: &Connection, day: u32) -> rusqlite::Result<u32> {
    db.query_row(
        "SELECT count(*) FROM hub_queue WHERE kind = ?1 AND day = ?2",
        params![game_report::KIND, day],
        |r| r.get(0),
    )
}

fn find_same(
    db: &Connection,
    since: u32,
    body: &str,
) -> rusqlite::Result<Option<(i64, Option<String>)>> {
    db.query_row(
        "SELECT id, NULLIF(issue, '') FROM hub_queue WHERE kind = ?1 AND body = ?2 AND day >= ?3 LIMIT 1",
        params![game_report::KIND, body, since],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

fn insert_report(db: &Connection, day: u32, body: &str) -> rusqlite::Result<i64> {
    db.execute(
        "INSERT INTO hub_queue (kind, day, created, body) VALUES (?1, ?2, ?3, ?4)",
        params![game_report::KIND, day, utc_now(), body],
    )?;
    Ok(db.last_insert_rowid())
}

impl Store {
    /// Older databases can also contain website reports. Only retry reports from the game.
    fn unfiled(&self, since: u32) -> rusqlite::Result<Vec<UnfiledReport>> {
        let mut statement = self.db.prepare(
            "SELECT id, body FROM hub_queue WHERE kind = ?1 AND state = 'new' AND day >= ?2 ORDER BY id",
        )?;
        let rows = statement.query_map(params![game_report::KIND, since], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(),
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
    /// Keep the cap checks and insertion together. Only a committed new row spends
    /// address quota; neither a duplicate nor a failed write needs a refund.
    fn queue_report(
        &self,
        address: u64,
        fields: &Map<String, Value>,
    ) -> Result<(i64, Option<String>), QueueError> {
        let body = serde_json::to_string(fields).expect("JSON fields with string keys");
        let mut store = self.store();
        let today = (self.today)();
        let tx = store.db.transaction()?;
        if queued_on(&tx, today)? >= self.config.game_reports_per_day {
            return Err(QueueError::Everyone);
        }
        if let Some(same) = find_same(&tx, today.saturating_sub(1), &body)? {
            return Ok(same);
        }
        let mut sent = self.reports_sent.lock().unwrap_or_else(|e| e.into_inner());
        sent.roll(today);
        let count = sent.counts.get(&address).copied();
        if count.unwrap_or(0) >= self.config.reports_per_address_per_day
            || (count.is_none() && sent.counts.len() >= crate::MAX_BUCKETS)
        {
            return Err(QueueError::Address);
        }
        let id = insert_report(&tx, today, &body)?;
        tx.commit()?;
        *sent.counts.entry(address).or_default() += 1;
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
        for (id, fields) in pending {
            if let Filing::Failed = self.file_report(filer.as_ref(), id, &fields) {
                return;
            }
        }
    }

    /// The blocking job owns the claim through settlement, even if its HTTP waiter
    /// goes away. The store is unlocked while GitHub answers.
    fn file_report(&self, filer: &github::Filer, id: i64, fields: &Map<String, Value>) -> Filing {
        match self.store().claim(id) {
            Ok(true) => {}
            Ok(false) => return Filing::Skipped,
            Err(e) => {
                eprintln!("horizon-telemetry-server: could not claim report {id}: {e}");
                return Filing::Skipped;
            }
        }
        let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            filer(&game_report::issue(fields))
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

/// Reports queued today, by hashed address. Only one day's counts are held: rolling
/// to a new day clears them, so stale days never share the map with today's.
#[derive(Default)]
pub(crate) struct ReportsSent {
    day: u32,
    counts: std::collections::HashMap<u64, u32>,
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

fn answer(app: &App, code: StatusCode, body: Value) -> Response {
    let mut response = json_response(app, body.to_string(), 0);
    *response.status_mut() = code;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn refuse(app: &App, code: StatusCode, message: &str) -> Response {
    answer(app, code, json!({ "error": message }))
}

/// The request's JSON, up to the game report limit.
async fn json_body(req: Request) -> Result<Value, &'static str> {
    let bytes = axum::body::to_bytes(req.into_body(), game_report::MAX_BODY)
        .await
        .map_err(|_| "too large")?;
    serde_json::from_slice(&bytes).map_err(|_| "send JSON")
}

/// `POST /v1/report` returns 201 with the issue URL, 202 while filing is pending,
/// or 503 if reports are disabled.
pub async fn game(State(app): State<Arc<App>>, req: Request) -> Response {
    let Some(filer) = app.filer.clone() else {
        return refuse(
            &app,
            StatusCode::SERVICE_UNAVAILABLE,
            "reports are closed here: use GitHub or Discord",
        );
    };
    let address = app
        .report_key
        .hash_one(app.client(req.headers(), peer(&req)));
    if !take(&app.report_buckets, app.config.hub_posts_per_hour, address) {
        return refuse(&app, StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let body = match json_body(req).await {
        Ok(body) => body,
        Err(e) => return refuse(&app, StatusCode::BAD_REQUEST, e),
    };
    // Keep the existing spam filter. The game never sends this field.
    if body["website"].as_str().is_some_and(|s| !s.is_empty()) {
        return answer(&app, StatusCode::ACCEPTED, json!({ "id": 0 }));
    }
    let fields = match game_report::check(&body) {
        Ok(fields) => fields,
        Err(e) => return refuse(&app, StatusCode::BAD_REQUEST, &e),
    };
    let result = crate::blocking(&app, move |app| {
        let (id, mut issue) = app.queue_report(address, &fields)?;
        if issue.is_none()
            && let Filing::Opened(url) = app.file_report(filer.as_ref(), id, &fields)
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
            eprintln!("horizon-telemetry-server: could not store a game report: {e}");
            refuse(&app, StatusCode::SERVICE_UNAVAILABLE, "try again later")
        }
        Err(_) => refuse(&app, StatusCode::SERVICE_UNAVAILABLE, "try again later"),
    }
}
