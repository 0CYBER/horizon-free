//! Local launcher diagnostics, independent of the game's log, compiler output and telemetry
//! uploads. Record fixed steps and outcomes, never arguments, child output or error strings.
use crate::{account::Accounts, backend, telemetry};
use horizon_telemetry::scrub::Scrubber;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const LIMIT: u64 = 1 << 20;
const BACKUPS: usize = 3;
static SCRUBBER: OnceLock<Mutex<Scrubber>> = OnceLock::new();

pub fn path() -> PathBuf {
    backend::data_dir().join("logs/launcher.log")
}

/// Resolve private terms *before* the first record, even before the window loads its accounts.
/// Read-only commands (notably `logs` itself) don't start a session.
pub fn start() {
    SCRUBBER.get_or_init(|| Mutex::new(telemetry::scrubber()));
    info("Launcher started");
    if crate::data_location::startup_error().is_some() {
        record("WARN", "Could not open the configured data location");
    }
}

/// Account lists can change while the window is open. Retain the old names too.
pub(crate) fn learn(accounts: &Accounts) {
    if let Some(lock) = SCRUBBER.get() {
        let mut scrubber = lock.lock().unwrap_or_else(|e| e.into_inner());
        for account in &accounts.accounts {
            *scrubber = std::mem::take(&mut *scrubber)
                .term(&account.name)
                .term(&account.uuid);
        }
    }
}

pub fn info(step: &'static str) {
    record("INFO", step);
}

pub fn outcome(step: &'static str, success: bool) {
    if success {
        record("INFO", &format!("{step}: done"));
    } else {
        record("ERROR", &format!("{step}: failed"));
    }
}

/// Only the timer's own messages, with durations and category-only failure reasons.
pub(crate) fn timed_play(line: &str) {
    let level = if line.contains(": failed after ") {
        "ERROR"
    } else {
        "INFO"
    };
    record(level, line);
}

fn record(level: &str, message: &str) {
    if let Some(lock) = SCRUBBER.get() {
        let scrubber = lock.lock().unwrap_or_else(|e| e.into_inner());
        write(&path(), &scrubber, level, message);
    }
}

/// The worker cannot write into the tree being copied. Once the move has ended, log the
/// steps to the active tree (the worker's cached data location still points to the old one).
pub(crate) fn moved(root: &Path, steps: &[crate::relocation::Step], success: bool) {
    let path = root.join("logs/launcher.log");
    let scrubber = telemetry::scrubber();
    for step in steps {
        write(&path, &scrubber, "INFO", step.text());
    }
    if success {
        write(&path, &scrubber, "INFO", "Data move: done");
    } else {
        write(&path, &scrubber, "ERROR", "Data move: failed");
    }
}

fn write(path: &Path, scrubber: &Scrubber, level: &str, message: &str) {
    if let Err(e) = append(path, scrubber, level, message, LIMIT) {
        // A full or unwritable disk shouldn't prevent starting the launcher or a game.
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            let _ = writeln!(io::stderr(), "Cannot write the launcher log: {}", e.kind());
        });
    }
}

fn append(
    path: &Path,
    scrubber: &Scrubber,
    level: &str,
    message: &str,
    limit: u64,
) -> io::Result<()> {
    // The telemetry scrubber removes known names but is not a credential or path parser.
    // Drop unexpected details wholesale, rather than trying to identify the end of a secret.
    let lower = message.to_ascii_lowercase();
    let message = if message.contains(['/', '\\', '\n', '\r', '='])
        || ["token", "authorization", "bearer", "password", "secret"]
            .iter()
            .any(|term| lower.contains(term))
    {
        "<private>"
    } else {
        message
    };
    let now = chrono::Utc::now().format("%Y-%m-%d %H:%M:%SZ");
    let mut line = scrubber.scrub(&format!("{now} {level} {message}"));
    line.push('\n');
    if line.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    fs::create_dir_all(path.parent().unwrap())?;
    // The GUI and several CLI processes can append at once. Lock a stable sibling, not the
    // file we rename, and close every handle before moving files on Windows.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    let len = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    if len > limit - line.len() as u64 {
        let backup = |index| path.with_extension(format!("log.{index}"));
        for index in (1..BACKUPS).rev() {
            match fs::rename(backup(index), backup(index + 1)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        fs::rename(path, backup(1))?;
    }
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_before_writing_and_rotates_whole_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/launcher.log");
        let scrubber = Scrubber::bare().term("SamplePlayer").term("SampleWorld");
        let log = |line: &str| append(&path, &scrubber, "INFO", line, 70).unwrap();
        log("oldest entry to discard");
        log("install SamplePlayer SampleWorld");
        assert!(fs::read_to_string(&path)
            .unwrap()
            .ends_with("install <private> <private>\n"));
        log("/home/fixture/hidden");
        log("Authorization: Bearer synthetic-value");
        log("install completed");
        let read = |file| fs::read_to_string(dir.path().join("logs").join(file)).unwrap();
        assert!(read("launcher.log").ends_with("install completed\n"));
        assert!(read("launcher.log.1").ends_with("INFO <private>\n"));
        assert!(read("launcher.log.2").ends_with("INFO <private>\n"));
        assert!(read("launcher.log.3").ends_with("install <private> <private>\n"));
        assert!(!path.with_extension("log.4").exists());
    }
}
