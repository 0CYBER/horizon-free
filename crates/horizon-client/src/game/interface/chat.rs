//! Chat, the command registries and the per-world state behind commands
//! (game rules, the world clock, difficulty), bound to the game.
#[path = "chat/submit.rs"]
mod submit;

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
    event::MouseButton,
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

include!("chat/registries.rs");

impl Game<'_> {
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
    /// `chat_key` on a key's fields, for a press no window event carries
    /// (the touch aux grid's synthetic keys).
    pub(in crate::game) fn chat_key_fields(
        &mut self,
        key: KeyCode,
        logical_key: &winit::keyboard::Key,
        text: Option<&str>,
        pressed: bool,
    ) {
        if let Some(shortcut) = self.edit_shortcut_key(logical_key, PhysicalKey::Code(key), pressed)
        {
            self.chat_shortcut(shortcut);
            return;
        }
        self.chat_key_code(key, text);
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
    /// A key that is no edit shortcut: from the window, or only a code (the
    /// control socket, a controller's on-screen keyboard).
    pub(super) fn chat_key_code(&mut self, key: KeyCode, text: Option<&str>) {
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
                if let Some(text) = text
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
}

include!("chat/screen.rs");
include!("chat/world_state.rs");

#[cfg(test)]
#[path = "chat/suggestion_completion_tests.rs"]
mod suggestion_completion_tests;

#[cfg(test)]
#[path = "chat/hud_mode_tests.rs"]
mod hud_mode_tests;

#[cfg(test)]
#[path = "chat/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "chat/enchantment_snapshot_tests.rs"]
mod enchantment_snapshot_tests;

#[cfg(test)]
#[path = "chat/damage_type_registry_tests.rs"]
mod damage_type_registry_tests;

#[cfg(test)]
#[path = "chat/pack_recipe_registry_tests.rs"]
mod pack_recipe_registry_tests;

#[cfg(test)]
#[path = "tests/end_clock_tests.rs"]
mod end_clock_tests;
