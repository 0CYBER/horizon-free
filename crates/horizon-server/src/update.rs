//! Updates and rollbacks (docs/server.md, section 7) for a `horizon-server` installed by install.sh or
//! install.ps1: each release in `<dir>/releases/<tag>`, `<dir>/current` pointing at the one in use, and
//! `<dir>/previous` naming the one before it. An update takes the newest build Horizon's signed releases list
//! offers for this computer (docs/security.md, "Signed lists"), downloads it from the list's bases, checks it
//! against the SHA-256 the list pins, unpacks it beside the others as its tag (`nightly-<date>-<commit>`) and
//! switches `current`; the supervisor then restarts the game on it and switches back by itself if the new game doesn't come
//! up.

use crate::{api::Client, backup, engine, supervisor};
use horizon_release_sign::{
    Channel, dist,
    dist_store::{Anchor, Snapshot},
};
use horizon_server_launch::{
    self as launch, Install,
    config::{self, Config},
};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The release archives for this computer, most specific first: on Linux the server build (no ALSA or
/// udev), else the full game (releases before the server build).
fn assets_for(os: &str, arch: &str, musl: bool) -> &'static [&'static str] {
    // The musl archive is manually installed; glibc updates would replace this supervisor
    // with a binary that cannot even start to roll back on a musl system.
    if musl {
        return &[];
    }
    match (os, arch) {
        ("linux", "x86_64") => &[
            "horizon-server-linux-x86_64.tar.gz",
            "horizon-linux-x86_64.tar.gz",
        ],
        ("macos", "aarch64") => &["horizon-macos-arm64.zip"],
        ("macos", "x86_64") => &["horizon-macos-x64.zip"],
        // A release without an ARM64 build: the x64 one, which Windows runs under emulation.
        ("windows", "aarch64") => &["horizon-windows-arm64.zip", "horizon-windows-x64.zip"],
        ("windows", "x86_64") => &["horizon-windows-x64.zip"],
        _ => &[],
    }
}

static ASSETS: std::sync::LazyLock<&'static [&'static str]> = std::sync::LazyLock::new(|| {
    assets_for(
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(target_env = "musl"),
    )
});

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Changes to an installed release, owned by the supervisor's updater.
pub trait UpdateInstall {
    fn switch(&self, tag: &str) -> Result<(), String>;
    fn switch_back(&self, from: &str, previous: Option<&str>) -> Result<(), String>;
    fn prune(&self, keep: u32) -> (Vec<String>, Vec<String>);
}

impl UpdateInstall for Install {
    /// Points `current` at the release `tag`, and remembers the one it pointed at as `previous`.
    fn switch(&self, tag: &str) -> Result<(), String> {
        let target = self.release(tag);
        if !target.join(exe("horizon-server")).is_file() {
            return Err(format!("{} holds no horizon-server", target.display()));
        }
        if let Some(old) = self.current().filter(|old| old != tag) {
            std::fs::write(self.root.join("previous"), format!("{old}\n"))
                .map_err(|e| format!("{}: {e}", self.root.join("previous").display()))?;
        }
        point(&self.root.join("current"), &target)
            .map_err(|e| format!("switching current to {tag}: {e}"))
    }

    /// Undoes a [`UpdateInstall::switch`]: `current` back on `from` and `previous` as it was before, so a later
    /// rollback doesn't go to the release that failed.
    fn switch_back(&self, from: &str, previous: Option<&str>) -> Result<(), String> {
        point(&self.root.join("current"), &self.release(from))
            .map_err(|e| format!("switching current back to {from}: {e}"))?;
        let file = self.root.join("previous");
        match previous {
            Some(tag) => std::fs::write(&file, format!("{tag}\n")),
            None => std::fs::remove_file(&file).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            }),
        }
        .map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Deletes old releases after a successful update: it keeps the one `current` points at, the one
    /// `previous` names (where `rollback` goes), the one this program runs from, and the `keep` newest of
    /// the others. Returns the releases deleted, and what couldn't be (a program still running from it on
    /// Windows), which stays for the next update to try again.
    fn prune(&self, keep: u32) -> (Vec<String>, Vec<String>) {
        let releases = self.root.join("releases");
        let running = std::env::current_exe()
            .ok()
            .and_then(|e| std::fs::canonicalize(e).ok());
        let Some(current) = self.current() else {
            // `current` points nowhere: nothing is known to be safe to delete.
            return (Vec::new(), Vec::new());
        };
        let previous = self.previous();
        let mut others: Vec<String> = std::fs::read_dir(&releases)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            // `.<tag>.unpacking` is an update in progress.
            .filter(|tag| {
                !tag.starts_with('.') && *tag != current && previous.as_deref() != Some(tag)
            })
            .filter(|tag| {
                let dir = std::fs::canonicalize(releases.join(tag)).ok();
                !running
                    .as_ref()
                    .zip(dir)
                    .is_some_and(|(exe, dir)| exe.starts_with(dir))
            })
            .collect();
        // Newest first; names that aren't release tags (archives installed by hand) by name.
        others.sort_by(|a, b| {
            if newer(a, b) {
                std::cmp::Ordering::Less
            } else if newer(b, a) {
                std::cmp::Ordering::Greater
            } else {
                b.cmp(a)
            }
        });
        let (mut removed, mut failed) = (Vec::new(), Vec::new());
        for tag in others.into_iter().skip(keep as usize) {
            match std::fs::remove_dir_all(releases.join(&tag)) {
                Ok(()) => removed.push(tag),
                Err(e) => failed.push(format!("{tag} ({e})")),
            }
        }
        (removed, failed)
    }
}

/// What [`UpdateInstall::prune`] did, for the log: empty when it deleted nothing.
pub fn pruned(removed: &[String], failed: &[String]) -> String {
    let mut parts = Vec::new();
    if !removed.is_empty() {
        parts.push(format!("Deleted old releases: {}", removed.join(", ")));
    }
    if !failed.is_empty() {
        parts.push(format!(
            "Couldn't delete old releases: {}",
            failed.join(", ")
        ));
    }
    parts.join(". ")
}

/// Makes `link` point at the folder `target`, replacing what it pointed at.
#[cfg(unix)]
fn point(link: &Path, target: &Path) -> std::io::Result<()> {
    // A new link renamed over the old one: `current` always points at a whole release.
    let fresh = link.with_extension("switching");
    let _ = std::fs::remove_file(&fresh);
    std::os::unix::fs::symlink(target, &fresh)?;
    std::fs::rename(&fresh, link)
}

/// Makes `link` a junction to `target` (install.ps1's links: they need no admin rights). The new
/// junction is made first, beside it, so a failure leaves `current` as it was; it then takes the old
/// one's place, and if that last step fails the old junction is put back.
#[cfg(windows)]
fn point(link: &Path, target: &Path) -> std::io::Result<()> {
    let fresh = link.with_extension("switching");
    if fresh.symlink_metadata().is_ok() {
        std::fs::remove_dir(&fresh)?;
    }
    junction(&fresh, target)?;
    let old = std::fs::read_link(link).ok();
    if link.symlink_metadata().is_ok() {
        // A junction: removing it removes the link, never the release it points at.
        if let Err(e) = std::fs::remove_dir(link) {
            let _ = std::fs::remove_dir(&fresh);
            return Err(e);
        }
    }
    std::fs::rename(&fresh, link).inspect_err(|_| {
        let _ = std::fs::remove_dir(&fresh);
        if let Some(old) = &old {
            let _ = junction(link, old);
        }
    })
}

/// `mklink /J link target` through cmd, with both paths quoted as cmd reads them: unquoted, a folder
/// named with `&` or `^` (and no space, so std doesn't quote it) would split the command. `%` and `"`
/// keep a meaning inside quotes, so paths holding them are refused.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    let quoted = |p: &Path| -> std::io::Result<String> {
        let text = p.to_str().ok_or_else(|| {
            std::io::Error::other(format!("{}: not a path cmd can take", p.display()))
        })?;
        if text.contains(['%', '"']) {
            return Err(std::io::Error::other(format!(
                "{text}: a folder whose path holds % or \" can't be linked; move the server elsewhere"
            )));
        }
        Ok(format!("\"{text}\""))
    };
    let line = mklink_line(&quoted(link)?, &quoted(target)?);
    let status = crate::process::command("cmd")
        .raw_arg(line)
        .stdout(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "mklink /J failed ({status})"
        )))
    }
}

/// cmd's arguments for a junction, both paths already quoted: `/D` skips AutoRun, and `/S /C "..."`
/// makes cmd take the outer quotes off and run the rest as written.
#[cfg_attr(not(windows), allow(dead_code))]
fn mklink_line(link: &str, target: &str) -> String {
    format!("/D /S /C \"mklink /J {link} {target}\"")
}

/// A release to install: its name here, the archive for this computer, where it is fetched from (in
/// order) and the bytes it must be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The release's tag, which it installs as (`nightly-2026-10-28-0c02067`).
    pub tag: String,
    pub asset: String,
    pub urls: Vec<String>,
    pub sha256: String,
    /// The archive's size as listed; `None` for a release asked for by name, which may be up to
    /// 4 GiB.
    pub size: Option<u64>,
}

/// The most a by-name release's `SHA256SUMS` or signature may be, and its archive.
const MAX_SUMS: usize = 1 << 20;
const MAX_ARCHIVE: u64 = 4 << 30;

/// Redirects are followed only to https.
fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .https_only(true)
        .user_agent("horizon-server")
        // A host that stalls is passed over for the next.
        .timeout_read(Duration::from_secs(60))
        .build()
}

/// The body of `url`, refused past `cap` bytes or 20 seconds.
fn fetch(url: &str, cap: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    agent()
        .get(url)
        .timeout(Duration::from_secs(20))
        .call()
        .map_err(|e| format!("{url}: {e}"))?
        .into_reader()
        .take(cap as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("{url}: {e}"))?;
    if body.len() > cap {
        return Err(format!("{url} is larger than {cap} bytes"));
    }
    Ok(body)
}

/// The newest release for this computer in Horizon's signed releases list (or `tag`), once the list
/// is refreshed into `<root>/.horizon/dist/` (docs/security.md, "Signed lists").
pub fn release(install: &Install, tag: Option<&str>) -> Result<Release, String> {
    let built_in: Vec<String> = horizon_addresses::DIST_BASES
        .iter()
        .map(|base| base.to_string())
        .collect();
    let dir = install.root.join(".horizon").join("dist");
    let anchor = Anchor::built_in();
    horizon_release_sign::dist_store::private_dir(&dir, &anchor)?;
    let snapshot =
        horizon_release_sign::dist_store::refresh(&dir, &anchor, &built_in, fetch)?.snapshot;
    choose(&snapshot, &built_in, tag, &ASSETS, fetch)
}

/// The release `tag` (the newest listed one without it, or for the moving `nightly`) with the
/// first of `candidates` it has. A tag the list doesn't offer is an explicit install by name: its
/// `SHA256SUMS` must be signed for exactly that tag by the current roles' release keys.
fn choose(
    snapshot: &Snapshot,
    built_in: &[String],
    tag: Option<&str>,
    candidates: &[&str],
    fetch: impl Fn(&str, usize) -> Result<Vec<u8>, String>,
) -> Result<Release, String> {
    // A damaged record stops every new download, by name too, until it is repaired.
    if let Some(dist::Record::Damaged(_)) = snapshot.releases {
        return Err(snapshot.releases().expect_err("a damaged record"));
    }
    let tag = tag.filter(|tag| *tag != horizon_release_sign::NIGHTLY);
    let list = match (tag, snapshot.releases()) {
        (Some(tag), list) if !matches!(&list, Ok(list) if list.tag(tag).is_some()) => {
            let bases = list.map_or(built_in, |list| list.bases.as_slice());
            return by_name(snapshot, bases, tag, candidates, fetch);
        }
        (_, list) => list?,
    };
    let listed = match tag {
        Some(tag) => list.tag(tag).expect("listed, as checked above"),
        None => list
            .tags
            .iter()
            .filter(|t| {
                horizon_release_sign::is_build(Channel::Nightly, &t.tag)
                    && first_file(t, candidates).is_some()
            })
            .reduce(|best, t| if newer(&best.tag, &t.tag) { best } else { t })
            .ok_or("Horizon's releases list offers no build for this computer")?,
    };
    let found = first_file(listed, candidates).ok_or_else(|| {
        format!(
            "release {} has no archive for this computer ({})",
            listed.tag,
            candidates.join(", ")
        )
    })?;
    Ok(Release {
        tag: listed.tag.clone(),
        asset: found.name.clone(),
        urls: urls(&list.bases, &listed.tag, &found.name),
        sha256: found.sha256.clone(),
        size: Some(found.size),
    })
}

fn first_file<'a>(listed: &'a dist::Tag, candidates: &[&str]) -> Option<&'a dist::File> {
    candidates.iter().find_map(|name| listed.file(name))
}

fn urls(bases: &[String], tag: &str, file: &str) -> Vec<String> {
    bases
        .iter()
        .map(|base| dist::fill(base, tag, file))
        .collect()
}

fn by_name(
    snapshot: &Snapshot,
    bases: &[String],
    tag: &str,
    candidates: &[&str],
    fetch: impl Fn(&str, usize) -> Result<Vec<u8>, String>,
) -> Result<Release, String> {
    // A dated Nightly's or snapshot's signature is the one bound to its own version.
    let signature = if [Channel::Nightly, Channel::Snapshot]
        .into_iter()
        .any(|channel| horizon_release_sign::is_build(channel, tag))
    {
        horizon_release_sign::SIGNATURE_V2
    } else {
        horizon_release_sign::SIGNATURE
    };
    // Each base's sums and signature are checked together, so a wrong copy is passed over.
    let mut why = format!(
        "no base to fetch {tag}'s {} from",
        horizon_release_sign::SUMS
    );
    let listed = bases
        .iter()
        .find_map(|base| {
            let get = |file: &str| fetch(&dist::fill(base, tag, file), MAX_SUMS);
            let checked = get(horizon_release_sign::SUMS).and_then(|sums| {
                let signature = String::from_utf8_lossy(&get(signature)?).into_owned();
                horizon_release_sign::verify(tag, &sums, &signature, &snapshot.roles.releases)
            });
            checked.map_err(|e| why = e).ok()
        })
        .ok_or_else(|| {
            format!("release {tag} isn't in Horizon's list or signed on its hosts ({why})")
        })?;
    let (asset, sha256) = candidates
        .iter()
        .find_map(|name| listed.iter().find(|(file, _)| file == name))
        .ok_or_else(|| {
            format!(
                "release {tag} has no archive for this computer ({})",
                candidates.join(", ")
            )
        })?;
    Ok(Release {
        tag: tag.to_owned(),
        asset: asset.clone(),
        urls: urls(bases, tag, asset),
        sha256: sha256.clone(),
        size: None,
    })
}

/// Where a release tag stands among Horizon's releases (docs/versioning.md). Releases before 0.2 were
/// tagged `vYYYY.MM.DD[.N]` (any `v` and numbers: `Dated`), compared number by number; from 0.2 they are
/// `vMAJOR.MINOR.PATCH[-PRE]` (`Semver`), and every one of those is newer than every dated one, so
/// v0.2.0 follows v2026.10.19.15. A pre-release (`v0.3.0-rc.1`) comes before its release, as in semver.
/// Nightlies (`nightly-<date>-<commit>`, the only builds since 2026-10-28) follow every release, by date.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TagOrder {
    Dated(Vec<u64>),
    Semver([u64; 3], Prerelease),
    Nightly(String),
}

/// A pre-release's place: (is a release, its identifiers). A release has none and follows every
/// pre-release of its version; identifiers compare one by one, numbers before words, and a shorter
/// list first when one starts the other.
type Prerelease = (bool, Vec<Identifier>);

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Identifier {
    Number(u64),
    Word(String),
}

/// Semver's majors stay below this; a date tag's first number is a year.
const FIRST_YEAR: u64 = 1000;

fn tag_order(tag: &str) -> Option<TagOrder> {
    if let Some(date) = horizon_release_sign::nightly_date(tag) {
        return Some(TagOrder::Nightly(date.to_owned()));
    }
    let rest = tag.strip_prefix('v')?;
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let numbers: Vec<u64> = core
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    match (numbers.as_slice(), pre) {
        (&[major, minor, patch], pre) if major < FIRST_YEAR => {
            let pre = match pre {
                None => (true, Vec::new()),
                Some(pre) => (
                    false,
                    pre.split('.')
                        .map(|id| {
                            if id.is_empty() {
                                None
                            } else {
                                Some(id.parse().map_or_else(
                                    |_| Identifier::Word(id.to_owned()),
                                    Identifier::Number,
                                ))
                            }
                        })
                        .collect::<Option<_>>()?,
                ),
            };
            Some(TagOrder::Semver([major, minor, patch], pre))
        }
        (_, None) => Some(TagOrder::Dated(numbers)),
        (_, Some(_)) => None,
    }
}

/// Whether the release `tag` is newer than `than` ([`TagOrder`]). A tag that isn't a release (an
/// archive installed by hand) is never newer than one, and every release is newer than it.
pub fn newer(tag: &str, than: &str) -> bool {
    match (tag_order(tag), tag_order(than)) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

/// Whether `tag`, the newest build listed, is an update for a server running `current`: a
/// different build that isn't older. Two Nightlies of one day are equal by [`newer`], so the one
/// listed is taken.
pub fn update_available(tag: &str, current: &str) -> bool {
    tag != current && tag_order(tag).is_some() && !newer(current, tag)
}

/// Downloads a release's archive into `<root>/downloads/` from the first of its URLs that serves the
/// bytes it must be; the archive's path.
pub fn download(install: &Install, release: &Release) -> Result<PathBuf, String> {
    download_with(install, release, |url| {
        agent()
            .get(url)
            .call()
            .map(|response| response.into_reader())
            .map_err(|e| format!("downloading {url}: {e}"))
    })
}

fn download_with<R: Read>(
    install: &Install,
    release: &Release,
    open: impl Fn(&str) -> Result<R, String>,
) -> Result<PathBuf, String> {
    let folder = install.root.join("downloads");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    // Staging files a killed update left. A younger one may be another update's, still writing.
    for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(24 * 60 * 60));
        if stale && is_staging(&entry.file_name().to_string_lossy()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let mut why = format!("{} has nowhere to be fetched from", release.asset);
    for url in &release.urls {
        let (path, mut file) = staging(&folder, &release.asset)?;
        match open(url).and_then(|body| save(body, &mut file, release)) {
            Ok(()) => return Ok(path),
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&path);
                why = e;
            }
        }
    }
    Err(why)
}

/// Whether `name` is one [`staging`] makes: `.<pid>-<n>-<asset>`, `<asset>` an archive this
/// computer's releases come as.
fn is_staging(name: &str) -> bool {
    let number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix('.')
        .and_then(|rest| rest.split_once('-'))
        .and_then(|(pid, rest)| Some((pid, rest.split_once('-')?)))
        .is_some_and(|(pid, (n, asset))| number(pid) && number(n) && ASSETS.contains(&asset))
}

/// A downloaded archive, removed however the update ends.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A new file in `folder` for one download of `asset`, created exclusively: two updates never
/// write, check or unpack one another's bytes. Its name ends with `asset`, which `unpack` reads the
/// archive's format from.
fn staging(folder: &Path, asset: &str) -> Result<(PathBuf, std::fs::File), String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    loop {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = folder.join(format!(".{}-{n}-{asset}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            // One a process of the same id left behind.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

/// `body` into `file`, refused past the release's size (or 4 GiB), short of its listed size, or
/// unless it matches its SHA-256. The bytes are counted apart from the hash.
fn save(body: impl Read, file: &mut std::fs::File, release: &Release) -> Result<(), String> {
    let cap = release.size.unwrap_or(MAX_ARCHIVE);
    let mut reader = body.take(cap.saturating_add(1));
    let mut hasher = horizon_release_sign::Sha256::default();
    let mut buffer = vec![0; 1 << 16];
    let mut total = 0u64;
    loop {
        let n = reader
            .read(&mut buffer)
            .map_err(|e| format!("downloading {}: {e}", release.asset))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > cap {
            return Err(format!(
                "{} is larger than {cap} bytes: not installed",
                release.asset
            ));
        }
        hasher.update(&buffer[..n]);
        std::io::Write::write_all(file, &buffer[..n]).map_err(|e| e.to_string())?;
    }
    if let Some(size) = release.size
        && total != size
    {
        return Err(format!(
            "{} is {total} bytes, not the {size} listed: not installed",
            release.asset
        ));
    }
    let got = hasher.hex();
    if got != release.sha256 {
        return Err(format!(
            "{} doesn't match its SHA-256 (got {got}, expected {}): not installed",
            release.asset, release.sha256
        ));
    }
    Ok(())
}

/// Unpacks a release archive into `<root>/releases/<tag>`, with its `.local/horizon-client` linked to the
/// install's prepared game files (which updates keep), as the installers do. It doesn't switch to it.
pub fn unpack(install: &Install, archive: &Path, tag: &str) -> Result<PathBuf, String> {
    if tag.is_empty() || tag.contains(['/', '\\']) || tag.starts_with('.') {
        return Err(format!("{tag:?} isn't a release name"));
    }
    let target = install.release(tag);
    if install.current().as_deref() == Some(tag) {
        return Err(format!("{tag} is the release in use"));
    }
    let scratch = install
        .root
        .join("releases")
        .join(format!(".{tag}.unpacking"));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let result = (|| {
        let name = archive.to_string_lossy();
        if name.ends_with(".zip") {
            let file =
                std::fs::File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
            zip::ZipArchive::new(file)
                .and_then(|mut z| z.extract(&scratch))
                .map_err(|e| format!("{}: {e}", archive.display()))?;
        } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            // tar is on every Linux and macOS, and on Windows 10 and later. The files are the
            // user's, not the archive's owners: as root in a user namespace (an unprivileged LXC
            // or rootless container) taking those fails, and as plain root they'd be strangers'.
            let status = crate::process::command("tar")
                .arg("--no-same-owner")
                .arg("-xzf")
                .arg(archive)
                .arg("-C")
                .arg(&scratch)
                .status()
                .map_err(|e| format!("tar: {e}"))?;
            if !status.success() {
                return Err(format!(
                    "tar couldn't unpack {} ({status})",
                    archive.display()
                ));
            }
        } else {
            return Err(format!(
                "{} is neither a .tar.gz nor a .zip",
                archive.display()
            ));
        }
        let source = find_program(&scratch, &exe("horizon-server"))
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .ok_or_else(|| format!("{} holds no horizon-server", archive.display()))?;
        #[cfg(unix)]
        for name in [
            "horizon-server",
            "horizon-engine",
            "horizon-client",
            "horizon-prepare",
        ] {
            use std::os::unix::fs::PermissionsExt;
            let path = source.join(name);
            if path.is_file() {
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
            }
        }
        if target.exists() {
            std::fs::remove_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        std::fs::rename(&source, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        let game_files = install.root.join("game-files/horizon-client");
        std::fs::create_dir_all(&game_files).map_err(|e| e.to_string())?;
        let local = target.join(".local");
        std::fs::create_dir_all(&local).map_err(|e| e.to_string())?;
        let link = local.join("horizon-client");
        if link.symlink_metadata().is_err() {
            point(&link, &game_files).map_err(|e| format!("{}: {e}", link.display()))?;
        }
        Ok(target.clone())
    })();
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// The first file called `name` under `dir`, breadth first.
fn find_program(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut queue = std::collections::VecDeque::from([dir.to_path_buf()]);
    while let Some(folder) = queue.pop_front() {
        let mut entries: Vec<_> = std::fs::read_dir(&folder).ok()?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type().ok()?;
            if kind.is_file() && entry.file_name() == name {
                return Some(path);
            }
            if kind.is_dir() {
                queue.push_back(path);
            }
        }
    }
    None
}

/// A backup name for the world before a switch to `tag` (backup names take letters, digits, - and _).
pub fn backup_name(tag: &str) -> String {
    let clean: String = tag
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(48)
        .collect();
    format!("before-{clean}")
}

/// `update [--check] [--version TAG] [--archive FILE --version TAG] [--timeout SECONDS]`.
pub fn command(dir: &Path, args: &[String]) -> Result<(), String> {
    let mut check = false;
    let mut as_json = false;
    let mut version = None;
    let mut archive = None;
    let mut timeout = crate::api::UPDATE_TIMEOUT;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--check" => check = true,
            "--json" => as_json = true,
            "--version" => version = Some(value()?),
            "--archive" => archive = Some(PathBuf::from(value()?)),
            "--timeout" => timeout = seconds(&value()?)?,
            other => return Err(format!("update: unknown option {other}")),
        }
    }
    let install = Install::required()?;
    let current = install
        .current()
        .ok_or("the installer's `current` points at no release")?;
    let (tag, archive, staged) = match archive {
        Some(_) if check => return Err("--check reads the releases list: drop --archive".into()),
        Some(archive) => {
            let tag = version
                .ok_or("--archive needs --version NAME: the release name to install it as")?;
            println!(
                "Installing {} as {tag} unverified: an archive you name is yours to check.",
                archive.display()
            );
            (tag, archive, None)
        }
        None => {
            let release = release(&install, version.as_deref())?;
            if check && as_json {
                println!(
                    "{}",
                    json!({
                        "installed": current,
                        "newest": release.tag,
                        "available": update_available(&release.tag, &current),
                        "previous": install.previous(),
                    })
                );
                return Ok(());
            }
            if check {
                if update_available(&release.tag, &current) {
                    println!(
                        "Horizon {} is out; this server runs {current}. `horizon-server update` installs it.",
                        release.tag
                    );
                } else {
                    println!(
                        "Up to date: {current} (the newest release is {}).",
                        release.tag
                    );
                }
                return Ok(());
            }
            if version.is_none() && !update_available(&release.tag, &current) {
                println!("Already on the newest release ({current}).");
                return Ok(());
            }
            if release.tag == current {
                println!("Already on {current}.");
                return Ok(());
            }
            if newer(&current, &release.tag) {
                // Asked for by --version: a rollback is allowed, never done without saying so.
                println!(
                    "{} is older than {current}, which this server runs: installing it as a rollback.",
                    release.tag
                );
            }
            println!("Downloading Horizon {} ({})...", release.tag, release.asset);
            let archive = download(&install, &release)?;
            (release.tag, archive.clone(), Some(Staged(archive)))
        }
    };
    if tag == current {
        println!("Already on {tag}.");
        return Ok(());
    }
    let unpacked = unpack(&install, &archive, &tag);
    drop(staged);
    unpacked?;
    switch_to(dir, &install, &tag, timeout)
}

/// `rollback [--timeout SECONDS]`: back to the release used before the current one.
pub fn rollback(dir: &Path, args: &[String]) -> Result<(), String> {
    let timeout = match args {
        [] => crate::api::UPDATE_TIMEOUT,
        [flag, value] if flag == "--timeout" => seconds(value)?,
        _ => return Err("rollback takes only --timeout SECONDS".into()),
    };
    let install = Install::required()?;
    let previous = install.previous().ok_or(
        "no release to go back to: this install hasn't been updated, or the one before is gone",
    )?;
    switch_to(dir, &install, &previous, timeout)
}

fn seconds(text: &str) -> Result<Duration, String> {
    text.parse()
        .ok()
        .filter(|&s| s > 0 && s <= crate::api::MAX_UPDATE_TIMEOUT.as_secs())
        .map(Duration::from_secs)
        .ok_or_else(|| {
            format!(
                "--timeout needs a number of seconds up to {} (got {text:?})",
                crate::api::MAX_UPDATE_TIMEOUT.as_secs()
            )
        })
}

/// Switches the install to the release `tag`. A running server restarts on it through its supervisor, which
/// goes back by itself if the game isn't up within `timeout`; a stopped one is switched and its game checked.
/// Either way the world is backed up first.
fn switch_to(dir: &Path, install: &Install, tag: &str, timeout: Duration) -> Result<(), String> {
    let Some(client) = Client::open(dir)? else {
        return switch_stopped(dir, install, tag);
    };
    let finished = |status: &Value| status["update"]["finished"].as_u64().unwrap_or(0);
    let before = finished(&client.call("GET", "/api/v1/status", None)?);
    client
        .call(
            "POST",
            "/api/v1/update",
            Some(&json!({ "tag": tag, "timeout": timeout.as_secs() })),
        )
        .map_err(|e| {
            if e == "no such endpoint" {
                "the running server is older than updates: stop it, then run `horizon-server update` again".into()
            } else {
                e
            }
        })?;
    print!("Restarting the server on {tag}");
    // The backup, the stop, the start and, if it fails, the way back.
    let deadline = Instant::now() + timeout + Duration::from_secs(3600);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let status = client.call("GET", "/api/v1/status", None)?;
        if finished(&status) > before {
            let update = &status["update"];
            let last = update["last"].as_str().unwrap_or_default().to_owned();
            if update["ok"] == true {
                println!("\n{last}");
                return Ok(());
            }
            // Rolled back (or stayed): say so once the game is up again on the release it went back to.
            let mut phase = status["phase"].as_str().unwrap_or_default().to_owned();
            let until = Instant::now() + crate::api::UPDATE_TIMEOUT;
            while phase != "running" && phase != "stopping" && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(500));
                print!(".");
                let _ = std::io::Write::flush(&mut std::io::stdout());
                phase = client.call("GET", "/api/v1/status", None)?["phase"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
            }
            println!();
            return Err(if phase == "running" {
                format!("{last}. The game is up again.")
            } else {
                last
            });
        }
        if Instant::now() > deadline {
            println!();
            return Err(
                "no word from the server about the update; `horizon-server logs` shows where it is"
                    .into(),
            );
        }
        print!(".");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }
}

/// The switch for a stopped server (or outside any server folder): the world backed up, `current` moved,
/// and the new game checked to load on this system, else switched back.
fn switch_stopped(dir: &Path, install: &Install, tag: &str) -> Result<(), String> {
    let from = install
        .current()
        .ok_or("the installer's `current` points at no release")?;
    let server = dir.join(config::FILE).is_file();
    let _lock = if server {
        Some(supervisor::lock(dir)?)
    } else {
        None
    };
    let config = if server {
        Config::load(dir)?
    } else {
        Config::default()
    };
    let backed_up = if server {
        let file = backup::file_name(std::time::SystemTime::now(), Some(&backup_name(tag)))?;
        backup::create(dir, &config, &file)?;
        format!(" The world is backed up in {}/{file}.", backup::DIR)
    } else {
        String::new()
    };
    let previous = install.previous();
    install.switch(tag)?;
    if let Err(e) =
        launch::program_in(&config, dir, Some(install)).and_then(|p| engine::check_starts(&p))
    {
        install.switch_back(&from, previous.as_deref())?;
        return Err(format!("stayed on {from}: {e}"));
    }
    println!(
        "Switched from {from} to {tag}.{backed_up}{} `horizon-server rollback` goes back to {from}.",
        if server {
            " The server is stopped: `horizon-server start` runs the new version."
        } else {
            ""
        }
    );
    let (removed, failed) = install.prune(config.updates.keep);
    let pruned = pruned(&removed, &failed);
    if !pruned.is_empty() {
        println!("{pruned}.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_timeout_past_a_day_is_refused() {
        assert_eq!(seconds("90").unwrap(), Duration::from_secs(90));
        assert!(seconds("86400").is_ok());
        assert!(seconds("86401").is_err());
        assert!(seconds("18446744073709551615").is_err());
        assert!(seconds("0").is_err());
    }
    #[test]
    fn windows_updates_choose_the_machine_architecture() {
        assert_eq!(
            assets_for("windows", "x86_64", false),
            &["horizon-windows-x64.zip"]
        );
        assert_eq!(
            assets_for("windows", "aarch64", false),
            &["horizon-windows-arm64.zip", "horizon-windows-x64.zip"]
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-update-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An install as install.sh leaves it, with releases `tags`, the first in use.
    #[cfg(unix)]
    fn installed(name: &str, tags: &[&str]) -> Install {
        // Canonical, as `around` sees it (macOS's temporary folder is behind a link).
        let root = std::fs::canonicalize(scratch(name)).unwrap();
        for tag in tags {
            let release = root.join("releases").join(tag);
            std::fs::create_dir_all(&release).unwrap();
            std::fs::write(release.join("horizon-server"), tag).unwrap();
        }
        std::os::unix::fs::symlink(root.join("releases").join(tags[0]), root.join("current"))
            .unwrap();
        Install { root }
    }

    /// Real junctions, in a folder whose name cmd would split on unquoted (`&`, no space so std doesn't
    /// quote it): `current` moves from one release to the other and nothing else changes.
    #[cfg(windows)]
    #[test]
    fn junctions_switch_in_a_folder_cmd_would_split() {
        let root = std::env::temp_dir().join(format!(
            "horizon-server-junction-mc&co-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for tag in ["v1", "v2", "v%3"] {
            let release = root.join("releases").join(tag);
            std::fs::create_dir_all(&release).unwrap();
            std::fs::write(release.join(exe("horizon-server")), tag).unwrap();
        }
        let install = Install { root: root.clone() };
        let running = root.join("current").join(exe("horizon-server"));
        install.switch("v1").unwrap();
        assert_eq!(std::fs::read_to_string(&running).unwrap(), "v1");
        install.switch("v2").unwrap();
        assert_eq!(std::fs::read_to_string(&running).unwrap(), "v2");
        assert!(root.join("current.switching").symlink_metadata().is_err());
        // Replacing the junction never touched the release it pointed at.
        let v1 = root.join("releases").join("v1").join(exe("horizon-server"));
        assert_eq!(std::fs::read_to_string(v1).unwrap(), "v1");
        // `%` keeps a meaning inside cmd's quotes: refused, and `current` stays where it was.
        let refused = install.switch("v%3").unwrap_err();
        assert!(refused.contains('%'), "{refused}");
        assert_eq!(std::fs::read_to_string(&running).unwrap(), "v2");
        assert!(root.join("current.switching").symlink_metadata().is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_junctions_paths_are_quoted_for_cmd() {
        assert_eq!(
            mklink_line(r#""D:\mc&co\current""#, r#""D:\mc&co\releases\v0.2.95""#),
            r#"/D /S /C "mklink /J "D:\mc&co\current" "D:\mc&co\releases\v0.2.95"""#
        );
    }

    #[test]
    fn tags_compare_by_number() {
        assert!(newer("v2026.10.19", "v2026.10.18.27"));
        assert!(newer("v2026.10.18.27", "v2026.10.18.9"));
        assert!(newer("v2026.10.19.1", "v2026.10.19"));
        assert!(!newer("v2026.10.19", "v2026.10.19"));
        assert!(!newer("v2026.10.18", "v2026.10.19"));
        // An archive installed by hand: any release is newer, and it is never newer than one.
        assert!(newer("v2026.10.19", "local"));
        assert!(!newer("local", "v2026.10.19"));
    }

    #[test]
    fn semver_tags_follow_every_date_tag() {
        // 0.2 follows the last date tags, whatever their numbers.
        assert!(newer("v0.2.0", "v2026.10.19.15"));
        assert!(newer("v0.2.0", "v2026.10.21"));
        assert!(!newer("v2026.10.19.15", "v0.2.0"));
        assert!(!newer("v2099.12.31.99", "v0.2.0"));
        // Within 0.2: patch, minor, and numbers compared as numbers.
        assert!(newer("v0.2.1", "v0.2.0"));
        assert!(!newer("v0.2.0", "v0.2.1"));
        assert!(newer("v0.2.10", "v0.2.9"));
        assert!(newer("v0.3.0", "v0.2.57"));
        assert!(newer("v1.0.0", "v0.99.0"));
        assert!(!newer("v0.2.0", "v0.2.0"));
        // A semver tag is a release: an archive installed by hand is older.
        assert!(newer("v0.2.0", "local"));
        assert!(!newer("local", "v0.2.0"));
    }

    #[test]
    fn prereleases_come_before_their_release() {
        assert!(newer("v0.3.0", "v0.3.0-rc.1"));
        assert!(newer("v0.3.0-rc.1", "v0.2.9"));
        assert!(newer("v0.3.0-beta.2", "v0.3.0-beta.1"));
        assert!(newer("v0.3.0-beta.11", "v0.3.0-beta.2"));
        assert!(newer("v0.3.0-rc.1", "v0.3.0-beta.9"));
        assert!(newer("v0.3.0-beta.1", "v0.3.0-beta"));
        // Numbers come before words; any pre-release still follows every date tag.
        assert!(newer("v0.3.0-alpha", "v0.3.0-1"));
        assert!(newer("v0.2.1-beta.1", "v2026.10.21"));
        assert!(!newer("v0.2.1-beta.1", "v0.2.1"));
        // Not tags: a date tag with a suffix, an empty identifier.
        assert!(newer("v0.2.0", "v2026.10.21-x"));
        assert!(newer("v0.2.0", "v0.3.0-"));
        assert!(newer("v0.2.0", "v0.3.0-rc..1"));
    }

    #[test]
    fn nightlies_follow_every_release() {
        let today = "nightly-2026-10-28-0c02067";
        assert!(newer(today, "v0.2.95"));
        assert!(newer(today, "v2026.10.21"));
        assert!(newer(today, "nightly-2026-10-27-1a2b3c4"));
        assert!(!newer("v0.2.95", today));
        assert!(newer(today, "local"));
        // Two builds of one day: neither is newer, but the one listed is the update.
        let later = "nightly-2026-10-28-9b772b2";
        assert!(!newer(later, today) && !newer(today, later));
        assert!(update_available(later, today));
        assert!(update_available(today, "v0.2.95"));
        assert!(!update_available(today, today));
        assert!(!update_available("v0.2.95", today));
        assert!(!update_available("nightly-2026-10-27-1a2b3c4", today));
        assert!(update_available("v0.2.96", "v0.2.95"));
        assert!(!update_available("v0.2.94", "v0.2.95"));
    }

    #[test]
    fn pruning_orders_dated_and_semver_releases() {
        // `prune` sorts with `newer`: semver releases first, then the dated ones.
        let mut tags = vec!["v2026.10.19.15", "v0.2.1", "v2026.10.21", "v0.2.0", "local"];
        tags.sort_by(|a, b| {
            if newer(a, b) {
                std::cmp::Ordering::Less
            } else if newer(b, a) {
                std::cmp::Ordering::Greater
            } else {
                b.cmp(a)
            }
        });
        assert_eq!(
            tags,
            ["v0.2.1", "v0.2.0", "v2026.10.21", "v2026.10.19.15", "local"]
        );
    }

    #[test]
    fn backup_names_are_valid() {
        let name = backup_name("v2026.10.19");
        assert_eq!(name, "before-v2026-10-19");
        crate::backup::file_name(std::time::SystemTime::now(), Some(&name)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn switching_keeps_the_previous_release() {
        let install = installed("switch", &["v1", "v2"]);
        let exe = install.root.join("current/horizon-server");
        assert_eq!(Install::around(&exe), Some(install.clone()));
        assert_eq!(
            Install::around(&install.release("v2").join("horizon-server")),
            Some(install.clone())
        );
        assert_eq!(install.current().as_deref(), Some("v1"));
        assert_eq!(install.previous(), None);
        install.switch("v2").unwrap();
        assert_eq!(install.current().as_deref(), Some("v2"));
        assert_eq!(install.previous().as_deref(), Some("v1"));
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v2");
        // Undoing it leaves `previous` as it was.
        install.switch_back("v1", None).unwrap();
        assert_eq!(install.current().as_deref(), Some("v1"));
        assert_eq!(install.previous(), None);
        install.switch("v2").unwrap();
        // Rolling back is a switch to the previous release, which then becomes the one to go back to.
        install.switch("v1").unwrap();
        assert_eq!(install.current().as_deref(), Some("v1"));
        assert_eq!(install.previous().as_deref(), Some("v2"));
        // Switching to the release in use changes nothing; to a missing one is refused.
        install.switch("v1").unwrap();
        assert_eq!(install.previous().as_deref(), Some("v2"));
        assert!(
            install
                .switch("v3")
                .unwrap_err()
                .contains("no horizon-server")
        );
        assert_eq!(install.current().as_deref(), Some("v1"));
        std::fs::remove_dir_all(&install.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn pruning_keeps_current_previous_and_the_newest_others() {
        let tags = [
            "v2026.10.19",
            "v2026.10.1",
            "v2026.10.2",
            "v2026.10.10",
            "v2026.10.18.3",
            "local",
        ];
        let install = installed("prune", &tags);
        // After a rollback `previous` can be any release, even the oldest.
        std::fs::write(install.root.join("previous"), "v2026.10.1\n").unwrap();
        std::fs::create_dir_all(install.root.join("releases/.v2026.10.20.unpacking")).unwrap();
        std::fs::write(install.root.join("releases/notes.txt"), "").unwrap();
        let left = || {
            let mut names: Vec<String> = std::fs::read_dir(install.root.join("releases"))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let (removed, failed) = install.prune(1);
        assert_eq!(removed, ["v2026.10.10", "v2026.10.2", "local"]);
        assert!(failed.is_empty());
        assert_eq!(
            left(),
            [
                ".v2026.10.20.unpacking",
                "notes.txt",
                "v2026.10.1",
                "v2026.10.18.3",
                "v2026.10.19"
            ]
        );
        assert_eq!(
            pruned(&removed, &failed),
            "Deleted old releases: v2026.10.10, v2026.10.2, local"
        );
        // Nothing more to delete at the same count; none at all kept besides current and previous.
        assert_eq!(install.prune(1), (Vec::new(), Vec::new()));
        assert_eq!(install.prune(0).0, ["v2026.10.18.3"]);
        assert_eq!(install.current().as_deref(), Some("v2026.10.19"));
        assert_eq!(install.previous().as_deref(), Some("v2026.10.1"));
        // Without a `current` nothing is deleted.
        std::fs::remove_file(install.root.join("current")).unwrap();
        assert_eq!(install.prune(0), (Vec::new(), Vec::new()));
        assert!(install.release("v2026.10.19").is_dir());
        std::fs::remove_dir_all(&install.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn an_archive_unpacks_beside_the_others_with_the_game_files_linked() {
        let install = installed("unpack", &["v1"]);
        let source = scratch("unpack-source");
        let inner = source.join("horizon-v2");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("horizon-server"), "v2").unwrap();
        std::fs::write(inner.join("horizon-engine"), "engine").unwrap();
        let archive = source.join("horizon-server-linux-x86_64.tar.gz");
        let status = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&source)
            .arg("horizon-v2")
            .status()
            .unwrap();
        assert!(status.success());
        let release = unpack(&install, &archive, "v2").unwrap();
        assert_eq!(release, install.release("v2"));
        assert_eq!(
            std::fs::read_to_string(release.join("horizon-engine")).unwrap(),
            "engine"
        );
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(release.join("horizon-engine"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        assert_eq!(
            std::fs::canonicalize(release.join(".local/horizon-client")).unwrap(),
            std::fs::canonicalize(install.root.join("game-files/horizon-client")).unwrap()
        );
        // Not switched yet; nothing left behind; the release in use can't be unpacked over.
        assert_eq!(install.current().as_deref(), Some("v1"));
        assert!(!install.root.join("releases/.v2.unpacking").exists());
        assert!(
            unpack(&install, &archive, "v1")
                .unwrap_err()
                .contains("in use")
        );
        assert!(unpack(&install, &archive, "../x").is_err());
        let empty = source.join("empty.zip");
        zip::ZipWriter::new(std::fs::File::create(&empty).unwrap())
            .finish()
            .unwrap();
        assert!(
            unpack(&install, &empty, "v3")
                .unwrap_err()
                .contains("holds no horizon-server")
        );
        assert!(!install.release("v3").exists());
        std::fs::remove_dir_all(&install.root).unwrap();
        std::fs::remove_dir_all(&source).unwrap();
    }

    const SERVER: &str = "horizon-server-linux-x86_64.tar.gz";
    const BASES: [&str; 2] = [
        "https://one.test/{tag}/{file}",
        "https://two.test/{tag}/{file}",
    ];

    fn hex(byte: char) -> String {
        byte.to_string().repeat(64)
    }

    /// A snapshot whose releases list offers `tags` (each with the files named), whose roles'
    /// release key is `key`.
    fn listing(tags: &[(&str, &[&str])], key: &horizon_release_sign::SigningKey) -> Snapshot {
        use horizon_release_sign::dist::{Body, List, Record, Roles, Root};
        let tags: Vec<_> = tags
            .iter()
            .map(|(tag, files)| {
                let files: Vec<_> = files
                    .iter()
                    .map(|name| json!({"name": name, "sha256": hex('a'), "size": 7}))
                    .collect();
                json!({"tag": tag, "title": tag, "sums": hex('b'), "files": files})
            })
            .collect();
        let body = json!({"tags": tags, "bases": BASES});
        let list = List {
            epoch: 1,
            seq: 1,
            digest: hex('c'),
            issued_at: None,
            body: Body::Releases(serde_json::from_value(body).unwrap()),
            bytes: Vec::new(),
        };
        let mut roles = Roles::from_root(Root::new(vec![key.public()], 1).unwrap());
        roles.epoch = 1;
        roles.releases = vec![key.public()];
        Snapshot {
            dir: PathBuf::new(),
            roles,
            releases: Some(Record::Current(list)),
            registry: None,
            refused: Vec::new(),
        }
    }

    fn offline(url: &str, _: usize) -> Result<Vec<u8>, String> {
        panic!("a listed release fetches nothing before its archive ({url})")
    }

    #[test]
    fn the_newest_listed_build_for_this_computer_is_chosen_with_its_pin() {
        let (key, _) = horizon_release_sign::SigningKey::generate().unwrap();
        let snapshot = listing(
            &[
                ("v0.2.97", &[SERVER]),
                (
                    "nightly-2026-12-06-bbbbbbb",
                    &[SERVER, "horizon-macos-arm64.zip"],
                ),
                ("nightly-2026-12-07-ccccccc", &["horizon-macos-arm64.zip"]),
                ("sdk-0123456789012345678901234567890123456789", &[SERVER]),
                ("launcher@0.2.109", &[SERVER]),
            ],
            &key,
        );
        let chosen = choose(&snapshot, &[], None, &[SERVER], offline).unwrap();
        assert_eq!(
            chosen,
            Release {
                tag: "nightly-2026-12-06-bbbbbbb".into(),
                asset: SERVER.into(),
                urls: vec![
                    format!("https://one.test/nightly-2026-12-06-bbbbbbb/{SERVER}"),
                    format!("https://two.test/nightly-2026-12-06-bbbbbbb/{SERVER}"),
                ],
                sha256: hex('a'),
                size: Some(7),
            }
        );
        // The moving `nightly` means the newest; a listed tag by name takes its pin.
        assert_eq!(
            choose(&snapshot, &[], Some("nightly"), &[SERVER], offline).unwrap(),
            chosen
        );
        let older = choose(&snapshot, &[], Some("v0.2.97"), &[SERVER], offline).unwrap();
        assert_eq!((older.tag.as_str(), older.size), ("v0.2.97", Some(7)));
        // The later of two Nightlies of one day.
        let same_day = listing(
            &[
                ("nightly-2026-12-06-aaaaaaa", &[SERVER]),
                ("nightly-2026-12-06-bbbbbbb", &[SERVER]),
            ],
            &key,
        );
        let later = choose(&same_day, &[], None, &[SERVER], offline).unwrap();
        assert_eq!(later.tag, "nightly-2026-12-06-bbbbbbb");
    }

    #[test]
    fn musl_update_refuses_glibc_before_downloading() {
        let (key, _) = horizon_release_sign::SigningKey::generate().unwrap();
        let snapshot = listing(&[("nightly-2026-12-06-bbbbbbb", &[SERVER])], &key);
        let error = choose(
            &snapshot,
            &[],
            None,
            assets_for("linux", "x86_64", true),
            offline,
        )
        .unwrap_err();
        assert!(error.contains("no build for this computer"), "{error}");
    }

    #[test]
    fn without_a_verified_list_nothing_newest_is_offered() {
        let (key, _) = horizon_release_sign::SigningKey::generate().unwrap();
        let mut snapshot = listing(&[], &key);
        snapshot.releases = None;
        let error = choose(&snapshot, &[], None, &[SERVER], offline).unwrap_err();
        assert!(error.contains("no verified releases list"), "{error}");
        snapshot.releases = Some(dist::Record::Damaged("bad".into()));
        let error = choose(&snapshot, &[], None, &[SERVER], offline).unwrap_err();
        assert!(error.contains("damaged"), "{error}");
        // Not by name either: `offline` would panic at a fetch.
        let error = choose(&snapshot, &[], Some("v0.2.90"), &[SERVER], offline).unwrap_err();
        assert!(error.contains("damaged"), "{error}");
        // A list whose only archives for this computer are under a release, an incomplete Nightly
        // name, SDK or launcher tags offers no build: only a Nightly is ever the newest.
        let others = listing(
            &[
                ("v0.2.97", &[SERVER]),
                ("nightly-2026-12-09", &[SERVER]),
                ("nightly-2026-12-06-bbbbbbb", &["horizon-macos-arm64.zip"]),
                ("sdk-0123456789012345678901234567890123456789", &[SERVER]),
                ("launcher@0.2.109", &[SERVER]),
            ],
            &key,
        );
        let error = choose(&others, &[], None, &[SERVER], offline).unwrap_err();
        assert!(error.contains("no build for this computer"), "{error}");
    }

    #[test]
    fn a_release_not_listed_installs_by_name_only_signed_for_its_tag_by_the_roles_key() {
        use horizon_release_sign::{SigningKey, sums_file};
        let (key, _) = SigningKey::generate().unwrap();
        let (other, _) = SigningKey::generate().unwrap();
        let snapshot = listing(&[("nightly-2026-12-07-ccccccc", &[SERVER])], &key);
        let sums = sums_file(&[(SERVER.to_string(), hex('d'))]);
        // The hosts: the first base has nothing, the second serves `tag`'s files signed by `signer`
        // for `signed_for`.
        let hosts = |signer: &SigningKey, signed_for: &str, signature: &str| {
            let (sums, line, file) = (
                sums.clone(),
                signer.sign(signed_for, sums.as_bytes()),
                signature.to_owned(),
            );
            move |url: &str, cap: usize| -> Result<Vec<u8>, String> {
                assert_eq!(cap, MAX_SUMS);
                let (host, rest) = url.trim_start_matches("https://").split_once('/').unwrap();
                match (host, rest.rsplit('/').next().unwrap()) {
                    ("two.test", "SHA256SUMS") => Ok(sums.clone().into_bytes()),
                    ("two.test", name) if name == file => Ok(line.clone().into_bytes()),
                    _ => Err("404".into()),
                }
            }
        };
        let old = "nightly-2026-11-30-aaaaaaa";
        let chosen = choose(
            &snapshot,
            &[],
            Some(old),
            &[SERVER],
            hosts(&key, old, "SHA256SUMS.v2.sig"),
        )
        .unwrap();
        assert_eq!(
            (chosen.tag.as_str(), chosen.sha256.clone()),
            (old, hex('d'))
        );
        assert_eq!((chosen.size, chosen.urls.len()), (None, 2));
        // A release tag reads SHA256SUMS.sig; a dated snapshot, like a Nightly, its own.
        let ok = choose(
            &snapshot,
            &[],
            Some("v0.2.90"),
            &[SERVER],
            hosts(&key, "v0.2.90", "SHA256SUMS.sig"),
        );
        assert_eq!(ok.unwrap().tag, "v0.2.90");
        let snap = "snapshot-2026-11-29-bbbbbbb";
        let ok = choose(
            &snapshot,
            &[],
            Some(snap),
            &[SERVER],
            hosts(&key, snap, "SHA256SUMS.v2.sig"),
        );
        assert_eq!(ok.unwrap().tag, snap);
        // A base whose sums aren't signed for the tag is passed over for the next one's.
        let (wrong, right) = (
            other.sign(old, sums.as_bytes()),
            key.sign(old, sums.as_bytes()),
        );
        let served = sums.clone();
        let mixed = move |url: &str, _: usize| -> Result<Vec<u8>, String> {
            match url.rsplit('/').next().unwrap() {
                "SHA256SUMS" => Ok(served.clone().into_bytes()),
                _ if url.contains("one.test") => Ok(wrong.clone().into_bytes()),
                _ => Ok(right.clone().into_bytes()),
            }
        };
        let found = choose(&snapshot, &[], Some(old), &[SERVER], mixed).unwrap();
        assert_eq!(found.sha256, hex('d'));
        // Another key, another tag's signature, or a Nightly's channel signature: refused.
        assert!(
            choose(
                &snapshot,
                &[],
                Some(old),
                &[SERVER],
                hosts(&other, old, "SHA256SUMS.v2.sig")
            )
            .is_err()
        );
        assert!(
            choose(
                &snapshot,
                &[],
                Some(old),
                &[SERVER],
                hosts(&key, "nightly-2026-12-07-ccccccc", "SHA256SUMS.v2.sig")
            )
            .is_err()
        );
        assert!(
            choose(
                &snapshot,
                &[],
                Some(old),
                &[SERVER],
                hosts(&key, old, "SHA256SUMS.sig")
            )
            .is_err()
        );
        // With no list, the built-in bases are asked.
        let mut bare = listing(&[], &key);
        bare.releases = None;
        let built_in = [BASES[1].to_string()];
        let found = choose(
            &bare,
            &built_in,
            Some(old),
            &[SERVER],
            hosts(&key, old, "SHA256SUMS.v2.sig"),
        )
        .unwrap();
        assert_eq!(found.urls, vec![format!("https://two.test/{old}/{SERVER}")]);
    }

    #[test]
    fn a_download_takes_the_first_base_that_serves_the_pinned_bytes() {
        let install = Install {
            root: scratch("download-bases"),
        };
        let good = b"archive".to_vec();
        let release = Release {
            tag: "v1".into(),
            asset: "a.tar.gz".into(),
            urls: vec!["short".into(), "long".into(), "wrong".into(), "good".into()],
            sha256: horizon_release_sign::sha256_hex(&good),
            size: Some(good.len() as u64),
        };
        let served = |url: &str| -> Result<std::io::Cursor<Vec<u8>>, String> {
            Ok(std::io::Cursor::new(match url {
                "short" => b"archiv".to_vec(),
                "long" => b"archive!".to_vec(),
                "wrong" => b"ARCHIVE".to_vec(),
                _ => good.clone(),
            }))
        };
        let path = download_with(&install, &release, served).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), good);
        // None serves it: refused, and nothing is left behind.
        let mut bad = release.clone();
        bad.urls.truncate(3);
        let error = download_with(&install, &bad, served).unwrap_err();
        assert!(error.contains("doesn't match its SHA-256"), "{error}");
        // The bytes are counted apart from the hash: a longer or shorter body than the listed size
        // is refused even when the list pins its SHA-256.
        let error = download_with(
            &install,
            &Release {
                urls: vec!["long".into()],
                sha256: horizon_release_sign::sha256_hex(b"archive!"),
                ..release.clone()
            },
            served,
        )
        .unwrap_err();
        assert!(error.contains("is larger than 7 bytes"), "{error}");
        let error = download_with(
            &install,
            &Release {
                urls: vec!["short".into()],
                sha256: horizon_release_sign::sha256_hex(b"archiv"),
                ..release
            },
            served,
        )
        .unwrap_err();
        assert!(error.contains("is 6 bytes, not the 7 listed"), "{error}");
        let left: Vec<_> = std::fs::read_dir(install.root.join("downloads"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            left.len(),
            1,
            "only the first good download stays: {left:?}"
        );
        // An update's archive goes however it ends.
        drop(Staged(path.clone()));
        assert!(!path.exists());
    }

    /// A download clears staging files older than a day, which a killed update left, and keeps
    /// younger ones: another update may still be writing them.
    #[test]
    fn a_download_clears_only_staging_files_older_than_a_day() {
        let install = Install {
            root: scratch("download-stale"),
        };
        let folder = install.root.join("downloads");
        std::fs::create_dir_all(&folder).unwrap();
        let day = Duration::from_secs(24 * 60 * 60);
        // A computer no release archive is built for keeps no staging files.
        let Some(asset) = ASSETS.first() else {
            return;
        };
        let (old, young) = (format!(".1-0-{asset}"), format!(".2-0-{asset}"));
        let unnumbered = format!(".1-x-{asset}");
        for (name, age) in [
            (old.as_str(), 2 * day),
            (young.as_str(), day / 2),
            (".keep", 2 * day),
            (".1-x-other", 2 * day),
            (".123-0-notes.txt", 2 * day),
            (unnumbered.as_str(), 2 * day),
        ] {
            let file = std::fs::File::create(folder.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
        }
        let good = b"archive".to_vec();
        let release = Release {
            tag: "v1".into(),
            asset: "a.tar.gz".into(),
            urls: vec!["good".into()],
            sha256: horizon_release_sign::sha256_hex(&good),
            size: Some(good.len() as u64),
        };
        download_with(&install, &release, |_| {
            Ok(std::io::Cursor::new(good.clone()))
        })
        .unwrap();
        assert!(!folder.join(old).exists());
        assert!(folder.join(young).exists());
        // Old dot files the updater didn't make stay.
        for kept in [".keep", ".1-x-other", ".123-0-notes.txt", &unnumbered] {
            assert!(folder.join(kept).exists(), "{kept}");
        }
    }

    /// Two updates at once each check and keep only the bytes they downloaded: one that fails while
    /// the other is mid-download neither changes nor removes the other's file.
    #[test]
    fn two_downloads_at_once_each_keep_only_their_own_bytes() {
        use std::sync::{Arc, Barrier};
        struct Paused(std::io::Cursor<Vec<u8>>, Option<Arc<Barrier>>);
        impl Read for Paused {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0.position() == 3
                    && let Some(gate) = self.1.take()
                {
                    gate.wait();
                }
                let end = buf.len().min(3);
                self.0.read(&mut buf[..end])
            }
        }
        let install = Install {
            root: scratch("download-at-once"),
        };
        let good = b"archive".to_vec();
        let release = Release {
            tag: "v1".into(),
            asset: "a.tar.gz".into(),
            urls: vec!["one".into()],
            sha256: horizon_release_sign::sha256_hex(&good),
            size: Some(7),
        };
        let gate = Arc::new(Barrier::new(2));
        let first = {
            let (install, release, gate, good) =
                (install.clone(), release.clone(), gate.clone(), good.clone());
            std::thread::spawn(move || {
                download_with(&install, &release, |_| {
                    Ok(Paused(
                        std::io::Cursor::new(good.clone()),
                        Some(gate.clone()),
                    ))
                })
            })
        };
        let second = download_with(&install, &release, |_| {
            Ok(Paused(std::io::Cursor::new(b"ARCHIVE".to_vec()), None))
        });
        gate.wait();
        assert!(second.is_err());
        let path = first.join().unwrap().unwrap();
        assert_eq!(std::fs::read(path).unwrap(), good);
    }
}
