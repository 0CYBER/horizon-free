//! A game's process started in steps, so that a start's own thread does the slow part and the
//! window only takes the result (#17333). [`stage`] sets up the run folder: the folder leases
//! and, on Windows, the copy of the version under `run/<hash>/game`, which took seconds under a
//! virus scanner while the window could not draw. [`RunFolder::spawn`] creates the process.
//! [`hand_over`] gives it to the window, then reads its output and reports its end, so the
//! game's lines and its `Msg::Exit` always come after the window holds it.
use super::{play_log, prepare_command, process_output, Job, Msg, Running, RuntimeGuard};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

/// A command whose run folder is set up, with what holds that folder, but no process yet.
/// Dropping it lets the folder go.
pub struct RunFolder {
    job: Job,
    cmd: Command,
    runtime: RuntimeGuard,
}

/// A started game whose output nobody reads yet: give it to [`hand_over`].
pub struct Started {
    launched: Launched,
    child: Arc<Mutex<Child>>,
    streams: Vec<Box<dyn Read + Send>>,
    monitor: process_output::MonitorConfig,
}

/// A started game as the window keeps it.
pub struct Launched {
    pub running: Running,
    /// Where the game runs (its current folder).
    pub home: Option<PathBuf>,
    /// When its process was asked for, for `launcher.play.spawn_to_frame_ms`.
    pub spawned: Instant,
}

/// Sets up `cmd`'s run folder without starting it.
pub fn stage(job: Job, cmd: Command) -> Result<RunFolder, String> {
    let (cmd, runtime) = prepare_command(cmd)?;
    Ok(RunFolder { job, cmd, runtime })
}

impl RunFolder {
    /// Creates the process, and gives it up if `stop` is set before the game has answered. Its
    /// output waits in its pipes until [`hand_over`].
    pub fn spawn(self, tx: &Sender<Msg>, stop: Option<&AtomicBool>) -> Result<Started, String> {
        let RunFolder {
            job,
            mut cmd,
            mut runtime,
        } = self;
        if let Some(warning) = runtime.warning.take() {
            let _ = tx.send(Msg::Line(job, warning));
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        crate::process::hide_console(&mut cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let direct = job == Job::Client && crate::refusals::runs_horizon_directly(&cmd);
        let home = cmd.get_current_dir().map(|d| d.to_path_buf());
        let spawned = Instant::now();
        let (mut child, capture_dir) = play_log::spawn(&mut cmd, stop)?;
        let stdin = child.stdin.take();
        let out = child
            .stdout
            .take()
            .map(|o| Box::new(o) as Box<dyn Read + Send>);
        let err = child
            .stderr
            .take()
            .map(|o| Box::new(o) as Box<dyn Read + Send>);
        let streams: Vec<Box<dyn Read + Send>> = [out, err].into_iter().flatten().collect();
        let child = Arc::new(Mutex::new(child));
        let mut monitor =
            process_output::MonitorConfig::new(job, direct, Some(runtime), tx.clone());
        monitor.capture_dir = capture_dir;
        Ok(Started {
            launched: Launched {
                running: Running {
                    child: child.clone(),
                    stdin,
                    told: monitor.told.clone(),
                },
                home,
                spawned,
            },
            child,
            streams,
            monitor,
        })
    }
}

/// Starts a prepared game from its start's thread: its run folder first, then, unless `stop`
/// was set meanwhile (the Stop button, or the window closing), its process. Stopped, no process
/// is created and the run folder is let go. Once it has read `stop` unset it has started: a
/// press of the Stop button is kept for the window, which stops the game when it takes it
/// ([`stop_unless_started`], [`take_late_stop`]).
pub fn start_game(
    cmd: Command,
    stop: &Arc<AtomicBool>,
    tx: &Sender<Msg>,
) -> Result<Started, String> {
    let folder = stage(Job::Client, cmd)?;
    let mut started = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let folder = crate::launch::unless_stopped(Ok(folder), Some(stop))?;
    started.retain(|s| s.stop.strong_count() > 0);
    started.push(Commit {
        stop: Arc::downgrade(stop),
        late_stop: false,
    });
    folder.spawn(tx, Some(stop))
}

/// A start that has read its Stop unset and gone on to create its process.
struct Commit {
    stop: Weak<AtomicBool>,
    /// The Stop button was pressed after that: the window stops the game once it takes it.
    late_stop: bool,
}

/// The Stops of the starts that have read theirs and gone on to create their process. Held
/// while a start reads its Stop and creates its process ([`start_game`]), and while the Stop
/// button sets a Stop ([`stop_unless_started`]): that one lands either before the check (no
/// game) or once the process exists, never while it is being created.
static SPAWNING: Mutex<Vec<Commit>> = Mutex::new(Vec::new());

/// Sets a start's `stop`, for the window closing, and waits until no start is creating its
/// process: it must not exit halfway through a spawn. A game that has not answered yet is given
/// up, so this never waits for macOS to check a new one. A start that has started keeps its
/// game, as a running game does when the launcher closes.
pub fn stop_start(stop: &AtomicBool) {
    stop.store(true, Ordering::Relaxed);
    drop(SPAWNING.lock().unwrap_or_else(|e| e.into_inner()));
}

/// The Stop button during a start: sets `stop` unless the start has already started (read it
/// unset and gone on to create its process). Started, the press is kept instead, for the
/// window to stop the game as soon as it takes it ([`take_late_stop`]): a press is never taken
/// and then ignored. True when `stop` was set.
pub fn stop_unless_started(stop: &Arc<AtomicBool>) -> bool {
    let mut started = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(commit) = commit_of(&mut started, stop) {
        commit.late_stop = true;
        return false;
    }
    stop.store(true, Ordering::Relaxed);
    true
}

/// Whether the Stop button was pressed after the start with `stop` went on to create its
/// process: the window, taking the game, stops it. Told once.
pub fn take_late_stop(stop: &Arc<AtomicBool>) -> bool {
    let mut started = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    commit_of(&mut started, stop).is_some_and(|c| std::mem::take(&mut c.late_stop))
}

/// Whether the start with `stop` has read it unset and gone on to create its process: its Stop
/// button has nothing left to stop.
pub fn has_started(stop: &Arc<AtomicBool>) -> bool {
    commit_of(
        &mut SPAWNING.lock().unwrap_or_else(|e| e.into_inner()),
        stop,
    )
    .is_some()
}

fn commit_of<'a>(started: &'a mut [Commit], stop: &Arc<AtomicBool>) -> Option<&'a mut Commit> {
    (started.iter_mut()).find(|c| c.stop.upgrade().is_some_and(|s| Arc::ptr_eq(&s, stop)))
}

/// Hands a started game (or why it didn't start) to the window with `send`, then reads its
/// output: the window holds the game before any of its lines or its end arrive.
pub fn hand_over<T>(
    started: Result<Started, String>,
    send: impl FnOnce(Result<Launched, String>) -> T,
) -> T {
    match started {
        Ok(Started {
            launched,
            child,
            streams,
            monitor,
        }) => {
            let sent = send(Ok(launched));
            process_output::monitor_process(child, streams, monitor);
            sent
        }
        Err(e) => send(Err(e)),
    }
}

/// [`stage`], [`RunFolder::spawn`] and [`hand_over`] at once, for starts that don't come from a
/// start's thread of their own.
pub fn spawn(job: Job, cmd: Command, tx: Sender<Msg>) -> Result<Running, String> {
    hand_over(stage(job, cmd)?.spawn(&tx, None), |launched| {
        launched.map(|l| l.running)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    /// A short command that prints `line` and exits, in `dir`.
    fn says(line: &str, dir: &std::path::Path) -> Command {
        let mut cmd = if cfg!(windows) {
            let mut cmd = Command::new("cmd");
            cmd.args(["/C", &format!("echo {line}")]);
            cmd
        } else {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", &format!("echo {line}")]);
            cmd
        };
        cmd.current_dir(dir);
        cmd
    }

    /// The messages until the client's end.
    fn until_exit(rx: &Receiver<Msg>) -> Vec<Msg> {
        let mut seen = Vec::new();
        loop {
            let msg = rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the game ended");
            let exit = matches!(msg, Msg::Exit(Job::Client, _));
            seen.push(msg);
            if exit {
                return seen;
            }
        }
    }

    /// Two games at once: the one put behind prints nothing more in the window, what it had
    /// printed is told apart, and its end names it, while the one in front ends as a lone game does.
    #[cfg(unix)]
    #[test]
    fn a_game_behind_ends_under_its_own_name_and_in_silence() {
        let dir = std::env::temp_dir();
        let (tx, rx) = channel();
        let waits = |line: &str| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", &format!("read go; echo {line}")]);
            cmd.current_dir(&dir);
            spawn(Job::Client, cmd, tx.clone()).unwrap()
        };
        let (mut first, mut second) = (waits("first"), waits("second"));
        // A line the window has not read yet when the other game starts.
        let _ = tx.send(Msg::Line(Job::Client, "early".to_owned()));
        assert!(first.go_behind(&tx));
        first.send("go");
        assert!(matches!(rx.recv(), Ok(Msg::Line(Job::Client, line)) if line == "early"));
        assert!(matches!(rx.recv(), Ok(Msg::BehindLinesEnd)));
        match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
            Msg::BehindExit(game, Ok(())) => assert_eq!(game, first.id()),
            _ => panic!("nothing more of the game behind but its end"),
        }
        second.send("go");
        let seen = until_exit(&rx);
        assert!(matches!(&seen[0], Msg::Line(Job::Client, line) if line == "second"));
        assert!(!second.go_behind(&tx), "its end was already told");
    }

    /// Closing the window while a start creates its process sets the Stop at once, then waits
    /// for the start to be done with the process.
    #[test]
    fn closing_waits_for_a_spawn_under_way() {
        let stop = Arc::new(AtomicBool::new(false));
        let spawning = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
        let closing = std::thread::spawn({
            let stop = stop.clone();
            move || stop_start(&stop)
        });
        while !stop.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(200));
        assert!(!closing.is_finished(), "the spawn under way finishes first");
        drop(spawning);
        closing.join().unwrap();
    }

    /// The Stop button stops a start until its thread goes on to create the game's process; a
    /// press after that, before the window takes the game, is kept for the window to stop it,
    /// rather than being taken and then ignored.
    #[test]
    fn the_stop_button_stops_a_start_or_the_game_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        let waiting = Arc::new(AtomicBool::new(false));
        assert!(!has_started(&waiting));
        assert!(stop_unless_started(&waiting));
        assert!(start_game(says("stopped", dir.path()), &waiting, &tx).is_err());

        let stop = Arc::new(AtomicBool::new(false));
        let started = start_game(says("started", dir.path()), &stop, &tx);
        assert!(has_started(&stop));
        assert!(!take_late_stop(&stop), "no press yet");
        // A press between the process being created and the window taking it.
        assert!(!stop_unless_started(&stop));
        assert!(
            !stop.load(Ordering::Relaxed),
            "the started thread is not told"
        );
        assert!(
            take_late_stop(&stop),
            "the window is, to stop the game it takes"
        );
        assert!(!take_late_stop(&stop), "once");
        hand_over(started, |launched| {
            let _ = tx.send(Msg::JarClient {
                run: None,
                started: Box::new(launched),
                found: Box::default(),
            });
        });
        assert!(
            matches!(&until_exit(&rx)[0], Msg::JarClient { started, .. } if started.is_ok()),
            "the game started"
        );
    }

    #[test]
    fn the_window_holds_the_game_before_its_lines_and_its_end_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let started = start_game(says("hello", dir.path()), &stop, &tx);
        hand_over(started, |launched| {
            // The game has long printed its line and exited by the time the window takes it.
            std::thread::sleep(Duration::from_millis(300));
            let _ = tx.send(Msg::JarClient {
                run: None,
                started: Box::new(launched),
                found: Box::default(),
            });
        });
        let seen = until_exit(&rx);
        assert!(
            matches!(&seen[0], Msg::JarClient { started, .. } if started.is_ok()),
            "the started game comes first"
        );
        let hello = seen
            .iter()
            .position(|m| matches!(m, Msg::Line(Job::Client, l) if l.trim() == "hello"));
        assert!(hello.is_some_and(|i| i > 0), "its line comes after it");
        assert!(matches!(seen.last(), Some(Msg::Exit(Job::Client, Ok(())))));
    }

    #[test]
    fn a_start_stopped_while_its_run_folder_is_set_up_starts_no_game() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        // Set before the run folder is done, as a Cancel pressed meanwhile is.
        let stop = Arc::new(AtomicBool::new(true));
        let refused = match start_game(says("started", dir.path()), &stop, &tx) {
            Ok(_) => panic!("a stopped start created its process"),
            Err(why) => why,
        };
        let stopped = crate::launch::unless_stopped(Ok(()), Some(&AtomicBool::new(true)));
        assert_eq!(Err(refused), stopped);
        drop(tx);
        assert!(
            rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "no game, so no line and no end"
        );
    }

    /// On Windows the run folder is a copy of the version, made by `stage`: a stop after it
    /// still creates no process, and lets the folder go for the next Play.
    #[cfg(windows)]
    #[test]
    fn a_stopped_start_lets_its_windows_run_folder_go() {
        use std::fs;
        use std::path::Path;
        // The child gets a launcher home of its own, as `windows_runtime`'s tests do.
        const ACTOR: &str = "HORIZON_GAME_START_TEST_ACTOR";
        if std::env::var_os(ACTOR).is_none() {
            let launcher_home = tempfile::tempdir().unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "backend::game_start::tests::a_stopped_start_lets_its_windows_run_folder_go",
                    "--nocapture",
                ])
                .env(ACTOR, "1")
                .env("HORIZON_LAUNCHER_HOME", launcher_home.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                stdout.contains("test result: ok. 1 passed;"),
                "exact-name child did not run one test:\n{stdout}\n{stderr}"
            );
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let source = crate::backend::version_dir(&format!("start-slot-{}", std::process::id()));
        let resources = source.join(".local/horizon-client/26.3");
        fs::create_dir_all(&resources).unwrap();
        fs::copy(
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe"),
            source.join(crate::backend::CLIENT),
        )
        .unwrap();
        fs::create_dir_all(source.join("native-data")).unwrap();
        fs::write(source.join("native-data/table"), b"data").unwrap();
        fs::write(source.join(".installed"), b"").unwrap();
        let game = || {
            let mut game = Command::new(source.join(crate::backend::CLIENT));
            game.current_dir(home.path())
                .env("HORIZON_HOME", home.path())
                .args(["/C", "exit 0"])
                .arg("--resources")
                .arg(&resources);
            crate::run_leases::mark(&mut game, &source);
            crate::launch::wrap(game, &crate::launch::Launch::default()).unwrap()
        };
        let (tx, rx) = channel();

        assert!(start_game(game(), &Arc::new(AtomicBool::new(true)), &tx).is_err());
        let slot_game = fs::read_dir(crate::backend::data_dir().join("run"))
            .unwrap()
            .next()
            .expect("the run folder was set up before the stop was read")
            .unwrap()
            .path()
            .join("game");
        assert_eq!(
            fs::read(slot_game.join("native-data/table")).unwrap(),
            b"data"
        );

        // The slot's lock went with the stopped start: the next Play sets it up and starts.
        let started = start_game(game(), &Arc::new(AtomicBool::new(false)), &tx);
        hand_over(started, |launched| assert!(launched.is_ok()));
        assert!(matches!(
            until_exit(&rx).last(),
            Some(Msg::Exit(Job::Client, Ok(())))
        ));
    }
}
