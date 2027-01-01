//! The dedicated server's legacy `text_allowed` word list (docs/mutes.md).
//! Chat moderation is provided by server mods; the historical guard API remains available.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

mod normalise;

use horizon_server_files::chat_guard::{self, ChatGuard, Loaded, Place, WordList};
pub use horizon_server_files::chat_guard::{Action, Mute};
pub use horizon_server_files::duration::{duration_text, now_millis};
pub use normalise::{Run, Text};

/// The list built into the game, used when `words_file` is empty.
pub const DEFAULT_WORDS: &str = include_str!("../data/slurs.txt");

/// The mutes, beside server.properties.
pub const MUTES_FILE: &str = "chat-filter-mutes.json";

/// `server.toml`'s `[chat_filter]`: on by default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    /// The hit, counted within `window_minutes`, that mutes the player; 0: never.
    pub mute_after: u32,
    /// The hit that bans the player for `tempban_hours`; 0: never.
    pub tempban_after: u32,
    /// How long a hit counts towards the next ones (the time spent muted doesn't count).
    pub window_minutes: u32,
    pub mute_minutes: u32,
    pub tempban_hours: u32,
    /// The slur list, relative to the server's folder; empty: the list built into the game.
    pub words_file: String,
    /// Every refused text with the player and what followed, relative to the server's folder.
    pub log: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            mute_after: 2,
            tempban_after: 3,
            window_minutes: 10,
            mute_minutes: 10,
            tempban_hours: 24,
            words_file: String::new(),
            log: "logs/chat-filter.log".into(),
        }
    }
}

impl Config {
    /// The `[chat_filter]` section of a whole `server.toml`; the default without it.
    pub fn from_server_toml(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct File {
            #[serde(default)]
            chat_filter: Config,
        }
        // Other sections are the supervisor's to check: only this one is read here.
        let mut table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut only = toml::Table::new();
        if let Some(section) = table.remove("chat_filter") {
            only.insert("chat_filter".into(), section);
        }
        let file: File = only
            .try_into()
            .map_err(|e: toml::de::Error| format!("[chat_filter]: {e}"))?;
        file.chat_filter.check()?;
        Ok(file.chat_filter)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.window_minutes == 0 {
            return Err("chat_filter.window_minutes must be 1 or more".into());
        }
        // A mute or a ban that lasts no time would lift itself the moment it is given, so the hit
        // that was meant to stop the player would only refuse one more message.
        if self.mute_after > 0 && self.mute_minutes == 0 {
            return Err("chat_filter.mute_minutes must be 1 or more when mute_after is".into());
        }
        if self.tempban_after > 0 && self.tempban_hours == 0 {
            return Err("chat_filter.tempban_hours must be 1 or more when tempban_after is".into());
        }
        Ok(())
    }
}

/// How an entry of the list matches.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// Inside a longer word too.
    Embedded,
    /// Only as a whole word.
    Whole,
    /// Inside a word, or spread over several words from the start of one.
    Spread,
}

#[derive(Debug)]
struct Entry {
    runs: Vec<Run>,
    kind: Kind,
}

/// The slur list, compiled: each entry's letters as runs, indexed by first letter.
#[derive(Debug)]
pub struct Filter {
    entries: Vec<Entry>,
    by_first: [Vec<usize>; 27],
    /// Words never matched: exact (`false`) or as a prefix (`true`).
    allowed: Vec<(Vec<Run>, bool)>,
}

impl Filter {
    /// Compiles a list in `data/slurs.txt`'s format.
    pub fn new(list: &str) -> Self {
        let mut f = Filter {
            entries: Vec::new(),
            by_first: Default::default(),
            allowed: Vec::new(),
        };
        // Notepad can start a file with a byte order mark, which would become part of the first line.
        for line in list.strip_prefix('\u{feff}').unwrap_or(list).lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(word) = line.strip_prefix('!') {
                let (word, prefix) = match word.strip_suffix('*') {
                    Some(w) => (w, true),
                    None => (word, false),
                };
                // An allow entry with no letters would allow every word (an empty prefix).
                let runs = normalise::word(word);
                if !runs.is_empty() {
                    f.allowed.push((runs, prefix));
                }
                continue;
            }
            let (kind, word) = match line.as_bytes()[0] {
                b'=' => (Kind::Whole, &line[1..]),
                b'~' => (Kind::Spread, &line[1..]),
                _ => (Kind::Embedded, line),
            };
            let runs = normalise::word(word);
            let Some(first) = runs.first() else {
                continue;
            };
            f.by_first[usize::from(first.letter)].push(f.entries.len());
            f.entries.push(Entry { runs, kind });
        }
        f
    }

    /// The built-in list.
    pub fn default_list() -> Self {
        Self::new(DEFAULT_WORDS)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `text` holds a slur of the list.
    pub fn matches(&self, text: &str) -> bool {
        let t = Text::new(text);
        let runs = &t.runs;
        for &(start, end) in t.words.iter().chain(&t.spaced) {
            if self.word_hits(&runs[start..end]) {
                return true;
            }
        }
        // Spread entries over the whole text, from the start of a word, across at least two.
        for (w, &at) in t.joined_at.iter().enumerate() {
            for &e in &self.by_first[usize::from(t.joined[at].letter)] {
                let e = &self.entries[e];
                if e.kind == Kind::Spread
                    && fits(&e.runs, &t.joined[at..], false)
                    && t.spans_words(w, e.runs.len())
                {
                    return true;
                }
            }
        }
        false
    }

    /// Whether one word holds a slur, after what the allow entries excuse. Allow entries and
    /// whole-word blocks are tied to the word as it was written, from its first run to its last.
    fn word_hits(&self, word: &[Run]) -> bool {
        // A whole word that is allowed is excused, whatever a prefix would leave of it.
        if self
            .allowed
            .iter()
            .any(|(a, prefix)| !*prefix && fits(a, word, true))
        {
            return false;
        }
        // The longest allowed prefix that starts the word covers the most: what it leaves is
        // scanned once, and text a shorter prefix would leave but this one covers is not flagged.
        let longest = self
            .allowed
            .iter()
            .filter(|(a, prefix)| *prefix && fits(a, word, false))
            .map(|(a, _)| a.len())
            .max();
        if let Some(covered) = longest {
            // It excuses what it matches, with every repeat of its last letter. What is left is
            // scanned for blocked words inside it: a whole-word block never matches it (it is
            // part of a longer word), and no allow entry applies to it (it is no word of its own).
            return self.embedded_hit(&word[covered..]);
        }
        for at in 0..word.len() {
            for &e in &self.by_first[usize::from(word[at].letter)] {
                let e = &self.entries[e];
                let whole = e.kind == Kind::Whole;
                if (!whole || at == 0) && fits(&e.runs, &word[at..], whole) {
                    return true;
                }
            }
        }
        false
    }

    /// Whether `runs`, the end of a longer word, hold a blocked word inside them.
    fn embedded_hit(&self, runs: &[Run]) -> bool {
        (0..runs.len()).any(|at| {
            self.by_first[usize::from(runs[at].letter)]
                .iter()
                .map(|&e| &self.entries[e])
                .any(|e| e.kind != Kind::Whole && fits(&e.runs, &runs[at..], false))
        })
    }
}

/// Whether `entry`'s runs start `runs` (are all of it with `whole`): the same letters, each at least
/// as many times as the entry has it.
fn fits(entry: &[Run], runs: &[Run], whole: bool) -> bool {
    if runs.len() < entry.len() || (whole && runs.len() != entry.len()) {
        return false;
    }
    entry
        .iter()
        .zip(runs)
        .all(|(e, r)| e.letter == r.letter && r.count >= e.count)
}

/// A mute as the mutes file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedMute {
    uuid: String,
    name: String,
    until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl From<SavedMute> for Mute {
    fn from(m: SavedMute) -> Self {
        let SavedMute {
            uuid,
            name,
            until,
            by,
            reason,
        } = m;
        Mute {
            uuid,
            name,
            until,
            by,
            reason,
        }
    }
}

impl From<Mute> for SavedMute {
    fn from(m: Mute) -> Self {
        let Mute {
            uuid,
            name,
            until,
            by,
            reason,
        } = m;
        SavedMute {
            uuid,
            name,
            until,
            by,
            reason,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct MutesFile {
    mutes: Vec<SavedMute>,
}

/// One player's hits: how many, and when the last one stops counting.
#[derive(Clone, Copy, Debug)]
struct Strikes {
    count: u32,
    counts_until: i64,
}

/// The filter, the players' hits and the mutes.
pub struct Guard {
    pub config: Config,
    pub filter: Filter,
    strikes: HashMap<u128, Strikes>,
    mutes: HashMap<u128, Mute>,
    /// Where the mutes are kept; `None` keeps them in memory only (tests).
    file: Option<PathBuf>,
}

const MINUTE: i64 = 60_000;

impl Guard {
    pub fn new(config: Config, filter: Filter, file: Option<PathBuf>) -> Self {
        let mut mutes = HashMap::new();
        if let Some(text) = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok())
            && let Ok(saved) = serde_json::from_str::<MutesFile>(&text)
        {
            for m in saved.mutes {
                if let Some(uuid) = parse_uuid(&m.uuid) {
                    mutes.insert(uuid, m.into());
                }
            }
        }
        Self {
            config,
            filter,
            strikes: HashMap::new(),
            mutes,
            file,
        }
    }

    /// The server's guard: `words_file` or the built-in list, the mutes in `dir`. An unreadable
    /// `words_file` falls back to the built-in list, with why.
    pub fn load(config: Config, dir: &Path) -> (Self, Option<String>) {
        let (filter, problem) = load_filter(&config, dir);
        (
            Self::new(config, filter, Some(dir.join(MUTES_FILE))),
            problem,
        )
    }

    /// The player's mute, if they are muted at `now`.
    pub fn muted(&self, uuid: u128, now: i64) -> Option<&Mute> {
        self.mutes.get(&uuid).filter(|m| m.active(now))
    }

    /// The mutes in force at `now`, by name.
    pub fn mutes(&self, now: i64) -> Vec<&Mute> {
        let mut mutes: Vec<&Mute> = self.mutes.values().filter(|m| m.active(now)).collect();
        mutes.sort_by(|a, b| a.name.cmp(&b.name));
        mutes
    }

    /// An operator's `/mute` (`until` `None`) or `/tempmute`: replaces the player's mute.
    pub fn mute(
        &mut self,
        uuid: u128,
        name: &str,
        until: Option<i64>,
        by: &str,
        reason: Option<String>,
    ) {
        self.mutes.insert(
            uuid,
            Mute {
                uuid: uuid_string(uuid),
                name: name.to_owned(),
                until,
                by: Some(by.to_owned()),
                reason,
            },
        );
        self.save();
    }

    /// A hit by the player at `now`: the hit's number in the window, and what it leads to.
    pub fn strike(&mut self, uuid: u128, name: &str, now: i64) -> (u32, Action) {
        let c = &self.config;
        let window = i64::from(c.window_minutes) * MINUTE;
        let s = self.strikes.entry(uuid).or_insert(Strikes {
            count: 0,
            counts_until: 0,
        });
        if now > s.counts_until {
            s.count = 0;
        }
        s.count += 1;
        s.counts_until = now + window;
        let count = s.count;
        let action = if c.tempban_after > 0 && count >= c.tempban_after {
            self.strikes.remove(&uuid);
            Action::Banned {
                until: now + i64::from(c.tempban_hours) * 60 * MINUTE,
            }
        } else if c.mute_after > 0 && count >= c.mute_after {
            let until = now + i64::from(c.mute_minutes) * MINUTE;
            // The window starts again when the mute ends.
            s.counts_until = until + window;
            // An operator's longer mute stays.
            if !self
                .mutes
                .get(&uuid)
                .is_some_and(|m| m.until.is_none_or(|u| u >= until))
            {
                self.mutes.insert(
                    uuid,
                    Mute {
                        uuid: uuid_string(uuid),
                        name: name.to_owned(),
                        until: Some(until),
                        by: None,
                        reason: None,
                    },
                );
                self.save();
            }
            Action::Muted { until }
        } else {
            Action::Refused
        };
        (count, action)
    }

    /// Lifts a player's mute (and forgets their hits), by name; the name as muted, if they were.
    pub fn unmute(&mut self, name: &str) -> Option<String> {
        let uuid = *self
            .mutes
            .iter()
            .find(|(_, m)| m.name.eq_ignore_ascii_case(name))?
            .0;
        let mute = self.mutes.remove(&uuid)?;
        self.strikes.remove(&uuid);
        self.save();
        Some(mute.name)
    }

    fn save(&mut self) {
        let Some(file) = &self.file else {
            return;
        };
        let now = now_millis();
        self.mutes.retain(|_, m| m.active(now));
        let mut mutes: Vec<SavedMute> = self.mutes.values().cloned().map(Into::into).collect();
        mutes.sort_by(|a, b| a.name.cmp(&b.name));
        if let Ok(text) = serde_json::to_string_pretty(&MutesFile { mutes }) {
            let tmp = file.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, file);
            }
        }
    }
}

impl ChatGuard for Guard {
    fn matches(&self, text: &str) -> bool {
        self.filter.matches(text)
    }

    fn muted(&self, uuid: u128, now: i64) -> Option<&Mute> {
        Guard::muted(self, uuid, now)
    }

    fn mutes(&self, now: i64) -> Vec<&Mute> {
        Guard::mutes(self, now)
    }

    fn mute(
        &mut self,
        uuid: u128,
        name: &str,
        until: Option<i64>,
        by: &str,
        reason: Option<String>,
    ) {
        Guard::mute(self, uuid, name, until, by, reason);
    }

    fn strike(&mut self, uuid: u128, name: &str, now: i64) -> (u32, Action) {
        Guard::strike(self, uuid, name, now)
    }

    fn unmute(&mut self, name: &str) -> Option<String> {
        Guard::unmute(self, name)
    }

    fn log(
        &mut self,
        now: i64,
        name: &str,
        uuid: u128,
        place: Place,
        count: u32,
        action: Action,
        text: &str,
    ) -> Result<(), String> {
        let path = &self.config.log;
        if path.is_empty() {
            return Ok(());
        }
        let line = log_line(now, name, uuid, place.name(), count, action, text);
        append_log(Path::new(path), &line).map_err(|e| format!("{path}: {e}"))
    }
}

fn load_filter(config: &Config, dir: &Path) -> (Filter, Option<String>) {
    if config.words_file.is_empty() {
        return (Filter::default_list(), None);
    }
    match std::fs::read_to_string(dir.join(&config.words_file)) {
        Ok(text) => (Filter::new(&text), None),
        Err(e) => (
            Filter::default_list(),
            Some(format!(
                "chat_filter.words_file {}: {e}; using the built-in list",
                config.words_file
            )),
        ),
    }
}

/// Load the historical guard only for callers of the old interface.
pub fn load(server_toml: &str, dir: &Path) -> Loaded {
    load_with(
        server_toml,
        dir,
        |config, filter| -> Box<dyn chat_guard::ChatGuard> {
            Box::new(Guard::new(config, filter, Some(dir.join(MUTES_FILE))))
        },
    )
}

/// The hub receives only a matcher. No mute files, counters or logs are opened.
fn load_words(text: &str, dir: &Path) -> Loaded<WordList> {
    load_with(text, dir, |_, filter| -> WordList {
        std::sync::Arc::new(move |s: &str| filter.matches(s))
    })
}

fn load_with<T>(
    server_toml: &str,
    dir: &Path,
    make: impl FnOnce(Config, Filter) -> T,
) -> Loaded<T> {
    let mut loaded = Loaded::default();
    let config = match Config::from_server_toml(server_toml) {
        Ok(config) => config,
        Err(e) => {
            loaded.log.push((
                "ERROR",
                format!("server.toml: {e}; text_allowed refuses nothing extra"),
            ));
            return loaded;
        }
    };
    if !config.enabled {
        return loaded;
    }
    let (filter, problem) = load_filter(&config, dir);
    if let Some(problem) = problem {
        loaded.log.push(("WARN", problem));
    }
    loaded.log.push((
        "INFO",
        format!(
            "Chat filter on: {} words (server.toml [chat_filter]; enabled = false turns it off)",
            filter.len()
        ),
    ));
    loaded.guard = Some(make(config, filter));
    loaded
}

/// Gives the dedicated server this chat filter.
pub fn install() {
    chat_guard::install_with_words(load, load_words);
}

/// How much of a refused text the log keeps: a chat line (256) whole, with room for a sign (4 lines)
/// or a title; a book page is cut.
const LOG_TEXT_CHARS: usize = 1024;
/// A player name is 16 characters; the rest is cut.
const LOG_NAME_CHARS: usize = 64;

/// `text` on one line: every control and line-separator character (`\r`, U+0085, U+2028/2029...)
/// becomes a space, so that a text can't start a log line of its own, and what is past `max`
/// characters is cut, with a marker.
fn one_line(text: &str, max: usize) -> String {
    let mut out: String = text
        .chars()
        .take(max)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if text.chars().nth(max).is_some() {
        out.push_str("...[cut]");
    }
    out
}

/// One line of `logs/chat-filter.log`, without its newline.
pub fn log_line(
    now: i64,
    name: &str,
    uuid: u128,
    place: &str,
    count: u32,
    action: Action,
    text: &str,
) -> String {
    let text = one_line(text, LOG_TEXT_CHARS);
    let name = one_line(name, LOG_NAME_CHARS);
    format!(
        "{} {name} {} {place} hit {count} {}: {text}",
        utc(now),
        uuid_string(uuid),
        action.name()
    )
}

/// Appends a line to the log at `path` (its folder made if needed).
pub fn append_log(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")
}

/// `YYYY-MM-DDTHH:MM:SSZ` for epoch milliseconds.
pub fn utc(millis: i64) -> String {
    let secs = millis.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

fn uuid_string(u: u128) -> String {
    let h = format!("{u:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

fn parse_uuid(s: &str) -> Option<u128> {
    u128::from_str_radix(&s.replace('-', ""), 16).ok()
}

#[cfg(test)]
mod tests;
