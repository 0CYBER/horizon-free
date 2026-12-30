//! The ingest server for opt-in data collection (docs/telemetry.md).
//!
//! - `POST /v1/batch`: a zstd batch from the launcher, checked by `horizon_telemetry::batch`.
//! - `DELETE /v1/installs/<id>`: everything an install sent goes, given its delete secret
//!   (`Authorization: Bearer <secret>`; the server stores only the secret's SHA-256, carried
//!   by its batches as `delete_hash`).
//! - `GET /v1/aggregate?days=30`: the anonymous totals the website reads, cached.
//! - `GET /v1/benchmarks/summary`: players' benchmark results grouped by GPU and CPU, groups of at
//!   least 3 installs only (`summary`), cached; the website's Benchmarks page reads it.
//! - `GET /v1/export/benchmarks` and `/v1/export/hardware`: raw benchmark reports and per-machine
//!   totals for the perf work, behind a bearer token (`export`); off without one.
//! - `POST /v1/live`: a game's anonymous "I'm playing" ping (`live`, in memory only).
//! - `GET /v1/live`: how many play now, exactly, cached briefly.
//! - `GET /v1/live/history?range=24h|7d|30d|all&series=players|official`: that count, or the
//!   official server's (its status ping), over time, written down once a minute (`history`:
//!   totals only), cached a minute.
//! - `POST /v1/report`: a bug or performance report from the game, opened as an issue (`intake`, `game_report`).
//! - `GET /healthz`.
//!
//! Abuse limits: a token bucket per IP address (kept in memory for an hour, never stored), a
//! daily item cap per install, and the batch size limits. The live count has its own, larger
//! bucket per address (several players can share one) and a cap on the sessions it holds. Raw
//! rows expire after `retention_days`; the daily totals stay. One small process and one SQLite
//! file: see `README.md` for running it.
use std::collections::HashMap;
use std::hash::{Hash, RandomState};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use horizon_telemetry::batch;

pub mod classes;
pub mod export;
pub mod game_report;
pub mod github;
pub mod history;
pub mod intake;
pub mod live;
pub mod store;
pub mod summary;

use github::Filer;
use horizon_telemetry::live::{MAX_PING_BYTES, Ping};
use live::Live;
use store::Store;

pub struct Config {
    /// Days raw rows are kept.
    pub retention_days: u32,
    /// Groups in the public totals need at least this many install-days.
    pub min_install_days: u64,
    /// Requests an IP address may make an hour (with a burst of a tenth of it).
    pub requests_per_hour: f64,
    /// Items one install may send a day.
    pub items_per_day: u32,
    /// Behind a proxy (Cloudflare, Fly…): the client's address is read from `client_ip_header`.
    pub trust_proxy: bool,
    /// The one header the proxy in front sets to the client's address, overwriting whatever the
    /// client sent (`HORIZON_TELEMETRY_CLIENT_IP_HEADER`, e.g. `cf-connecting-ip` behind Cloudflare). Its last
    /// comma-separated entry is used. Read only with `trust_proxy`; without it the TCP peer counts,
    /// which behind a proxy is the proxy, so every client shares one bucket (the server warns at
    /// start).
    pub client_ip_header: Option<String>,
    /// The website allowed to read the totals from a browser.
    pub allow_origin: String,
    /// Live count requests (pings and reads) an IP address may make an hour, with a burst of a
    /// tenth of it. A game pings once a minute, so the default lets ten play behind one address.
    pub live_per_hour: f64,
    /// How long a session counts after its last ping.
    pub live_window: Duration,
    /// Sessions the live count holds at most; a new one past that is refused.
    pub live_max_sessions: usize,
    /// Days the live count's minute samples are kept (`history`).
    pub live_minute_days: u32,
    /// Days its hourly totals are kept; at least 31, for the 30-day view. Daily ones stay.
    pub live_hour_days: u32,
    /// The official server, asked for its player count every minute (`history`'s `official`
    /// series); None asks nothing.
    pub official_server: Option<String>,
    /// Reports an address may send per hour.
    pub hub_posts_per_hour: f64,
    /// Reports from the game taken a day, from everyone (`POST /v1/report`).
    pub game_reports_per_day: u32,
    /// Reports one address may send a day, so one sender can't use up the daily cap.
    pub reports_per_address_per_day: u32,
    /// Days reports are kept (opened as issues long before).
    pub hub_keep_days: u32,
    /// The bearer token the protected export (`export`) wants; unset, it answers 404.
    pub export_token: Option<String>,
    /// Opens game reports as issues. Without a token, `POST /v1/report` answers 503.
    pub github_token: Option<String>,
    /// Where those issues go, `owner/name`.
    pub github_repo: String,
    /// `GET /v1/aggregate` and `/v1/benchmarks/summary` requests an IP address may make an hour (with a
    /// burst of a tenth of it): website visitors' browsers read them.
    pub reads_per_hour: f64,
    /// Totals built (cache misses of `/v1/aggregate`) an hour, from everyone: each one scans the window's
    /// daily totals on the blocking pool. Past it, a miss answers 503 until the bucket refills.
    pub aggregate_builds_per_hour: f64,
    /// The `days` values `/v1/aggregate` answers (`HORIZON_TELEMETRY_AGGREGATE_DAYS=7,30,90,366`); others
    /// get 400. None (unset) takes any value from 1 to 366, as before.
    pub aggregate_days: Option<Vec<u32>>,
}

/// The website: the browser origin answered by default, and where a game report's capture link must point.
pub(crate) const WEBSITE: &str = "https://playhorizon.dev";

impl Default for Config {
    fn default() -> Self {
        Self {
            retention_days: 180,
            min_install_days: 5,
            requests_per_hour: 60.0,
            items_per_day: 100,
            trust_proxy: false,
            client_ip_header: None,
            allow_origin: WEBSITE.into(),
            live_per_hour: 600.0,
            live_window: horizon_telemetry::live::WINDOW,
            live_max_sessions: 200_000,
            live_minute_days: 7,
            live_hour_days: 90,
            official_server: Some(horizon_telemetry::server_status::OFFICIAL_STATUS_ADDRESS.into()),
            hub_posts_per_hour: 20.0,
            game_reports_per_day: 20,
            reports_per_address_per_day: 3,
            hub_keep_days: 90,
            export_token: None,
            github_token: None,
            github_repo: "horizon-rust/horizon".into(),
            reads_per_hour: 600.0,
            aggregate_builds_per_hour: 600.0,
            aggregate_days: None,
        }
    }
}

impl Config {
    /// The defaults, with `HORIZON_TELEMETRY_RETENTION_DAYS`, `…_MIN_INSTALL_DAYS`,
    /// `…_REQUESTS_PER_HOUR`, `…_ITEMS_PER_DAY`, `…_TRUST_PROXY` (0 or 1), `…_ALLOW_ORIGIN`,
    /// `…_LIVE_PER_HOUR`, `…_LIVE_WINDOW_SECONDS`, `…_LIVE_MAX_SESSIONS`, `…_LIVE_MINUTE_DAYS`,
    /// `…_LIVE_HOUR_DAYS`, `…_OFFICIAL_SERVER` (`off` for none),
    /// `…_HUB_POSTS_PER_HOUR`, `…_GAME_REPORTS_PER_DAY`,
    /// `…_REPORTS_PER_ADDRESS_PER_DAY`, `…_HUB_KEEP_DAYS`, `…_GITHUB_TOKEN`,
    /// `…_GITHUB_REPO`, `…_READS_PER_HOUR`, `…_AGGREGATE_BUILDS_PER_HOUR` and `…_AGGREGATE_DAYS`, plus `TELEMETRY_EXPORT_TOKEN` (or `HORIZON_TELEMETRY_EXPORT_TOKEN`) for the
    /// protected export. An empty token counts as unset. A number or a switch that does not parse is an error.
    pub fn from_env() -> Result<Self, String> {
        Self::from_vars(|name| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()))
    }

    /// [`Config::from_env`] over any source of variables (the tests give a table). A number or a switch
    /// that is unset or empty keeps its default; one that does not parse is an error naming it, not the
    /// default kept without a word: `HORIZON_TELEMETRY_RETENTION_DAYS=30d` would keep rows for 180 days.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let var = |k: &str| get(&format!("HORIZON_TELEMETRY_{k}"));
        let secret = |k: &str| {
            var(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        fn number<T: std::str::FromStr>(
            get: &impl Fn(&str) -> Option<String>,
            name: &str,
            default: T,
        ) -> Result<T, String> {
            let name = format!("HORIZON_TELEMETRY_{name}");
            Ok(parsed(get(&name), &name, "a whole number")?.unwrap_or(default))
        }
        // The rates: a whole number or a fraction, never `inf` or `NaN`.
        let rate = |name: &str, default: f64| {
            let name = format!("HORIZON_TELEMETRY_{name}");
            match parsed::<f64>(get(&name), &name, "a number")? {
                Some(n) if n.is_finite() && n >= 0.0 => Ok(n),
                Some(n) => Err(format!("{name} is {n}: use a number from 0")),
                None => Ok(default),
            }
        };
        let trust_proxy = "HORIZON_TELEMETRY_TRUST_PROXY";
        let d = Self::default();
        Ok(Self {
            retention_days: number(&get, "RETENTION_DAYS", d.retention_days)?,
            min_install_days: number(&get, "MIN_INSTALL_DAYS", d.min_install_days)?,
            requests_per_hour: rate("REQUESTS_PER_HOUR", d.requests_per_hour)?,
            items_per_day: number(&get, "ITEMS_PER_DAY", d.items_per_day)?,
            trust_proxy: match parsed::<u8>(get(trust_proxy), trust_proxy, "0 or 1")? {
                None | Some(0) => false,
                Some(1) => true,
                Some(n) => return Err(format!("{trust_proxy} is {n}: use 0 or 1")),
            },
            client_ip_header: var("CLIENT_IP_HEADER").and_then(|v| header_name(&v)),
            allow_origin: var("ALLOW_ORIGIN").unwrap_or(d.allow_origin),
            live_per_hour: rate("LIVE_PER_HOUR", d.live_per_hour)?,
            live_window: Duration::from_secs(number(
                &get,
                "LIVE_WINDOW_SECONDS",
                d.live_window.as_secs(),
            )?),
            live_max_sessions: number(&get, "LIVE_MAX_SESSIONS", d.live_max_sessions)?,
            live_minute_days: number(&get, "LIVE_MINUTE_DAYS", d.live_minute_days)?,
            live_hour_days: number(&get, "LIVE_HOUR_DAYS", d.live_hour_days)?,
            official_server: match var("OFFICIAL_SERVER").as_deref().map(str::trim) {
                Some("" | "off") => None,
                Some(address) => Some(address.to_owned()),
                None => d.official_server,
            },
            hub_posts_per_hour: rate("HUB_POSTS_PER_HOUR", d.hub_posts_per_hour)?,
            game_reports_per_day: number(&get, "GAME_REPORTS_PER_DAY", d.game_reports_per_day)?,
            reports_per_address_per_day: number(
                &get,
                "REPORTS_PER_ADDRESS_PER_DAY",
                d.reports_per_address_per_day,
            )?,
            hub_keep_days: number(&get, "HUB_KEEP_DAYS", d.hub_keep_days)?,
            export_token: get("TELEMETRY_EXPORT_TOKEN")
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .or_else(|| secret("EXPORT_TOKEN")),
            github_token: secret("GITHUB_TOKEN"),
            github_repo: var("GITHUB_REPO").unwrap_or(d.github_repo),
            reads_per_hour: rate("READS_PER_HOUR", d.reads_per_hour)?,
            aggregate_builds_per_hour: rate(
                "AGGREGATE_BUILDS_PER_HOUR",
                d.aggregate_builds_per_hour,
            )?,
            aggregate_days: var("AGGREGATE_DAYS").and_then(|v| parse_days(&v)),
        })
    }
}

/// `text`, the variable `name`, as a `T`: None when unset or empty, an error naming it when it does not
/// parse.
fn parsed<T: std::str::FromStr>(
    text: Option<String>,
    name: &str,
    expected: &str,
) -> Result<Option<T>, String> {
    let text = text.unwrap_or_default();
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|_| format!("{name} is {text:?}: use {expected}"))
}

/// The address to listen on, from `HOST` and `PORT` as `get` gives them (`main.rs` gives the environment,
/// the tests a table). Unset or empty, `HOST` is `0.0.0.0` and `PORT` is 8080; a value that does not parse
/// is an error naming it, not the default kept without a word: `HOST=localhost` would listen on every
/// interface, where a client that reaches the port directly writes the header that
/// `HORIZON_TELEMETRY_TRUST_PROXY` counts.
pub fn listen_address(get: impl Fn(&str) -> Option<String>) -> Result<SocketAddr, String> {
    let host = parsed(get("HOST"), "HOST", "an IP address, such as 127.0.0.1")?;
    let port = parsed(get("PORT"), "PORT", "a port from 0 to 65535")?;
    Ok(SocketAddr::new(
        host.unwrap_or(IpAddr::from([0, 0, 0, 0])),
        port.unwrap_or(8080),
    ))
}

/// A header name as `HORIZON_TELEMETRY_CLIENT_IP_HEADER` gives it, lowercase; None when empty or not
/// a header name.
pub fn header_name(text: &str) -> Option<String> {
    let name = text.trim().to_ascii_lowercase();
    (!name.is_empty() && axum::http::HeaderName::from_bytes(name.as_bytes()).is_ok())
        .then_some(name)
}

impl Config {
    /// Why the client-address settings can't run, when they can't: `TRUST_PROXY=1` without the header
    /// would count every client as the proxy, one shared bucket, which stops intake and refuses
    /// players' deletion requests. `main.rs` refuses to start then, as the relay does without
    /// `RELAY_PROXY_FROM`, so a deployment missing the setting fails its health check instead of
    /// going live.
    pub fn client_ip_refusal(&self) -> Option<String> {
        (self.trust_proxy && self.client_ip_header.is_none()).then(|| {
            "HORIZON_TELEMETRY_TRUST_PROXY=1 needs HORIZON_TELEMETRY_CLIENT_IP_HEADER, the header your proxy \
             overwrites with the client's address (cf-connecting-ip behind Cloudflare, as the Dockerfile sets): without it \
             every client would count as the proxy and share one rate-limit bucket. Not starting."
                .into()
        })
    }

    /// What the client-address settings will do, when it isn't what they seem to ask for: printed at
    /// start (`main.rs`).
    pub fn client_ip_warning(&self) -> Option<String> {
        match (self.trust_proxy, &self.client_ip_header) {
            (false, Some(name)) => Some(format!(
                "HORIZON_TELEMETRY_CLIENT_IP_HEADER={name} is ignored without HORIZON_TELEMETRY_TRUST_PROXY=1: \
                 rate limits count the TCP peer"
            )),
            _ => None,
        }
    }
}

/// `7,30,90,366` as the `days` `/v1/aggregate` answers: None when empty or when any value isn't a
/// number from 1 to 366 (then every value is taken, and the server says so at start).
pub fn parse_days(text: &str) -> Option<Vec<u32>> {
    let days: Option<Vec<u32>> = text
        .split(',')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| d.parse().ok().filter(|d| (1..=366).contains(d)))
        .collect();
    days.filter(|d| !d.is_empty())
}

pub struct App {
    store: Mutex<Store>,
    config: Config,
    /// Tokens left and when they were counted, per client address.
    buckets: Mutex<Buckets>,
    /// The same for the live count's requests.
    live_buckets: Mutex<Buckets>,
    /// The same for the website's reads of the totals.
    read_buckets: Mutex<Buckets>,
    /// Totals built from the database, from everyone (`aggregate_builds_per_hour`).
    builds: Mutex<Bucketed<()>>,
    /// Who is playing now (`live`).
    live: Mutex<Live>,
    /// `GET /v1/live`'s answer and when it was made.
    live_cache: Mutex<Option<(Instant, String)>>,
    /// `GET /v1/live/history`'s answers by range, with when they were made.
    history_cache: Mutex<HashMap<(history::Series, history::Range), (Instant, String)>>,
    /// When the server started: the live count is whole only a window later.
    started: Instant,
    /// `/v1/aggregate` answers by `days`, with when they were made.
    cache: Mutex<HashMap<u32, (Instant, String)>>,
    /// `/v1/benchmarks/summary`'s answer and when it was made.
    summary_cache: Mutex<Option<(Instant, String)>>,
    /// Today, in days since 1970 (a test moves it).
    today: Box<dyn Fn() -> u32 + Send + Sync>,
    /// Key for hashing report senders' addresses, drawn at start and never stored.
    report_key: RandomState,
    /// Hourly report limits per hashed address.
    report_buckets: Mutex<Bucketed<u64>>,
    /// Reports queued today per hashed address.
    reports_sent: Mutex<intake::ReportsSent>,
    /// Opens game reports as GitHub issues. None without a token.
    filer: Option<Arc<Filer>>,
}

type Buckets = Bucketed<IpAddr>;

const CACHE_FOR: Duration = Duration::from_secs(600);

fn status(code: StatusCode, message: &str) -> Response {
    (code, message.to_owned()).into_response()
}

impl App {
    pub fn new(store: Store, config: Config) -> Arc<Self> {
        Self::with_clock(store, config, Box::new(horizon_telemetry::today))
    }

    pub fn with_clock(
        store: Store,
        config: Config,
        today: Box<dyn Fn() -> u32 + Send + Sync>,
    ) -> Arc<Self> {
        let filer = config
            .github_token
            .clone()
            .map(|token| Arc::from(github::github(config.github_repo.clone(), token)));
        Self::with_filer(store, config, today, filer)
    }

    /// [`Self::with_clock`] with game reports opened by `filer` (tests give their own).
    pub fn with_filer(
        store: Store,
        config: Config,
        today: Box<dyn Fn() -> u32 + Send + Sync>,
        filer: Option<Arc<Filer>>,
    ) -> Arc<Self> {
        let live = Live::new(config.live_window, config.live_max_sessions);
        Arc::new(Self {
            store: Mutex::new(store),
            config,
            buckets: Mutex::default(),
            live_buckets: Mutex::default(),
            read_buckets: Mutex::default(),
            builds: Mutex::default(),
            live: Mutex::new(live),
            live_cache: Mutex::default(),
            history_cache: Mutex::default(),
            started: Instant::now(),
            cache: Mutex::default(),
            summary_cache: Mutex::default(),
            today,
            report_key: RandomState::new(),
            report_buckets: Mutex::default(),
            reports_sent: Mutex::default(),
            filer,
        })
    }

    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes a token for `ip`; false when it has none left.
    fn allow(&self, ip: IpAddr) -> bool {
        take(&self.buckets, self.config.requests_per_hour, ip)
    }

    /// [`Self::allow`] for the live count's requests.
    fn allow_live(&self, ip: IpAddr) -> bool {
        take(&self.live_buckets, self.config.live_per_hour, ip)
    }

    /// [`Self::allow`] for the website's reads of the totals.
    fn allow_read(&self, ip: IpAddr) -> bool {
        take(&self.read_buckets, self.config.reads_per_hour, ip)
    }

    /// One more totals build from the database, from everyone; false past the hour's budget.
    fn allow_build(&self) -> bool {
        take(&self.builds, self.config.aggregate_builds_per_hour, ())
    }

    /// Checks and stores one batch's body (inflating it, then SQLite): blocking, so it runs on the
    /// blocking pool ([`blocking`]).
    fn store_batch(&self, body: &[u8]) -> Response {
        let batch = match batch::decode(body) {
            Ok(batch) => batch,
            Err(e) => return status(StatusCode::BAD_REQUEST, &e),
        };
        let today = (self.today)();
        let install = store::install_key(&batch.install_id).unwrap_or_default();
        let mut store = self.store();
        let sent = store.count_on(&install, today).unwrap_or(u32::MAX);
        if sent.saturating_add(batch.items.len() as u32) > self.config.items_per_day {
            return status(
                StatusCode::TOO_MANY_REQUESTS,
                "this install's daily limit is reached",
            );
        }
        match store.insert(&batch, today) {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => {
                eprintln!("horizon-telemetry-server: could not store a batch: {e}");
                status(StatusCode::SERVICE_UNAVAILABLE, "try again later")
            }
        }
    }

    fn live(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The address requests are counted under, for the rate limits only: kept in memory, never
    /// stored or logged. Behind a proxy (Cloudflare's tunnel) the TCP peer is the proxy, so with `trust_proxy`
    /// it is the last entry of the one configured header (`client_ip_header`), which the proxy
    /// overwrites. No other header is read: which one a client can't forge depends on the platform.
    /// An IPv6 client counts by its /64.
    fn client(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> IpAddr {
        let forwarded = self
            .config
            .client_ip_header
            .as_deref()
            .filter(|_| self.config.trust_proxy)
            .and_then(|name| headers.get(name)?.to_str().ok())
            .and_then(|value| value.rsplit(',').next()?.trim().parse().ok());
        rate_key(
            forwarded
                .or(peer.map(|p| p.ip()))
                .unwrap_or(IpAddr::from([0, 0, 0, 0])),
        )
    }

    /// The day an install's newest row came in, if it has any left.
    pub fn newest_day(&self, install: &[u8]) -> Option<u32> {
        self.store().newest_day(install).ok().flatten()
    }

    /// Drops the cached public answers (after a deletion or expiry).
    fn forget_cached(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *self.summary_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Writes down the live count as this minute's (`history`), once the server has run a whole
    /// window: before that, games that play haven't all pinged it yet. True when it did.
    pub fn record_live(&self) -> rusqlite::Result<bool> {
        if self.started.elapsed() < self.config.live_window {
            return Ok(false);
        }
        let count = self.live().count(Instant::now());
        self.record_sample(
            history::Series::Players,
            unix_now(),
            &history::Sample::of(&count),
        )
    }

    /// Asks the official server for its player count (a status ping, blocking, at most 5 seconds
    /// a step) and writes it down as this minute's. False when there is no official server or it
    /// didn't answer: that minute stays empty.
    pub fn record_official(&self) -> rusqlite::Result<bool> {
        const MAX_OFFICIAL_PLAYERS: u64 = 1_000_000;
        let Some(address) = &self.config.official_server else {
            return Ok(false);
        };
        let unix = unix_now();
        match horizon_telemetry::server_status::players(address, Duration::from_secs(5)) {
            // No real server has more; a larger number is a bad answer, not a count (it would wrap
            // negative as i64 or overflow the history's SUM).
            Ok(players) if players.online > MAX_OFFICIAL_PLAYERS => Ok(false),
            Ok(players) => {
                let sample = history::Sample {
                    playing: players.online,
                    ..history::Sample::default()
                };
                self.record_sample(history::Series::Official, unix, &sample)
            }
            Err(_) => Ok(false),
        }
    }

    /// Writes down `sample` as `series`' count of the minute holding `unix` (seconds). False when
    /// that minute has one already.
    pub fn record_sample(
        &self,
        series: history::Series,
        unix: i64,
        sample: &history::Sample,
    ) -> rusqlite::Result<bool> {
        self.store().record_live(series, unix, sample)
    }

    /// Daily upkeep: totals rebuilt, expired rows removed, idle rate-limit entries and live
    /// sessions forgotten, old reports removed. Reports still waiting for
    /// their issue are [`Self::file_pending`]'s.
    pub fn maintain(&self) -> rusqlite::Result<usize> {
        let oldest = (self.today)().saturating_sub(self.config.retention_days);
        let removed = self.store().expire(oldest)?;
        self.expire_intake()?;
        self.forget_reports_sent();
        forget_idle(&self.report_buckets);
        for buckets in [&self.buckets, &self.live_buckets, &self.read_buckets] {
            forget_idle(buckets);
        }
        self.live().forget_expired(Instant::now());
        self.store().prune_live(
            unix_now(),
            self.config.live_minute_days,
            self.config.live_hour_days.max(31),
        )?;
        if removed > 0 {
            self.forget_cached();
        }
        Ok(removed)
    }
}

fn forget_idle<K>(buckets: &Mutex<Bucketed<K>>) {
    buckets
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, (_, at)| at.elapsed() < Duration::from_secs(3600));
}

/// Most addresses one rate-limit map holds (a few tens of bytes each: about 15 MB at the cap).
const MAX_BUCKETS: usize = 200_000;

/// Takes a token for `key` from its bucket in `buckets` (`per_hour`, bursts of a tenth of it);
/// false when it has none left. A map at its cap drops the buckets that have refilled (they are
/// the same as a new one) and, if that frees nothing, turns new addresses away until the upkeep
/// or time does: `maintain` runs only every few minutes, a big IPv6 range makes keys faster.
fn take<K: Hash + Eq>(buckets: &Mutex<Bucketed<K>>, per_hour: f64, key: K) -> bool {
    take_capped(buckets, per_hour, key, MAX_BUCKETS)
}

/// A map of token buckets by key, and when a full map last looked for buckets that had refilled.
#[derive(Debug)]
pub(crate) struct Bucketed<K> {
    map: HashMap<K, (f64, Instant)>,
    swept: Option<Instant>,
}

impl<K> Default for Bucketed<K> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            swept: None,
        }
    }
}

impl<K> std::ops::Deref for Bucketed<K> {
    type Target = HashMap<K, (f64, Instant)>;
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl<K> std::ops::DerefMut for Bucketed<K> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.map
    }
}

/// How often a full map looks over all its buckets for refilled ones: the look is as long as the
/// map, and the map's lock is held for it.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

fn take_capped<K: Hash + Eq>(
    buckets: &Mutex<Bucketed<K>>,
    per_hour: f64,
    key: K,
    max: usize,
) -> bool {
    let rate = per_hour / 3600.0;
    let burst = (per_hour / 10.0).max(1.0);
    let mut buckets = buckets.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if buckets.map.len() >= max && !buckets.map.contains_key(&key) {
        // Requests for new keys against a full map would each look over the whole of it: once a
        // second is enough, as the buckets refill over minutes.
        if buckets
            .swept
            .is_some_and(|at| now.duration_since(at) < SWEEP_EVERY)
        {
            return false;
        }
        buckets.swept = Some(now);
        buckets.map.retain(|_, (tokens, at)| {
            *tokens + now.duration_since(*at).as_secs_f64() * rate < burst
        });
        if buckets.map.len() >= max {
            return false;
        }
    }
    let buckets = &mut buckets.map;
    let (tokens, at) = buckets.entry(key).or_insert((burst, now));
    *tokens = (*tokens + now.duration_since(*at).as_secs_f64() * rate).min(burst);
    *at = now;
    if *tokens < 1.0 {
        return false;
    }
    *tokens -= 1.0;
    true
}

/// The address a client's requests count under: IPv4 (an IPv4-mapped IPv6 address as IPv4 too),
/// or an IPv6 address's /64, which one home or host holds whole, so addresses rotated inside it
/// don't get fresh buckets.
fn rate_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
        v4 => v4,
    }
}

/// Runs `f` on tokio's blocking pool: SQLite calls (and the work around them) block, and the server
/// has two async workers, so two slow calls on them would stall every handler, `/healthz` included.
/// A task that panicked answers 503.
pub async fn blocking<T: Send + 'static>(
    app: &Arc<App>,
    f: impl FnOnce(&App) -> T + Send + 'static,
) -> Result<T, Box<Response>> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || f(&app))
        .await
        .map_err(|e| {
            eprintln!("horizon-telemetry-server: a blocking task failed: {e}");
            Box::new(status(StatusCode::SERVICE_UNAVAILABLE, "try again later"))
        })
}

fn peer(req: &Request) -> Option<SocketAddr> {
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0)
}

async fn receive(State(app): State<Arc<App>>, req: Request) -> Response {
    let ip = app.client(req.headers(), peer(&req));
    if !app.allow(ip) {
        return status(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let zstd = req
        .headers()
        .get(header::CONTENT_ENCODING)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"zstd"));
    if !zstd {
        return status(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send zstd (Content-Encoding: zstd)",
        );
    }
    let Ok(body) = axum::body::to_bytes(req.into_body(), batch::MAX_COMPRESSED).await else {
        return status(StatusCode::PAYLOAD_TOO_LARGE, "a batch is at most 256 KiB");
    };
    blocking(&app, move |app| app.store_batch(&body))
        .await
        .unwrap_or_else(|r| *r)
}

async fn forget(State(app): State<Arc<App>>, Path(id): Path<String>, req: Request) -> Response {
    if !app.allow(app.client(req.headers(), peer(&req))) {
        return status(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let Some(install) = store::install_key(&id) else {
        return status(StatusCode::BAD_REQUEST, "not an install ID");
    };
    // Knowing the install ID is not enough: the install proves it is its own with the delete
    // secret it kept locally (`Authorization: Bearer <secret>`), hashed here and compared
    // against the hash its batches carried. A missing or wrong one deletes nothing, and a
    // missing one is never read as the empty secret.
    let presented = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|secret| !secret.is_empty());
    let proof = presented.map(horizon_telemetry::consent::delete_digest);
    let deleted = match blocking(&app, move |app| {
        app.store()
            .delete_install(&install, proof.as_ref().map(|p| &p[..]))
    })
    .await
    {
        Ok(deleted) => deleted,
        Err(response) => return *response,
    };
    match deleted {
        Ok(store::Deleted::Refused) => status(
            StatusCode::FORBIDDEN,
            "a valid delete secret (Authorization: Bearer ...) is required",
        ),
        // Nothing of that install: the cached totals still hold, so a made-up ID costs no rebuild.
        Ok(store::Deleted::Gone(0)) => StatusCode::NO_CONTENT.into_response(),
        Ok(store::Deleted::Gone(_)) => {
            app.forget_cached();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => {
            eprintln!("horizon-telemetry-server: could not delete an install: {e}");
            status(StatusCode::SERVICE_UNAVAILABLE, "try again later")
        }
    }
}

#[derive(serde::Deserialize)]
struct Window {
    days: Option<u32>,
}

async fn aggregate(
    State(app): State<Arc<App>>,
    Query(window): Query<Window>,
    req: Request,
) -> Response {
    if !app.allow_read(app.client(req.headers(), peer(&req))) {
        return status(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let asked = window.days.unwrap_or(30);
    let days = match &app.config.aggregate_days {
        Some(allowed) if allowed.contains(&asked) => asked,
        Some(allowed) => {
            let list: Vec<String> = allowed.iter().map(u32::to_string).collect();
            return status(
                StatusCode::BAD_REQUEST,
                &format!("days: one of {}", list.join(", ")),
            );
        }
        None => asked.clamp(1, 366),
    };
    let cached = app
        .cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&days)
        .filter(|(at, _)| at.elapsed() < CACHE_FOR)
        .map(|(_, json)| json.clone());
    let json = match cached {
        Some(json) => json,
        None => {
            if !app.allow_build() {
                return status(StatusCode::SERVICE_UNAVAILABLE, "try again in a minute");
            }
            let made = blocking(&app, move |app| {
                let to = (app.today)();
                app.store()
                    .aggregate(to + 1 - days.min(to + 1), to, app.config.min_install_days)
                    .map(|value| value.to_string())
            })
            .await;
            match made {
                Ok(Ok(json)) => {
                    app.cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(days, (Instant::now(), json.clone()));
                    json
                }
                Ok(Err(e)) => {
                    eprintln!("horizon-telemetry-server: could not build the totals: {e}");
                    return status(StatusCode::SERVICE_UNAVAILABLE, "try again later");
                }
                Err(response) => return *response,
            }
        }
    };
    json_response(&app, json, CACHE_FOR.as_secs())
}

/// `GET /v1/benchmarks/summary`: players' benchmark groups (`summary`), made again at most every
/// ten minutes.
async fn benchmarks(State(app): State<Arc<App>>, req: Request) -> Response {
    if !app.allow_read(app.client(req.headers(), peer(&req))) {
        return status(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let cached = app
        .summary_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(at, _)| at.elapsed() < CACHE_FOR)
        .map(|(_, json)| json.clone());
    let json = match cached {
        Some(json) => json,
        None => {
            let made = blocking(&app, |app| {
                let oldest = (app.today)().saturating_sub(app.config.retention_days);
                app.store().benchmark_uploads(oldest).map(|uploads| {
                    summary::summary(&uploads, summary::MIN_INSTALLS, &utc_now()).to_string()
                })
            })
            .await;
            let json = match made {
                Ok(Ok(json)) => json,
                Ok(Err(e)) => {
                    eprintln!("horizon-telemetry-server: could not read the benchmarks: {e}");
                    return status(StatusCode::SERVICE_UNAVAILABLE, "try again later");
                }
                Err(response) => return *response,
            };
            *app.summary_cache.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((Instant::now(), json.clone()));
            json
        }
    };
    json_response(&app, json, CACHE_FOR.as_secs())
}

/// Now in seconds since 1970.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Now as `YYYY-MM-DDTHH:MM:SSZ`.
fn utc_now() -> String {
    let secs = unix_now() as u64;
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Days since 1970 to a civil date (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// `POST /v1/live`: one "I'm playing". 204, or 400 for a bad ping, 413 for one too large, 429
/// over the address's limit, 503 when the table is full.
async fn ping(State(app): State<Arc<App>>, req: Request) -> Response {
    if !app.allow_live(app.client(req.headers(), peer(&req))) {
        return status(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let Ok(body) = axum::body::to_bytes(req.into_body(), MAX_PING_BYTES).await else {
        return status(StatusCode::PAYLOAD_TOO_LARGE, "a ping is at most 512 bytes");
    };
    let ping: Ping = match serde_json::from_slice(&body) {
        Ok(ping) => ping,
        Err(e) => return status(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    if let Err(e) = ping.check() {
        return status(StatusCode::BAD_REQUEST, e);
    }
    match app.live().ping(&ping, Instant::now()) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(live::Full) => status(StatusCode::SERVICE_UNAVAILABLE, "try again later"),
    }
}

/// `GET /v1/live`: the exact live count (`horizon_telemetry::live::Count`), made again at
/// most every eighth of the window.
async fn playing(State(app): State<Arc<App>>, req: Request) -> Response {
    if !app.allow_live(app.client(req.headers(), peer(&req))) {
        return status(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let fresh_for = app.config.live_window / 8;
    let json = {
        let mut cache = app.live_cache.lock().unwrap_or_else(|e| e.into_inner());
        match &*cache {
            Some((at, json)) if at.elapsed() < fresh_for => json.clone(),
            _ => {
                let json =
                    serde_json::to_string(&app.live().count(Instant::now())).unwrap_or_default();
                *cache = Some((Instant::now(), json.clone()));
                json
            }
        }
    };
    json_response(&app, json, fresh_for.as_secs())
}

#[derive(serde::Deserialize)]
struct HistoryQuery {
    range: Option<String>,
    series: Option<String>,
}

/// How long a history answer is reused: a new sample comes each minute.
const HISTORY_FOR: Duration = Duration::from_secs(60);

/// `GET /v1/live/history?range=24h|7d|30d|all&series=players|official` (default 24h, players):
/// the live count, or the official server's, over time (`history::History`), made again at most
/// every minute. 400 for another range or series.
async fn live_history(
    State(app): State<Arc<App>>,
    Query(query): Query<HistoryQuery>,
    req: Request,
) -> Response {
    if !app.allow_live(app.client(req.headers(), peer(&req))) {
        return status(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    }
    let Some(range) = history::Range::parse(query.range.as_deref().unwrap_or("24h")) else {
        return status(StatusCode::BAD_REQUEST, "range: 24h, 7d, 30d or all");
    };
    let Some(series) = history::Series::parse(query.series.as_deref().unwrap_or("players")) else {
        return status(StatusCode::BAD_REQUEST, "series: players or official");
    };
    let cached = app
        .history_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(series, range))
        .filter(|(at, _)| at.elapsed() < HISTORY_FOR)
        .map(|(_, json)| json.clone());
    let json = match cached {
        Some(json) => json,
        None => match blocking(&app, move |app| {
            app.store()
                .live_history(series, range, unix_now())
                .map(|history| serde_json::to_string(&history).unwrap_or_default())
        })
        .await
        {
            Ok(Ok(json)) => {
                app.history_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((series, range), (Instant::now(), json.clone()));
                json
            }
            Ok(Err(e)) => {
                eprintln!("horizon-telemetry-server: could not read the live history: {e}");
                return status(StatusCode::SERVICE_UNAVAILABLE, "try again later");
            }
            Err(response) => return *response,
        },
    };
    json_response(&app, json, HISTORY_FOR.as_secs())
}

fn json_response(app: &App, json: String, max_age: u64) -> Response {
    let origin =
        HeaderValue::from_str(&app.config.allow_origin).unwrap_or(HeaderValue::from_static("*"));
    let cache = HeaderValue::from_str(&format!("public, max-age={max_age}"))
        .unwrap_or(HeaderValue::from_static("no-cache"));
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::CACHE_CONTROL, cache),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, origin),
        ],
        json,
    )
        .into_response()
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/v1/batch", post(receive))
        .route("/v1/live", post(ping).get(playing))
        .route("/v1/live/history", get(live_history))
        .route("/v1/installs/{id}", delete(forget))
        .route("/v1/aggregate", get(aggregate))
        .route("/v1/benchmarks/summary", get(benchmarks))
        .route("/v1/export/benchmarks", get(export::benchmarks))
        .route("/v1/export/hardware", get(export::hardware))
        .route("/v1/report", post(intake::game))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    /// A `HOST` or `PORT` that is set and does not parse is an error naming it and the value, not the
    /// default: `HOST=localhost` listened on every interface.
    #[test]
    fn a_setting_that_does_not_parse_is_refused() {
        for (name, value) in [
            ("RETENTION_DAYS", "30d"),
            ("HUB_KEEP_DAYS", "-1"),
            ("ITEMS_PER_DAY", "1.5"),
            ("LIVE_MAX_SESSIONS", "200 000"),
            ("REQUESTS_PER_HOUR", "60/h"),
            ("READS_PER_HOUR", "NaN"),
            ("LIVE_PER_HOUR", "-5"),
            ("TRUST_PROXY", "true"),
            ("TRUST_PROXY", "2"),
        ] {
            let name = format!("HORIZON_TELEMETRY_{name}");
            let error = Config::from_vars(|n| (n == name).then(|| value.to_string())).err();
            assert!(error.is_some_and(|e| e.contains(&name)), "{name}={value}");
        }
        let with = |name: &'static str, value: &'static str| {
            Config::from_vars(move |n| (n == name).then(|| value.to_string())).unwrap()
        };
        assert_eq!(
            with("HORIZON_TELEMETRY_RETENTION_DAYS", " 30 ").retention_days,
            30
        );
        assert_eq!(
            with("HORIZON_TELEMETRY_RETENTION_DAYS", "").retention_days,
            180
        );
        assert_eq!(
            with("HORIZON_TELEMETRY_REQUESTS_PER_HOUR", "0.5").requests_per_hour,
            0.5
        );
        assert!(with("HORIZON_TELEMETRY_TRUST_PROXY", "1").trust_proxy);
        assert!(!with("HORIZON_TELEMETRY_TRUST_PROXY", "0").trust_proxy);
    }

    #[test]
    fn a_listen_address_that_does_not_parse_is_refused() {
        for (name, value) in [
            ("HOST", "localhost"),
            ("HOST", "127.0.0.1:8182"),
            ("HOST", "127.0.0.l"),
            ("PORT", "http"),
            ("PORT", "65536"),
            ("PORT", "-1"),
        ] {
            let error =
                super::listen_address(|n| (n == name).then(|| value.to_string())).unwrap_err();
            assert!(
                error.starts_with(&format!("{name} is ")) && error.contains(value),
                "{error}"
            );
        }
        // Values that parse apply, spaces around them are ignored, and an unset or empty one keeps
        // its default.
        let from = |vars: &'static [(&str, &str)]| {
            super::listen_address(move |n| {
                vars.iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| v.to_string())
            })
            .unwrap()
        };
        let address = |ip: [u8; 4], port| std::net::SocketAddr::from((ip, port));
        assert_eq!(from(&[]), address([0, 0, 0, 0], 8080));
        assert_eq!(
            from(&[("HOST", "127.0.0.1"), ("PORT", "8182")]),
            address([127, 0, 0, 1], 8182)
        );
        assert_eq!(
            from(&[("HOST", " 10.0.0.7 "), ("PORT", "")]),
            address([10, 0, 0, 7], 8080)
        );
        assert_eq!(
            from(&[("HOST", "  "), ("PORT", " 9000 ")]),
            address([0, 0, 0, 0], 9000)
        );
        assert_eq!(
            from(&[("HOST", "::1")]),
            std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 8080))
        );
    }

    #[test]
    fn a_full_bucket_map_stops_growing() {
        let buckets = Mutex::new(Bucketed::default());
        // Two buckets' worth of addresses against a cap of two: the third is turned away, not stored.
        assert!(take_capped(&buckets, 3600.0, 1u32, 2));
        assert!(take_capped(&buckets, 3600.0, 2u32, 2));
        assert!(!take_capped(&buckets, 3600.0, 3u32, 2));
        assert_eq!(buckets.lock().unwrap().len(), 2);
        // Known addresses still count as before.
        assert!(take_capped(&buckets, 3600.0, 1u32, 2));
        // A refilled bucket is the same as none: it makes room.
        buckets.lock().unwrap().get_mut(&2).unwrap().1 -= Duration::from_secs(3600);
        // The full map looked over its buckets just now (the refusal above): it does not again within
        // the second, so a flood of new keys does not make every request scan it.
        assert!(!take_capped(&buckets, 3600.0, 3u32, 2));
        buckets.lock().unwrap().swept = Instant::now().checked_sub(SWEEP_EVERY);
        assert!(take_capped(&buckets, 3600.0, 3u32, 2));
        assert_eq!(buckets.lock().unwrap().len(), 2);
    }

    use super::*;

    #[test]
    fn ipv6_rates_count_by_64() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        // Rotated inside a /64: one key. Another /64: another key.
        assert_eq!(rate_key(ip("2001:db8::1")), rate_key(ip("2001:db8::99")));
        assert_ne!(rate_key(ip("2001:db8::1")), rate_key(ip("2001:db8:1::1")));
        // IPv4-mapped counts as the IPv4 it is.
        assert_eq!(
            rate_key(ip("::ffff:203.0.113.7")),
            IpAddr::from([203, 0, 113, 7])
        );
        // Plain IPv4 unchanged.
        assert_eq!(rate_key(ip("203.0.113.8")), IpAddr::from([203, 0, 113, 8]));
    }
}
