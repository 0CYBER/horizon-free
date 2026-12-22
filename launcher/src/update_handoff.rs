//! The launcher's own update from its window (#9287). The window downloads and checks the new
//! launcher in the background ([`backend::stage_update`]) and says "A new version is available".
//! Update starts this launcher's file again as the installer and quits:
//! `horizon-launcher apply-update <tag> <staged file> [--restart [-- <the window's arguments>]]`.
//! The installer waits until the window's process has exited (its stdin is a pipe only that
//! process holds, which closes with it). If the launcher in place is already that version or newer
//! it changes nothing. Otherwise it checks the signed SHA-256 again and puts the new launcher in
//! place ([`backend::place_checked`], the same code `horizon-launcher update` uses), then starts
//! it. When that fails it starts the old one again, which says why ([`take_failure`]). A window
//! closed with an update staged hands it over the same way without the restart ([`on_close`]), and
//! says so while it waits, so the next start is the new launcher; a failure there is said at that
//! start. Only quitting for a data move drops it ([`forget`]), and the next start checks again.
//!
//! `main` handles the command before the CLI parser, so MCP and the completions never list it.
//! Every launcher keeps it: the installer is whatever launcher file is in place when Update is
//! pressed, so a window and its installer can be different versions and this command line can't
//! change. The SHA-256 travels in [`SHA256_ENV`], which an older installer ignores; an older window
//! gives none, and a file that can't be checked doesn't go in.
//!
//! One exception, the bridge from the stopgap mirror launchers ([`bridge_target`]): their windows
//! start the staged build itself as the installer, told the file to replace in [`TARGET_ENV`]. It
//! puts only a copy of itself over an older mirror launcher ([`install_bridge`]).
use crate::backend::{self, Staged};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

pub const COMMAND: &str = "apply-update";
const RESTART: &str = "--restart";
const SHA256_ENV: &str = "HORIZON_LAUNCHER_UPDATE_SHA256";
/// The launcher file to replace, set only by the windows of the mirror launchers
/// (0.2.109-mirror.2 to mirror.4): for a `-mirror` update they start the staged build as its own
/// installer, from its stage, and the SHA-256 in [`SHA256_ENV`] is the one their mirror key
/// signed. No launcher from main sets it, and every command its update route starts goes without
/// both ([`without_handoff_env`]). Read only by [`bridge_target`], and only in a mirror build.
///
/// The cost: the bridge stays while a mirror.2-4 launcher may hand over this way. Those take the
/// newest `-mirror` tag they are offered, so every `-mirror` build published for them must keep
/// it; it can go once no `-mirror` tag is published for them any more.
const TARGET_ENV: &str = "HORIZON_LAUNCHER_UPDATE_TARGET";

/// `cmd` without the handoff's variables this process may have been given: a launcher it starts
/// never takes them for its own ([`TARGET_ENV`]).
pub(crate) fn without_handoff_env(cmd: &mut Command) -> &mut Command {
    cmd.env_remove(TARGET_ENV).env_remove(SHA256_ENV)
}
/// On a launcher started by a restart for links.json's `min_launcher` (`min_launcher`): the new
/// one, or the old one again after a failure, or this one when the new one was already in place.
/// That launcher doesn't restart for the minimum again. The window gives it to its installer,
/// which gives it to the launcher it starts; read once at startup and removed
/// ([`take_min_restarted_env`]), so no game or other program inherits it.
pub const MIN_RESTARTED_ENV: &str = "HORIZON_LAUNCHER_MIN_RESTARTED";
static MIN_RESTARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Notes [`MIN_RESTARTED_ENV`] and removes it from this process's environment. Called first at
/// startup, before other threads run.
pub fn take_min_restarted_env() {
    if std::env::var_os(MIN_RESTARTED_ENV).is_some() {
        MIN_RESTARTED.store(true, std::sync::atomic::Ordering::Relaxed);
        std::env::remove_var(MIN_RESTARTED_ENV);
    }
}

/// Whether a restart for the minimum started this launcher ([`MIN_RESTARTED_ENV`]).
pub fn min_restarted() -> bool {
    MIN_RESTARTED.load(std::sync::atomic::Ordering::Relaxed)
}

/// How long the installer waits for the window to exit before it goes on: the replacement works
/// under a running launcher too (the old file is moved aside, not overwritten).
const WAIT: Duration = Duration::from_secs(60);

/// The update Update ([`start_now`]) or a closing window ([`on_close`]) hands over.
static PENDING: Mutex<Option<Staged>> = Mutex::new(None);

pub fn set_pending(staged: Option<Staged>) {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = staged;
}

/// Drops a staged update without installing it, and its stage: the window quits for the data move,
/// whose worker copies the data folder the stage is in. The launcher it restarts checks again.
pub fn forget() {
    let staged = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(staged) = staged {
        backend::remove_stage(&backend::update_work_dir(), &staged.payload);
    }
}

/// What a closing window does with its staged update.
#[derive(Debug, PartialEq)]
enum Close {
    Nothing,
    /// Drop it with its stage, as [`forget`] does.
    Drop(Staged),
    /// Hand it to the installer, which doesn't start the launcher again.
    Install(Staged),
}

/// Whether closing the window installs a staged update: not in a copy that doesn't replace itself
/// (a development build, `HORIZON_LAUNCHER_NO_SELF_UPDATE`) or that a package manager owns.
pub fn installs_on_close() -> bool {
    installs_when(
        backend::self_update_allowed(),
        backend::package_managed_launcher(),
    )
}

fn installs_when(self_update_allowed: bool, package_managed: bool) -> bool {
    self_update_allowed && !package_managed
}

fn close_with(staged: Option<Staged>, installs: bool) -> Close {
    match staged {
        None => Close::Nothing,
        Some(staged) if installs => Close::Install(staged),
        Some(staged) => Close::Drop(staged),
    }
}

/// The window is closing: a staged update goes in once this process has exited, and the next start
/// is the new launcher. A game started from the window is a process of its own, which the
/// installer neither waits for nor touches. An installer that doesn't start is said at the next
/// start, as one that fails is ([`take_failure`]).
pub fn on_close() {
    let staged = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
    match close_with(staged, installs_on_close()) {
        Close::Nothing => {}
        Close::Drop(staged) => backend::remove_stage(&backend::update_work_dir(), &staged.payload),
        Close::Install(staged) => {
            if let Err(e) = hand_over(&staged, false) {
                record_failure(&staged.tag, &e);
            }
        }
    }
}

/// Update was pressed: starts the installer for the staged update with a restart (true; the
/// caller quits right after), or reports that none is staged (false: the file in place already is
/// the new launcher, another window or `horizon-launcher update` put it there). `for_minimum`:
/// the restart is the one for links.json's `min_launcher` ([`MIN_RESTARTED_ENV`]).
pub fn start_now(for_minimum: bool) -> Result<bool, String> {
    let staged = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
    match staged {
        Some(staged) => hand_over_with(&staged, true, for_minimum).map(|()| true),
        None => Ok(false),
    }
}

/// Starts the installer for `staged`; the caller quits right after. With `restart` the installer
/// starts the new launcher with this one's arguments.
pub fn hand_over(staged: &Staged, restart: bool) -> Result<(), String> {
    hand_over_with(staged, restart, false)
}

fn hand_over_with(staged: &Staged, restart: bool, for_minimum: bool) -> Result<(), String> {
    backend::mark_handed_over(staged);
    let installer = backend::update_target();
    let mut cmd = installer_command(
        &installer,
        staged,
        restart,
        for_minimum,
        std::env::args_os().skip(1),
    );
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Not in the terminal's process group: closing the window's terminal doesn't stop it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| {
        backend::remove_stage(&backend::update_work_dir(), &staged.payload);
        format!("Could not start {}: {e}", installer.display())
    })?;
    // The pipe's other end stays open until this process exits: the installer's sign to go on.
    std::mem::forget(child.stdin.take());
    Ok(())
}

fn installer_command(
    installer: &Path,
    staged: &Staged,
    restart: bool,
    for_minimum: bool,
    window_args: impl IntoIterator<Item = OsString>,
) -> Command {
    let mut cmd = crate::process::command(installer);
    without_handoff_env(&mut cmd)
        .args(installer_args(staged, restart, window_args))
        .env(SHA256_ENV, &staged.sha256);
    if for_minimum {
        cmd.env(MIN_RESTARTED_ENV, "1");
    }
    cmd
}

/// What the installer starts after it ran: the launcher in place (the new one, or the old one
/// after a failure) with the window's `args`, and [`MIN_RESTARTED_ENV`] when it was a restart
/// for the minimum.
fn restart_command(target: &Path, args: Vec<OsString>, for_minimum: bool) -> Command {
    let mut cmd = crate::process::command(target);
    without_handoff_env(&mut cmd)
        .args(args)
        .stdin(Stdio::null());
    if for_minimum {
        cmd.env(MIN_RESTARTED_ENV, "1");
    }
    cmd
}

fn installer_args(
    staged: &Staged,
    restart: bool,
    window_args: impl IntoIterator<Item = OsString>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        COMMAND.into(),
        staged.tag.clone().into(),
        staged.payload.clone().into(),
    ];
    if restart {
        args.push(RESTART.into());
        args.push("--".into());
        args.extend(window_args);
    }
    args
}

/// What the installer was asked: the update, and the arguments to start the new launcher with.
#[derive(Debug, PartialEq)]
struct Request {
    staged: Staged,
    restart: Option<Vec<OsString>>,
}

/// `args` after the program's name and [`SHA256_ENV`]'s value (empty from an older window, which
/// no file matches); None unless they are an installer's whole command line.
fn parse(args: impl IntoIterator<Item = OsString>, sha256: String) -> Option<Request> {
    let mut args = args.into_iter();
    if args.next()? != COMMAND {
        return None;
    }
    let tag = args.next()?.into_string().ok()?;
    let payload = PathBuf::from(args.next()?);
    let restart = match args.next() {
        None => None,
        Some(flag) if flag == RESTART => match args.next() {
            None => Some(Vec::new()),
            Some(dashes) if dashes == "--" => Some(args.collect()),
            Some(_) => return None,
        },
        Some(_) => return None,
    };
    Some(Request {
        staged: Staged {
            tag,
            payload,
            sha256,
        },
        restart,
    })
}

/// The installer, when this process was started as one (Some(exit code)); None otherwise.
pub fn run() -> Option<i32> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first()? != COMMAND {
        return None;
    }
    let sha256 = std::env::var(SHA256_ENV).unwrap_or_default();
    let Some(request) = parse(args, sha256) else {
        eprintln!(
            "usage: horizon-launcher {COMMAND} <tag> <staged file> [{RESTART} [-- <arguments>]]"
        );
        return Some(2);
    };
    let own = backend::own_tag();
    let bridge = bridge_target(
        std::env::var_os(TARGET_ENV),
        &request.staged.tag,
        &own,
        MIRROR_SYSTEM,
    );
    wait_for_window(WAIT);
    let (result, startable) = match &bridge {
        Ok(None) => (install(&request.staged), true),
        Ok(Some(target)) => {
            let Bridged { result, startable } = match running_binary_sha256() {
                Ok(running) => install_bridge(
                    &request.staged,
                    target,
                    &Installer {
                        work: &backend::update_work_dir(),
                        own: &own,
                        running: &running,
                    },
                    bridge_version,
                    backend::place_staged_at,
                ),
                Err(e) => Bridged {
                    result: Err(format!("{} was not installed: {e}", request.staged.tag)),
                    startable: false,
                },
            };
            (result, startable)
        }
        Err(refused) => (Err(refused.clone()), false),
    };
    // Gone either way: a failed update is downloaded again at the next try. Other launchers' stages
    // are theirs.
    backend::remove_stage(&backend::update_work_dir(), &request.staged.payload);
    if let Err(e) = &result {
        record_failure(&request.staged.tag, e);
    }
    if let (Some(args), Some(target)) = (request.restart, restart_target(&bridge, startable)) {
        let mut cmd = restart_command(&target, args, min_restarted());
        if let Err(e) = cmd.spawn() {
            record_failure(&request.staged.tag, &not_restarted(&result, &e));
        }
    }
    Some(i32::from(result.is_err()))
}

/// The failure to record when the launcher couldn't be started again after `result`: the
/// install's own failure stays, with this one after it.
fn not_restarted(result: &Result<(), String>, spawn: &std::io::Error) -> String {
    match result {
        Ok(()) => spawn.to_string(),
        Err(first) => format!("{first}\nThe launcher could not be started again either: {spawn}"),
    }
}

/// Whether mirror launchers were built for this system: Linux and Windows only.
const MIRROR_SYSTEM: bool = cfg!(any(target_os = "linux", windows));

/// The bridge from the mirror launchers' windows ([`TARGET_ENV`]): `given` is that variable,
/// `tag` the staged update's and `own` this build's tag. Ok(None) without it, and in a build that
/// isn't a mirror build or on a `system` no mirror launcher was built for (no mirror launcher
/// hands over to one, and so no list-checked update is ever turned into this): the usual handoff. With it, this build is the staged update and
/// installs itself, but only over an absolute path to a file that exists, and only as its own
/// tag; anything else is refused. The list check ([`backend::offered_stage`]) is skipped there:
/// the mirror launcher's home has no lists yet, and a list never offers a build as an update of
/// itself. What it checks instead is in [`install_bridge`].
fn bridge_target(
    given: Option<OsString>,
    tag: &str,
    own: &str,
    system: bool,
) -> Result<Option<PathBuf>, String> {
    let Some(given) = given.filter(|_| system && mirror_version(own).is_some()) else {
        return Ok(None);
    };
    let target = PathBuf::from(&given);
    if !target.is_absolute() || !target.is_file() {
        return Err(format!(
            "{tag} was not installed: {TARGET_ENV} is {}, not the absolute path of a launcher file.",
            target.display()
        ));
    }
    if tag != own {
        return Err(format!(
            "{tag} was not installed: the installer the window started is {own}, not that update."
        ));
    }
    Ok(Some(target))
}

/// `X.Y.Z` and N of a mirror launcher's version or tag (`0.2.109-mirror.4`,
/// `launcher@0.2.109-mirror.4`), and nothing else: numbers only, nothing after N.
fn mirror_version(version: &str) -> Option<(&str, u64)> {
    let version = version
        .strip_prefix(backend::LAUNCHER_TAG_PREFIX)
        .unwrap_or(version);
    let (core, n) = version.split_once("-mirror.")?;
    let number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = core.split('.').collect();
    (parts.len() == 3 && parts.iter().all(|p| number(p)) && number(n))
        .then(|| n.parse().ok().map(|n| (core, n)))
        .flatten()
}

/// Whether the launcher in place, `installed` (its `--version`), is one the bridge may replace:
/// a mirror launcher of this build's `X.Y.Z` and an older N. That is exactly the one migration
/// the bridge is for (mirror.2-4 to this build); anything else, even a newer launcher or one
/// whose version can't be read, stays as it is.
fn older_mirror(installed: Option<&str>, own: &str) -> Result<(), String> {
    let theirs = installed.and_then(mirror_version);
    match (theirs, mirror_version(own)) {
        (Some((core, n)), Some((own_core, own_n))) if core == own_core && n < own_n => Ok(()),
        _ => Err(format!(
            "{own} was not installed: the launcher it would replace is {}, not a mirror launcher \
             older than this one.",
            installed.unwrap_or("not a launcher whose version could be read")
        )),
    }
}

/// What the installer starts again after it ran. On the usual handoff, the launcher in place. On
/// the bridge, the file the window named, never this build, whose stage is gone by then: the new
/// launcher, or after a refusal the old one, unchanged, when it was `startable` (it read as a
/// launcher and is still the same file). After a refused [`TARGET_ENV`], nothing.
fn restart_target(bridge: &Result<Option<PathBuf>, String>, startable: bool) -> Option<PathBuf> {
    match bridge {
        Ok(None) => Some(backend::update_target()),
        Ok(Some(target)) => startable.then(|| target.clone()),
        Err(_) => None,
    }
}

/// How long the bridge waits for the target's `--version`. A mirror launcher answers at once; a
/// file that hasn't by then is not taken for one.
const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// How long a `--version` run that succeeded has, at least, to hand its output over.
const PROBE_GRACE: Duration = Duration::from_secs(1);

/// The version of the launcher the bridge would replace: only from a run that ends in time and
/// succeeds ([`backend::launcher_version_within`]). Main's own route waits as long as it takes
/// ([`backend::installed_launcher_version`]).
fn bridge_version(target: &Path) -> Option<String> {
    backend::launcher_version_within(target, PROBE_LIMIT, PROBE_GRACE)
}

/// The SHA-256 of the binary this process runs: through the running image itself on Linux
/// (`/proc/self/exe`, even when the path was replaced since), by its path elsewhere.
fn running_binary_sha256() -> Result<String, String> {
    #[cfg(target_os = "linux")]
    let path = PathBuf::from("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let path = std::env::current_exe().map_err(|e| e.to_string())?;
    backend::file_sha256(&path)
}

/// Where the bridge's installer runs: the update folder, its own tag and the SHA-256 of its own
/// binary.
struct Installer<'a> {
    work: &'a Path,
    own: &'a str,
    running: &'a str,
}

/// What the bridge did, and whether the file it names may be started again ([`restart_target`]).
#[derive(Debug, PartialEq)]
struct Bridged {
    result: Result<(), String>,
    startable: bool,
}

/// A file as the system knows it: replaced, even by one of the same size, it is another one.
#[derive(Debug, PartialEq)]
struct FileId {
    volume: u64,
    index: u64,
    size: u64,
    modified: (i64, i64),
}

impl FileId {
    #[cfg(unix)]
    fn of(path: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path)?;
        Ok(FileId {
            volume: m.dev(),
            index: m.ino(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
        })
    }

    #[cfg(windows)]
    fn of(path: &Path) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let file = fs::File::open(path)?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // An OS-owned output buffer; `file` keeps the handle live.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let wide = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
        Ok(FileId {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: wide(info.nFileIndexHigh, info.nFileIndexLow),
            size: wide(info.nFileSizeHigh, info.nFileSizeLow),
            modified: (
                i64::from(info.ftLastWriteTime.dwHighDateTime),
                i64::from(info.ftLastWriteTime.dwLowDateTime),
            ),
        })
    }
}

/// The bridge's install of `staged` over `target`, under that file's update lock, the lock the
/// mirror launchers take too. Nothing goes in unless all of these hold:
/// - the launcher there (`version` of it, read under the lock) is a mirror launcher older than
///   this build ([`older_mirror`]);
/// - the stage's archive still has the window's signed SHA-256, and what goes in is unpacked from
///   it again ([`backend::place_checked`]);
/// - that binary is byte for byte the one running as this installer (`running`): the bridge only
///   ever puts a copy of itself in, the build the mirror launcher checked with its mirror key
///   before it started it. So a stage left on disk, or a caller setting the variables, can't get
///   any other code in: at most a copy of the very binary it already runs;
/// - `target` is still the file whose version was read ([`FileId`]), checked again as the last
///   thing before the swap.
fn install_bridge(
    staged: &Staged,
    target: &Path,
    installer: &Installer,
    version: impl FnOnce(&Path) -> Option<String>,
    place: impl FnOnce(&Staged, &Path, &dyn Fn(&Path) -> std::io::Result<()>) -> Result<(), String>,
) -> Bridged {
    let refused = |why: String| Bridged {
        result: Err(why),
        startable: false,
    };
    let _lock = match backend::lock_update(&backend::update_lock_file(target)) {
        Ok(lock) => lock,
        Err(e) => return refused(e),
    };
    let checked = match FileId::of(target) {
        Ok(id) => id,
        Err(e) => return refused(format!("{}: {e}", target.display())),
    };
    let installed = version(target);
    let result = older_mirror(installed.as_deref(), installer.own).and_then(|()| {
        backend::place_checked(installer.work, staged, |new| {
            place(new, target, &|copy| {
                let bytes = backend::file_sha256(copy).map_err(std::io::Error::other)?;
                if bytes != installer.running {
                    return Err(std::io::Error::other(format!(
                        "{} is not the build this installer runs",
                        staged.tag
                    )));
                }
                if FileId::of(target)? != checked {
                    return Err(std::io::Error::other(format!(
                        "{} was replaced while this update was checked",
                        target.display()
                    )));
                }
                Ok(())
            })
        })
    });
    // Started again: the new launcher, or the old one when it is a launcher and still that file.
    let startable = result.is_ok()
        || (installed.is_some() && FileId::of(target).is_ok_and(|now| now == checked));
    Bridged { result, startable }
}

fn wait_for_window(limit: Duration) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(limit);
}

/// The handoff is an operation of its own, on its own snapshot: a staged update goes in only while
/// the releases list still offers it, proven again with today's roles ([`backend::offered_stage`]).
fn install(staged: &Staged) -> Result<(), String> {
    let work = backend::update_work_dir();
    let target = backend::update_target();
    let installed = backend::installed_launcher_version(&target);
    let Some(staged) = still_wanted(installed.as_deref(), staged, || {
        let snapshot = crate::dist::snapshot()?;
        backend::offered_stage(&snapshot, &work, staged, &backend::own_tag())
            .map_err(|why| format!("{} was not installed: {why}", staged.tag))
    })?
    else {
        return Ok(());
    };
    install_locked(
        &backend::update_lock_file(&target),
        || backend::installed_launcher_version(&target),
        &staged,
        &work,
        backend::place_staged,
    )
}

/// `staged` as `offered` proves it, or None, unasked, when the launcher in place is already that
/// version or a newer one: nothing to install, and nothing to say.
fn still_wanted(
    installed: Option<&str>,
    staged: &Staged,
    offered: impl FnOnce() -> Result<Staged, String>,
) -> Result<Option<Staged>, String> {
    if backend::already_in_place(installed, &staged.tag) {
        return Ok(None);
    }
    offered().map(Some)
}

/// [`install_over`] under the update lock ([`backend::lock_update`]), with the version in place
/// read only once it is held: an installer that waited for another one sees what that one put in.
fn install_locked(
    lock: &Path,
    installed: impl FnOnce() -> Option<String>,
    staged: &Staged,
    work: &Path,
    place: impl FnOnce(&Staged) -> Result<(), String>,
) -> Result<(), String> {
    let _lock = backend::lock_update(lock)?;
    install_over(installed().as_deref(), staged, work, place)
}

/// `installed` is the version of the launcher in place, which may have changed since this update
/// was staged: `horizon-launcher update` or another window can have put this version there, or a
/// newer one this older stage must not replace. Only what a launcher downloaded and whose signed
/// SHA-256 still holds goes in, never a file from elsewhere.
fn install_over(
    installed: Option<&str>,
    staged: &Staged,
    work: &Path,
    place: impl FnOnce(&Staged) -> Result<(), String>,
) -> Result<(), String> {
    if backend::already_in_place(installed, &staged.tag) {
        return Ok(());
    }
    backend::place_checked(work, staged, place)
}

fn failure_file() -> PathBuf {
    backend::data_dir().join(".launcher-update-failed")
}

/// The release that didn't go in on the first line, then why.
fn record_failure(tag: &str, error: &str) {
    let _ = fs::create_dir_all(backend::data_dir());
    let _ = fs::write(failure_file(), format!("{tag}\n{error}"));
}

/// Why the last update from the window didn't go in, once: the file is removed as it is read.
/// Nothing once this launcher is that release or a newer one (another copy, the command line or
/// the site put it in since), so a current launcher never says its update failed.
pub fn take_failure() -> Option<String> {
    let text = fs::read_to_string(failure_file()).ok()?;
    let _ = fs::remove_file(failure_file());
    failure_to_show(&text, backend::VERSION)
}

/// What [`take_failure`] shows of the failure file's `text` to launcher `version`. A file from a
/// launcher before the tag line is all error.
fn failure_to_show(text: &str, version: &str) -> Option<String> {
    let (tag, error) = match text.split_once('\n') {
        Some((tag, error)) if backend::launcher_version(tag.trim()).is_some() => {
            (Some(tag.trim()), error)
        }
        _ => (None, text),
    };
    if tag.is_some_and(|tag| backend::already_in_place(Some(version), tag)) {
        return None;
    }
    Some(error.trim().to_owned()).filter(|e| !e.is_empty())
}

#[cfg(test)]
mod tests;
