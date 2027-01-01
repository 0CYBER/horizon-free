//! Multiplayer screens on the title: the server list (JoinMultiplayerScreen,
//! stored in servers.dat), Add/Edit Server, Direct Connection, and the
//! Disconnected screen. Entries are pinged in the background like
//! ServerStatusPinger to show the MOTD, player count and latency.
use crate::hud::{HudAtlas, HudBatch, rgba};
use crate::lan::discovery::Scanner;
use crate::text::{DARK_GRAY, GRAY, Text, format_translation};
use crate::title::confirm_top;
use horizon_protocol::servers::{self, ServerEntry};
pub use page::Form;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SERVER_NAME: crate::clipboard::FieldId = ("server.name", 0);
const SERVER_ADDRESS: crate::clipboard::FieldId = ("server.address", 0);
const SERVER_DIRECT: crate::clipboard::FieldId = ("server.direct", 0);
const FRIEND_CODE: crate::clipboard::FieldId = ("friend.code", 0);
const FRIEND_RELAY: crate::clipboard::FieldId = ("friend.relay", 0);

/// The result of pinging one address.
#[derive(Clone, Debug)]
pub enum Ping {
    Pinging,
    Ok {
        /// The description component, styled (`sanitizeDescription`).
        motd: Text,
        /// Online and max players; None when the status has no `players`.
        players: Option<(i64, i64)>,
        /// `ServerData.playerList`: shown over the player count.
        player_list: Vec<Text>,
        ms: u128,
        version: String,
    },
    /// `ServerData.State.INCOMPATIBLE`: the server answered, but not with this
    /// game's protocol (or only to the legacy ping).
    Incompatible {
        motd: Text,
        players: Option<(i64, i64)>,
        player_list: Vec<Text>,
        /// `ServerData.version`, shown in red in place of the player count.
        version: Text,
    },
    Failed(String),
    /// The address resolved to no host: `ServerStatusPinger.pingServer`'s empty
    /// resolution goes through `onPingFailed`, so the row shows `cannot_connect`
    /// like any other failed ping (no legacy ping follows it).
    Unresolved,
}

pub(crate) type Pings = Arc<Mutex<HashMap<String, Ping>>>;

/// Server icons by address as 64x64 RGBA (FaviconTexture), from servers.dat
/// and then from each ping's favicon.
type Icons = Arc<Mutex<HashMap<String, Arc<Vec<u8>>>>>;

/// JoinMultiplayerScreen's `HeaderAndFooterLayout(33, 60)`.
const HEADER: f32 = 33.0;

const FOOTER: f32 = 60.0;

/// ServerSelectionList: rows 305 wide and 36 high.
const ROW_WIDTH: f32 = 305.0;

const ROW_HEIGHT: f32 = 36.0;

/// One saved server at its actual position in this frame's list.
#[doc(hidden)]
pub struct SavedServerRow<'a> {
    pub server: &'a ServerEntry,
    pub rect: [f32; 4],
    pub visible_rect: [f32; 4],
    pub mouse: Option<[f32; 2]>,
}

/// Paint a saved row and optionally return its hover tooltip lines.
#[doc(hidden)]
pub type DecorateServerRow<'a> = dyn FnMut(SavedServerRow<'_>, &mut HudBatch) -> Vec<Text> + 'a;

/// One row of the list: the saved servers, the LAN header, the LAN games.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Server(usize),
    LanHeader,
    Lan(usize),
}

/// Y positions on the disconnect screen.
struct DisconnectedLayout {
    title: f32,
    message: f32,
    retry: f32,
    buttons: f32,
}

/// A saved server being dragged: where it is now, and the list state before it moved.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    row: usize,
    moved: bool,
    previous_servers: Vec<ServerEntry>,
    previous_selected: Option<usize>,
}

#[derive(Clone, Debug)]
pub enum Screen {
    List {
        servers: Vec<ServerEntry>,
        selected: Option<usize>,
        /// A servers.dat read or write failed. The list stays visible so the player can retry.
        save_error: bool,
        pings: Pings,
        icons: Icons,
        /// Worlds announced on the local network, listed after the servers.
        lan: Scanner,
        scroll: crate::ui::Scroll,
        /// The saved server held by a press that selected it, which the
        /// pointer drags to another place in the list (Horizon's; vanilla
        /// moves servers only with Shift+arrows and the icon's arrows).
        held: Option<Held>,
    },
    /// Add (index None) or edit a server entry.
    Edit {
        index: Option<usize>,
        name: String,
        address: String,
        focus: u8,
        /// Server Resource Packs (`acceptTextures`): Enabled, Disabled, or
        /// none for Prompt.
        packs: Option<bool>,
        /// A servers.dat write failed. The edit stays visible so the player can retry.
        save_error: bool,
    },
    Direct {
        address: String,
    },
    /// ConfirmScreen for Delete: the list it returns to, the server's name
    /// and how many lines the warning took when last drawn.
    ConfirmDelete {
        list: Box<Screen>,
        name: String,
        lines: std::cell::Cell<usize>,
    },
    /// Join a friend's world with its invite code (Horizon's own, behind the
    /// title screen's Friends button).
    Friend {
        /// The title and server list both open this page; cancellation returns to its parent.
        from_title: bool,
        code: String,
        /// The relay for short codes (optional; saved on Join).
        relay: String,
        focus: u8,
    },
    /// A page a crate registered at the title screen's Friends icon, as a form.
    Page(Form),
    Disconnected {
        /// What the connection was doing when it ended: the title above the reason.
        title: DisconnectTitle,
        /// The server's or a mod's reason, rendered in the player's language when drawn.
        reason: Text,
        /// The next attempt a hook planned (`last_server`), until it is cancelled.
        retry: Option<horizon_hooks::Reconnect>,
        /// Wrapped reason lines, set by the last draw; the buttons sit below them.
        lines: std::cell::Cell<usize>,
        /// Where Back leads and what it reads (`DisconnectedScreen.parent` and `buttonText`).
        back: DisconnectBack,
        /// `DisconnectionDetails.report`: the disconnect report an exception left, which
        /// Open Report Directory shows.
        report: Option<PathBuf>,
        /// `DisconnectionDetails.bugReportLink`: the server's `bug_report` link, which Report to
        /// Server opens after asking.
        bug_report: Option<String>,
    },
    /// `ConfirmLinkScreen.confirmLink(parent, uri, false)`: the untrusted link a button asks
    /// about, the screen every answer returns to, and its three buttons as last drawn.
    ConfirmLink {
        url: String,
        parent: Box<Screen>,
        buttons: std::cell::Cell<[(f32, f32); 3]>,
    },
}

/// `DisconnectedScreen`'s button: the screen it returns to and its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisconnectBack {
    /// A server: "Back to Server List" (`gui.toMenu`), to the server list
    /// (`createDisconnectScreen`'s `new JoinMultiplayerScreen(new TitleScreen())`).
    ServerList,
    /// A Realm: "Back" (`CommonComponents.GUI_BACK`), to the Realms screen the player joined
    /// from (`RealmsConnect.onlineScreen`, the connection's `postDisconnectScreen`).
    Realms,
    /// Single player (`createDisconnectScreen` without `ServerData`): the default label
    /// "Back to Server List", to the title screen.
    SinglePlayer,
    /// `DisconnectedScreen.init` when `!minecraft.allowsMultiplayer()`: "Back to Title Screen"
    /// (`gui.toTitle`), to the title screen whatever the parent was.
    NoMultiplayer,
    /// `QuickPlay.joinSingleplayerWorld`: "Back to World List" (`gui.toWorld`), to Select World.
    WorldList,
}

impl DisconnectBack {
    /// `ClientCommonPacketListenerImpl.createDisconnectScreen`'s parent and label: a Realm's
    /// connection says Back to Realms, a server's to its list, single player's to the title.
    pub fn after(single_player: bool, realm: bool) -> Self {
        match (single_player, realm) {
            (true, _) => Self::SinglePlayer,
            (false, true) => Self::Realms,
            (false, false) => Self::ServerList,
        }
    }
    /// The button's label in the player's language.
    pub fn label(self) -> String {
        match self {
            Self::ServerList | Self::SinglePlayer => {
                crate::lang::get_or("gui.toMenu", "Back to Server List")
            }
            Self::Realms => crate::lang::get_or("gui.back", "Back"),
            Self::NoMultiplayer => crate::lang::get_or("gui.toTitle", "Back to Title Screen"),
            Self::WorldList => crate::lang::get_or("gui.toWorld", "Back to World List"),
        }
    }
    /// What pressing it asks the title screen to do.
    fn outcome(self, saves: &Path) -> Outcome {
        match self {
            Self::ServerList => Outcome::Open(Box::new(Screen::list(saves))),
            Self::Realms => Outcome::Realms,
            Self::WorldList => Outcome::Worlds,
            Self::SinglePlayer | Self::NoMultiplayer => Outcome::Back,
        }
    }
}
mod page;
pub mod saved;

/// `DisconnectedScreen`'s title: which of vanilla's listeners saw the connection end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisconnectTitle {
    /// `ClientCommonPacketListenerImpl.GENERIC_DISCONNECT_MESSAGE`: it ended after the login,
    /// in configuration or play (`createDisconnectScreen`).
    #[default]
    Lost,
    /// `CommonComponents.CONNECT_FAILED`: the join failed before the login finished.
    ConnectFailed,
    /// `CommonComponents.TRANSFER_CONNECT_FAILED`: as `ConnectFailed`, for a `/transfer`.
    TransferFailed,
    /// `QuickPlay.ERROR_TITLE`: quick play's connection could not be opened.
    QuickPlayFailed,
}
impl DisconnectTitle {
    /// The title vanilla gives a connection that ended at `reached`. `ConnectScreen.startConnecting`
    /// picks the connect thread's title (a transfer's, else quick play's, else `CONNECT_FAILED`);
    /// once the socket is open, `ClientHandshakePacketListenerImpl.onDisconnect` picks only between
    /// the transfer's and `CONNECT_FAILED`; after `handleLoginFinished` it is the connection lost.
    pub fn after(reached: crate::net::Reached, transferred: bool, quick_play: bool) -> Self {
        use crate::net::Reached;
        match reached {
            Reached::LoggedIn => Self::Lost,
            _ if transferred => Self::TransferFailed,
            Reached::Connecting if quick_play => Self::QuickPlayFailed,
            Reached::Connecting | Reached::Login => Self::ConnectFailed,
        }
    }
    /// The title in the player's language.
    pub fn text(self) -> String {
        let (key, fallback) = match self {
            Self::Lost => ("disconnect.lost", "Connection Lost"),
            Self::ConnectFailed => ("connect.failed", "Failed to connect to the server"),
            Self::TransferFailed => (
                "connect.failed.transfer",
                "Connection failed while transferring to the server",
            ),
            Self::QuickPlayFailed => ("quickplay.error.title", "Failed to Quick Play"),
        };
        crate::lang::get_or(key, fallback)
    }
}

/// What the title screen's Friends icon opens: the page a crate registered there
/// (`Place::Title`), else Join a Friend when an invite code can be joined. None: it is inactive.
pub fn title_entry() -> Option<Screen> {
    match page::title_page() {
        Some(page) => Some(Screen::Page(Form::open(page))),
        None => crate::net::joins_friends().then(|| Screen::friend(true)),
    }
}
/// Whether the title screen's Friends icon opens something ([`title_entry`]).
pub fn has_title_entry() -> bool {
    page::title_page().is_some() || crate::net::joins_friends()
}

/// What a click asks the title screen to do.
pub enum Outcome {
    None,
    Back,
    Connect {
        address: String,
        lan: bool,
        /// The joined saved row's name (`None` for a direct, friend or LAN join):
        /// the row the server's resource-pack answer is saved to.
        server_name: Option<String>,
    },
    /// Another multiplayer screen (`Minecraft.setScreen`): the title opens it
    /// through `Title::set_mode`, so a mod's `screen_opening` answer is heard
    /// first.
    Open(Box<Screen>),
    /// `ConfirmLinkScreen`'s yes: the browser opens the link, and the screen returns.
    OpenUri(String, Box<Screen>),
    /// `ConfirmLinkScreen`'s copy: the link to the clipboard, and the screen returns.
    CopyText(String, Box<Screen>),
    /// `Blaze3D.openPath`: Open Report Directory's folder.
    OpenFolder(PathBuf),
    /// The Realms screen (`RealmsMainScreen`), which a Realm's disconnect screen returns to.
    Realms,
    /// Select World (`SelectWorldScreen`), which a failed quick play's screen returns to.
    Worlds,
}

/// The job of [`Screen::buttons`]'s button `id`, for the controller.
pub fn button_action(id: u8) -> Option<crate::widgets::Action> {
    use crate::widgets::Action;
    match id {
        46 => Some(Action::Back),
        50 => Some(Action::Done),
        51 | 53 | 57 | 59 | CONFIRM_LINK_NO => Some(Action::Cancel),
        _ => None,
    }
}

impl Screen {
    /// `QuickPlay.joinSingleplayerWorld`: the world asked for does not exist.
    pub fn quick_play_failed() -> Self {
        Self::Disconnected {
            title: DisconnectTitle::QuickPlayFailed,
            reason: Text::translate("quickplay.error.invalid_identifier", &[]),
            retry: None,
            lines: std::cell::Cell::new(1),
            back: DisconnectBack::WorldList,
            report: None,
            bug_report: None,
        }
    }
    /// The id native mods see for this screen (`ScreenView.id`, the
    /// screen hooks): one per variant, a hook's contract, so it stays the
    /// same from release to release. A new variant must add one.
    pub fn id(&self) -> &'static str {
        match self {
            Self::List { .. } => "multiplayer",
            Self::Edit { index: None, .. } => "add_server",
            Self::Edit { index: Some(_), .. } => "edit_server",
            Self::Direct { .. } => "direct_connect",
            Self::ConfirmDelete { .. } => "server_delete",
            Self::Friend { .. } => "friends_join",
            Self::Page(form) => form.id(),
            Self::Disconnected { .. } => "disconnected",
            Self::ConfirmLink { .. } => "confirm_link",
        }
    }
}

/// Disconnected's Report to Server and Open Report Directory.
const REPORT_TO_SERVER: u8 = 61;
const OPEN_REPORT_DIR: u8 = 62;
/// ConfirmLinkScreen's yes, copy and no.
const CONFIRM_LINK_YES: u8 = 63;
const CONFIRM_LINK_COPY: u8 = 64;
const CONFIRM_LINK_NO: u8 = 65;

/// A button: x, y, width, label, enabled, id.
pub type ButtonSpec = (f32, f32, f32, String, bool, u8);

/// `this.width / 2` (or `height / 2`): `Screen`'s size is an int, so the
/// division drops the half and widgets stay on whole GUI pixels. A half
/// pixel lands between device pixels and draws thinner borders and uneven
/// glyphs at most window heights.
fn half(size: f32) -> f32 {
    (size.ceil() / 2.0).floor()
}
/// `this.height / 4`, as an int division.
fn quarter(size: f32) -> f32 {
    (size.ceil() / 4.0).floor()
}
/// `centeredText` around `width / 2`: `x - font.width(text) / 2`.
fn centered_x(width: f32, text_width: f32) -> f32 {
    half(width) - half(text_width)
}

impl Screen {
    /// The Direct Connection screen, with an empty address field.
    pub fn direct() -> Self {
        Self::Direct {
            address: String::new(),
        }
    }

    /// The Add Server screen (`index: None`), with the default server name and
    /// focus on the address field.
    pub fn add_server() -> Self {
        Self::Edit {
            index: None,
            name: crate::lang::get_or("selectServer.defaultName", "Minecraft Server"),
            address: String::new(),
            focus: 1,
            packs: None,
            save_error: false,
        }
    }

    /// Keeps a server list's pings in `known`. With `show`, rows not answered yet first take
    /// the answers `known` already has; their own pings then replace them.
    pub(crate) fn keep_pings(&self, known: &mut Option<Pings>, show: bool) {
        let Self::List { pings, .. } = self else {
            return;
        };
        if show && let Some(known) = known {
            // Copied first: a screen returned to shares `known`'s lock.
            let known = known.lock().unwrap().clone();
            for (address, ping) in pings.lock().unwrap().iter_mut() {
                if matches!(ping, Ping::Pinging)
                    && let Some(answer) = known.get(address)
                {
                    *ping = answer.clone();
                }
            }
        }
        *known = Some(pings.clone());
    }

    #[horizon_mod_api_macros::replaceable]
    pub fn list(saves: &Path) -> Self {
        let file = servers_file(saves);
        let (servers, save_error) = match servers::ServerList::load_for_update(&file) {
            Ok(list) => (list.shown, false),
            Err(error) => {
                log::warn!("Horizon: could not read {}: {error}", file.display());
                // ServerList.load tolerates individual unreadable rows. Keep its
                // readable rows visible while retaining the error so the player
                // knows that a later save still needs attention.
                (servers::load(&file), true)
            }
        };
        let pings: Pings = Arc::default();
        let icons: Icons = Arc::default();
        ping_all(&servers, &pings, &icons, &file);
        Self::List {
            servers,
            selected: None,
            save_error,
            pings,
            icons,
            lan: Scanner::start(),
            scroll: crate::ui::Scroll::default(),
            held: None,
        }
    }
    #[horizon_mod_api_macros::replaceable]
    pub fn buttons(&self, w: f32, h: f32) -> Vec<ButtonSpec> {
        self.buttons_body(w, h)
    }

    #[horizon_mod_api_macros::replaceable]
    pub fn draw(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        caret: &mut crate::ui::Caret,
        focused_at: Instant,
        cursor: (f32, f32),
        hide_address: bool,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
        decorate_server_row: Option<&mut DecorateServerRow<'_>>,
    ) -> Vec<Text> {
        self.draw_body(
            atlas,
            batch,
            caret,
            focused_at,
            cursor,
            hide_address,
            phases,
            decorate_server_row,
        )
    }

    #[horizon_mod_api_macros::replaceable]
    pub fn click(
        &mut self,
        id: Option<u8>,
        x: f32,
        y: f32,
        size: (f32, f32),
        saves: &Path,
    ) -> Outcome {
        self.click_body(id, x, y, size, saves)
    }
}

fn update_servers(
    file: &Path,
    update: impl FnOnce(servers::ServerList<'_>) -> std::io::Result<()>,
) -> bool {
    let _guard = servers::lock();
    if let Err(e) = servers::ServerList::load_for_update(file).and_then(update) {
        log::warn!("could not save {}: {e}", file.display());
        return false;
    }
    true
}

mod draw;
mod input;
mod ping;
use draw::{
    content_height, disconnected_extra_buttons, disconnected_layout, lan_narration, list_area,
    over_bottom_left, over_right_half, over_top_left, row_at,
};
#[cfg(test)]
use draw::{ping_tooltip, player_list_tooltip, rows};
pub use draw::{reason_plain, wrap};
#[cfg(test)]
use ping::{decode_icon, favicon_bytes, icon_pixels, player_list, servers_file_of};
pub(crate) use ping::{direct_address, prefetch_pings};
use ping::{
    entry_address, pack_setting_label, ping_all, save_failure_message, save_servers, swap_servers,
};
pub use ping::{remember_direct_join, save_server_icon, servers_file};

#[cfg(test)]
mod tests {
    use super::*;

    include!("multiplayer/tests_list.rs");
    include!("multiplayer/tests_screens.rs");
}
