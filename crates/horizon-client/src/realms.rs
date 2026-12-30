//! Minecraft Realms screens: `RealmsMainScreen` with its `RealmsHeader`, the join-code and
//! pending-invite screens, the owner's open/close, `RealmsPopups.infoPopupScreen` for the
//! questions, `GetServerDetailsTask` under `RealmsLongRunningMcoTaskScreen` for Play, and
//! `RealmsResetWorldScreen` with its template, local-world and upload screens.
//! Layout from the vanilla screens' behaviour and the game's own sprites.
//!
//! Realms is used only with the signed-in player's own Microsoft account: the session the
//! launcher hands over after its owner check (`auth::current`). Without one (offline play, an
//! expired token) the screen says so and makes no request. Every request runs on a worker
//! thread; the title polls the results once a frame (`poll`).
pub mod availability;
mod backups;
mod buttons;
mod click;
pub mod client;
mod configure;
pub mod download;
mod draw;
mod draw_main;
mod draw_notice;
mod input;
mod main_list;
mod players_list;
mod poll;
mod popup;
mod presentation;
mod reset;
mod selection;
pub mod upload;

use presentation::*;

use crate::hud::{HudAtlas, HudBatch, rgba};
use crate::text::Text;
use client::{
    Backup, InviteCode, PendingInviteDto, PlayerInfo, RealmAddress, RealmServer, RealmSetting,
    RealmSlot, RealmTierConfiguration, RealmTierRange, RealmWorldOptions, RealmsClient,
    RealmsError, RealmsNotification, RegionDataDto, RegionSelectionPreferenceDto, Subscription,
    WorldDownload, WorldTemplate, WorldTemplateList,
};
use horizon_client_render::auth::{self, AuthSession};
pub(crate) use players_list::{PlayerAction, PlayerColumn};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HEADER_HEIGHT: f32 = 44.0;
const CONTENT_WIDTH: f32 = 308.0;
/// `CommonLinks.REALMS_TERMS`: the Realms terms page the terms screen's link opens.
const REALMS_TERMS_URL: &str = "https://aka.ms/MinecraftRealmsTerms";
/// `RealmsPdpScreen`'s list: the row width and the text's width beside the picture.
const PDP_ROW_WIDTH: f32 = 290.0;
const PDP_TEXT_WIDTH: f32 = 182.0;

const ROW_WIDTH: f32 = 300.0;
const ROW_HEIGHT: f32 = 36.0;
/// `RealmsSelectWorldTemplateScreen`'s rows (`ObjectSelectionList`'s 46).
const TEMPLATE_ROW: f32 = 46.0;
/// `RealmsConfigureWorldScreen`'s `MenuTabBar` height (`gui/tab_header_background`).
const TAB_HEIGHT: f32 = 24.0;
/// `hud::rgba` packing (ABGR): 160 grey, vanilla's red and `RealmsPopups.COLOR_INFO`.
const GREY: u32 = 0xFFA0_A0A0;
/// `-65536` — vanilla's invalid-input and warning red.
const RED: u32 = 0xFF00_00FF;
/// `RealmsPopups.COLOR_INFO` (8226750).
const INFO: u32 = 0xFFBE_877D;

const REALMS_INVITE_CODE: crate::clipboard::FieldId = ("realms.invite_code", 0);
const REALMS_PLAYER_NAME: crate::clipboard::FieldId = ("realms.player_name", 0);
const REALMS_UPLOAD_SEARCH: crate::clipboard::FieldId = ("realms.upload_search", 0);
const REALMS_SLOT_NAME: crate::clipboard::FieldId = ("realms.slot_name", 0);
const REALMS_CREATE_NAME: crate::clipboard::FieldId = ("realms.create_name", 0);
const REALMS_CREATE_DESC: crate::clipboard::FieldId = ("realms.create_desc", 0);
const REALMS_SETTINGS_NAME: crate::clipboard::FieldId = ("realms.settings_name", 0);
const REALMS_SETTINGS_DESC: crate::clipboard::FieldId = ("realms.settings_desc", 0);

/// `RealmsSlotOptionsScreen.DIFFICULTIES` and `GAME_MODES`, in menu order (the index
/// is what the service stores).
const DIFFICULTIES: [&str; 4] = [
    "options.difficulty.peaceful",
    "options.difficulty.easy",
    "options.difficulty.normal",
    "options.difficulty.hard",
];
const GAME_MODES: [&str; 3] = [
    "selectWorld.gameMode.survival",
    "selectWorld.gameMode.creative",
    "selectWorld.gameMode.adventure",
];
const DIFFICULTY_DEFAULT: usize = 2;
const GAME_MODE_DEFAULT: usize = 0;
/// `InviteCodeExpiration`: the seven choices, the last one never expiring.
const EXPIRATIONS: [(&str, Option<i64>); 7] = [
    (
        "mco.configure.world.invite_codes.expiration.30_minutes",
        Some(30 * 60),
    ),
    (
        "mco.configure.world.invite_codes.expiration.1_hour",
        Some(60 * 60),
    ),
    (
        "mco.configure.world.invite_codes.expiration.6_hours",
        Some(6 * 60 * 60),
    ),
    (
        "mco.configure.world.invite_codes.expiration.12_hours",
        Some(12 * 60 * 60),
    ),
    (
        "mco.configure.world.invite_codes.expiration.1_day",
        Some(24 * 60 * 60),
    ),
    (
        "mco.configure.world.invite_codes.expiration.7_days",
        Some(7 * 24 * 60 * 60),
    ),
    ("mco.configure.world.invite_codes.expiration.never", None),
];

/// `CommonLinks.BUY_REALMS`.
const BUY_REALMS: &str = "https://aka.ms/BuyJavaRealms";
/// `CommonLinks.EXTEND_REALMS_LINK`.
const EXTEND_REALMS: &str = "https://aka.ms/ExtendJavaRealms";
/// `CommonLinks.REALMS_CONTENT_CREATION`.
const REALMS_CONTENT_CREATION: &str = "https://aka.ms/MinecraftRealmsContentCreator";

/// What a worker thread hands back.
type Job<T> = Arc<Mutex<Option<T>>>;

fn try_spawn<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<Job<T>> {
    let job = Arc::new(Mutex::new(None));
    let out = Arc::clone(&job);
    let started = thread::Builder::new().name("Realms".into()).spawn(move || {
        let result = work();
        if let Ok(mut slot) = out.lock() {
            *slot = Some(result);
        }
    });
    started.inspect_err(|e| log::warn!("Horizon: could not start a Realms worker: {e}"))?;
    Ok(job)
}

fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Job<T> {
    try_spawn(work).unwrap_or_default()
}

fn spawn_request<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, RealmsError> + Send + 'static,
) -> Job<Result<T, RealmsError>> {
    request_job(try_spawn(work))
}

// Screens that block navigation until poll consumes a result need one even when
// the OS refused to start the worker.
fn request_job<T>(
    started: std::io::Result<Job<Result<T, RealmsError>>>,
) -> Job<Result<T, RealmsError>> {
    started.unwrap_or_else(|e| {
        let error = RealmsError::Connectivity(e.to_string());
        Arc::new(Mutex::new(Some(Err(error))))
    })
}

fn take<T>(job: &Job<T>) -> Option<T> {
    job.lock().ok()?.take()
}

/// `RealmsLongRunningMcoTaskScreen`'s running task: the worker's job, the title the
/// screen shows while it runs (`LongRunningTask.getTitle`, updated as the next task
/// starts), and the flag `cancel()` sets (`LongRunningTask.abortTask`, checked
/// between the steps).
#[derive(Clone, Debug)]
pub struct RunningTask {
    job: Job<Result<(), RealmsError>>,
    title: Arc<Mutex<String>>,
    abort: Arc<AtomicBool>,
}

/// `DownloadTask`: the download-info request on a worker (`DownloadTask.run`'s retry loop)
/// and the flag its cancel sets (`LongRunningTask.aborted`).
#[derive(Clone, Debug)]
pub struct DownloadTask {
    job: Job<Result<WorldDownload, RealmsError>>,
    abort: Arc<AtomicBool>,
}

/// `RestoreTask`: `RealmsClient.restoreWorld` on a worker, retried while the service says
/// to wait, and the flag its cancel sets (`LongRunningTask.aborted`).
#[derive(Clone, Debug)]
pub struct RestoreTask {
    job: Job<Result<(), RealmsError>>,
    abort: Arc<AtomicBool>,
}

/// The account Realms may use: the launcher's Microsoft session (it hands one over only for
/// an account that owns the game) while its token is good.
fn session() -> Option<Arc<AuthSession>> {
    auth::current().filter(|s| !s.expired())
}

fn client() -> Option<RealmsClient> {
    session().map(|s| RealmsClient::production(&s))
}

/// The address `/join/pc` gave, checked before it becomes `Action::Connect`: a host name,
/// IPv4 or `[IPv6]` host, then `:` and a port number. A scheme, a path, credentials or a
/// missing port are refused.
pub fn connect_address(address: &str) -> Option<String> {
    let address = address.trim();
    let (host, port, host_ok): (&str, &str, fn(u8) -> bool) =
        if let Some(rest) = address.strip_prefix('[') {
            let (host, port) = rest.split_once("]:")?;
            (host, port, |b| {
                b.is_ascii_hexdigit() || b == b':' || b == b'.'
            })
        } else {
            let (host, port) = address.rsplit_once(':')?;
            (host, port, |b| {
                b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_'
            })
        };
    if host.is_empty() || !host.bytes().all(host_ok) {
        return None;
    }
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    (port != 0).then(|| address.to_owned())
}

/// The world's resource pack the player agreed to download before joining
/// (`GetServerDetailsTask.scheduleResourcePackDownload`): the next connection to `address`
/// takes it as an allowed server pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RealmsPack {
    pub address: String,
    pub id: u128,
    pub url: String,
    pub hash: String,
}

static PENDING_PACK: Mutex<Option<RealmsPack>> = Mutex::new(None);

/// The pack for the connection to `address`, if the Realms screen asked for one.
pub fn take_pending_pack(address: &str) -> Option<RealmsPack> {
    let pack = PENDING_PACK.lock().ok()?.take()?;
    (pack.address == address).then_some(pack)
}

/// `UUID.nameUUIDFromBytes`.
fn name_uuid(bytes: &[u8]) -> u128 {
    let mut h = horizon_protocol::crypto::md5(bytes);
    h[6] = (h[6] & 0x0f) | 0x30;
    h[8] = (h[8] & 0x3f) | 0x80;
    u128::from_be_bytes(h)
}

/// `GetServerDetailsTask.generatePackId`.
pub fn pack_id(server: &RealmServer) -> u128 {
    match &server.minigame_name {
        Some(minigame) => name_uuid(format!("minigame:{minigame}").as_bytes()),
        None => name_uuid(format!("realms:{}:{}", server.name, server.active_slot).as_bytes()),
    }
}

/// `CommonLinks.extendRealms`.
/// `CommonLinks.extendRealms`: the extend page with the subscription and profile, and the
/// `ref` only for the expired-Realm paths (the subscription tab passes NONE).
fn extend_link(server: &RealmServer, profile: u128, expired: bool) -> String {
    match &server.remote_subscription_id {
        None => EXTEND_REALMS.to_owned(),
        Some(sub) => {
            let base = format!("{EXTEND_REALMS}?subscriptionId={sub}&profileId={profile:032x}");
            if expired {
                let reference = if server.expired_trial {
                    "expiredTrial"
                } else {
                    "expiredRealm"
                };
                format!("{base}&ref={reference}")
            } else {
                base
            }
        }
    }
}

/// `RealmsSettingsTab`'s two `EditBox`es both call `setMaxLength(32)`: a refill
/// (`EditBox.setValue`) and typing alike keep at most 32 UTF-16 units.
const SETTINGS_FIELD_MAX_UNITS: usize = 32;

/// `RealmsSettingsTab`'s fields: the name, the description and the region preference,
/// as the player is editing them.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsDraft {
    pub name: String,
    pub description: String,
    /// `RegionSelectionPreference`'s id: [`client::AUTOMATIC_PLAYER`],
    /// [`client::AUTOMATIC_OWNER`] or [`client::MANUAL`].
    pub preference: i32,
    /// The `RealmsRegion`'s `nameId`, while `preference` is `MANUAL`.
    pub region: Option<String>,
    /// The field with the caret: the name (false) or the description (true).
    pub on_description: bool,
    /// The picked distances, once the tier configuration arrived
    /// (`RealmsSettingsTab`'s two `OptionInstance`s; none while it hasn't).
    pub render_distance: Option<i32>,
    pub simulation_distance: Option<i32>,
}

impl SettingsDraft {
    /// The draft the tab opens with (`RealmsSettingsTab.updateData`): a Realm without a
    /// preference has `RegionSelectionPreferenceDto.DEFAULT`, automatic by owner.
    fn of(server: &RealmServer) -> Self {
        let (preference, region) = server.region_selection_preference.as_ref().map_or(
            (client::AUTOMATIC_OWNER, None),
            |p| {
                (
                    p.region_selection_preference,
                    p.preferred_region.clone().filter(|r| !r.is_empty()),
                )
            },
        );
        // `EditBox.setValue` on refill keeps at most the box's 32 UTF-16
        // units, so a longer server name or description opens truncated
        // and saves truncated, exactly as the fields hold it while editing.
        Self {
            name: horizon_client_render::ui::utf16_prefix(&server.name, SETTINGS_FIELD_MAX_UNITS),
            description: horizon_client_render::ui::utf16_prefix(
                &server.motd,
                SETTINGS_FIELD_MAX_UNITS,
            ),
            preference,
            region,
            on_description: false,
            render_distance: None,
            simulation_distance: None,
        }
    }

    fn for_tab(
        server: &RealmServer,
        tier: Option<&Result<RealmTierConfiguration, RealmsError>>,
    ) -> Self {
        let mut draft = Self::of(server);
        if let Some(Ok(config)) = tier {
            draft.set_distances(config);
        }
        draft
    }

    fn set_distances(&mut self, config: &RealmTierConfiguration) {
        self.render_distance = config
            .render_distance
            .as_ref()
            .map(RealmTierRange::current_or_default);
        self.simulation_distance = config
            .sim_distance
            .as_ref()
            .map(RealmTierRange::current_or_default);
    }

    /// The preference as `RegionSelectionPreferenceDto`: the region only for `MANUAL`.
    fn preference_dto(&self) -> RegionSelectionPreferenceDto {
        RegionSelectionPreferenceDto {
            region_selection_preference: self.preference,
            preferred_region: self
                .region
                .clone()
                .filter(|_| self.preference == client::MANUAL),
        }
    }
}

/// `RealmsSettingsTab.save`'s `updatedRenderDistance`/`updatedSimulationDistance`: a distance
/// is sent only when the player changed it and the tier answer lets the service configure it.
fn changed_distance(picked: Option<i32>, range: Option<&RealmTierRange>) -> Option<i32> {
    picked.filter(|picked| range.is_some_and(|range| *picked != range.current_or_default()))
}

/// `RealmsServer.shouldPlayButtonBeActive`: open and unexpired, and this client can play
/// it — the compatibility says compatible or an upgrade, or the player owns the Realm.
fn can_play(server: &RealmServer, me: Option<u128>) -> bool {
    server.is_open()
        && (server.compatibility == "COMPATIBLE"
            || server.compatibility == "NEEDS_UPGRADE"
            || me.is_some_and(|me| server.owned_by(me)))
}

/// `RealmsServer.McoServerComparator` through `RealmsServerList.updateServersList`:
/// uninitialized Realms first, then expired trials, then the player's own Realm, then
/// unexpired before expired, open before closed, and finally the id. (Snapshot realms are
/// not modelled: 26.3 release never lists them.)
fn sort_servers(servers: &mut [RealmServer], owner: Option<&str>) {
    servers.sort_by(|a, b| {
        (b.state == "UNINITIALIZED")
            .cmp(&(a.state == "UNINITIALIZED"))
            .then(b.expired_trial.cmp(&a.expired_trial))
            .then((b.owner.as_deref() == owner).cmp(&(a.owner.as_deref() == owner)))
            .then(a.expired.cmp(&b.expired))
            .then((b.state == "OPEN").cmp(&(a.state == "OPEN")))
            .then(a.id.cmp(&b.id))
    });
}

/// `RealmsSettingsTab.getTranslatableFromPreference`: a manual choice shows its region,
/// the automatic ones their own name.
fn preference_label(preference: i32, region: Option<&str>) -> String {
    let t = crate::lang::get;
    match (preference, region) {
        (client::MANUAL, Some(region)) => {
            client::region_translation_key(region).map_or_else(|| region.to_owned(), t)
        }
        (client::AUTOMATIC_PLAYER, _) => {
            t("realms.configuration.region_preference.automatic_player")
        }
        _ => t("realms.configuration.region_preference.automatic_owner"),
    }
}

/// `RealmsPreferredRegionSelectionScreen.RegionSelectionList`'s rows: automatic by player,
/// automatic by owner, then every region as a manual choice.
fn region_rows(regions: &[RegionDataDto]) -> Vec<(i32, Option<String>)> {
    [
        (client::AUTOMATIC_PLAYER, None),
        (client::AUTOMATIC_OWNER, None),
    ]
    .into_iter()
    .chain(
        regions
            .iter()
            .map(|r| (client::MANUAL, Some(r.region.clone()))),
    )
    .collect()
}

/// `RealmsConfigureWorldScreen`'s tabs, in `MenuTabBar` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigureTab {
    Worlds,
    Players,
    Subscription,
    Settings,
}

impl ConfigureTab {
    /// The tabs in `MenuTabBar` order, which is also their index.
    const ALL: [Self; 4] = [
        Self::Worlds,
        Self::Players,
        Self::Subscription,
        Self::Settings,
    ];
    /// `RealmsWorldsTab.TITLE` and the other tabs' own titles.
    fn title(self) -> &'static str {
        match self {
            Self::Worlds => "mco.configure.worlds.title",
            Self::Players => "mco.configure.world.players.title",
            Self::Subscription => "mco.configure.world.subscription.tab",
            Self::Settings => "mco.configure.world.settings.title",
        }
    }
    /// `RealmsConfigureWorldScreen.init`'s `setTabActiveState(3, !serverData.expired)`: an
    /// expired Realm's settings tab is off (with the expired tooltip).
    fn enabled(self, expired: bool) -> bool {
        self != Self::Settings || !expired
    }
}

/// `StringUtil.isBlank`: Java whitespace plus nonbreaking spaces, but not U+0085.
fn is_blank(text: &str) -> bool {
    text.chars()
        .all(|c| (c.is_whitespace() && c != '\u{85}') || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn player_uuid(player: &PlayerInfo) -> Option<u128> {
    player
        .uuid
        .as_deref()
        .and_then(auth::parse_uuid)
        .filter(|&id| id != 0)
}

/// A configuration screen with no data yet, for an error screen's `nextScreen`
/// (`RealmsConfigureWorldScreen.createErrorScreen` returns the list or the tab it came
/// from); the fetch starters run when it is restored.
fn configure_screen(server: RealmServer, tab: ConfigureTab) -> SubScreen {
    SubScreen::Configure {
        server,
        tab,
        subscription: None,
        subscription_job: None,
        detail: None,
        detail_job: None,
        deleting: None,
        switching_slot: None,
        member_job: None,
        settings: None,
        players_scroll: crate::ui::Scroll::default(),
        tier: None,
        tier_job: None,
        regions: None,
        regions_job: None,
        saving: None,
        error: None,
        job: None,
    }
}

/// `RealmsSettingsTab.isRealmNameValid`: a name that trims to something and has no
/// leading or trailing whitespace.
fn realm_name_valid(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty() && name.len() == trimmed.len()
}

/// `RealmsWorldOptions.getSlotName`: the player's own name, else the empty marker, else
/// "World N" by the slot's number.
fn slot_name(options: &RealmWorldOptions, slot: i32) -> String {
    if !options.slot_name.trim().is_empty() {
        return options.slot_name.clone();
    }
    if options.empty {
        return crate::lang::get("mco.configure.world.slot.empty");
    }
    crate::lang::tr("mco.configure.world.slot", &[&slot])
}

/// `InviteCodeExpiration.closestTo`: the choice nearest the time left on the code.
fn closest_expiration(expiration_millis: i64) -> usize {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let left = (expiration_millis - now).max(0) / 1000;
    let mut best = EXPIRATIONS.len() - 1;
    let mut best_delta = i64::MAX;
    for (i, (_, seconds)) in EXPIRATIONS.iter().enumerate() {
        let Some(seconds) = seconds else { continue };
        let delta = (left - seconds).abs();
        if delta < best_delta {
            best_delta = delta;
            best = i;
        }
    }
    best
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayoutState {
    Loading,
    NoRealms,
    List,
}

#[derive(Clone, Debug)]
pub enum FetchState {
    /// No Microsoft session: nothing is asked of the service.
    Unauthenticated,
    Loading(Job<Result<Vec<RealmServer>, RealmsError>>),
    Loaded(Vec<RealmServer>),
    Error(RealmsError),
}

/// A `RealmsPopups.infoPopupScreen`: Continue or Cancel.
#[derive(Clone, Debug)]
pub enum Popup {
    /// `RealmsMainScreen.leaveClicked`.
    Leave(RealmServer),
    /// `GetServerDetailsTask.resourcePackDownloadConfirmationScreen`.
    ResourcePack { pack: RealmsPack },
    /// `RealmsSubscriptionTab`'s delete question (only offered once the Realm has expired).
    Delete(RealmServer),
    /// `RealmsPlayersTab.PlayerEntry.uninvite`'s confirm (`RealmsConfirmScreen`).
    Uninvite {
        player: PlayerInfo,
        parent: Box<SubScreen>,
    },
    /// `RealmsWorldsTab.switchToFullSlot`'s question, then `RealmsClient.switchSlot`.
    SwitchSlot { server: RealmServer, slot: i32 },
    /// `RealmsWorldsTab.switchToEmptySlot`'s question — the same text as the full slot's —
    /// then `RealmsResetWorldScreen.forEmptySlot`.
    SwitchEmpty { server: RealmServer, slot: i32 },
    /// `RealmsBackupScreen.Entry.restoreClicked`: the warning popup over the backup list,
    /// then `RealmsClient.restoreWorld`.
    RestoreBackup {
        server: RealmServer,
        slot_id: i32,
        backup: Backup,
        /// The list as it was, so the popup can draw it behind (the background screen).
        list: Vec<Backup>,
        selected: Option<usize>,
    },
    /// `RealmsBackupScreen.downloadClicked`: the info popup over the backup list, then
    /// `DownloadTask`.
    DownloadLatest {
        server: RealmServer,
        slot_id: i32,
        /// The list as it was, so the popup can draw it behind (the background screen).
        list: Vec<Backup>,
        selected: Option<usize>,
    },
    /// `checkDownloadSize`'s `warningAcknowledgePopupScreen`: the world is over 5 GiB, OK
    /// starts the download anyway (Escape leaves the download screen idle, as vanilla's
    /// `checked` flag does).
    DownloadOversized {
        server: RealmServer,
        slot_id: i32,
        download: WorldDownload,
        world_name: String,
        /// The download screen under the popup, so its dots keep blinking.
        started: Instant,
    },
    /// `RealmsSettingsTab`'s close question (`RealmsPopups.customPopupScreen` over the
    /// configuration screen): Continue saves and closes, Cancel returns to the tab.
    CloseWorld {
        server: RealmServer,
        settings: SettingsDraft,
        detail: Option<Result<RealmServer, RealmsError>>,
        tier: Option<Result<RealmTierConfiguration, RealmsError>>,
    },
    /// `ConfirmLinkScreen.confirmLink`: a website the screen would open, asked first. The
    /// parent is the screen the answer returns to (`ConfirmLinkScreen`'s `parentScreen`).
    OpenLink {
        url: String,
        parent: Box<SubScreen>,
        /// Where a yes goes; the popup itself when its URL button asked.
        open_parent: Option<Box<SubScreen>>,
    },
    /// `RealmsNotification.InfoPopup.buildScreen`: a `PopupScreen` over the list.
    Notice {
        uuid: String,
        title: String,
        message: String,
        image: Option<String>,
        url: Option<(String, String)>,
    },
}

/// `RealmsResetWorldScreen`'s entry points (`forResetSlot`, `forEmptySlot`, `forNewRealm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetKind {
    /// `forResetSlot`: the world is replaced after a warning; the active slot's.
    Reset,
    /// `forEmptySlot`: the slot has no world yet.
    Empty,
    /// `forNewRealm`: the Realm itself does not exist yet; the reset creates it first
    /// (`RealmCreationTask`).
    NewRealm,
}

impl ResetKind {
    /// The screen's title (`RealmsResetWorldScreen`'s constants).
    fn title(self) -> &'static str {
        match self {
            Self::Reset => "mco.reset.world.title",
            Self::Empty => "mco.configure.world.switch.slot",
            Self::NewRealm => "mco.selectServer.create",
        }
    }
    /// The subtitle, and whether it is the red warning.
    fn subtitle(self) -> (&'static str, bool) {
        match self {
            Self::Reset => ("mco.reset.world.warning", true),
            Self::Empty => ("mco.configure.world.switch.slot.subtitle", false),
            Self::NewRealm => ("mco.selectServer.create.subtitle", false),
        }
    }
    /// `RESET_WORLD_RESET_TASK_TITLE` and `CREATE_WORLD_RESET_TASK_TITLE`.
    fn task_title(self) -> &'static str {
        match self {
            Self::Reset => "mco.reset.world.resetting.screen.title",
            Self::Empty | Self::NewRealm => "mco.create.world.reset.title",
        }
    }
}

/// The four template groups of `RealmsResetWorldScreen`'s grid, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateGroup {
    Normal,
    Adventure,
    Experience,
    Inspiration,
}

/// `RealmsCreateWorldFlow.createWorld`'s target: the reset screen's Generate New World
/// tile asks the title for the Create New World screen, whose settings upload into
/// `slot`.
#[derive(Clone, Debug)]
pub struct CreateWorldRequest {
    pub server: RealmServer,
    pub slot: i32,
    pub kind: ResetKind,
    /// `RealmCreationTask`'s name and description, for `ResetKind::NewRealm`.
    pub creation: Option<(String, String)>,
}

include!("realms/preset_world.rs");

impl TemplateGroup {
    const ALL: [Self; 4] = [
        Self::Normal,
        Self::Adventure,
        Self::Experience,
        Self::Inspiration,
    ];

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|g| *g == self)
            .expect("a group is in ALL")
    }
    /// `RealmsServer.WorldType`'s name: what `fetchWorldTemplates` puts in the path.
    fn world_type(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Adventure => "ADVENTUREMAP",
            Self::Experience => "EXPERIENCE",
            Self::Inspiration => "INSPIRATION",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Normal => "mco.reset.world.template",
            Self::Adventure => "mco.reset.world.adventure",
            Self::Experience => "mco.reset.world.experience",
            Self::Inspiration => "mco.reset.world.inspiration",
        }
    }
}

/// `RealmsSelectWorldTemplateScreen`'s list: one page fetched on a worker, the number of
/// the page after it, and whether it was the last (the list shows each page as it lands).
type TemplatePages = Job<Result<(Vec<WorldTemplate>, i32, bool), RealmsError>>;

#[derive(Clone, Debug)]
pub enum SubScreen {
    Main,
    JoinCode {
        code: String,
        error: Option<String>,
        job: Option<Job<Result<(), RealmsError>>>,
    },
    PendingInvites {
        invites: Option<Result<Vec<PendingInviteDto>, RealmsError>>,
        job: Option<Job<Result<Vec<PendingInviteDto>, RealmsError>>>,
        /// The list's scroll (`ObjectSelectionList`): the port drew what fit before.
        scroll: crate::ui::Scroll,
        /// The clicked row (`ContainerObjectSelectionList`'s selection).
        selected: Option<usize>,
    },
    /// `RealmsBackupScreen`: the Realm's automatic backups.
    Backups {
        server: RealmServer,
        slot_id: i32,
        backups: Option<Result<Vec<Backup>, RealmsError>>,
        list_job: Option<Job<Result<Vec<Backup>, RealmsError>>>,
        /// `RestoreTask` while the restore runs.
        restore_job: Option<RestoreTask>,
        /// `DownloadTask` while it asks the service for the latest world's links.
        download_task: Option<DownloadTask>,
        /// The clicked row (`ContainerObjectSelectionList`'s selection).
        selected: Option<usize>,
        /// The list's scroll (`ContainerObjectSelectionList`).
        scroll: crate::ui::Scroll,
    },
    /// `RealmsDownloadLatestWorldScreen`: the latest world's archive coming down into the
    /// saves folder, with vanilla's bar, percentage, speed and Cancel.
    DownloadLatest {
        server: RealmServer,
        slot_id: i32,
        /// `WorldDownload`: where the world and its resource pack come from.
        download: WorldDownload,
        /// `downloadName`: the name the unpacked world takes (before `FileDownload`'s
        /// clean-up).
        world_name: String,
        /// `checkDownloadSize`'s HEAD: the link's `Content-Length`, run once.
        size_job: Option<Job<u64>>,
        progress: Arc<download::DownloadProgress>,
        job: Option<Job<Result<(), download::DownloadError>>>,
        error: Option<download::DownloadError>,
        /// The worker answered (done or failed): Cancel gives way to Done.
        done: bool,
        /// When the screen opened: the dots' blink (`tickCount / 10` at 20 ticks a second).
        started: Instant,
        /// `previousWrittenBytes`/`previousTimeSnapshot`/`bytesPersSecond`: the written
        /// bytes, when they were sampled, and the last rate, sampled every 20 ticks.
        speed: std::cell::Cell<(u64, Instant, u64)>,
    },
    /// `RealmsBackupInfoScreen`: one backup's changed metadata.
    BackupInfo {
        server: RealmServer,
        slot_id: i32,
        backup: Backup,
        /// The list it came from, so Back returns to it as it was (`lastScreen`).
        list: Vec<Backup>,
        selected: Option<usize>,
        list_scroll: crate::ui::Scroll,
        scroll: crate::ui::Scroll,
    },
    Configure {
        server: RealmServer,
        tab: ConfigureTab,
        /// `RealmsClient.subscriptionFor` on a worker, then its answer (the subscription tab).
        subscription: Option<Result<Subscription, RealmsError>>,
        subscription_job: Option<Job<Result<Subscription, RealmsError>>>,
        /// `RealmsClient.getOwnRealm` on a worker, then its answer (the slots and players).
        detail: Option<Result<RealmServer, RealmsError>>,
        detail_job: Option<Job<Result<RealmServer, RealmsError>>>,
        /// `RealmsClient.deleteRealm` on a worker, from the subscription tab's question.
        deleting: Option<Job<Result<(), RealmsError>>>,
        /// `RealmsClient.switchSlot` from the Worlds tab's question.
        switching_slot: Option<Job<Result<(), RealmsError>>>,
        /// `RealmsClient.op`/`deop` returns the complete operator roster.
        member_job: Option<Job<Result<client::Ops, RealmsError>>>,
        /// The settings tab's editable fields, once the tab has been opened.
        settings: Option<SettingsDraft>,
        /// The players tab's list scroll (`InvitedObjectSelectionList`).
        players_scroll: crate::ui::Scroll,
        /// `RealmsClient.getRealmTierConfiguration`, then its answer: the settings tab's
        /// distance sliders (`tierConfigurationFetched` keeps it to one fetch).
        tier: Option<Result<RealmTierConfiguration, RealmsError>>,
        tier_job: Option<Job<Result<RealmTierConfiguration, RealmsError>>>,
        /// `RealmsClient.preferredRegions` for the region preference screen.
        regions: Option<Result<Vec<RegionDataDto>, RealmsError>>,
        regions_job: Option<Job<Result<Vec<RegionDataDto>, RealmsError>>>,
        /// `RealmsClient.updateConfiguration` on a worker.
        saving: Option<Job<Result<(), RealmsError>>>,
        error: Option<String>,
        /// `RealmsClient.open`/`close` on a worker.
        job: Option<Job<Result<(), RealmsError>>>,
    },
    /// `RealmsSlotOptionsScreen`: the active slot's name and world options.
    SlotOptions {
        server: RealmServer,
        slot: RealmSlot,
        name: String,
        difficulty: usize,
        game_mode: usize,
        force_game_mode: bool,
        spawn_protection: i32,
        /// `RealmsClient.updateSlot` on a worker.
        job: Option<Job<Result<(), RealmsError>>>,
        error: Option<String>,
    },
    /// `RealmsPreferredRegionSelectionScreen`: the region preference list.
    RegionPreference {
        server: RealmServer,
        /// The settings tab's draft, which Done writes the choice back to.
        settings: SettingsDraft,
        regions: Vec<RegionDataDto>,
        /// The highlighted row: `(preference, region)`.
        selected: Option<(i32, Option<String>)>,
        /// The list's scroll (`ObjectSelectionList`): the rows can outgrow the screen.
        scroll: crate::ui::Scroll,
        /// The settings tab's data, carried back so its save can run at once.
        detail: Option<Result<RealmServer, RealmsError>>,
        tier: Option<Result<RealmTierConfiguration, RealmsError>>,
    },
    /// `RealmsInviteCodesScreen`: the Realm's shareable codes.
    InviteCodes {
        server: RealmServer,
        codes: Option<Result<Vec<InviteCode>, RealmsError>>,
        list_job: Option<Job<Result<Vec<InviteCode>, RealmsError>>>,
        /// `createInviteCode` on a worker.
        job: Option<Job<Result<(), RealmsError>>>,
        error: Option<String>,
        /// The highlighted row (`InviteCodeSelectionList`).
        selected: Option<usize>,
    },
    /// `RealmsEditInviteCodeScreen`: one code's active flag and expiration.
    EditCode {
        server: RealmServer,
        code: InviteCode,
        active: bool,
        /// `EXPIRATIONS`' index.
        expiration: usize,
        job: Option<Job<Result<(), RealmsError>>>,
        error: Option<String>,
    },
    /// `RealmsInviteScreen`: a name to invite to the Realm.
    Invite {
        server: RealmServer,
        /// The invited players as the tab had them (the duplicate check).
        players: Vec<PlayerInfo>,
        name: String,
        /// `RealmsClient.invite` on a worker, then the players.
        job: Option<Job<Result<Vec<PlayerInfo>, RealmsError>>>,
        error: Option<String>,
    },
    /// `RealmsResetWorldScreen`: the 3x2 tiles that replace the slot's world.
    ResetWorld {
        server: RealmServer,
        slot: i32,
        kind: ResetKind,
        /// `RealmCreationTask`'s name and description, for `ResetKind::NewRealm`.
        creation: Option<(String, String)>,
        /// `init`'s fetcher: page 1 of each group's templates, in `TemplateGroup::ALL`'s order.
        templates: Option<[Result<WorldTemplateList, RealmsError>; 4]>,
        job: Option<Job<[Result<WorldTemplateList, RealmsError>; 4]>>,
        /// The template reset (`ResettingTemplateWorldTask`) while it runs, then its answer.
        reset: Option<RunningTask>,
        error: Option<String>,
    },
    /// `RealmsSelectWorldTemplateScreen`: a world type's templates, a page at a time.
    TemplateList {
        server: RealmServer,
        slot: i32,
        kind: ResetKind,
        /// `RealmCreationTask`'s name and description, for `ResetKind::NewRealm`.
        creation: Option<(String, String)>,
        /// `None` for the minigame list, which switches the Realm instead of resetting it.
        group: Option<TemplateGroup>,
        templates: Vec<WorldTemplate>,
        selected: Option<usize>,
        scroll: crate::ui::Scroll,
        job: Option<TemplatePages>,
        /// `SwitchMinigameTask` on a worker, from the minigame list's Select.
        select: Option<RunningTask>,
        /// `Entry.websiteButton`/`trailerButton` as drawn: (row, rect, trailer) — the
        /// click needs the row's version width, which only the draw measures.
        icons: std::cell::RefCell<Vec<(usize, [f32; 4], bool)>>,
        error: Option<String>,
    },
    /// `RealmsCreateRealmScreen`: the name and description of a Realm the service made
    /// but has not been set up yet (`RealmsMainScreen.ServerEntry.createUnitializedRealm`).
    CreateRealm {
        server: RealmServer,
        name: String,
        description: String,
        /// The field with the caret: the name (false) or the description (true).
        on_description: bool,
        error: Option<String>,
    },
    /// `RealmsSelectFileToUploadScreen`: the local worlds an upload can pick.
    UploadSelect {
        server: RealmServer,
        slot: i32,
        kind: ResetKind,
        /// `RealmCreationTask`'s name and description, for `ResetKind::NewRealm`.
        creation: Option<(String, String)>,
        worlds: Vec<crate::title::WorldEntry>,
        selected: Option<usize>,
        scroll: crate::ui::Scroll,
        /// The search box's text (`WorldSelectionList.updateFilter`).
        query: String,
    },
    /// `RealmsUploadScreen`: the pack and the body on a worker, its numbers and its answer.
    Uploading {
        server: RealmServer,
        slot: i32,
        world: crate::title::WorldEntry,
        progress: Arc<upload::UploadProgress>,
        job: Option<Job<Result<(), upload::UploadError>>>,
        error: Option<upload::UploadError>,
        /// The worker answered (done or failed): Cancel gives way to Done.
        done: bool,
        /// When the screen opened: the dots' blink (`tickCount / 10` at 20 ticks a second).
        started: Instant,
    },
    /// `RealmsCreateWorldFlow.createWorld`: the temporary world the Create New World
    /// screen described is packed and uploaded, under `AlertScreen`
    /// (`mco.create.world.reset.title`) with Cancel.
    CreateWorldUpload {
        request: CreateWorldRequest,
        progress: Arc<upload::UploadProgress>,
        job: Option<Job<Result<(), upload::UploadError>>>,
    },
    /// `RealmsPdpScreen`: the product page behind Add Realm, its picture rows and scroll.
    AddRealm {
        scroll: crate::ui::Scroll,
        /// The list's drawn height, measured in [`Screen::draw`] and read by the wheel.
        content: std::cell::Cell<f32>,
        /// The rows as last drawn, in scroll order: the click needs the heights the
        /// wrapped text gave them.
        rows: std::cell::RefCell<Vec<[f32; 4]>>,
        /// `RealmsClient.trialAvailable` (`RealmsDataFetcher.trialAvailabilityTask`): the
        /// header's trial note is shown only when this says yes.
        trial: bool,
        trial_job: Option<Job<Result<bool, RealmsError>>>,
    },
    Popup(Popup),
    /// `RealmsLongRunningMcoTaskScreen` running `GetServerDetailsTask`: the join request is on
    /// a worker (`joining`); an error stays on screen with a Back button.
    Connecting {
        server: RealmServer,
        error: Option<String>,
        /// `GetServerDetailsTask.lastScreen`: where a 6002 answer returns
        /// (`RealmsTermsScreen`'s Disagree and Escape).
        last: Box<SubScreen>,
    },
    /// `RealmsTermsScreen`: a new account must agree to the Realms terms before its first
    /// join (the service answers 6002).
    Terms {
        server: RealmServer,
        last: Box<SubScreen>,
        /// `RealmsClient.agreeToTos` on a worker; the join runs again when it succeeds.
        agree: Option<Job<Result<(), RealmsError>>>,
    },
    /// `RealmsGenericErrorScreen`: a service failure replaces the screen; OK and Escape
    /// return to `next` (`nextScreen`).
    Error {
        /// `mco.errorMessage.realmsService.realmsError` with the code, or the title itself.
        title: String,
        /// The error's message, drawn in the -2142128 blue.
        detail: String,
        next: Box<SubScreen>,
    },
}

/// The join request on its worker, and its abort flag (`LongRunningTask.aborted`).
type Joining = (Job<Result<RealmAddress, RealmsError>>, Arc<AtomicBool>);

#[derive(Clone, Debug)]
pub struct Screen {
    pub state: FetchState,
    pub subscreen: SubScreen,
    pub selected: Option<usize>,
    pub joining: Option<Joining>,
    /// Leaving a Realm (`RealmsMainScreen.leaveServer`): the list reloads when it's done.
    leaving: Option<Job<Result<(), RealmsError>>>,
    pub last_click: Option<(usize, SystemTime)>,
    /// The game's `saves` folder: `RealmsSelectFileToUploadScreen` lists it
    /// (`minecraft.gameDirectory`'s `saves`).
    saves: Option<PathBuf>,
    /// `RealmsNewsManager`: the page the header's news button opens, and whether it has
    /// not been read yet (vanilla keeps the read link in `realms_persistence.json`).
    news_link: Option<String>,
    news_job: Option<Job<Result<Option<String>, RealmsError>>>,
    news_unread: bool,
    /// `RealmsHeader`'s pending-invite count for the invite button's badge
    /// (`numberOfPendingInvites`).
    pending_invites: u32,
    pending_invites_job: Option<Job<Result<Vec<PendingInviteDto>, RealmsError>>>,
    /// `RealmsHeader.createLayout`'s join button width, measured in the draw (text plus 16,
    /// at most half of the 308 content the logo leaves).
    join_width: std::cell::Cell<f32>,
    /// The product page's selected row (`ObjectSelectionList.getSelected`).
    pub(crate) pdp_row: Option<usize>,
    /// The last click took a product-page row (`ObjectSelectionList.mouseClicked`): the
    /// keyboard focus moves to the list.
    list_clicked: bool,
    /// `ConfirmLinkScreen`'s three buttons as last drawn (`Choice::new` lays them out from
    /// the message's width).
    link_buttons: std::cell::Cell<[(f32, f32); 3]>,
    /// `RealmsTermsScreen`'s terms link as last drawn: its hit box follows the text's
    /// rendered width (`extractRenderState`'s `onLink`).
    terms_link: std::cell::Cell<[f32; 4]>,
    /// `RealmsMainScreen.notifications`: the service's messages; the first `visitUrl`
    /// becomes the list's top entry (`NotificationMessageEntry`).
    notifications: Vec<RealmsNotification>,
    notifications_job: Option<Job<Result<Vec<RealmsNotification>, RealmsError>>>,
    /// `handledSeenNotifications`: the ones `notifications/seen` answered for.
    handled_seen: Vec<String>,
    /// `notifications/dismiss` on a worker.
    dismiss_job: Option<Job<Result<(), RealmsError>>>,
    /// `NotificationMessageEntry`'s open button, then its dismiss cross, as last drawn; and
    /// the entry's height. The click needs the wrapped text's height.
    notice_rects: std::cell::Cell<[[f32; 4]; 2]>,
    notice_height: std::cell::Cell<f32>,
    /// `PopupScreen`'s two buttons as last drawn: OK, then the URL button.
    notice_buttons: std::cell::Cell<[[f32; 4]; 2]>,
    /// `PopupScreen`'s Continue and Cancel as last drawn (`buildButtonRow`'s geometry,
    /// which the message's wrapped height decides).
    popup_buttons: std::cell::Cell<[[f32; 4]; 2]>,
    /// The main list's scroll (`ObjectSelectionList`): the port drew what fit before.
    main_scroll: crate::ui::Scroll,
    /// The subscription tab's Extend and Delete button tops, as the draw laid the
    /// column out (`RealmsSubscriptionTab`'s centred stack).
    subscription_buttons: std::cell::Cell<(f32, f32)>,
    players_list: players_list::PlayersList,
    /// The original configuration page behind Invite and the invite-code flow.
    players_parent: Option<Box<SubScreen>>,
    /// `RealmsBackupScreen.Entry`'s Changes/Restore buttons as last drawn.
    backup_row_buttons: std::cell::RefCell<Vec<([f32; 4], u8)>>,
    /// The settings tab's `ScrollableLayout`: the column is taller than the tab area on
    /// short windows (vanilla scrolls it).
    settings_scroll: crate::ui::Scroll,
    /// The settings tab's held distance slider (`AbstractSliderButton.dragging`): 0 for
    /// render distance, 1 for simulation distance.
    settings_slider: Option<usize>,
    /// The other held sliders: 1 the slot options' spawn protection, 2 the edit-code
    /// expiration.
    other_slider: Option<u8>,
    /// A button press that has to wait for the settings tab's save (`Play`, the open/close
    /// toggle): `RealmsConfigureWorldScreen` saves an active tab before either runs.
    after_save: Option<AfterSave>,
    /// `RealmsConfigureWorldScreen.stateChanged`: a save, slot change or
    /// invite landed while configuring, so closing to the list resets it
    /// (`RealmsMainScreen.resetScreen`) instead of waiting for the poll.
    configure_changed: bool,
    /// Settings saves still in flight when their configure screen closed
    /// (`saveSettings` is synchronous in vanilla, so its `stateChanged`
    /// precedes the close): the list reads again when it lands, instead of
    /// racing the save with an immediate read.
    pending_saves: Vec<Job<Result<(), RealmsError>>>,
    /// `RealmsMainScreen.redirectToPdpIfNoRealms`: opened from the title screen, the first
    /// empty server list opens the product page.
    redirect_to_pdp: bool,
    /// `mco.template.select.none`'s link segment as last drawn: the empty template list's
    /// link to the content-creation page.
    template_link_rect: std::cell::Cell<[f32; 4]>,
    /// `RealmsMainScreen.trialAvailable`: the Add Realm button reads "free trial" and the
    /// product page offers "Try for free".
    trial: bool,
    trial_job: Option<Job<Result<bool, RealmsError>>>,
    /// `RealmsDataFetcher.liveStatsTask`: each Realm's online players (`getLiveStats`).
    live_players: std::collections::HashMap<i64, Vec<String>>,
    live_job: Option<Job<Result<std::collections::HashMap<i64, Vec<String>>, RealmsError>>>,
    /// `RealmsDataFetcher`'s periods: the server list every 60 s, pending invites every
    /// 10 s, news and notifications every 300 s.
    last_list_refresh: Instant,
    last_pending_refresh: Instant,
    last_news_refresh: Instant,
    /// The region list answered with the region button's press waiting: open the
    /// preference screen then (`RealmsConfigureWorldScreen.init` fetches it up front).
    region_screen_requested: bool,
    /// `RealmsTextureManager`'s world-template pictures, decoded to the 64x64
    /// `horizon/world-iconN` slots, by `(template id, image length)`.
    template_images: std::cell::RefCell<std::collections::HashMap<String, Option<Vec<u8>>>>,
    /// `RealmsSelectFileToUploadScreen`'s world icons: `icon.png` decoded, cached by the
    /// file's modified time (the same cache the title world list uses).
    world_icons: std::cell::RefCell<
        std::collections::HashMap<std::path::PathBuf, (SystemTime, Option<Vec<u8>>)>,
    >,
    /// `RealmsUtil.extractPlayerFace`: the profile resolver and skin downloader the
    /// title screen otherwise has none of (`Game` keeps its own for the tab list).
    skin_workers: SkinWorkers,
    /// The 64x64 face of each downloaded skin, by its skin location.
    skin_faces: std::cell::RefCell<std::collections::HashMap<String, Vec<u8>>>,
}

/// The title screen's own skin resolution workers (§`RealmsUtil.extractPlayerFace`).
/// Shared through `Arc` because `Screen` is cloned; `Debug` is a placeholder because the
/// resolver and downloader hold threads and files, not printable state.
#[derive(Clone)]
struct SkinWorkers {
    profiles: std::sync::Arc<std::sync::Mutex<crate::skins::Resolver>>,
    downloads: std::sync::Arc<std::sync::Mutex<crate::skins::Downloader>>,
}

impl std::fmt::Debug for SkinWorkers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkinWorkers").finish_non_exhaustive()
    }
}

/// `RealmsSettingsTab.save`'s callers: the settings are written before the action runs.
#[derive(Clone, Debug)]
enum AfterSave {
    /// `RealmsConfigureWorldScreen`'s Play: `onClose()` saves, then joins.
    Play(RealmServer),
    /// The open/close toggle: save, then `openTheWorld(false)`/`closeTheWorld()`.
    Close(i64),
    Open(i64),
}

pub enum Outcome {
    None,
    Back,
    Connect(String),
    OpenUri(String),
    /// `KeyboardHandler.setClipboard` for the title's own clipboard.
    Copy(String),
    /// `RealmsResetWorldScreen`'s Generate New World tile: `RealmsCreateWorldFlow`
    /// opens Create World and uploads the world it describes.
    CreateWorld(CreateWorldRequest),
}

impl Default for Screen {
    fn default() -> Self {
        Self::new()
    }
}

/// `GetServerDetailsTask.fetchServerAddress`: up to 40 tries, waiting `Retry-After` between
/// them; an abort stops it.
fn fetch_address(
    client: &RealmsClient,
    realm_id: i64,
    aborted: &AtomicBool,
) -> Result<RealmAddress, RealmsError> {
    for _ in 0..40 {
        if aborted.load(Ordering::Relaxed) {
            return Err(RealmsError::Timeout);
        }
        match client.join_world(realm_id) {
            Err(RealmsError::Retry(seconds)) => {
                let until = Instant::now() + Duration::from_secs(seconds.min(60));
                while Instant::now() < until && !aborted.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                }
            }
            other => return other,
        }
    }
    Err(RealmsError::Timeout)
}

/// `RealmsCreateWorldFlow.createWorld`'s worker: `createTemporaryWorldFolder`, then
/// `RealmCreationTask` → `SwitchSlotTask` → `packAndUpload`, as an upload's worker does.
fn upload_created_world(
    client: &RealmsClient,
    server: &RealmServer,
    slot: i32,
    creation: Option<&(String, String)>,
    world: &CreatedWorld,
    progress: &upload::UploadProgress,
) -> Result<(), upload::UploadError> {
    let dir = create_temporary_world(world).map_err(upload::UploadError::Failed)?;
    let result = (|| {
        if let Some((name, description)) = creation {
            client
                .initialize_realm(server.id, name, description)
                .map_err(|e| upload::UploadError::Failed(e.text()))?;
        }
        if slot != server.active_slot {
            client
                .switch_slot(server.id, slot)
                .map_err(|e| upload::UploadError::Failed(e.text()))?;
        }
        // `RealmsWorldOptions.createFromSettings`: the world's own settings, the game's
        // version as the world version.
        let options = RealmWorldOptions {
            spawn_protection: 0,
            force_game_mode: false,
            difficulty: i32::from(world.level.difficulty_id()),
            game_mode: if world.level.creative { 1 } else { 0 },
            slot_name: world.level.name.clone(),
            version: crate::save::VERSION_NAME.into(),
            compatibility: "UNVERIFIABLE".into(),
            template_id: -1,
            template_image: None,
            empty: false,
        };
        let realm_slot = RealmSlot {
            slot_id: slot,
            options,
            settings: vec![RealmSetting {
                name: "hardcore".into(),
                value: world.level.hardcore.to_string(),
            }],
        };
        upload::upload_world(client, server.id, &realm_slot, &dir, progress)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// `RealmsCreateWorldFlow.createTemporaryWorldFolder`: level.dat as
/// `WorldData.createTag(null)` writes it (no `singleplayer_uuid`), the world generation
/// and game rules, and the Create World screen's data packs moved into the world. No
/// chunks: the Realm generates them when the world first opens.
fn create_temporary_world(world: &CreatedWorld) -> std::result::Result<PathBuf, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "horizon-realms-world-upload-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let result = (|| {
        let mut level = world.level.clone();
        level.data_packs = Some(world.data_packs.clone());
        level.write_upload(&dir).map_err(|e| e.to_string())?;
        crate::save::write_world_gen_settings_with(
            &dir,
            level.seed,
            world.world_gen,
            world.flat_settings.clone(),
            world.single_biome.as_deref(),
            world.dimensions.clone(),
        )
        .map_err(|e| e.to_string())?;
        if let Some(pack_dir) = &world.pack_dir {
            // `Files.move(tempDataPackDir, worldFolder.resolve("datapacks"))`; the
            // Create World screen's temporary folder is gone afterwards.
            crate::datapack::install(pack_dir, &dir)?;
            let _ = std::fs::remove_dir_all(pack_dir);
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(dir),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e)
        }
    }
}

/// `RealmsSelectWorldTemplateScreen.fetchTemplates`: one page at a time; the list shows it
/// as it arrives and the screen chains the next page until the last or an empty one.
fn fetch_template_page(
    client: &RealmsClient,
    world_type: &str,
    page: i32,
    page_size: i32,
) -> Result<(Vec<WorldTemplate>, i32, bool), RealmsError> {
    let answer = client.fetch_world_templates(page, page_size, world_type)?;
    let empty = answer.templates.is_empty();
    Ok((
        answer.templates,
        page + 1,
        empty || last_template_page(answer.page, answer.size, answer.total),
    ))
}

/// `WorldTemplatePaginatedList.isLastPage`.
fn last_template_page(page: i32, size: i32, total: i32) -> bool {
    page > 0 && size > 0 && total > 0 && page * size >= total
}

#[cfg(test)]
mod tests;
