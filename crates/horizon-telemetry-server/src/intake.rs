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
use rusqlite::params;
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

impl Store {
    /// How many entries of `kind` came in on `day`.
    pub fn queued_on(&self, kind: &str, day: u32) -> rusqlite::Result<u32> {
        self.db.query_row(
            "SELECT count(*) FROM hub_queue WHERE kind = ?1 AND day = ?2",
            params![kind, day],
            |r| r.get(0),
        )
    }

    /// The entry the same text already queued since `since`, if any: its id, and its issue when
    /// opened. `receive` asks before charging a sender's daily count, so a resubmission of a
    /// report already queued counts for nothing.
    pub(crate) fn find_same(
        &self,
        kind: &str,
        since: u32,
        body: &Map<String, Value>,
    ) -> rusqlite::Result<Option<(i64, Option<String>)>> {
        let body = Value::Object(body.clone()).to_string();
        let same = self
            .db
            .prepare(
                "SELECT id, issue FROM hub_queue WHERE kind = ?1 AND body = ?2 AND day >= ?3 LIMIT 1",
            )?
            .query_row(params![kind, body, since], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            });
        match same {
            Ok((id, issue)) => Ok(Some((id, Some(issue).filter(|i| !i.is_empty())))),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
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
        if let Some(same) = self.find_same(kind, since, body)? {
            return Ok(same);
        }
        let body = Value::Object(body.clone()).to_string();
        self.db.execute(
            "INSERT INTO hub_queue (kind, day, created, body) VALUES (?1, ?2, ?3, ?4)",
            params![kind, day, utc_now(), body],
        )?;
        Ok((self.db.last_insert_rowid(), None))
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
    fn allow_post(&self, req: &Request) -> bool {
        take(
            &self.hub_post_buckets,
            self.config.hub_posts_per_hour,
            self.hashed(req),
        )
    }

    /// Takes one of `address`'s reports of `kind` for today; false when it has sent
    /// `reports_per_address_per_day` already, or the map (today's senders only, at most
    /// [`crate::MAX_BUCKETS`] of them) has no room for a new sender. The day rolls in O(1):
    /// a new day clears the map once, so no scan of it ever runs under the store lock.
    /// Callers charge only a report they are about to queue, and give the charge back
    /// ([`App::uncharge_report`]) when queueing fails.
    fn charge_report(&self, kind: &'static str, address: u64, today: u32) -> bool {
        let mut sent = self.reports_sent.lock().unwrap_or_else(|e| e.into_inner());
        sent.roll(today);
        let counts = &mut sent.counts;
        let count = counts.get(&(kind, address)).copied().unwrap_or(0);
        if count >= self.config.reports_per_address_per_day {
            return false;
        }
        if counts.len() >= crate::MAX_BUCKETS && !counts.contains_key(&(kind, address)) {
            return false;
        }
        *counts.entry((kind, address)).or_insert(0) += 1;
        true
    }

    /// Gives back a [`App::charge_report`] whose queueing failed, so a store error costs the
    /// sender nothing.
    fn uncharge_report(&self, kind: &'static str, address: u64, today: u32) {
        let mut sent = self.reports_sent.lock().unwrap_or_else(|e| e.into_inner());
        if sent.day != today {
            return;
        }
        if let Some(count) = sent.counts.get_mut(&(kind, address)) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                sent.counts.remove(&(kind, address));
            }
        }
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
    /// Stops at the first failure: GitHub is down or the token is wrong, the next round tries again.
    pub fn file_pending(&self) {
        let Some(filer) = &self.filer else { return };
        let since = (self.today)().saturating_sub(RETRY_DAYS);
        let pending = self.store().unfiled(since).unwrap_or_default();
        for (id, kind, fields) in pending {
            // A report a request is filing right now is its own.
            if !self.store().claim(id).unwrap_or(false) {
                continue;
            }
            match filer(&issue_for(&kind, &fields)) {
                Ok(url) => self.mark_filed(id, &url),
                Err(e) => {
                    eprintln!("horizon-telemetry-server: report {id} still not opened: {e}");
                    let _ = self.store().release(id);
                    return;
                }
            }
        }
    }

    fn mark_filed(&self, id: i64, url: &str) {
        let marked = self.store().filed(id, url);
        if let Err(e) = marked {
            eprintln!("horizon-telemetry-server: report {id} opened as {url}, not marked: {e}");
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

/// Whose daily cap a refused report is over.
enum Full {
    Everyone,
    Address,
}

/// What `receive` keeps: the entry's id, its issue if already opened, its fields.
type Received = (i64, Option<String>, Map<String, Value>);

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

/// Checks a report and queues it.
async fn receive(app: &Arc<App>, req: Request, intake: &Intake) -> Result<Received, Box<Response>> {
    let Intake {
        kind,
        check,
        per_day,
        max_body,
    } = *intake;
    let no = |code: StatusCode, message: &str| Box::new(refuse(app, code, message));
    if !app.allow_post(&req) {
        return Err(no(StatusCode::TOO_MANY_REQUESTS, "too many requests"));
    }
    let address = app.hashed(&req);
    let body = json_body(req, max_body)
        .await
        .map_err(|e| no(StatusCode::BAD_REQUEST, e))?;
    // The form's hidden field, which people leave empty and form-filling bots don't: thanked, dropped.
    if body["website"].as_str().is_some_and(|s| !s.is_empty()) {
        let thanks = answer(app, StatusCode::ACCEPTED, json!({ "id": 0 }));
        return Err(Box::new(thanks));
    }
    let entry = check(&body).map_err(|e| no(StatusCode::BAD_REQUEST, &e))?;
    let today = (app.today)();
    // The day's count and the queueing, on the blocking pool (crate::blocking), under one lock.
    let (kind_owned, queued) = (kind.to_owned(), entry.clone());
    let stored = crate::blocking(app, move |app| {
        let mut store = app.store();
        if store.queued_on(&kind_owned, today).unwrap_or(u32::MAX) >= per_day {
            return Err(Full::Everyone);
        }
        let since = today.saturating_sub(1);
        // A report already queued (a double click, a retry) is answered with the existing
        // entry and charged to nobody: only a report that will be newly queued spends the
        // sender's count, and a failed queueing gives it back.
        if store
            .find_same(&kind_owned, since, &queued)
            .unwrap_or_default()
            .is_some()
        {
            return Ok(store.enqueue(&kind_owned, today, since, &queued));
        }
        if !app.charge_report(kind, address, today) {
            return Err(Full::Address);
        }
        let enqueued = store.enqueue(&kind_owned, today, since, &queued);
        if enqueued.is_err() {
            app.uncharge_report(kind, address, today);
        }
        Ok(enqueued)
    })
    .await
    .map_err(|_| no(StatusCode::SERVICE_UNAVAILABLE, "try again later"))?;
    let stored = match stored {
        Ok(stored) => stored,
        Err(Full::Everyone) => {
            let full = "too many today: please try again tomorrow";
            return Err(no(StatusCode::SERVICE_UNAVAILABLE, full));
        }
        Err(Full::Address) => {
            let full =
                "you have sent the reports one address may send today: please try again tomorrow";
            return Err(no(StatusCode::TOO_MANY_REQUESTS, full));
        }
    };
    match stored {
        Ok((id, issue)) => Ok((id, issue, entry)),
        Err(e) => {
            eprintln!("horizon-telemetry-server: could not queue a {kind}: {e}");
            Err(no(StatusCode::SERVICE_UNAVAILABLE, "try again later"))
        }
    }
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
    let (id, issue, fields) = match receive(&app, req, &intake).await {
        Ok(received) => received,
        Err(response) => return *response,
    };
    if let Some(issue) = issue {
        return answer(
            &app,
            StatusCode::CREATED,
            json!({ "id": id, "issue": issue }),
        );
    }
    // Only one request (or the upkeep) files a report: a second identical one while the first waits
    // on GitHub is answered as queued.
    let claimed = crate::blocking(&app, move |app| app.store().claim(id).unwrap_or(false))
        .await
        .unwrap_or(false);
    if !claimed {
        return answer(
            &app,
            StatusCode::ACCEPTED,
            json!({ "id": id, "issue": null }),
        );
    }
    let kind = intake.kind;
    let opened = tokio::task::spawn_blocking(move || filer(&issue_for(kind, &fields)))
        .await
        .map_err(|e| e.to_string())
        .and_then(|opened| opened);
    match opened {
        Ok(url) => {
            let marked = url.clone();
            // A failure here only logs (mark_filed): the issue is open either way.
            let _ = crate::blocking(&app, move |app| app.mark_filed(id, &marked)).await;
            answer(&app, StatusCode::CREATED, json!({ "id": id, "issue": url }))
        }
        Err(e) => {
            eprintln!("horizon-telemetry-server: report {id} not opened yet: {e}");
            let _ = crate::blocking(&app, move |app| app.store().release(id)).await;
            answer(
                &app,
                StatusCode::ACCEPTED,
                json!({ "id": id, "issue": null }),
            )
        }
    }
}
