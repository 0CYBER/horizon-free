//! How the launcher reaches Horizon's signed lists and the files they pin (docs/security.md,
//! "Signed lists"): its record folder, the bases lists are asked from, bounded https fetches, and
//! downloads that try each base until the pinned bytes arrive.
use crate::backend;
use crate::download_retry::Failure;
use horizon_release_sign::{dist, dist_store};
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Replaces the built-in bases: URL templates with `{tag}` and `{file}`, separated by spaces.
pub const DIST_VAR: &str = "HORIZON_DIST";
/// The most a `SHA256SUMS` may be.
pub const MAX_SUMS: u64 = 1 << 20;
/// The most a file fetched by name (no list gives its size) may be.
pub const MAX_BY_NAME: u64 = 4 << 30;
/// A list older than this shows a notice; nothing is refused for its age.
const STALE_DAYS: u64 = 14;

/// The bases lists are first fetched from: [`DIST_VAR`], else `DIST_BASES`. An invalid value is
/// refused, never replaced by the default.
pub fn built_in_bases() -> Result<Vec<String>, String> {
    bases_from(std::env::var_os(DIST_VAR).as_deref())
}

fn bases_from(value: Option<&OsStr>) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(horizon_addresses::DIST_BASES
            .iter()
            .map(|b| (*b).to_owned())
            .collect());
    };
    let value = value.to_str().ok_or_else(|| {
        format!("{DIST_VAR} is not valid text: nothing is downloaded until it is fixed or removed.")
    })?;
    let bases: Vec<String> = value.split_whitespace().map(str::to_owned).collect();
    // Checked as it is used, filled: an https address with a host and no user part.
    let bad = |base: &&String| {
        let url = dist::fill(base, "t", "f");
        let host = url
            .strip_prefix("https://")
            .and_then(|rest| rest.split(['/', '?', '#']).next());
        // The host must come before any `:port`, and there is no user part.
        let named =
            |host: &str| !host.contains('@') && !host.split(':').next().unwrap_or("").is_empty();
        !host.is_some_and(named) || !base.contains("{tag}") || !base.contains("{file}")
    };
    match bases.iter().find(bad) {
        _ if bases.is_empty() => Err(format!("{DIST_VAR} names no base.")),
        Some(bad) => Err(format!(
            "{DIST_VAR} has {bad:?}, which is not an https:// address with a host, {{tag}} and \
             {{file}}: nothing is downloaded until it is fixed or removed."
        )),
        None => Ok(bases),
    }
}

/// `inner`, refused as soon as it goes past `limit` bytes, and with `exact` when it ends short.
pub(crate) struct AtMost<R> {
    inner: R,
    left: u64,
    limit: u64,
    exact: bool,
    url: String,
}

impl<R: Read> AtMost<R> {
    pub(crate) fn new(inner: R, limit: u64, url: &str) -> Self {
        Self {
            inner,
            left: limit,
            limit,
            exact: false,
            url: url.to_owned(),
        }
    }

    /// `inner`, which must be exactly `size` bytes long.
    pub(crate) fn exactly(inner: R, size: u64, url: &str) -> Self {
        Self {
            exact: true,
            ..Self::new(inner, size, url)
        }
    }
}

impl<R: Read> Read for AtMost<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // At the limit one more byte is asked for: any byte there means the file is too long.
        let room = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .clamp(1, buf.len());
        let n = self.inner.read(&mut buf[..room])?;
        if n == 0 && self.exact && self.left > 0 {
            return Err(std::io::Error::other(format!(
                "{} is shorter than {} bytes",
                self.url, self.limit
            )));
        }
        if n as u64 > self.left {
            return Err(std::io::Error::other(format!(
                "{} is longer than {} bytes",
                self.url, self.limit
            )));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// `url`'s body, through the player's proxy, following redirects to https only; None on a 404.
pub(crate) fn open(url: &str) -> Result<Option<ureq::Response>, Failure> {
    // Tests serve plain http on the loopback.
    open_with(&agent(url, !cfg!(test)), url)
}

/// The agent for `url`: `https_only` holds for every redirect too.
fn agent(url: &str, https_only: bool) -> ureq::Agent {
    crate::proxy::agent(
        ureq::AgentBuilder::new()
            .user_agent(&format!("horizon-launcher/{}", backend::VERSION))
            .https_only(https_only)
            .timeout_connect(std::time::Duration::from_secs(15))
            .timeout_read(std::time::Duration::from_secs(20)),
        url,
    )
    .build()
}

fn open_with(agent: &ureq::Agent, url: &str) -> Result<Option<ureq::Response>, Failure> {
    match crate::download_retry::get(&agent.get(url)).map_err(|e| *e) {
        Ok(response) => Ok(Some(response)),
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(ureq::Error::Status(code, _)) => {
            Err(Failure::Http(code, format!("{url} answered {code}")))
        }
        Err(ureq::Error::Transport(t)) => Err(Failure::Offline(format!("No connection: {t}"))),
    }
}

use horizon_release_sign::dist_store::Anchor;
pub use horizon_release_sign::dist_store::Snapshot;

/// The roles an operation starts from: the stored checkpoint or the built-in roles, whichever is
/// newer ([`dist_store::starting_roles`]). A checkpoint that no longer verifies is an error.
pub fn starting_roles() -> Result<dist::Roles, String> {
    dist_store::starting_roles(&record_dir(), &Anchor::built_in())
}

/// Asks the bases for newer roles and lists ([`dist_store::refresh`]); what was verified before
/// stays.
pub fn refresh() -> Result<dist_store::Refreshed, String> {
    refresh_with_confirmation(&mut dist_store::ReleaseConfirmation::default())
}

pub(crate) fn refresh_with_confirmation(
    confirmed: &mut dist_store::ReleaseConfirmation,
) -> Result<dist_store::Refreshed, String> {
    let built_in = built_in_bases()?;
    let refreshed = dist_store::refresh_with_confirmation(
        &store()?,
        &Anchor::built_in(),
        &built_in,
        fetch_capped,
        confirmed,
    );
    remember(refreshed.as_ref().ok().map(|r| &r.snapshot));
    refreshed
}

/// `url`'s body for a refresh, cut one byte past `cap`: the list's parser refuses a body that long
/// as too large, so it is reported as refused, not as a host that didn't answer.
fn fetch_capped(url: &str, cap: usize) -> Result<Vec<u8>, String> {
    let response = open(url)?.ok_or_else(|| format!("{url} answered 404"))?;
    let mut body = Vec::new();
    (response.into_reader().take(cap as u64 + 1))
        .read_to_end(&mut body)
        .map_err(|e| format!("Download interrupted: {e}"))?;
    Ok(body)
}

/// What the last refresh couldn't get, by state folder: the records are read again after it
/// ([`snapshot`]), and a list that was refused, or a host's own refusal, must not read as no host
/// answering.
static MISSED: std::sync::Mutex<Option<(PathBuf, Missed, Missed)>> = std::sync::Mutex::new(None);

/// List copies a refresh didn't get: of which kind, and why ([`Snapshot::refused`],
/// [`Snapshot::failed`]).
type Missed = Vec<(dist::Kind, String)>;

/// Keeps what `refreshed` missed for the snapshots read after it; a failed refresh forgets it.
fn remember(refreshed: Option<&Snapshot>) {
    *MISSED.lock().unwrap_or_else(|e| e.into_inner()) =
        refreshed.map(|s| (s.dir.clone(), s.refused.clone(), s.failed.clone()));
}

/// `snapshot` with what the last refresh of its folder missed.
fn recall(mut snapshot: Snapshot) -> Snapshot {
    if let Some((dir, refused, failed)) = &*MISSED.lock().unwrap_or_else(|e| e.into_inner()) {
        if *dir == snapshot.dir {
            snapshot.refused = refused.clone();
            snapshot.failed = failed.clone();
        }
    }
    snapshot
}

/// The records as they are now, for one operation. With an invalid [`DIST_VAR`] there are none:
/// nothing is downloaded from a saved list's bases instead.
pub fn snapshot() -> Result<Snapshot, String> {
    built_in_bases()?;
    snapshot_in(&record_dir()).map(recall)
}

/// [`snapshot`], with `then` run on it under the records' shared lock
/// ([`dist_store::with_snapshot`]): no refresh commits until `then` returns.
pub fn with_snapshot<T>(then: impl FnOnce(Result<Snapshot, String>) -> T) -> T {
    let dir = record_dir();
    let ready = built_in_bases().and_then(|_| match dir.exists() {
        true => private_dir(&dir),
        false => Ok(()),
    });
    match ready {
        Ok(()) => with_snapshot_in(&dir, &Anchor::built_in(), then),
        Err(e) => then(Err(e)),
    }
}

/// [`dist_store::with_snapshot`] on `dir`, with what the last refresh of it missed ([`recall`]).
fn with_snapshot_in<T>(
    dir: &Path,
    anchor: &Anchor,
    then: impl FnOnce(Result<Snapshot, String>) -> T,
) -> T {
    dist_store::with_snapshot(dir, anchor, |snapshot| then(snapshot.map(recall)))
}

/// The records in `dir`, read only: a missing `dir` is the empty state ([`refresh`] makes it).
fn snapshot_in(dir: &Path) -> Result<Snapshot, String> {
    if dir.exists() {
        private_dir(dir)?;
    }
    dist_store::snapshot(dir, &Anchor::built_in())
}

/// `horizon-launcher dist-reset`: removes the list records and a roles checkpoint that no longer
/// verifies; a readable checkpoint stays, so the next refresh walks on from it. Nothing is
/// downloaded again before that refresh brings a list.
pub fn reset() -> Result<(), String> {
    reset_in(&store()?, &Anchor::built_in())
}

fn reset_in(dir: &Path, anchor: &Anchor) -> Result<(), String> {
    let state = dist_store::state_dir(dir, anchor);
    std::fs::create_dir_all(&state).map_err(|e| format!("{}: {e}", state.display()))?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join(".lock"))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let mut gone = vec!["releases.json", "registry.json"];
    if dist_store::starting_roles(dir, anchor).is_err() {
        gone.push("roles.json");
    }
    for name in gone {
        match std::fs::remove_file(state.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", state.join(name).display()))
            }
            _ => {}
        }
    }
    Ok(())
}

/// Where the launcher keeps its verified roles and lists.
pub fn record_dir() -> PathBuf {
    backend::data_dir().join("dist")
}

/// [`record_dir`], made ready by [`private_dir`].
fn store() -> Result<PathBuf, String> {
    let dir = record_dir();
    private_dir(&dir)?;
    Ok(dir)
}

/// `dir` and the built-in anchor's state folder in it, made ready and private to this account
/// ([`dist_store::private_dir`]).
fn private_dir(dir: &Path) -> Result<(), String> {
    dist_store::private_dir(dir, &Anchor::built_in())
}

/// The notice a list signed at `issued_at` shows when it is more than [`STALE_DAYS`] old at `now`
/// (Unix seconds). Its age only shows: nothing is refused for it.
pub fn stale_notice(issued_at: Option<&str>, now: u64) -> Option<String> {
    let age = now.checked_sub(unix_seconds(issued_at?)?)?;
    let days = age / 86_400;
    (age > STALE_DAYS * 86_400).then(|| {
        crate::i18n::trf(
            "Horizon's update list is {days} days old.",
            &[("days", &days.to_string())],
        )
    })
}

/// `2026-12-07T10:00:00Z` (RFC 3339 in UTC) as Unix seconds; anything else is None.
fn unix_seconds(text: &str) -> Option<u64> {
    let num = |range: std::ops::Range<usize>| -> Option<u64> {
        let part = text.get(range)?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let b = text.as_bytes();
    if text.len() != 20 || [b[4], b[7], b[10], b[13], b[16], b[19]] != *b"--T::Z" {
        return None;
    }
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, min, s) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if y == 0 || !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || min > 59 || s > 60 {
        return None;
    }
    // Days from 1970-01-01 to the date (Howard Hinnant's days_from_civil).
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((days.checked_sub(719_468)?) * 86_400 + h * 3600 + min * 60 + s)
}

/// `(tag, name)` open from the first of `bases` that has it; None when none has it.
pub fn open_from(
    bases: &[String],
    tag: &str,
    name: &str,
) -> Result<Option<(String, ureq::Response)>, String> {
    let mut failed = None;
    for base in bases {
        let url = dist::fill(base, tag, name);
        match open(&url) {
            Ok(Some(response)) => return Ok(Some((url, response))),
            Ok(None) => {}
            Err(e) => failed = Some(String::from(e)),
        }
    }
    failed.map_or(Ok(None), Err)
}

/// `(tag, name)` whole, at most `limit` bytes, from the first of `bases` whose copy `check`
/// accepts; a base whose copy is refused gives way to the next.
pub fn small_from(
    bases: &[String],
    tag: &str,
    name: &str,
    limit: u64,
    check: impl Fn(&[u8]) -> Result<(), String>,
) -> Result<Option<Vec<u8>>, String> {
    small_set_from(bases, tag, &[name], limit, |mut files| {
        let body = files.remove(0).unwrap_or_default();
        check(&body).map(|()| body)
    })
}

/// The files `names` of `tag`, read whole from one base at a time (each at most `limit` bytes;
/// None where that base has no such file), until `check` accepts what one base served. A base
/// without the first name is passed over. None when no base has it; else the last refusal.
pub fn small_set_from<T>(
    bases: &[String],
    tag: &str,
    names: &[&str],
    limit: u64,
    check: impl Fn(Vec<Option<Vec<u8>>>) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let read = |base: &String, name: &str| -> Result<Option<Vec<u8>>, String> {
        let url = dist::fill(base, tag, name);
        let Some(response) = open(&url)? else {
            return Ok(None);
        };
        let mut body = Vec::new();
        AtMost::new(response.into_reader(), limit, &url)
            .read_to_end(&mut body)
            .map_err(|e| format!("Download interrupted: {e}"))?;
        Ok(Some(body))
    };
    let mut failed = None;
    for base in bases {
        let files: Result<Vec<_>, String> = names.iter().map(|name| read(base, name)).collect();
        let checked = files.and_then(|files| match files[0] {
            None => Ok(None),
            Some(_) => check(files).map(Some),
        });
        match checked {
            Ok(Some(found)) => return Ok(Some(found)),
            Ok(None) => {}
            Err(e) => failed = Some(e),
        }
    }
    failed.map_or(Ok(None), Err)
}

/// Saves `(tag, name)` as `to` from the first of `bases` whose bytes have `sha256` and are exactly
/// `size` long (None: any length up to [`MAX_BY_NAME`]); a base that fails gives way to the next.
/// `stop` is asked before each chunk ([`backend::save_checked_until`]).
pub fn download(
    bases: &[String],
    tag: &str,
    pin: (&str, &str, Option<u64>),
    to: &Path,
    progress: &impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    match fetch(bases, tag, pin, to, progress, stop)? {
        Got::Saved => Ok(()),
        Got::Nowhere => Err(format!(
            "{tag}/{} is on none of Horizon's download hosts.",
            pin.0
        )),
    }
}

/// What [`fetch`] got.
pub enum Got {
    Saved,
    /// Every base answered that it has no such file.
    Nowhere,
}

/// [`download`], telling a file no base has from a failure: when any base failed, that failure.
pub fn fetch(
    bases: &[String],
    tag: &str,
    pin: (&str, &str, Option<u64>),
    to: &Path,
    progress: &impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Got, String> {
    let (name, sha256, size) = pin;
    let mut failed = None;
    for base in bases {
        let url = dist::fill(base, tag, name);
        let saved = open(&url).map_err(String::from).and_then(|r| {
            let Some(r) = r else {
                return Ok(false);
            };
            let shown = size.or_else(|| r.header("Content-Length")?.parse().ok());
            let reader = match size {
                Some(size) => AtMost::exactly(r.into_reader(), size, &url),
                None => AtMost::new(r.into_reader(), MAX_BY_NAME, &url),
            };
            backend::save_checked_until(
                reader,
                shown.unwrap_or(0),
                name,
                sha256,
                to,
                progress,
                stop,
            )
            .map(|()| true)
        });
        match saved {
            Ok(true) => return Ok(Got::Saved),
            Ok(false) => {}
            Err(e) => {
                stop()?;
                failed = Some(e);
            }
        }
    }
    failed.map_or(Ok(Got::Nowhere), Err)
}

#[cfg(test)]
#[path = "dist/tests.rs"]
pub(crate) mod tests;
