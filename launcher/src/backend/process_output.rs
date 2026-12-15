use super::{Job, Msg, RuntimeGuard};
use std::io::{self, BufRead, BufReader, Read};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Maximum number of bytes retained per output line from a spawned child process.
/// Anything beyond this cap on the same line is drained without growing memory.
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024;

/// How long the waiter waits for stdout/stderr readers to flush buffered tail lines
/// after the child has already exited.
const READER_DRAIN_GRACE: Duration = Duration::from_millis(250);

/// How long the waiter polls `try_wait` after killing the child on a reader I/O error
/// before handing the child off to the background reaper.
const KILL_REAP_GRACE: Duration = Duration::from_millis(500);

/// Global background reaper for children that outlive a waiter's bounded reap window.
static REAPER: LazyLock<Arc<Reaper>> = LazyLock::new(|| Arc::new(Reaper::new()));

pub(crate) fn global_reaper() -> Arc<Reaper> {
    REAPER.clone()
}

/// Reads one line from `reader`, keeping at most `max_bytes` bytes in `buf` while
/// draining the remainder of an overlong line in constant memory.
///
/// - Returns `Ok(None)` on clean EOF.
/// - Returns `Ok(Some(line))` for each line, stripping a trailing `\r` when the line was
///   not truncated, trimming any incomplete multi-byte UTF-8 sequence split at `max_bytes`,
///   and converting any other invalid UTF-8 bytes lossily.
/// - Propagates any non-`Interrupted` I/O error instead of treating it as EOF.
pub(crate) fn read_capped_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
    buf: &mut Vec<u8>,
) -> io::Result<Option<String>> {
    buf.clear();
    let mut saw_any = false;
    let mut truncated = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            if !saw_any {
                return Ok(None);
            }
            break;
        }
        saw_any = true;
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            let line_part = &available[..nl];
            let room = max_bytes.saturating_sub(buf.len());
            if line_part.len() > room {
                buf.extend_from_slice(&line_part[..room]);
                truncated = true;
            } else {
                buf.extend_from_slice(line_part);
            }
            reader.consume(nl + 1);
            break;
        }
        let room = max_bytes.saturating_sub(buf.len());
        if available.len() > room {
            buf.extend_from_slice(&available[..room]);
            truncated = true;
        } else {
            buf.extend_from_slice(available);
        }
        let len = available.len();
        reader.consume(len);
    }

    if !truncated && buf.last() == Some(&b'\r') {
        buf.pop();
    }
    if truncated {
        trim_incomplete_utf8_tail(buf);
    }
    Ok(Some(String::from_utf8_lossy(buf).into_owned()))
}

/// If `buf` ends with the prefix of a multi-byte UTF-8 character cut off at the byte cap,
/// trims those trailing bytes so truncation lands cleanly on a UTF-8 char boundary.
fn trim_incomplete_utf8_tail(buf: &mut Vec<u8>) {
    let len = buf.len();
    let mut start = len;
    while start > 0 && len - start < 3 && (buf[start - 1] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    if start == 0 {
        return;
    }
    let lead_idx = start - 1;
    if std::str::from_utf8(&buf[lead_idx..]).is_err_and(|e| e.error_len().is_none()) {
        buf.truncate(lead_idx);
    }
}

// Observe exit without releasing the process group leader's PID during pipe drain.
#[cfg(unix)]
fn exited(child: &Child) -> io::Result<bool> {
    let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    loop {
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc == 0 {
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// Windows counterpart of the Unix `exited` probe: reports whether `child` has exited
/// via its still-open process handle, without reaping it (so its PID stays reserved and
/// cannot be reused while we may still need to kill its tree).
#[cfg(windows)]
fn exited(child: &Child) -> io::Result<bool> {
    use std::os::windows::io::AsHandle;
    use windows_sys::Win32::Foundation::STILL_ACTIVE;
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    let mut code = 0u32;
    // SAFETY: the handle is borrowed from `child` and outlives the call; `code` is
    // valid storage for the duration of the call.
    let ok = unsafe { GetExitCodeProcess(child.as_handle().as_raw_handle(), &mut code) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(code != STILL_ACTIVE)
}

/// Kills `child` and its process tree (process group on Unix, `taskkill /T /F` on Windows)
/// without signalling an already-reaped PID.
fn kill_child_tree(child: &Arc<Mutex<Child>>) {
    let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(any(unix, windows))]
    if exited(&child).is_err() {
        return;
    }
    #[cfg(not(any(unix, windows)))]
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        // GUI/preparer children own their process group (`process_group(0)`). Fall back to
        // killing the direct child if it is not a group leader.
        let pg = unsafe { libc::kill(-pid, libc::SIGKILL) };
        if pg != 0 {
            let _ = child.kill();
        }
    }
    #[cfg(windows)]
    {
        let mut kill = std::process::Command::new("taskkill");
        crate::process::hide_console(&mut kill);
        let _ = kill
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let _ = child.kill();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = child.kill();
    }
}

/// Background reaper that collects exited children handed off to it, restarting its
/// worker thread cleanly if a previous reaper thread exited.
pub(crate) struct Reaper {
    sender: Mutex<Option<mpsc::Sender<Arc<Mutex<Child>>>>>,
    #[cfg(test)]
    reaped: Arc<std::sync::atomic::AtomicUsize>,
}

impl Reaper {
    pub(crate) fn new() -> Self {
        Self {
            sender: Mutex::new(None),
            #[cfg(test)]
            reaped: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    #[cfg(test)]
    fn with_sender(sender: mpsc::Sender<Arc<Mutex<Child>>>) -> Self {
        Self {
            sender: Mutex::new(Some(sender)),
            reaped: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    #[cfg(test)]
    fn has_sender(&self) -> bool {
        self.sender
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    #[cfg(test)]
    fn reaped_count(&self) -> usize {
        self.reaped.load(Ordering::SeqCst)
    }

    /// Tries to hand `child` to an already-running reaper thread.
    /// If no reaper is running or the stored reaper thread has exited, clears the dead
    /// sender and returns `Err(child)` so the caller retains ownership.
    pub(crate) fn try_send(&self, child: Arc<Mutex<Child>>) -> Result<(), Arc<Mutex<Child>>> {
        let mut slot = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        let Some(tx) = slot.as_ref() else {
            return Err(child);
        };
        match tx.send(child) {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(child)) => {
                *slot = None;
                Err(child)
            }
        }
    }

    /// Hands `child` to the background reaper, starting (or restarting) the reaper thread
    /// if none is alive. Returns `true` when the reaper accepted `child`.
    pub(crate) fn handoff(&self, child: Arc<Mutex<Child>>) -> bool {
        let child = match self.try_send(child) {
            Ok(()) => return true,
            Err(child) => child,
        };
        let mut slot = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        let child = if let Some(tx) = slot.as_ref() {
            match tx.send(child) {
                Ok(()) => return true,
                Err(mpsc::SendError(child)) => {
                    *slot = None;
                    child
                }
            }
        } else {
            child
        };
        let (tx, rx) = mpsc::channel();
        #[cfg(test)]
        let reaped = self.reaped.clone();
        let spawned = std::thread::Builder::new()
            .name("launcher-reaper".into())
            .spawn(move || {
                reaper_loop(
                    rx,
                    #[cfg(test)]
                    reaped,
                );
            });
        match spawned {
            Ok(_) => {
                let sent = tx.send(child).is_ok();
                if sent {
                    *slot = Some(tx);
                }
                sent
            }
            Err(_) => false,
        }
    }
}

fn reaper_loop(
    rx: mpsc::Receiver<Arc<Mutex<Child>>>,
    #[cfg(test)] reaped: Arc<std::sync::atomic::AtomicUsize>,
) {
    let mut pending: Vec<Arc<Mutex<Child>>> = Vec::new();
    loop {
        if pending.is_empty() {
            match rx.recv() {
                Ok(child) => pending.push(child),
                Err(_) => break,
            }
        }
        while let Ok(child) = rx.try_recv() {
            pending.push(child);
        }
        pending.retain(|child| {
            let status = child.lock().unwrap_or_else(|e| e.into_inner()).try_wait();
            match status {
                Ok(None) => true,
                Ok(Some(_)) => {
                    #[cfg(test)]
                    reaped.fetch_add(1, Ordering::SeqCst);
                    false
                }
                Err(_) => false,
            }
        });
        if !pending.is_empty() {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(child) => pending.push(child),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

enum ReaderEvent {
    Done,
    Error(String),
}

fn reap_or_handoff(
    child: &Arc<Mutex<Child>>,
    reaper: &Reaper,
    grace: Duration,
) -> Option<io::Result<std::process::ExitStatus>> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(status) = child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
            .transpose()
        {
            return Some(status);
        }
        if Instant::now() >= deadline && reaper.handoff(child.clone()) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Configuration for monitoring a spawned child process and its output streams.
pub(crate) struct MonitorConfig {
    pub(crate) job: Job,
    pub(crate) direct: bool,
    pub(crate) refused: Arc<AtomicBool>,
    pub(crate) runtime: Option<RuntimeGuard>,
    pub(crate) tx: mpsc::Sender<Msg>,
    pub(crate) reaper: Arc<Reaper>,
    pub(crate) reader_drain_grace: Duration,
    pub(crate) kill_reap_grace: Duration,
}

impl MonitorConfig {
    pub(crate) fn new(
        job: Job,
        direct: bool,
        refused: Arc<AtomicBool>,
        runtime: Option<RuntimeGuard>,
        tx: mpsc::Sender<Msg>,
    ) -> Self {
        Self {
            job,
            direct,
            refused,
            runtime,
            tx,
            reaper: global_reaper(),
            reader_drain_grace: READER_DRAIN_GRACE,
            kill_reap_grace: KILL_REAP_GRACE,
        }
    }
}

/// Spawns capped line readers for `streams` and a waiter thread that reaps `child` without
/// blocking behind reader threads, kills the child tree on stream read errors, and sends
/// `Msg::Exit` on `config.tx`.
pub(crate) fn monitor_process(
    child: Arc<Mutex<Child>>,
    streams: Vec<Box<dyn Read + Send>>,
    config: MonitorConfig,
) {
    let MonitorConfig {
        job,
        direct,
        refused,
        runtime,
        tx,
        reaper,
        reader_drain_grace,
        kill_reap_grace,
    } = config;
    let (reader_tx, reader_rx) = mpsc::channel();
    let mut pending_readers = streams.len();
    // Serializes line forwarding with terminal publication: once the waiter sets this
    // under the lock and sends `Msg::Exit`, no reader may send further lines, so a late
    // line from a drained/blocked reader can never land after `Exit` and be mistaken
    // for the next run's output.
    let published = Arc::new(Mutex::new(false));
    for stream in streams {
        let tx = tx.clone();
        let reader_tx = reader_tx.clone();
        let published = published.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                match read_capped_line(&mut reader, MAX_LINE_BYTES, &mut buf) {
                    Ok(Some(line)) => {
                        let published = published.lock().unwrap_or_else(|e| e.into_inner());
                        if !*published {
                            let _ = tx.send(Msg::Line(job, line));
                        }
                    }
                    Ok(None) => {
                        let _ = reader_tx.send(ReaderEvent::Done);
                        break;
                    }
                    Err(err) => {
                        let _ = reader_tx.send(ReaderEvent::Error(err.to_string()));
                        break;
                    }
                }
            }
        });
    }
    drop(reader_tx);

    std::thread::spawn(move || {
        let mut reader_error: Option<String> = None;
        let mut status = loop {
            while let Ok(event) = reader_rx.try_recv() {
                pending_readers = pending_readers.saturating_sub(1);
                if let ReaderEvent::Error(err) = event {
                    kill_child_tree(&child);
                    if reader_error.is_none() {
                        reader_error = Some(err);
                    }
                }
            }

            if reader_error.is_some() {
                break None;
            }

            #[cfg(any(unix, windows))]
            if pending_readers > 0 {
                let guard = child.lock().unwrap_or_else(|e| e.into_inner());
                match exited(&guard) {
                    Ok(true) => break None,
                    Ok(false) => {}
                    Err(err) => break Some(Err(err)),
                }
            }
            if pending_readers == 0 || !cfg!(any(unix, windows)) {
                let mut guard = child.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(s) = guard.try_wait().transpose() {
                    break Some(s);
                }
            }
            if pending_readers == 0 {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }

            match reader_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => {
                    pending_readers = pending_readers.saturating_sub(1);
                    if let ReaderEvent::Error(err) = event {
                        kill_child_tree(&child);
                        if reader_error.is_none() {
                            reader_error = Some(err);
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    pending_readers = 0;
                }
            }
        };

        // Keep the Unix leader waitable until drain finishes or times out.
        if reader_error.is_none() && pending_readers > 0 {
            let drain_deadline = Instant::now() + reader_drain_grace;
            while pending_readers > 0 {
                let Some(left) = drain_deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                match reader_rx.recv_timeout(left) {
                    Ok(ReaderEvent::Done) => {
                        pending_readers = pending_readers.saturating_sub(1);
                    }
                    Ok(ReaderEvent::Error(err)) => {
                        kill_child_tree(&child);
                        reader_error = Some(err);
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                        break;
                    }
                }
            }
        }

        if status.is_none() {
            status = reap_or_handoff(&child, &reaper, kill_reap_grace);
        }

        let result = if let Some(err) = reader_error {
            Err(crate::i18n::trf(
                "Could not read process output: {error}",
                &[("error", &err)],
            ))
        } else {
            match status {
                Some(Ok(s)) if s.success() => Ok(()),
                Some(Ok(s)) => {
                    let exit = crate::refusals::exit_error(direct, s);
                    // Ordered before the send: the window reads it when the exit arrives.
                    refused.store(exit.leases_refused, Ordering::SeqCst);
                    Err(exit.text)
                }
                Some(Err(e)) => Err(e.to_string()),
                None => Err(crate::i18n::tr("Process ended unexpectedly").to_string()),
            }
        };
        drop(runtime);
        let mut published = published.lock().unwrap_or_else(|e| e.into_inner());
        *published = true;
        let _ = tx.send(Msg::Exit(job, result));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    const CHILD_MODE_ENV: &str = "HORIZON_PROCESS_OUTPUT_TEST_CHILD";

    /// Helper invoked by tests via self-reexec to spawn a portable short-lived or sleeping child.
    #[test]
    fn process_output_test_child_helper() {
        match std::env::var(CHILD_MODE_ENV).as_deref() {
            Ok("sleep") => std::thread::sleep(Duration::from_secs(30)),
            Ok("exit") => {}
            _ => {}
        }
    }

    fn spawn_helper_child(mode: &str) -> Child {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--include-ignored",
            "--exact",
            "backend::process_output::tests::process_output_test_child_helper",
        ])
        .env(CHILD_MODE_ENV, mode)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.spawn().unwrap()
    }

    struct EndlessLineStream {
        remaining_line_bytes: usize,
        tail: &'static [u8],
        tail_pos: usize,
    }

    impl Read for EndlessLineStream {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.remaining_line_bytes > 0 {
                let n = out.len().min(self.remaining_line_bytes);
                out[..n].fill(b'a');
                self.remaining_line_bytes -= n;
                return Ok(n);
            }
            if self.tail_pos < self.tail.len() {
                let n = out.len().min(self.tail.len() - self.tail_pos);
                out[..n].copy_from_slice(&self.tail[self.tail_pos..self.tail_pos + n]);
                self.tail_pos += n;
                return Ok(n);
            }
            Ok(0)
        }
    }

    #[test]
    fn endless_single_line_is_truncated_and_keeps_memory_bounded() {
        let stream = EndlessLineStream {
            remaining_line_bytes: 128 * 1024 * 1024,
            tail: b"\nnext line\r\n",
            tail_pos: 0,
        };
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();

        let first = read_capped_line(&mut reader, MAX_LINE_BYTES, &mut buf)
            .unwrap()
            .expect("first line");
        assert_eq!(first.len(), MAX_LINE_BYTES);
        assert!(first.bytes().all(|b| b == b'a'));
        assert!(
            buf.capacity() <= MAX_LINE_BYTES * 2,
            "line buffer grew unexpectedly: {} bytes",
            buf.capacity()
        );

        let second = read_capped_line(&mut reader, MAX_LINE_BYTES, &mut buf)
            .unwrap()
            .expect("second line");
        assert_eq!(second, "next line");

        assert_eq!(
            read_capped_line(&mut reader, MAX_LINE_BYTES, &mut buf).unwrap(),
            None
        );
    }

    #[test]
    fn utf8_char_split_at_cap_truncates_on_boundary_and_invalid_utf8_is_lossy() {
        // 2-byte 'é' (0xC3 0xA9), 3-byte '€' (0xE2 0x82 0xAC), 4-byte '🦀' (0xF0 0x9F 0xA6 0x80).
        for (prefix, ch) in [("aaaa", "é"), ("aaa", "€"), ("aa", "🦀"), ("aaa", "🦀")] {
            let input = format!("{prefix}{ch}rest\nafter\n");
            let mut reader = BufReader::new(input.as_bytes());
            let mut buf = Vec::new();
            let line = read_capped_line(&mut reader, 5, &mut buf)
                .unwrap()
                .expect("truncated line");
            assert_eq!(line, prefix, "split {ch:?} after {prefix:?}");
            assert!(line.len() <= 5);
            let next = read_capped_line(&mut reader, 5, &mut buf)
                .unwrap()
                .expect("next line");
            assert_eq!(next, "after");
        }

        // Invalid UTF-8 inside a line is decoded lossily without failing the stream.
        let mut reader = BufReader::new(&b"ok\xffbad\r\n"[..]);
        let mut buf = Vec::new();
        let line = read_capped_line(&mut reader, 64, &mut buf)
            .unwrap()
            .expect("lossy line");
        assert_eq!(line, "ok\u{FFFD}bad");
        let mut reader = BufReader::new(&b"ok\xe0\x80X\n"[..]);
        let line = read_capped_line(&mut reader, 4, &mut buf).unwrap().unwrap();
        assert_eq!(line, "ok\u{FFFD}\u{FFFD}");
    }

    struct FailingStream {
        message: &'static str,
    }

    impl Read for FailingStream {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other(self.message))
        }
    }

    #[test]
    fn failing_stream_fails_the_run_and_kills_the_child() {
        let child = Arc::new(Mutex::new(spawn_helper_child("sleep")));
        let reaper = Arc::new(Reaper::new());
        let refused = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();

        let streams: Vec<Box<dyn Read + Send>> = vec![
            Box::new(io::empty()),
            Box::new(FailingStream {
                message: "simulated stderr failure",
            }),
        ];

        monitor_process(
            child.clone(),
            streams,
            MonitorConfig {
                job: Job::Prepare,
                direct: false,
                refused,
                runtime: None,
                tx,
                reaper,
                reader_drain_grace: Duration::from_millis(100),
                kill_reap_grace: Duration::from_secs(2),
            },
        );

        let exit = loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Msg::Exit(Job::Prepare, res)) => break res,
                Ok(_) => continue,
                Err(e) => panic!("timed out waiting for Msg::Exit: {e}"),
            }
        };

        let err = exit.expect_err("reader error must fail the run");
        assert!(
            err.contains("simulated stderr failure"),
            "unexpected error: {err}"
        );

        let status = child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
            .expect("try_wait after kill");
        assert!(status.is_some(), "child must be killed and reaped");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reader_failure_after_leader_exit_kills_descendant() {
        use std::os::unix::process::CommandExt;

        let mut leader = Command::new("sh")
            .args(["-c", "sleep 30 >/dev/null & echo $!"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pid = String::new();
        leader
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut pid)
            .unwrap();
        let pid: u32 = pid.trim().parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !exited(&leader).unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let running = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|stat| !stat.contains(") Z "))
        };
        assert!(running());
        let (tx, rx) = mpsc::channel();
        monitor_process(
            Arc::new(Mutex::new(leader)),
            vec![Box::new(FailingStream {
                message: "late failure",
            })],
            MonitorConfig::new(
                Job::Prepare,
                false,
                Arc::new(AtomicBool::new(false)),
                None,
                tx,
            ),
        );
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Msg::Exit(Job::Prepare, Err(_)))
        ));
        while running() {
            assert!(Instant::now() < deadline, "descendant {pid} survived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    struct BlockingStream {
        release: mpsc::Receiver<()>,
    }

    impl Read for BlockingStream {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            let _ = self.release.recv();
            Ok(0)
        }
    }

    #[test]
    fn blocked_reader_does_not_block_child_reaping() {
        let child = Arc::new(Mutex::new(spawn_helper_child("exit")));
        let reaper = Arc::new(Reaper::new());
        let refused = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let streams: Vec<Box<dyn Read + Send>> = vec![Box::new(BlockingStream {
            release: release_rx,
        })];

        monitor_process(
            child.clone(),
            streams,
            MonitorConfig {
                job: Job::Prepare,
                direct: false,
                refused,
                runtime: None,
                tx,
                reaper,
                reader_drain_grace: Duration::from_millis(80),
                kill_reap_grace: Duration::from_secs(1),
            },
        );

        let exit = loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Msg::Exit(Job::Prepare, res)) => break res,
                Ok(_) => continue,
                Err(e) => panic!("blocked reader prevented Msg::Exit: {e}"),
            }
        };
        assert_eq!(exit, Ok(()));

        let status = child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
            .expect("try_wait");
        assert!(
            status.is_some(),
            "child must be reaped even while reader is blocked"
        );

        // Release the blocked reader thread cleanly.
        let _ = release_tx.send(());
    }

    struct EarlyThenLateStream {
        release: mpsc::Receiver<()>,
        stage: u8,
    }

    impl Read for EarlyThenLateStream {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let data: &[u8] = match self.stage {
                0 => b"early\n",
                1 => {
                    let _ = self.release.recv();
                    b"late\n"
                }
                _ => return Ok(0),
            };
            self.stage += 1;
            let n = out.len().min(data.len());
            out[..n].copy_from_slice(&data[..n]);
            Ok(n)
        }
    }

    #[test]
    fn line_read_after_exit_is_not_forwarded() {
        let child = Arc::new(Mutex::new(spawn_helper_child("exit")));
        let (tx, rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        monitor_process(
            child,
            vec![Box::new(EarlyThenLateStream {
                release: release_rx,
                stage: 0,
            })],
            MonitorConfig {
                job: Job::Prepare,
                direct: false,
                refused: Arc::new(AtomicBool::new(false)),
                runtime: None,
                tx,
                reaper: Arc::new(Reaper::new()),
                // Long enough that the reader certainly forwards `early` before the
                // drain deadline publishes the exit.
                reader_drain_grace: Duration::from_secs(2),
                kill_reap_grace: Duration::from_secs(1),
            },
        );

        let mut saw_early = false;
        loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Msg::Line(Job::Prepare, line)) => saw_early |= line == "early",
                Ok(Msg::Exit(Job::Prepare, res)) => {
                    assert_eq!(res, Ok(()));
                    break;
                }
                Ok(_) => {}
                Err(e) => panic!("timed out waiting for Msg::Exit: {e}"),
            }
        }
        assert!(saw_early, "lines before the exit must still be forwarded");

        // The reader now produces its late line after `Exit` was published.
        let _ = release_tx.send(());
        if rx.recv_timeout(Duration::from_millis(500)).is_ok() {
            panic!("message forwarded after Msg::Exit");
        }
    }

    #[test]
    fn dead_reaper_returns_child_and_restarts_cleanly_on_handoff() {
        let (dead_tx, dead_rx) = mpsc::channel();
        drop(dead_rx);
        let reaper = Reaper::with_sender(dead_tx);
        assert!(reaper.has_sender());

        let child = Arc::new(Mutex::new(spawn_helper_child("exit")));

        // Sending to a dead reaper returns ownership of the child and clears the dead sender.
        let returned = reaper
            .try_send(child.clone())
            .expect_err("dead reaper must return the child");
        assert!(Arc::ptr_eq(&returned, &child));
        assert!(!reaper.has_sender(), "dead sender must be dropped");

        // Handoff starts a fresh working reaper that actually reaps the child in the background.
        assert!(reaper.handoff(returned));
        assert!(reaper.has_sender(), "working reaper sender must be stored");

        let deadline = Instant::now() + Duration::from_secs(5);
        while reaper.reaped_count() == 0 {
            assert!(
                Instant::now() < deadline,
                "restarted reaper did not reap the child"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        // Also verify direct handoff when a stored sender is already dead.
        let (dead_tx2, dead_rx2) = mpsc::channel();
        drop(dead_rx2);
        let reaper2 = Reaper::with_sender(dead_tx2);
        let child2 = Arc::new(Mutex::new(spawn_helper_child("exit")));
        assert!(reaper2.handoff(child2));
        let deadline = Instant::now() + Duration::from_secs(5);
        while reaper2.reaped_count() == 0 {
            assert!(
                Instant::now() < deadline,
                "direct handoff did not restart dead reaper"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
