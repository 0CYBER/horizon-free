use super::*;
use std::fs::File;

#[cfg(not(target_os = "android"))]
#[test]
fn cancel_while_waiting_for_another_import() {
    // Preflight resets the flag checked by the incomplete-files test.
    let _guard = super::super::MOJANG_OFFERED_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let version = tempfile::tempdir().unwrap();
    let local = version.path().join(".local");
    std::fs::create_dir(&local).unwrap();
    File::create(version.path().join(super::super::COMPLETE)).unwrap();
    let first = File::create(local.join(horizon_platform::prepare::LOCK)).unwrap();
    first.lock().unwrap();

    let (tx, rx) = mpsc::channel();
    let job = Preparation::start(
        version.path().to_str().unwrap().into(),
        version.path().to_owned(),
        MinecraftFrom::Install,
        tx,
    );
    let timeout = Duration::from_secs(10);
    assert!(matches!(
        rx.recv_timeout(timeout),
        Ok(Msg::Line(Job::Prepare, _))
    ));
    job.cancel();
    let exit = rx.recv_timeout(timeout);
    drop(first);
    let Ok(Msg::Exit(Job::Prepare, Err(error))) = exit else {
        panic!("Cancel did not end the wait while the first import held the lock");
    };
    assert_eq!(String::from(error), cancelled());
}

fn actor(dir: &Path, role: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--include-ignored",
        "--exact",
        "backend::prepare_job::tests::preparer_tree",
        "--nocapture",
    ])
    .current_dir(dir)
    .env("HORIZON_PREPARE_TEST_ROLE", role);
    cmd
}

/// Isolate the CLI's signal handlers and the Java Edition download flag
/// from the rest of the test suite.
#[test]
#[ignore = "daily"]
fn preparer_tree() {
    let Ok(role) = std::env::var("HORIZON_PREPARE_TEST_ROLE") else {
        let dir = tempfile::tempdir().unwrap();
        let result = actor(dir.path(), "owner").output().unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        // Libtest also exits successfully when the filter selects no test.
        assert!(dir.path().join("owner-finished").is_file());
        return;
    };
    if role == "owner" {
        #[cfg(unix)]
        check_interrupts();
        for case in ["cancel", "quit", "drop", "early-exit"] {
            // Starting Prepare must not reset an existing Java cancellation;
            // stopping it must not cancel an active Java download either.
            let java_cancelled = case == "early-exit";
            crate::mojang::CANCEL.store(java_cancelled, Ordering::Relaxed);
            check_stop(case);
            assert_eq!(
                crate::mojang::CANCEL.load(Ordering::Relaxed),
                java_cancelled
            );
        }
        File::create("owner-finished").unwrap();
        return;
    }

    if role == "sounds-err" {
        println!("copying sounds");
        eprintln!("error: missing asset index");
        eprintln!("caused by: permission denied");
        std::process::exit(1);
    }

    #[cfg(unix)]
    // SAFETY: this test process has no other signal users, and must survive TERM.
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
    }
    let lock = File::create(if role == "helper" {
        "helper.lock"
    } else {
        "prepare.lock"
    })
    .unwrap();
    lock.lock().unwrap();
    if role == "helper" {
        println!("locked");
    } else {
        // The helper inherits stderr and keeps it open beyond the leader's exit.
        let mut helper = actor(Path::new("."), "helper")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        assert!(BufReader::new(helper.stdout.take().unwrap())
            .lines()
            .any(|line| line.unwrap().ends_with("locked")));
        println!("ready");
        if role == "early-exit" {
            std::process::exit(37);
        }
        let _ = helper.wait();
    }
    // A broken stop fails the test without leaving a permanent orphan behind.
    std::thread::sleep(Duration::from_secs(10));
}

#[cfg(unix)]
fn check_interrupts() {
    let forward = crate::process::supervisor::Forward::install().unwrap();
    assert_eq!(forward.pending(), None);
    // SAFETY: this isolated owner installed the CLI handler. Deliver INT
    // synchronously between the last poll and the handoff to the caller.
    assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
    assert_eq!(forward.finish(), Some(libc::SIGINT));

    // A real interrupt during a child must reach the CLI and prevent the
    // next probe from starting, even when the child ignores termination.
    let stop = Stop::Terminal(Cell::new(None), AtomicBool::new(false));
    let cmd = actor(Path::new("."), "interrupt");
    let mut interrupt = |_: bool, line: String| {
        if line.ends_with("ready") {
            // SAFETY: execute has installed Forward in this isolated owner.
            assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
        }
    };
    assert_eq!(
        execute(cmd, Some(&mut interrupt), &stop).unwrap_err(),
        cancelled()
    );
    assert_eq!(stop.interrupt_code(), Some(130));
    assert_eq!(
        execute(Command::new("not-a-probe"), None, &stop).unwrap_err(),
        cancelled()
    );
}

fn check_stop(case: &'static str) {
    let root = tempfile::tempdir().unwrap();
    let cmd = actor(root.path(), case);
    let (tx, rx) = mpsc::channel();
    let job = Preparation::spawn("v-test".into(), tx, move |_, log, stop| {
        execute(cmd, Some(&mut |_, line| log(line)), stop)
    });
    let ready = Instant::now() + Duration::from_secs(5);
    loop {
        match rx
            .recv_timeout(ready.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Msg::Line(_, line) if line.ends_with("ready") => break,
            Msg::Line(_, _) => {}
            _ => panic!("{case}: preparer exited before taking its locks"),
        }
    }
    let locks = ["prepare.lock", "helper.lock"].map(|file| {
        File::options()
            .write(true)
            .open(root.path().join(file))
            .unwrap()
    });
    if case != "early-exit" {
        for file in &locks {
            assert!(matches!(
                file.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
        }
    }
    let started = Instant::now();
    match case {
        "cancel" => job.cancel(),
        "quit" => stop_on_quit(),
        "drop" => drop(job),
        "early-exit" => {}
        _ => unreachable!(),
    }
    let deadline = started + Duration::from_secs(3);
    let error = loop {
        match rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Msg::Line(_, _) => {}
            Msg::Exit(Job::Prepare, result) => break String::from(result.unwrap_err()),
            _ => unreachable!(),
        }
    };
    assert!(Instant::now() < deadline, "{case}: slow shutdown");
    if case == "early-exit" {
        assert!(error.contains("37"), "{error}");
    } else {
        assert_eq!(error, cancelled());
    }
    for file in &locks {
        file.try_lock()
            .unwrap_or_else(|e| panic!("{case}: still locked: {e}"));
    }
}

#[test]
fn panicking_output_kills_child_tree() {
    let root = tempfile::tempdir().unwrap();
    let cmd = actor(root.path(), "panic");
    let flag = AtomicBool::new(false);
    let stop = Stop::Window(&flag);
    let locks_cell = Mutex::new(None);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut output = |_: bool, line: String| {
            if line.ends_with("ready") {
                let locks = ["prepare.lock", "helper.lock"].map(|file| {
                    File::options()
                        .write(true)
                        .open(root.path().join(file))
                        .unwrap()
                });
                for file in &locks {
                    assert!(matches!(
                        file.try_lock(),
                        Err(std::fs::TryLockError::WouldBlock)
                    ));
                }
                *locks_cell.lock().unwrap() = Some(locks);
                panic!("simulated broken pipe");
            }
        };
        let _ = execute(cmd, Some(&mut output), &stop);
    }));
    assert!(result.is_err(), "expected output closure panic to unwind");
    let locks = locks_cell
        .into_inner()
        .unwrap()
        .expect("child reached ready before panic");
    let deadline = Instant::now() + Duration::from_secs(2);
    for file in &locks {
        while matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
            assert!(
                Instant::now() < deadline,
                "child or helper stayed alive after output closure panicked"
            );
            std::thread::sleep(POLL);
        }
    }
}

#[test]
fn sounds_failure_preserves_all_stderr_lines() {
    let root = tempfile::tempdir().unwrap();
    let flag = AtomicBool::new(false);
    let stop = Stop::Window(&flag);
    let logged = Mutex::new(Vec::new());
    let err = super::super::run_sounds(
        actor(root.path(), "sounds-err"),
        &|line| logged.lock().unwrap().push(line),
        &stop,
    )
    .unwrap_err();
    assert_eq!(err, "missing asset index\ncaused by: permission denied");
    assert!(logged
        .into_inner()
        .unwrap()
        .iter()
        .any(|line| line.ends_with("copying sounds")));
}
