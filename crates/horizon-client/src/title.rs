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

/// Native world metadata has no `level.dat_old` to recover from: only a whole-world backup brings
/// it back, whether the world was picked from the list or opened directly.
fn native_recovery_message(folder: &str, issue: &crate::save::DatIssue) -> String {
    let why = match issue {
        crate::save::DatIssue::Missing => "level.dat is missing",
        crate::save::DatIssue::Unreadable(why) => why.as_str(),
    };
    format!("Failed to load native world \"{folder}\": {why}. Restore a whole-world backup.")
}

fn edit_top(h: f32) -> f32 {
    ((h.ceil() - 234.0) / 2.0).floor()
}
pub(crate) fn confirm_top(h: f32, lines: usize) -> f32 {
    ((h.ceil() - 61.0 - lines as f32 * 9.0) / 2.0).floor()
}
/// RecoverWorldDataScreen's column (title, message, issues, the restore row
/// and Back, 8 apart, centred on the screen) with `lines` lines of message
/// and issues: where the restore row starts.
fn recover_buttons_top(h: f32, lines: usize) -> f32 {
    let text = lines as f32 * 9.0;
    let top = ((h.ceil() - (9.0 + 8.0 + text + 8.0 + 8.0 + 20.0 + 8.0 + 20.0)) / 2.0).trunc();
    top + 9.0 + 8.0 + text + 8.0 + 8.0
}
/// `RecoverWorldDataScreen.buildInfo`: "State from <date>: " and the file's
/// issue; nothing for a level.dat_old that is just missing.
fn recover_info(dir: &Path, old: bool, issue: Option<&crate::save::DatIssue>) -> Option<Text> {
    use crate::save::DatIssue;
    if old && issue == Some(&DatIssue::Missing) {
        return None;
    }
    let file = if old {
        dir.join("level.dat_old")
    } else {
        crate::save::level_dat_path(dir)
    };
    let date = match std::fs::metadata(file).and_then(|m| m.modified()) {
        Ok(time) => {
            let date: chrono::DateTime<chrono::Local> = time.into();
            date.format("%d/%m/%Y, %H:%M").to_string()
        }
        Err(_) => lang::get_or("recover_world.state_entry.unknown", "unknown"),
    };
    let state = format_translation(
        &lang::get_or("recover_world.state_entry", "State from %s: "),
        &[Text::colored(date, GRAY)],
    );
    let issue = match issue {
        None => Text::colored(lang::get_or("recover_world.issue.none", "No issues"), GREEN),
        Some(DatIssue::Missing) => Text::colored(
            lang::get_or("recover_world.issue.missing_file", "Missing file"),
            RED,
        ),
        Some(DatIssue::Unreadable(why)) => Text::colored(why.clone(), RED),
    };
    Some(Text::empty().append(state).append(issue))
}
/// ChatFormatting GRAY, GREEN and RED.
const GRAY: u32 = 0xAAAAAA;
const GREEN: u32 = 0x55FF55;
const RED: u32 = 0xFF5555;
/// `RecoverWorldDataScreen.collectIssue` for level.dat and level.dat_old.
fn recover_issues(dir: &Path) -> [Option<crate::save::DatIssue>; 2] {
    [
        crate::save::level_dat_issue(dir, false),
        crate::save::level_dat_issue(dir, true),
    ]
}
/// The SafetyScreen's column (WarningScreen: title, 12 px around the message
/// box of its lines and 4 px padding, the checkbox, then the buttons, 8 px
/// apart): the title's top.
// Cap live 208 KB atlas uploads to ~60 Hz on high-refresh monitors.
const LIVE_UPLOAD_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

fn edition_rect(w: f32) -> [f32; 4] {
    [(w / 2.0).floor() - 64.0, 30.0 + 44.0 - 7.0, 128.0, 14.0]
}

fn draw_minecraft_logo(atlas: &HudAtlas, batch: &mut HudBatch, w: f32) {
    batch.texture_blit(
        atlas,
        "gui/title/minecraft",
        [(w / 2.0).floor() - 128.0, 30.0, 256.0, 44.0],
        [0.0; 2],
        [256.0, 64.0],
    );
}

fn draw_static_edition(atlas: &HudAtlas, batch: &mut HudBatch, rect: [f32; 4]) {
    // The edition banner is generated in the atlas for Horizon's branding.
    batch.sprite_region(atlas, crate::title_edition::SPRITE, rect, 128.0, 16.0);
}

/// `LogoRenderer.extractRenderState`: the logo's top 44 of 64 rows, then the
/// edition banner's top 14 of 16 rows overlapping its bottom by 7.
fn draw_logo(atlas: &HudAtlas, batch: &mut HudBatch, w: f32) {
    draw_minecraft_logo(atlas, batch, w);
    draw_static_edition(atlas, batch, edition_rect(w));
}

/// Multiplies the alpha of every vertex drawn since `from` by `alpha`
/// (`Screen.fadeWidgets`' per-widget alpha, applied to the drawn quads).
fn fade_vertices_since(batch: &mut HudBatch, from: usize, alpha: f32) {
    if alpha >= 1.0 {
        return;
    }
    for vertex in &mut batch.vertices[from..] {
        let a = (f32::from((vertex.color >> 24) as u8) * alpha).round() as u32;
        vertex.color = vertex.color & 0x00FF_FFFF | a << 24;
    }
}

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

/// `WorldOptions.parseSeed`, as `WorldCreationUiState.updateSeed` calls it: `String.trim`
/// (chars `<= ' '` only), `Long.parseLong` (any Unicode decimal digit), else the text's
/// `String.hashCode`. The same function reads `server.properties`' `level-seed`.
pub fn parse_seed(text: &str) -> Option<i64> {
    horizon_server_files::properties::parse_seed(text)
}
pub fn list_worlds(saves: &Path) -> Vec<WorldEntry> {
    let mut worlds: Vec<WorldEntry> = std::fs::read_dir(saves)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let folder = e.file_name().to_string_lossy().into_owned();
            read_world(&e.path(), folder)
        })
        .collect();
    worlds.sort_by_key(|w| std::cmp::Reverse(w.modified));
    worlds
}
/// The save in `path` (a folder under `saves`, named `folder`) as the title's list shows it, read on its own:
/// None unless the folder holds a level.dat or a level.dat_old.
fn read_world(path: &Path, folder: String) -> Option<WorldEntry> {
    // findLevelCandidates: a folder with a level.dat or a level.dat_old.
    let file = |name: &str| {
        std::fs::metadata(path.join(name))
            .ok()
            .filter(|m| m.is_file())
    };
    // getFileModificationTime: level.dat's, else level.dat_old's.
    let file = if crate::save::is_native_world(path) {
        file(crate::save::NATIVE_LEVEL).or_else(|| file("level.dat"))?
    } else {
        file("level.dat").or_else(|| file("level.dat_old"))?
    };
    let modified = file.modified().unwrap_or(std::time::UNIX_EPOCH);
    // readLevelSummary reads level.dat alone; when it fails the world is
    // still listed, as a CorruptedLevelSummary named after its folder.
    let level = Level::read_summary(path);
    let root = crate::save::read_current_level_dat(path);
    let (Some(level), Some(root)) = (level, root) else {
        return Some(WorldEntry::corrupted(folder, modified));
    };
    let data = root.get("Data")?;
    let modified = match data.get("LastPlayed") {
        // Past the year 9999 it can't be a time an edited or corrupt level.dat meant, and a huge
        // value overflows `SystemTime` on Windows: the file's time stands in, as for a negative one.
        Some(horizon_core::nbt::Tag::Long(millis @ 0..=253_402_300_799_999)) => {
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(*millis as u64)
        }
        _ => modified,
    };
    Some(WorldEntry {
        folder,
        name: level.name,
        game_mode: level.game_mode,
        hardcore: level.hardcore,
        modified,
        commands: matches!(data.get("allowCommands"), Some(horizon_core::nbt::Tag::Byte(v)) if *v != 0),
        version: data
            .get("Version")
            .and_then(|v| v.get("Name"))
            .and_then(|v| match v {
                horizon_core::nbt::Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            })
            .unwrap_or_else(|| lang::get_or("selectWorld.versionUnknown", "Unknown")),
        locked: crate::save::SessionLock::is_locked(path),
        manual_conversion: crate::save::level_data_version(data) == Some(19132),
        corrupted: false,
        incompatible: crate::save::incompatible_version(path),
        file_fixing: crate::save::needs_file_fixes(path),
        downgrade: crate::save::downgraded_from(path).is_some(),
        experimental: experimental_features(data),
    })
}
/// `FeatureFlags.isExperimental` of `LevelStorageSource.parseFeatureFlagsFromSummary`:
/// level.dat's `enabled_features` name a known flag other than `minecraft:vanilla`
/// (unknown names are dropped).
fn experimental_features(data: &horizon_core::nbt::Tag) -> bool {
    let Some(horizon_core::nbt::Tag::List(flags)) = data.get("enabled_features") else {
        return false;
    };
    flags.iter().any(|flag| {
        let horizon_core::nbt::Tag::String(name) = flag else {
            return false;
        };
        experimental_flag(&name.to_string_lossy())
    })
}
/// A flag `FeatureFlags.isExperimental` counts: one registered in `FeatureFlags.REGISTRY`
/// other than `minecraft:vanilla` (`VANILLA_SET`). Unknown names are no flag at all.
pub fn experimental_flag(name: &str) -> bool {
    const EXPERIMENTAL: [&str; 3] = [
        "minecraft:trade_rebalance",
        "minecraft:redstone_experiments",
        "minecraft:minecart_improvements",
    ];
    let id = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    EXPERIMENTAL.contains(&id.as_str())
}
/// LevelSummary.createInfo: a hardcore world's mode in red (CommonColors.RED),
/// else `gameMode.` + its GameType name, then commands and the version.
fn world_info(world: &WorldEntry) -> crate::text::Text {
    // LevelSummary.createInfo: a locked world says so in red (ChatFormatting.RED).
    if world.locked {
        return crate::text::Text::colored(
            lang::get_or(
                "selectWorld.locked",
                "Locked by another running instance of Minecraft.",
            ),
            0xFF5555,
        );
    }
    if world.manual_conversion {
        return crate::text::Text::colored(
            lang::get_or("selectWorld.conversion", "Must be converted!"),
            crate::text::RED,
        );
    }
    // LevelSummary.createInfo: a world from another series says so in red.
    if let Some(version) = &world.incompatible {
        let version = if version.is_empty() {
            lang::get_or("selectWorld.versionUnknown", "unknown")
        } else {
            version.clone()
        };
        return crate::text::Text::colored(
            translate(
                "selectWorld.incompatible.info",
                "Incompatible version: %s",
                &[&version],
            ),
            crate::text::RED,
        );
    }
    // CorruptedLevelSummary.INFO: recover_world.warning in red (-65536).
    if world.corrupted {
        return crate::text::Text::colored(
            lang::get_or("recover_world.warning", "Failed to load world summary"),
            0xFF0000,
        );
    }
    let mode = if world.hardcore {
        crate::text::Text::colored(lang::get_or("gameMode.hardcore", "Hardcore Mode"), 0xFF0000)
    } else {
        let (key, fallback) = match world.game_mode {
            1 => ("gameMode.creative", "Creative Mode"),
            2 => ("gameMode.adventure", "Adventure Mode"),
            3 => ("gameMode.spectator", "Spectator Mode"),
            _ => ("gameMode.survival", "Survival Mode"),
        };
        crate::text::Text::literal(lang::get_or(key, fallback))
    };
    let commands = if world.commands {
        format!(", {}", lang::get_or("selectWorld.commands", "Commands"))
    } else {
        String::new()
    };
    // An experimental world says so in yellow (ChatFormatting.YELLOW).
    let (mode, commands) = if world.experimental {
        let mode = mode
            .append(crate::text::Text::literal(format!("{commands}, ")))
            .append(crate::text::Text::colored(
                lang::get_or("selectWorld.experimental", "Experimental"),
                0xFFFF55,
            ));
        (mode, String::new())
    } else {
        (mode, commands)
    };
    // A world that asks for a backup shows its version in italics, red when downgrading.
    let version = crate::text::Text::literal(world.version.clone());
    let version = if !world.should_backup() {
        version
    } else if world.downgrade {
        version.with_color(crate::text::RED)
    } else {
        version.italic()
    };
    mode.append(crate::text::Text::literal(format!(
        "{commands}, {} ",
        lang::get_or("selectWorld.version", "Version:"),
    )))
    .append(version)
}
/// A translation for the narrator (`Component.translatable(key, args)`).
pub(crate) fn narration_text(key: &str, args: &[&str]) -> String {
    crate::screen_narrator::translate(key, args)
}
/// `WorldListEntry.getNarration`: "Selected: Selected <name>, last played:
/// <date>, <info>" (the date as `Date.toString` writes it).
fn world_narration(world: &WorldEntry) -> String {
    let date: chrono::DateTime<chrono::Local> = world.modified.into();
    let date = date.format("%a %b %d %H:%M:%S %Z %Y").to_string();
    let info = world_info(world).plain();
    let entry = narration_text("narrator.select.world_info", &[&world.name, &date, &info]);
    // A locked world's info already says so (LevelSummary.createInfo), and
    // getNarration adds it again.
    let entry = if world.locked {
        crate::widgets::join_for_narration(&[&entry, &narration_text("selectWorld.locked", &[])])
    } else {
        entry
    };
    narration_text("narrator.select", &[&entry])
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

/// The account-status fetch `poll_account` starts once per launch, at module
/// level so the game can still apply its result after the title has closed
/// (a player who joins before the fetch lands never polls the title again).
/// `poll_account`'s started flag keeps the production fetch single; the lock
/// lets a test land (and clear) a status without a real account session.
static ACCOUNT_STATUS: std::sync::RwLock<Option<crate::ban_notice::AccountStatus>> =
    std::sync::RwLock::new(None);
static ACCOUNT_FETCH_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static ACCOUNT_NOTICES_QUEUED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn account_status() -> Option<crate::ban_notice::AccountStatus> {
    ACCOUNT_STATUS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn store_account_status(status: crate::ban_notice::AccountStatus) {
    *ACCOUNT_STATUS.write().unwrap_or_else(|e| e.into_inner()) = Some(status);
}

/// Land a fetched status in tests, as the fetch thread would.
#[cfg(any(test, feature = "test-account-status"))]
pub fn set_account_status_for_test(status: crate::ban_notice::AccountStatus) {
    store_account_status(status);
}

/// Forget the landed status in tests, so no later poll in the process applies it.
#[cfg(any(test, feature = "test-account-status"))]
pub fn clear_account_status_for_test() {
    *ACCOUNT_STATUS.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Apply the fetched account's social properties (`Minecraft`'s constructor:
/// the friends service and the `CHAT_FRIENDS_ONLY`/`CHAT_ALLOWED` user flags)
/// whenever the fetch has landed, from owner code that runs during play too.
/// Idempotent:
/// `social::init` starts once and the flag is a plain store.
pub fn apply_fetched_account_properties() {
    let Some(status) = account_status() else {
        return;
    };
    crate::social::init(
        status.properties.friends_enabled,
        status.properties.accept_friend_invites,
    );
    crate::social::set_chat_friends_only(status.properties.chat_friends_only);
    crate::social::set_chat_allowed(status.properties.chat_allowed);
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
            let rect = [cw - tw - 2.0, ch - 10.0, tw, 10.0];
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
    /// Gate idle 3D title banner tilt/oxidation on the off-by-default `titleBannerMode` Extra.
    pub fn set_title_banner_mode(&self, mode: crate::extras::TitleBannerMode) {
        self.title_banner_mode.set(mode);
    }

    pub(super) fn pause_edition_timer(&self) {
        self.edition_3d.borrow_mut().last_frame = None;
    }

    pub(super) fn draw_main_logo(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        w: f32,
        h: f32,
        cursor: (f32, f32),
    ) {
        draw_minecraft_logo(atlas, batch, w);
        let rect = edition_rect(w);
        let Some((palette, live_rect)) = atlas.edition_palette.zip(
            atlas
                .sprites
                .get(crate::title_edition::LIVE_SPRITE)
                .copied(),
        ) else {
            draw_static_edition(atlas, batch, rect);
            return;
        };
        let mut state = self.edition_3d.borrow_mut();
        let now = std::time::Instant::now();
        let raw_dt = state
            .last_frame
            .replace(now)
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
        if raw_dt > 0.5 {
            // Returning from another screen or pause forces a fresh live upload
            // without counting away-time toward the main-screen idle ramp.
            state.uploaded = None;
        } else {
            state.main_secs += raw_dt;
        }
        let dt = raw_dt.min(0.1);
        let mode = self.title_banner_mode.get();
        let strength = if mode.tilt() {
            crate::title_edition::reactivity(state.main_secs)
        } else {
            0.0
        };
        let rust = if mode.oxidation() {
            crate::title_edition::oxidation(state.main_secs)
        } else {
            0.0
        };
        let cx = rect[0] + rect[2] * 0.5;
        let cy = rect[1] + rect[3] * 0.5;
        let nx = ((cursor.0 - cx) / (w * 0.5).max(1.0)).clamp(-1.0, 1.0);
        let ny = ((cursor.1 - cy) / (h * 0.5).max(1.0)).clamp(-1.0, 1.0);
        let target_yaw = nx * crate::title_edition::MAX_YAW_DEG * strength;
        let target_pitch = ny * crate::title_edition::MAX_PITCH_DEG * strength;
        if dt > 0.0 {
            let alpha = 1.0 - (-dt * 8.0).exp();
            state.yaw_deg += (target_yaw - state.yaw_deg) * alpha;
            state.pitch_deg += (target_pitch - state.pitch_deg) * alpha;
        }
        if strength == 0.0 && state.yaw_deg.abs() < 0.002 && state.pitch_deg.abs() < 0.002 {
            state.yaw_deg = 0.0;
            state.pitch_deg = 0.0;
        }
        if state.yaw_deg.abs() < 0.002 && state.pitch_deg.abs() < 0.002 && rust <= 0.0 {
            draw_static_edition(atlas, batch, rect);
            return;
        }
        let epoch = crate::title_edition::live_upload_epoch();
        let tex_stale = state
            .rust_texture
            .as_ref()
            .is_none_or(|(rev, _)| *rev != atlas.revision);
        if rust > 0.0 && tex_stale {
            let seed = state.rust_seed;
            state.rust_texture = Some((
                atlas.revision,
                crate::title_edition::RustTexture::generate(palette, seed),
            ));
        }
        let needs_upload = match state.uploaded {
            None => true,
            Some((rev, prev_epoch, _, _, _)) if rev != atlas.revision || prev_epoch != epoch => {
                true
            }
            Some((_, _, _, _, prev_rust)) if rust >= 1.0 && prev_rust < 1.0 => true,
            Some((_, _, prev_yaw, prev_pitch, prev_rust)) => {
                let changed = (prev_yaw - state.yaw_deg).abs() > 0.008
                    || (prev_pitch - state.pitch_deg).abs() > 0.008
                    || (prev_rust - rust).abs() > 0.005;
                changed
                    && state
                        .last_upload
                        .is_none_or(|t| now.saturating_duration_since(t) >= LIVE_UPLOAD_INTERVAL)
            }
        };
        if needs_upload {
            let (yaw, pitch) = (state.yaw_deg, state.pitch_deg);
            let state_ref = &mut *state;
            let tex = (rust > 0.0)
                .then(|| state_ref.rust_texture.as_ref().map(|(_, t)| t))
                .flatten();
            let rgba = crate::title_edition::render_live_pose_oxidized(
                palette,
                yaw,
                pitch,
                rust,
                tex,
                &mut state_ref.scratch,
            );
            batch.patches.push(crate::font::Patch {
                x: (live_rect.u0 * atlas.width as f32).round() as u32,
                y: (live_rect.v0 * atlas.height as f32).round() as u32,
                width: crate::title_edition::LIVE_WIDTH as u32,
                height: crate::title_edition::LIVE_HEIGHT as u32,
                rgba,
            });
            state.uploaded = Some((atlas.revision, epoch, yaw, pitch, rust));
            state.last_upload = Some(now);
        }
        // Atlas texels are 4x GUI px; shifting by -LIVE_PAD/4 keeps neutral aligned with SPRITE.
        let pad_gui = crate::title_edition::LIVE_PAD as f32 / 4.0;
        batch.sprite_scaled(
            atlas,
            crate::title_edition::LIVE_SPRITE,
            rect[0] - pad_gui,
            rect[1] - pad_gui,
            crate::title_edition::LIVE_WIDTH as f32 / 4.0,
            crate::title_edition::LIVE_HEIGHT as f32 / 4.0,
            u32::MAX,
        );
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
    /// Retain additional repository sources across world-creation screens.
    pub fn set_additional_data_packs(
        &mut self,
        packs: std::sync::Arc<[std::sync::Arc<crate::datapack::DataPack>]>,
    ) {
        self.additional_data_packs = packs.clone();
        if let Mode::Create { options, .. } = &mut self.mode {
            options.set_additional_data_packs(packs);
            options.refresh_presets(&self.resources, self.preset_data.as_deref());
        }
    }
    /// Vanilla bypasses the selector when there are no saves.
    pub fn enter_singleplayer(&mut self) {
        self.search.clear();
        self.search_focused = true;
        self.scroll.set(crate::ui::Scroll::default());
        let worlds = list_worlds(&self.saves);
        self.create_return_to_main = worlds.is_empty();
        self.create_recreated = false;
        self.set_mode(if worlds.is_empty() {
            self.new_world()
        } else {
            Mode::Select {
                worlds,
                selected: None,
            }
        });
    }
    /// Opens the multiplayer server list directly, without re-triggering
    /// `gated` screen hooks.
    pub fn open_multiplayer(&mut self) {
        self.apply_mode_direct(Mode::Multiplayer(crate::multiplayer::Screen::list(
            &self.saves,
        )));
    }
    /// Opens a title screen mode directly by its stable screen id (for
    /// `ScreenOpening::Vanilla` replacements, without re-firing `screen_opening`).
    /// Returns `false` if `id` is not a supported title target.
    pub fn open_by_id(&mut self, id: &str) -> bool {
        match id {
            "title" => {
                self.apply_mode_direct(Mode::Main);
                true
            }
            "world_select" => {
                self.search.clear();
                self.search_focused = true;
                self.scroll.set(crate::ui::Scroll::default());
                let worlds = list_worlds(&self.saves);
                self.create_return_to_main = worlds.is_empty();
                self.create_recreated = false;
                self.apply_mode_direct(Mode::Select {
                    worlds,
                    selected: None,
                });
                true
            }
            "world_create" => {
                self.create_return_to_main = true;
                self.create_recreated = false;
                let mode = self.new_world();
                self.apply_mode_direct(mode);
                true
            }
            "multiplayer" => {
                self.open_multiplayer();
                true
            }
            "add_server" => {
                self.apply_mode_direct(Mode::Multiplayer(crate::multiplayer::Screen::add_server()));
                true
            }
            "direct_connect" => {
                self.apply_mode_direct(Mode::Multiplayer(crate::multiplayer::Screen::direct()));
                true
            }
            _ => false,
        }
    }
    /// Multiplayer: TitleScreen.init opens SafetyScreen first, unless it was turned off.
    pub fn open_server_list(&mut self) {
        self.set_mode(if self.skip_multiplayer_warning {
            Mode::Multiplayer(crate::multiplayer::Screen::list(&self.saves))
        } else {
            Mode::MultiplayerWarning { check: false }
        });
    }
    /// Create New World from the main page (a native mod's `request_title`): the world generation data is read
    /// first, as the world list's Create button does (`preparing`), and its Cancel comes back to the main page.
    pub fn open_new_world(&mut self) {
        self.create_return_to_main = true;
        self.create_recreated = false;
        self.preparing = true;
    }
    /// Direct Connection's Join for `address` (a native mod's `request_title`): None for an address it would not
    /// join; otherwise the address is kept as the last direct one and the join is the game's to run.
    pub fn direct_join(&mut self, address: &str) -> Option<Action> {
        if !horizon_protocol::servers::is_valid_address(address) {
            return None;
        }
        // Direct Connection keeps what was typed for its next opening (`remember_direct_address`).
        self.last_server = address.to_owned();
        let address = crate::multiplayer::direct_address(address);
        crate::multiplayer::remember_direct_join(&self.saves, &address);
        Some(Action::Connect {
            address,
            lan: false,
            realm: false,
            server_name: None,
        })
    }
    pub(crate) fn new_world(&self) -> Mode {
        Mode::Create {
            name: lang::get_or("selectWorld.newWorld", "New World"),
            seed: String::new(),
            creative: false,
            focus: 0,
            options: WorldOptions {
                rules: crate::gamerules::GameRules::with_registry(self.rule_registry.clone(), &[]),
                ..WorldOptions::for_new_world()
            },
        }
    }
    /// WorldSelectionList.handleNewLevels: a singleplayer list that comes
    /// back empty (the last world deleted, say) opens a fresh Create New
    /// World, whose Cancel goes to the title screen.
    fn return_to_list(&mut self, folder: Option<&str>) {
        let worlds = list_worlds(&self.saves);
        *self.recent.borrow_mut() = None;
        if worlds.is_empty() {
            self.create_return_to_main = true;
            self.create_recreated = false;
            self.set_mode(self.new_world());
            return;
        }
        let selected = folder.and_then(|folder| {
            let filter = self.search.to_lowercase();
            worlds
                .iter()
                .position(|w| w.folder == folder && Self::matches_search(w, &filter))
        });
        self.set_mode(Mode::Select { worlds, selected });
    }
    /// Deletes the world `Mode::Delete` asks about and goes back to the
    /// refreshed list; a failure (the world is open elsewhere, say) shows the
    /// error instead and leaves the world. Returns the deleted world's row in
    /// the list before it went, for a layout that moves the selection there.
    pub(crate) fn confirm_delete(&mut self) -> Option<usize> {
        let Mode::Delete { world } = &self.mode else {
            return None;
        };
        let folder = world.folder.clone();
        let row = list_worlds(&self.saves)
            .iter()
            .position(|w| w.folder == folder);
        if let Err(error) = world_management::delete(&self.saves, &folder) {
            self.failed(error);
            return None;
        }
        self.return_to_list(None);
        self.icons.borrow_mut().clear();
        row
    }
    fn cancel_create(&mut self) {
        if let Some(request) = self.realms_create.clone() {
            // `CreateWorldScreen.openFresh`'s cancel: the screen the reset screen was
            // opened from (the configuration screen, or the list for a new Realm).
            // The request, the reset screen's fetches and the temp pack folder
            // (`removeTempDataPackDir`) wait until Realms actually opens, so a
            // vetoed transition leaves the Create form intact.
            let pack_dir = if let Mode::Create { options, .. } = &self.mode {
                options.pack_dir.clone()
            } else {
                None
            };
            let screen = crate::realms::Screen::with_saves(Some(self.saves.clone()));
            self.set_mode_with_pending(
                Mode::Realms(screen),
                Some(PendingRealmsCreate::Cancel { request, pack_dir }),
            );
            return;
        }
        // removeTempDataPackDir.
        if let Mode::Create { options, .. } = &self.mode
            && let Some(dir) = &options.pack_dir
        {
            let _ = std::fs::remove_dir_all(dir);
        }
        if self.create_return_to_main {
            self.set_mode(Mode::Main);
        } else {
            self.return_to_list(None);
        }
    }
    /// `CreateWorldScreen.createWorldAndCleanup` when the data packs could not be copied into
    /// `folder`: the toast, and back to the screen Create World was opened from.
    pub fn pack_copy_failed(&mut self, folder: &str) {
        self.pending_toast = Some(WorldToast::PackCopyFailure(folder.to_owned()));
        self.cancel_create();
    }
    /// A press on the superflat screens: their list, share box or buttons.
    fn flat_click(&mut self, x: f32, y: f32, size: (f32, f32), hit: Option<u8>) {
        match hit {
            Some(70) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.remove_selected();
                }
            }
            Some(71) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.open_presets();
                }
            }
            Some(72) => self.close_flat(true),
            Some(73) => self.close_flat(false),
            Some(74) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.apply_share();
                }
            }
            Some(75) => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat.back_to_layers();
                }
            }
            None => {
                if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                    flat::click(flat, (x, y), size);
                }
            }
            _ => {}
        }
    }
    /// A press on the single-biome screen: its search box, list or buttons.
    fn buffet_click(&mut self, x: f32, y: f32, size: (f32, f32), hit: Option<u8>) {
        match hit {
            Some(80) => self.close_buffet(true),
            Some(81) => self.close_buffet(false),
            None => {
                if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
                    buffet::click(buffet, (x, y), size);
                }
            }
            _ => {}
        }
    }
    /// Return to Create New World, keeping (`apply`) the chosen biome
    /// (`CreateBuffetWorldScreen`'s Done and Cancel).
    fn close_buffet(&mut self, apply: bool) {
        // A clone: while the game gates the change, this screen shows until it applies.
        let mode = self.mode.clone();
        if let Mode::CreateBuffet {
            name,
            seed,
            creative,
            focus,
            mut options,
            buffet,
        } = mode
        {
            if apply {
                options.world_type = crate::save::WorldPreset::SingleBiomeSurface;
                options.single_biome = buffet.biome.clone();
                options.apply_builtin_overworld_edit();
            }
            self.set_mode(Mode::Create {
                name,
                seed,
                creative,
                focus,
                options,
            });
        }
    }
    /// Return to Create New World, keeping (`apply`) or dropping the layers.
    fn close_flat(&mut self, apply: bool) {
        // A clone: while the game gates the change, this screen shows until it applies.
        let mode = self.mode.clone();
        if let Mode::CreateFlat {
            name,
            seed,
            creative,
            focus,
            mut options,
            flat,
        } = mode
        {
            if apply {
                options.world_type = crate::save::WorldPreset::Flat;
                options.flat_settings = Some(flat.settings);
                options.apply_builtin_overworld_edit();
            }
            self.set_mode(Mode::Create {
                name,
                seed,
                creative,
                focus,
                options,
            });
        }
    }
    /// `createWorld.preparing` is up: the world creation data is being read.
    pub fn preparing(&self) -> bool {
        self.preparing
    }
    /// The Create screen's chosen packs: the temp folder and the selected
    /// ids, for the worldgen data the preparing read loads.
    pub fn creation_packs(&self) -> Option<(Option<std::path::PathBuf>, Vec<String>)> {
        match &self.mode {
            Mode::Create { options, .. } => {
                Some((options.pack_dir.clone(), options.data_packs.clone()))
            }
            _ => None,
        }
    }
    /// The read finished: the flag goes, and the create screen opens — a
    /// fresh one entering from the world list, the one the player already
    /// filled in after the data packs changed (`openCreateWorldScreen`).
    pub fn finish_preparing(&mut self) {
        self.preparing = false;
        if !matches!(self.mode, Mode::Create { .. }) {
            self.create_recreated = false;
            self.set_mode(self.new_world());
        }
        if let Mode::Create { options, .. } = &mut self.mode {
            options.refresh_presets(&self.resources, self.preset_data.as_deref());
        }
    }
    /// The world's data pack selection, for the game to reoffer.
    pub fn data_packs(&self) -> Vec<String> {
        match &self.mode {
            Mode::Create { options, .. } => options.data_packs.clone(),
            _ => Vec::new(),
        }
    }
    /// The new world's pack folder, for the Data Packs screen to reopen.
    pub fn pack_dir(&self) -> Option<PathBuf> {
        match &self.mode {
            Mode::Create { options, .. } => options.pack_dir.clone(),
            _ => None,
        }
    }
    /// The Data Packs screen's Done (`tryApplyNewDataPacks`): a selection
    /// with feature packs asks for experimental features, so the confirm
    /// screen comes up first; anything else applies at once and the data
    /// is read again.
    pub fn offer_data_packs(&mut self, resources: &std::path::Path, ids: Vec<String>) {
        let experimental =
            crate::datapack::feature_repository(resources, &self.additional_data_packs)
                .into_iter()
                .any(|p| ids.contains(&p.id));
        if experimental {
            *self.confirm_experiments.get_mut() =
                Some(confirm_experiments::ConfirmExperimentsScreen::new(
                    resources,
                    &ids,
                    &self.additional_data_packs,
                ));
        } else {
            self.set_data_packs(ids);
            self.preparing = true;
        }
    }
    /// Whether the confirm screen declined: the Data Packs screen reopens.
    pub fn take_reopen_data_packs(&mut self) -> bool {
        std::mem::take(&mut self.reopen_data_packs)
    }
    /// `onAbort`: the Data Packs screen reopens with the selection and the
    /// folder it had (`take_reopen_data_packs` said it wants to).
    pub fn reopen_data_packs_action(&mut self) -> Option<Action> {
        if !self.take_reopen_data_packs() {
            return None;
        }
        let (dir, selected) = match &self.mode {
            Mode::Create { options, .. } => (
                options.pack_dir.clone().unwrap_or_default(),
                options.data_packs.clone(),
            ),
            _ => (Default::default(), Vec::new()),
        };
        Some(Action::DataPacks { dir, selected })
    }
    pub fn set_data_packs(&mut self, ids: Vec<String>) {
        if let Mode::Create { options, .. } = &mut self.mode {
            options.data_packs = ids;
            options.refresh_presets(&self.resources, self.preset_data.as_deref());
        }
    }
    fn matches_search(world: &WorldEntry, filter: &str) -> bool {
        filter.is_empty()
            || world.name.to_lowercase().contains(filter)
            || world.folder.to_lowercase().contains(filter)
    }
    fn visible_worlds<'a>(
        &self,
        worlds: &'a [WorldEntry],
    ) -> impl Iterator<Item = (usize, &'a WorldEntry)> {
        let filter = self.search.to_lowercase();
        worlds
            .iter()
            .enumerate()
            .filter(move |(_, w)| Self::matches_search(w, &filter))
    }
    fn world_list(&self, worlds: &[WorldEntry], size: (f32, f32)) -> (f32, f32, f32, f32) {
        Self::world_list_layout(self.visible_worlds(worlds).count(), size)
    }
    /// The world list's top, bottom, rows' left edge and content height.
    fn world_list_layout(count: usize, (w, h): (f32, f32)) -> (f32, f32, f32, f32) {
        let (w, h) = (w.ceil(), h.ceil());
        let content = count as f32 * ROW_HEIGHT + 4.0;
        let left = (w / 2.0).floor() - ROW_WIDTH / 2.0;
        (LIST_TOP, h - LIST_BOTTOM, left, content)
    }
    /// The visible row under the pointer and the pointer relative to its
    /// content (`AbstractSelectionList.getEntryAtPosition`).
    fn world_row_at(
        &self,
        worlds: &[WorldEntry],
        cursor: (f32, f32),
        size: (f32, f32),
    ) -> Option<(usize, (f32, f32))> {
        let count = self.visible_worlds(worlds).count();
        self.world_row_in(count, cursor, Self::world_list_layout(count, size))
    }
    fn world_row_in(
        &self,
        count: usize,
        (x, y): (f32, f32),
        (top, bottom, left, _): (f32, f32, f32, f32),
    ) -> Option<(usize, (f32, f32))> {
        if y < top || y >= bottom || x < left || x >= left + ROW_WIDTH {
            return None;
        }
        let offset = self.scroll.get().amount.trunc();
        let row = ((y - top - 2.0 + offset) / ROW_HEIGHT).floor();
        if row < 0.0 || row as usize >= count {
            return None;
        }
        let content_y = top + 4.0 + row * ROW_HEIGHT - offset;
        Some((row as usize, (x - left - 2.0, y - content_y)))
    }
    /// The pointer moved with the button held (`mouseDragged`).
    pub fn drag(&mut self, cursor: (f32, f32), size: (f32, f32)) {
        if let Some(rules) = self.rules.get_mut() {
            return rules.drag(cursor.1, size.1.ceil());
        }
        if let Mode::Realms(screen) = &mut self.mode {
            return screen.drag(cursor, size);
        }
        if let Mode::Multiplayer(screen) = &mut self.mode {
            return screen.drag(cursor.1, size);
        }
        if let Mode::CreateFlat { flat, .. } = &mut self.mode {
            flat::drag(flat, cursor, size);
            return;
        }
        if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
            buffet::drag(buffet, cursor, size);
            return;
        }
        if let Some(screen) = self.experiments.get_mut().as_mut()
            && screen.drag_scroll(cursor, size)
        {
            return;
        }
        if self.drag_missing_mods(cursor, size) {
            return;
        }
        if let Mode::Select { worlds, .. } = &self.mode {
            let (top, bottom, _, content) = self.world_list(worlds, size);
            let mut scroll = self.scroll.get();
            scroll.drag(cursor.1, top, bottom, content);
            self.scroll.set(scroll);
        }
    }
    /// The button was released (`onRelease`). True when a Realms slider was let
    /// go, so the caller plays its down sound.
    pub fn release(&mut self) -> bool {
        if let Some(rules) = self.rules.get_mut() {
            rules.release();
        }
        if let Some(screen) = self.experiments.get_mut().as_mut() {
            screen.release_scroll();
        }
        let mut slider_released = false;
        if let Mode::Realms(screen) = &mut self.mode {
            slider_released = screen.release();
        }
        if let Mode::Multiplayer(screen) = &mut self.mode {
            screen.release(&self.saves);
        }
        if let Mode::CreateFlat { flat, .. } = &mut self.mode {
            flat::release(flat);
        }
        if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
            buffet::release(buffet);
        }
        self.scroll.get_mut().release();
        slider_released
    }
    /// Mouse wheel over the classic world and server lists, or cycle buttons. Returns true if a button was cycled.
    pub fn scroll_worlds(&mut self, delta: f32, cursor: (f32, f32), size: (f32, f32)) -> bool {
        if let Some(rules) = self.rules.get_mut() {
            rules.wheel(delta, size.1.ceil());
            return false;
        }
        if let Some(screen) = self.experiments.get_mut().as_mut() {
            screen.wheel(delta, size);
            return false;
        }
        if let Mode::Multiplayer(screen) = &mut self.mode {
            screen.wheel(delta, cursor, size);
            return false;
        }
        if let Mode::Realms(screen) = &mut self.mode {
            screen.wheel(delta, cursor, size);
            return false;
        }
        if let Mode::CreateFlat { flat, .. } = &mut self.mode {
            flat::wheel(flat, delta, cursor, size);
            return false;
        }
        if let Mode::CreateBuffet { buffet, .. } = &mut self.mode {
            buffet::wheel(buffet, delta, cursor, size);
            return false;
        }
        if self.wheel_missing_mods(delta, size) {
            return false;
        }
        // CycleButton.mouseScrolled reads only the vertical wheel. A control
        // removed by a `screen_init_post` listener does not cycle, so the hit
        // test reads the filtered set before the mutable cycle.
        if delta != 0.0 {
            let (w, h) = size;
            let hit = match &self.mode {
                Mode::Create {
                    creative, options, ..
                } => create_world::buttons(w, h, *creative, options, self.preset_data.is_some())
                    .into_iter()
                    .find(|b| {
                        b.enabled
                            && !self.is_child_removed(&self.child_id(b))
                            && cursor.0 >= b.x
                            && cursor.0 < b.x + b.w
                            && cursor.1 >= b.y
                            && cursor.1 < b.y + 20.0
                    })
                    .map(|b| b.id),
                _ => None,
            };
            if let Some(id) = hit
                && let Mode::Create {
                    creative, options, ..
                } = &mut self.mode
            {
                let step = if delta > 0.0 { -1 } else { 1 };
                options.cycle(id, creative, step);
                return true;
            }
        }
        let Mode::Select { worlds, .. } = &self.mode else {
            return false;
        };
        let (top, bottom, _, content) = self.world_list(worlds, size);
        if cursor.1 < top || cursor.1 >= bottom {
            return false;
        }
        let mut scroll = self.scroll.get();
        scroll.wheel(delta, ROW_HEIGHT / 2.0, top, bottom, content);
        self.scroll.set(scroll);
        false
    }
    /// A world that began to open and could not: the reason on the error screen, whose button
    /// leads to the title.
    pub fn world_failed_to_open(&mut self, reason: String) {
        self.set_mode(Mode::Error {
            message: reason,
            return_to: Box::new(Mode::Main),
            alert: None,
        });
    }

    pub fn failed(&mut self, error: impl std::fmt::Display) {
        let return_to = Box::new(self.mode.clone());
        self.set_mode(Mode::Error {
            message: error.to_string(),
            return_to,
            alert: None,
        });
    }

    /// A client-lib decision for the game to admit before applying it.
    pub fn take_pending_toast(&mut self) -> Option<crate::toasts::SystemToast> {
        let (title, message) = self.pending_toast.take()?.text();
        Some(crate::toasts::SystemToast::new(title, Some(message)))
    }
    /// Apply a toast accepted by the game's toast admission hook.
    pub fn apply_toast(&mut self, toast: crate::toasts::SystemToast) {
        self.toast = Some(toast);
    }
    /// `ToastManager.update` for the system toast: slides it in, keeps it
    /// for 5 s times the notification display time, slides it out. The
    /// sound of a new visibility (`Toast.Visibility`), if any.
    pub fn update_toast(&mut self, multiplier: f32) -> Option<&'static str> {
        let (sound, finished) = self.toast.as_mut()?.update(f64::from(multiplier));
        if finished {
            self.toast = None;
        }
        sound.map(|show| {
            if show {
                "minecraft:ui.toast.in"
            } else {
                "minecraft:ui.toast.out"
            }
        })
    }
    /// The server list's narration of LAN worlds found since the last call
    /// (`JoinMultiplayerScreen.tick`'s `updateNetworkServers`).
    pub fn lan_found_narrations(&self, size: (f32, f32)) -> Vec<Text> {
        match &self.mode {
            Mode::Multiplayer(screen) => screen.lan_found_narrations(size),
            _ => Vec::new(),
        }
    }
    /// Asks the saved servers for their status once the main screen shows, ahead of
    /// Multiplayer. An `online` session waits for an account `status` that allows it:
    /// `allows_multiplayer` is true until the fetch lands.
    pub(crate) fn prefetch_server_pings(
        &mut self,
        online: bool,
        status: Option<crate::ban_notice::AccountStatus>,
    ) {
        if online && !status.is_some_and(|status| status.allows_multiplayer()) {
            return;
        }
        if self.known_pings.is_none() && self.allows_multiplayer && matches!(self.mode, Mode::Main)
        {
            self.known_pings = Some(crate::multiplayer::prefetch_pings(&self.saves));
        }
    }
    /// Whether the system toast holds the `ToastManager`'s first slot.
    pub fn has_toast(&self) -> bool {
        self.toast.is_some()
    }
    /// The world a finished backup made before its upgrade opens next.
    /// The Realms screen's workers: a join that came back connects (`GetServerDetailsTask`
    /// handing over to `ConnectScreen`).
    fn poll_realms(&mut self) {
        if let Mode::Realms(screen) = &mut self.mode
            && let crate::realms::Outcome::Connect(address) = screen.poll()
        {
            self.connect_request = Some(address);
        }
    }
    /// The server the Realms screen joins once its address came back.
    pub fn take_connect_request(&mut self) -> Option<Action> {
        let address = self.connect_request.take()?;
        Some(Action::Connect {
            address,
            lan: false,
            realm: true,
            server_name: None,
        })
    }
    pub fn take_open_request(&mut self) -> Option<String> {
        self.open_request.take()
    }
    /// The title's turn for a native mod's request (`request_world`) on the main page: asks the player
    /// whether `mods` may open `folder`. Returns false, and changes nothing, when `folder` is not an
    /// existing save any more or never was one.
    pub fn ask_world_request(&mut self, folder: &str, mods: String) -> bool {
        let Some(world) = world_request_entry(&self.saves, folder) else {
            return false;
        };
        self.request_folder = None;
        self.set_mode(Mode::WorldRequest { world, mods });
        self.scroll.set(Default::default());
        true
    }
    /// Yes of `Mode::WorldRequest`: the save is looked up again. The same save as the question named opens
    /// through Play's own checks (`play_from`), whose alerts return to the main page. A save replaced since
    /// the question is asked again with its fresh details, and one that is gone returns to the main page;
    /// neither opens anything, and nothing is created.
    fn answer_world_request(&mut self) -> Action {
        let Mode::WorldRequest { world: shown, mods } = &self.mode else {
            return Action::None;
        };
        let (shown, mods) = (shown.clone(), mods.clone());
        match world_request_entry(&self.saves, &shown.folder) {
            Some(fresh) if fresh.is_same_save(&shown) => {
                self.set_mode(Mode::Main);
                self.request_folder = Some(fresh.folder.clone());
                self.recover_return = Some(Mode::Main);
                let action = self.play_from(fresh, Mode::Main);
                if matches!(action, Action::Play { .. }) {
                    self.request_folder = None;
                }
                action
            }
            Some(fresh) => {
                self.set_mode(Mode::WorldRequest { world: fresh, mods });
                self.scroll.set(Default::default());
                Action::None
            }
            None => {
                self.set_mode(Mode::Main);
                Action::None
            }
        }
    }
    /// Back from a world's question or recovery screen: the world list with the world selected, or, for the
    /// save a native mod's request is taking through Play's checks, the main page.
    fn back_from_world(&mut self, folder: &str) {
        if self.request_folder.as_deref() == Some(folder) {
            self.set_mode(Mode::Main);
        } else {
            self.return_to_list(Some(folder));
        }
    }
    /// Why [`Self::open_recover`] refuses `folder` with an error instead of opening it or
    /// offering RecoverWorldDataScreen: an unfinished chunk storage conversion, or native level
    /// data that does not read.
    pub fn open_refusal(&self, folder: &str) -> Option<String> {
        let dir = self.saves.join(folder);
        if let Err(error) = crate::save::require_no_conversion_journal(&dir) {
            return Some(error.to_string());
        }
        let issue = crate::save::level_data_needs_recovery(&dir)?;
        crate::save::is_native_world(&dir).then(|| native_recovery_message(folder, &issue))
    }
    /// `WorldOpenFlows.openWorldLoadLevelData` for a world opened without the list (the control
    /// socket): level data that does not read shows RecoverWorldDataScreen. False when the world
    /// reads and opens as usual.
    pub fn open_recover(&mut self, folder: &str) -> bool {
        if let Some(message) = self.open_refusal(folder) {
            self.set_mode(Mode::Error {
                message,
                return_to: Box::new(Mode::Main),
                alert: None,
            });
            return true;
        }
        let dir = self.saves.join(folder);
        let Some(issue) = crate::save::level_data_needs_recovery(&dir) else {
            return false;
        };
        let world = list_worlds(&self.saves)
            .into_iter()
            .find(|w| w.folder == folder)
            .unwrap_or_else(|| {
                WorldEntry::corrupted(folder.to_owned(), std::time::SystemTime::now())
            });
        let issues = [Some(issue), crate::save::level_dat_issue(&dir, true)];
        self.set_mode(Mode::Recover { world, issues });
        true
    }
    /// `WorldOpenFlows.openWorld`: a world that can't be locked, as one another
    /// instance has open, stays closed behind `onWorldAccessFailure`
    /// (`createWorldAccess`); then `openWorldCheckVersionCompatibility`: a world from
    /// another series is an alert, one whose file fixes are due or that a newer version
    /// saved asks for a backup first; any other opens at once.
    fn play(&mut self, world: WorldEntry) -> Action {
        self.recover_return = None;
        let back = self.mode.clone();
        self.play_from(world, back)
    }
    /// `play`, with `return_to` as the main page an alert returns to (a request's Yes returns to Main, not to
    /// its question).
    fn play_from(&mut self, world: WorldEntry, return_to: Mode) -> Action {
        // A request or Continue after recovery can reach Play without the list's buttons.
        if world.locked || world.manual_conversion {
            return Action::None;
        }
        // `LevelStorageSource.validateAndCreateAccess`: a world folder holding
        // a symbolic link is refused before an access is made over it, and
        // `WorldOpenFlows.createWorldAccess` puts the symlink warning where
        // the world would have gone. A folder whose links cannot be checked
        // is refused too — no access is made over a folder of unknown links —
        // but as vanilla routes that io failure: the access-failure toast,
        // not the symlink warning.
        match world_management::symlinks(&self.saves, &world.folder) {
            Ok(links) if links.is_empty() => {}
            Ok(_) => {
                self.set_mode(Mode::Error {
                    message: translate(
                        "symlink_warning.message.world",
                        "You are trying to open a world whose folder holds links to other files. That can be a risk to the rest of your files, so the world stays closed. Learn more at %s.",
                        &[&crate::options_ui::SYMLINK_HELP],
                    ),
                    return_to: Box::new(return_to.clone()),
                    alert: Some(Alert::Symlink),
                });
                return Action::None;
            }
            Err(_) => {
                self.pending_toast = Some(WorldToast::AccessFailure(world.folder));
                return Action::None;
            }
        }
        if let Err(error) =
            crate::save::require_no_conversion_journal(&self.saves.join(&world.folder))
        {
            self.set_mode(Mode::Error {
                message: error.to_string(),
                return_to: Box::new(return_to),
                alert: None,
            });
            return Action::None;
        }
        if crate::save::SessionLock::acquire(&self.saves.join(&world.folder)).is_err() {
            self.pending_toast = Some(WorldToast::AccessFailure(world.folder));
            return Action::None;
        }
        // openWorldLoadLevelData: a level.dat that does not read opens
        // RecoverWorldDataScreen instead of the world.
        let dir = self.saves.join(&world.folder);
        match crate::save::level_dat_version(&dir, false) {
            Err(issue) => {
                if crate::save::is_native_world(&dir) {
                    self.set_mode(Mode::Error {
                        message: native_recovery_message(&world.folder, &issue),
                        return_to: Box::new(return_to),
                        alert: None,
                    });
                    return Action::None;
                }
                let issues = [Some(issue), crate::save::level_dat_issue(&dir, true)];
                self.set_mode(Mode::Recover { world, issues });
                return Action::None;
            }
            // Continue still carries the corrupted entry from before level.dat_old was restored.
            Ok(19132) => {
                self.back_from_world(&world.folder);
                return Action::None;
            }
            Ok(_) => {}
        }
        // openWorldCheckVersionCompatibility: a world from another series is an AlertScreen.
        if let Some(version) = crate::save::incompatible_version(&self.saves.join(&world.folder)) {
            let version = if version.is_empty() {
                lang::get_or("selectWorld.versionUnknown", "unknown")
            } else {
                version
            };
            self.set_mode(Mode::Error {
                message: translate(
                    "selectWorld.incompatible.description",
                    "This world cannot be opened in this version.\nIt was last played in version %s.",
                    &[&version],
                ),
                return_to: Box::new(return_to),
                alert: Some(Alert::Incompatible),
            });
            return Action::None;
        }
        if crate::save::needs_file_fixes(&self.saves.join(&world.folder)) {
            self.set_mode(Mode::BackupBeforeUpgrade {
                world,
                downgrade: None,
                stem: None,
            });
            return Action::None;
        }
        // BackupStatus.DOWNGRADE: a world from a newer version asks for a backup too.
        if let Some(version) = crate::save::downgraded_from(&self.saves.join(&world.folder)) {
            let version = if version.is_empty() {
                lang::get_or("selectWorld.versionUnknown", "unknown")
            } else {
                version
            };
            self.set_mode(Mode::BackupBeforeUpgrade {
                world,
                downgrade: Some(version),
                stem: None,
            });
            return Action::None;
        }
        self.after_prompt(world, false)
    }
    /// What `WorldOpenFlows` does once a world's version questions are answered:
    /// `openWorldCheckWorldStemCompatibility` (unless `stem_asked`: its backup question was
    /// the one just answered), then `openWorldCheckDiskSpace`, then the load.
    fn after_prompt(&mut self, world: WorldEntry, stem_asked: bool) -> Action {
        let dir = self.saves.join(&world.folder);
        // The generator settings of a world that still needs its file fixes are read as the
        // fixes will leave them (`world_gen_settings`), so its question comes with this open.
        if !stem_asked {
            let issue = if crate::save::is_old_customized_world(&dir) {
                Some(StemIssue::Customized)
            } else if !self.skip_experimental_warning && crate::save::world_gen_unstable(&dir) {
                Some(StemIssue::Experimental)
            } else {
                None
            };
            if let Some(stem) = issue {
                self.set_mode(Mode::BackupBeforeUpgrade {
                    world,
                    downgrade: None,
                    stem: Some(stem),
                });
                return Action::None;
            }
        }
        if self.ask_missing_biome_regions(&world) {
            return Action::None;
        }
        self.check_disk_space(world)
    }
    /// `RecoverWorldDataScreen.attemptRestore`: with level.dat still broken and
    /// level.dat_old readable, level.dat_old takes level.dat's place
    /// (`restoreLevelDataFromOld`); anything else is a failure.
    fn attempt_restore(&mut self, world: WorldEntry) {
        let dir = self.saves.join(&world.folder);
        let issues = recover_issues(&dir);
        let success = issues[0].is_some()
            && issues[1].is_none()
            && crate::save::restore_level_data_from_old(&dir);
        if !success {
            log::error!(
                "Failed to recover world, files not as expected. level.dat: {:?}, level.dat_old: {:?}",
                issues[0],
                issues[1]
            );
        }
        *self.recent.borrow_mut() = None;
        self.set_mode(Mode::Recovered { world, success });
    }
    /// Keep a converter out from the format check through the optional backup,
    /// the upgrader's last write and the final level.dat update.
    fn lock_for_optimize(&mut self, world: &WorldEntry) -> Option<Arc<SessionLock>> {
        let lock = world_management::world_path(&self.saves, &world.folder).and_then(|dir| {
            let lock = SessionLock::acquire(&dir)?;
            horizon_world::world_storage::require_anvil(&dir, "optimize world")?;
            Ok(Arc::new(lock))
        });
        match lock {
            Ok(lock) => Some(lock),
            Err(error) => {
                self.set_mode(Mode::Error {
                    message: error.to_string(),
                    return_to: Box::new(Mode::Main),
                    alert: None,
                });
                None
            }
        }
    }
    /// `OptimizeWorldScreen.create`: a world that still needs its file fixes, whose level data
    /// does not read, or whose enabled data packs' stems do not load can't be optimized (vanilla
    /// logs `Failed to load datapacks, can't optimize world` and `setScreen(null)`, the main menu
    /// here). A world that loads is stamped at the current version here (`saveDataTags`), before
    /// the upgrader runs, so cancelling or stopping part way leaves it stamped.
    fn begin_optimize(&mut self, world: WorldEntry, erase_cache: bool) {
        if let Some(lock) = self.lock_for_optimize(&world) {
            self.start_locked_optimize(world, erase_cache, lock);
        }
    }
    fn start_locked_optimize(
        &mut self,
        world: WorldEntry,
        erase_cache: bool,
        lock: Arc<SessionLock>,
    ) {
        let dir = self.saves.join(&world.folder);
        // `getUnfixedDataTagWithFallback`: level.dat_old stands in for a level.dat that does not read.
        crate::save::fall_back_to_level_dat_old(&dir);
        if crate::save::needs_file_fixes(&dir)
            || crate::save::level_data_needs_recovery(&dir).is_some()
        {
            eprintln!("Failed to load datapacks, can't optimize world");
            self.set_mode(Mode::Main);
            return;
        }
        if let Err(why) = crate::save::optimize_datapack_load(&dir, &self.resources) {
            eprintln!("Failed to load datapacks, can't optimize world: {why}");
            self.set_mode(Mode::Main);
            return;
        }
        // `saveDataTags`: level.dat at the current version before the run starts.
        if let Err(e) = horizon_world::datafix::files::fix_world_files(&dir) {
            eprintln!("Failed to load datapacks, can't optimize world: {e}");
            self.set_mode(Mode::Main);
            return;
        }
        let levels = world_upgrader::world_dimensions(&dir);
        self.optimize = Some((WorldUpgrader::new(&dir, levels, erase_cache, false), lock));
        self.set_mode(Mode::Optimize { world });
    }
    /// `OptimizeWorldScreen.tick`: a finished upgrader ends the screen with `true`.
    fn poll_optimize(&mut self) {
        if matches!(self.mode, Mode::Optimize { .. })
            && self
                .optimize
                .as_ref()
                .is_some_and(|(upgrader, _)| upgrader.is_finished())
        {
            self.end_optimize();
        }
    }
    /// The callback of `OptimizeWorldScreen`, then `removed()` (cancel and close the upgrader):
    /// back to the refreshed world list.
    fn end_optimize(&mut self) {
        let Mode::Optimize { world } = &self.mode else {
            return;
        };
        let folder = world.folder.clone();
        self.return_to_list(Some(&folder));
    }
    /// `OptimizeWorldScreen.extractRenderState`.
    fn draw_optimize(&self, atlas: &HudAtlas, batch: &mut HudBatch, w: f32, h: f32, name: &str) {
        let Some((upgrader, _)) = &self.optimize else {
            return;
        };
        let grey = rgba(160, 160, 160, 255);
        centered(
            atlas,
            batch,
            &translate("optimizeWorld.title", "Optimizing World '%s'", &[&name]),
            20.0,
            u32::MAX,
        );
        let (x0, x1) = ((w / 2.0).floor() - 150.0, (w / 2.0).floor() + 150.0);
        let y0 = (h.ceil() / 4.0).floor() + 100.0;
        let y1 = y0 + 10.0;
        let key = upgrader.status_key();
        centered(
            atlas,
            batch,
            &lang::get_or(&key, status_fallback(&key)),
            y0 - 9.0 - 2.0,
            grey,
        );
        if upgrader.total_chunks() <= 0 {
            return;
        }
        batch.fill(
            atlas,
            x0 - 1.0,
            y0 - 1.0,
            x1 - x0 + 2.0,
            y1 - y0 + 2.0,
            rgba(0, 0, 0, 255),
        );
        for (i, (key, fallback, value)) in [
            (
                "optimizeWorld.info.converted",
                "Upgraded chunks: %s",
                upgrader.converted(),
            ),
            (
                "optimizeWorld.info.skipped",
                "Skipped chunks: %s",
                upgrader.skipped(),
            ),
            (
                "optimizeWorld.info.total",
                "Total chunks: %s",
                upgrader.total_chunks(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            batch.text(
                atlas,
                &translate(key, fallback, &[&value]),
                x0,
                40.0 + 12.0 * i as f32,
                grey,
                true,
            );
        }
        let mut progress = 0.0;
        for level in upgrader.levels() {
            let length = (upgrader.dimension_progress(level) * (x1 - x0)).floor();
            batch.fill(
                atlas,
                x0 + progress,
                y0,
                length,
                y1 - y0,
                dimension_color(level),
            );
            progress += length;
        }
        let done = upgrader.converted() + upgrader.skipped();
        let counter = translate(
            "optimizeWorld.progress.counter",
            "%s / %s",
            &[&done, &upgrader.total_chunks()],
        );
        let percent = translate(
            "optimizeWorld.progress.percentage",
            "%s%%",
            &[&((upgrader.total_progress() * 100.0).floor() as i32)],
        );
        centered(atlas, batch, &counter, y0 + 2.0 * 9.0 + 2.0, grey);
        centered(atlas, batch, &percent, y0 + 1.0, grey);
    }
    fn start_backup(&mut self, world: WorldEntry) {
        let (send, receive) = mpsc::channel();
        let saves = self.saves.clone();
        let folder = world.folder.clone();
        // A dropped title screen must not unlock the world under the backup worker.
        let lock = self
            .optimize_after_backup
            .as_ref()
            .map(|(_, lock)| lock.clone());
        std::thread::spawn(move || {
            let result = world_management::backup_with_session(&saves, &folder, lock)
                .map_err(|e| e.to_string());
            let _ = send.send(result);
        });
        self.backup_shown.set(false);
        self.backup = Some(receive);
        self.set_mode(Mode::Backup { world });
    }
    fn icon(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        world: &WorldEntry,
        slot: usize,
        x: f32,
        y: f32,
    ) {
        let path = self.saves.join(&world.folder).join("icon.png");
        let mut icons = self.icons.borrow_mut();
        let pixels = if let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) {
            let cached = icons
                .entry(path.clone())
                .or_insert_with(|| (std::time::UNIX_EPOCH, None));
            if cached.0 != modified {
                *cached = (
                    modified,
                    crate::hud::decode(&path)
                        .ok()
                        .filter(|(w, h, _)| *w == 64 && *h == 64)
                        .map(|(_, _, p)| p),
                );
            }
            cached.1.as_ref()
        } else {
            None
        };
        let sprite = format!("horizon/world-icon{slot}");
        if let Some(pixels) = pixels
            && let Some(rect) = atlas.sprites.get(&sprite)
        {
            batch.patches.push(crate::font::Patch {
                x: (rect.u0 * atlas.width as f32).round() as u32,
                y: (rect.v0 * atlas.height as f32).round() as u32,
                width: 64,
                height: 64,
                rgba: pixels.clone(),
            });
            batch.sprite_scaled(atlas, &sprite, x, y, 32.0, 32.0, u32::MAX);
        } else {
            batch.sprite_scaled(atlas, "misc/unknown_server", x, y, 32.0, 32.0, u32::MAX);
        }
    }
    /// The worlds, newest first, cached for two seconds (drawn every frame).
    /// Saves changed behind the screens' back (agent control renamed or deleted a world): the
    /// list shows them again.
    pub fn worlds_changed(&mut self) {
        if matches!(self.mode, Mode::Select { .. }) {
            self.return_to_list(None);
        }
        *self.recent.borrow_mut() = None;
    }
    pub fn recent_worlds(&self) -> Vec<WorldEntry> {
        let mut recent = self.recent.borrow_mut();
        match &*recent {
            Some((at, worlds)) if at.elapsed().as_secs() < 2 => worlds.clone(),
            _ => {
                let worlds = list_worlds(&self.saves);
                *recent = Some((std::time::Instant::now(), worlds.clone()));
                worlds
            }
        }
    }
    /// Create New World: the folder name and options (FileUtil.findAvailableName).
    pub fn create_action(&self) -> Action {
        let Mode::Create {
            name,
            seed,
            creative,
            options,
            ..
        } = &self.mode
        else {
            return Action::None;
        };
        Action::Create {
            folder: self.target_folder(name),
            name: name.clone(),
            seed: parse_seed(seed),
            creative: *creative,
            options: options.clone(),
        }
    }
    /// `CreateWorldScreen.onCreate`'s `WorldOpenFlows.confirmWorldCreation`: the world's
    /// lifecycle is experimental when its enabled flags are (`FeatureFlags.isExperimental`) or
    /// its registries are not stable (the options' `registries_unstable`). An experimental
    /// world asks before it is created when it was re-created or its registries are not stable
    /// (`skipWarning` otherwise); anything else is created at once. Only data codecs make a
    /// lifecycle deprecated, which Horizon's packs never report, so the deprecated warning has
    /// no case.
    fn confirm_creation(&mut self) -> Action {
        let Mode::Create { options, .. } = &self.mode else {
            return Action::None;
        };
        let registries_unstable = options.registries_unstable(&self.resources);
        let experimental = registries_unstable
            || (options.enabled_features(&self.resources).iter())
                .any(|flag| experimental_flag(flag));
        let skip_warning = !self.create_recreated && !registries_unstable;
        if skip_warning || !experimental {
            return self.create_or_upload();
        }
        let create = Box::new(self.mode.clone());
        self.set_mode(Mode::ConfirmCreation { create });
        Action::None
    }
    /// Create New World's Create: a local world normally; while the Realms screen's
    /// Generate New World tile asked for the screen, its settings go back to that screen
    /// and upload there (`RealmsCreateWorldFlow.createWorld`), no local world made.
    fn create_or_upload(&mut self) -> Action {
        // Cloned, not taken: the request is consumed only when the Realms
        // transition is admitted (see `PendingRealmsCreate::Upload`).
        let Some(request) = self.realms_create.clone() else {
            return self.create_action();
        };
        let Mode::Create {
            name,
            seed,
            creative,
            options,
            ..
        } = &self.mode
        else {
            return Action::None;
        };
        let (name, seed, creative, options) =
            (name.clone(), seed.clone(), *creative, options.clone());
        let enabled_features = options.enabled_features(&self.resources);
        // The DataPackConfig the screen chose, as `prepare_world` builds it for a
        // local world: the built-in and feature packs left out, and the world
        // packs of the Create World folder left unselected (`install` moves them
        // into the uploaded world, so their ids are read here while the folder
        // is still there).
        let mut disabled: Vec<String> = std::iter::once("vanilla".to_owned())
            .chain(
                crate::datapack::feature_packs(&self.resources)
                    .iter()
                    .map(|pack| pack.id.clone()),
            )
            .filter(|id| !options.data_packs.contains(id))
            .collect();
        if let Some(dir) = options.pack_dir.as_deref() {
            disabled.extend(
                horizon_client::packs::folder(dir, horizon_core::version::DATA_PACK_FORMAT)
                    .into_iter()
                    .map(|p| p.id)
                    .filter(|id| !options.data_packs.contains(id)),
            );
        }
        // `WorldOptions.randomSeed` when no seed was entered.
        let seed = parse_seed(&seed).unwrap_or_else(|| {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64);
            (t ^ (t >> 29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) as i64
        });
        let mut level = Level {
            name,
            seed,
            creative,
            day_time: 0,
            health: 20.0,
            food: 20,
            saturation: 5.0,
            ..Level::default()
        };
        level.hardcore = options.hardcore;
        level.difficulty = DIFFICULTIES[options.difficulty()].into();
        level.allow_commands = Some(options.commands(creative));
        level.enabled_features = enabled_features.clone().into();
        level.game_rules = options
            .rules
            .copy_with_features(&enabled_features)
            .by_name();
        let world = crate::realms::CreatedWorld {
            level,
            world_gen: options.world_gen(),
            flat_settings: options.flat_settings(),
            dimensions: options.dimensions(),
            single_biome: options.single_biome().map(str::to_owned),
            data_packs: (options.data_packs.clone(), disabled),
            pack_dir: options.pack_dir.clone(),
        };
        let screen = crate::realms::Screen::with_saves(Some(self.saves.clone()));
        // The upload worker starts only once Realms opens: a vetoed
        // transition keeps the request and the Create form, with no worker.
        self.set_mode_with_pending(
            Mode::Realms(screen),
            Some(PendingRealmsCreate::Upload { request, world }),
        );
        Action::None
    }
    /// The folder a new world named `name` gets (`findResultFolder`).
    fn target_folder(&self, name: &str) -> String {
        let new_world = lang::get_or("selectWorld.newWorld", "New World");
        world_folder::result_folder(name, &new_world, |f| self.saves.join(f).exists())
    }
    /// The screen this mode is, as the narrator reads it: its id and
    /// `getNarrationMessage` (the title, or `joinForNarration(title, message)`
    /// for the confirm and alert screens). `None` for the screens that
    /// narrate themselves.
    fn narration(&self) -> Option<crate::widgets::ScreenInfo> {
        use crate::widgets::{ScreenInfo, join_for_narration as join};
        let get = |key: &str, fallback: &str| lang::get_or(key, fallback);
        let info = match &self.mode {
            // TitleScreen: `narrator.screen.title`, not its (empty) title.
            Mode::Main => ScreenInfo::new("title", get("narrator.screen.title", "Title Screen")),
            Mode::Select { .. } => {
                ScreenInfo::new("select_world", get("selectWorld.title", "Select World"))
            }
            Mode::Create { .. } => ScreenInfo::new(
                "create_world",
                get("selectWorld.create", "Create New World"),
            ),
            Mode::CreatePreset { .. } => ScreenInfo::new(
                "world_preset_editor",
                lang::get("selectWorld.customizeType"),
            ),
            // PresetFlatWorldScreen over CreateFlatWorldScreen.
            Mode::CreateFlat { flat, .. } if flat.page == flat::Page::Presets => ScreenInfo::new(
                "create_world/flat/presets",
                get("createWorld.customize.presets.title", "Select a Preset"),
            ),
            Mode::CreateFlat { .. } => ScreenInfo::new(
                "create_world/flat",
                get(
                    "createWorld.customize.flat.title",
                    "Superflat Customization",
                ),
            ),
            Mode::CreateBuffet { .. } => ScreenInfo::new(
                "create_world/buffet",
                get(
                    "createWorld.customize.buffet.title",
                    "Single Biome Customization",
                ),
            ),
            Mode::Edit { .. } => {
                ScreenInfo::new("edit_world", get("selectWorld.edit.title", "Edit World"))
            }
            // EditWorldScreen.makeBackupAndShowToast: a GenericWaitingScreen.
            Mode::Backup { .. } => ScreenInfo::new(
                "backup",
                join(&[
                    &get("selectWorld.waitingForBackup.title", "Creating Backup"),
                    &get(
                        "selectWorld.waitingForBackup.message",
                        "Depending on the size of your world, this may take a while. Please do not close the game or shut off your device.",
                    ),
                ]),
            ),
            // BackupConfirmScreen narrates its title, the question.
            Mode::BackupBeforeUpgrade { downgrade, .. } => {
                let question = match downgrade {
                    Some(_) => get(
                        "selectWorld.backupQuestion.downgrade",
                        "Downgrading a world is not supported",
                    ),
                    None => get(
                        "selectWorld.backupQuestion.file_fixing_required",
                        "Create a backup before upgrading this world?",
                    ),
                };
                ScreenInfo::new("backup_confirm", question)
            }
            // EditWorldScreen's Optimize World: a BackupConfirmScreen, which
            // narrates its title.
            Mode::OptimizeConfirm { .. } => ScreenInfo::new(
                "optimize_confirm",
                get("optimizeWorld.confirm.title", "Optimize World"),
            ),
            Mode::Optimize { world } => ScreenInfo::new(
                "optimize_world",
                translate(
                    "optimizeWorld.title",
                    "Optimizing World '%s'",
                    &[&world.name],
                ),
            ),
            Mode::WorldRequest { world, mods } => ScreenInfo::new(
                "world_request",
                join(&[
                    &get("horizon.world_request.title", "Open a world for a mod?"),
                    &world_request_text(mods, world),
                ]),
            ),
            // confirmWorldCreation's ConfirmScreen: its title, then the question.
            Mode::ConfirmCreation { .. } => ScreenInfo::new(
                "world_create_confirm",
                join(&[
                    &get(
                        "selectWorld.warning.experimental.title",
                        "Warning! These settings are using experimental features",
                    ),
                    &get(
                        "selectWorld.warning.experimental.question",
                        "These settings are experimental and could one day stop working. Do you wish to proceed?",
                    ),
                ]),
            ),
            // openWorldCheckDiskSpace's ConfirmScreen.
            Mode::LowDiskSpace { .. } => ScreenInfo::new(
                "low_disk_space",
                join(&[
                    &get(
                        "selectWorld.warning.lowDiskSpace.title",
                        "Warning! Low disk space!",
                    ),
                    &get(
                        "selectWorld.warning.lowDiskSpace.description",
                        "There is not much space left on your device.
Running out of disk space while in game can lead to your world being damaged.",
                    ),
                ]),
            ),
            Mode::MissingBiomeRegions { missing, .. } => {
                missing_biome_regions::screen_info(missing)
            }
            Mode::MissingMods { missing, .. } => missing_mods::screen_info(missing),
            Mode::DatapackFailure { safe_failed, .. } => {
                datapack_failure::screen_info(*safe_failed)
            }
            Mode::AdoptBiomeRegions { .. } => edit_world::adopt_screen_info(),
            Mode::GraphicsApi(prompt) => graphics_api::screen_info(prompt),
            // AccessibilityOnboardingScreen narrates its title.
            Mode::Onboarding(_) => ScreenInfo::new(
                "accessibility_onboarding",
                get(
                    "accessibility.onboarding.screen.title",
                    "Welcome to Minecraft!

Would you like to enable the Narrator or visit the Accessibility Settings?",
                ),
            ),
            // BanNoticeScreens: a ConfirmLinkScreen, its title and message.
            Mode::BanNotice(notice) => {
                let now = chrono::Utc::now().timestamp_millis();
                ScreenInfo::new(
                    "ban_notice",
                    join(&[&notice.title().plain(), &notice.message(now).plain()]),
                )
            }
            Mode::Delete { world } => ScreenInfo::new(
                "delete_world",
                join(&[
                    &get(
                        "selectWorld.deleteQuestion",
                        "Are you sure you want to delete this world?",
                    ),
                    &translate(
                        "selectWorld.deleteWarning",
                        "'%s' will be lost forever! (A long time!)",
                        &[&world.name],
                    ),
                ]),
            ),
            Mode::Recover { world, .. } => {
                let message = format_translation(
                    &get(
                        "recover_world.message",
                        "The following issues occurred while trying to read world folder \"%s\".\nIt might be possible to restore the world from an older state or you can report this issue on the bug tracker.",
                    ),
                    &[Text::literal(world.folder.clone())],
                );
                ScreenInfo::new(
                    "recover_world",
                    join(&[
                        &get("recover_world.title", "Failed to load world"),
                        &message.plain(),
                    ]),
                )
            }
            Mode::Recovered { success, .. } => {
                let message = if *success {
                    get("recover_world.done.success", "Recovery was successful!")
                } else {
                    get(
                        "recover_world.done.failed",
                        "Failed to recover from previous state.",
                    )
                };
                ScreenInfo::new(
                    "recover_world/done",
                    join(&[&get("recover_world.done.title", "Recovery done"), &message]),
                )
            }
            Mode::Error { message, alert, .. } => {
                let title = match alert {
                    Some(Alert::Incompatible) => {
                        get("selectWorld.incompatible.title", "Incompatible version")
                    }
                    Some(Alert::Recreate) => {
                        get("selectWorld.recreate.error.title", "An error occurred!")
                    }
                    Some(Alert::Symlink) => get(
                        "symlink_warning.title.world",
                        "The world folder contains links",
                    ),
                    None => get("selectWorld.access_failure", "Failed to access world"),
                };
                ScreenInfo::new("world_error", join(&[&title, message]))
            }
            // SafetyScreen: WarningScreen's narration, the header and the
            // message on the next line.
            Mode::MultiplayerWarning { .. } => ScreenInfo::new(
                "multiplayer_warning",
                format!(
                    "{}\n{}",
                    get(
                        "multiplayerWarning.header",
                        "Caution: Third-Party Online Play"
                    ),
                    get(
                        "multiplayerWarning.message",
                        "Caution: Online play is offered by third-party servers that are not owned, operated, or supervised by Mojang Studios or Microsoft. During online play, you may be exposed to unmoderated chat messages or other types of user-generated content that may not be suitable for everyone.",
                    ),
                ),
            ),
            Mode::Realms(screen) => {
                let info = ScreenInfo::new("realms", lang::get("menu.online"));
                // `AbstractSelectionList.updateNarration`: the selected entry is a
                // widget line under the screen title.
                match screen.narration() {
                    Some(text) => info.element(crate::widgets::ElementType::Title, 1, text),
                    None => info,
                }
            }
            Mode::Multiplayer(_) => return None,
        };
        Some(info)
    }

    /// A button's narration: `gui.narrate.button` of its label, or the icon
    /// buttons' own message and tooltip, in the order the screen adds them.
    fn button_narration(&self, b: &Button) -> crate::widgets::Narratable {
        use crate::widgets::Narratable;
        let rect = [b.x, b.y, b.w, 20.0];
        match &self.mode {
            Mode::Main => {}
            Mode::Create {
                creative, options, ..
            } => return create_world::button_narration(b, *creative, options),
            Mode::Multiplayer(screen) => {
                return screen.button_narration(b.id, rect, &b.label, b.enabled);
            }
            _ => return Narratable::button(b.label.clone(), rect, b.enabled),
        }
        // CommonButtons and FriendsButton narrate their `.narration`, and
        // read their tooltip as a hint.
        let icon = |narration: &str| {
            let named = Narratable::named(narration_text(narration, &[]), rect, b.enabled);
            match self.button_tooltip(b.id) {
                Some(tooltip) => named.hint(narration_text(tooltip, &[])),
                None => named,
            }
        };
        let narratable = match b.id {
            5 => icon("gui.friends.open.narration"),
            6 => icon("options.language.narration"),
            7 => icon("accessibility.onboarding.accessibility.button.narration"),
            // `Tooltip.updateNarration`: the reason multiplayer is off, as a hint.
            _ => match self.button_tooltip(b.id) {
                Some(tooltip) => Narratable::button(b.label.clone(), rect, b.enabled)
                    .hint(narration_text(tooltip, &[])),
                None => Narratable::button(b.label.clone(), rect, b.enabled),
            },
        };
        // TitleScreen.init adds the icon row after Minecraft Realms and before
        // Options... and Quit Game, which Horizon draws first.
        narratable.order(match b.id {
            5..=7 => 1,
            2 | 3 => 2,
            _ => 0,
        })
    }

    /// The `Tooltip` vanilla sets on a button of the open screen, as its key:
    /// `CommonButtons.language` and `accessibility` on the title's icon row and
    /// the onboarding screen, and `FriendsButton` while friends are available
    /// (always, for Horizon's Join a Friend), and
    /// `TitleScreen.createNormalMenuOptions`' reason on Multiplayer and Minecraft
    /// Realms while multiplayer is off (drawn on the disabled buttons too).
    fn button_tooltip(&self, id: u8) -> Option<&'static str> {
        match (&self.mode, id) {
            (Mode::Main, 4 | 8) if !self.allows_multiplayer => Some(self.multiplayer_disabled),
            (Mode::Main, 5) => Some("gui.friends.open.tooltip"),
            (Mode::Main, 6) | (Mode::Onboarding(_), onboarding::LANGUAGE) => {
                Some("options.language.tooltip")
            }
            (Mode::Main, 7) | (Mode::Onboarding(_), onboarding::ACCESSIBILITY) => {
                Some("options.accessibility.tooltip")
            }
            _ => None,
        }
    }

    /// The tooltip of a world's icon (drawn with the row, as vanilla does) or, for a
    /// world that needs its files upgraded first, of the Play, Edit and Re-Create
    /// buttons (`SelectWorldScreen.updateButtonStatus`).
    fn select_tooltip(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        size: (f32, f32),
        hovered_icon: Option<&WorldEntry>,
        selected: Option<&WorldEntry>,
    ) {
        let red = |key: &str| Text::translate(key, &[]).with_color(crate::text::RED);
        if let Some(world) = hovered_icon {
            let lines = if world.corrupted {
                Vec::new()
            } else if world.locked {
                atlas.font.split(&red("selectWorld.locked"), 175.0)
            } else if world.manual_conversion {
                atlas
                    .font
                    .split(&red("selectWorld.conversion.tooltip"), 175.0)
            } else if world.incompatible.is_some() {
                atlas
                    .font
                    .split(&red("selectWorld.incompatible.tooltip"), 175.0)
            } else if world.downgrade {
                vec![
                    red("selectWorld.tooltip.fromNewerVersion1"),
                    red("selectWorld.tooltip.fromNewerVersion2"),
                ]
            } else {
                Vec::new()
            };
            crate::ui::tooltip(batch, atlas, &lines, cursor);
            return;
        }
        if !selected.is_some_and(|w| w.file_fixing) {
            return;
        }
        let (x, y) = cursor;
        let hovered = self
            .buttons(size.0, size.1)
            .into_iter()
            .find(|b| x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + 20.0);
        let key = match hovered.map(|b| b.id) {
            Some(10) => "selectWorld.requiresFileFixingTooltip.play",
            Some(13) => "selectWorld.requiresFileFixingTooltip.edit",
            Some(15) => "selectWorld.requiresFileFixingTooltip.recreate",
            _ => return,
        };
        let lines = atlas.font.split(&Text::translate(key, &[]), 170.0);
        crate::ui::tooltip(batch, atlas, &lines, cursor);
    }
    /// `TabManager.setCurrentTab`: the screen shows `tab`, whose own fields
    /// take no focus, and whether the open tab changed (the click sound).
    fn select_create_tab(&mut self, tab: usize) -> bool {
        let Mode::Create { focus, options, .. } = &mut self.mode else {
            return false;
        };
        let changed = options.tab != tab;
        if changed {
            options.tab = tab;
            *focus = 2;
        }
        changed
    }
    /// `TabNavigationBar.keyPressed`: with Ctrl held, a digit picks a tab and
    /// Tab steps to the next one, or to the previous with Shift. `None` for a
    /// key the bar leaves alone, so a digit still reaches the field; otherwise
    /// whether to play the click sound, as a tab that changed does.
    pub fn tab_bar_key(
        &mut self,
        key: winit::keyboard::KeyCode,
        ctrl: bool,
        shift: bool,
    ) -> Option<bool> {
        // The rules and the experiments take the keys, and so does the read
        // that prepares the world.
        if !ctrl
            || self.preparing
            || self.rules.get_mut().is_some()
            || self.experiments.get_mut().is_some()
            || self.confirm_experiments.get_mut().is_some()
        {
            return None;
        }
        // The Realms configuration screen's `TabNavigationBar` takes the same keys.
        if let Mode::Realms(screen) = &mut self.mode {
            let was_players = screen.players_tab_ready();
            let changed = screen.tab_key(key, ctrl, shift);
            if changed == Some(true) && (was_players || screen.players_tab_ready()) {
                screen.clear_players_focus();
                self.focused_button = None;
            }
            return changed;
        }
        let Mode::Create { options, .. } = &self.mode else {
            return None;
        };
        let next = create_world::next_tab_index(options.tab, key, shift)?;
        Some(self.select_create_tab(next.min(create_world::tab_count() - 1)))
    }
    /// `AbstractSelectionList.mouseClicked`: the row under the pointer takes
    /// a click of any button (`ObjectSelectionList.Entry.mouseClicked` accepts
    /// them all), so a middle click selects a world and its Play, Edit and
    /// Delete buttons hear of it (`WorldSelectionList.setSelected`), without
    /// opening it. Only the left button joins, through [`Self::click`].
    pub fn select_world_at(&mut self, x: f32, y: f32, size: (f32, f32)) -> bool {
        let index = {
            let Mode::Select { worlds, .. } = &self.mode else {
                return false;
            };
            let Some((row, _)) = self.world_row_at(worlds, (x, y), size) else {
                return false;
            };
            let Some((index, _)) = self.visible_worlds(worlds).nth(row) else {
                return false;
            };
            index
        };
        if let Mode::Select { selected, .. } = &mut self.mode {
            *selected = Some(index);
        }
        true
    }

    /// The action and whether to play `AbstractWidget.playButtonClickSound`.
    /// Navigation buttons can return `Action::None` while still sounding.
    pub fn click(&mut self, x: f32, y: f32, size: (f32, f32)) -> (Action, bool) {
        self.remember_direct_address();
        // The game rules take the press in `press_rules`, which has the atlas.
        if self.rules.get_mut().is_some()
            || self.experiments.get_mut().is_some()
            || self.confirm_experiments.get_mut().is_some()
            || self.preparing
        {
            return (Action::None, false);
        }
        let (w, h) = (size.0.ceil(), size.1.ceil());
        // MenuTabBar: a new tab clears the focus and clicks.
        if let Some(tab) = create_world::tab_at(w, (x, y))
            && matches!(self.mode, Mode::Create { .. })
        {
            return (Action::None, self.select_create_tab(tab));
        }
        // The SafetyScreen's box toggles where it was last drawn.
        if let Mode::MultiplayerWarning { check } = &mut self.mode {
            let [bx, by, bw, bh] = self.warning_check.get();
            if (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y) {
                *check = !*check;
                return (Action::None, true);
            }
        }
        if let Mode::OptimizeConfirm { erase_cache, .. } = &mut self.mode {
            let [bx, by, bw, bh] = self.erase_check.get();
            if (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y) {
                *erase_cache = !*erase_cache;
                return (Action::None, true);
            }
        }
        if matches!(self.mode, Mode::Main) && !self.is_child_removed(Self::NOTICE_CHILD_ID) {
            let [bx, by, bw, bh] = self.credits_button.get();
            if (bx..bx + bw).contains(&x) && (by..by + bh).contains(&y) {
                return (Action::Credits, true);
            }
        }
        let hit = self
            .buttons(w, h)
            .into_iter()
            .find(|b| b.enabled && x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + 20.0)
            .map(|b| b.id);
        // Buttons retain focus; clicking a multiplayer text field drops it.
        if hit.is_some() || matches!(&self.mode, Mode::Multiplayer(screen) if screen.has_fields()) {
            self.focused_button = hit;
        }
        if matches!(self.mode, Mode::CreateBuffet { .. }) {
            self.buffet_click(x, y, (w, h), hit);
            self.drop_button_focus_for_field(hit);
            return (Action::None, hit.is_some());
        }
        if matches!(self.mode, Mode::CreateFlat { .. }) {
            self.flat_click(x, y, (w, h), hit);
            self.drop_button_focus_for_field(hit);
            return (Action::None, hit.is_some());
        }
        let sound = hit.is_some()
            || matches!(&self.mode, Mode::Realms(screen) if screen.reset_tile_at(x, y, (w, h)).is_some()
                || screen.player_control_at((x, y), (w, h)).is_some());
        let action = self.click_action(x, y, (w, h), hit);
        self.drop_button_focus_for_field(hit);
        // World list selection is silent; launching its selected entry sounds.
        let sound = sound || matches!(action, Action::Play { .. });
        (action, sound)
    }
    /// A click that misses every button and leaves an edit box focused moves the focus
    /// to that box (`Screen.setFocused`): a focused button must not keep reacting to
    /// Space, which the box now types.
    fn drop_button_focus_for_field(&mut self, hit: Option<u8>) {
        if hit.is_none() && self.has_caret_field() {
            self.focused_button = None;
        }
    }
    fn click_action(&mut self, x: f32, y: f32, (w, h): (f32, f32), hit: Option<u8>) -> Action {
        if matches!(self.mode, Mode::CreatePreset { .. }) {
            if let Some(94 | 95) = hit {
                self.close_preset_editor(hit == Some(94));
            }
            return Action::None;
        }
        if hit == Some(26)
            && self.preset_data.is_some()
            && let Mode::Create { options, .. } = &self.mode
            && let Some(editor) = preset_editors::editor(options.preset_id())
            && let Some(dimensions) = options.editor_dimensions()
        {
            self.set_mode(Mode::CreatePreset {
                parent: Box::new(self.mode.clone()),
                editor,
                dimensions: RefCell::new(dimensions),
            });
            return Action::None;
        }
        match (&mut self.mode, hit) {
            (Mode::Main, Some(1)) => {
                // The title button is no longer part of the world-select screen.
                // Clear it so Enter can activate the selected world after a
                // mouse click opened Select World.
                self.focused_button = None;
                self.enter_singleplayer();
                Action::None
            }
            (Mode::Main, Some(2)) => Action::Quit,
            (Mode::BanNotice(_), Some(id @ 120..=122)) => {
                // BanNoticeScreens' callback: Open in Browser opens the link, Copy copies it
                // and answers no; all of them run `next`.
                self.next_ban_notice();
                match id {
                    120 => Action::OpenUri(crate::ban_notice::SUSPENSION_HELP.to_owned()),
                    121 => Action::CopyText(crate::ban_notice::SUSPENSION_HELP.to_owned()),
                    _ => Action::None,
                }
            }
            (Mode::Main, Some(4)) => {
                self.open_server_list();
                Action::None
            }
            (Mode::MultiplayerWarning { check }, Some(70)) => {
                // SafetyScreen Proceed: the box saves the choice.
                if *check {
                    self.skip_multiplayer_warning = true;
                }
                self.set_mode(Mode::Multiplayer(crate::multiplayer::Screen::list(
                    &self.saves,
                )));
                Action::None
            }
            (Mode::Main, Some(8)) => {
                // The upload screen lists the game's own worlds (`saves`).
                self.set_mode(Mode::Realms(crate::realms::Screen::from_title(Some(
                    self.saves.clone(),
                ))));
                Action::None
            }
            (Mode::Realms(screen), hit) => {
                let was_players = screen.players_tab_ready();
                let outcome = screen.click(hit, x, y, (w, h));
                // `AbstractSelectionList.mouseClicked`: a row takes keyboard focus.
                // On a subpage transition the old screen's ordinary button cannot mask
                // the UUID that will regain focus when Players is restored.
                if screen.take_list_click() || was_players != screen.players_tab_ready() {
                    self.focused_button = None;
                }
                self.realms_outcome(outcome)
            }
            (Mode::MultiplayerWarning { .. }, Some(71)) => {
                self.set_mode(Mode::Main);
                Action::None
            }
            (Mode::Multiplayer(_), hit) => match self.multiplayer_click(hit, x, y, (w, h)) {
                crate::multiplayer::Outcome::Back => {
                    self.set_mode(Mode::Main);
                    Action::None
                }
                crate::multiplayer::Outcome::Connect {
                    address,
                    lan,
                    server_name,
                } => Action::Connect {
                    address,
                    lan,
                    realm: false,
                    server_name,
                },
                // ConfirmLinkScreen's callback: the parent screen returns, then the link opens
                // or is copied.
                crate::multiplayer::Outcome::OpenUri(url, back) => {
                    self.set_mode(Mode::Multiplayer(*back));
                    Action::OpenUri(url)
                }
                crate::multiplayer::Outcome::CopyText(url, back) => {
                    self.set_mode(Mode::Multiplayer(*back));
                    Action::CopyText(url)
                }
                crate::multiplayer::Outcome::OpenFolder(dir) => {
                    if let Err(e) = crate::desktop::open_path(&dir) {
                        log::warn!("Horizon: could not open {}: {e}", dir.display());
                    }
                    Action::None
                }
                crate::multiplayer::Outcome::Realms => {
                    self.open_realms_after_disconnect();
                    Action::None
                }
                crate::multiplayer::Outcome::None | crate::multiplayer::Outcome::Open(_) => {
                    Action::None
                }
            },
            (Mode::Main, Some(5)) => {
                self.set_mode(
                    crate::multiplayer::title_entry().map_or(Mode::Main, Mode::Multiplayer),
                );
                Action::None
            }
            (Mode::Onboarding(_), Some(onboarding::SOUNDS)) => Action::Sounds,
            (Mode::Onboarding(_), Some(onboarding::ACCESSIBILITY)) => Action::Accessibility,
            (Mode::Onboarding(_), Some(onboarding::LANGUAGE)) => Action::Language,
            (Mode::Onboarding(_), Some(onboarding::CONTINUE)) => {
                self.onboarding_close();
                Action::None
            }
            (Mode::Main, Some(3)) => Action::Options,
            (Mode::Main, Some(7)) => Action::Accessibility,
            (Mode::Main, Some(6)) => Action::Language,
            (Mode::Main, Some(id)) if id >= ADDED_BUTTON_BASE => {
                let state = horizon_hooks::title::Title::new(self.mods);
                self.registered_title_buttons()
                    .get(usize::from(id - ADDED_BUTTON_BASE))
                    .filter(|button| button.shown(&state))
                    .map_or(Action::None, |button| match button.opens() {
                        horizon_hooks::title::Opens::Mods => Action::Mods,
                        _ => Action::None,
                    })
            }
            (Mode::Select { worlds, selected }, Some(10)) => {
                match selected.and_then(|i| worlds.get(i)).cloned() {
                    Some(world) => self.play(world),
                    None => Action::None,
                }
            }
            (Mode::BackupBeforeUpgrade { world, stem, .. }, Some(40)) => {
                let world = world.clone();
                self.backup_then_open = Some(stem.is_some());
                self.start_backup(world);
                Action::None
            }
            (Mode::BackupBeforeUpgrade { world, stem, .. }, Some(41)) => {
                let (world, stem_asked) = (world.clone(), stem.is_some());
                self.after_prompt(world, stem_asked)
            }
            (Mode::GraphicsApi(_), Some(id)) => {
                self.click_graphics_api(id);
                Action::None
            }
            // A native mod's request (`request_world`): Yes runs Play's checks, No goes back.
            (Mode::WorldRequest { .. }, Some(104)) => self.answer_world_request(),
            (Mode::WorldRequest { .. }, Some(105)) => {
                self.escape();
                Action::None
            }
            // ConfirmScreen: Continue loads the world, Back (or Escape) leaves it closed.
            (Mode::LowDiskSpace { world }, Some(94)) => Action::Play {
                folder: world.folder.clone(),
            },
            (Mode::LowDiskSpace { .. }, Some(95))
            | (Mode::MissingBiomeRegions { .. }, Some(97)) => {
                self.escape();
                Action::None
            }
            (Mode::DatapackFailure { folder, .. }, Some(id @ (106 | 107))) => {
                let folder = folder.clone();
                self.answer_datapack_failure(folder, id == 106)
            }
            (Mode::MissingBiomeRegions { world, .. }, Some(96)) => {
                let world = world.clone();
                self.open_with_vanilla_regions(world)
            }
            (Mode::MissingMods { world, .. }, Some(id @ 101..=103)) => {
                let world = world.clone();
                self.answer_missing_mods(world, id)
            }
            (Mode::Edit { world, name, .. }, Some(98)) => {
                let (world, name) = (world.clone(), name.clone());
                self.set_mode(Mode::AdoptBiomeRegions { world, name });
                Action::None
            }
            (Mode::AdoptBiomeRegions { world, name }, Some(id @ (99 | 100))) => {
                let (world, name) = (world.clone(), name.clone());
                self.answer_adopt_regions(world, name, id == 99)
            }
            (
                Mode::OptimizeConfirm {
                    world, erase_cache, ..
                },
                Some(43),
            ) => {
                let (world, erase_cache) = (world.clone(), *erase_cache);
                // Optimize refuses a native world: no backup for an operation that won't run.
                let Some(lock) = self.lock_for_optimize(&world) else {
                    return Action::None;
                };
                self.optimize_after_backup = Some((erase_cache, lock));
                self.start_backup(world);
                Action::None
            }
            (
                Mode::OptimizeConfirm {
                    world, erase_cache, ..
                },
                Some(44),
            ) => {
                let (world, erase_cache) = (world.clone(), *erase_cache);
                self.begin_optimize(world, erase_cache);
                Action::None
            }
            (Mode::OptimizeConfirm { .. }, Some(45)) => {
                self.escape();
                Action::None
            }
            (Mode::Optimize { .. }, Some(46)) => {
                self.end_optimize();
                Action::None
            }
            (Mode::BackupBeforeUpgrade { world, .. }, Some(42)) => {
                let folder = world.folder.clone();
                self.back_from_world(&folder);
                Action::None
            }
            (Mode::Select { .. }, Some(11)) => {
                self.create_return_to_main = false;
                self.create_recreated = false;
                // `CreateWorldScreen.openCreateWorldScreen`: the world
                // generation data is read first, behind a loading screen;
                // the game opens the create screen after (`preparing`).
                self.preparing = true;
                Action::None
            }
            (Mode::Select { worlds, selected }, Some(id @ 13..=15)) => {
                let Some(world) = selected.and_then(|i| worlds.get(i)).cloned() else {
                    return Action::None;
                };
                match id {
                    13 => self.edit_world(world.name.clone(), world),
                    14 => self.set_mode(Mode::Delete { world }),
                    _ => {
                        let level = Level::read(&self.saves.join(&world.folder));
                        // WorldListEntry.recreateWorld: a world that will not read is an
                        // AlertScreen over the list.
                        let Some(level) = level else {
                            self.set_mode(Mode::Error {
                                message: lang::get_or(
                                    "selectWorld.recreate.error.text",
                                    "Something went wrong while trying to recreate a world.",
                                ),
                                return_to: Box::new(self.mode.clone()),
                                alert: Some(Alert::Recreate),
                            });
                            return Action::None;
                        };
                        self.create_return_to_main = false;
                        // `CreateWorldScreen.createFromExisting`.
                        self.create_recreated = true;
                        let mut options = WorldOptions::of_world(
                            &level,
                            world.commands,
                            &self.saves.join(&world.folder),
                            self.rule_registry.clone(),
                        );
                        options.set_additional_data_packs(self.additional_data_packs.clone());
                        options.restore_feature_packs(&self.resources, &level);
                        self.set_mode(Mode::Create {
                            name: level.name,
                            seed: level.seed.to_string(),
                            creative: level.creative,
                            focus: 0,
                            options,
                        });
                    }
                }
                Action::None
            }
            (Mode::Select { .. }, Some(12)) => {
                self.set_mode(Mode::Main);
                Action::None
            }
            (Mode::MissingMods { .. } | Mode::WorldRequest { .. }, None) => {
                self.press_missing_mods((x, y), (w, h))
            }
            (Mode::Select { .. }, None) => {
                self.search_focused =
                    (21.0..41.0).contains(&y) && (x - (w / 2.0).floor()).abs() < 100.0;
                let Mode::Select { worlds, .. } = &self.mode else {
                    unreachable!()
                };
                let (top, bottom, left, content) = self.world_list(worlds, (w, h));
                if self
                    .scroll
                    .get_mut()
                    .press((x, y), left + ROW_WIDTH + 8.0, top, bottom, content)
                {
                    return Action::None;
                }
                let Mode::Select { worlds, selected } = &self.mode else {
                    unreachable!()
                };
                let chosen = self
                    .world_row_at(worlds, (x, y), (w, h))
                    .and_then(|(row, rel)| {
                        let (index, world) = self.visible_worlds(worlds).nth(row)?;
                        Some((index, world.clone(), rel))
                    });
                if let Some((index, world, (rx, ry))) = chosen {
                    // WorldListEntry.mouseClicked: the icon joins at once.
                    let on_icon = (0.0..32.0).contains(&rx) && (0.0..32.0).contains(&ry);
                    // WorldListEntry.canInteract: only a world that can be played joins.
                    if (on_icon || *selected == Some(index)) && world.can_play() {
                        return self.play(world);
                    }
                    if let Mode::Select { selected, .. } = &mut self.mode {
                        *selected = Some(index);
                    }
                }
                Action::None
            }
            (Mode::Edit { world, name, .. }, Some(id @ (30..=36))) => {
                let world = world.clone();
                let name = name.clone();
                let result = match id {
                    30 => world_management::reset_icon(&self.saves, &world.folder),
                    31 => world_management::open_folder(&self.saves.join(&world.folder)),
                    32 => {
                        self.start_backup(world);
                        return Action::None;
                    }
                    33 => {
                        world_management::open_folder(&world_management::backups_path(&self.saves))
                    }
                    34 => {
                        self.set_mode(Mode::OptimizeConfirm {
                            world,
                            name,
                            erase_cache: false,
                        });
                        return Action::None;
                    }
                    35 => world_management::rename(&self.saves, &world.folder, &name),
                    36 => {
                        self.return_to_list(Some(&world.folder));
                        return Action::None;
                    }
                    _ => return Action::None,
                };
                if let Err(error) = result {
                    self.failed(error);
                } else if id == 35 {
                    self.return_to_list(Some(&world.folder));
                } else if id == 30 {
                    self.icons.borrow_mut().clear();
                }
                Action::None
            }
            (Mode::Edit { focused, .. }, None) => {
                *focused = y >= edit_top(h) + 39.0
                    && y < edit_top(h) + 59.0
                    && (x - (w / 2.0).floor()).abs() < 100.0;
                Action::None
            }
            (Mode::Delete { .. }, Some(37)) => {
                self.confirm_delete();
                Action::None
            }
            (Mode::Delete { .. }, Some(38)) => {
                self.escape();
                Action::None
            }
            (Mode::Recover { world, .. }, Some(90)) => {
                // attemptRestore: the world is backed up first (`makeBackupAndShowToast`), and the
                // restore runs once that is done.
                let world = world.clone();
                self.restore_after_backup = true;
                self.start_backup(world);
                Action::None
            }
            (Mode::Recovered { world, .. }, Some(92)) => {
                let world = world.clone();
                // A request's open keeps its return target through the recovery.
                match self.recover_return.take() {
                    Some(back) => self.play_from(world, back),
                    None => self.play(world),
                }
            }
            (Mode::Recover { .. } | Mode::Recovered { .. }, Some(91 | 93)) => {
                self.escape();
                Action::None
            }
            (Mode::Error { return_to, .. }, Some(39)) => {
                let back = *return_to.clone();
                self.set_mode(back);
                Action::None
            }
            // CreateWorldScreen.openGameRulesScreen over a copy of the rules.
            (Mode::Create { options, .. }, Some(29)) => {
                let rules = options
                    .rules
                    .copy_with_features(&options.enabled_features(&self.resources));
                *self.rules.get_mut() = Some(RulesScreen::for_creation(&rules));
                Action::None
            }
            // CreateBuffetWorldScreen for the single-biome preset.
            (
                Mode::Create {
                    name,
                    seed,
                    creative,
                    focus,
                    options,
                },
                Some(26),
            ) if options.world_type == crate::save::WorldPreset::SingleBiomeSurface => {
                let buffet = buffet::State::new(&self.resources, &options.single_biome);
                let mode = Mode::CreateBuffet {
                    name: name.clone(),
                    seed: seed.clone(),
                    creative: *creative,
                    focus: *focus,
                    options: options.clone(),
                    buffet,
                };
                self.set_mode(mode);
                Action::None
            }
            // CreateFlatWorldScreen for the flat preset.
            (
                Mode::Create {
                    name,
                    seed,
                    creative,
                    focus,
                    options,
                },
                Some(26),
            ) => {
                let packs = options.selected_packs(&self.resources, self.preset_data.as_deref());
                let pack_refs: Vec<&crate::datapack::DataPack> = packs.iter().collect();
                let flat =
                    flat::State::new(&self.resources, &pack_refs, options.flat_settings.clone());
                let mode = Mode::CreateFlat {
                    name: name.clone(),
                    seed: seed.clone(),
                    creative: *creative,
                    focus: *focus,
                    options: options.clone(),
                    flat,
                };
                self.set_mode(mode);
                Action::None
            }
            (
                Mode::Create {
                    creative, options, ..
                },
                Some(id),
            ) if !matches!(id, 21 | 22 | 30 | 31) => {
                options.press(id, creative);
                Action::None
            }
            // CreateWorldScreen.openExperimentsScreen: the feature packs the
            // jar ships, switched on or off.
            (Mode::Create { options, .. }, Some(30)) => {
                let flags = experiments::repository_flags(
                    &self.resources,
                    &options.data_packs,
                    &options.additional_data_packs,
                );
                *self.experiments.get_mut() = Some(experiments::ExperimentsScreen::new(flags));
                Action::None
            }
            (Mode::Create { .. }, Some(21)) => self.confirm_creation(),
            // ConfirmScreen: Yes creates the world, No (or Escape) goes back to Create New World.
            (Mode::ConfirmCreation { create }, Some(106)) => {
                // Not `set_mode`: a gated title defers the switch, and creation reads `self.mode`
                // now. The snapshot already went through `set_mode` when Create was shown.
                self.mode = (**create).clone();
                self.create_or_upload()
            }
            (Mode::ConfirmCreation { create }, Some(107)) => {
                let create = (**create).clone();
                self.set_mode(create);
                Action::None
            }
            (Mode::Create { options, .. }, Some(31)) => {
                if options.pack_dir.is_none() {
                    match crate::datapack::temp_folder() {
                        Ok(dir) => options.pack_dir = Some(dir),
                        Err(e) => {
                            log::warn!("Horizon: no folder for data packs: {e}");
                            return Action::None;
                        }
                    }
                }
                Action::DataPacks {
                    dir: options.pack_dir.clone().unwrap_or_default(),
                    selected: options.data_packs.clone(),
                }
            }
            (Mode::Create { .. }, Some(22)) => {
                self.cancel_create();
                Action::None
            }
            (Mode::Create { focus, options, .. }, None) => {
                *focus = create_world::field_at(w, h, options.tab, (x, y)).unwrap_or(2);
                Action::None
            }
            _ => Action::None,
        }
    }
    /// The focused text field, its id and maximum length (copy and paste).
    pub fn focused_field(&mut self) -> Option<(crate::clipboard::FieldId, &mut String, usize)> {
        if self.rules.get_mut().is_some() {
            return None;
        }
        match &mut self.mode {
            Mode::Multiplayer(screen) => screen.focused_text(),
            Mode::Realms(screen) => screen.focused_text(),
            mode => caret_field(mode, self.search_focused, &mut self.search),
        }
    }
    /// Whether the focused field edits at its cursor.
    pub fn has_caret_field(&mut self) -> bool {
        // The game rules' boxes edit themselves (`edit_field`).
        if let Some(rules) = self.rules.get_mut() {
            return rules.typing();
        }
        caret_field(&mut self.mode, self.search_focused, &mut self.search).is_some()
    }
    /// Edit the focused field through its `EditBox`; false when there is none.
    fn edit_field(&mut self, f: impl FnOnce(&mut crate::ui::EditBox)) -> bool {
        if let Some(rules) = self.rules.get_mut() {
            rules.edit(f);
            return rules.typing();
        }
        let Some((id, value, max)) =
            caret_field(&mut self.mode, self.search_focused, &mut self.search)
        else {
            return false;
        };
        let before = value.clone();
        self.caret.get_mut().edit(id, value, max, f);
        if *value != before {
            self.search_changed();
        }
        true
    }
    /// Edit the focused field for the character hook; false when there is none. Preparing
    /// screens take no text and the game rules' boxes keep their own validators.
    pub fn edit_focused_text_field(&mut self, f: impl FnOnce(&mut crate::ui::EditBox)) -> bool {
        !self.preparing && self.rules.get_mut().is_none() && self.edit_field(f)
    }
    /// EditBox.charTyped / insertText at the cursor.
    pub fn type_text(&mut self, text: &str) {
        // `GenericMessageScreen`: no field takes input during the read.
        if self.preparing {
            return;
        }
        self.edit_field(|edit| edit.insert_text(text));
    }
    pub fn backspace(&mut self) {
        self.field_key(winit::keyboard::KeyCode::Backspace, false, false);
    }
    /// EditBox.keyPressed: moving and deleting in the focused field.
    pub fn field_key(&mut self, key: winit::keyboard::KeyCode, ctrl: bool, shift: bool) -> bool {
        if self.preparing {
            return false;
        }
        let mut handled = false;
        self.edit_field(|edit| handled = edit.key(key, ctrl, shift));
        handled
    }
    /// Ctrl+A/C/V/X in the focused field.
    pub fn field_shortcut(
        &mut self,
        shortcut: crate::clipboard::EditShortcut,
        board: &mut dyn crate::clipboard::Clipboard,
    ) {
        self.edit_field(|edit| {
            edit.shortcut(shortcut, board);
        });
    }
    /// The focused field's box on screen.
    fn focused_rect(&self, (w, h): (f32, f32)) -> Option<[f32; 4]> {
        let x = (w / 2.0).floor() - 100.0;
        match &self.mode {
            Mode::Select { .. } if self.search_focused => Some([x, 21.0, 200.0, 20.0]),
            Mode::Edit { focused: true, .. } => Some([x, edit_top(h) + 39.0, 200.0, 20.0]),
            Mode::Create { focus, options, .. } => create_world::field_rect(w, h, options.tab)
                .filter(|(id, _)| id == focus)
                .map(|(_, rect)| rect),
            Mode::Multiplayer(screen) => screen.focused_box((w, h)),
            Mode::Realms(screen) => screen.focused_box((w, h)),
            Mode::CreateBuffet { buffet, .. } if buffet.query_focused => {
                Some(buffet::search_box(w))
            }
            _ => None,
        }
    }
    /// A left press after `click` focused a field: the cursor goes under the
    /// pointer (`EditBox.onClick`).
    pub fn press_field(
        &mut self,
        atlas: &HudAtlas,
        (x, y): (f32, f32),
        size: (f32, f32),
        shift: bool,
    ) {
        let (w, h) = (size.0.ceil(), size.1.ceil());
        if self.rules.get_mut().is_some() {
            return;
        }
        let Some(rect @ [fx, fy, fw, fh]) = self.focused_rect((w, h)) else {
            return;
        };
        if !crate::ui::hovered((x, y), fx, fy, fw, fh) {
            return;
        }
        if let Some(field) = caret_field(&mut self.mode, self.search_focused, &mut self.search) {
            self.caret.get_mut().press(atlas, field, rect, x, shift);
        }
    }
    /// The pointer moved with the button held (`EditBox.onDrag`).
    pub fn drag_field(&mut self, atlas: &HudAtlas, x: f32) {
        if self.rules.get_mut().is_some() {
            return;
        }
        if let Some(field) = caret_field(&mut self.mode, self.search_focused, &mut self.search) {
            self.caret.get_mut().drag(atlas, field, x);
        }
    }
    /// The button was released: drags stop selecting.
    pub fn release_field(&mut self) {
        self.caret.get_mut().release();
    }
    /// The world list search box's text.
    pub fn search_text(&self) -> &str {
        &self.search
    }
    /// Clipboard replacements also invalidate a selection in the filtered list.
    pub fn search_changed(&mut self) {
        if self.search_focused
            && let Mode::Select { selected, .. } = &mut self.mode
        {
            *selected = None;
            self.scroll.set(crate::ui::Scroll::default());
            // WorldSelectionList.notifyListUpdated: the filtered list is
            // narrated at once.
            crate::widgets::narrate_now();
        }
    }
    /// `CreateWorldScreen.keyPressed`, `DirectJoinServerScreen.keyPressed` and
    /// `WorldListEntry.keyPressed` on Enter (Space too on the list): Create New
    /// World creates, a rename saves, Direct Connection joins, the selected
    /// world joins.
    pub fn confirm_key(&mut self) -> Action {
        self.confirm_key_size((854.0, 480.0)).0
    }
    fn realms_outcome(&mut self, outcome: crate::realms::Outcome) -> Action {
        match outcome {
            crate::realms::Outcome::Back => {
                self.set_mode(Mode::Main);
                Action::None
            }
            crate::realms::Outcome::Connect(address) => Action::Connect {
                address,
                lan: false,
                realm: true,
                server_name: None,
            },
            crate::realms::Outcome::OpenUri(uri) => Action::OpenUri(uri),
            crate::realms::Outcome::Copy(text) => Action::CopyText(text),
            crate::realms::Outcome::CreateWorld(request) => {
                // `RealmsCreateWorldFlow.createWorld`: Create New World's settings
                // upload into the Realm's slot instead of a local world. The
                // request is installed only once Create opens, so a vetoed
                // transition cannot retarget a later local creation.
                self.set_mode_with_pending(
                    self.new_world(),
                    Some(PendingRealmsCreate::Install(request)),
                );
                Action::None
            }
            crate::realms::Outcome::None => Action::None,
        }
    }

    /// The Players list owns its keyboard focus; its next control need not
    /// have a rectangle in the last rendered frame.
    pub fn players_owns_keyboard(&self) -> bool {
        matches!(&self.mode, Mode::Realms(screen) if screen.players_tab_ready())
    }

    pub fn player_action_focused(&self) -> bool {
        self.focused_button.is_none()
            && matches!(&self.mode, Mode::Realms(screen) if screen.focused_player_column().is_some())
    }

    pub fn clear_player_action_focus(&mut self) {
        if let Mode::Realms(screen) = &mut self.mode {
            screen.clear_players_focus();
        }
    }

    /// The controller's registry target landed on a Players control. Remember
    /// its UUID/column and give the host its fully revealed rectangle.
    pub fn reveal_player_target(
        &mut self,
        point: (f32, f32),
        size: (f32, f32),
    ) -> Option<[f32; 4]> {
        let Mode::Realms(screen) = &mut self.mode else {
            return None;
        };
        let rect = screen.focus_player_at(point, size)?;
        self.focused_button = None;
        Some(rect)
    }

    pub fn visible_player_target(&self, size: (f32, f32)) -> Option<[f32; 4]> {
        let Mode::Realms(screen) = &self.mode else {
            return None;
        };
        screen.focused_player_rect(size)
    }

    pub fn step_player_target(
        &mut self,
        key: winit::keyboard::KeyCode,
        size: (f32, f32),
    ) -> Option<[f32; 4]> {
        let Mode::Realms(screen) = &mut self.mode else {
            return None;
        };
        screen
            .move_player_focus(key, size)
            .then(|| screen.focused_player_rect(size))
            .flatten()
    }

    /// `confirm_key` with actual viewport size for button geometry lookup.
    /// Returns the triggered action and whether a UI button click sound should play.
    pub fn confirm_key_size(&mut self, size: (f32, f32)) -> (Action, bool) {
        self.remember_direct_address();
        if let Some(answer) = self.confirm_missing_mods() {
            return answer;
        }
        if self.rules.get_mut().is_some() {
            return (Action::None, false);
        }
        if matches!(self.mode, Mode::Edit { .. }) && self.focused_button.is_none() {
            self.confirm_edit();
            return (Action::None, true);
        }
        if self.list_focused() && self.focused_button.is_none() {
            let action = self.join_selected();
            let sound = matches!(action, Action::Play { .. });
            return (action, sound);
        }
        if self.player_action_focused()
            && let Mode::Realms(screen) = &mut self.mode
        {
            return match screen.activate_player_focus() {
                Some(outcome) => (self.realms_outcome(outcome), true),
                None => (Action::None, false),
            };
        }
        // A Realms list has Enter too: `ServerEntry.keyPressed` creates an uninitialized
        // Realm or plays an open one; the product page's rows do nothing.
        if self.focused_button.is_none()
            && let Mode::Realms(screen) = &mut self.mode
            && screen.list_stop()
        {
            return match screen.activate_selected() {
                crate::realms::Outcome::Connect(address) => (
                    Action::Connect {
                        address,
                        lan: false,
                        realm: true,
                        server_name: None,
                    },
                    true,
                ),
                crate::realms::Outcome::OpenUri(uri) => (Action::OpenUri(uri), true),
                crate::realms::Outcome::Copy(text) => (Action::CopyText(text), true),
                _ => (Action::None, false),
            };
        }
        if let Some(id) = self.focused_button {
            let (w, h) = size;
            let buttons = self.buttons(w, h);
            if let Some(b) = buttons.into_iter().find(|b| b.id == id && b.enabled) {
                let action = self.click_action(b.x, b.y, (w, h), Some(id));
                return (action, true);
            }
            return (Action::None, false);
        }
        if matches!(self.mode, Mode::Create { .. }) {
            let upload = self.realms_create.is_some();
            let action = self.confirm_creation();
            // A press on Create is a button click: the local world, or the upload.
            let sound = upload || matches!(action, Action::Create { .. });
            return (action, sound);
        }
        match &self.mode {
            Mode::Multiplayer(screen) => match screen.confirm() {
                crate::multiplayer::Outcome::Connect {
                    address,
                    lan,
                    server_name,
                } => {
                    if matches!(screen, crate::multiplayer::Screen::Direct { .. }) {
                        crate::multiplayer::remember_direct_join(&self.saves, &address);
                    }
                    (
                        Action::Connect {
                            address,
                            lan,
                            realm: false,
                            server_name,
                        },
                        true,
                    )
                }
                _ => (Action::None, false),
            },
            _ => (Action::None, false),
        }
    }
    /// The world list has the keyboard: no search box focus.
    pub fn list_focused(&self) -> bool {
        matches!(self.mode, Mode::Select { .. }) && !self.search_focused
    }
    /// `WorldListEntry.keyPressed`: the selected world joins, as its click does.
    fn join_selected(&mut self) -> Action {
        let Mode::Select { worlds, selected } = &self.mode else {
            return Action::None;
        };
        let Some(world) = selected.and_then(|i| worlds.get(i)).cloned() else {
            return Action::None;
        };
        if !world.can_play() {
            return Action::None;
        }
        self.play(world)
    }
    pub fn tab(&mut self) {
        self.tab_dir(false, (854.0, 480.0));
    }
    fn tab_players(&mut self, reverse: bool, (w, h): (f32, f32)) -> bool {
        use crate::realms::PlayerColumn;
        let Mode::Realms(screen) = &mut self.mode else {
            return false;
        };
        if !screen.players_tab_ready() {
            return false;
        }
        let buttons = screen.buttons(w.ceil(), h.ceil());
        // The tab's list precedes its Invite row and the configure-screen footer.
        let enabled: Vec<_> = [67, 68, 64, 32]
            .into_iter()
            .filter(|id| buttons.iter().any(|b| b.5 == *id && b.4))
            .collect();
        if let Some(id) = self.focused_button {
            if let Some(i) = enabled.iter().position(|&b| b == id) {
                let next = if reverse {
                    i.checked_sub(1)
                } else {
                    Some(i + 1)
                };
                if let Some(id) = next.and_then(|i| enabled.get(i)) {
                    self.focused_button = Some(*id);
                    return true;
                }
            }
            screen.clear_players_focus();
            self.focused_button = if screen.enter_player_focus(
                reverse,
                if reverse {
                    PlayerColumn::Remove
                } else {
                    PlayerColumn::Operator
                },
                (w, h),
            ) {
                None
            } else if reverse {
                enabled.last().copied()
            } else {
                enabled.first().copied()
            };
        } else if !reverse || screen.players_list_focused() {
            if !screen.tab_player_focus(reverse, (w, h)) {
                screen.clear_players_focus();
                self.focused_button = if reverse {
                    enabled.last().copied()
                } else {
                    enabled.first().copied()
                };
            }
        } else {
            self.focused_button = enabled.last().copied();
        }
        true
    }

    /// Tab navigation through widgets and fields in either forward or reverse order.
    pub fn tab_dir(&mut self, reverse: bool, size: (f32, f32)) {
        if self.tab_players(reverse, size) {
            return;
        }
        if matches!(self.mode, Mode::Realms(_)) {
            // `RealmsScreen`'s buttons take the keyboard like every other screen's: Tab
            // steps through the enabled ones (`MenuTabBar`'s tabs included). A product
            // page's list is a stop too, after its last button, as `ObjectSelectionList`
            // is the screen's contents widget. Candidates come from the filtered
            // controls, as elsewhere: a removal hides the control from drawing and
            // hit-testing, so it must not stay a Tab stop either. Realms buttons export
            // as `button-{id}`, their fallback child id.
            let (w, h) = size;
            let (enabled, list) = match &self.mode {
                Mode::Realms(screen) => (
                    screen
                        .buttons(w, h)
                        .iter()
                        .filter(|b| b.4 && !self.is_child_removed(&format!("button-{}", b.5)))
                        .map(|b| b.5)
                        .collect::<Vec<u8>>(),
                    screen.list_stop(),
                ),
                _ => (Vec::new(), false),
            };
            let focus = &mut self.focused_button;
            *focus = match (*focus, reverse) {
                (Some(cur), false) => match enabled.iter().position(|&id| id == cur) {
                    Some(pos) => enabled
                        .get(pos + 1)
                        .copied()
                        .or_else(|| if list { None } else { enabled.first().copied() }),
                    None => enabled.first().copied(),
                },
                (Some(cur), true) => match enabled.iter().position(|&id| id == cur) {
                    Some(pos) => pos
                        .checked_sub(1)
                        .and_then(|pos| enabled.get(pos))
                        .copied()
                        .or_else(|| if list { None } else { enabled.last().copied() }),
                    None => enabled.last().copied(),
                },
                (None, false) => enabled.first().copied(),
                (None, true) => enabled.last().copied(),
            };
            return;
        }
        if self.rules.get_mut().is_some() {
            return;
        }
        if matches!(self.mode, Mode::Multiplayer(_)) {
            let (w, h) = size;
            let enabled: Vec<u8> = self
                .buttons(w, h)
                .iter()
                .filter(|b| b.enabled)
                .map(|b| b.id)
                .collect();
            if let Mode::Multiplayer(screen) = &mut self.mode {
                screen.tab_dir(reverse, &enabled, &mut self.focused_button);
            }
            return;
        }
        let (w, h) = size;
        let buttons = self.buttons(w, h);
        let enabled: Vec<u8> = buttons.iter().filter(|b| b.enabled).map(|b| b.id).collect();

        match &mut self.mode {
            Mode::Select { .. } => {
                if self.search_focused {
                    // Tab leaves the search box for the world list, where the
                    // arrow keys pick a row and Enter or Space joins it.
                    self.search_focused = false;
                    self.focused_button = None;
                } else if let Some(cur) = self.focused_button {
                    if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                        if !reverse && pos + 1 < enabled.len() {
                            self.focused_button = Some(enabled[pos + 1]);
                        } else if reverse && pos > 0 {
                            self.focused_button = Some(enabled[pos - 1]);
                        } else {
                            self.focused_button = None;
                            self.search_focused = true;
                        }
                    } else {
                        self.focused_button = None;
                        self.search_focused = true;
                    }
                } else if let Some(first) = if reverse {
                    enabled.last().copied()
                } else {
                    enabled.first().copied()
                } {
                    // The list had focus: Tab moves on to the buttons.
                    self.focused_button = Some(first);
                } else {
                    self.search_focused = true;
                }
            }
            Mode::Create { focus, options, .. } => {
                let field_id = if options.tab == 1 { 1 } else { 0 };
                if *focus != 2 {
                    *focus = 2;
                    self.focused_button = if reverse {
                        enabled.last().copied()
                    } else {
                        enabled.first().copied()
                    };
                } else if let Some(cur) = self.focused_button {
                    if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                        if !reverse && pos + 1 < enabled.len() {
                            self.focused_button = Some(enabled[pos + 1]);
                        } else if reverse && pos > 0 {
                            self.focused_button = Some(enabled[pos - 1]);
                        } else {
                            self.focused_button = None;
                            *focus = field_id;
                        }
                    } else {
                        self.focused_button = None;
                        *focus = field_id;
                    }
                } else {
                    *focus = field_id;
                }
            }
            Mode::Edit { focused, .. } => {
                if *focused {
                    *focused = false;
                    self.focused_button = if reverse {
                        enabled.last().copied()
                    } else {
                        enabled.first().copied()
                    };
                } else if let Some(cur) = self.focused_button {
                    if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                        if !reverse && pos + 1 < enabled.len() {
                            self.focused_button = Some(enabled[pos + 1]);
                        } else if reverse && pos > 0 {
                            self.focused_button = Some(enabled[pos - 1]);
                        } else {
                            self.focused_button = None;
                            *focused = true;
                        }
                    } else {
                        self.focused_button = None;
                        *focused = true;
                    }
                } else {
                    *focused = true;
                }
            }
            _ => {
                if enabled.is_empty() {
                    return;
                }
                let next = match self.focused_button {
                    Some(cur) => {
                        if let Some(pos) = enabled.iter().position(|&id| id == cur) {
                            if reverse {
                                if pos == 0 {
                                    enabled.last().copied()
                                } else {
                                    Some(enabled[pos - 1])
                                }
                            } else {
                                if pos + 1 >= enabled.len() {
                                    enabled.first().copied()
                                } else {
                                    Some(enabled[pos + 1])
                                }
                            }
                        } else {
                            if reverse {
                                enabled.last().copied()
                            } else {
                                enabled.first().copied()
                            }
                        }
                    }
                    None => {
                        if reverse {
                            enabled.last().copied()
                        } else {
                            enabled.first().copied()
                        }
                    }
                };
                self.focused_button = next;
            }
        }
    }
    /// 2D spatial arrow key navigation across enabled buttons.
    pub fn arrow_key(&mut self, key: winit::keyboard::KeyCode, size: (f32, f32), shift: bool) {
        use winit::keyboard::KeyCode;
        if self.rules.get_mut().is_some() {
            return;
        }
        if self.has_caret_field() {
            return;
        }
        if self.focused_button.is_none()
            && let Mode::Multiplayer(screen) = &mut self.mode
            && matches!(key, KeyCode::ArrowUp | KeyCode::ArrowDown)
            && screen.arrow(key == KeyCode::ArrowUp, shift, size, &self.saves)
        {
            return;
        }
        if let Mode::Realms(screen) = &mut self.mode
            && screen.players_tab_ready()
        {
            use crate::realms::PlayerColumn;
            if self.focused_button.is_none() && screen.players_list_focused() {
                let column = screen
                    .focused_player_column()
                    .unwrap_or(PlayerColumn::Operator);
                if !screen.move_player_focus(key, size) && key == KeyCode::ArrowDown {
                    self.focused_button = Some(match column {
                        PlayerColumn::Operator => 67,
                        PlayerColumn::Remove => 68,
                    });
                    screen.clear_players_focus();
                }
                return;
            }
            if self.focused_button.is_none()
                || (key == KeyCode::ArrowUp && matches!(self.focused_button, Some(67 | 68)))
            {
                let column = if self.focused_button == Some(68) || key == KeyCode::ArrowLeft {
                    PlayerColumn::Remove
                } else {
                    PlayerColumn::Operator
                };
                if screen.enter_player_focus(key == KeyCode::ArrowUp, column, size) {
                    self.focused_button = None;
                    return;
                }
            }
        }
        // `RealmsPdpScreen.PdpList` and `RealmsMainScreen`'s server list: the arrows move
        // through the rows while the list has the focus (`ObjectSelectionList.nextFocusPath`);
        // the first one takes the near end.
        if self.focused_button.is_none()
            && let Mode::Realms(screen) = &mut self.mode
            && matches!(key, KeyCode::ArrowUp | KeyCode::ArrowDown)
            && (screen.pdp_arrow(key == KeyCode::ArrowUp)
                || screen.main_arrow(key == KeyCode::ArrowUp))
        {
            return;
        }
        if self.list_focused()
            && self.focused_button.is_none()
            && let Mode::Select { worlds, selected } = &mut self.mode
        {
            let len = worlds.len();
            if len > 0 {
                match key {
                    KeyCode::ArrowUp => {
                        *selected = Some(selected.map_or(0, |i| i.saturating_sub(1)));
                        return;
                    }
                    KeyCode::ArrowDown => {
                        *selected = Some(selected.map_or(0, |i| (i + 1).min(len - 1)));
                        return;
                    }
                    _ => {}
                }
            }
        }
        let (w, h) = size;
        let buttons = self.buttons(w, h);
        let enabled: Vec<&Button> = buttons.iter().filter(|b| b.enabled).collect();
        if enabled.is_empty() {
            return;
        }
        let Some(cur_id) = self.focused_button else {
            self.focused_button = Some(enabled[0].id);
            return;
        };
        let Some(cur_b) = enabled.iter().find(|b| b.id == cur_id) else {
            self.focused_button = Some(enabled[0].id);
            return;
        };
        let (cx, cy) = (cur_b.x + cur_b.w / 2.0, cur_b.y + 10.0);
        let mut best: Option<(u8, f32)> = None;
        for b in &enabled {
            if b.id == cur_id {
                continue;
            }
            let (bx, by) = (b.x + b.w / 2.0, b.y + 10.0);
            let (dx, dy) = (bx - cx, by - cy);
            let valid = match key {
                KeyCode::ArrowUp => dy < -4.0,
                KeyCode::ArrowDown => dy > 4.0,
                KeyCode::ArrowLeft => dx < -4.0,
                KeyCode::ArrowRight => dx > 4.0,
                _ => false,
            };
            if !valid {
                continue;
            }
            let dist = match key {
                KeyCode::ArrowUp | KeyCode::ArrowDown => dy.abs() + dx.abs() * 2.0,
                KeyCode::ArrowLeft | KeyCode::ArrowRight => dx.abs() + dy.abs() * 2.0,
                _ => f32::MAX,
            };
            if best.as_ref().is_none_or(|(_, d)| dist < *d) {
                best = Some((b.id, dist));
            }
        }
        if let Some((next_id, _)) = best {
            self.focused_button = Some(next_id);
        }
    }
    /// The focus moves the selection on this list, the controller's as well as the keyboard's:
    /// the superflat and single-biome ones, where a selected row only sits there. On the world
    /// list the controller leaves it to A.
    pub fn focus_selects_row(&self) -> bool {
        matches!(
            self.mode,
            Mode::CreateFlat { .. } | Mode::CreateBuffet { .. }
        )
    }
    /// The focus landed on the list row at `point`
    /// (`AbstractSelectionList.setFocused`): it is selected, never joined,
    /// and the search box no longer has the keys. Whether a row was there.
    pub fn focus_world_row(&mut self, point: (f32, f32), size: (f32, f32)) -> bool {
        if self.rules.get_mut().is_some() {
            return false;
        }
        match &mut self.mode {
            Mode::CreateFlat { flat, .. } => return flat::focus_row(flat, point, size),
            Mode::CreateBuffet { buffet, .. } => return buffet::focus_row(buffet, point, size),
            _ => {}
        }
        let Mode::Select { worlds, .. } = &self.mode else {
            return false;
        };
        let size = (size.0.ceil(), size.1.ceil());
        let Some(index) = self
            .world_row_at(worlds, point, size)
            .and_then(|(row, _)| self.visible_worlds(worlds).nth(row).map(|(i, _)| i))
        else {
            return false;
        };
        self.search_focused = false;
        if let Mode::Select { selected, .. } = &mut self.mode {
            *selected = Some(index);
        }
        true
    }
    /// Which screen the title shows (a new one starts the keyboard's focus
    /// again, `Screen.setInitialFocus`).
    pub fn screen_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&self.mode).hash(&mut hasher);
        if let Mode::Multiplayer(screen) = &self.mode {
            std::mem::discriminant(screen).hash(&mut hasher);
        }
        self.rules.borrow().is_some().hash(&mut hasher);
        hasher.finish()
    }
    /// The keyboard's focus left a text field for another widget: the field
    /// loses the keys (`EditBox.setFocused(false)`).
    pub fn blur_field(&mut self) {
        match &mut self.mode {
            Mode::Select { .. } => self.search_focused = false,
            Mode::Edit { focused, .. } => *focused = false,
            Mode::Create { focus, .. } => *focus = 2,
            _ => {}
        }
    }
    /// The server auto-reconnect retries now, once its countdown is over.
    pub fn due_retry(&mut self) -> Option<horizon_hooks::Reconnect> {
        match &mut self.mode {
            Mode::Multiplayer(screen) => screen.due_retry(),
            _ => None,
        }
    }
    pub(crate) fn remember_direct_address(&mut self) {
        if let Mode::Multiplayer(crate::multiplayer::Screen::Direct { address }) = &self.mode {
            self.last_server.clone_from(address);
        }
    }
    /// The selected server, a row up or down, if the server list is open with one selected.
    pub fn multiplayer_move_selected(&mut self, down: bool) -> bool {
        let Mode::Multiplayer(screen) = &mut self.mode else {
            return false;
        };
        screen.move_selected(down, &self.saves)
    }
    pub(crate) fn multiplayer_click(
        &mut self,
        hit: Option<u8>,
        x: f32,
        y: f32,
        size: (f32, f32),
    ) -> crate::multiplayer::Outcome {
        let Mode::Multiplayer(screen) = &mut self.mode else {
            return crate::multiplayer::Outcome::None;
        };
        match screen.click(hit, x, y, size, &self.saves) {
            crate::multiplayer::Outcome::Open(next) => {
                self.set_mode(Mode::Multiplayer(*next));
                crate::multiplayer::Outcome::None
            }
            outcome => outcome,
        }
    }
    /// A left press on the game rules (they need the atlas for text): whether
    /// it lands on a button, for its sound.
    pub fn press_rules(&mut self, atlas: &HudAtlas, cursor: (f32, f32), size: (f32, f32)) -> bool {
        let size = (size.0.ceil(), size.1.ceil());
        if self.confirm_experiments.borrow().is_some() {
            let click = self
                .confirm_experiments
                .borrow()
                .as_ref()
                .and_then(|s| s.click(atlas, cursor, size));
            match click {
                Some(confirm_experiments::Click::Details) => {
                    self.confirm_experiments
                        .borrow_mut()
                        .as_mut()
                        .unwrap()
                        .details = true;
                    return true;
                }
                Some(confirm_experiments::Click::Proceed) => {
                    let pending = self
                        .confirm_experiments
                        .borrow_mut()
                        .take()
                        .map(|s| s.pending);
                    // `tryApplyNewDataPacks` accepted: the packs apply, and
                    // their data is read again (`applyNewPackConfig`'s load
                    // screen).
                    if let Some(pending) = pending {
                        self.set_data_packs(pending);
                        self.preparing = true;
                    }
                    return true;
                }
                Some(confirm_experiments::Click::Back) => {
                    let screen = self.confirm_experiments.borrow();
                    let in_details = screen.as_ref().is_some_and(|s| s.details);
                    drop(screen);
                    if in_details {
                        self.confirm_experiments
                            .borrow_mut()
                            .as_mut()
                            .unwrap()
                            .details = false;
                    } else {
                        // `onAbort`: the confirm declines, the Data Packs
                        // screen reopens (the game side holds the folder).
                        self.confirm_experiments.borrow_mut().take();
                        self.reopen_data_packs = true;
                    }
                    return true;
                }
                None => return false,
            }
        }
        if self.experiments.borrow().is_some() {
            // A press that holds the scrollbar takes no switch and sounds
            // no button.
            if self
                .experiments
                .borrow()
                .as_ref()
                .is_some_and(|s| s.press_scroll(atlas, cursor, size))
            {
                return false;
            }
            let click = self
                .experiments
                .borrow()
                .as_ref()
                .and_then(|s| s.click(atlas, cursor, size));
            match click {
                // ExperimentsScreen: a switch only flips the screen's own
                // list; the selection is written back when Done is pressed.
                Some(experiments::Click::Switch(i)) => {
                    if let Some(f) = self
                        .experiments
                        .borrow_mut()
                        .as_mut()
                        .and_then(|s| s.flags.get_mut(i))
                    {
                        f.enabled = !f.enabled;
                    }
                    return true;
                }
                Some(experiments::Click::Outcome(outcome)) => {
                    // ExperimentsScreen.onDone: the other packs keep their
                    // order, the selected features are appended in reverse
                    // screen order. Cancel drops the switches.
                    if outcome == experiments::Outcome::Done
                        && let Mode::Create { options, .. } = &mut self.mode
                        && let Some(flags) = self.experiments.borrow().as_ref().map(|s| {
                            s.flags
                                .iter()
                                .map(|f| (f.id.clone(), f.enabled))
                                .collect::<Vec<_>>()
                        })
                    {
                        for (id, _) in &flags {
                            options.data_packs.retain(|p| p != id);
                        }
                        for (id, _) in flags.iter().rev().filter(|(_, e)| *e) {
                            options.data_packs.push(id.clone());
                        }
                    }
                    *self.experiments.get_mut() = None;
                    // `applyNewPackConfig`'s load screen: the data is read
                    // again for the packs the screen picked (Done only).
                    if outcome == experiments::Outcome::Done {
                        self.preparing = true;
                    }
                    return true;
                }
                None => return false,
            }
        }
        let Some(rules) = self.rules.get_mut() else {
            return false;
        };
        let sound = rules.clicks_button(atlas, cursor, size);
        let exit = rules.click(atlas, cursor, size);
        if let Some(exit) = exit {
            self.close_rules(exit);
        }
        sound
    }
    /// WorldCreationGameRulesScreen's exit callback: Done keeps the edited
    /// rules (`setGameRules`), Cancel drops them.
    fn close_rules(&mut self, exit: Exit) {
        *self.rules.get_mut() = None;
        if let (Exit::Apply(changes), Mode::Create { options, .. }) = (exit, &mut self.mode) {
            options.rules = options
                .rules
                .copy_with_features(&options.enabled_features(&self.resources));
            for (name, value) in changes {
                options.rules.set(&name, value);
            }
        }
    }
    /// `Gui.buildInitialScreens`' chain: the next queued ban notice, else the title.
    fn next_ban_notice(&mut self) {
        let mode = match self.ban_queue.pop_front() {
            Some(notice) => Mode::BanNotice(notice),
            None => Mode::Main,
        };
        self.set_mode(mode);
    }
    /// `DisconnectedScreen.init`: while the account may not play multiplayer, the disconnect
    /// screen's button is "Back to Title Screen" and opens the title, whatever its parent.
    pub fn disconnected_without_multiplayer(&mut self) {
        if !self.allows_multiplayer
            && let Mode::Multiplayer(crate::multiplayer::Screen::Disconnected { back, .. }) =
                &mut self.mode
        {
            *back = crate::multiplayer::DisconnectBack::NoMultiplayer;
        }
    }
    /// A Realm's disconnect screen's Back: `RealmsConnect.onlineScreen`, the Realms screen
    /// the player joined from. Its `lastScreen` is not the screen showing, so
    /// `redirectToPdpIfNoRealms` stays off. Through `set_mode`: a gated title asks for it.
    fn open_realms_after_disconnect(&mut self) {
        self.set_mode(Mode::Realms(crate::realms::Screen::with_saves(Some(
            self.saves.clone(),
        ))));
    }
    /// The account fetches vanilla starts in `Minecraft`'s constructor
    /// (`userPropertiesFuture`, `profileFuture`), run once per launch on a thread, only
    /// for a real online session (offline and demo have none). Their result decides
    /// `allowsMultiplayer` and queues `Gui.addInitialScreens`' ban notices, which open
    /// as soon as the title is showing.
    fn poll_account(&mut self) {
        use crate::ban_notice::initial_notices;
        use std::sync::atomic::Ordering;
        let Some(session) = crate::auth::current() else {
            return;
        };
        if !ACCOUNT_FETCH_STARTED.swap(true, Ordering::Relaxed) {
            let session = session.clone();
            let spawned = std::thread::Builder::new()
                .name("Account status".into())
                .spawn(move || {
                    store_account_status(crate::auth::fetch_account_status(&session));
                });
            if spawned.is_err() {
                log::warn!("Horizon: could not start the account status fetch");
            }
        }
        let Some(status) = account_status() else {
            return;
        };
        self.allows_multiplayer = status.allows_multiplayer();
        if let Some(reason) = status.multiplayer_disabled_reason() {
            self.multiplayer_disabled = reason;
        }
        self.disconnected_without_multiplayer();
        apply_fetched_account_properties();
        if !ACCOUNT_NOTICES_QUEUED.swap(true, Ordering::Relaxed) {
            self.ban_queue
                .extend(initial_notices(&status, &session.name));
        }
        if matches!(self.mode, Mode::Main) {
            self.next_ban_notice();
        }
    }
    pub fn escape(&mut self) {
        // GenericMessageScreen.shouldCloseOnEsc is false: the preparing
        // read takes no input, the player's options survive it.
        if self.preparing {
            return;
        }
        if self.confirm_experiments.get_mut().take().is_some() {
            self.reopen_data_packs = true;
            return;
        }
        if self.experiments.get_mut().take().is_some() {
            return;
        }
        if let Some(rules) = self.rules.get_mut() {
            if let Some(exit) = rules.escape() {
                self.close_rules(exit);
            }
            return;
        }
        self.remember_direct_address();
        if let Mode::Multiplayer(screen) = &self.mode {
            match screen.escape(&self.saves) {
                crate::multiplayer::Outcome::Open(next) => {
                    self.set_mode(Mode::Multiplayer(*next));
                    return;
                }
                crate::multiplayer::Outcome::Realms => {
                    self.open_realms_after_disconnect();
                    return;
                }
                _ => {}
            }
        }
        if let Mode::Realms(screen) = &mut self.mode {
            let was_players = screen.players_tab_ready();
            if !screen.escape() {
                if was_players != screen.players_tab_ready() {
                    self.focused_button = None;
                }
                return;
            }
        }
        match &self.mode {
            // OptimizeWorldScreen: `shouldCloseOnEsc` is false; the Backup wait takes no input.
            Mode::Backup { .. } | Mode::Optimize { .. } => {}
            Mode::MissingMods { .. } => self.leave_closed_for_missing_mods(),
            // DatapackLoadFailureScreen: `shouldCloseOnEsc` is false; its alert's is true.
            Mode::DatapackFailure {
                safe_failed: false, ..
            } => {}
            Mode::DatapackFailure { folder, .. } => {
                let folder = folder.clone();
                self.back_from_world(&folder);
            }
            // BackupConfirmScreen.keyPressed: Escape runs `onCancel`, the Edit World screen again.
            Mode::OptimizeConfirm { world, name, .. } | Mode::AdoptBiomeRegions { world, name } => {
                self.edit_world(name.clone(), world.clone())
            }
            Mode::Edit { world, .. }
            | Mode::Delete { world }
            | Mode::Recover { world, .. }
            | Mode::Recovered { world, .. }
            | Mode::LowDiskSpace { world }
            | Mode::MissingBiomeRegions { world, .. }
            | Mode::BackupBeforeUpgrade { world, .. } => {
                let folder = world.folder.clone();
                self.back_from_world(&folder);
            }
            Mode::Error { return_to, .. } => self.set_mode(*return_to.clone()),
            Mode::CreateFlat { .. } => {
                if matches!(&self.mode, Mode::CreateFlat { flat, .. } if flat.page == flat::Page::Presets)
                {
                    if let Mode::CreateFlat { flat, .. } = &mut self.mode {
                        flat.back_to_layers();
                    }
                } else {
                    self.close_flat(false);
                }
            }
            Mode::CreateBuffet { .. } => self.close_buffet(false),
            Mode::CreatePreset { .. } => self.close_preset_editor(false),
            Mode::Create { .. } => self.cancel_create(),
            // ConfirmScreen.keyPressed: Escape answers no, back to Create New World.
            Mode::ConfirmCreation { create } => self.set_mode((**create).clone()),
            // Screen.keyPressed: Escape closes the screen, which fades out.
            Mode::Onboarding(_) => self.onboarding_close(),
            Mode::GraphicsApi(_) => self.escape_graphics_api(),
            // ConfirmScreen.keyPressed: Escape answers no, which runs `next`.
            Mode::BanNotice(_) => self.next_ban_notice(),
            _ => self.set_mode(Mode::Main),
        }
    }
    /// `JoinMultiplayerScreen.keyPressed`: F5 refreshes the server list as
    /// Refresh does (`refreshServerList`).
    pub fn refresh_servers(&mut self) {
        if let Mode::Multiplayer(screen @ crate::multiplayer::Screen::List { .. }) = &mut self.mode
        {
            *screen = crate::multiplayer::Screen::list(&self.saves);
            screen.keep_pings(&mut self.known_pings, false);
        }
    }
}
/// Whether `saves/<folder>` is a save as the title's list sees it (a level.dat or level.dat_old), with no
/// containment check: ordinary Play meets a link out of `saves/` at its own symlink alert.
pub fn is_save_folder(saves: &Path, folder: &str) -> bool {
    read_world(&saves.join(folder), folder.to_owned()).is_some()
}
/// The save `folder` names under `saves`, for a native mod's request: a world as the title's list sees
/// it (`list_worlds`: a level.dat or level.dat_old in the folder), whose folder resolves inside `saves`,
/// so a link pointing out of it does not count. Nothing is created: a folder that is not a save is None.
pub fn world_request_entry(saves: &Path, folder: &str) -> Option<WorldEntry> {
    let (Ok(root), Ok(dir)) = (
        std::fs::canonicalize(saves),
        std::fs::canonicalize(saves.join(folder)),
    ) else {
        return None;
    };
    if !dir.is_dir() || dir == root || !dir.starts_with(&root) {
        return None;
    }
    read_world(&saves.join(folder), folder.to_owned())
}
/// The question of `Mode::WorldRequest`: the mod, then the save by its name and folder.
fn world_request_text(mods: &str, world: &WorldEntry) -> String {
    translate(
        "horizon.world_request.message",
        "%s asks to open the world \"%s\" (saves/%s).",
        &[&mods, &world.name, &world.folder],
    )
}
/// Where the question of `Mode::WorldRequest` lays out in a viewport `w` by `h` GUI pixels: its title, the
/// message in the `top..bottom` area (which scrolls when the message is longer), and the row of Yes and No at
/// `buttons_y`, each `button_w` wide, left edges `yes_x` and `no_x`. The row stays inside the viewport whatever
/// the message holds, and in a viewport narrower than two full buttons the buttons narrow instead of leaving it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WorldRequestLayout {
    pub(crate) title_y: f32,
    pub(crate) top: f32,
    pub(crate) bottom: f32,
    pub(crate) buttons_y: f32,
    pub(crate) button_w: f32,
    pub(crate) yes_x: f32,
    pub(crate) no_x: f32,
}
pub(crate) fn world_request_layout((w, h): (f32, f32)) -> WorldRequestLayout {
    let top = 36.0;
    let buttons_y = h.ceil() - 52.0;
    let centre = (w.ceil() / 2.0).floor();
    // Two buttons 4 apart around the centre, 6 from the edges at the narrowest, 150 wide when there is room.
    let button_w = (centre - 6.0).clamp(20.0, 150.0);
    WorldRequestLayout {
        title_y: 12.0,
        top,
        bottom: (buttons_y - 8.0).max(top + 9.0),
        buttons_y,
        button_w,
        yes_x: centre - 2.0 - button_w,
        no_x: centre + 2.0,
    }
}
/// How far the question's message is drawn up, in pixels, for a scroll amount: exact, so that the last line
/// of a message that does not fill whole lines still reaches the bottom of its area.
pub(crate) fn world_request_offset(amount: f32) -> f32 {
    amount.floor()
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
const SEARCH: crate::clipboard::FieldId = ("world.search", 0);
const EDIT_NAME: crate::clipboard::FieldId = ("world.edit-name", 0);
const WORLD_NAME: crate::clipboard::FieldId = ("world.name", 0);
const WORLD_SEED: crate::clipboard::FieldId = ("world.seed", 0);
const FLAT_SHARE: crate::clipboard::FieldId = ("world.flat-share", 0);
/// The focused field of the world screens and the server screens: the list's
/// search, a world name or seed, or Add Server, Direct Connection and Join a
/// Friend.
fn caret_field<'a>(
    mode: &'a mut Mode,
    search_focused: bool,
    search: &'a mut String,
) -> Option<(crate::clipboard::FieldId, &'a mut String, usize)> {
    match mode {
        Mode::Select { .. } if search_focused => Some((SEARCH, search, 50)),
        Mode::Edit {
            name,
            focused: true,
            ..
        } => Some((EDIT_NAME, name, 32)),
        Mode::Create {
            name, seed, focus, ..
        } => match focus {
            0 => Some((WORLD_NAME, name, 32)),
            1 => Some((WORLD_SEED, seed, 32)),
            _ => None,
        },
        Mode::Multiplayer(screen) => screen.focused_text(),
        Mode::Realms(screen) => screen.focused_text(),
        Mode::CreateFlat { flat, .. } if flat.page == flat::Page::Presets && flat.share_focused => {
            Some((FLAT_SHARE, &mut flat.share, 1230))
        }
        // CreateBuffetWorldScreen's search box.
        Mode::CreateBuffet { buffet, .. } if buffet.query_focused => {
            Some((buffet::SEARCH, &mut buffet.query, 50))
        }
        _ => None,
    }
}

#[cfg(test)]
mod classic_tests {
    use super::*;

    fn empty_title() -> Title {
        Title::new(
            PathBuf::new(),
            Path::new("/nonexistent/horizon-test-resources"),
            "",
        )
    }

    fn empty_realms() -> crate::realms::Screen {
        let mut screen = crate::realms::Screen::with_saves(None);
        screen.state = crate::realms::FetchState::Loaded(Vec::new());
        screen
    }

    fn add_realm_screen() -> crate::realms::Screen {
        let mut screen = empty_realms();
        screen.click(Some(13), 0.0, 0.0, (854.0, 480.0));
        screen
    }

    /// Tab is how a keyboard player reaches the world list: from the search
    /// box it hands focus to the list (where the arrow keys pick a row and
    /// Enter joins it), and from the list it moves on to the buttons.
    #[test]
    fn tab_walks_from_the_search_box_to_the_world_list() {
        let mut title = empty_title();
        title.mode = Mode::Select {
            worlds: Vec::new(),
            selected: None,
        };
        title.search_focused = true;
        title.focused_button = None;
        title.tab_dir(false, (854.0, 480.0));
        assert!(!title.search_focused, "the search box lets go");
        assert!(
            title.focused_button.is_none() && title.list_focused(),
            "the world list has focus"
        );
        title.tab_dir(false, (854.0, 480.0));
        assert!(
            title.focused_button.is_some(),
            "the next Tab reaches the buttons"
        );
    }

    /// Tab reaches the Realms screen's buttons too: the focus is the same
    /// `focused_button` every other screen uses.
    #[test]
    fn tab_reaches_the_realms_screens_buttons() {
        let mut title = empty_title();
        let screen = empty_realms();
        title.mode = Mode::Realms(screen);
        title.focused_button = None;
        title.tab_dir(false, (854.0, 480.0));
        assert!(
            title.focused_button.is_some(),
            "the first Tab focuses a Realms button"
        );
        let first = title.focused_button;
        title.tab_dir(false, (854.0, 480.0));
        assert!(title.focused_button.is_some());
        assert_ne!(title.focused_button, first, "and the next moves on");
    }

    /// A control a `screen_init_post` listener removed is not a Tab stop on
    /// the Realms screen either, even though that screen's buttons come from
    /// its own list rather than `Title::buttons`.
    #[test]
    fn tab_skips_removed_realms_buttons() {
        let mut title = empty_title();
        let screen = empty_realms();
        let removed_id = screen
            .buttons(854.0, 480.0)
            .into_iter()
            .find(|b| b.4)
            .map(|b| b.5)
            .expect("Realms Main always supplies an enabled button");
        title.mode = Mode::Realms(screen);
        title.set_removed_children([format!("button-{removed_id}")].into_iter().collect());
        title.focused_button = None;
        title.tab_dir(false, (854.0, 480.0));
        assert_ne!(
            title.focused_button,
            Some(removed_id),
            "Tab must not focus the removed Realms control"
        );
        assert!(
            title.focused_button.is_some(),
            "the remaining Realms controls are still Tab stops"
        );
    }

    /// The mouse wheel cycles a create-world button only while the control
    /// is present: removing `game-mode` stops the wheel over its old bounds
    /// from changing the game mode.
    #[test]
    fn wheel_does_not_cycle_a_removed_game_mode_button() {
        let size = (854.0, 480.0);
        let options = WorldOptions::default();
        let game_mode = create_world::buttons(size.0, size.1, false, &options, false)
            .into_iter()
            .find(|b| b.agent_id == Some("game-mode"))
            .expect("the game-mode cycle button");
        let cursor = (game_mode.x + game_mode.w / 2.0, game_mode.y + 10.0);
        let create = |title: &mut Title| {
            title.mode = Mode::Create {
                name: String::new(),
                seed: String::new(),
                creative: false,
                focus: 0,
                options: WorldOptions::default(),
            };
        };
        let creative = |title: &Title| match &title.mode {
            Mode::Create { creative, .. } => *creative,
            _ => unreachable!(),
        };
        // Positive control: present, the wheel cycles it.
        let mut title = empty_title();
        create(&mut title);
        assert!(title.scroll_worlds(1.0, cursor, size));
        assert!(creative(&title), "the wheel cycled the game mode");
        // Removed: the same wheel stroke does nothing.
        let mut title = empty_title();
        create(&mut title);
        title.set_removed_children(["game-mode".to_owned()].into_iter().collect());
        assert!(!title.scroll_worlds(1.0, cursor, size));
        assert!(!creative(&title), "a removed control does not cycle");
    }

    /// Enter activates the Realms button the keyboard focus is on, the way it
    /// does on every other screen.
    #[test]
    fn enter_presses_the_focused_realms_button() {
        let mut title = empty_title();
        let screen = empty_realms();
        title.mode = Mode::Realms(screen);
        title.focused_button = Some(13);
        title.confirm_key_size((854.0, 480.0));
        let Mode::Realms(screen) = &title.mode else {
            panic!("still the Realms screen");
        };
        assert!(matches!(
            screen.subscreen,
            crate::realms::SubScreen::AddRealm { .. }
        ));
    }

    /// `RealmsPdpScreen.PdpList`: the arrows move through the product page's rows while the
    /// list has the focus (`ObjectSelectionList.nextFocusPath`).
    #[test]
    fn the_pdp_rows_take_the_arrow_keys() {
        use winit::keyboard::KeyCode;
        let mut title = empty_title();
        let screen = add_realm_screen();
        title.mode = Mode::Realms(screen);
        title.focused_button = None;
        title.arrow_key(KeyCode::ArrowDown, (854.0, 480.0), false);
        let Mode::Realms(screen) = &title.mode else {
            panic!("still the Realms screen");
        };
        assert_eq!(screen.pdp_row, Some(0));
        title.arrow_key(KeyCode::ArrowDown, (854.0, 480.0), false);
        let Mode::Realms(screen) = &title.mode else {
            panic!("still the Realms screen");
        };
        assert_eq!(screen.pdp_row, Some(1));
    }

    /// A product page's list is a Tab stop: after its last button Tab goes to the list,
    /// and Tab from the list goes on to the first button.
    #[test]
    fn tab_reaches_the_pdp_list_and_back() {
        let mut title = empty_title();
        let screen = add_realm_screen();
        title.mode = Mode::Realms(screen);
        title.focused_button = None;
        for _ in 0..8 {
            title.tab_dir(false, (854.0, 480.0));
            if title.focused_button.is_none() {
                break;
            }
        }
        assert!(
            title.focused_button.is_none(),
            "Tab leaves the last button for the list"
        );
        title.tab_dir(false, (854.0, 480.0));
        assert!(
            title.focused_button.is_some(),
            "and Tab leaves the list for the first button"
        );
    }

    /// `AbstractSelectionList.mouseClicked`: a click on a product-page row selects it and
    /// takes the keyboard focus from the buttons.
    #[test]
    fn clicking_a_pdp_row_takes_the_keyboard_focus() {
        let mut title = empty_title();
        let screen = add_realm_screen();
        if let crate::realms::SubScreen::AddRealm { rows, .. } = &screen.subscreen {
            // The draw fills these in; one row of the PDP's width at the list's top.
            rows.borrow_mut().push([282.0, 44.0, 290.0, 61.0]);
        }
        title.mode = Mode::Realms(screen);
        title.focused_button = Some(40);
        let (action, _) = title.click(300.0, 50.0, (854.0, 480.0));
        assert!(matches!(action, Action::None));
        assert!(title.focused_button.is_none(), "the list has the focus");
        let Mode::Realms(screen) = &title.mode else {
            panic!("still the Realms screen");
        };
        assert_eq!(screen.pdp_row, Some(0));
    }

    /// Vanilla: clicking an EditBox focuses it, so a button focused earlier stops
    /// reacting to Space (which the box types).
    #[test]
    fn clicking_a_text_field_drops_the_focused_button() {
        let mut title = empty_title();
        title.mode = Mode::Create {
            name: String::new(),
            seed: String::new(),
            creative: false,
            focus: 0,
            options: WorldOptions::default(),
        };
        title.focused_button = Some(1);
        // A click inside the name field hits no button and focuses the field.
        let (_, [fx, fy, fw, fh]) = create_world::field_rect(854.0, 480.0, 0).unwrap();
        let (action, _) = title.click(fx + fw / 2.0, fy + fh / 2.0, (854.0, 480.0));
        assert!(matches!(action, Action::None));
        assert!(title.focused_button.is_none());
        assert!(title.has_caret_field());
        title.type_text(" ");
        match &title.mode {
            Mode::Create { name, .. } => assert_eq!(name, " "),
            _ => unreachable!(),
        }
    }

    #[test]
    fn ban_notices_chain_into_the_title_and_gate_multiplayer() {
        use crate::ban_notice::{BanDetails, Notice};
        let mut title = empty_title();
        let multiplayer = |title: &Title| {
            title
                .buttons(427.0, 240.0)
                .into_iter()
                .find(|b| b.id == 4)
                .unwrap()
                .enabled
        };
        assert!(multiplayer(&title));
        assert_eq!(title.button_tooltip(4), None);
        title.allows_multiplayer = false;
        assert!(!multiplayer(&title));
        // TitleScreen.getMultiplayerDisabledReason's tooltip, on Multiplayer and Realms.
        title.multiplayer_disabled = "title.multiplayer.disabled.banned.temporary";
        for id in [4, 8] {
            assert_eq!(
                title.button_tooltip(id),
                Some("title.multiplayer.disabled.banned.temporary")
            );
        }
        assert_eq!(title.button_tooltip(1), None);
        // Gui.buildInitialScreens: each notice runs `next`, the last one opens the title.
        let ban = BanDetails {
            expires_ms: None,
            reason: None,
            reason_message: None,
        };
        title.ban_queue = [Notice::Name("Steve".into()), Notice::Skin].into();
        title.mode = Mode::BanNotice(Notice::Multiplayer(ban));
        assert_eq!(title.buttons(427.0, 240.0).len(), 3);
        title.escape();
        assert!(matches!(&title.mode, Mode::BanNotice(Notice::Name(n)) if n == "Steve"));
        title.escape();
        assert!(matches!(title.mode, Mode::BanNotice(Notice::Skin)));
        title.next_ban_notice();
        assert!(matches!(title.mode, Mode::Main));
    }

    #[test]
    fn the_bottom_text_button_opens_the_credits() {
        // TitleScreen.init's PlainTextButton: a press inside its drawn rect.
        let mut title = empty_title();
        title.credits_button.set([300.0, 230.0, 120.0, 10.0]);
        assert_eq!(
            title.click(310.0, 235.0, (427.0, 240.0)),
            (Action::Credits, true)
        );
        assert_eq!(
            title.click(310.0, 225.0, (427.0, 240.0)),
            (Action::None, false)
        );
    }

    #[test]
    fn classic_main_menu_icons_route_friends_language_and_accessibility() {
        crate::net::JOINS_FRIENDS_IN_TEST.set(true);
        let mut title = empty_title();
        for (w, h) in [(960.0, 523.0), (480.0, 320.0), (427.0, 240.0)] {
            let buttons = title.buttons(w, h);
            let cx = (w / 2.0).floor();
            let y = (h / 4.0).floor() + 48.0;
            for (id, x, enabled, icon) in [
                (5, cx - 34.0, true, "friends/friends"),
                (6, cx - 10.0, true, "icon/language"),
                (7, cx + 14.0, true, "icon/accessibility"),
            ] {
                let b = buttons.iter().find(|b| b.id == id).unwrap();
                assert_eq!(
                    (b.x, b.y, b.w, b.enabled, b.icon),
                    (x, y + 72.0, 20.0, enabled, Some((icon, 15.0)))
                );
                assert_eq!(
                    title.click(x + 10.0, y + 82.0, (w, h)),
                    match id {
                        6 => (Action::Language, true),
                        7 => (Action::Accessibility, true),
                        _ => (Action::None, true),
                    }
                );
                if id == 5 {
                    assert!(matches!(
                        title.mode,
                        Mode::Multiplayer(crate::multiplayer::Screen::Friend { .. })
                    ));
                    title.mode = Mode::Main;
                }
            }
            for id in [2, 3] {
                assert_eq!(buttons.iter().find(|b| b.id == id).unwrap().y, y + 96.0);
            }
            // The four-pixel gaps around icons must not activate a button.
            assert_eq!(
                title.click(cx + 12.0, y + 82.0, (w, h)),
                (Action::None, false)
            );
            assert_eq!(
                title.click(cx + 24.0, y + 92.0, (w, h)),
                (Action::None, false)
            );
        }
    }

    #[test]
    fn an_added_button_takes_a_full_row_below_realms_only_while_it_shows() {
        struct WhenMods;
        impl horizon_hooks::title::Button for WhenMods {
            fn label(&self) -> &'static str {
                "horizon.mods.screen.title"
            }
            fn shown(&self, title: &horizon_hooks::title::Title) -> bool {
                title.mods > 0
            }
            fn opens(&self) -> horizon_hooks::title::Opens {
                horizon_hooks::title::Opens::Mods
            }
        }
        static BUTTON: WhenMods = WhenMods;
        static REGISTERED: [&dyn horizon_hooks::title::Button; 1] = [&BUTTON];

        let mut title = empty_title();
        title.added_buttons_override = Some(&REGISTERED);

        // With 0 mods, the button is hidden and vanilla's exact layout is preserved.
        let (w, h): (f32, f32) = (427.0, 240.0);
        let cx = (w / 2.0).floor();
        let vanilla_y = (h / 4.0).floor() + 48.0;
        let buttons = title.buttons(w, h);
        assert!(buttons.iter().all(|b| b.id < ADDED_BUTTON_BASE));
        assert_eq!(
            buttons.iter().find(|b| b.id == 8).unwrap().y,
            vanilla_y + 48.0
        );
        assert_eq!(
            buttons.iter().find(|b| b.id == 6).unwrap().y,
            vanilla_y + 72.0
        );
        assert_eq!(
            buttons.iter().find(|b| b.id == 3).unwrap().y,
            vanilla_y + 96.0
        );

        // With 1 mod installed, the added button takes a full-width row below Realms,
        // lifting on the short 427x240 screen so Options/Quit stay clear of the copyright line.
        title.mods = 1;
        let buttons = title.buttons(w, h);
        let realms = buttons.iter().find(|b| b.id == 8).unwrap();
        let added = buttons.iter().find(|b| b.id == ADDED_BUTTON_BASE).unwrap();
        assert_eq!(title.child_id(added), "mods");
        let icon = buttons.iter().find(|b| b.id == 6).unwrap();
        let options = buttons.iter().find(|b| b.id == 3).unwrap();
        assert_eq!((added.x, added.w, added.enabled), (cx - 100.0, 200.0, true));
        assert_eq!(added.y, realms.y + 24.0);
        assert_eq!(added.y, 160.0);
        assert_eq!(icon.y, added.y + 24.0);
        assert_eq!(options.y, added.y + 48.0);
        assert!(options.y + 20.0 <= h - 10.0);
        assert_eq!(
            title.click(added.x + 100.0, added.y + 10.0, (w, h)),
            (Action::Mods, true)
        );
    }

    #[test]
    fn splash_selection_filters_the_forbidden_hash_and_has_no_fallback() {
        let hidden = "This message will never appear on the splash screen, isn't that weird?";
        assert_eq!(
            horizon_core::random::java_string_hash(hidden.encode_utf16()),
            125780783
        );
        let text = format!("\n First! \r\n{hidden}\nSecond!\n");
        for index in 0..6 {
            assert_eq!(
                choose_splash(&text, index, (10, 15)).as_deref(),
                Some(["", "First!", "Second!"][index % 3])
            );
        }
        assert_eq!(choose_splash(" \r\n", 42, (10, 15)).as_deref(), Some(""));
        for text in ["", hidden] {
            assert_eq!(choose_splash(text, 42, (10, 15)), None);
        }
    }

    #[test]
    fn special_date_splashes_override_resources_even_when_the_list_is_empty() {
        for (date, expected) in [
            ((12, 24), "Merry X-mas!"),
            ((1, 1), "Happy new year!"),
            ((10, 31), "OOoooOOOoooo! Spooky!"),
        ] {
            for text in ["", "Ordinary splash!"] {
                assert_eq!(choose_splash(text, 0, date).as_deref(), Some(expected));
            }
        }
    }

    #[test]
    fn classic_logo_and_icon_geometry_matches_minecraft() {
        let root = Path::new("/nonexistent/horizon-test-resources");
        let mut atlas = HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        )
        .unwrap();
        let r = crate::hud::Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1024,
            h: 256,
        };
        atlas.sprites.insert("gui/title/minecraft".into(), r);
        atlas.sprites.insert(
            "gui/title/edition".into(),
            crate::hud::Rect { w: 128, h: 16, ..r },
        );
        for (i, icon) in ["friends/friends", "icon/language", "icon/accessibility"]
            .into_iter()
            .enumerate()
        {
            atlas.sprites.insert(
                format!("gui/sprites/{icon}"),
                crate::hud::Rect {
                    u0: 0.25 + i as f32 * 0.125,
                    w: 15,
                    h: 15,
                    ..r
                },
            );
        }
        let mut title = Title::new(PathBuf::new(), root, "");
        title.splash = Some("Visible splash!".into());
        let mut batch = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut batch, (0.0, 0.0), false, &mut |_, _| {});
        let cx = (batch.width / 2.0).floor();
        assert_eq!(batch.vertices[0].pos, [cx - 128.0, 30.0]);
        assert_eq!(batch.vertices[2].pos, [cx + 128.0, 74.0]);
        assert_eq!(batch.vertices[2].uv, [1.0, 44.0 / 64.0]);
        assert_eq!(batch.vertices[6].pos, [cx - 64.0, 67.0]);
        assert_eq!(batch.vertices[8].pos, [cx + 64.0, 81.0]);
        assert_eq!(batch.vertices[8].uv, [1.0, 14.0 / 16.0]);
        for i in 0..3 {
            let quad = batch
                .vertices
                .as_chunks::<6>()
                .0
                .iter()
                .find(|quad| quad[0].uv == [0.25 + i as f32 * 0.125, 0.0])
                .unwrap();
            let x = cx - 34.0 + i as f32 * 24.0 + 3.0;
            let y = (batch.height / 4.0).floor() + 48.0 + 72.0 + 3.0;
            assert_eq!(quad[0].pos, [x, y]);
            assert_eq!(quad[2].pos, [x + 15.0, y + 15.0]);
            assert!(quad.iter().all(|v| v.color == u32::MAX));
        }
        assert!(
            batch.vertices[12..]
                .iter()
                .any(|v| v.color == rgba(255, 255, 0, 255))
        );
        let settings = crate::settings::Settings::parse("hideSplashTexts:true\n");
        for (hide_splash, splash) in [
            (
                settings.file.bool("hideSplashTexts"),
                Some("Hidden splash!".into()),
            ),
            (false, None),
        ] {
            title.splash = splash;
            let mut hidden = HudBatch::scratch([1920, 1080]);
            title.draw(&atlas, &mut hidden, (0.0, 0.0), hide_splash, &mut |_, _| {});
            assert!(
                !hidden
                    .vertices
                    .iter()
                    .any(|v| v.color == rgba(255, 255, 0, 255))
            );
        }
    }

    #[test]
    fn edition_banner_idle_parallax_respects_extras_toggle() {
        let root = Path::new("/nonexistent/horizon-test-resources");
        let mut atlas = HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        )
        .unwrap();
        let r = crate::hud::Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1024,
            h: 256,
        };
        atlas.sprites.insert("gui/title/minecraft".into(), r);
        atlas.sprites.insert(
            crate::title_edition::SPRITE.into(),
            crate::hud::Rect { w: 128, h: 16, ..r },
        );
        atlas.sprites.insert(
            crate::title_edition::LIVE_SPRITE.into(),
            crate::hud::Rect {
                u0: 0.25,
                v0: 0.5,
                u1: 0.75,
                v1: 0.75,
                w: crate::title_edition::LIVE_WIDTH as u32,
                h: crate::title_edition::LIVE_HEIGHT as u32,
            },
        );
        atlas.edition_palette = Some(crate::title_edition::Palette::sample(&[]));

        // Off by default: stays static even past the idle threshold.
        let mut title = Title::new(PathBuf::new(), root, "");
        title.edition_3d.borrow_mut().main_secs = 240.0;
        let mut default_off = HudBatch::scratch([1920, 1080]);
        title.draw(
            &atlas,
            &mut default_off,
            (1920.0, 200.0),
            true,
            &mut |_, _| {},
        );
        assert!(default_off.patches.is_empty());
        assert_eq!(default_off.vertices[6].uv, [0.0, 0.0]);

        // Enabled via Extra, but idle < 60s and away-gaps stay static.
        title.edition_3d.borrow_mut().main_secs = 0.0;
        title.set_title_banner_mode(crate::extras::TitleBannerMode::Tilt);
        let mut resting = HudBatch::scratch([1920, 1080]);
        let size = (resting.width, resting.height);
        title.draw(&atlas, &mut resting, (1920.0, 200.0), true, &mut |_, _| {});
        assert!(resting.patches.is_empty());
        assert_eq!(resting.vertices[6].uv, [0.0, 0.0]);

        // Time spent away on another screen (e.g., Options) must not advance the idle ramp,
        // including short sub-screen visits under 500 ms.
        title.edition_3d.borrow_mut().last_frame =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(300));
        let mut returned = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut returned, (1920.0, 200.0), true, &mut |_, _| {});
        assert!(returned.patches.is_empty());
        assert!(title.edition_3d.borrow().main_secs < 1.0);

        {
            let mut st = title.edition_3d.borrow_mut();
            st.main_secs = 59.9;
            st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
        }
        title.preparing = true;
        let mut away_short = HudBatch::scratch([1920, 1080]);
        title.draw(
            &atlas,
            &mut away_short,
            (1920.0, 200.0),
            true,
            &mut |_, _| {},
        );
        title.preparing = false;
        let mut back_short = HudBatch::scratch([1920, 1080]);
        title.draw(
            &atlas,
            &mut back_short,
            (1920.0, 200.0),
            true,
            &mut |_, _| {},
        );
        assert!(back_short.patches.is_empty());
        assert!((title.edition_3d.borrow().main_secs - 59.9).abs() < 1e-4);

        // Reaching full idle on the main screen wakes 3D cursor parallax without a click.
        let cx = (size.0 / 2.0).floor();
        {
            let mut st = title.edition_3d.borrow_mut();
            st.main_secs = 240.0;
            st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
        }

        let mut tilted = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut tilted, (1920.0, 200.0), true, &mut |_, _| {});
        assert_eq!(tilted.patches.len(), 1);
        let patch = &tilted.patches[0];
        assert_eq!(
            (patch.x, patch.y, patch.width, patch.height),
            (
                (0.25 * atlas.width as f32).round() as u32,
                (0.5 * atlas.height as f32).round() as u32,
                crate::title_edition::LIVE_WIDTH as u32,
                crate::title_edition::LIVE_HEIGHT as u32,
            )
        );
        assert_eq!(
            patch.rgba.len(),
            crate::title_edition::LIVE_WIDTH * crate::title_edition::LIVE_HEIGHT * 4
        );
        assert_eq!(tilted.vertices[6].pos, [cx - 68.0, 63.0]);
        assert_eq!(tilted.vertices[8].pos, [cx + 68.0, 87.0]);
        assert_eq!(tilted.vertices[6].uv, [0.25, 0.5]);

        // Parallax-only stays clean stone even at full idle (oxidation Extra is still off).
        let pad = crate::title_edition::LIVE_PAD;
        let rust_warm_count = |buf: &[u8]| -> usize {
            (0..crate::title_edition::LIVE_HEIGHT)
                .flat_map(|y| (pad..pad + 195).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let i = (y * crate::title_edition::LIVE_WIDTH + x) * 4;
                    buf[i + 3] == 255 && buf[i] > buf[i + 2] + 35
                })
                .count()
        };
        assert_eq!(rust_warm_count(&patch.rgba), 0);

        // Forgetting atlas slots (device rebuild) forces a re-upload even while stationary.
        {
            let mut st = title.edition_3d.borrow_mut();
            st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(5));
            st.last_upload = Some(std::time::Instant::now());
        }
        crate::title_edition::reset_live_uploads();
        let mut rebuilt = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut rebuilt, (1920.0, 200.0), true, &mut |_, _| {});
        assert_eq!(rebuilt.patches.len(), 1);

        // Rust-only stays level (`Tilt` off) while creeping deterministic oxidation over 1..4m.
        title.set_title_banner_mode(crate::extras::TitleBannerMode::Rust);
        {
            let mut st = title.edition_3d.borrow_mut();
            st.rust_seed = 101;
            st.yaw_deg = 0.0;
            st.pitch_deg = 0.0;
            st.main_secs = 150.0;
            st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
            st.last_upload = None;
        }
        let mut mid_ox = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut mid_ox, (1920.0, 200.0), true, &mut |_, _| {});
        assert_eq!(mid_ox.patches.len(), 1);
        assert_eq!(title.edition_3d.borrow().yaw_deg, 0.0);
        assert_eq!(title.edition_3d.borrow().pitch_deg, 0.0);
        let mid_warm = rust_warm_count(&mid_ox.patches[0].rgba);

        {
            let mut st = title.edition_3d.borrow_mut();
            st.main_secs = 250.0;
            st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
            st.last_upload = None;
        }
        let mut full_ox = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut full_ox, (cx, 74.0), true, &mut |_, _| {});
        assert_eq!(full_ox.patches.len(), 1);
        let full_warm = rust_warm_count(&full_ox.patches[0].rgba);
        assert!(mid_warm > 0 && full_warm > mid_warm);

        // `Both` tilts and oxidizes together.
        title.set_title_banner_mode(crate::extras::TitleBannerMode::Both);
        {
            let mut st = title.edition_3d.borrow_mut();
            st.main_secs = 240.0;
            st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
            st.last_upload = None;
        }
        let mut both = HudBatch::scratch([1920, 1080]);
        title.draw(&atlas, &mut both, (1920.0, 200.0), true, &mut |_, _| {});
        assert_eq!(both.patches.len(), 1);
        assert!(title.edition_3d.borrow().yaw_deg.abs() > 0.01);
        assert!(rust_warm_count(&both.patches[0].rgba) > mid_warm);

        // Custom packs (`edition_palette == None`) stay static even when Extra is enabled.
        atlas.edition_palette = None;
        let custom = Title::new(PathBuf::new(), root, "");
        custom.set_title_banner_mode(crate::extras::TitleBannerMode::Both);
        {
            let mut st = custom.edition_3d.borrow_mut();
            st.main_secs = 240.0;
            st.last_frame = Some(std::time::Instant::now() - std::time::Duration::from_millis(50));
        }
        let mut after = HudBatch::scratch([1920, 1080]);
        custom.draw(&atlas, &mut after, (1920.0, 200.0), true, &mut |_, _| {});
        assert!(after.patches.is_empty());
    }
}
