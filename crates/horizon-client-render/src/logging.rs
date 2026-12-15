//! The game's log, as vanilla's log4j configuration writes it (client-1.21.2.xml, the one
//! 26.3's version manifest names): `logs/latest.log` in the game folder with the pattern
//! `[%d{HH:mm:ss}] [%t/%level]: %msg%n`, rolled over at start (OnStartupTriggeringPolicy, a
//! non-empty file only) and when the day changes (TimeBasedTriggeringPolicy) to
//! `logs/%d{yyyy-MM-dd}-%i.log.gz`, dated by the old file's last write. DefaultRolloverStrategy
//! keeps 7 archives a day, the newest with the highest index.
//!
//! Messages go through the `log` facade. Horizon's own still print their plain text on stderr,
//! as they did before the log existed. Other crates, including native mods and their helper
//! crates, reach the file through INFO too, with their target prefixed to identify the source.
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDate};

/// DefaultRolloverStrategy's default `max`: archives kept for one date.
pub const MAX_ARCHIVES_PER_DAY: u32 = 7;
/// Formatted lines kept in memory for crash reports.
const RECENT: usize = 50;
/// Warnings and errors one line of code may log in a [`FLOOD_WINDOW`]; past that they are counted,
/// not written, so a warning repeated every packet can't fill the disk. Vanilla has no such limit:
/// below it the log is vanilla's, line for line.
const FLOOD_LINES: u32 = 100;
const FLOOD_WINDOW: Duration = Duration::from_secs(60);

/// The platform data folder, shared with launcher command preparation.
pub fn data_dir() -> PathBuf {
    horizon_mod_package::selection::data_dir_with(|key| std::env::var_os(key))
}

/// `--home DIR`, set once at start; it wins over `HORIZON_HOME`.
static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Makes `game_home` return `home` for the rest of the run (`--home`).
pub fn set_game_home(home: PathBuf) {
    let _ = HOME.set(home);
}

/// `--player-dir DIR` (#4952), set once at start: one player's own files, when several games
/// play in one game folder at the same time (the launcher's `play --account`).
static PLAYER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Makes [`player_dir`] return `dir` for the rest of the run (`--player-dir`), creating it.
/// What is a player's own goes there: `options.txt` and the settings files beside it,
/// `logs/`, `crash-reports/`, `horizon-player.txt`, `servers.dat`, `hotbar.nbt` and
/// `screenshots/`. What the game folder's players share stays in it: saves, resource and
/// shader packs, mods and their config, caches.
pub fn set_player_dir(dir: PathBuf) {
    let _ = fs::create_dir_all(&dir);
    let _ = PLAYER.set(dir);
}

/// The folder of this player's own files: `--player-dir`, else the game folder (the working
/// directory, where the launcher runs the game).
pub fn player_dir() -> PathBuf {
    PLAYER
        .get()
        .cloned()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

/// `--player-dir`, if given.
pub fn player_dir_override() -> Option<&'static Path> {
    PLAYER.get().map(PathBuf::as_path)
}

/// Where the files all players share live, for settings kept beside `options.txt` in
/// `options_dir` (the enabled mods): that folder, unless `--player-dir` moved `options.txt`
/// out of the game folder.
pub fn shared_dir(options_dir: &Path) -> PathBuf {
    shared_dir_of(PLAYER.get().map(PathBuf::as_path), options_dir, || {
        std::env::current_dir().unwrap_or_default()
    })
}

/// [`shared_dir`] for a given `--player-dir` and game folder.
fn shared_dir_of(
    player: Option<&Path>,
    options_dir: &Path,
    game_dir: impl FnOnce() -> PathBuf,
) -> PathBuf {
    match player {
        Some(player) if player == options_dir => game_dir(),
        _ => options_dir.to_path_buf(),
    }
}

/// Where the launcher runs the game and keeps its saves: `--home`, else `HORIZON_HOME`, else
/// `horizon` in the platform data folder (launcher/src/backend.rs `game_home`).
pub fn game_home() -> PathBuf {
    if let Some(home) = HOME.get() {
        return home.clone();
    }
    match std::env::var_os("HORIZON_HOME").filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => data_dir().join("horizon"),
    }
}

/// `logs/` and `crash-reports/` of a game folder.
pub fn logs_dir(home: &Path) -> PathBuf {
    home.join("logs")
}
pub fn crash_reports_dir(home: &Path) -> PathBuf {
    home.join("crash-reports")
}

/// The `latest.log` this run writes, once `init` opened it.
static LATEST_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The `latest.log` this run writes, absolute: the server's own on a dedicated server, the
/// game's otherwise. None before `init`, and when this run logs to the terminal only (another
/// game holds the folder, or the file could not be opened).
pub fn latest_path() -> Option<PathBuf> {
    LATEST_PATH.get().cloned()
}

/// `2026-10-14-3.log.gz`
pub fn archive_name(date: NaiveDate, index: u32) -> String {
    format!("{}-{index}.log.gz", date.format("%Y-%m-%d"))
}

/// The archive index of `name` if it is one of `date`'s archives.
fn archive_index(name: &str, date: NaiveDate) -> Option<u32> {
    let prefix = format!("{}-", date.format("%Y-%m-%d"));
    name.strip_prefix(&prefix)?
        .strip_suffix(".log.gz")?
        .parse()
        .ok()
        .filter(|&i| i > 0)
}

/// What one rollover does to the archives already there.
#[derive(Debug, PartialEq, Eq)]
pub struct Rollover {
    pub delete: Option<String>,
    /// In order: each target is free when its rename runs.
    pub renames: Vec<(String, String)>,
    pub archive: String,
}

/// DefaultRolloverStrategy with fileIndex "max": the new archive takes the next index; once
/// `max` are there the lowest goes and the others move down one.
pub fn rollover(existing: &[String], date: NaiveDate, max: u32) -> Rollover {
    let mut present: Vec<u32> = existing
        .iter()
        .filter_map(|n| archive_index(n, date))
        .collect();
    present.sort_unstable();
    present.dedup();
    let highest = present.last().copied().unwrap_or(0);
    if highest < max {
        return Rollover {
            delete: None,
            renames: Vec::new(),
            archive: archive_name(date, highest + 1),
        };
    }
    let delete = Some(archive_name(date, present[0]));
    let kept = &present[1..];
    let renames = kept
        .iter()
        .enumerate()
        .map(|(i, &from)| (from, i as u32 + 1))
        .filter(|(from, to)| from != to)
        .map(|(from, to)| (archive_name(date, from), archive_name(date, to)))
        .collect();
    Rollover {
        delete,
        renames,
        archive: archive_name(date, kept.len() as u32 + 1),
    }
}

/// `[12:04:31] [Render thread/INFO]: message`
pub fn format_line(
    time: &DateTime<Local>,
    thread: &str,
    level: log::Level,
    message: &str,
) -> String {
    format!(
        "[{}] [{thread}/{level}]: {message}",
        time.format("%H:%M:%S")
    )
}

/// Gzips `text` into the next archive for `date` in `dir`.
fn archive(dir: &Path, date: NaiveDate, text: &[u8]) -> io::Result<()> {
    let names: Vec<String> = fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let plan = rollover(&names, date, MAX_ARCHIVES_PER_DAY);
    if let Some(name) = &plan.delete {
        fs::remove_file(dir.join(name))?;
    }
    for (from, to) in &plan.renames {
        fs::rename(dir.join(from), dir.join(to))?;
    }
    let mut gz = flate2::write::GzEncoder::new(
        File::create(dir.join(&plan.archive))?,
        flate2::Compression::default(),
    );
    gz.write_all(text)?;
    gz.finish()?.sync_all()
}

/// Moves what `file` holds into an archive dated `date` and empties it. The file stays open
/// (and locked), so this works on Windows too.
fn roll(file: &mut File, dir: &Path, date: NaiveDate) -> io::Result<()> {
    let mut text = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut text)?;
    if !text.is_empty() {
        archive(dir, date, &text)?;
    }
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

/// The open `latest.log` and the lock that keeps it this game's.
pub struct Latest {
    pub file: File,
    _lock: File,
}

/// Opens `dir/latest.log` for this run, archiving the last run's. None when another Horizon
/// using the same folder is writing it: that game keeps it, this one logs to stderr only. The
/// lock is a separate file (`.lock`): Windows locks are mandatory, and a locked latest.log could
/// not be read while the game runs.
pub fn open_latest(dir: &Path) -> io::Result<Option<Latest>> {
    fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("latest.log"))?;
    let modified = file.metadata()?.modified()?;
    let date = DateTime::<Local>::from(modified).date_naive();
    roll(&mut file, dir, date)?;
    Ok(Some(Latest { file, _lock: lock }))
}

/// What the writer thread is told.
enum Out {
    /// Lines for the file, dated, and the message for stderr (Horizon's own).
    Write {
        date: NaiveDate,
        lines: Vec<String>,
        stderr: Option<String>,
    },
    /// Answer once everything before is written.
    Flush(mpsc::SyncSender<()>),
}

/// The file side of the log, on its own thread: a line costs the thread that logs it a
/// format and a channel send, never a write that can wait (a full stderr pipe, a slow disk):
/// written on the game thread, a line could hold the tick for milliseconds while the CPU sat
/// idle.
struct Writer {
    file: Option<Latest>,
    dir: PathBuf,
    /// The day the open file's lines belong to.
    date: NaiveDate,
}

impl Writer {
    fn run(mut self, out: mpsc::Receiver<Out>) {
        let stderr = io::stderr();
        for msg in out {
            match msg {
                Out::Write {
                    date,
                    lines,
                    stderr: message,
                } => {
                    if let Some(message) = message {
                        let _ = writeln!(stderr.lock(), "{message}");
                    }
                    if date != self.date {
                        if let Some(latest) = &mut self.file
                            && let Err(e) = roll(&mut latest.file, &self.dir, self.date)
                        {
                            let _ = writeln!(
                                stderr.lock(),
                                "Horizon: could not roll over the log: {e}"
                            );
                        }
                        self.date = date;
                    }
                    if let Some(latest) = &mut self.file {
                        let mut text = lines.join("\n");
                        text.push('\n');
                        let _ = latest.file.write_all(text.as_bytes());
                    }
                }
                Out::Flush(done) => {
                    if let Some(latest) = &mut self.file {
                        let _ = latest.file.flush();
                    }
                    let _ = done.send(());
                }
            }
        }
    }
}

struct Logger {
    out: mpsc::Sender<Out>,
    /// The last lines, kept here (not on the writer) so a crash report has them at once.
    recent: Mutex<VecDeque<String>>,
    /// What the main thread is called in the log: "Render thread", or "Server thread" for the
    /// dedicated server, as in vanilla.
    main_thread: &'static str,
    floods: Mutex<Floods>,
}

/// What the flood limit does with one warning or error.
#[derive(Debug, PartialEq, Eq)]
enum Gate {
    /// Write it, after saying how many lines like it were left out in the window before.
    Write {
        left_out: u32,
    },
    /// Write it, then say the next ones from this line of code wait for the next window.
    Last,
    Skip,
}

/// Warnings and errors per line of code, in windows of [`FLOOD_WINDOW`].
#[derive(Default)]
struct Floods {
    sites: HashMap<(String, u32), Flood>,
}

struct Flood {
    since: Instant,
    written: u32,
    left_out: u32,
}

impl Floods {
    fn gate(&mut self, file: &str, line: u32, now: Instant) -> Gate {
        let flood = self.sites.entry((file.to_owned(), line)).or_insert(Flood {
            since: now,
            written: 0,
            left_out: 0,
        });
        let mut left_out = 0;
        if now.duration_since(flood.since) >= FLOOD_WINDOW {
            left_out = flood.left_out;
            *flood = Flood {
                since: now,
                written: 0,
                left_out: 0,
            };
        }
        flood.written += 1;
        match flood.written.cmp(&FLOOD_LINES) {
            std::cmp::Ordering::Less => Gate::Write { left_out },
            std::cmp::Ordering::Equal => Gate::Last,
            std::cmp::Ordering::Greater => {
                flood.left_out += 1;
                Gate::Skip
            }
        }
    }
}

static LOGGER: std::sync::OnceLock<Logger> = std::sync::OnceLock::new();

/// The most lines the tap keeps between two drains (`take_tapped`); later lines are counted in
/// `TappedBatch::dropped` while still written to the log.
pub const TAP_LINES: usize = 4096;

/// The most bytes of a line's message the tap keeps; the rest is cut off at a character boundary.
pub const TAP_MESSAGE_BYTES: usize = 8192;
/// The most bytes of a thread name the tap keeps; the rest is cut off at a character boundary.
pub const TAP_THREAD_BYTES: usize = 128;

/// A line the log tap kept: its level, the thread it names and the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TappedLine {
    pub level: log::Level,
    pub thread: String,
    pub message: String,
}

/// The lines the tap kept since the last drain, oldest first, and how many later tap copies were
/// dropped because the queue was already at `TAP_LINES`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TappedBatch {
    pub lines: Vec<TappedLine>,
    pub dropped: u64,
}

struct TapState {
    lines: Vec<TappedLine>,
    dropped: u64,
}

impl TapState {
    const fn new() -> Self {
        Self {
            lines: Vec::new(),
            dropped: 0,
        }
    }

    fn clear(&mut self) {
        self.lines.clear();
        self.dropped = 0;
    }
}

/// Whether the tap keeps lines (`set_tap`), read before its lock is taken.
static TAPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The lines kept for the native mods' `console_line` hook, oldest first, plus overflow count.
static TAP: Mutex<TapState> = Mutex::new(TapState::new());

#[cfg(test)]
static TAP_LOCKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn lock_tap() -> std::sync::MutexGuard<'static, TapState> {
    #[cfg(test)]
    TAP_LOCKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    TAP.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// Set while this thread runs `untapped`: its lines are not kept.
    static UNTAPPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Keeps every line logged from now on for `take_tapped` (`on`), or stops and forgets them.
pub fn set_tap(on: bool) {
    let was = TAPPING.swap(on, std::sync::atomic::Ordering::AcqRel);
    if !on && was {
        lock_tap().clear();
    }
}

/// The lines the tap kept since the last call, oldest first, with the count of later lines dropped.
pub fn take_tapped() -> TappedBatch {
    if !TAPPING.load(std::sync::atomic::Ordering::Acquire) {
        return TappedBatch::default();
    }
    let mut state = lock_tap();
    TappedBatch {
        lines: std::mem::take(&mut state.lines),
        dropped: std::mem::take(&mut state.dropped),
    }
}

/// Runs `f` without tapping the lines this thread logs meanwhile (a `console_line`
/// listener's own lines).
pub fn untapped<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            UNTAPPED.set(self.0);
        }
    }
    let _restore = Restore(UNTAPPED.replace(true));
    f()
}

/// `text` cut to at most `max` bytes, at a character boundary.
fn capped(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn tap(thread: &str, level: log::Level, message: &str) {
    if !TAPPING.load(std::sync::atomic::Ordering::Acquire) || UNTAPPED.get() {
        return;
    }
    let mut state = lock_tap();
    if !TAPPING.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    if state.lines.len() >= TAP_LINES {
        state.dropped = state.dropped.saturating_add(1);
        return;
    }
    state.lines.push(TappedLine {
        level,
        thread: capped(thread, TAP_THREAD_BYTES),
        message: capped(message, TAP_MESSAGE_BYTES),
    });
}

fn ours(target: &str) -> bool {
    target.starts_with("horizon")
}

impl log::Log for Logger {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        meta.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let horizon = ours(record.target());
        let message = if horizon {
            record.args().to_string()
        } else {
            format!("[{}] {}", record.target(), record.args())
        };
        let current = std::thread::current();
        let thread = match current.name() {
            Some("main") => self.main_thread,
            Some(name) => name,
            None => "unnamed",
        };
        let gate = if record.level() <= log::Level::Warn {
            let mut floods = self.floods.lock().unwrap_or_else(|e| e.into_inner());
            floods.gate(
                record.file().unwrap_or(record.target()),
                record.line().unwrap_or(0),
                Instant::now(),
            )
        } else {
            Gate::Write { left_out: 0 }
        };
        let level = record.level();
        match gate {
            Gate::Skip => return,
            Gate::Write { left_out } if left_out > 0 => {
                let notice = format!(
                    "{left_out} more lines like the next one were not logged in the last minute"
                );
                tap(thread, level, &notice);
                self.write(thread, level, &notice);
            }
            _ => {}
        }
        let stderr = horizon.then(|| message.clone());
        tap(thread, level, &message);
        self.send(thread, level, &message, stderr);
        if gate == Gate::Last {
            let notice = format!(
                "{FLOOD_LINES} lines like this one in a minute: the next ones are counted, not logged"
            );
            tap(thread, level, &notice);
            self.write(thread, level, &notice);
        }
    }

    /// Waits (a second at most) until every line logged before is in the file.
    fn flush(&self) {
        let (done, wait) = mpsc::sync_channel(1);
        if self.out.send(Out::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(1));
        }
    }
}

impl Logger {
    fn write(&self, thread: &str, level: log::Level, message: &str) {
        self.send(thread, level, message, None);
    }

    fn send(&self, thread: &str, level: log::Level, message: &str, stderr: Option<String>) {
        let now = Local::now();
        // As log4j writes a multi-line message: the pattern once, the rest as it is.
        let lines: Vec<String> = message
            .lines()
            .enumerate()
            .map(|(i, line)| {
                if i == 0 {
                    format_line(&now, thread, level, line)
                } else {
                    line.to_owned()
                }
            })
            .collect();
        {
            let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            for line in &lines {
                if recent.len() == RECENT {
                    recent.pop_front();
                }
                recent.push_back(line.clone());
            }
        }
        let msg = Out::Write {
            date: now.date_naive(),
            lines,
            stderr,
        };
        if let Err(mpsc::SendError(Out::Write {
            stderr: Some(message),
            ..
        })) = self.out.send(msg)
        {
            // No writer (it could not start): the terminal still gets Horizon's messages.
            eprintln!("{message}");
        }
    }
}

/// Starts the log in `home/logs`. The main thread shows as `main_thread` in it. Messages are
/// still printed when the file cannot be opened.
pub fn init(home: &Path, main_thread: &'static str) {
    let dir = logs_dir(home);
    let file = match open_latest(&dir) {
        Ok(Some(latest)) => {
            if let Ok(path) = std::path::absolute(dir.join("latest.log")) {
                let _ = LATEST_PATH.set(path);
            }
            Some(latest)
        }
        Ok(None) => {
            eprintln!(
                "Horizon: another game is writing {}; this one logs to the terminal only",
                dir.join("latest.log").display()
            );
            None
        }
        Err(e) => {
            eprintln!(
                "Horizon: could not open {}: {e}",
                dir.join("latest.log").display()
            );
            None
        }
    };
    let logger = LOGGER.get_or_init(|| {
        let (out, receive) = mpsc::channel();
        let writer = Writer {
            file,
            dir,
            date: Local::now().date_naive(),
        };
        if let Err(e) = std::thread::Builder::new()
            .name("Log writer".into())
            .spawn(move || writer.run(receive))
        {
            eprintln!("Horizon: could not start the log writer: {e}");
        }
        Logger {
            out,
            recent: Mutex::new(VecDeque::new()),
            main_thread,
            floods: Mutex::new(Floods::default()),
        }
    });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

/// `text` on one line. A carriage return and a line feed are written as the two visible characters
/// `\r` and `\n`, as vanilla's `ChatComponent.logChatMessage` does
/// (`replaceAll("\r", "\\\\r").replaceAll("\n", "\\\\n")` in its Java source: the replacement is
/// a backslash and `r` or `n`, read from 26.3's bytecode). The other line separators (vertical
/// tab, form feed, NEL, U+2028, U+2029) vanilla leaves in; Horizon's own protection turns them into
/// a space, as some viewers split a line at them. For text a server controls, which would otherwise
/// log lines of its own (the launcher drops chat by the `[CHAT]` mark on a line, and a forged line
/// could pass for a genuine entry).
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// A line in the log from code that prints it elsewhere itself (the dedicated server console).
pub fn write_only(level: log::Level, message: &str) {
    let current = std::thread::current();
    let main = LOGGER.get().map_or("main", |logger| logger.main_thread);
    let thread = match current.name() {
        Some("main") | None => main,
        Some(name) => name,
    };
    tap(thread, level, message);
    if let Some(logger) = LOGGER.get() {
        logger.write(thread, level, message);
    }
}

/// Writes `message` to the log file only, under the thread vanilla names for it (`Server thread` for
/// a login refused on a connection's own thread), as the console line beside it shows.
pub fn write_as(thread: &str, level: log::Level, message: &str) {
    tap(thread, level, message);
    if let Some(logger) = LOGGER.get() {
        logger.write(thread, level, message);
    }
}

/// The last lines written, oldest first (for crash reports).
pub fn recent_lines() -> Vec<String> {
    LOGGER.get().map_or_else(Vec::new, |l| {
        l.recent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    })
}

/// Flushes the log file (before the process exits).
pub fn flush() {
    if let Some(logger) = LOGGER.get() {
        log::Log::flush(logger);
    }
}

/// The last `lines` lines of a text file.
pub fn tail(path: &Path, lines: usize) -> io::Result<Vec<String>> {
    let text = fs::read(path)?;
    let text = String::from_utf8_lossy(&text);
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..]
        .iter()
        .map(|l| l.to_string())
        .collect())
}

/// The newest `crash-*.txt` in a game folder's crash-reports (names sort by time).
pub fn newest_crash_report(home: &Path) -> Option<PathBuf> {
    fs::read_dir(crash_reports_dir(home))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))
        })
        .max_by_key(|p| p.file_name().map(|n| n.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_text_stays_on_one_line() {
        // Vanilla's escapes for CR and LF; a space for the separators vanilla leaves in.
        assert_eq!(one_line("a\r\nb\nc"), "a\\r\\nb\\nc");
        assert_eq!(
            one_line("c\u{2028}d\u{85}e\u{b}f\u{c}g\u{2029}h"),
            "c d e f g h"
        );
        assert_eq!(one_line("plain § text"), "plain § text");
    }

    static TAP_TEST_GUARD: Mutex<()> = Mutex::new(());

    /// The tap keeps lines only while on, never a line logged inside `untapped`, retains the
    /// earliest `TAP_LINES` lines on overflow, reports the drop count once, and caps long text.
    #[test]
    fn the_tap_keeps_lines_while_on_and_skips_untapped_ones() {
        let _guard = TAP_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let probes = |lines: Vec<TappedLine>| -> Vec<String> {
            lines
                .into_iter()
                .filter(|l| l.message.starts_with("tap probe"))
                .map(|l| format!("{}/{}: {}", l.thread, l.level, l.message))
                .collect()
        };
        set_tap(false);
        write_as("Server thread", log::Level::Info, "tap probe off");
        set_tap(true);
        write_as("Server thread", log::Level::Warn, "tap probe 1");
        untapped(|| write_as("Server thread", log::Level::Info, "tap probe hidden"));
        write_only(log::Level::Error, "tap probe 2");
        let thread = std::thread::current().name().unwrap_or("main").to_owned();
        let batch = take_tapped();
        assert_eq!(batch.dropped, 0);
        assert_eq!(
            probes(batch.lines),
            [
                "Server thread/WARN: tap probe 1".to_owned(),
                format!("{thread}/ERROR: tap probe 2"),
            ]
        );
        for i in 0..TAP_LINES + 5 {
            write_as("Server thread", log::Level::Info, &format!("tap probe {i}"));
        }
        let batch = take_tapped();
        assert_eq!(batch.lines.len(), TAP_LINES);
        assert_eq!(batch.lines.first().unwrap().message, "tap probe 0");
        assert_eq!(
            batch.lines.last().unwrap().message,
            format!("tap probe {}", TAP_LINES - 1)
        );
        assert_eq!(batch.dropped, 5);
        // The drop count resets after drain.
        write_as("Server thread", log::Level::Info, "tap probe next");
        let next = take_tapped();
        assert_eq!(next.dropped, 0);
        assert_eq!(
            probes(next.lines),
            ["Server thread/INFO: tap probe next".to_owned()]
        );
        // An oversized line is cut to the stated caps, at a character boundary: the message
        // ends in a three-byte character that straddles the cap, the thread name is long.
        let long = format!("tap probe long {}", "\u{20ac}".repeat(TAP_MESSAGE_BYTES));
        write_as(&"t".repeat(TAP_THREAD_BYTES + 50), log::Level::Info, &long);
        let kept = take_tapped();
        assert_eq!(kept.dropped, 0);
        let line = kept.lines.last().unwrap();
        assert_eq!(line.thread, "t".repeat(TAP_THREAD_BYTES));
        assert!(line.message.starts_with("tap probe long \u{20ac}"));
        assert!(line.message.len() <= TAP_MESSAGE_BYTES);
        assert!(
            TAP_MESSAGE_BYTES - line.message.len() < 3,
            "cut at the last whole character"
        );
        // Turning the tap off discards queued lines and overflow counts.
        for i in 0..TAP_LINES + 3 {
            write_as("Server thread", log::Level::Info, &format!("tap drop {i}"));
        }
        set_tap(false);
        write_as("Server thread", log::Level::Info, "tap probe after");
        let after = take_tapped();
        assert_eq!(after.dropped, 0);
        assert!(probes(after.lines).is_empty());
    }

    #[test]
    fn the_tap_skips_locking_when_idle() {
        use log::Log;
        let _guard = TAP_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        set_tap(false);
        let (out, _receive) = mpsc::channel();
        let logger = Logger {
            out,
            recent: Mutex::new(VecDeque::new()),
            main_thread: "Server thread",
            floods: Mutex::new(Floods::default()),
        };
        let before = TAP_LOCKS.load(std::sync::atomic::Ordering::Relaxed);
        set_tap(false);
        assert_eq!(take_tapped(), TappedBatch::default());
        write_as("Server thread", log::Level::Info, "idle line");
        write_only(log::Level::Warn, "idle write_only");
        logger.log(
            &log::Record::builder()
                .args(format_args!("idle logger"))
                .level(log::Level::Info)
                .target("horizon_client::test")
                .build(),
        );
        let after = TAP_LOCKS.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(before, after, "idle tap paths must not take the tap lock");
    }

    #[test]
    fn the_log_still_records_lines_dropped_from_the_tap() {
        use log::Log;
        let _guard = TAP_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let (out, receive) = mpsc::channel();
        let logger = Logger {
            out,
            recent: Mutex::new(VecDeque::new()),
            main_thread: "Server thread",
            floods: Mutex::new(Floods::default()),
        };
        set_tap(true);
        let _ = take_tapped();
        let total = TAP_LINES + 7;
        for i in 0..total {
            logger.log(
                &log::Record::builder()
                    .args(format_args!("overflow record {i}"))
                    .level(log::Level::Info)
                    .target("horizon_client::test")
                    .build(),
            );
        }
        let batch = take_tapped();
        set_tap(false);
        assert_eq!(batch.lines.len(), TAP_LINES);
        assert_eq!(batch.dropped, 7);
        assert_eq!(batch.lines.first().unwrap().message, "overflow record 0");
        assert_eq!(
            batch.lines.last().unwrap().message,
            format!("overflow record {}", TAP_LINES - 1)
        );
        drop(logger);
        let logged: Vec<String> = receive
            .into_iter()
            .flat_map(|msg| match msg {
                Out::Write { lines, .. } => lines,
                Out::Flush(_) => Vec::new(),
            })
            .collect();
        assert_eq!(logged.len(), total);
        assert!(
            logged
                .last()
                .unwrap()
                .contains(&format!("overflow record {}", total - 1))
        );
    }

    #[test]
    fn the_tap_follows_flood_notices_and_skips_suppressed_records() {
        use log::Log;
        let _guard = TAP_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let (out, _receive) = mpsc::channel();
        let logger = Logger {
            out,
            recent: Mutex::new(VecDeque::new()),
            main_thread: "Server thread",
            floods: Mutex::new(Floods::default()),
        };
        set_tap(true);
        let _ = take_tapped();
        for i in 0..FLOOD_LINES + 3 {
            logger.log(
                &log::Record::builder()
                    .args(format_args!("flood warn {i}"))
                    .level(log::Level::Warn)
                    .target("horizon_client::test")
                    .file(Some("flood_test.rs"))
                    .line(Some(42))
                    .build(),
            );
        }
        let batch = take_tapped();
        set_tap(false);
        assert_eq!(batch.dropped, 0);
        let flood_lines = FLOOD_LINES as usize;
        let messages: Vec<&str> = batch.lines.iter().map(|l| l.message.as_str()).collect();
        assert_eq!(messages.len(), flood_lines + 1);
        assert_eq!(messages[0], "flood warn 0");
        assert_eq!(
            messages[flood_lines - 1],
            format!("flood warn {}", FLOOD_LINES - 1)
        );
        assert!(
            messages[flood_lines].contains("the next ones are counted, not logged"),
            "{:?}",
            messages[flood_lines]
        );
    }

    #[test]
    fn native_mod_records_reach_the_file_with_their_targets() {
        use log::Log;
        let _guard = TAP_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let dir =
            std::env::temp_dir().join(format!("horizon-native-log-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (out, receive) = mpsc::channel();
        let writer = Writer {
            file: Some(open_latest(&dir).unwrap().unwrap()),
            dir: dir.clone(),
            date: Local::now().date_naive(),
        };
        let handle = std::thread::spawn(move || writer.run(receive));
        let logger = Logger {
            out,
            recent: Mutex::new(VecDeque::new()),
            main_thread: "Render thread",
            floods: Mutex::new(Floods::default()),
        };
        for (target, level, message) in [
            ("meridian_horizon::save", log::Level::Warn, "save failed"),
            ("meridian_core::map", log::Level::Info, "map opened"),
            ("wgpu_core::device", log::Level::Error, "device lost"),
            ("meridian_core::map", log::Level::Debug, "debug detail"),
            ("meridian_core::map", log::Level::Trace, "trace detail"),
        ] {
            logger.log(
                &log::Record::builder()
                    .args(format_args!("{message}"))
                    .level(level)
                    .target(target)
                    .build(),
            );
        }
        logger.flush();
        drop(logger);
        handle.join().unwrap();
        let text = fs::read_to_string(dir.join("latest.log")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            text.contains("[meridian_horizon::save] save failed"),
            "{text}"
        );
        assert!(text.contains("[meridian_core::map] map opened"), "{text}");
        assert!(text.contains("[wgpu_core::device] device lost"), "{text}");
        assert!(!text.contains("debug detail"));
        assert!(!text.contains("trace detail"));
    }

    #[test]
    fn horizon_stderr_and_external_file_records_stay_separate() {
        use log::Log;
        let _guard = TAP_TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let (out, receive) = mpsc::channel();
        let logger = Logger {
            out,
            recent: Mutex::new(VecDeque::new()),
            main_thread: "Render thread",
            floods: Mutex::new(Floods::default()),
        };
        for target in ["horizon_client::game", "meridian_core", "wgpu_hal::vulkan"] {
            logger.log(
                &log::Record::builder()
                    .args(format_args!("diagnostic"))
                    .level(log::Level::Info)
                    .target(target)
                    .build(),
            );
            let Out::Write { stderr, lines, .. } = receive.try_recv().unwrap() else {
                panic!("a diagnostic must write a record")
            };
            if ours(target) {
                assert_eq!(stderr.as_deref(), Some("diagnostic"));
                assert!(lines.iter().any(|line| line.ends_with("diagnostic")));
            } else {
                assert!(stderr.is_none());
                assert!(
                    lines
                        .iter()
                        .any(|line| line.ends_with(&format!("[{target}] diagnostic")))
                );
            }
        }
    }

    #[test]
    fn a_player_dir_keeps_the_shared_files_in_the_game_folder() {
        let (game, player) = (Path::new("/games/shared"), Path::new("/games/players/alex"));
        // options.txt moved to the player's folder: the enabled mods stay the game folder's.
        assert_eq!(shared_dir_of(Some(player), player, || game.into()), game);
        // No --player-dir, or a splitscreen profile's own folder: beside options.txt as before.
        assert_eq!(shared_dir_of(None, game, || unreachable!()), game);
        let profile = Path::new("/games/shared/splitscreen/profiles/P2");
        assert_eq!(
            shared_dir_of(Some(player), profile, || unreachable!()),
            profile
        );
    }

    #[test]
    fn a_warning_repeated_every_packet_is_counted_past_a_hundred_a_minute() {
        let (mut floods, start) = (Floods::default(), Instant::now());
        let gates: Vec<Gate> = (0..140)
            .map(|i| floods.gate("lan_vehicles.rs", 345, start + Duration::from_millis(i * 7)))
            .collect();
        assert!(
            gates[..99]
                .iter()
                .all(|g| *g == Gate::Write { left_out: 0 })
        );
        assert_eq!(gates[99], Gate::Last);
        assert!(gates[100..].iter().all(|g| *g == Gate::Skip));
        // Another line of code has its own count.
        assert_eq!(
            floods.gate("lan_vehicles.rs", 330, start),
            Gate::Write { left_out: 0 }
        );
        // The next minute writes again, and says how many were left out.
        assert_eq!(
            floods.gate("lan_vehicles.rs", 345, start + FLOOD_WINDOW),
            Gate::Write { left_out: 40 }
        );
        assert_eq!(
            floods.gate("lan_vehicles.rs", 345, start + FLOOD_WINDOW),
            Gate::Write { left_out: 0 }
        );
    }

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 10, d).unwrap()
    }

    #[test]
    fn archives_are_named_like_vanillas() {
        assert_eq!(archive_name(day(4), 1), "2026-10-04-1.log.gz");
        let none: Vec<String> = Vec::new();
        assert_eq!(
            rollover(&none, day(14), 7),
            Rollover {
                delete: None,
                renames: vec![],
                archive: "2026-10-14-1.log.gz".into()
            }
        );
        // Another day's archives and unrelated files do not count.
        let names: Vec<String> = [
            "2026-10-13-1.log.gz",
            "2026-10-13-2.log.gz",
            "2026-10-14-1.log.gz",
            "2026-10-14-2.log.gz",
            "latest.log",
            "debug-1.log.gz",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(rollover(&names, day(14), 7).archive, "2026-10-14-3.log.gz");
        assert_eq!(rollover(&names, day(13), 7).archive, "2026-10-13-3.log.gz");
        assert_eq!(rollover(&names, day(15), 7).archive, "2026-10-15-1.log.gz");
    }

    #[test]
    fn the_eighth_archive_of_a_day_drops_the_oldest() {
        let names: Vec<String> = (1..=7).map(|i| archive_name(day(14), i)).collect();
        let plan = rollover(&names, day(14), 7);
        assert_eq!(plan.delete.as_deref(), Some("2026-10-14-1.log.gz"));
        assert_eq!(plan.renames.len(), 6);
        assert_eq!(
            plan.renames[0],
            ("2026-10-14-2.log.gz".into(), "2026-10-14-1.log.gz".into())
        );
        assert_eq!(
            plan.renames[5],
            ("2026-10-14-7.log.gz".into(), "2026-10-14-6.log.gz".into())
        );
        assert_eq!(plan.archive, "2026-10-14-7.log.gz");
    }

    #[test]
    fn latest_log_sits_in_the_logs_folder_of_the_home() {
        assert_eq!(
            logs_dir(Path::new("/games/h")).join("latest.log"),
            PathBuf::from("/games/h/logs/latest.log")
        );
    }

    #[test]
    fn lines_look_like_log4js_pattern() {
        let time = chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 10, 14, 9, 5, 7).unwrap();
        assert_eq!(
            format_line(
                &time,
                "Render thread",
                log::Level::Info,
                "load assets: 1.20s"
            ),
            "[09:05:07] [Render thread/INFO]: load assets: 1.20s"
        );
        assert_eq!(
            format_line(&time, "Worker-1", log::Level::Warn, "x"),
            "[09:05:07] [Worker-1/WARN]: x"
        );
    }

    #[test]
    fn startup_archives_the_last_runs_log() {
        let dir = std::env::temp_dir().join(format!("horizon-logs-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Empty: nothing is archived (OnStartupTriggeringPolicy's minSize is 1 byte).
        drop(open_latest(&dir).unwrap().unwrap());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::write(
            dir.join("latest.log"),
            "[10:00:00] [Render thread/INFO]: first run\n",
        )
        .unwrap();
        let mut latest = open_latest(&dir).unwrap().unwrap();
        // A second game in the same folder leaves the file alone.
        assert!(open_latest(&dir).unwrap().is_none());
        writeln!(latest.file, "second run").unwrap();
        drop(latest);
        let today = Local::now().date_naive();
        let archive = dir.join(archive_name(today, 1));
        let mut text = String::new();
        flate2::read::GzDecoder::new(File::open(&archive).unwrap())
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "[10:00:00] [Render thread/INFO]: first run\n");
        assert_eq!(
            fs::read_to_string(dir.join("latest.log")).unwrap(),
            "second run\n"
        );
        assert_eq!(
            tail(&dir.join("latest.log"), 100).unwrap(),
            vec!["second run"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_newest_crash_report_is_found_by_name() {
        let home = std::env::temp_dir().join(format!("horizon-crash-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        assert!(newest_crash_report(&home).is_none());
        let dir = crash_reports_dir(&home);
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "crash-2026-10-13_23.59.59-client.txt",
            "crash-2026-10-14_08.00.01-client.txt",
            "notes.txt",
        ] {
            fs::write(dir.join(name), "x").unwrap();
        }
        assert_eq!(
            newest_crash_report(&home).unwrap(),
            dir.join("crash-2026-10-14_08.00.01-client.txt")
        );
        let _ = fs::remove_dir_all(&home);
    }
}
