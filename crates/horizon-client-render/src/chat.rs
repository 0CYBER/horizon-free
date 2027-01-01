//! Chat: the message list (ChatComponent: wrapping, bounded history,
//! 200-tick fade, scrolling, system message indicator) and the chat screen
//! (ChatScreen + EditBox + CommandSuggestions: history navigation, argument
//! colouring, usage hints, parse errors and tab completion).
use crate::{
    command::{
        Dispatcher, ParseResults, Registries, Suggestion, SuggestionsBuilder, merge_suggestions,
    },
    hud::{HudAtlas, HudBatch},
    hud_layout::{self, GuiDraw, PoseOp},
    screen_draw::{self as d, Draw, Measure, TextField},
    text::{self, ClickEvent, Style, Text},
};
use std::collections::VecDeque;

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;

/// A chat message's log line, with `\r` and `\n` written out as vanilla does. One line whatever the
/// text holds: a later line of a multi-line message would carry no `[CHAT]` mark and stay in the
/// log a bug report attaches.
fn chat_log_line(plain: &str) -> String {
    format!("[CHAT] {}", crate::logging::one_line(plain))
}

/// `FilterMask.applyWithFormatting` over a player message's signed content, as
/// the packet's mask `(type, bit set)`: as it is when passed through, none when
/// fully filtered, and when partly filtered each masked UTF-16 unit becomes a
/// `#` in `FILTERED_STYLE` (dark grey, hover "chat.filtered").
pub fn filtered_message(
    content: &str,
    (kind, bits): &(i32, Vec<i64>),
) -> Option<serde_json::Value> {
    match kind {
        1 => return None,
        2 => {}
        _ => return Some(serde_json::Value::from(content)),
    }
    let masked = |i: usize| {
        bits.get(i / 64)
            .is_some_and(|w| (*w as u64 >> (i % 64)) & 1 != 0)
    };
    let units: Vec<u16> = content.encode_utf16().collect();
    let mut parts = Vec::new();
    let mut start = 0;
    while start < units.len() {
        let filtered = masked(start);
        let end = (start..units.len())
            .find(|&i| masked(i) != filtered)
            .unwrap_or(units.len());
        parts.push(if filtered {
            serde_json::json!({
                "text": "#".repeat(end - start),
                "color": "dark_gray",
                "hover_event": {"action": "show_text", "value": {"translate": "chat.filtered"}},
            })
        } else {
            serde_json::Value::from(String::from_utf16_lossy(&units[start..end]))
        });
        start = end;
    }
    Some(serde_json::json!({"text": "", "extra": parts}))
}

/// `CommandHistory.PERSISTED_COMMANDS_FILE_NAME` and its size cap.
const COMMAND_HISTORY_FILE: &str = "command_history.txt";
const MAX_PERSISTED_COMMAND_HISTORY: usize = 50;
/// The vanilla `ChatComponent` cap on each of its three histories.
pub const DEFAULT_HISTORY_CAPACITY: u32 = 100;
const MAX_HISTORY_CAPACITY: u32 = 16_384;
/// GuiMessageTag.systemSinglePlayer's indicator colour.
pub const SYSTEM_INDICATOR: u32 = 0xD0D0D0;
/// `GuiMessageTag.CHAT_MODIFIED_INDICATOR_COLOR`.
const MODIFIED_INDICATOR: u32 = 0x60_6060;
/// A player message's signature (MessageSignature), which names it to a
/// server's deletion.
pub type Signature = horizon_protocol::secure_chat::Signature;
/// How long a message shows before a deletion replaces it
/// (`ChatComponent.deleteMessageOrDelay`: `addedTime + 60`).
const DELETION_DELAY: u64 = 60;
/// The smooth chat extra: the ticks a new line takes to slide in and fade in,
/// and how far left of its place it starts (GUI pixels).
const INTRO_TICKS: f32 = 5.0;
const INTRO_WIDTH: f32 = 12.0;

/// `ChatVisiblity`: the Chat option's three values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatVisibility {
    Full,
    System,
    Hidden,
}
impl ChatVisibility {
    /// Options.chatVisibility's saved value (0 full, 1 system, 2 hidden).
    pub fn from_option(value: u8) -> Self {
        match value {
            0 => Self::Full,
            1 => Self::System,
            _ => Self::Hidden,
        }
    }
}

/// `ChatAbilities`: what the chat allows, as `Minecraft.computeChatAbilities`
/// derives it: the Chat option's restriction (`ChatRestriction`), plus the
/// launcher and profile restrictions on a multiplayer server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatAbilities {
    pub send_messages: bool,
    pub send_commands: bool,
    pub receive_player_messages: bool,
    pub receive_system_messages: bool,
}
impl ChatAbilities {
    /// `ChatRestriction.CHAT_AND_COMMANDS_DISABLED_BY_OPTIONS` (Hidden) takes
    /// chat, commands, player messages and system messages;
    /// `CHAT_DISABLED_BY_OPTIONS` (System) takes the chat and player messages.
    pub fn new(visibility: ChatVisibility) -> Self {
        match visibility {
            ChatVisibility::Full => Self {
                send_messages: true,
                send_commands: true,
                receive_player_messages: true,
                receive_system_messages: true,
            },
            ChatVisibility::System => Self {
                send_messages: false,
                send_commands: true,
                receive_player_messages: false,
                receive_system_messages: true,
            },
            ChatVisibility::Hidden => Self {
                send_messages: false,
                send_commands: false,
                receive_player_messages: false,
                receive_system_messages: false,
            },
        }
    }
    /// `Minecraft.computeChatAbilities`: the Chat option's restriction, and
    /// on a multiplayer server `DISABLED_BY_LAUNCHER` when the launcher
    /// turned chat off (`allows_chat` false) or `DISABLED_BY_PROFILE` when
    /// the profile lacks `CHAT_ALLOWED` (`chat_allowed` false). Each of
    /// those takes the messages and the player messages
    /// (`ChatRestriction.disablePlayerMessages`), leaving the commands
    /// and system messages to the option's restriction.
    pub fn compute(
        visibility: ChatVisibility,
        multiplayer_server: bool,
        allows_chat: bool,
        chat_allowed: bool,
    ) -> Self {
        let mut abilities = Self::new(visibility);
        if multiplayer_server && (!allows_chat || !chat_allowed) {
            abilities.send_messages = false;
            abilities.receive_player_messages = false;
        }
        abilities
    }
    /// `visibleMessagesFilter`: the client's own lines always show.
    pub fn shows(&self, source: ChatSource) -> bool {
        match source {
            ChatSource::Player => self.receive_player_messages,
            ChatSource::Server => self.receive_system_messages,
            ChatSource::Client => true,
        }
    }
    /// `ChatAbilities.hasAnyRestrictions`: a restriction takes something.
    pub fn any_restriction(&self) -> bool {
        *self != Self::new(ChatVisibility::Full)
    }
    /// Whether the chat screen may send `input` (`hasAllowedInput`).
    pub fn allows(&self, input: &str) -> bool {
        if input.starts_with('/') {
            self.send_commands
        } else {
            self.send_messages
        }
    }
}

impl Default for ChatAbilities {
    fn default() -> Self {
        Self::new(ChatVisibility::Full)
    }
}

/// Where a chat line came from (`GuiMessageSource`): the visibility filters
/// player messages and the server's, while the client's own always show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatSource {
    Player,
    Server,
    Client,
}

/// The chat options (doubles, as vanilla keeps them).
#[derive(Clone, Copy, Debug)]
pub struct ChatOptions {
    pub opacity: f64,
    pub background_opacity: f64,
    pub scale: f64,
    pub width: f64,
    pub height_focused: f64,
    pub height_unfocused: f64,
    pub line_spacing: f64,
    /// Chat Colors (`chatColors`): legacy `§` codes format the text, or are
    /// left out.
    pub colors: bool,
}
impl Default for ChatOptions {
    fn default() -> Self {
        Self {
            colors: true,
            opacity: 1.0,
            background_opacity: 0.5,
            scale: 1.0,
            width: 1.0,
            height_focused: 1.0,
            height_unfocused: 70.0 / 160.0,
            line_spacing: 0.0,
        }
    }
}
impl ChatOptions {
    /// ChatComponent.getWidth/getHeight.
    pub fn width_px(&self) -> i32 {
        (self.width * 280.0 + 40.0).floor() as i32
    }
    pub fn height_px(&self, focused: bool) -> i32 {
        ((if focused {
            self.height_focused
        } else {
            self.height_unfocused
        }) * 160.0
            + 20.0)
            .floor() as i32
    }
    /// `getLineHeight`.
    pub fn line_height(&self) -> i32 {
        (9.0 * (self.line_spacing + 1.0)) as i32
    }
}
/// How a message is shown in place of how it was stored ([`Chat::decide`]). The stored
/// message is not changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageDisplay {
    pub hidden: bool,
    /// The "(xN)" count, shown when above 1, in place of the message's own.
    pub repeats: u32,
    /// Shown in place of the message's text.
    pub text: Option<Text>,
    /// The lines' background colour, `0xRRGGBB`, at the chat's background opacity.
    pub tint: Option<u32>,
}

#[derive(Clone, Debug)]
struct Message {
    /// This chat's number for the message, kept while it is retained.
    id: u64,
    /// What [`Chat::decide`] last said of it, if anything but "as stored".
    display: Option<Box<MessageDisplay>>,
    /// Whether it was decided since it last changed.
    decided: bool,
    added: u64,
    /// Local hour and minute it came in (PvP & HUD's chat timestamps).
    time: (u8, u8),
    /// How many times in a row it came (PvP & HUD's compact chat), 1 for once.
    repeats: u32,
    /// The lines it wrapped to the last time it was laid out (0 while hidden).
    wrapped: usize,
    content: Text,
    tag: Option<std::sync::Arc<Tag>>,
    source: ChatSource,
    /// `GuiMessage.signature`: a signed player message's, for deletion.
    signature: Option<Box<Signature>>,
    /// `(owner_mod, tag)` for a mod's replaceable/removable chat line.
    key: Option<(String, String)>,
}
/// A wrapped line (`GuiMessage.Line`).
#[derive(Clone, Debug)]
struct Line {
    tint: Option<u32>,
    added: u64,
    content: Text,
    tag: Option<std::sync::Arc<Tag>>,
    /// The whole message's text, for PvP & HUD's copy on click.
    message: std::sync::Arc<str>,
}

/// PvP & HUD's chat options (`pvp::ChatQol`): each changes the lines, so a change rewraps them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChatQol {
    /// Each message starts with the local time it came in.
    pub timestamps: bool,
    /// A message equal to the one before it raises that one's count ("(x3)") instead of adding lines.
    pub compact: bool,
}
/// Whether `next` repeats `last`: the same text, kind and tag, neither one signed (a server may
/// delete a signed message by itself) and neither one keyed (a mod may replace a keyed line).
fn repeats(last: &Message, next: &Message) -> bool {
    last.signature.is_none()
        && next.signature.is_none()
        && last.key.is_none()
        && next.key.is_none()
        && last.source == next.source
        && last.tag == next.tag
        && last.content == next.content
}
/// The local hour and minute.
fn local_time() -> (u8, u8) {
    use chrono::Timelike;
    let now = chrono::Local::now();
    (now.hour() as u8, now.minute() as u8)
}

/// `GuiMessageTag`: the bar at the left of a message's lines, the tooltip
/// over it, and for a modified message the icon after each line.
#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub color: u32,
    /// `GuiMessageTag.Icon.CHAT_MODIFIED`.
    pub icon: bool,
    pub text: Text,
}
impl Tag {
    /// `GuiMessageTag.systemSinglePlayer`, in `color`.
    pub fn system_single_player(color: u32) -> Self {
        Self {
            color,
            icon: false,
            text: Text::translate("chat.tag.system_single_player", &[]),
        }
    }
    /// `GuiMessageTag.system`.
    pub fn system() -> Self {
        Self {
            color: SYSTEM_INDICATOR,
            icon: false,
            text: Text::translate("chat.tag.system", &[]),
        }
    }
    /// `GuiMessageTag.chatNotSecure`.
    pub fn not_secure() -> Self {
        Self {
            color: SYSTEM_INDICATOR,
            icon: false,
            text: Text::translate("chat.tag.not_secure", &[]),
        }
    }
    /// `GuiMessageTag.chatError`: red (`CHAT_ERROR`, 16733525), the tooltip `chat.tag.error`.
    pub fn chat_error() -> Self {
        Self {
            color: 0xFF_5555,
            icon: false,
            text: Text::translate("chat.tag.error", &[]),
        }
    }
    /// `GuiMessageTag.chatModified`: the tooltip adds the original content in grey.
    pub fn modified(original_content: &str) -> Self {
        Self {
            color: MODIFIED_INDICATOR,
            icon: true,
            text: Text::empty()
                .append(Text::translate("chat.tag.modified", &[]))
                .append(Text::literal("\n"))
                .append(Text::untrusted(original_content).with_color(text::GRAY)),
        }
    }
}

/// `ChatComponent.AlphaCalculator.timeBased`: opaque for 180 ticks, then
/// fading out quadratically over 20.
fn time_alpha(ticks: f32, added: u64) -> f32 {
    let mut t = 1.0 - (ticks - added as f32) / 200.0;
    t = (t * 10.0).clamp(0.0, 1.0);
    t * t
}
#[derive(Default)]
pub struct Chat {
    messages: VecDeque<Message>,
    /// Wrapped lines, newest first.
    lines: VecDeque<Line>,
    /// Sent messages and commands (ChatComponent.recentChat).
    pub recent: VecDeque<String>,
    history_capacity: Option<usize>,
    /// `CommandHistory`: the last commands, kept in `command_history.txt`
    /// in the game folder once `load_history` has set it.
    commands: Vec<String>,
    history_file: Option<std::path::PathBuf>,
    scroll: usize,
    new_since_scroll: bool,
    /// `ChatComponent`'s delayed queue size (`ChatListener.queueSize`): the
    /// `chat.queue` row under the messages, while Chat Delay holds some.
    pub queue: usize,
    pub options: ChatOptions,
    /// The smooth chat extra: a new line slides in from the left while it
    /// fades in, instead of appearing whole.
    pub smooth: bool,
    /// The message indicator extra, off: no indicator bar at the left of a line.
    pub hide_indicator: bool,
    /// Messages printed to stdout as `[CHAT]` (vanilla logs them).
    pub log: bool,
    /// Messages added since the start, for the control socket's events.
    pub received: u64,
    /// The last [`Message::id`] given.
    last_id: u64,
    /// Some message is not decided yet.
    undecided: bool,
    /// Some message shows otherwise than stored.
    has_displays: bool,
    /// Control events follow receipt order, not the positions of editable HUD lines.
    receipts: VecDeque<String>,
    /// The Chat option's `visibleMessageFilter` (`set_abilities`).
    abilities: ChatAbilities,
    /// `ChatComponent.messageDeletionQueue`: deletions of messages still
    /// too new to replace, with the tick from which they may be.
    deletions: Vec<(Box<Signature>, u64)>,
    qol: ChatQol,
    /// PvP & HUD's chat search is on: the screen shows its prompt.
    pub search_prompt: bool,
    /// PvP & HUD's chat search: only messages holding this (lower case) show.
    search: Option<String>,
    /// Key `(owner_mod, tag)` attached to the next message stored by `push_message`.
    next_key: Option<(String, String)>,
    /// The tests' clock in place of the local time.
    #[cfg(test)]
    clock: Option<(u8, u8)>,
}
/// `ChatComponent.QUEUE_EXPAND_ID`: the queue row's click event, handled by
/// the chat screen itself (`ChatListener.acceptNextDelayedMessage`).
pub const QUEUE_EXPAND_ID: &str = "minecraft:internal/expand_chat_queue";

/// How tall the queue row's clickable band is, under the messages (`chatBottom + 1 .. + 10`).
const QUEUE_ROW_HEIGHT: i32 = 9;
/// The room a press target keeps around its text for the focus outline, which is drawn on the
/// target's edge: a pixel left of the first glyph and a pixel under the line. The last glyph's
/// advance and the line's top row leave as much on the other two sides.
const PRESS_TARGET_ROOM: i32 = 1;

/// A stretch of the open chat a controller's focus lands on ([`Chat::press_targets`]).
#[derive(Clone, Debug, PartialEq)]
pub struct PressTarget {
    /// Its text, the target's name.
    pub text: String,
    /// Where it is, in GUI pixels: a pixel left of the text, the row above it, and the text.
    pub rect: [f32; 4],
    /// Where its focus outline goes: `rect` and a pixel more right and down.
    pub outline: [f32; 4],
}

/// The stretches of a chat line a press does something on, as (text, left, right) in the line's
/// own pixels: each run of text sharing one click event and, with `copy`, each run with none
/// that isn't blank.
fn pressable_runs(font: &crate::font::Font, content: &Text, copy: bool) -> Vec<(String, f32, f32)> {
    let content = content.resolve_legacy();
    let mut runs: Vec<(Option<&ClickEvent>, String, f32, f32)> = Vec::new();
    let mut x = 0.0;
    for span in &content.spans {
        let (click, left) = (span.click_event(), x);
        x += span
            .text
            .chars()
            .map(|c| font.advance(c, &span.style))
            .sum::<f32>();
        match runs.last_mut() {
            Some((last, text, _, right)) if *last == click => {
                text.push_str(&span.text);
                *right = x;
            }
            _ => runs.push((click, span.text.clone(), left, x)),
        }
    }
    runs.into_iter()
        .filter(|(click, text, ..)| click.is_some() || (copy && !text.trim().is_empty()))
        .map(|(_, text, left, right)| (text, left, right))
        .collect()
}

/// `ChatComponent`'s queue row: how many messages Chat Delay holds, with the
/// style that shows the next one (a click, and `chat.queue.tooltip` on hover).
pub fn queue_line(queued: usize) -> Text {
    Text::translate("chat.queue", &[Text::literal(queued.to_string())]).with_style(&Style {
        click: Some(ClickEvent::Custom {
            id: QUEUE_EXPAND_ID.into(),
            payload: None,
        }),
        hover: Some(std::sync::Arc::new(Text::translate(
            "chat.queue.tooltip",
            &[],
        ))),
        ..Style::default()
    })
}
impl Chat {
    /// Apply the local client's history policy without reserving space or rewrapping chat.
    /// A request can enlarge the histories, up to 16,384 entries each.
    pub fn configure_history_capacity(&mut self, requested: u32) {
        let capacity = requested.clamp(DEFAULT_HISTORY_CAPACITY, MAX_HISTORY_CAPACITY) as usize;
        self.history_capacity = Some(capacity);
        self.messages.truncate(capacity);
        self.lines.truncate(capacity);
        self.recent
            .drain(..self.recent.len().saturating_sub(capacity));
    }

    fn history_capacity(&self) -> usize {
        self.history_capacity
            .unwrap_or(DEFAULT_HISTORY_CAPACITY as usize)
    }

    pub fn lines_per_page(&self, focused: bool) -> usize {
        (self.options.height_px(focused) / self.options.line_height().max(1)) as usize
    }
    /// The wrapping width, `Mth.floor(getWidth() / getScale())`.
    fn max_width(&self) -> i32 {
        (f64::from(self.options.width_px()) / self.options.scale).floor() as i32
    }
    /// ChatComponent.addMessage: wrap, prepend and trim the display history. A
    /// message the Chat option hides is dropped, unlogged.
    #[horizon_mod_api_macros::replaceable]
    pub fn add(
        &mut self,
        atlas: &HudAtlas,
        content: Text,
        indicator: Option<u32>,
        source: ChatSource,
        ticks: u64,
        focused: bool,
    ) {
        let tag = indicator.map(|color| std::sync::Arc::new(Tag::system_single_player(color)));
        self.add_message(&atlas.font, content, tag, source, ticks, focused);
    }
    /// `add` of a player message with its signature, which a server's
    /// deletion names it by (`GuiMessage.signature`).
    pub fn add_signed(
        &mut self,
        atlas: &HudAtlas,
        content: Text,
        signature: Option<Signature>,
        tag: Option<Tag>,
        ticks: u64,
        focused: bool,
    ) {
        self.add_player_message(&atlas.font, content, signature, tag, ticks, focused);
    }
    #[cfg(test)]
    fn add_signed_message(
        &mut self,
        font: &crate::font::Font,
        content: Text,
        signature: Option<Signature>,
        ticks: u64,
        focused: bool,
    ) {
        self.add_player_message(font, content, signature, None, ticks, focused);
    }
    /// `ChatComponent.addPlayerMessage`: the tag the message's trust level made.
    fn add_player_message(
        &mut self,
        font: &crate::font::Font,
        content: Text,
        signature: Option<Signature>,
        tag: Option<Tag>,
        ticks: u64,
        focused: bool,
    ) {
        self.push_message(
            font,
            Message {
                id: 0,
                display: None,
                decided: false,
                added: ticks,
                time: (0, 0),
                repeats: 1,
                wrapped: 0,
                content,
                tag: tag.map(std::sync::Arc::new),
                source: ChatSource::Player,
                signature: signature.map(Box::new),
                key: None,
            },
            focused,
        );
    }
    fn add_message(
        &mut self,
        font: &crate::font::Font,
        content: Text,
        tag: Option<std::sync::Arc<Tag>>,
        source: ChatSource,
        ticks: u64,
        focused: bool,
    ) {
        self.push_message(
            font,
            Message {
                id: 0,
                display: None,
                decided: false,
                added: ticks,
                time: (0, 0),
                repeats: 1,
                wrapped: 0,
                content,
                tag,
                source,
                signature: None,
                key: None,
            },
            focused,
        );
    }
    /// Marks the next message added to this chat with `(owner, key)` so the
    /// same mod can later replace or remove it. Consumed on the next add
    /// attempt even if the message is filtered out.
    pub fn set_next_key(&mut self, owner: &str, key: &str) {
        self.next_key = Some((owner.to_owned(), key.to_owned()));
    }
    /// Clears any unconsumed key set by [`Self::set_next_key`].
    pub fn clear_next_key(&mut self) {
        self.next_key = None;
    }
    /// Replaces an existing message keyed by `(owner, key)` in place, keeping
    /// its position among the messages, refreshing its fade tick and timestamp,
    /// logging and counting it as a received message, and rewrapping the chat.
    /// Returns `true` if a matching message was found and replaced.
    pub fn replace_keyed(
        &mut self,
        atlas: &HudAtlas,
        owner: &str,
        key: &str,
        content: Text,
        ticks: u64,
        focused: bool,
    ) -> bool {
        self.replace_keyed_with(&atlas.font, owner, key, content, ticks, focused)
    }
    fn replace_keyed_with(
        &mut self,
        font: &crate::font::Font,
        owner: &str,
        key: &str,
        content: Text,
        ticks: u64,
        focused: bool,
    ) -> bool {
        let Some(idx) = self
            .messages
            .iter()
            .position(|m| m.key.as_ref().is_some_and(|(o, k)| o == owner && k == key))
        else {
            return false;
        };
        self.record_receipt(content.plain());
        let time = self.now();
        let newer_lines: usize = self.messages.iter().take(idx).map(|m| m.wrapped).sum();
        let old_wrapped = self.messages[idx].wrapped;
        let message = &mut self.messages[idx];
        message.added = ticks;
        message.time = time;
        message.repeats = 1;
        message.content = content;
        message.display = None;
        message.decided = false;
        self.undecided = true;
        self.rewrap(font);
        let new_wrapped = self.messages[idx].wrapped;
        if self.scroll > 0 {
            if self.scroll >= newer_lines + old_wrapped {
                self.scroll_by(new_wrapped as i32 - old_wrapped as i32, focused);
            } else if self.scroll > newer_lines {
                let offset = (self.scroll - newer_lines).min(new_wrapped);
                self.scroll = newer_lines + offset;
                self.scroll_by(0, focused);
            } else {
                self.scroll_by(0, focused);
            }
            if focused && self.scroll > 0 {
                self.new_since_scroll = true;
            }
        }
        true
    }
    /// Removes all messages keyed by `(owner, key)` and rewraps the chat.
    /// Returns how many messages were removed.
    pub fn remove_keyed(
        &mut self,
        atlas: &HudAtlas,
        owner: &str,
        key: &str,
        focused: bool,
    ) -> usize {
        self.remove_keyed_with(&atlas.font, owner, key, focused)
    }
    fn remove_keyed_with(
        &mut self,
        font: &crate::font::Font,
        owner: &str,
        key: &str,
        focused: bool,
    ) -> usize {
        let mut removed_below_scroll = 0usize;
        let mut cursor = 0usize;
        for m in &self.messages {
            let matches = m.key.as_ref().is_some_and(|(o, k)| o == owner && k == key);
            if matches && cursor < self.scroll {
                removed_below_scroll += m.wrapped.min(self.scroll - cursor);
            }
            cursor += m.wrapped;
        }
        let before = self.messages.len();
        self.messages
            .retain(|m| !m.key.as_ref().is_some_and(|(o, k)| o == owner && k == key));
        let removed = before - self.messages.len();
        if removed == 0 {
            return 0;
        }
        self.rewrap(font);
        if self.scroll > 0 {
            self.scroll_by(-(removed_below_scroll as i32), focused);
        }
        removed
    }
    fn record_receipt(&mut self, text: String) {
        // ChatComponent.logChatMessage: every message shown is in the log.
        let line = chat_log_line(&text);
        crate::logging::write_only(log::Level::Info, &line);
        if self.log {
            println!("{line}");
        }
        self.received += 1;
        if self.receipts.len() == DEFAULT_HISTORY_CAPACITY as usize {
            self.receipts.pop_back();
        }
        self.receipts.push_front(text);
    }
    /// Consume the newest `n` receipts for local chat events, newest first.
    pub fn take_receipts(&mut self, n: usize) -> Vec<String> {
        self.receipts.drain(..n.min(self.receipts.len())).collect()
    }
    #[horizon_mod_api_macros::replaceable]
    fn push_message(&mut self, font: &crate::font::Font, mut message: Message, focused: bool) {
        let next_key = self.next_key.take();
        if !self.abilities.shows(message.source) {
            return;
        }
        if message.key.is_none() {
            message.key = next_key;
        }
        self.record_receipt(message.content.plain());
        message.time = self.now();
        if self.qol.compact
            && let Some(last) = self.messages.front()
            && repeats(last, &message)
        {
            // The newest lines are that message's: they make way for its lines with the count.
            let mut last = self.messages.pop_front().unwrap();
            let shown = last.wrapped.min(self.lines.len());
            self.lines.drain(..shown);
            // A reader scrolled up keeps their view: only lines the merge adds move it.
            let (scroll, new_since_scroll) = (self.scroll, self.new_since_scroll);
            last.repeats += 1;
            last.decided = false;
            self.undecided = true;
            last.added = message.added;
            last.time = message.time;
            last.wrapped = self.add_lines(font, &last, focused);
            if scroll > 0 {
                self.scroll = scroll;
                self.new_since_scroll = new_since_scroll;
                self.scroll_by(last.wrapped as i32 - shown as i32, focused);
            }
            self.messages.push_front(last);
            return;
        }
        self.last_id += 1;
        message.id = self.last_id;
        self.undecided = true;
        message.wrapped = self.add_lines(font, &message, focused);
        if self.messages.len() == self.history_capacity() {
            self.messages.pop_back();
        }
        self.messages.push_front(message);
    }
    fn now(&self) -> (u8, u8) {
        #[cfg(test)]
        if let Some(time) = self.clock {
            return time;
        }
        local_time()
    }
    /// The lines `message` wraps to (none when the chat search hides it), added newest first.
    #[horizon_mod_api_macros::replaceable]
    fn add_lines(&mut self, font: &crate::font::Font, message: &Message, focused: bool) -> usize {
        let display = message.display.as_deref();
        if display.is_some_and(|display| display.hidden) {
            return 0;
        }
        let shown = display
            .and_then(|display| display.text.as_ref())
            .unwrap_or(&message.content);
        // What the chat shows: legacy `§` codes format the text, they aren't part of it.
        let whole = shown.strip_legacy().plain();
        if let Some(query) = &self.search
            && !whole.to_lowercase().contains(query.as_str())
        {
            return 0;
        }
        let whole: std::sync::Arc<str> = whole.into();
        let mut count = 0;
        // GuiMessage.splitLines: room for the tag's icon (its width, 4 before and 2 after).
        let icon = if message.tag.as_ref().is_some_and(|tag| tag.icon) {
            9 + 4 + 2
        } else {
            0
        };
        let width = self.max_width() - icon;
        let content = self.message_text(message);
        let capacity = self.history_capacity();
        let previous_lines = self.lines.len();
        font.for_each_wrapped_component(&content, width, |line| {
            if focused && self.scroll > 0 {
                self.new_since_scroll = true;
                // Vanilla scrolls against the pre-trim size, including earlier lines
                // of this message. Keep that anchor without allocating those extra slots.
                self.scroll_by_len(1, previous_lines + count, focused);
            }
            count += 1;
            if self.lines.len() == capacity {
                self.lines.pop_back();
            }
            self.lines.push_front(Line {
                tint: message.display.as_ref().and_then(|display| display.tint),
                added: message.added,
                content: line,
                tag: message.tag.clone(),
                message: whole.clone(),
            });
        });
        count
    }
    /// What a message's lines wrap (ComponentRenderUtils.wrapComponents):
    /// without Chat Colors its `§` codes are stripped (stripColor); with
    /// them the font draws them as formatting.
    fn displayed(&self, content: &Text) -> Text {
        if self.options.colors {
            content.resolve_legacy()
        } else {
            content.strip_legacy()
        }
    }
    /// A message's lines before wrapping: [`Chat::displayed`], with PvP & HUD's time before it
    /// and count after it, in grey.
    fn message_text(&self, message: &Message) -> Text {
        let display = message.display.as_deref();
        let content = self.displayed(
            display
                .and_then(|display| display.text.as_ref())
                .unwrap_or(&message.content),
        );
        let repeats = display
            .map(|display| display.repeats)
            .filter(|&repeats| repeats > 0)
            .unwrap_or(message.repeats);
        if !self.qol.timestamps && repeats <= 1 {
            return content;
        }
        let mut out = Text::empty();
        if self.qol.timestamps {
            let (h, m) = message.time;
            let time = Text::literal(format!("{h:02}:{m:02}"));
            out = out.append(
                Text::translate_with_fallback("horizon.chat.timestamp", "[%s] ", &[time])
                    .with_color(text::GRAY),
            );
        }
        out = out.append(content);
        if repeats > 1 {
            let count = Text::literal(repeats.to_string());
            out = out.append(
                Text::translate_with_fallback("horizon.chat.repeats", " (x%s)", &[count])
                    .with_color(text::GRAY),
            );
        }
        out
    }
    /// PvP & HUD's chat options; a change lays the lines out again.
    pub fn set_qol(&mut self, atlas: &HudAtlas, qol: ChatQol) {
        if self.qol != qol {
            self.qol = qol;
            self.scroll = 0;
            self.new_since_scroll = false;
            self.rewrap(&atlas.font);
        }
    }
    /// PvP & HUD's chat search: only the messages holding `query` (any case) show; `None` or
    /// an empty query shows them all again.
    pub fn set_search(&mut self, atlas: &HudAtlas, query: Option<&str>) {
        self.set_search_with(&atlas.font, query);
    }
    fn set_search_with(&mut self, font: &crate::font::Font, query: Option<&str>) {
        // Called each frame while searching: no work (nor allocation) for the same query.
        let blank = |q: &str| q.trim().is_empty();
        let same = match (&self.search, query) {
            (None, None) => true,
            (None, Some(q)) => blank(q),
            (Some(_), None) => false,
            (Some(current), Some(q)) => q.chars().flat_map(char::to_lowercase).eq(current.chars()),
        };
        if same {
            return;
        }
        let query = query
            .map(str::to_lowercase)
            .filter(|q| !q.trim().is_empty());
        if self.search != query {
            self.search = query;
            self.scroll = 0;
            self.new_since_scroll = false;
            self.rewrap(font);
        }
    }
    pub fn searching(&self) -> bool {
        self.search.is_some()
    }
    /// Re-wrap after a width or scale change (`ChatComponent.rescaleChat`):
    /// `resetChatScroll`, then the messages the Chat option shows.
    pub fn rescale(&mut self, atlas: &HudAtlas) {
        self.scroll = 0;
        self.new_since_scroll = false;
        self.rewrap(&atlas.font);
    }
    /// `ChatComponent.refreshTrimmedMessages`: the lines are laid out again
    /// where the reader was (`chatScrollbarPos` survives a filter change);
    /// `rescale` resets the scroll itself, as `rescaleChat` does.
    fn rewrap(&mut self, font: &crate::font::Font) {
        self.lines.clear();
        let mut messages = std::mem::take(&mut self.messages);
        for m in messages.iter_mut().rev() {
            m.wrapped = if self.abilities.shows(m.source) {
                self.add_lines(font, m, false)
            } else {
                0
            };
        }
        self.messages = messages;
    }
    /// The retained messages, oldest first: each one's id, the tick it was added and its
    /// stored text.
    pub fn retained(&self) -> impl Iterator<Item = (u64, u64, &Text)> {
        self.messages
            .iter()
            .rev()
            .map(|m| (m.id, m.added, &m.content))
    }
    /// The messages [`Self::decide`] has not been asked about since they changed, oldest
    /// first.
    pub fn undecided(&mut self) -> Vec<(u64, u64, Text)> {
        if !self.undecided {
            return Vec::new();
        }
        let pending: Vec<_> = self
            .messages
            .iter()
            .rev()
            .filter(|m| !m.decided)
            .map(|m| (m.id, m.added, m.content.clone()))
            .collect();
        // Those not asked about may have left the chat since.
        self.undecided = !pending.is_empty();
        pending
    }
    /// Asks about every retained message again. They keep showing as last decided until then.
    pub fn redecide(&mut self) {
        for m in &mut self.messages {
            m.decided = false;
        }
        self.undecided = true;
    }
    /// How messages show from now, by id; [`MessageDisplay::default`] is as stored. Lays the
    /// lines out again only when something shown changed.
    pub fn decide(
        &mut self,
        font: &crate::font::Font,
        decisions: Vec<(u64, MessageDisplay)>,
        focused: bool,
    ) {
        let mut decisions = decisions.into_iter().peekable();
        let mut changed = false;
        // Both run oldest first.
        for m in self.messages.iter_mut().rev() {
            let Some((_, display)) = decisions.next_if(|(id, _)| *id == m.id) else {
                continue;
            };
            m.decided = true;
            let display = (display != MessageDisplay::default()).then(|| Box::new(display));
            self.has_displays |= display.is_some();
            if m.display != display {
                m.display = display;
                changed = true;
            }
        }
        self.undecided = self.messages.iter().any(|m| !m.decided);
        if changed {
            self.rewrap_in_place(font, focused);
        }
    }
    /// Shows every message as stored again (no mod decides any more).
    pub fn forget_displays(&mut self, font: &crate::font::Font, focused: bool) {
        if !std::mem::take(&mut self.has_displays) {
            return;
        }
        for m in &mut self.messages {
            m.display = None;
            m.decided = false;
        }
        self.undecided = true;
        self.rewrap_in_place(font, focused);
    }
    /// [`Self::rewrap`] for lines that come and go under a scrolled reader, who stays at
    /// the line they were reading.
    fn rewrap_in_place(&mut self, font: &crate::font::Font, focused: bool) {
        // The message of the reader's lowest line, and how far into it that line is.
        let mut below = 0;
        let anchor = self.messages.iter().find_map(|m| {
            let offset = self.scroll.checked_sub(below)?;
            below += m.wrapped;
            (offset < m.wrapped).then_some((m.id, offset))
        });
        self.rewrap(font);
        if let Some((id, offset)) = anchor
            && self.scroll > 0
        {
            let mut below = 0;
            for m in &self.messages {
                if m.id == id {
                    self.scroll = below + offset.min(m.wrapped.saturating_sub(1));
                    break;
                }
                below += m.wrapped;
            }
        }
        self.scroll_by(0, focused);
    }
    /// `ChatComponent.setVisibleMessageFilter`: the Chat option changed;
    /// the messages it now hides leave the chat, those it shows again return.
    pub fn set_abilities(&mut self, font: &crate::font::Font, abilities: ChatAbilities) {
        if self.abilities != abilities {
            self.abilities = abilities;
            self.rewrap(font);
        }
    }
    /// Whether a message from `source` would show (`visibleMessagesFilter`).
    pub fn shows(&self, source: ChatSource) -> bool {
        self.abilities.shows(source)
    }
    /// ChatComponent.clearMessages(true) reloads command history after
    /// clearing the ordinary messages typed on this connection.
    pub fn clear_with_history(&mut self) {
        self.clear();
        self.recent.clear();
        self.recent.extend(self.commands.iter().cloned());
    }
    pub fn clear(&mut self) {
        self.messages.clear();
        self.lines.clear();
        self.deletions.clear();
        self.next_key = None;
        self.scroll = 0;
        self.new_since_scroll = false;
        self.undecided = false;
        self.has_displays = false;
    }
    /// Takes the clicks that act on a server (commands, dialogs, custom
    /// actions) off the lines kept from an earlier connection, which must not
    /// act on the next one. Text, hover, links and copying stay.
    pub fn retire_server_clicks(&mut self) {
        let acts = |click: &Option<ClickEvent>| {
            matches!(
                click,
                Some(
                    ClickEvent::RunCommand(_)
                        | ClickEvent::SuggestCommand(_)
                        | ClickEvent::ShowDialog(_)
                        | ClickEvent::Custom { .. }
                )
            )
        };
        let retire = |content: &mut Text| {
            let found = content.spans.iter().any(|span| acts(&span.style.click));
            if found {
                *content = content.map_styles(|style| {
                    if acts(&style.click) {
                        style.click = None;
                    }
                });
            }
            found
        };
        for m in &mut self.messages {
            // A mod's replacement text is kept from the earlier connection too.
            if let Some(text) = m.display.as_deref_mut().and_then(|d| d.text.as_mut()) {
                retire(text);
            }
            // The stored text changed: ask about it again.
            if retire(&mut m.content) {
                m.decided = false;
                self.undecided = true;
            }
        }
        for line in &mut self.lines {
            retire(&mut line.content);
        }
    }
    /// `ChatComponent.deleteMessage`: the server deleted a message. One
    /// shown for 60 ticks becomes the grey "deleted" marker now; a newer
    /// one waits until then (`messageDeletionQueue`).
    pub fn delete_message(&mut self, atlas: &HudAtlas, signature: &Signature, ticks: u64) {
        self.delete_message_with(&atlas.font, signature, ticks);
    }
    fn delete_message_with(&mut self, font: &crate::font::Font, signature: &Signature, ticks: u64) {
        if let Some(delayed) = self.delete_or_delay(font, signature, ticks) {
            self.deletions.push((Box::new(*signature), delayed));
        }
    }
    /// `ChatComponent.tick` (`processMessageDeletionQueue`): the delayed
    /// deletions whose message has shown long enough.
    pub fn tick(&mut self, atlas: &HudAtlas, ticks: u64) {
        self.process_deletions(&atlas.font, ticks);
    }
    fn process_deletions(&mut self, font: &crate::font::Font, ticks: u64) {
        let mut deletions = std::mem::take(&mut self.deletions);
        deletions.retain(|(signature, after)| {
            ticks < *after || self.delete_or_delay(font, signature, ticks).is_some()
        });
        self.deletions = deletions;
    }
    /// `ChatComponent.deleteMessageOrDelay`: the newest message with this
    /// signature, replaced by `createDeletedMarker` once 60 ticks have
    /// passed since it was added; otherwise the tick to retry from.
    fn delete_or_delay(
        &mut self,
        font: &crate::font::Font,
        signature: &Signature,
        ticks: u64,
    ) -> Option<u64> {
        let message = self
            .messages
            .iter_mut()
            .find(|m| m.signature.as_deref() == Some(signature))?;
        let deletable = message.added + DELETION_DELAY;
        if ticks < deletable {
            return Some(deletable);
        }
        *message = Message {
            id: message.id,
            display: None,
            decided: false,
            added: message.added,
            time: message.time,
            repeats: 1,
            wrapped: 0,
            content: Self::deleted_marker(),
            tag: Some(std::sync::Arc::new(Tag::system())),
            source: ChatSource::Server,
            signature: None,
            key: None,
        };
        self.undecided = true;
        // refreshTrimmedMessages.
        self.rewrap(font);
        None
    }
    /// `ChatComponent.DELETED_CHAT_MESSAGE`: grey, italic.
    fn deleted_marker() -> Text {
        Text::translate("chat.deleted_marker", &[])
            .with_color(text::GRAY)
            .italic()
    }
    /// `new CommandHistory(gameFolder)`: the commands kept from earlier runs
    /// start the chat's history (`ChatComponent`'s constructor).
    pub fn load_history(&mut self, game_folder: &std::path::Path) {
        let file = game_folder.join(COMMAND_HISTORY_FILE);
        if let Ok(text) = std::fs::read_to_string(&file) {
            self.commands = text.lines().map(str::to_owned).collect();
            self.recent.extend(self.commands.iter().cloned());
        }
        self.history_file = Some(file);
    }
    /// `ChatComponent.addRecentChat`: a command also goes to the saved history.
    #[horizon_mod_api_macros::replaceable]
    pub fn add_recent(&mut self, message: &str) {
        if self.recent.back().map(String::as_str) != Some(message) {
            if self.recent.len() >= self.history_capacity() {
                self.recent.pop_front();
            }
            self.recent.push_back(message.to_owned());
        }
        if message.starts_with('/') && self.commands.last().map(String::as_str) != Some(message) {
            if self.commands.len() >= MAX_PERSISTED_COMMAND_HISTORY {
                self.commands.remove(0);
            }
            self.commands.push(message.to_owned());
            if let Some(file) = &self.history_file {
                let mut text = self.commands.join("\n");
                text.push('\n');
                if let Err(e) = std::fs::write(file, text) {
                    log::error!(
                        "Failed to write {COMMAND_HISTORY_FILE}, command history will be missing: {e}"
                    );
                }
            }
        }
    }
    pub fn reset_scroll(&mut self) {
        self.scroll = 0;
        self.new_since_scroll = false;
    }
    /// The lines scrolled up from the newest, and whether a message came since.
    pub fn scroll_position(&self) -> (usize, bool) {
        (self.scroll, self.new_since_scroll)
    }
    /// Scrolls to `lines` above the newest, within the focused chat's pages.
    pub fn set_scroll(&mut self, lines: u32) {
        let target = i32::try_from(lines).unwrap_or(i32::MAX);
        let current = i32::try_from(self.scroll).unwrap_or(i32::MAX);
        self.scroll_by(target.saturating_sub(current), true);
    }
    pub fn scroll_by(&mut self, dir: i32, focused: bool) {
        self.scroll_by_len(dir, self.lines.len(), focused);
    }
    /// [`Chat::scroll_by`] for a list of `len` lines.
    fn scroll_by_len(&mut self, dir: i32, len: usize, focused: bool) {
        let max = len.saturating_sub(self.lines_per_page(focused)) as i32;
        let pos = (self.scroll as i32 + dir).min(max);
        if pos <= 0 {
            self.scroll = 0;
            self.new_since_scroll = false;
        } else {
            self.scroll = pos as usize;
        }
    }
    /// `ChatComponent.extractRenderState` (background mode unless `focused`)
    /// on a screen `height` GUI pixels tall at `Hud.tickCount` `ticks`.
    pub fn layout(&self, height: i32, ticks: f32, focused: bool) -> Vec<GuiDraw> {
        let total = self.lines.len();
        if total == 0 {
            return Vec::new();
        }
        let o = &self.options;
        let scale = o.scale as f32;
        let max_width = hud_layout::ceil(o.width_px() as f32 / scale);
        let chat_bottom = hud_layout::floor((height - 40) as f32 / scale);
        let text_opacity = o.opacity as f32 * 0.9 + 0.1;
        let background_opacity = o.background_opacity as f32;
        let entry_height = o.line_height();
        let bottom_to_text =
            (8.0 * (o.line_spacing + 1.0) - 4.0 * o.line_spacing + 0.5).floor() as i32;
        // Vanilla's 200-tick fade reads the whole GUI ticks
        // (`Hud.getGuiTicks`); only the smooth chat extra eases it per frame.
        let fade_ticks = if self.smooth { ticks } else { ticks.floor() };
        let alpha_of = |line: &Line| {
            if focused {
                1.0
            } else {
                time_alpha(fade_ticks, line.added)
            }
        };
        // The smooth chat extra: how far into its intro a line is, 0 at the
        // tick it was added and 1 once it has arrived, as (alpha, offset x).
        let intro_of = |line: &Line| {
            if focused || !self.smooth {
                return (1.0, 0.0);
            }
            let t = ((ticks - line.added as f32) / INTRO_TICKS).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t) * (1.0 - t);
            (eased, (eased - 1.0) * INTRO_WIDTH)
        };
        let visible = total
            .saturating_sub(self.scroll)
            .min(self.lines_per_page(focused));
        // Both passes share one inline page (180 px at 9 px per line).
        // Larger custom pages spill without clipping rows.
        let lines: smallvec::SmallVec<[(usize, &Line, f32, f32); 20]> = (0..visible)
            .rev()
            .map(|i| (i, &self.lines[i + self.scroll]))
            .map(|(i, line)| {
                let (eased, slide) = intro_of(line);
                (i, line, alpha_of(line) * eased, slide)
            })
            .filter(|(_, _, alpha, _)| *alpha > 1.0e-5)
            .collect();
        let mut out = vec![GuiDraw::Push(vec![
            PoseOp::Scale(scale, scale),
            PoseOp::Translate(4.0, 0.0),
        ])];
        for &(i, line, alpha, slide) in &lines {
            let bottom = chat_bottom - i as i32 * entry_height;
            if slide != 0.0 {
                out.push(GuiDraw::Push(vec![PoseOp::Translate(slide, 0.0)]));
            }
            out.push(hud_layout::fill(
                -4,
                bottom - entry_height,
                max_width + 4 + 4,
                bottom,
                hud_layout::as8(alpha * background_opacity) << 24
                    | line.tint.unwrap_or(0) & 0xFF_FFFF,
            ));
            if slide != 0.0 {
                out.push(GuiDraw::Pop);
            }
        }
        for &(i, line, alpha, slide) in &lines {
            let bottom = chat_bottom - i as i32 * entry_height;
            if slide != 0.0 {
                out.push(GuiDraw::Push(vec![PoseOp::Translate(slide, 0.0)]));
            }
            let opacity = alpha * text_opacity;
            let color = hud_layout::white(opacity);
            if color >> 24 != 0 {
                out.push(GuiDraw::Text {
                    text: line.content.clone(),
                    x: 0,
                    y: bottom - bottom_to_text,
                    color,
                    shadow: true,
                });
            }
            if let Some(tag) = line.tag.as_ref().filter(|_| !self.hide_indicator) {
                let color = hud_layout::as8(opacity) << 24 | tag.color & 0xFF_FFFF;
                out.push(hud_layout::fill(
                    -4,
                    bottom - entry_height,
                    -2,
                    bottom,
                    color,
                ));
            }
            if slide != 0.0 {
                out.push(GuiDraw::Pop);
            }
        }
        if focused {
            let count = lines.len() as i32;
            let chat_height = count * entry_height;
            let virtual_height = total as i32 * entry_height;
            let y = self.scroll as i32 * chat_height / total as i32 - chat_bottom;
            let height = chat_height * chat_height / virtual_height;
            if virtual_height != chat_height {
                let alpha: u32 = if y > 0 { 170 } else { 96 };
                let color = if self.new_since_scroll {
                    0xCC3333
                } else {
                    0x3333AA
                };
                let x = max_width + 4;
                out.push(hud_layout::fill(
                    x,
                    -y,
                    x + 2,
                    -y - height,
                    alpha << 24 | color,
                ));
                out.push(hud_layout::fill(
                    x + 2,
                    -y,
                    x + 1,
                    -y - height,
                    alpha << 24 | 0xCCCCCC,
                ));
            }
        }
        if self.queue > 0 {
            // ChatComponent: the queue row under the messages, a background
            // band and the count at half text opacity.
            out.push(hud_layout::fill(
                -2,
                chat_bottom,
                max_width + 4,
                chat_bottom + 9,
                hud_layout::as8(background_opacity) << 24,
            ));
            out.push(GuiDraw::Text {
                text: queue_line(self.queue),
                x: 0,
                y: chat_bottom + 1,
                color: hud_layout::white(0.5 * text_opacity),
                shadow: true,
            });
        }
        out.push(GuiDraw::Pop);
        out
    }
    /// `ChatComponent`'s queue row under the cursor while the chat is open: the
    /// style of its glyph (`queue_line`'s click and hover).
    pub fn queue_style_at(
        &self,
        font: &crate::font::Font,
        height: i32,
        x: f64,
        y: f64,
    ) -> Option<Style> {
        if self.queue == 0 || self.lines.is_empty() {
            return None;
        }
        let o = &self.options;
        let scale = o.scale as f32;
        let chat_bottom = hud_layout::floor((height - 40) as f32 / scale);
        let (mouse_x, mouse_y) = (x / f64::from(scale) - 4.0, y / f64::from(scale));
        if mouse_y < f64::from(chat_bottom + 1) || mouse_y >= f64::from(chat_bottom + 10) {
            return None;
        }
        let line = queue_line(self.queue);
        let mut x = mouse_x;
        if x < 0.0 {
            return None;
        }
        for (c, style) in line.resolve_legacy().chars() {
            x -= f64::from(font.advance(c, style));
            if x < 0.0 {
                return Some(style.clone());
            }
        }
        None
    }
    /// Draws [`Chat::layout`] into the HUD batch, and with the chat screen
    /// open the restricted prompt above the lines.
    pub fn draw(&self, batch: &mut HudBatch, atlas: &HudAtlas, ticks: f32, focused: bool) {
        self.draw_at(batch, atlas, ticks, focused, [0.0; 2]);
    }
    /// [`Chat::draw`] moved by `offset` GUI pixels (a mod's `CustomizeGuiOverlayEvent.Chat`,
    /// `Gui.renderChat`'s translate).
    pub fn draw_at(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        ticks: f32,
        focused: bool,
        offset: [f32; 2],
    ) {
        let paint = |batch: &mut HudBatch, draws: Vec<GuiDraw>| {
            hud_layout::paint_translated(batch, atlas, &draws, offset);
        };
        paint(batch, self.layout(batch.height as i32, ticks, focused));
        let restricted = focused && self.abilities.any_restriction();
        if restricted {
            paint(
                batch,
                self.restricted_prompt(&atlas.font, batch.height as i32),
            );
        }
        if focused && self.search_prompt {
            let row = if restricted { 2 } else { 1 };
            paint(
                batch,
                self.search_prompt(&atlas.font, batch.height as i32, row),
            );
        }
    }
    /// `ChatComponent.extractRenderState` for `FOREGROUND_RESTRICTED`: a
    /// background row and the red, underlined "Chat is restricted" line in
    /// the row above the messages, clipped to the chat's width.
    fn restricted_prompt(&self, font: &crate::font::Font, height: i32) -> Vec<GuiDraw> {
        let prompt = Text::translate("chat_screen.restricted", &[]).with_style(&Style {
            color: Some(text::RED),
            underlined: Some(true),
            ..Style::default()
        });
        self.prompt_above(font, height, prompt, 1)
    }
    /// PvP & HUD's chat search: a yellow "Search chat:" line above the lines while the box holds
    /// the query.
    fn search_prompt(&self, font: &crate::font::Font, height: i32, row: i32) -> Vec<GuiDraw> {
        let label = Text::translate_with_fallback("horizon.chat.search", "Search chat:", &[]);
        self.prompt_above(font, height, label.with_color(text::YELLOW), row)
    }
    /// A line `row` lines above the shown ones, on the chat's background.
    fn prompt_above(
        &self,
        font: &crate::font::Font,
        height: i32,
        prompt: Text,
        row: i32,
    ) -> Vec<GuiDraw> {
        let o = &self.options;
        let scale = o.scale as f32;
        let max_width = hud_layout::ceil(o.width_px() as f32 / scale);
        let chat_bottom = hud_layout::floor((height - 40) as f32 / scale);
        let entry_height = o.line_height();
        let bottom_to_text =
            (8.0 * (o.line_spacing + 1.0) - 4.0 * o.line_spacing + 0.5).floor() as i32;
        let shown = self
            .lines
            .len()
            .saturating_sub(self.scroll)
            .min(self.lines_per_page(true));
        let top = chat_bottom - (shown as i32 + row) * entry_height;
        let mut prompt = prompt;
        // ComponentRenderUtils.clipText: a prompt wider than the chat width is
        // cut at the width left after the ellipsis, and the ellipsis appended.
        let total: f32 = prompt
            .chars()
            .map(|(c, style)| font.advance(c, style))
            .sum();
        if total > max_width as f32 {
            let ellipsis: f32 = "..."
                .chars()
                .map(|c| font.advance(c, &Style::default()))
                .sum();
            let room = max_width as f32 - ellipsis;
            let mut width = 0.0;
            let fits = prompt
                .chars()
                .take_while(|(c, style)| {
                    width += font.advance(*c, style);
                    width <= room
                })
                .count();
            prompt = prompt.slice(0, fits).append(Text::literal("..."));
        }
        vec![
            GuiDraw::Push(vec![
                PoseOp::Scale(scale, scale),
                PoseOp::Translate(4.0, 0.0),
            ]),
            hud_layout::fill(
                -2,
                top,
                max_width + 4 + 4,
                top + entry_height,
                hud_layout::as8(o.background_opacity as f32) << 24,
            ),
            GuiDraw::Text {
                text: prompt,
                x: 0,
                y: top + entry_height - bottom_to_text - 1,
                color: hud_layout::white(o.opacity as f32 * 0.9 + 0.1),
                shadow: true,
            },
            GuiDraw::Pop,
        ]
    }
    /// The click action under a GUI-space cursor while chat is focused.
    pub fn click_at(
        &self,
        font: &crate::font::Font,
        height: i32,
        x: f64,
        y: f64,
    ) -> Option<ClickEvent> {
        self.style_at(font, height, x, y)?.click
    }
    /// The whole text of the message under a GUI-space cursor while chat is focused (PvP &
    /// HUD's copy on click), without its time or count.
    pub fn message_at(&self, height: i32, x: f64, y: f64) -> Option<&str> {
        let (line, x) = self.line_at(height, x, y)?;
        (x >= 0.0).then_some(&*line.message)
    }
    /// The hover text under a GUI-space cursor while chat is focused
    /// (ChatScreen.render's `renderComponentHoverEffect`).
    pub fn hover_at(&self, font: &crate::font::Font, height: i32, x: f64, y: f64) -> Option<Text> {
        self.style_at(font, height, x, y)?
            .hover
            .map(std::sync::Arc::unwrap_or_clone)
    }
    /// The wrapped line under a GUI-space cursor while chat is focused, and
    /// the cursor's x within it (the text starts at 0).
    fn line_at(&self, height: i32, x: f64, y: f64) -> Option<(&Line, f64)> {
        let scale = self.options.scale as f32;
        let x = x / f64::from(scale) - 4.0;
        let bottom = hud_layout::floor((height - 40) as f32 / scale);
        let from_bottom = f64::from(bottom) - y / f64::from(scale);
        if x >= f64::from(self.max_width()) || from_bottom <= 0.0 {
            return None;
        }
        let row = (from_bottom / f64::from(self.options.line_height())).ceil() as usize - 1;
        if row >= self.lines_per_page(true) {
            return None;
        }
        Some((self.lines.get(self.scroll + row)?, x))
    }
    /// ChatComponent.captureClickableText (through `ActiveTextCollector.ClickableStyleFinder`).
    pub fn style_at(
        &self,
        font: &crate::font::Font,
        height: i32,
        x: f64,
        y: f64,
    ) -> Option<crate::text::Style> {
        let (line, mut x) = self.line_at(height, x, y)?;
        if x < 0.0 {
            return None;
        }
        let content = line.content.resolve_legacy();
        for span in &content.spans {
            for c in span.text.chars() {
                x -= f64::from(font.advance(c, &span.style));
                if x < 0.0 {
                    let mut style = span.style.clone();
                    style.click = span.click_event().cloned();
                    return Some(style);
                }
            }
        }
        None
    }
    /// What a press does something on in the open chat, for a controller's focus to land on: the
    /// text and the GUI-pixel rectangle of each stretch of the lines in view that has a click
    /// event, and of the queue row. With `copy` (PvP & HUD's copy on click) the text between
    /// them too, which copies its message. A press at a rectangle's middle is the one
    /// [`Chat::style_at`], [`Chat::queue_style_at`] and [`Chat::message_at`] find there.
    ///
    /// Neighbouring rectangles touch and never overlap, or the D-pad couldn't step from one to
    /// the next (`focus_step_strict`); each [`PressTarget::outline`] reaches a pixel further
    /// right and down, so the focus outline keeps clear of the text on every side.
    pub fn press_targets(
        &self,
        font: &crate::font::Font,
        height: i32,
        copy: bool,
    ) -> Vec<PressTarget> {
        let scale = self.options.scale as f32;
        let chat_bottom = hud_layout::floor((height - 40) as f32 / scale);
        let entry_height = self.options.line_height();
        let max_width = self.max_width() as f32;
        let mut out = Vec::new();
        // GUI pixels from the lines' own (`layout`'s scale and 4 px margin), `rows` tall from
        // `top`, the row above the text.
        let room = PRESS_TARGET_ROOM as f32;
        let mut row = |content: &Text, top: i32, rows: i32, copy: bool| {
            for (text, left, right) in pressable_runs(font, content, copy) {
                let width = right.min(max_width) - left;
                if width > 0.0 {
                    let rect = [left + 4.0 - room, top as f32, width, rows as f32];
                    let [x, y, w, h] = rect;
                    out.push(PressTarget {
                        text,
                        rect: rect.map(|v| v * scale),
                        outline: [x, y, w + room, h + room].map(|v| v * scale),
                    });
                }
            }
        };
        let visible = self
            .lines
            .len()
            .saturating_sub(self.scroll)
            .min(self.lines_per_page(true));
        for i in 0..visible {
            let line = &self.lines[i + self.scroll];
            let pressable = copy || line.content.spans.iter().any(|s| s.click_event().is_some());
            if pressable {
                let top = chat_bottom - (i as i32 + 1) * entry_height;
                row(&line.content, top, entry_height, copy);
            }
        }
        if self.queue > 0 && !self.lines.is_empty() {
            // Its text starts on its band's first row, a line's on its second.
            let top = chat_bottom + 1 - PRESS_TARGET_ROOM;
            let rows = QUEUE_ROW_HEIGHT + PRESS_TARGET_ROOM;
            row(&queue_line(self.queue), top, rows, false);
        }
        out
    }
    /// `DrawingFocusedGraphicsAccess.handleTag` and `handleTagIcon` with the
    /// cursor at GUI position `(x, y)` while chat is focused: the tooltip of
    /// the tag under it (its bar, or its icon) and the icons to draw, those
    /// under the cursor and those of the message the cursor is over.
    pub fn focused_tags(
        &self,
        font: &crate::font::Font,
        height: i32,
        x: f64,
        y: f64,
    ) -> (Option<Text>, Vec<GuiDraw>) {
        let o = &self.options;
        let scale = o.scale as f32;
        let chat_bottom = hud_layout::floor((height - 40) as f32 / scale);
        let entry_height = o.line_height();
        let bottom_to_text =
            (8.0 * (o.line_spacing + 1.0) - 4.0 * o.line_spacing + 0.5).floor() as i32;
        let (mouse_x, mouse_y) = (x / f64::from(scale) - 4.0, y / f64::from(scale));
        let inside = |left: i32, top: i32, right: i32, bottom: i32| {
            mouse_x >= f64::from(left)
                && mouse_x < f64::from(right)
                && mouse_y >= f64::from(top)
                && mouse_y < f64::from(bottom)
        };
        let visible = self
            .lines
            .len()
            .saturating_sub(self.scroll)
            .min(self.lines_per_page(true));
        let mut tooltip = None;
        let mut icons = Vec::new();
        let mut hovered_message = false;
        for i in (0..visible).rev() {
            let index = i + self.scroll;
            let line = &self.lines[index];
            let bottom = chat_bottom - i as i32 * entry_height;
            let top = bottom - entry_height;
            // Measuring lays the line out: only for the row under the cursor or a tag's icon.
            let measured =
                inside(0, top, i32::MAX, bottom) || line.tag.as_ref().is_some_and(|tag| tag.icon);
            let width = if measured {
                font.width_text(&line.content).ceil() as i32
            } else {
                0
            };
            hovered_message |= inside(0, top, width, bottom);
            // GuiMessage.Line.endOfEntry: the next newer line is another message's.
            let end_of_entry = index == 0
                || match (&line.tag, &self.lines[index - 1].tag) {
                    (Some(a), Some(b)) => !std::sync::Arc::ptr_eq(a, b),
                    (None, None) => false,
                    _ => true,
                };
            let force_icon = end_of_entry && hovered_message;
            if end_of_entry {
                hovered_message = false;
            }
            let Some(tag) = &line.tag else { continue };
            if inside(-4, top, -2, bottom) {
                tooltip = Some(tag.text.clone());
            }
            if tag.icon {
                let (left, text_bottom) = (width + 4, bottom - bottom_to_text + 9);
                let icon_top = text_bottom - 9 - 1;
                let over = inside(left, icon_top, left + 9, text_bottom);
                if over {
                    tooltip = Some(tag.text.clone());
                }
                if force_icon || over {
                    icons.push(GuiDraw::Sprite {
                        sprite: "icon/chat_modified".into(),
                        x: left,
                        y: icon_top,
                        w: 9,
                        h: 9,
                        region: None,
                        color: hud_layout::WHITE,
                        blend: hud_layout::Blend::Textured,
                    });
                }
            }
        }
        if icons.is_empty() {
            return (tooltip, icons);
        }
        let mut draws = vec![GuiDraw::Push(vec![
            PoseOp::Scale(scale, scale),
            PoseOp::Translate(4.0, 0.0),
        ])];
        draws.extend(icons);
        draws.push(GuiDraw::Pop);
        (tooltip, draws)
    }
    /// Plain text of the newest messages (for tests and the control socket).
    pub fn recent_lines(&self, n: usize) -> Vec<String> {
        self.messages
            .iter()
            .take(n)
            .map(|m| m.content.plain())
            .collect()
    }
    /// The newest messages as components, styles included (control socket).
    pub fn recent_components(&self, n: usize) -> Vec<serde_json::Value> {
        self.messages
            .iter()
            .take(n)
            .map(|m| m.content.component())
            .collect()
    }
}

/// `SuggestionsList.getNarrationMessage` for entry `index` of `count`.
fn suggestion_narration(index: usize, count: usize, text: &str, tooltip: Option<&str>) -> Text {
    let mut args = vec![
        Text::literal((index + 1).to_string()),
        Text::literal(count.to_string()),
        Text::literal(text),
    ];
    match tooltip {
        Some(tooltip) => {
            args.push(Text::literal(tooltip));
            Text::translate("narration.suggestion.tooltip", &args)
        }
        None => Text::translate("narration.suggestion", &args),
    }
}

/// `CommandSuggestions.SuggestionsList`.
#[derive(Clone, Debug)]
struct SuggestionList {
    /// `rect`: x, y, width, height.
    rect: [i32; 4],
    original: String,
    list: Vec<Suggestion>,
    offset: usize,
    current: usize,
    last_mouse: (i32, i32),
    tab_cycles: bool,
    /// `lastNarratedEntry`: the entry the narrator last said (-1: none yet).
    last_narrated: isize,
}
impl SuggestionList {
    /// `getNarrationMessage`: "Selected suggestion 2 out of 5: …", with its
    /// tooltip when it has one. It marks the entry said.
    fn narration_message(&mut self) -> Text {
        self.last_narrated = self.current as isize;
        let s = &self.list[self.current];
        suggestion_narration(self.current, self.list.len(), &s.text, s.tooltip.as_deref())
    }
    fn contains(&self, x: i32, y: i32) -> bool {
        let [rx, ry, w, h] = self.rect;
        x >= rx && x <= rx + w && y >= ry && y <= ry + h
    }
}

/// What a key did on the chat screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatAction {
    None,
    /// Escape: the screen closes.
    Close,
    /// Enter: the message is sent and the screen closes.
    Submit(String),
}

/// The dispatcher and registries the suggestions come from.
pub struct Commands<'a> {
    pub dispatcher: &'a Dispatcher,
    pub registries: &'a Registries,
}

/// `CommandSuggestions`' constructor arguments: how a screen's suggestions
/// parse and where they are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuggestLayout {
    /// `commandsOnly`: the input is a command without a leading `/`.
    pub commands_only: bool,
    /// `onlyShowIfCursorPastError`: completions from the command's start,
    /// not only past the `/`.
    pub only_past_error: bool,
    /// `suggestionLineLimit`.
    pub line_limit: usize,
    /// `anchorToBottom`: the list and usage over a box at the bottom, else
    /// under one at the top (y 72).
    pub anchor_to_bottom: bool,
    /// `fillColor`: behind the list and the usage lines.
    pub fill: i32,
}
impl SuggestLayout {
    /// ChatScreen.init's `CommandSuggestions`.
    pub const CHAT: Self = Self {
        commands_only: false,
        only_past_error: false,
        line_limit: 10,
        anchor_to_bottom: true,
        fill: FILL,
    };
    /// AbstractCommandBlockEditScreen.init's `CommandSuggestions`.
    pub const COMMAND_BLOCK: Self = Self {
        commands_only: true,
        only_past_error: true,
        line_limit: 7,
        anchor_to_bottom: false,
        fill: i32::MIN,
    };
}

/// A suggestion accepted by Tab or a click (`SuggestionsList.useSuggestion`).
#[derive(Debug, PartialEq, Eq)]
pub struct SuggestionCompletion {
    /// The suggestion list's original input, also when cycling with Tab.
    pub original: String,
    /// The replaced range in `original`, as Java UTF-16 start/end offsets.
    pub range: (usize, usize),
    pub text: String,
    /// The resulting input, after the text field's length limit.
    pub input: String,
}

/// The open chat screen: vanilla's `ChatScreen` with its `EditBox` and
/// `CommandSuggestions` (argument colouring, usage lines, parse errors,
/// the suggestion list, Tab completion, history).
pub struct ChatScreen {
    pub input: TextField,
    /// `ChatScreen.isDraft`: the box opened with the draft saved last time and
    /// has not been edited since. A draft draws grey italic, and the first
    /// Backspace clears the whole box instead of one character.
    is_draft: bool,
    width: i32,
    height: i32,
    history_buffer: String,
    history_pos: usize,
    parse: Option<ParseResults>,
    /// The completions at the cursor (`pendingSuggestions`): range start (bytes) and list.
    pending: Option<(usize, Vec<Suggestion>)>,
    /// Completions waiting for the server's (an `ask_server` node at the
    /// cursor): `pendingSuggestions` is not done until they come.
    awaiting: Option<Awaiting>,
    /// The request to send (`ServerboundCommandSuggestionPacket`): id and
    /// the command up to the cursor.
    request: Option<(i32, String)>,
    /// Whether mods may add to the list (`take_chat_query`).
    chat_query: ChatQuery,
    /// A command's list is complete and mods are still to be asked
    /// (`take_command_query`).
    command_query: bool,
    suggestions: Option<SuggestionList>,
    completion: Option<SuggestionCompletion>,
    usage: Vec<Text>,
    usage_position: i32,
    usage_width: i32,
    allow_suggestions: bool,
    keep_suggestions: bool,
    pub auto_suggestions: bool,
    /// `CommandSuggestions.setRestrictions`: what the Chat option allows.
    pub abilities: ChatAbilities,
    pub layout: SuggestLayout,
    /// `MouseHandler.lastClick`: a click within 250 ms of the last one on
    /// this screen is a double click.
    last_click: Option<std::time::Instant>,
    /// The left button is held after a press in the input box (`EditBox.onDrag`).
    input_drag: bool,
}
/// Where the chat box's list stands with mods' completions
/// (`ChatScreen::take_chat_query`, `ChatScreen::add_chat_suggestions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatQuery {
    /// The list is a command's, blank text's, or already has mods' entries.
    Closed,
    /// The list is plain chat text's, worked out with the cursor at this
    /// character, and mods are still to be asked.
    Unasked(usize),
    /// Mods were asked about this list, at its cursor; their entries may join
    /// it.
    Asked(usize),
}
/// A command's completed list, as mods are asked about it (`take_command_query`).
pub struct CommandQuery {
    /// The box's whole text.
    pub input: String,
    /// Where the word being completed starts, in bytes of `input`.
    pub start: usize,
    /// The cursor, in bytes of `input`.
    pub cursor: usize,
    /// The completions in the list.
    pub offered: Vec<Suggestion>,
}
/// Local completions waiting for the server's reply to request `id`.
struct Awaiting {
    id: i32,
    /// The command up to the cursor, as sent.
    truncated: String,
    local: Vec<Suggestion>,
}
/// `ClientSuggestionProvider.pendingSuggestionsId`: one counter for the
/// connection, so a reply to an older request never matches.
static SUGGESTION_ID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// `CommandSuggestions`' fill colour.
const FILL: i32 = -805306368;
fn byte_at(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}
fn chars_to(s: &str, byte: usize) -> usize {
    s[..byte.min(s.len())].chars().count()
}
/// `CommandSuggestions.getScreenX` (26.4): `Math.clamp(v, 0, Math.max(0, hi))`,
/// so a usage box wider than the input clamps to the 0 minimum instead of
/// taking the smaller maximum `Mth.clamp` (26.3) gave.
fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    v.clamp(lo, hi.max(lo))
}
/// `CommandSuggestions.getLastWordIndex`: after the last whitespace run.
fn last_word_index(s: &str) -> usize {
    let mut out = 0;
    let mut prev_space = false;
    for (i, c) in s.char_indices() {
        let space = matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r');
        if prev_space && !space {
            out = i;
        }
        prev_space = space;
    }
    if prev_space { s.len() } else { out }
}
/// `ChatScreen.normalizeChatMessage`: `String.trim`, then
/// `StringUtils.normalizeSpace` (one space for every run of whitespace), then
/// `StringUtil.trimChatMessage` (the first 256 UTF-16 code units, the length
/// `ServerboundChatPacket`'s `stringUtf8(256)` decodes). The chat screen sends
/// this, not what was typed: a line of spaces sends nothing, and a message the
/// packet cannot hold is cut on the client, as vanilla's is, instead of by the
/// server.
pub fn normalize_chat_message(message: &str) -> String {
    // String.trim: the code points up to U+0020, which is not `str::trim`'s
    // Unicode whitespace (U+00A0 is not Java whitespace and stays).
    let trimmed = message.trim_matches(|c: char| c <= ' ');
    truncate_utf16(&normalize_space(trimmed), 256)
}
/// `StringUtils.normalizeSpace`: one space for every run of
/// `Character.isWhitespace`, and none at either end.
fn normalize_space(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if crate::ui::java_whitespace(c) {
            space = !out.is_empty();
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    out
}
/// `StringUtil.truncateStringIfNecessary(s, 256, false)`: Java counts UTF-16
/// code units (`String.length`), so 129 emoji are cut to 128 of them, where
/// `chars().take(256)` would keep all 129 (258 units) for the server to
/// reject. A cut between the halves of a surrogate pair keeps the character
/// below it: vanilla's `substring` leaves half a pair, which a Java `String`
/// may hold and a Rust `String` may not.
fn truncate_utf16(s: &str, max_units: usize) -> String {
    let mut units = 0;
    for (byte, c) in s.char_indices() {
        units += c.len_utf16();
        if units > max_units {
            return s[..byte].to_owned();
        }
    }
    s.to_owned()
}
impl ChatScreen {
    /// `ChatScreen.init`: the input at the bottom, focused, holding `initial`,
    /// which is a draft when `is_draft` (`ChatComponent.createScreen`).
    pub fn new(
        m: &Measure,
        c: &Commands,
        initial: &str,
        is_draft: bool,
        history_len: usize,
        width: i32,
        height: i32,
        abilities: ChatAbilities,
    ) -> Self {
        let mut input = TextField::new(4, height - 12, width - 4, 12);
        input.max_length = 256;
        input.bordered = false;
        input.focused = true;
        input.set_value(m, initial);
        let mut s = Self {
            input,
            is_draft,
            width,
            height,
            history_buffer: String::new(),
            history_pos: history_len,
            parse: None,
            pending: None,
            awaiting: None,
            request: None,
            chat_query: ChatQuery::Closed,
            command_query: false,
            suggestions: None,
            completion: None,
            usage: Vec::new(),
            usage_position: 0,
            usage_width: 0,
            allow_suggestions: false,
            keep_suggestions: false,
            auto_suggestions: true,
            abilities,
            layout: SuggestLayout::CHAT,
            last_click: None,
            input_drag: false,
        };
        s.update_command_info(m, c);
        s
    }
    /// `AbstractCommandBlockEditScreen.init`: the command box at the top,
    /// focused, holding `command`, with suggestions from the start.
    pub fn command_block(
        m: &Measure,
        c: &Commands,
        command: &str,
        width: i32,
        height: i32,
    ) -> Self {
        let mut input = TextField::new(width / 2 - 150, 50, 300, 20);
        input.max_length = 32500;
        input.focused = true;
        input.set_value(m, command);
        let mut s = Self {
            input,
            is_draft: false,
            width,
            height,
            history_buffer: String::new(),
            history_pos: 0,
            parse: None,
            pending: None,
            awaiting: None,
            request: None,
            chat_query: ChatQuery::Closed,
            command_query: false,
            suggestions: None,
            completion: None,
            usage: Vec::new(),
            usage_position: 0,
            usage_width: 0,
            allow_suggestions: true,
            keep_suggestions: false,
            auto_suggestions: true,
            abilities: ChatAbilities::new(ChatVisibility::Full),
            layout: SuggestLayout::COMMAND_BLOCK,
            last_click: None,
            input_drag: false,
        };
        s.update_command_info(m, c);
        s
    }
    pub fn value(&self) -> &str {
        &self.input.value
    }
    /// Take the most recently accepted suggestion, at most once. Call after
    /// each key or click to observe every acceptance, including Tab cycling.
    pub fn take_suggestion_completion(&mut self) -> Option<SuggestionCompletion> {
        self.completion.take()
    }
    /// Replace the input for a suggest-command link and refresh completions.
    pub fn suggest_command(&mut self, m: &Measure, c: &Commands, command: &str) {
        self.input.set_value(m, command);
        self.edited(m, c);
    }
    /// `ChatScreen.resize`: a new screen with the current text, still a draft
    /// while it has not been edited (`ChatScreen.resize` keeps the field).
    pub fn resize(&mut self, m: &Measure, c: &Commands, width: i32, height: i32) {
        if (width, height) != (self.width, self.height) {
            let value = self.input.value.clone();
            let auto = self.auto_suggestions;
            let abilities = self.abilities;
            let message = std::mem::take(&mut self.input.message);
            *self = if self.layout == SuggestLayout::CHAT {
                Self::new(
                    m,
                    c,
                    &value,
                    self.is_draft,
                    self.history_pos,
                    width,
                    height,
                    abilities,
                )
            } else {
                Self::command_block(m, c, &value, width, height)
            };
            self.auto_suggestions = auto;
            self.input.message = message;
        }
    }
    /// `ChatScreen.onEdited`.
    fn edited(&mut self, m: &Measure, c: &Commands) {
        self.allow_suggestions = true;
        self.update_command_info(m, c);
        self.is_draft = false;
    }
    /// Ctrl+A/C/V/X in the input box.
    pub fn shortcut(
        &mut self,
        m: &Measure,
        c: &Commands,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) {
        if self.input.shortcut(m, shortcut, clipboard) {
            self.edited(m, c);
        }
    }
    /// An edit of the input box from outside its own keys: the suggestions follow it.
    pub fn edit_input(&mut self, m: &Measure, c: &Commands, f: impl FnOnce(&mut TextField)) {
        f(&mut self.input);
        self.edited(m, c);
    }
    /// Typed text (`charTyped` per character).
    pub fn type_text(&mut self, m: &Measure, c: &Commands, text: &str) {
        for ch in text.chars() {
            if ch >= ' '
                && ch != '\u{7f}'
                && ch != '§'
                && self.input.insert_text(m, &ch.to_string())
            {
                self.edited(m, c);
            }
        }
    }
    /// `CommandSuggestions.updateCommandInfo`.
    #[horizon_mod_api_macros::replaceable]
    fn update_command_info(&mut self, m: &Measure, c: &Commands) {
        let command = self.input.value.clone();
        if self.parse.as_ref().is_some_and(|p| p.input != command) {
            self.parse = None;
        }
        if !self.keep_suggestions {
            self.input.suggestion = None;
            self.suggestions = None;
        }
        self.usage.clear();
        self.chat_query = ChatQuery::Closed;
        self.command_query = false;
        let cursor = self.input.cursor;
        let cursor_b = byte_at(&command, cursor);
        let slash = command.starts_with('/');
        if self.layout.commands_only || slash {
            let start = usize::from(slash);
            if self.parse.is_none() {
                self.parse = Some(c.dispatcher.parse_at(&command, start, c.registries));
            }
            let from = if self.layout.only_past_error {
                start
            } else {
                1
            };
            if cursor >= from && (self.suggestions.is_none() || !self.keep_suggestions) {
                let parse = self.parse.as_ref().expect("parsed above");
                let (range, list, ask) =
                    c.dispatcher
                        .client_suggestions_asking(parse, cursor_b, c.registries);
                if ask {
                    // ClientSuggestionProvider.customSuggestion: the
                    // suggestions are done when the server answers. Until
                    // then the locally collected completions stay on show
                    // as the fallback; the reply merges into them.
                    let id = SUGGESTION_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    let truncated = command[..cursor_b].to_owned();
                    self.request = Some((id, truncated.clone()));
                    self.pending = if list.is_empty() {
                        None
                    } else {
                        Some((range.0, list.clone()))
                    };
                    let has_local = self.pending.is_some();
                    self.awaiting = Some(Awaiting {
                        id,
                        truncated,
                        local: list,
                    });
                    if has_local {
                        // Automatic suggestions come from update_usage_info,
                        // as in the branch below; Tab asks explicitly.
                        self.update_usage_info(m, c);
                    }
                } else {
                    self.awaiting = None;
                    self.pending = Some((range.0, list));
                    self.command_query = true;
                    self.update_usage_info(m, c);
                }
            }
        } else if !command.chars().all(char::is_whitespace) {
            let partial = &command[..cursor_b];
            let mut builder = SuggestionsBuilder::new(partial, last_word_index(partial));
            // ClientSuggestionProvider.getCustomTabSuggestions: the players
            // and the server's custom chat completions.
            builder.suggest_matching(c.registries.custom_tab_suggestions());
            let (range, list) = merge_suggestions(partial, builder.out);
            self.awaiting = None;
            self.pending = Some((range.0, list));
            self.chat_query = ChatQuery::Unasked(cursor);
            self.usage_width = 0;
            self.usage_position = 0;
            // CommandSuggestions.updateCommandInfo: the Chat option may take
            // the messages.
            if !self.abilities.send_messages {
                let line =
                    Text::translate("chat_screen.messages_not_allowed", &[]).with_color(text::RED);
                self.usage_width = m.width(&line);
                self.usage.push(line);
            }
        } else {
            self.awaiting = None;
            self.pending = None;
        }
    }
    /// The completion request to send to the server, if one is waiting.
    pub fn take_request(&mut self) -> Option<(i32, String)> {
        self.request.take()
    }
    /// The plain chat text (no `/`) the list was just worked out for, and the
    /// cursor it was worked out with, in characters: once each time that
    /// happens (the text changed, or the screen opened or resized holding it),
    /// for mods to add theirs with `add_chat_suggestions`. None for a command
    /// or blank text. After a completion that cursor is the end of the text:
    /// `EditBox.setValue` works the list out there, then `useSuggestion` moves
    /// the cursor back.
    pub fn take_chat_query(&mut self) -> Option<(String, usize)> {
        let ChatQuery::Unasked(cursor) = self.chat_query else {
            return None;
        };
        self.chat_query = ChatQuery::Asked(cursor);
        Some((self.input.value.clone(), cursor))
    }
    /// Mods' completions for the plain chat text `input` with the cursor at
    /// `cursor` (from `take_chat_query`). Each replaces the word before the
    /// cursor (`getLastWordIndex`), as the players' names do, and joins
    /// vanilla's list as `Suggestions.merge` joins two: one of each, sorted
    /// ignoring case. One that only repeats that word is left out, as
    /// Brigadier's `suggest` leaves it. Nothing changes unless the list is
    /// still the one asked about, for that text and cursor.
    pub fn add_chat_suggestions(&mut self, input: &str, cursor: usize, entries: Vec<String>) {
        if self.chat_query != ChatQuery::Asked(cursor) || self.input.value != input {
            return;
        }
        self.chat_query = ChatQuery::Closed;
        if entries.is_empty() {
            return;
        }
        let partial = &input[..byte_at(input, cursor)];
        let mut builder = SuggestionsBuilder::new(partial, last_word_index(partial));
        for text in entries {
            builder.suggest(text);
        }
        let mut list = self
            .pending
            .take()
            .map(|(_, list)| list)
            .unwrap_or_default();
        list.extend(builder.out);
        let (range, list) = merge_suggestions(partial, list);
        self.pending = Some((range.0, list));
    }
    /// `ClientSuggestionProvider.completeCustomSuggestions`: the server's
    /// completions for request `id`, with `range` in UTF-16 units of the
    /// command sent. They join the local ones (`Suggestions.merge`) and the
    /// pending suggestions are done.
    pub fn server_suggestions(
        &mut self,
        m: &Measure,
        c: &Commands,
        id: i32,
        range: (usize, usize),
        list: Vec<(String, Option<String>)>,
    ) {
        let Some(awaiting) = self.awaiting.take_if(|a| a.id == id) else {
            return;
        };
        let input = &awaiting.truncated;
        let byte = |units: usize| {
            let mut n = 0;
            input
                .char_indices()
                .find(|(_, ch)| {
                    let past = n >= units;
                    n += ch.len_utf16();
                    past
                })
                .map_or(input.len(), |(i, _)| i)
        };
        let range = (byte(range.0), byte(range.0 + range.1));
        let mut all = awaiting.local;
        all.extend(list.into_iter().map(|(text, tooltip)| Suggestion {
            range,
            text,
            tooltip,
            int_value: None,
        }));
        let (range, list) = merge_suggestions(input, all);
        self.pending = Some((range.0, list));
        self.command_query = true;
        self.update_usage_info(m, c);
    }
    /// The command list just completed (the local one, or the server's answer
    /// merged into it), once, for mods to add to with
    /// `add_command_suggestions`. None while the server's answer is awaited.
    pub fn take_command_query(&mut self) -> Option<CommandQuery> {
        if !std::mem::take(&mut self.command_query) || self.awaiting.is_some() {
            return None;
        }
        let input = self.input.value.clone();
        let cursor = byte_at(&input, self.input.cursor);
        let offered = self
            .pending
            .as_ref()
            .map(|(_, list)| list.clone())
            .unwrap_or_default();
        // The cursor moved back before the answer came: the list is for the text up to
        // where it was.
        if offered.iter().any(|s| s.range.1 > cursor) {
            return None;
        }
        let start = offered.first().map_or_else(
            || {
                let word = last_word_index(&input[..cursor]);
                // The command's name starts after its slash.
                if word == 0 && input.starts_with('/') {
                    1.min(cursor)
                } else {
                    word
                }
            },
            |first| first.range.0,
        );
        Some(CommandQuery {
            input,
            start,
            cursor,
            offered,
        })
    }
    /// Mods' completions for the command `input` with the cursor at byte
    /// `cursor` (from `take_command_query`). One that writes what a listed one
    /// writes gives that one its tooltip; the others join the list as
    /// `Suggestions.merge` joins two. A range that is not inside the text up to
    /// the cursor, on character boundaries, is left out, and so is one that
    /// writes nothing new. Nothing changes unless the box still holds that
    /// text and cursor, and the listed ones end inside the text up to it.
    pub fn add_command_suggestions(
        &mut self,
        m: &Measure,
        c: &Commands,
        input: &str,
        cursor: usize,
        entries: Vec<Suggestion>,
    ) {
        if self.awaiting.is_some()
            || self.input.value != input
            || byte_at(input, self.input.cursor) != cursor
            || self
                .pending
                .as_ref()
                .is_some_and(|(_, list)| list.iter().any(|s| s.range.1 > cursor))
        {
            return;
        }
        let partial = &input[..cursor];
        let pending = self.pending.take();
        let mut list = pending
            .as_ref()
            .map(|(_, list)| list.clone())
            .unwrap_or_default();
        let mut changed = false;
        for entry in entries {
            let (start, end) = entry.range;
            if start > end || !partial.is_char_boundary(start) || !partial.is_char_boundary(end) {
                continue;
            }
            let written = entry.apply(partial);
            if let Some(listed) = list.iter_mut().find(|s| s.apply(partial) == written) {
                if entry.tooltip.is_some() {
                    listed.tooltip = entry.tooltip;
                    changed = true;
                }
            } else if written != partial {
                list.push(entry);
                changed = true;
            }
        }
        if !changed {
            self.pending = pending;
            return;
        }
        let (range, list) = merge_suggestions(partial, list);
        self.pending = Some((range.0, list));
        self.usage.clear();
        self.update_usage_info(m, c);
    }
    /// `CommandSuggestions.updateUsageInfo`.
    fn update_usage_info(&mut self, m: &Measure, c: &Commands) {
        let Some(parse) = &self.parse else { return };
        let empty = self.pending.as_ref().is_none_or(|p| p.1.is_empty());
        let mut trailing = false;
        if self.input.cursor == self.input.value.chars().count() {
            if empty && !parse.errors.is_empty() {
                let mut literals = 0;
                for (_, e) in &parse.errors {
                    if e.literal_incorrect {
                        literals += 1;
                    } else {
                        self.usage.push(e.with_context());
                    }
                }
                if literals > 0 {
                    let reader = crate::command::Reader {
                        string: &parse.input,
                        cursor: parse.cursor,
                    };
                    self.usage.push(
                        crate::command::CommandError::tr_at(
                            "command.unknown.argument",
                            &[],
                            &reader,
                        )
                        .with_context(),
                    );
                }
            } else if parse.can_read() {
                trailing = true;
            }
        }
        let cursor_b = byte_at(&self.input.value, self.input.cursor);
        let (node, start, _) = parse.context.suggestion_context(cursor_b);
        if self.usage.is_empty() {
            let entries: Vec<Text> = c
                .dispatcher
                .smart_usage(node, c.registries.permission)
                .into_iter()
                .filter(|(n, _)| {
                    !matches!(
                        c.dispatcher.nodes[*n].kind,
                        crate::command::NodeKind::Literal(_)
                    )
                })
                .map(|(_, u)| Text::colored(u, text::GRAY))
                .collect();
            if entries.is_empty()
                && trailing
                && let Some(e) = parse.error()
            {
                self.usage.push(e.with_context());
            }
            self.usage.extend(entries);
        }
        // CommandSuggestions.updateUsageInfo: the Chat option may take the
        // commands, under the usage. (Vanilla also counts a command with a
        // message argument, `/say hi`, as a message; Horizon's parse keeps no
        // argument kinds, so only a bare message does.)
        if !self.abilities.send_commands {
            self.usage.push(
                Text::translate("chat_screen.commands_not_allowed", &[]).with_color(text::RED),
            );
        }
        self.usage_width = self.usage.iter().map(|u| m.width(u)).max().unwrap_or(0);
        self.usage_position = if self.usage.is_empty() {
            0
        } else {
            let start = chars_to(&self.input.value, start);
            clamp(
                self.input.screen_x(m, start),
                0,
                self.input.screen_x(m, 0) + self.input.inner_width() - self.usage_width,
            )
        };
        self.suggestions = None;
        if self.allow_suggestions && self.auto_suggestions {
            self.show_suggestions(m, false);
        }
    }
    /// `CommandSuggestions.showSuggestions`: `immediate` (Tab asked for
    /// them) has the narrator say the first one at once.
    fn show_suggestions(&mut self, m: &Measure, immediate: bool) {
        let Some((start, list)) = self.pending.clone() else {
            return;
        };
        if list.is_empty() {
            return;
        }
        let width = list.iter().map(|s| m.width_str(&s.text)).max().unwrap_or(0);
        let value = self.input.value.clone();
        let x = clamp(
            self.input.screen_x(m, chars_to(&value, start)),
            0,
            self.input.screen_x(m, 0) + self.input.inner_width() - width,
        );
        let y = if self.layout.anchor_to_bottom {
            self.height - 12
        } else {
            72
        };
        // sortSuggestions: those starting with the word at the cursor first.
        let partial = &value[..byte_at(&value, self.input.cursor)];
        let word = partial[last_word_index(partial)..].to_lowercase();
        let (mut first, rest): (Vec<Suggestion>, Vec<Suggestion>) =
            list.into_iter().partition(|s| {
                s.text.starts_with(&word) || s.text.starts_with(&format!("minecraft:{word}"))
            });
        first.extend(rest);
        // SuggestionsList: beside a bordered box, or over an unbordered one.
        let n = first.len().min(self.layout.line_limit) as i32;
        let bordered = i32::from(self.input.bordered);
        let top = if self.layout.anchor_to_bottom {
            y - 3 - n * 12
        } else {
            y - bordered
        };
        let mut l = SuggestionList {
            rect: [x - (1 - bordered), top, width + 1, n * 12],
            original: value,
            list: first,
            offset: 0,
            current: 0,
            last_mouse: (0, 0),
            tab_cycles: false,
            last_narrated: if immediate { -1 } else { 0 },
        };
        self.select(&mut l, 0);
        self.suggestions = Some(l);
    }
    /// `SuggestionsList.select`: the grey completion after the text.
    fn select(&mut self, l: &mut SuggestionList, index: isize) {
        let n = l.list.len() as isize;
        let mut i = index;
        if i < 0 {
            i += n;
        }
        if i >= n {
            i -= n;
        }
        l.current = i as usize;
        let applied = l.list[l.current].apply(&l.original);
        self.input.suggestion = applied
            .strip_prefix(self.input.value.as_str())
            .map(str::to_owned);
        if l.last_narrated != l.current as isize {
            horizon_narrator::say_system_now(&l.narration_message().plain());
        }
    }
    fn cycle(&mut self, l: &mut SuggestionList, dir: isize) {
        self.select(l, l.current as isize + dir);
        let limit = self.layout.line_limit;
        let max = l.list.len().saturating_sub(limit);
        if l.current < l.offset {
            l.offset = l.current.min(max);
        } else if l.current >= l.offset + limit {
            l.offset = (l.current as isize + 1 - limit as isize).clamp(0, max as isize) as usize;
        }
    }
    /// `SuggestionsList.useSuggestion`.
    fn use_suggestion(&mut self, m: &Measure, c: &Commands, l: &mut SuggestionList) {
        let s = l.list[l.current].clone();
        // A local completion can win the race with a server reply. Its
        // replacement range belongs to the old input, so keep cycling
        // this list against its original text until the next edit.
        self.awaiting = None;
        self.request = None;
        self.keep_suggestions = true;
        let value = s.apply(&l.original);
        self.suggestions = Some(l.clone());
        self.input.set_value(m, &value);
        self.edited(m, c);
        let end = chars_to(&l.original, s.range.0) + s.text.chars().count();
        self.input.set_cursor_and_highlight(m, end);
        self.select(l, l.current as isize);
        self.keep_suggestions = false;
        l.tab_cycles = true;
        let units = |byte: usize| {
            l.original[..byte.min(l.original.len())]
                .encode_utf16()
                .count()
        };
        self.completion = Some(SuggestionCompletion {
            original: l.original.clone(),
            range: (units(s.range.0), units(s.range.1)),
            text: s.text,
            input: self.input.value.clone(),
        });
    }
    /// `ChatScreen.keyPressed`.
    pub fn key(
        &mut self,
        m: &Measure,
        c: &Commands,
        history: &VecDeque<String>,
        key: winit::keyboard::KeyCode,
        shift: bool,
        ctrl: bool,
    ) -> ChatAction {
        use winit::keyboard::KeyCode as K;
        if self.suggestions_key(m, c, key, shift) {
            return ChatAction::None;
        }
        // ChatScreen.keyPressed: while the box holds an unedited draft, the
        // first Backspace clears all of it rather than one character.
        if self.is_draft && key == K::Backspace {
            self.input.set_value(m, "");
            self.is_draft = false;
            self.edited(m, c);
            return ChatAction::None;
        }
        match key {
            K::Escape => return ChatAction::Close,
            K::Enter | K::NumpadEnter => {
                // ChatScreen.keyPressed: without `hasAllowedInput` the input
                // stays, unsent, and the screen stays open.
                if !self.abilities.allows(&self.input.value) {
                    return ChatAction::None;
                }
                return ChatAction::Submit(self.normalized());
            }
            K::ArrowUp => self.move_in_history(m, c, history, -1),
            K::ArrowDown => self.move_in_history(m, c, history, 1),
            _ => {
                self.field_key(m, c, key, shift, ctrl);
            }
        }
        ChatAction::None
    }
    /// The input box's own keys (`EditBox.keyPressed`), the suggestions
    /// following an edit: whether the box took the key.
    pub fn field_key(
        &mut self,
        m: &Measure,
        c: &Commands,
        key: winit::keyboard::KeyCode,
        shift: bool,
        ctrl: bool,
    ) -> bool {
        match self.input.key(m, key, shift, ctrl) {
            Some(changed) => {
                if changed {
                    self.edited(m, c);
                }
                true
            }
            None => false,
        }
    }
    /// `CommandSuggestions.keyPressed`: the list's arrows, Tab and Escape,
    /// and Tab to show it. True when the suggestions took the key.
    pub fn suggestions_key(
        &mut self,
        m: &Measure,
        c: &Commands,
        key: winit::keyboard::KeyCode,
        shift: bool,
    ) -> bool {
        use winit::keyboard::KeyCode as K;
        if let Some(mut l) = self.suggestions.take() {
            let handled = match key {
                K::ArrowUp | K::ArrowDown => {
                    self.cycle(&mut l, if key == K::ArrowUp { -1 } else { 1 });
                    l.tab_cycles = false;
                    true
                }
                K::Tab => {
                    if l.tab_cycles {
                        self.cycle(&mut l, if shift { -1 } else { 1 });
                    }
                    self.use_suggestion(m, c, &mut l);
                    true
                }
                K::Escape => {
                    self.input.suggestion = None;
                    return true;
                }
                _ => false,
            };
            self.suggestions = Some(l);
            handled
        } else if key == K::Tab {
            self.show_suggestions(m, true);
            true
        } else {
            false
        }
    }
    /// `ChatScreen.moveInHistory`.
    fn move_in_history(
        &mut self,
        m: &Measure,
        c: &Commands,
        history: &VecDeque<String>,
        dir: isize,
    ) {
        let max = history.len();
        let new = (self.history_pos as isize + dir).clamp(0, max as isize) as usize;
        if new == self.history_pos {
            return;
        }
        if new == max {
            self.history_pos = max;
            let b = self.history_buffer.clone();
            self.input.set_value(m, &b);
            self.edited(m, c);
        } else {
            if self.history_pos == max {
                self.history_buffer = self.input.value.clone();
            }
            self.input.set_value(m, &history[new]);
            self.edited(m, c);
            self.allow_suggestions = false;
            self.suggestions = None;
            self.history_pos = new;
        }
    }
    /// A live left click: `MouseHandler` recognizes a double click after a handled click.
    pub fn click(&mut self, m: &Measure, c: &Commands, x: f64, y: f64) -> bool {
        let now = std::time::Instant::now();
        let double = self
            .last_click
            .is_some_and(|at| now.duration_since(at).as_millis() < 250);
        let handled = self.click_event(m, c, x, y, double);
        if handled {
            self.last_click = Some(now);
        }
        handled
    }

    /// Whether a click at this point is the suggestions' or the chat box's, so the log under them
    /// never gets it.
    pub fn takes_click(&self, x: f64, y: f64) -> bool {
        let suggestions = self.suggestions.as_ref();
        suggestions.is_some_and(|l| l.contains(x as i32, y as i32)) || self.input.contains(x, y)
    }

    /// `ChatScreen.mouseClicked`: the caller supplies the event's double-click flag.
    pub fn click_event(&mut self, m: &Measure, c: &Commands, x: f64, y: f64, double: bool) -> bool {
        self.input_drag = false;
        if let Some(mut l) = self.suggestions.take() {
            let (xi, yi) = (x as i32, y as i32);
            if l.contains(xi, yi) {
                let line = (yi - l.rect[1]) / 12 + l.offset as i32;
                if line >= 0 && (line as usize) < l.list.len() {
                    self.select(&mut l, line as isize);
                    self.use_suggestion(m, c, &mut l);
                }
                self.suggestions = Some(l);
                return true;
            }
            self.suggestions = Some(l);
        }
        if self.input.contains(x, y) {
            self.input.click(m, x, false, double);
            self.input_drag = true;
            return true;
        }
        false
    }
    /// `ChatScreen.mouseDragged`: the input's selection follows the pointer (`EditBox.onDrag`).
    pub fn drag(&mut self, m: &Measure, x: f64) {
        if self.input_drag {
            self.input.drag_to(m, x);
        }
    }
    /// The left button was released: a drag no longer changes the selection.
    pub fn release(&mut self) {
        self.input_drag = false;
    }
    /// The mouse wheel over the suggestion list (`SuggestionsList.mouseScrolled`).
    pub fn scroll(&mut self, mouse: (i32, i32), amount: f64) -> bool {
        let Some(l) = &mut self.suggestions else {
            return false;
        };
        if !l.contains(mouse.0, mouse.1) {
            return false;
        }
        let max = l.list.len().saturating_sub(self.layout.line_limit) as i32;
        // Round instead of truncating: touchpad/PixelDelta produces fractional
        // amounts and truncation drops movement in one direction (#14338).
        l.offset = (l.offset as f64 - amount.clamp(-1.0, 1.0))
            .round()
            .clamp(0.0, max as f64) as usize;
        true
    }
    /// `CommandSuggestions.formatText`: argument colours over the input. The
    /// draft formatter (`ChatScreen.formatChat`) is registered before this one
    /// and wins while the draft is unedited: the whole text is grey italic.
    fn format(&self, value: &str, offset: usize) -> Text {
        if self.is_draft {
            return Text::literal(value).with_color(text::GRAY).italic();
        }
        let gray = Style::color(text::GRAY);
        let Some(parse) = &self.parse else {
            return Text::literal(value);
        };
        let full = &self.input.value;
        let chars = |b: usize| chars_to(full, b) as isize;
        let len = value.chars().count() as isize;
        let piece = |from: isize, to: isize| -> String {
            value
                .chars()
                .skip(from as usize)
                .take((to - from).max(0) as usize)
                .collect()
        };
        let mut out = Text::empty();
        let mut unformatted = 0isize;
        let styles = [
            text::AQUA,
            text::YELLOW,
            text::GREEN,
            text::LIGHT_PURPLE,
            text::GOLD,
        ];
        for (i, arg) in parse.context.last_child().args.iter().enumerate() {
            let start = (chars(arg.range.0) - offset as isize).max(0);
            if start >= len {
                break;
            }
            let end = (chars(arg.range.1) - offset as isize).min(len);
            if end > 0 {
                out.push(Text::styled(piece(unformatted, start), gray.clone()));
                out.push(Text::styled(
                    piece(start, end),
                    Style::color(styles[i % styles.len()]),
                ));
                unformatted = end;
            }
        }
        if parse.can_read() {
            let start = (chars(parse.cursor) - offset as isize).max(0);
            if start < len {
                let end = (start + full[parse.cursor.min(full.len())..].chars().count() as isize)
                    .min(len);
                out.push(Text::styled(piece(unformatted, start), gray.clone()));
                out.push(Text::styled(piece(start, end), Style::color(text::RED)));
                unformatted = end;
            }
        }
        out.push(Text::styled(piece(unformatted, len), gray));
        out
    }
    /// `ChatScreen.extractRenderState` without the chat lines: the input's
    /// background (`background`, `Options.getBackgroundColor`), the input,
    /// then the suggestion list or the usage lines.
    pub fn draw(
        &mut self,
        m: &Measure,
        mouse: (i32, i32),
        blink_ms: u64,
        background: i32,
    ) -> Vec<Draw> {
        let (w, h) = (self.width, self.height);
        let mut out = Vec::new();
        if self.layout.anchor_to_bottom {
            d::fill(&mut out, 2, h - 14, w - 2, h - 2, background);
        }
        let format = |s: &str, o: usize| self.format(s, o);
        let hovered = self.input.contains(f64::from(mouse.0), f64::from(mouse.1));
        self.input
            .draw_hovered(&mut out, m, blink_ms, Some(&format), hovered);
        if let Some(mut l) = self.suggestions.take() {
            self.draw_list(&mut out, m, &mut l, mouse);
            self.suggestions = Some(l);
        } else {
            for (i, line) in self.usage.iter().enumerate() {
                let y = if self.layout.anchor_to_bottom {
                    h - 27 - 12 * i as i32
                } else {
                    72 + 12 * i as i32
                };
                d::fill(
                    &mut out,
                    self.usage_position - 1,
                    y,
                    self.usage_position + self.usage_width + 1,
                    y + 12,
                    self.layout.fill,
                );
                d::text(&mut out, line.clone(), self.usage_position, y + 2, -1, true);
            }
        }
        out
    }
    fn draw_list(
        &mut self,
        out: &mut Vec<Draw>,
        m: &Measure,
        l: &mut SuggestionList,
        mouse: (i32, i32),
    ) {
        let limit = l.list.len().min(self.layout.line_limit);
        let [rx, ry, rw, rh] = l.rect;
        // SuggestionsList.extractRenderState: the whole list asks for the
        // pointing hand while the pointer is inside its rectangle.
        if mouse.0 >= rx && mouse.0 < rx + rw && mouse.1 >= ry && mouse.1 < ry + rh {
            crate::widgets::request_cursor(crate::widgets::Cursor::PointingHand);
        }
        let has_prev = l.offset > 0;
        let has_next = l.list.len() > l.offset + limit;
        let moved = l.last_mouse != mouse;
        if moved {
            l.last_mouse = mouse;
        }
        if has_prev || has_next {
            d::fill(out, rx, ry - 1, rx + rw, ry, self.layout.fill);
            d::fill(out, rx, ry + rh, rx + rw, ry + rh + 1, self.layout.fill);
            if has_prev {
                for x in (0..rw).step_by(2) {
                    d::fill(out, rx + x, ry - 1, rx + x + 1, ry, -1);
                }
            }
            if has_next {
                for x in (0..rw).step_by(2) {
                    d::fill(out, rx + x, ry + rh, rx + x + 1, ry + rh + 1, -1);
                }
            }
        }
        let mut hovered = false;
        for i in 0..limit {
            let y = ry + 12 * i as i32;
            d::fill(out, rx, y, rx + rw, y + 12, self.layout.fill);
            // A row for the pad: nothing else can pick a suggestion without Tab.
            crate::widgets::target_as(
                [rx as f32, y as f32, rw as f32, 12.0],
                crate::widgets::Kind::Row,
            );
            if mouse.0 > rx && mouse.0 < rx + rw && mouse.1 > y && mouse.1 < y + 12 {
                if moved {
                    self.select(l, (i + l.offset) as isize);
                }
                hovered = true;
            }
            let s = &l.list[i + l.offset];
            let color = if i + l.offset == l.current {
                -256
            } else {
                -5592406
            };
            d::text(
                out,
                Text::literal(s.text.clone()),
                rx + 1,
                ry + 2 + 12 * i as i32,
                color,
                true,
            );
        }
        if hovered && let Some(tip) = &l.list[l.current].tooltip {
            out.push(Draw::Tooltip {
                lines: vec![Text::literal(tip.clone())],
                x: mouse.0,
                y: mouse.1,
            });
        }
        let _ = m;
    }
    /// `ChatScreen.normalizeChatMessage`.
    pub fn normalized(&self) -> String {
        let collapsed = self
            .input
            .value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        collapsed.chars().take(256).collect()
    }
    pub fn suggestions_visible(&self) -> bool {
        self.suggestions.is_some()
    }
    /// `CommandSuggestions.getUsageNarration` while the list shows
    /// (`isVisible`): whether Tab cycles it or fills the input in, and
    /// whether Escape hides it (`allowHiding`, which only the chat's turns
    /// off).
    pub fn suggestions_usage(&self) -> Option<&'static str> {
        let list = self.suggestions.as_ref()?;
        let hidable = self.layout != SuggestLayout::CHAT;
        Some(match (list.tab_cycles, hidable) {
            (true, true) => "narration.suggestion.usage.cycle.hidable",
            (true, false) => "narration.suggestion.usage.cycle.fixed",
            (false, true) => "narration.suggestion.usage.fill.hidable",
            (false, false) => "narration.suggestion.usage.fill.fixed",
        })
    }
}
