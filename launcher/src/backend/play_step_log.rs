//! Timed diagnostic log lines for Play steps on stderr (#12179).
//!
//! Each step emits a start line (`Horizon: Play: <step>…`) and either a timed completion line
//! (`Horizon: Play: <step>: done in <duration>`) or a timed category-only failure line
//! (`Horizon: Play: <step>: failed after <duration>: <category>`). Failure categories are fixed
//! static labels so paths, usernames, and tokens cannot leak into launcher logs.

use std::io;
use std::time::{Duration, Instant};

/// Category-only failure reason for a timed Play step.
///
/// Carrying a fixed static label instead of a raw error string guarantees that filesystem paths,
/// account names, and authentication tokens cannot reach launcher logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayStepFailure {
    Io,
    PermissionDenied,
    NotFound,
    Keyring,
    Account,
    Busy,
    UnsupportedFilesystem,
    UnsafePath,
    Unavailable,
    Failed,
}

impl PlayStepFailure {
    /// Short, non-sensitive category name written to the launcher log.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::PermissionDenied => "permission denied",
            Self::NotFound => "not found",
            Self::Keyring => "keyring",
            Self::Account => "account",
            Self::Busy => "busy",
            Self::UnsupportedFilesystem => "unsupported filesystem",
            Self::UnsafePath => "unsafe path",
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
        }
    }

    pub fn from_io_kind(kind: io::ErrorKind) -> Self {
        match kind {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            _ => Self::Io,
        }
    }

    pub fn from_io(err: &io::Error) -> Self {
        Self::from_io_kind(err.kind())
    }

    pub(crate) fn from_cache_error(err: &crate::native_cache::Error) -> Self {
        match err {
            crate::native_cache::Error::Busy => Self::Busy,
            crate::native_cache::Error::UnsupportedFilesystem(_) => Self::UnsupportedFilesystem,
            crate::native_cache::Error::Unsafe(_) => Self::UnsafePath,
            crate::native_cache::Error::Io(io) => Self::from_io(io),
            crate::native_cache::Error::UnprovenExclusion
            | crate::native_cache::Error::IncompleteUnit
            | crate::native_cache::Error::Dependent(_)
            | crate::native_cache::Error::InstanceVersion(_) => Self::Unavailable,
        }
    }
}

/// Formats an elapsed duration compactly for launcher logs (`42ms` under 1 s, `1.25s` at or above 1 s).
pub fn format_play_duration(elapsed: Duration) -> String {
    if elapsed < Duration::from_secs(1) {
        format!("{}ms", elapsed.as_millis())
    } else {
        format!("{:.2}s", elapsed.as_secs_f64())
    }
}

fn format_started(step: &str) -> String {
    format!("Horizon: Play: {step}…")
}

fn format_done(step: &str, elapsed: Duration, detail: Option<&str>) -> String {
    let took = format_play_duration(elapsed);
    match detail {
        Some(detail) => format!("Horizon: Play: {step}: done in {took}: {detail}"),
        None => format!("Horizon: Play: {step}: done in {took}"),
    }
}

fn format_failed(step: &str, elapsed: Duration, category: PlayStepFailure) -> String {
    let took = format_play_duration(elapsed);
    format!(
        "Horizon: Play: {step}: failed after {took}: {}",
        category.as_str()
    )
}

fn write_stderr(line: String) {
    crate::launcher_log::timed_play(&line);
    eprintln!("{line}");
}

/// Says on stderr which step Play is at, one line each: a terminal run shows where it stops when
/// it never gets to the game (#12179).
pub fn play_step(step: &str) {
    // Untimed progress can include third-party project names. Keep these on stderr only.
    eprintln!("{}", format_started(step));
}

/// Times a single Play step and emits its start and timed completion or failure line.
pub struct PlayStepTimer<F: FnMut(String) = fn(String)> {
    step: String,
    started: Instant,
    emit: F,
}

impl PlayStepTimer<fn(String)> {
    /// Logs the start of `step` to stderr and begins timing it.
    pub fn start(step: impl Into<String>) -> Self {
        Self::start_with(step, write_stderr)
    }
}

impl<F: FnMut(String)> PlayStepTimer<F> {
    /// Logs the start of `step` to `emit` and begins timing it.
    pub fn start_with(step: impl Into<String>, mut emit: F) -> Self {
        let step = step.into();
        emit(format_started(&step));
        Self {
            step,
            started: Instant::now(),
            emit,
        }
    }

    /// Logs that the step finished successfully with its elapsed duration.
    pub fn done(mut self) {
        (self.emit)(format_done(&self.step, self.started.elapsed(), None));
    }

    /// Logs that the step finished successfully with its elapsed duration and a short static note.
    pub fn done_with(mut self, detail: &str) {
        (self.emit)(format_done(
            &self.step,
            self.started.elapsed(),
            Some(detail),
        ));
    }

    /// Logs that the step failed with its elapsed duration and a category-only label.
    pub fn failed(mut self, category: PlayStepFailure) {
        (self.emit)(format_failed(&self.step, self.started.elapsed(), category));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn formats_subsecond_and_second_durations() {
        assert_eq!(format_play_duration(Duration::from_millis(0)), "0ms");
        assert_eq!(format_play_duration(Duration::from_millis(42)), "42ms");
        assert_eq!(format_play_duration(Duration::from_millis(999)), "999ms");
        assert_eq!(format_play_duration(Duration::from_secs(1)), "1.00s");
        assert_eq!(
            format_play_duration(Duration::from_millis(15_500)),
            "15.50s"
        );
    }

    #[test]
    fn timer_emits_timed_success_and_detail_lines() {
        let mut lines = Vec::new();
        let step = PlayStepTimer::start_with("checking the game's assets", |line| lines.push(line));
        step.done();

        let step = PlayStepTimer::start_with("syncing the registry index", |line| lines.push(line));
        step.done_with("synced");

        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "Horizon: Play: checking the game's assets…");
        assert!(
            lines[1].starts_with("Horizon: Play: checking the game's assets: done in "),
            "unexpected line: {}",
            lines[1]
        );
        assert_eq!(lines[2], "Horizon: Play: syncing the registry index…");
        assert!(
            lines[3].starts_with("Horizon: Play: syncing the registry index: done in ")
                && lines[3].ends_with(": synced"),
            "unexpected line: {}",
            lines[3]
        );
    }

    #[test]
    fn failure_line_logs_category_only_without_sensitive_paths_or_messages() {
        let secret_path = PathBuf::from("/home/secret-user/private-token/horizon");
        let cache_err = crate::native_cache::Error::Unsafe(secret_path.clone());
        let category = PlayStepFailure::from_cache_error(&cache_err);

        let mut lines = Vec::new();
        let step = PlayStepTimer::start_with("locking the game's folders", |line| lines.push(line));
        step.failed(category);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "Horizon: Play: locking the game's folders…");
        assert!(
            lines[1].starts_with("Horizon: Play: locking the game's folders: failed after ")
                && lines[1].ends_with(": unsafe path"),
            "unexpected line: {}",
            lines[1]
        );
        assert!(
            !lines[1].contains("secret-user") && !lines[1].contains("private-token"),
            "failure line must not leak paths: {}",
            lines[1]
        );

        let io_err = io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cannot open /Users/alice/.token",
        );
        let io_line = format_failed(
            "reading the sign-in",
            Duration::from_millis(250),
            PlayStepFailure::from_io(&io_err),
        );
        assert_eq!(
            io_line,
            "Horizon: Play: reading the sign-in: failed after 250ms: permission denied"
        );
        assert!(!io_line.contains("alice") && !io_line.contains(".token"));
    }
}
