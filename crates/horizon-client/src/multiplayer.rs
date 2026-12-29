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
impl Ping {
    /// ServerStatusPinger.formatPlayerCount: dark grey with grey numbers,
    /// or `multiplayer.status.unknown` without a player count.
    pub fn player_count(players: Option<(i64, i64)>) -> Text {
        match players {
            Some((online, max)) => Text::translate(
                "multiplayer.status.player_count",
                &[
                    Text::colored(online.to_string(), GRAY),
                    Text::colored(max.to_string(), GRAY),
                ],
            ),
            None => Text::translate("multiplayer.status.unknown", &[]),
        }
        .with_color(DARK_GRAY)
    }
}
/// ServerStatusPinger: each sample name as a literal line (its `§` codes
/// styled as the font does), then `multiplayer.status.and_more` for the
/// players the sample leaves out.
fn player_list(players: &serde_json::Value, online: i64) -> Vec<Text> {
    let Some(sample) = players["sample"].as_array().filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut lines: Vec<Text> = sample
        .iter()
        .map(|p| Text::literal(p["name"].as_str().unwrap_or_default()).resolve_legacy())
        .collect();
    let shown = sample.len() as i64;
    if shown < online {
        lines.push(Text::translate(
            "multiplayer.status.and_more",
            &[Text::literal((online - shown).to_string())],
        ));
    }
    lines
}
pub(crate) type Pings = Arc<Mutex<HashMap<String, Ping>>>;
/// A saved server being dragged: where it is now, and the list state before it moved.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    row: usize,
    moved: bool,
    previous_servers: Vec<ServerEntry>,
    previous_selected: Option<usize>,
}
/// Server icons by address as 64x64 RGBA (FaviconTexture), from servers.dat
/// and then from each ping's favicon.
type Icons = Arc<Mutex<HashMap<String, Arc<Vec<u8>>>>>;

/// Pings the saved servers before their list is opened, so it opens with their answers.
pub(crate) fn prefetch_pings(saves: &Path) -> Pings {
    let file = servers_file(saves);
    let pings = Pings::default();
    ping_all(&servers::load(&file), &pings, &Icons::default(), &file);
    pings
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
        }
    }
    /// What pressing it asks the title screen to do.
    fn outcome(self, saves: &Path) -> Outcome {
        match self {
            Self::ServerList => Outcome::Open(Box::new(Screen::list(saves))),
            Self::Realms => Outcome::Realms,
            Self::SinglePlayer | Self::NoMultiplayer => Outcome::Back,
        }
    }
}
mod page;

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

/// The server list, beside `saves/`; with `--player-dir`, the player's own.
pub fn servers_file(saves: &Path) -> PathBuf {
    servers_file_of(crate::logging::player_dir_override(), saves)
}

/// [`servers_file`] for a given `--player-dir`.
fn servers_file_of(player: Option<&Path>, saves: &Path) -> PathBuf {
    if let Some(player) = player {
        return player.join("servers.dat");
    }
    saves
        .parent()
        .map_or_else(|| PathBuf::from("servers.dat"), |p| p.join("servers.dat"))
}
/// `ServerData.validateIcon`: any PNG up to 1024x1024 is kept in
/// servers.dat. Drawing still needs 64x64 (`FaviconTexture.upload`).
fn decode_icon(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    // Check the server's dimensions before the PNG reader sizes its pixel buffer.
    let (w, h) = crate::hud::png_bytes_size(png)?;
    if w > 1024 || h > 1024 {
        return None;
    }
    crate::hud::decode_bytes(png).ok()
}
/// `FaviconTexture.upload`: only a 64x64 icon is drawn.
fn icon_pixels((w, h, pixels): (u32, u32, Vec<u8>)) -> Option<Arc<Vec<u8>>> {
    (w == 64 && h == 64).then(|| Arc::new(pixels))
}
/// `ServerStatus.Favicon.CODEC`: a base64 PNG behind the data URL prefix.
fn favicon_bytes(json: &serde_json::Value) -> Option<Vec<u8>> {
    let url = json["favicon"].as_str()?;
    let base64 = url
        .strip_prefix("data:image/png;base64,")?
        .replace('\n', "");
    crate::skins::base64_decode(&base64)
}
fn ping_all(servers: &[ServerEntry], pings: &Pings, icons: &Icons, file: &Path) {
    let offline = crate::desktop::agent_session();
    for s in servers {
        let address = s.ip.clone();
        let saved = s.icon.clone();
        if let Some(pixels) = saved
            .as_deref()
            .and_then(crate::skins::base64_decode)
            .and_then(|png| decode_icon(&png))
            .and_then(icon_pixels)
        {
            icons.lock().unwrap().insert(address.clone(), pixels);
        }
        if offline {
            continue;
        }
        pings.lock().unwrap().insert(address.clone(), Ping::Pinging);
        let (pings, icons, file) = (pings.clone(), icons.clone(), file.to_owned());
        let _ = std::thread::Builder::new()
            .name("horizon-ping".into())
            .spawn(move || {
                let result = match crate::net::ping(&address, Duration::from_secs(5)) {
                    Ok((json, ms)) => {
                        let motd = crate::component::to_text(&json["description"], &mut |s| {
                            Text::literal(s)
                        });
                        let players = json["players"].as_object().map(|p| {
                            (
                                p.get("online").and_then(|n| n.as_i64()).unwrap_or(0),
                                p.get("max").and_then(|n| n.as_i64()).unwrap_or(0),
                            )
                        });
                        let player_list = players
                            .map(|(online, _)| player_list(&json["players"], online))
                            .unwrap_or_default();
                        let version = json["version"]["name"].as_str().unwrap_or("?").to_owned();
                        // ServerStatus.version absent: `multiplayer.status.old`
                        // and protocol 0.
                        let protocol = json["version"]["protocol"].as_i64().unwrap_or(0);
                        let version_text = if json["version"].is_object() {
                            Text::literal(version.clone())
                        } else {
                            Text::translate("multiplayer.status.old", &[])
                        };
                        // A new favicon replaces the saved one (an invalid one
                        // clears it) and servers.dat is saved again.
                        if let Some(png) = favicon_bytes(&json) {
                            let decoded = decode_icon(&png);
                            let icon = decoded.as_ref().map(|_| crate::lan::base64(&png));
                            match decoded.and_then(icon_pixels) {
                                Some(p) => icons.lock().unwrap().insert(address.clone(), p),
                                None => icons.lock().unwrap().remove(&address),
                            };
                            if icon != saved {
                                save_icon(&file, &address, icon);
                            }
                        }
                        // OnlineServerEntry: SUCCESSFUL only for this game's protocol.
                        let joinable = protocol == i64::from(horizon_protocol::PROTOCOL_VERSION)
                            || (crate::net::older_servers_enabled()
                                && i32::try_from(protocol)
                                    .ok()
                                    .and_then(
                                        horizon_protocol::adapter::ServerVersion::from_protocol,
                                    )
                                    .is_some());
                        if joinable {
                            Ping::Ok {
                                motd,
                                players,
                                player_list,
                                ms,
                                version,
                            }
                        } else {
                            Ping::Incompatible {
                                motd,
                                players,
                                player_list,
                                version: version_text,
                            }
                        }
                    }
                    // ServerStatusPinger.pingServer: an empty resolution calls
                    // onPingFailed and attempts no connection, so no legacy ping.
                    Err(e) if e.is_unknown_host() => Ping::Unresolved,
                    // ClientStatusPacketListener.onDisconnect without a
                    // status: pingLegacyServer.
                    Err(e) => match crate::net::ping_legacy(&address, Duration::from_secs(5)) {
                        Ok(legacy) => Ping::Incompatible {
                            motd: Text::literal(legacy.motd),
                            players: Some((
                                i64::from(legacy.players),
                                i64::from(legacy.max_players),
                            )),
                            player_list: Vec::new(),
                            version: Text::literal(legacy.version),
                        },
                        Err(_) => Ping::Failed(e.to_string()),
                    },
                };
                pings.lock().unwrap().insert(address, result);
            });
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

fn save_failure_message() -> String {
    crate::lang::get_or(
        "horizon.multiplayer.save_failed",
        "Couldn't read or save the server list",
    )
}

/// Save the list after a move or delete, keeping the icons pings stored in
/// servers.dat since it was loaded, and the Code of Conduct accepted on a server.
fn save_servers(file: &Path, servers: &mut [ServerEntry]) -> bool {
    update_servers(file, |saved| {
        for entry in servers.iter_mut() {
            if let Some(s) = saved.shown.iter().find(|s| s.ip == entry.ip) {
                entry.icon.clone_from(&s.icon);
                entry.accepted_code_of_conduct = s.accepted_code_of_conduct;
            }
        }
        saved.save_shown(servers)
    })
}

fn swap_servers(saves: &Path, servers: &mut [ServerEntry], from: usize, to: usize) -> bool {
    servers.swap(from, to);
    if save_servers(&servers_file(saves), servers) {
        return true;
    }
    servers.swap(from, to);
    false
}
/// Store `icon` on the entries for `address` (OnlineServerEntry.updateServerList).
fn save_icon(file: &Path, address: &str, icon: Option<String>) {
    update_servers(file, |mut list| {
        let mut changed = false;
        for entry in list
            .shown
            .iter_mut()
            .filter(|e| e.ip == address && e.icon != icon)
        {
            entry.icon.clone_from(&icon);
            changed = true;
        }
        if changed {
            list.save()?;
        }
        Ok(())
    });
}

/// `ServerList.saveSingleServer`, behind `handleServerData`: the joined
/// server's entry — the first shown entry whose name and address match the
/// joined row's (`ServerList.set`), else the first hidden one — takes the
/// packet's icon when `ServerData.validateIcon` keeps it. Vanilla maps the
/// packet's icon bytes through `validateIcon` with `Optional.map`, whose
/// result is empty when validation returns null, so an icon validation
/// refuses (like a packet with no icon) leaves the stored one untouched.
/// `server_name` is the joined row's name; without
/// one (a direct join) the address alone matches, as the pack setting's
/// save does. The packet's MOTD is not saved: `ServerData.write` keeps no
/// MOTD in `servers.dat`.
pub fn save_server_icon(
    saves: &Path,
    address: &str,
    server_name: Option<&str>,
    png: Option<&[u8]>,
) {
    let Some(png) = png.filter(|png| decode_icon(png).is_some()) else {
        return;
    };
    let icon = crate::lan::base64(png);
    let file = servers_file(saves);
    update_servers(&file, |mut list| {
        if let Some(entry) =
            list.shown.iter_mut().chain(&mut list.hidden).find(|entry| {
                entry.ip == address && server_name.is_none_or(|name| entry.name == name)
            })
            && entry.icon.as_deref() != Some(icon.as_str())
        {
            entry.icon = Some(icon);
            list.save()?;
        }
        Ok(())
    });
}

/// The address, kind and saved name of list row `index`: saved servers, then
/// discovered LAN games (which have no saved row to answer for).
fn entry_address(
    servers: &[ServerEntry],
    lan: &Scanner,
    index: usize,
) -> Option<(String, bool, Option<String>)> {
    match servers.get(index) {
        Some(s) => Some((s.ip.clone(), false, Some(s.name.clone()))),
        None => lan
            .games()
            .into_iter()
            .nth(index - servers.len())
            // A LAN game joins its sender's IP and announced port, never the
            // listed text as a host name. One that names no port passes its
            // listed text, which the LAN connection refuses as an invalid address.
            .map(|g| (g.join.map_or(g.address, |a| a.to_string()), true, None)),
    }
}

/// The Server Resource Packs button's label: `CommonComponents.optionNameValue`.
fn pack_setting_label(packs: Option<bool>) -> String {
    let (key, fallback) = match packs {
        Some(true) => ("manageServer.resourcePack.enabled", "Enabled"),
        Some(false) => ("manageServer.resourcePack.disabled", "Disabled"),
        None => ("manageServer.resourcePack.prompt", "Prompt"),
    };
    let name = crate::lang::get_or("manageServer.resourcePack", "Server Resource Packs");
    crate::lang::get_or("options.generic_value", "%s: %s")
        .replacen("%s", &name, 1)
        .replacen("%s", &crate::lang::get_or(key, fallback), 1)
}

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

impl<'a> SavedServerRow<'a> {
    fn visible(
        server: &'a ServerEntry,
        rect: [f32; 4],
        (top, bottom, width): (f32, f32, f32),
        (mx, my): (f32, f32),
    ) -> Option<Self> {
        let [x, y, w, h] = rect;
        let (x0, y0) = (x.max(0.0), y.max(top));
        let (x1, y1) = ((x + w).min(width), (y + h).min(bottom));
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        Some(Self {
            server,
            rect,
            visible_rect: [x0, y0, x1 - x0, y1 - y0],
            mouse: ((x0..x1).contains(&mx) && (y0..y1).contains(&my)).then_some([mx, my]),
        })
    }
}

/// One row of the list: the saved servers, the LAN header, the LAN games.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Server(usize),
    LanHeader,
    Lan(usize),
}
/// The list's top and bottom and its rows' left edge (`getRowLeft`).
fn list_area(w: f32, h: f32) -> (f32, f32, f32) {
    (
        HEADER,
        h - FOOTER,
        (w / 2.0).floor() - (ROW_WIDTH / 2.0).floor(),
    )
}
fn lan_status() -> String {
    if crate::desktop::agent_session() {
        format!(
            "{} ({})",
            crate::lang::get_or("lanServer.title", "LAN World"),
            crate::lang::get_or("options.off", "OFF")
        )
    } else {
        crate::lang::get_or(
            "lanServer.scanning",
            "Scanning for games on your local network",
        )
    }
}

/// `NetworkServerEntry.getServerNarration`: "LAN World" and the MOTD.
fn lan_narration(motd: &str) -> Text {
    Text::empty()
        .append(Text::translate("lanServer.title", &[]))
        .append(Text::literal(" "))
        .append(Text::literal(motd))
}
fn rows(servers: usize, lan: usize) -> impl Iterator<Item = Row> {
    (0..servers)
        .map(Row::Server)
        .chain(std::iter::once(Row::LanHeader))
        .chain((0..lan).map(Row::Lan))
}
/// `contentHeight`: the rows and 4 pixels of padding.
fn content_height(servers: usize, lan: usize) -> f32 {
    (servers + 1 + lan) as f32 * ROW_HEIGHT + 4.0
}
/// The row under `(x, y)` (`getEntryAtPosition`), scrolled by `scroll`.
fn row_at(
    servers: usize,
    lan: usize,
    (x, y): (f32, f32),
    size: (f32, f32),
    scroll: f32,
) -> Option<Row> {
    let (top, bottom, left) = list_area(size.0, size.1);
    if y < top || y >= bottom || x < left || x >= left + ROW_WIDTH {
        return None;
    }
    let index = ((y - top - 2.0 + scroll.trunc()) / ROW_HEIGHT).floor();
    if index < 0.0 {
        return None;
    }
    rows(servers, lan).nth(index as usize)
}
/// SelectableEntry's hover areas over the 32-pixel icon, relative to it.
fn over_right_half(x: f32, y: f32) -> bool {
    (16.0..32.0).contains(&x) && (0.0..32.0).contains(&y)
}
fn over_top_left(x: f32, y: f32) -> bool {
    (0.0..16.0).contains(&x) && (0.0..16.0).contains(&y)
}
fn over_bottom_left(x: f32, y: f32) -> bool {
    (0.0..16.0).contains(&x) && (16.0..32.0).contains(&y)
}
/// The server's favicon in icon slot `slot`, else `misc/unknown_server`.
fn draw_server_icon(
    atlas: &HudAtlas,
    batch: &mut HudBatch,
    pixels: Option<&[u8]>,
    slot: usize,
    x: f32,
    y: f32,
) {
    let sprite = format!("horizon/world-icon{}", slot % crate::hud::WORLD_ICON_SLOTS);
    if let Some(pixels) = pixels
        && let Some(rect) = atlas.sprites.get(&sprite)
    {
        batch.patches.push(crate::font::Patch {
            x: (rect.u0 * atlas.width as f32).round() as u32,
            y: (rect.v0 * atlas.height as f32).round() as u32,
            width: 64,
            height: 64,
            rgba: pixels.to_vec(),
        });
        batch.sprite_scaled(atlas, &sprite, x, y, 32.0, 32.0, u32::MAX);
    } else {
        batch.sprite_scaled(atlas, "misc/unknown_server", x, y, 32.0, 32.0, u32::MAX);
    }
}
/// `LoadingDotsText.get`.
fn loading_dots(millis: u128) -> &'static str {
    ["O o o", "o O o", "o o O", "o O o"][(millis / 300 % 4) as usize]
}

fn ping_tooltip(
    servers: &[ServerEntry],
    pings: &HashMap<String, Ping>,
    size: (f32, f32),
    scroll: f32,
    cursor: (f32, f32),
) -> Option<Text> {
    let Row::Server(i) = row_at(servers.len(), 0, cursor, size, scroll)? else {
        return None;
    };
    let (top, _, left) = list_area(size.0, size.1);
    let x = left + 2.0 + ROW_WIDTH - 4.0 - 15.0;
    let y = top + 4.0 - scroll.trunc() + i as f32 * ROW_HEIGHT;
    if cursor.0 < x || cursor.0 >= x + 10.0 || cursor.1 < y || cursor.1 >= y + 8.0 {
        return None;
    }
    Some(match pings.get(&servers[i].ip) {
        Some(Ping::Ok { ms, .. }) => format_translation(
            &crate::lang::get_or("multiplayer.status.ping", "%s ms"),
            &[Text::literal(ms.to_string())],
        ),
        Some(Ping::Incompatible { .. }) => Text::literal(crate::lang::get_or(
            "multiplayer.status.incompatible",
            "Incompatible version!",
        )),
        Some(Ping::Failed(_) | Ping::Unresolved) => Text::literal(crate::lang::get_or(
            "multiplayer.status.no_connection",
            "(no connection)",
        )),
        _ => Text::literal(crate::lang::get_or(
            "multiplayer.status.pinging",
            "Pinging...",
        )),
    })
}
/// OnlineServerEntry's player list, over the player count drawn left of
/// the status icon; `width` measures that count.
fn player_list_tooltip(
    servers: &[ServerEntry],
    pings: &HashMap<String, Ping>,
    size: (f32, f32),
    scroll: f32,
    cursor: (f32, f32),
    width: impl Fn(&Text) -> f32,
) -> Option<Vec<Text>> {
    let Row::Server(i) = row_at(servers.len(), 0, cursor, size, scroll)? else {
        return None;
    };
    let (status, player_list) = match pings.get(&servers[i].ip)? {
        Ping::Ok {
            players,
            player_list,
            ..
        } => (Ping::player_count(*players), player_list),
        Ping::Incompatible {
            player_list,
            version,
            ..
        } => (version.clone().with_color(crate::text::RED), player_list),
        _ => return None,
    };
    let (top, _, left) = list_area(size.0, size.1);
    let icon_x = left + 2.0 + ROW_WIDTH - 4.0 - 15.0;
    let y = top + 4.0 - scroll.trunc() + i as f32 * ROW_HEIGHT;
    let w = width(&status).ceil();
    let x = icon_x - w - 5.0;
    if cursor.0 < x || cursor.0 >= x + w || cursor.1 < y || cursor.1 >= y + 8.0 {
        return None;
    }
    (!player_list.is_empty()).then(|| player_list.clone())
}

impl Screen {
    /// Draw after the list and footer so the tooltip is neither clipped nor covered.
    pub fn draw_tooltip(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        mut decorations: Vec<Text>,
    ) {
        let Self::List {
            servers,
            pings,
            lan,
            scroll,
            ..
        } = self
        else {
            return;
        };
        let size = (batch.width.ceil(), batch.height.ceil());
        let (top, bottom, _) = list_area(size.0, size.1);
        let mut scroll = *scroll;
        scroll.clamp(
            top,
            bottom,
            content_height(servers.len(), lan.games().len()),
        );
        let pings = pings.lock().unwrap();
        let mut lines = match ping_tooltip(servers, &pings, size, scroll.amount, cursor) {
            Some(text) => vec![text],
            None => player_list_tooltip(servers, &pings, size, scroll.amount, cursor, |t| {
                atlas.font.width_text(t)
            })
            .unwrap_or_default(),
        };
        if lines.is_empty() {
            lines = decorations;
        } else {
            lines.append(&mut decorations);
        }
        crate::ui::tooltip(batch, atlas, &lines, cursor);
    }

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
        let b = |x: f32, y: f32, bw: f32, label: &str, enabled: bool, id: u8| {
            (x, y, bw, label.to_owned(), enabled, id)
        };
        match self {
            // JoinMultiplayerScreen's footer: two rows of buttons, 4 apart,
            // centred in the 60-pixel footer. Join needs a server or LAN game
            // selected (onSelectedChange), Edit and Delete a saved server.
            Self::List {
                servers, selected, ..
            } => {
                let (w, h) = (w.ceil(), h.ceil());
                let x = ((w - 308.0) / 2.0).floor();
                let saved = selected.is_some_and(|i| i < servers.len());
                let label = |key: &str, fallback: &str| crate::lang::get_or(key, fallback);
                vec![
                    b(
                        x,
                        h - 52.0,
                        100.0,
                        &label("selectServer.select", "Join Server"),
                        selected.is_some(),
                        40,
                    ),
                    b(
                        x + 104.0,
                        h - 52.0,
                        100.0,
                        &label("selectServer.direct", "Direct Connection"),
                        true,
                        41,
                    ),
                    b(
                        x + 208.0,
                        h - 52.0,
                        100.0,
                        &label("selectServer.add", "Add Server"),
                        true,
                        42,
                    ),
                    b(
                        x,
                        h - 28.0,
                        74.0,
                        &label("selectServer.edit", "Edit"),
                        saved,
                        43,
                    ),
                    b(
                        x + 78.0,
                        h - 28.0,
                        74.0,
                        &label("selectServer.delete", "Delete"),
                        saved,
                        44,
                    ),
                    b(
                        x + 156.0,
                        h - 28.0,
                        74.0,
                        &label("selectServer.refresh", "Refresh"),
                        true,
                        45,
                    ),
                    b(
                        x + 234.0,
                        h - 28.0,
                        74.0,
                        &label("gui.back", "Back"),
                        true,
                        46,
                    ),
                ]
            }
            Self::Edit { address, packs, .. } => vec![
                // ManageServerScreen's CycleButton, above Done.
                b(
                    half(w) - 100.0,
                    quarter(h) + 72.0,
                    200.0,
                    &pack_setting_label(*packs),
                    true,
                    60,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 96.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("gui.done", "Done"),
                    servers::is_valid_address(address),
                    50,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 120.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("gui.cancel", "Cancel"),
                    true,
                    51,
                ),
            ],
            // ConfirmScreen's two 150-wide buttons, 4 apart, under the message.
            Self::ConfirmDelete { lines, .. } => {
                let y = confirm_top(h, lines.get()) + 41.0 + lines.get() as f32 * 9.0;
                let x = (w.ceil() / 2.0).floor();
                vec![
                    b(
                        x - 152.0,
                        y,
                        150.0,
                        &crate::lang::get_or("selectServer.deleteButton", "Delete"),
                        true,
                        58,
                    ),
                    b(
                        x + 2.0,
                        y,
                        150.0,
                        &crate::lang::get_or("gui.cancel", "Cancel"),
                        true,
                        59,
                    ),
                ]
            }
            Self::Direct { address } => vec![
                b(
                    half(w) - 100.0,
                    quarter(h) + 96.0 + 12.0,
                    200.0,
                    &crate::lang::get_or("selectServer.select", "Join Server"),
                    servers::is_valid_address(address),
                    52,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 120.0 + 12.0,
                    200.0,
                    &crate::lang::get_or("gui.cancel", "Cancel"),
                    true,
                    53,
                ),
            ],
            Self::Page(form) => form.buttons(w, h),
            Self::Friend { code, .. } => vec![
                b(
                    half(w) - 100.0,
                    quarter(h) + 96.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("horizon.multiplayer.join", "Join"),
                    crate::net::is_invite(code, false),
                    56,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 120.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("gui.cancel", "Cancel"),
                    true,
                    57,
                ),
            ],
            Self::Disconnected {
                retry,
                back,
                lines,
                report,
                bug_report,
                ..
            } => {
                let extra = disconnected_extra_buttons(report, bug_report);
                let mut btn =
                    disconnected_layout(h, lines.get(), retry.is_some(), extra.len()).buttons;
                // DisconnectedScreen.init: Report to Server, then Open Report Directory, above
                // Back, 200 wide with 2 of padding around each.
                let mut v = Vec::new();
                for (id, key, fallback) in extra {
                    v.push(b(
                        half(w) - 100.0,
                        btn,
                        200.0,
                        &crate::lang::get_or(key, fallback),
                        true,
                        id,
                    ));
                    btn += 24.0;
                }
                v.push(b(half(w) - 100.0, btn, 200.0, &back.label(), true, 54));
                if retry.is_some() {
                    v.push(b(
                        half(w) - 100.0,
                        btn + 24.0,
                        200.0,
                        &crate::lang::get_or(
                            "horizon.multiplayer.cancel_reconnecting",
                            "Cancel Reconnecting",
                        ),
                        true,
                        55,
                    ));
                }
                v
            }
            // ConfirmLinkScreen.addButtons: Yes, Copy to Clipboard and No, 100 wide, where the
            // last draw laid them out under the link.
            Self::ConfirmLink { buttons, .. } => buttons
                .get()
                .into_iter()
                .zip([
                    (CONFIRM_LINK_YES, "gui.yes", "Yes"),
                    (CONFIRM_LINK_COPY, "chat.copy", "Copy to Clipboard"),
                    (CONFIRM_LINK_NO, "gui.no", "No"),
                ])
                .map(|((x, y), (id, key, fallback))| {
                    b(x, y, 100.0, &crate::lang::get_or(key, fallback), true, id)
                })
                .collect(),
        }
    }
    /// An EditBox and its label: the label at `label_y` (one pixel in, in
    /// 0xA0A0A0), the 200x20 box at `box_y`. The box is the same `EditBox`
    /// the world screens edit (`Caret`): cursor, selection and scrolling.
    fn field(
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        caret: &mut crate::ui::Caret,
        focused_at: Instant,
        cursor: (f32, f32),
        label: &str,
        value: &str,
        id: crate::clipboard::FieldId,
        max: usize,
        (label_y, box_y): (f32, f32),
        focused: bool,
    ) {
        let x = (batch.width.ceil() / 2.0).floor() - 100.0;
        batch.text(
            atlas,
            label,
            x + 1.0,
            label_y,
            rgba(160, 160, 160, 255),
            true,
        );
        let hovered = crate::ui::hovered(cursor, x, box_y, 200.0, 20.0);
        caret.draw_hovered(
            batch,
            atlas,
            (id, value, max),
            [x, box_y, 200.0, 20.0],
            focused,
            focused_at,
            hovered,
        );
        // The box's message is its label.
        crate::widgets::name_last_edit_box(|| label.to_owned());
    }
    /// The screen as the narrator reads it: its id and `getNarrationMessage`.
    fn narration(&self) -> crate::widgets::ScreenInfo {
        use crate::widgets::{ScreenInfo, join_for_narration as join};
        let get = crate::lang::get_or;
        match self {
            Self::List { .. } => {
                ScreenInfo::new("multiplayer", get("multiplayer.title", "Play Multiplayer"))
            }
            Self::Edit { index, .. } => ScreenInfo::new(
                "multiplayer/edit",
                if index.is_some() {
                    get("manageServer.edit.title", "Edit Server Info")
                } else {
                    get("manageServer.add.title", "Add Server")
                },
            ),
            Self::Direct { .. } => ScreenInfo::new(
                "multiplayer/direct",
                get("selectServer.direct", "Direct Connection"),
            ),
            // ConfirmScreen: its title and its message.
            Self::ConfirmDelete { name, .. } => {
                let warning = format_translation(
                    &get(
                        "selectServer.deleteWarning",
                        "'%s' will be lost forever! (A long time!)",
                    ),
                    &[Text::literal(name.clone())],
                );
                ScreenInfo::new(
                    "multiplayer/delete",
                    join(&[
                        &get(
                            "selectServer.deleteQuestion",
                            "Are you sure you want to remove this server?",
                        ),
                        &warning.plain(),
                    ]),
                )
            }
            Self::Page(form) => form.narration(),
            Self::Friend { .. } => ScreenInfo::new(
                "multiplayer/friend",
                get("horizon.multiplayer.join_friend", "Join a Friend"),
            ),
            // DisconnectedScreen: its title and the reason.
            Self::Disconnected { title, reason, .. } => ScreenInfo::new(
                "multiplayer/disconnected",
                join(&[&title.text(), &reason_plain(reason)]),
            ),
            // ConfirmScreen: its title and its message, the link.
            Self::ConfirmLink { url, .. } => ScreenInfo::new(
                "multiplayer/confirm_link",
                join(&[
                    &get(
                        "chat.link.confirm",
                        "Are you sure you want to open the following website?",
                    ),
                    url,
                ]),
            ),
        }
    }
    /// What button `id` narrates: Server Resource Packs is a CycleButton,
    /// the others say their label.
    pub fn button_narration(
        &self,
        id: u8,
        rect: [f32; 4],
        label: &str,
        enabled: bool,
    ) -> crate::widgets::Narratable {
        use crate::widgets::Narratable;
        match self {
            Self::Edit { packs, .. } if id == 60 => {
                let (key, fallback) = match packs {
                    Some(true) => ("manageServer.resourcePack.disabled", "Disabled"),
                    Some(false) => ("manageServer.resourcePack.prompt", "Prompt"),
                    None => ("manageServer.resourcePack.enabled", "Enabled"),
                };
                Narratable::cycle(label, crate::lang::get_or(key, fallback), rect, enabled)
            }
            _ => Narratable::button(label, rect, enabled),
        }
    }
    /// `OnlineServerEntry.getNarration`: the name, then its status.
    fn server_narration(server: &ServerEntry, ping: Option<&Ping>) -> String {
        let t = |key: &str, args: &[&str]| crate::screen_narrator::translate(key, args);
        let mut parts = vec![t("narrator.select", &[&server.name])];
        match ping {
            Some(Ping::Ok {
                motd,
                players,
                player_list,
                ms,
                ..
            }) => {
                parts.push(t("multiplayer.status.online", &[]));
                parts.push(t("multiplayer.status.ping.narration", &[&ms.to_string()]));
                parts.push(t("multiplayer.status.motd.narration", &[&motd.plain()]));
                if let Some((online, max)) = players {
                    parts.push(t(
                        "multiplayer.status.player_count.narration",
                        &[&online.to_string(), &max.to_string()],
                    ));
                    let names: Vec<String> = player_list.iter().map(Text::plain).collect();
                    parts.push(names.join(", "));
                }
            }
            Some(Ping::Incompatible { motd, version, .. }) => {
                parts.push(t("multiplayer.status.incompatible", &[]));
                parts.push(t(
                    "multiplayer.status.version.narration",
                    &[&version.plain()],
                ));
                parts.push(t("multiplayer.status.motd.narration", &[&motd.plain()]));
            }
            Some(Ping::Failed(_) | Ping::Unresolved) => {
                parts.push(t("multiplayer.status.no_connection", &[]));
            }
            _ => parts.push(t("multiplayer.status.pinging", &[])),
        }
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        crate::widgets::join_for_narration(&parts)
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
        let mut row_tooltip = Vec::new();
        let (w, h) = (batch.width, batch.height);
        let max = self.max_length();
        crate::widgets::begin_screen(|| self.narration());
        crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
        phases(crate::screen_draw::RenderPhase::Background, batch);
        // GuiGraphicsExtractor.centeredText at width / 2: x - width(text) / 2.
        let centered = |batch: &mut HudBatch, text: &str, y: f32, color: u32| {
            let tw = HudBatch::text_width(atlas, text);
            batch.text(atlas, text, centered_x(w, tw), y, color, true);
        };
        match self {
            Self::List {
                servers,
                selected,
                save_error,
                pings,
                icons,
                lan,
                scroll,
                ..
            } => {
                let (w, h) = (w.ceil(), h.ceil());
                let title = crate::lang::get_or("multiplayer.title", "Play Multiplayer");
                // The header's StringWidget, centred in its 33 pixels.
                let tw = HudBatch::text_width(atlas, &title);
                let tx = ((w - tw.ceil()) / 2.0).floor();
                batch.text(
                    atlas,
                    &title,
                    tx,
                    ((HEADER - 9.0) / 2.0).floor(),
                    u32::MAX,
                    true,
                );
                if *save_error {
                    // In the header, under the title: the list starts right below it.
                    centered(batch, &save_failure_message(), 22.0, rgba(255, 85, 85, 255));
                }
                let games = lan.games();
                let (top, bottom, left) = list_area(w, h);
                let content = content_height(servers.len(), games.len());
                let mut scroll = *scroll;
                scroll.clamp(top, bottom, content);
                // AbstractSelectionList.extractWidgetRenderState: background,
                // the rows clipped to the list, separators, scrollbar.
                crate::ui::list_background(batch, atlas, top, bottom, false);
                let first = batch.vertices.len();
                let pings = pings.lock().unwrap();
                let icons = icons.lock().unwrap();
                // The row under the pointer (`isHovered`).
                let hovered = row_at(servers.len(), games.len(), cursor, (w, h), scroll.amount);
                // ServerSelectionList: the saved servers, the LAN header, the
                // LAN games; the row under the mouse, else the selected one.
                crate::widgets::narratable(|| {
                    use crate::widgets::{ListKind, Narratable, Row as Narrated};
                    let all: Vec<Row> = rows(servers.len(), games.len()).collect();
                    let narrate = |i: usize| {
                        let text = match all[i] {
                            Row::Server(k) => {
                                Self::server_narration(&servers[k], pings.get(&servers[k].ip))
                            }
                            Row::LanHeader => lan_status(),
                            Row::Lan(k) => crate::screen_narrator::translate(
                                "narrator.select",
                                &[&lan_narration(&games[k].motd).plain()],
                            ),
                        };
                        Narrated::new(i, text)
                    };
                    let selected = selected.and_then(|s| {
                        let row = if s < servers.len() {
                            Row::Server(s)
                        } else {
                            Row::Lan(s - servers.len())
                        };
                        all.iter().position(|r| *r == row)
                    });
                    Narratable::list(
                        ListKind::Object,
                        all.len(),
                        hovered
                            .and_then(|h| all.iter().position(|r| *r == h))
                            .map(narrate),
                        selected.map(narrate),
                        [0.0, top, w, bottom - top],
                    )
                    .key(crate::widgets::key_of(&"multiplayer/servers"))
                });
                let millis = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis());
                let gray = rgba(128, 128, 128, 255);
                let start = top + 2.0 - scroll.amount.trunc();
                let drawn_rows = || {
                    rows(servers.len(), games.len())
                        .enumerate()
                        .map(move |(i, row)| {
                            let y = start + i as f32 * ROW_HEIGHT;
                            (i, row, [left, y, ROW_WIDTH, ROW_HEIGHT])
                        })
                        .skip_while(move |&(_, _, [_, y, _, h])| y + h < top)
                        .take_while(move |&(_, _, [_, y, _, _])| y <= bottom)
                };
                for (i, row, rect) in drawn_rows() {
                    let y = rect[1];
                    let index = match row {
                        Row::Server(k) => Some(k),
                        Row::Lan(k) => Some(servers.len() + k),
                        Row::LanHeader => None,
                    };
                    if index.is_some()
                        && y + ROW_HEIGHT / 2.0 > top
                        && y + ROW_HEIGHT / 2.0 < bottom
                    {
                        // The control socket's widget tree names the row.
                        let name = match row {
                            Row::Server(k) => servers[k].name.as_str(),
                            Row::Lan(k) => games[k].motd.as_str(),
                            Row::LanHeader => "",
                        };
                        crate::widgets::record_as(name, rect, true, crate::widgets::Kind::Row);
                        crate::widgets::target_as(rect, crate::widgets::Kind::Row);
                    }
                    // extractSelection: a white outline round black (the list
                    // has focus once a row is clicked).
                    if index.is_some() && *selected == index {
                        batch.fill(atlas, left, y, ROW_WIDTH, ROW_HEIGHT, u32::MAX);
                        batch.fill(
                            atlas,
                            left + 1.0,
                            y + 1.0,
                            ROW_WIDTH - 2.0,
                            ROW_HEIGHT - 2.0,
                            rgba(0, 0, 0, 255),
                        );
                    }
                    // Entry content: 2 pixels in from the row.
                    let (cx, cy) = (left + 2.0, y + 2.0);
                    match row {
                        Row::Server(k) => {
                            let server = &servers[k];
                            let icon = icons.get(&server.ip);
                            draw_server_icon(atlas, batch, icon.map(|p| p.as_slice()), i, cx, cy);
                            batch.text(atlas, &server.name, cx + 35.0, cy + 1.0, u32::MAX, true);
                            // OnlineServerEntry: up to two lines of MOTD, the
                            // player count left of the status icon, all with
                            // GuiGraphicsExtractor.text's shadow.
                            let (motd, status, sprite) = match pings.get(&server.ip) {
                                Some(Ping::Ok {
                                    motd, players, ms, ..
                                }) => (
                                    motd.resolve_legacy(),
                                    Ping::player_count(*players),
                                    format!(
                                        "gui/sprites/server_list/ping_{}",
                                        match ms {
                                            0..150 => 5,
                                            150..300 => 4,
                                            300..600 => 3,
                                            600..1000 => 2,
                                            _ => 1,
                                        }
                                    ),
                                ),
                                Some(Ping::Incompatible { motd, version, .. }) => (
                                    motd.resolve_legacy(),
                                    version.clone().with_color(crate::text::RED),
                                    "gui/sprites/server_list/incompatible".to_owned(),
                                ),
                                Some(Ping::Failed(_) | Ping::Unresolved) => (
                                    Text::translate("multiplayer.status.cannot_connect", &[])
                                        .with_color(0xFF0000),
                                    Text::empty(),
                                    "gui/sprites/server_list/unreachable".to_owned(),
                                ),
                                _ => {
                                    // The pinging bars bounce, offset by the row.
                                    let frame = (millis / 100 + i as u128 * 2) & 7;
                                    let frame = if frame > 4 { 8 - frame } else { frame };
                                    (
                                        Text::translate("multiplayer.status.pinging", &[]),
                                        Text::empty(),
                                        format!("gui/sprites/server_list/pinging_{}", frame + 1),
                                    )
                                }
                            };
                            for (n, line) in atlas
                                .font
                                .split(&motd, ROW_WIDTH - 4.0 - 32.0 - 2.0)
                                .iter()
                                .take(2)
                                .enumerate()
                            {
                                batch.text_styled(
                                    atlas,
                                    line,
                                    cx + 35.0,
                                    cy + 12.0 + 9.0 * n as f32,
                                    gray,
                                    true,
                                );
                            }
                            let icon_x = cx + ROW_WIDTH - 4.0 - 15.0;
                            batch.sprite_scaled(atlas, &sprite, icon_x, cy, 10.0, 8.0, u32::MAX);
                            let sw = atlas.font.width_text(&status).ceil();
                            batch.text_styled(
                                atlas,
                                &status,
                                icon_x - sw - 5.0,
                                cy + 1.0,
                                gray,
                                true,
                            );
                            // Hovering the row: the join arrow over the icon
                            // and the move arrows, each highlighted under
                            // the pointer.
                            if hovered == Some(row) {
                                let (rx, ry) = (cursor.0 - cx, cursor.1 - cy);
                                batch.fill(atlas, cx, cy, 32.0, 32.0, 0xA0909090);
                                for (sprite, shown, over) in [
                                    ("join", true, over_right_half(rx, ry)),
                                    ("move_up", k > 0, over_top_left(rx, ry)),
                                    ("move_down", k + 1 < servers.len(), over_bottom_left(rx, ry)),
                                ] {
                                    if shown {
                                        let lit = if over { "_highlighted" } else { "" };
                                        batch.sprite_scaled(
                                            atlas,
                                            &format!("gui/sprites/server_list/{sprite}{lit}"),
                                            cx,
                                            cy,
                                            32.0,
                                            32.0,
                                            u32::MAX,
                                        );
                                    }
                                }
                            }
                        }
                        Row::LanHeader => {
                            // LANHeader's LoadingDotsWidget: the label, then
                            // the dots on its last line, both centred.
                            let label = lan_status();
                            let middle = cx + ((ROW_WIDTH - 4.0) / 2.0).floor();
                            let lw = HudBatch::text_width(atlas, &label).ceil();
                            let lx = middle - (lw / 2.0).floor();
                            let centre = lx + (lw / 2.0).floor();
                            batch.text(atlas, &label, lx, cy + 2.0, u32::MAX, false);
                            let dots = if crate::desktop::agent_session() {
                                ""
                            } else {
                                loading_dots(millis)
                            };
                            let dw = HudBatch::text_width(atlas, dots).ceil();
                            batch.text(
                                atlas,
                                dots,
                                centre - (dw / 2.0).floor(),
                                cy + 28.0 - 9.0 - 2.0,
                                gray,
                                false,
                            );
                        }
                        Row::Lan(k) => {
                            let game = &games[k];
                            let header = crate::lang::get_or("lanServer.title", "LAN World");
                            batch.text(atlas, &header, cx + 35.0, cy + 1.0, u32::MAX, false);
                            batch.text(atlas, &game.motd, cx + 35.0, cy + 12.0, gray, false);
                            // NetworkServerEntry.extractContent: `hideServerAddress`
                            // draws HIDDEN_ADDRESS_TEXT in the address's place.
                            let address = if hide_address {
                                crate::lang::get_or("selectServer.hiddenAddress", "(Hidden)")
                            } else {
                                game.shown_address()
                            };
                            batch.text(atlas, &address, cx + 35.0, cy + 23.0, gray, false);
                        }
                    }
                }
                batch.clip_since(first, 0.0, top, w, bottom);
                drop(icons);
                drop(pings);
                // Use the very same placements as the list above, but leave
                // its ping locks and batch clip behind before invoking mods.
                if let Some(decorate) = decorate_server_row {
                    for (_, row, rect) in drawn_rows() {
                        let Row::Server(k) = row else { break };
                        if let Some(row) =
                            SavedServerRow::visible(&servers[k], rect, (top, bottom, w), cursor)
                        {
                            let hovered = row.mouse.is_some();
                            let tooltip = decorate(row, batch);
                            if hovered {
                                row_tooltip = tooltip;
                            }
                        }
                    }
                }
                crate::ui::separators(batch, atlas, top, bottom, false);
                crate::ui::scrollbar(
                    batch,
                    atlas,
                    left + ROW_WIDTH + 8.0,
                    top,
                    bottom,
                    content,
                    scroll.amount,
                );
            }
            Self::Edit {
                index,
                name,
                address,
                focus,
                save_error,
                ..
            } => {
                centered(
                    batch,
                    &if index.is_some() {
                        crate::lang::get_or("manageServer.edit.title", "Edit Server Info")
                    } else {
                        crate::lang::get_or("manageServer.add.title", "Add Server")
                    },
                    17.0,
                    u32::MAX,
                );
                if *save_error {
                    centered(batch, &save_failure_message(), 34.0, rgba(255, 85, 85, 255));
                }
                // ManageServerScreen: labels at 53 and 94, boxes at 66 and 106.
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("manageServer.enterName", "Server Name"),
                    name,
                    SERVER_NAME,
                    max,
                    (53.0, 66.0),
                    *focus == 0,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("manageServer.enterIp", "Server Address"),
                    address,
                    SERVER_ADDRESS,
                    max,
                    (94.0, 106.0),
                    *focus == 1,
                );
            }
            Self::Direct { address } => {
                // DirectJoinServerScreen: the title at 20, the label at 100
                // and the box at 116.
                centered(
                    batch,
                    &crate::lang::get_or("selectServer.direct", "Direct Connection"),
                    20.0,
                    u32::MAX,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("manageServer.enterIp", "Server Address"),
                    address,
                    SERVER_DIRECT,
                    max,
                    (100.0, 116.0),
                    true,
                );
            }
            Self::ConfirmDelete { name, lines, .. } => {
                // ConfirmScreen: the title, then the message wrapped to
                // width - 50, centred as a block.
                let warning = format_translation(
                    &crate::lang::get_or(
                        "selectServer.deleteWarning",
                        "'%s' will be lost forever! (A long time!)",
                    ),
                    &[Text::literal(name.clone())],
                );
                let message = atlas.font.split(&warning, (w.ceil() - 50.0).max(1.0));
                lines.set(message.len());
                let top = confirm_top(h, message.len());
                centered(
                    batch,
                    &crate::lang::get_or(
                        "selectServer.deleteQuestion",
                        "Are you sure you want to remove this server?",
                    ),
                    top,
                    u32::MAX,
                );
                for (i, line) in message.iter().enumerate() {
                    centered(batch, &line.plain(), top + 17.0 + i as f32 * 9.0, u32::MAX);
                }
            }
            Self::Page(form) => form.draw(atlas, batch, caret, focused_at, cursor),
            Self::Friend {
                code, relay, focus, ..
            } => {
                centered(
                    batch,
                    &crate::lang::get_or("horizon.multiplayer.join_friend", "Join a Friend"),
                    20.0,
                    u32::MAX,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("horizon.multiplayer.invite_code", "Invite Code"),
                    code,
                    FRIEND_CODE,
                    max,
                    (53.0, 64.0),
                    *focus == 0,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("horizon.multiplayer.relay", "Relay (optional)"),
                    relay,
                    FRIEND_RELAY,
                    max,
                    (94.0, 105.0),
                    *focus == 1,
                );
            }
            Self::Disconnected {
                title,
                reason,
                retry,
                lines,
                report,
                bug_report,
                ..
            } => {
                // DisconnectedScreen: the reason wraps to width - 50, rendered in the language
                // the player has now, not the one it was resolved in.
                let wrapped = atlas
                    .font
                    .split_formatted(&reason_text(reason), (w.ceil() - 50.0).max(1.0));
                lines.set(wrapped.len());
                let l = disconnected_layout(
                    h,
                    wrapped.len(),
                    retry.is_some(),
                    disconnected_extra_buttons(report, bug_report).len(),
                );
                // StringWidget and MultiLineTextWidget: white unless the component
                // says otherwise.
                centered(batch, &title.text(), l.title, u32::MAX);
                for (i, line) in wrapped.iter().enumerate() {
                    let x = centered_x(w, atlas.font.width_text(line));
                    let y = l.message + i as f32 * 9.0;
                    batch.text_styled(atlas, line, x, y, u32::MAX, true);
                }
                if let Some(r) = retry {
                    let now = std::time::Instant::now();
                    let text = crate::lang::tr(
                        horizon_hooks::Reconnect::TEXT_KEY,
                        &[&r.seconds_left(now), &r.attempt, &r.attempts],
                    );
                    centered(batch, &text, l.retry, rgba(170, 170, 170, 255));
                }
            }
            Self::ConfirmLink { url, buttons, .. } => {
                let layout = crate::confirm_screen::confirm_link_layout(atlas, (w, h), url, false);
                for (line, x, y) in &layout.lines {
                    batch.text_styled(atlas, line, *x, *y, u32::MAX, true);
                }
                if let [yes, copy, no] = layout.buttons[..] {
                    buttons.set([yes, copy, no]);
                }
            }
        }
        row_tooltip
    }
    /// `DirectJoinServerScreen.keyPressed`: Enter joins the typed address
    /// while the Join Server button is active. On the server list it is
    /// `ServerSelectionList.OnlineServerEntry.keyPressed`: Enter joins the
    /// selected server or LAN game, as a click on it does.
    pub fn confirm(&self) -> Outcome {
        match self {
            Self::Page(form) => form.confirm(),
            Self::Direct { address } if servers::is_valid_address(address) => Outcome::Connect {
                address: direct_address(address),
                lan: false,
                server_name: None,
            },
            Self::List {
                servers,
                selected,
                lan,
                ..
            } => match selected.and_then(|i| entry_address(servers, lan, i)) {
                Some((address, lan, server_name)) => Outcome::Connect {
                    address,
                    lan,
                    server_name,
                },
                None => Outcome::None,
            },
            _ => Outcome::None,
        }
    }
    /// Move the selected saved server one row, as its arrows do: the pad's way to them, since a
    /// click on a row lands at its centre. Whether there was one to move.
    pub fn move_selected(&mut self, down: bool, saves: &Path) -> bool {
        let Self::List {
            servers,
            selected,
            save_error,
            ..
        } = self
        else {
            return false;
        };
        let Some(k) = selected.filter(|k| *k < servers.len()) else {
            return false;
        };
        let to = if down { k + 1 } else { k.wrapping_sub(1) };
        if to < servers.len() {
            if swap_servers(saves, servers, k, to) {
                *selected = Some(to);
                *save_error = false;
            } else {
                *save_error = true;
            }
        }
        true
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
        let (w, h) = size;
        if let Self::Page(form) = self {
            return form.click(id, x, y);
        }
        match (&mut *self, id) {
            (
                Self::List {
                    servers,
                    selected,
                    lan,
                    ..
                },
                Some(40),
            ) => {
                if let Some((address, lan, server_name)) =
                    selected.and_then(|i| entry_address(servers, lan, i))
                {
                    return Outcome::Connect {
                        address,
                        lan,
                        server_name,
                    };
                }
            }
            (Self::List { .. }, Some(41)) => {
                return Outcome::Open(Box::new(Self::direct()));
            }
            (Self::List { .. }, Some(47)) => return Outcome::Open(Box::new(Self::friend(false))),
            (Self::List { .. }, Some(42)) => {
                return Outcome::Open(Box::new(Self::add_server()));
            }
            (
                Self::List {
                    servers, selected, ..
                },
                Some(43),
            ) => {
                if let Some((i, s)) = selected.and_then(|i| servers.get(i).map(|s| (i, s.clone())))
                {
                    return Outcome::Open(Box::new(Self::Edit {
                        index: Some(i),
                        name: s.name,
                        address: s.ip,
                        focus: 0,
                        packs: s.accept_textures,
                        save_error: false,
                    }));
                }
            }
            (
                Self::List {
                    servers, selected, ..
                },
                Some(44),
            ) => {
                // JoinMultiplayerScreen's Delete asks first (ConfirmScreen).
                if let Some(name) = selected
                    .and_then(|i| servers.get(i))
                    .map(|s| s.name.clone())
                {
                    // The list stays shown until the confirmation opens.
                    return Outcome::Open(Box::new(Self::ConfirmDelete {
                        list: Box::new(self.clone()),
                        name,
                        lines: std::cell::Cell::new(1),
                    }));
                }
            }
            // deleteCallback: yes removes the server and clears the
            // selection; either answer returns to the list as it was.
            (Self::ConfirmDelete { list, .. }, Some(id @ (58 | 59))) => {
                let mut list = (**list).clone();
                if id == 58
                    && let Self::List {
                        servers, selected, ..
                    } = &mut list
                    && let Some(i) = *selected
                    && i < servers.len()
                {
                    let removed = servers.remove(i);
                    if save_servers(&servers_file(saves), servers) {
                        *selected = None;
                        if let Self::List { save_error, .. } = &mut list {
                            *save_error = false;
                        }
                    } else {
                        servers.insert(i, removed);
                        if let Self::List { save_error, .. } = &mut list {
                            *save_error = true;
                        }
                    }
                }
                return Outcome::Open(Box::new(list));
            }
            (Self::List { .. }, Some(45)) => return Outcome::Open(Box::new(Self::list(saves))),
            (Self::List { .. }, Some(46)) => return Outcome::Back,
            (
                Self::List {
                    servers,
                    selected,
                    save_error,
                    lan,
                    scroll,
                    held,
                    ..
                },
                None,
            ) => {
                let (w, h) = (w.ceil(), h.ceil());
                let games = lan.games().len();
                let (top, bottom, left) = list_area(w, h);
                let content = content_height(servers.len(), games);
                if scroll.press((x, y), left + ROW_WIDTH + 8.0, top, bottom, content) {
                    return Outcome::None;
                }
                let row = row_at(servers.len(), games, (x, y), (w, h), scroll.amount);
                // OnlineServerEntry.mouseClicked: the icon's right half joins,
                // its left quarters move the server up or down (and keep it
                // selected).
                if let Some(Row::Server(k)) = row {
                    let row_top = top + 2.0 - scroll.amount.trunc() + k as f32 * ROW_HEIGHT;
                    let (rx, ry) = ((x - left - 2.0).floor(), (y - row_top - 2.0).floor());
                    if over_right_half(rx, ry) {
                        *selected = Some(k);
                        return Outcome::Connect {
                            address: servers[k].ip.clone(),
                            lan: false,
                            server_name: Some(servers[k].name.clone()),
                        };
                    }
                    let to = if k > 0 && over_top_left(rx, ry) {
                        Some(k - 1)
                    } else if k + 1 < servers.len() && over_bottom_left(rx, ry) {
                        Some(k + 1)
                    } else {
                        None
                    };
                    if let Some(to) = to {
                        if swap_servers(saves, servers, k, to) {
                            *selected = Some(to);
                            *save_error = false;
                        } else {
                            *save_error = true;
                        }
                        return Outcome::None;
                    }
                }
                // Clicking a selected row again joins it; the LAN header
                // takes the click without anything to join.
                let index = match row {
                    Some(Row::Server(k)) => Some(k),
                    Some(Row::Lan(k)) => Some(servers.len() + k),
                    Some(Row::LanHeader) => {
                        *selected = None;
                        None
                    }
                    None => None,
                };
                if let Some(index) = index
                    && let Some((address, lan, server_name)) = entry_address(servers, lan, index)
                {
                    if *selected == Some(index) {
                        return Outcome::Connect {
                            address,
                            lan,
                            server_name,
                        };
                    }
                    *selected = Some(index);
                    // The press that selects a saved server can drag it.
                    if let Some(Row::Server(k)) = row {
                        *held = Some(Held {
                            row: k,
                            moved: false,
                            previous_servers: servers.clone(),
                            previous_selected: *selected,
                        });
                    }
                }
            }
            // CycleButton: Enabled, Disabled, Prompt, and round again.
            (Self::Edit { packs, .. }, Some(60)) => {
                *packs = match *packs {
                    Some(true) => Some(false),
                    Some(false) => None,
                    None => Some(true),
                }
            }
            (
                Self::Edit {
                    index,
                    name,
                    address,
                    packs,
                    save_error,
                    ..
                },
                Some(50),
            ) => {
                let saved = update_servers(&servers_file(saves), |mut list| {
                    let mut entry = ServerEntry::new(name.trim(), address.trim());
                    entry.accept_textures = *packs;
                    match index.and_then(|i| list.shown.get_mut(i)) {
                        Some(e) => {
                            e.name = entry.name;
                            e.ip = entry.ip;
                            e.accept_textures = entry.accept_textures;
                        }
                        // addServerCallback: ServerList.unhide brings back a hidden entry
                        // for the address, given the new name and icon
                        // (copyNameIconFrom); it keeps its other settings.
                        None => match list.hidden.iter().position(|h| h.ip == entry.ip) {
                            Some(h) => {
                                let mut e = list.hidden.remove(h);
                                e.name = entry.name;
                                e.icon = entry.icon;
                                list.shown.push(e);
                            }
                            None => list.shown.push(entry),
                        },
                    }
                    list.save()
                });
                if saved {
                    return Outcome::Open(Box::new(Self::list(saves)));
                }
                *save_error = true;
            }
            (
                Self::Friend {
                    from_title: true, ..
                },
                Some(57),
            ) => return Outcome::Back,
            (Self::Disconnected { back, .. }, Some(54)) => return back.outcome(saves),
            (Self::Edit { .. } | Self::Direct { .. } | Self::Friend { .. }, Some(51 | 53 | 57)) => {
                return Outcome::Open(Box::new(Self::list(saves)));
            }
            (Self::Disconnected { retry, .. }, Some(55)) => *retry = None,
            // ConfirmLinkScreen.confirmLink(this, bugReportLink, false).
            (
                Self::Disconnected {
                    bug_report: Some(url),
                    ..
                },
                Some(REPORT_TO_SERVER),
            ) => {
                return Outcome::Open(Box::new(Self::ConfirmLink {
                    url: url.clone(),
                    parent: Box::new(self.clone()),
                    buttons: std::cell::Cell::new([(0.0, 0.0); 3]),
                }));
            }
            // Blaze3D.openPath(report.getParent()).
            (
                Self::Disconnected {
                    report: Some(report),
                    ..
                },
                Some(OPEN_REPORT_DIR),
            ) => {
                if let Some(dir) = report.parent() {
                    return Outcome::OpenFolder(dir.to_owned());
                }
            }
            // ConfirmLinkScreen.confirmLinkNow's callback: yes opens the link, copy copies it,
            // and every answer returns to the screen that asked.
            (Self::ConfirmLink { url, parent, .. }, Some(id)) => match id {
                CONFIRM_LINK_YES => return Outcome::OpenUri(url.clone(), parent.clone()),
                CONFIRM_LINK_COPY => return Outcome::CopyText(url.clone(), parent.clone()),
                CONFIRM_LINK_NO => return Outcome::Open(parent.clone()),
                _ => {}
            },
            (Self::Direct { address }, Some(52)) => {
                let address = direct_address(address);
                remember_direct_join(saves, &address);
                return Outcome::Connect {
                    address,
                    lan: false,
                    server_name: None,
                };
            }
            (Self::Friend { code, relay, .. }, Some(56)) => {
                if crate::net::is_invite(code, false) {
                    crate::net::save_friends_relay(relay.trim());
                    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
                    return Outcome::Connect {
                        address: format!("{}{code}", crate::net::FRIEND),
                        lan: false,
                        server_name: None,
                    };
                }
            }
            (Self::Edit { .. } | Self::Friend { .. }, None) => {
                let boxes = if matches!(self, Self::Edit { .. }) {
                    [66.0, 106.0]
                } else {
                    [64.0, 105.0]
                };
                let (Self::Edit { focus, .. } | Self::Friend { focus, .. }) = self else {
                    unreachable!()
                };
                for (i, fy) in [(0u8, boxes[0]), (1, boxes[1])] {
                    if y >= fy && y < fy + 20.0 && (half(w) - 100.0..half(w) + 100.0).contains(&x) {
                        *focus = i;
                    }
                }
            }
            _ => {}
        }
        Outcome::None
    }
    /// The mouse wheel over the server list (`scrollRate`: half a row).
    /// Up or Down on the list (`AbstractSelectionList.nextEntry`): the next
    /// server or LAN game, the first (Down) or last (Up) with none selected, and
    /// none past the ends. With Shift a saved server swaps with its neighbour
    /// (`OnlineServerEntry.keyPressed`) and stays selected. False when the screen
    /// is not the list or has no entries.
    pub fn arrow(&mut self, up: bool, shift: bool, size: (f32, f32), saves: &Path) -> bool {
        let Self::List {
            servers,
            selected,
            save_error,
            lan,
            scroll,
            ..
        } = self
        else {
            return false;
        };
        let total = servers.len() + lan.games().len();
        if total == 0 {
            return false;
        }
        let next = match *selected {
            Some(k) if shift => {
                // A LAN game has no place to move to.
                let to = if up { k.checked_sub(1) } else { Some(k + 1) };
                match to.filter(|&to| k < servers.len() && to < servers.len()) {
                    Some(to) if swap_servers(saves, servers, k, to) => {
                        *save_error = false;
                        Some(to)
                    }
                    Some(_) => {
                        *save_error = true;
                        Some(k)
                    }
                    None => Some(k),
                }
            }
            Some(k) if up => Some(k.saturating_sub(1)),
            Some(k) => Some((k + 1).min(total - 1)),
            None if shift => None,
            None => Some(if up { total - 1 } else { 0 }),
        };
        *selected = next;
        if let Some(k) = next {
            // scrollToEntry: the row, with the LAN header between the servers
            // and the games, into view.
            let row = if k < servers.len() { k } else { k + 1 };
            let (top, bottom, _) = list_area(size.0.ceil(), size.1.ceil());
            let content = content_height(servers.len(), lan.games().len());
            let (row_top, view) = (2.0 + row as f32 * ROW_HEIGHT, bottom - top);
            if row_top < scroll.amount {
                scroll.amount = row_top;
            } else if row_top + ROW_HEIGHT > scroll.amount + view {
                scroll.amount = row_top + ROW_HEIGHT - view;
            }
            scroll.clamp(top, bottom, content);
        }
        true
    }
    pub fn wheel(&mut self, delta: f32, cursor: (f32, f32), size: (f32, f32)) {
        if let Self::List {
            servers,
            lan,
            scroll,
            ..
        } = self
        {
            let (top, bottom, _) = list_area(size.0.ceil(), size.1.ceil());
            if cursor.1 >= top && cursor.1 < bottom {
                let content = content_height(servers.len(), lan.games().len());
                scroll.wheel(delta, ROW_HEIGHT / 2.0, top, bottom, content);
            }
        }
    }
    /// The pointer moved: a held scrollbar follows it, and a held server
    /// moves to the saved server's row under the pointer, the others closing
    /// up behind it; it stays selected.
    pub fn drag(&mut self, y: f32, size: (f32, f32)) {
        if let Self::List {
            servers,
            selected,
            lan,
            scroll,
            held,
            ..
        } = self
        {
            let (w, h) = (size.0.ceil(), size.1.ceil());
            let (top, bottom, left) = list_area(w, h);
            let games = lan.games().len();
            scroll.drag(y, top, bottom, content_height(servers.len(), games));
            if let Some(held) = held
                && let Some(Row::Server(to)) =
                    row_at(servers.len(), games, (left + 1.0, y), (w, h), scroll.amount)
                && to != held.row
            {
                let server = servers.remove(held.row);
                servers.insert(to, server);
                held.row = to;
                held.moved = true;
                *selected = Some(to);
            }
        }
    }
    /// The button was released: a server that was dragged somewhere else is
    /// saved there.
    pub fn release(&mut self, saves: &Path) {
        if let Self::List {
            servers,
            selected,
            scroll,
            held,
            save_error,
            ..
        } = self
        {
            scroll.release();
            if let Some(held) = held.take().filter(|h| h.moved) {
                if !save_servers(&servers_file(saves), servers) {
                    *servers = held.previous_servers;
                    *selected = held.previous_selected;
                    *save_error = true;
                } else {
                    *save_error = false;
                }
            }
        }
    }
    /// The focused box, in GUI pixels: name at 66, address at 106
    /// (`ManageServerScreen`), direct address at 116, friend fields at 64 and 105.
    pub fn focused_box(&self, (w, _h): (f32, f32)) -> Option<[f32; 4]> {
        let y = match self {
            Self::Edit { focus: 0, .. } => 66.0,
            Self::Edit { focus: 1, .. } => 106.0,
            Self::Edit { .. } => return None,
            Self::Direct { .. } => 116.0,
            Self::Friend { focus: 0, .. } => 64.0,
            Self::Friend { focus: 1, .. } => 105.0,
            Self::Friend { .. } => return None,
            Self::Page(form) => return form.focused_box(),
            _ => return None,
        };
        Some([(w / 2.0).floor() - 100.0, y, 200.0, 20.0])
    }
    fn focused_field(&mut self) -> Option<&mut String> {
        match self {
            Self::Edit {
                name,
                address,
                focus,
                ..
            } => match *focus {
                0 => Some(name),
                1 => Some(address),
                // A button has the focus.
                _ => None,
            },
            Self::Direct { address } => Some(address),
            Self::Friend {
                code, relay, focus, ..
            } => match *focus {
                0 => Some(code),
                1 => Some(relay),
                _ => None,
            },
            _ => None,
        }
    }
    /// Whether a press off the buttons may land on one of its text fields.
    pub fn has_fields(&self) -> bool {
        matches!(
            self,
            Self::Edit { .. } | Self::Friend { .. } | Self::Page(_)
        )
    }
    /// Join a friend, with the relay the player set before.
    pub fn friend(from_title: bool) -> Self {
        Self::Friend {
            from_title,
            code: String::new(),
            relay: crate::net::friends_relay_setting().unwrap_or_default(),
            focus: 0,
        }
    }
    /// Auto-reconnect's attempt, once its countdown is over.
    pub fn due_retry(&mut self) -> Option<horizon_hooks::Reconnect> {
        let Self::Disconnected { retry, .. } = self else {
            return None;
        };
        if !retry.as_ref()?.due(std::time::Instant::now()) {
            return None;
        }
        retry.take()
    }
    /// `ServerSelectionList.updateNetworkServers`' narration: for each LAN
    /// world found since the last call whose row is in the list's view,
    /// `multiplayer.lan.server_found` with its `getServerNarration`.
    pub fn lan_found_narrations(&self, (w, h): (f32, f32)) -> Vec<Text> {
        let Self::List {
            servers,
            lan,
            scroll,
            ..
        } = self
        else {
            return Vec::new();
        };
        let found = lan.take_found();
        if found.is_empty() {
            return Vec::new();
        }
        let (top, bottom, _) = list_area(w.ceil(), h.ceil());
        let mut scroll = *scroll;
        scroll.clamp(
            top,
            bottom,
            content_height(servers.len(), lan.games().len()),
        );
        found
            .into_iter()
            .filter(|(k, _)| {
                // getRowTop / getRowBottom of the entry after the servers and
                // the LAN header.
                let row = (servers.len() + 1 + k) as f32;
                let row_top = top + 2.0 - scroll.amount.trunc() + row * ROW_HEIGHT;
                row_top + ROW_HEIGHT >= top && row_top <= bottom
            })
            .map(|(_, game)| {
                Text::translate("multiplayer.lan.server_found", &[lan_narration(&game.motd)])
            })
            .collect()
    }
    /// The focused text field, its id and maximum length (copy and paste).
    pub fn focused_text(&mut self) -> Option<(crate::clipboard::FieldId, &mut String, usize)> {
        if let Self::Page(form) = self {
            return form.focused_text();
        }
        let id = match self {
            Self::Edit { focus: 0, .. } => SERVER_NAME,
            Self::Edit { .. } => SERVER_ADDRESS,
            Self::Direct { .. } => SERVER_DIRECT,
            Self::Friend { focus: 0, .. } => FRIEND_CODE,
            Self::Friend { .. } => FRIEND_RELAY,
            _ => return None,
        };
        let max = self.max_length();
        self.focused_field().map(|f| (id, f, max))
    }
    /// Invite codes with IPv6 and a relay run past a server address's 128.
    fn max_length(&self) -> usize {
        if matches!(self, Self::Friend { .. }) {
            256
        } else {
            128
        }
    }
    /// Tab (`reverse`: Shift+Tab) through the focus order of `ManageServerScreen`
    /// and the friend screen: the text fields, then the enabled `buttons`, then
    /// round to the first field. `button` is the focused button, if any; a field
    /// has the focus (`focus` below 2) only while no button does.
    pub fn tab_dir(&mut self, reverse: bool, buttons: &[u8], button: &mut Option<u8>) {
        if let Self::Page(form) = self {
            return form.tab_dir(reverse, buttons, button);
        }
        let (Self::Edit { focus, .. } | Self::Friend { focus, .. }) = self else {
            return;
        };
        let stops = 2 + buttons.len();
        let at = match *button {
            Some(id) => buttons.iter().position(|&b| b == id).map(|i| 2 + i),
            None => Some(usize::from(*focus).min(1)),
        }
        .unwrap_or(0);
        let next = if reverse {
            (at + stops - 1) % stops
        } else {
            (at + 1) % stops
        };
        if next < 2 {
            *focus = next as u8;
            *button = None;
        } else {
            *focus = 2;
            *button = Some(buttons[next - 2]);
        }
    }
    /// Escape: out of the list (`Back`), or back to it (`Open`).
    pub fn escape(&self, saves: &Path) -> Outcome {
        match self {
            Self::List { .. }
            | Self::Page(_)
            | Self::Friend {
                from_title: true, ..
            } => Outcome::Back,
            // Where its button leads.
            Self::Disconnected { back, .. } => back.outcome(saves),
            // ConfirmScreen.keyPressed: Escape answers no.
            Self::ConfirmDelete { list, .. } => Outcome::Open(list.clone()),
            Self::ConfirmLink { parent, .. } => Outcome::Open(parent.clone()),
            _ => Outcome::Open(Box::new(Self::list(saves))),
        }
    }
}

/// `JoinMultiplayerScreen.directJoinCallback`: an address no entry has, shown
/// or hidden (`ServerList.get`), gets a hidden one named
/// `selectServer.defaultName`, which keeps the server's resource pack and Code
/// of Conduct answers. A friend's invite gets none.
pub fn remember_direct_join(saves: &Path, address: &str) {
    if address.starts_with(crate::net::FRIEND) {
        return;
    }
    let file = servers_file(saves);
    update_servers(&file, |list| {
        if list
            .shown
            .iter()
            .chain(&list.hidden)
            .any(|s| s.ip == address)
        {
            return Ok(());
        }
        let name = crate::lang::get_or("selectServer.defaultName", "Minecraft Server");
        list.add_hidden(ServerEntry::new(&name, address))
    });
}

/// Direct Connection's address; a full invite code pasted there joins the
/// friend (a short relay code could be a host name, so it needs Join a Friend).
pub(crate) fn direct_address(address: &str) -> String {
    let code: String = address.chars().filter(|c| !c.is_whitespace()).collect();
    if crate::net::is_invite(&code, true) {
        format!("{}{code}", crate::net::FRIEND)
    } else {
        address.trim().to_owned()
    }
}
/// Y positions on the disconnect screen.
struct DisconnectedLayout {
    title: f32,
    message: f32,
    retry: f32,
    buttons: f32,
}
/// `DisconnectedScreen.init`: a vertical layout centred on the screen. The
/// title and message cells pad 10 on each side, the buttons 2; the message
/// is `lines` rows of 9, so the buttons always sit below it.
/// `DisconnectedScreen.init`'s buttons above Back: Report to Server when the server sent a
/// `bug_report` link, Open Report Directory when a report was written; id, key and fallback.
fn disconnected_extra_buttons(
    report: &Option<PathBuf>,
    bug_report: &Option<String>,
) -> Vec<(u8, &'static str, &'static str)> {
    let mut extra = Vec::new();
    if bug_report.is_some() {
        extra.push((REPORT_TO_SERVER, "gui.report_to_server", "Report to Server"));
    }
    if report.is_some() {
        extra.push((
            OPEN_REPORT_DIR,
            "gui.open_report_dir",
            "Open Report Directory",
        ));
    }
    extra
}

/// `extra`: how many buttons sit above Back ([`disconnected_extra_buttons`]).
fn disconnected_layout(h: f32, lines: usize, retry: bool, extra: usize) -> DisconnectedLayout {
    let message_h = lines as f32 * 9.0 + 20.0;
    let retry_h = if retry { 13.0 } else { 0.0 };
    let buttons = 24.0 * (1 + usize::from(retry) + extra) as f32;
    let top = half(h - (29.0 + message_h + retry_h + buttons));
    DisconnectedLayout {
        title: top + 10.0,
        message: top + 39.0,
        retry: top + 29.0 + message_h + 2.0,
        buttons: top + 29.0 + message_h + retry_h + 2.0,
    }
}

/// `Component.getString` of a disconnect reason, in the language active now.
///
/// A `Text` caches the spans of the language it was built under, so resolving it once — when the
/// server turned the player away — and drawing those spans later would keep reading in that
/// language. The screen keeps the component itself (`Screen::Disconnected::reason`), so it is
/// decoded again here, at the moment it draws and narrates, as `DisconnectedScreen` renders its
/// own component every frame.
pub fn reason_plain(reason: &Text) -> String {
    reason_text(reason).plain()
}

/// [`reason_plain`] with the component's styles.
fn reason_text(reason: &Text) -> Text {
    match reason.source_component() {
        // The resolver `Text::from(Value)` uses: a selector reads as its own text.
        Some(source) => crate::component::to_text(source, &mut |s| Text::literal(s)),
        // Span-only text keeps no component to resolve again: nothing in it to translate.
        None => reason.clone(),
    }
}

/// Greedy word wrap to a pixel width.
pub fn wrap(text: &str, width: f32, atlas: &HudAtlas) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if HudBatch::text_width(atlas, &candidate) > width && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                line = word.to_owned();
            } else {
                line = candidate;
            }
        }
        // `Font.wordWrap` also breaks a word that does not fit by itself: Chinese has no
        // spaces, so its text only wraps between characters.
        if HudBatch::text_width(atlas, &line) > width {
            let mut rest = std::mem::take(&mut line);
            while !rest.is_empty() {
                let mut cut = 0;
                let mut chunk = String::new();
                for (at, ch) in rest.char_indices() {
                    chunk.push(ch);
                    if HudBatch::text_width(atlas, &chunk) > width && at > 0 {
                        chunk.pop();
                        break;
                    }
                    cut = at + ch.len_utf8();
                }
                if cut == 0 {
                    // One character wider than the line: it goes out alone.
                    cut = rest.chars().next().map_or(rest.len(), char::len_utf8);
                }
                lines.push(rest[..cut].to_owned());
                rest = rest[cut..].to_owned();
            }
        } else {
            lines.push(line);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disconnected(reason: Text, back: DisconnectBack) -> Screen {
        Screen::Disconnected {
            title: DisconnectTitle::Lost,
            reason,
            retry: None,
            lines: std::cell::Cell::new(1),
            back,
            report: None,
            bug_report: None,
        }
    }

    fn lost(back: DisconnectBack) -> Screen {
        disconnected(Text::literal("Disconnected"), back)
    }

    /// `Screen::click` as the title applies it: an `Open` replaces the screen.
    fn click(
        screen: &mut Screen,
        id: Option<u8>,
        x: f32,
        y: f32,
        size: (f32, f32),
        saves: &Path,
    ) -> Outcome {
        match screen.click(id, x, y, size, saves) {
            Outcome::Open(next) => {
                *screen = *next;
                Outcome::None
            }
            outcome => outcome,
        }
    }

    fn server_file_bytes(rows: &[(&str, &str)], broken_row: bool) -> Vec<u8> {
        let mut entries: Vec<_> = rows
            .iter()
            .map(|(name, ip)| {
                horizon_core::nbt::Tag::compound([
                    ("name", horizon_core::nbt::Tag::String((*name).into())),
                    ("ip", horizon_core::nbt::Tag::String((*ip).into())),
                ])
            })
            .collect();
        if broken_row {
            entries.push(horizon_core::nbt::Tag::compound([(
                "name",
                horizon_core::nbt::Tag::String("Unreadable".into()),
            )]));
        }
        horizon_core::nbt::write_named(
            &horizon_core::nbt::NamedTag {
                name: "".into(),
                tag: horizon_core::nbt::Tag::compound([(
                    "servers",
                    horizon_core::nbt::Tag::List(entries),
                )]),
            },
            horizon_core::nbt::Limits::default(),
        )
        .unwrap()
    }

    fn server_list_with_save_error() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("player/saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        std::fs::write(
            &file,
            server_file_bytes(&[("a", "a.example"), ("b", "b.example")], true),
        )
        .unwrap();
        (dir, saves, file)
    }

    #[test]
    fn servers_dat_is_beside_saves_or_in_the_player_dir() {
        let saves = Path::new("/games/shared/saves");
        assert_eq!(
            servers_file_of(None, saves),
            Path::new("/games/shared/servers.dat")
        );
        assert_eq!(
            servers_file_of(Some(Path::new("/games/players/alex")), saves),
            Path::new("/games/players/alex/servers.dat")
        );
    }

    #[test]
    fn incompatible_server_narration_matches_vanilla_order() {
        struct Vanilla;
        impl crate::lang::ResourceSource for Vanilla {
            fn read(&self, path: &str) -> Option<Vec<u8>> {
                (path == "assets/minecraft/lang/en_us.json").then(|| {
                    br#"{
                        "narrator.select": "Select %s",
                        "multiplayer.status.incompatible": "Incompatible version",
                        "multiplayer.status.version.narration": "Version %s",
                        "multiplayer.status.motd.narration": "MOTD %s"
                    }"#
                    .to_vec()
                })
            }
            fn namespaces(&self) -> Vec<String> {
                vec!["minecraft".into()]
            }
        }

        crate::lang::scoped(crate::lang::Language::load(&[&Vanilla], "en_us"), || {
            let entry = ServerEntry::new("Vanilla Legacy", "127.0.0.1:25565");
            let ping = Ping::Incompatible {
                motd: Text::literal("A Server"),
                players: None,
                player_list: Vec::new(),
                version: Text::literal("1.12.2"),
            };
            let narration = Screen::server_narration(&entry, Some(&ping));
            assert!(narration.contains("Vanilla Legacy"));
            assert!(narration.contains("1.12.2"));
            assert!(narration.contains("A Server"));
            assert!(narration.contains("Incompatible version"));
            // Vanilla: name -> incompatible -> version -> motd
            let select = crate::screen_narrator::translate("narrator.select", &["Vanilla Legacy"]);
            let incomp = crate::screen_narrator::translate("multiplayer.status.incompatible", &[]);
            let version = crate::screen_narrator::translate(
                "multiplayer.status.version.narration",
                &["1.12.2"],
            );
            let motd = crate::screen_narrator::translate(
                "multiplayer.status.motd.narration",
                &["A Server"],
            );
            assert_eq!(
                narration,
                crate::widgets::join_for_narration(&[&select, &incomp, &version, &motd])
            );
        });
    }

    #[test]
    fn only_discovered_entries_get_lan_authentication() {
        let address = "127.0.0.1:25565";
        let mut screen = Screen::List {
            servers: vec![ServerEntry::new("Saved", address)],
            selected: Some(0),
            save_error: false,
            pings: Arc::default(),
            icons: Arc::default(),
            lan: Scanner::for_tests(vec![crate::lan::discovery::LanGame {
                motd: "LAN".into(),
                address: address.into(),
                join: address.parse().ok(),
            }]),
            scroll: Default::default(),
            held: None,
        };
        for (index, expected_lan, expected_name) in [(0, false, Some("Saved")), (1, true, None)] {
            if let Screen::List { selected, .. } = &mut screen {
                *selected = Some(index);
            }
            let Outcome::Connect {
                address: actual,
                lan,
                server_name,
            } = click(
                &mut screen,
                Some(40),
                0.0,
                0.0,
                (640.0, 480.0),
                Path::new(""),
            )
            else {
                panic!("join did not connect")
            };
            assert_eq!(actual, address);
            assert_eq!(lan, expected_lan);
            assert_eq!(server_name.as_deref(), expected_name);
        }
        let direct = Screen::Direct {
            address: address.into(),
        };
        assert!(matches!(
            direct.confirm(),
            Outcome::Connect { lan: false, .. }
        ));
    }

    #[test]
    fn done_and_join_server_follow_server_address_is_valid_address() {
        let enabled = |screen: &Screen, id: u8| {
            screen
                .buttons(427.0, 240.0)
                .iter()
                .find(|b| b.5 == id)
                .map(|b| b.4)
        };
        for (address, valid) in [
            ("play.example.org:25570", true),
            ("play..example.org", false),
        ] {
            let edit = Screen::Edit {
                index: None,
                name: "Server".into(),
                address: address.into(),
                focus: 1,
                packs: None,
                save_error: false,
            };
            assert_eq!(enabled(&edit, 50), Some(valid), "Done: {address}");
            let direct = Screen::Direct {
                address: address.into(),
            };
            assert_eq!(enabled(&direct, 52), Some(valid), "Join Server: {address}");
            assert_eq!(
                matches!(direct.confirm(), Outcome::Connect { .. }),
                valid,
                "confirm: {address}"
            );
        }
    }

    #[test]
    fn direct_connection_keeps_host_names() {
        for host in ["localhost", "example.org:25566", "abcdefgh", "[::1]:25568"] {
            assert_eq!(direct_address(&format!(" {host} ")), host);
        }
    }

    #[test]
    fn ping_tooltip_follows_only_visible_status_bars_and_current_ping() {
        let servers: Vec<_> = (0..6)
            .map(|i| ServerEntry::new("Test", &format!("server{i}")))
            .collect();
        let mut pings = HashMap::new();
        let size = (427.0, 240.0);
        let hover = |pings: &HashMap<String, Ping>, scroll, cursor| {
            ping_tooltip(&servers, pings, size, scroll, cursor).map(|t| t.plain())
        };
        // The first bar is at (349, 37), with a 10 by 8 hit area.
        assert_eq!(
            hover(&pings, 0.0, (349.0, 37.0)).as_deref(),
            Some("Pinging...")
        );
        pings.insert(
            "server0".into(),
            Ping::Ok {
                motd: Text::empty(),
                players: None,
                player_list: Vec::new(),
                ms: 42,
                version: String::new(),
            },
        );
        assert_eq!(hover(&pings, 0.0, (358.9, 44.9)).as_deref(), Some("42 ms"));
        pings.insert("server1".into(), Ping::Pinging);
        for cursor in [
            (348.9, 37.0),
            (359.0, 37.0),
            (349.0, 36.9),
            (349.0, 45.0),
            (100.0, 40.0),
            (349.0, 32.0),
            (349.0, 181.0),
        ] {
            assert!(hover(&pings, 0.0, cursor).is_none(), "{cursor:?}");
        }
        // Scrolling moves the next row's bars into the same location.
        assert_eq!(
            hover(&pings, 36.0, (349.0, 37.0)).as_deref(),
            Some("Pinging...")
        );
        assert_eq!(hover(&pings, 5.0, (349.0, 34.0)).as_deref(), Some("42 ms"));
        assert!(hover(&pings, 36.0, (349.0, 33.0)).is_none());
        assert!(hover(&pings, 0.0, (349.0, 179.0)).is_none());
        assert!(hover(&pings, 216.0, (349.0, 37.0)).is_none()); // LAN header
        pings.insert(
            "server0".into(),
            Ping::Failed("private connection error".into()),
        );
        assert_eq!(
            hover(&pings, 0.0, (349.0, 37.0)).as_deref(),
            Some("(no connection)")
        );
    }

    #[test]
    fn screens_lay_out_on_whole_gui_pixels_at_any_window_size() {
        // A 1000-pixel-high window at GUI scale 3 is 334 GUI pixels high and
        // a 1281-wide one 427 wide: vanilla's `height / 4` is 83 and
        // `width / 2` 213, never 83.5 and 213.5.
        let direct = Screen::Direct {
            address: "localhost".into(),
        };
        let at = |screen: &Screen, w, h| -> Vec<(f32, f32)> {
            screen.buttons(w, h).iter().map(|b| (b.0, b.1)).collect()
        };
        assert_eq!(at(&direct, 427.0, 334.0), [(113.0, 191.0), (113.0, 215.0)]);
        assert_eq!(at(&direct, 320.0, 240.0), [(60.0, 168.0), (60.0, 192.0)]);
        let friend = Screen::Friend {
            from_title: false,
            code: String::new(),
            relay: String::new(),
            focus: 0,
        };
        assert_eq!(at(&friend, 427.0, 253.0), [(113.0, 177.0), (113.0, 201.0)]);
        let lost = disconnected(Text::empty(), DisconnectBack::ServerList);
        assert_eq!(at(&lost, 427.0, 253.0), [(113.0, 145.0)]);
        // Taller messages push the button down instead of under the text.
        let l1 = disconnected_layout(253.0, 1, false, 0);
        let l6 = disconnected_layout(253.0, 6, false, 0);
        assert!(l6.buttons >= l6.message + 6.0 * 9.0);
        assert!(l1.buttons >= l1.message + 9.0);
        // centeredText: `width / 2 - font.width(text) / 2`.
        assert_eq!(centered_x(427.0, 85.0), 171.0);
        assert_eq!(centered_x(320.0, 84.0), 118.0);
    }

    #[test]
    fn player_list_styles_sample_names_and_counts_the_rest() {
        let players = serde_json::json!({
            "online": 5,
            "sample": [
                {"name": "\u{a7}b\u{a7}lBIT\u{a7}rMADE"},
                {"name": ""},
                {"name": "\u{a7}8\u{2022}\u{a7}r \u{a7}bLobby"},
            ]
        });
        let lines = player_list(&players, 5);
        assert_eq!(lines.len(), 4);
        let plain: Vec<String> = lines.iter().take(3).map(Text::plain).collect();
        assert_eq!(plain, ["BITMADE", "", "\u{2022} Lobby"]);
        assert_eq!(player_list(&players, 3).len(), 3);
        assert!(player_list(&serde_json::json!({"online": 2}), 2).is_empty());
        assert!(player_list(&serde_json::json!({"online": 2, "sample": []}), 2).is_empty());
    }

    #[test]
    fn player_list_tooltip_covers_only_the_player_count() {
        let servers = vec![ServerEntry::new("Test", "server0")];
        let size = (427.0, 240.0);
        let mut pings = HashMap::new();
        let hover = |pings: &HashMap<String, Ping>, cursor| {
            player_list_tooltip(&servers, pings, size, 0.0, cursor, |_| 20.0)
                .map(|l| l.iter().map(Text::plain).collect::<Vec<_>>())
        };
        assert!(hover(&pings, (324.0, 37.0)).is_none());
        let ok = |player_list| Ping::Ok {
            motd: Text::empty(),
            players: Some((0, 500)),
            player_list,
            ms: 1,
            version: String::new(),
        };
        pings.insert("server0".into(), ok(vec![Text::literal("Lobby")]));
        // The 20-wide count ends 5 pixels left of the bars at (349, 37).
        for cursor in [(324.0, 37.0), (343.9, 44.9)] {
            assert_eq!(hover(&pings, cursor), Some(vec!["Lobby".to_owned()]));
        }
        for cursor in [
            (323.9, 37.0),
            (344.0, 37.0),
            (324.0, 36.9),
            (324.0, 45.0),
            (349.0, 37.0),
        ] {
            assert!(hover(&pings, cursor).is_none(), "{cursor:?}");
        }
        pings.insert("server0".into(), ok(Vec::new()));
        assert!(hover(&pings, (324.0, 37.0)).is_none());
    }

    #[test]
    fn the_lan_header_follows_the_saved_servers() {
        let all: Vec<Row> = rows(2, 1).collect();
        assert_eq!(
            all,
            [Row::Server(0), Row::Server(1), Row::LanHeader, Row::Lan(0)]
        );
        // No saved servers: the list is the scanning header alone.
        assert_eq!(rows(0, 0).collect::<Vec<_>>(), [Row::LanHeader]);
        assert_eq!(content_height(0, 0), 40.0);
    }

    #[test]
    fn rows_sit_two_pixels_under_the_header_and_scroll_with_the_list() {
        // 427x240 GUI: the list spans 33..180, rows 305 wide from x 61.
        let size = (427.0, 240.0);
        assert_eq!(list_area(size.0, size.1), (33.0, 180.0, 61.0));
        assert_eq!(row_at(3, 0, (100.0, 35.0), size, 0.0), Some(Row::Server(0)));
        assert_eq!(row_at(3, 0, (100.0, 70.9), size, 0.0), Some(Row::Server(0)));
        assert_eq!(row_at(3, 0, (100.0, 71.0), size, 0.0), Some(Row::Server(1)));
        assert_eq!(
            row_at(3, 0, (100.0, 35.0), size, 36.0),
            Some(Row::Server(1))
        );
        assert_eq!(
            row_at(3, 0, (100.0, 143.0), size, 0.0),
            Some(Row::LanHeader)
        );
        assert_eq!(row_at(3, 0, (60.0, 40.0), size, 0.0), None);
        assert_eq!(row_at(3, 0, (100.0, 32.0), size, 0.0), None);
    }

    #[test]
    fn saved_row_hover_uses_the_visible_part_of_the_drawn_rect() {
        let server = ServerEntry::new("Example", "127.0.0.1");
        // At high GUI scale the window can be narrower than the row. A scrolled
        // row can touch either list edge or lie entirely behind the header.
        let viewport = (33.0, 180.0, 270.0);
        let top = [-17.0, 25.0, ROW_WIDTH, ROW_HEIGHT];
        let clip = |rect, mouse| SavedServerRow::visible(&server, rect, viewport, mouse);
        let row = clip(top, (0.0, 33.0)).unwrap();
        assert_eq!(row.rect, top);
        assert_eq!(row.visible_rect, [0.0, 33.0, 270.0, 28.0]);
        assert_eq!(row.mouse, Some([0.0, 33.0]));
        assert!(clip(top, (1.0, 32.9)).unwrap().mouse.is_none());
        assert!(clip(top, (270.0, 33.0)).unwrap().mouse.is_none());
        assert!(clip([-17.0, -3.0, ROW_WIDTH, ROW_HEIGHT], (1.0, 33.0)).is_none());
        let bottom = [-17.0, 169.0, ROW_WIDTH, ROW_HEIGHT];
        assert_eq!(
            clip(bottom, (1.0, 179.9)).unwrap().visible_rect,
            [0.0, 169.0, 270.0, 11.0]
        );
        assert!(clip(bottom, (1.0, 180.0)).unwrap().mouse.is_none());
    }

    #[test]
    fn title_screen_pings_servers_before_the_list_opens() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("player/saves");
        std::fs::create_dir_all(&saves).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        std::fs::write(
            servers_file(&saves),
            server_file_bytes(&[("Server", &address)], false),
        )
        .unwrap();
        let mut title = crate::title::Title::new(saves, dir.path(), "");
        title.skip_multiplayer_warning = true;

        title.poll_backup();
        // Hang up on the status ping and its legacy fallback. Later pings connect but
        // get no answer, so only the title's own ping can settle the row below.
        let (sent, accepted) = std::sync::mpsc::channel();
        let server = listener.try_clone().unwrap();
        std::thread::spawn(move || {
            for _ in 0..2 {
                drop(server.accept().unwrap());
                sent.send(()).unwrap();
            }
        });
        for _ in 0..2 {
            accepted.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        let known = title.known_pings.clone().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while matches!(known.lock().unwrap()[&address], Ping::Pinging) {
            assert!(
                std::time::Instant::now() < deadline,
                "the ping never settled"
            );
            std::thread::yield_now();
        }

        title.open_server_list();
        let crate::title::Mode::Multiplayer(Screen::List { pings, .. }) = &title.mode else {
            panic!("expected the server list");
        };
        assert!(matches!(pings.lock().unwrap()[&address], Ping::Failed(_)));
        // Refresh asks again from the start.
        title.refresh_servers();
        let crate::title::Mode::Multiplayer(Screen::List { pings, .. }) = &title.mode else {
            panic!("expected the server list");
        };
        assert!(matches!(pings.lock().unwrap()[&address], Ping::Pinging));
        assert!(Arc::ptr_eq(title.known_pings.as_ref().unwrap(), pings));
    }

    #[test]
    fn an_online_session_pings_only_once_its_account_allows_multiplayer() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("player/saves");
        std::fs::create_dir_all(&saves).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        std::fs::write(
            servers_file(&saves),
            server_file_bytes(&[("Server", &address)], false),
        )
        .unwrap();
        let mut title = crate::title::Title::new(saves, dir.path(), "");
        let mut status = crate::ban_notice::AccountStatus::default();
        status.properties.servers_allowed = false;

        title.prefetch_server_pings(true, None);
        title.prefetch_server_pings(true, Some(status.clone()));
        assert!(title.known_pings.is_none());
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());

        listener.set_nonblocking(false).unwrap();
        status.properties.servers_allowed = true;
        title.prefetch_server_pings(true, Some(status.clone()));
        let started = title.known_pings.clone().unwrap();
        listener.accept().unwrap();
        title.prefetch_server_pings(true, Some(status));
        assert!(Arc::ptr_eq(title.known_pings.as_ref().unwrap(), &started));
    }

    #[test]
    fn server_list_keeps_readable_rows_when_one_row_is_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("player/saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let original = server_file_bytes(&[("Readable", "readable.example")], true);
        std::fs::write(&file, &original).unwrap();

        let screen = Screen::list(&saves);
        assert!(matches!(
            &screen,
            Screen::List {
                save_error: true,
                servers,
                ..
            } if servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>() == ["Readable"]
        ));
        assert_eq!(std::fs::read(file).unwrap(), original);
    }

    #[test]
    fn server_list_clears_save_error_after_successful_move_drag_shift_and_delete() {
        let (_dir, saves, file) = server_list_with_save_error();
        let mut screen = Screen::list(&saves);
        std::fs::write(
            &file,
            server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
        )
        .unwrap();
        if let Screen::List { selected, .. } = &mut screen {
            *selected = Some(0);
        }
        assert!(screen.move_selected(true, &saves));
        assert!(matches!(
            &screen,
            Screen::List {
                save_error: false,
                ..
            }
        ));

        let (_dir, saves, file) = server_list_with_save_error();
        let mut screen = Screen::list(&saves);
        std::fs::write(
            &file,
            server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
        )
        .unwrap();
        if let Screen::List { selected, .. } = &mut screen {
            *selected = Some(0);
        }
        assert!(screen.arrow(false, true, (427.0, 240.0), &saves));
        assert!(matches!(
            &screen,
            Screen::List {
                save_error: false,
                ..
            }
        ));

        let (_dir, saves, file) = server_list_with_save_error();
        let mut screen = Screen::list(&saves);
        std::fs::write(
            &file,
            server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
        )
        .unwrap();
        screen.click(None, 130.0, 47.0, (427.0, 240.0), &saves);
        screen.drag(83.0, (427.0, 240.0));
        screen.release(&saves);
        assert!(matches!(
            &screen,
            Screen::List {
                save_error: false,
                ..
            }
        ));

        let (_dir, saves, file) = server_list_with_save_error();
        let mut screen = Screen::list(&saves);
        std::fs::write(
            &file,
            server_file_bytes(&[("a", "a.example"), ("b", "b.example")], false),
        )
        .unwrap();
        if let Screen::List { selected, .. } = &mut screen {
            *selected = Some(1);
        }
        click(&mut screen, Some(44), 0.0, 0.0, (427.0, 240.0), &saves);
        click(&mut screen, Some(58), 0.0, 0.0, (427.0, 240.0), &saves);
        assert!(matches!(
            &screen,
            Screen::List {
                save_error: false,
                ..
            }
        ));
    }

    #[test]
    fn loading_dots_step_every_300_ms() {
        let frames: Vec<&str> = [0, 299, 300, 600, 900, 1200].map(loading_dots).to_vec();
        assert_eq!(
            frames,
            ["O o o", "O o o", "o O o", "o o O", "o O o", "O o o"]
        );
    }

    #[test]
    fn player_count_is_dark_gray_with_gray_numbers() {
        assert_eq!(
            Ping::player_count(Some((3, 20))).component(),
            serde_json::json!({
                "translate": "multiplayer.status.player_count",
                "with": [{"text": "3", "color": "gray"}, {"text": "20", "color": "gray"}],
                "color": "dark_gray",
            })
        );
        assert_eq!(
            Ping::player_count(None).component(),
            serde_json::json!({"translate": "multiplayer.status.unknown", "color": "dark_gray"})
        );
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&vec![200; (width * height * 4) as usize])
            .unwrap();
        writer.finish().unwrap();
        out
    }

    /// `ServerList.saveSingleServer`: only the joined row's entry (first by
    /// name and address, else a hidden one by address) takes the joined
    /// server's icon; a packet icon validation refuses (which `Optional.map`
    /// turns into no icon at all) and a packet with no icon both leave the
    /// stored one.
    #[test]
    fn a_joined_servers_icon_replaces_only_its_entrys_icon() {
        let dir =
            std::env::temp_dir().join(format!("horizon-mp-server-data-{}", std::process::id()));
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let shown = vec![
            ServerEntry {
                icon: Some("first".into()),
                ..ServerEntry::new("First", "example.org")
            },
            ServerEntry {
                icon: Some("second".into()),
                ..ServerEntry::new("Second", "example.org")
            },
        ];
        let hidden = vec![ServerEntry {
            icon: Some("hidden".into()),
            ..ServerEntry::new("Minecraft Server", "direct.example")
        }];
        servers::save_all(&file, &shown, &hidden).unwrap();
        let icon = png(64, 64);
        save_server_icon(&saves, "example.org", Some("Second"), Some(&icon));
        let (shown, hidden) = servers::load_all(&file);
        let encoded = crate::lan::base64(&icon);
        assert_eq!(shown[0].icon.as_deref(), Some("first"));
        assert_eq!(shown[1].icon.as_deref(), Some(encoded.as_str()));
        assert_eq!(hidden[0].icon.as_deref(), Some("hidden"));

        // No icon in the packet: nothing changes. An icon validation
        // refuses: `validateIcon` returns null and `Optional.map` yields no
        // icon, so the stored one stays too.
        save_server_icon(&saves, "example.org", Some("Second"), None);
        let (shown, _) = servers::load_all(&file);
        assert_eq!(shown[1].icon.as_deref(), Some(encoded.as_str()));
        save_server_icon(&saves, "example.org", Some("Second"), Some(b"not a png"));
        let (shown, _) = servers::load_all(&file);
        assert_eq!(shown[1].icon.as_deref(), Some(encoded.as_str()));

        // A named lookup matches the hidden entry by name and address
        // too: a hidden entry with only the address matching is not the
        // joined row, so its icon stays.
        save_server_icon(
            &saves,
            "direct.example",
            Some("Not Minecraft Server"),
            Some(&icon),
        );
        let (_, hidden) = servers::load_all(&file);
        assert_eq!(hidden[0].icon.as_deref(), Some("hidden"));

        // A direct join (no row name) reaches the hidden entry by address.
        save_server_icon(&saves, "direct.example", None, Some(&icon));
        let (_, hidden) = servers::load_all(&file);
        assert_eq!(hidden[0].icon.as_deref(), Some(encoded.as_str()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `ServerData.validateIcon`: a PNG up to 1024x1024 is kept for
    /// servers.dat, though only a 64x64 one is drawn.
    #[test]
    #[ignore = "daily"]
    fn an_icon_up_to_1024_square_is_kept() {
        assert!(decode_icon(&png(64, 64)).is_some());
        assert!(decode_icon(&png(128, 128)).is_some());
        assert!(decode_icon(&png(1024, 1024)).is_some());
        assert!(decode_icon(&png(1025, 1025)).is_none());
        assert!(decode_icon(b"not a png").is_none());
    }
    #[test]
    fn favicons_are_64_pixel_pngs_behind_the_data_url() {
        let icon = png(64, 64);
        let encoded = crate::lan::base64(&icon);
        let (a, b) = encoded.split_at(10);
        let json = serde_json::json!({ "favicon": format!("data:image/png;base64,{a}\n{b}") });
        let bytes = favicon_bytes(&json).unwrap();
        assert_eq!(bytes, icon);
        assert_eq!(
            decode_icon(&bytes).and_then(icon_pixels).unwrap().len(),
            64 * 64 * 4
        );
        assert!(decode_icon(&png(1025, 1)).is_none());
        assert!(decode_icon(&png(1, 1025)).is_none());
        // A matching IHDR alone does not make a truncated icon fit for servers.dat.
        assert!(decode_icon(&bytes[..24]).is_none());
        // FaviconTexture refuses other sizes; other formats are not icons.
        assert!(icon_pixels(decode_icon(&png(32, 32)).unwrap()).is_none());
        assert!(favicon_bytes(&serde_json::json!({ "favicon": encoded })).is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn arrow_keys_select_servers_and_shift_moves_them() {
        let dir = std::env::temp_dir().join(format!("horizon-mp-keys-{}", std::process::id()));
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let list: Vec<ServerEntry> = ["a", "b", "c"]
            .iter()
            .map(|n| ServerEntry::new(n, "127.0.0.1:2"))
            .collect();
        servers::save(&file, &list).unwrap();
        let mut screen = Screen::list(&saves);
        let size = (427.0, 240.0);
        let state = |screen: &Screen| match screen {
            Screen::List {
                servers, selected, ..
            } => (
                servers.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                *selected,
            ),
            _ => unreachable!(),
        };
        let abc = vec!["a".to_owned(), "b".into(), "c".into()];
        // None selected: Down takes the first, as vanilla's nextEntry does.
        assert!(screen.arrow(false, false, size, &saves));
        assert_eq!(state(&screen), (abc.clone(), Some(0)));
        // Up at the top stays; Down walks; the last stays.
        screen.arrow(true, false, size, &saves);
        assert_eq!(state(&screen).1, Some(0));
        screen.arrow(false, false, size, &saves);
        screen.arrow(false, false, size, &saves);
        screen.arrow(false, false, size, &saves);
        assert_eq!(state(&screen).1, Some(2));
        // Shift+Up moves "c" above "b", keeps it selected and saves the order.
        screen.arrow(true, true, size, &saves);
        assert_eq!(
            state(&screen),
            (vec!["a".to_owned(), "c".into(), "b".into()], Some(1))
        );
        let saved: Vec<String> = servers::load(&file).into_iter().map(|s| s.name).collect();
        assert_eq!(saved, ["a", "c", "b"]);
        // Nothing moves past the first server.
        screen.arrow(true, true, size, &saves);
        screen.arrow(true, true, size, &saves);
        assert_eq!(state(&screen).1, Some(0));
        assert_eq!(state(&screen).0[0], "c");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "daily"]
    fn enter_joins_the_selected_server() {
        let dir = std::env::temp_dir().join(format!("horizon-mp-enter-{}", std::process::id()));
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let list = vec![
            ServerEntry::new("a", "127.0.0.1:2"),
            ServerEntry::new("b", "127.0.0.1:3"),
        ];
        servers::save(&file, &list).unwrap();
        let mut screen = Screen::list(&saves);
        // Nothing selected: Enter joins nothing.
        assert!(matches!(screen.confirm(), Outcome::None));
        let size = (427.0, 240.0);
        assert!(screen.arrow(false, false, size, &saves));
        match screen.confirm() {
            Outcome::Connect { address, lan, .. } => {
                assert_eq!(address, "127.0.0.1:2");
                assert!(!lan);
            }
            _ => panic!("Enter did not join the selected server"),
        }
        // Down picks the next server, and Enter joins that one.
        assert!(screen.arrow(false, false, size, &saves));
        match screen.confirm() {
            Outcome::Connect { address, lan, .. } => {
                assert_eq!(address, "127.0.0.1:3");
                assert!(!lan);
            }
            _ => panic!("Enter did not join the second server"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_drag_restores_the_order_and_selection_from_before_the_drag() {
        let (_dir, saves, _file) = server_list_with_save_error();
        let mut screen = Screen::list(&saves);
        let size = (427.0, 240.0);
        let row = |i: f32| 37.0 + 10.0 + i * ROW_HEIGHT;
        let order = |screen: &Screen| match screen {
            Screen::List {
                servers,
                selected,
                save_error,
                ..
            } => (
                servers.iter().map(|s| s.name.clone()).collect::<String>(),
                *selected,
                *save_error,
            ),
            _ => unreachable!(),
        };
        assert_eq!(order(&screen), ("ab".into(), None, true));
        assert!(matches!(
            screen.click(None, 130.0, row(0.0), size, &saves),
            Outcome::None
        ));
        screen.drag(row(1.0), size);
        assert_eq!(order(&screen), ("ba".into(), Some(1), true));
        screen.release(&saves);
        assert_eq!(order(&screen), ("ab".into(), Some(0), true));
    }

    #[test]
    #[ignore = "daily"]
    fn a_server_dragged_by_its_row_moves_and_is_saved_on_release() {
        let dir = std::env::temp_dir().join(format!("horizon-mp-drag-{}", std::process::id()));
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let list: Vec<ServerEntry> = ["a", "b", "c", "d"]
            .iter()
            .map(|n| ServerEntry::new(n, &format!("{n}.example:25565")))
            .collect();
        servers::save(&file, &list).unwrap();
        let mut screen = Screen::list(&saves);
        let size = (427.0, 240.0);
        let order = |screen: &Screen| match screen {
            Screen::List {
                servers, selected, ..
            } => (
                servers.iter().map(|s| s.name.clone()).collect::<String>(),
                *selected,
            ),
            _ => unreachable!(),
        };
        let saved = || {
            servers::load(&file)
                .into_iter()
                .map(|s| s.name)
                .collect::<String>()
        };
        // 427x240: rows start at x 61, the first at y 35; the name, right of the icon.
        let (x, row) = (130.0, |i: f32| 37.0 + 10.0 + i * ROW_HEIGHT);
        // A press on "a"'s name selects it and holds it; dragging over "c"'s
        // row puts it there, "b" and "c" close up, and nothing is saved yet.
        assert!(matches!(
            screen.click(None, x, row(0.0), size, &saves),
            Outcome::None
        ));
        screen.drag(row(1.0), size);
        screen.drag(row(2.0), size);
        assert_eq!(order(&screen), ("bcad".into(), Some(2)));
        assert_eq!(saved(), "abcd");
        // Past the last server it stays the last.
        screen.drag(row(3.0), size);
        screen.drag(row(6.0), size);
        assert_eq!(order(&screen), ("bcda".into(), Some(3)));
        screen.release(&saves);
        assert_eq!(saved(), "bcda");
        // The held server is dropped: moving the pointer moves nothing now.
        screen.drag(row(0.0), size);
        assert_eq!(order(&screen).0, "bcda");
        // A press on the selected server joins, as vanilla's does, and holds nothing.
        match screen.click(None, x, row(3.0), size, &saves) {
            Outcome::Connect { address, .. } => assert_eq!(address, "a.example:25565"),
            _ => panic!("the selected server joins"),
        }
        screen.drag(row(0.0), size);
        assert_eq!(order(&screen).0, "bcda");
        // A press and release with no move saves nothing new.
        std::fs::remove_file(&file).unwrap();
        screen.click(None, x, row(1.0), size, &saves);
        screen.release(&saves);
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "daily"]
    fn icon_arrows_join_and_move_servers() {
        let dir = std::env::temp_dir().join(format!("horizon-mp-arrows-{}", std::process::id()));
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let names = ["a", "b", "c"];
        let list: Vec<ServerEntry> = names
            .iter()
            .map(|n| ServerEntry::new(n, &format!("127.0.0.1:{}", 1 + n.len())))
            .collect();
        servers::save(&file, &list).unwrap();
        let mut screen = Screen::list(&saves);
        let size = (427.0, 240.0);
        let order = |screen: &Screen| match screen {
            Screen::List {
                servers, selected, ..
            } => (
                servers.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                *selected,
            ),
            _ => unreachable!(),
        };
        // 427x240: rows start at x 61, the first icon at (63, 37).
        let (ix, iy) = (63.0, 37.0);
        // The first server has no up arrow: its top-left quarter selects it.
        assert!(matches!(
            click(&mut screen, None, ix + 4.0, iy + 4.0, size, &saves),
            Outcome::None
        ));
        assert_eq!(
            order(&screen),
            (vec!["a".into(), "b".into(), "c".into()], Some(0))
        );
        // Bottom-left quarter: down, saved, and still selected.
        click(&mut screen, None, ix + 4.0, iy + 20.0, size, &saves);
        assert_eq!(
            order(&screen),
            (vec!["b".into(), "a".into(), "c".into()], Some(1))
        );
        let saved: Vec<String> = servers::load(&file).into_iter().map(|s| s.name).collect();
        assert_eq!(saved, ["b", "a", "c"]);
        // Top-left quarter of the second row: back up.
        click(
            &mut screen,
            None,
            ix + 4.0,
            iy + ROW_HEIGHT + 4.0,
            size,
            &saves,
        );
        assert_eq!(
            order(&screen),
            (vec!["a".into(), "b".into(), "c".into()], Some(0))
        );
        // The right half joins at once.
        match click(
            &mut screen,
            None,
            ix + 20.0,
            iy + 2.0 * ROW_HEIGHT + 10.0,
            size,
            &saves,
        ) {
            Outcome::Connect { address, lan, .. } => {
                assert_eq!(address, list[2].ip);
                assert!(!lan);
            }
            _ => panic!("the join arrow connects"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "daily"]
    fn delete_asks_before_removing_the_server() {
        let dir = std::env::temp_dir().join(format!("horizon-mp-delete-{}", std::process::id()));
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let list = vec![
            ServerEntry::new("Keep", "127.0.0.1:2"),
            ServerEntry::new("Gone", "127.0.0.1:3"),
        ];
        servers::save(&file, &list).unwrap();
        let size = (427.0, 240.0);
        let names =
            || -> Vec<String> { servers::load(&file).into_iter().map(|s| s.name).collect() };
        let mut screen = Screen::list(&saves);
        let select = |screen: &mut Screen| {
            if let Screen::List { selected, .. } = screen {
                *selected = Some(1);
            }
        };
        select(&mut screen);
        // Delete opens the ConfirmScreen: nothing is removed yet.
        click(&mut screen, Some(44), 0.0, 0.0, size, &saves);
        assert!(matches!(&screen, Screen::ConfirmDelete { name, .. } if name == "Gone"));
        let labels: Vec<(f32, f32, String, u8)> = screen
            .buttons(size.0, size.1)
            .into_iter()
            .map(|b| (b.0, b.1, b.3, b.5))
            .collect();
        assert_eq!(
            labels,
            [
                (61.0, 135.0, "Delete".to_owned(), 58),
                (215.0, 135.0, "Cancel".to_owned(), 59),
            ]
        );
        assert_eq!(names(), ["Keep", "Gone"]);
        // Cancel and Escape return to the list with the selection kept.
        click(&mut screen, Some(59), 0.0, 0.0, size, &saves);
        assert!(matches!(
            &screen,
            Screen::List {
                selected: Some(1),
                ..
            }
        ));
        click(&mut screen, Some(44), 0.0, 0.0, size, &saves);
        let Outcome::Open(back) = screen.escape(&saves) else {
            panic!("escape left the multiplayer screens")
        };
        screen = *back;
        assert!(matches!(
            &screen,
            Screen::List {
                selected: Some(1),
                ..
            }
        ));
        assert_eq!(names(), ["Keep", "Gone"]);
        // Delete removes it, saves, and clears the selection.
        click(&mut screen, Some(44), 0.0, 0.0, size, &saves);
        click(&mut screen, Some(58), 0.0, 0.0, size, &saves);
        assert!(
            matches!(&screen, Screen::List { selected: None, servers, .. } if servers.len() == 1)
        );
        assert_eq!(names(), ["Keep"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_list_failures_keep_the_edit_and_direct_joins_leave_corruption_alone() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("player/saves");
        let file = dir.path().join("player/servers.dat");
        let mut screen = Screen::Edit {
            index: Some(0),
            name: "  My server ".into(),
            address: "example.org".into(),
            focus: 1,
            packs: Some(false),
            save_error: false,
        };
        let submit = |screen: &mut Screen| {
            assert!(matches!(
                screen.click(Some(50), 0.0, 0.0, (427.0, 240.0), &saves),
                Outcome::None
            ));
            assert!(matches!(
                screen,
                Screen::Edit {
                    index: Some(0), name, address, focus: 1, packs: Some(false), save_error: true,
                } if name == "  My server " && address == "example.org"
            ));
        };
        // Missing parent: the read sees a new list but writing it fails.
        submit(&mut screen);
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(&file, b"not nbt").unwrap();
        assert!(matches!(
            Screen::list(&saves),
            Screen::List { save_error: true, servers, .. } if servers.is_empty()
        ));
        submit(&mut screen);
        remember_direct_join(&saves, "example.org");
        assert_eq!(std::fs::read(file).unwrap(), b"not nbt");
    }

    #[test]
    #[ignore = "daily"]
    fn edit_cycles_and_saves_the_server_resource_pack_setting() {
        let dir = std::env::temp_dir().join(format!("horizon-mp-packs-{}", std::process::id()));
        let saves = dir.join("saves");
        std::fs::create_dir_all(&saves).unwrap();
        let file = servers_file(&saves);
        let mut entry = ServerEntry::new("Packs", "127.0.0.1:4");
        entry.accept_textures = Some(false);
        servers::save(&file, &[entry]).unwrap();
        let size = (427.0, 240.0);
        let mut screen = Screen::list(&saves);
        if let Screen::List { selected, .. } = &mut screen {
            *selected = Some(0);
        }
        click(&mut screen, Some(43), 0.0, 0.0, size, &saves);
        let cycle = |screen: &Screen| {
            screen
                .buttons(size.0, size.1)
                .into_iter()
                .find(|b| b.5 == 60)
                .map(|b| (b.0, b.1, b.2, b.3))
        };
        // ManageServerScreen: 200 wide at width / 2 - 100 (ints: 427 / 2 is
        // 213) and height / 4 + 72, the saved value first.
        assert_eq!(
            cycle(&screen),
            Some((
                113.0,
                132.0,
                200.0,
                "Server Resource Packs: Disabled".into()
            ))
        );
        // Disabled, Prompt, Enabled: Cancel keeps what was saved.
        click(&mut screen, Some(60), 0.0, 0.0, size, &saves);
        assert_eq!(cycle(&screen).unwrap().3, "Server Resource Packs: Prompt");
        click(&mut screen, Some(51), 0.0, 0.0, size, &saves);
        assert_eq!(servers::load(&file)[0].accept_textures, Some(false));
        // Done saves it.
        if let Screen::List { selected, .. } = &mut screen {
            *selected = Some(0);
        }
        click(&mut screen, Some(43), 0.0, 0.0, size, &saves);
        click(&mut screen, Some(60), 0.0, 0.0, size, &saves);
        click(&mut screen, Some(60), 0.0, 0.0, size, &saves);
        assert_eq!(cycle(&screen).unwrap().3, "Server Resource Packs: Enabled");
        click(&mut screen, Some(50), 0.0, 0.0, size, &saves);
        assert_eq!(servers::load(&file)[0].accept_textures, Some(true));
        // A new server asks.
        click(&mut screen, Some(42), 0.0, 0.0, size, &saves);
        assert_eq!(cycle(&screen).unwrap().3, "Server Resource Packs: Prompt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DisconnectedScreen.getNarrationMessage: the reason reads as the player's language
    /// renders it, and a plain-text reason is unchanged.
    /// #18380: `createDisconnectScreen` without `ServerData` (single player) returns to the
    /// title screen, so Back never opens the server list and its LAN discovery.
    #[test]
    fn back_from_a_single_player_disconnect_goes_to_the_title() {
        let saves =
            std::env::temp_dir().join(format!("horizon-mp-disconnect-back-{}", std::process::id()));
        let size = (427.0, 240.0);
        assert!(matches!(
            lost(DisconnectBack::SinglePlayer).click(Some(54), 0.0, 0.0, size, &saves),
            Outcome::Back
        ));
        assert!(matches!(
            lost(DisconnectBack::SinglePlayer).escape(&saves),
            Outcome::Back
        ));
        assert!(matches!(
            lost(DisconnectBack::ServerList).click(Some(54), 0.0, 0.0, size, &saves),
            Outcome::Open(list) if matches!(*list, Screen::List { .. })
        ));
    }

    /// #20925: `DisconnectedScreen.init` with a report and a bug report link puts Report to
    /// Server, then Open Report Directory, above Back. Report to Server asks with
    /// `ConfirmLinkScreen` (untrusted), whose answers return to the disconnect screen; Open
    /// Report Directory opens the report's folder.
    #[test]
    fn a_disconnect_report_and_a_bug_link_get_their_buttons() {
        let saves = std::env::temp_dir().join(format!(
            "horizon-mp-disconnect-report-{}",
            std::process::id()
        ));
        let url = "https://example.com/bugs";
        let report = PathBuf::from("game")
            .join("debug")
            .join("disconnect-x-client.txt");
        let mut screen = Screen::Disconnected {
            title: DisconnectTitle::Lost,
            reason: Text::literal("Network Protocol Error"),
            retry: None,
            lines: std::cell::Cell::new(1),
            back: DisconnectBack::ServerList,
            report: Some(report.clone()),
            bug_report: Some(url.to_owned()),
        };
        let buttons: Vec<(f32, u8)> = screen
            .buttons(427.0, 253.0)
            .iter()
            .map(|b| (b.1, b.5))
            .collect();
        assert_eq!(
            buttons,
            [
                (121.0, REPORT_TO_SERVER),
                (145.0, OPEN_REPORT_DIR),
                (169.0, 54)
            ]
        );
        let size = (427.0, 253.0);
        assert!(matches!(
            screen.click(Some(OPEN_REPORT_DIR), 0.0, 0.0, size, &saves),
            Outcome::OpenFolder(dir) if dir == Path::new("game").join("debug")
        ));
        let lost = screen.clone();
        click(&mut screen, Some(REPORT_TO_SERVER), 0.0, 0.0, size, &saves);
        assert!(matches!(&screen, Screen::ConfirmLink { url: u, .. } if u == url));
        assert!(matches!(
            screen.click(Some(CONFIRM_LINK_YES), 0.0, 0.0, size, &saves),
            Outcome::OpenUri(u, back) if u == url && matches!(*back, Screen::Disconnected { .. })
        ));
        assert!(matches!(
            screen.click(Some(CONFIRM_LINK_COPY), 0.0, 0.0, size, &saves),
            Outcome::CopyText(u, _) if u == url
        ));
        assert!(
            matches!(screen.escape(&saves), Outcome::Open(back) if matches!(*back, Screen::Disconnected { .. }))
        );
        click(&mut screen, Some(CONFIRM_LINK_NO), 0.0, 0.0, size, &saves);
        assert!(matches!(
            screen,
            Screen::Disconnected {
                bug_report: Some(_),
                report: Some(_),
                ..
            }
        ));
        // Without either, Back stays alone.
        let Screen::Disconnected { reason, .. } = lost else {
            unreachable!()
        };
        let plain = disconnected(reason, DisconnectBack::ServerList);
        assert_eq!(plain.buttons(427.0, 253.0).len(), 1);
    }

    /// #20951: `createDisconnectScreen` gives a Realm's connection `CommonComponents.GUI_BACK`
    /// and the Realms screen it joined from; `DisconnectedScreen.init` replaces any button with
    /// `gui.toTitle` to the title screen while the account may not play multiplayer.
    #[test]
    fn a_realm_disconnect_says_back_to_realms_and_no_multiplayer_goes_to_the_title() {
        let saves = std::env::temp_dir().join(format!(
            "horizon-mp-disconnect-realms-{}",
            std::process::id()
        ));
        // 26.3's en_us.json.
        let language = crate::lang::Language::of(
            "en_us",
            [
                ("gui.toMenu".into(), "Back to Server List".into()),
                ("gui.back".into(), "Back".into()),
                ("gui.toTitle".into(), "Back to Title Screen".into()),
            ],
        );
        let label = |screen: &Screen| {
            let buttons = screen.buttons(427.0, 240.0);
            buttons.iter().find(|b| b.5 == 54).unwrap().3.clone()
        };
        let size = (427.0, 240.0);
        let ((), _missed) = crate::lang::scoped(language, || {
            let realm = lost(DisconnectBack::after(false, true));
            assert_eq!(label(&realm), "Back");
            assert!(matches!(
                lost(DisconnectBack::Realms).click(Some(54), 0.0, 0.0, size, &saves),
                Outcome::Realms
            ));
            assert!(matches!(realm.escape(&saves), Outcome::Realms));
            assert_eq!(
                label(&lost(DisconnectBack::after(false, false))),
                "Back to Server List"
            );
            assert_eq!(
                label(&lost(DisconnectBack::after(true, true))),
                "Back to Server List"
            );
            let banned = lost(DisconnectBack::NoMultiplayer);
            assert_eq!(label(&banned), "Back to Title Screen");
            assert!(matches!(
                lost(DisconnectBack::NoMultiplayer).click(Some(54), 0.0, 0.0, size, &saves),
                Outcome::Back
            ));
        });
    }

    #[test]
    fn disconnect_screen_narrates_a_translated_reason() {
        let language = crate::lang::Language::of(
            "fr_fr",
            [
                ("disconnect.lost".into(), "Connexion perdue".into()),
                ("mymod.kicked".into(), "Expulsé par le mod".into()),
            ],
        );
        let ((), _missed) = crate::lang::scoped(language, || {
            let translated = disconnected(
                Text::translate("mymod.kicked", &[]),
                DisconnectBack::ServerList,
            );
            assert_eq!(
                translated.narration().title,
                "Connexion perdue. Expulsé par le mod"
            );
            let plain = disconnected(Text::literal("You were kicked"), DisconnectBack::ServerList);
            assert_eq!(plain.narration().title, "Connexion perdue. You were kicked");
        });
    }

    /// #20899: `DisconnectedScreen`'s title names where the connection ended. Before the
    /// socket opens it is `ConnectScreen.startConnecting`'s title (a transfer's, quick play's or
    /// `connect.failed`); during the login `ClientHandshakePacketListenerImpl.onDisconnect`'s
    /// (a transfer's or `connect.failed`); after `handleLoginFinished` the connection is lost.
    #[test]
    fn the_disconnect_title_names_where_the_connection_ended() {
        use crate::net::Reached;
        // en_us.json of 26.3.
        let english = crate::lang::Language::of(
            "en_us",
            [
                ("disconnect.lost".into(), "Connection Lost".into()),
                (
                    "connect.failed".into(),
                    "Failed to connect to the server".into(),
                ),
                (
                    "connect.failed.transfer".into(),
                    "Connection failed while transferring to the server".into(),
                ),
                (
                    "quickplay.error.title".into(),
                    "Failed to Quick Play".into(),
                ),
            ],
        );
        let ((), _missed) = crate::lang::scoped(english, || {
            let narrated = |reached, transferred, quick_play| {
                Screen::Disconnected {
                    title: DisconnectTitle::after(reached, transferred, quick_play),
                    reason: Text::literal("Server is full"),
                    retry: None,
                    lines: std::cell::Cell::new(1),
                    back: DisconnectBack::ServerList,
                    report: None,
                    bug_report: None,
                }
                .narration()
                .title
            };
            let failed = "Failed to connect to the server. Server is full";
            let transfer = "Connection failed while transferring to the server. Server is full";
            let lost = "Connection Lost. Server is full";
            for (reached, transferred, quick_play, expected) in [
                (Reached::Connecting, false, false, failed),
                (Reached::Connecting, true, false, transfer),
                (Reached::Connecting, true, true, transfer),
                (
                    Reached::Connecting,
                    false,
                    true,
                    "Failed to Quick Play. Server is full",
                ),
                (Reached::Login, false, false, failed),
                (Reached::Login, false, true, failed),
                (Reached::Login, true, false, transfer),
                (Reached::LoggedIn, false, false, lost),
                (Reached::LoggedIn, true, true, lost),
            ] {
                assert_eq!(
                    narrated(reached, transferred, quick_play),
                    expected,
                    "{reached:?}, transferred {transferred}, quick play {quick_play}"
                );
            }
        });
    }

    /// The reason is rendered where the screen draws and narrates, not where it was built: a
    /// `Text` caches the spans of the language it was resolved in, so a reason built under one
    /// language must read in the one active when it is drawn or narrated.
    #[test]
    fn a_reason_built_in_one_language_is_narrated_in_another() {
        let french = crate::lang::Language::of(
            "fr_fr",
            [
                ("disconnect.lost".into(), "Connexion perdue".into()),
                ("mymod.kicked".into(), "Expulsé par le mod".into()),
            ],
        );
        let english = crate::lang::Language::of(
            "en_us",
            [
                ("disconnect.lost".into(), "Connection Lost".into()),
                ("mymod.kicked".into(), "Kicked by the mod".into()),
            ],
        );
        // Built while the game speaks French, as a server turning a French player away does.
        let (screen, _missed) = crate::lang::scoped(french, || {
            let reason = Text::translate("mymod.kicked", &[]);
            assert_eq!(reason.plain(), "Expulsé par le mod");
            disconnected(reason, DisconnectBack::ServerList)
        });
        let ((), _missed) = crate::lang::scoped(english, || {
            let Screen::Disconnected { reason, .. } = &screen else {
                unreachable!("a disconnected screen was just built")
            };
            // The player switches language while the screen is up: what it draws and
            // narrates follows the language now, not the one the reason was resolved in.
            assert_eq!(reason_plain(reason), "Kicked by the mod");
            assert_eq!(
                screen.narration().title,
                "Connection Lost. Kicked by the mod"
            );
        });
    }
}
