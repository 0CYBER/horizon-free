//! Compatibility hook for the dedicated server's legacy `text_allowed` word list.
//! Server mods provide chat moderation. The remaining trait methods preserve the historical
//! interface for callers that explicitly request a guard. The hub uses only the read-only list.
use std::path::Path;
use std::sync::OnceLock;

pub use crate::duration::{duration_text, now_millis};

/// Where a player's text was going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A chat message.
    Chat,
    /// A command's message: `/msg`, `/tell`, `/w`, `/me`, `/say`, `/teammsg`.
    Command,
    Sign,
    Anvil,
    Book,
}

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            Place::Chat => "chat",
            Place::Command => "command",
            Place::Sign => "sign",
            Place::Anvil => "anvil",
            Place::Book => "book",
        }
    }

    /// Chat and commands: a muted player can't use them.
    pub fn is_chat(self) -> bool {
        matches!(self, Place::Chat | Place::Command)
    }
}

/// What a hit leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The text is refused, nothing more.
    Refused,
    /// Refused, and the player can't chat until then (epoch milliseconds).
    Muted { until: i64 },
    /// Refused, and the player is banned until then.
    Banned { until: i64 },
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::Refused => "refused",
            Action::Muted { .. } => "muted",
            Action::Banned { .. } => "banned",
        }
    }
}

/// A player's mute.
#[derive(Clone, Debug, PartialEq)]
pub struct Mute {
    pub uuid: String,
    pub name: String,
    /// Epoch milliseconds; `None`: until `/unmute`.
    pub until: Option<i64>,
    /// The operator who muted them (`/mute`, `/tempmute`); `None`: the filter.
    pub by: Option<String>,
    pub reason: Option<String>,
}

impl Mute {
    pub fn active(&self, now: i64) -> bool {
        self.until.is_none_or(|until| until > now)
    }
}

/// Historical chat guard interface for callers that explicitly load a guard.
pub trait ChatGuard: Send + Sync {
    /// Whether `text` holds a word of the list.
    fn matches(&self, text: &str) -> bool;
    /// The player's mute, if they are muted at `now`.
    fn muted(&self, uuid: u128, now: i64) -> Option<&Mute>;
    /// The mutes in force at `now`, by name.
    fn mutes(&self, now: i64) -> Vec<&Mute>;
    /// An operator's `/mute` (`until` `None`) or `/tempmute`: replaces the player's mute.
    fn mute(
        &mut self,
        uuid: u128,
        name: &str,
        until: Option<i64>,
        by: &str,
        reason: Option<String>,
    );
    /// A hit by the player at `now`: the hit's number, and what it leads to.
    fn strike(&mut self, uuid: u128, name: &str, now: i64) -> (u32, Action);
    /// Lifts a player's mute, by name; the name as muted, if they were.
    fn unmute(&mut self, name: &str) -> Option<String>;
    /// Writes a refused text to the filter's own log, when it keeps one; `Err` says why it couldn't.
    #[allow(clippy::too_many_arguments)]
    fn log(
        &mut self,
        now: i64,
        name: &str,
        uuid: u128,
        place: Place,
        count: u32,
        action: Action,
        text: &str,
    ) -> Result<(), String>;
}

/// What [`load`] gives: the filter (`None`: off) and the lines to log, as (level, line).
pub struct Loaded<T = Box<dyn ChatGuard>> {
    pub guard: Option<T>,
    pub log: Vec<(&'static str, String)>,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            guard: None,
            log: Vec::new(),
        }
    }
}

/// The only filter operation the hub needs. Regions share one immutable list.
pub type WordList = std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type WordLoader = fn(&str, &Path) -> Loaded<WordList>;

/// Select both paths together. A previously installed third-party guard
/// must keep providing the list even when the built-in registers later.
pub fn install_with_words(loader: Loader, words: WordLoader) {
    let _ = LOADER.set((loader, Some(words)));
}

/// Older executables may only install the historical guard.
pub fn load_words(text: &str, dir: &Path) -> Loaded<WordList> {
    if let Some((_, Some(loader))) = LOADER.get() {
        return loader(text, dir);
    }
    let Loaded { guard, log } = load(text, dir);
    Loaded {
        guard: guard.map(word_list),
        log,
    }
}

fn word_list(guard: Box<dyn ChatGuard>) -> WordList {
    std::sync::Arc::new(move |text| guard.matches(text))
}

/// Reads a filter's settings from `server.toml`'s text, its files from the server's folder `dir`.
pub type Loader = fn(server_toml: &str, dir: &Path) -> Loaded;

static LOADER: OnceLock<(Loader, Option<WordLoader>)> = OnceLock::new();

/// Gives the dedicated server its chat filter, once, before it starts; a second call is ignored.
pub fn install(loader: Loader) {
    let _ = LOADER.set((loader, None));
}

/// The installed filter for this `server.toml`; none without one.
pub fn load(server_toml: &str, dir: &Path) -> Loaded {
    LOADER
        .get()
        .map_or_else(Loaded::default, |(load, _)| load(server_toml, dir))
}
