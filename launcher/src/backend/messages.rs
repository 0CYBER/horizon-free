use super::*;

/// What Play's start thread found besides the game's command, for the window.
#[derive(Debug)]
pub struct PlayFound {
    /// The owner gate's answer: true when an account passed it, false when none in the launcher
    /// owns the game (the window opens its owner screen); none when it wasn't asked or the
    /// keychain didn't answer.
    pub owner: Option<bool>,
    /// What the window says although the game starts (playing offline, an unsigned developer
    /// build, an invite that can't be read). A sign-in the keychain didn't keep is said whether it
    /// starts or not (`account::with_unsaved`).
    pub notice: Option<String>,
    /// The instance's variables, for its after-exit command.
    pub vars: crate::launch::Vars,
    /// The account that played on its saved ownership answer: asked again once the game runs.
    pub recheck: Option<String>,
    /// A registry update was stopped for this start: it runs again once the game exits.
    pub registry_after_exit: bool,
    /// When the thread handed the start to the window.
    pub sent: std::time::Instant,
}

impl Default for PlayFound {
    fn default() -> Self {
        Self {
            owner: None,
            notice: None,
            vars: Vec::new(),
            recheck: None,
            registry_after_exit: false,
            sent: std::time::Instant::now(),
        }
    }
}

pub enum Msg {
    Playing(Option<u64>),
    OfficialPlayers(Option<u64>),
    Storage(Result<Box<crate::storage::Report>, String>),
    /// Stable failure generation at request time, and the resulting list.
    Releases(u64, Result<ReleaseCatalog, String>),
    /// Home's Stable update moved on to this build, `nightly` having moved on since the offer.
    StableRetry(Release),
    Links(Links),
    Progress(String, f32),
    Installed(String, Result<(), String>),
    /// A version's files are gone (or could not be deleted).
    Removed(String, Result<(), String>),
    /// `prune_old_versions` ended; these versions were deleted.
    Pruned(Vec<String>),
    /// The scan's original request and the individual and combined sizes from `disk_use`.
    DiskUse(Arc<[String]>, Vec<(String, u64)>, u64),
    Line(Job, String),
    Exit(Job, Result<(), crate::refusals::ExitError>),
    /// Every `Line` of a game that went behind another one came before this.
    BehindLinesEnd,
    /// A game running behind another one ended: its process id.
    BehindExit(u32, Result<(), crate::refusals::ExitError>),
    /// Boxed: two releases, the largest message by far.
    Updates(Result<Box<Updates>, String>),
    LauncherProgress(f32),
    LauncherUpdated(Result<Option<PendingUpdate>, String>),
    /// The restarted launcher could not start, and why.
    LauncherRestartFailed(String),
    /// `reuse_prepared_everywhere` prepared these versions.
    Reused(Vec<(String, String)>),
    /// None when secrets are kept in the OS keychain, else what to say: they last only until
    /// the launcher closes, and why.
    Keychain(Option<String>),
    /// Whether an account in the launcher owned the game at its last check (the owner gate).
    Owner(bool),
    /// Credential-free result from a background account operation.
    AccountStatus(String, u64, crate::account::session::Status),
    /// Like [`Msg::AccountStatus`], and the job saved a changed profile name or skin to
    /// accounts.json, or an explicit Refresh asked to reconcile it, so the window reloads its
    /// account list and profile heads.
    AccountRefreshed(String, u64, crate::account::session::Status),
    AccountProgress(String, u64, crate::account::session::Phase),
    AccountHead(String, Option<String>, Option<Vec<[u8; 4]>>, bool),
    AccountRemoved(String, u64, Result<bool, String>),
    /// The storage action's notice and a fresh status for the same sign-in.
    #[cfg(target_os = "linux")]
    AccountStorage(String, u64, String, crate::account::session::Status),
    JarConsent {
        jars: Vec<horizon_platform::mod_package::manifest::JarRef>,
        reply: std::sync::mpsc::Sender<bool>,
    },
    /// The step a start of the game is on (`play_step::say`), already in the launcher's language.
    PlayStep(String),
    /// How long a step of Play took on the start's thread (`play_step::Steps`): recorded as
    /// `launcher.play.<name>_ms`.
    PlayTime(&'static str, std::time::Duration),
    /// Play's start thread ended: the game it started (`start_game`) or why it didn't, and what
    /// the window shows and keeps besides. The game's own lines and its end come after this.
    JarClient {
        run: Option<String>,
        started: Box<Result<Launched, String>>,
        found: Box<PlayFound>,
    },
    /// A modpack step's line (`modpacks`).
    PackLine(String),
    /// A modpack step ended: the pack as it now is.
    PackDone(Result<Box<crate::modpacks::Imported>, String>),
    /// The imported packs, read on a thread for the window's read of that number.
    ImportedPacks(u64, Vec<crate::modpacks::Imported>),
    /// The modpacks other launchers keep on this computer (`modpacks::found_on_this_computer`).
    FoundPacks(Vec<crate::other_launchers::Found>),
    /// Where the native-mods build is (`native_mods::Step::label`), and how far along.
    NativeProgress(String, crate::native_mods::Progress),
    NativeRegistryConsent(
        crate::native_mods::RegistryInventory,
        std::sync::mpsc::Sender<bool>,
    ),
    /// The native-mods build ended: the version built, or why not.
    Native(Result<String, crate::native_mods::Failed>),
    /// The instances held back from a newer build, checked (`held_update::settle`).
    Held(Vec<crate::held_update::Waiting>),
    /// Where the update of a held instance is, and its end (`held_update::update`).
    HeldStep(String),
    HeldUpdated(Box<Result<Option<crate::held_update::Again>, String>>),
    /// An imported game build is installed (`build_import::import`): its version, or why not.
    Imported(Result<String, String>),
    /// A Java instance's game started from its start's thread (`java_game`, wrapped, then
    /// `start_game`): the instance's id and game folder, and the game with its variables for the
    /// post-exit command, or why it didn't start.
    JavaGame(
        String,
        PathBuf,
        Result<(Launched, crate::launch::Vars), String>,
    ),
}
