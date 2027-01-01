//! Title, world selection and world creation screens (TitleScreen,
//! SelectWorldScreen, CreateWorldScreen layouts), drawn as HUD quads.
#[path = "title/preset_buttons.rs"]
mod preset_buttons;
use crate::{
    dialog_screen::BOX,
    game_rules_screen::{Exit, RulesScreen},
    hud::{HudAtlas, HudBatch, rgba},
    lang,
    save::{Level, SessionLock},
    text::{Text, format_translation},
};
use horizon_core::random::RandomSource;
use horizon_world::datafix::world_upgrader::{self, WorldUpgrader};
pub(crate) use splash::choose_splash;
use splash::{rolls_user_splash, splash_lines};
use std::path::{Path, PathBuf};
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, mpsc},
};

mod buffet;
mod confirm_experiments;
mod create_world;
mod datapack_failure;
mod draw;
mod edit_world;
mod experiments;
mod flat;
mod graphics_api;
mod missing_biome_regions;
mod missing_mods;
mod onboarding;
pub mod preset_editors;
mod splash;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod title_request_tests;
pub mod world_folder;
pub mod world_management;
#[cfg(test)]
mod world_request_tests;
mod world_toast;
pub use buffet::State as BuffetEditor;
pub use create_world::{DIFFICULTIES, WorldOptions};
pub use flat::{FlatLayer, FlatSettings, State as FlatEditor};
pub use onboarding::Onboarding;
use world_toast::WorldToast;

/// SelectWorldScreen's `HeaderAndFooterLayout(8 + 9 + 8 + 20 + 4, 60)`.
const LIST_TOP: f32 = 49.0;
const LIST_BOTTOM: f32 = 60.0;
const ROW_HEIGHT: f32 = 36.0;
const ROW_WIDTH: f32 = 270.0;

mod click;
mod input;
mod logo;
mod narration;
mod navigation;
mod worlds;

use input::{EDIT_NAME, FLAT_SHARE, SEARCH, WORLD_NAME, WORLD_SEED};
use logo::{draw_logo, fade_vertices_since};
pub(crate) use narration::narration_text;
use navigation::account_status;
pub use navigation::apply_fetched_account_properties;
#[cfg(any(test, feature = "test-account-status"))]
pub use navigation::{clear_account_status_for_test, set_account_status_for_test};
use worlds::{
    GRAY, edit_top, recover_buttons_top, recover_info, world_info, world_narration,
    world_request_text,
};
pub(crate) use worlds::{confirm_top, world_request_layout, world_request_offset};
pub use worlds::{experimental_flag, is_save_folder, list_worlds, parse_seed, world_request_entry};

struct Edition3d {
    main_secs: f32,
    yaw_deg: f32,
    pitch_deg: f32,
    last_frame: Option<std::time::Instant>,
    last_upload: Option<std::time::Instant>,
    uploaded: Option<(u64, u64, f32, f32, f32)>,
    rust_seed: u64,
    rust_texture: Option<(u64, crate::title_edition::RustTexture)>,
    scratch: crate::title_edition::Scratch,
}

impl Default for Edition3d {
    fn default() -> Self {
        Self {
            main_secs: 0.0,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            last_frame: None,
            last_upload: None,
            uploaded: None,
            rust_seed: crate::title_edition::runtime_seed(),
            rust_texture: None,
            scratch: crate::title_edition::Scratch::default(),
        }
    }
}

/// `OptimizeWorldScreen.DIMENSION_COLORS`.
fn dimension_color(level: &str) -> u32 {
    match level {
        world_upgrader::OVERWORLD => rgba(0x33, 0x66, 0x22, 255),
        world_upgrader::NETHER => rgba(0x66, 0x44, 0x33, 255),
        world_upgrader::END => rgba(0x77, 0x88, 0x55, 255),
        _ => rgba(0xdd, 0xdd, 0xdd, 255),
    }
}

/// English text of the status keys `UpgradeStatusTranslator` returns.
pub fn status_fallback(key: &str) -> &'static str {
    match key {
        "optimizeWorld.stage.failed" => "Failed! :(",
        "optimizeWorld.stage.upgrading.chunks" => "Upgrading all chunks...",
        "optimizeWorld.stage.upgrading.entities" => "Upgrading all entities...",
        "optimizeWorld.stage.upgrading.poi" => "Upgrading all points of interest...",
        "optimizeWorld.stage.finished.chunks" => "Finishing up upgrading chunks...",
        "optimizeWorld.stage.finished.entities" => "Finishing up upgrading entities...",
        "optimizeWorld.stage.finished.poi" => "Finishing up upgrading points of interest...",
        _ => "Counting chunks...",
    }
}

fn warning_top(h: f32, lines: usize) -> f32 {
    ((h.ceil() - 102.0 - lines as f32 * 9.0) / 2.0).floor()
}

fn translate(key: &str, fallback: &str, args: &[&dyn std::fmt::Display]) -> String {
    let args: Vec<Text> = args
        .iter()
        .map(|arg| Text::literal(arg.to_string()))
        .collect();
    format_translation(&lang::get_or(key, fallback), &args).plain()
}

/// Why `WorldOpenFlows.askForBackup` asks before a world opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StemIssue {
    /// `WorldOptions.isOldCustomizedWorld`.
    Customized,
    /// A `worldGenSettingsLifecycle` that is not stable.
    Experimental,
}

static SKIP_EXPERIMENTAL_WARNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The part of the window's width each side's round corners take (`set_side_inset`), as bits.
static SIDE_INSET: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Keeps the texts in the title screens' corners this part of the window's width further from its
/// sides than vanilla's 2 pixels: a phone's screen is rounded there. 0 unless set.
pub fn set_side_inset(part: f32) {
    SIDE_INSET.store(part.to_bits(), std::sync::atomic::Ordering::Relaxed);
}
/// `set_side_inset` in a GUI `width` wide, in whole GUI pixels.
fn side_inset(width: f32) -> f32 {
    (f32::from_bits(SIDE_INSET.load(std::sync::atomic::Ordering::Relaxed)) * width).ceil()
}

/// `--no-experimental-warning`: opening a world with experimental settings skips both the
/// "not supported" question and its backup prompt. Off by default (vanilla behaviour); a
/// title built after this call follows it. Customized worlds, file fixes and downgrades
/// still ask.
pub fn set_skip_experimental_warning(skip: bool) {
    SKIP_EXPERIMENTAL_WARNING.store(skip, std::sync::atomic::Ordering::Relaxed);
}

fn skip_experimental_warning() -> bool {
    SKIP_EXPERIMENTAL_WARNING.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldEntry {
    pub folder: String,
    pub name: String,
    /// `GameType`: 0 survival, 1 creative, 2 adventure, 3 spectator.
    pub game_mode: i32,
    pub hardcore: bool,
    pub modified: std::time::SystemTime,
    pub commands: bool,
    pub version: String,
    /// `LevelSummary.isLocked`: another running copy has the world open.
    pub locked: bool,
    /// McRegion saves require conversion in an older game before Anvil can read them.
    pub manual_conversion: bool,
    /// `LevelSummary.CorruptedLevelSummary`: level.dat did not read, so the row
    /// only knows its folder and offers recovery instead of play.
    pub corrupted: bool,
    /// `LevelSummary.isCompatible` false: the saved game version's name, for a world
    /// from another series.
    pub incompatible: Option<String>,
    /// `LevelSummary.requiresFileFixing`: opening the world upgrades its files first.
    pub file_fixing: bool,
    /// `BackupStatus.DOWNGRADE`: a newer version saved the world.
    pub downgrade: bool,
    /// `LevelSummary.isExperimental`: an experimental feature flag is enabled.
    pub experimental: bool,
}
impl WorldEntry {
    /// Whether `other` is the same save as this one: its folder, and the level data that names and dates it
    /// (name, version, storage format, modified time, game mode, hardcore, corrupted). Play's own state
    /// (locked, files to fix) is not part of it.
    pub fn is_same_save(&self, other: &WorldEntry) -> bool {
        self.folder == other.folder
            && self.name == other.name
            && self.modified == other.modified
            && self.game_mode == other.game_mode
            && self.hardcore == other.hardcore
            && self.version == other.version
            && self.manual_conversion == other.manual_conversion
            && self.corrupted == other.corrupted
    }
    /// `LevelSummary.isCompatible`: the saved series is this build's.
    fn compatible(&self) -> bool {
        self.incompatible.is_none()
    }
    /// `LevelSummary.isDisabled`.
    fn disabled(&self) -> bool {
        self.locked || self.manual_conversion || !self.compatible()
    }
    /// `LevelSummary.primaryActionActive`: a corrupted world offers recovery.
    fn can_play(&self) -> bool {
        self.corrupted || !self.disabled()
    }
    /// `LevelSummary.canEdit` and `canRecreate`.
    fn can_edit(&self) -> bool {
        !self.corrupted && !self.disabled() && !self.file_fixing
    }
    /// `BackupStatus.shouldBackup`: the world needs its files fixed or comes from
    /// a newer version.
    fn should_backup(&self) -> bool {
        self.file_fixing || self.downgrade
    }
    /// `CorruptedLevelSummary`: named after its folder, nothing else known.
    fn corrupted(folder: String, modified: std::time::SystemTime) -> Self {
        Self {
            name: folder.clone(),
            folder,
            game_mode: 0,
            hardcore: false,
            modified,
            commands: false,
            version: String::new(),
            locked: false,
            manual_conversion: false,
            corrupted: true,
            incompatible: None,
            file_fixing: false,
            downgrade: false,
            experimental: false,
        }
    }
}
/// The AlertScreen an `Error` shows in place of the access failure.
#[derive(Clone, Copy, Debug)]
pub enum Alert {
    /// The red `selectWorld.incompatible.title`.
    Incompatible,
    /// `selectWorld.recreate.error.title`.
    Recreate,
    /// `symlink_warning.title.world`
    /// (`NoticeWithLinkScreen.createWorldSymlinkWarningScreen`).
    Symlink,
    /// `ErrorScreen` over `selectWorld.unable_to_load`: the saves folder does not read.
    SavesFolder,
}
#[derive(Clone, Debug)]
pub enum Mode {
    Main,
    Select {
        worlds: Vec<WorldEntry>,
        selected: Option<usize>,
    },
    Create {
        name: String,
        seed: String,
        creative: bool,
        focus: u8,
        options: WorldOptions,
    },
    Edit {
        world: WorldEntry,
        name: String,
        focused: bool,
        /// The installed mods' biome regions differ from the world's (`edit_world`).
        adopt_regions: bool,
    },
    Backup {
        world: WorldEntry,
    },
    /// BackupConfirmScreen over a world whose file fixes are due, or, with `downgrade`
    /// (the saved version's name), over a world saved by a newer version.
    BackupBeforeUpgrade {
        world: WorldEntry,
        downgrade: Option<String>,
        /// With neither of the above: `WorldOpenFlows.askForBackup` over a customized or
        /// experimental world (`openWorldCheckWorldStemCompatibility`).
        stem: Option<StemIssue>,
    },
    /// EditWorldScreen's Optimize World: BackupConfirmScreen with the Erase Cached Data box.
    OptimizeConfirm {
        world: WorldEntry,
        /// The Edit World screen's name field, restored by Cancel.
        name: String,
        erase_cache: bool,
    },
    /// `OptimizeWorldScreen`: the progress of `Title.optimize`.
    Optimize {
        world: WorldEntry,
    },
    /// `openWorldCheckDiskSpace`'s ConfirmScreen: little space is left on the device.
    LowDiskSpace {
        world: WorldEntry,
    },
    /// `WorldOpenFlows.confirmWorldCreation`'s ConfirmScreen over Create New World: the world
    /// would be created with experimental features. `create` is the Create New World screen
    /// that Yes creates from and No returns to.
    ConfirmCreation {
        create: Box<Mode>,
    },
    /// A native mod's `request_world`, asked of the player before anything opens: Yes goes through
    /// Play's own checks (`play_from`) when the save is still the one shown, otherwise it is asked again with
    /// the save as it is now; No or Escape returns to the main page with nothing touched.
    WorldRequest {
        /// The save as the question shows it: Yes compares it with the save on disk.
        world: WorldEntry,
        /// The calling mod, by its manifest name.
        mods: String,
    },
    /// Edit World's opt-in to the installed mods' biome regions (`edit_world`).
    AdoptBiomeRegions {
        world: WorldEntry,
        name: String,
    },
    /// Saved biome regions of missing mods, as `(mod, region)` (`missing_biome_regions`).
    MissingBiomeRegions {
        world: WorldEntry,
        missing: Vec<(String, String)>,
    },
    /// `DatapackLoadFailureScreen`, or (`safe_failed`) the alert after its safe mode failed.
    DatapackFailure {
        folder: String,
        safe_failed: bool,
    },
    /// Saved mods not loaded now, whose blocks opening the world removes, or loaded at other
    /// versions (`missing_mods`).
    MissingMods {
        world: WorldEntry,
        missing: Vec<crate::save::level_mods::MissingMod>,
    },
    Delete {
        world: WorldEntry,
    },
    /// RecoverWorldDataScreen: opening a world whose level.dat does not read
    /// (WorldOpenFlows.openWorldLoadLevelData) lists what is wrong with
    /// level.dat and level.dat_old and offers to go back to the old one.
    Recover {
        world: WorldEntry,
        /// `collectIssue` for level.dat, then level.dat_old.
        issues: [Option<crate::save::DatIssue>; 2],
    },
    /// Where `attemptRestore` ends: the "Recovery done" ConfirmScreen
    /// (Continue opens the world), or its AlertScreen when it failed.
    Recovered {
        world: WorldEntry,
        success: bool,
    },
    Error {
        message: String,
        return_to: Box<Mode>,
        /// An AlertScreen, not the access failure.
        alert: Option<Alert>,
    },
    Multiplayer(crate::multiplayer::Screen),
    Realms(crate::realms::Screen),
    /// SafetyScreen: the warning before the first Multiplayer click, with its
    /// "Do not show this screen again" box.
    MultiplayerWarning {
        check: bool,
    },
    /// CreateFlatWorldScreen over Create New World: the fields that screen
    /// keeps and the superflat editor on top of them.
    CreateFlat {
        name: String,
        seed: String,
        creative: bool,
        focus: u8,
        options: WorldOptions,
        flat: flat::State,
    },
    /// CreateBuffetWorldScreen over Create New World: the single-biome
    /// preset's biome list, over the fields that screen keeps.
    CreateBuffet {
        name: String,
        seed: String,
        creative: bool,
        focus: u8,
        options: WorldOptions,
        buffet: buffet::State,
    },
    /// A registered preset editor over an unchanged copy of Create World.
    CreatePreset {
        parent: Box<Mode>,
        editor: mod_api::PresetEditor,
        dimensions: RefCell<horizon_core::nbt::Tag>,
    },
    /// AccessibilityOnboardingScreen: the first screen of a first launch.
    Onboarding(Onboarding),
    /// The player is asked about, or told about, an unconfirmed graphics API (`graphics_api`).
    GraphicsApi(graphics_api::Prompt),
    /// `BanNoticeScreens`: a ConfirmLinkScreen `Gui.addInitialScreens` queued.
    BanNotice(crate::ban_notice::Notice),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    Quit,
    Options,
    Accessibility,
    Language,
    /// The Mods screen.
    Mods,
    /// AccessibilityOnboardingScreen's Narrator button.
    Narrator,
    /// AccessibilityOnboardingScreen's Music & Sounds button.
    Sounds,
    /// The title's bottom text (`PlainTextButton`): `CreditsAndAttributionScreen`.
    Credits,
    /// `Blaze3D.openUri`: a ConfirmLinkScreen's Open in Browser.
    OpenUri(String),
    /// `ConfirmLinkScreen.copyToClipboard`.
    CopyText(String),
    Play {
        folder: String,
    },
    Create {
        folder: String,
        name: String,
        seed: Option<i64>,
        creative: bool,
        options: WorldOptions,
    },
    Connect {
        address: String,
        lan: bool,
        realm: bool,
        /// The joined saved row's name (`None` for a direct, friend or Realm
        /// join): the row the server's resource-pack answer is saved to.
        server_name: Option<String>,
    },
    /// Create World's Data Packs screen on the new world's pack folder.
    DataPacks {
        dir: PathBuf,
        selected: Vec<String>,
    },
}

/// A Realms-create side effect carried with a gated `set_mode` request. It
/// runs only once that request's transition is admitted (`apply_mode` via
/// the game settling it, or at once when ungated); a mod veto
/// (`reject_requested`) drops it without touching `realms_create`, the
/// Create form's temp pack folder, or any upload worker.
pub enum PendingRealmsCreate {
    /// Realms -> Create: install the tile's request (and the flags naming
    /// Create's destination) only once Create actually opens.
    Install(crate::realms::CreateWorldRequest),
    /// Create -> Realms on Cancel: return to the reset screen's Realm and
    /// remove the form's temp pack folder, only once Realms opens.
    Cancel {
        request: crate::realms::CreateWorldRequest,
        pack_dir: Option<PathBuf>,
    },
    /// Create -> Realms on Create: start the settings upload only once
    /// Realms opens.
    Upload {
        request: crate::realms::CreateWorldRequest,
        world: crate::realms::CreatedWorld,
    },
}
pub struct Title {
    rule_registry: std::sync::Arc<crate::gamerules::RuleRegistry>,
    /// The screen shown. Code here changes it through `set_mode`.
    pub mode: Mode,
    /// Set by the game while a mod listens to the screen hooks: `set_mode` then leaves
    /// a new screen in `requested` for the game to announce
    /// (`screen_opening`) and apply, so a mod's answer can keep it shut.
    pub gated: bool,
    requested: Option<Mode>,
    /// The `requested` screen's `PendingRealmsCreate`, if any: committed by
    /// `apply_requested`, restored/dropped by `reject_requested`.
    pending_realms_create: Option<PendingRealmsCreate>,
    /// Direct Connection's address, synchronized with `options.txt`'s `lastServer`.
    pub last_server: String,
    /// `skipMultiplayerWarning`, synchronized with `options.txt` the same way.
    pub skip_multiplayer_warning: bool,
    /// The saved servers' latest pings, from the title screen or the last server list.
    /// None until either has asked.
    pub(crate) known_pings: Option<crate::multiplayer::Pings>,
    pub saves: PathBuf,
    /// The prepared resource root: the flat preset list and block registry.
    resources: PathBuf,
    additional_data_packs: std::sync::Arc<[std::sync::Arc<crate::datapack::DataPack>]>,
    /// Game supplies this when screen hooks are available, even with no mod data.
    preset_data: Option<std::sync::Arc<crate::datapack::DataPack>>,
    pub started: std::time::Instant,
    search: String,
    search_focused: bool,
    /// The focused text field's cursor, selection and scroll.
    caret: RefCell<crate::ui::Caret>,
    scroll: Cell<crate::ui::Scroll>,
    create_return_to_main: bool,
    /// `CreateWorldScreen.recreated`: Create New World was opened by Re-Create, so
    /// `confirmWorldCreation` warns about experimental features even when the
    /// world's registries are stable.
    create_recreated: bool,
    /// The Generate New World tile's request while the title shows Create New World
    /// (`RealmsCreateWorldFlow.createWorld`): its settings upload into the Realm's slot.
    realms_create: Option<crate::realms::CreateWorldRequest>,
    message_lines: Cell<usize>,
    /// The SafetyScreen's checkbox as last drawn: x, y, width, height.
    warning_check: Cell<[f32; 4]>,
    /// The bottom notice's `PlainTextButton` as last drawn: x, y, width, height.
    credits_button: Cell<[f32; 4]>,
    /// Gates idle 3D title banner tilt/oxidation via the off-by-default `titleBannerMode` Extra.
    title_banner_mode: Cell<crate::extras::TitleBannerMode>,
    edition_3d: RefCell<Edition3d>,
    /// `Minecraft.allowsMultiplayer()` once the account's attributes are known.
    pub allows_multiplayer: bool,
    /// `TitleScreen.getMultiplayerDisabledReason` (a key), read with
    /// `allows_multiplayer`: the tooltip of the greyed Multiplayer and Realms buttons.
    multiplayer_disabled: &'static str,
    /// The ban screens `Gui.addInitialScreens` queued, shown once the title is up.
    ban_queue: std::collections::VecDeque<crate::ban_notice::Notice>,
    /// A ban notice's three buttons as last drawn (`ConfirmLinkScreen`'s row).
    ban_buttons: Cell<[(f32, f32); 3]>,
    /// `--no-experimental-warning`: a world with experimental settings opens without the
    /// "Worlds using Experimental Settings are not supported" question and its backup prompt.
    /// Read from the process-wide switch when the title is built.
    skip_experimental_warning: bool,
    backup: Option<mpsc::Receiver<Result<(PathBuf, u64), String>>>,
    backup_shown: Cell<bool>,
    /// The backup a `BackupBeforeUpgrade` asked for opens its world when done; whether it
    /// was the question about customized or experimental settings, the last one asked.
    backup_then_open: Option<bool>,
    /// The backup `MissingMods` asked for: its world opens only once the backup is made.
    open_after_mods_backup: bool,
    /// The backup `OptimizeConfirm` asked for starts the optimization when done (with the
    /// Erase Cached Data choice).
    optimize_after_backup: Option<(bool, Arc<SessionLock>)>,
    /// The backup `RecoverWorldDataScreen.attemptRestore` makes first; the restore runs when it
    /// is done, whether the backup worked or not.
    restore_after_backup: bool,
    /// Where a native mod request's open returns to after a recovery (`Main`): set by Yes of
    /// `Mode::WorldRequest`, used by Continue of `Mode::Recovered`, cleared by any ordinary Play.
    recover_return: Option<Mode>,
    /// Drop the worker first: it joins before the world lock is released.
    optimize: Option<(WorldUpgrader, Arc<SessionLock>)>,
    /// The Erase Cached Data box as last drawn: x, y, width, height.
    erase_check: Cell<[f32; 4]>,
    /// The folder to open next, once that backup has finished.
    open_request: Option<String>,
    /// The world the datapack failure screen's Safe Mode is opening.
    safe_mode_world: Option<String>,
    /// The save a native mod's request is taking through Play's checks (Yes was answered): the alerts and the
    /// backup questions of that open return to the main page, not to the world list.
    request_folder: Option<String>,
    /// A Realm's checked address, once the Realms screen's join came back.
    connect_request: Option<String>,
    /// EditWorldScreen's and WorldOpenFlows' `SystemToast` and its slide.
    toast: Option<crate::toasts::SystemToast>,
    pending_toast: Option<WorldToast>,
    icons: RefCell<std::collections::HashMap<PathBuf, (std::time::SystemTime, Option<Vec<u8>>)>>,
    splash: Option<String>,
    /// `SplashManager.getSplash` rolled the player's own name instead of a list entry.
    splash_you: bool,
    /// The saves listed for Home, re-read every couple of seconds.
    recent: std::cell::RefCell<Option<(std::time::Instant, Vec<WorldEntry>)>>,
    /// WorldCreationGameRulesScreen, over Create New World while it is open.
    rules: RefCell<Option<RulesScreen>>,
    /// The onboarding screen has run out: the owner saves `onboardAccessibility` as false.
    pub onboarding_finished: bool,
    /// The player's answer about the graphics API on trial, for the owner: true keeps it.
    pub graphics_api_answer: Option<bool>,
    /// Focused button id, for keyboard navigation.
    pub focused_button: Option<u8>,
    /// CreateWorldScreen's Experiments screen, over Create New World.
    experiments: RefCell<Option<experiments::ExperimentsScreen>>,
    /// ConfirmExperimentalFeaturesScreen, over Create New World.
    confirm_experiments: RefCell<Option<confirm_experiments::ConfirmExperimentsScreen>>,
    /// The world creation data is being read: the screen says
    /// `createWorld.preparing` until it is done.
    preparing: bool,
    /// The confirm screen's Back: the Data Packs screen reopens.
    reopen_data_packs: bool,
    /// Installed mod packages, refreshed while the title draws for registered title buttons.
    pub mods: usize,
    #[cfg(test)]
    added_buttons_override: Option<&'static [&'static dyn horizon_hooks::title::Button]>,
    /// Control ids removed by `screen_init_post` listeners for the current
    /// title initialization; cleared on every re-init (mode change, reopen, or
    /// resize).
    removed_children: std::collections::HashSet<String>,
}
/// First button id reserved for buttons registered through `horizon_hooks::title`.
const ADDED_BUTTON_BASE: u8 = 128;
pub(crate) struct Button {
    x: f32,
    y: f32,
    w: f32,
    label: String,
    label_key: Option<&'static str>,
    enabled: bool,
    id: u8,
    agent_id: Option<&'static str>,
    icon: Option<(&'static str, f32)>,
    /// `SpriteIconButton.TextAndIcon`: the icon at the right end, the text
    /// centred in the room left of it.
    trailing: Option<(&'static str, f32)>,
    /// Its job on the screen, for the controller (`widgets::Action`).
    action: Option<crate::widgets::Action>,
}
impl Button {
    fn identified(mut self, id: &'static str) -> Self {
        self.agent_id = Some(id);
        self
    }

    fn key(mut self, key: &'static str) -> Self {
        self.label_key = Some(key);
        self
    }

    fn does(mut self, action: crate::widgets::Action) -> Self {
        self.action = Some(action);
        self
    }
    /// `AbstractButton.extractDefaultLabel`: the label centred with a 2 px
    /// margin, and slid inside the button when it does not fit
    /// (`AbstractWidget.extractScrollingStringOverContents`), instead of being
    /// drawn past it over the buttons beside it (so_so's 590 px World Type
    /// label on Create World, hi_in's Join Server in the Multiplayer footer).
    /// A button with a `trailing` icon is `SpriteIconButton.TextAndIcon`, whose
    /// label keeps clear of the icon: see [`Button::draw_label_at`].
    fn draw_label(&self, batch: &mut HudBatch, atlas: &HudAtlas, color: u32) {
        self.draw_label_at(batch, atlas, color, crate::hud_overlays::now_ms());
    }

    /// [`Button::draw_label`] at `now_ms`. `SpriteIconButton.TextAndIcon`
    /// (`extractContents`) hands the label to `acceptScrolling` with `left`
    /// at the button's x plus 2, `right` at its x plus width minus the
    /// sprite's width minus 4, and `centerX` at its x plus half its width: the
    /// label slides inside that box when wider, and one that fits is moved
    /// left until it ends where the icon's room begins. A button without an
    /// icon has `right` 2 short of its edge, where `centerX` is the middle of
    /// the box and nothing moves.
    fn draw_label_at(&self, batch: &mut HudBatch, atlas: &HudAtlas, color: u32, now_ms: i64) {
        let right = match self.trailing {
            Some((_, size)) => self.x + self.w - size - 4.0,
            None => self.x + self.w - 2.0,
        };
        let room = if self.action.is_some() && self.enabled {
            crate::widgets::action_glyph_room()
        } else {
            0.0
        };
        crate::ui::scrolling_text_around_at(
            batch,
            atlas,
            &Text::literal(&self.label),
            self.x + (self.w / 2.0).floor(),
            self.x + 2.0 + room,
            right,
            self.y,
            self.y + 20.0,
            self.y + 6.0,
            now_ms,
            color,
        );
    }
}

impl Mode {
    /// The id native mods see for this screen (`ScreenView.id`, the
    /// screen hooks): one per variant, a hook's contract, so it stays the
    /// same from release to release. A new variant must add one.
    pub fn id(&self) -> &'static str {
        match self {
            Self::Main => "title",
            Self::Realms(_) => "realms",
            Self::Select { .. } => "world_select",
            Self::Create { .. } => "world_create",
            Self::CreateFlat { .. } => "world_create_flat",
            Self::CreateBuffet { .. } => "world_create_buffet",
            Self::CreatePreset { .. } => "world_preset_editor",
            Self::Edit { .. } => "world_edit",
            Self::Backup { .. } => "world_backup",
            Self::BackupBeforeUpgrade { .. } => "world_backup_confirm",
            Self::OptimizeConfirm { .. } => "world_optimize_confirm",
            Self::Optimize { .. } => "world_optimize",
            Self::LowDiskSpace { .. } => "low_disk_space",
            Self::ConfirmCreation { .. } => "world_create_confirm",
            Self::WorldRequest { .. } => "world_request",
            Self::MissingBiomeRegions { .. } => "missing_biome_regions",
            Self::MissingMods { .. } => "missing_mods",
            Self::DatapackFailure { .. } => "datapack_load_failure",
            Self::AdoptBiomeRegions { .. } => "adopt_biome_regions",
            Self::Delete { .. } => "world_delete",
            Self::Recover { .. } => "world_recover",
            Self::Recovered { .. } => "world_recovered",
            Self::Error { .. } => "error",
            Self::Multiplayer(screen) => screen.id(),
            Self::MultiplayerWarning { .. } => "multiplayer_warning",
            Self::Onboarding(_) => "onboarding",
            Self::GraphicsApi(_) => "graphics_api",
            Self::BanNotice(_) => "ban_notice",
        }
    }
}

impl Title {
    fn prepare_mode(&mut self, mode: &mut Mode) {
        if matches!(mode, Mode::Main) {
            self.request_folder = None;
        }
        if let Mode::Multiplayer(crate::multiplayer::Screen::Direct { address }) = mode {
            address.clone_from(&self.last_server);
        }
        if let Mode::Create { options, .. } = mode {
            options.set_additional_data_packs(self.additional_data_packs.clone());
            options.refresh_presets(&self.resources, self.preset_data.as_deref());
        }
    }
    /// Opens `mode` immediately without queueing through `gated` (used when
    /// applying a `screen_opening` replacement so hooks do not fire again).
    fn apply_mode_direct(&mut self, mut mode: Mode) {
        self.prepare_mode(&mut mode);
        self.apply_mode(mode);
    }
    /// Opens `mode` (`Minecraft.setScreen`). While `gated`, a screen with a
    /// different id waits in `requested` for the game; the same screen again
    /// (its id unchanged) is applied at once.
    pub fn set_mode(&mut self, mode: Mode) {
        self.set_mode_with_pending(mode, None);
    }
    /// `set_mode` carrying a `PendingRealmsCreate`: the side effect runs
    /// only if this transition is admitted (applied now, or by the game
    /// settling the gated request); a veto leaves `realms_create`, the
    /// Create form's resources and any upload worker untouched.
    fn set_mode_with_pending(&mut self, mut mode: Mode, pending: Option<PendingRealmsCreate>) {
        self.prepare_mode(&mut mode);
        if self.gated && mode.id() != self.mode.id() {
            self.requested = Some(mode);
            self.pending_realms_create = pending;
        } else {
            self.apply_mode(mode);
            self.commit_pending_realms_create(pending);
        }
    }
    /// Runs a pending side effect against the mode just applied.
    fn commit_pending_realms_create(&mut self, pending: Option<PendingRealmsCreate>) {
        match pending {
            None => {}
            Some(PendingRealmsCreate::Install(request)) => {
                self.realms_create = Some(request);
                self.create_return_to_main = false;
                self.create_recreated = false;
            }
            Some(PendingRealmsCreate::Cancel { request, pack_dir }) => {
                self.realms_create = None;
                if let Some(dir) = pack_dir {
                    // removeTempDataPackDir.
                    let _ = std::fs::remove_dir_all(dir);
                }
                if let Mode::Realms(screen) = &mut self.mode {
                    screen.cancel_create_world(request);
                }
            }
            Some(PendingRealmsCreate::Upload { request, world }) => {
                self.realms_create = None;
                if let Mode::Realms(screen) = &mut self.mode {
                    screen.start_create_world_upload(request, world);
                }
            }
        }
    }
    /// The game admitted a gated request: apply its mode and run its
    /// pending side effect against it.
    pub fn apply_requested(&mut self, mode: Mode, pending: Option<PendingRealmsCreate>) {
        self.apply_mode(mode);
        self.commit_pending_realms_create(pending);
    }
    /// The game vetoed a gated request (`Cancel`): the current screen
    /// stays, so restore the request it was carrying and drop the rest
    /// (Install's request is dropped with the transition; Cancel's pack
    /// folder and Upload's world stay with the form still on screen).
    pub fn reject_requested(&mut self, pending: Option<PendingRealmsCreate>) {
        match pending {
            Some(PendingRealmsCreate::Cancel { request, .. })
            | Some(PendingRealmsCreate::Upload { request, .. }) => {
                self.realms_create = Some(request);
            }
            Some(_) | None => {}
        }
    }
    /// Applies `mode` now, with no gating and no preparation: the tail of
    /// `set_mode`, for the game settling a gated request it approved, and
    /// for a fresh `Title`'s opening mode.
    pub fn apply_mode(&mut self, mut mode: Mode) {
        self.requested = None;
        self.pending_realms_create = None;
        if mode.id() != self.mode.id() {
            if matches!(self.mode, Mode::DatapackFailure { .. }) {
                self.safe_mode_world = None;
            }
            if let Mode::Optimize { world } = &self.mode {
                // OptimizeWorldScreen.removed: dropping the upgrader joins its workers
                // before the session lock is released. A veto never reaches this point.
                self.optimize = None;
                // The requested list was read while we held this world's lock.
                if let Mode::Select { worlds, .. } = &mut mode
                    && let Some(row) = worlds.iter_mut().find(|row| row.folder == world.folder)
                {
                    row.locked = SessionLock::is_locked(&self.saves.join(&world.folder));
                }
            }
            self.clear_removed_children();
        }
        if let Mode::Multiplayer(screen) = &mode {
            // A list replacing a list is Refresh: it shows its pings from the start.
            let refresh = matches!(
                self.mode,
                Mode::Multiplayer(crate::multiplayer::Screen::List { .. })
            );
            screen.keep_pings(&mut self.known_pings, !refresh);
        }
        self.mode = mode;
    }
    /// The child id of the main title screen's bottom notice (`PlainTextButton`).
    pub const NOTICE_CHILD_ID: &'static str = "not-affiliated-with-mojang-or-microsoft";

    fn child_id(&self, button: &Button) -> std::borrow::Cow<'static, str> {
        // SelectWorldScreen.updateButtonStatus changes the primary action's label and
        // automation id without rebuilding the button.
        if matches!(self.mode, Mode::Select { .. }) && button.id == 10 {
            return "play-selected-world".into();
        }
        button
            .agent_id
            .map_or_else(|| format!("button-{}", button.id).into(), Into::into)
    }

    /// The current mode's full built controls in registration order, before any
    /// `screen_init_post` removals, for `screen_init_post` listeners.
    pub fn init_children(&self, w: f32, h: f32, atlas: &HudAtlas) -> Vec<mod_api::ScreenChild> {
        self.prepare_child_layout(atlas, w.ceil(), h.ceil());
        let mut children: Vec<mod_api::ScreenChild> = self
            .raw_buttons(w, h)
            .into_iter()
            .map(|b| {
                mod_api::ScreenChild::new(
                    self.child_id(&b),
                    b.label_key.map_or(b.label, str::to_owned),
                    [b.x, b.y, b.w, 20.0],
                    b.enabled,
                )
            })
            .collect();
        if matches!(self.mode, Mode::Main) {
            let (cw, ch) = (w.ceil(), h.ceil());
            let notice = lang::get_or(
                "horizon.title.not_affiliated",
                "Not affiliated with Mojang or Microsoft",
            );
            let tw = HudBatch::text_width(atlas, &notice).ceil();
            let rect = [cw - tw - 2.0 - side_inset(cw), ch - 10.0, tw, 10.0];
            self.credits_button.set(rect);
            children.push(mod_api::ScreenChild::new(
                Self::NOTICE_CHILD_ID,
                "horizon.title.not_affiliated",
                rect,
                true,
            ));
        }
        children
    }

    /// Clears all `screen_init_post` control removals (called on every re-init).
    pub fn clear_removed_children(&mut self) {
        self.removed_children.clear();
    }

    /// Records the control ids removed by `screen_init_post` listeners for the
    /// current initialization.
    pub fn set_removed_children(&mut self, removed: std::collections::HashSet<String>) {
        self.removed_children = removed;
        if self.is_child_removed(Self::NOTICE_CHILD_ID) {
            self.credits_button.set([0.0; 4]);
        }
    }

    /// Whether `id` was removed by a `screen_init_post` listener for the
    /// current initialization.
    pub fn is_child_removed(&self, id: &str) -> bool {
        self.removed_children.contains(id)
    }
    /// The screen `set_mode` left for the game to announce and apply, with
    /// its pending side effect: the game applies it (`apply_requested`) or
    /// vetoes it (`reject_requested`).
    pub fn take_requested(&mut self) -> Option<(Mode, Option<PendingRealmsCreate>)> {
        let mode = self.requested.take()?;
        Some((mode, self.pending_realms_create.take()))
    }
    /// Supply the installed definitions for world creation.
    pub fn set_rule_registry(&mut self, registry: std::sync::Arc<crate::gamerules::RuleRegistry>) {
        fn rebind(mode: &mut Mode, registry: &std::sync::Arc<crate::gamerules::RuleRegistry>) {
            match mode {
                Mode::Create { options, .. }
                | Mode::CreateFlat { options, .. }
                | Mode::CreateBuffet { options, .. } => {
                    options.rules.rebind_registry(registry.clone())
                }
                Mode::CreatePreset { parent, .. } => rebind(parent, registry),
                Mode::Error { return_to, .. } => rebind(return_to, registry),
                _ => {}
            }
        }
        rebind(&mut self.mode, &registry);
        if let Some(mode) = &mut self.requested {
            rebind(mode, &registry);
        }
        if let Some(screen) = self.rules.get_mut() {
            screen.rebind_registry(registry.clone());
        }
        self.rule_registry = registry;
    }
    /// Names the player for the `<NAME> IS YOU` splash; `name` is only asked for when that splash was rolled.
    pub fn with_user(mut self, name: impl FnOnce() -> String) -> Self {
        if self.splash_you {
            self.splash = Some(format!("{} IS YOU", name().to_uppercase()));
        }
        self
    }
    /// The selected splash, if the main title is showing and splash text is enabled.
    pub fn visible_splash(&self, hide_splash: bool) -> Option<&str> {
        let splash = self.splash_text(hide_splash)?;
        if !matches!(self.mode, Mode::Main)
            || self.preparing
            || self.rules.borrow().is_some()
            || self.confirm_experiments.borrow().is_some()
            || self.experiments.borrow().is_some()
        {
            return None;
        }
        Some(splash)
    }

    fn splash_text(&self, hide_splash: bool) -> Option<&str> {
        if hide_splash {
            return None;
        }
        self.splash.as_deref()
    }

    /// `splashes` is the pool `crate::splashes::pool` built for the current resources.
    pub fn new(saves: PathBuf, resources: &Path, splashes: &str) -> Self {
        use chrono::Datelike;
        let today = chrono::Local::now();
        // `SplashManager.RANDOM`: `RandomSource.create()`. `getSplash` rolls for
        // the player's name first, then picks the splash with `nextInt(size)`.
        let mut random = crate::random_source::create();
        let splash_you = rolls_user_splash(splashes, &mut random, (today.month(), today.day()));
        let splash_index = i32::try_from(splash_lines(splashes).count())
            .ok()
            .filter(|&size| size > 0)
            .map_or(0, |size| random.next_int_bound(size).unwrap_or(0) as usize);
        let mode = Mode::Main;
        let now = std::time::Instant::now();
        Self {
            rule_registry: crate::gamerules::rule_registry(),
            mode,
            gated: false,
            requested: None,
            pending_realms_create: None,
            last_server: String::new(),
            skip_multiplayer_warning: false,
            known_pings: None,
            saves,
            resources: resources.to_owned(),
            additional_data_packs: std::sync::Arc::from([]),
            preset_data: None,
            started: now,
            search: String::new(),
            search_focused: false,
            caret: RefCell::default(),
            scroll: Cell::default(),
            create_return_to_main: false,
            create_recreated: false,
            realms_create: None,
            message_lines: Cell::new(1),
            warning_check: Cell::new([0.0; 4]),
            credits_button: Cell::new([0.0; 4]),
            title_banner_mode: Cell::new(crate::extras::TitleBannerMode::Off),
            edition_3d: RefCell::new(Edition3d::default()),
            allows_multiplayer: true,
            multiplayer_disabled: "title.multiplayer.disabled",
            ban_queue: Default::default(),
            ban_buttons: Cell::new([(0.0, 0.0); 3]),
            skip_experimental_warning: skip_experimental_warning(),
            backup: None,
            backup_shown: Cell::new(false),
            backup_then_open: None,
            open_after_mods_backup: false,
            optimize_after_backup: None,
            restore_after_backup: false,
            recover_return: None,
            optimize: None,
            erase_check: Cell::new([0.0; 4]),
            open_request: None,
            safe_mode_world: None,
            request_folder: None,
            connect_request: None,
            toast: None,
            pending_toast: None,
            icons: RefCell::new(std::collections::HashMap::new()),
            splash: choose_splash(splashes, splash_index, (today.month(), today.day())),
            splash_you,
            recent: std::cell::RefCell::new(None),
            rules: RefCell::new(None),
            onboarding_finished: false,
            graphics_api_answer: None,
            focused_button: None,
            experiments: RefCell::new(None),
            confirm_experiments: RefCell::new(None),
            preparing: false,
            reopen_data_packs: false,
            mods: 0,
            #[cfg(test)]
            added_buttons_override: None,
            removed_children: std::collections::HashSet::new(),
        }
    }

    pub(super) fn registered_title_buttons(
        &self,
    ) -> &'static [&'static dyn horizon_hooks::title::Button] {
        #[cfg(test)]
        if let Some(buttons) = self.added_buttons_override {
            return buttons;
        }
        horizon_hooks::title::engine::all()
    }

    pub(super) fn added_buttons(&self) -> Vec<(u8, &'static dyn horizon_hooks::title::Button)> {
        let state = horizon_hooks::title::Title::new(self.mods);
        self.registered_title_buttons()
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, button)| button.shown(&state))
            .filter_map(|(i, button)| {
                let id = ADDED_BUTTON_BASE.checked_add(u8::try_from(i).ok()?)?;
                Some((id, button))
            })
            .collect()
    }
}

fn centered(atlas: &HudAtlas, batch: &mut HudBatch, text: &str, y: f32, color: u32) {
    batch.text(
        atlas,
        text,
        (batch.width.ceil() / 2.0).floor()
            - (HudBatch::text_width(atlas, text).ceil() / 2.0).floor(),
        y,
        color,
        true,
    );
}
fn wrapped(atlas: &HudAtlas, text: &str, width: f32) -> Vec<String> {
    atlas
        .font
        .split(&crate::text::Text::literal(text), width.max(1.0))
        .iter()
        .map(|t| t.plain())
        .collect()
}

#[cfg(test)]
mod classic_tests;
