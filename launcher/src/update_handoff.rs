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
mod tests {
    use super::*;

    /// A handoff runs on its own snapshot: a staged update the list no longer offers with those
    /// bytes is not installed.
    #[test]
    fn an_update_already_in_place_is_left_alone_before_any_check() {
        let staged = Staged {
            tag: "launcher@0.3.0".into(),
            payload: PathBuf::from("download.tar.gz"),
            sha256: String::new(),
        };
        let never = || -> Result<Staged, String> { panic!("checked an update already in place") };
        for installed in ["0.3.0", "0.4.0"] {
            assert_eq!(still_wanted(Some(installed), &staged, never), Ok(None));
        }
        let offered = still_wanted(Some("0.2.0"), &staged, || Ok(staged.clone()));
        assert_eq!(offered, Ok(Some(staged.clone())));
    }

    #[test]
    fn a_staged_update_the_list_no_longer_offers_is_not_installed() {
        use horizon_release_sign::{sha256_hex, sums_file, SIGNATURE, SUMS};
        let Some(asset) = backend::launcher_asset() else {
            return;
        };
        const TAG: &str = "launcher@9.0.0";
        let (keys, rotated) = (
            crate::dist::tests::Keys::new(),
            crate::dist::tests::Keys::new(),
        );
        let sums = sums_file(&[(asset.into(), sha256_hex(b"launcher"))]);
        let tags = |sha256: String| {
            serde_json::json!([{
                "tag": TAG, "title": "", "sums": sha256_hex(sums.as_bytes()),
                "files": [{"name": asset, "sha256": sha256, "size": 8}]
            }])
        };
        let work = tempfile::tempdir().unwrap();
        let stage = backend::new_stage_folder(work.path()).unwrap();
        fs::write(stage.join(SUMS), &sums).unwrap();
        fs::write(
            stage.join(SIGNATURE),
            keys.launcher.sign(TAG, sums.as_bytes()),
        )
        .unwrap();
        let staged = Staged {
            tag: TAG.into(),
            payload: stage.join("download.tar.gz"),
            // What started the handoff says nothing: the pin does.
            sha256: "a".repeat(64),
        };
        let check = |snapshot, staged: &Staged, own: &str| {
            backend::offered_stage(&snapshot, work.path(), staged, own)
        };
        let pinned = keys.snapshot(tags(sha256_hex(b"launcher")));
        let ok = check(pinned, &staged, "launcher@0.1.0").unwrap();
        assert_eq!(ok.sha256, sha256_hex(b"launcher"));
        // The launcher key was rotated after staging: the same pins, another launcher key.
        let refused = check(
            rotated.snapshot(tags(sha256_hex(b"launcher"))),
            &staged,
            "launcher@0.1.0",
        );
        assert!(refused.is_err());
        // The list now pins other bytes, or no longer names it; or it isn't newer than this one.
        assert!(check(
            keys.snapshot(tags("b".repeat(64))),
            &staged,
            "launcher@0.1.0"
        )
        .is_err());
        assert!(check(
            keys.snapshot(serde_json::json!([])),
            &staged,
            "launcher@0.1.0"
        )
        .is_err());
        let pinned = || keys.snapshot(tags(sha256_hex(b"launcher")));
        assert!(check(pinned(), &staged, TAG).is_err());
        // A payload outside a stage this launcher made.
        let elsewhere = Staged {
            payload: work.path().join("download.tar.gz"),
            ..staged.clone()
        };
        assert!(check(pinned(), &elsewhere, "launcher@0.1.0").is_err());
    }

    /// A failure is shown to the launcher it failed to replace, and not to one already at that
    /// release or past it; a file without the tag line, from an older installer, still shows.
    #[test]
    fn a_failure_is_not_shown_once_its_release_is_in() {
        let file = "launcher@0.2.41\nCould not replace the launcher: denied";
        assert_eq!(
            failure_to_show(file, "0.2.40").as_deref(),
            Some("Could not replace the launcher: denied")
        );
        assert_eq!(failure_to_show(file, "0.2.41"), None);
        assert_eq!(failure_to_show(file, "0.3.0"), None);
        assert_eq!(
            failure_to_show("Could not start it\nsecond line", "9.9.9").as_deref(),
            Some("Could not start it\nsecond line")
        );
        assert_eq!(failure_to_show("launcher@0.2.41\n  ", "0.2.40"), None);
    }

    fn staged() -> Staged {
        Staged {
            tag: "launcher@0.2.41".into(),
            payload: PathBuf::from("/data/.launcher-update/1-ab/unpacked/Horizon.app"),
            sha256: "abc".into(),
        }
    }

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// What the window starts is what the installer reads back, the SHA-256 and the window's own
    /// arguments included (even one that looks like the installer's flags).
    #[test]
    fn the_installer_reads_the_command_line_the_window_gives_it() {
        let window = os(&["--restart", "play"]);
        let cmd = installer_command(
            Path::new("horizon-launcher"),
            &staged(),
            true,
            false,
            window.clone(),
        );
        let sha256 = cmd
            .get_envs()
            .find(|(name, _)| name.to_str() == Some(SHA256_ENV))
            .and_then(|(_, value)| value?.to_str())
            .unwrap()
            .to_owned();
        assert_eq!(
            parse(cmd.get_args().map(OsString::from), sha256),
            Some(Request {
                staged: staged(),
                restart: Some(window),
            })
        );
        // Closing the window: no restart.
        let args = installer_args(&staged(), false, os(&["play"]));
        assert_eq!(
            parse(args, "abc".into()),
            Some(Request {
                staged: staged(),
                restart: None,
            })
        );
    }

    /// Closing installs a staged update, without the restart, only where this copy replaces
    /// itself; elsewhere it is dropped. A data move drops it before the window quits.
    #[test]
    fn closing_installs_a_staged_update_only_where_the_launcher_updates_itself() {
        assert_eq!(close_with(None, true), Close::Nothing);
        assert_eq!(close_with(Some(staged()), true), Close::Install(staged()));
        let args = installer_args(&staged(), false, os(&["play"]));
        assert!(!args.iter().any(|a| a == RESTART));
        assert_eq!(parse(args, "abc".into()).unwrap().restart, None);
        assert_eq!(close_with(Some(staged()), false), Close::Drop(staged()));
        assert!(installs_when(true, false));
        for (allowed, package_managed) in [(false, false), (true, true), (false, true)] {
            assert!(!installs_when(allowed, package_managed));
        }
        // The data move: `forget` empties what the close would hand over.
        set_pending(Some(Staged {
            payload: std::env::temp_dir().join("horizon-no-stage"),
            ..staged()
        }));
        forget();
        let left = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
        assert_eq!(close_with(left, true), Close::Nothing);
    }

    fn env_of(cmd: &Command, name: &str) -> Option<Option<String>> {
        cmd.get_envs()
            .find(|(key, _)| key.to_str() == Some(name))
            .map(|(_, value)| value.and_then(|v| v.to_str()).map(str::to_owned))
    }

    /// A restart for links.json's minimum is marked from the window to its installer and from the
    /// installer to the launcher it starts, the new one or the old one after a failure; any other
    /// restart is not.
    #[test]
    fn a_restart_for_the_minimum_is_marked_through_the_installer() {
        let marked = Some(Some("1".to_owned()));
        let installer = |for_minimum| {
            installer_command(Path::new("i"), &staged(), true, for_minimum, os(&["play"]))
        };
        assert_eq!(env_of(&installer(true), MIN_RESTARTED_ENV), marked);
        assert_eq!(env_of(&installer(false), MIN_RESTARTED_ENV), None);

        let restart = restart_command(Path::new("horizon-launcher"), os(&["play"]), true);
        assert_eq!(env_of(&restart, MIN_RESTARTED_ENV), marked);
        assert_eq!(env_of(&restart, SHA256_ENV), Some(None));
        assert_eq!(
            restart.get_args().collect::<Vec<_>>(),
            [std::ffi::OsStr::new("play")]
        );
        let plain = restart_command(Path::new("horizon-launcher"), os(&["play"]), false);
        assert_eq!(env_of(&plain, MIN_RESTARTED_ENV), None);
    }

    #[test]
    fn other_command_lines_are_not_the_installer() {
        let parse = |args: Vec<OsString>| parse(args, String::new());
        assert_eq!(parse(os(&["update"])), None);
        assert_eq!(parse(os(&[COMMAND, "launcher@0.2.41"])), None);
        assert_eq!(parse(os(&[COMMAND, "t", "/p", "--force"])), None);
        assert_eq!(parse(os(&[COMMAND, "t", "/p", RESTART, "x"])), None);
    }

    const OLD: Option<&str> = Some("0.2.40");
    const TAG: &str = "launcher@0.2.41";
    const NEW_LAUNCHER: &[u8] = b"the new launcher";

    /// A work folder under the temporary folder holding one stage: `horizon-launcher` packed in a
    /// `.tar.gz` and unpacked beside it, as a window leaves it.
    fn stage(name: &str) -> (PathBuf, PathBuf, Staged) {
        let work = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        let stage = backend::new_stage_folder(&work).unwrap();

        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(NEW_LAUNCHER.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        // The platform's binary name: on Windows the archive holds `horizon-launcher.exe`.
        let binary = format!("top/{}", backend::LAUNCHER_BINARY);
        tar.append_data(&mut header, &binary, NEW_LAUNCHER).unwrap();
        let archive = tar.into_inner().unwrap().finish().unwrap();
        fs::write(stage.join("download.tar.gz"), &archive).unwrap();

        let payload = stage
            .join("unpacked")
            .join("top")
            .join(backend::LAUNCHER_BINARY);
        fs::create_dir_all(payload.parent().unwrap()).unwrap();
        fs::write(&payload, NEW_LAUNCHER).unwrap();
        let staged = Staged {
            tag: TAG.into(),
            payload,
            sha256: horizon_release_sign::sha256_hex(&archive),
        };
        (work, stage, staged)
    }

    /// Runs the installer on a stage with a stand-in for placing it: what would have gone in.
    fn placed_by(
        installed: Option<&str>,
        staged: &Staged,
        work: &Path,
    ) -> (Result<(), String>, Option<Vec<u8>>) {
        let placed = std::cell::RefCell::new(None);
        let result = install_over(installed, staged, work, |new| {
            *placed.borrow_mut() = Some(fs::read(&new.payload).unwrap());
            Ok(())
        });
        (result, placed.into_inner())
    }

    /// The installer puts in only what a launcher staged in its own update folder: a command line
    /// naming any other file, or leaving its stage through `..`, changes nothing.
    #[test]
    fn the_installer_takes_only_a_staged_update() {
        let (work, stage, staged) = stage("not-staged");
        let elsewhere = work.with_extension("elsewhere");
        fs::write(&elsewhere, b"not a launcher").unwrap();
        for payload in [elsewhere.clone(), stage.join("..").join("z")] {
            let (result, placed) = placed_by(
                OLD,
                &Staged {
                    payload,
                    ..staged.clone()
                },
                &work,
            );
            assert!(result.is_err_and(|e| e.contains("not a launcher update")));
            assert_eq!(placed, None);
        }
        assert!(elsewhere.exists());
        let _ = fs::remove_file(elsewhere);
        let _ = fs::remove_dir_all(work);
    }

    /// The window can sit on a stage for days. An archive that no longer has its signed SHA-256 (a
    /// partial file, say) never goes in, and neither does one with no SHA-256 to check, as from
    /// a window older than this check.
    #[test]
    fn bytes_that_do_not_match_are_not_placed() {
        let (work, stage, staged) = stage("tampered");
        let archive = stage.join("download.tar.gz");

        let no_hash = Staged {
            sha256: String::new(),
            ..staged.clone()
        };
        let (result, placed) = placed_by(OLD, &no_hash, &work);
        assert!(result.is_err());
        assert_eq!(placed, None);

        let whole = fs::read(&archive).unwrap();
        fs::write(&archive, &whole[..whole.len() / 2]).unwrap();
        let (result, placed) = placed_by(OLD, &staged, &work);
        assert!(result.is_err_and(|e| e.contains("signed checksum")));
        assert_eq!(placed, None);
        let _ = fs::remove_dir_all(work);
    }

    /// What goes in comes from the bytes just checked: a damaged unpacked copy doesn't.
    #[test]
    fn the_new_launcher_comes_from_the_checked_archive() {
        let (work, _, staged) = stage("damaged-copy");
        fs::write(&staged.payload, b"half a launc").unwrap();
        let (result, placed) = placed_by(OLD, &staged, &work);
        assert_eq!(result, Ok(()));
        assert_eq!(placed.as_deref(), Some(NEW_LAUNCHER));
        let _ = fs::remove_dir_all(work);
    }

    /// An AppImage is the archive itself, with nothing to unpack.
    #[test]
    fn an_appimage_is_checked_as_it_is() {
        let (work, stage, staged) = stage("appimage");
        let image = stage.join("download.AppImage");
        fs::remove_file(stage.join("download.tar.gz")).unwrap();
        fs::write(&image, NEW_LAUNCHER).unwrap();
        let mut appimage = Staged {
            payload: image,
            sha256: horizon_release_sign::sha256_hex(NEW_LAUNCHER),
            ..staged
        };
        let (result, placed) = placed_by(OLD, &appimage, &work);
        assert_eq!(result, Ok(()));
        assert_eq!(placed.as_deref(), Some(NEW_LAUNCHER));

        appimage.sha256 = horizon_release_sign::sha256_hex(b"another AppImage");
        let (result, placed) = placed_by(OLD, &appimage, &work);
        assert!(result.is_err());
        assert_eq!(placed, None);
        let _ = fs::remove_dir_all(work);
    }

    /// Closing a window after `horizon-launcher update`: no failure and no downgrade, even when
    /// the stage is unusable by now. A launcher with no readable version gets the update.
    #[test]
    fn a_launcher_already_current_is_left_alone() {
        let (work, _, staged) = stage("already-current");
        let gone = Staged {
            payload: PathBuf::from("/nowhere"),
            ..staged.clone()
        };
        for current in ["0.2.41", "0.2.42", "0.3.0"] {
            assert_eq!(placed_by(Some(current), &gone, &work), (Ok(()), None));
        }
        let (result, placed) = placed_by(None, &staged, &work);
        assert_eq!(result, Ok(()));
        assert_eq!(placed.as_deref(), Some(NEW_LAUNCHER));
        let _ = fs::remove_dir_all(work);
    }

    /// Two windows staged the same release and closed: their installers go one after the other,
    /// and the second, which reads nothing before it has the lock, sees the first one's launcher
    /// and changes nothing.
    #[test]
    fn a_second_installer_waits_and_then_changes_nothing() {
        let (work, _, staged) = stage("two-installers");
        let lock = work.join("horizon-launcher.lock");
        let in_place = std::sync::Arc::new(Mutex::new(OLD.map(str::to_owned)));
        let held = backend::lock_update(&lock).unwrap();
        let second = std::thread::spawn({
            let (lock, work, staged, in_place) =
                (lock.clone(), work.clone(), staged.clone(), in_place.clone());
            move || {
                let placed = std::cell::Cell::new(false);
                let result = install_locked(
                    &lock,
                    || in_place.lock().unwrap().clone(),
                    &staged,
                    &work,
                    |_| {
                        placed.set(true);
                        Ok(())
                    },
                );
                (result, placed.get())
            }
        });
        // The first installer, holding the lock, puts the release in.
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !second.is_finished(),
            "the second installer waits for the lock"
        );
        *in_place.lock().unwrap() = Some("0.2.41".into());
        drop(held);
        assert_eq!(second.join().unwrap(), (Ok(()), false));
        let _ = fs::remove_dir_all(work);
    }

    /// The startup cleanup leaves an installer's files alone while it holds the lock, and removes
    /// what is left once no installer does.
    #[test]
    fn the_cleanup_waits_for_an_installer() {
        let dir = std::env::temp_dir().join(format!("horizon-cleanup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let name = "horizon-launcher.exe";
        let lock = backend::update_lock_file(&dir.join(name));
        let aside = [
            format!("{name}.old-7-0"),
            format!("{name}.update-7"),
            format!("{name}.update-7-123"),
        ];
        for file in &aside {
            fs::write(dir.join(file), b"x").unwrap();
        }
        // This process's own copy (pid 1 here) stays.
        let own = format!("{name}.update-1-5");
        fs::write(dir.join(&own), b"x").unwrap();
        fs::write(dir.join(name), b"the launcher").unwrap();
        let held = backend::lock_update(&lock).unwrap();
        assert!(!backend::remove_replaced_once(&dir, name, 1, &lock));
        assert!(aside.iter().all(|file| dir.join(file).exists()));
        // Unlocked, not only closed: a process another test is starting right now can still hold
        // a copy of the descriptor until its exec, and on Unix that copy keeps the lock.
        held.unlock().unwrap();
        drop(held);
        assert!(backend::remove_replaced_once(&dir, name, 1, &lock));
        assert!(aside.iter().all(|file| !dir.join(file).exists()));
        assert!(dir.join(name).exists() && lock.exists() && dir.join(own).exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// A window from before stage folders hands the installer its old command line, with no SHA-256
    /// and a path in the old layout. Its restart still works, whatever becomes of the update.
    #[test]
    fn an_older_windows_command_line_is_still_understood() {
        let request = parse(
            os(&[
                COMMAND,
                TAG,
                "/data/.launcher-update/unpacked/x",
                RESTART,
                "--",
                "play",
            ]),
            String::new(),
        )
        .unwrap();
        assert_eq!(request.restart, Some(os(&["play"])));
        let work = Path::new("/data/.launcher-update");
        let (result, placed) = placed_by(OLD, &request.staged, work);
        assert!(result.is_err());
        assert_eq!(placed, None);
    }

    /// The mirror build the bridge tests run as, and a mirror launcher it may replace.
    const MIRROR: &str = "launcher@0.2.109-mirror.5";
    const MIRROR4: Option<&str> = Some("0.2.109-mirror.4");
    const OLD_MIRROR: &[u8] = b"the mirror launcher";

    /// A stage holding [`NEW_LAUNCHER`] for this mirror build, and an old mirror launcher's file
    /// beside it to replace.
    fn bridge_stage(name: &str) -> (PathBuf, PathBuf, Staged) {
        let (work, _, staged) = stage(name);
        let target = work.join(backend::LAUNCHER_BINARY);
        fs::write(&target, OLD_MIRROR).unwrap();
        let staged = Staged {
            tag: MIRROR.into(),
            ..staged
        };
        (work, target, staged)
    }

    fn running_new() -> String {
        horizon_release_sign::sha256_hex(NEW_LAUNCHER)
    }

    /// The bridge's install as `run` makes it, with `installed` standing in for the version read
    /// from the target and the real swap ([`backend::place_staged_at`]).
    fn bridged(
        staged: &Staged,
        target: &Path,
        work: &Path,
        installed: Option<&str>,
        running: &str,
    ) -> Bridged {
        install_bridge(
            staged,
            target,
            &Installer {
                work,
                own: MIRROR,
                running,
            },
            |path| {
                assert_eq!(path, target, "the version is read from the file to replace");
                installed.map(str::to_owned)
            },
            backend::place_staged_at,
        )
    }

    /// A mirror launcher's window (0.2.109-mirror.2 to mirror.4) starts the staged build as its own
    /// installer and names the file it replaces: that build takes it, and only as its own tag.
    #[test]
    fn a_mirror_window_hands_the_staged_build_the_file_it_replaces() {
        let (work, target, _) = bridge_stage("bridge-target");
        assert_eq!(bridge_target(None, MIRROR, MIRROR, true), Ok(None));
        assert_eq!(
            bridge_target(Some(target.clone().into()), MIRROR, MIRROR, true),
            Ok(Some(target.clone()))
        );
        // Not on a system no mirror launcher was built for (macOS).
        assert_eq!(
            bridge_target(Some(target.into()), MIRROR, MIRROR, false),
            Ok(None)
        );
        let _ = fs::remove_dir_all(work);
    }

    #[test]
    fn the_bridge_refuses_a_relative_target() {
        // `Cargo.toml` is a file in the folder tests run in: relative, though it exists.
        assert!(Path::new("Cargo.toml").is_file());
        for relative in [backend::LAUNCHER_BINARY, "Cargo.toml"] {
            let refused = bridge_target(Some(relative.into()), MIRROR, MIRROR, true);
            assert!(refused.is_err_and(|e| e.contains(TARGET_ENV)));
        }
    }

    /// A target that isn't there, or is a folder, is no launcher to replace.
    #[test]
    fn the_bridge_refuses_a_missing_target() {
        let work = std::env::temp_dir().join(format!("horizon-bridge-none-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        for target in [work.join("gone"), work.clone()] {
            let refused = bridge_target(Some(target.into()), MIRROR, MIRROR, true);
            assert!(refused.is_err_and(|e| e.contains(TARGET_ENV)));
        }
        let _ = fs::remove_dir_all(work);
    }

    /// The installer the window started is not the update it was told to install.
    #[test]
    fn the_bridge_refuses_a_staged_tag_that_is_not_this_build() {
        let (work, target, _) = bridge_stage("bridge-other-tag");
        let other = "launcher@0.2.109-mirror.6";
        let refused = bridge_target(Some(target.into()), other, MIRROR, true);
        assert!(refused.is_err_and(|e| e.contains(other)));
        let _ = fs::remove_dir_all(work);
    }

    /// A build from main that isn't a mirror build never takes the bridge, even with both variables
    /// set: its update stays the list-checked one. And no command main's update route starts
    /// passes on what it was given: the installer gets the window's own SHA-256 only.
    #[test]
    fn only_a_mirror_build_takes_the_variable() {
        let (work, target, _) = bridge_stage("bridge-official");
        for (tag, own) in [(TAG, TAG), ("launcher@0.2.42", TAG)] {
            assert_eq!(
                bridge_target(Some(target.clone().into()), tag, own, true),
                Ok(None)
            );
        }
        let installer = installer_command(Path::new("i"), &staged(), true, false, os(&["play"]));
        assert_eq!(env_of(&installer, TARGET_ENV), Some(None));
        assert_eq!(env_of(&installer, SHA256_ENV), Some(Some("abc".into())));
        let restart = restart_command(Path::new("horizon-launcher"), os(&["play"]), false);
        assert_eq!(env_of(&restart, TARGET_ENV), Some(None));
        assert_eq!(env_of(&restart, SHA256_ENV), Some(None));
        let _ = fs::remove_dir_all(work);
    }

    /// A mirror launcher's version is `X.Y.Z-mirror.N` and nothing else, N a number.
    #[test]
    fn mirror_versions_are_read_strictly() {
        assert_eq!(mirror_version("0.2.109-mirror.4"), Some(("0.2.109", 4)));
        assert_eq!(mirror_version(MIRROR), Some(("0.2.109", 5)));
        assert_eq!(mirror_version("0.2.109-mirror.10"), Some(("0.2.109", 10)));
        for not in [
            "0.2.109",
            "launcher@0.2.109",
            "0.2.109-mirror.",
            "0.2.109-mirror.4.1",
            "0.2.109-mirror.+4",
            "0.2.109-mirror.4-x",
            "0.2.109-rc.1",
            "0.2-mirror.4",
            "x.2.109-mirror.4",
            "0.2.109.1-mirror.4",
            "",
        ] {
            assert_eq!(mirror_version(not), None, "{not}");
        }
    }

    /// Only a mirror launcher of this build's X.Y.Z and an older N may be replaced.
    #[test]
    fn only_an_older_mirror_launcher_is_replaced() {
        for older in ["0.2.109-mirror.2", "0.2.109-mirror.3", "0.2.109-mirror.4"] {
            assert_eq!(older_mirror(Some(older), MIRROR), Ok(()), "{older}");
        }
        for not in [
            None,
            Some("0.2.109-mirror.5"),
            Some("0.2.109-mirror.6"),
            Some("0.2.109"),
            Some("0.2.110"),
            Some("0.2.108-mirror.4"),
            Some("0.2.110-mirror.4"),
        ] {
            assert!(older_mirror(not, MIRROR).is_err(), "{not:?}");
        }
        // N is a number: mirror.9 is older than mirror.10.
        let ten = "launcher@0.2.109-mirror.10";
        assert_eq!(older_mirror(Some("0.2.109-mirror.9"), ten), Ok(()));
        assert!(older_mirror(Some("0.2.109-mirror.10"), "launcher@0.2.109-mirror.9").is_err());
    }

    /// The staged build goes over the file the window named, from the archive it checked, and it
    /// is the very build running as the installer.
    #[test]
    fn the_bridge_puts_a_copy_of_itself_over_an_older_mirror_launcher() {
        let (work, target, staged) = bridge_stage("bridge-place");
        let done = bridged(&staged, &target, &work, MIRROR4, &running_new());
        assert_eq!(
            done,
            Bridged {
                result: Ok(()),
                startable: true
            }
        );
        assert_eq!(fs::read(&target).unwrap(), NEW_LAUNCHER);
        let _ = fs::remove_dir_all(work);
    }

    /// Bytes that aren't the binary running as the installer never go in, even when they are the
    /// archive the window's SHA-256 names: the old launcher stays, and can be started again.
    #[test]
    fn the_bridge_refuses_bytes_other_than_its_own() {
        let (work, target, staged) = bridge_stage("bridge-other-bytes");
        let other = horizon_release_sign::sha256_hex(b"another build");
        let done = bridged(&staged, &target, &work, MIRROR4, &other);
        assert!(done
            .result
            .is_err_and(|e| e.contains("not the build this installer runs")));
        assert!(done.startable);
        assert_eq!(fs::read(&target).unwrap(), OLD_MIRROR);
        let _ = fs::remove_dir_all(work);
    }

    /// Bytes that aren't the archive the window's signed SHA-256 names never go in, nor any when
    /// it gave none.
    #[test]
    fn the_bridge_refuses_a_digest_mismatch() {
        let (work, target, staged) = bridge_stage("bridge-digest");
        for sha256 in [horizon_release_sign::sha256_hex(b"other"), String::new()] {
            let other = Staged {
                sha256,
                ..staged.clone()
            };
            let done = bridged(&other, &target, &work, MIRROR4, &running_new());
            assert!(done.result.is_err());
        }
        assert_eq!(fs::read(&target).unwrap(), OLD_MIRROR);
        let _ = fs::remove_dir_all(work);
    }

    /// A launcher that is this build, a newer one, an official one, or a file whose version can't
    /// be read: refused and left as it is. Only a launcher is started again afterwards.
    #[test]
    fn the_bridge_leaves_anything_but_an_older_mirror_launcher() {
        let (work, target, staged) = bridge_stage("bridge-not-older");
        for installed in [
            None,
            Some("0.2.109-mirror.5"),
            Some("0.2.109-mirror.6"),
            Some("0.2.109"),
        ] {
            let done = bridged(&staged, &target, &work, installed, &running_new());
            assert!(
                done.result
                    .is_err_and(|e| e.contains("not a mirror launcher")),
                "{installed:?}"
            );
            assert_eq!(done.startable, installed.is_some(), "{installed:?}");
            assert_eq!(fs::read(&target).unwrap(), OLD_MIRROR, "{installed:?}");
        }
        let _ = fs::remove_dir_all(work);
    }

    /// A file that isn't a launcher, read as the installer reads it: no version, so nothing goes
    /// over it, and it is never started.
    #[test]
    fn the_bridge_refuses_a_file_that_is_no_launcher() {
        let (work, target, staged) = bridge_stage("bridge-no-launcher");
        fs::write(&target, b"notes, not a launcher").unwrap();
        let done = bridged_reading(&staged, &target, &work, bridge_version);
        assert!(done.result.is_err());
        assert!(!done.startable);
        assert_eq!(fs::read(&target).unwrap(), b"notes, not a launcher");
        let _ = fs::remove_dir_all(work);
    }

    /// `target` made a script that says it is mirror.4, then runs `rest`.
    #[cfg(unix)]
    fn script_target(target: &Path, rest: &str) -> Vec<u8> {
        use std::os::unix::fs::PermissionsExt;
        let script = format!("#!/bin/sh\necho 'horizon-launcher 0.2.109-mirror.4'\n{rest}\n");
        fs::write(target, &script).unwrap();
        fs::set_permissions(target, fs::Permissions::from_mode(0o755)).unwrap();
        script.into_bytes()
    }

    /// The bridge's install with the version read by `version` and the real swap.
    fn bridged_reading(
        staged: &Staged,
        target: &Path,
        work: &Path,
        version: impl FnOnce(&Path) -> Option<String>,
    ) -> Bridged {
        install_bridge(
            staged,
            target,
            &Installer {
                work,
                own: MIRROR,
                running: &running_new(),
            },
            version,
            backend::place_staged_at,
        )
    }

    /// A file that says it is an older mirror launcher but fails: not read as one, so nothing goes
    /// over it, and it is never started. The same file ending well is replaced.
    #[cfg(unix)]
    #[test]
    fn the_bridge_refuses_a_launcher_whose_version_run_fails() {
        let (work, target, staged) = bridge_stage("bridge-version-fails");
        let script = script_target(&target, "exit 3");
        let done = bridged_reading(&staged, &target, &work, bridge_version);
        assert!(done
            .result
            .is_err_and(|e| e.contains("not a mirror launcher")));
        assert!(!done.startable);
        assert_eq!(fs::read(&target).unwrap(), script);
        script_target(&target, "exit 0");
        let done = bridged_reading(&staged, &target, &work, bridge_version);
        assert_eq!(done.result, Ok(()));
        assert_eq!(fs::read(&target).unwrap(), NEW_LAUNCHER);
        let _ = fs::remove_dir_all(work);
    }

    /// A file whose `--version` never ends: given up on at the limit, and the bridge returns
    /// without putting anything over it or starting it.
    #[cfg(unix)]
    #[test]
    fn the_bridge_gives_up_on_a_version_run_that_does_not_end() {
        let (work, target, staged) = bridge_stage("bridge-version-hangs");
        let script = script_target(&target, "exec sleep 30");
        let (sent, done) = std::sync::mpsc::channel();
        std::thread::spawn({
            let (work, target) = (work.clone(), target.clone());
            move || {
                let limit = Duration::from_millis(500);
                let done = bridged_reading(&staged, &target, &work, |path| {
                    backend::launcher_version_within(path, limit, PROBE_GRACE)
                });
                let _ = sent.send(done);
            }
        });
        let done = done
            .recv_timeout(Duration::from_secs(15))
            .expect("the bridge returns");
        assert!(done
            .result
            .is_err_and(|e| e.contains("not a mirror launcher")));
        assert!(!done.startable);
        assert_eq!(fs::read(&target).unwrap(), script);
        let _ = fs::remove_dir_all(work);
    }

    /// The usual handoff reads the launcher in place as main always has, without the bridge's
    /// limits: whatever its `--version` prints, however that run ends. A newer launcher there that
    /// answers so is still in place, and the older stage never goes over it.
    #[cfg(unix)]
    #[test]
    fn the_usual_route_reads_the_launcher_in_place_without_the_bridge_limits() {
        use std::os::unix::fs::PermissionsExt;
        let (work, _, staged) = stage("usual-route-newer");
        let target = work.join(backend::LAUNCHER_BINARY);
        let script = b"#!/bin/sh\necho 'horizon-launcher 0.3.0'\nexit 3\n";
        fs::write(&target, script).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        let placed = std::cell::Cell::new(false);
        let done = install_locked(
            &backend::update_lock_file(&target),
            || backend::installed_launcher_version(&target),
            &staged,
            &work,
            |_| {
                placed.set(true);
                Ok(())
            },
        );
        assert_eq!(done, Ok(()));
        assert!(!placed.get(), "nothing goes over a newer launcher");
        assert_eq!(fs::read(&target).unwrap(), script);
        let _ = fs::remove_dir_all(work);
    }

    /// The target is replaced by another file after its version was read: refused at the swap, and
    /// that file is left as it is and not started.
    #[test]
    fn the_bridge_refuses_a_target_swapped_before_it_goes_in() {
        let (work, target, staged) = bridge_stage("bridge-swapped");
        let other = work.join("another");
        let done = install_bridge(
            &staged,
            &target,
            &Installer {
                work: &work,
                own: MIRROR,
                running: &running_new(),
            },
            |_| MIRROR4.map(str::to_owned),
            |new, at, before_swap| {
                // A new file renamed over it, as a swap is done: not the file that was checked.
                fs::write(&other, b"another launcher").unwrap();
                fs::rename(&other, at).unwrap();
                backend::place_staged_at(new, at, before_swap)
            },
        );
        assert!(done.result.is_err_and(|e| e.contains("was replaced")));
        assert!(!done.startable);
        assert_eq!(fs::read(&target).unwrap(), b"another launcher");
        let _ = fs::remove_dir_all(work);
    }

    /// The bridge takes the lock of the file it replaces, the one the mirror launchers take: while
    /// another installer holds it, nothing goes in, and once that one has put this release in,
    /// nothing changes.
    #[test]
    fn the_bridge_waits_while_the_lock_is_held() {
        let (work, target, staged) = bridge_stage("bridge-lock");
        let held = backend::lock_update(&backend::update_lock_file(&target)).unwrap();
        let in_place = std::sync::Arc::new(Mutex::new(MIRROR4.map(str::to_owned)));
        let second = std::thread::spawn({
            let (work, staged, target, in_place) = (
                work.clone(),
                staged.clone(),
                target.clone(),
                in_place.clone(),
            );
            move || {
                let placed = std::cell::Cell::new(false);
                let done = install_bridge(
                    &staged,
                    &target,
                    &Installer {
                        work: &work,
                        own: MIRROR,
                        running: &running_new(),
                    },
                    |_| in_place.lock().unwrap().clone(),
                    |_, _, _| {
                        placed.set(true);
                        Ok(())
                    },
                );
                (done.result.is_ok(), placed.get())
            }
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(!second.is_finished(), "the bridge waits for the lock");
        *in_place.lock().unwrap() = Some("0.2.109-mirror.5".into());
        held.unlock().unwrap();
        drop(held);
        assert_eq!(second.join().unwrap(), (false, false));
        let _ = fs::remove_dir_all(work);
    }

    /// "Update now" on the bridge starts the file the window named again, never this build from its
    /// removed stage: the new launcher, or after a refusal the old one when it may be started. After
    /// a refused variable nothing starts.
    #[test]
    fn update_now_restarts_the_named_file() {
        let target = PathBuf::from("/opt/horizon/horizon-launcher");
        let named = Ok(Some(target.clone()));
        assert_eq!(restart_target(&named, true), Some(target));
        assert_eq!(restart_target(&named, false), None);
        assert_eq!(restart_target(&Err("refused".into()), true), None);
        assert_eq!(
            restart_target(&Ok(None), false),
            Some(backend::update_target())
        );
    }

    /// Two mirror.4 windows that closed on the same release: the second one's bridge finds this
    /// build in place and is refused, which the launcher in place, this build or a newer one,
    /// doesn't show. The old one still would.
    #[test]
    fn a_refused_bridge_is_not_shown_once_this_build_is_in() {
        let file = format!("{MIRROR}\n{MIRROR} was not installed: the launcher it would replace is 0.2.109-mirror.5, not a mirror launcher older than this one.");
        assert_eq!(failure_to_show(&file, "0.2.109-mirror.5"), None);
        assert_eq!(failure_to_show(&file, "0.2.109"), None);
        assert!(failure_to_show(&file, "0.2.109-mirror.4").is_some());
    }

    /// A launcher that couldn't be started again after a failed install: both are recorded.
    #[test]
    fn a_failed_restart_keeps_the_install_failure() {
        let spawn = std::io::Error::other("no such file");
        assert_eq!(not_restarted(&Ok(()), &spawn), "no such file");
        let both = not_restarted(&Err("not installed: refused".into()), &spawn);
        assert!(both.starts_with("not installed: refused\n") && both.contains("no such file"));
    }
}
