//! The database: one SQLite file, kept small.
//!
//! - `systems`: each distinct machine description once. Rows point at it, so a CPU and GPU
//!   name isn't stored again with every session. `extra` holds the later hardware fields
//!   (cores, clocks, GPU maker and kind, VRAM, drive, screen, power, form) as JSON.
//! - `perf`: one row per play session, in columns. A frame or tick summary is an 80-byte blob
//!   ([`pack`]), not JSON; `slow_frames` (the frames of 250 ms or more by the step they spent
//!   their time in) is JSON, empty for most sessions.
//! - `reports`: crash and bug reports and benchmark uploads, their `data` zstd-compressed.
//! - `install_secrets`: per install, the SHA-256 of its delete secret (from its batches),
//!   so `DELETE` can require the secret itself; the secret never reaches the server.
//! - `perf_daily`: the anonymous totals per day, version, OS, GPU vendor and render distance
//!   that `/v1/aggregate` reads. Rebuilt from `perf` when a day changes (new sessions, a
//!   deletion), and kept after the raw rows expire.
//! - `perf_breakdown_daily` and `perf_slow_frames_daily`: the day's hardware-class and
//!   slow-frame totals beside `perf_daily`, including the day's distinct installs per cell
//!   (length-prefixed binary) so window counts and `k` filters stay exact. Rebuilt with the
//!   day and dropped with its raw rows when they expire; `perf` triggers clear a day's
//!   summaries on raw deletion and a `perf_summary_dirty` marker reconciles rolled-back writes.
//!
//! - `live_minute`, `live_hour`, `live_day`: the live count over time (`history`).
//!
//! Dates are the day the server received an item (days since 1970, UTC). The sender's IP
//! address is never stored.
use std::collections::{HashMap, HashSet};

use horizon_telemetry::Kind;
use horizon_telemetry::batch::Batch;
use horizon_telemetry::payload::{BUCKET_EDGES_MS, Payload, Summary, System};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const BUCKETS: usize = BUCKET_EDGES_MS.len() + 1;

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
CREATE TABLE IF NOT EXISTS systems (
    id INTEGER PRIMARY KEY,
    os TEXT NOT NULL, os_version TEXT NOT NULL, arch TEXT NOT NULL, cpu TEXT NOT NULL,
    threads INTEGER NOT NULL, ram_gb INTEGER NOT NULL,
    gpu TEXT NOT NULL, driver TEXT NOT NULL, backend TEXT NOT NULL, extra TEXT NOT NULL DEFAULT '{}',
    UNIQUE (os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend, extra)
);
CREATE TABLE IF NOT EXISTS perf (
    install BLOB NOT NULL, day INTEGER NOT NULL, version TEXT NOT NULL, system INTEGER NOT NULL,
    render_distance INTEGER NOT NULL, simulation_distance INTEGER NOT NULL, max_fps INTEGER NOT NULL,
    vsync INTEGER NOT NULL, fullscreen INTEGER NOT NULL, graphics TEXT NOT NULL,
    seconds INTEGER NOT NULL, frames BLOB NOT NULL, ticks BLOB,
    peak_ram_mb INTEGER NOT NULL, to_title_ms INTEGER, to_world_ms INTEGER, slow_frames TEXT
);
CREATE INDEX IF NOT EXISTS perf_install ON perf (install);
CREATE INDEX IF NOT EXISTS perf_day ON perf (day);
CREATE TABLE IF NOT EXISTS reports (
    install BLOB NOT NULL, day INTEGER NOT NULL, kind INTEGER NOT NULL, version TEXT NOT NULL,
    system INTEGER, body BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS reports_install ON reports (install);
CREATE INDEX IF NOT EXISTS reports_kind_day ON reports (kind, day);
CREATE TABLE IF NOT EXISTS perf_daily (
    day INTEGER NOT NULL, version TEXT NOT NULL, os TEXT NOT NULL, gpu_vendor TEXT NOT NULL,
    render_distance INTEGER NOT NULL,
    sessions INTEGER NOT NULL, installs INTEGER NOT NULL, seconds INTEGER NOT NULL,
    buckets TEXT NOT NULL, p50_sum REAL NOT NULL, p99_sum REAL NOT NULL,
    PRIMARY KEY (day, version, os, gpu_vendor, render_distance)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS dirty (day INTEGER PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS install_secrets (
    install BLOB PRIMARY KEY, hash BLOB NOT NULL
) WITHOUT ROWID;
";

fn kind_code(kind: Kind) -> i64 {
    match kind {
        Kind::Perf => 0,
        Kind::Crash => 1,
        Kind::Bug => 2,
        Kind::Benchmark => 3,
    }
}

/// An install ID as 16 bytes.
pub fn install_key(id: &str) -> Option<Vec<u8>> {
    horizon_telemetry::consent::is_install_id(id).then(|| {
        (0..16)
            .map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).unwrap_or(0))
            .collect()
    })
}

/// A delete hash (`consent::delete_hash_hex`) as its 32 bytes; None when it isn't one.
pub fn delete_hash_key(hash: &str) -> Option<Vec<u8>> {
    horizon_telemetry::consent::is_delete_hash(hash).then(|| {
        (0..32)
            .map(|i| u8::from_str_radix(&hash[2 * i..2 * i + 2], 16).unwrap_or(0))
            .collect()
    })
}

/// Whether two digests are equal, without stopping at the first differing byte.
fn digest_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = u8::from(a.len() != b.len());
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// The outcome of [`Store::delete_install`].
pub enum Deleted {
    /// This many rows went (0: the install had none, so nothing changed).
    Gone(usize),
    /// No valid proof: nothing was deleted and the stored hash stays.
    Refused,
}

/// A summary as 80 bytes: the count, four percentiles, then the 14 buckets, little-endian.
pub fn pack(s: &Summary) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + 16 + 4 * BUCKETS);
    out.extend(s.count.to_le_bytes());
    for ms in [s.p50_ms, s.p95_ms, s.p99_ms, s.max_ms] {
        out.extend(ms.to_le_bytes());
    }
    for i in 0..BUCKETS {
        out.extend(s.buckets.get(i).copied().unwrap_or(0).to_le_bytes());
    }
    out
}

pub fn unpack(bytes: &[u8]) -> Option<Summary> {
    if bytes.len() != 8 + 16 + 4 * BUCKETS {
        return None;
    }
    let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap_or_default());
    let f32_at = |i: usize| f32::from_bits(u32_at(i));
    Some(Summary {
        count: u64::from_le_bytes(bytes[..8].try_into().ok()?),
        p50_ms: f32_at(8),
        p95_ms: f32_at(12),
        p99_ms: f32_at(16),
        max_ms: f32_at(20),
        buckets: (0..BUCKETS).map(|i| u32_at(24 + 4 * i)).collect(),
    })
}

/// The GPU's maker, the one GPU detail the public totals group by.
pub fn gpu_vendor(gpu: &str) -> &'static str {
    let gpu = gpu.to_ascii_lowercase();
    [
        ("apple", "apple"),
        ("nvidia", "nvidia"),
        ("geforce", "nvidia"),
        ("radeon", "amd"),
        ("amd", "amd"),
        ("intel", "intel"),
        ("adreno", "qualcomm"),
        ("llvmpipe", "software"),
    ]
    .into_iter()
    .find(|(needle, _)| gpu.contains(needle))
    .map_or(if gpu.is_empty() { "unknown" } else { "other" }, |(_, v)| v)
}

/// A hardware-class cell's daily sums, with the distinct installs that contributed.
#[derive(Default)]
struct BreakdownCell {
    installs: HashSet<Vec<u8>>,
    sessions: u64,
    seconds: u64,
    p50_sum: f64,
    p99_sum: f64,
}

/// A slow-frame step's daily sums, with the distinct installs that reported it.
#[derive(Default)]
struct SlowStep {
    frames: u64,
    sessions: u64,
    installs: HashSet<Vec<u8>>,
    frame_max_ms: f32,
    span_max_ms: f32,
}

/// Distinct installs as length-prefixed bytes: compact for the daily cells and exact across
/// days (an install playing several days counts once).
fn pack_installs(installs: &HashSet<Vec<u8>>) -> Vec<u8> {
    let mut sorted: Vec<&[u8]> = installs.iter().map(Vec::as_slice).collect();
    sorted.sort_unstable();
    let mut out = Vec::with_capacity(sorted.iter().map(|i| 4 + i.len()).sum());
    for install in sorted {
        out.extend((install.len() as u32).to_le_bytes());
        out.extend(install);
    }
    out
}

fn unpack_installs_into(mut bytes: &[u8], out: &mut HashSet<Vec<u8>>) {
    while bytes.len() >= 4 {
        let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        bytes = &bytes[4..];
        if bytes.len() < len {
            break;
        }
        let (install, rest) = bytes.split_at(len);
        out.insert(install.to_vec());
        bytes = rest;
    }
}

/// The migration marker and tables for the daily breakdown/slow-frame summaries. Created and
/// seeded in one transaction so an interrupted open cannot leave the tables present without
/// queuing the historical days.
const DAILY_BREAKDOWN_MIGRATION: &str = "perf_breakdown_daily_v1";

fn migrate_daily_breakdowns(db: &mut Connection) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    // Checked before CREATE ... IF NOT EXISTS: a marker with a table, trigger, or the dirty table
    // missing means a partial rollback, manual cleanup, or an upgrade from the pre-trigger
    // build, so the retained days must be seeded again.
    let ready_before: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'perf_breakdown_daily')
            AND EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'perf_slow_frames_daily')
            AND EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'perf_summary_dirty')
            AND EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = 'perf_summary_insert')
            AND EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = 'perf_summary_delete')",
        [],
        |r| r.get(0),
    )?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            name TEXT PRIMARY KEY
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS perf_breakdown_daily (
            day INTEGER NOT NULL, dim INTEGER NOT NULL, class TEXT NOT NULL,
            sessions INTEGER NOT NULL, seconds INTEGER NOT NULL,
            p50_sum REAL NOT NULL, p99_sum REAL NOT NULL, installs BLOB NOT NULL,
            PRIMARY KEY (day, dim, class)
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS perf_slow_frames_daily (
            day INTEGER NOT NULL, version TEXT NOT NULL, span TEXT NOT NULL,
            frames INTEGER NOT NULL, sessions INTEGER NOT NULL,
            frame_max_ms REAL NOT NULL, span_max_ms REAL NOT NULL, installs BLOB NOT NULL,
            PRIMARY KEY (day, version, span)
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS perf_summary_dirty (
            day INTEGER PRIMARY KEY
        ) WITHOUT ROWID;
        -- When an older build rolls back onto this database it rebuilds only perf_daily and
        -- tears its own dirty table. These triggers hand a deleted day's summaries to the next
        -- new build at once (no install IDs stay after a rollback deletion or expiry) and mark
        -- every inserted or deleted day so the next new build reconciles it.
        CREATE TRIGGER IF NOT EXISTS perf_summary_insert AFTER INSERT ON perf BEGIN
            INSERT OR IGNORE INTO perf_summary_dirty (day) VALUES (NEW.day);
        END;
        CREATE TRIGGER IF NOT EXISTS perf_summary_delete AFTER DELETE ON perf BEGIN
            DELETE FROM perf_breakdown_daily WHERE day = OLD.day;
            DELETE FROM perf_slow_frames_daily WHERE day = OLD.day;
            INSERT OR IGNORE INTO perf_summary_dirty (day) VALUES (OLD.day);
        END;",
    )?;
    let applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE name = ?1)",
        [DAILY_BREAKDOWN_MIGRATION],
        |r| r.get(0),
    )?;
    if !applied || !ready_before {
        tx.execute(
            "INSERT OR IGNORE INTO dirty (day) SELECT DISTINCT day FROM perf",
            [],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO schema_migrations (name) VALUES (?1)",
            [DAILY_BREAKDOWN_MIGRATION],
        )?;
    }
    // Summaries never outlive their raw day; this also clears days left behind by a rolled-back
    // build expiring or deleting before the triggers existed.
    tx.execute_batch(
        "DELETE FROM perf_breakdown_daily WHERE day NOT IN (SELECT DISTINCT day FROM perf);
         DELETE FROM perf_slow_frames_daily WHERE day NOT IN (SELECT DISTINCT day FROM perf);
         DELETE FROM perf_summary_dirty WHERE day NOT IN (SELECT DISTINCT day FROM perf);",
    )?;
    tx.commit()
}

pub struct Store {
    pub(crate) db: Connection,
}

impl Store {
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        let mut db = Connection::open(path)?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(crate::intake::SCHEMA)?;
        db.execute_batch(crate::history::SCHEMA)?;
        migrate(&mut db)?;
        migrate_daily_breakdowns(&mut db)?;
        Ok(Self { db })
    }

    /// How many items an install has sent on `day`.
    pub fn count_on(&self, install: &[u8], day: u32) -> rusqlite::Result<u32> {
        self.db.query_row(
            "SELECT (SELECT count(*) FROM perf WHERE install = ?1 AND day = ?2)
                  + (SELECT count(*) FROM reports WHERE install = ?1 AND day = ?2)",
            params![install, day],
            |r| r.get(0),
        )
    }

    /// Keeps a decoded batch, received on `day`.
    pub fn insert(&mut self, batch: &Batch, day: u32) -> rusqlite::Result<()> {
        let install = install_key(&batch.install_id).unwrap_or_default();
        let tx = self.db.transaction()?;
        // The first hash an install registers sticks: batches are unauthenticated by design,
        // so a later batch could otherwise replace the owner's hash with its own. The hash of
        // the empty secret never registers: it is the one "secret" anyone can present.
        if let Some(hash) = delete_hash_key(&batch.delete_hash)
            && !digest_eq(&hash, &horizon_telemetry::consent::delete_digest(""))
        {
            tx.execute(
                "INSERT OR IGNORE INTO install_secrets (install, hash) VALUES (?1, ?2)",
                params![install, hash],
            )?;
        }
        for item in &batch.items {
            match &item.payload {
                Payload::Perf(p) => {
                    let system = system_id(&tx, &p.system)?;
                    tx.execute(
                        "INSERT INTO perf (install, day, version, system, render_distance, simulation_distance,
                         max_fps, vsync, fullscreen, graphics, seconds, frames, ticks, peak_ram_mb,
                         to_title_ms, to_world_ms, slow_frames) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                        params![
                            install, day, item.version, system,
                            p.settings.render_distance, p.settings.simulation_distance, p.settings.max_fps,
                            p.settings.vsync, p.settings.fullscreen, p.settings.graphics,
                            p.seconds, pack(&p.frames), p.ticks.as_ref().map(pack), p.peak_ram_mb,
                            p.to_title_ms, p.to_world_ms,
                            (!p.slow_frames.is_empty())
                                .then(|| serde_json::to_string(&p.slow_frames).ok())
                                .flatten(),
                        ],
                    )?;
                }
                payload => {
                    let system = match payload {
                        Payload::Crash(c) => Some(system_id(&tx, &c.system)?),
                        Payload::Bug(b) => Some(system_id(&tx, &b.system)?),
                        _ => None,
                    };
                    let data = match payload {
                        Payload::Crash(c) => serde_json::to_vec(c),
                        Payload::Bug(b) => serde_json::to_vec(b),
                        Payload::Benchmark(r) => serde_json::to_vec(r),
                        Payload::Perf(_) => unreachable!("handled above"),
                    }
                    .unwrap_or_default();
                    let body = ruzstd::encoding::compress_to_vec(
                        data.as_slice(),
                        ruzstd::encoding::CompressionLevel::Fastest,
                    );
                    tx.execute(
                        "INSERT INTO reports (install, day, kind, version, system, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![install, day, kind_code(item.kind()), item.version, system, body],
                    )?;
                }
            }
        }
        tx.execute("INSERT OR IGNORE INTO dirty (day) VALUES (?1)", [day])?;
        tx.commit()
    }

    /// Deletes everything an install sent when `proof` (SHA-256 of the presented delete
    /// secret) matches the hash its batches registered; the days it touched get their totals
    /// rebuilt. No proof presented (None) is refused for a registered install, never read as
    /// the empty secret. An install with rows but no registered hash (sent before hashes
    /// existed, and nothing since) is refused rather than wiped on the strength of its ID
    /// alone; its rows still expire with the rest. An install with neither rows nor a hash
    /// deletes nothing.
    pub fn delete_install(
        &mut self,
        install: &[u8],
        proof: Option<&[u8]>,
    ) -> rusqlite::Result<Deleted> {
        let stored: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT hash FROM install_secrets WHERE install = ?1",
                [install],
                |r| r.get(0),
            )
            .optional()?;
        match &stored {
            Some(expected) if !proof.is_some_and(|p| digest_eq(expected, p)) => {
                return Ok(Deleted::Refused);
            }
            Some(_) => {}
            None => {
                let rows: i64 = self.db.query_row(
                    "SELECT (SELECT count(*) FROM perf WHERE install = ?1)
                          + (SELECT count(*) FROM reports WHERE install = ?1)",
                    [install],
                    |r| r.get(0),
                )?;
                if rows > 0 {
                    return Ok(Deleted::Refused);
                }
                return Ok(Deleted::Gone(0));
            }
        }
        let tx = self.db.transaction()?;
        // Only the days this install's raw rows touch are rebuilt in its transaction: a pending
        // rebuild on an unrelated day must not block the erasure or the others waiting on it.
        let days: Vec<u32> = {
            let mut q = tx.prepare("SELECT DISTINCT day FROM perf WHERE install = ?1")?;
            q.query_map([install], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        for day in &days {
            tx.execute("INSERT OR IGNORE INTO dirty (day) VALUES (?1)", [day])?;
        }
        let mut deleted = tx.execute("DELETE FROM perf WHERE install = ?1", [install])?;
        deleted += tx.execute("DELETE FROM reports WHERE install = ?1", [install])?;
        tx.execute("DELETE FROM install_secrets WHERE install = ?1", [install])?;
        // The summaries are rebuilt before the delete commits, so a successful response cannot
        // leave the install's ID in a summary and a failure leaves the rows and proof to retry.
        for day in days {
            Self::rebuild_day(&tx, day)?;
        }
        tx.commit()?;
        Ok(Deleted::Gone(deleted))
    }

    /// Removes raw rows received before `oldest_day`; the daily totals stay.
    pub fn expire(&mut self, oldest_day: u32) -> rusqlite::Result<usize> {
        // A day's totals are final before its rows go.
        self.rebuild_dirty()?;
        // Raw rows and both install-bearing summaries leave together; a failure must not leave
        // a summary for raw rows that are already gone.
        let tx = self.db.transaction()?;
        let mut n = tx.execute("DELETE FROM perf WHERE day < ?1", [oldest_day])?;
        n += tx.execute("DELETE FROM reports WHERE day < ?1", [oldest_day])?;
        tx.execute(
            "DELETE FROM perf_breakdown_daily WHERE day < ?1",
            [oldest_day],
        )?;
        tx.execute(
            "DELETE FROM perf_slow_frames_daily WHERE day < ?1",
            [oldest_day],
        )?;
        tx.execute(
            "DELETE FROM systems WHERE id NOT IN (SELECT system FROM perf)
             AND id NOT IN (SELECT system FROM reports WHERE system IS NOT NULL)",
            [],
        )?;
        // A hash with no rows left protects nothing (its install can register fresh).
        tx.execute(
            "DELETE FROM install_secrets WHERE install NOT IN (SELECT install FROM perf)
             AND install NOT IN (SELECT install FROM reports)",
            [],
        )?;
        tx.execute(
            "DELETE FROM perf_summary_dirty WHERE day < ?1",
            [oldest_day],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Rebuilds the daily totals of every day marked changed.
    pub fn rebuild_dirty(&mut self) -> rusqlite::Result<()> {
        let days: Vec<u32> = {
            let mut q = self.db.prepare(
                "SELECT day FROM dirty UNION SELECT day FROM perf_summary_dirty ORDER BY day",
            )?;
            q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
        };
        for day in days {
            let tx = self.db.transaction()?;
            Self::rebuild_day(&tx, day)?;
            tx.commit()?;
        }
        Ok(())
    }

    fn rebuild_day(tx: &rusqlite::Transaction, day: u32) -> rusqlite::Result<()> {
        #[derive(Default)]
        struct Group {
            sessions: u64,
            installs: HashSet<Vec<u8>>,
            seconds: u64,
            buckets: [u64; BUCKETS],
            p50_sum: f64,
            p99_sum: f64,
        }
        let mut groups: HashMap<(String, String, &'static str, u8), Group> = HashMap::new();
        let mut cells: [HashMap<&'static str, BreakdownCell>; 5] = Default::default();
        let mut steps: HashMap<(String, String), SlowStep> = HashMap::new();
        {
            let mut q = tx.prepare(
                "SELECT perf.install, perf.version, systems.os, systems.gpu, systems.ram_gb,
                 systems.extra, perf.render_distance, perf.seconds, perf.frames, perf.slow_frames
                 FROM perf JOIN systems ON systems.id = perf.system
                 WHERE perf.day = ?1",
            )?;
            let mut rows = q.query([day])?;
            while let Some(r) = rows.next()? {
                let install: Vec<u8> = r.get(0)?;
                let version: String = r.get(1)?;
                if let Some(slow_frames) = r.get::<_, Option<String>>(9)? {
                    let list: Vec<horizon_telemetry::payload::SlowFrames> =
                        serde_json::from_str(&slow_frames).unwrap_or_default();
                    for entry in list {
                        let step = steps.entry((version.clone(), entry.span)).or_default();
                        step.frames += u64::from(entry.frames);
                        step.sessions += 1;
                        step.installs.insert(install.clone());
                        step.frame_max_ms = step.frame_max_ms.max(entry.frame_max_ms);
                        step.span_max_ms = step.span_max_ms.max(entry.span_max_ms);
                    }
                }
                let seconds: u64 = r.get(7)?;
                let Some(frames) = unpack(&r.get::<_, Vec<u8>>(8)?) else {
                    continue;
                };
                let gpu: String = r.get(3)?;
                let key = (
                    version,
                    r.get::<_, String>(2)?,
                    gpu_vendor(&gpu),
                    r.get::<_, u8>(6)?,
                );
                let g = groups.entry(key).or_default();
                g.sessions += 1;
                g.installs.insert(install.clone());
                g.seconds += seconds;
                for (sum, n) in g.buckets.iter_mut().zip(&frames.buckets) {
                    *sum += u64::from(*n);
                }
                g.p50_sum += f64::from(frames.p50_ms);
                g.p99_sum += f64::from(frames.p99_ms);

                let extra: Extra =
                    serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default();
                let system = System {
                    os: r.get(2)?,
                    ram_gb: r.get(4)?,
                    gpu_kind: extra.gpu_kind,
                    vram_mb: extra.vram_mb,
                    storage: extra.storage,
                    ..System::default()
                };
                for (dim, class) in crate::classes::of_system(&system).into_iter().enumerate() {
                    let Some(class) = class else { continue };
                    let c = cells[dim].entry(class).or_default();
                    c.installs.insert(install.clone());
                    c.sessions += 1;
                    c.seconds += seconds;
                    c.p50_sum += f64::from(frames.p50_ms);
                    c.p99_sum += f64::from(frames.p99_ms);
                }
            }
        }
        tx.execute("DELETE FROM perf_daily WHERE day = ?1", [day])?;
        for ((version, os, vendor, distance), g) in groups {
            tx.execute(
                "INSERT INTO perf_daily VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    day,
                    version,
                    os,
                    vendor,
                    distance,
                    g.sessions,
                    g.installs.len(),
                    g.seconds,
                    serde_json::to_string(&g.buckets.to_vec()).unwrap_or_default(),
                    g.p50_sum,
                    g.p99_sum,
                ],
            )?;
        }
        tx.execute("DELETE FROM perf_breakdown_daily WHERE day = ?1", [day])?;
        for (dim, by_class) in cells.into_iter().enumerate() {
            for (class, c) in by_class {
                tx.execute(
                    "INSERT INTO perf_breakdown_daily
                     (day, dim, class, sessions, seconds, p50_sum, p99_sum, installs)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        day,
                        dim as i64,
                        class,
                        c.sessions,
                        c.seconds,
                        c.p50_sum,
                        c.p99_sum,
                        pack_installs(&c.installs),
                    ],
                )?;
            }
        }
        tx.execute("DELETE FROM perf_slow_frames_daily WHERE day = ?1", [day])?;
        for ((version, span), s) in steps {
            tx.execute(
                "INSERT INTO perf_slow_frames_daily
                 (day, version, span, frames, sessions, frame_max_ms, span_max_ms, installs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    day,
                    version,
                    span,
                    s.frames,
                    s.sessions,
                    f64::from(s.frame_max_ms),
                    f64::from(s.span_max_ms),
                    pack_installs(&s.installs),
                ],
            )?;
        }
        tx.execute("DELETE FROM dirty WHERE day = ?1", [day])?;
        tx.execute("DELETE FROM perf_summary_dirty WHERE day = ?1", [day])?;
        Ok(())
    }

    /// The anonymous totals for the days `from..=to`, groups with fewer than `k` install-days
    /// left out, and the newest benchmark uploads.
    pub fn aggregate(&mut self, from: u32, to: u32, k: u64) -> rusqlite::Result<serde_json::Value> {
        self.rebuild_dirty()?;
        /// One group's sums over the window.
        #[derive(Default)]
        struct Totals {
            sessions: u64,
            install_days: u64,
            seconds: u64,
            buckets: [u64; BUCKETS],
            p50_sum: f64,
            p99_sum: f64,
        }
        let mut groups: HashMap<(String, String, String, u8), Totals> = HashMap::new();
        {
            let mut q = self.db.prepare(
                "SELECT version, os, gpu_vendor, render_distance, sessions, installs, seconds, buckets,
                 p50_sum, p99_sum FROM perf_daily WHERE day BETWEEN ?1 AND ?2",
            )?;
            let mut rows = q.query([from, to])?;
            while let Some(r) = rows.next()? {
                let g = groups
                    .entry((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    .or_default();
                g.sessions += r.get::<_, u64>(4)?;
                g.install_days += r.get::<_, u64>(5)?;
                g.seconds += r.get::<_, u64>(6)?;
                let buckets: Vec<u64> =
                    serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default();
                for (sum, n) in g.buckets.iter_mut().zip(buckets) {
                    *sum += n;
                }
                g.p50_sum += r.get::<_, f64>(8)?;
                g.p99_sum += r.get::<_, f64>(9)?;
            }
        }
        let (mut sessions, mut hours) = (0, 0.0);
        let mut out: Vec<serde_json::Value> = groups
            .into_iter()
            .filter(|(_, g)| g.install_days >= k)
            .map(|((version, os, vendor, distance), g)| {
                sessions += g.sessions;
                hours += g.seconds as f64 / 3600.0;
                let avg = |sum: f64| (sum / g.sessions as f64 * 10.0).round() / 10.0;
                serde_json::json!({
                    "version": version, "os": os, "gpu_vendor": vendor, "render_distance": distance,
                    "sessions": g.sessions, "install_days": g.install_days,
                    "hours": (g.seconds as f64 / 360.0).round() / 10.0,
                    "frame_buckets": g.buckets.to_vec(), "p50_ms": avg(g.p50_sum), "p99_ms": avg(g.p99_sum),
                })
            })
            .collect();
        out.sort_by(|a, b| b["sessions"].as_u64().cmp(&a["sessions"].as_u64()));
        let crashes: Vec<serde_json::Value> = {
            let mut q = self.db.prepare(
                "SELECT version, count(*) FROM reports WHERE kind = ?1 AND day BETWEEN ?2 AND ?3
                 GROUP BY version ORDER BY 2 DESC LIMIT 20",
            )?;
            q.query_map(params![kind_code(Kind::Crash), from, to], |r| {
                Ok(serde_json::json!({ "version": r.get::<_, String>(0)?, "crashes": r.get::<_, u64>(1)? }))
            })?
            .collect::<Result<_, _>>()?
        };
        let breakdowns = self.breakdowns(from, to)?;
        let slow_frames = self.slow_frames(from, to, k)?;
        Ok(serde_json::json!({
            "from_day": from, "to_day": to, "min_install_days": k,
            "bucket_edges_ms": BUCKET_EDGES_MS.map(|e| (f64::from(e) * 10.0).round() / 10.0),
            "totals": { "sessions": sessions, "hours": (hours * 10.0).round() / 10.0 },
            "groups": out, "crashes_by_version": crashes, "breakdowns": breakdowns,
            "slow_frames": slow_frames,
        }))
    }

    /// What froze in `from..=to`: per release and step (`span`, `""` when no step was timed),
    /// the frames of 250 ms or more spent mostly in it, the sessions and installs that had one,
    /// and the longest frame and step. Only steps seen by at least `k` installs. Read from the
    /// daily step totals, which cover the same retention period as the raw rows.
    fn slow_frames(&self, from: u32, to: u32, k: u64) -> rusqlite::Result<serde_json::Value> {
        let mut steps: HashMap<(String, String), SlowStep> = HashMap::new();
        let mut q = self.db.prepare(
            "SELECT version, span, frames, sessions, frame_max_ms, span_max_ms, installs
             FROM perf_slow_frames_daily WHERE day BETWEEN ?1 AND ?2",
        )?;
        let mut rows = q.query([from, to])?;
        while let Some(r) = rows.next()? {
            let key = (r.get::<_, String>(0)?, r.get::<_, String>(1)?);
            let s = steps.entry(key).or_default();
            s.frames += r.get::<_, u64>(2)?;
            s.sessions += r.get::<_, u64>(3)?;
            let frame_max_ms: f64 = r.get(4)?;
            let span_max_ms: f64 = r.get(5)?;
            s.frame_max_ms = s.frame_max_ms.max(frame_max_ms as f32);
            s.span_max_ms = s.span_max_ms.max(span_max_ms as f32);
            let installs: Vec<u8> = r.get(6)?;
            unpack_installs_into(&installs, &mut s.installs);
        }
        let mut out: Vec<((String, String), SlowStep)> = steps
            .into_iter()
            .filter(|(_, s)| s.installs.len() as u64 >= k)
            .collect();
        out.sort_by(|a, b| b.1.frames.cmp(&a.1.frames).then(a.0.cmp(&b.0)));
        let round = |ms: f32| (f64::from(ms) * 10.0).round() / 10.0;
        Ok(out
            .into_iter()
            .map(|((version, span), s)| {
                serde_json::json!({
                    "version": version, "span": span, "frames": s.frames, "sessions": s.sessions,
                    "installs": s.installs.len(), "frame_max_ms": round(s.frame_max_ms),
                    "span_max_ms": round(s.span_max_ms),
                })
            })
            .collect())
    }

    /// Play sessions in `from..=to` per hardware class (`classes`): for each RAM, VRAM, drive,
    /// OS and GPU kind class with at least `MIN_INSTALLS` different installs, its installs,
    /// sessions, hours and mean p50 and p99 frame times. Read from the daily class totals,
    /// which cover the same retention period as the raw rows.
    fn breakdowns(&self, from: u32, to: u32) -> rusqlite::Result<serde_json::Value> {
        let mut cells: [HashMap<String, BreakdownCell>; 5] = Default::default();
        let mut q = self.db.prepare(
            "SELECT dim, class, sessions, seconds, p50_sum, p99_sum, installs
             FROM perf_breakdown_daily WHERE day BETWEEN ?1 AND ?2",
        )?;
        let mut rows = q.query([from, to])?;
        while let Some(r) = rows.next()? {
            let dim: i64 = r.get(0)?;
            let Ok(dim) = usize::try_from(dim) else {
                continue;
            };
            let Some(by_class) = cells.get_mut(dim) else {
                continue;
            };
            let class: String = r.get(1)?;
            let c = by_class.entry(class).or_default();
            c.sessions += r.get::<_, u64>(2)?;
            c.seconds += r.get::<_, u64>(3)?;
            c.p50_sum += r.get::<_, f64>(4)?;
            c.p99_sum += r.get::<_, f64>(5)?;
            let installs: Vec<u8> = r.get(6)?;
            unpack_installs_into(&installs, &mut c.installs);
        }
        let mut out = serde_json::Map::new();
        for (dim, by_class) in crate::classes::DIMENSIONS.iter().zip(cells) {
            let mut list: Vec<(String, BreakdownCell)> = by_class
                .into_iter()
                .filter(|(_, c)| c.installs.len() >= crate::summary::MIN_INSTALLS)
                .collect();
            list.sort_by(|a, b| {
                b.1.installs
                    .len()
                    .cmp(&a.1.installs.len())
                    .then(a.0.cmp(&b.0))
            });
            if list.is_empty() {
                continue;
            }
            let avg = |sum: f64, n: u64| (sum / n as f64 * 10.0).round() / 10.0;
            out.insert(
                dim.to_string(),
                list.into_iter()
                    .map(|(class, c)| {
                        serde_json::json!({
                            "class": class, "installs": c.installs.len(), "sessions": c.sessions,
                            "hours": (c.seconds as f64 / 360.0).round() / 10.0,
                            "p50_ms": avg(c.p50_sum, c.sessions), "p99_ms": avg(c.p99_sum, c.sessions),
                        })
                    })
                    .collect(),
            );
        }
        Ok(serde_json::Value::Object(out))
    }

    /// Every benchmark upload received since `from_day`, with its install (to count installs, never shown)
    /// and release, for `summary`.
    pub fn benchmark_uploads(
        &self,
        from_day: u32,
    ) -> rusqlite::Result<Vec<crate::summary::Upload>> {
        let mut q = self
            .db
            .prepare("SELECT install, version, body FROM reports WHERE kind = ?1 AND day >= ?2")?;
        q.query_map(params![kind_code(Kind::Benchmark), from_day], |r| {
            Ok(crate::summary::Upload {
                install: r.get(0)?,
                version: r.get(1)?,
                report: inflate(&r.get::<_, Vec<u8>>(2)?),
            })
        })?
        .collect()
    }

    /// The day an install's newest row came in, if any (tests, and checking a deletion).
    pub fn newest_day(&self, install: &[u8]) -> rusqlite::Result<Option<u32>> {
        self.db
            .query_row(
                "SELECT max(day) FROM (SELECT day FROM perf WHERE install = ?1
                 UNION ALL SELECT day FROM reports WHERE install = ?1)",
                [install],
                |r| r.get(0),
            )
            .optional()
            .map(Option::flatten)
    }
}

/// The hardware fields after the first nine, as `systems.extra` keeps them.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Extra {
    pub cores: u16,
    pub cpu_base_mhz: u32,
    pub cpu_boost_mhz: u32,
    pub gpu_vendor: String,
    pub gpu_kind: String,
    pub vram_mb: u32,
    pub storage: String,
    pub display: Option<horizon_telemetry::payload::Display>,
    pub power: String,
    pub form: String,
}

impl Extra {
    fn of(s: &System) -> Self {
        Self {
            cores: s.cores,
            cpu_base_mhz: s.cpu_base_mhz,
            cpu_boost_mhz: s.cpu_boost_mhz,
            gpu_vendor: s.gpu_vendor.clone(),
            gpu_kind: s.gpu_kind.clone(),
            vram_mb: s.vram_mb,
            storage: s.storage.clone(),
            display: s.display.clone(),
            power: s.power.clone(),
            form: s.form.clone(),
        }
    }
}

/// Databases from before a column: `perf.slow_frames` added, and `systems` rebuilt with
/// `extra` (ids kept), once each.
fn migrate(db: &mut Connection) -> rusqlite::Result<()> {
    let has = |db: &Connection, table: &str, column: &str| {
        db.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
            .exists([table, column])
    };
    if !has(db, "perf", "slow_frames")? {
        db.execute_batch("ALTER TABLE perf ADD COLUMN slow_frames TEXT")?;
    }
    if has(db, "systems", "extra")? {
        return Ok(());
    }
    let tx = db.transaction()?;
    tx.execute_batch(
        "CREATE TABLE systems_new (
            id INTEGER PRIMARY KEY,
            os TEXT NOT NULL, os_version TEXT NOT NULL, arch TEXT NOT NULL, cpu TEXT NOT NULL,
            threads INTEGER NOT NULL, ram_gb INTEGER NOT NULL,
            gpu TEXT NOT NULL, driver TEXT NOT NULL, backend TEXT NOT NULL, extra TEXT NOT NULL DEFAULT '{}',
            UNIQUE (os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend, extra)
        );
        INSERT INTO systems_new (id, os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend)
            SELECT id, os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend FROM systems;
        DROP TABLE systems;
        ALTER TABLE systems_new RENAME TO systems;",
    )?;
    tx.commit()
}

fn system_id(tx: &rusqlite::Transaction, s: &System) -> rusqlite::Result<i64> {
    let extra = serde_json::to_string(&Extra::of(s)).unwrap_or_else(|_| "{}".into());
    tx.execute(
        "INSERT OR IGNORE INTO systems (os, os_version, arch, cpu, threads, ram_gb, gpu, driver, backend, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![s.os, s.os_version, s.arch, s.cpu, s.threads, s.ram_gb, s.gpu, s.driver, s.backend, extra],
    )?;
    tx.query_row(
        "SELECT id FROM systems WHERE os = ?1 AND os_version = ?2 AND arch = ?3 AND cpu = ?4
         AND threads = ?5 AND ram_gb = ?6 AND gpu = ?7 AND driver = ?8 AND backend = ?9 AND extra = ?10",
        params![
            s.os,
            s.os_version,
            s.arch,
            s.cpu,
            s.threads,
            s.ram_gb,
            s.gpu,
            s.driver,
            s.backend,
            extra
        ],
        |r| r.get(0),
    )
}

/// A stored body back as JSON.
pub fn inflate(body: &[u8]) -> serde_json::Value {
    use std::io::Read;
    let mut json = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(body)
        .ok()
        .and_then(|d| d.take(1 << 20).read_to_end(&mut json).ok())
        .and_then(|_| serde_json::from_slice(&json).ok())
        .unwrap_or(serde_json::Value::Null)
}

#[cfg(test)]
mod tests;
