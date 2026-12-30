//! Read-only client session and local-player status.

use crate::{BlockPos, GameMode, Identifier, ItemStack, Text, Vec3};

/// The connected server, not the reconnect target of an earlier session.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientServer {
    /// The integrated world's display name. External connections do not retain
    /// a server display name; this is `None`, never the connecting player's name.
    pub name: Option<String>,
    /// The joined address, with friend-invite secrets redacted. Memory
    /// connections have no address (`None`), not a made-up socket address.
    pub address: Option<String>,
    /// This window owns the connected integrated server. A loopback address
    /// alone does not make this true; a splitscreen guest does not own it.
    pub integrated_local: bool,
    /// Folder name relative to the instance's saves directory for the owned
    /// integrated world. Renaming the world in-game leaves this key unchanged.
    /// External connections and splitscreen guests return `None`.
    pub save_folder: Option<String>,
}

/// The local player's item use as the client sees it (`LivingEntity.isUsingItem`,
/// `getUsedItemHand`, `getTicksUsingItem`, `getUseItemRemainingTicks`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ItemUse {
    /// The hand holding the item in use.
    pub hand: crate::Hand,
    /// Ticks the item has been used so far.
    pub ticks_used: i32,
    /// Ticks left until the use completes; with `ticks_used`, the item's use duration.
    pub ticks_remaining: i32,
}

impl ItemUse {
    /// An item use of `hand`, `ticks_used` ticks old with `ticks_remaining` left.
    pub fn new(hand: crate::Hand, ticks_used: i32, ticks_remaining: i32) -> Self {
        Self {
            hand,
            ticks_used,
            ticks_remaining,
        }
    }
}

/// Existing local frame counters, sampled only when requested by a mod.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientFrameStats {
    /// The game's most recently computed frames per second (updated about once
    /// a second), not an inverse of a single frame time.
    pub fps: f32,
    /// Frames rendered by this window since it started, including menus.
    pub rendered_frames: u64,
    /// The most recent completed frame's wall interval in nanoseconds, including
    /// waits. `None` before a frame sample exists or after the chart was reset.
    pub frame_time_ns: Option<u64>,
}

/// The local player's current block-breaking operation. An unavailable player
/// returns `None` from the handle, distinct from [`Self::Idle`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BlockBreakingState {
    /// No block is currently being broken.
    Idle,
    /// The client's current breaking target and predicted progress.
    Breaking {
        /// The target block.
        position: BlockPos,
        /// The accumulated breaking fraction, as the client holds it.
        progress: f32,
        /// The visible crack stage, 0 through 9; absent while progress is zero.
        stage: Option<u8>,
    },
}

/// The player list as the Tab overlay draws it (`PlayerTabOverlay`), read with
/// `ClientSession::client_tab_list`: what this client has been sent, changing as the server
/// updates the list.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientTabList {
    /// The listed players in drawn order (`getPlayerInfos`: higher list order first, spectators
    /// last, then team name and profile name), at most the 80 the overlay draws.
    pub entries: Vec<ClientTabListEntry>,
    /// The header the server set; `None` when it is empty or was cleared.
    pub header: Option<Text>,
    /// The footer the server set; `None` when it is empty or was cleared.
    pub footer: Option<Text>,
}

impl ClientTabList {
    /// A list from its entries, header and footer.
    pub fn new(
        entries: Vec<ClientTabListEntry>,
        header: Option<Text>,
        footer: Option<Text>,
    ) -> Self {
        Self {
            entries,
            header,
            footer,
        }
    }
}

/// One listed player (`PlayerInfo`) as the Tab overlay shows it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientTabListEntry {
    /// The profile name (`GameProfile.name`).
    pub name: String,
    /// The profile UUID.
    pub uuid: u128,
    /// The game mode the server reported.
    pub game_mode: GameMode,
    /// The latency in milliseconds the ping icon shows; negative when unknown.
    pub latency: i32,
    /// The name as drawn (`getNameForDisplay`): the display name the server set, else the
    /// profile name with its team's prefix, suffix and colour; italic for a spectator.
    pub display: Text,
}

impl ClientTabListEntry {
    /// An entry from its parts.
    pub fn new(name: String, uuid: u128, game_mode: GameMode, latency: i32, display: Text) -> Self {
        Self {
            name,
            uuid,
            game_mode,
            latency,
            display,
        }
    }
}

/// One entry of the client's player-info table (`ClientPacketListener.getPlayerInfo`), listed
/// in the Tab overlay or not, read with `ClientSession::client_player_info` and
/// `client_player_infos`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientPlayerInfo {
    /// The player, as `client_tab_list` tells of them.
    pub player: ClientTabListEntry,
    /// Whether the server lists them in the Tab overlay (`getListedOnlinePlayers`).
    pub listed: bool,
    /// The order the server gave them in that list (`PlayerInfo.getTabListOrder`); higher
    /// comes first.
    pub list_order: i32,
    /// Whether their face is drawn with the hat layer (`PlayerInfo.showHat`).
    pub show_hat: bool,
}

impl ClientPlayerInfo {
    /// An entry from its parts.
    pub fn new(player: ClientTabListEntry, listed: bool, list_order: i32, show_hat: bool) -> Self {
        Self {
            player,
            listed,
            list_order,
            show_hat,
        }
    }
}

/// The scoreboard sidebar as the HUD draws it (`Hud.displayScoreboardSidebar`), read with
/// `ClientSession::client_sidebar`: what this client has been sent, changing as the server
/// updates the scoreboard.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientSidebar {
    /// The objective's display name, drawn above the lines.
    pub title: Text,
    /// The lines top to bottom (highest value first, then holder names case-insensitively),
    /// without hidden `#` holders, at most the 15 the HUD draws.
    pub lines: Vec<ClientSidebarLine>,
}

impl ClientSidebar {
    /// A sidebar from its title and lines.
    pub fn new(title: Text, lines: Vec<ClientSidebarLine>) -> Self {
        Self { title, lines }
    }
}

/// One line of the scoreboard sidebar as the HUD draws it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientSidebarLine {
    /// The name as drawn: the score's display name if the server set one, else the holder's
    /// name, with its team's prefix, suffix and colour.
    pub name: Text,
    /// The score as drawn, after the score's or the objective's number format; empty for a
    /// blank format.
    pub score: Text,
    /// The score's value, whatever the number format shows.
    pub value: i32,
}

impl ClientSidebarLine {
    /// A line from its parts.
    pub fn new(name: Text, score: Text, value: i32) -> Self {
        Self { name, score, value }
    }
}

/// One player `tab_list_players` may move or take out of the Tab overlay.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct TabListPlayer {
    /// The player as `client_tab_list` tells of them.
    pub player: ClientTabListEntry,
    /// Their scoreboard team's name; `None` without a team.
    pub team: Option<String>,
}

impl TabListPlayer {
    /// A player from their entry and team.
    pub fn new(player: ClientTabListEntry, team: Option<String>) -> Self {
        Self { player, team }
    }
}

/// The locator bar's tracked waypoints (`ClientWaypointManager`), read with
/// `ClientSession::client_waypoints`: what this client has been sent, changing as the server
/// tracks and untracks waypoints.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientWaypoints {
    /// The tracked waypoints in the order the server sent them.
    pub entries: Vec<ClientWaypointEntry>,
}

impl ClientWaypoints {
    /// Waypoints from their entries.
    pub fn new(entries: Vec<ClientWaypointEntry>) -> Self {
        Self { entries }
    }
}
/// The listed players' skins as the Tab overlay draws them, read with
/// `ClientSession::client_player_skins`: what this client has been sent, changing as the server
/// updates the list and skins download.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientPlayerSkins {
    /// The listed players' skins, in no order; join on `uuid`.
    pub entries: Vec<ClientPlayerSkin>,
}

impl ClientPlayerSkins {
    /// Skins from their entries.
    pub fn new(entries: Vec<ClientPlayerSkin>) -> Self {
        Self { entries }
    }
}

/// One tracked waypoint (`TrackedWaypoint`) as the locator bar holds it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientWaypointEntry {
    /// The waypoint's identifier: the tracked entity's UUID, or its name when it has no entity.
    pub id: ClientWaypointId,
    /// What the waypoint points at: a block, a chunk, a bearing, or nothing.
    pub target: ClientWaypointTarget,
    /// The waypoint's icon style (`Waypoint.Icon.style`, a `waypoint_style` asset id such as
    /// `minecraft:default`).
    pub style: Identifier,
    /// The waypoint's icon colour as `0xRRGGBB`, as `living_set_waypoint_color` takes it;
    /// `None` when the server sent none (the bar then colours the dot from the waypoint's id).
    pub color: Option<u32>,
}

impl ClientWaypointEntry {
    /// A waypoint from its parts.
    pub fn new(
        id: ClientWaypointId,
        target: ClientWaypointTarget,
        style: Identifier,
        color: Option<u32>,
    ) -> Self {
        Self {
            id,
            target,
            style,
            color,
        }
    }
}

/// The title, subtitle and action bar on screen now, read with
/// `ClientSession::client_titles`: what this client has been sent, changing as the server
/// sends titles.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientTitles {
    /// The title; `None` once its timer has run out.
    pub title: Option<Text>,
    /// The subtitle; shown only with a title.
    pub subtitle: Option<Text>,
    /// The action bar; `None` once its timer has run out.
    pub action_bar: Option<Text>,
}

impl ClientTitles {
    /// Titles from their parts.
    pub fn new(title: Option<Text>, subtitle: Option<Text>, action_bar: Option<Text>) -> Self {
        Self {
            title,
            subtitle,
            action_bar,
        }
    }
}

/// A tracked waypoint's identifier (`Either<UUID, String>`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientWaypointId {
    /// The tracked entity's UUID (a player's waypoint).
    Uuid(u128),
    /// The waypoint's name (a named waypoint with no entity).
    Name(String),
}

/// What a tracked waypoint points at (`TrackedWaypoint`'s `Type` and contents).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientWaypointTarget {
    /// An untracked waypoint (`TrackedWaypoint.empty`).
    Empty,
    /// A block position (`Vec3iWaypoint`).
    Block(BlockPos),
    /// A chunk (`ChunkWaypoint`).
    Chunk([i32; 2]),
    /// A bearing in radians (`AzimuthWaypoint`).
    Azimuth(f32),
}

/// One boss bar the window shows, read with `ClientSession::client_boss_bars`. Unlike
/// `ClientBossBar`, the bar a `customize_boss_event_progress` event hands a mod, this is the
/// bar as the window holds it: name and progress only.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientBossBarEntry {
    /// The bar's name.
    pub name: Text,
    /// 0 to 1, as drawn (the lerped value).
    pub progress: f32,
}

impl ClientBossBarEntry {
    /// A boss bar entry from its parts.
    pub fn new(name: Text, progress: f32) -> Self {
        Self { name, progress }
    }
}

/// The local player's fishing hook, read with `ClientSession::client_fishing_hook`:
/// its position, whether a fish is biting, and whether it floats in open water.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientFishingHook {
    /// The bobber's position, as the client tracks it.
    pub position: Vec3,
    /// A fish is biting (`FishingHook.catchingFish`): the server's DATA_BITING on a
    /// server, the local bite timer in a single-player world.
    pub biting: bool,
    /// The bobber's block is in open water right now (`FishingHook.calculateOpenWater`,
    /// computed live at read time): the condition vanilla's `open_water` loot predicate
    /// tests, so it already answers during the lure wait, before any bite. Before the
    /// bobber has floated on water it only reflects the surroundings at its block, so a
    /// cast still in flight over land or high above water reads false.
    #[wire(since = 3, absent = false)]
    pub open_water: bool,
}

impl ClientFishingHook {
    /// A fishing hook from its parts.
    pub fn new(position: Vec3, biting: bool, open_water: bool) -> Self {
        Self {
            position,
            biting,
            open_water,
        }
    }
}

/// What this client last told the server about the local player's movement, read with
/// `ClientSession::client_sent_movement`: vanilla's `LocalPlayer.xLast`, `yLast`,
/// `zLast`, `yRotLast`, `xRotLast`, `lastOnGround` and the last input's shift key, as the
/// packets that left said them.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientSentMovement {
    /// The feet position last sent.
    pub position: Vec3,
    /// The yaw last sent, in degrees.
    pub yaw: f32,
    /// The pitch last sent, in degrees.
    pub pitch: f32,
    /// Whether the last movement packet said the player was on the ground.
    pub on_ground: bool,
    /// Whether the last input packet said the sneak key was held.
    pub sneak: bool,
}

impl ClientSentMovement {
    /// The sent movement from its parts.
    pub fn new(position: Vec3, yaw: f32, pitch: f32, on_ground: bool, sneak: bool) -> Self {
        Self {
            position,
            yaw,
            pitch,
            on_ground,
            sneak,
        }
    }
}

/// A lectern block entity this client tracks, read with
/// `ClientSession::client_lectern`: the book on it and its current page,
/// without opening the lectern screen.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientLectern {
    /// The lectern's block position.
    pub pos: BlockPos,
    /// The book on the lectern, or none when it holds no book.
    pub book: Option<ItemStack>,
    /// Zero-based current page, as the client tracks it.
    pub page: usize,
}

impl ClientLectern {
    /// A lectern read from its parts.
    pub fn new(pos: BlockPos, book: Option<ItemStack>, page: usize) -> Self {
        Self { pos, book, page }
    }
}

/// A server dialog as open now, read with `ClientSession::client_dialog_view`:
/// title, body text, inputs and button labels. Read-only; filling or
/// submitting is not part of this read.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientDialogView {
    /// The dialog title.
    pub title: Text,
    /// Plain-message body lines and item descriptions, in sent order.
    pub body: Vec<Text>,
    /// Inputs in sent order.
    pub inputs: Vec<ClientDialogInput>,
    /// Button labels in drawn order.
    pub buttons: Vec<Text>,
}
impl ClientDialogView {
    /// A dialog view from its parts.
    pub fn new(
        title: Text,
        body: Vec<Text>,
        inputs: Vec<ClientDialogInput>,
        buttons: Vec<Text>,
    ) -> Self {
        Self {
            title,
            body,
            inputs,
            buttons,
        }
    }
}
/// The control kind of a dialog input, as the server sent it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientDialogInputKind {
    /// A text field.
    Text,
    /// A boolean toggle.
    Boolean,
    /// A single-choice option list.
    SingleOption,
    /// A number range slider.
    NumberRange,
}

/// One dialog input as read: its key, label and control kind.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientDialogInput {
    /// The key its value goes by.
    pub key: String,
    /// The input label.
    pub label: Text,
    /// The control kind.
    pub kind: ClientDialogInputKind,
}
impl ClientDialogInput {
    /// An input from its parts.
    pub fn new(key: String, label: Text, kind: ClientDialogInputKind) -> Self {
        Self { key, label, kind }
    }
}

/// One listed player's skin (`PlayerInfo`) as the Tab overlay draws it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientPlayerSkin {
    /// The profile UUID.
    pub uuid: u128,
    /// The skin texture path as the Tab overlay draws it: a downloaded skin (`skins/<hash>`) or
    /// the profile's default (`entity/player/{slim,wide}/<name>`). Draw the face with a blit of
    /// uv [8, 8], src [8, 8] over tex [64, 64], then the hat at uv [40, 8] when `show_hat`.
    pub skin: String,
    /// Whether the skin uses the slim (Alex) model.
    pub slim: bool,
    /// Whether the Tab overlay draws the skin's hat layer for this player
    /// (`PlayerInfo.showHat`).
    pub show_hat: bool,
}

impl ClientPlayerSkin {
    /// A player's skin from its parts.
    pub fn new(uuid: u128, skin: String, slim: bool, show_hat: bool) -> Self {
        Self {
            uuid,
            skin,
            slim,
            show_hat,
        }
    }
}

/// Why the last multiplayer connection ended, read with
/// `ClientSession::client_last_disconnect`. This is a coarse classification of
/// the reason as shown, not a guarantee that a retry is safe or welcome; a mod
/// must still cap retries, default off, and not retry a kick or a ban.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientDisconnectKind {
    /// The player left on purpose. Nothing to retry.
    UserQuit,
    /// The server removed the player: a kick, a ban, or a whitelist refusal.
    Kicked,
    /// The server closed, is restarting, or the attempt timed out: retryable.
    ServerClosed,
    /// The connection itself failed: a reset or a protocol error.
    NetworkError,
    /// Anything else, including a server reason this client does not classify.
    Other,
}

/// The last multiplayer disconnect, read with
/// `ClientSession::client_last_disconnect`: the reason as shown to the player,
/// the server address in the form `TitleRequest::Connect` accepts, and a coarse
/// kind that classifies the reason as shown, not a guarantee that a retry is
/// safe or welcome. Kept after the disconnect so a mod on the disconnected
/// screen can decide whether to ask for a reconnect; a mod must still cap
/// retries and default off. Cleared when a new connection starts.
/// Friend-invite secrets are redacted from the address, as in `ClientServer`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientDisconnect {
    /// The disconnect reason as shown to the player; empty for a user quit.
    pub reason: String,
    /// The last server address (`host` or `host:port`), when there was one.
    pub address: Option<String>,
    /// The coarse kind of disconnect: a classification of the reason as shown,
    /// not a guarantee a retry is safe or welcome.
    pub kind: ClientDisconnectKind,
}

impl ClientDisconnect {
    /// A disconnect from its parts.
    pub fn new(reason: String, address: Option<String>, kind: ClientDisconnectKind) -> Self {
        Self {
            reason,
            address,
            kind,
        }
    }
}
