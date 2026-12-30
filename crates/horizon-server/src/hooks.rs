//! `[launch] before` and `after` (docs/hosting.md): the owner's shell commands around the game, run in
//! the server folder with their output in the server's log.

use crate::{
    api::Shared,
    supervisor::{note, output_lines},
};
use horizon_server_launch::launch::Launch;
use std::{
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq)]
pub enum Ended {
    Done,
    Failed(String),
    /// `stop` said to give up on it: it was ended with what it started.
    Stopped,
}

/// How long the last lines of a command that ended may take to arrive. Something it left in the
/// background can keep its output open for good.
const LAST_LINES: Duration = Duration::from_millis(500);

/// Runs `line` to its end, its output in the log under `name`. `stop` is asked while it runs.
pub fn run(
    shared: &Arc<Shared>,
    dir: &Path,
    name: &'static str,
    line: &str,
    launch: &Launch,
    vars: &[(&str, &str)],
    mut stop: impl FnMut() -> bool,
) -> Ended {
    let env = match launch.variables() {
        Ok(env) => env,
        Err(e) => return Ended::Failed(e),
    };
    let dir = match std::path::absolute(dir) {
        Ok(dir) => dir,
        Err(e) => return Ended::Failed(format!("{}: {e}", dir.display())),
    };
    let mut command = shell(line);
    command
        .current_dir(&dir)
        .envs(env)
        .env("HORIZON_SERVER_DIR", &dir)
        .envs(vars.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return Ended::Failed(format!("it can't start: {e}")),
    };
    // Dropped by each reader at the end of its stream.
    let (open, closed) = mpsc::channel::<()>();
    let streams: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|s| Box::new(s) as _),
        child.stderr.take().map(|s| Box::new(s) as _),
    ];
    for stream in streams.into_iter().flatten() {
        let (shared, open) = (shared.clone(), open.clone());
        thread::spawn(move || {
            for text in output_lines(stream) {
                note(&shared, "INFO", &format!("[{name}] {text}"));
            }
            drop(open);
        });
    }
    drop(open);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Ended::Failed(e.to_string()),
        }
        if stop() {
            let _ = kill_tree(&mut child);
            let _ = child.wait();
            return Ended::Stopped;
        }
        thread::sleep(Duration::from_millis(50));
    };
    let until = Instant::now() + LAST_LINES;
    let _ = closed.recv_timeout(until.saturating_duration_since(Instant::now()));
    if status.success() {
        Ended::Done
    } else {
        Ended::Failed(status.to_string())
    }
}

/// The owner's line as the system's shell reads it, in a process group of its own: Ctrl-C in the
/// terminal reaches the supervisor alone, and [`kill_tree`] ends all of it.
fn shell(line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        let mut command = Command::new("cmd.exe");
        command
            .raw_arg(format!("/D /S /C \"{line}\""))
            .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(line);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        command
    }
}

/// Ends a process that leads its own group with everything it started.
pub fn kill_tree(child: &mut Child) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: no memory is involved, and the child isn't reaped yet, so its id is still its own.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    let _ = crate::process::command("taskkill")
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    child.kill()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(launch: &Launch, line: &str, stop: impl FnMut() -> bool) -> Ended {
        let dir = std::env::temp_dir();
        let shared = Shared::with_install(&dir, None);
        run(&shared, &dir, "before", line, launch, &[], stop)
    }

    #[test]
    #[ignore = "daily"]
    fn a_command_gets_the_variables_and_its_exit_decides() {
        let launch = Launch {
            env: "CODE=3".into(),
            ..Launch::default()
        };
        let line = if cfg!(windows) {
            "exit /b %CODE%"
        } else {
            "exit $CODE"
        };
        assert!(matches!(hook(&launch, line, || false), Ended::Failed(why) if why.contains('3')));
        assert_eq!(hook(&launch, "echo ready", || false), Ended::Done);
    }

    #[test]
    #[ignore = "daily"]
    fn a_stop_ends_a_command_that_hangs() {
        let line = if cfg!(windows) {
            "ping -n 60 127.0.0.1"
        } else {
            "sleep 60; true"
        };
        let started = Instant::now();
        assert_eq!(hook(&Launch::default(), line, || true), Ended::Stopped);
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
