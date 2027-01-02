use super::*;

/// The one-window lock (`launcher.lock` in the data folder), held for a desktop launch's
/// life: the operating system frees it when that process ends, however it ends.
enum LauncherLock {
    /// This launch holds it, with this launch's pid recorded beside it.
    Held(std::fs::File),
    /// Another launch holds it. Its pid where it has recorded one yet.
    AlreadyOpen(Option<u32>),
    /// The lock could not be taken or told apart: launch as always rather than refuse
    /// to open over a lock problem.
    Free,
}

/// Takes the lock at `path`, or learns who holds it. Fail-open: any trouble reading or
/// locking the file launches as today, because a stuck launcher is worse than a second
/// window.
fn take_launcher_lock(path: &std::path::Path) -> LauncherLock {
    let Some(parent) = path.parent() else {
        return LauncherLock::Free;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return LauncherLock::Free;
    }
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
    {
        Ok(file) => file,
        Err(_) => return LauncherLock::Free,
    };
    match file.try_lock() {
        Ok(()) => {
            // Who holds it, for a later launch to bring that window forward, in the pid
            // file beside the lock: the lock's own bytes cannot be read by another
            // process while held (Windows locks are mandatory), so a pid written there
            // would be unreadable exactly when a second launch needs it. Written only
            // while held; a reader that finds none yet (the write has not landed) falls
            // back to any window of this launcher. A stale pid from a dead holder is
            // overwritten by the next one.
            let _ = std::fs::write(
                path.with_extension("pid"),
                format!("{}\n", std::process::id()),
            );
            // Ours was the claim of the survivor watching for this lock, if any.
            clear_pending_survivor(path, std::process::id());
            LauncherLock::Held(file)
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let pid = read_pid_at(&path.with_extension("pid"));
            LauncherLock::AlreadyOpen(pid)
        }
        Err(_) => LauncherLock::Free,
    }
}

/// The pid recorded in a side file beside the lock, line 1 (the lock's own bytes
/// cannot be read by another process while held on Windows, so pids live beside it).
fn read_pid_at(path: &std::path::Path) -> Option<u32> {
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
}

/// Whether process `pid` is running, for telling a live lock holder from one
/// that died (a stale pid file then settles nothing). One this user may not
/// look at counts as running. Pending claims beside the lock carry their own
/// proof instead: the claimant holds its claim file locked for its life
/// (`pending_claim_is_live`).
#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked before use and closed once; `code` outlives the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        // An exited process stays openable while something holds a handle to it.
        let running = GetExitCodeProcess(handle, &mut code) != 0 && code as i32 == STILL_ACTIVE;
        CloseHandle(handle);
        running
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 sends nothing, it only asks whether the process is there.
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

#[cfg(not(any(windows, unix)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

/// The pending-survivor claims beside the lock: one file per claimant, named
/// by its pid in `launcher.pending.d` and locked by the claimant for its life.
/// Per-pid files, so several launches that opened anyway can each stay
/// discoverable without overwriting one another's claim, and a claimant
/// removes only its own entry when it takes the lock. The held lock is the
/// proof a claim is a live launcher: a leftover claim file, even one named
/// for a pid a reboot or PID reuse handed to an unrelated live process,
/// locks for nobody and proves nothing.
fn pending_dir(lock_path: &std::path::Path) -> std::path::PathBuf {
    lock_path.with_extension("pending.d")
}

fn clear_pending_survivor(lock_path: &std::path::Path, pid: u32) {
    let _ = std::fs::remove_file(pending_dir(lock_path).join(pid.to_string()));
}

/// The pending survivor an ordinary launch must reuse, when there is one other
/// than this launch: the smallest live claimant pid (a stable choice when
/// several windows opened anyway are watching). `alive` says whether a pid is
/// a running process.
fn pending_reuse(pending: &[u32], me: u32, alive: impl Fn(u32) -> bool) -> Option<u32> {
    pending
        .iter()
        .copied()
        .filter(|pid| *pid != me && alive(*pid))
        .min()
}

/// Every pid with a claim file beside the lock.
fn pending_claims(lock_path: &std::path::Path) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir(pending_dir(lock_path)) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_string_lossy().parse().ok())
        .collect()
}

/// Whether the claim named `pid` is a live launcher's: its file is locked by
/// the claimant for its lifetime, so a claim only counts while that lock is
/// held. Taking the probe lock succeeds exactly when nobody holds the claim
/// (the claimant died waiting, or the file is a leftover an unrelated process
/// now owns the pid of): such a claim settles nothing.
fn pending_claim_is_live(lock_path: &std::path::Path, pid: u32) -> bool {
    let path = pending_dir(lock_path).join(pid.to_string());
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(false)
        .open(&path)
    else {
        return false;
    };
    match file.try_lock() {
        // We took it: no claimant holds this claim.
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(_) => false,
    }
}

/// The live pending survivor waiting beside the lock, when there is one other
/// than this launch. A claim by a launch that died waiting is not one: it will
/// never open a window.
fn live_pending_survivor(lock_path: &std::path::Path) -> Option<u32> {
    pending_reuse(&pending_claims(lock_path), std::process::id(), |pid| {
        pending_claim_is_live(lock_path, pid)
    })
}

/// Claims this launch's survivor place beside the lock, for a launch that
/// opened anyway (`--new-window`, a restarting replacement) and is watching
/// for the lock: until it takes the lock, an ordinary launch that finds the
/// lock free must be able to tell a window is already on its way and reuse it,
/// instead of taking the lock in the gap where the old holder closed and this
/// launch has not woken yet. Every watching launch claims its own entry, so
/// when several opened anyway, the death of the first claimant does not hide
/// the next survivor. The returned file is the claim itself, locked for this
/// launch's life: dropping it (or this process ending) frees the claim, so a
/// leftover file is never mistaken for a survivor.
///
/// The claim becomes discoverable only once it is locked: the claimant locks
/// a private temporary file beside the lock, publishes it under its pid name
/// with a hard link, then drops the temporary name. A pid-named claim is
/// therefore always a held one — an ordinary launch probing it can never
/// clean up, as stale, the unlocked file of a claimant still starting, and
/// lock a now-unlinked file nobody can discover. Callers establish the claim
/// before relying on the main lock being occupied. Fail-open like the lock
/// itself: a claim that cannot be written, locked or published changes
/// nothing (its temporary file is left for the next launch to ignore: its
/// name is no pid, so it is never read as a claim).
fn claim_pending_survivor(lock_path: &std::path::Path) -> Option<std::fs::File> {
    let dir = pending_dir(lock_path);
    std::fs::create_dir_all(&dir).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let temporary = dir.join(format!(".claim-{}-{stamp}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&temporary)
        .ok()?;
    if file.try_lock().is_err() {
        let _ = std::fs::remove_file(&temporary);
        return None;
    }
    let claimed = dir.join(std::process::id().to_string());
    if std::fs::hard_link(&temporary, &claimed).is_err() {
        // A leftover under this pid (a dead earlier launch the pid was reused
        // from) blocks publishing: no live claimant can hold this pid's name,
        // so replace it and publish once more.
        let _ = std::fs::remove_file(&claimed);
        if std::fs::hard_link(&temporary, &claimed).is_err() {
            let _ = std::fs::remove_file(&temporary);
            return None;
        }
    }
    let _ = std::fs::remove_file(&temporary);
    Some(file)
}

/// What an ordinary launch does at the lock, pending survivor included: take it,
/// reuse the open window (or the survivor on its way to one), or fail open.
enum LauncherGate {
    Held(std::fs::File),
    AlreadyOpen(Option<u32>),
    /// The lock was free a moment ago, but a launch that opened anyway is
    /// watching for it and will be the surviving window: reuse that pid instead
    /// of opening another window beside it.
    PendingSurvivor(u32),
    Free,
}

fn take_launcher_lock_for_ordinary(lock_path: &std::path::Path) -> LauncherGate {
    match take_launcher_lock(lock_path) {
        LauncherLock::Held(file) => match live_pending_survivor(lock_path) {
            Some(pid) => {
                // Taken in the gap the survivor is watching through: give it
                // back and reuse the survivor, whose watcher takes the lock next.
                drop(file);
                LauncherGate::PendingSurvivor(pid)
            }
            None => {
                // Claims no live launcher holds settle nothing: a claimant
                // that died waiting, or a leftover file (named, after a
                // reboot, for a pid an unrelated live process now owns).
                // Clear them so they are not mistaken for survivors later;
                // this launch opens normally beside the empty lock.
                let dir = pending_dir(lock_path);
                for pid in pending_claims(lock_path) {
                    if pid != std::process::id() && !pending_claim_is_live(lock_path, pid) {
                        let _ = std::fs::remove_file(dir.join(pid.to_string()));
                    }
                }
                LauncherGate::Held(file)
            }
        },
        LauncherLock::AlreadyOpen(holder) => LauncherGate::AlreadyOpen(holder),
        LauncherLock::Free => LauncherGate::Free,
    }
}

/// Parks a thread that takes the lock when its current holder exits, for a launch
/// that opened anyway (`--new-window`, or a restart replacement whose predecessor
/// still holds the lock): the surviving window becomes the holder a later ordinary
/// launch finds and brings forward, instead of opening another. The thread owns
/// the lock file for the process's life.
fn watch_for_launcher_lock(path: std::path::PathBuf) {
    std::thread::spawn(move || loop {
        match take_launcher_lock(&path) {
            LauncherLock::Held(_file) => loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            },
            LauncherLock::AlreadyOpen(_) | LauncherLock::Free => {
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
    });
}

/// Platform attempt to bring the open launcher's window forward, for a second launch
/// whose focus request the open window did not answer: only Windows points at the
/// holder's window this way. On macOS and Linux there is no helper attempt: the open
/// window answering the request itself is the mechanism (a slow first window still
/// handles it when it opens), and a macOS `osascript` fallback would risk a
/// UI-scripting permission prompt and a launch waiting on the script — so both
/// quietly return false. No platform shows a notification, popup or dialog for a
/// second launch. Whether it worked does not change the outcome: the second launch
/// opens nothing either way.
#[cfg(windows)]
fn focus_open_window(holder: Option<u32>) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    struct Search {
        holder: Option<u32>,
        found: HWND,
    }

    unsafe fn window_title(hwnd: HWND) -> String {
        let mut buffer = [0u16; 128];
        let length = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if length <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buffer[..length as usize])
        }
    }

    unsafe extern "system" fn find(hwnd: HWND, state: isize) -> i32 {
        let search = &mut *(state as *mut Search);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let ours = match search.holder {
            Some(holder) => pid == holder,
            // The holder's pid had not landed in the lock yet: any other launcher's window.
            None => pid != std::process::id(),
        };
        if ours && window_title(hwnd).starts_with("Horizon Launcher") {
            search.found = hwnd;
            return 0;
        }
        1
    }

    let mut search = Search {
        holder,
        found: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(find), &mut search as *mut Search as isize);
    }
    if search.found.is_null() {
        return false;
    }
    let hwnd = search.found;
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        BringWindowToTop(hwnd);
        if SetForegroundWindow(hwnd) != 0 {
            return true;
        }
        // Only the foreground thread may move the foreground, and this launch is not
        // it: borrow its input queue for the attempt, as a launcher activating its
        // open window from a second start does.
        let foreground = GetForegroundWindow();
        let mut foreground_pid = 0u32;
        let foreground_thread = GetWindowThreadProcessId(foreground, &mut foreground_pid);
        let ours = GetCurrentThreadId();
        if foreground_thread != 0
            && foreground_thread != ours
            && AttachThreadInput(ours, foreground_thread, 1) != 0
        {
            BringWindowToTop(hwnd);
            let raised = SetForegroundWindow(hwnd) != 0;
            AttachThreadInput(ours, foreground_thread, 0);
            // Say so only when the window actually came forward: reporting
            // success for a refused raise leaves a shortcut click looking
            // like it did nothing.
            return raised;
        }
    }
    false
}

#[cfg(unix)]
fn focus_open_window(_holder: Option<u32>) -> bool {
    // No helper attempt on macOS or Linux, and no desktop notification, popup or
    // warning dialog for a second launch either: the open window answers the focus
    // request itself (bring_open_window_forward), including one left while it was
    // still starting, and a launch nobody answered simply exits quietly. (macOS
    // once fell back to `osascript` System Events scripting here; that could raise
    // the UI-scripting permission prompt and leave this launch waiting on the
    // script's exit, so it is gone.)
    false
}

#[cfg(not(any(windows, unix)))]
fn focus_open_window(_holder: Option<u32>) -> bool {
    false
}

/// One focus request's nonce: this launch's pid and when it asked. The open
/// window answers the nonce it saw, so an ack left by an earlier launch (or an
/// earlier holder) never counts as this one's answer.
fn focus_request_nonce() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    format!("{}:{millis}", std::process::id())
}

/// Line 1 of a focus request or ack file: the nonce it carries, when it parses
/// to a non-empty line at all (a write still landing reads as no request yet).
/// A focus request file's lines: the nonce, then the pid it is addressed to.
/// A request names exactly one window: with several launcher windows open
/// (`--new-window`), one click must not raise them all, and a window opened
/// later must not replay a request meant for another. A second line that does
/// not parse addresses nobody yet.
fn read_focus_request(path: &std::path::Path) -> Option<(String, Option<u32>)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let nonce = lines.next()?.trim().to_string();
    if nonce.is_empty() {
        return None;
    }
    let target = lines.next().and_then(|line| line.trim().parse().ok());
    Some((nonce, target))
}

fn read_focus_nonce(path: &std::path::Path) -> Option<String> {
    read_focus_request(path).map(|(nonce, _)| nonce)
}

/// The nonce this window should handle now, when a request read from the file
/// is its to handle: complete (its target line has landed) and addressed to
/// `me`, and not already handled (`seen`). A request seen mid-write — nonce
/// landed, target pid not yet — is not consumed, so the completed request
/// with the same nonce is still handled once it lands; a request addressed
/// to another window is left for that window alone.
fn focus_request_to_handle(
    seen: &Option<String>,
    request: &(String, Option<u32>),
    me: u32,
) -> Option<String> {
    let (nonce, target) = request;
    if *target != Some(me) {
        return None;
    }
    if seen.as_deref() == Some(nonce.as_str()) {
        return None;
    }
    Some(nonce.clone())
}

fn focus_acknowledged(ack_path: &std::path::Path, nonce: &str) -> bool {
    read_focus_nonce(ack_path).as_deref() == Some(nonce)
}

/// Waits for the open window to answer a focus request with `nonce`. Seconds,
/// not moments: a window still starting answers only when it opens and its
/// watcher first runs.
fn wait_for_focus_ack(ack_path: &std::path::Path, nonce: &str, wait: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + wait;
    loop {
        if focus_acknowledged(ack_path, nonce) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Watches the focus request file beside the lock and brings this launcher's own
/// window forward when a later launch leaves one addressed to this process,
/// answering beside it so that launch knows a window was found. Requests
/// addressed to another window are left for that window alone, so one second
/// launch never raises several windows at once. Raising our own window from
/// inside the app is the reliable half of focus — the path `while_playing`
/// uses when the game closes — where another process asking the window
/// manager to foreground it can be refused without a word. A request left
/// while this window was still starting is honoured on the first pass.
fn attend_focus_requests(
    cx: &mut App,
    window: gpui::AnyWindowHandle,
    request_path: std::path::PathBuf,
    ack_path: std::path::PathBuf,
) {
    cx.spawn(async move |cx| {
        let mut seen: Option<String> = None;
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let Some(request) = read_focus_request(&request_path) else {
                continue;
            };
            // Only a complete request addressed to this window is consumed
            // (and marked seen): a half-landed write is re-read until its
            // target line arrives, another window's request is left alone.
            let Some(nonce) = focus_request_to_handle(&seen, &request, std::process::id()) else {
                continue;
            };
            seen = Some(nonce.clone());
            cx.update(|cx| {
                cx.activate(true);
                let _ = window.update(cx, |_, window, _| window.activate_window());
            });
            let _ = std::fs::write(&ack_path, format!("{nonce}\n"));
        }
    })
    .detach();
}

/// The one live window a focus request should address: `holder` when it is
/// running, else the pid the lock's pid file records once it lands (a holder
/// still starting writes it the moment it takes the lock), else a live pending
/// survivor. `None` when no live window can be named.
fn focus_target(holder: Option<u32>, lock_path: &std::path::Path) -> Option<u32> {
    if let Some(pid) = holder {
        if pid_alive(pid) {
            return Some(pid);
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(pid) = read_pid_at(&lock_path.with_extension("pid")) {
            if pid_alive(pid) {
                return Some(pid);
            }
        }
        if let Some(pid) = live_pending_survivor(lock_path) {
            return Some(pid);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Brings the open launcher forward for a second launch and says whether it
/// confidently did: one live window, addressed by pid, answers a focus
/// request itself first; failing that, the platform helper gets its attempt
/// at that same window. Nothing is shown when neither lands: no notification,
/// popup or dialog on any platform, the launch simply exits quietly.
fn bring_open_window_forward(holder: Option<u32>, lock_path: &std::path::Path) -> bool {
    let target = focus_target(holder, lock_path);
    if let Some(target_pid) = target {
        let request_path = lock_path.with_extension("focus");
        let ack_path = lock_path.with_extension("focus-ack");
        if let Ok(mut file) = std::fs::File::create(&request_path) {
            use std::io::Write;
            let nonce = focus_request_nonce();
            if writeln!(file, "{nonce}\n{target_pid}").is_ok()
                && wait_for_focus_ack(&ack_path, &nonce, std::time::Duration::from_secs(5))
            {
                return true;
            }
        }
    }
    focus_open_window(holder.or(target))
}

/// A launch this process spawned to replace itself (a restart, or the update
/// installer's replacement start): it must open its window even though the
/// process it replaces still holds the lock (that process exits right after
/// spawning it), or a restart could leave no launcher open at all. Read once
/// and scrubbed from the environment, so programs this launch starts later
/// (the game, post-exit commands) do not pose as the restart and bypass the
/// single-instance check.
fn restarted_launch() -> bool {
    let restarted =
        std::env::var_os("HORIZON_LAUNCHER_RESTARTED").is_some_and(|value| value == "1");
    std::env::remove_var("HORIZON_LAUNCHER_RESTARTED");
    restarted
}

// Windows' process-entry stack is only 1 MiB. Keep the entire launcher, including CLI
// dispatch, on an explicitly sized stack instead of constructing startup frames there.
// GPUI initializes OLE, creates windows and pumps their messages on this same thread:
// no COM or GUI state is constructed on the entry thread that waits for it.
// 16 MiB is a generous reserve, sixteen times the 1 MiB default that the startup regression
// test constrains the entry thread to; Windows commits a thread stack only as it grows.
#[cfg(windows)]
pub(super) fn run() {
    let launcher = std::thread::Builder::new()
        .name("launcher".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(run_launcher)
        .unwrap_or_else(|error| {
            eprintln!(
                "{}",
                trf(
                    "Could not start the launcher: {error}",
                    &[("error", &error.to_string())],
                )
            );
            std::process::exit(1);
        });
    if let Err(payload) = launcher.join() {
        std::panic::resume_unwind(payload);
    }
}

// In particular, AppKit must stay on macOS's original main thread.
#[cfg(not(windows))]
pub(super) fn run() {
    run_launcher();
}

/// The bundled faces, which every window of the launcher's sets its text in.
pub(super) fn add_fonts(cx: &mut App) {
    cx.text_system()
        .add_fonts(vec![
            Cow::Borrowed(horizon_theme::fonts::GEIST_MONO),
            Cow::Borrowed(horizon_theme::fonts::BRICOLAGE_REGULAR),
            Cow::Borrowed(horizon_theme::fonts::BRICOLAGE_MEDIUM),
            Cow::Borrowed(horizon_theme::fonts::BRICOLAGE_SEMIBOLD),
            Cow::Borrowed(horizon_theme::fonts::BRICOLAGE_BOLD),
            Cow::Borrowed(horizon_theme::fonts::BRICOLAGE_DISPLAY_BOLD),
            Cow::Borrowed(horizon_theme::fonts::BRICOLAGE_DISPLAY_SEMIBOLD),
            Cow::Borrowed(horizon_theme::fonts::BRICOLAGE_HEADING_SEMIBOLD),
            Cow::Borrowed(horizon_theme::fonts::GEIST_REGULAR),
            Cow::Borrowed(horizon_theme::fonts::GEIST_MEDIUM),
            Cow::Borrowed(horizon_theme::fonts::GEIST_SEMIBOLD),
        ])
        .expect("bundled fonts");
}

/// CLI and MCP start cleanup before their command; a window schedules it on a worker instead.
pub(super) fn cleanup_updates() {
    #[cfg(windows)]
    backend::remove_replaced_binaries();
    backend::cleanup_launcher_updates();
}

/// GPUI draws once inside `open_window`, before the platform presents anything. Let the first
/// platform frame present that scene, then start the worker on the following frame callback.
pub(super) fn after_first_frame(window: &mut Window, work: impl FnOnce() + Send + 'static) {
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |_, cx| {
            cx.background_spawn(async move { work() }).detach();
        });
    });
}

fn run_launcher() {
    // Before any other thread reads the environment, and before this launch can
    // start children of its own.
    let restarted = restarted_launch();
    horizon_launcher::update_handoff::take_min_restarted_env();
    if let Some(code) = backend::prepare_job::worker() {
        std::process::exit(code);
    }
    horizon_platform::mod_package::holder::retain_capability();
    if let Some(code) = native_mods::internals_rustc_wrapper() {
        std::process::exit(code);
    }
    if let Err(error) = console::attach_for_cli() {
        eprintln!(
            "{}",
            trf(
                "Could not restore the launcher's terminal streams: {error}",
                &[("error", &error.to_string())],
            )
        );
        std::process::exit(1);
    }
    // Windows setup: `setup --quiet` / `uninstall --quiet` run here without a window, and never
    // reach the CLI parser below (so neither the MCP tools nor the completions list them).
    #[cfg(windows)]
    if let Some(code) = horizon_launcher::installer::run_quiet() {
        std::process::exit(code);
    }
    if let Some(worker) = horizon_launcher::relocation::Worker::from_args() {
        let code = if worker.restarts() {
            move_window::run(worker)
        } else {
            worker.run_and_finish(|_| {}, &std::sync::atomic::AtomicBool::new(false))
        };
        std::process::exit(code);
    }
    // A broken location must still open a window: startup() falls back to the default
    // folders and records the error, which Settings shows with Retry and Use the default folder.
    // It keeps the migration lease for the life of the process.
    let _location_error = horizon_launcher::data_location::startup();
    perf::process_started();
    backend::exe_path();
    if let Some(code) = horizon_launcher::update_handoff::run() {
        std::process::exit(code);
    }
    // What the launcher downloads goes through the player's proxy, if they set one: the parts
    // that build their own agents (`horizon-port-pack`) are told before anything starts.
    let settings = horizon_launcher::backend::Settings::load();
    horizon_launcher::proxy::announce(settings.proxy.clone(), settings.custom_cert_path.clone());
    horizon_launcher::i18n::set(settings.language());

    // The setup wizard and `horizon-launcher.exe uninstall` (what Control Panel runs) are windows,
    // not CLI commands: asked of the CLI parser first, `uninstall` was refused as an unknown
    // subcommand, with the error going to the console that Control Panel's start doesn't have.
    #[cfg(windows)]
    let setup_window = horizon_launcher::installer::window_mode();
    #[cfg(not(windows))]
    let setup_window: Option<horizon_launcher::setup_args::Mode> = None;
    let mut _launcher_lock: Option<std::fs::File> = None;
    // This launch's pending-survivor claim, held locked for its life while it
    // watches for the lock: the lock is the proof the claim is a live launcher.
    let mut _pending_claim: Option<std::fs::File> = None;
    if setup_window.is_none() {
        if let Some(code) = cli::run() {
            std::process::exit(code);
        }
        // No subcommand, even with global flags: this is a desktop launch. CLI operations
        // opt in separately so reading the log never appends to it.
        horizon_launcher::launcher_log::start();
        horizon_launcher::launcher_log::info("Opening the launcher window");
        horizon_launcher::held_update::finish_started();
        // Single-instance by default: this desktop launch holds launcher.lock in
        // the data folder for its life. An ordinary second launch brings the open
        // window forward and opens nothing. The explicit ways to open another
        // window anyway are --new-window and a replacement launch this process
        // spawned (a restart or an update, marked at the top above), which must
        // open even while its predecessor still holds the lock; those still take
        // the lock when it is free, or watch for it, so the surviving window
        // stays the holder a later launch finds. Before checking the lock it
        // claims the survivor's place beside it (locked, then published), so
        // an ordinary launch in the gap where the predecessor closed reuses
        // it instead of taking the free lock and opening a second window
        // beside it; if the lock was free all along, the claim is cleared
        // again as the lock is taken. A benchmark child measures its
        // own window and never joins the gate.
        if !perf::Bench::wanted() {
            let lock_path = backend::data_dir().join("launcher.lock");
            if restarted || cli::new_window_requested() {
                // Establish the (locked, published) claim before relying on
                // the main lock being occupied: an ordinary launch in the
                // handoff gap then always finds the held claim, never a
                // half-started one it would clean up as stale.
                _pending_claim = claim_pending_survivor(&lock_path);
                match take_launcher_lock(&lock_path) {
                    LauncherLock::Held(file) => {
                        // The lock is ours (taking it cleared the claim).
                        _launcher_lock = Some(file);
                        _pending_claim = None;
                    }
                    LauncherLock::AlreadyOpen(_) => {
                        watch_for_launcher_lock(lock_path);
                    }
                    LauncherLock::Free => {
                        clear_pending_survivor(&lock_path, std::process::id());
                        _pending_claim = None;
                    }
                }
            } else {
                match take_launcher_lock_for_ordinary(&lock_path) {
                    LauncherGate::Held(file) => _launcher_lock = Some(file),
                    LauncherGate::AlreadyOpen(holder) => {
                        bring_open_window_forward(holder, &lock_path);
                        eprintln!("{}", tr("Horizon Launcher is already open."));
                        std::process::exit(0);
                    }
                    LauncherGate::PendingSurvivor(holder) => {
                        bring_open_window_forward(Some(holder), &lock_path);
                        eprintln!("{}", tr("Horizon Launcher is already open."));
                        std::process::exit(0);
                    }
                    LauncherGate::Free => {}
                }
            }
        }
    }
    // Steam's Game Mode: a scale for its screen, not the one gamescope's made-up monitor size
    // gives. After the CLI/compiler-wrapper exits above, so those non-GUI invocations never
    // probe X11, and still before GPUI reads the environment.
    crate::gamescope::set_scale();
    // The GPU's texture limit, which caps the pictures made from disk (`picture_cache`).
    horizon_launcher::pictures::probe_gpu_limit();
    let focus_request_path = backend::data_dir().join("launcher.focus");
    let focus_ack_path = backend::data_dir().join("launcher.focus-ack");
    gpui_platform::application()
        .with_assets(blocks::Assets)
        // `move`: the closure owns `setup_window`; `run` wants it to outlive this frame.
        .run(move |cx: &mut App| {
            add_fonts(cx);
            cx.bind_keys(key_bindings());
            cx.on_action(|_: &Quit, cx| shut_down(cx));
            // The key press is being handled inside the window, so the window can only be
            // removed once that update has finished.
            cx.on_action(|_: &CloseWindow, cx| {
                cx.defer(|cx| {
                    for window in cx.windows() {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                })
            });
            cx.set_menus(menus());
            #[cfg(target_os = "macos")]
            set_settings_menu_icon();
            // The setup exe (and `horizon-launcher.exe uninstall`) opens its own window instead.
            #[cfg(windows)]
            if let Some(mode) = setup_window {
                setup_page::open(mode, cx);
                return;
            }
            #[cfg(not(windows))]
            let _ = setup_window;
            // On a gamescope screen the window fits what its scale leaves (gamescope.rs);
            // elsewhere these are the sizes it always opened at.
            let (window, least) = crate::gamescope::window_sizes();
            let bounds = Bounds::centered(None, size(px(window.0), px(window.1)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(least.0), px(least.1))),
                    titlebar: Some(titlebar::options()),
                    #[cfg(target_os = "linux")]
                    window_decorations: Some(gpui::WindowDecorations::Client),
                    app_id: Some("horizon-launcher".into()),
                    // GPUI draws a window without focus at most every 33 ms to save energy. A
                    // benchmark's window often starts without it (KDE keeps focus from windows
                    // a background process opens), and it measures drawing, not that limit.
                    inactive_frame_interval: if perf::Bench::wanted() {
                        None
                    } else {
                        WindowOptions::default().inactive_frame_interval
                    },
                    ..Default::default()
                },
                |window, cx| {
                    let shell = cx.new(|cx| crate::window_root::Shell::new(window, cx));
                    attend_focus_requests(
                        cx,
                        window.window_handle(),
                        focus_request_path.clone(),
                        focus_ack_path.clone(),
                    );
                    shell
                },
            )
            .expect("window");
            cx.on_window_closed(|cx, _| shut_down(cx)).detach();
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::after_first_frame;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn cleanup_waits_until_after_the_first_platform_frame(cx: &mut TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let retired = scratch.path().join("retired-launcher");
        std::fs::write(&retired, b"old launcher").unwrap();
        let cleanup_target = retired.clone();
        let window = cx.add_window(move |window, _| {
            after_first_frame(window, move || {
                std::fs::remove_file(cleanup_target).unwrap();
            });
            gpui::EmptyView
        });
        cx.run_until_parked();
        assert!(retired.exists(), "opening the window must not run cleanup");

        // Test windows have no platform frame loop; deliver each batch of frame callbacks by hand.
        let next_frame = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        next_frame(cx);
        assert!(retired.exists(), "the first frame must precede cleanup");

        next_frame(cx);
        assert!(!retired.exists(), "cleanup must run after the first frame");

        // Later frames must leave newly created files alone: startup cleanup only runs once.
        std::fs::write(&retired, b"keep").unwrap();
        next_frame(cx);
        assert_eq!(std::fs::read(&retired).unwrap(), b"keep");
    }

    /// A second launch is another process, so the holder is one too: this test spawns
    /// itself holding the lock (the `preparer_tree` pattern). It must: on Windows a
    /// second handle in this process takes the lock again (locks are per-process
    /// there), so only a real second process contends, as a real second launch does.
    #[test]
    #[ignore = "daily"]
    fn the_launcher_lock_tells_a_second_launch_who_holds_it() {
        use super::LauncherLock;
        if let Ok(path) = std::env::var("HORIZON_LAUNCHER_LOCK_HOLDER") {
            // The spawned holder: take the lock (recording this process's pid beside
            // it), then hold it until the parent launch kills this process.
            match super::take_launcher_lock(std::path::Path::new(&path)) {
                LauncherLock::Held(_) => {
                    std::thread::sleep(std::time::Duration::from_secs(120));
                }
                _ => panic!("the holder launch takes the lock"),
            }
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("launcher.lock");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "startup::tests::the_launcher_lock_tells_a_second_launch_who_holds_it",
                "--nocapture",
            ])
            .env("HORIZON_LAUNCHER_LOCK_HOLDER", &lock)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let holder = child.id();
        // Wait until the holder records its pid beside the lock (it writes only while
        // holding it), so the take below is a genuine second launch, not a race.
        let pid_file = lock.with_extension("pid");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let recorded = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok());
            if recorded == Some(holder) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "holder never took the lock"
            );
            assert!(
                child.try_wait().unwrap().is_none(),
                "holder exited before taking the lock"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        match super::take_launcher_lock(&lock) {
            LauncherLock::AlreadyOpen(Some(pid)) => assert_eq!(pid, holder),
            _ => panic!("a second launch learns the holder is open"),
        }
        child.kill().unwrap();
        let _ = child.wait();
        // Free again once the holder process is gone: poll briefly, its exit is async.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            match super::take_launcher_lock(&lock) {
                LauncherLock::Held(_) => break,
                _ => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "lock stayed taken after the holder died"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
        }
    }

    #[test]
    fn a_live_pending_survivor_is_reused_and_a_dead_one_is_not() {
        use super::pending_reuse;
        let alive = |pid: u32| pid == 4242 || pid == 5555;
        assert_eq!(pending_reuse(&[4242], 7, alive), Some(4242));
        // A dead first claimant does not hide a live second one, and the
        // smallest live claimant is the one reused.
        assert_eq!(pending_reuse(&[9999, 5555, 4242], 7, alive), Some(4242));
        assert_eq!(pending_reuse(&[7], 7, alive), None);
        assert_eq!(pending_reuse(&[9999], 7, alive), None);
        assert_eq!(pending_reuse(&[], 7, alive), None);
    }

    #[test]
    fn claiming_the_survivor_place_leaves_a_dead_claim_unreused() {
        use super::{
            claim_pending_survivor, clear_pending_survivor, live_pending_survivor,
            pending_claim_is_live,
        };
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("launcher.lock");
        let pending_dir = lock.with_extension("pending.d");
        std::fs::create_dir_all(&pending_dir).unwrap();
        std::fs::write(pending_dir.join("999999999"), "").unwrap();
        let claim = claim_pending_survivor(&lock).expect("this launch claims its place");
        let own = pending_dir.join(std::process::id().to_string());
        assert!(own.exists(), "this launch claims its own entry");
        assert!(
            pending_claim_is_live(&lock, std::process::id()),
            "the claim's held lock is the proof this launch is a live survivor"
        );
        assert_eq!(
            live_pending_survivor(&lock),
            None,
            "own claim and a dead claim are no other survivor"
        );
        drop(claim);
        assert!(
            !pending_claim_is_live(&lock, std::process::id()),
            "dropping the claim ends the proof, though the file remains"
        );
        clear_pending_survivor(&lock, std::process::id());
        assert!(
            !own.exists(),
            "taking the lock clears only this launch's entry"
        );
    }

    /// A leftover claim file proves nothing, even named for a live process: an
    /// extra window that exited waiting leaves its file behind, and after a
    /// reboot the pid can belong to an unrelated live process. With the main
    /// lock free, an ordinary launch must not hand the lock to that claim,
    /// wait on a process that will never answer, and exit: it opens normally
    /// and clears the leftover.
    #[test]
    fn an_unowned_leftover_claim_for_a_live_process_is_not_a_survivor() {
        use super::{
            live_pending_survivor, pending_claim_is_live, read_pid_at,
            take_launcher_lock_for_ordinary, LauncherGate,
        };
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("launcher.lock");
        // An unrelated live child, holding some other lock of its own.
        let other_lock = dir.path().join("other.lock");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "startup::tests::the_launcher_lock_tells_a_second_launch_who_holds_it",
                "--nocapture",
            ])
            .env("HORIZON_LAUNCHER_LOCK_HOLDER", &other_lock)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child_pid = child.id();
        let other_pid_file = other_lock.with_extension("pid");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while read_pid_at(&other_pid_file) != Some(child_pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the unrelated child never started"
            );
            assert!(
                child.try_wait().unwrap().is_none(),
                "the unrelated child exited before starting"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        // The leftover: an empty, unlocked claim file named for the child.
        let pending_dir = lock.with_extension("pending.d");
        std::fs::create_dir_all(&pending_dir).unwrap();
        let leftover = pending_dir.join(child_pid.to_string());
        std::fs::write(&leftover, "").unwrap();
        assert!(
            !pending_claim_is_live(&lock, child_pid),
            "no launcher holds this claim, live pid or not"
        );
        assert_eq!(
            live_pending_survivor(&lock),
            None,
            "a leftover claim is no survivor"
        );
        match take_launcher_lock_for_ordinary(&lock) {
            LauncherGate::Held(_) => {}
            _ => panic!("an ordinary launch opens normally past a leftover claim"),
        }
        assert!(!leftover.exists(), "the leftover claim is cleared");
        child.kill().unwrap();
        let _ = child.wait();
    }

    /// The focus reader can land between the request's two writes: the nonce
    /// first, the target pid a moment later. The half-landed request must not
    /// be consumed (the completed one would be ignored as already seen); the
    /// completed request addressed to this window is handled exactly once.
    #[test]
    fn a_partial_focus_request_is_not_consumed_until_it_is_complete() {
        use super::focus_request_to_handle;
        let me = 7777u32;
        let mut seen: Option<String> = None;
        let partial = ("4242:1000".to_string(), None);
        assert_eq!(
            focus_request_to_handle(&seen, &partial, me),
            None,
            "a nonce whose target has not landed yet is not consumed"
        );
        let complete = ("4242:1000".to_string(), Some(me));
        assert_eq!(
            focus_request_to_handle(&seen, &complete, me),
            Some("4242:1000".to_string()),
            "the completed request is handled once its target lands"
        );
        seen = Some("4242:1000".to_string());
        assert_eq!(
            focus_request_to_handle(&seen, &complete, me),
            None,
            "a handled request is not handled again"
        );
        let others = ("4242:1001".to_string(), Some(8888));
        assert_eq!(
            focus_request_to_handle(&seen, &others, me),
            None,
            "another window's request is left for that window"
        );
    }

    #[test]
    fn a_focus_request_is_answered_only_by_its_own_nonce() {
        use super::{focus_acknowledged, read_focus_nonce, read_focus_request};
        let dir = tempfile::tempdir().unwrap();
        let request = dir.path().join("launcher.focus");
        let ack = dir.path().join("launcher.focus-ack");
        std::fs::write(&request, "4242:1000\n7777\n").unwrap();
        assert_eq!(read_focus_nonce(&request).as_deref(), Some("4242:1000"));
        assert_eq!(
            read_focus_request(&request),
            Some(("4242:1000".to_string(), Some(7777)))
        );
        std::fs::write(&request, "4242:1000\nsoon\n").unwrap();
        assert_eq!(
            read_focus_request(&request),
            Some(("4242:1000".to_string(), None))
        );
        assert!(!focus_acknowledged(&ack, "4242:1000"));
        std::fs::write(&ack, "4242:1000\n").unwrap();
        assert!(focus_acknowledged(&ack, "4242:1000"));
        assert!(!focus_acknowledged(&ack, "4242:1001"));
    }

    /// The handoff race, as real processes: a holder (A, spawned through the holder
    /// mode above), a survivor (B) that opened anyway and is watching for the lock,
    /// then A closes. An ordinary launch (C, this process) in the gap before B wakes
    /// must reuse B instead of taking the free lock and opening a second window, and
    /// B must end up the recorded holder. B pauses before its watcher starts
    /// until the parent signals (a file in the test directory) that it has
    /// verified the gap, so the gap is exercised deterministically instead of
    /// racing B waking first (which would make AlreadyOpen(B) the correct
    /// result, not PendingSurvivor) — no fixed sleep doing double duty.
    #[test]
    #[ignore = "daily"]
    fn an_ordinary_launch_reuses_the_pending_survivor() {
        use super::{
            claim_pending_survivor, pending_claim_is_live, read_pid_at,
            take_launcher_lock_for_ordinary, watch_for_launcher_lock, LauncherGate,
        };
        if let Ok(path) = std::env::var("HORIZON_LAUNCHER_PENDING_SURVIVOR") {
            // The survivor: claim its place, hold still until the parent
            // signals it verified the gap (so the parent's ordinary launch
            // deterministically lands in it), then watch for the lock. The
            // claim is required, not best-effort: without a held claim this
            // child is no survivor the parent may rely on, so fail loudly
            // (the parent sees this process exit) instead of idling on.
            let lock = std::path::PathBuf::from(path);
            let _claim = claim_pending_survivor(&lock)
                .expect("the survivor establishes its held claim before waiting");
            if let Ok(signal) = std::env::var("HORIZON_LAUNCHER_PENDING_SURVIVOR_GO") {
                let signal = std::path::PathBuf::from(signal);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while !signal.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
            watch_for_launcher_lock(lock);
            std::thread::sleep(std::time::Duration::from_secs(120));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("launcher.lock");
        let exe = std::env::current_exe().unwrap();
        let mut holder = std::process::Command::new(&exe)
            .args([
                "--include-ignored",
                "--exact",
                "startup::tests::the_launcher_lock_tells_a_second_launch_who_holds_it",
                "--nocapture",
            ])
            .env("HORIZON_LAUNCHER_LOCK_HOLDER", &lock)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let holder_pid = holder.id();
        let pid_file = lock.with_extension("pid");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while read_pid_at(&pid_file) != Some(holder_pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "holder never took the lock"
            );
            assert!(
                holder.try_wait().unwrap().is_none(),
                "holder exited before taking the lock"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let go_signal = lock.with_extension("pending-go");
        let mut survivor = std::process::Command::new(&exe)
            .args([
                "--include-ignored",
                "--exact",
                "startup::tests::an_ordinary_launch_reuses_the_pending_survivor",
                "--nocapture",
            ])
            .env("HORIZON_LAUNCHER_PENDING_SURVIVOR", &lock)
            .env("HORIZON_LAUNCHER_PENDING_SURVIVOR_GO", &go_signal)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let survivor_pid = survivor.id();
        // Wait for the actual held claim, not its file: a pid-named claim is
        // published only once locked, and the probe is that same proof the
        // ordinary launch below relies on. Only then is A killed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !pending_claim_is_live(&lock, survivor_pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "survivor never established its held claim"
            );
            assert!(
                survivor.try_wait().unwrap().is_none(),
                "survivor exited before establishing its held claim"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        // A closes; C (this process) launches into the gap before B's watcher wakes.
        holder.kill().unwrap();
        let _ = holder.wait();
        match take_launcher_lock_for_ordinary(&lock) {
            LauncherGate::PendingSurvivor(pid) => assert_eq!(pid, survivor_pid),
            _ => panic!("an ordinary launch reuses the pending survivor"),
        }
        // The gap is verified: signal B to start watching for the lock.
        std::fs::write(&go_signal, "").unwrap();
        // B wakes, takes the lock, and is recorded as its holder.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while read_pid_at(&pid_file) != Some(survivor_pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "survivor never took the lock"
            );
            assert!(
                survivor.try_wait().unwrap().is_none(),
                "survivor exited before taking the lock"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        match take_launcher_lock_for_ordinary(&lock) {
            LauncherGate::AlreadyOpen(Some(pid)) => assert_eq!(pid, survivor_pid),
            _ => panic!("the survivor is the holder a later launch finds"),
        }
        survivor.kill().unwrap();
        let _ = survivor.wait();
    }
}
