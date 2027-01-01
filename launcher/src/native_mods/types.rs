//! Build targets, profiles, progress steps, failures, and world backup policies.
use super::*;

/// Native mods use the SDK's optimized compilation settings.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    #[default]
    Optimized,
}
impl Profile {
    pub fn name(self) -> &'static str {
        "optimized"
    }
    pub(super) fn cargo(self) -> (&'static str, &'static [&'static str]) {
        ("release", &[])
    }
}

/// What a native build compiles: the game the player plays, or the headless engine a dedicated
/// server runs (`horizon-engine`, docs/server.md). Both build the same source with the same
/// mixins. The server uses `--no-default-features` (no audio or controllers), a separate cache,
/// and a standalone runtime folder outside the managed versions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    /// The game: `horizon-client` as the release ships it.
    #[default]
    Client,
    /// The headless engine: the same binary without the default features, installed and
    /// exported as `horizon-engine`.
    Server,
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Server => "server",
        }
    }

    pub(super) fn directory(self, version: &str) -> PathBuf {
        match self {
            Self::Client => backend::version_dir(version),
            Self::Server => root().join("server-builds").join(version),
        }
    }

    /// The name the built binary is installed under: the game's own, the engine's
    /// (`horizon-engine`, docs/server.md).
    pub(super) fn binary(self) -> String {
        match self {
            Self::Client => backend::CLIENT.into(),
            Self::Server => format!("horizon-engine{}", std::env::consts::EXE_SUFFIX),
        }
    }
}

/// The platform the game's source will be compiled for. On Windows this follows the installed
/// game's executable, not the PC's native architecture; the launcher must have a matching managed
/// host toolchain before any compilation starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BuildPlatform {
    pub(super) target: Option<&'static str>,
    pub(super) machine: Option<u16>,
}

impl BuildPlatform {
    pub(super) fn cache_key(self) -> Option<&'static str> {
        match self.target {
            // Rebuild rather than reuse a build published without its GNU runtime libraries.
            Some(rust_toolchain::WINDOWS_X64_TARGET) => Some("windows-x64-gnu-runtime-v1"),
            target => target,
        }
    }
}

pub(super) fn platform_for_game(base: &str) -> Result<BuildPlatform, String> {
    if std::env::consts::OS != "windows" {
        return Ok(BuildPlatform::default());
    }
    let executable = backend::version_dir(base).join(backend::CLIENT);
    let machine = pe_machine(&executable).map_err(|error| {
        trf(
            "Could not read {name}: {error}",
            &[
                ("name", &executable.display().to_string()),
                ("error", &error),
            ],
        )
    })?;
    let selected_target = rust_toolchain::windows_target_for_machine(machine).ok_or_else(|| {
        architecture_mismatch(&format!("PE machine 0x{machine:04x}"), "x64 or ARM64")
    })?;
    let Some(host) = rust_toolchain::host() else {
        return Err(architecture_mismatch(
            windows_architecture(selected_target),
            std::env::consts::ARCH,
        ));
    };
    windows_build_platform(machine, host.target)
}

pub(super) fn windows_build_platform(
    machine: u16,
    host_target: &str,
) -> Result<BuildPlatform, String> {
    let target = rust_toolchain::windows_target_for_machine(machine).ok_or_else(|| {
        architecture_mismatch(&format!("PE machine 0x{machine:04x}"), "x64 or ARM64")
    })?;
    if rust_toolchain::windows_target_for_host(host_target, machine).is_none() {
        return Err(architecture_mismatch(
            windows_architecture(target),
            windows_architecture(host_target),
        ));
    }
    Ok(BuildPlatform {
        target: Some(target),
        machine: Some(machine),
    })
}

pub(super) fn architecture_mismatch(game: &str, toolchain: &str) -> String {
    trf(
        "Native mods require supported Windows architectures that match. Game: {game_arch}; build toolchain: {toolchain_arch}.",
        &[("game_arch", game), ("toolchain_arch", toolchain)],
    )
}

pub(super) fn windows_architecture(target: &str) -> &'static str {
    match target {
        rust_toolchain::WINDOWS_X64_TARGET => "x64",
        rust_toolchain::WINDOWS_ARM64_TARGET => "ARM64",
        _ => unreachable!(),
    }
}

/// Reads the COFF machine from a Windows PE executable after validating its two signatures.
pub(crate) fn pe_machine(path: &Path) -> Result<u16, String> {
    let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut dos = [0; 64];
    file.read_exact(&mut dos)
        .map_err(|error| error.to_string())?;
    if &dos[..2] != b"MZ" {
        return Err("missing DOS MZ signature".into());
    }
    let pe_offset = u32::from_le_bytes(dos[0x3c..0x40].try_into().unwrap()) as u64;
    file.seek(SeekFrom::Start(pe_offset))
        .map_err(|error| error.to_string())?;
    let mut header = [0; 6];
    file.read_exact(&mut header)
        .map_err(|error| error.to_string())?;
    if &header[..4] != b"PE\0\0" {
        return Err("missing PE signature".into());
    }
    Ok(u16::from_le_bytes([header[4], header[5]]))
}

/// What a native build was made from, kept per profile in `native/built.json` after it compiled:
/// what the next build is compared with to say what changed.
/// What a build is going to do, said before it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// The build already exists: nothing compiles.
    UpToDate,
    /// The mods compile against the prebuilt game (arismoko/horizon#589); the game doesn't compile.
    Prebuilt,
}

impl Plan {
    pub fn label(&self) -> String {
        match self {
            Self::UpToDate => tr("Up to date (no build needed)").into(),
            Self::Prebuilt => tr("Prebuilt game: only the mods compile").into(),
        }
    }
}

/// What a cargo output line says about the compile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cargo {
    /// `Compiling name vX`: a crate started.
    Compiling(String),
    /// Cargo's progress bar, `Building [===>   ] 12/430: names`: units done, and in all.
    Progress(usize, usize),
}

/// `line` without terminal escape sequences (`ESC [ ... letter`).
pub(super) fn without_escapes(line: &str) -> String {
    let mut plain = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain
}

/// Cargo's events in one line of its standard error. With `CARGO_TERM_PROGRESS_WHEN=always` the
/// progress bar is redrawn with carriage returns, so a line holds several pieces.
pub fn parse_cargo(line: &str) -> Vec<Cargo> {
    let mut out = Vec::new();
    for piece in without_escapes(line).split('\r') {
        let piece = piece.trim();
        if let Some(name) = piece.strip_prefix("Compiling ") {
            out.push(Cargo::Compiling(
                name.split_whitespace().next().unwrap_or(name).to_owned(),
            ));
        } else if let Some(bar) = piece.strip_prefix("Building [") {
            let counts = bar.split_once("] ").map(|(_, rest)| rest).unwrap_or("");
            let counts = counts.split(':').next().unwrap_or("");
            if let Some((done, total)) = counts.split_once('/') {
                if let (Ok(done), Ok(total)) = (done.trim().parse(), total.trim().parse()) {
                    out.push(Cargo::Progress(done, total));
                }
            }
        }
    }
    out
}

/// What of `line` the build log keeps: all of it but cargo's progress bar, whose redraws are
/// separated by carriage returns and may be followed on the same line by a real message
/// (`Building [=>] 3/9: a\r\x1b[Kerror[E0425]: ...`). None when nothing else is left.
pub(super) fn log_text(line: &str) -> Option<String> {
    let kept: Vec<String> = without_escapes(line)
        .split('\r')
        .filter(|piece| {
            let piece = piece.trim();
            !piece.is_empty() && !piece.starts_with("Building [")
        })
        .map(str::to_owned)
        .collect();
    (!kept.is_empty()).then(|| kept.join("\n"))
}

/// Where a build is.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Rust(f32),
    Tool,
    Source(String),
    Mixins,
    /// A previously patched source snapshot was reused.
    CachedMixins,
    /// Which case the build is, before anything runs.
    Plan(Plan, Profile),
    /// Crates done, the total once cargo says it, and the one just started.
    Compile {
        done: usize,
        total: Option<usize>,
        name: String,
        profile: Profile,
    },
    /// The mods' own crates checked against Horizon's `Cargo.lock`.
    Crates,
    /// The mod tools (the SDK's slices) of a build are fetched: bytes done of the whole.
    Tools {
        build: String,
        done: u64,
        total: u64,
    },
    /// The mod tools of a build were all kept from an earlier build: nothing is downloaded.
    ToolsKept {
        build: String,
    },
    /// Each mod is checked against the build: how many.
    Checking(usize),
    /// A world was backed up before the mods saved in it were switched off: where.
    BackedUp(String),
    /// The mods compile against the prebuilt game: cargo's units done and in all, once it says
    /// them.
    PrebuiltMods(Option<(usize, usize)>),
    /// One mod's own library starts compiling: which, and how far through the mods.
    Mod {
        id: String,
        done: usize,
        total: usize,
    },
    /// The mods didn't build together and no error says which one is why: some of them compile
    /// again, a few at a time, to find it.
    Finding,
    Install,
    /// Another program, usually an antivirus scanning the new files, holds a file of the build
    /// being installed: the install waits for it (#27069).
    Held,
    /// This launcher's last build still cleans up its old files: this one waits for it.
    Waiting,
    /// Another build, a cache cleanup or Settings → Storage holds the build cache: this build
    /// waits for it (#19294).
    Busy,
    /// This mod was left out of the build.
    LeftOut(LeftOut),
    /// Cargo's timing report path when `--timings` was requested, or `None` when no Cargo build ran.
    Timings(Option<PathBuf>),
    /// The build ended: seconds it took.
    Done {
        secs: u64,
        profile: Profile,
        plan: Plan,
    },
}

/// The three stages a build passes through, as the Mods page's pills show them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Tools, source and the prebuilt game fetched and made ready.
    Prepare,
    /// The game and the mods compile.
    Compile,
    /// The build is put in place for the instance.
    Install,
}

impl Stage {
    pub const ALL: [Self; 3] = [Self::Prepare, Self::Compile, Self::Install];

    pub fn label(self) -> &'static str {
        match self {
            Self::Prepare => tr("Prepare"),
            Self::Compile => tr("Build"),
            Self::Install => tr("Install"),
        }
    }
}

/// How far a build is: its stage, and how much of the whole when that is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    /// 0 to 1 within the stage, when the step reports it.
    pub fraction: Option<f32>,
}

impl Step {
    pub fn progress(&self) -> Progress {
        let (stage, fraction) = match self {
            Self::Rust(done) => (Stage::Prepare, Some(*done)),
            // Told in the middle of the mods' compile: the bar must not go back to its start.
            Self::Tool | Self::Source(_) | Self::Mixins | Self::CachedMixins => {
                (Stage::Compile, None)
            }
            // How many tries it takes isn't known.
            Self::Finding => (Stage::Compile, None),
            Self::Plan(..)
            | Self::Crates
            | Self::LeftOut(_)
            | Self::Checking(_)
            | Self::BackedUp(_)
            | Self::Waiting
            | Self::Busy => (Stage::Prepare, None),
            Self::ToolsKept { .. } => (Stage::Prepare, Some(1.)),
            Self::Tools { done, total, .. } => (
                Stage::Prepare,
                (*total > 0).then_some(*done as f32 / *total as f32),
            ),
            Self::Compile { done, total, .. } => (
                Stage::Compile,
                total.filter(|t| *t > 0).map(|t| *done as f32 / t as f32),
            ),
            Self::PrebuiltMods(units) => (
                Stage::Compile,
                units
                    .filter(|(_, total)| *total > 0)
                    .map(|(done, total)| done as f32 / total as f32),
            ),
            Self::Timings(_) => (Stage::Compile, None),
            Self::Mod { done, total, .. } => (
                Stage::Compile,
                (*total > 0).then(|| done.saturating_sub(1) as f32 / *total as f32),
            ),
            Self::Install | Self::Held => (Stage::Install, None),
            Self::Done { .. } => (Stage::Install, Some(1.)),
        };
        Progress { stage, fraction }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Rust(done) => trf(
                "Downloading Rust {version} (once): {done}%",
                &[
                    ("version", rust_toolchain::VERSION),
                    ("done", &format!("{:.0}", done * 100.0)),
                ],
            ),
            Self::Tool => tr("Building horizon-mixins (once)").into(),
            Self::Source(revision) => trf(
                "Downloading Horizon's source at {revision}",
                &[("revision", &revision[..7])],
            ),
            Self::Mixins => tr("Applying the mixins").into(),
            Self::Finding => tr("Finding the mod that stops the build").into(),
            Self::CachedMixins => tr("Reusing patched game source").into(),
            Self::Crates => tr("Checking native dependency pins and the game graph").into(),
            Self::Tools { build, done, total } => trf(
                "Getting the mod tools for {build}: {done} of {total} MB",
                &[
                    ("build", build),
                    ("done", &(done / 1_000_000).to_string()),
                    ("total", &total.div_ceil(1_000_000).max(1).to_string()),
                ],
            ),
            Self::ToolsKept { build } => trf(
                "Using the mod tools for {build} kept from an earlier build",
                &[("build", build)],
            ),
            Self::BackedUp(said) => said.clone(),
            Self::Checking(count) => match count {
                1 => tr("Checking 1 mod").into(),
                count => trf("Checking {count} mods", &[("count", &count.to_string())]),
            },
            Self::PrebuiltMods(_) => tr("Compiling the mods against the prebuilt game").into(),
            Self::Mod { id, done, total } => trf(
                "Compiling {mod} ({done} of {total})",
                &[
                    ("mod", id),
                    ("done", &done.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
            Self::Plan(plan, profile) => format!("{} ({})", plan.label(), profile.name()),
            Self::Compile {
                done,
                total,
                name,
                profile,
            } => match total {
                Some(total) => trf(
                    "Compiling the game ({profile}): {done} of {total} crates, now {name}",
                    &[
                        ("profile", profile.name()),
                        ("done", &done.to_string()),
                        ("total", &total.to_string()),
                        ("name", name),
                    ],
                ),
                None => trf(
                    "Compiling the game ({profile}): {done} crates, now {name}",
                    &[
                        ("profile", profile.name()),
                        ("done", &done.to_string()),
                        ("name", name),
                    ],
                ),
            },
            Self::Install => tr("Installing the build").into(),
            Self::Held => tr(
                "Waiting for another program, such as an antivirus, to let go of the new build…",
            )
            .into(),
            Self::Waiting => tr("Cleaning up the last build…").into(),
            Self::Busy => tr("Waiting for another build or a cache cleanup to finish…").into(),
            Self::LeftOut(left) => left.label(),
            Self::Timings(Some(path)) => trf(
                "Cargo timings: {path}",
                &[("path", &path.display().to_string())],
            ),
            Self::Timings(None) => tr("Cargo timings: no Cargo build ran.").into(),
            Self::Done { secs, .. } => trf(
                "Your mods are built (took {secs} s).",
                &[("secs", &secs.to_string())],
            ),
        }
    }

    /// The step as the window's build card says it, in a player's words: the compiler and the
    /// mod tools by what they are, the toolchain's own steps as getting ready. The command line
    /// and the log keep [`Self::label`].
    pub fn shown(&self) -> String {
        match self {
            Self::Rust(_) => tr("Downloading the compiler").into(),
            Self::Tool => tr("Getting the mod tools ready").into(),
            // The last step when the build is already there.
            Self::Plan(Plan::UpToDate, _) => tr("Up to date (no build needed)").into(),
            Self::Source(_) | Self::Crates | Self::Plan(..) => tr("Getting ready to build").into(),
            Self::Mixins | Self::CachedMixins => tr("Preparing your mods").into(),
            Self::PrebuiltMods(_) => tr("Building mods").into(),
            Self::Tools { done, total, .. } => trf(
                "Downloading the mod tools: {done} of {total} MB",
                &[
                    ("done", &(done / 1_000_000).to_string()),
                    ("total", &total.div_ceil(1_000_000).max(1).to_string()),
                ],
            ),
            Self::ToolsKept { .. } => tr("Using the mod tools already downloaded").into(),
            Self::Compile { .. } => tr("Building the game with your mods").into(),
            Self::Mod { id, done, total } => trf(
                "Building {mod} ({done} of {total})",
                &[
                    ("mod", id),
                    ("done", &done.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
            _ => self.label(),
        }
    }
}

/// Why a native build or internals check stopped.
#[derive(Debug)]
pub enum Failed {
    /// No native-code permission has been recorded for this install.
    NoConsent,
    /// This group of native mods needs approval together, even if a previous
    /// build included some of them. The window asks about them by name.
    Unconsented(Vec<String>),
    /// These mods stopped it (`error` says how), while `compiling` or before: it can run again
    /// without them.
    Mods {
        left: Vec<LeftOut>,
        error: String,
        compiling: bool,
        /// `error` is the grouped refusal naming every mod in `left`:
        /// retry diagnostics must not prepend per-mod labels to it.
        grouped: bool,
    },
    /// Every mod was left out.
    Nothing,
    /// Mods this build can't use were saved into worlds: the player chooses (stay, or back the
    /// worlds up and build without them).
    Worlds(Box<AtStake>),
    /// The base version (named) is installed but not prepared. The command line says how to
    /// prepare it; the window prepares it (`prepare_first`).
    NotPrepared(String),
    /// Native mods pinned to a different revision of a developer checkout.
    Mismatch(String),
    /// Horizon's lists, or the mod tools they name, could not be had: asking for the lists again
    /// can help.
    Unfetched(String),
    Other(String),
}

impl From<Stopped> for Failed {
    fn from(stopped: Stopped) -> Self {
        match stopped.fetching && *stopped != *CANCELLED {
            true => Self::Unfetched(stopped.into()),
            false => Self::Other(stopped.into()),
        }
    }
}

impl From<String> for Failed {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mods { error, .. } | Self::Unfetched(error) | Self::Other(error) => {
                f.write_str(error)
            }
            Self::Mismatch(list) => write!(f, "{MISMATCH}{list}; rebuild against this game."),
            Self::Worlds(stake) => f.write_str(&stake.text),
            Self::NotPrepared(tag) => f.write_str(&backend::prepare_hint(tag)),
            Self::Nothing => f.write_str(tr("There are no mods to build: the folder has none, or every mod was left out.")),
            Self::NoConsent => f.write_str(tr("Native mods run inside your game with your rights; mixins compile code into the game. Allow native mods in Settings, Storage, or pass --trust-native-code.")),
            Self::Unconsented(mods) => write!(f, "{}", trf("You haven't allowed these native mods yet: {mods}. Native mods run inside your game with your rights. Allow them by building from the launcher window, or pass --trust-native-code.", &[("mods", &mods.join(", "))])),
        }
    }
}
impl std::error::Error for Failed {}

/// Who started a build: what its failures say, in its log and to its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    Window,
    CommandLine,
}

/// Diagnostic output choices for a native mod build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    /// Pass `--timings` to Cargo on registry builds and report the retained timing HTML path.
    pub timings: bool,
    /// Mirror filtered compiler and Cargo diagnostics live to stderr.
    pub verbose: bool,
}

/// Options for a standalone dedicated-server export ([`build_server`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerExport {
    pub allow_jar_downloads: bool,
    pub diagnostics: Diagnostics,
}

/// What the player asked of a [`build`]: who asked, whether the worlds saved with mods it
/// switches off are backed up first, and any extra build diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub caller: Caller,
    pub back_up: BackUp,
    pub diagnostics: Diagnostics,
}

impl Failed {
    /// What this failure says to `caller`: the window prepares an unprepared base itself, so
    /// it never shows the command line's hint (#18659).
    pub fn said(&self, caller: Caller) -> String {
        match (self, caller) {
            (Self::NotPrepared(tag), Caller::Window) => trf(
                "{version} is not prepared yet. Build again to prepare it first.",
                &[("version", tag)],
            ),
            _ => self.to_string(),
        }
    }
}
impl From<Failed> for String {
    fn from(failed: Failed) -> Self {
        failed.to_string()
    }
}

/// What the player agreed to about the worlds saved with mods a build switches off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BackUp {
    /// Nothing yet: the build stops and names them.
    #[default]
    Ask,
    /// To back up these worlds and build without these mods, as they were shown: any other mod
    /// or world is asked about.
    Shown(Vec<(PathBuf, Vec<String>)>),
    /// To back up whichever it is: the command line's `--back-up-worlds`.
    All,
    /// This, but the backups are made with the switch to the build ([`build_then`]).
    Later(Box<BackUp>),
    /// Keep the failed start and its exclusions through a world backup prompt.
    Retry(Box<Recovery>, Box<BackUp>),
}

impl BackUp {
    /// The answer to a question about `at_stake`: worlds, each with the mods saved in it.
    pub(crate) fn shown(at_stake: &[(&crate::worlds::World, Vec<String>)]) -> Self {
        let pairs = at_stake.iter();
        Self::Shown(
            pairs
                .map(|(w, mods)| (w.path.clone(), mods.clone()))
                .collect(),
        )
    }

    /// Both this and `more`.
    pub(super) fn and(&self, more: Self) -> Self {
        match (self, more) {
            (Self::Later(this), more) => this.and(more),
            (Self::Retry(retry, agreed), more) => {
                Self::Retry(retry.clone(), Box::new(agreed.and(more)))
            }
            (Self::Ask, more) => more,
            (Self::Shown(old), Self::Shown(new)) => Self::Shown([old.clone(), new].concat()),
            (old, Self::Ask) => old.clone(),
            _ => Self::All,
        }
    }

    pub(crate) fn covers(&self, world: &Path, mods: &[String]) -> bool {
        match self {
            Self::Ask => false,
            Self::Shown(shown) => mods.iter().all(|id| {
                let mut shown = shown.iter();
                shown.any(|(path, mods)| path == world && mods.contains(id))
            }),
            Self::All => true,
            Self::Later(this) | Self::Retry(_, this) => this.covers(world, mods),
        }
    }

    /// Re-read files for an automatic recovery launch. A replacement with the same
    /// id and version must not run code from the earlier archive.
    pub fn current_for_retry(&self, home: &Path) -> bool {
        self.recovery().is_none_or(|r| r.current(home))
    }

    pub(super) fn recovery(&self) -> Option<&Recovery> {
        match self {
            Self::Retry(retry, _) => Some(retry),
            _ => None,
        }
    }

    /// The worlds the player agreed to back up, by name.
    pub(crate) fn worlds(&self) -> impl Iterator<Item = &PathBuf> {
        let shown = match self {
            Self::Shown(shown) => &shown[..],
            _ => &[],
        };
        shown.iter().map(|(path, _)| path)
    }

    /// Whether the player agreed to back up `world`.
    pub(crate) fn names(&self, world: &Path) -> bool {
        matches!(self, Self::Shown(shown) if shown.iter().any(|(path, _)| path == world))
    }
}

/// Mods saved into worlds that a build would switch off ([`Failed::Worlds`]): what the player
/// reads, and what the choice is between.
#[derive(Clone, Debug, PartialEq)]
pub struct AtStake {
    /// The mods and the worlds saved with them, and that opening the worlds without them
    /// removes their content for good.
    pub text: String,
    /// The worlds' names.
    pub worlds: Vec<String>,
    /// Every mod the stop is about.
    pub mods: Vec<String>,
    /// The mods among them that looked compatible and didn't build.
    pub unbuilt: Vec<String>,
    /// What agreeing covers: these mods in these worlds, and what was agreed to before.
    pub agreed: BackUp,
    /// Where backups go.
    pub backups: PathBuf,
    /// The build the instance plays now, as people read it: "Stay on" it is the default.
    pub stay: String,
    /// The release or Nightly the stopped build was on: the other choice builds on it again.
    pub base: String,
}
