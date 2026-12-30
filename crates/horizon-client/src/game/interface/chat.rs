//! Chat, the command registries and the per-world state behind commands
//! (game rules, the world clock, difficulty), bound to the game.
#[path = "chat/submit.rs"]
mod submit;
#[cfg(test)]
#[path = "chat/suggestion_completion_tests.rs"]
mod suggestion_completion_tests;

use super::{Game, Screen};
use horizon_client::{
    chat::{
        Chat, ChatAbilities, ChatAction, ChatQol, ChatScreen, ChatSource, ChatVisibility, Commands,
        QUEUE_EXPAND_ID, SYSTEM_INDICATOR, normalize_chat_message,
    },
    command::{
        ArgType, Context, Dispatcher, MOD_COMMAND, Registries, Suggestion, SuggestionsBuilder,
        Suggests,
    },
    gamerules::GameRules,
    hud::HudBatch,
    screen_draw::Measure,
    text::{ClickEvent, Style, Text},
};
use horizon_world::registry::{BlockRegistry, BlockStateId};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The tree the chat parses and completes with: `Remote::chat_tree`, which is
/// a server's, once it has sent one (ClientPacketListener.commands), else the
/// game's own, plus the commands native mods own (`chat_tree_for`).
pub(super) fn chat_tree(
    remote: &Option<super::remote::Remote>,
) -> &horizon_client::command::Dispatcher {
    match remote.as_ref() {
        Some(server) => &server.chat_tree,
        None => horizon_client::command::vanilla::game_dispatcher(),
    }
}
pub(super) fn chat_commands<'a>(
    remote: &'a Option<super::remote::Remote>,
    registries: &'a Registries,
) -> Commands<'a> {
    Commands {
        dispatcher: chat_tree(remote),
        registries,
    }
}

/// `SharedSuggestionProvider.suggest` of `TagCommand.getTags`: the tags
/// `SharedSuggestionProvider.matchesSubStr` matches the word at `start`.
pub(in crate::game) fn tag_suggestions(
    command: &str,
    start: usize,
    tags: &[String],
) -> Vec<Suggestion> {
    let mut builder = SuggestionsBuilder::new(command, start);
    builder.suggest_matching(
        tags.iter()
            .map(String::as_str)
            .filter(|tag| tag.encode_utf16().count() <= 32767),
    );
    builder.out
}
/// The arguments of a typed `/profiler` the client answers itself: only when the chat tree's `profiler` is Horizon's, else the server or mod that owns the name runs it.
fn horizon_profiler_args<'a>(
    message: &'a str,
    server_tree: Option<&horizon_client::command::Dispatcher>,
) -> Option<&'a str> {
    let args = message
        .strip_prefix('/')
        .and_then(super::profile_capture::profiler_args)?;
    server_tree
        .is_none_or(|tree| tree.has_horizon_profiler())
        .then_some(args)
}
use winit::{
    event::{KeyEvent, MouseButton},
    keyboard::{KeyCode, PhysicalKey},
};

/// `base` with extra client-local commands added: each a literal taking the
/// rest of the line as typed (`Dispatcher::with_mod_commands`), so the chat
/// box colours and completes them as it does the game's own.
pub(super) fn with_native_commands(
    base: &horizon_client::command::Dispatcher,
    names: &[&str],
) -> horizon_client::command::Dispatcher {
    // A name the tree already has keeps that command (colour, completion).
    base.with_mod_commands(
        names
            .iter()
            .copied()
            .filter(|name| base.find(name).is_none()),
    )
}

/// Whether a mod's client command root is reserved: a name the base tree already has, or
/// `studio`, whose built-in grammar `with_studio_commands` adds under that root. A levelled
/// mod usage under a reserved root is left out, so it cannot restrict the built-in command;
/// a non-colliding root keeps its configured levels.
fn client_root_reserved(base: &horizon_client::command::Dispatcher, name: &str) -> bool {
    base.find(name).is_some() || name == "studio"
}

/// Add the platform's `/studio record|replay` grammar to the suggestion tree. Commands are
/// still dispatched by `studio_command`; this tree supplies coloring,
/// completion, and Tab acceptance in chat.
fn with_studio_commands(base: &Dispatcher) -> Dispatcher {
    fn literal(d: &mut Dispatcher, parent: usize, name: &str) -> usize {
        let node = d.literal(parent, name);
        d.executes(node, MOD_COMMAND);
        node
    }
    fn argument(d: &mut Dispatcher, parent: usize, name: &str, ty: ArgType) -> usize {
        let node = d.argument(parent, name, ty);
        d.executes(node, MOD_COMMAND);
        node
    }

    let mut d = base.clone();
    let root = d.find("studio").unwrap_or_else(|| d.literal(0, "studio"));
    d.executes(root, MOD_COMMAND);

    let record = literal(&mut d, root, "record");
    let start = literal(&mut d, record, "start");
    argument(&mut d, start, "name", ArgType::Word);
    literal(&mut d, record, "stop");
    literal(&mut d, record, "status");

    let replay = literal(&mut d, root, "replay");
    let open = literal(&mut d, replay, "open");
    argument(&mut d, open, "path", ArgType::Greedy);
    literal(&mut d, replay, "pause");
    literal(&mut d, replay, "resume");
    let speed = literal(&mut d, replay, "speed");
    argument(
        &mut d,
        speed,
        "multiplier",
        ArgType::Double {
            min: 0.01,
            max: 20.0,
        },
    );
    let seek = literal(&mut d, replay, "seek");
    argument(
        &mut d,
        seek,
        "milliseconds",
        ArgType::Integer {
            min: 0,
            max: i32::MAX,
        },
    );
    literal(&mut d, replay, "status");
    literal(&mut d, replay, "close");
    d
}

impl Game<'_> {
    /// Resolve the mod policy once for the local chat, not on receipt, layout or submit.
    pub(super) fn configure_chat_history(&mut self) {
        let mut capacity = None;
        self.native_chat_history_capacity(
            horizon_client::chat::DEFAULT_HISTORY_CAPACITY,
            &mut capacity,
        );
        if let Some(capacity) = capacity {
            self.ui.chat.configure_history_capacity(capacity);
        }
    }

    /// The tree the chat box colours, completes and parses with for the
    /// world's connection: `base`, the tree the server sent, or the game's own
    /// before it does. Built where that base changes — once per connection —
    /// rather than at each keystroke, and asking the mods then, not per key.
    pub(super) fn chat_tree_for(
        &mut self,
        base: Option<&horizon_client::command::Dispatcher>,
    ) -> horizon_client::command::Dispatcher {
        let local = base.is_none();
        let base = match base {
            Some(tree) => tree,
            None => horizon_client::command::vanilla::game_dispatcher(),
        };
        let mut commands = Vec::new();
        self.native_register_client_commands(&mut commands);
        let arguments = super::native_server::command_arguments();
        let (tree, _, problems) = super::native_server::command_tree(
            &commands,
            |name| client_root_reserved(base, name),
            &arguments,
        );
        for problem in problems {
            log::warn!("Horizon: a client command was left out: {problem}");
        }
        let mut tree_with_mods = base.clone();
        super::native_server::register_dispatcher(
            &mut tree_with_mods,
            &tree,
            horizon_client::command::MOD_COMMAND,
            &arguments,
        );
        let tree = with_studio_commands(&with_native_commands(&tree_with_mods, &["studio"]))
            .with_profiler();
        if local {
            self.local_chat_tree = Some(tree.clone());
        }
        tree
    }
}

/// The local player's name (offline single player).
pub const PLAYER_NAME: &str = "Player";

/// The Overworld's world clock.
pub(in crate::game) const OVERWORLD_CLOCK: &str = "minecraft:overworld";

/// ServerClockManager.ServerClockInstance (the total ticks of the one the level in place follows
/// are the world's day time).
#[derive(Clone, Copy, Debug)]
pub struct WorldClock {
    pub partial: f32,
    pub rate: f32,
    pub paused: bool,
}
impl Default for WorldClock {
    fn default() -> Self {
        Self {
            partial: 0.0,
            rate: 1.0,
            paused: false,
        }
    }
}
/// A clock time marker from the timelines (ClockTimeMarker); `resolve` is None past `i64::MAX`.
#[derive(Clone, Copy, Debug)]
pub struct TimeMarker {
    pub ticks: i64,
    pub period: Option<i64>,
    pub show: bool,
}
impl TimeMarker {
    pub fn occurs_at(&self, total: i64) -> bool {
        match self.period {
            Some(p) => self.ticks == total.rem_euclid(p),
            None => self.ticks == total,
        }
    }
    pub fn resolve(&self, total: i64) -> Option<i64> {
        match self.period {
            Some(p) => {
                let d = self.ticks - total.rem_euclid(p);
                total.checked_add(if d > 0 { d } else { p + d })
            }
            None => Some(self.ticks),
        }
    }
}
/// `ChatComponent.Draft`: the text the chat box kept, and whether it was a command.
pub struct ChatDraft {
    pub text: String,
    pub command: bool,
}
/// `ChatScreen.ExitReason`: why the chat screen went away.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ChatExit {
    /// Another screen replaced it (death, a container, a disconnect).
    Interrupted,
    /// The player closed it (Escape).
    Intentional,
    /// A message was sent.
    Done,
}
/// `ChatScreen.shouldDiscardDraft`.
fn should_discard_draft(reason: ChatExit, save_chat_drafts: bool) -> bool {
    reason != ChatExit::Interrupted && (reason != ChatExit::Intentional || !save_chat_drafts)
}
/// An owned command tree, initialized even before a world is opened.
pub struct SessionDispatcher(pub Arc<horizon_client::command::Dispatcher>);
impl Default for SessionDispatcher {
    fn default() -> Self {
        let registry = horizon_client::gamerules::RuleRegistry::vanilla();
        Self(Arc::new(
            horizon_client::command::vanilla::session_dispatcher(&registry, &[]),
        ))
    }
}
/// UI and command state that lives beside the game.
#[derive(Default)]
pub struct UiState {
    pub chat: Chat,
    pub chat_screen: Option<ChatScreen>,
    /// `ChatComponent.latestDraft`.
    pub chat_draft: Option<ChatDraft>,
    /// `ChatScreen.isDraft`: the box opened with the draft and is unchanged since.
    pub chat_draft_shown: bool,
    /// The mods that peek the chat (`set_chat_peek`); "" for a call outside a mod's.
    pub chat_peek: std::collections::BTreeSet<&'static str>,
    /// When the chat screen opened (its input took the focus: the cursor blink).
    pub chat_opened: Option<std::time::Instant>,
    /// The chat screen is `InBedChatScreen`: the sleeper's, with a Leave Bed button.
    pub in_bed_chat: bool,
    pub registries: Registries,
    pub rules: GameRules,
    /// The server session command tree.
    pub dispatcher: SessionDispatcher,
    pub clock: WorldClock,
    /// The totals and state of the clocks the world has met, the Overworld's total among them
    /// while another clock is the one in `active_clock`. The active clock's total is
    /// World.day_time; the Overworld's state stays in `clock`.
    pub command_clocks: BTreeMap<String, (i64, WorldClock)>,
    /// The clock `World.day_time` follows: the default clock of the level in place, the
    /// Overworld's while empty. The totals of the others are in `command_clocks`.
    pub active_clock: String,
    pub end_clock: WorldClock,
    /// Time markers and timelines of the overworld clock.
    pub markers: BTreeMap<String, TimeMarker>,
    pub timelines: BTreeMap<String, Option<i64>>,
    /// 0 peaceful .. 3 hard.
    pub difficulty: u8,
    /// F1: hide the HUD.
    pub hide_gui: bool,
    /// Native HUD mode: keep hands visible while the HUD is hidden.
    pub show_hand_when_hidden: bool,
    /// Death message key set by the cause of death (e.g. /kill).
    pub death_cause: Option<String>,
    /// What this frame's HUD shows that Horizon's overlays keep clear of (`Game::hud_room`),
    /// set by `hud_layers` before anything draws.
    pub room: horizon_client::hud_kit::room::Room,
    /// F2 screenshots not written yet: each reports in chat once its PNG is.
    pub screenshot_messages: Vec<std::path::PathBuf>,
    pub screenshot_writes: Vec<super::screenshot_writer::ScreenshotWrite>,
    /// The path a mod's `request_screenshot` queued, until its readback reaches
    /// `save_screenshot`: that capture is written without replacing a file.
    pub mod_screenshot: Option<std::path::PathBuf>,
    /// Uncompressed bytes of the mod captures written this session (`request_screenshot`'s budget).
    pub mod_screenshot_bytes: u64,
    /// The `screenshot` hook is running: a mod's request from inside it is `Busy`.
    /// Shared with the guard that clears it, so a listener's panic can't leave it set.
    pub screenshot_hook: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The options screens.
    pub options: horizon_client::options_ui::OptionsUi,
    /// The prepared resources before resource packs are layered on.
    pub vanilla_root: std::path::PathBuf,
    /// Death screen cause and when the player died (buttons wait 20 ticks).
    pub death_text: Option<Text>,
    pub died_at: Option<std::time::Instant>,
    /// `DeathScreen.TitleConfirmScreen` and when it opened (its buttons wait
    /// 20 ticks, `setDelay`).
    pub death_confirm: Option<std::time::Instant>,
    /// `LivingEntity.deathTime` of the window's player: ticks since it died.
    pub death_time: u32,
}

impl UiState {
    pub fn hud_mode(&self) -> mod_api::HudMode {
        use mod_api::HudMode;
        match (self.hide_gui, self.show_hand_when_hidden) {
            (false, _) => HudMode::AllVisible,
            (true, true) => HudMode::NoHud,
            (true, false) => HudMode::AllHidden,
        }
    }

    pub fn set_hud_mode(&mut self, mode: mod_api::HudMode) {
        use mod_api::HudMode;
        self.hide_gui = mode != HudMode::AllVisible;
        self.show_hand_when_hidden = mode == HudMode::NoHud;
    }

    pub fn hand_hidden(&self) -> bool {
        self.hide_gui && !self.show_hand_when_hidden
    }

    /// The effective first-person hand gate, before per-hand mod cancellation.
    pub fn hands_drawn(
        &self,
        spectator: bool,
        sleeping: bool,
        first_person: bool,
        alive: bool,
        dead_screen: bool,
    ) -> bool {
        !spectator && !self.hand_hidden() && !sleeping && first_person && alive && !dead_screen
    }

    fn toggle_hide_gui(&mut self) {
        use mod_api::HudMode;
        self.set_hud_mode(if self.hide_gui {
            HudMode::AllVisible
        } else {
            HudMode::AllHidden
        });
    }

    /// The state a window starts with: the chat remembers the commands kept
    /// in the game folder (`ChatComponent`'s constructor).
    pub fn new() -> Self {
        let mut ui = Self::default();
        if let Ok(dir) = std::env::current_dir() {
            ui.chat.load_history(&dir);
        }
        ui
    }
}

#[cfg(test)]
mod hud_mode_tests {
    use super::UiState;
    use mod_api::HudMode;

    #[test]
    fn hud_modes_drive_the_effective_hud_and_hand_gate() {
        let mut ui = UiState::default();
        for (mode, hidden, hand) in [
            (HudMode::AllVisible, false, true),
            (HudMode::NoHud, true, true),
            (HudMode::AllHidden, true, false),
        ] {
            ui.set_hud_mode(mode);
            assert_eq!(ui.hud_mode(), mode);
            // This is the same flag that every HUD gate and API 410 read.
            assert_eq!(ui.hide_gui, hidden);
            assert_eq!(ui.hands_drawn(false, false, true, true, false), hand);
            // No mode can bypass the other first-person hand restrictions.
            assert!(!ui.hands_drawn(true, false, true, true, false));
            assert!(!ui.hands_drawn(false, true, true, true, false));
            assert!(!ui.hands_drawn(false, false, false, true, false));
            assert!(!ui.hands_drawn(false, false, true, false, false));
            assert!(!ui.hands_drawn(false, false, true, true, true));
        }
    }

    #[test]
    fn vanilla_f1_remains_two_state_and_clears_the_hand_override() {
        let mut ui = UiState::default();
        assert_eq!(ui.hud_mode(), HudMode::AllVisible);
        ui.toggle_hide_gui();
        assert_eq!(ui.hud_mode(), HudMode::AllHidden);
        assert!(ui.hand_hidden());
        ui.toggle_hide_gui();
        assert_eq!(ui.hud_mode(), HudMode::AllVisible);
        ui.set_hud_mode(HudMode::NoHud);
        ui.toggle_hide_gui();
        assert_eq!(ui.hud_mode(), HudMode::AllVisible);
        ui.toggle_hide_gui();
        assert_eq!(ui.hud_mode(), HudMode::AllHidden);
        // Existing hidden state also hides hands without a separate setting.
        let ui = UiState {
            hide_gui: true,
            ..Default::default()
        };
        assert_eq!(ui.hud_mode(), HudMode::AllHidden);
        assert!(ui.hand_hidden());
    }
}

/// The ids `build_registries` lists from the prepared resources' folders.
/// The folders don't change while the game runs, so each root is read once
/// instead of at every world opening (thousands of files).
struct ResourceIds {
    recipes: Vec<String>,
    templates: Vec<String>,
    /// `entity-types.json`'s keys, sorted (empty when the file is missing).
    entity_types: Vec<String>,
    enchantments: Vec<String>,
    structures: Vec<String>,
    biomes: Vec<String>,
    clocks: Vec<String>,
    /// The overworld clock's timelines, their periods and time markers.
    timelines: Vec<(String, Option<i64>)>,
    markers: Vec<(String, TimeMarker)>,
}
static RESOURCE_IDS: Mutex<Vec<(PathBuf, Arc<ResourceIds>)>> = Mutex::new(Vec::new());

/// The `minecraft:` ids of the `.json` files directly in `dir`, sorted.
fn json_ids_in(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".json")
                .map(|n| format!("minecraft:{n}"))
        })
        .collect();
    out.sort();
    out
}

/// The overworld clock's timelines (with their periods) and their time
/// markers, read from `data/minecraft/timeline`.
fn overworld_timelines(root: &Path) -> (Vec<(String, Option<i64>)>, Vec<(String, TimeMarker)>) {
    let dir = root.join("data/minecraft/timeline");
    let (mut timelines, mut markers) = (Vec::new(), Vec::new());
    for name in json_ids_in(&dir) {
        let path = dir.join(format!("{}.json", name.trim_start_matches("minecraft:")));
        let Ok(v) =
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap_or_default())
        else {
            continue;
        };
        if v["clock"].as_str() != Some("minecraft:overworld") {
            continue;
        }
        let period = v["period_ticks"].as_i64();
        timelines.push((name.clone(), period));
        for (marker, def) in v["time_markers"].as_object().into_iter().flatten() {
            let (ticks, show) = match def {
                serde_json::Value::Number(n) => (n.as_i64().unwrap_or(0), false),
                other => (
                    other["ticks"].as_i64().unwrap_or(0),
                    other["show_in_commands"].as_bool().unwrap_or(false),
                ),
            };
            markers.push((
                marker.clone(),
                TimeMarker {
                    ticks,
                    period,
                    show,
                },
            ));
        }
    }
    (timelines, markers)
}

/// The built-in recipes under a resources root (vanilla's and the content
/// mods'), for the pack sync in `functions.rs`: what `build_registries`
/// lists, without the packs' own recipes, which the store adds.
pub(in crate::game) fn resource_recipe_ids(root: &Path) -> Vec<String> {
    resource_ids(root).recipes.clone()
}
fn resource_ids(root: &Path) -> Arc<ResourceIds> {
    let mut cache = RESOURCE_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, ids)) = cache.iter().find(|(cached, _)| cached == root) {
        return ids.clone();
    }
    let data = root.join("data/minecraft");
    let entity_types = super::entity_type_rows::entity_type_rows(root).ids.clone();
    let (timelines, markers) = overworld_timelines(root);
    let ids = Arc::new(ResourceIds {
        // `/recipe <id>` must suggest a content mod's recipes too.
        recipes: json_ids_of_every_namespace(root, "recipe"),
        templates: templates_under(&root.join("worldgen/structure")),
        entity_types,
        // A content mod's enchantments too (`/enchant`, `/give` components).
        enchantments: json_ids_of_every_namespace(root, "enchantment"),
        structures: json_ids_in(&data.join("worldgen/structure")),
        biomes: json_ids_in(&data.join("worldgen/biome")),
        clocks: json_ids_in(&data.join("world_clock")),
        timelines,
        markers,
    });
    cache.push((root.to_owned(), ids.clone()));
    ids
}

/// Every block's properties and their values, as `/setblock` completes them.
pub(super) type BlockProperties = BTreeMap<String, Vec<(String, Vec<String>)>>;
static BLOCK_PROPERTIES: Mutex<Vec<(std::sync::Weak<dyn Send + Sync>, Arc<BlockProperties>)>> =
    Mutex::new(Vec::new());

/// `BlockProperties` of a block registry, listed once: a registry never
/// changes once built, and walking its tens of thousands of states took
/// about 30 ms of every world opening.
pub(super) fn block_properties(registry: &BlockRegistry) -> Arc<BlockProperties> {
    let key = registry.state_table_identity();
    let mut cache = BLOCK_PROPERTIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, properties)) = cache.iter().find(|(cached, _)| cached.ptr_eq(&key)) {
        return properties.clone();
    }
    cache.retain(|(table, _)| table.strong_count() != 0);
    let mut blocks: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for id in 0..registry.len() {
        let Some(state) = registry.state(BlockStateId(id as u32)) else {
            continue;
        };
        let props = blocks.entry(state.name.clone()).or_default();
        for (k, v) in &state.properties {
            let values = props.entry(k.clone()).or_default();
            if !values.contains(v) {
                values.push(v.clone());
            }
        }
    }
    let properties: Arc<BlockProperties> = Arc::new(
        blocks
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect(),
    );
    cache.push((key, properties.clone()));
    properties
}

static COMMAND_EXPORTS: Mutex<Vec<(PathBuf, Option<Arc<Registries>>)>> = Mutex::new(Vec::new());

/// What the registries take from a folder's `command-registries.json`
/// (vanilla's built-in registries), read once like the resource ids: parsing
/// its 1.6 MB again took about 15 ms of every world opening. Only the part
/// the registries fill from stays, not the parsed export (4.2 MB, against
/// 2.2 MB). A dedicated server opens its world once and keeps nothing.
pub(super) fn command_export(dir: &Path, keep: bool) -> Option<Arc<Registries>> {
    let mut cache = COMMAND_EXPORTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, export)) = cache.iter().find(|(cached, _)| cached == dir) {
        return export.clone();
    }
    let export = std::fs::read(dir.join("command-registries.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .map(|export| Arc::new(Registries::from_export(&export)));
    if keep {
        cache.push((dir.to_owned(), export.clone()));
    }
    export
}

/// The ids of the `.json` files in `data/<namespace>/<kind>` of every
/// namespace of `root` (vanilla's and the content mods'), sorted.
fn json_ids_of_every_namespace(root: &Path, kind: &str) -> Vec<String> {
    let data = root.join("data");
    let mut namespaces: std::collections::BTreeSet<String> = std::fs::read_dir(&data)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    // A prepared root's namespaces live in its data file, not on the disk.
    if let Some(files) = horizon_core::prepared_files::files_under(&data) {
        namespaces.extend(
            files
                .iter()
                .filter_map(|f| Some(f.split_once('/')?.0.to_owned())),
        );
    }
    let mut out: Vec<String> = namespaces
        .iter()
        .flat_map(|ns| ids_in(&data.join(ns).join(kind), "json", ns))
        .collect();
    out.sort();
    out
}

/// The templates of every namespace folder under `root` (vanilla's and the
/// content mods'), as `namespace:path`, sorted.
fn templates_under(root: &Path) -> Vec<String> {
    let Ok(namespaces) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<String> = namespaces
        .flatten()
        .filter(|e| e.path().is_dir())
        .flat_map(|e| ids_in(&e.path(), "nbt", &e.file_name().to_string_lossy()))
        .collect();
    out.sort();
    out
}

/// The `namespace:` ids of the `extension` files under `root`, sorted.
fn ids_in(root: &Path, extension: &str, namespace: &str) -> Vec<String> {
    let suffix = format!(".{extension}");
    // A prepared root's folder: from its data file, without listing the disk.
    if let Some(files) = horizon_core::prepared_files::files_under(root) {
        let mut out: Vec<String> = files
            .iter()
            .filter_map(|file| file.strip_suffix(&suffix))
            .filter(|path| !path.is_empty() && !path.ends_with('/'))
            .map(|path| format!("{namespace}:{path}"))
            .collect();
        out.sort();
        return out;
    }
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            // The listing's own type, without another look at each file; a
            // link is followed, as `Path::is_dir` does.
            let is_dir = e
                .file_type()
                .is_ok_and(|t| t.is_dir() || (t.is_symlink() && path.is_dir()));
            if is_dir {
                stack.push(path);
            } else if path.extension().and_then(|x| x.to_str()) == Some(extension)
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(format!(
                    "{namespace}:{}",
                    rel.with_extension("").to_string_lossy().replace('\\', "/")
                ));
            }
        }
    }
    out.sort();
    out
}

/// `SuggestionProviders.SUMMONABLE_ENTITIES`: Entity types available for
/// `/summon` autocomplete, filtering out types that cannot be summoned.
pub(super) fn summonable_entities(
    entity_types: &[String],
    mob_types: impl IntoIterator<Item = impl AsRef<str>>,
) -> Vec<String> {
    let mut summonable: Vec<String> = if !entity_types.is_empty() {
        entity_types
            .iter()
            .filter(|id| !matches!(id.as_str(), "minecraft:player" | "minecraft:fishing_bobber"))
            .cloned()
            .collect()
    } else {
        let mut list: Vec<String> = mob_types
            .into_iter()
            .map(|k| horizon_client::command::args::normalize(k.as_ref()))
            .filter(|id| !matches!(id.as_str(), "minecraft:player" | "minecraft:fishing_bobber"))
            .collect();
        list.extend(
            [
                "minecraft:item",
                "minecraft:experience_orb",
                "minecraft:falling_block",
                "minecraft:arrow",
                "minecraft:lightning_bolt",
                "minecraft:minecart",
                "minecraft:chest_minecart",
                "minecraft:hopper_minecart",
                "minecraft:furnace_minecart",
                "minecraft:tnt_minecart",
                "minecraft:wind_charge",
                "minecraft:breeze_wind_charge",
            ]
            .map(String::from),
        );
        list
    };
    // content mods' thrown types.
    let thrown = horizon_client::projectiles::thrown_types().iter();
    summonable.extend(thrown.map(|t| t.id.to_owned()));
    summonable.sort();
    summonable.dedup();
    summonable
}

impl Game<'_> {
    /// The caches `build_registries` and `join_server` read (`resource_ids`,
    /// `block_properties`, `command_export`, `builtin_registries`), filled on a helper
    /// thread while the title screen is up: the first world opened or server joined
    /// built them in its frame (20 ms of the Join click on an M4 Pro). Whoever needs one
    /// before it is done waits for it, as before.
    pub(super) fn preload_registries(&self) {
        if self.options.dedicated.is_some() {
            return;
        }
        let dirs = [self.options.resources.clone(), self.ui.vanilla_root.clone()];
        let registry = self.pack.assets.registry.clone();
        let spawned = std::thread::Builder::new()
            .name("Registries preload".into())
            .spawn(move || {
                horizon_threads::behind_server();
                super::remote::builtin_registries(&dirs[0]);
                resource_ids(&dirs[0]);
                block_properties(&registry);
                for dir in &dirs {
                    if command_export(dir, true).is_some() {
                        break;
                    }
                }
            });
        if let Err(e) = spawned {
            log::warn!("Horizon: registries preload: {e}");
        }
    }
    /// `PlayerList.isOp` for the single-player owner: the world's Allow Commands.
    pub(super) fn allow_commands(&self) -> bool {
        self.level.allow_commands == Some(true)
    }
    /// `IntegratedServer.setWorldAllowCommands`, then `updatePermissions`.
    pub(super) fn set_allow_commands(&mut self, allow: bool) {
        self.level.allow_commands = Some(allow);
        self.ui.registries.permission = owner_permission(allow);
    }
    /// Commands the game issues itself (the server console, harnesses, the
    /// control socket) run at the owner's level whatever Allow Commands says.
    pub(super) fn as_console<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let level = std::mem::replace(&mut self.ui.registries.permission, 4);
        let out = f(self);
        self.ui.registries.permission = level;
        out
    }
    /// `ResourceOrIdArgument`'s loot tables are the server's: every table the
    /// world plays with, the game's, the content mods' and its packs'.
    pub(in crate::game) fn sync_loot_table_ids(&mut self) {
        let mut ids: Vec<String> = self.items().loot_table_ids().map(str::to_owned).collect();
        ids.sort();
        // The tags an inline `#tag` may name, from the loaded loot data
        // beside the tables. The entry carries the ids too: `ids()` reads
        // an entry's ids ahead of the `loot_tables` list.
        let tags = self.server_loot.get().map_or_else(Vec::new, |loot| {
            horizon_world::loot::LootTags::tag_names(loot.as_ref(), "loot_table")
                .unwrap_or_default()
        });
        let entry = self
            .ui
            .registries
            .by_registry
            .entry("minecraft:loot_table".into())
            .or_default();
        entry.ids.clone_from(&ids);
        entry.tags = tags;
        self.ui.registries.loot_tables = ids;
    }
    /// `ResourceArgument`'s damage types are the server's: the installed
    /// catalog's, vanilla's with the content mods' and the world packs'. A world
    /// opening installs its catalog after [`Self::build_registries`] ran, so
    /// function admission syncs again before it compiles the pack's functions.
    pub(in crate::game) fn sync_damage_type_registry(&mut self) {
        self.ui.registries.damage_types = self
            .health_resources
            .damage
            .entries()
            .map(|(_, d)| d.name.clone())
            .collect();
        self.ui.registries.sync_damage_type_ids();
    }
    /// Registry contents for argument parsing (built when a world opens).
    pub(super) fn build_registries(&mut self) {
        let permission = owner_permission(self.allow_commands());
        let reg = &mut self.ui.registries;
        reg.permission = permission;
        let ids = resource_ids(&self.options.resources);
        // Not the built-in list alone: a rebuild after the packs loaded (the
        // world open's second build, in `load_world_state`) must keep their
        // recipes, so recompute them as the pack sync does.
        self.sync_recipe_registries();
        // The tree in place (a rebuild after it loaded keeps its ids for
        // `/advancement`); the pack sync replaces them on a pack load.
        self.sync_advancement_registries();
        self.sync_loot_table_ids();
        // ResourceOrIdArgument decodes an inline feature while the command is
        // parsed, with the codec and blocks placement uses (the world's live features,
        // installed while it was prepared, before its registries are built).
        self.ui.registries.inline_feature = self.res.behaviours().live_features().map(|features| {
            horizon_client_core::registries::InlineFeatureCheck::new(move |tag| {
                let json = horizon_client::scoreboard::tag_to_json(tag).to_string();
                features
                    .decode_inline(&json)
                    .map(drop)
                    .map_err(|e| e.to_string())
            })
        });
        self.ui.registries.templates = ids.templates.clone();
        self.ui.registries.sounds = self.audio.event_names();
        self.ui.registries.attributes = [
            "armor",
            "armor_toughness",
            "attack_damage",
            "attack_knockback",
            "attack_speed",
            "block_break_speed",
            "block_interaction_range",
            "burning_time",
            "camera_distance",
            "explosion_knockback_resistance",
            "entity_interaction_range",
            "fall_damage_multiplier",
            "flying_speed",
            "follow_range",
            "gravity",
            "jump_strength",
            "knockback_resistance",
            "luck",
            "max_absorption",
            "max_health",
            "mining_efficiency",
            "movement_efficiency",
            "movement_speed",
            "oxygen_bonus",
            "safe_fall_distance",
            "scale",
            "sneaking_speed",
            "spawn_reinforcements",
            "step_height",
            "submerged_mining_speed",
            "sweeping_damage_ratio",
            "tempt_range",
            "water_movement_efficiency",
        ]
        .iter()
        .map(|a| format!("minecraft:{a}"))
        .collect();
        let reg = &mut self.ui.registries;
        let mut items: Vec<String> = self
            .res
            .items()
            .order
            .iter()
            .map(|s| s.to_string())
            .collect();
        items.sort();
        reg.items = items;
        reg.item_tags = self
            .res
            .items()
            .item_tags
            .keys()
            .map(|k| horizon_client::command::args::normalize(k))
            .collect();
        reg.item_tags.sort();
        reg.block_tags = self
            .res
            .items()
            .block_tags
            .keys()
            .map(|k| horizon_client::command::args::normalize(k))
            .collect();
        reg.block_tags.sort();
        reg.blocks = block_properties(&self.pack.assets.registry).into();
        reg.summonable = summonable_entities(&ids.entity_types, self.res.mob_types().keys());
        let mut types = ids.entity_types.clone();
        if types.is_empty() {
            types = reg.summonable.clone();
            types.push("minecraft:player".into());
            types.sort();
        }
        reg.entity_types = types;
        // The mob effect registry: every effect `/effect` and the
        // `mob_effect` resource arguments accept.
        reg.effects = horizon_client::brewing::all_effects()
            .map(|e| horizon_client::brewing::namespaced(e.id).to_owned())
            .collect();
        reg.effects.sort();
        reg.enchantments = ids.enchantments.clone();
        reg.structures = ids.structures.clone();
        reg.biomes = ids.biomes.clone();
        reg.clocks = ids.clocks.clone();
        reg.dimensions = vec![
            "minecraft:overworld".into(),
            "minecraft:the_nether".into(),
            "minecraft:the_end".into(),
        ];
        reg.players = vec![PLAYER_NAME.into()];
        // Timelines of the overworld clock and their time markers.
        self.ui.timelines = ids.timelines.iter().cloned().collect();
        self.ui.markers = ids.markers.iter().cloned().collect();
        // Vanilla's built-in registries (mob effects, components, dialogs...).
        for dir in [&self.options.resources, &self.ui.vanilla_root] {
            if let Some(export) = command_export(dir, self.options.dedicated.is_none()) {
                self.ui.registries.fill_from_exported(&export);
                break;
            }
        }
        // The features the open world can place, its data packs' and mods' among them. Like
        // vanilla's worldgen registries they change with the world, not with `/reload`.
        if self.remote.is_none()
            && let Some(features) = self.res.behaviours().live_features()
        {
            let registries = &mut self.ui.registries.by_registry;
            for registry in [
                "minecraft:worldgen/feature",
                "minecraft:worldgen/placed_feature",
            ] {
                if let Some(ids) = features.registry_ids(registry) {
                    registries.entry(registry.to_owned()).or_default().ids =
                        ids.iter().cloned().collect();
                }
            }
        }
        // After the export: its damage type entry brings vanilla's tags, which the ids join.
        self.sync_damage_type_registry();
        let reg = &mut self.ui.registries;
        // EntitySelectorParser uses the keyed registry in preference to
        // the flat list. Keep the export's tags and vanilla ids in both views.
        let catalog = super::general::general_type_catalog();
        if catalog.len() != 0 {
            let keyed = reg
                .by_registry
                .entry("minecraft:entity_type".into())
                .or_default();
            reg.entity_types.extend(keyed.ids.iter().cloned());
            reg.entity_types
                .extend((0..catalog.len()).map(|slot| catalog.key(slot).to_owned()));
            reg.entity_types.sort_unstable();
            reg.entity_types.dedup();
            keyed.ids.clone_from(&reg.entity_types);
        }
        // Mod-declared attributes (`Registrar::declare_attribute`) join both the
        // flat list and the exported `minecraft:attribute` registry so `/attribute`
        // accepts and completes them.
        let mut mod_attributes: Vec<String> = self
            .motion
            .attributes
            .attributes()
            .map(|(_, attr)| attr.name.clone())
            .filter(|id| !id.starts_with("minecraft:"))
            .collect();
        if !mod_attributes.is_empty() {
            mod_attributes.sort_unstable();
            mod_attributes.dedup();
            let keyed = reg
                .by_registry
                .entry("minecraft:attribute".into())
                .or_default();
            reg.attributes.extend(keyed.ids.iter().cloned());
            reg.attributes.extend(mod_attributes);
            reg.attributes.sort_unstable();
            reg.attributes.dedup();
            keyed.ids.clone_from(&reg.attributes);
        }
        // Native component names were validated and frozen before resources loaded.
        // The same inventory supplies both wire IDs and command components.
        for (_, name) in horizon_protocol::item::custom::entries() {
            if !reg.persistent_components.iter().any(|entry| entry == name) {
                reg.persistent_components.push(name.to_owned());
            }
        }
        reg.timelines = self.ui.timelines.keys().cloned().collect();
        reg.time_markers = self
            .ui
            .markers
            .iter()
            .filter(|(_, m)| m.show)
            .map(|(k, _)| k.clone())
            .collect();
        if let Some(tables) = &self.world_tables {
            let bound = &tables.bound;
            for &kind in horizon_client::lan::data::world::KINDS {
                let ids = bound
                    .files
                    .entries(kind)
                    .map(|(id, _)| id.to_owned())
                    .collect();
                reg.by_registry
                    .entry(format!("minecraft:{kind}"))
                    .or_default()
                    .ids = ids;
            }
            reg.clocks
                .clone_from(&reg.by_registry["minecraft:world_clock"].ids);
            reg.timelines
                .clone_from(&reg.by_registry["minecraft:timeline"].ids);
            reg.time_markers = bound
                .markers
                .values()
                .flatten()
                .filter(|(_, marker)| marker.show)
                .map(|(id, _)| id.clone())
                .collect();
            reg.time_markers.sort();
            reg.time_markers.dedup();
            self.ui.markers = bound
                .markers
                .get(OVERWORLD_CLOCK)
                .into_iter()
                .flatten()
                .map(|(name, marker)| (name.clone(), *marker))
                .collect();
        }
        self.sync_enchantment_registries();
        if self.remote.is_none() {
            self.ui.registries.selector_tokens = super::native_entity_selectors::selector_tokens();
        }
        // After the export, which keys the registry with vanilla's tags.
        self.sync_stat_registries();
        self.sync_pack_tag_ids();
    }
    /// The block the player is looking at, for coordinate suggestions, and
    /// the entity, for entity arguments (ClientSuggestionProvider).
    /// `ClientSuggestionProvider.getRelevantCoordinates` and
    /// `getAbsoluteCoordinates` read `Minecraft.hitResult` only when it is a
    /// block: an entity in front of the block leaves the `~` defaults.
    fn refresh_dynamic_registries(&mut self) {
        let hit = if self.pick_entity_hit().is_some() {
            None
        } else {
            self.pick()
        };
        self.ui.registries.target_block = hit.as_ref().map(|h| h.pos);
        self.ui.registries.target_point =
            hit.map(|h| h.point.map(horizon_core::java_number::format_fixed2));
        self.ui.registries.selected_entities = self.crosshair_entity_uuid().into_iter().collect();
        // ClientPacketListener.getOnlinePlayerNames on a server.
        if let Some(names) = self.remote_online_names() {
            self.ui.registries.players = names;
        }
        // ClientPacketListener.levels(): the level keys of the login packet,
        // data-pack and mod dimensions included.
        if let Some(levels) = self
            .remote
            .as_ref()
            .map(|r| r.levels.clone())
            .filter(|l| !l.is_empty())
        {
            self.ui.registries.dimensions = levels;
        }
        self.ui.registries.custom_completions = self.remote_custom_completions();
        // The sender a mod's own argument completion answers for: this player, whose permission
        // level is `registries.permission`. A server completion sets it from the guest asking
        // (`guest_suggestions`); the console has none.
        self.ui.registries.sender = self
            .remote
            .as_ref()
            .filter(|remote| remote.logged_in && remote.profile != 0)
            .map(|remote| horizon_client_core::registries::CommandSender {
                uuid: remote.profile,
                name: remote.profile_name.clone(),
            });
        // A guest's `/recipe` parses against the server's recipes, which
        // arrive as syncs, not pack loads: refresh them from the synced
        // tables (`recipes()` reads those on a guest).
        if self.remote.is_some() {
            self.sync_recipe_registries();
        }
    }
    /// ServerCommandSuggestionsProvider: the completions of a guest's command.
    /// `TagCommand`'s `tag remove` completes from `getTags`, the tags of the
    /// parsed `targets`, which only the server can resolve and does as the
    /// guest (`EntityArgument.getEntities(c, "targets")`).
    pub(super) fn guest_command_suggestions(
        &mut self,
        conn: u32,
        d: &Dispatcher,
        command: &str,
    ) -> ((usize, usize), Vec<Suggestion>) {
        let parse = d.parse(command, &self.ui.registries);
        let ((start, end), mut suggestions) =
            d.client_suggestions(&parse, command.len(), &self.ui.registries);
        let mut range = (start, end);
        if matches!(
            d.suggests_at(&parse, command.len(), self.ui.registries.permission),
            Some(Suggests::EntityTags)
        ) {
            let (_, at, context) = parse.context.suggestion_context(command.len());
            let at = at.min(command.len());
            let tags = self
                .as_guest(conn, |g| g.tag_suggestion_values(context))
                .unwrap_or_default();
            let tags = tag_suggestions(command, at, &tags);
            if !tags.is_empty() {
                suggestions.extend(tags);
                // `Suggestions.merge`: the word the tags complete, not the
                // empty range an answer-less local list leaves.
                range = (at, command.len());
            }
        }
        (range, suggestions)
    }
    /// `TagCommand.getTags`: every tag of the parsed `targets`, each once.
    pub(in crate::game) fn tag_suggestion_values(&mut self, ctx: &Context) -> Vec<String> {
        let Ok(targets) = self.entities(ctx, "targets", false) else {
            return Vec::new();
        };
        let mut tags: Vec<String> = Vec::new();
        for target in targets {
            for tag in self.tags_of(target) {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
        }
        tags
    }
    /// `ChatComponent.createScreen`: T or / opens the chat with the draft kept
    /// last time, when this method can restore it (a command draft only for
    /// /), else with its prefix.
    pub(super) fn open_chat_method(&mut self, prefix: &str) {
        // handleKeybinds: the number keys select before key.chat and key.command.
        self.select_queued_hotbar();
        let command = prefix == "/";
        let draft = self
            .ui
            .chat_draft
            .as_ref()
            .filter(|d| !command || d.command)
            .map(|d| d.text.clone());
        self.begin_chat_screen(draft.as_deref().unwrap_or(prefix), draft.is_some());
        self.ui.chat_draft_shown = draft.is_some() && self.ui.chat_screen.is_some();
    }
    /// Open the chat box on `initial`; `is_draft` when that text is the saved
    /// draft (`ChatComponent.createScreen`), which draws grey italic until it
    /// is edited.
    pub(super) fn begin_chat_screen(&mut self, initial: &str, is_draft: bool) {
        self.begin_chat_screen_inner(initial, is_draft, false);
    }
    pub(super) fn begin_chat_screen_direct(&mut self, initial: &str, is_draft: bool) {
        self.begin_chat_screen_inner(initial, is_draft, true);
    }
    fn begin_chat_screen_inner(&mut self, initial: &str, is_draft: bool, direct: bool) {
        if self.player.is_none() {
            return;
        }
        self.ui.chat_draft_shown = false;
        self.refresh_dynamic_registries();
        let size = self
            .renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height]);
        let b = HudBatch::new(size, self.settings.gui_scale_inputs());
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        let mut screen = ChatScreen::new(
            &m,
            &c,
            initial,
            is_draft,
            self.ui.chat.recent.len(),
            b.width as i32,
            b.height as i32,
            self.chat_abilities(),
        );
        screen.auto_suggestions = self.settings.auto_suggestions;
        self.ui.chat_screen = Some(screen);
        self.ui.chat_opened = Some(std::time::Instant::now());
        if direct {
            self.apply_screen_with_mod_book(Screen::Chat, None);
        } else {
            self.set_screen(Screen::Chat);
        }
        self.keys.clear();
        self.left = false;
        self.right = false;
        self.capture(false);
    }
    pub(super) fn close_chat(&mut self, reason: ChatExit) {
        // InBedChatScreen.onClose: leaving the screen means getting up; the
        // screen goes once the player has woken (`tick_in_bed_chat`).
        if self.ui.in_bed_chat && self.sleeping.is_some() {
            self.wake_up(false, true);
            return;
        }
        let text = self
            .ui
            .chat_screen
            .as_ref()
            .map_or_else(String::new, |s| s.value().to_owned());
        self.keep_chat_draft(&text, reason);
        self.ui.chat_draft_shown = false;
        self.ui.chat_screen = None;
        self.ui.chat.reset_scroll();
        if self.screen == Screen::Chat {
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
    }
    /// `ChatScreen.removed` with the INTERRUPTED reason (another screen, or
    /// none, took the chat's place): the text left in the box stays the draft.
    pub(super) fn chat_screen_interrupted(&mut self) {
        let text = self
            .ui
            .chat_screen
            .as_ref()
            .map_or_else(String::new, |s| s.value().to_owned());
        self.keep_chat_draft(&text, ChatExit::Interrupted);
        self.ui.chat_draft_shown = false;
        self.ui.chat_screen = None;
        self.ui.chat.reset_scroll();
    }
    /// `ChatScreen.removed`: the text left in the box becomes the draft unless
    /// `shouldDiscardDraft` (closed on purpose without Save Chat Drafts, or
    /// sent); blank text discards the draft. A draft still shown unchanged
    /// stays as it is.
    fn keep_chat_draft(&mut self, text: &str, reason: ChatExit) {
        // During PvP & HUD's chat search the box holds the query: the draft is the text the
        // search put aside, whichever way the chat closed.
        let aside;
        let text = if self.pvp.chat_search {
            self.pvp.chat_search = false;
            aside = std::mem::take(&mut self.pvp.chat_search_aside);
            aside.as_str()
        } else {
            text
        };
        let unchanged =
            self.ui.chat_draft_shown && self.ui.chat_draft.as_ref().is_some_and(|d| d.text == text);
        if should_discard_draft(reason, self.settings.file.bool("saveChatDrafts"))
            || text.trim().is_empty()
        {
            self.ui.chat_draft = None;
        } else if !unchanged {
            self.ui.chat_draft = Some(ChatDraft {
                text: text.to_owned(),
                command: text.starts_with('/'),
            });
        }
    }
    /// `Gui.tick`: a sleeper gets `InBedChatScreen`; when the player has
    /// woken (`onPlayerWokeUp`) it closes, or turns into the plain chat
    /// screen if something was typed.
    pub(super) fn tick_in_bed_chat(&mut self) {
        // Another screen took over the open chat (death, a container the
        // server opened): `ChatScreen.removed` runs with the INTERRUPTED reason.
        if self.screen != Screen::Chat && self.ui.chat_screen.is_some() {
            self.chat_screen_interrupted();
        }
        if self.screen != Screen::Chat {
            self.ui.in_bed_chat = false;
        }
        if self.ui.in_bed_chat {
            if self.sleeping.is_none() {
                self.ui.in_bed_chat = false;
                let text = self
                    .ui
                    .chat_screen
                    .as_ref()
                    .map_or_else(String::new, |s| s.value().to_owned());
                self.close_chat(ChatExit::Interrupted);
                if !text.is_empty() {
                    // InBedChatScreen.onPlayerWokeUp: a new ChatScreen with
                    // the typed text, not a draft.
                    self.begin_chat_screen(&text, false);
                }
            }
        } else if self.sleeping.is_some() && self.screen == Screen::Playing {
            self.begin_chat_screen("", false);
            self.ui.in_bed_chat = self.screen == Screen::Chat;
        }
    }
    /// The Leave Bed button of `InBedChatScreen`: its bounds, laid out once
    /// per build (`ChatLayout`).
    pub(super) fn leave_bed_button(width: f32, height: f32) -> (i32, i32, i32, i32) {
        (width as i32 / 2 - 100, height as i32 - 40, 200, 20)
    }
    /// The Leave Bed button's draws. It registers as a button
    /// (`widgets::record`), so the pad's and the keyboard's focus reach it (the
    /// pad's starts on it) and `horizon-ctl click-button` finds it.
    fn leave_bed_draws(
        m: &Measure,
        mouse: (i32, i32),
        (x, y, w, h): (i32, i32, i32, i32),
    ) -> Vec<horizon_client::screen_draw::Draw> {
        let label = Text::literal(horizon_client::lang::get_or(
            "multiplayer.stopSleeping",
            "Leave Bed",
        ));
        horizon_client::widgets::record(
            &label.plain(),
            [x as f32, y as f32, w as f32, h as f32],
            true,
        );
        let mut button = Vec::new();
        horizon_client::screen_draw::button(
            &mut button,
            m,
            &label,
            x,
            y,
            w,
            h,
            true,
            horizon_client::screen_draw::inside(mouse, x, y, w, h),
            horizon_client::hud_overlays::now_ms(),
        );
        button
    }
    /// `Minecraft.computeChatAbilities`: the Chat option, plus the launcher
    /// and profile restrictions on a multiplayer server. Horizon parses no
    /// `--disableChat` launcher flag, so chat is launcher-allowed (as
    /// `allowsMultiplayer` reads without the `--disableMultiplayer` flag);
    /// the profile's `CHAT_ALLOWED` comes from the fetched account status.
    pub(super) fn chat_abilities(&self) -> ChatAbilities {
        ChatAbilities::compute(
            ChatVisibility::from_option(self.settings.chat_visibility),
            self.is_multiplayer_server(),
            true,
            horizon_client::social::chat_allowed(),
        )
    }
    /// `LocalPlayer.refreshChatAbilities`: the chat widget shows what the
    /// abilities allow now. A fetched profile flag landing mid-session
    /// reaches the receiving filter at once, not only at the next
    /// `apply_settings`; `set_abilities` no-ops while they are unchanged.
    pub(super) fn refresh_chat_abilities(&mut self) {
        let abilities = self.chat_abilities();
        self.ui.chat.set_abilities(&self.gui.atlas.font, abilities);
    }
    /// A chat message from the game (ChatComponent.addServerSystemMessage).
    pub(super) fn system_message(&mut self, text: Text) {
        if let Some(capture) = self.chat_capture.as_mut() {
            capture.push(text);
            return;
        }
        self.system_message_local(text);
    }
    /// `system_message` without the command capture: a line the window
    /// shows itself even while a guest's command output is being captured
    /// for that guest, so the line is not echoed back to them a second
    /// time with the feedback.
    pub(super) fn system_message_local(&mut self, text: Text) {
        // Connected to a server (single player's own included), the chat on
        // screen is the connection's: the game's own messages join it.
        if self.remote.is_some() {
            self.add_chat_line(text, ChatSource::Server);
            return;
        }
        // The Chat option's Hidden level takes the server's messages too.
        self.local_chat_line(text, Some(SYSTEM_INDICATOR), ChatSource::Server);
    }
    /// `ChatComponent.addClientSystemMessage`: a line the client adds itself.
    /// It joins the connection's chat and its history, with the system
    /// marker; the Chat option's server-message filter does not hide it
    /// (`GuiMessageSource.SYSTEM_CLIENT`). Vanilla fires
    /// `ClientChatReceivedEvent` from `ChatListener` for the lines the server
    /// sent, so this path does not tell `client_chat_received`.
    pub(super) fn chat_line(&mut self, text: Text) {
        if self.remote.is_some() {
            self.add_chat_line(text, ChatSource::Client);
        } else {
            self.local_chat_line(text, Some(SYSTEM_INDICATOR), ChatSource::Client);
        }
    }
    /// Adds or replaces a calling mod's tagged client chat line in place.
    /// Outside a mod call it behaves like [`Self::chat_line`].
    pub(super) fn chat_line_tagged(&mut self, tag: &str, text: Text) {
        let Some(owner) = mod_api::content::crash::current_native_mod() else {
            self.chat_line(text);
            return;
        };
        let focused = self.chat_focused();
        let plain = self.remote.is_some().then(|| text.plain());
        if self.ui.chat.replace_keyed(
            &self.gui.atlas,
            owner,
            tag,
            text.clone(),
            self.visual_ticks(),
            focused,
        ) {
            if let Some(plain) = plain {
                self.record_received_chat(plain);
            }
            return;
        }
        self.ui.chat.set_next_key(owner, tag);
        self.chat_line(text);
        self.ui.chat.clear_next_key();
    }
    /// Removes the calling mod's chat lines under `tag` and rewraps chat.
    /// Returns how many messages were removed (0 outside a mod call).
    pub(super) fn chat_remove_tagged(&mut self, tag: &str) -> usize {
        let Some(owner) = mod_api::content::crash::current_native_mod() else {
            return 0;
        };
        let focused = self.chat_focused();
        self.ui
            .chat
            .remove_keyed(&self.gui.atlas, owner, tag, focused)
    }
    /// `ChatComponent.clearMessages`, as a mod asks for it.
    pub(super) fn refresh_chat_display(&mut self) {
        self.ui.chat.redecide();
    }
    /// Asks `client_chat_display` about the messages not asked about yet, and lays the chat
    /// out as answered. With no listener, everything shows as stored.
    fn apply_chat_display(&mut self, focused: bool) {
        use crate::game::api_values::{TryIntoApi, TryIntoEngine};
        if !mod_api::__private::listened(mod_api::HookId::ClientChatDisplay) {
            self.ui.chat.forget_displays(&self.gui.atlas.font, focused);
            return;
        }
        let pending = self.ui.chat.undecided();
        if pending.is_empty() {
            return;
        }
        let decisions = pending
            .into_iter()
            .map(|(id, added, text)| {
                let stored = text
                    .try_into_api()
                    .unwrap_or_else(|_| mod_api::Text::literal(text.plain()));
                let mut display = mod_api::ChatDisplay::new();
                self.native_client_chat_display(mod_api::__private::ClientChatDisplayCall {
                    id,
                    added,
                    text: &stored,
                    display: &mut display,
                });
                let shown = horizon_client::chat::MessageDisplay {
                    hidden: display.hidden,
                    repeats: display.repeats,
                    // A text the boundary refuses leaves the stored one.
                    text: display.text.and_then(|text| text.try_into_engine(&()).ok()),
                    tint: display.tint,
                };
                (id, shown)
            })
            .collect();
        self.ui
            .chat
            .decide(&self.gui.atlas.font, decisions, focused);
    }
    pub(super) fn clear_chat(&mut self, clear_sent: bool) {
        if clear_sent {
            self.ui.chat.clear_with_history();
        } else {
            self.ui.chat.clear();
        }
    }
    /// The game's own clear of the chat: a `client_chat_clear` listener may
    /// keep it. Whether it was cleared.
    pub(super) fn clear_chat_unless_kept(&mut self, clear_sent: bool) -> bool {
        let mut cancel = false;
        if mod_api::__private::listened(mod_api::HookId::ClientChatClear) {
            self.native_client_chat_clear(mod_api::__private::ClientChatClearCall {
                clear_sent,
                cancel: &mut cancel,
            });
        }
        if !cancel {
            self.clear_chat(clear_sent);
        }
        !cancel
    }
    /// `clear_chat_unless_kept` as the world or connection changes: lines kept
    /// from the old one can no longer run commands on the new one.
    pub(super) fn clear_chat_for_new_session(&mut self, clear_sent: bool) {
        if !self.clear_chat_unless_kept(clear_sent) {
            self.ui.chat.retire_server_clicks();
        }
    }
    /// A player's chat line on the window's own chat: a guest's message on
    /// the server's own chat (`HostEvent::Chat`). `ChatListener`
    /// checks `canReceivePlayerMessages` for these, so Commands Only and
    /// Hidden drop them; command feedback (`/list`, `/tp`) is a system
    /// message and takes the system-message permission instead.
    pub(super) fn player_message(&mut self, text: Text) {
        if let Some(capture) = self.chat_capture.as_mut() {
            capture.push(text);
            return;
        }
        // A server's client receives the line as a packet (PlayerChat or
        // DisguisedChat) and filters it there.
        if self.remote.is_none() {
            self.local_chat_line(text, None, ChatSource::Player);
        }
    }
    /// A line on the window's own chat when the Chat option lets `source`
    /// through.
    fn local_chat_line(&mut self, text: Text, indicator: Option<u32>, source: ChatSource) {
        if !self.ui.chat.shows(source) {
            return;
        }
        let focused = self.chat_focused();
        self.ui.chat.add(
            &self.gui.atlas,
            text,
            indicator,
            source,
            self.visual_ticks(),
            focused,
        );
    }
    /// Ctrl+A/C/V/X in the chat's input.
    pub(super) fn chat_shortcut(&mut self, shortcut: horizon_client::clipboard::EditShortcut) {
        self.hud_throttle.invalidate();
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.shortcut(&m, &c, shortcut, &mut self.clipboard);
        }
    }
    /// Keys while the chat screen is open.
    pub(super) fn chat_key(&mut self, event: &KeyEvent) {
        if let Some(shortcut) = self.edit_shortcut(event) {
            self.chat_shortcut(shortcut);
            return;
        }
        let PhysicalKey::Code(key) = event.physical_key else {
            return;
        };
        self.chat_key_code(key, Some(event));
    }
    /// A key that is no edit shortcut: from the window, or only a code (the
    /// control socket, a controller's on-screen keyboard).
    pub(super) fn chat_key_code(&mut self, key: KeyCode, event: Option<&KeyEvent>) {
        self.hud_throttle.invalidate();
        // Tab shows the list with what mods add to the text so far.
        self.ask_chat_suggestions();
        self.ask_command_suggestions();
        // The live modifiers, not `self.keys`: every ModifiersChanged runs
        // sync_toggle, which drops ShiftLeft and ControlLeft from `self.keys`
        // while a screen is open.
        let ctrl = self.has_control_down_with_quirk();
        let shift = self.has_shift_down();
        // PvP & HUD's chat search: Ctrl+F starts and stops it, Enter stops it (sends nothing).
        if self.pvp_chat().search
            && match key {
                KeyCode::KeyF => ctrl,
                KeyCode::Enter | KeyCode::NumpadEnter => self.pvp.chat_search,
                _ => false,
            }
        {
            self.toggle_chat_search();
            return;
        }
        match key {
            // ChatScreen.keyPressed: the chat scrolls a page.
            KeyCode::PageUp | KeyCode::PageDown
                if !self
                    .ui
                    .chat_screen
                    .as_ref()
                    .is_some_and(|s| s.suggestions_visible()) =>
            {
                let n = self.ui.chat.lines_per_page(true) as i32 - 1;
                self.ui
                    .chat
                    .scroll_by(if key == KeyCode::PageUp { n } else { -n }, true);
                return;
            }
            _ => {}
        }
        let Some(mut screen) = self.ui.chat_screen.take() else {
            return;
        };
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        match screen.key(&m, &c, &self.ui.chat.recent, key, shift, ctrl) {
            ChatAction::Close => {
                // Escape: the box still holds its text, which close_chat keeps as the draft
                // (a search's query gives way to the text it put aside: keep_chat_draft).
                self.ui.chat_screen = Some(screen);
                self.close_chat(ChatExit::Intentional);
            }
            ChatAction::Submit(message) => {
                self.submit_chat_line(screen, &message);
            }
            ChatAction::None => {
                // charTyped: the text the key typed.
                if let Some(text) = event.and_then(|e| e.text.as_deref())
                    && self.types_text()
                {
                    screen.type_text(&m, &c, text);
                }
                self.ui.chat_screen = Some(screen);
            }
        }
        self.notify_chat_suggestion_completion();
    }
    fn notify_chat_suggestion_completion(&mut self) {
        if let Some(completion) = self
            .ui
            .chat_screen
            .as_mut()
            .and_then(ChatScreen::take_suggestion_completion)
        {
            self.native_chat_suggestion_applied(
                &completion.original,
                completion.range.0,
                completion.range.1,
                &completion.text,
                &completion.input,
            );
        }
    }
    /// `chat_suggestions`: mods' completions for the plain chat text the box
    /// just worked out its list for (`ChatScreen::take_chat_query`), joined to
    /// that list. With no mod listening nothing is asked or copied.
    fn ask_chat_suggestions(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::ChatSuggestions) {
            return;
        }
        let Some((input, cursor)) = self
            .ui
            .chat_screen
            .as_mut()
            .and_then(ChatScreen::take_chat_query)
        else {
            return;
        };
        let mut suggestions = Vec::new();
        self.native_chat_suggestions(&input, cursor, &mut suggestions);
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.add_chat_suggestions(&input, cursor, suggestions);
        }
    }
    /// `command_suggestions`: mods' completions for the command list a box
    /// just completed (`ChatScreen::take_command_query`), in the chat or the
    /// command block's. With no mod listening nothing is asked or copied.
    pub(super) fn ask_command_suggestions(&mut self) {
        if !mod_api::__private::listened(mod_api::HookId::CommandSuggestions) {
            return;
        }
        if let Some(mut screen) = self.ui.chat_screen.take() {
            self.ask_command_suggestions_of(&mut screen);
            self.ui.chat_screen = Some(screen);
        }
        if let Some(mut block) = self.command_block_screen.take() {
            self.ask_command_suggestions_of(&mut block.command);
            self.command_block_screen = Some(block);
        }
    }
    fn ask_command_suggestions_of(&mut self, screen: &mut ChatScreen) {
        let Some(query) = screen.take_command_query() else {
            return;
        };
        let mut completions = Vec::new();
        self.native_command_suggestions(
            &query.input,
            query.start,
            query.cursor,
            &query.offered,
            &mut completions,
        );
        if completions.is_empty() {
            return;
        }
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        screen.add_command_suggestions(&m, &c, &query.input, query.cursor, completions);
    }
    /// The server's completions for an `ask_server` request
    /// (ClientPacketListener.handleCommandSuggestions).
    pub(super) fn chat_server_suggestions(
        &mut self,
        id: i32,
        range: (usize, usize),
        list: Vec<(String, Option<String>)>,
    ) {
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.server_suggestions(&m, &c, id, range, list);
        }
        self.ask_command_suggestions();
    }
    /// Text typed into the chat box (control socket `chat`).
    pub(super) fn chat_type(&mut self, text: &str) {
        self.hud_throttle.invalidate();
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.type_text(&m, &c, text);
        }
    }
    /// ChatScreen.handleChatInput: the message comes in normalized
    /// (`normalizeChatMessage`: trimmed, whitespace runs collapsed, cut to the
    /// 256 UTF-16 units the packet holds), into history, then as a command or
    /// a chat line. The Chat option's restrictions stop the message here too,
    /// so a control-socket `chat` cannot send what the player's setting hides.
    pub(super) fn handle_chat_input(&mut self, message: &str) {
        let message = normalize_chat_message(message);
        if message.is_empty() || !self.chat_abilities().allows(&message) {
            return;
        }
        self.ui.chat.add_recent(&message);
        if let Some(args) =
            horizon_profiler_args(&message, self.remote.as_ref().map(|r| &r.chat_tree))
        {
            self.profiler_chat(args);
            return;
        }
        // On a server (single player's own included) the server runs it,
        // unless a client mod owns the command.
        if self.remote.is_some() {
            if let Some(command) = message.strip_prefix('/')
                && !self.agent.mods_passed
                && self.client_mod_command(command)
            {
                return;
            }
            self.send_chat_from_screen(&message);
            return;
        }
        if let Some(command) = message.strip_prefix('/') {
            // A native mod's command first.
            if !self.client_mod_command(command) {
                self.run_command(command);
            }
        } else {
            let line = Text::translate(
                "chat.type.text",
                &[
                    self.player_display_name(),
                    Text::untrusted(message.as_str()),
                ],
            );
            let focused = self.chat_focused();
            self.ui.chat.add(
                &self.gui.atlas,
                line,
                None,
                ChatSource::Player,
                self.visual_ticks(),
                focused,
            );
        }
    }
    pub(super) fn chat_scroll(&mut self, amount: f32) {
        let cursor = self.cursor.input();
        let mouse = (cursor.0.floor() as i32, cursor.1.floor() as i32);
        if let Some(screen) = self.ui.chat_screen.as_mut()
            && screen.scroll(mouse, amount as f64)
        {
            return;
        }
        // ChatScreen.mouseScrolled: `hasShiftDown`, either Shift key.
        let shift = self.has_shift_down();
        let amount = amount.clamp(-1.0, 1.0) * if shift { 1.0 } else { 7.0 };
        self.ui.chat.scroll_by(amount as i32, true);
    }
    /// `ChatScreen.mouseDragged`: a drag that began in the input box moves its selection end.
    pub(super) fn chat_drag(&mut self) {
        if self.drag_button != Some(MouseButton::Left) || self.prompt_open() {
            return;
        }
        let x = self.cursor.input().0 as f64;
        let m = Measure(&self.gui.atlas.font);
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.drag(&m, x);
        }
    }
    /// A left button release ends a drag in the chat input box.
    pub(super) fn chat_release(&mut self) {
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.release();
        }
    }
    pub(super) fn chat_click(&mut self) {
        let cursor = self.cursor.input();
        let height = self.renderer.as_ref().map_or(720.0, |r| {
            HudBatch::new(
                [r.config.width, r.config.height],
                self.settings.gui_scale_inputs(),
            )
            .height
        });
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        if self.ui.in_bed_chat && self.sleeping.is_some() {
            let width = self.renderer.as_ref().map_or(1280.0, |r| {
                HudBatch::new(
                    [r.config.width, r.config.height],
                    self.settings.gui_scale_inputs(),
                )
                .width
            });
            let (x, y, w, h) = self
                .built_chat(width, height)
                .map_or_else(|| Self::leave_bed_button(width, height), |l| l.leave_bed);
            if horizon_client::screen_draw::inside((cursor.0 as i32, cursor.1 as i32), x, y, w, h) {
                self.wake_up(false, true);
                return;
            }
        }
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            if screen.click(&m, &c, cursor.0 as f64, cursor.1 as f64) {
                self.notify_chat_suggestion_completion();
                return;
            }
        } else {
            return;
        }
        let style = self
            .ui
            .chat
            .style_at(
                &self.gui.atlas.font,
                height as i32,
                cursor.0 as f64,
                cursor.1 as f64,
            )
            .or_else(|| {
                self.ui.chat.queue_style_at(
                    &self.gui.atlas.font,
                    height as i32,
                    cursor.0 as f64,
                    cursor.1 as f64,
                )
            });
        // PvP & HUD's copy on click: a message where the click has nothing else to do.
        if self.pvp_chat().copy
            && !self.has_shift_down()
            && style.as_ref().is_none_or(|s| s.click.is_none())
            && let Some(message) =
                self.ui
                    .chat
                    .message_at(height as i32, cursor.0 as f64, cursor.1 as f64)
        {
            use horizon_client::clipboard::Clipboard;
            self.clipboard.set(message);
            let copied =
                Text::translate_with_fallback("horizon.chat.copied", "Message copied", &[]);
            self.titles.set_overlay(copied, false);
            return;
        }
        let Some(style) = style else {
            return;
        };
        // ChatScreen.handleComponentClicked: with Shift held only an
        // insertion acts, else only the click event.
        if self.has_shift_down() {
            if let Some(insertion) = style.insertion
                && let Some(screen) = self.ui.chat_screen.as_mut()
            {
                screen.type_text(&m, &c, &insertion);
            }
            return;
        }
        match style.click {
            Some(ClickEvent::CopyToClipboard(value)) => {
                use horizon_client::clipboard::Clipboard;
                self.clipboard.set(&value);
            }
            Some(ClickEvent::OpenFile(path)) => {
                super::packs::open_folder(std::path::Path::new(&path));
            }
            Some(ClickEvent::OpenUrl(url)) => self.click_url(url),
            Some(ClickEvent::SuggestCommand(command)) => {
                if let Some(screen) = self.ui.chat_screen.as_mut() {
                    screen.suggest_command(&m, &c, &command);
                }
            }
            Some(ClickEvent::RunCommand(command)) => self.click_command(&command),
            Some(ClickEvent::Profiler(command)) => {
                if let Some(args) = command
                    .strip_prefix('/')
                    .and_then(super::profile_capture::profiler_args)
                {
                    self.profiler_chat(args);
                }
            }
            // Screen.defaultHandleGameClickEvent: the dialog opens over the
            // screen, and closes back to it.
            Some(ClickEvent::ShowDialog(dialog)) => self.show_dialog_ref(&dialog),
            // Screen.defaultHandleGameClickEvent: custom actions retain chat.
            // ChatScreen.handleComponentClicked: the queue row's internal id
            // shows the next held-back message; other custom ids go on.
            Some(ClickEvent::Custom { id, .. }) if id == QUEUE_EXPAND_ID => {
                self.accept_next_delayed_message();
            }
            Some(ClickEvent::Custom { id, payload }) => {
                if let Some(remote) = &self.remote {
                    remote
                        .session
                        .send_custom_click(&id, payload.map(std::sync::Arc::unwrap_or_clone));
                }
            }
            // Screen.defaultHandleClickEvent: a page link means nothing in chat.
            Some(ClickEvent::ChangePage(_)) | None => {}
        }
    }
    /// `Screen.clickUrlAction`: nothing with Web Links off, else the link
    /// opens, after the confirmation unless Prompt on Links is off.
    pub(super) fn click_url(&mut self, url: String) {
        if !self.settings.chat_links {
            return;
        }
        if self.settings.chat_links_prompt {
            self.open_screen_overlay("link_prompt", |game| {
                game.keys.clear();
                game.link_prompt = Some(url);
            });
        } else {
            super::packs::open_uri(&url);
        }
    }
    /// `ConfirmLinkScreen` (untrusted): the link and its warning over the
    /// chat, answered yes to open it.
    fn link_prompt_layout(
        &self,
        url: &str,
        size: (f32, f32),
    ) -> horizon_client::confirm_screen::Choice {
        let warning = Text::translate("chat.link.warning", &[]).with_color(0xFF_CCCC);
        let message = Text::literal(url)
            .append(Text::literal("\n"))
            .append(warning);
        // ConfirmLinkScreen.addButtons: yes, copy and no, 100 wide each.
        horizon_client::confirm_screen::Choice::new(
            &self.gui.atlas.font,
            size,
            &Text::translate("chat.link.confirm", &[]),
            &message,
            3,
            100.0,
        )
    }
    pub(super) fn draw_link_prompt(&self, batch: &mut HudBatch) {
        let Some(url) = &self.link_prompt else {
            return;
        };
        horizon_client::widgets::cover_frame();
        // ConfirmLinkScreen: the question and the link (its warning is a
        // widget of its own, not narrated).
        horizon_client::widgets::begin_screen(|| {
            super::screen_info::confirm(
                "chat/confirm_link",
                &super::screen_info::tr("chat.link.confirm", &[]),
                url,
            )
        });
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        horizon_client::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, self.player.is_some());
        let labels = [
            Text::translate("gui.yes", &[]),
            Text::translate("chat.copy", &[]),
            Text::translate("gui.no", &[]),
        ];
        let mut layout = self.link_prompt_layout(url, (w, h));
        layout.declare_no(2);
        layout.draw(batch, atlas, self.cursor.pixel(), &labels);
    }
    /// The prompt's answer: the link opens on yes; either way the screen underneath is back.
    pub(super) fn answer_link_prompt(&mut self, yes: bool) {
        if let Some(url) = self.link_prompt.take()
            && yes
        {
            super::packs::open_uri(&url);
        }
        if self.screen == Screen::Playing && !self.screen_over_playing() && self.player.is_some() {
            self.capture(true);
        }
    }
    pub(super) fn link_prompt_click(&mut self) {
        let Some(url) = self.link_prompt.clone() else {
            return;
        };
        let pressed = self
            .link_prompt_layout(&url, self.gui_size())
            .pressed_at(self.cursor.input());
        if let Some(button) = pressed {
            self.audio.play_button_click();
            if button == LINK_COPY {
                // ConfirmLinkScreen.copyToClipboard, then the callback's no.
                use horizon_client::clipboard::Clipboard;
                self.clipboard.set(&url);
            }
            self.answer_link_prompt(button == LINK_YES);
        }
    }
    /// `Screen.clickCommandAction`: run a clicked command as the player
    /// without adding it to the chat history. A client mod's command goes
    /// first, as `ClientPacketListener.sendUnattendedCommand` lets client
    /// commands take it.
    pub(super) fn click_command(&mut self, command: &str) {
        let command = command.strip_prefix('/').unwrap_or(command);
        if self.client_mod_command(command) {
            return;
        }
        if self.remote.is_some() {
            self.send_unattended_command(command);
        } else {
            self.run_command(command);
        }
    }
    /// PvP & HUD's chat search on or off. The box holds the query: what was typed is put aside
    /// when the search starts and comes back when it stops.
    fn toggle_chat_search(&mut self) {
        let typed = self.ui.chat_screen.as_ref().map(|s| s.value().to_owned());
        let next = if self.pvp.chat_search {
            std::mem::take(&mut self.pvp.chat_search_aside)
        } else {
            self.pvp.chat_search_aside = typed.unwrap_or_default();
            String::new()
        };
        self.pvp.chat_search = !self.pvp.chat_search;
        let m = Measure(&self.gui.atlas.font);
        let c = chat_commands(&self.remote, &self.ui.registries);
        if let Some(screen) = self.ui.chat_screen.as_mut() {
            screen.suggest_command(&m, &c, &next);
        }
    }
    /// Whether a mod peeks the chat (`set_chat_peek`).
    pub(super) fn chat_peeked(&self) -> bool {
        self.ui
            .chat_peek
            .iter()
            .any(|owner| owner.is_empty() || mod_api::__private::mod_enabled(owner))
    }
    /// The chat laid out as focused: its screen is open, or a mod peeks it.
    pub(super) fn chat_focused(&self) -> bool {
        self.screen == Screen::Chat || self.chat_peeked()
    }
    /// The chat's scroll, for a client mod's write.
    pub(super) fn set_chat_scroll(&mut self, lines: u32) -> Result<(), mod_api::ChatViewError> {
        if self.player.is_none() {
            return Err(mod_api::ChatViewError::NotInWorld);
        }
        self.ui.chat.set_scroll(lines);
        Ok(())
    }
    /// Leaving a world: every peek switch goes off.
    pub(super) fn end_chat_peek(&mut self) {
        self.ui.chat_peek.clear();
        self.ui.chat.reset_scroll();
    }
    /// The calling mod's peek switch.
    pub(super) fn set_chat_peek(&mut self, peek: bool) -> Result<(), mod_api::ChatViewError> {
        if self.player.is_none() {
            return Err(mod_api::ChatViewError::NotInWorld);
        }
        let owner = mod_api::content::crash::current_native_mod().unwrap_or("");
        let was = self.chat_peeked();
        if peek {
            self.ui.chat_peek.insert(owner);
        } else {
            self.ui.chat_peek.remove(owner);
        }
        if was && !self.chat_focused() {
            self.ui.chat.reset_scroll();
        }
        Ok(())
    }
    /// Chat lines over the HUD (focused while the chat screen is open).
    pub(super) fn draw_chat(&mut self, batch: &mut HudBatch) {
        let focused = self.screen == Screen::Chat;
        let peek = self.chat_peeked();
        let options = self.pvp_chat();
        // Through `pvp_chat()` (a mod point), so a replacement's timestamps/compact apply too.
        self.ui.chat.set_qol(
            &self.gui.atlas,
            ChatQol {
                timestamps: options.timestamps,
                compact: options.compact,
            },
        );
        // A search ends with its option; a chat closed some other way ends it in keep_chat_draft.
        if self.pvp.chat_search && self.ui.chat_screen.is_none() {
            // The chat went without closing (leaving the world): nothing to give back.
            self.pvp.chat_search = false;
            self.pvp.chat_search_aside.clear();
        } else if self.pvp.chat_search && !options.search {
            self.toggle_chat_search();
        }
        let query = self
            .ui
            .chat_screen
            .as_ref()
            .filter(|_| focused && self.pvp.chat_search)
            .map(|s| s.value());
        self.ui.chat.set_search(&self.gui.atlas, query);
        self.ui.chat.search_prompt = focused && self.pvp.chat_search;
        // What mods' `client_chat_display` makes of the messages.
        self.apply_chat_display(focused || peek);
        // `ChatComponent`'s queue row: the messages Chat Delay holds back.
        self.ui.chat.queue = self.chat_queue_len();
        if self.ui.hide_gui && !focused {
            return;
        }
        self.ui.chat.smooth = self.settings.extras.chat_animation;
        self.ui.chat.hide_indicator = !self.settings.extras.chat_indicator;
        // The fractional tick makes the smooth chat extra's slide move every
        // frame; vanilla's fade reads it too.
        let now = self.visual_ticks() as f32 + self.clock.fraction() as f32;
        // NeoForge's `CustomizeGuiOverlayEvent.Chat`: a mod may move the chat's bottom-left
        // corner, and the chat is drawn shifted by as much (`Gui.renderChat`'s translate).
        let (width, height) = (batch.width as i32, batch.height as i32);
        let (home_x, home_y) = (0, height - 40);
        let (mut x, mut y) = (home_x, home_y);
        self.native_customize_chat_overlay(width, height, focused, &mut x, &mut y);
        let offset = [(x - home_x) as f32, (y - home_y) as f32];
        self.ui
            .chat
            .draw_at(batch, &self.gui.atlas, now, focused || peek, offset);
    }
    /// `HoverEvent.EntityTooltipInfo.getTooltipLines`: the name when the
    /// event has one, the entity type and the UUID.
    fn entity_tooltip_lines(entity: &serde_json::Value) -> Vec<(Text, u32)> {
        let mut lines = Vec::new();
        if let Some(name) = entity.get("name") {
            let name = horizon_client::component::to_text(name, &mut |s| Text::literal(s));
            lines.push((name, u32::MAX));
        }
        let id = entity
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let kind = Text::translate(&format!("entity.{}", id.replace(':', ".")), &[]);
        lines.push((
            Text::translate("gui.entity_tooltip.type", &[kind]),
            u32::MAX,
        ));
        if let Some(uuid) = entity.get("uuid").and_then(Self::hover_event_entity_uuid) {
            lines.push((Text::literal(uuid), u32::MAX));
        }
        lines
    }
    /// The UUID of a ShowEntity event: its string, or the int array
    /// `UUIDUtil.CODEC` writes (most significant word first).
    fn hover_event_entity_uuid(v: &serde_json::Value) -> Option<String> {
        if let Some(s) = v.as_str() {
            return Some(s.to_owned());
        }
        let words = v.as_array().filter(|w| w.len() == 4)?;
        let mut bits = 0u128;
        for w in words {
            bits = (bits << 32) | u128::from(w.as_i64()? as u32);
        }
        Some(horizon_protocol::crypto::uuid_string(bits))
    }
    /// The open chat's links, its row of held-back messages and, with copy on click, its
    /// messages are focus targets, named by their text: the chat box registers, so a controller
    /// has no crosshair here to press them with (`Chat::press_targets`). Rows, as the
    /// suggestions are: text has no highlighted sprite, and a focused row gets the outline.
    /// One whose middle Leave Bed, the suggestions or the box cover is none: a press there is
    /// theirs (`chat_click`). One only partly under them stays, pressed at its middle.
    fn register_chat_log_targets(&self, height: i32) {
        use horizon_client::widgets::{self, Kind};
        let font = &self.gui.atlas.font;
        let copy = self.pvp_chat().copy;
        let leave_bed = self.leave_bed_rect();
        let screen = self.ui.chat_screen.as_ref();
        for target in self.ui.chat.press_targets(font, height, copy) {
            let [x, y, w, h] = target.rect;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            let bed = leave_bed.is_some_and(|[bx, by, bw, bh]| {
                (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y)
            });
            if bed || screen.is_some_and(|s| s.takes_click(x.into(), y.into())) {
                continue;
            }
            widgets::record_as(&target.text, target.rect, true, Kind::Row);
            widgets::target_as(target.rect, Kind::Row);
            widgets::outlined_by(target.rect, target.outline);
        }
    }
    /// The Leave Bed button's bounds while the chat is the sleeper's (`InBedChatScreen`).
    pub(super) fn leave_bed_rect(&self) -> Option<[f32; 4]> {
        if !(self.ui.in_bed_chat && self.sleeping.is_some()) {
            return None;
        }
        let (w, h) = self.gui_size();
        let (x, y, w, h) = self
            .built_chat(w, h)
            .map_or_else(|| Self::leave_bed_button(w, h), |l| l.leave_bed);
        Some([x as f32, y as f32, w as f32, h as f32])
    }
    pub(super) fn draw_chat_screen(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        // A change no key was pressed after (a click, a paste, the chat opening
        // on a draft) reaches mods by the next frame.
        self.ask_chat_suggestions();
        self.ask_command_suggestions();
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let chat = self.gui_layer("minecraft:chat", batch, |g, batch| g.draw_chat(batch));
        // The mod layers above the chat, under the screen's own widgets.
        self.end_hud_layers(batch);
        // A mod that hid the chat's layer hid its links with it.
        if chat.is_some() {
            self.register_chat_log_targets(batch.height as i32);
        }
        let Some(mut screen) = self.ui.chat_screen.take() else {
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            return;
        };
        // ChatScreen.updateNarrationState: the restricted prompt is
        // `displayMode.showRestrictedPrompt`, the abilities' restrictions.
        let in_bed = self.ui.in_bed_chat && self.sleeping.is_some();
        horizon_client::widgets::begin_screen(|| {
            super::screen_info::chat(
                in_bed,
                screen.value(),
                screen.abilities.any_restriction(),
                &super::screen_info::tr,
            )
        });
        // The build made the box at this size (`ChatScreen.resize`).
        let m = Measure(&self.gui.atlas.font);
        // Options.getBackgroundColor(Integer.MIN_VALUE).
        let background = if self.settings.file.bool("backgroundForChatOnly") {
            i32::MIN
        } else {
            self.settings.text_background(0.0) as i32
        };
        let mouse = self.cursor.pixel_i32();
        let blink = self
            .ui
            .chat_opened
            .map_or(0, |t| t.elapsed().as_millis() as u64);
        let draws = screen.draw(&m, mouse, blink, background);
        self.ui.chat_screen = Some(screen);
        let tooltip = horizon_client::screen_draw::paint(batch, &self.gui.atlas, &draws);
        if in_bed {
            let (w, h) = (batch.width, batch.height);
            let rect = self
                .built_chat(w, h)
                .map_or_else(|| Self::leave_bed_button(w, h), |l| l.leave_bed);
            let button = Self::leave_bed_draws(&m, mouse, rect);
            let _ = horizon_client::screen_draw::paint(batch, &self.gui.atlas, &button);
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        horizon_client::screen_draw::paint_tooltip(batch, &self.gui.atlas, &draws, tooltip);
        // The hovered message part's tooltip (`renderComponentHoverEffect`),
        // or the text of the message tag under the cursor.
        let height = batch.height as i32;
        let (cx, cy) = (f64::from(cursor.0), f64::from(cursor.1));
        // handleTagIcon: the chat-modified icons over the cursor or its message.
        let (tag_tooltip, tag_icons) =
            self.ui
                .chat
                .focused_tags(&self.gui.atlas.font, height, cx, cy);
        horizon_client::hud_layout::paint(batch, &self.gui.atlas, &tag_icons);
        let style = self
            .ui
            .chat
            .style_at(&self.gui.atlas.font, height, cx, cy)
            .or_else(|| {
                self.ui
                    .chat
                    .queue_style_at(&self.gui.atlas.font, height, cx, cy)
            });
        if let Some(style) = style {
            // ActiveTextCollector.ClickableStyleFinder: a click event, or an
            // insertion while Shift is held (ChatScreen.includeInsertions).
            if style.click.is_some() || (style.insertion.is_some() && self.has_shift_down()) {
                horizon_client::widgets::request_cursor(
                    horizon_client::widgets::Cursor::PointingHand,
                );
            }
            self.component_hover_effect(batch, &style, cursor);
        } else if let Some(tag) = &tag_tooltip {
            // The message tag's text, split at 210.
            let lines = self.wrapped_rows(tag, 210);
            self.draw_tooltip_lines(batch, &lines, cursor.0, cursor.1);
        }
    }
    /// `GuiGraphicsExtractor.componentHoverEffect`: the hover of the text component under the
    /// cursor at `at`, as the chat, a book and a dialog draw it. `component_hover` is asked
    /// first and may cancel it. Then a text hover is split at half the screen's width (at
    /// least 200), an item hover draws its stack's tooltip, and an entity hover its name, type
    /// and UUID while advanced tooltips are on.
    pub(super) fn component_hover_effect(
        &mut self,
        batch: &mut HudBatch,
        style: &horizon_client::text::Style,
        at: (f32, f32),
    ) {
        if self.component_hover_canceled(batch, style, at) {
            return;
        }
        if let Some(hover) = &style.hover {
            let wrap = (batch.width as i32 / 2).max(200);
            let lines = self.wrapped_rows(hover, wrap);
            self.draw_tooltip_lines(batch, &lines, at.0, at.1);
        } else if let Some(stack) = style
            .hover_item
            .as_deref()
            .and_then(horizon_client::item_data::stack_from_hover)
            .filter(|s| self.items().get(&s.item).is_some())
        {
            self.draw_unsplit_stack_tooltip(batch, &stack, at.0, at.1);
        } else if let Some(entity) = style
            .hover_entity
            .as_deref()
            .filter(|_| self.settings.file.bool("advancedItemTooltips"))
        {
            // A ShowEntity tooltip only with advanced tooltips on.
            let lines = Self::entity_tooltip_lines(entity);
            self.draw_tooltip_lines(batch, &lines, at.0, at.1);
        }
    }
    /// `component_hover`, only while a mod listens: true when a mod cancelled the hover.
    fn component_hover_canceled(
        &self,
        batch: &mut HudBatch,
        style: &horizon_client::text::Style,
        at: (f32, f32),
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ComponentHover) {
            return false;
        }
        let Some(hover) = horizon_client_lib::api_text::style_hover(style) else {
            return false;
        };
        let mut cancel = false;
        let mut draw = super::host::draw::GameDrawContext::new(self, batch);
        self.native_component_hover(mod_api::__private::ComponentHoverCall {
            draw: &mut draw,
            hover: &hover,
            x: at.0 as i32,
            y: at.1 as i32,
            cancel: &mut cancel,
        });
        cancel
    }
    /// `Font.split`: a tooltip text wrapped at `width`, one white row per line.
    pub(super) fn wrapped_rows(&self, text: &Text, width: i32) -> Vec<(Text, u32)> {
        let split = self
            .gui
            .atlas
            .font
            .split(&text.resolve_legacy(), width as f32);
        split.into_iter().map(|row| (row, u32::MAX)).collect()
    }
    /// Command suggestions include the world's currently named random sequences.
    pub(super) fn suggestion_registries(&mut self) -> &mut Registries {
        self.ui.registries.random_sequences = self.rand_sequences.ids();
        &mut self.ui.registries
    }
    /// Advance every registered clock (ServerClockManager.init makes one per
    /// WORLD_CLOCK element and tick ticks them all) when `advance_time` allows
    /// it: each at its own rate, unless paused. The active clock's total is World.day_time.
    pub(super) fn advance_clock(&mut self) {
        self.sky_darken_memo.set(None);
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ADVANCE_TIME)
        {
            // The rule may have just been turned off: tell the guests the clock stopped.
            self.sync_hub_clocks();
            return;
        }
        for name in world_clock_names(
            self.ui.registries.ids("minecraft:world_clock"),
            &self.ui.command_clocks,
            self.active_clock(),
        ) {
            // A dimension type with a held time runs on a clock that stands still at it.
            if horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(&name).is_some() {
                continue;
            }
            let state = self.command_clock_state(&name);
            if state.paused {
                continue;
            }
            state.partial += state.rate;
            let whole = state.partial.floor();
            state.partial -= whole;
            let total = self.command_clock_time(&name) + whole as i64;
            self.set_command_clock_time(&name, total);
        }
        self.sync_hub_clocks();
    }
    /// The clock `World.day_time` follows (`UiState::active_clock`).
    pub(in crate::game) fn active_clock(&self) -> &str {
        if self.ui.active_clock.is_empty() {
            OVERWORLD_CLOCK
        } else {
            &self.ui.active_clock
        }
    }
    /// `ServerClockManager.getTotalTicks` of `clock`: the active one's is the world's day time,
    /// another's the table's (0 for a clock the world has not met), and a clock a level's type
    /// holds at a time is always that time.
    pub(in crate::game) fn command_clock_time(&self, clock: &str) -> i64 {
        if let Some(time) =
            horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock)
        {
            return time;
        }
        clock_total(
            clock,
            self.active_clock(),
            self.world.day_time,
            self.world.end_clock,
            &self.ui.command_clocks,
        )
    }
    /// Every clock this world has met with its total, for a loot roll's `time_check`.
    pub(in crate::game) fn loot_clocks(&self) -> Vec<(String, i64)> {
        [self.active_clock(), "minecraft:the_end"]
            .into_iter()
            .chain(self.ui.command_clocks.keys().map(String::as_str))
            .map(|clock| (clock.to_owned(), self.command_clock_time(clock)))
            .collect()
    }
    /// The named clock's total the sky samples a timeline on: a remote
    /// client's `ClientClockManager` total, else the integrated server's.
    pub(in crate::game) fn named_clock_time(&self, clock: &str) -> i64 {
        if let Some(time) =
            horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock)
        {
            return time;
        }
        match &self.remote {
            Some(remote) => remote.clock_time_by_name(clock),
            None => self.command_clock_time(clock),
        }
    }
    pub(in crate::game) fn set_command_clock_time(&mut self, clock: &str, total: i64) {
        // A held time is the dimension type's, not the world's: `/time` and a clock's tick
        // leave it where it is.
        if horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock).is_some() {
            return;
        }
        if clock == "minecraft:the_end" {
            self.world.end_clock = total;
        }
        if clock == self.active_clock() {
            self.world.day_time = total;
        } else {
            self.ui
                .command_clocks
                .entry(clock.to_owned())
                .or_default()
                .0 = total;
        }
    }
    /// `ServerClockManager.getInstance`: the rate, partial tick and pause of `clock`.
    pub(in crate::game) fn command_clock_state(&mut self, clock: &str) -> &mut WorldClock {
        if clock == OVERWORLD_CLOCK {
            &mut self.ui.clock
        } else if clock == "minecraft:the_end" {
            &mut self.ui.end_clock
        } else {
            &mut self
                .ui
                .command_clocks
                .entry(clock.to_owned())
                .or_default()
                .1
        }
    }
    /// The clock the day time of `dim`'s level follows: its dimension type's default clock, else
    /// the Overworld's.
    pub(in crate::game) fn level_clock_name(&self, dim: crate::game::Dim) -> String {
        self.dimension_type_of(dim)
            .default_clock
            .clone()
            .unwrap_or_else(|| OVERWORLD_CLOCK.to_owned())
    }
    /// What the LAN hub's time packets need: the Overworld's total while `World.day_time` follows
    /// another clock, that clock with its rate, and every known world clock's full-sync state
    /// (`ServerClockInstance.packNetworkState`).
    pub(in crate::game) fn sync_hub_clocks(&mut self) {
        if self.lan.is_none() {
            return;
        }
        let advancing = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ADVANCE_TIME);
        let synced = collect_hub_clocks(
            self.active_clock(),
            self.world.day_time,
            self.world.end_clock,
            self.ui.clock,
            self.ui.end_clock,
            &self.ui.command_clocks,
            self.ui.registries.ids("minecraft:world_clock"),
            advancing,
        );
        if let Some(host) = self.lan.as_mut() {
            host.hub.overworld_partial = synced.overworld_partial;
            host.hub.end_partial = synced.end_partial;
            host.hub.overworld_day = synced.overworld_day;
            host.hub.level_clock = synced.level_clock;
            host.hub.clocks = synced.clocks;
        }
    }
    /// A `/time` mutation of a clock instance (`ServerClockManager.modifyClock`):
    /// refresh what the hub would tell and bump its clock revision for the next
    /// publication to each audience, partial resets included — the jump threshold
    /// in `sync_world` alone would swallow a reset whose total barely moved.
    pub(in crate::game) fn note_clock_mutation(&mut self) {
        self.sky_darken_memo.set(None);
        self.sync_hub_clocks();
        if let Some(host) = self.lan.as_mut() {
            host.hub.clock_revision = host.hub.clock_revision.wrapping_add(1);
        }
    }
    /// Makes `to` the clock `World.day_time` follows, as the level entered has it as its default
    /// clock: the clock that was followed keeps its total in the table. Returns the total
    /// `World.day_time` takes.
    pub(in crate::game) fn switch_clock(&mut self, to: &str) -> i64 {
        let from = self.active_clock().to_owned();
        if from == to {
            return self.world.day_time;
        }
        // A level whose type holds its time answers that time, whatever the table holds.
        if let Some(time) = horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(to) {
            let total = self.world.day_time;
            if from == "minecraft:the_end" {
                self.world.end_clock = total;
            }
            self.ui.command_clocks.entry(from).or_default().0 = total;
            self.ui.active_clock = to.to_owned();
            return time;
        }
        let total = self.world.day_time;
        if from == "minecraft:the_end" {
            self.world.end_clock = total;
        }
        self.ui.command_clocks.entry(from).or_default().0 = total;
        self.ui.active_clock = to.to_owned();
        if to == "minecraft:the_end" {
            self.world.end_clock
        } else {
            self.ui.command_clocks.entry(to.to_owned()).or_default().0
        }
    }
    /// `ServerClockInstance.packNetworkState`: the rate players' clients
    /// advance the overworld clock at, 0 while it is paused (`/time pause`)
    /// or `advance_time` is off.
    pub(super) fn network_clock_rate(&self) -> f32 {
        if self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ADVANCE_TIME)
            && !self.ui.clock.paused
        {
            self.ui.clock.rate
        } else {
            0.0
        }
    }
    /// The engine-side rule values (block behaviour and health).
    pub(super) fn level_rules(&self) -> horizon_world::level::GameRules {
        let r = &self.ui.rules;
        horizon_world::level::GameRules {
            water_source_conversion: r
                .bool_at(horizon_client::gamerules::vanilla::WATER_SOURCE_CONVERSION),
            lava_source_conversion: r
                .bool_at(horizon_client::gamerules::vanilla::LAVA_SOURCE_CONVERSION),
            random_tick_speed: r.int_at(horizon_client::gamerules::vanilla::RANDOM_TICK_SPEED),
            block_drops: r.bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS),
            mob_griefing: r.bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
            max_snow_accumulation_height: r
                .int_at(horizon_client::gamerules::vanilla::MAX_SNOW_ACCUMULATION_HEIGHT),
            spawn_mobs: r.bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS),
            spawn_monsters: r.bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS),
            fire_spread_radius_around_player: r
                .int_at(horizon_client::gamerules::vanilla::FIRE_SPREAD_RADIUS_AROUND_PLAYER),
            spread_vines: r.bool_at(horizon_client::gamerules::vanilla::SPREAD_VINES),
            tnt_explodes: r.bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        }
    }
    /// Apply rules mirrored in other state (natural regeneration, difficulty).
    pub(super) fn sync_rules(&mut self) {
        self.world.health_rules.natural_regeneration = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::NATURAL_HEALTH_REGENERATION);
        // Player.isInvulnerableTo: the damage-type rules.
        self.world.health_rules.drowning_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::DROWNING_DAMAGE);
        self.world.health_rules.fall_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::FALL_DAMAGE);
        self.world.health_rules.fire_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::FIRE_DAMAGE);
        self.world.health_rules.freeze_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::FREEZE_DAMAGE);
        horizon_client::mobs::sulfur_cube::set_tnt_explodes(
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        );
        use horizon_world::food::Difficulty;
        self.world.health_rules.difficulty = match self.ui.difficulty {
            0 => Difficulty::Peaceful,
            1 => Difficulty::Easy,
            3 => Difficulty::Hard,
            _ => Difficulty::Normal,
        };
    }
    /// `ServerClockManager.ServerClockInstance.loadFrom`: restore the existing
    /// Overworld state when a world opens; clear the other command-state cache.
    /// The carrier store's open-time state settles here too, before the
    /// first tick and any player: a refusal fails the open.
    pub(super) fn load_world_state(&mut self) -> crate::Result<()> {
        self.ui.dispatcher = SessionDispatcher(Arc::new(
            horizon_client::command::vanilla::session_dispatcher(
                &self.level.rule_registry,
                &self.level.enabled_features,
            ),
        ));
        self.restore_native_commands();
        self.ui.clock = WorldClock::default();
        self.ui.end_clock = WorldClock::default();
        self.ui.command_clocks.clear();
        // PrimaryLevelData: the difficulty comes back from level.dat's difficulty_settings.
        self.ui.difficulty = self.level.difficulty_id();
        self.ui.active_clock = OVERWORLD_CLOCK.to_owned();
        if let Ok(bytes) = std::fs::read(self.world_root.join("data/minecraft/world_clocks.dat"))
            && let Ok(raw) = horizon_world::compression::Compression::Gzip.decode(&bytes, 1 << 20)
            && let Ok((root, _)) =
                horizon_core::nbt::read_named(&raw, horizon_core::nbt::Limits::default())
            && let Some(horizon_core::nbt::Tag::Compound(clocks)) = root.tag.get("data")
        {
            use horizon_core::nbt::Tag;
            for (name, c) in clocks {
                let mut state = WorldClock::default();
                if let Some(Tag::Float(r)) = c.get("rate") {
                    state.rate = f32::from_bits(*r);
                }
                if let Some(Tag::Float(p)) = c.get("partial_tick") {
                    state.partial = f32::from_bits(*p);
                }
                if let Some(Tag::Byte(p)) = c.get("paused") {
                    state.paused = *p != 0;
                }
                let total = match c.get("total_ticks") {
                    Some(Tag::Long(t)) => *t,
                    _ => 0,
                };
                let name = name.to_string_lossy();
                if name == OVERWORLD_CLOCK {
                    self.ui.clock = state;
                } else if name == "minecraft:the_end" {
                    self.ui.end_clock = state;
                } else {
                    self.ui.command_clocks.insert(name, (total, state));
                }
            }
        }
        // The level the world opens in follows its own default clock; the Overworld's total
        // (level.dat's day time, already in World.day_time) goes to the table.
        let clock = self.level_clock_name(self.dim);
        self.world.day_time = self.switch_clock(&clock);
        self.sync_hub_clocks();
        self.clear_chat_for_new_session(false);
        self.build_registries();
        self.load_scoreboard();
        // `ServerClockManager.init`: one instance per registered world clock,
        // loaded above where the save had it; the rest start at 0 here and
        // tick from the first tick, never-met clocks included.
        for name in self.ui.registries.ids("minecraft:world_clock").to_vec() {
            if name != OVERWORLD_CLOCK && name != "minecraft:the_end" {
                self.ui.command_clocks.entry(name).or_default();
            }
        }
        // The world opens with its test instances (`Registries.TEST_INSTANCE`).
        self.snapshot_test_defs()?;
        self.sync_rules();
        self.carrier_world_opened()
    }
    /// Save the clock beside level.dat (Level.write saves the game rules: a
    /// second writer of game_rules.dat could leave it with the rules loaded
    /// when the world opened).
    pub(super) fn save_world_state(&mut self) {
        if self.world_root.as_os_str().is_empty() {
            return;
        }
        use horizon_core::nbt::Tag;
        // Every clock the world has met is saved; the fields of a clock Horizon does not model
        // stay as saved, and (like vanilla's codec) rate, partial tick and pause are omitted
        // while they have their defaults.
        let path = self.world_root.join("data/minecraft/world_clocks.dat");
        let existing = horizon_client::save::read_dat(&path);
        let mut data = match existing.as_ref().and_then(|r| r.get("data")) {
            Some(d @ Tag::Compound(_)) => d.clone(),
            _ => Tag::Compound(Default::default()),
        };
        let mut clocks = vec![(
            OVERWORLD_CLOCK.to_owned(),
            self.command_clock_time(OVERWORLD_CLOCK),
            self.ui.clock,
        )];
        clocks.push((
            "minecraft:the_end".to_owned(),
            self.command_clock_time("minecraft:the_end"),
            self.ui.end_clock,
        ));
        for (name, (_, state)) in &self.ui.command_clocks {
            if name != OVERWORLD_CLOCK && name != "minecraft:the_end" {
                clocks.push((name.clone(), self.command_clock_time(name), *state));
            }
        }
        for (name, total, c) in clocks {
            let mut clock = match data.get(&name) {
                Some(c @ Tag::Compound(_)) => c.clone(),
                _ => Tag::Compound(Default::default()),
            };
            if let Tag::Compound(map) = &mut clock {
                map.insert("total_ticks".into(), Tag::Long(total));
                for (key, value, default) in [
                    (
                        "partial_tick",
                        Tag::Float(c.partial.to_bits()),
                        c.partial == 0.0,
                    ),
                    ("rate", Tag::Float(c.rate.to_bits()), c.rate == 1.0),
                    ("paused", Tag::Byte(i8::from(c.paused)), !c.paused),
                ] {
                    if default {
                        map.remove(&key.into());
                    } else {
                        map.insert(key.into(), value);
                    }
                }
            }
            if let Tag::Compound(map) = &mut data {
                map.insert(name.as_str().into(), clock);
            }
        }
        let root = Tag::compound([
            ("data", data),
            ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
        ]);
        if let Err(e) = horizon_client::save::write_dat(&path, root) {
            log::warn!("the world clocks were not written: {e}");
        }
    }
    /// F1 hides the HUD (see `hud`); the screenshot key still works.
    pub(super) fn toggle_hide_gui(&mut self) {
        self.ui.toggle_hide_gui();
    }
    /// F2: ScreenShot.grab into `screenshots/` with vanilla's file name.
    pub(super) fn take_screenshot(&mut self) -> Option<std::path::PathBuf> {
        if self.screenshot_sequence.is_some() {
            return None;
        }
        let dir = horizon_client::logging::player_dir().join("screenshots");
        if std::fs::create_dir_all(&dir).is_err() {
            return None;
        }
        let name = screenshot_name(&dir, &self.ui.screenshot_messages);
        let renderer = self.renderer.as_mut()?;
        let path = dir.join(name);
        // A second shortcut before rendering replaces the queued frame. Release
        // that request's name: no readback will arrive to finish it.
        if let Some(replaced) = renderer.screenshot.as_ref() {
            self.ui.screenshot_messages.retain(|p| *p != replaced.path);
        }
        renderer.screenshot = Some(horizon_client::gfx::ScreenshotRequest {
            path: path.clone(),
            size: None,
            scaled: true,
            background: true,
        });
        self.ui.screenshot_messages.push(path.clone());
        Some(path)
    }
    /// `Minecraft.handleGlobalKeyPress`'s screenshot branch: the
    /// `key.screenshot` mapping (F2 by default) takes the picture before a
    /// screen or a text box sees the key, and the debug modifier suppresses it.
    pub(super) fn screenshot_shortcut(&mut self, key: KeyCode, repeat: bool) -> bool {
        if repeat
            || horizon_client::keybinds::key_name(key)
                != Some(self.settings.keys.get("key.screenshot"))
        {
            return false;
        }
        self.screenshot_action()
    }
    /// key.screenshot from any device: not while F3 is down, where F3+F2 is a
    /// debug key.
    pub(super) fn screenshot_action(&mut self) -> bool {
        if self.debug_keys.modifier_down {
            return false;
        }
        let _ = self.take_screenshot();
        true
    }
    /// Readback is complete: fire the client hook, then save the image it left.
    pub(super) fn save_screenshot(
        &mut self,
        mut pending: horizon_client::gfx::PendingScreenshot,
    ) -> Option<std::result::Result<[u32; 2], String>> {
        if self.options.agent_session.is_some() {
            pending.no_replace = true;
        }
        if !self.ui.screenshot_messages.contains(&pending.path) {
            if !pending.background {
                return Some(pending.save().map_err(|e| e.to_string()));
            }
            self.ui
                .screenshot_writes
                .push(super::screenshot_writer::ScreenshotWrite::start(
                    pending, None, None, false,
                ));
            return None;
        }
        let at = self
            .ui
            .screenshot_messages
            .iter()
            .position(|p| *p == pending.path)
            .unwrap();
        let mut file_name = pending
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut message = None;
        let mut cancel = false;
        let hook = super::native_screenshot_request::HookRunning::start(&self.ui.screenshot_hook);
        self.native_screenshot(
            pending.image_mut(),
            &mut file_name,
            &mut message,
            &mut cancel,
        );
        drop(hook);
        let by_mod = self
            .ui
            .mod_screenshot
            .take_if(|path| *path == pending.path)
            .is_some();
        if cancel {
            self.ui.screenshot_messages.remove(at);
            // A listener that cancels with an empty message took the pixels for itself (an in-memory capture
            // started by `request_screenshot`): it writes no file and posts no line.
            if let Some(line) = screenshot_cancel_line(message) {
                self.post_screenshot_chat(line);
            }
            return None;
        }
        if by_mod {
            // Charged before the writer starts, at no less than the minimum, so a hook that
            // shrinks the image can't make captures free.
            let charge =
                super::native_screenshot_request::mod_screenshot_charge(pending.raw_bytes());
            if !super::native_screenshot_request::within_budget(
                self.ui.mod_screenshot_bytes,
                charge,
            ) {
                self.ui.screenshot_messages.remove(at);
                self.post_screenshot_chat(Text::translate(
                    "screenshot.failure",
                    &[Text::literal(
                        "mod screenshots have used this session's budget",
                    )],
                ));
                return None;
            }
            pending.no_replace = true;
            self.ui.mod_screenshot_bytes += charge;
        }
        let root = horizon_client::logging::player_dir().join("screenshots");
        self.ui
            .screenshot_writes
            .push(super::screenshot_writer::ScreenshotWrite::start(
                pending,
                Some((root, file_name)),
                message,
                true,
            ));
        None
    }
    /// After a frame: report a finished F2 screenshot in chat.
    pub(super) fn finish_screenshot(
        &mut self,
        result: &std::result::Result<[u32; 2], String>,
        message: Option<Text>,
    ) {
        if self.ui.screenshot_messages.is_empty() {
            return;
        }
        let path = self.ui.screenshot_messages.remove(0);
        let message = match result {
            Ok(_) => {
                log::info!("Saved screenshot to {}", path.display());
                message.unwrap_or_else(|| screenshot_saved_line(&path, None))
            }
            Err(e) => Text::translate("screenshot.failure", &[Text::literal(e.clone())]),
        };
        self.post_screenshot_chat(message);
    }

    fn post_screenshot_chat(&mut self, message: Text) {
        let focused = self.chat_focused();
        self.ui.chat.add(
            &self.gui.atlas,
            message,
            None,
            ChatSource::Client,
            self.visual_ticks(),
            focused,
        );
    }
}

/// The chat line for a saved screenshot: vanilla's, linking the file, or with its HDR copy
/// (`hdr`) Horizon's, linking both.
pub(super) fn screenshot_saved_line(path: &std::path::Path, hdr: Option<&std::path::Path>) -> Text {
    let link = |path: &std::path::Path| {
        Text::styled(
            path.file_name().unwrap_or_default().to_string_lossy(),
            Style {
                underlined: Some(true),
                click: Some(ClickEvent::OpenFile(path.to_string_lossy().into_owned())),
                ..Style::default()
            },
        )
    };
    match hdr {
        Some(hdr) => Text::translate("horizon.screenshot.success_hdr", &[link(path), link(hdr)]),
        None => Text::translate("screenshot.success", &[link(path)]),
    }
}

/// `ScreenshotEvent.getCancelMessage`: the listener's line, or the default reason. An empty literal is
/// no line at all: a mod that took the pixels for itself leaves nothing in chat.
pub(super) fn screenshot_cancel_line(message: Option<Text>) -> Option<Text> {
    // The empty literal itself, by component: `Text` compares by rendered spans, which would also take a
    // translation or other component that happens to render to nothing.
    let empty = Text::literal("").component();
    if message.as_ref().is_some_and(|m| m.component() == empty) {
        return None;
    }
    Some(message.unwrap_or_else(|| {
        Text::translate(
            "screenshot.failure",
            &[Text::translate("horizon.screenshot.canceled", &[])],
        )
    }))
}
/// `yyyy-MM-dd_HH.mm.ss[_n].png` (Util.getFilenameFormattedDateTime, in local time).
pub fn screenshot_name(dir: &std::path::Path, pending: &[std::path::PathBuf]) -> String {
    // Util.getFilenameFormattedDateTime: the local date and time.
    let base = chrono::Local::now().format("%Y-%m-%d_%H.%M.%S").to_string();
    let mut n = 1;
    loop {
        let name = if n == 1 {
            format!("{base}.png")
        } else {
            format!("{base}_{n}.png")
        };
        let path = dir.join(&name);
        if !path.exists() && !pending.contains(&path) {
            return name;
        }
        n += 1;
    }
}

/// `IntegratedServer.getProfilePermissions` for the owner: `OWNER` (4) when
/// commands are allowed, else `ALL` (0).
fn owner_permission(allow_commands: bool) -> u8 {
    if allow_commands { 4 } else { 0 }
}

/// `ConfirmLinkScreen`'s buttons, left to right: yes, copy, no.
const LINK_YES: usize = 0;
const LINK_COPY: usize = 1;

struct HubClockSync {
    overworld_day: Option<i64>,
    level_clock: Option<(String, f32, f32)>,
    overworld_partial: f32,
    end_partial: f32,
    clocks: BTreeMap<String, (i64, f32, f32)>,
}

fn world_clock_names(
    registered: &[String],
    command_clocks: &BTreeMap<String, (i64, WorldClock)>,
    active: &str,
) -> Vec<String> {
    let mut names: Vec<String> = command_clocks.keys().cloned().collect();
    for name in registered {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    for name in [OVERWORLD_CLOCK, "minecraft:the_end", active] {
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    names
}

fn clock_total(
    clock: &str,
    active: &str,
    day_time: i64,
    end_clock: i64,
    command_clocks: &BTreeMap<String, (i64, WorldClock)>,
) -> i64 {
    if let Some(time) = horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock) {
        return time;
    }
    if clock == active {
        day_time
    } else if clock == "minecraft:the_end" {
        end_clock
    } else {
        command_clocks.get(clock).map_or(0, |c| c.0)
    }
}

fn collect_hub_clocks(
    active: &str,
    day_time: i64,
    end_clock: i64,
    overworld_state: WorldClock,
    end_state: WorldClock,
    command_clocks: &BTreeMap<String, (i64, WorldClock)>,
    registered: &[String],
    advancing: bool,
) -> HubClockSync {
    // A paused clock, a clock a level's type holds at a time, or `advance_time` off, is a
    // rate of 0 to the guests, as for the Overworld's.
    let effective_rate = |name: &str, state: WorldClock| {
        if advancing
            && !state.paused
            && horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(name).is_none()
        {
            state.rate
        } else {
            0.0
        }
    };
    let read_state = |name: &str| {
        if name == OVERWORLD_CLOCK {
            overworld_state
        } else if name == "minecraft:the_end" {
            end_state
        } else {
            command_clocks
                .get(name)
                .map_or_else(WorldClock::default, |c| c.1)
        }
    };

    let mut clocks = BTreeMap::new();
    for name in world_clock_names(registered, command_clocks, active) {
        let state = read_state(&name);
        let total = clock_total(&name, active, day_time, end_clock, command_clocks);
        clocks.insert(
            name.clone(),
            (total, state.partial, effective_rate(&name, state)),
        );
    }

    let active_state = read_state(active);
    let active_rate = effective_rate(active, active_state);
    let (overworld_day, level_clock) = if active == OVERWORLD_CLOCK {
        (None, None)
    } else {
        (
            Some(clock_total(
                OVERWORLD_CLOCK,
                active,
                day_time,
                end_clock,
                command_clocks,
            )),
            Some((active.to_owned(), active_rate, active_state.partial)),
        )
    };

    HubClockSync {
        overworld_day,
        level_clock,
        overworld_partial: overworld_state.partial,
        end_partial: end_state.partial,
        clocks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Minecraft.computeChatAbilities`: a profile without `CHAT_ALLOWED`
    /// (landed through the fetched account status) takes the chat and
    /// player messages on a multiplayer server — commands and system
    /// messages stay — and does not apply in a single-player world. The
    /// account status and the social flags are process-wide, so the test
    /// runs alone in its process.
    #[test]
    #[ignore = "daily"]
    fn a_profile_without_chat_is_restricted_only_on_a_multiplayer_server() {
        crate::game::in_own_process(
            "game::chat::tests::a_profile_without_chat_is_restricted_only_on_a_multiplayer_server",
            a_profile_without_chat_is_restricted_only_on_a_multiplayer_server_isolated,
        );
    }

    fn a_profile_without_chat_is_restricted_only_on_a_multiplayer_server_isolated() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let was_allowed = horizon_client::social::chat_allowed();
            horizon_client::social::set_chat_allowed(true);
            crate::title::set_account_status_for_test(horizon_client::ban_notice::AccountStatus {
                properties: horizon_client::ban_notice::UserProperties {
                    chat_allowed: false,
                    ..Default::default()
                },
                ..Default::default()
            });
            crate::title::apply_fetched_account_properties();
            crate::title::clear_account_status_for_test();
            assert!(
                !horizon_client::social::chat_allowed(),
                "the fetched status landed the profile flag"
            );
            // No server: the profile restriction does not apply.
            assert!(
                game.chat_abilities().allows("hi"),
                "single player: chat open"
            );
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "ProfileChat").unwrap();
            let abilities = game.chat_abilities();
            assert!(!abilities.send_messages, "the profile takes the chat");
            assert!(!abilities.receive_player_messages);
            assert!(abilities.send_commands, "commands stay");
            assert!(abilities.receive_system_messages, "system messages stay");
            horizon_client::social::set_chat_allowed(true);
            let abilities = game.chat_abilities();
            assert!(abilities.send_messages && abilities.receive_player_messages);
            // The widget caches the abilities from the connect: the flag
            // changing mid-session reaches its receiving filter only on a
            // refresh, which the account-fetch polls now make.
            game.refresh_chat_abilities();
            assert!(
                game.ui.chat.shows(ChatSource::Player),
                "the refresh shows player messages again"
            );
            horizon_client::social::set_chat_allowed(false);
            game.refresh_chat_abilities();
            assert!(
                !game.ui.chat.shows(ChatSource::Player),
                "the refresh hides them when the profile flag lands"
            );
            assert!(
                game.ui.chat.shows(ChatSource::Server),
                "system messages stay"
            );
            horizon_client::social::set_chat_allowed(was_allowed);
        });
    }

    #[test]
    fn a_typed_profiler_is_the_clients_unless_the_server_owns_the_name() {
        let vanilla = horizon_client::command::vanilla::game_dispatcher();
        let ours = vanilla.with_profiler();
        assert_eq!(
            super::horizon_profiler_args("/profiler share", Some(&ours)),
            Some(" share")
        );
        assert_eq!(super::horizon_profiler_args("/profiler", None), Some(""));
        assert_eq!(
            super::horizon_profiler_args("/profilers", Some(&ours)),
            None
        );
        let mut server = vanilla.clone();
        let node = server.literal(0, "profiler");
        server.executes(node, "server:profiler");
        let theirs = server.with_profiler();
        assert_eq!(
            super::horizon_profiler_args("/profiler share", Some(&theirs)),
            None
        );
    }

    /// A mod's text reaches the chat box as typing would leave it: emoji and
    /// accents stay, control characters, DEL and the section sign go.
    #[test]
    fn canceled_screenshot_keeps_a_custom_line_or_the_default_reason() {
        let custom = Text::literal("kept");
        assert_eq!(screenshot_cancel_line(Some(custom.clone())), Some(custom));
        assert_eq!(
            screenshot_cancel_line(None),
            Some(Text::translate(
                "screenshot.failure",
                &[Text::translate("horizon.screenshot.canceled", &[])]
            ))
        );
    }

    /// A cancel with an empty literal message posts no line: the mod took the pixels for itself.
    #[test]
    fn canceled_screenshot_with_an_empty_message_posts_no_line() {
        assert_eq!(screenshot_cancel_line(Some(Text::literal(""))), None);
        assert!(screenshot_cancel_line(Some(Text::literal(" "))).is_some());
        // A translation that renders to nothing is still a message the mod asked for.
        let blank = Text::translate_with_fallback("u4.no_such_key", "", &[]);
        assert!(blank.plain().is_empty());
        assert!(screenshot_cancel_line(Some(blank)).is_some());
    }

    /// An F2 shot with an HDR copy links both files; one without links the SDR file alone,
    /// in vanilla's line.
    #[test]
    fn a_screenshot_line_links_the_hdr_copy_only_when_one_was_written() {
        let sdr = std::path::Path::new("screenshots/shot.png");
        let hdr = std::path::Path::new("screenshots/shot-hdr.png");
        let link = |name: &str, file: &str| {
            Text::styled(
                name.to_owned(),
                Style {
                    underlined: Some(true),
                    click: Some(ClickEvent::OpenFile(file.into())),
                    ..Style::default()
                },
            )
        };
        let plain = screenshot_saved_line(sdr, None);
        assert_eq!(
            plain,
            Text::translate(
                "screenshot.success",
                &[link("shot.png", "screenshots/shot.png")]
            )
        );
        let both = screenshot_saved_line(sdr, Some(hdr));
        assert_eq!(
            both,
            Text::translate(
                "horizon.screenshot.success_hdr",
                &[
                    link("shot.png", "screenshots/shot.png"),
                    link("shot-hdr.png", "screenshots/shot-hdr.png")
                ]
            )
        );
        use horizon_client::lang;
        let mut en_us = std::collections::HashMap::new();
        lang::read_lang_file(
            include_bytes!("../../../assets/horizon/lang/en_us.json"),
            &mut en_us,
        );
        // A text renders its translation when it is made.
        let (shown, missing) = lang::scoped(lang::Language::of("en_us", en_us), || {
            screenshot_saved_line(sdr, Some(hdr)).plain()
        });
        assert_eq!(shown, "Saved screenshot as shot.png and shot-hdr.png");
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    #[ignore = "daily"]
    fn native_persistent_components_are_available_to_give() {
        horizon_protocol::item::custom::install(1000, vec!["example:marker".into()]).unwrap();
        super::super::native_entity_refs::tests::with_game(|game| {
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.build_registries();
            game.build_registries();
            game.ui.registries.permission = 4;
            assert_eq!(
                game.ui
                    .registries
                    .persistent_components
                    .iter()
                    .filter(|id| *id == "example:marker")
                    .count(),
                1
            );
            let mut suggestions =
                horizon_command::SuggestionsBuilder::new("minecraft:apple[example:", 0);
            horizon_command::item::suggest_stack(&mut suggestions, &game.ui.registries);
            assert!(
                suggestions
                    .out
                    .iter()
                    .any(|entry| entry.text == "example:marker=")
            );
            assert!(game.run_command("give @s minecraft:apple[example:marker={probe:1}]"));
            let item = game
                .inventory
                .iter()
                .flatten()
                .find(|item| &*item.item == "minecraft:apple")
                .unwrap();
            assert_eq!(
                item.data().and_then(|data| data.other("example:marker")),
                Some(&horizon_core::nbt::Tag::compound([(
                    "probe",
                    horizon_core::nbt::Tag::Int(1)
                )]))
            );
            assert!(!game.run_command("give @s minecraft:apple[minecraft:creative_slot_lock={}]"));
        });
    }

    /// `ChatScreen.shouldDiscardDraft`.
    #[test]
    fn draft_discard_follows_the_exit_reason() {
        assert!(!should_discard_draft(ChatExit::Interrupted, false));
        assert!(!should_discard_draft(ChatExit::Interrupted, true));
        assert!(should_discard_draft(ChatExit::Intentional, false));
        assert!(!should_discard_draft(ChatExit::Intentional, true));
        assert!(should_discard_draft(ChatExit::Done, true));
    }

    /// `Screenshot.getFile` picks the first free name of the second; an F2
    /// screenshot still being written on its thread has no file yet, so a
    /// second press in the same second takes the next name, not the same one.
    #[test]
    fn a_screenshot_being_written_keeps_its_name() {
        let dir = std::env::temp_dir().join(format!("horizon-shots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = screenshot_name(&dir, &[]);
        let second = screenshot_name(&dir, &[dir.join(&first)]);
        assert_ne!(first, second);
        // Unless the clock turned to the next second in between.
        let same_second = second.starts_with(first.trim_end_matches(".png"));
        assert!(
            !same_second || second == first.replace(".png", "_2.png"),
            "{second}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resource_ids_are_listed_once_per_root() {
        let root = std::env::temp_dir().join(format!("horizon-ids-{}", std::process::id()));
        let recipe = root.join("data/minecraft/recipe");
        std::fs::create_dir_all(recipe.join("sub")).unwrap();
        std::fs::write(recipe.join("b.json"), "{}").unwrap();
        std::fs::write(recipe.join("sub/a.json"), "{}").unwrap();
        std::fs::write(recipe.join("notes.txt"), "").unwrap();
        let first = resource_ids(&root);
        assert_eq!(first.recipes, ["minecraft:b", "minecraft:sub/a"]);
        std::fs::write(recipe.join("c.json"), "{}").unwrap();
        assert!(Arc::ptr_eq(&first, &resource_ids(&root)));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A content mod's recipes are suggested with vanilla's, so `/recipe`
    /// offers the ids the recipe index knows.
    #[test]
    fn recipes_of_every_namespace_are_listed() {
        let root = std::env::temp_dir().join(format!("horizon-recipe-ids-{}", std::process::id()));
        for dir in ["data/minecraft/recipe", "data/mymod/recipe/press"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("data/minecraft/recipe/stick.json"), "{}").unwrap();
        std::fs::write(root.join("data/mymod/recipe/press/iron.json"), "{}").unwrap();
        assert_eq!(
            resource_ids(&root).recipes,
            ["minecraft:stick", "mymod:press/iron"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Only the overworld clock's timelines count; a marker is a bare tick
    /// count (hidden from commands) or an object that may show itself.
    #[test]
    fn overworld_timelines_and_markers() {
        let root = std::env::temp_dir().join(format!("horizon-timelines-{}", std::process::id()));
        let dir = root.join("data/minecraft/timeline");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("day.json"),
            r#"{"clock":"minecraft:overworld","period_ticks":24000,
                "time_markers":{"minecraft:noon":6000,
                "minecraft:night":{"ticks":13000,"show_in_commands":true}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("other.json"),
            r#"{"clock":"minecraft:the_end","time_markers":{"minecraft:x":1}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        let (timelines, markers) = overworld_timelines(&root);
        assert_eq!(timelines, [("minecraft:day".to_owned(), Some(24000))]);
        let mut markers: Vec<_> = markers
            .iter()
            .map(|(name, m)| (name.as_str(), m.ticks, m.period, m.show))
            .collect();
        markers.sort();
        assert_eq!(
            markers,
            [
                ("minecraft:night", 13000, Some(24000), true),
                ("minecraft:noon", 6000, Some(24000), false),
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The export is read once per folder; a folder without one stays without.
    #[test]
    fn command_exports_are_read_once_per_folder() {
        let dir = std::env::temp_dir().join(format!("horizon-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("command-registries.json"), r#"{"effects":["a"]}"#).unwrap();
        let first = command_export(&dir, true).unwrap();
        assert_eq!(first.effects, ["a"]);
        std::fs::write(dir.join("command-registries.json"), "{}").unwrap();
        assert!(Arc::ptr_eq(&first, &command_export(&dir, true).unwrap()));
        assert!(command_export(&dir.join("missing"), true).is_none());
        // A dedicated server's read is not kept.
        let other = dir.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            other.join("command-registries.json"),
            r#"{"effects":["b"]}"#,
        )
        .unwrap();
        let once = command_export(&other, false).unwrap();
        assert_eq!(once.effects, ["b"]);
        assert!(!Arc::ptr_eq(&once, &command_export(&other, false).unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A client command's usage becomes real nodes in the chat tree: its
    /// argument is parsed (a wrong shape is red, as a vanilla command's would
    /// be) and a run goes to `native_command` with the line as typed.
    #[test]
    fn a_client_commands_usage_is_parsed_by_the_chat_tree() {
        let reg = Registries::default();
        let vanilla = horizon_client::command::vanilla::game_dispatcher();
        let commands = [mod_api::Command::new("xmode <mode:word>")];
        let arguments = super::super::native_server::command_arguments();
        let (tree, _, problems) = super::super::native_server::command_tree(
            &commands,
            |name| vanilla.find(name).is_some(),
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let mut chat = vanilla.clone();
        super::super::native_server::register_dispatcher(
            &mut chat,
            &tree,
            horizon_client::command::MOD_COMMAND,
            &arguments,
        );
        let parse = chat.parse("xmode fast", &reg);
        assert_eq!(
            parse.executable().unwrap().1,
            horizon_client::command::MOD_COMMAND
        );
        assert!(
            chat.parse("xmode", &reg).executable().is_err(),
            "needs its mode"
        );
        assert!(
            chat.parse("xmode fast extra", &reg).executable().is_err(),
            "one word, not two"
        );
        // A name the game has is not taken over.
        let (_, _, problems) = super::super::native_server::command_tree(
            &[mod_api::Command::new("help <x:word>")],
            |name| vanilla.find(name).is_some(),
            &arguments,
        );
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn client_command_levels_withhold_above_permission_and_allow_at_or_below() {
        let vanilla = horizon_client::command::vanilla::game_dispatcher();
        let commands = [
            mod_api::Command::op("cop", 2),
            mod_api::Command::new("cmix public"),
            mod_api::Command::op("cmix admin", 2),
        ];
        let arguments = super::super::native_server::command_arguments();
        let (tree, _, problems) = super::super::native_server::command_tree(
            &commands,
            |name| vanilla.find(name).is_some(),
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let mut chat = vanilla.clone();
        super::super::native_server::register_dispatcher(
            &mut chat,
            &tree,
            horizon_client::command::MOD_COMMAND,
            &arguments,
        );

        let suggestions = |input: &str, permission: u8| {
            let reg = Registries {
                permission,
                ..Default::default()
            };
            let parse = chat.parse(input, &reg);
            chat.client_suggestions(&parse, input.len(), &reg)
                .1
                .into_iter()
                .map(|s| s.text)
                .collect::<Vec<_>>()
        };

        // Below level 2: `cop` and `cmix admin` neither complete nor parse as executable,
        // while `cmix public` does.
        let reg0 = Registries {
            permission: 0,
            ..Default::default()
        };
        assert!(!suggestions("co", 0).contains(&"cop".to_owned()));
        assert!(chat.parse("cop", &reg0).executable().is_err());
        assert_eq!(suggestions("cmix ", 0), vec!["public"]);
        assert!(chat.parse("cmix admin", &reg0).executable().is_err());
        assert_eq!(
            chat.parse("cmix public", &reg0).executable().unwrap().1,
            horizon_client::command::MOD_COMMAND
        );

        // At level 2 (and above): `cop` and `cmix admin` both complete and parse as executable.
        for permission in [2u8, 4] {
            let reg = Registries {
                permission,
                ..Default::default()
            };
            assert!(suggestions("co", permission).contains(&"cop".to_owned()));
            assert_eq!(
                chat.parse("cop", &reg).executable().unwrap().1,
                horizon_client::command::MOD_COMMAND
            );
            assert_eq!(suggestions("cmix ", permission), vec!["admin", "public"]);
            assert_eq!(
                chat.parse("cmix admin", &reg).executable().unwrap().1,
                horizon_client::command::MOD_COMMAND
            );
        }

        // Execution withholding check mirrors completion: withheld below level, allowed at/above.
        let mut reg = Registries {
            permission: 0,
            ..Default::default()
        };
        assert!(super::super::native_hooks::client_command_withheld_in(
            &chat, &mut reg, "cop"
        ));
        assert!(super::super::native_hooks::client_command_withheld_in(
            &chat,
            &mut reg,
            "cmix admin"
        ));
        assert!(!super::super::native_hooks::client_command_withheld_in(
            &chat,
            &mut reg,
            "cmix public"
        ));
        assert!(!super::super::native_hooks::client_command_withheld_in(
            &chat,
            &mut reg,
            "unregistered_cmd"
        ));
        reg.permission = 2;
        assert!(!super::super::native_hooks::client_command_withheld_in(
            &chat, &mut reg, "cop"
        ));
        assert!(!super::super::native_hooks::client_command_withheld_in(
            &chat,
            &mut reg,
            "cmix admin"
        ));
    }

    #[test]
    fn a_mod_cannot_restrict_the_built_in_studio_root() {
        let vanilla = horizon_client::command::vanilla::game_dispatcher();
        let commands = [
            mod_api::Command::op("studio secret", 2),
            mod_api::Command::op("cop", 2),
        ];
        let arguments = super::super::native_server::command_arguments();
        let (tree, _, problems) = super::super::native_server::command_tree(
            &commands,
            |name| client_root_reserved(vanilla, name),
            &arguments,
        );
        assert_eq!(problems.len(), 1, "{problems:?}");
        let mut chat = vanilla.clone();
        super::super::native_server::register_dispatcher(
            &mut chat,
            &tree,
            horizon_client::command::MOD_COMMAND,
            &arguments,
        );
        let chat = with_studio_commands(&chat);
        let reg0 = Registries {
            permission: 0,
            ..Default::default()
        };
        // The built-in `studio` still completes and runs at level 0: the levelled mod
        // usage under its root was left out instead of restricting it.
        let parse = chat.parse("stu", &reg0);
        assert!(
            chat.client_suggestions(&parse, 3, &reg0)
                .1
                .iter()
                .any(|s| s.text == "studio")
        );
        assert_eq!(
            chat.parse("studio record", &reg0).executable().unwrap().1,
            horizon_client::command::MOD_COMMAND
        );
        // A non-colliding levelled root keeps its level.
        assert!(chat.parse("cop", &reg0).executable().is_err());
    }

    #[test]
    #[ignore = "daily"]
    fn studio_is_in_the_client_chat_tree_without_a_mod_registering_it() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let tree = game.chat_tree_for(None);
            let reg = Registries::default();
            assert!(tree.find("studio").is_some());
            assert_eq!(
                tree.parse("studio start", &reg).executable().unwrap().1,
                horizon_client::command::MOD_COMMAND
            );
            let parse = tree.parse("stu", &reg);
            let offered = tree.client_suggestions(&parse, 3, &reg).1;
            assert!(offered.iter().any(|s| s.text == "studio"));
        });
    }

    /// A native mod's command is in the tree the chat box uses (arismoko/horizon#456): known
    /// rather than red, and offered as it types. With no mod claiming one the
    /// tree is the game's own, as it was before the mods were asked.
    #[test]
    fn native_mod_commands_join_the_chat_tree() {
        let reg = Registries::default();
        let vanilla = horizon_client::command::vanilla::game_dispatcher();
        let plain = with_native_commands(vanilla, &[]);
        assert_eq!(plain.nodes.len(), vanilla.nodes.len());
        assert!(plain.find("flyspeed").is_none());
        let tree = with_native_commands(vanilla, &["flyspeed"]);
        assert!(tree.find("flyspeed").is_some());
        // The rest of the line goes to the mod, as `native_command` gets it.
        let parse = tree.parse("flyspeed 4", &reg);
        assert_eq!(
            parse.executable().unwrap().1,
            horizon_client::command::MOD_COMMAND
        );
        let parse = tree.parse("fly", &reg);
        let offered: Vec<String> = tree
            .client_suggestions(&parse, 3, &reg)
            .1
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert!(offered.contains(&"flyspeed".to_owned()), "{offered:?}");
        // A name the game has keeps that command: the chat still knows it.
        let shared = with_native_commands(vanilla, &["help"]);
        assert!(shared.find("help").is_some());
        assert_eq!(
            shared.parse("help", &reg).executable().map(|e| e.1),
            vanilla.parse("help", &reg).executable().map(|e| e.1)
        );
        assert_eq!(shared.nodes.len(), vanilla.nodes.len());
    }

    #[test]
    fn studio_command_tree_suggests_subcommands_and_arguments() {
        let reg = Registries::default();
        let base = horizon_client::command::vanilla::game_dispatcher();
        let tree = with_studio_commands(base);
        let suggestions = |input: &str| {
            let parse = tree.parse(input, &reg);
            tree.client_suggestions(&parse, input.len(), &reg)
                .1
                .into_iter()
                .map(|suggestion| suggestion.text)
                .collect::<Vec<_>>()
        };

        assert_eq!(suggestions("studio "), ["record", "replay"]);
        assert_eq!(suggestions("studio record "), ["start", "status", "stop"]);
        assert_eq!(
            suggestions("studio replay "),
            [
                "close", "open", "pause", "resume", "seek", "speed", "status"
            ]
        );
        assert_eq!(
            tree.parse("studio replay open some-recording.mcpr", &reg)
                .executable()
                .unwrap()
                .1,
            MOD_COMMAND
        );
    }

    /// When `entity_types` is empty (no `entity-types.json`), fallback includes
    /// standard mobs, non-mob entities, and `wind_charge` / `breeze_wind_charge`.
    #[test]
    fn summonable_entities_empty_fallback_includes_mobs_and_non_mobs() {
        let mobs = ["cow", "zombie", "skeleton"];
        let summonable = summonable_entities(&[], mobs);
        assert!(summonable.contains(&"minecraft:cow".to_string()));
        assert!(summonable.contains(&"minecraft:zombie".to_string()));
        assert!(summonable.contains(&"minecraft:skeleton".to_string()));
        assert!(summonable.contains(&"minecraft:item".to_string()));
        assert!(summonable.contains(&"minecraft:arrow".to_string()));
        assert!(summonable.contains(&"minecraft:lightning_bolt".to_string()));
        assert!(summonable.contains(&"minecraft:minecart".to_string()));
        assert!(summonable.contains(&"minecraft:wind_charge".to_string()));
        assert!(summonable.contains(&"minecraft:breeze_wind_charge".to_string()));
    }

    /// Non-summonables `minecraft:player` and `minecraft:fishing_bobber` are
    /// never included in `reg.summonable`.
    #[test]
    fn summonable_entities_never_includes_player_or_fishing_bobber() {
        let all_types = vec![
            "minecraft:cow".to_string(),
            "minecraft:player".to_string(),
            "minecraft:fishing_bobber".to_string(),
            "minecraft:wind_charge".to_string(),
        ];
        let summonable = summonable_entities(&all_types, &[] as &[&str]);
        assert!(!summonable.contains(&"minecraft:player".to_string()));
        assert!(!summonable.contains(&"minecraft:fishing_bobber".to_string()));
        assert!(summonable.contains(&"minecraft:cow".to_string()));
        assert!(summonable.contains(&"minecraft:wind_charge".to_string()));

        let fallback = summonable_entities(&[], ["player", "fishing_bobber", "zombie"]);
        assert!(!fallback.contains(&"minecraft:player".to_string()));
        assert!(!fallback.contains(&"minecraft:fishing_bobber".to_string()));
        assert!(fallback.contains(&"minecraft:zombie".to_string()));
    }

    /// `minecraft:wind_charge` and `minecraft:breeze_wind_charge` are in
    /// `reg.summonable`, and `/summon wind` or `/summon minecraft:wind_charg`
    /// suggest them via `Suggests::SummonableEntities` / `resource_matches`.
    #[test]
    fn summonable_entities_suggests_wind_charge_variants() {
        let all_types = vec![
            "minecraft:wind_charge".to_string(),
            "minecraft:breeze_wind_charge".to_string(),
            "minecraft:zombie".to_string(),
        ];
        let summonable = summonable_entities(&all_types, &[] as &[&str]);
        assert!(summonable.contains(&"minecraft:wind_charge".to_string()));
        assert!(summonable.contains(&"minecraft:breeze_wind_charge".to_string()));

        assert!(horizon_client::command::args::resource_matches(
            "wind",
            "minecraft:wind_charge"
        ));
        assert!(horizon_client::command::args::resource_matches(
            "wind",
            "minecraft:breeze_wind_charge"
        ));
        assert!(horizon_client::command::args::resource_matches(
            "minecraft:wind_charg",
            "minecraft:wind_charge"
        ));
        assert!(!horizon_client::command::args::resource_matches(
            "minecraft:wind_charg",
            "minecraft:breeze_wind_charge"
        ));

        let reg = Registries {
            permission: 2,
            summonable,
            ..Default::default()
        };
        let vanilla = horizon_client::command::vanilla::game_dispatcher();

        let parse = vanilla.parse("summon wind", &reg);
        let (_range, suggestions) = vanilla.client_suggestions(&parse, "summon wind".len(), &reg);
        let texts: Vec<String> = suggestions.into_iter().map(|s| s.text).collect();
        assert!(texts.contains(&"minecraft:wind_charge".to_string()));
        assert!(texts.contains(&"minecraft:breeze_wind_charge".to_string()));

        let parse = vanilla.parse("summon minecraft:wind_charg", &reg);
        let (_range, suggestions) =
            vanilla.client_suggestions(&parse, "summon minecraft:wind_charg".len(), &reg);
        let texts: Vec<String> = suggestions.into_iter().map(|s| s.text).collect();
        assert_eq!(texts, vec!["minecraft:wind_charge".to_string()]);
    }

    /// `Registries::fill_from_export` and `fill_from_exported` populate
    /// `self.summonable` and `self.entity_types` when present in export JSON,
    /// and sort/dedup properly.
    #[test]
    fn export_propagation_populates_and_dedups_summonable_and_entity_types() {
        let export_json = serde_json::json!({
            "summonable": [
                "minecraft:zombie",
                "minecraft:arrow",
                "minecraft:zombie",
                "minecraft:wind_charge"
            ],
            "entity_types": [
                "minecraft:zombie",
                "minecraft:player",
                "minecraft:arrow",
                "minecraft:zombie"
            ]
        });
        let mut reg = Registries::default();
        reg.fill_from_export(&export_json);
        assert_eq!(
            reg.summonable,
            vec![
                "minecraft:arrow".to_string(),
                "minecraft:wind_charge".to_string(),
                "minecraft:zombie".to_string(),
            ]
        );
        assert_eq!(
            reg.entity_types,
            vec![
                "minecraft:arrow".to_string(),
                "minecraft:player".to_string(),
                "minecraft:zombie".to_string(),
            ]
        );

        let mut dest = Registries::default();
        dest.fill_from_exported(&reg);
        assert_eq!(dest.summonable, reg.summonable);
        assert_eq!(dest.entity_types, reg.entity_types);

        let mut prefilled = Registries {
            summonable: vec!["minecraft:pig".to_string()],
            entity_types: vec!["minecraft:pig".to_string()],
            ..Default::default()
        };
        prefilled.fill_from_exported(&reg);
        assert_eq!(prefilled.summonable, vec!["minecraft:pig".to_string()]);
        assert_eq!(prefilled.entity_types, vec!["minecraft:pig".to_string()]);
    }

    /// The sleeper's chat: Leave Bed is a button target for the pad and the
    /// keyboard, right above the chat box, and the D-pad steps between the
    /// two.
    #[test]
    fn leave_bed_is_a_focus_target_above_the_chat_box() {
        use super::super::key_focus;
        use horizon_client::{
            font::Font,
            gamepad::{Button, focus_step_strict},
            widgets::Kind,
        };
        use std::collections::HashMap;
        // The missing-glyph metrics measure without game assets.
        let font = Font::load(
            &horizon_assets::resource_source::ResourceSource::default(),
            &HashMap::new(),
            &[],
            (1, 1),
            (0, 0),
            horizon_client::hud::Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 1,
                h: 1,
            },
        );
        let m = Measure(&font);
        let registries = Registries::default();
        let c = Commands {
            dispatcher: horizon_client::command::vanilla::game_dispatcher(),
            registries: &registries,
        };
        let (width, height) = (427.0, 240.0);
        let mut screen = ChatScreen::new(
            &m,
            &c,
            "",
            false,
            0,
            width as i32,
            height as i32,
            ChatAbilities::new(ChatVisibility::Full),
        );
        screen.draw(&m, (0, 0), 0, 0);
        let (x, y, w, h) = Game::leave_bed_button(width, height);
        Game::leave_bed_draws(&m, (0, 0), (x, y, w, h));
        horizon_client::widgets::end_frame(u64::MAX);

        let targets = key_focus::drawn_targets();
        let bed = targets
            .iter()
            .copied()
            .find(|t| t.rect == [x as f32, y as f32, w as f32, h as f32])
            .expect("Leave Bed is a focus target");
        assert_eq!(bed.kind, Kind::Button);
        assert!(key_focus::keyboard_targets(targets.clone(), false, true).contains(&bed));
        let field = targets
            .iter()
            .copied()
            .find(|t| t.kind == Kind::Field)
            .expect("the chat box is a focus target");
        let rects: Vec<_> = targets.iter().map(|t| t.rect).collect();
        let step =
            |from: [f32; 4], button| focus_step_strict(from, button, &rects).map(|i| targets[i]);
        assert_eq!(step(field.rect, Button::DPadUp), Some(bed));
        assert_eq!(step(bed.rect, Button::DPadDown), Some(field));
    }
}

#[cfg(test)]
mod enchantment_snapshot_tests {
    use super::{OVERWORLD_CLOCK, WorldClock, collect_hub_clocks};
    use std::collections::BTreeMap;

    #[test]
    #[ignore = "daily"]
    fn synchronized_definitions_refresh_existing_enchantment_views() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();

        let dir = std::env::temp_dir().join(format!("horizon-h024-model-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/model");
        let tags = pack.join("data/h024/tags/enchantment");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
        std::fs::write(tags.join("empty.json"), r#"{"values":[]}"#).unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/model"],"disabled":[]}"#,
        )
        .unwrap();
        game.world_root = dir;
        let stack = game.reload_datapacks(false, &[]).unwrap();
        let root = game.options.resources.clone();
        game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
        assert!(
            game.world_tables.is_some(),
            "the real active table container must be available"
        );
        let base = game.stations().enchantments.clone();
        assert!(base.get("minecraft:sharpness").is_some());
        // Same definition independently admitted by fresh Java. This is controlled
        // synchronized model input, NOT a world-pack or packet-delivery claim.
        let definition = serde_json::json!({"description":"H024 audit","supported_items":"minecraft:diamond_sword",
            "weight":1,"max_level":1,"min_cost":{"base":1,"per_level_above_first":0},
            "max_cost":{"base":1,"per_level_above_first":0},"anvil_cost":1,"slots":["mainhand"],"effects":{}});
        let synced = std::sync::Arc::new(
            base.with_entries([("h024:audit", &definition)])
                .unwrap()
                .unwrap(),
        );
        let tables = game
            .world_tables
            .as_mut()
            .and_then(std::sync::Arc::get_mut)
            .unwrap();
        std::sync::Arc::make_mut(&mut tables.stations).enchantments = synced.clone();
        std::sync::Arc::make_mut(&mut tables.items).enchantments = synced;
        assert!(
            game.active_enchantment_definitions()
                .get("h024:audit")
                .is_some(),
            "actual authority adopts the definition first"
        );
        let tags = vec!["h024:retained_tag".to_owned()];
        game.ui
            .registries
            .by_registry
            .entry("minecraft:enchantment".into())
            .or_default()
            .tags = tags.clone();
        let item_ids = game.ui.registries.ids("minecraft:item").to_vec();
        let effects = game.ui.registries.effects.clone();
        game.sync_function_registries();
        for phase in [0, 1] {
            if phase == 1 {
                game.build_registries();
            }
            let reg = &game.ui.registries;
            assert!(
                reg.ids("minecraft:enchantment")
                    .contains(&"h024:audit".to_owned()),
                "active custom ID reaches actual Game sync/build snapshot"
            );
            assert!(
                reg.ids("minecraft:enchantment")
                    .contains(&"minecraft:sharpness".to_owned())
            );
            assert!(
                !reg.ids("minecraft:enchantment")
                    .contains(&"h024:missing".to_owned())
            );
            assert_eq!(
                reg.ids("minecraft:enchantment"),
                reg.enchantments.as_slice()
            );
            assert_eq!(reg.by_registry["minecraft:enchantment"].tags, tags);
            assert_eq!(reg.ids("minecraft:item"), item_ids);
            assert_eq!(reg.effects, effects);
        }
        let tables = game
            .world_tables
            .as_mut()
            .and_then(std::sync::Arc::get_mut)
            .unwrap();
        std::sync::Arc::make_mut(&mut tables.stations).enchantments = base.clone();
        std::sync::Arc::make_mut(&mut tables.items).enchantments = base;
        assert!(
            game.active_enchantment_definitions()
                .get("h024:audit")
                .is_none()
        );
        game.sync_function_registries();
        assert!(
            !game
                .ui
                .registries
                .ids("minecraft:enchantment")
                .contains(&"h024:audit".to_owned()),
            "refresh replaces rather than accumulating stale IDs"
        );
        assert_eq!(
            game.ui.registries.ids("minecraft:enchantment"),
            game.ui.registries.enchantments.as_slice()
        );
        assert_eq!(
            game.ui.registries.by_registry["minecraft:enchantment"].tags,
            tags
        );
    }

    #[test]
    fn sync_hub_clocks_collects_every_clock_with_effective_rate() {
        let overworld = WorldClock {
            partial: 0.125,
            rate: 1.5,
            paused: false,
        };
        let end = WorldClock {
            partial: 0.61,
            rate: 0.75,
            paused: true,
        };
        let mut command_clocks = BTreeMap::new();
        command_clocks.insert(OVERWORLD_CLOCK.to_owned(), (1000, WorldClock::default()));
        command_clocks.insert(
            "custom:lunar".to_owned(),
            (
                777,
                WorldClock {
                    partial: 0.53,
                    rate: 2.5,
                    paused: false,
                },
            ),
        );
        command_clocks.insert(
            "custom:active".to_owned(),
            (
                99,
                WorldClock {
                    partial: 0.25,
                    rate: 1.25,
                    paused: false,
                },
            ),
        );
        let registered = vec![
            OVERWORLD_CLOCK.to_owned(),
            "minecraft:the_end".to_owned(),
            "custom:lunar".to_owned(),
            "custom:active".to_owned(),
            "custom:unmet".to_owned(),
        ];

        let synced = collect_hub_clocks(
            "custom:active",
            2400,
            500,
            overworld,
            end,
            &command_clocks,
            &registered,
            true,
        );
        assert_eq!(synced.overworld_day, Some(1000));
        assert_eq!(
            synced.level_clock,
            Some(("custom:active".to_owned(), 1.25, 0.25))
        );
        assert_eq!(synced.overworld_partial, 0.125);
        assert_eq!(synced.end_partial, 0.61);
        assert_eq!(synced.clocks[OVERWORLD_CLOCK], (1000, 0.125, 1.5));
        assert_eq!(synced.clocks["minecraft:the_end"], (500, 0.61, 0.0));
        assert_eq!(synced.clocks["custom:lunar"], (777, 0.53, 2.5));
        assert_eq!(synced.clocks["custom:active"], (2400, 0.25, 1.25));
        assert_eq!(synced.clocks["custom:unmet"], (0, 0.0, 1.0));

        // Turning off `advance_time` zeroes every effective rate while keeping totals and partials.
        let frozen = collect_hub_clocks(
            "minecraft:the_end",
            888,
            500,
            overworld,
            WorldClock {
                paused: false,
                ..end
            },
            &command_clocks,
            &registered,
            false,
        );
        assert_eq!(frozen.clocks[OVERWORLD_CLOCK], (1000, 0.125, 0.0));
        assert_eq!(frozen.clocks["minecraft:the_end"], (888, 0.61, 0.0));
        assert_eq!(frozen.clocks["custom:lunar"], (777, 0.53, 0.0));
        assert_eq!(frozen.clocks["custom:active"], (99, 0.25, 0.0));
    }
}

#[cfg(test)]
mod damage_type_registry_tests {
    /// A world pack's damage type is a `/damage` type once the world opens,
    /// beside vanilla's, and the registry keeps vanilla's tags.
    #[test]
    #[ignore = "daily"]
    fn a_world_packs_damage_type_parses_in_damage() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root.clone(),
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );

        let dir = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join("damage-type-ids");
        let pack = dir.join("datapacks/model");
        let types = pack.join("data/example/damage_type");
        std::fs::create_dir_all(&types).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"test","pack_format":121}}"#,
        )
        .unwrap();
        std::fs::write(
            types.join("test.json"),
            r#"{"message_id":"example.test","scaling":"never","exhaustion":0.0}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/model"],"disabled":[]}"#,
        )
        .unwrap();
        game.world_root = dir;
        let stack = game.reload_datapacks(false, &[]).unwrap();
        (game.world_tables, game.health_resources, _) =
            game.stage_world_tables(&stack, false, &root).unwrap();
        game.level.allow_commands = Some(true);
        game.build_registries();

        let reg = &game.ui.registries;
        assert!(
            reg.damage_types.contains(&"example:test".to_owned()),
            "the damage catalog holds the pack's type"
        );
        let parse = |input: &str| {
            horizon_client::command::vanilla::dispatcher()
                .parse(input, reg)
                .executable()
                .map(|_| ())
                .map_err(|e| format!("{e:?}"))
        };
        assert_eq!(parse("damage @s 1 example:test"), Ok(()));
        assert_eq!(parse("damage @s 1 minecraft:magic"), Ok(()));
        assert!(parse("damage @s 1 example:missing").is_err());
        assert!(
            reg.tags("minecraft:damage_type")
                .contains(&"minecraft:is_fire".to_owned()),
            "vanilla's damage type tags stay"
        );
    }
}

#[cfg(test)]
mod pack_recipe_registry_tests {
    use std::sync::Arc;

    /// A world pack's recipe parses in `/recipe` after the registries are
    /// rebuilt at world open (`load_world_state`'s build, with the
    /// advancement tree reset for its prefetch), as 26.4 resolves ids at
    /// parse; an unknown id does not.
    #[test]
    #[ignore = "daily"]
    fn a_world_packs_recipe_parses_after_a_registry_rebuild() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root.clone(),
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );

        let dir = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join("pack-recipe-ids");
        let _ = std::fs::remove_dir_all(&dir);
        let pack = dir.join("datapacks/model");
        let recipes = pack.join("data/example/recipe");
        let advancements = pack.join("data/example/advancement");
        std::fs::create_dir_all(&recipes).unwrap();
        std::fs::create_dir_all(&advancements).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"test","pack_format":121}}"#,
        )
        .unwrap();
        std::fs::write(
            recipes.join("hot_iron.json"),
            r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:coal"], "result":{"id":"minecraft:emerald","count":1}}"#,
        )
        .unwrap();
        std::fs::write(
            advancements.join("custom.json"),
            r#"{"criteria":{"worn":{"trigger":"minecraft:item_durability_changed"}},"requirements":[["worn"]]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("datapacks.json"),
            r#"{"enabled":["file/model"],"disabled":[]}"#,
        )
        .unwrap();
        game.world_root = dir;
        let stack = game.reload_datapacks(false, &[]).unwrap();
        (game.world_tables, game.health_resources, _) =
            game.stage_world_tables(&stack, false, &root).unwrap();
        game.advancement_tree();
        game.sync_advancement_registries();
        game.level.allow_commands = Some(true);
        game.build_registries();
        // World open resets the tree for its prefetch before the second
        // build (`load_world_state`): neither id set may be lost.
        game.adv.tree = Arc::new(horizon_client::advancements::Tree::default());
        game.build_registries();

        let reg = &game.ui.registries;
        assert!(
            reg.recipes.contains(&"example:hot_iron".to_owned()),
            "the pack's recipe survives the rebuild"
        );
        assert!(
            reg.advancements.contains(&"example:custom".to_owned()),
            "the pack's advancement survives the rebuild"
        );
        let parse = |input: &str| {
            horizon_client::command::vanilla::dispatcher()
                .parse(input, reg)
                .executable()
                .map(|_| ())
                .map_err(|e| format!("{e:?}"))
        };
        assert_eq!(parse("recipe give @s example:hot_iron"), Ok(()));
        assert!(parse("recipe give @s example:missing").is_err());
        assert_eq!(parse("advancement grant @s only example:custom"), Ok(()));
        assert!(parse("advancement grant @s only example:missing").is_err());
    }
}

#[cfg(test)]
#[path = "tests/end_clock_tests.rs"]
mod end_clock_tests;
