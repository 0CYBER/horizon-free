//! Horizon launcher: installs Horizon builds, prepares them from the player's own Minecraft,
//! and starts the client or a dedicated server.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use horizon_launcher_scenery::{art, glass, rain, scene, sky};
mod blocks_chrome;
mod blocks_play;
mod blocks_settings;
mod blocks_versions;
mod launcher_messages;
mod launcher_play;
mod launcher_render;
mod launcher_setup;
mod launcher_update;
use launcher_update::{UpdateAction, UpdateNotice};
mod widgets;
pub(crate) use widgets::*;
mod a11y;
mod agents_page;
mod blocks;
mod build_mode;
mod cli;
mod cli_tools;
mod collection;
mod console;
mod console_page;
mod cull;
mod datapacks_page;
mod dev_options;
mod developer_play;
mod export_page;
mod frame;
mod game_tools;
mod gamepad;
mod games_behind;
mod gamescope;
mod github_mods_page;
mod glass_account;
mod glass_home;
mod glass_home_lists;
mod glass_home_mods;
mod glass_home_packs;
mod glass_home_tabs;
mod glass_instance;
mod glass_instance_java;
mod glass_instance_versions;
mod glass_mod_states;
mod glass_palette;
mod glass_settings;
mod glass_sheet;
mod glass_shot_blur;
mod glass_smp;
mod glass_storage;
mod glass_toast;
mod glass_ui;
mod glass_versions;
mod glide;
mod held_update_dialog;
mod home;
mod home_tabs;
mod import_page;
mod instance_icons;
mod instance_mods;
mod instances_page;
mod internet;
mod jar_launch;
mod language_page;
mod launch_page;
mod line_edit;
mod location_page;
mod markdown;
mod mcp;
mod microsoft;
mod mod_icons;
mod modpacks_page;
mod mods_page;
mod mods_project;
mod motion;
mod move_window;
mod multiplayer_page;
mod native_consent;
mod native_log_page;
mod native_registry_consent;
mod nav_strip;
mod new_instance;
mod notes_cache;
mod owner_page;
mod packs_page;
mod pad_nav;
mod partner;
mod perf;
mod picture_cache;
mod plate;
mod play_step;
mod profile_heads;
mod screenshots_page;
mod scrollbar;
mod servers_page;
#[cfg(windows)]
mod setup_page;
mod shell;
mod shortcut_page;
mod skin_page;
mod specimen;
mod sticky;
mod switch_page;
#[cfg(test)]
mod test_lock;
mod theme;
mod themes_page;
mod titlebar;
mod version_picker;
mod version_sizes;
mod wardrobe_page;
mod welcome;
mod while_playing;
mod window_root;
mod worlds_page;

use glass_ui::CutStraight as _;
use gpui::{
    actions, div, ease_out_quint, prelude::*, px, relative, size, Animation, AnimationExt,
    AnyElement, App, Bounds, ClickEvent, Context, Div, ElementId, FocusHandle, FontWeight, Hsla,
    KeyBinding, KeyDownEvent, Menu, MenuItem, MouseDownEvent, PathPromptOptions, Pixels, Point,
    SharedString, Stateful, Subscription, Window, WindowBounds, WindowOptions,
};
use horizon_launcher::account::{self, Accounts, SignIn, SignInState};
use horizon_launcher::backend::{self, Job, Msg, PlayFound, Release, Running, Settings, Updates};
use horizon_launcher::build_import;
use horizon_launcher::i18n::{self, tr, trf};
use horizon_launcher::instances;
use horizon_launcher::native_mods;
use horizon_launcher::native_status;
use horizon_launcher::storage;
use horizon_launcher::telemetry;
use native_consent::PendingConsent;
use scrollbar::Scrollbar;
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use theme::Theme;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Play,
    Versions,
    /// Mods, resource packs and modpacks (imported ones and the browser's).
    Mods,
    Servers,
    /// What the player wears (`wardrobe_page.rs`), with the cosmetics flag on.
    Wardrobe,
    /// Cosmetics to try on and buy (`wardrobe_page/shop.rs`), beside the Wardrobe and under the
    /// same rule. A plain tab: no badge, and it never opens by itself.
    Shop,
    Settings,
}

impl Page {
    /// `HORIZON_LAUNCHER_PAGE=mods` (or `modpacks`, `resourcepacks`, `shaders`, `servers`, `versions`,
    /// `settings`) opens on that page, for screenshots; Home otherwise (`getting-ready`: Home
    /// preparing, `home::getting_ready_preview`; `sign-in`: the owner gate's sheet with a
    /// made-up code, `owner_page::sign_in_preview`; `new-instance`: Home with the New instance
    /// dialog open on Modded; `edit-instance`: the selected one's Edit dialog; `worlds`, `packs`...: Home on that tab, `HomeTab::from_env`).
    fn from_env() -> Page {
        let page = match std::env::var("HORIZON_LAUNCHER_PAGE").as_deref() {
            Ok("mods" | "modpacks" | "resourcepacks" | "shaders" | "datapacks") => Page::Mods,
            Ok("servers") => Page::Servers,
            Ok("wardrobe") if horizon_cosmetics::forced() => Page::Wardrobe,
            Ok("shop") if horizon_cosmetics::forced() => Page::Shop,
            Ok("versions") => Page::Versions,
            Ok("settings") => Page::Settings,
            _ => Page::Play,
        };
        // The data folder did not open: start on Settings, where the message and the two
        // recoveries are (an explicit HORIZON_LAUNCHER_PAGE still wins, for screenshots).
        page_after_startup(
            page,
            horizon_launcher::data_location::startup_error().is_some(),
        )
    }

    /// Every page, with its name and icon: the top bar shows all but Settings, which has its
    /// own button.
    const ALL: [(Page, &'static str, &'static str); 7] = [
        (Page::Play, "Home", "home"),
        (Page::Mods, "Mods", "package"),
        (Page::Servers, "Servers", "server"),
        (Page::Wardrobe, "Wardrobe", "user"),
        (Page::Shop, "Shop", "bag"),
        (Page::Versions, "Versions", "archive"),
        (Page::Settings, "Settings", "sliders"),
    ];

    /// The pages the top bar shows: all but Settings, and the Wardrobe and the Shop only when
    /// `wardrobe` (`Launcher::wardrobe_shown`).
    fn in_top_bar(wardrobe: bool) -> impl Iterator<Item = (Page, &'static str, &'static str)> {
        Self::ALL.into_iter().filter(move |(page, ..)| match page {
            Page::Settings => false,
            Page::Wardrobe | Page::Shop => wardrobe,
            _ => true,
        })
    }
}

/// The launcher's own update, as the footer and Settings show it.
#[derive(Clone, PartialEq)]
enum SelfUpdate {
    Idle,
    Downloading(String, f32),
    /// Downloaded and checked: "A new version is available" and Update, which hands it to the
    /// installer (`update_handoff`). Closing the window hands it over too.
    Ready(String),
    /// A newer launcher can't go in here: this copy can't replace itself
    /// (`backend::cannot_replace_itself`), or the installer said why (the error). The player
    /// follows the recovery advice for its install location.
    Stuck(Option<String>),
    Failed(String),
}

/// The last game the launcher started ended badly: what it left behind.
#[derive(Clone)]
struct Crash {
    /// The game folder of the run that produced this crash.
    home: std::path::PathBuf,
    /// The crash report the run wrote, if it wrote one.
    report: Option<std::path::PathBuf>,
    /// One line on what went wrong: the report's error, else how the process ended.
    summary: String,
    copied: bool,
    /// The game refused its folder leases before it started (exit 78): no game log exists.
    leases_refused: bool,
    /// The game refused its prepared resources: the version to prepare again, and the instance
    /// to start once that is done ("Prepare again").
    prepare: Option<(String, Option<String>)>,
    recovery: Option<native_mods::Recovery>,
}

/// What the Prepare error's notice offers to do about it.
#[derive(Clone, Debug, PartialEq)]
enum PrepareFix {
    /// The version was deleted while the window was open: install it again.
    Reinstall(String),
    /// The Minecraft folders lack a library of the game: download the version's from Mojang.
    Mojang(String),
}

enum ReleaseCheck {
    Load,
    Refresh,
    Periodic,
}

enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

const LOG_LINES: usize = 2000;
/// A game folder and the graphics API notice it is due.
type ApiNoticeOf = (std::path::PathBuf, Option<backend::api_fallback::Notice>);

enum InstallSource {
    Instance,
    Manual(instances::ManualInstallTarget),
    Update,
}

struct QueuedInstall {
    release: Release,
    source: InstallSource,
}

#[derive(Clone, Copy)]
struct BuildImportRoute {
    origin: Page,
    dropped: bool,
}

struct PendingBuildImport {
    path: std::path::PathBuf,
    instance: instances::Instance,
}

struct Launcher {
    theme: Theme,
    page: Page,
    /// The page under the glass Settings dialog: the last one shown before it opened.
    behind: Page,
    /// How many times the page changed, for the page transition.
    switches: usize,
    content_scroll: Scrollbar,
    /// The page's elastic edge past its top and end (`glide::Rubber`).
    rubber: glide::Rubber,
    /// The instance sheet's body.
    sheet_scroll: Scrollbar,
    /// The top bar's page tabs, including their horizontal overflow controls.
    nav_strip: nav_strip::NavStrip,
    /// The glass Settings page's own scroll: its sections beside their list.
    settings_pane: gpui::ScrollHandle,
    /// The glass Settings page's search, its focus and whether it has it.
    settings_query: line_edit::LineEdit,
    settings_query_focus: FocusHandle,
    settings_query_focused: bool,
    /// The tags whose "What's new" the glass Versions page shows open; None is the newest's.
    whats_new_open: Option<std::collections::HashSet<String>>,
    /// Explicit open/closed choice per Minecraft version on the Versions page (#23669).
    /// Absent entries use the default (current open, earlier closed unless an error is shown).
    versions_open: HashMap<String, bool>,
    /// The section the glass Settings list marked when last drawn (`glass_settings`).
    settings_marked: usize,
    /// Window-space top of the Blocky Settings "Updates" heading, for scrolling straight to it.
    blocks_updates_top: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,
    /// The Game version dropdown of the instance dialog and sheet is open.
    version_menu: bool,
    /// The instance dialog's Minecraft version picker is open (#23669).
    minecraft_menu: bool,
    /// The instance sheet's Storage: which instance was measured, and its size once known.
    sheet_size: Option<(String, Option<u64>)>,
    /// The Mods page's project card, kept in view beside its list.
    mods_sticky: sticky::Sticky,
    /// The rows of the page's long list (Versions) last drawn.
    long_list: cull::Cull,
    updates: Updates,
    checked: Option<Instant>,
    /// An update check is in flight (its thread has not answered yet): the
    /// Settings tiles say "Checking…" instead of the last check's outcome.
    checking_updates: bool,
    update_error: Option<String>,
    self_update: SelfUpdate,
    self_update_hidden: bool,
    /// The restart for links.json's `min_launcher` was tried this start, or this launcher is
    /// what one started: it isn't tried (again) before the next start.
    min_restart_tried: bool,
    /// The Horizon version being installed as an update: whether it becomes the selected one is
    /// judged when it finishes.
    update_install: Option<String>,
    /// The Horizon version being installed because an instance was made or saved to play it: it
    /// becomes the launcher's version only when the launcher has none.
    instance_install: Option<String>,
    /// The displayed instance when a manual install started.
    manual_install_for: Option<instances::ManualInstallTarget>,
    /// Pending downloads retain the reason and instance that requested them.
    install_queue: VecDeque<QueuedInstall>,
    /// The install bar's previous and current fraction, so it moves rather than jumps.
    bar: (f32, f32),
    releases: Load<Vec<Release>>,
    /// "Horizon's update list is N days old", when the releases list is (`dist::stale_notice`).
    stale_list: Option<String>,
    installed: Vec<String>,
    /// Cached `research-lock.json` Minecraft version per installed tag, refreshed alongside
    /// `installed` so render never touches disk.
    installed_minecraft: HashMap<String, String>,
    installing: Option<(String, f32)>,
    /// The versions being deleted on background threads. Each is already out of `installed`, so
    /// nothing can launch, select or prepare it, and its row can't install or remove it again.
    /// More than one may run at once: a row's Remove stays usable while another version goes.
    removing: Vec<String>,
    disk: version_sizes::VersionSizes,
    storage_report: Option<storage::Report>,
    storage_pending: bool,
    /// The Settings visit (`storage_visit`) the last count or cleanup started in: a count that
    /// failed is tried again on the next visit, not on every frame of this one.
    storage_tried: u64,
    /// The cleanups lowered cache limits asked for and those that ran: one still owed (a count
    /// was running, the build lock was busy, a newer limit came) runs before the next count.
    storage_trims: crate::glass_storage::Trims,
    /// The running storage work is such a cleanup, settling the requests up to this generation.
    storage_trimming: Option<u64>,
    /// A Clear the player still has to confirm: `Some(None)` is Clear all.
    storage_confirm: Option<Option<storage::Category>>,
    storage_error: Option<String>,
    /// Turn off for native mods was pressed once: how many switched-on native mods it would
    /// switch off, and in how many instances, counted then (`glass_storage.rs`).
    storage_revoke: Option<(usize, usize)>,
    /// Storage is counting native mods for Turn off: the count of this Settings visit.
    storage_counting: Option<u64>,
    /// Each page switch: a count from an earlier visit is dropped when it arrives.
    storage_visit: u64,
    /// Why Turn off didn't finish, shown at the Native mods row.
    storage_revoke_error: Option<String>,
    /// The native update whose mods change with it: builds of its instance on its base use them.
    native_along: Option<native_build::Along>,
    install_error: Option<(String, String)>,
    /// Import a game build (`build_import`, on the Versions page): whether one is being copied in,
    /// and why the last one failed.
    importing_build: bool,
    import_error: Option<String>,
    /// A picked or dropped build waiting for the player to trust it (`build_import_consent`).
    pending_build_import: Option<PendingBuildImport>,
    /// A finished "Build and play" waiting for the unsigned-build consent dialog to close.
    deferred_play_after_build: Option<(String, String)>,
    /// Routing for the build import that is waiting for consent or running.
    active_build_import_route: Option<BuildImportRoute>,
    /// The page where a dropped build import started, so its progress and result stay there.
    build_import_origin: Option<Page>,
    build_import_dropped: bool,
    /// The unsigned-build question owns focus while it is visible.
    build_import_focus: FocusHandle,
    build_import_cancel_focus: FocusHandle,
    build_import_trust_focus: FocusHandle,
    /// Instances held back from a newer build their mods don't load on (`held_update_dialog`).
    held: held_update_dialog::Held,
    /// Native mods (`native_mods`, on the Mods page): the build's step while it runs, why it
    /// failed, and the warning before a build while it is open, with the mods it names.
    native_step: Option<String>,
    /// The player pressed Stop on the build under way: the card says it is stopping, and its
    /// Stop buttons wait, until the build ends (#19300).
    native_stopping: bool,
    /// A build waiting for its base version's preparation, or for an install of it, kept as it
    /// was started (#18659).
    native_prepare_first: Option<native_build::Pending>,
    /// Where the build under way is, for the card's stages and bar.
    native_progress: Option<native_mods::Progress>,
    /// The first build's one-time download (the compiler), in bytes; `None` once it is there.
    first_build: Option<u64>,
    /// Play was pressed while this instance's native mods needed a build (Build and play): the
    /// game starts once the build worked, if it is still the instance selected.
    play_after_build: Option<String>,
    /// How the last native build ended ("Your mods are built", or "Up to date").
    native_done: Option<String>,
    native_error: Option<String>,
    /// The last build ended on Horizon's lists or the mod tools ([`native_mods::Failed::Unfetched`]):
    /// the next one asks for the lists again.
    native_unfetched: bool,
    /// The mods that stopped the last build (`native_mods::Failed::Mods`): their rows say Failed,
    /// the others keep their own state.
    native_failed_mods: Vec<String>,
    /// The unreadable mods a build was refused for, with their files: the card removes them.
    native_unreadable: Vec<(String, std::path::PathBuf)>,
    /// Mods the last build would have switched off that worlds were saved with: the choice
    /// between staying and backing those worlds up first, shown with `native_error`.
    native_worlds: Option<native_mods::AtStake>,
    pending_consent: Option<PendingConsent>,
    /// Why the last Allow or Cancel failed, shown inside the dialog that the page is behind.
    consent_error: Option<String>,
    /// The instance (id) the build under way, or the last one's error, is for.
    native_for: Option<String>,
    /// The last build asked for (its instance id, its base when one was given or resolved,
    /// and its back-up choice): Install for missing build tools resumes that build, not
    /// the instance and version now selected.
    native_failed_request: Option<(String, Option<String>, native_mods::BackUp)>,
    /// The build-tools installation under way (`install_tools_button`): the build it resumes
    /// when it ends. A build started meanwhile clears it, so its end then applies nothing
    /// over that build.
    native_tools_install: Option<(String, Option<String>, native_mods::BackUp)>,
    /// The native mods the build under way (or the last one) was given (`native_build.rs`).
    native_built_mods: Vec<String>,
    /// Where truncating texts were laid out, for their full-text hover labels (`glass_ui::cut`).
    rooms: glass_ui::Rooms,
    /// What each installed native build was made from, by version. A build's version names its
    /// contents, so an entry never goes stale.
    native_builds:
        std::cell::RefCell<std::collections::HashMap<String, Option<native_status::Build>>>,
    /// The top bar's Build log panel (`native_log_page.rs`).
    native_log: native_log_page::NativeLog,
    confirm_remove: Option<String>,
    /// The releases whose patch notes the Versions page shows open.
    notes_open: std::collections::HashSet<String>,
    /// Release notes parsed from `releases`, for the patch log and Patch notes.
    notes: notes_cache::NotesCache,
    /// Versions cards whose "Technical details" are open.
    technical_open: std::collections::HashSet<String>,
    picker: glass_home::PickerState,
    /// Settings' any-colour swatch shows the hue strip (the glass look).
    accent_strip: bool,
    /// Settings' Glass and Blur sliders (the glass look).
    look_sliders: themes_page::LookSliders,
    /// Where the accent picker's hue strip is on screen (`themes_page.rs`), to map a click to a
    /// hue.
    hue_area: std::rc::Rc<std::cell::Cell<Option<Bounds<gpui::Pixels>>>>,
    /// A drag on that strip is in flight, so a release anywhere writes the accent down.
    hue_dragging: bool,
    /// Settings > Language's dropdown (`language_page.rs`).
    language_menu: bool,
    /// The top bar's quick switch of who plays (`switch_page.rs`).
    account_menu: bool,
    /// The glass sidebar's ⋮ menu (`frame.rs`).
    row_menu: frame::RowMenu,
    /// The rail's hover: whether the pointer is on it, and since when (it eases open and shut).
    rail: frame::Rail,
    /// The instance sheet's open section (`glass_sheet.rs`).
    sheet_tab: glass_sheet::SheetTab,
    /// The glass look's colours for the player's accent (`horizon_theme::glass`).
    look: horizon_theme::glass::Glass,
    /// Where the mouse went down to close a menu by pressing outside it, so that the
    /// same press, ending on the menu's own button, doesn't open it again.
    menu_closed_at: Option<Point<Pixels>>,
    /// The Wardrobe page's account and outfit (`wardrobe_page.rs`).
    wardrobe: Option<wardrobe_page::Wardrobe>,
    /// The Wardrobes of players who were selected before, kept for their late replies.
    wardrobes_aside: Vec<wardrobe_page::Wardrobe>,
    /// Name tag styles' marks; they outlive the account's `wardrobe`.
    wardrobe_marks: wardrobe_page::Marks,
    /// Ask the service again on the next draw of the Wardrobe (set by each visit).
    wardrobe_reload: bool,
    /// Whose wish the shared Show my cosmetics switch holds, as this window last pointed
    /// it (`wardrobe_page::mine_follows_selection`); None until it first does, when the
    /// selected player's wish is the switch's.
    mine_owner: Option<String>,
    /// A wish that could not be parked on disk when its player was deselected: kept here
    /// (player, wish) so pointing the switch at the next player does not destroy it, and
    /// retried when its player is selected again.
    mine_unparked: Option<(String, bool)>,
    /// The Shop page's basket and choices (`wardrobe_page/shop.rs`).
    shop: wardrobe_page::Shop,
    /// The cosmetics service's last word on the founder set's window (`GET /v1/shop`): whether
    /// the top bar has the Wardrobe page with cosmetics off (`wardrobe_shown`).
    shop_status: Option<horizon_launcher::wardrobe::Claim>,
    /// The selected account's own answer on it from its last Wardrobe visit, kept on disk (a
    /// preview the service grants it, its claim).
    shop_kept: Option<(String, horizon_launcher::wardrobe::Claim)>,
    /// Horizon-free: Settings > Account's skin panel for an offline name (`skin_page.rs`).
    skin: Option<skin_page::SkinPanel>,
    /// Horizon-free: clicks on the sidebar's launcher version, and whether they revealed the
    /// developer options (`dev_options`) for this run.
    dev_clicks: u8,
    dev_options: bool,
    /// Horizon-free: the name the game made up for an offline player (`horizon-player.txt`), for
    /// the top bar.
    offline_name: Option<String>,
    /// Work the look out again on the next frame (a launcher theme put on or taken off).
    restyle: bool,
    /// Why the last picture for Home's background was refused.
    background_error: Option<String>,
    /// Settings' data relocation confirmation and the worker's last result.
    location_target: Option<std::path::PathBuf>,
    /// A linked data target discovered at startup, reused while the Settings page redraws.
    location_real_target: Option<std::path::PathBuf>,
    location_error: Option<String>,
    location_note: Option<String>,
    settings: Settings,
    settings_baseline: Settings,
    /// The last failed settings write, kept across page changes until a save succeeds.
    settings_save_error: Option<String>,
    /// The Discord, sponsor and website links: built in until links.json on main has been read.
    links: backend::Links,
    preparing: bool,
    prepare_log: VecDeque<String>,
    /// Lines received from the game and the preparer since the launcher started: it only grows,
    /// so it moves when a line arrives even while `prepare_log` is full and its length stays.
    log_revision: u64,
    prepare_error: Option<String>,
    /// What `prepare_error`'s notice offers, when something can be done about it.
    prepare_fix: Option<PrepareFix>,
    client: Option<Running>,
    /// The games running behind it (`games_behind.rs`).
    clients_behind: Vec<games_behind::GameBehind>,
    /// How many of them still have lines in the channel (`Msg::BehindLinesEnd`).
    behind_lines: u32,
    client_error: Option<String>,
    /// When the running client started, to tell its crash report from older ones.
    client_started: Option<std::time::SystemTime>,
    /// Its captured log is cut short, so it can't tell which renderer crashed.
    client_log_incomplete: bool,
    /// The folder the running game keeps its settings in: the game home, or a modpack's.
    client_home: Option<std::path::PathBuf>,
    /// The Horizon version the last game was started as, for the record of a graphics API
    /// switched after its start crash (`backend::api_fallback`).
    client_build: Option<String>,
    /// A game folder's graphics API notice, read once (`Self::api_notice`); emptied when a game
    /// ends or the player answers.
    api_notice: std::cell::RefCell<Option<ApiNoticeOf>>,
    crash: Option<Crash>,
    /// The player pressed Stop for the running game, so its killed exit does not auto-open logs.
    client_stop_pressed: bool,
    /// The Servers page (`servers_page.rs`).
    servers: servers_page::Servers,
    /// Its Friends over the internet panel (`internet.rs`).
    internet: internet::Internet,
    /// The window's own focus, so Tab reaches the controls when nothing else has the keyboard.
    /// The palette (⌘K), while open (`glass_palette`).
    palette: Option<glass_palette::Palette>,
    /// The palette just closed, drawn on while it eases out.
    palette_leaving: Option<glass_palette::Palette>,
    /// The toast last drawn (`glass_toast`), by its number.
    toast_seen: Option<u64>,
    root_focus: FocusHandle,
    /// Microsoft accounts (accounts.json), the sign-in under way and what it last showed.
    accounts: Accounts,
    #[cfg(target_os = "linux")]
    storage_note: Option<(String, Option<String>)>,
    auth_status: HashMap<String, account::session::Status>,
    auth_progress: HashMap<String, account::session::Phase>,
    profile_heads: profile_heads::Heads,
    /// When page switches last checked every account's sign-in.
    auth_checked: Option<Instant>,
    sign_in_target: Option<account::Account>,
    /// Why the restart the failed sign-in needs didn't happen.
    sign_in_restart_failed: Option<String>,
    auth_busy: HashMap<String, u64>,
    auth_next: u64,
    /// An ownership recheck Play asked for while another account job for its account was
    /// running: run when that job ends, so the check is not lost ([`Launcher::recheck_ownership`]).
    pending_recheck: Option<String>,
    sign_in: Option<SignIn>,
    sign_in_state: Option<SignInState>,
    /// What to say when the keychain doesn't keep sign-ins ([`account::no_keychain`]).
    keychain: Option<String>,
    /// Whether an account here owns the game, by the keychain's last answers (the owner gate);
    /// none until the keychain has been read.
    owner: Option<bool>,
    /// Play was refused (or Home's Sign in pressed): the owner gate's screen is open.
    owner_screen_open: bool,
    /// The game is waiting for its session (a token renewal), or a Java instance for its files
    /// and Java (`start_java`), before it starts.
    starting_client: Option<String>,
    /// The instance that start is for, whatever is selected by the time it ends.
    starting_instance: Option<String>,
    /// The Stop of the start under way while it may run its instance's pre-launch command
    /// (Windows runs it before the game): kept until the start's result is handled.
    pre_launch_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// Play was pressed on a version not prepared yet: it starts once this preparation ends well.
    play_when_prepared: Option<(String, String)>,
    /// The version the launcher prepared again on its own after the game refused its resources.
    /// Another such crash of it shows the crash notice with "Prepare again" instead, so a
    /// preparation that can't help never loops.
    auto_prepared: Option<String>,
    /// Join a friend: the code typed on the Play page, and the one the game
    /// starting now joins.
    friend_code: line_edit::LineEdit,
    friend_focused: bool,
    friend_focus: FocusHandle,
    /// The window's width at the last frame: Home's head lays out by it, as the mockup's `xl`.
    window_width: f32,
    /// The window's longer side in points, and the screen's pixels per point: the size pictures
    /// are made at (`picture_cache`).
    window_long_side: f32,
    scale_factor: f32,
    joining: Option<String>,
    /// Where the next start goes at once: `--world <folder>` or `--server <address>`.
    quick_play: Option<(&'static str, String)>,
    /// The instance the running game plays and when it started: its play time grows on exit.
    client_run: Option<(String, Instant)>,
    /// The running game's instance variables, for its post-exit command.
    client_vars: horizon_launcher::launch::Vars,
    /// Settings' Game arguments field: the line, whether it has focus, and its focus handle.
    args_input: line_edit::LineEdit,
    args_focused: bool,
    args_focus: FocusHandle,
    /// Settings' Proxy field, the same way (`proxy`).
    proxy_input: line_edit::LineEdit,
    proxy_focused: bool,
    proxy_focus: FocusHandle,
    cert_input: line_edit::LineEdit,
    cert_focused: bool,
    cert_error: Option<String>,
    cert_focus: FocusHandle,
    /// Opt-in data collection: the player's answer and Settings' section (`collection`).
    collection: collection::Collection,
    /// Settings' "Connect an AI agent" (`agents_page`).
    agents: agents_page::AgentsUi,
    /// How many play Horizon now, while the server answers ("N playing now" on the Play page).
    playing: Option<u64>,
    /// How many play on the official server now, while it answers ("M on the official SMP").
    official_players: Option<u64>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    _appearance: Subscription,
    /// Redraws when the window gains or loses focus: the sky moves only in front.
    _activation: Subscription,
    /// The session's measurements (`perf.rs`), and when the steps they time began.
    perf: perf::Perf,
    install_started: Option<Instant>,
    prepare_started: Option<Instant>,
    /// The version the preparation under way is for: its end checks that one is ready.
    prepare_job: Option<backend::prepare_job::Preparation>,
    /// The download under way as first seen (when, files done), for the time left.
    download_seen: Option<(Instant, usize)>,
    /// The tab open under Home's hero (`home_tabs.rs`).
    home_tab: home_tabs::HomeTab,
    /// The open Mods project was reached from Home's Installed mods tab.
    mods_back_home: bool,
    /// Home's Play or folder menu, while open (glass look).
    home_menu: glass_home::HomeMenu,
    /// Whether the pointer is over Home's folder button, which then shows its ⋯.
    folder_hovered: bool,
    /// The list row under the pointer in Home's glass tabs (a world, a server): it shows its
    /// actions then.
    list_hover: Option<SharedString>,
    /// A Home list row's ⋯ menu, while open, and whether its Delete… was clicked once.
    list_menu: Option<(SharedString, bool)>,
    /// The size of Home's tab strip, measured as it is laid out: the glass panel's plate cuts
    /// its corner around it.
    home_strip: std::rc::Rc<std::cell::Cell<Option<gpui::Size<Pixels>>>>,
    /// The selected instance's mods, for Home's Mods tab (`instance_mods.rs`).
    instance_mods: instance_mods::InstanceMods,
    /// Debug-build previews of the native mod states (`glass_mod_states.rs`).
    mod_preview: glass_mod_states::Preview,
    /// Modrinth projects' icon URLs (`instance_mods.rs`).
    project_icons: instance_mods::ProjectIcons,
    play_pressed: Option<Instant>,
    /// When the game's process was spawned, until its first frame (`launcher.play.spawn_to_frame_ms`).
    play_spawned: Option<Instant>,
    /// A Play stopped the registry update: it runs again once the game exits.
    registry_after_exit: bool,
    /// The wall clock at the last message drain: a jump says the computer slept.
    drained_at: std::time::SystemTime,
    /// The last check whether a token is due for its renewal ahead of time.
    renew_checked: Option<Instant>,
    /// The step the start in progress said last (`play_step`).
    play_step: play_step::PlayStep,
    /// `horizon-launcher benchmark` started this window to measure it.
    bench: Option<perf::Bench>,
    /// The Modpacks page: the imported packs (read when the page first opens), the one shown,
    /// the report's filter, and the pipeline step running now with its log.
    packs: Vec<horizon_launcher::modpacks::Imported>,
    /// Modpacks installed from Horizon's registry, each its own profile.
    registry_packs: Vec<horizon_launcher::browser::horizon::pack::Installed>,
    packs_loaded: Option<Instant>,
    /// The imported packs' read on a thread, and whether it may still apply (`load_packs`).
    packs_reading: modpacks_page::PackReads,
    pack_open: Option<String>,
    pack_filter: Option<horizon_port_pack::report::Status>,
    pack_busy: bool,
    pack_log: VecDeque<String>,
    pack_error: Option<String>,
    /// Other launchers' modpacks on this computer, offered above the imported ones, and whether
    /// the scan for them runs now.
    found_packs: Vec<horizon_launcher::other_launchers::Found>,
    found_scanning: bool,
    /// The game starting now plays this pack's profile (its work folder).
    starting_pack: Option<std::path::PathBuf>,
    /// The folder of the instance a start is preparing, while `starting_client` is set.
    starting_work: Option<std::path::PathBuf>,
    /// The pack folder a Port step is rebuilding now.
    porting: Option<std::path::PathBuf>,
    /// The Mods page: the browser's search, installs and updates (`mods_page.rs`).
    mods: mods_page::Mods,
    github: github_mods_page::Github,
    /// The instances, for the sidebar and Play, and their dialog (`instances_page.rs`).
    instances: instances_page::Instances,
    /// Home's Worlds section, of the selected instance (`worlds_page.rs`).
    worlds: worlds_page::Worlds,
    multiplayer: multiplayer_page::Multiplayer,
    screenshots: screenshots_page::Screenshots,
    shot_blur: glass_shot_blur::ShotBlur,
    /// Pictures from disk made at their drawn size (`picture_cache`).
    pictures: picture_cache::Pictures,
    game_packs: packs_page::Packs,
    /// The games' answers about their shader API seen so far (`game_shader_api::answers`).
    shader_answers: u64,
    /// `native_status::answers` when last drawn: native mod files a worker found changed.
    native_answers: u64,
    /// Whether the sign-ins were read again after the keychain answered late
    /// ([`Self::read_after_late_keychain`]).
    late_keychain_read: bool,
    world_packs: datapacks_page::WorldPacks,
    export: Option<export_page::ExportPanel>,
    launch: Option<launch_page::LaunchPanel>,
    /// The memory row on Home.
    memory_slider: launch_page::MemorySlider,
    importing: import_page::Importing,
    console: console_page::Console,
    /// What the window did when the game started (`while_playing.rs`).
    aside: while_playing::Aside,
    /// The selected instance's desktop shortcut (`shortcut_page.rs`).
    shortcuts: shortcut_page::Shortcuts,
    /// The player's servers, for the sidebar until the Servers page has read them.
    side_servers: Vec<horizon_launcher::servers::Entry>,
    /// The pixel art made for this window (`art.rs`), and pictures downloaded by URL.
    sky: gpui::Entity<sky::SkyView>,
    /// The pixel sunset of the new design (dark appearance): its own view, so a frame of it
    /// alone redraws nothing else.
    scene: gpui::Entity<scene::Scene>,
    /// Hypr Neon's rain over its black night (`rain.rs`).
    rain: gpui::Entity<rain::Rain>,
    /// What is behind the launcher, drawn as its sibling (`window_root.rs`).
    backdrop: gpui::Entity<window_root::Backdrop>,
    /// What the views behind the launcher were last handed.
    pushed: Option<launcher_render::Pushed>,
    /// The window's scale, as of its last frame, for art drawn outside `render`'s reach.
    scale: f32,
}

actions!(horizon_launcher, [Quit, CloseWindow, OpenSettings]);

/// What closing the last window does: stop a start whose game isn't running yet and the servers
/// this launcher started, send the telemetry, exit. A game that is running keeps running. Cmd+Q
/// goes through here too.
fn shut_down(cx: &mut App) {
    play_step::stop_on_quit();
    backend::prepare_job::stop_on_quit();
    internet::stop_on_quit();
    telemetry::send_before_exit();
    // A downloaded launcher update goes in once this process has exited; the game keeps running.
    horizon_launcher::update_handoff::on_close();
    internet::quit(cx)
}

/// The macOS shortcuts: Cmd+Q quits, Cmd+W closes the window, Cmd+, opens Settings.
#[cfg(target_os = "macos")]
fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
    ]
}

/// Shortcuts on Linux and Windows: Ctrl+, opens Settings.
#[cfg(not(target_os = "macos"))]
fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("ctrl-,", OpenSettings, None)]
}

impl Launcher {
    fn installed_minecraft(installed: &[String]) -> HashMap<String, String> {
        installed
            .iter()
            .filter_map(|tag| {
                horizon_launcher::version_groups::installed_minecraft(&backend::version_dir(tag))
                    .map(|mc| (tag.clone(), mc))
            })
            .collect()
    }

    /// Refreshes `self.installed` from disk, refreshes the cached `research-lock.json`
    /// Minecraft versions for installed builds, and enriches any loaded release entries
    /// missing Minecraft metadata.
    pub(crate) fn refresh_installed(&mut self) {
        self.picker.builds.invalidate();
        let installed = backend::installed();
        // The list can change and change back without a Versions frame in between.
        if self.installed != installed {
            self.disk.invalidate();
        }
        self.installed = installed;
        self.installed_minecraft = Self::installed_minecraft(&self.installed);
        if let Load::Ready(list) = &mut self.releases {
            for release in list.iter_mut().filter(|r| r.minecraft.is_none()) {
                if let Some(mc) = self.installed_minecraft.get(&release.tag) {
                    release.minecraft = Some(mc.clone());
                }
            }
        }
    }

    /// The validated Minecraft version `tag` plays, from signed release metadata or the
    /// cached `research-lock.json` of an installed build.
    pub(crate) fn minecraft_of_tag(&self, tag: &str) -> Option<&str> {
        let from_releases = match &self.releases {
            Load::Ready(list) => horizon_launcher::version_groups::minecraft_of(list, tag),
            _ => None,
        };
        from_releases.or_else(|| self.installed_minecraft.get(tag).map(String::as_str))
    }

    /// Whether a build in an earlier Minecraft group or `Other builds` must remain visible on
    /// the Versions page even when the outdated-versions opt-in is off.
    pub(crate) fn keep_version_row(&self, tag: &str) -> bool {
        self.installed.iter().any(|t| t == tag)
            || self.removing.iter().any(|t| t == tag)
            || self.installing.as_ref().is_some_and(|(t, _)| t == tag)
            || self.install_error.as_ref().is_some_and(|(t, _)| t == tag)
            || self
                .instances
                .list
                .iter()
                .any(|i| i.required_version() == Some(tag))
    }

    /// Records an actionable version error and clears any explicit fold choice on that
    /// version's Minecraft group so the error is immediately surfaced.
    pub(crate) fn record_install_error(&mut self, tag: String, error: String) {
        if let Some(mc) = self.minecraft_of_tag(&tag).map(str::to_owned) {
            self.versions_open.remove(&mc);
        }
        self.install_error = Some((tag, error));
    }
}

/// A data folder that did not open starts on Settings, where the message, Retry and
/// "Use the default folder" are; an explicit page still wins.
fn page_after_startup(page: Page, data_folder_failed: bool) -> Page {
    if page == Page::Play && data_folder_failed {
        Page::Settings
    } else {
        page
    }
}

/// The menu bar on macOS, where "Settings" and "Quit" belong to the app menu.
fn menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "Horizon Launcher".into(),
            items: vec![
                MenuItem::action(tr("Settings"), OpenSettings),
                MenuItem::separator(),
                MenuItem::action(tr("Quit Horizon Launcher"), Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "Window".into(),
            items: vec![MenuItem::action("Close Window", CloseWindow)],
            disabled: false,
        },
    ]
}

/// macOS 26 (Tahoe) draws SF Symbol icons beside standard menu items; earlier versions keep the
/// classic icon-free menu bar.
#[cfg(target_os = "macos")]
fn shows_menu_icons(major_version: isize) -> bool {
    major_version >= 26
}

/// Attaches the system `gearshape` SF Symbol to the app menu's Settings item on macOS 26+.
/// `gpui-fast` has no menu-item icon field, so we patch the live `NSMenuItem` after `set_menus`.
/// On macOS 27+, AppKit hides menu-item images by default unless `preferredImageVisibility`
/// is set to `NSMenuItemImageVisibilityVisible` (1).
#[cfg(target_os = "macos")]
fn set_settings_menu_icon() {
    use objc2::runtime::NSObjectProtocol as _;
    use objc2::{msg_send, sel, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{NSProcessInfo, NSString};

    let major = NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion;
    if !shows_menu_icons(major) {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(settings_item) = app
        .mainMenu()
        .filter(|bar| bar.numberOfItems() > 0)
        .and_then(|bar| bar.itemAtIndex(0))
        .and_then(|app_item| app_item.submenu())
        .filter(|menu| menu.numberOfItems() > 0)
        .and_then(|menu| menu.itemAtIndex(0))
    else {
        return;
    };
    let name = NSString::from_str("gearshape");
    if let Some(icon) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None) {
        icon.setTemplate(true);
        settings_item.setImage(Some(&icon));
        let selector = sel!(setPreferredImageVisibility:);
        if major >= 27 && settings_item.respondsToSelector(selector) {
            const NSMENU_ITEM_IMAGE_VISIBILITY_VISIBLE: isize = 1;
            let _: () = unsafe {
                msg_send![
                    &*settings_item,
                    setPreferredImageVisibility: NSMENU_ITEM_IMAGE_VISIBILITY_VISIBLE
                ]
            };
        }
    }
}

mod startup;

fn main() {
    startup::run();
}

/// Whether the click `event` began with the mouse-down that closed a menu at `closed_at`.
/// A keyboard click never did.
fn closed_by_press(closed_at: Option<Point<Pixels>>, event: &ClickEvent) -> bool {
    matches!(event, ClickEvent::Mouse(click) if closed_at == Some(click.down.position))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_unopenable_data_folder_starts_on_settings_instead_of_exiting() {
        use super::{page_after_startup, Page};
        assert!(matches!(
            page_after_startup(Page::Play, true),
            Page::Settings
        ));
        assert!(matches!(page_after_startup(Page::Play, false), Page::Play));
        assert!(matches!(page_after_startup(Page::Mods, true), Page::Mods));
    }

    #[test]
    fn a_menu_button_stays_closed_after_the_press_that_closed_its_menu() {
        use super::closed_by_press;
        use gpui::{point, px, ClickEvent, KeyboardClickEvent, MouseClickEvent, MouseDownEvent};
        let click = |x: f32| {
            ClickEvent::Mouse(MouseClickEvent {
                down: MouseDownEvent {
                    position: point(px(x), px(20.)),
                    ..MouseDownEvent::default()
                },
                ..MouseClickEvent::default()
            })
        };
        let closed_at = Some(point(px(10.), px(20.)));
        // The press on the button that closed the open menu: it stays closed.
        assert!(closed_by_press(closed_at, &click(10.)));
        // A later press, or one with no menu closed, toggles as before.
        assert!(!closed_by_press(closed_at, &click(11.)));
        assert!(!closed_by_press(None, &click(10.)));
        let keyboard = ClickEvent::Keyboard(KeyboardClickEvent::default());
        assert!(!closed_by_press(closed_at, &keyboard));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cmd_q_quits_cmd_w_closes_and_cmd_comma_opens_settings() {
        use super::{key_bindings, CloseWindow, OpenSettings, Quit};
        use gpui::{Keymap, Keystroke};
        let keymap = Keymap::new(key_bindings());
        let key = |s: &'static str| [Keystroke::parse(s).unwrap()];
        let (hit, _) = keymap.bindings_for_input(&key("cmd-q"), &[]);
        assert!(hit.iter().any(|b| b.action().partial_eq(&Quit)));
        let (hit, _) = keymap.bindings_for_input(&key("cmd-w"), &[]);
        assert!(hit.iter().any(|b| b.action().partial_eq(&CloseWindow)));
        let (hit, _) = keymap.bindings_for_input(&key("cmd-,"), &[]);
        assert!(hit.iter().any(|b| b.action().partial_eq(&OpenSettings)));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn ctrl_comma_opens_settings() {
        use super::{key_bindings, OpenSettings};
        use gpui::{Keymap, Keystroke};
        let keymap = Keymap::new(key_bindings());
        let key = |s: &'static str| [Keystroke::parse(s).unwrap()];
        let (hit, _) = keymap.bindings_for_input(&key("ctrl-,"), &[]);
        assert!(hit.iter().any(|b| b.action().partial_eq(&OpenSettings)));
    }

    #[test]
    fn a_second_version_can_be_removed_while_another_deletes() {
        let installed = ["v0.2.97".to_string(), "v0.2.76".to_string()];
        let removing = ["v0.2.97".to_string()];
        assert!(super::removable(
            &installed,
            None,
            &removing,
            &[],
            "v0.2.76"
        ));
        assert!(!super::removable(
            &installed,
            None,
            &removing,
            &[],
            "v0.2.97"
        ));
        assert!(!super::removable(
            &installed,
            Some("v0.2.76"),
            &[],
            &[],
            "v0.2.76"
        ));
        assert!(!super::removable(&installed, None, &[], &[], "v0.2.85"));
    }

    #[test]
    fn a_version_an_instance_plays_cannot_be_removed() {
        let installed = ["v0.2.97".to_string(), "v0.2.76".to_string()];
        assert!(!super::removable(
            &installed,
            None,
            &[],
            &["Horizon"],
            "v0.2.97"
        ));
        assert!(super::removable(&installed, None, &[], &[], "v0.2.97"));
    }

    #[test]
    fn a_press_on_a_sidebar_row_opens_its_menu_or_closes_it() {
        let open = |id: &str| Some((id.to_string(), false));
        assert_eq!(
            super::row_menu_after_press(None, "Horizon"),
            open("Horizon")
        );
        assert_eq!(
            super::row_menu_after_press(open("Other"), "Horizon"),
            open("Horizon")
        );
        assert_eq!(
            super::row_menu_after_press(open("Horizon"), "Horizon"),
            None
        );
        // A Delete… already pressed on another row does not carry over.
        assert_eq!(
            super::row_menu_after_press(Some(("Other".into(), true)), "Horizon"),
            open("Horizon")
        );
    }

    #[test]
    fn right_clicking_another_row_moves_the_open_menu_there() {
        use gpui::{point, px};
        // Horizon's menu was open; this press lands on Other's row, so the menu's
        // mouse-down-out already closed Horizon's and recorded its owner there.
        let at_other = point(px(10.), px(60.));
        assert_eq!(
            super::row_menu_after_press_closed(
                None,
                Some((at_other, "Horizon".to_string())),
                Some(at_other),
                "Other",
            ),
            Some(("Other".to_string(), false))
        );
    }

    #[test]
    fn right_clicking_the_row_whose_menu_just_closed_leaves_it_closed() {
        use gpui::{point, px};
        let at_horizon = point(px(10.), px(20.));
        assert_eq!(
            super::row_menu_after_press_closed(
                None,
                Some((at_horizon, "Horizon".to_string())),
                Some(at_horizon),
                "Horizon",
            ),
            None
        );
    }

    #[test]
    fn a_menu_closed_on_empty_space_stays_closed_until_the_next_press() {
        use gpui::{point, px};
        // The press on empty space only ran the menu's mouse-down-out: nothing is open,
        // and its record sits at that empty position.
        let at_empty = point(px(200.), px(20.));
        let at_horizon = point(px(10.), px(20.));
        let closed = Some((at_empty, "Horizon".to_string()));
        // The next press, on Horizon's row at its own position, is new: it opens.
        assert_eq!(
            super::row_menu_after_press_closed(None, closed.clone(), Some(at_horizon), "Horizon",),
            Some(("Horizon".to_string(), false))
        );
        // A keyboard click has no press position, so it toggles as before too.
        assert_eq!(
            super::row_menu_after_press_closed(None, closed, None, "Horizon"),
            Some(("Horizon".to_string(), false))
        );
    }

    /// Play works on a version not prepared yet, with or without an account that owns the
    /// game: Horizon-free prepares it from the player's own Minecraft install (an owner can
    /// have it downloaded from Mojang), then plays. Busy preparing or playing, it waits.
    #[test]
    fn play_prepares_first_with_or_without_an_owner() {
        use super::{play_press, PlayPress};
        assert_eq!(play_press(true, Some(true), false), PlayPress::Play);
        assert_eq!(play_press(true, None, false), PlayPress::Play);
        assert_eq!(
            play_press(false, Some(true), false),
            PlayPress::PrepareThenPlay
        );
        // Horizon-free: no owner is no reason to stop at a sign-in that does not exist.
        assert_eq!(
            play_press(false, Some(false), false),
            PlayPress::PrepareThenPlay
        );
        assert_eq!(play_press(false, None, false), PlayPress::PrepareThenPlay);
        assert_eq!(play_press(false, Some(true), true), PlayPress::Nothing);
        assert_eq!(play_press(true, Some(true), true), PlayPress::Nothing);
    }

    /// Home's one button never says Play over a click that prepares, or cannot play.
    #[test]
    fn play_says_what_it_will_do() {
        use super::{play_label, play_press};
        let say = |prepared, owner| play_label(play_press(prepared, owner, false), owner);
        assert_eq!(say(true, Some(true)), "Play");
        assert_eq!(say(false, Some(true)), "Prepare & play");
        // Horizon-free: the button prepares and plays, so it says neither "Play" nor "Sign in".
        assert_eq!(say(false, Some(false)), "Prepare & play");
        assert_eq!(say(false, None), "Prepare & play");
    }

    /// A server's Join (and every other shortcut) waits like Play: not while the version's
    /// first download and preparation run (#horizon-bugs, 0.2.23: a white window opened).
    #[test]
    fn shortcuts_start_only_when_play_would() {
        use super::starts_now;
        assert!(starts_now(true, false, false));
        assert!(
            !starts_now(false, true, false),
            "first-time setup under way"
        );
        assert!(!starts_now(true, true, false), "prepared again under way");
        assert!(!starts_now(false, false, false), "not prepared");
        assert!(!starts_now(true, false, true), "already running");
    }

    /// A sidebar row says Running or Starting for the instance that was started, not for
    /// whichever one is selected (#16186).
    #[test]
    fn a_row_shows_the_game_of_its_own_instance_only() {
        use super::frame::{row_phase, running_ids, RowPhase};
        assert_eq!(row_phase("a", &["a"], None), Some(RowPhase::Running));
        assert_eq!(row_phase("b", &["a"], None), None, "B is only selected");
        assert_eq!(row_phase("a", &[], Some("a")), Some(RowPhase::Starting));
        assert_eq!(row_phase("b", &[], Some("a")), None);
        assert_eq!(row_phase("a", &[], None), None, "nothing runs");
        // Several games: one runs while another starts.
        assert_eq!(row_phase("a", &["a"], Some("b")), Some(RowPhase::Running));
        assert_eq!(row_phase("b", &["a"], Some("b")), Some(RowPhase::Starting));
        assert_eq!(row_phase("b", &["a", "b"], None), Some(RowPhase::Running));
        // The started instance deleted (ids don't change on a rename): no row has its game.
        assert_eq!(row_phase("c", &["a"], Some("b")), None);
        // The ids come from the run's own instance, and only while its game runs.
        let run = ("a".to_string(), std::time::Instant::now());
        assert_eq!(running_ids(true, Some(&run)), ["a"]);
        assert!(running_ids(false, Some(&run)).is_empty());
        assert!(
            running_ids(true, None).is_empty(),
            "a pack with no instance"
        );
    }

    /// Home's play-time line and Play/Stop controls scope running and starting state to the
    /// started instance, never claiming another selected instance is being played (#20630).
    #[test]
    fn home_shows_running_and_starting_for_the_started_instance_only() {
        use super::frame::RowPhase;
        use super::{other_game_info, other_game_label, selected_game_state, SelectedGameState};
        use horizon_launcher::instances::{Instance, Kind};
        use std::path::PathBuf;
        use std::time::{Duration, Instant};

        let started = Instant::now();
        let run = ("inst-1".to_string(), started);

        // Idle when neither running nor starting (even with stale metadata).
        assert_eq!(
            selected_game_state(Some("inst-1"), false, Some(&run), false, Some("inst-1")),
            SelectedGameState::Idle
        );

        // Running: only the started instance sees SelectedRunning (preserving spawn Instant).
        assert_eq!(
            selected_game_state(Some("inst-1"), true, Some(&run), false, None),
            SelectedGameState::SelectedRunning { since: started }
        );
        assert_eq!(
            selected_game_state(Some("inst-2"), true, Some(&run), false, None),
            SelectedGameState::OtherRunning { id: Some("inst-1") }
        );
        assert_eq!(
            selected_game_state(None, true, Some(&run), false, None),
            SelectedGameState::OtherRunning { id: Some("inst-1") }
        );
        assert_eq!(
            selected_game_state(Some("inst-1"), true, None, false, None),
            SelectedGameState::OtherRunning { id: None }
        );
        // Running takes precedence over starting if both flags are set.
        assert_eq!(
            selected_game_state(Some("inst-2"), true, Some(&run), true, Some("inst-2")),
            SelectedGameState::OtherRunning { id: Some("inst-1") }
        );

        // Starting: only the starting instance sees SelectedStarting.
        assert_eq!(
            selected_game_state(Some("inst-1"), false, None, true, Some("inst-1")),
            SelectedGameState::SelectedStarting
        );
        assert_eq!(
            selected_game_state(Some("inst-2"), false, None, true, Some("inst-1")),
            SelectedGameState::OtherStarting { id: Some("inst-1") }
        );
        assert_eq!(
            selected_game_state(Some("inst-1"), false, None, true, None),
            SelectedGameState::OtherStarting { id: None }
        );

        let make = |id: &str, name: &str, kind: Kind| Instance {
            id: id.into(),
            name: name.into(),
            kind,
            work: PathBuf::new(),
            home: PathBuf::new(),
            icon: None,
            group: None,
            version: None,
            held: Default::default(),
            native_profile: Default::default(),
            played: Duration::ZERO,
            last_played: None,
            launch: Default::default(),
            java: None,
        };
        let mut instances = [
            make("inst-1", "Horizon", Kind::Default),
            make("inst-2", "Latest", Kind::Own),
            make("blank", "   ", Kind::Own),
            make("port:cool-pack", "Cool Pack", Kind::Port),
            make("pack:reg-pack", "Registry Pack", Kind::Pack),
        ];
        instances[4].work = PathBuf::from("registry/reg-pack");

        assert_eq!(
            other_game_info(&instances, Some("inst-1")),
            (Some("Horizon"), true)
        );
        assert_eq!(
            other_game_info(&instances, Some("inst-2")),
            (Some("Latest"), true)
        );
        assert_eq!(
            other_game_info(&instances, Some("blank")),
            (None, true),
            "blank names fall back to generic copy"
        );
        assert_eq!(
            other_game_info(&instances, Some("port:cool-pack")),
            (Some("Cool Pack"), false),
            "ported modpacks have no Home page so Stop stays reachable"
        );
        assert_eq!(
            other_game_info(&instances, Some("pack:reg-pack")),
            (Some("Registry Pack"), true)
        );
        assert_eq!(other_game_info(&instances, Some("deleted")), (None, false));

        let registry = instances[4].clone();
        let mut duplicate = registry.clone();
        duplicate.work = PathBuf::from("untouched/copy");
        let open = super::instances_page::registry_pack_on_home;
        assert_eq!(
            open(std::slice::from_ref(&registry), &registry.work),
            Some(&registry)
        );
        assert!(open(std::slice::from_ref(&registry), &duplicate.work).is_none());
        assert!(open(std::slice::from_ref(&duplicate), &duplicate.work).is_none());
        let play = super::glass_palette::play_target;
        let id = registry.id.as_str();
        assert_eq!(play(&instances, id, &registry.work), Some(&registry));
        assert!(play(&instances, id, &duplicate.work).is_none());
        let copies = [registry, duplicate];
        assert!(play(&copies, &copies[0].id, &copies[0].work).is_none());
        assert!(play(&copies[1..], &copies[0].id, &copies[0].work).is_none());
        assert!(open(&copies, &PathBuf::from("registry/reg-pack")).is_none());
        assert_eq!(
            other_game_info(&copies, Some("pack:reg-pack")),
            (Some("Registry Pack"), false)
        );
        assert_eq!(other_game_info(&instances, None), (None, false));

        assert_eq!(
            other_game_label(RowPhase::Running, Some("Horizon")),
            "Horizon is running"
        );
        assert_eq!(
            other_game_label(RowPhase::Running, Some("   ")),
            "Another instance is running"
        );
        assert_eq!(
            other_game_label(RowPhase::Running, None),
            "Another instance is running"
        );
        assert_eq!(
            other_game_label(RowPhase::Starting, Some("Horizon")),
            "Horizon is starting"
        );
        assert_eq!(
            other_game_label(RowPhase::Starting, None),
            "Another instance is starting"
        );
    }

    #[test]
    fn a_completed_sign_in_is_handled_once_across_ui_polls() {
        use super::{sign_in_change, SignInState};
        let mut shown = None;
        let completed = SignInState::Done(Ok(horizon_launcher::account::Account {
            uuid: "11111111111111111111111111111111".into(),
            name: "TestAccount".into(),
            skin: None,
            cape: None,
        }));
        assert!(sign_in_change(&mut shown, SignInState::Starting).is_some());
        assert!(sign_in_change(&mut shown, SignInState::Starting).is_none());
        let mut account_reloads = 0;
        for _ in 0..100 {
            if matches!(
                sign_in_change(&mut shown, completed.clone()),
                Some(SignInState::Done(Ok(_)))
            ) {
                account_reloads += 1;
            }
        }
        assert_eq!(
            account_reloads, 1,
            "completed sign-in must not restart account checks every frame"
        );
        let failed = SignInState::Done(Err("Sign-in cancelled".into()));
        assert!(sign_in_change(&mut shown, failed.clone()).is_some());
        assert!(sign_in_change(&mut shown, failed).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn menu_icons_only_show_on_macos_26_and_newer() {
        assert!(!super::shows_menu_icons(15));
        assert!(super::shows_menu_icons(26));
        assert!(super::shows_menu_icons(27));
    }

    #[test]
    fn the_app_menu_has_settings_and_quit() {
        let menus = super::menus();
        assert_eq!(menus[0].name, "Horizon Launcher");
        assert!(matches!(
            &menus[0].items[0],
            gpui::MenuItem::Action { name, .. } if name == "Settings"
        ));
        assert!(menus[0].items.iter().any(|item| matches!(
            item,
            gpui::MenuItem::Action { name, .. } if name == "Quit Horizon Launcher"
        )));
    }

    #[test]
    fn counts_get_thousands_separators() {
        let shown: Vec<String> = [0, 7, 999, 1000, 12_300, 1_234_500]
            .into_iter()
            .map(super::thousands)
            .collect();
        assert_eq!(shown, ["0", "7", "999", "1,000", "12,300", "1,234,500"]);
    }
}

mod native_build;

/// Horizon-free: the name the game made up for a player without an account, once it has run
/// (`horizon-player.txt`).
fn offline_name() -> Option<String> {
    backend::game_name()
}
