//! GUI process-group control and startup lifetime registration.
use crate::backend::{self, Msg, Running, Told};
use std::io::Write;
use std::sync::mpsc::Sender;

impl Running {
    pub fn send(&mut self, line: &str) {
        if let Some(stdin) = &mut self.stdin {
            let _ = writeln!(stdin, "{line}");
            let _ = stdin.flush();
        }
    }
    /// The process id, which names the game in `Msg::BehindExit`.
    pub fn id(&self) -> u32 {
        self.child.lock().unwrap_or_else(|e| e.into_inner()).id()
    }
    /// How it exited, once it has.
    pub fn exit_code(&self) -> Option<i32> {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        child.try_wait().ok()??.code()
    }
    /// Another game takes the window: from now on this one's lines are dropped and its end is a
    /// `Msg::BehindExit`. Those already sent end with the `Msg::BehindLinesEnd` this puts on its
    /// channel. False when its `Msg::Exit` was already sent.
    pub fn go_behind(&self, tx: &Sender<Msg>) -> bool {
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        let runs = *told != Told::Ended;
        if runs {
            *told = Told::Behind;
            // Under the lock its lines and its end are sent under, so between them.
            let _ = tx.send(Msg::BehindLinesEnd);
        }
        runs
    }
    pub fn kill(&self) {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(unix)]
        {
            // GUI children own their group. Never signal a cached, already-reaped PID.
            if matches!(child.try_wait(), Ok(None)) {
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            }
        }
        #[cfg(not(unix))]
        let _ = child.kill();
    }
}

pub fn startup_cleanup() {
    if let Err(error) = super::publish_existing() {
        eprintln!("{}", crate::native_mods::cache_error(error));
    }
    backend::cleanup_launcher_updates();
}
