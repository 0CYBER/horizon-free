//! Prepare owns every process it starts. In contrast to a game, none of them may
//! outlive the window, not even a Java exporter left behind by a failed parent.
use super::{Job, MinecraftFrom, Msg};
use crate::i18n::{tr, trf};
use std::cell::Cell;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
const GRACE: Duration = Duration::from_millis(250);
const REAP: Duration = Duration::from_secs(1);
const SHUTDOWN: Duration = Duration::from_secs(2);

// Quit can run after GPUI has removed the window, or instead of removing it
// (Cmd+Q and exec on restart). It must not depend on a final message drain.
static ACTIVE: Mutex<Weak<Control>> = Mutex::new(Weak::new());

struct Control {
    stopped: AtomicBool,
    done: Mutex<mpsc::Receiver<()>>,
}

impl Control {
    fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    fn shutdown(&self) {
        let done = self.done.lock().unwrap();
        if matches!(done.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            self.cancel();
            let _ = done.recv_timeout(SHUTDOWN);
        }
    }
}

pub fn stop_on_quit() {
    if let Some(active) = ACTIVE.lock().unwrap().upgrade() {
        active.shutdown();
    }
}

/// The window keeps the job even during preflight, before there is a PID to stop.
pub struct Preparation {
    pub tag: String,
    control: Arc<Control>,
}

impl Preparation {
    pub fn start(
        tag: String,
        minecraft: PathBuf,
        from: MinecraftFrom,
        tx: mpsc::Sender<Msg>,
    ) -> Self {
        Self::spawn(tag, tx, move |tag, log, stop| {
            run(
                &super::prepared_in(tag),
                &minecraft,
                from,
                log,
                Some(&mut |_, line| log(line)),
                stop,
            )
        })
    }

    /// Like `start`, but the picker still owns the unpublished version.
    pub(crate) fn pending(tag: String, minecraft: PathBuf, tx: mpsc::Sender<Msg>) -> Self {
        Self::spawn(tag, tx, move |tag, log, stop| {
            run(
                tag,
                &minecraft,
                MinecraftFrom::Install,
                log,
                Some(&mut |_, line| log(line)),
                &Stop::Pending(stop.downloads()),
            )
        })
    }

    fn spawn(
        tag: String,
        tx: mpsc::Sender<Msg>,
        work: impl FnOnce(&str, &dyn Fn(String), &Stop<'_>) -> Result<ExitStatus, String>
            + Send
            + 'static,
    ) -> Self {
        let (finished, done) = mpsc::channel();
        let control = Arc::new(Control {
            stopped: AtomicBool::new(false),
            done: Mutex::new(done),
        });
        *ACTIVE.lock().unwrap() = Arc::downgrade(&control);
        let job = Self {
            tag: tag.clone(),
            control: control.clone(),
        };
        std::thread::spawn(move || {
            let log = |line| {
                let _ = tx.send(Msg::Line(Job::Prepare, line));
            };
            let stop = Stop::Window(&control.stopped);
            let result = work(&tag, &log, &stop)
                .map_err(crate::refusals::ExitError::Launcher)
                .and_then(|status| {
                    if status.success() {
                        Ok(())
                    } else {
                        Err(crate::refusals::exit_error(false, status))
                    }
                });
            drop(finished);
            let _ = tx.send(Msg::Exit(Job::Prepare, result));
        });
        job
    }

    /// Inert placeholder for UI state previews: never spawns a worker or registers in `ACTIVE`.
    pub fn preview(tag: String) -> Self {
        let (_, done) = mpsc::channel();
        Self {
            tag,
            control: Arc::new(Control {
                stopped: AtomicBool::new(false),
                done: Mutex::new(done),
            }),
        }
    }

    pub fn cancel(&self) {
        self.control.cancel();
    }

    /// Cancel can win even after the worker queued a successful Exit.
    pub fn cancelled(&self) -> bool {
        self.control.stopped.load(Ordering::Acquire)
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        self.control.shutdown();
    }
}

pub fn cancelled() -> String {
    tr("Preparation cancelled").into()
}

pub(super) enum Stop<'a> {
    Window(&'a AtomicBool),
    Pending(&'a AtomicBool),
    Terminal(Cell<Option<i32>>, AtomicBool),
}

impl Stop<'_> {
    pub(super) fn downloads(&self) -> &AtomicBool {
        match self {
            Self::Window(flag) | Self::Pending(flag) => flag,
            Self::Terminal(_, flag) => flag,
        }
    }

    pub(super) fn requested(&self) -> bool {
        self.downloads().load(Ordering::Acquire)
    }

    pub(super) fn pause(&self) -> Result<(), String> {
        std::thread::sleep(POLL);
        if self.requested() {
            return Err(cancelled());
        }
        Ok(())
    }

    fn interrupt_code(&self) -> Option<i32> {
        match self {
            Self::Window(_) | Self::Pending(_) => None,
            Self::Terminal(signal, _) => signal.get().map(|number| 128 + number),
        }
    }
}

/// The CLI keeps the terminal's stdout and stderr, and the preparer's exit code.
pub fn attached(tag: &str, minecraft: &Path, from: MinecraftFrom) -> Result<i32, String> {
    let stop = Stop::Terminal(Cell::new(None), AtomicBool::new(false));
    let result = run(
        tag,
        minecraft,
        from,
        &|line| eprintln!("{line}"),
        None,
        &stop,
    );
    if let Some(code) = stop.interrupt_code() {
        return Ok(code);
    }
    let status = result?;
    #[cfg(unix)]
    return crate::process::supervisor::exit_code(status).map_err(|e| e.to_string());
    #[cfg(windows)]
    status.code().ok_or_else(|| format!("Exited with {status}"))
}

type Lines<'a> = dyn FnMut(bool, String) + 'a;

fn run(
    tag: &str,
    minecraft: &Path,
    from: MinecraftFrom,
    log: &dyn Fn(String),
    output: Option<&mut Lines<'_>>,
    stop: &Stop<'_>,
) -> Result<ExitStatus, String> {
    #[cfg(target_os = "android")]
    {
        let _ = (tag, minecraft, from);
        let mut lines = output;
        let ended = execute(
            crate::android::setup()?,
            Some(
                &mut |stderr, line| match (&mut lines, crate::android::said(&line)) {
                    (Some(lines), Some(line)) => lines(stderr, line),
                    (None, Some(line)) => log(line),
                    (_, None) => {}
                },
            ),
            stop,
        );
        crate::android::setup_ended();
        ended
    }
    #[cfg(not(target_os = "android"))]
    {
        use horizon_platform::mod_package::locks::{locked, LockMode};
        let (cmd, minecraft, sounds) = super::preparer(tag, minecraft, from, log, stop)?;
        if stop.requested() {
            return Err(cancelled());
        }
        // An older child takes the preparer's lock itself. Serialize the whole
        // launcher job separately, including the time on either side of it.
        let version = super::version_dir(tag);
        let local = version.join(".local");
        let lock = local.join(".launcher-prepare.lock");
        let job = std::fs::create_dir_all(&local)
            .and_then(|_| {
                std::fs::File::options()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&lock)
            })
            .map_err(|e| format!("{}: {e}", lock.display()))?;
        // Unlocked when done: a process the launcher starts meanwhile must not keep the job.
        let _job =
            locked(job, LockMode::Exclusive).map_err(|e| format!("{}: {e}", lock.display()))?;
        let resources = super::resources_at(&version);
        let say = |line: &str| log(line.to_string());
        let id = getrandom::u64().map_err(|e| e.to_string())?;
        super::prepare::before_prepare(&resources, id, &say)?;
        let stdout = |line: String| println!("{line}");
        let sound_log = if output.is_some() { log } else { &stdout };
        super::sounds(tag, &minecraft, sounds, sound_log, stop);
        if stop.requested() {
            return Err(cancelled());
        }
        super::set_prepare_step(super::PrepareStep::Prepare);
        let (cmd, mut runtime) = super::prepare_command(cmd)?;
        if let Some(warning) = runtime.warning.take() {
            log(warning);
        }
        let status = execute(cmd, output, stop)?;
        if status.success() {
            super::prepare::after_prepare(&resources, id, &say)?;
        }
        Ok(status)
    }
}

// A source-matched release still uses the launcher's linked preparer, not an
// unchecked replacement binary. Its JVMs and file locks now share a killable
// lifetime with their owner. Pass OS strings so paths need not be UTF-8.
const WORKER: &str = "--horizon-prepare-worker";

pub(super) fn linked(root: &Path, minecraft: &Path) -> Result<Command, String> {
    let mut cmd = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    cmd.arg(WORKER).arg(root).arg(minecraft);
    Ok(cmd)
}

pub fn worker() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != WORKER {
        return None;
    }
    let root = PathBuf::from(args.next()?);
    let minecraft = PathBuf::from(args.next()?);
    let log = |line: &str| println!("{line}");
    let result = match args.next() {
        None => super::prepare::sounds(&root, Some(&minecraft), &log).map(|_| ()),
        Some(java) => {
            let server_jar = args.next().map(PathBuf::from);
            let options = super::prepare::Options {
                root,
                import: server_jar.is_some(),
                minecraft_dir: Some(minecraft),
                server_jar,
                java_home: Some(java.into()),
                inputs: Default::default(),
                output: None,
            };
            super::prepare::prepare(&options, &log).map(|_| ())
        }
    };
    Some(match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    })
}

/// Readers only hand lines to the owner. A stuck pipe cannot delay reaping, and
/// once the owner returns, no late line can land in the next preparation's log.
fn read_pipe(
    stream: impl Read + Send + 'static,
    stderr: bool,
    tx: mpsc::SyncSender<io::Result<(bool, String)>>,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            let line = match reader
                .by_ref()
                .take(64 * 1024)
                .read_until(b'\n', &mut bytes)
            {
                Ok(0) => break,
                Ok(_) => Ok((
                    stderr,
                    String::from_utf8_lossy(&bytes)
                        .trim_end_matches(['\r', '\n'])
                        .to_owned(),
                )),
                Err(error) => {
                    let _ = tx.send(Err(error));
                    break;
                }
            };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
}

/// Version probes produce a short stdout/stderr pair. Keep the two streams
/// separate, as Java reports its version on stderr and javac uses stdout.
pub(super) fn probe(cmd: Command, stop: &Stop<'_>) -> io::Result<std::process::Output> {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut capture = |err, line: String| {
        let stream = if err { &mut stderr } else { &mut stdout };
        if stream.len() < 64 * 1024 {
            stream.extend_from_slice(line.as_bytes());
            stream.push(b'\n');
        }
    };
    let status = execute(cmd, Some(&mut capture), stop).map_err(io::Error::other)?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

pub(super) fn execute(
    mut cmd: Command,
    output: Option<&mut Lines<'_>>,
    stop: &Stop<'_>,
) -> Result<ExitStatus, String> {
    if stop.requested() {
        return Err(cancelled());
    }
    // A dropped pipe, not the null device: on Windows installs whose null
    // driver is stopped, opening NUL for child stdin fails the spawn (#20719).
    cmd.stdin(Stdio::piped());
    if output.is_some() {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    let program = cmd.get_program().to_owned();
    let fail = |e: io::Error| {
        trf(
            "Could not run {program}: {error}",
            &[
                ("program", &program.to_string_lossy()),
                ("error", &e.to_string()),
            ],
        )
    };
    // Intercept CLI signals only while we own a child. During other work
    // (notably a download) Ctrl+C must keep its normal immediate effect.
    #[cfg(unix)]
    if let Stop::Terminal(signal, flag) = stop {
        let forward = crate::process::supervisor::Forward::install().map_err(fail)?;
        let result = supervise(cmd, output, || forward.pending().is_some(), fail);
        // Account for signals caught during reaping or even a failed spawn.
        if let Some(number) = forward.finish() {
            signal.set(Some(number));
            flag.store(true, Ordering::Release);
            return Err(cancelled());
        }
        return result;
    }
    supervise(cmd, output, || stop.requested(), fail)
}

pub(crate) struct ManagedChild {
    child: Option<Child>,
    tree: tree::Tree,
}

impl ManagedChild {
    fn new((child, tree): (Child, tree::Tree)) -> Self {
        Self {
            child: Some(child),
            tree,
        }
    }

    pub(crate) fn spawn_build(cmd: Command) -> io::Result<Self> {
        #[cfg(unix)]
        let spawned = tree::spawn(cmd);
        // Installing the job replaces creation_flags. Retain rust_toolchain::low_priority.
        #[cfg(windows)]
        let spawned = crate::launch::hook::tree::spawn_with_flags(
            cmd,
            windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS,
        );
        spawned.map(Self::new)
    }

    pub(crate) fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("child still owned")
    }

    pub(crate) fn try_finish(&mut self) -> io::Result<Option<ExitStatus>> {
        if !tree::exited(self.child_mut())? {
            return Ok(None);
        }
        let child = self.child.as_mut().expect("child still owned");
        // A helper can still hold the pipes and locks. On Unix we haven't
        // reaped yet: the group ID cannot have been reused.
        self.tree.kill(child);
        let status = child.try_wait()?;
        if status.is_some() {
            self.child = None;
        }
        Ok(status)
    }

    pub(crate) fn terminate_and_reap(&mut self) -> Option<ExitStatus> {
        let mut child = self.child.take()?;
        #[cfg(unix)]
        self.tree.terminate(&child);
        self.tree.kill(&mut child);
        let until = Instant::now() + REAP;
        loop {
            match child.try_wait() {
                Ok(Some(exit)) => return Some(exit),
                Ok(None) if Instant::now() < until => std::thread::sleep(POLL),
                _ => {
                    reap_later(child);
                    return None;
                }
            }
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // Unwinding (e.g. a panicking output closure): kill the whole tree
            // before leaving so no child or helper is left orphaned.
            self.tree.kill(&mut child);
            if matches!(child.try_wait(), Ok(None)) {
                reap_later(child);
            }
        }
    }
}

fn supervise(
    cmd: Command,
    mut output: Option<&mut Lines<'_>>,
    stopped: impl Fn() -> bool,
    fail: impl Fn(io::Error) -> String,
) -> Result<ExitStatus, String> {
    let mut managed = ManagedChild::new(tree::spawn(cmd).map_err(&fail)?);
    drop(managed.child_mut().stdin.take());
    let (tx, rx) = mpsc::sync_channel(64);
    if let Some(stdout) = managed.child_mut().stdout.take() {
        read_pipe(stdout, false, tx.clone());
    }
    if let Some(stderr) = managed.child_mut().stderr.take() {
        read_pipe(stderr, true, tx.clone());
    }
    drop(tx);
    let mut error = None;
    let mut eof = output.is_none();
    let mut status = None;
    let mut drained_by = None;
    loop {
        if stopped() || error.is_some() {
            break;
        }
        if let Some(deadline) = drained_by {
            if eof || Instant::now() >= deadline {
                break;
            }
        } else {
            match managed.try_finish() {
                Ok(None) => {}
                Ok(Some(exit)) => {
                    status = Some(exit);
                    drained_by = Some(Instant::now() + GRACE);
                    continue;
                }
                Err(e) => {
                    error = Some(fail(e));
                    break;
                }
            }
        }
        if eof {
            std::thread::sleep(POLL);
        } else {
            match rx.recv_timeout(POLL) {
                Ok(Ok((stderr, line))) => output.as_mut().unwrap()(stderr, line),
                Ok(Err(e)) => error = Some(fail(e)),
                Err(mpsc::RecvTimeoutError::Disconnected) => eof = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
    if status.is_none() {
        drop(rx);
        status = managed.terminate_and_reap();
    }
    if stopped() {
        Err(cancelled())
    } else if let Some(error) = error {
        Err(error)
    } else {
        status.ok_or_else(|| fail(io::ErrorKind::TimedOut.into()))
    }
}

/// Only an unresponsive killed process takes this path. Transfer ownership
/// once; a stuck child must not prevent the next one from being collected.
fn reap_later(child: Child) {
    static REAPER: LazyLock<mpsc::Sender<Child>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::channel::<Child>();
        std::thread::spawn(move || {
            let mut pending = Vec::new();
            while let Ok(child) = rx.recv() {
                pending.push(child);
                while !pending.is_empty() {
                    pending.extend(rx.try_iter());
                    pending.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
                    if !pending.is_empty() {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        });
        tx
    });
    let _ = REAPER.send(child);
}

#[cfg(test)]
mod tests;

#[cfg(windows)]
mod tree {
    pub(super) use crate::launch::hook::tree::{spawn, Tree};
    pub(super) fn exited(child: &mut std::process::Child) -> std::io::Result<bool> {
        Ok(child.try_wait()?.is_some())
    }
}

#[cfg(unix)]
mod tree {
    use super::*;
    use std::os::unix::process::CommandExt;

    pub(super) struct Tree;

    pub(super) fn spawn(mut cmd: Command) -> io::Result<(Child, Tree)> {
        Ok((cmd.process_group(0).spawn()?, Tree))
    }

    pub(super) fn exited(child: &mut Child) -> io::Result<bool> {
        // SAFETY: the PID is the owned child; waitid writes a siginfo_t and
        // WNOWAIT keeps it ours until the whole group has been signalled.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == 0
            {
                Ok(info.si_pid() != 0)
            } else {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    Ok(false)
                } else {
                    Err(error)
                }
            }
        }
    }

    impl Tree {
        pub(super) fn terminate(&self, child: &Child) {
            // SAFETY: spawn created a private process group with this unreaped leader.
            if unsafe { libc::killpg(child.id() as i32, libc::SIGTERM) } == 0 {
                std::thread::sleep(GRACE);
            }
        }

        pub(super) fn kill(&self, child: &mut Child) {
            // SAFETY: as above. Even after the leader exits, a descendant may
            // have ignored TERM; never signal this group after reaping.
            unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
        }
    }
}
