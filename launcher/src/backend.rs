//! Everything that is not UI: GitHub, installs, resource preparation, the game's processes and
//! updates. The GUI, the CLI and the MCP server all go through this module. Functions here
//! block; the GUI runs them on threads and reads their messages.
use crate::download_retry::Failure as DownloadFailure;
use crate::i18n::trf;
use crate::{account, mojang, sources};
use horizon_platform::{prepare, prepared_files};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

pub mod prepare_job;
mod prepare_store;
use prepare_store::{prepare_minecraft_dir, OwnerDownload, PrepareMinecraft};

/// Authority for game, launcher and native SDK release reads.
pub const REPO: &str = "horizon-rust/horizon";

/// Where a crash is reported.
pub fn issues_url() -> String {
    horizon_addresses::ISSUES.to_owned()
}
pub const LAUNCHER_REPO: &str = "0CYBER/horizon-free";
/// Horizon-free: the game starts without a Microsoft account that owns it, in the window and on
/// the command line. Minecraft's files (versions, libraries, assets, Java) are public downloads,
/// so a Java instance works from the player's own install or from Mojang without an account.
pub const OFFLINE_PLAY: bool = true;
/// Horizon-free: the partner/sponsor plate (Sculk's card in the sidebar and banner on the Servers
/// page) stays off, and its `partner_seen_secs` timer never runs. Horizon-free has no sponsor.
pub const PARTNER_BANNERS: bool = false;
pub const README_URL: &str = horizon_addresses::LAUNCHER_README;
/// The players' page on connecting an AI agent (https://playhorizon.dev/docs/agents).
pub const AGENT_DOCS_URL: &str = "https://playhorizon.dev/docs/agents";
/// This launcher's version: the release workflow sets `HORIZON_LAUNCHER_VERSION` from the
/// tag it builds (no version-bump commits); other builds say Cargo.toml's.
pub const VERSION: &str = version_or(option_env!("HORIZON_LAUNCHER_VERSION"));
/// Launcher releases are tagged `launcher@X.Y.Z` from 0.2 on (docs/versioning.md), and Horizon's
/// own `vX.Y.Z`. Before 0.2 they were `launcher-vX.Y.Z` and `vYYYY.MM.DD[.N]`: every 0.2 tag is
/// newer than every one of those ([`release_order`]).
pub const LAUNCHER_TAG_PREFIX: &str = "launcher@";
/// The launcher tags from before 0.2 (`launcher-v0.16.0`).
pub const OLD_LAUNCHER_TAG_PREFIX: &str = "launcher-v";

const fn version_or(injected: Option<&'static str>) -> &'static str {
    match injected {
        Some(v) if !v.is_empty() => v,
        _ => env!("CARGO_PKG_VERSION"),
    }
}

/// Horizon-free: the Horizon launcher release this fork is built from (`launcher/upstream.txt`),
/// shown beside [`VERSION`] in the window and in the release's title, which names it after all.
/// Never a tag, a `--version` or a comparison: `0.2.35 (Horizon 0.2.98)` is not a version, and
/// [`already_in_place`] would read a launcher carrying it as older than every 0.2 release.
pub const UPSTREAM_VERSION: &str = include_str!("../upstream.txt");

/// What the window shows where a bare version goes: `0.2.35 (Horizon 0.2.98)`.
pub fn launcher_version_label() -> String {
    format!("{} (Horizon {})", VERSION, UPSTREAM_VERSION.trim())
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Release {
    pub tag: String,
    pub name: String,
    pub body: String,
    pub date: String,
    /// When it was published, `HH:MM` UTC (empty if GitHub didn't say).
    pub time: String,
    pub asset: Option<(String, u64)>,
    /// The signed list still names this build but offers its game for no platform: its files were
    /// taken down, and only its SDK index is left for mods built against it.
    pub withdrawn: bool,
    /// Listed and installed by hand, never as an update: a GitHub pre-release of the old Alpha
    /// channel (v0.2.1 on), or a Nightly older than the current one.
    pub prerelease: bool,
    /// A Nightly's GitHub tag (`nightly`, or `nightly-<date>` for the last week's): its files and
    /// signature are there, while `tag` is the version it installs as (`nightly-2026-10-28-0c02067`).
    /// None for a release.
    pub nightly: Option<String>,
    /// The Minecraft version the build plays, as the signed list names it (`dist::Tag::minecraft`);
    /// None when the list doesn't say. The Versions page groups builds by it.
    pub minecraft: Option<String>,
}

pub mod api_fallback;
mod look_settings;
mod play_log;
mod play_step_log;
mod process_output;
mod release_assets;
mod release_notes;
pub use play_step_log::{format_play_duration, play_step, PlayStepFailure, PlayStepTimer};
pub use release_assets::PLATFORMS;
pub use release_notes::{markdown_to_text, notes_summary};

/// `a == b`, in a const context.
const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// This system's entry of `PLATFORMS`: the game's asset and the launcher's.
const fn platform_assets(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    let mut i = 0;
    while i < PLATFORMS.len() {
        let (o, a, game, launcher) = PLATFORMS[i];
        if same(o, os) && same(a, arch) {
            return Some((game, launcher));
        }
        i += 1;
    }
    None
}

/// Both follow this launcher's own architecture. An x64 launcher on a Windows ARM64 PC (under
/// emulation) keeps updating itself, installing games and building native mods as x64, so a player
/// whose emulated setup works is never moved to an ARM64 build by an update. The ARM64 launcher is
/// what `horizon-launcher-setup-arm64.exe` installs.
const OWN_ASSETS: Option<(&str, &str)> =
    platform_assets(std::env::consts::OS, std::env::consts::ARCH);
/// The game build this launcher installs, None where Horizon has none.
pub const ASSET: Option<&str> = match OWN_ASSETS {
    Some((game, _)) => Some(game),
    None => None,
};
/// The launcher build this launcher updates itself from.
pub const LAUNCHER_ASSET: Option<&str> = match OWN_ASSETS {
    Some((_, launcher)) => Some(launcher),
    None => None,
};
/// The game build the ARM64 Windows launcher installs from a release that has no ARM64 one (every
/// release before it, or a Nightly whose ARM64 job failed): the x64 build, which Windows runs under
/// emulation.
const GAME_FALLBACK: Option<&str> = game_fallback_for(std::env::consts::OS, std::env::consts::ARCH);

/// The game architecture selected in Settings. Auto preserves the launcher's existing behavior:
/// it follows the process architecture, even when an x64 launcher runs on Windows ARM.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameArchitecture {
    #[default]
    Auto,
    X64,
    Arm64,
}

impl GameArchitecture {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::X64 => "x64",
            Self::Arm64 => "arm64",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" | "default" => Some(Self::Auto),
            "x64" | "x86_64" | "amd64" => Some(Self::X64),
            "arm64" | "aarch64" => Some(Self::Arm64),
            _ => None,
        }
    }
}

const GAME_BUILD_ARCHITECTURE: &str = ".horizon-game-architecture.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct InstalledGameArchitecture {
    /// The architecture requested when this version was installed.
    requested: GameArchitecture,
    /// The archive's actual architecture (x64 may be the safe ARM64 fallback).
    binary: GameArchitecture,
}

fn architecture_for_platform(architecture: &str) -> Option<GameArchitecture> {
    match architecture {
        "x86_64" => Some(GameArchitecture::X64),
        "aarch64" => Some(GameArchitecture::Arm64),
        _ => None,
    }
}

fn architecture_for_asset(asset: &str) -> Option<GameArchitecture> {
    match asset.rsplit('/').next()? {
        "horizon-windows-x64.zip" => Some(GameArchitecture::X64),
        "horizon-windows-arm64.zip" => Some(GameArchitecture::Arm64),
        _ => None,
    }
}

/// Detect the native Windows machine even if this launcher process is running under emulation.
#[cfg(windows)]
fn native_windows_architecture() -> Option<&'static str> {
    #[repr(C)]
    struct SystemInfo {
        processor_architecture: u16,
        _reserved: u16,
        _page_size: u32,
        _minimum_application_address: *mut std::ffi::c_void,
        _maximum_application_address: *mut std::ffi::c_void,
        _active_processor_mask: usize,
        _number_of_processors: u32,
        _processor_type: u32,
        _allocation_granularity: u32,
        _processor_level: u16,
        _processor_revision: u16,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetModuleHandleA(module_name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
        fn GetProcAddress(
            module: *mut std::ffi::c_void,
            name: *const std::ffi::c_char,
        ) -> Option<unsafe extern "system" fn()>;
        fn GetNativeSystemInfo(info: *mut SystemInfo);
    }

    type IsWow64Process2 =
        unsafe extern "system" fn(*mut std::ffi::c_void, *mut u16, *mut u16) -> i32;

    // IsWow64Process2 reports the ARM64 host for x64 emulation; GetNativeSystemInfo reports the
    // emulated processor for compatibility. Resolve it dynamically for older Windows versions.
    let kernel32 = unsafe { GetModuleHandleA(c"kernel32.dll".as_ptr()) };
    let is_wow64_process2 = if kernel32.is_null() {
        None
    } else {
        unsafe { GetProcAddress(kernel32, c"IsWow64Process2".as_ptr()) }
    };
    if let Some(function) = is_wow64_process2 {
        // SAFETY: GetProcAddress resolved this exact Kernel32 API, whose signature is declared
        // above with the documented system calling convention.
        let is_wow64_process2: IsWow64Process2 = unsafe { std::mem::transmute(function) };
        let (mut process_machine, mut native_machine) = (0u16, 0u16);
        // SAFETY: GetCurrentProcess returns a pseudo-handle accepted by IsWow64Process2, and both
        // output pointers refer to live USHORTs.
        if unsafe {
            is_wow64_process2(
                GetCurrentProcess(),
                &mut process_machine,
                &mut native_machine,
            )
        } != 0
        {
            return match native_machine {
                0x8664 => Some("x86_64"),  // IMAGE_FILE_MACHINE_AMD64
                0xaa64 => Some("aarch64"), // IMAGE_FILE_MACHINE_ARM64
                _ => None,
            };
        }
    }

    // SAFETY: GetNativeSystemInfo writes the documented SYSTEM_INFO layout into this repr(C)
    // buffer and has no failure return value. This fallback preserves existing behavior on older
    // Windows versions without IsWow64Process2.
    let mut info: SystemInfo = unsafe { std::mem::zeroed() };
    unsafe { GetNativeSystemInfo(&mut info) };
    match info.processor_architecture {
        9 => Some("x86_64"),   // PROCESSOR_ARCHITECTURE_AMD64
        12 => Some("aarch64"), // PROCESSOR_ARCHITECTURE_ARM64
        _ => None,
    }
}

#[cfg(not(windows))]
fn native_windows_architecture() -> Option<&'static str> {
    None
}

fn supports_game_architecture_choice(os: &str, native: Option<&str>) -> bool {
    os == "windows" && native == Some("aarch64")
}

/// Resolves the game's asset and fallback. Auto follows the process architecture, preserving
/// existing x64, Linux and macOS behavior. Manual choices are honored on native Windows ARM.
fn game_assets_for(
    os: &str,
    native: Option<&str>,
    process: &str,
    choice: GameArchitecture,
) -> Option<(&'static str, Option<&'static str>)> {
    let arch = if supports_game_architecture_choice(os, native) {
        match choice {
            GameArchitecture::Auto => process,
            GameArchitecture::X64 => "x86_64",
            GameArchitecture::Arm64 => "aarch64",
        }
    } else {
        process
    };
    let (asset, _) = platform_assets(os, arch)?;
    Some((asset, game_fallback_for(os, arch)))
}

fn selected_game_architecture(settings: &Settings) -> Option<GameArchitecture> {
    if std::env::consts::OS != "windows" {
        return None;
    }
    let arch = if supports_game_architecture_choice("windows", native_windows_architecture()) {
        match settings.game_architecture {
            GameArchitecture::Auto => std::env::consts::ARCH,
            GameArchitecture::X64 => "x86_64",
            GameArchitecture::Arm64 => "aarch64",
        }
    } else {
        std::env::consts::ARCH
    };
    architecture_for_platform(arch)
}

/// True for both native ARM64 launchers and x64 launchers under ARM64 emulation.
pub fn can_choose_game_architecture() -> bool {
    supports_game_architecture_choice("windows", native_windows_architecture())
}

/// A downloaded version records its requested and actual architectures. Old installs and imports
/// have no marker; their PE machine type is used for both.
fn installed_game_architecture(tag: &str) -> Option<InstalledGameArchitecture> {
    let dir = version_dir(tag);
    serde_json::from_slice(&fs::read(dir.join(GAME_BUILD_ARCHITECTURE)).ok()?)
        .ok()
        .or_else(|| {
            let binary = pe_architecture_file(&dir.join(CLIENT))?;
            Some(InstalledGameArchitecture {
                requested: binary,
                binary,
            })
        })
}

fn pe_architecture_file(path: &Path) -> Option<GameArchitecture> {
    use std::io::{Seek, SeekFrom};

    let mut file = fs::File::open(path).ok()?;
    let mut dos = [0u8; 0x40];
    file.read_exact(&mut dos).ok()?;
    if &dos[..2] != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(dos[0x3c..0x40].try_into().ok()?);
    file.seek(SeekFrom::Start(u64::from(pe))).ok()?;
    let mut header = [0u8; 6];
    file.read_exact(&mut header).ok()?;
    (&header[..4] == b"PE\x00\x00")
        .then(|| architecture_for_pe_machine(u16::from_le_bytes([header[4], header[5]])))
        .flatten()
}

fn architecture_for_pe_machine(machine: u16) -> Option<GameArchitecture> {
    match machine {
        0x8664 => Some(GameArchitecture::X64),
        0xaa64 => Some(GameArchitecture::Arm64),
        _ => None,
    }
}

fn installation_matches_game_architecture(tag: &str, settings: &Settings) -> bool {
    if !can_choose_game_architecture() {
        return true;
    }
    let Some(target) = selected_game_architecture(settings) else {
        return true;
    };
    installed_game_architecture(tag)
        .is_some_and(|installed| installed_architecture_matches(target, installed))
}

fn installed_architecture_matches(
    target: GameArchitecture,
    installed: InstalledGameArchitecture,
) -> bool {
    installed.requested == target || installed.binary == target
}

fn game_architecture_install_needed(
    target: GameArchitecture,
    expected: GameArchitecture,
    installed: Option<InstalledGameArchitecture>,
) -> bool {
    installed.is_none_or(|installed| {
        (installed.requested != target && installed.binary != target)
            || installed.binary != expected
    })
}

/// Whether an installed version needs the selected architecture downloaded. This also refreshes
/// old installs with a same-version install when needed to record an ARM64 fallback choice.
pub fn needs_game_architecture_install(tag: &str, release: &Release) -> bool {
    if !can_choose_game_architecture() {
        return false;
    }
    let Some(expected) = release
        .asset
        .as_ref()
        .and_then(|(url, _)| architecture_for_asset(url))
    else {
        return false;
    };
    let settings = Settings::load();
    let Some(target) = selected_game_architecture(&settings) else {
        return false;
    };
    game_architecture_install_needed(target, expected, installed_game_architecture(tag))
}

fn native_mod_architecture_message(
    process: GameArchitecture,
    selected: GameArchitecture,
) -> Option<&'static str> {
    (process != selected).then_some(if process == GameArchitecture::X64 {
        "Native mods cannot build for the selected ARM64 game yet. The available compiler builds x64 only."
    } else {
        "Native mods cannot build for the selected x64 game yet. This ARM64 launcher has no matching compiler."
    })
}

pub(crate) fn native_mod_architecture_error() -> Option<String> {
    if !can_choose_game_architecture() {
        return None;
    }
    let process = architecture_for_platform(std::env::consts::ARCH)?;
    let selected = selected_game_architecture(&Settings::load())?;
    native_mod_architecture_message(process, selected)
        .map(|message| crate::i18n::tr(message).to_string())
}

/// Refuse to launch an explicit game architecture until this version has been installed for it.
pub fn game_architecture_launch_error(tag: &str) -> Option<String> {
    if !can_choose_game_architecture() {
        return None;
    }
    let settings = Settings::load();
    if settings.game_architecture == GameArchitecture::Auto
        || installation_matches_game_architecture(tag, &settings)
    {
        return None;
    }
    let target = selected_game_architecture(&settings)?;
    let installed = installed_game_architecture(tag).map(|a| a.binary);
    let label = |arch| match arch {
        GameArchitecture::X64 => "x64".to_owned(),
        GameArchitecture::Arm64 => "ARM64".to_owned(),
        GameArchitecture::Auto => crate::i18n::tr("Automatic").to_string(),
    };
    let installed = installed
        .map(label)
        .unwrap_or_else(|| crate::i18n::tr("Unknown").to_string());
    let selected = label(target);
    Some(crate::i18n::trf(
        "This version has a {installed} game build, but Settings selects {selected}. Install the selected build from Versions before launching.",
        &[("installed", &installed), ("selected", &selected)],
    ))
}

/// The asset a platform's launcher falls back to when a release has no build of its own.
const fn game_fallback_for(os: &str, arch: &str) -> Option<&'static str> {
    if same(os, "windows") && same(arch, "aarch64") {
        match platform_assets("windows", "x86_64") {
            Some((game, _)) => Some(game),
            None => None,
        }
    } else {
        None
    }
}

/// The launcher as an AppImage (`packaging/linux/appimage.sh`): the program and its libraries in
/// one file. A launcher running from one updates by replacing that file ([`appimage_path`]), so it
/// needs this archive rather than the platform's `.tar.gz`.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub const LAUNCHER_APPIMAGE_ASSET: Option<&str> = Some("horizon-launcher-linux-x86_64.AppImage");
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub const LAUNCHER_APPIMAGE_ASSET: Option<&str> = None;

pub(crate) const LAUNCHER_BINARY: &str = if cfg!(windows) {
    "horizon-launcher.exe"
} else {
    "horizon-launcher"
};

pub(crate) const CLIENT: &str = if cfg!(windows) {
    "horizon-client.exe"
} else {
    "horizon-client"
};

/// The agent `url` is fetched with: the launcher's own user agent, through the player's proxy when
/// one is set (`proxy`), over https only (plain http only on the loopback, for test fixtures).
pub(crate) fn agent(url: &str) -> ureq::Agent {
    crate::proxy::agent(
        ureq::AgentBuilder::new()
            .user_agent(&format!("horizon-launcher/{VERSION}"))
            .https_only(!crate::proxy::loopback(url))
            // A loopback agent must not follow redirects itself: `https_only` is off for its
            // plain-http hop, so ureq would follow on to a plain-http remote address unchecked.
            // `get_unless_missing` follows those hop by hop, judging each with `secure_url`.
            .redirects(if crate::proxy::loopback(url) { 0 } else { 5 })
            // A connection that goes quiet fails instead of waiting for ever.
            .timeout_connect(std::time::Duration::from_secs(15))
            .timeout_read(std::time::Duration::from_secs(60)),
        url,
    )
    .build()
}

/// A file's body, from the network as the launcher reaches it.
pub fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    get(url)?
        .into_reader()
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    Ok(body)
}

pub(crate) fn get(url: &str) -> Result<ureq::Response, String> {
    get_unless_missing(url)?.ok_or_else(|| format!("{url} answered 404"))
}

/// [`get`], with `None` when the server answers 404: a file that may not exist (a prebuilt game).
pub(crate) fn get_unless_missing(url: &str) -> Result<Option<ureq::Response>, DownloadFailure> {
    // Followed hop by hop, each hop judged by `secure_url` before it is asked for: a
    // loopback-initial agent does not follow redirects itself (see `agent`), and an https
    // agent's own following is https-only already, so a 3xx reaching here is one of ours to
    // judge or the end of a chain.
    let mut current = url.to_owned();
    for _ in 0..=5 {
        if !crate::proxy::secure_url(&current) {
            return Err(trf("{url} must use HTTPS", &[("url", current.as_str())]).into());
        }
        let mut request = agent(&current).get(&current);
        // CI runners share addresses and hit GitHub's anonymous rate limit; they pass their own token.
        if let Some(token) = std::env::var("HORIZON_GITHUB_TOKEN")
            .ok()
            .filter(|t| !t.is_empty())
        {
            if current.starts_with("https://api.github.com/") {
                request = request.set("Authorization", &format!("Bearer {token}"));
            }
        }
        let response = match crate::download_retry::get(&request).map_err(|e| *e) {
            Ok(response) => response,
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(e) => {
                return Err(match e {
                    ureq::Error::Status(code, r)
                        if current.starts_with("https://api.github.com/")
                            && rate_limited(code, |h| r.header(h).map(str::to_owned)) =>
                    {
                        DownloadFailure::GitHubRateLimit
                    }
                    ureq::Error::Status(code, _) => {
                        DownloadFailure::Http(code, format!("{current} answered {code}"))
                    }
                    ureq::Error::Transport(t) => {
                        DownloadFailure::Offline(format!("No connection: {t}"))
                    }
                });
            }
        };
        if (300..400).contains(&response.status()) {
            let Some(location) = response.header("Location").map(str::to_owned) else {
                return Err(format!("{current} answered {}", response.status()).into());
            };
            let Some(target) = crate::proxy::redirect_target(&current, &location) else {
                return Err(format!("{current} answered {}", response.status()).into());
            };
            current = target;
            continue;
        }
        return Ok(Some(response));
    }
    Err(format!("{url} redirected too many times").into())
}

/// Whether a status with these headers is GitHub's rate limit: always a 429; a 403 only with
/// `x-ratelimit-remaining: 0` (the hourly limit) or `retry-after` (the secondary one), since a 403
/// can also be a refusal.
pub(crate) fn rate_limited(code: u16, header: impl Fn(&str) -> Option<String>) -> bool {
    code == 429
        || (code == 403
            && (header("x-ratelimit-remaining").as_deref() == Some("0")
                || header("retry-after").is_some()))
}

/// A Horizon game tag: `v` then a digit (`v2026.10.13`). Launcher tags never match.
pub fn is_game_tag(tag: &str) -> bool {
    tag.strip_prefix('v')
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// The launcher version in a `launcher@X.Y.Z` (or `launcher-vX.Y.Z`) tag, or None for any other tag.
pub fn launcher_version(tag: &str) -> Option<&str> {
    tag.strip_prefix(LAUNCHER_TAG_PREFIX)
        .or_else(|| tag.strip_prefix(OLD_LAUNCHER_TAG_PREFIX))
        .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
}

/// The tag this launcher was released as. launcher.yml gives it (`HORIZON_LAUNCHER_TAG`); a release
/// built before it did gave only the version, of a `launcher-v` tag; a build from source is
/// Cargo.toml's version on the 0.2 line.
pub fn own_tag() -> String {
    own_tag_of(
        option_env!("HORIZON_LAUNCHER_TAG"),
        option_env!("HORIZON_LAUNCHER_VERSION"),
    )
}

fn own_tag_of(tag: Option<&str>, injected: Option<&str>) -> String {
    match (
        tag.filter(|t| !t.is_empty()),
        injected.filter(|v| !v.is_empty()),
    ) {
        (Some(tag), _) => tag.to_string(),
        (None, Some(version)) => format!("{OLD_LAUNCHER_TAG_PREFIX}{version}"),
        (None, None) => format!("{LAUNCHER_TAG_PREFIX}{}", env!("CARGO_PKG_VERSION")),
    }
}

/// Where a tag or version stands among Horizon's releases (docs/versioning.md): the tags from
/// before 0.2 (`vYYYY.MM.DD[.N]`, `launcher-vX.Y.Z`) and bare versions first, compared number by
/// number with missing parts as zero and anything after a `-` ignored, as launchers always did;
/// then the 0.2 tags (`vX.Y.Z`, `launcher@X.Y.Z`) in semver's order, a pre-release
/// (`v0.3.0-rc.1`) before its release.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReleaseOrder {
    /// Numbers without trailing zeros, so 1.2 and 1.2.0 are equal.
    Before02(Vec<u64>),
    Semver([u64; 3], Prerelease),
    /// A Nightly (`nightly-<date>-<commit>`), by its date: newer than every release, since the
    /// Nightly is the only build Horizon ships.
    Nightly(String),
}

/// (is a release, the pre-release's identifiers): a release follows every pre-release of its
/// version; identifiers compare one by one, numbers before words, a shorter list first.
pub type Prerelease = (bool, Vec<Identifier>);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Identifier {
    Number(u64),
    Word(String),
}

/// Semver's majors stay below this; a date tag's first number is a year.
const FIRST_YEAR: u64 = 1000;

pub fn release_order(tag: &str) -> ReleaseOrder {
    if let Some(date) = crate::nightly::date_of(tag) {
        return ReleaseOrder::Nightly(date.to_owned());
    }
    let semver = tag
        .strip_prefix(LAUNCHER_TAG_PREFIX)
        .or_else(|| tag.strip_prefix('v'))
        .and_then(semver_order);
    semver.unwrap_or_else(|| {
        let v = tag
            .strip_prefix(OLD_LAUNCHER_TAG_PREFIX)
            .or_else(|| tag.strip_prefix(LAUNCHER_TAG_PREFIX))
            .unwrap_or(tag);
        let v = v.strip_prefix('v').unwrap_or(v);
        let mut parts: Vec<u64> = v
            .split('-')
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect();
        while parts.last() == Some(&0) {
            parts.pop();
        }
        ReleaseOrder::Before02(parts)
    })
}

/// `MAJOR.MINOR.PATCH[-PRE]` with a major below [`FIRST_YEAR`], or None.
fn semver_order(version: &str) -> Option<ReleaseOrder> {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let numbers: Vec<u64> = core
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let &[major, minor, patch] = numbers.as_slice() else {
        return None;
    };
    if major >= FIRST_YEAR {
        return None;
    }
    let pre = match pre {
        None => (true, Vec::new()),
        Some(pre) => (
            false,
            pre.split('.')
                .map(|id| {
                    (!id.is_empty()).then(|| {
                        id.parse()
                            .map_or_else(|_| Identifier::Word(id.to_string()), Identifier::Number)
                    })
                })
                .collect::<Option<_>>()?,
        ),
    };
    Some(ReleaseOrder::Semver([major, minor, patch], pre))
}

/// Compares two tags or versions by [`release_order`].
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    release_order(a).cmp(&release_order(b))
}

/// Orders two launcher versions or tags (`0.2.80`, `0.2.80-rc.1`, `launcher@0.2.80`) the one way
/// every launcher check uses: release selection, the minimum (`min_launcher`), the installer's
/// "already this version or newer" and failure reports. A prerelease comes before its release; a
/// bare version is read as the 0.2 line's tag.
pub fn compare_launcher_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let tag = |v: &str| {
        if v.starts_with(|c: char| c.is_ascii_digit()) {
            format!("{LAUNCHER_TAG_PREFIX}{v}")
        } else {
            v.to_owned()
        }
    };
    compare_versions(&tag(a), &tag(b))
}

/// How long a refreshed list is used before the bases are asked again.
const FRESH: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// When the bases were last asked for the lists, answered or not, and the one request that runs.
struct ListAsks {
    last: Mutex<Option<std::time::Instant>>,
    running: Mutex<()>,
}

static LIST_ASKS: ListAsks = ListAsks::new();

impl ListAsks {
    const fn new() -> Self {
        Self {
            last: Mutex::new(None),
            running: Mutex::new(()),
        }
    }

    fn last(&self) -> std::sync::MutexGuard<'_, Option<std::time::Instant>> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `request`, when one is due: none ended since `pressed`, when a person asked, else within
    /// [`FRESH`]. One that runs already is waited for, and its answer serves whoever waited.
    fn ask<T>(
        &self,
        pressed: Option<std::time::Instant>,
        request: impl FnOnce() -> T,
    ) -> Option<T> {
        let due = || {
            self.last().is_none_or(|last| match pressed {
                Some(pressed) => last <= pressed,
                None => last.elapsed() >= FRESH,
            })
        };
        if !due() {
            return None;
        }
        let _running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if !due() {
            return None;
        }
        let answer = request();
        *self.last() = Some(std::time::Instant::now());
        Some(answer)
    }
}

/// A person pressed Try again on what reads the lists itself (a build, an update check): that
/// asks the bases, however recently they were asked.
pub fn ask_lists_again() {
    *LIST_ASKS.last() = None;
}

/// The signed lists for one operation ([`crate::dist::snapshot`]), refreshed first when the last
/// refresh is older than [`FRESH`] (`fresh`: a person asked, so always; see [`ListAsks::ask`]). A
/// refresh that fails keeps the record, so offline still works; without a record its error is said.
fn release_list_with(fresh: bool) -> Result<crate::dist::Snapshot, String> {
    let pressed = fresh.then(std::time::Instant::now);
    let Some(refreshed) = LIST_ASKS.ask(pressed, crate::dist::refresh) else {
        return crate::dist::snapshot();
    };
    match refreshed {
        // Keep the snapshot that was checked, not a later read of a possibly different record.
        Ok(r) => Ok(r.snapshot),
        // An invalid `HORIZON_DIST` fails both the same way: said once.
        Err(why) => {
            crate::launcher_log::outcome("Refresh signed lists", false);
            crate::dist::snapshot().map_err(|e| if why == e { e } else { format!("{e} ({why})") })
        }
    }
}

pub(crate) fn release_list() -> Result<crate::dist::Snapshot, String> {
    release_list_with(false)
}

/// The tags in `list` that pass `keep`, newest first, with the file named `asset`.
pub(crate) fn parse_releases(
    list: &horizon_release_sign::dist::Releases,
    asset: Option<&str>,
    keep: fn(&str) -> bool,
) -> Vec<Release> {
    let mut out: Vec<Release> = list
        .tags
        .iter()
        .filter(|t| keep(&t.tag))
        .map(|t| Release {
            tag: t.tag.clone(),
            name: t.title.clone(),
            body: String::new(),
            date: crate::nightly::date_of(&t.tag)
                .unwrap_or_default()
                .to_owned(),
            time: String::new(),
            asset: asset.and_then(|a| t.file(a)).and_then(|f| {
                let base = list.bases.first()?;
                Some((
                    horizon_release_sign::dist::fill(base, &t.tag, &f.name),
                    f.size,
                ))
            }),
            withdrawn: !PLATFORMS
                .iter()
                .any(|(_, _, game, launcher)| t.file(game).or(t.file(launcher)).is_some()),
            prerelease: false,
            nightly: None,
            minecraft: t.minecraft.clone(),
        })
        .collect();
    // Stable: tags that compare equal keep the list's order.
    out.sort_by(|a, b| compare_versions(&b.tag, &a.tag));
    out
}

fn is_launcher_tag(tag: &str) -> bool {
    launcher_version(tag).is_some()
}

/// Horizon builds the releases list offers, newest first: Nightlies, then releases.
/// The newest Nightly with a build for this platform is current. Launcher, SDK and tool tags
/// are left out.
pub fn releases() -> Result<Vec<Release>, String> {
    Ok(game_releases(release_list()?.releases()?))
}

/// The game's builds in `list`, newest first. A Nightly is listed under the version it installs as
/// ([`crate::nightly::version_of`]). Only the newest Nightly with a build here is an update.
pub(crate) fn game_releases(list: &horizon_release_sign::dist::Releases) -> Vec<Release> {
    // The app brings its own game, and Android runs no other.
    if cfg!(target_os = "android") {
        return Vec::new();
    }
    let settings = Settings::load();
    let assets = game_assets_for(
        std::env::consts::OS,
        native_windows_architecture(),
        std::env::consts::ARCH,
        settings.game_architecture,
    );
    let (asset, fallback) = assets.map_or((ASSET, GAME_FALLBACK), |(asset, fallback)| {
        (Some(asset), fallback)
    });
    game_releases_with(list, asset, fallback)
}

/// [`game_releases`] for one platform's asset, and the one it installs from a release that has
/// none of its own ([`GAME_FALLBACK`]).
fn game_releases_with(
    list: &horizon_release_sign::dist::Releases,
    asset: Option<&str>,
    fallback: Option<&str>,
) -> Vec<Release> {
    let keep = |tag: &str| {
        (is_game_tag(tag) || horizon_release_sign::is_nightly(tag))
            && crate::browser::safe_name(tag).is_some()
    };
    let mut out = parse_releases(list, asset, keep);
    if fallback.is_some() {
        // The same releases in the same order: only the asset looked for differs.
        for (r, other) in out.iter_mut().zip(parse_releases(list, fallback, keep)) {
            if r.asset.is_none() && r.tag == other.tag {
                r.asset = other.asset;
            }
        }
    }
    out.retain_mut(|r| {
        if horizon_release_sign::is_nightly(&r.tag) {
            let Some(version) = crate::nightly::version_of(r) else {
                return false;
            };
            if crate::browser::safe_name(&version).is_none() {
                return false;
            }
            r.nightly = Some(std::mem::replace(&mut r.tag, version));
        }
        true
    });
    // Nightlies of one day keep the list's order. `parse_releases` sorted the `nightly` alias by
    // its tag, which has no date, so ties go back to the list's order, not the stable one.
    let rank = |r: &Release| {
        let tag = r.nightly.as_deref().unwrap_or(&r.tag);
        list.tags.iter().position(|t| t.tag == tag)
    };
    out.sort_by(|a, b| compare_versions(&b.tag, &a.tag).then_with(|| rank(a).cmp(&rank(b))));
    let mut current = true;
    for r in out.iter_mut().filter(|r| r.nightly.is_some()) {
        r.prerelease = r.asset.is_none() || !std::mem::take(&mut current);
    }
    out
}

/// Launcher releases live in the fork's own repository.
fn launcher_release_list() -> Result<serde_json::Value, String> {
    crate::github::json(&format!(
        "https://api.github.com/repos/{LAUNCHER_REPO}/releases?per_page=100"
    ))
}

/// The fork's releases, from the API when GitHub answers and from its Atom feed when it doesn't.
///
/// GitHub's anonymous API allows 60 reads an hour per address, and Horizon's mirror (which carries
/// the game's repository through that limit) does not carry the fork's: a launcher behind a busy
/// address would find no update at all. The feed is not rate limited, and names every tag.
fn launcher_releases() -> Result<Vec<Release>, String> {
    match launcher_release_list() {
        Ok(list) => Ok(launcher_releases_in(&list)),
        Err(api) => launcher_feed().map_err(|feed| format!("{api}, and {feed}")),
    }
}

/// The fork's releases from its Atom feed (`releases.atom`), read when the API refuses.
fn launcher_feed() -> Result<Vec<Release>, String> {
    let url = format!("https://github.com/{LAUNCHER_REPO}/releases.atom");
    let mut text = String::new();
    get(&url)?
        .into_reader()
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    let releases = feed_releases(&text);
    if releases.is_empty() {
        return Err(format!("{url} names no launcher release"));
    }
    Ok(releases)
}

/// The launcher releases in GitHub's Atom feed: each entry's tag, title and date, with this
/// platform's file at its download address. The feed gives no file size, which `download` reads
/// from the server instead.
fn feed_releases(feed: &str) -> Vec<Release> {
    let mut out: Vec<Release> = feed
        .split("<entry>")
        .skip(1)
        .filter_map(|entry| {
            let link = entry.split("/releases/tag/").nth(1)?.split('"').next()?;
            let tag = percent_decode(link);
            if !is_launcher_tag(&tag) {
                return None;
            }
            let between = |open: &str, close: &str| {
                entry
                    .split(open)
                    .nth(1)?
                    .split(close)
                    .next()
                    .map(str::to_owned)
            };
            let published = between("<updated>", "</updated>").unwrap_or_default();
            Some(Release {
                name: between("<title>", "</title>").unwrap_or_default(),
                body: String::new(),
                date: published.chars().take(10).collect(),
                time: published.get(11..16).unwrap_or_default().to_owned(),
                asset: launcher_asset().map(|file| {
                    (
                        format!(
                            "https://github.com/{LAUNCHER_REPO}/releases/download/{tag}/{file}"
                        ),
                        0,
                    )
                }),
                tag,
                withdrawn: false,
                prerelease: false,
                nightly: None,
                minecraft: None,
            })
        })
        .collect();
    out.sort_by(|a, b| compare_versions(&b.tag, &a.tag));
    out
}

/// `launcher%400.2.17` from a feed link as `launcher@0.2.17`.
fn percent_decode(text: &str) -> String {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let (bytes, mut out, mut i) = (text.as_bytes(), Vec::with_capacity(text.len()), 0);
    while i < bytes.len() {
        match (
            bytes[i],
            bytes.get(i + 1).copied().and_then(hex),
            bytes.get(i + 2).copied().and_then(hex),
        ) {
            (b'%', Some(high), Some(low)) => {
                out.push(high * 16 + low);
                i += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where a file of `repo`'s release `tag` downloads from (GitHub's fixed address for it).
fn github_asset_url(repo: &str, tag: &str, name: &str) -> String {
    // Metadata supplies path components, never URL syntax or another repository.
    let component = |text: &str| -> String {
        text.bytes()
            .map(|b| match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'@' | b'+' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    format!(
        "https://github.com/{repo}/releases/download/{}/{}",
        component(tag),
        component(name)
    )
}

/// The releases in a GitHub `list` whose tag passes `keep`, newest first, with the file `asset`
/// of this platform. Their files download from the fork's own releases, never from a provider
/// URL the list names.
fn parse_fork_releases(
    list: &serde_json::Value,
    asset: Option<&str>,
    keep: fn(&str) -> bool,
) -> Vec<Release> {
    let mut out = Vec::new();
    for r in list.as_array().into_iter().flatten() {
        let tag = r["tag_name"].as_str().unwrap_or_default();
        if r["draft"].as_bool().unwrap_or(false) || !keep(tag) {
            continue;
        }
        let found = r["assets"].as_array().into_iter().flatten().find_map(|a| {
            let name = a["name"].as_str()?;
            (Some(name) == asset).then(|| {
                Some((
                    github_asset_url(LAUNCHER_REPO, tag, name),
                    a["size"].as_u64()?,
                ))
            })?
        });
        out.push(Release {
            tag: tag.into(),
            name: r["name"].as_str().unwrap_or_default().into(),
            body: r["body"].as_str().unwrap_or_default().replace("\r\n", "\n"),
            date: r["published_at"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(10)
                .collect(),
            time: r["published_at"]
                .as_str()
                .and_then(|d| d.get(11..16))
                .unwrap_or_default()
                .into(),
            asset: found,
            withdrawn: false,
            prerelease: r["prerelease"].as_bool().unwrap_or(false),
            nightly: None,
            minecraft: None,
        });
    }
    out.sort_by(|a, b| compare_versions(&b.tag, &a.tag));
    out
}

/// The launcher releases in the newest 100 releases of the fork's repository. Game releases come
/// out several times a day, so the newest launcher release can be older than all of those: then
/// the newest `launcher@` and `launcher-v` tags are looked up one by one (a draft's tag is
/// skipped: it has no public release).
fn launcher_releases_in(list: &serde_json::Value) -> Vec<Release> {
    launcher_releases_in_with(list, |url| crate::github::json_optional(&url))
}

fn launcher_releases_in_with(
    list: &serde_json::Value,
    json: impl Fn(String) -> Result<Option<serde_json::Value>, String>,
) -> Vec<Release> {
    let found = parse_fork_releases(list, launcher_asset(), is_launcher_tag);
    if found.iter().any(|r| r.asset.is_some()) {
        return found;
    }
    let api = format!("https://api.github.com/repos/{LAUNCHER_REPO}");
    let mut tags = Vec::new();
    for prefix in [LAUNCHER_TAG_PREFIX, OLD_LAUNCHER_TAG_PREFIX] {
        // Every `launcher@` tag is newer than every `launcher-v` one: those only when there is none.
        if tags.is_empty() {
            if let Ok(Some(refs)) = json(format!("{api}/git/matching-refs/tags/{prefix}")) {
                tags = newest_launcher_tags(&refs);
            }
        }
    }
    for tag in tags.into_iter().take(3) {
        if let Ok(Some(release)) = json(format!("{api}/releases/tags/{tag}")) {
            let one = parse_fork_releases(
                &serde_json::json!([release]),
                launcher_asset(),
                is_launcher_tag,
            );
            if one.iter().any(|r| r.asset.is_some()) {
                return one;
            }
        }
    }
    found
}

/// The launcher tags in GitHub's matching-refs answer, newest first.
fn newest_launcher_tags(refs: &serde_json::Value) -> Vec<String> {
    let mut tags: Vec<String> = refs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["ref"].as_str()?.strip_prefix("refs/tags/"))
        .filter(|t| is_launcher_tag(t))
        .map(String::from)
        .collect();
    tags.sort_by(|a, b| compare_versions(b, a));
    tags
}

/// The newest Horizon release that has a build for this platform.
pub fn latest(releases: &[Release]) -> Option<&Release> {
    releases.iter().find(|r| r.asset.is_some())
}

/// The releases a launcher installs by itself: every one that is published as a release, so
/// GitHub's latest when it comes out. The pre-releases of the old Alpha channel are left out.
pub fn installable_updates(releases: &[Release]) -> Vec<Release> {
    releases.iter().filter(|r| !r.prerelease).cloned().collect()
}

/// How often a launcher left open looks for new releases: they come out several times a day.
pub const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// The community, sponsor and website links and the official server's address, from
/// `launcher/links.json` on main, so they can change without a launcher release. An empty address
/// hides its button (an empty `official_server`: no official server offered).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Links {
    pub discord: String,
    pub sponsor: String,
    pub website: String,
    /// The modding book.
    pub docs: String,
    /// The official server's address, as servers.dat lists it (`server_list::add_official`).
    pub official_server: String,
    /// The addresses it had before: a list holding one moves to `official_server`. A move appends
    /// the old address here.
    pub official_server_previous: Vec<String>,
    /// The oldest launcher that may stay in use; an older one updates at once (`min_launcher`).
    /// Unset unless a release is broken. Launchers from before it ignore the key. Read only through
    /// [`crate::min_launcher::version_in`], so a malformed value is no minimum, never a panic.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub min_launcher: Option<String>,
}

impl Default for Links {
    /// What the launcher uses until (or unless) it can read links.json.
    fn default() -> Self {
        Self::defaults_from(include_str!("../links.json"))
    }
}

impl Links {
    fn defaults_from(text: &str) -> Self {
        let mut links: Self =
            serde_json::from_str(text).expect("embedded launcher links must match Links");
        let file = serde_json::from_str::<serde_json::Value>(text).ok();
        links.min_launcher = min_launcher_in(file.as_ref().and_then(|f| f.get("min_launcher")));
        links
    }

    /// Reads links.json. A key that is missing keeps its default, an empty one hides the link,
    /// and text that is not a JSON object gives the defaults.
    pub fn parse(text: &str) -> Self {
        let mut links = Self::default();
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_str(text) {
            for (key, slot) in [
                ("discord", &mut links.discord),
                ("sponsor", &mut links.sponsor),
                ("website", &mut links.website),
                ("docs", &mut links.docs),
                ("official_server", &mut links.official_server),
            ] {
                if let Some(url) = map.get(key).and_then(|v| v.as_str()) {
                    let url = url.trim();
                    // The links are opened by the OS: only https (or empty, to hide) is taken.
                    // The official server is a host address, not a link.
                    if key == "official_server"
                        || url.is_empty()
                        || crate::browser::details::https(url).is_some()
                    {
                        *slot = if key == "official_server" {
                            url.to_string()
                        } else {
                            migrated_link(url)
                        };
                    }
                }
            }
            links.min_launcher = min_launcher_in(map.get("min_launcher"));
            // A list of addresses; anything else keeps the built-in one.
            if let Some(serde_json::Value::Array(previous)) = map.get("official_server_previous") {
                if previous.iter().all(serde_json::Value::is_string) {
                    links.official_server_previous = previous
                        .iter()
                        .filter_map(|a| a.as_str())
                        .map(|a| a.trim().to_string())
                        .filter(|a| !a.is_empty())
                        .collect();
                }
            }
        }
        links
    }
}

/// Moves a link off the pre-GitHub host: the signed list still carries the docs
/// address in its old form ([`GITLAB_REPO_PREFIX`]), and until it is republished
/// every launcher reading it would open the old host. Other projects' addresses
/// on that host are untouched.
fn migrated_link(url: &str) -> String {
    match url.strip_prefix(horizon_addresses::GITLAB_REPO_PREFIX) {
        Some(rest) => format!("{}{rest}", horizon_addresses::GITHUB_REPO_PREFIX),
        None => url.to_string(),
    }
}

fn min_launcher_in(value: Option<&serde_json::Value>) -> Option<String> {
    value?.as_str().and_then(crate::min_launcher::version_in)
}

/// The links the releases list carries, or the built-in ones without a list.
pub fn links() -> Links {
    release_list()
        .ok()
        .and_then(|s| s.releases().ok().map(list_links))
        .unwrap_or_default()
}

fn list_links(list: &horizon_release_sign::dist::Releases) -> Links {
    Links::parse(&list.links.to_string())
}

/// A retry on the Versions page asks the bases now, and also updates the links and minimum
/// launcher version.
pub fn releases_with_links() -> Result<(Vec<Release>, Links), String> {
    let snapshot = release_list_with(true)?;
    let list = snapshot.releases()?;
    Ok((game_releases(list), list_links(list)))
}

/// The launcher's data folder; `HORIZON_LAUNCHER_HOME` overrides it (for tests and scripts).
pub fn data_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HORIZON_LAUNCHER_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(home);
    }
    if cfg!(test) {
        return crate::data_location::test_home().join("launcher");
    }
    // A location that does not open stands in as the default folders, as
    // `data_location::startup` makes it for the window: never a panic here.
    if let Ok(Some(roots)) = crate::data_location::configured_roots() {
        return roots.launcher;
    }
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("horizon-launcher")
}

/// A canonical path without Windows' verbatim prefix: `canonicalize` gives `\\?\C:\...` there,
/// and some tools stat `\\?\C:` — the volume itself — and fail. A drive path loses its `\\?\`;
/// any other path is left as it is.
pub(crate) fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// `path` spelled only in ASCII: what Windows' MinGW-w64 tools can open (they read paths
/// through ANSI APIs, so a Cyrillic user name in %APPDATA% breaks them, #5189).
pub(crate) fn ascii(path: &Path) -> bool {
    path.as_os_str().to_str().is_some_and(str::is_ascii)
}

/// `path` as Windows' MinGW-w64 tools can take it: [`ascii`], and on Windows without a space.
/// `windres` hands its include folders to the preprocessor unquoted, so a user name with a space
/// in %APPDATA% splits there ("cc1.exe: fatal error: v\: No such file or directory").
pub(crate) fn tool_safe(path: &Path) -> bool {
    ascii(path) && !(cfg!(windows) && path.as_os_str().to_str().is_some_and(|p| p.contains(' ')))
}

/// Where builds happen — the Rust toolchain, its Cargo home and `native_mods::root` — as a
/// path every build tool can read: `data_dir()` resolved, so the tools are never handed a
/// link (horizon-mixins refuses one, and macOS's /tmp is one). On Windows, when the resolved
/// path isn't [`tool_safe`], [`windows_build_dir`] names the same folder a way MinGW-w64 can open.
pub fn build_dir() -> PathBuf {
    // Tests keep it inside their scratch launcher folder (`data_dir`).
    if !cfg!(test) && std::env::var_os("HORIZON_LAUNCHER_HOME").is_none_or(|p| p.is_empty()) {
        // A location that does not open stands in as the default folders, as
        // `data_location::startup` makes it for the window: never a panic here.
        if let Ok(Some(roots)) = crate::data_location::configured_roots() {
            return roots.build;
        }
    }
    let data = data_dir();
    let _ = fs::create_dir_all(&data);
    let real = data.canonicalize().map(plain).unwrap_or(data);
    if tool_safe(&real) {
        return real;
    }
    #[cfg(windows)]
    return windows_build_dir(&real);
    #[cfg(not(windows))]
    real
}

/// [`build_dir`] when `real` isn't [`tool_safe`]: [`crate::private_build_dir`], a real folder of
/// ProgramData's made for this account alone. Only when it can't be made, the data folder's short
/// (8.3) name, or the data folder itself.
///
/// The short name came first until #6009, and wasn't enough: it is only another spelling of the
/// same folder, and rustc canonicalizes its own path to find its sysroot, which spells the long,
/// Cyrillic name again and hands it to the linker (`x86_64-w64-mingw32-gcc`: "No such file or
/// directory" on `C:/Users/\xca\xe8…`). A folder whose real name is ASCII stays ASCII however a
/// tool resolves it.
#[cfg(windows)]
fn windows_build_dir(real: &Path) -> PathBuf {
    use crate::private_build_dir::{lock_to_this_account, private_build_dir, program_data};
    let public = program_data(std::env::var_os("ProgramData").map(PathBuf::from));
    if let Some(dir) = private_build_dir(real, &public, lock_to_this_account) {
        return dir;
    }
    short_path(real)
        .filter(|p| tool_safe(p))
        .unwrap_or_else(|| real.to_path_buf())
}

/// `GetShortPathNameW`: `path`'s short (8.3) name, or None on error. A folder with no short
/// name (the volume may keep none) answers with its long name again, which [`ascii`] refuses.
#[cfg(windows)]
fn short_path(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let need = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) } as usize;
    if need == 0 {
        return None;
    }
    let mut buf = vec![0u16; need];
    let got = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), need as u32) } as usize;
    (got != 0 && got < need).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..got])))
}

pub(crate) fn versions_dir() -> PathBuf {
    data_dir().join("versions")
}

pub fn version_dir(tag: &str) -> PathBuf {
    versions_dir().join(tag)
}

pub(crate) const COMPLETE: &str = ".installed";

/// Whether version `tag` is still installed: its folder holds the mark an install ends with. A
/// player may delete `versions` (or one version's folder) while the window keeps the list it read.
pub fn is_installed(tag: &str) -> bool {
    version_dir(tag).join(COMPLETE).exists()
}

/// The first of `tags` no longer installed, with the installed versions read again, for a window
/// whose list is older than the disk ([`is_installed`]).
pub fn gone(tags: &[&str]) -> Option<(String, Vec<String>)> {
    gone_from(&versions_dir(), tags)
}

/// The installed versions read again when `tag` is installed after all: another launcher or the
/// command line may take a version's mark away for a moment while it replaces it, so Reinstall
/// looks once more before downloading it.
pub fn installed_again(tag: &str) -> Option<Vec<String>> {
    installed_again_in(&versions_dir(), tag)
}

fn installed_again_in(versions: &Path, tag: &str) -> Option<Vec<String>> {
    gone_from(versions, &[tag])
        .is_none()
        .then(|| installed_in(versions))
}

fn gone_from(versions: &Path, tags: &[&str]) -> Option<(String, Vec<String>)> {
    let gone = tags
        .iter()
        .find(|tag| !versions.join(tag).join(COMPLETE).exists())?;
    Some((gone.to_string(), installed_in(versions)))
}

/// What Prepare and Play say when the version they were asked for is no longer installed: `name`
/// is the version as the window names it.
pub fn version_gone(name: &str) -> String {
    crate::i18n::trf(
        "{version} is no longer on this computer.",
        &[("version", name)],
    )
}

/// Installed versions, newest tag first.
pub fn installed() -> Vec<String> {
    installed_in(&versions_dir())
}

fn installed_in(versions: &Path) -> Vec<String> {
    installed_checked_in(versions).unwrap_or_default()
}

pub(crate) fn installed_checked() -> Result<Vec<String>, String> {
    installed_checked_in(&versions_dir())
}

fn installed_checked_in(versions: &Path) -> Result<Vec<String>, String> {
    let read = || -> std::io::Result<Vec<String>> {
        let entries = match fs::read_dir(versions) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !versions.is_symlink() => {
                return Ok(Vec::new());
            }
            Err(e) => return Err(e),
        };
        let mut tags = Vec::new();
        for entry in entries {
            let entry = entry?;
            let Ok(tag) = entry.file_name().into_string() else {
                continue;
            };
            if entry.path().join(COMPLETE).try_exists().or_else(|e| {
                // The versions folder can also hold temporary files from installation.
                if e.kind() == std::io::ErrorKind::NotADirectory {
                    Ok(false)
                } else {
                    Err(e)
                }
            })? {
                tags.push(tag);
            }
        }
        Ok(tags)
    };
    let mut tags = read().map_err(|e| format!("{}: {e}", versions.display()))?;
    newest_first(&mut tags, crate::nightly::published_at);
    Ok(tags)
}

/// `installed` with `tag` too, in the order [`installed`] will list them, and whether that order is
/// certain ([`newest_first`]).
pub(crate) fn installed_with(mut installed: Vec<String>, tag: &str) -> (Vec<String>, bool) {
    if !installed.iter().any(|t| t == tag) {
        installed.push(tag.to_owned());
    }
    let certain = newest_first(&mut installed, crate::nightly::published_at);
    (installed, certain)
}

/// Sorts `tags` newest first: by [`release_order`], then Nightlies of one day by when they came
/// out (`published`, `YYYY-MM-DD HH:MM` UTC), then by the tag, so the order never depends on the
/// folder listing. False when two Nightlies of one day had no time to tell them apart.
fn newest_first(tags: &mut [String], published: impl Fn(&str) -> Option<String>) -> bool {
    let mut keyed: Vec<_> = tags
        .iter()
        .map(|t| {
            let when = crate::nightly::date_of(t).and_then(|_| published(t));
            (release_order(t), when, t.clone())
        })
        .collect();
    keyed.sort_by(|a, b| b.cmp(a));
    let told_apart = keyed.windows(2).all(|w| {
        !(matches!(w[0].0, ReleaseOrder::Nightly(_))
            && w[0].0 == w[1].0
            && (w[0].1.is_none() || w[1].1.is_none()))
    });
    for (slot, (_, _, tag)) in tags.iter_mut().zip(keyed) {
        *slot = tag;
    }
    told_apart
}

/// Saves `reader` as `to` once all of it has arrived and its SHA-256 is `sha256`: until then it
/// has a temporary name beside `to`, so `to` is never a partial or unchecked file. `stop` is asked
/// before each chunk it reads: its error ends the download at once, word for word, and the
/// temporary file is removed.
pub(crate) fn save_checked_until(
    reader: impl Read,
    size: u64,
    name: &str,
    sha256: &str,
    to: &Path,
    progress: &impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let mut temp = to.as_os_str().to_owned();
    temp.push(format!(".part-{}", std::process::id()));
    let temp = PathBuf::from(temp);
    let saved = write_checked(reader, size, name, sha256, &temp, progress, stop)
        .and_then(|()| fs::rename(&temp, to).map_err(|e| e.to_string()));
    if saved.is_err() {
        let _ = fs::remove_file(&temp);
    }
    saved
}

fn write_checked(
    mut reader: impl Read,
    size: u64,
    name: &str,
    sha256: &str,
    to: &Path,
    progress: &impl Fn(f32),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let mut file = fs::File::create(to).map_err(|e| e.to_string())?;
    let mut hash = horizon_release_sign::Sha256::default();
    let (mut done, mut buf) = (0u64, vec![0u8; 1 << 16]);
    loop {
        stop()?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress((done as f32 / size.max(1) as f32).min(1.0) * 0.9);
    }
    // Fork releases are not signed by Horizon's key: an empty digest skips the check.
    if sha256.is_empty() {
        Ok(())
    } else {
        horizon_release_sign::check(name, sha256, &hash.hex()).inspect_err(|_| {
            let _ = fs::remove_file(to);
        })
    }
}

fn unpack(archive: &Path, url: &str, to: &Path) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| e.to_string())?;
    if url.ends_with(".tar.gz") {
        tar::Archive::new(flate2::read::GzDecoder::new(file))
            .unpack(to)
            .map_err(|e| e.to_string())
    } else {
        zip::ZipArchive::new(file)
            .and_then(|mut z| z.extract(to))
            .map_err(|e| e.to_string())
    }
}

/// Where a file to install comes from and what it must be: the bases, the tag that holds it, and
/// its name, SHA-256 and size (None: fetched by name, bounded by [`crate::dist::MAX_BY_NAME`]).
pub(crate) struct Pinned {
    pub bases: Vec<String>,
    pub tag: String,
    pub name: String,
    pub sha256: String,
    pub size: Option<u64>,
}

impl Pinned {
    /// Saves the file as `to` from the first base that has exactly these bytes.
    pub(crate) fn download(&self, to: &Path, progress: &impl Fn(f32)) -> Result<(), String> {
        self.download_until(to, progress, &|| Ok(()))
    }

    fn download_until(
        &self,
        to: &Path,
        progress: &impl Fn(f32),
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        crate::dist::download(
            &self.bases,
            &self.tag,
            (&self.name, &self.sha256, self.size),
            to,
            progress,
            stop,
        )
    }
}

/// `name` of the listed `tag`: its `SHA256SUMS` must be the one the list pins, and the file is
/// taken at the list's SHA-256 and size.
pub(crate) fn listed_file(
    bases: &[String],
    tag: &horizon_release_sign::dist::Tag,
    name: &str,
) -> Result<Pinned, String> {
    let sums = horizon_release_sign::SUMS;
    crate::dist::small_from(bases, &tag.tag, sums, crate::dist::MAX_SUMS, |b| {
        tag.check_sums(b)
    })?
    .ok_or_else(|| format!("{} has no {sums} on Horizon's download hosts.", tag.tag))?;
    pinned_file(bases, tag, name)
}

fn pinned_file(
    bases: &[String],
    tag: &horizon_release_sign::dist::Tag,
    name: &str,
) -> Result<Pinned, String> {
    let file = tag
        .file(name)
        .ok_or_else(|| crate::refusals::no_build(Some(&tag.tag)))?;
    Ok(Pinned {
        bases: bases.to_vec(),
        tag: tag.tag.clone(),
        name: file.name.clone(),
        sha256: file.sha256.clone(),
        size: Some(file.size),
    })
}

/// Downloads one build the operation's list offers (or a snapshot named by its tag, signed for
/// it by the current release keys), checks it and unpacks it; `progress` gets the fraction done.
pub fn install(release: &Release, progress: impl Fn(f32)) -> Result<(), String> {
    crate::launcher_log::info("Install: resolving the game build");
    let result = crate::held_update::before_install(&release.tag)
        .and_then(|()| install_release(release, progress));
    crate::launcher_log::outcome("Install game build", result.is_ok());
    result
}

fn install_release(release: &Release, progress: impl Fn(f32)) -> Result<(), String> {
    let (pinned, architecture) = install_pin(release, &crate::dist::snapshot()?)?;
    install_as(&release.tag, &pinned, architecture, progress)
}

fn install_pin(
    release: &Release,
    snapshot: &crate::dist::Snapshot,
) -> Result<(Pinned, Option<GameArchitecture>), String> {
    let releases = snapshot.releases()?;
    let tag = release.tag.as_str();
    let settings = Settings::load();
    let assets = game_assets_for(
        std::env::consts::OS,
        native_windows_architecture(),
        std::env::consts::ARCH,
        settings.game_architecture,
    );
    let (asset, fallback) = assets.map_or((ASSET, GAME_FALLBACK), |(asset, fallback)| {
        (Some(asset), fallback)
    });
    let no_build = || {
        crate::i18n::trf(
            "{tag} has no build for the selected game architecture.",
            &[("tag", tag)],
        )
        .to_string()
    };
    let listed = release.nightly.as_deref().unwrap_or(tag);
    let pinned = match releases.tag(listed) {
        Some(entry) => {
            let name = listed_asset(entry, asset, fallback).ok_or_else(no_build)?;
            listed_file(&releases.bases, entry, name)?
        }
        None if release_selection::is_snapshot(listed) => release_selection::by_name(
            &releases.bases,
            &snapshot.roles.releases,
            listed,
            (asset.ok_or_else(no_build)?, fallback),
        )?,
        None => return Err(format!("{tag} is not a Horizon release.")),
    };
    Ok((pinned, selected_game_architecture(&settings)))
}

/// The archive the listed `entry` installs from on this computer: `asset`, else `fallback` (the
/// x64 build on Windows ARM64), as the list's own pins name them.
fn listed_asset<'a>(
    entry: &horizon_release_sign::dist::Tag,
    asset: Option<&'a str>,
    fallback: Option<&'a str>,
) -> Option<&'a str> {
    [asset, fallback]
        .into_iter()
        .flatten()
        .find(|name| entry.file(name).is_some())
}

mod developer_play;
pub use developer_play::{
    client_as, client_as_with_recheck, client_leaving_unsaved, client_with_refusal,
};

/// Downloads `release`'s archive for this platform, checks it against `sha256` (its signed
/// checksum), and unpacks it as the installed version `tag`.
pub(crate) mod installation;
pub(crate) use installation::{install_as, version_lock, version_lock_in};

/// Keep the approved executable, controller and staged dependencies on one
/// install through the launch handshake, even for a same-tag reinstall.
pub struct AgentBuildGuard {
    _version: installation::VersionLock,
    _publication: horizon_platform::mod_package::runtime_leases::Publication,
}

pub fn hold_agent_build(tag: &str) -> Result<AgentBuildGuard, String> {
    let publication = crate::run_leases::installation().map_err(crate::native_mods::cache_error)?;
    let installed = resolve_version(Some(tag))?;
    let version = installation::try_version_lock_in(&versions_dir(), &installed)
        .ok_or_else(|| crate::native_mods::cache_error(crate::native_cache::Error::Busy))?;
    Ok(AgentBuildGuard {
        _version: version,
        _publication: publication,
    })
}

/// Removes `tag` unless an instance or program uses it, or a native build takes its resources.
/// A build that predates runtime leases takes none, so no lease can ever prove its
/// folder unused: the check [`in_use`] makes here is that proof, and it stands beside the removal
/// it justifies. Both vetoes belong to this path, so every caller inherits them; the dependency
/// one runs inside the removal's exclusive publication lock, so an install that finishes in
/// between cannot lose the base it started from.
pub(crate) fn remove(tag: &str) -> Result<(), String> {
    // Hold the instance store lock through the deletion so a pin cannot land after the check.
    let _store_lock = crate::instances::lock_store(&data_dir())?;
    let installed = installed_checked()?;
    if !installed.iter().any(|t| t == tag) {
        return Err(format!("{tag} is not installed."));
    }
    if let Some(instance) = crate::instances::version_user(&installed, tag)? {
        return Err(crate::i18n::trf(
            "In use by {names}. Pick another version for it first.",
            &[("names", &instance)],
        ));
    }
    if in_use(tag) {
        return Err(format!("{tag} is running. Quit it first."));
    }
    let dir = version_dir(tag);
    let veto = || match crate::native_mods::resource_dependent(tag) {
        Some(build) => Err(crate::native_cache::Error::Dependent(build)),
        None => Ok(()),
    };
    crate::cache_cleanup::delete_unleased_game_unit(&dir, veto)
        .map_err(crate::native_mods::cache_error)?;
    forget_prepared();
    Ok(())
}

// A worker can finish changing files under an installed tag after the window gets
// the install or reuse result. Each window observes these completions on its next drain.
static VERSION_WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Latest completion of a background write to an installed version in this launcher.
pub fn version_writes() -> u64 {
    VERSION_WRITES.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn version_files_changed() {
    VERSION_WRITES.fetch_add(1, std::sync::atomic::Ordering::Release);
}

/// The bytes each installed version takes on disk, and what they take together: a file several
/// versions share by hard link (`copy_resources`) counts in each of them and once in the total.
/// A clone counts in both: filesystems do not say what clones share, so there the total is more
/// than the disk space used.
pub fn disk_use(tags: &[String]) -> (Vec<(String, u64)>, u64) {
    disk_use_of(&versions_dir(), tags)
}

fn disk_use_of(versions: &Path, tags: &[String]) -> (Vec<(String, u64)>, u64) {
    use crate::storage::{sum_new, survey_readable};
    use std::collections::HashSet;
    let mut seen = HashSet::new();
    let mut total = 0u64;
    let each = tags.iter().map(|tag| {
        let files = survey_readable(&versions.join(tag));
        total = total.saturating_add(sum_new(&files, &mut seen));
        (tag.clone(), sum_new(&files, &mut HashSet::new()))
    });
    let each = each.collect();
    (each, total)
}

/// The Minecraft version a Horizon build targets, from its research-lock.json.
pub fn game_version(tag: &str) -> String {
    game_version_at(&version_dir(tag))
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn game_version_at(dir: &Path) -> String {
    read_json(&dir.join("research-lock.json"))
        .and_then(|v| v["minecraft"]["version"].as_str().map(String::from))
        .unwrap_or_else(|| horizon_platform::version::VANILLA_VERSION.into())
}

pub fn resources(tag: &str) -> PathBuf {
    resources_at(&version_dir(&prepared_in(tag)))
}

/// The version whose folder holds `tag`'s prepared files: a native build's base, since the build
/// shares its base's resources (`native_mods::copy_base`); else `tag`. Preparing `tag` prepares
/// this one, or [`is_prepared`] would never see the files.
pub fn prepared_in(tag: &str) -> String {
    crate::native_mods::about(tag).map_or_else(|| tag.to_owned(), |about| about.base)
}

/// The version `prepare --version <tag>` prepares, and the native build it prepares it for when
/// they differ: a native build reads its base's prepared files ([prepared_in]), so preparing the
/// build prepares the base, and the command names both.
pub fn prepare_target(tag: &str) -> (String, Option<String>) {
    let prepared = prepared_in(tag);
    let native = (prepared != tag).then(|| tag.to_owned());
    (prepared, native)
}

fn resources_at(dir: &Path) -> PathBuf {
    dir.join(".local/horizon-client").join(game_version_at(dir))
}

const RESOURCES_MANIFEST: &str = "horizon-resources.json";

/// How long a drawn page believes an answer of [`is_prepared`] without looking at the disk again.
/// What the launcher itself changes (a preparation, an install, a removal) drops it at once
/// ([`forget_prepared`]); this only bounds how late a change made by another process shows.
const PREPARED_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// The answers of [`is_prepared`]: version folder, whether it was prepared, when that was checked.
#[derive(Default)]
struct PreparedCache(Vec<(PathBuf, bool, std::time::Instant)>);

impl PreparedCache {
    fn get(&self, dir: &Path, now: std::time::Instant) -> Option<bool> {
        let (_, prepared, at) = self.0.iter().find(|(d, ..)| d == dir)?;
        (now.saturating_duration_since(*at) < PREPARED_TTL).then_some(*prepared)
    }

    fn put(&mut self, dir: &Path, prepared: bool, now: std::time::Instant) {
        self.0.retain(|(d, ..)| d != dir);
        self.0.push((dir.to_path_buf(), prepared, now));
    }
}

static PREPARED: Mutex<PreparedCache> = Mutex::new(PreparedCache(Vec::new()));

fn lock_prepared(cache: &Mutex<PreparedCache>) -> std::sync::MutexGuard<'_, PreparedCache> {
    cache.lock().unwrap_or_else(|e| e.into_inner())
}

/// The answer kept for `dir`, else `check()` (run without the lock held), kept.
fn cached_prepared(
    cache: &Mutex<PreparedCache>,
    dir: &Path,
    now: std::time::Instant,
    check: impl FnOnce() -> bool,
) -> bool {
    if let Some(known) = lock_prepared(cache).get(dir, now) {
        return known;
    }
    let prepared = check();
    lock_prepared(cache).put(dir, prepared, now);
    prepared
}

/// Whether `tag` is prepared, as a page being drawn asks it (every frame, for each version it
/// shows): an answer stands for [`PREPARED_TTL`], so a frame does no file reads. Anything that
/// must not act on a stale answer (starting the game or a server) calls [`check_prepared`].
pub fn is_prepared(tag: &str) -> bool {
    cached_prepared(
        &PREPARED,
        &version_dir(tag),
        std::time::Instant::now(),
        || {
            complete_reports_for(tag);
            prepared_at(&resources(tag))
        },
    )
}

/// Whether `tag` is prepared, checked on the disk now: `research-lock.json`, the manifest and
/// every prepared table are read. The answer replaces the one [`is_prepared`] keeps.
pub fn check_prepared(tag: &str) -> bool {
    complete_reports_for(tag);
    checked_prepared(
        &PREPARED,
        &version_dir(tag),
        &resources(tag),
        std::time::Instant::now(),
    )
}

fn checked_prepared(
    cache: &Mutex<PreparedCache>,
    dir: &Path,
    resources: &Path,
    now: std::time::Instant,
) -> bool {
    let prepared = prepared_at(resources);
    lock_prepared(cache).put(dir, prepared, now);
    prepared
}

/// Completes the runtime reports before a launch, page or hosted server judges the prepared
/// folder. Older preparations left them in `.local/datagen/out/reports`, and copies made by
/// `reuse_prepared` leave them out until a matching source is found.
pub(crate) fn complete_reports_for(tag: &str) -> bool {
    complete_reports(&versions_dir(), &prepared_in(tag))
}

/// The same report repair for callers that validate an explicit versions directory, such as the
/// managed-server setup tests.
pub(crate) fn complete_reports_in(versions: &Path, tag: &str) -> bool {
    complete_reports(versions, tag)
}

/// Marks `tag`'s prepared resources (its base's, for a native build) as needing a new
/// preparation: the game refused them, though they looked whole here. Without the manifest
/// [`is_prepared`] says no and the preparer redoes every step instead of keeping earlier output.
pub fn unprepare(tag: &str) -> Result<(), String> {
    let manifest = resources(tag).join(RESOURCES_MANIFEST);
    let removed = match fs::remove_file(&manifest) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", manifest.display()))
        }
        _ => Ok(()),
    };
    forget_prepared();
    removed
}

/// Whether a game that ended with `summary` (its crash report's error) stopped because its
/// prepared resources are missing, damaged or from another version: the game names the preparer or
/// fails loading a required vanilla colormap from the prepared files.
pub fn crash_needs_prepare(summary: &str) -> bool {
    summary.contains("horizon-prepare")
        || (summary.contains("assets/minecraft/textures/colormap/")
            && summary.contains(".png: entity not found"))
}

/// Drops what [`is_prepared`] remembers: a preparation, install or removal changed the disk.
pub fn forget_prepared() {
    lock_prepared(&PREPARED).0.clear();
}

/// Whether the prepared folder `resources` is usable: its manifest is a JSON
/// document and no top-level table a killed preparation or an interrupted
/// copy left empty. Such a folder used to count as prepared, so Play started
/// the game on it and the loader crashed on the empty file.
pub(crate) fn prepared_at(resources: &Path) -> bool {
    let Some(manifest) = read_json(&resources.join(RESOURCES_MANIFEST)) else {
        return false;
    };
    // A required texture is a cheap check for incomplete client extraction.
    if manifest.get("resource_files").is_some()
        && !resources
            .join("assets/minecraft/textures/colormap/grass.png")
            .is_file()
    {
        return false;
    }
    if !REQUIRED_RUNTIME_REPORTS
        .iter()
        .all(|name| readable(&resources.join(name)))
    {
        return false;
    }
    // A missing command report is optional unless we removed a damaged report.
    if resources.join(REPORT_DAMAGED).exists() && !readable(&resources.join("commands.json")) {
        return false;
    }
    let Ok(entries) = fs::read_dir(resources) else {
        return false;
    };
    entries.flatten().all(|entry| {
        let path = entry.path();
        entry.file_name() != prepare::PREPARING
            && (path.extension() != Some(std::ffi::OsStr::new("json"))
                || fs::metadata(&path).is_ok_and(|meta| meta.len() > 0))
    })
}

/// Whether a version's resources hold Minecraft's sounds, which `sounds` copies from the player's own
/// install beside the preparation. A version prepared while that copy failed (Mojang's republished 26.3
/// asset index, #1076), or one that reused such a version's resources, plays no sound at all (#1035).
pub fn has_sounds(tag: &str) -> bool {
    sounds_in(&resources(tag))
}

fn sounds_in(resources: &Path) -> bool {
    // What the game's sound registry reads (horizon-client sound_events.rs).
    resources.join("assets/minecraft/sounds.json").is_file()
}

/// What the Play page says of a version's resources.
pub fn resources_summary(prepared: bool, sounds: bool, version: &str) -> String {
    match (prepared, sounds) {
        (false, _) => trf(
            "Not prepared. Horizon needs the files of your own Minecraft {version}.",
            &[("version", version)],
        ),
        (true, true) => trf("Prepared for Minecraft {version}", &[("version", version)]),
        (true, false) => trf(
            "Prepared for Minecraft {version}, without its sounds: the game will be silent. \
             Prepare again to copy them from your Minecraft install.",
            &[("version", version)],
        ),
    }
}

/// Whether the resources `from` prepared are the ones preparing `to` would make: both pin the same
/// Minecraft jars (research-lock.json) and their preparers make the same output. A preparer
/// declares what it makes with `OUTPUT_VERSION` (crates/horizon-prepare/src/lib.rs, whose sources
/// ship in the release folder), bumped by hand when the output changes and checked by CI
/// (tools/prepare_output.py), so a release that changes the preparer's code but not its output
/// keeps the resources. Preparers from before the number are known by their sources
/// (`LEGACY_OUTPUT_VERSIONS`); older ones still are compared file by file (`same_preparer`).
fn resources_compatible(from: &Path, to: &Path, manifest: &serde_json::Value) -> bool {
    let pins = |dir: &Path| {
        read_json(&dir.join("research-lock.json")).map(|lock| {
            ["version", "client_sha1", "server_sha1"].map(|k| lock["minecraft"][k].clone())
        })
    };
    let (Some(a), Some(b)) = (pins(from), pins(to)) else {
        return false;
    };
    if a != b || a.iter().any(|v| !v.is_string()) {
        return false;
    }
    match (output_version_at(from), output_version_at(to)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => same_preparer(from, to, manifest),
        _ => false,
    }
}

/// The `OUTPUT_VERSION` of a version folder's preparer: the constant in its sources, or for a
/// preparer from before it, the number `LEGACY_OUTPUT_VERSIONS` gives its fingerprint. None for
/// an unknown older preparer.
fn output_version_at(dir: &Path) -> Option<u32> {
    output_version_in(dir, &LEGACY_OUTPUT_VERSIONS)
}

fn output_version_in(dir: &Path, legacy: &[(&str, u32)]) -> Option<u32> {
    let crate_dir = dir.join(PREPARER_CRATE);
    let lib = fs::read_to_string(crate_dir.join("src/lib.rs")).ok()?;
    let declared = lib.lines().find_map(|line| {
        line.strip_prefix("pub const OUTPUT_VERSION: u32 = ")?
            .strip_suffix(';')?
            .parse()
            .ok()
    });
    if declared.is_some() {
        return declared;
    }
    let fingerprint = legacy_fingerprint(dir)?;
    legacy
        .iter()
        .find(|(known, _)| *known == fingerprint)
        .map(|&(_, version)| version)
}

/// Preparers from before `OUTPUT_VERSION`, by `legacy_fingerprint`, whose output
/// tools/prepare_output.py measured: what they prepare is version 1's.
const LEGACY_OUTPUT_VERSIONS: [(&str, u32); 2] = [
    // v0.2.52 to v0.2.64
    (
        "54218ade1c058b1f15ea4094bf8c1a7893adb37b1ed5cc803ddae8e950c31704",
        1,
    ),
    // v0.2.49 to v0.2.51
    (
        "da9ffe7558129c38b44abf43289e81946fe9f2512e5e07272eeae0cf0b4f1254",
        1,
    ),
];

/// The vanilla exporters those preparers ran (the `*_exporters_sha256` of their manifests), in
/// mods/horizon/src/test/java/dev/horizonlab/parity.
const LEGACY_EXPORTERS: [&str; 18] = [
    "ParityData.java",
    "VanillaBlockBehaviourExporter.java",
    "VanillaBlockLandingOracle.java",
    "VanillaBlockStateBindingOracle.java",
    "VanillaCollisionOracle.java",
    "VanillaCommandParseOracle.java",
    "VanillaCreativeTabsExporter.java",
    "VanillaCuboidModelOracle.java",
    "VanillaDamageSourceOracle.java",
    "VanillaEntityAttributeOracle.java",
    "VanillaEntityModelExporter.java",
    "VanillaEntityTypesExporter.java",
    "VanillaFaceVisibilityOracle.java",
    "VanillaGameplayFactsExporter.java",
    "VanillaHeightmapOracle.java",
    "VanillaMobDataExporter.java",
    "VanillaMovementRegistryOracle.java",
    "VanillaPlayerHealthOracle.java",
];

/// A version folder's preparer as the launchers before `OUTPUT_VERSION` compared it: the digest
/// of its sources (`prepare::sources_sha256`) and of the exporters it ran, line endings
/// as checked out ignored.
fn legacy_fingerprint(dir: &Path) -> Option<String> {
    use sha2::Digest;
    let sources = prepare::sources_sha256(&dir.join(PREPARER_CRATE))?;
    let mut hash = sha2::Sha256::new();
    hash.update(sources.as_bytes());
    for name in LEGACY_EXPORTERS {
        let path = format!("mods/horizon/src/test/java/dev/horizonlab/parity/{name}");
        let data: Vec<u8> = fs::read(dir.join(&path))
            .ok()?
            .into_iter()
            .filter(|b| *b != b'\r')
            .collect();
        hash.update(format!("{path}\0{}\0", data.len()));
        hash.update(&data);
    }
    Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// How launchers before `OUTPUT_VERSION` compared two preparers, for versions older than the
/// ones `LEGACY_OUTPUT_VERSIONS` knows. The manifest records the hashes of the vanilla exporters
/// the resources were made with (mods/horizon/src/test/java/.../parity), and the preparer writes
/// every file and the manifest's `schema`, so both need the same preparer and the same exporter
/// sources. The preparer is crates/horizon-prepare and tools/prepare_native_client.py (the
/// Python preparer of older versions, a wrapper of the binary since); a file only one of the two
/// versions has is a different preparer. The helpers the Python preparer imported (lab.py and
/// the test_*_parity.py modules) change between releases in how they find and check the
/// player's files, which the output does not depend on; they are not compared.
fn same_preparer(from: &Path, to: &Path, manifest: &serde_json::Value) -> bool {
    let Some(fields) = manifest.as_object() else {
        return false;
    };
    let mut preparer = vec![PathBuf::from("tools/prepare_native_client.py")];
    for dir in [from, to] {
        preparer.extend(files_under(dir, Path::new(PREPARER_CRATE)));
    }
    let same_or_absent = |path: &Path| match (fs::read(from.join(path)), fs::read(to.join(path))) {
        (Ok(a), Ok(b)) => a == b,
        (Err(a), Err(b)) => {
            a.kind() == std::io::ErrorKind::NotFound && b.kind() == std::io::ErrorKind::NotFound
        }
        _ => false,
    };
    if !preparer.iter().all(|p| same_or_absent(p)) {
        return false;
    }
    let mut sources = vec![
        "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java".to_string(),
    ];
    for (_, value) in fields
        .iter()
        .filter(|(key, _)| key.ends_with("_exporters_sha256"))
    {
        let Some(files) = value.as_object() else {
            return false;
        };
        sources.extend(files.keys().cloned());
    }
    let same = |source: &str| {
        let path = Path::new(source);
        path.is_relative()
            && path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            && matches!((fs::read(from.join(path)), fs::read(to.join(path))), (Ok(a), Ok(b)) if a == b)
    };
    sources.iter().all(|s| same(s))
}

/// Where a version folder keeps the preparer's sources (the release package copies them).
const PREPARER_CRATE: &str = "crates/horizon-prepare";

/// The files under `dir/relative`, as paths relative to `dir`.
fn files_under(dir: &Path, relative: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir.join(relative)) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = relative.join(entry.file_name());
        match entry.file_type() {
            Ok(t) if t.is_dir() => files.extend(files_under(dir, &path)),
            Ok(_) => files.push(path),
            Err(_) => {}
        }
    }
    files
}

pub(crate) fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    copy_dir_except(from, to, None)
}

/// Copy a tree, optionally leaving one preparation-only subtree in the installed version.
pub(crate) fn copy_dir_except(from: &Path, to: &Path, skip: Option<&Path>) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        if Some(path.as_path()) == skip {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_except(&path, &target, skip)?;
        } else {
            prepare::clone_or_copy(&path, &target)?;
        }
    }
    Ok(())
}

/// The folders of prepared resources that hold only members of the pinned client jar and
/// SHA-1-pinned asset objects. Preparers replace these files and never write anything else there,
/// so versions that pin the same jars can share them.
const SHARED_RESOURCES: [&str; 2] = ["assets", "data"];

/// Whether the preparer in version folder `dir` replaces the files of `SHARED_RESOURCES`. One
/// from before `REPLACES_SHARED_FILES` writes into them, which would change every version that
/// has the file.
fn replaces_shared_files(dir: &Path) -> bool {
    preparer_says(dir, "pub const REPLACES_SHARED_FILES: bool = true;")
}

/// Whether the game in version folder `dir` can use another version's data file
/// (`prepared_files::adopt`). One that can't would have to write its own at its first start.
fn adopts_data_file(dir: &Path) -> bool {
    preparer_says(dir, "pub const ADOPTS_DATA_FILE: bool = true;")
}

fn preparer_says(dir: &Path, declaration: &str) -> bool {
    fs::read_to_string(dir.join(PREPARER_CRATE).join("src/lib.rs"))
        .is_ok_and(|lib| lib.lines().any(|line| line == declaration))
}

/// Puts the prepared resources at `from` into the new folder `to`, leaving out `skip`. With
/// `link`, `SHARED_RESOURCES` are cloned or hard-linked where the filesystem can. The rest is
/// copied: preparing again rewrites those files in place, which would change both versions.
fn copy_resources(from: &Path, to: &Path, skip: &Path, link: bool) -> std::io::Result<()> {
    fn share(from: &Path, to: &Path) -> std::io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let (path, target) = (entry.path(), to.join(entry.file_name()));
            let kind = entry.file_type()?;
            if kind.is_dir() {
                share(&path, &target)?;
            } else if kind.is_file() {
                prepare::clone_link_or_copy(&path, &target)?;
            } else {
                prepare::clone_or_copy(&path, &target)?;
            }
        }
        Ok(())
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        if path == skip {
            continue;
        }
        if !entry.file_type()?.is_dir() {
            prepare::clone_or_copy(&path, &target)?;
        } else if link
            && SHARED_RESOURCES
                .iter()
                .any(|name| entry.file_name() == *name)
        {
            share(&path, &target)?;
        } else {
            copy_dir(&path, &target)?;
        }
    }
    Ok(())
}

/// After an install: when `tag` is not prepared but another installed version made the same
/// resources, takes them over (`copy_resources`). The player then needs neither their Minecraft
/// folder nor a new preparation to play a release that only changed Horizon. Returns the version
/// they came from.
fn reuse_prepared(versions: &Path, tag: &str) -> Option<String> {
    let target = versions.join(tag);
    let to = resources_at(&target);
    let version = game_version_at(&target);
    // The staging folders killed copies left beside it, from earlier starts: removed, so they
    // neither pile up nor make the next copy start beside one. A copy still running is left be.
    let copying = sweep_copy_partials(to.parent().unwrap_or(&to), &version, process_alive);
    // A native build reads its base's prepared files (`resources`): its own folder is never
    // opened, so copying into it would only repeat every start until one copy finishes.
    if crate::native_mods::is_native(tag) || copying {
        return None;
    }
    // A repair can leave a nonempty target without a manifest. We cannot
    // publish over it, so don't stage a full copy for each possible donor.
    match fs::read_dir(&to) {
        Ok(mut entries) => {
            entries.next().is_none().then_some(())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    for other in installed_in(versions).into_iter().filter(|t| t != tag) {
        let source = versions.join(&other);
        if game_version_at(&source) != version {
            continue;
        }
        let from = resources_at(&source);
        // Don't create lock files in an empty folder: it may be the next
        // target in this sweep. Read the actual manifest under lock below.
        if !from.join(RESOURCES_MANIFEST).is_file() {
            continue;
        }
        // Copied while no install swaps `other`'s folder (`version_lock`); skipped while one does.
        let Some(_copying) = installation::try_version_lock_in(versions, &other) else {
            continue;
        };
        // A donor must stay complete from validation through publication.
        let Some(_preparing) = try_preparation_locks(&source, &from) else {
            continue;
        };
        let Some(manifest) = read_json(&from.join(RESOURCES_MANIFEST)) else {
            continue;
        };
        if !resources_compatible(&source, &target, &manifest) {
            continue;
        }
        // Never spreads a damaged report.
        if !prepared_at(&from) || has_cut_off_report(&from) {
            continue;
        }
        // Copied beside it and renamed when complete: an interrupted copy is never "prepared".
        // The name is this call's own, as the window's start and an install can both copy.
        static COPIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let partial = to.with_file_name(format!(".{version}.partial-{}-{n}", std::process::id()));
        let lock = partial.with_file_name(format!(
            "{}.lock",
            partial.file_name().unwrap_or_default().to_string_lossy()
        ));
        if let Some(parent) = to.parent() {
            if fs::create_dir_all(parent).is_err() {
                return None;
            }
        }
        // Held for the copy's lifetime, so a sweep tells this copy from a killed one by its
        // lock, not by its pid (which another process may reuse). Skip the copy if the lock
        // cannot be taken rather than proceeding unlocked.
        let Ok(held) = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock)
        else {
            return None;
        };
        if held.try_lock().is_err() {
            return None;
        }
        // Removed however this copy ends, a panic included: a failed copy never stays behind.
        struct RemoveOnDrop {
            partial: PathBuf,
            lock: PathBuf,
            held: Option<fs::File>,
        }
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.partial);
                #[cfg(unix)]
                {
                    let _ = fs::remove_file(&self.lock);
                    self.held.take();
                }
                #[cfg(not(unix))]
                {
                    // Closed first: Windows refuses to remove a file still open.
                    self.held.take();
                    let _ = fs::remove_file(&self.lock);
                }
            }
        }
        let _staged = RemoveOnDrop {
            partial: partial.clone(),
            lock,
            held: Some(held),
        };
        let _ = fs::remove_dir_all(&partial);
        // Without the data file: it names its own root, so the copy has to adopt it (below).
        let data_file = from.join(prepared_files::FILE_NAME);
        // Either version may prepare again later, with its own preparer.
        let link = replaces_shared_files(&source) && replaces_shared_files(&target);
        let copied = copy_resources(&from, &partial, &data_file, link).and_then(|_| {
            if to.join(RESOURCES_MANIFEST).exists() {
                return Ok(false); // Prepared meanwhile, by another copy or the player.
            }
            // Check the staged reports before publishing them too.
            if has_cut_off_report(&partial) {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            // Before the rename: Play may add to the new version's files as soon as they are
            // there (`complete_assets_in`). Without one, `write_data_file` writes it.
            if link && adopts_data_file(&target) {
                let place = prepare::clone_link_or_copy;
                if let Err(e) = prepared_files::adopt(&partial, &to, &from, readers(), place) {
                    eprintln!("{tag}: the data file of {other} was not shared: {e}");
                }
            }
            // A repair may have removed its manifest. Never delete its lock,
            // marker or output. A nonempty directory also blocks the rename.
            let _ = fs::remove_dir(&to);
            fs::rename(&partial, &to).map(|_| true)
        });
        match copied {
            Ok(true) => return Some(other),
            Ok(false) => return None,
            Err(_) => {}
        }
    }
    None
}

/// Removes the staging folders a killed copy of `version`'s resources left beside it
/// (`.<version>.partial-<pid>-<n>` and any orphaned `.lock` files), whose copy is gone. Returns
/// whether a copy of a running process is there, which this start leaves alone.
fn sweep_copy_partials(parent: &Path, version: &str, alive: impl Fn(u32) -> bool) -> bool {
    let prefix = format!(".{version}.partial-");
    let mut partials = std::collections::BTreeSet::new();
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) {
            continue;
        }
        let stem = name.strip_suffix(".lock").unwrap_or(&name);
        partials.insert(stem.to_owned());
    }
    let mut running = false;
    for name in partials {
        let rest = &name[prefix.len()..];
        let partial = parent.join(&name);
        let lock = parent.join(format!("{name}.lock"));
        // A copy holds its lock file while it runs; a killed copy's is free. One from an older
        // launcher has none, and its pid is all there is to go on.
        match fs::File::open(&lock) {
            Ok(file) => {
                if file.try_lock().is_err() {
                    running = true;
                    continue;
                }
                // Keep the lock held while removing the staging folder so a new copy with a
                // recycled pid and counter cannot recreate it in the gap.
                let _ = fs::remove_dir_all(&partial);
                #[cfg(unix)]
                {
                    let _ = fs::remove_file(&lock);
                    drop(file);
                }
                #[cfg(not(unix))]
                {
                    // Closed first: Windows refuses to remove a file still open.
                    drop(file);
                    let _ = fs::remove_file(&lock);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let copying = rest
                    .split('-')
                    .next()
                    .and_then(|pid| pid.parse::<u32>().ok())
                    .is_some_and(&alive);
                if copying {
                    running = true;
                } else {
                    let _ = fs::remove_dir_all(&partial);
                }
            }
            Err(_) => {
                running = true;
            }
        }
    }
    running
}

/// What an install does once its folder is in place (an imported build's too, `build_import`):
/// another installed version's resources if it has none, whatever its resources lack, then its
/// data file and the game's startup caches.
pub(crate) fn reuse_prepared_for(tag: &str) {
    let about = crate::native_mods::about(tag);
    let tag = about.as_ref().map_or(tag, |about| about.base.as_str());
    reuse_files(tag);
    spawn_cache_preparation(tag);
}

// No background reader until the picker has decided to keep the folder.
fn reuse_files(tag: &str) {
    if reuse_prepared(&versions_dir(), tag).is_some() {
        version_files_changed();
    }
    complete_reports_for(tag);
    complete_assets(tag);
    forget_prepared();
}

/// On a thread of its own: the version's data file, then the game's startup caches, so a
/// version supplied with resources pays neither on its first start.
fn spawn_cache_preparation(tag: &str) {
    let resources = resources(tag);
    let version = tag.to_owned();
    let spawned = std::thread::Builder::new()
        .name("Prepared data file".into())
        .spawn(move || {
            if let Err(e) = write_data_file(&resources) {
                eprintln!("{}: not written: {e}", resources.display());
            }
            if let Err(e) = prepare_game_caches(&version) {
                eprintln!("{version}: the startup caches were not written: {e}");
            }
        });
    if let Err(e) = spawned {
        eprintln!("{tag}: the data file was not written: {e}");
    }
}

/// Writes a prepared version's `horizon-data.bin` so its first start already reads one file, not
/// thousands: over a minute under Windows Defender (#1961), and a player who updates would pay it
/// after every update. After `complete_assets`, as the file answers "missing" for what it lacks.
/// The game still writes it when this didn't finish. Only looks for the file, as
/// `prepared_files::open` keeps it open for the whole run, which would stop a removal on Windows.
fn write_data_file(resources: &Path) -> std::io::Result<()> {
    if !prepared_at(resources) || resources.join(prepared_files::FILE_NAME).exists() {
        return Ok(());
    }
    let written = prepared_files::write_with_readers(resources, readers());
    // Even on failure a scan could have counted the now-removed temporary file.
    version_files_changed();
    written
}

/// How many threads read a version's prepared files, for its data file.
fn readers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
}

/// Runs the game once without a window (`--warm-cache`) so the snapshots it keeps in the game
/// folder's `.horizon-cache` exist before the first start, as they do before every later one. The
/// game reads a snapshot that is still valid for its build and sources and writes only the others,
/// so an install that changed nothing they depend on costs a load and no more.
fn prepare_game_caches(tag: &str) -> std::io::Result<()> {
    if !prepared_at(&resources(tag)) {
        return Ok(());
    }
    let status = client_command(tag)
        .arg("--warm-cache")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| std::io::Error::other(format!("the game ended with {status}")))
}

/// `reuse_prepared` for every installed version that is not prepared, oldest first, so a
/// version prepared this way can serve the next. Launchers before 0.1.4 installed new versions
/// without it; this catches those up. Returns each (version, where its resources came from).
/// Prepared versions also get the run-time reports (`complete_reports`) and the built-in packs,
/// panorama and sounds (`complete_assets`) they lack.
pub fn reuse_prepared_everywhere() -> Vec<(String, String)> {
    let versions = versions_dir();
    let reused = reuse_prepared_in(&versions);
    forget_prepared();
    for tag in installed_in(&versions) {
        // Here, on the start-up thread, and not in `complete_assets`, which Play also runs: a
        // download of thousands of files is not for the moment the game is waited for.
        refill_own_store(&tag);
        complete_assets(&tag);
    }
    // A version this catch-up just supplied with resources gets the same background
    // data-file and cache preparation as after an install, once its assets are complete.
    for (tag, _) in &reused {
        spawn_cache_preparation(tag);
    }
    reused
}

fn reuse_prepared_in(versions: &Path) -> Vec<(String, String)> {
    let mut tags = installed_in(versions);
    tags.reverse();
    let complete = || {
        for tag in &tags {
            complete_reports(versions, tag);
        }
    };
    // First, so a version repaired here can serve one without resources; then the new copies.
    complete();
    let reused = tags
        .iter()
        .filter_map(|tag| reuse_prepared(versions, tag).map(|from| (tag.clone(), from)))
        .collect();
    complete();
    reused
}

/// The data generator reports the game reads at run time: the built-in registries' network ids
/// (without them no server can be joined or hosted) and the command tree.
const RUNTIME_REPORTS: [&str; 2] = ["registries.json", "commands.json"];
/// Only the registry report is required for game startup. The command report is optional and is
/// repaired when a matching source is available.
const REQUIRED_RUNTIME_REPORTS: [&str; 1] = ["registries.json"];

/// Left in resources a damaged report was removed from (`prepared_at`).
const REPORT_DAMAGED: &str = "horizon-report-damaged";

/// Whether the report at `path` is whole by its ends: it starts with `{` and ends with `}`. Reads
/// only those, as every start asks this of every version. A power cut leaves a file of zero bytes
/// or a cut-off one. Err when it could not be read, which says nothing about the file.
fn look(path: &Path) -> std::io::Result<bool> {
    use std::io::{Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let length = file.metadata()?.len();
    let mut end = Vec::new();
    (&file).take(64).read_to_end(&mut end)?;
    let starts = end.trim_ascii_start().starts_with(b"{");
    file.seek(SeekFrom::Start(length.saturating_sub(64)))?;
    end.clear();
    file.read_to_end(&mut end)?;
    Ok(starts && end.trim_ascii_end().ends_with(b"}"))
}

fn readable(path: &Path) -> bool {
    matches!(look(path), Ok(true))
}

/// Whether the report at `path` was read and is wrong.
fn damaged(path: &Path) -> bool {
    matches!(look(path), Ok(false))
}

/// Whether the report at `path` is whole JSON: asked before it is copied, as a cut-off file can
/// still end in `}`.
fn parses(path: &Path) -> bool {
    read_json(path).is_some()
}

/// Whether a report in `resources` is there but not whole JSON. A missing one is
/// `complete_reports`' to add.
fn has_cut_off_report(resources: &Path) -> bool {
    RUNTIME_REPORTS
        .iter()
        .map(|name| resources.join(name))
        .any(|report| report.exists() && !parses(&report))
}

/// The preparer's own locks on the version at `target` and its resources, without waiting. None
/// while a preparation, which writes the reports in place, holds one.
fn try_preparation_locks(target: &Path, resources: &Path) -> Option<Vec<fs::File>> {
    [target.join(".local"), resources.to_owned()]
        .iter()
        .map(|dir| {
            let file = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(dir.join(prepare::LOCK))
                .ok()?;
            file.try_lock().ok()?;
            Some(file)
        })
        .collect()
}

/// Puts the data generator reports the game reads at run time (`RUNTIME_REPORTS`) into a prepared version's
/// resources when they are missing or damaged. Preparers before they shipped there left them only in the
/// scratch output of the version that ran the data generator (`.local/datagen/out/reports`),
/// and resources copied from another version (`reuse_prepared`) came without them. They depend
/// only on the server jar, so the version's own scratch output or any installed version pinning
/// the same jar serves, and no new preparation is needed. A damaged report none of them can
/// replace is removed (`remove_damaged_report`). Nothing is changed while a preparation runs, or
/// for a report that cannot be read. Returns whether none is left to repair.
fn complete_reports(versions: &Path, tag: &str) -> bool {
    let target = versions.join(tag);
    let to = resources_at(&target);
    if !to.join(RESOURCES_MANIFEST).exists() {
        return false;
    }
    let wanting = || -> Vec<&str> {
        let wants = |name: &&str| match look(&to.join(name)) {
            Ok(whole) => !whole,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        RUNTIME_REPORTS.into_iter().filter(wants).collect()
    };
    if wanting().is_empty() {
        return true;
    }
    let Some(_locks) = try_preparation_locks(&target, &to) else {
        return false;
    };
    let server = |dir: &Path| {
        read_json(&dir.join("research-lock.json")).and_then(|lock| {
            let pins = ["version", "server_sha1"].map(|k| lock["minecraft"][k].clone());
            pins.iter().all(|v| v.is_string()).then_some(pins)
        })
    };
    let Some(pins) = server(&target) else {
        return false;
    };
    let reports = |dir: &Path| dir.join(".local/datagen/out/reports");
    let mut sources = vec![reports(&target)];
    for other in installed_in(versions).into_iter().filter(|t| t != tag) {
        let dir = versions.join(&other);
        if server(&dir).as_ref() == Some(&pins) {
            sources.push(resources_at(&dir));
            sources.push(reports(&dir));
        }
    }
    let mut complete = true;
    let mut changed = false;
    // Looked at again, now that no preparation can be writing them.
    for name in wanting() {
        let Some(from) = sources.iter().map(|s| s.join(name)).find(|p| parses(p)) else {
            complete = false;
            if damaged(&to.join(name)) {
                changed |= remove_damaged_report(&to, &reports(&target), name);
            }
            continue;
        };
        // Copied beside it and renamed: an interrupted copy never looks complete.
        let partial = to.join(format!(".{name}.partial-{}", std::process::id()));
        let copied = fs::copy(&from, &partial).and_then(|_| {
            // The copy too: a preparation may have been writing the source meanwhile.
            if !parses(&partial) {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            fs::rename(&partial, to.join(name))
        });
        if copied.is_ok() {
            changed = true;
        } else {
            let _ = fs::remove_file(&partial);
            if damaged(&to.join(name)) {
                let _ = fs::write(to.join(REPORT_DAMAGED), "");
            }
            complete = false;
        }
    }
    if changed {
        version_files_changed();
    }
    complete
}

/// Removes the damaged report `name`, so the preparer writes it again: preparers before #26499
/// keep any file that is there.
fn remove_damaged_report(resources: &Path, scratch: &Path, name: &str) -> bool {
    // The marker first: without it the version would still count as prepared.
    if fs::write(resources.join(REPORT_DAMAGED), "").is_err() {
        return false;
    }
    let mut changed = fs::remove_file(resources.join(name)).is_ok();
    if damaged(&scratch.join(name)) {
        changed |= fs::remove_file(scratch.join(name)).is_ok();
    }
    // Vanilla's generator skips what its cache says this Minecraft version already wrote.
    if let Some(out) = scratch.parent() {
        changed |= fs::remove_dir_all(out.join(".cache")).is_ok();
    }
    changed
}

/// What a prepared version may lack that the launcher adds without preparing again, each copied
/// from the player's own Minecraft asset store as `horizon-prepare <kind>` does: what the
/// player misses without it, its kind (`prepare::missing_extras`, the same check as
/// `horizon-prepare --check`), and the copy.
type Completion = (
    &'static str,
    &'static str,
    fn(&Path, Option<&Path>, prepare::Log) -> Result<PathBuf, String>,
);

const COMPLETIONS: [Completion; 5] = [
    // Preparers before #1538 left the built-in packs out.
    ("Programmer Art and High Contrast", "packs", prepare::packs),
    // A preparation that could not read the asset store keeps the client jar's 1x1 grey
    // placeholders, its English alone, and no sounds (#1867: Prism Launcher installs prepared
    // since 0.2.48).
    ("The title panorama", "panorama", prepare::panorama),
    ("The Unifont glyphs", "fonts", prepare::fonts),
    ("The languages", "languages", prepare::languages),
    ("The sounds", "sounds", prepare::sounds),
];

/// Adds what a prepared version lacks of `COMPLETIONS`: a new version reuses the resources of the
/// one before (`reuse_prepared`), which may come from a preparer that left them out. Without them
/// in any Minecraft folder, one line each in the log, once per launcher run, and the version plays
/// as before. Nothing is prepared again.
pub fn complete_assets(tag: &str) {
    complete_assets_in(&versions_dir(), tag, minecraft_folders, &|line| {
        eprintln!("{line}")
    });
}

fn should_refill_own_store(own: &Path, resources: &Path) -> bool {
    own.join("assets/indexes").is_dir() && !prepare::missing_extras(resources).is_empty()
}

/// Horizon's own download (an owner's) may have stopped before the extras (such as fonts, sounds,
/// or languages), and the copies of `complete_assets` read them from its store: asked again, once per
/// run, through the same owner gate as any download from Mojang (`download_for_owner`), which keeps
/// the files already whole. Called where a download is expected (`reuse_prepared_everywhere`), never
/// on Play.
fn refill_own_store(tag: &str) {
    static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let own = data_dir().join("minecraft");
    let resources = resources_at(&versions_dir().join(tag));
    if !should_refill_own_store(&own, &resources)
        || ASKED.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    let Some(pins) = read_json(&version_dir(tag).join("research-lock.json"))
        .and_then(|l| sources::Pins::read(&l))
    else {
        return;
    };
    let cancel = AtomicBool::new(false);
    let fetch = |url: &str| crate::downloads::install_metadata_with(url, &cancel);
    if let Err(e) =
        download_for_owner(&pins, &own, &fetch, &cancel, &|line| eprintln!("{line}")).into_result()
    {
        eprintln!("{tag}: the missing assets were not downloaded: {e}");
    }
}

/// `folders`: where to look, asked only when the version lacks something.
fn complete_assets_in(
    versions: &Path,
    tag: &str,
    folders: impl Fn() -> Vec<PathBuf>,
    log: &dyn Fn(String),
) {
    // The versions tried this run. Held while copying: the start, an install and Play can
    // complete the same version at once, and the copies' temporary names are per process.
    static TRIED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let root = versions.join(tag);
    let resources = resources_at(&root);
    let lacking = || -> Vec<&Completion> {
        if !resources.join(RESOURCES_MANIFEST).exists() {
            return Vec::new();
        }
        let missing = prepare::missing_extras(&resources);
        COMPLETIONS
            .iter()
            .filter(|(_, kind, _)| missing.iter().any(|(m, _)| m == kind))
            .collect()
    };
    if lacking().is_empty() {
        return;
    }
    let mut tried = TRIED.lock().unwrap_or_else(|e| e.into_inner());
    let to_add = lacking();
    if tried.contains(&root) || to_add.is_empty() {
        return;
    }
    tried.push(root.clone());
    let folders = folders();
    let lacked = to_add.len();
    for (what, _, copy) in to_add {
        let mut first_error = None;
        let added = folders.iter().any(|folder| {
            let copied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                copy(&root, Some(folder), &|line| log(line.to_string()))
            }))
            .unwrap_or_else(|_| Err("the copy stopped unexpectedly".into()));
            copied.map_err(|e| first_error.get_or_insert(e)).is_ok()
        });
        if !added {
            log(format!(
                "{tag}: {what} not added: {}",
                first_error.unwrap_or_else(|| "no Minecraft folder found".into())
            ));
        }
    }
    // The data file answers "missing" for what it lacks, so one from before these copies would
    // hide them. Only when something was added: a version that stays lacking keeps its file.
    if lacking().len() < lacked {
        let data_file = resources.join(prepared_files::FILE_NAME);
        if let Err(e) = fs::remove_file(&data_file) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log(format!("{}: not removed: {e}", data_file.display()));
            }
        }
        version_files_changed();
    }
}

/// The Minecraft folders whose asset store can hold what a prepared version lacks: Horizon's own
/// download first, then the one chosen in the launcher, the official launcher's (or
/// HORIZON_MINECRAFT_DIR), the folder other launchers' files are linked into, then every
/// launcher's default folder.
fn minecraft_folders() -> Vec<PathBuf> {
    let mut folders = vec![data_dir().join("minecraft")];
    folders.extend(Settings::load().minecraft_dir);
    folders.extend([
        prepare::artifacts::minecraft_dir(None),
        data_dir().join(sources::LINKED),
    ]);
    folders.extend(
        sources::Folders::current()
            .map(|f| sources::known_folders(sources::Os::current(), &f))
            .unwrap_or_default()
            .into_iter()
            .map(|(_, dir)| dir),
    );
    let mut found: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if folder.is_dir() && !found.contains(&folder) {
            found.push(folder);
        }
    }
    found
}

/// The official launcher's game directory, else the first other launcher's found
/// (sources.rs); preparing looks in all of them anyway.
pub fn default_minecraft_dir() -> Option<PathBuf> {
    let folders = sources::Folders::current()?;
    sources::known_folders(sources::Os::current(), &folders)
        .into_iter()
        .map(|(_, dir)| dir)
        .find(|dir| dir.is_dir())
}

fn python(stop: &prepare_job::Stop<'_>) -> Option<&'static str> {
    let candidates: &[&'static str] = if cfg!(windows) {
        &["py", "python"]
    } else {
        &["python3", "python"]
    };
    candidates.iter().copied().find(|p| {
        let mut cmd = crate::process::command(p);
        cmd.arg("--version");
        prepare_job::execute(cmd, Some(&mut |_, _| {}), stop).is_ok()
    })
}

/// The version's horizon-prepare binary, when it ships one.
fn preparer_binary(dir: &Path) -> Option<PathBuf> {
    let binary = dir.join(if cfg!(windows) {
        "horizon-prepare.exe"
    } else {
        "horizon-prepare"
    });
    binary.is_file().then_some(binary)
}

/// Downloads the pinned version from Mojang into `dir` when an account in the launcher owns
/// Minecraft (asked again now), else says what signing in would do, as the last line of the
/// not-found error.
fn download_for_owner(
    pins: &sources::Pins,
    dir: &Path,
    fetch: sources::Fetch,
    cancel: &AtomicBool,
    log: &dyn Fn(String),
) -> OwnerDownload {
    let mut accounts = account::Accounts::load();
    // Horizon-free: no account is needed for Minecraft's own files, so a player without a
    // Microsoft account downloads them under the offline player's name.
    let pass = if OFFLINE_PLAY {
        Ok(account::Launch {
            owner: Some(account::offline_download_owner()),
            ..Default::default()
        })
    } else {
        // Any account that owns the game may download it, not only the one that plays; a kept
        // trusted answer lets Play start but does not authorize a download, so ask afresh.
        // Never `launch_for_game`: the option that lets offline names play without an owner
        // must not download the game for them.
        account::launch_fresh(
            &account::Endpoints::live(),
            account::client_id().as_deref(),
            account::store(),
            &mut accounts,
        )
    };
    if let Err(e) = accounts.save_renewed() {
        log(format!("Horizon: the accounts are not saved: {e}"));
    }
    let verified = matches!(pass, Ok(account::Launch { owner: Some(_), .. }));
    let signed_in = !accounts.accounts.is_empty();
    match download_for(pins, dir, pass, signed_in, fetch, cancel, log) {
        Ok(()) => OwnerDownload::Ok,
        Err(e) if verified => OwnerDownload::Failed(e),
        Err(e) => OwnerDownload::Unavailable(e),
    }
}

/// Downloads Minecraft `id` (any version on Mojang's list, its version file's sha1 from it) into
/// Horizon's own game folder, in the official launcher's layout, for an account that owns the
/// game (asked again now). Returns that folder.
pub fn download_version_for_owner(
    id: &str,
    manifest_sha1: &str,
    log: &dyn Fn(String),
) -> Result<PathBuf, String> {
    let dir = data_dir().join("minecraft");
    let fetch = crate::downloads::install_metadata;
    let pins = sources::Pins::for_version(id, manifest_sha1);
    download_for_owner(&pins, &dir, &fetch, &mojang::CANCEL, log)
        .into_result()
        .map_err(|e| e.trim_start_matches("\n  • ").to_string())?;
    Ok(dir)
}

/// The command that starts a Java instance's Minecraft: its version downloaded from Mojang the
/// first time (then it starts offline too), the Java it needs (the instance's own, else one found
/// here, else Mojang's, downloaded), and the game in the instance's folder. Horizon-free: without
/// a Microsoft account that owns the game, the instance starts offline under the launcher's
/// offline name (or the game's own), with Minecraft's offline UUID and no token; a signed-in
/// owner's account still plays online. The caller wraps it (`launch::wrap`) and never logs it: it
/// holds the token. `server` (`host[:port]`) is joined once it has.
pub fn java_game(
    instance: &crate::instances::Instance,
    server: Option<&str>,
    log: &dyn Fn(String),
) -> Result<Command, String> {
    let game = instance.java.as_ref().ok_or_else(|| {
        format!(
            "{} plays Horizon, not Minecraft: Java Edition",
            instance.name
        )
    })?;
    // Horizon-free: an offline name chosen in the launcher plays the Java instance too; a
    // Microsoft account plays it when it owns the game, and otherwise the instance starts
    // offline rather than refusing to start.
    let chosen = account::Accounts::load().offline_selected;
    let player = match chosen {
        Some(_) if OFFLINE_PLAY => account::offline_java_player(),
        _ => match account::java_player() {
            Ok(player) => player,
            Err(e) if OFFLINE_PLAY => {
                log(format!(
                    "Horizon-free: playing Minecraft: Java Edition offline: {e}"
                ));
                account::offline_java_player()
            }
            Err(e) => return Err(e),
        },
    };
    if player.offline {
        log(format!(
            "Minecraft: Java Edition plays as {} without a Microsoft account",
            player.name
        ));
    }
    let minecraft = data_dir().join("minecraft");
    let id = mojang::relative(&game.minecraft)?;
    let natives = minecraft.join("natives").join(&id);
    // Each version and loader profile is fetched once; it then starts offline too.
    let downloaded = |id: &str| -> Result<PathBuf, String> {
        Ok(minecraft
            .join("versions")
            .join(mojang::relative(id)?)
            .join(".downloaded"))
    };
    let marker = downloaded(&game.minecraft)?;
    if !marker.is_file() {
        let listed = crate::minecraft_versions::load()?;
        let version = listed.find(&game.minecraft)?;
        download_version_for_owner(&version.id, &version.sha1, log)?;
        fs::write(&marker, "").map_err(|e| format!("{}: {e}", marker.display()))?;
    }
    // The Java the game needs, which also runs a loader's installer.
    let file = |id: &str| -> Result<PathBuf, String> {
        Ok(minecraft
            .join("versions")
            .join(mojang::relative(id)?)
            .join(format!("{id}.json")))
    };
    let vanilla = crate::java_launch::read(&file(&game.minecraft)?)?;
    let need = crate::java::Need::of(&crate::java_launch::resolve(vanilla, &minecraft)?);
    let found = crate::java::pick(
        &need,
        game.home.as_deref(),
        &crate::java::mojang_runtimes(&crate::java::runtimes_dir()),
        &crate::java::installed(),
    )?;
    let runtime = match found {
        Some(runtime) => runtime,
        None => {
            log(format!("Downloading Java {} from Mojang", need.major));
            crate::java::install(&need, log)?
        }
    };
    let mut start = game.minecraft.clone();
    if let Some(loader) = &game.loader {
        start = loader.kind.profile_id(&loader.version, &game.minecraft);
        let marker = downloaded(&start)?;
        if !marker.is_file() {
            start = crate::loaders::install(
                loader,
                &game.minecraft,
                &minecraft,
                &runtime.java(),
                &get_bytes,
                log,
            )?;
            fs::write(downloaded(&start)?, "").map_err(|e| e.to_string())?;
        }
    }
    let version =
        crate::java_launch::resolve(crate::java_launch::read(&file(&start)?)?, &minecraft)?;
    let jvm_args = split_args(&game.jvm_args);
    fs::create_dir_all(&instance.home).map_err(|e| format!("{}: {e}", instance.home.display()))?;
    crate::java_launch::command(
        &version,
        &crate::java_launch::Launch {
            minecraft: &minecraft,
            game_dir: &instance.home,
            natives: &natives,
            java: &runtime.java(),
            memory_mb: game
                .memory_mb
                .unwrap_or(crate::instances::DEFAULT_MEMORY_MB),
            jvm_args: &jvm_args,
            player: &player,
            os: crate::java_launch::os_name(),
            window: game.window,
            server,
        },
    )
}

/// What [`download_for_owner`] does with the owner gate's answer: Mojang's files only for its
/// `owner`, an account the services said owns the game just now.
fn download_for(
    pins: &sources::Pins,
    dir: &Path,
    pass: Result<account::Launch, account::NoOwner>,
    signed_in: bool,
    fetch: sources::Fetch,
    cancel: &AtomicBool,
    log: &dyn Fn(String),
) -> Result<(), String> {
    let v = &pins.version;
    match pass {
        Ok(account::Launch {
            owner: Some((owner, _)),
            ..
        }) => {
            let name = owner.name;
            log(format!(
                "{name} owns Minecraft: downloading {v} from Mojang"
            ));
            let os = match sources::Os::current() {
                sources::Os::Linux => "linux",
                sources::Os::MacOs => "osx",
                sources::Os::Windows => "windows",
            };
             mojang::download_http(pins, dir, os, mojang::JOBS, fetch, cancel, log).map_err(|e| {
                 format!("\n  • Horizon tried to download {v} from Mojang for {name}, but: {e}")
             })
        }
        // An owner by its last answer, who can't be asked now.
        Ok(pass) => Err(format!(
            "\n  • Downloading {v} from Mojang needs your Microsoft account, which could not be \
             checked: {}",
            pass.offline.unwrap_or_default()
        )),
        Err(_) if signed_in => Err(
            "\n  • No signed-in account owns Minecraft: Java Edition, so Horizon can't download it."
                .into(),
        ),
        Err(_) => Err(crate::i18n::trf(
            "\n  • Sign in with a Microsoft account that owns Minecraft: Java Edition to download \
             {version} from Mojang.",
            &[("version", v)],
        )),
    }
}

/// The folder of the Microsoft Store's Minecraft Launcher (the one Windows offers, and the Xbox
/// app's) under `local`, `%LOCALAPPDATA%`. Its game files are in `%APPDATA%\.minecraft` like the
/// other launcher's, but the Java it downloads is in this folder's `runtime`, so a preparation
/// found none and downloaded the same runtime from Mojang again (411 files, 100 MB for 26.3).
fn store_launcher_folder(local: &Path) -> PathBuf {
    local.join(r"Packages\Microsoft.4297127D64EC6_8wekyb3d8bbwe\LocalCache\Local")
}

/// The Java home for this version: a runtime for precompiled exporters, a JDK for older
/// preparers or changed sources. Forward the selection to external preparers too.
/// Else try the official launcher's Java in `games`, then download the runtime named by
/// `manifest` into Horizon's game folder (Mojang's runtimes are whole JDKs).
fn java(
    major: i64,
    compiler: bool,
    games: &[PathBuf],
    manifest: &Path,
    log: &dyn Fn(String),
    stop: &prepare_job::Stop<'_>,
) -> Result<PathBuf, String> {
    let find = |homes: &[PathBuf]| {
        prepare::java::find_with_probe(major, homes, compiler, &|cmd| prepare_job::probe(cmd, stop))
    };
    if let Ok(jdk) = find(&[]) {
        return Ok(jdk.home());
    }
    let mut runtimes: Vec<PathBuf> = Vec::new();
    for home in games
        .iter()
        .flat_map(|game| prepare::java::minecraft_runtimes(&game.join("runtime")))
    {
        if !runtimes.contains(&home) {
            runtimes.push(home);
        }
    }
    let missing = match find(&runtimes) {
        Ok(jdk) => return Ok(jdk.home()),
        Err(e) => e,
    };
    if stop.requested() {
        return Err(prepare_job::cancelled());
    }
    let component = read_json(manifest)
        .and_then(|json| json["javaVersion"]["component"].as_str().map(String::from))
        .ok_or_else(|| missing.clone())?;
    // Mojang builds its Linux Java for glibc: without glibc's loader (NixOS without nix-ld,
    // musl distributions) it cannot start, so don't download it.
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) && !Path::new(GLIBC_LOADER).exists() {
        return Err(format!(
            "{missing}\n  • Minecraft's own Java from Mojang needs glibc ({GLIBC_LOADER} is missing; on NixOS, enable programs.nix-ld), so install compatible Java instead."
        ));
    }
    let cancel = stop.downloads();
    let fetch = |url: &str| crate::downloads::install_metadata_with(url, cancel);
    let runtime = data_dir().join("minecraft").join("runtime");
    let home = mojang::java_runtime_http(&component, &runtime, mojang::JOBS, &fetch, cancel, log)
        .map_err(|e| {
        format!("{missing}\n  • Horizon also tried to download Minecraft's own Java from Mojang, but: {e}")
    })?;
    // On macOS the download's Java home is inside its jre.bundle (#17894).
    let home = prepare::java::runtime_home(&home).unwrap_or(home);
    find(&[home]).map(|jdk| jdk.home())
}

/// The dynamic loader glibc programs on x86-64 Linux start through.
pub(crate) const GLIBC_LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

/// Runs `cmd` with Java at `home`: JAVA_HOME names it and its `bin` leads the PATH, as the
/// versions' own preparers look for Java.
fn with_java(cmd: &mut Command, home: &Path) {
    let mut path = vec![home.join("bin")];
    path.extend(
        std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths),
    );
    cmd.env("JAVA_HOME", home);
    if let Ok(path) = std::env::join_paths(path) {
        cmd.env("PATH", path);
    }
}

/// Why no Minecraft folder could be prepared from, after the download from Mojang failed with
/// `download` (a line starting with a bullet). Folders that have the game but lack `incomplete` (a
/// library's file name) get one short sentence, and the window offers the download again
/// ([`prepare_offers_mojang`]); otherwise every folder looked in, with what it lacks.
fn incomplete_or_not_found(
    version: &str,
    checked: &[(PathBuf, String)],
    chosen: &Path,
    incomplete: Option<String>,
    download: &str,
) -> String {
    match incomplete {
        Some(file) => {
            MOJANG_OFFERED.store(true, std::sync::atomic::Ordering::Relaxed);
            let why = download.trim_start_matches("\n  • ");
            format!("{} {why}", sources::incomplete(version, &file))
        }
        None => sources::not_found(version, checked, chosen) + download,
    }
}

/// Where the preparation takes Minecraft's files from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MinecraftFrom {
    /// Horizon's own pinned store (downloaded/reused from Mojang) when a signed-in account
    /// verifiably owns the game; otherwise the player's own install (any launcher's).
    Install,
    /// Mojang, for the signed-in account that owns the game ("Download and prepare").
    Mojang,
}

/// A preparation's steps, in the order they run, as Home names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrepareStep {
    /// Minecraft's files: found in an install, or downloaded from Mojang.
    Files,
    Java,
    Sounds,
    /// horizon-prepare's own work on those files.
    Prepare,
}

impl PrepareStep {
    pub const ALL: [PrepareStep; 4] = [Self::Files, Self::Java, Self::Sounds, Self::Prepare];

    pub fn name(self) -> &'static str {
        match self {
            Self::Files => "Game files",
            Self::Java => "Java",
            Self::Sounds => "Sounds",
            Self::Prepare => "Prepare",
        }
    }
}

/// The step the preparation under way is at (`PrepareStep::ALL`'s index).
static PREPARE_STEP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn prepare_step() -> PrepareStep {
    PrepareStep::ALL[PREPARE_STEP.load(std::sync::atomic::Ordering::Relaxed)]
}

pub fn set_prepare_step(step: PrepareStep) {
    PREPARE_STEP.store(step as usize, std::sync::atomic::Ordering::Relaxed);
}

/// Set when the last [`preparer`] failed because the only Minecraft folders with the game lack a
/// library and the download from Mojang didn't happen: the window then offers that download.
static MOJANG_OFFERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
static MOJANG_OFFERED_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Whether the last failed preparation offers Download from Mojang ([`MOJANG_OFFERED`]).
pub fn prepare_offers_mojang() -> bool {
    MOJANG_OFFERED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Checks what the preparation needs and picks how to run it. PLAY.txt describes the same
/// steps: the player's own launcher install, the server jar from that version's own json, and
/// Java (and Python, for versions before horizon-prepare). Also returns the Minecraft folder
/// to prepare from: `minecraft`, or the files another launcher keeps, linked into the official
/// launcher's layout (sources.rs).
fn preparer(
    tag: &str,
    minecraft: &Path,
    from: MinecraftFrom,
    log: &dyn Fn(String),
    stop: &prepare_job::Stop<'_>,
) -> Result<(Command, PathBuf, Option<Command>), String> {
    set_prepare_step(PrepareStep::Files);
    // Deleted while the window was open: never the folder's OS error from the steps below.
    if !is_installed(tag) && !matches!(stop, prepare_job::Stop::Pending(_)) {
        return Err(version_gone(tag));
    }
    MOJANG_OFFERED.store(false, std::sync::atomic::Ordering::Relaxed);
    let version = game_version(tag);
    let dir = version_dir(tag);
    let reused = prepare::artifacts::reuse_imported_with(
        &dir,
        &|line| log(line.to_string()),
        Some(&|| stop.pause()),
    )?;
    let chosen = minecraft.to_path_buf();
    // Resolved even when the game files are reused: the assets still come from the install.
    let pins = read_json(&dir.join("research-lock.json"))
        .and_then(|lock| sources::Pins::read(&lock))
        .ok_or("The version's research-lock.json doesn't pin the Minecraft files")?;
    let cancel = stop.downloads();
    let minecraft = {
        let own = data_dir().join("minecraft");
        let mut known = vec![("Horizon's own download", own.clone())];
        known.extend(
            sources::Folders::current()
                .map(|f| sources::known_folders(sources::Os::current(), &f))
                .unwrap_or_default(),
        );
        let fetch = |url: &str| crate::downloads::install_metadata_with(url, cancel);
        let linked = data_dir().join(sources::LINKED);
        // Reused game files need only the assets: a folder missing libraries still has them.
        // Otherwise a library this version already imported needn't be in the folder.
        let imported = prepare::artifacts::Lock::read(&dir).map(|lock| lock.directory);
        let whole = imported.as_ref().ok().filter(|_| !reused);
        prepare_minecraft_dir(
            &PrepareMinecraft {
                chosen: minecraft,
                own: &own,
                known: &known,
                linked: &linked,
                pins: &pins,
                whole: whole.map(PathBuf::as_path),
                reused,
                from,
            },
            &fetch,
            &|pins, dir, fetch, log| download_for_owner(pins, dir, fetch, cancel, log),
            log,
        )?
    };
    let manifest = minecraft
        .join("versions")
        .join(&version)
        .join(format!("{version}.json"));
    let binary = preparer_binary(&dir);
    let python = match binary {
        Some(_) => None,
        None => Some(python(stop).ok_or(
            "This version prepares with Python: Python 3.10 or newer is needed. Install it, or pick a newer version.",
        )?),
    };
    // The Java the version pins, found as horizon-prepare finds it, so a missing one is
    // reported (or downloaded) before the server jar is downloaded. Versions from before
    // java_major ran Java 25.
    let major = read_json(&dir.join("research-lock.json"))
        .and_then(|lock| lock["minecraft"]["java_major"].as_i64())
        .unwrap_or(25);
    let mut games = vec![chosen, minecraft.clone(), data_dir().join("minecraft")];
    games.extend(
        sources::Folders::current()
            .map(|f| sources::known_folders(sources::Os::current(), &f))
            .unwrap_or_default()
            .into_iter()
            .map(|(_, dir)| dir),
    );
    if cfg!(windows) {
        games.extend(dirs::data_local_dir().map(|local| store_launcher_folder(&local)));
    }
    set_prepare_step(PrepareStep::Java);
    let java_home = java(
        major,
        !prepare::exporters::available(&dir),
        &games,
        &manifest,
        log,
        stop,
    )?;
    let jar = data_dir()
        .join("server-jars")
        .join(format!("{version}.jar"));
    if !reused {
        // The server's URL and sha1 come from the version file's bytes read once and checked
        // against the pins, not from a later read of the path.
        let bytes = fs::read(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
        if !pins.manifests.contains(&sources::sha1_hex(&bytes)) {
            return Err(format!(
                "{} is not the pinned {version} version file",
                manifest.display()
            ));
        }
        let json: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", manifest.display()))?;
        let server = &json["downloads"]["server"];
        let artifact = crate::downloads::Artifact {
            url: server["url"]
                .as_str()
                .ok_or_else(|| format!("{} has no server download", manifest.display()))?
                .into(),
            sha1: server["sha1"]
                .as_str()
                .ok_or("The server download has no SHA-1")?
                .into(),
            size: server["size"].as_u64(),
            path: jar.clone(),
        };
        log(format!(
            "Checking and downloading the {version} server jar from Mojang"
        ));
        let http = crate::downloads::shared()?.session();
        crate::downloads::run(http.download(&artifact, cancel))?;
    }

    if let Some(binary) = binary {
        if prepare::sources_sha256(&dir.join(PREPARER_CRATE)).as_deref()
            == Some(prepare::SOURCES_SHA256)
        {
            let mut cmd = prepare_job::linked(&dir, &minecraft)?;
            cmd.arg(java_home);
            if !reused {
                cmd.arg(jar);
            }
            return Ok((cmd, minecraft, None));
        }
        let (mut cmd, sounds) = external_prepare_commands(
            &binary,
            &dir,
            &minecraft,
            &pins,
            (!reused).then_some(jar.as_path()),
        );
        with_java(&mut cmd, &java_home);
        return Ok((cmd, minecraft, Some(sounds)));
    }
    let mut cmd = Command::new(python.unwrap());
    with_java(&mut cmd, &java_home);
    cmd.current_dir(&dir)
        .args(["-u", "tools/prepare_native_client.py"]);
    if !reused {
        cmd.args(["--prepare", "--server-jar"]).arg(&jar);
    }
    cmd.arg("--minecraft-dir").arg(&minecraft);
    Ok((cmd, minecraft, None))
}

/// Older preparers import the asset folder's version JSON in both commands. Keep
/// a reused Mojang manifest paired with its libraries. A normalized Prism manifest
/// isn't a pinned version JSON and those preparers reject it as such (#32453).
fn external_prepare_commands(
    binary: &Path,
    dir: &Path,
    minecraft: &Path,
    pins: &sources::Pins,
    server_jar: Option<&Path>,
) -> (Command, Command) {
    let mut prepare = Command::new(binary);
    let mut sounds = crate::process::command(binary);
    sounds.arg("sounds");
    for cmd in [&mut prepare, &mut sounds] {
        cmd.current_dir(dir)
            .arg("--root")
            .arg(dir)
            .arg("--minecraft-dir")
            .arg(minecraft);
    }
    if let Some(jar) = server_jar {
        prepare.args(["--prepare", "--server-jar"]).arg(jar);
    } else if fs::read_to_string(dir.join(PREPARER_CRATE).join("src/main.rs"))
        .is_ok_and(|source| source.contains("--version-json"))
    {
        let path = dir
            .join(".local/minecraft")
            .join(&pins.version)
            .join("manifest.json");
        if pins.manifest_accepted(&path) {
            prepare.arg("--version-json").arg(&path);
            sounds.arg("--version-json").arg(&path);
        }
    }
    (prepare, sounds)
}

/// Copies the pinned version's sounds from the player's own launcher install into the version's
/// resources (`horizon-prepare sounds`), each line to `log`. Sound is optional, so a launcher
/// install without them is a line in the log, never a failed preparation. The version's own
/// preparer does it when it is not the launcher's and knows how; versions from before it read
/// the sounds where the launcher's preparer puts them.
fn sounds(
    tag: &str,
    minecraft: &Path,
    external: Option<Command>,
    log: &dyn Fn(String),
    stop: &prepare_job::Stop<'_>,
) {
    let dir = version_dir(tag);
    let external = external.filter(|sounds| {
        let mut cmd = crate::process::command(sounds.get_program());
        cmd.arg("--help");
        let mut supported = false;
        let mut check = |stderr: bool, line: String| {
            supported |= !stderr && line.contains("horizon-prepare sounds");
        };
        prepare_job::execute(cmd, Some(&mut check), stop).is_ok() && supported
    });
    if stop.requested() {
        return;
    }
    set_prepare_step(PrepareStep::Sounds);
    log("Copying the sounds from your Minecraft install".into());
    let command = match external {
        Some(cmd) => Ok(cmd),
        None => prepare_job::linked(&dir, minecraft),
    };
    let result = command.and_then(|cmd| run_sounds(cmd, log, stop));
    if let Err(e) = result {
        if !stop.requested() {
            log(format!("No sound (the game will be silent): {e}"));
        }
    }
}

fn run_sounds(
    cmd: Command,
    log: &dyn Fn(String),
    stop: &prepare_job::Stop<'_>,
) -> Result<(), String> {
    let mut errors = Vec::new();
    let mut error_bytes = 0usize;
    let mut read = |stderr, line: String| {
        if stderr {
            if error_bytes < 64 * 1024 {
                error_bytes += line.len() + 1;
                errors.push(line);
            }
        } else {
            log(line);
        }
    };
    let status = prepare_job::execute(cmd, Some(&mut read), stop)?;
    if status.success() {
        Ok(())
    } else {
        let text = errors.join("\n");
        Err(text.trim().trim_start_matches("error: ").to_string())
    }
}

/// Horizon-free: `Settings::game_dir`, read once and forgotten when the settings are saved.
/// `game_home` runs from every page's drawing, so a settings.json read per call would be a file
/// read per frame.
static GAME_DIR: Mutex<Option<Option<PathBuf>>> = Mutex::new(None);

/// Horizon-free: the game folder the player chose in Settings > Game, if any.
fn chosen_game_dir() -> Option<PathBuf> {
    GAME_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| Settings::load().game_dir)
        .clone()
}

/// Where the game keeps saves and options.txt: `HORIZON_HOME`, else the folder Settings > Game
/// chose, else `horizon` in the platform's data folder (~/.local/share/horizon on Linux, as the
/// release folders' horizon.sh uses). It is never inside a version folder, so installing,
/// updating or removing a version keeps the saves.
pub fn game_home() -> PathBuf {
    if let Some(home) = std::env::var_os("HORIZON_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(home);
    }
    if cfg!(test) {
        return crate::data_location::test_home().join("game");
    }
    if let Some(dir) = chosen_game_dir() {
        return dir;
    }
    // A location that does not open stands in as the default folders, as
    // `data_location::startup` makes it for the window: never a panic here.
    if let Ok(Some(roots)) = crate::data_location::configured_roots() {
        return roots.game;
    }
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("horizon")
}

/// Horizon-free: the name the Horizon game made up for a player without an account, once it has
/// run (`horizon-player.txt`): the name a Java instance plays under without a Microsoft account.
pub fn game_name() -> Option<String> {
    game_name_in(&game_home())
}

/// [`game_name`] in `home`, where the game keeps its `horizon-player.txt`.
fn game_name_in(home: &Path) -> Option<String> {
    let text = fs::read_to_string(home.join("horizon-player.txt")).ok()?;
    text.lines()
        .find_map(|line| line.trim().strip_prefix("name:"))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// Whether No AI is on: every AI feature hidden and off (`horizon_platform::no_ai`, kept in the
/// game's `horizon-extras.txt` so the game reads the same switch).
pub fn no_ai() -> bool {
    horizon_platform::no_ai::is_on(&game_home())
}

/// Turns No AI on or off for the launcher and the game.
pub fn set_no_ai(on: bool) -> Result<(), String> {
    horizon_platform::no_ai::set(&game_home(), on).map_err(|e| format!("Could not save No AI: {e}"))
}

// ----- Logs and crash reports ---------------------------------------------------------------------

/// The game's logs (`latest.log` and the day archives), as it writes them in its home.
pub fn logs_dir() -> PathBuf {
    game_home().join("logs")
}

/// Where the game writes `crash-<date>_<time>-client.txt` when it crashes.
pub fn crash_reports_dir() -> PathBuf {
    game_home().join("crash-reports")
}

/// The crash reports in `dir`, oldest first (their names sort by time).
fn crash_reports_in(dir: &Path) -> Vec<PathBuf> {
    let mut reports: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))
        })
        .collect();
    reports.sort();
    reports
}

/// The newest crash report, if any.
pub fn newest_crash_report() -> Option<PathBuf> {
    crash_reports_in(&crash_reports_dir()).pop()
}

/// The newest crash report the game playing in `home` wrote at or after `since` (one from the
/// run that started then).
pub fn crash_report_since(home: &Path, since: std::time::SystemTime) -> Option<PathBuf> {
    crash_report_in_since(&home.join("crash-reports"), since)
}

fn crash_report_in_since(dir: &Path, since: std::time::SystemTime) -> Option<PathBuf> {
    crash_reports_in(dir).into_iter().rev().find(|p| {
        fs::metadata(p)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t >= since)
    })
}

/// The error a crash report describes, on one line: the lines between its description and the
/// stack (`panicked at src/game.rs:10:5: boom`).
pub fn crash_summary(report: &str) -> Option<String> {
    let mut lines = report
        .lines()
        .skip_while(|l| !l.starts_with("Description:"));
    lines.next()?;
    let error: Vec<&str> = lines
        .skip_while(|l| l.trim().is_empty())
        .take_while(|l| !l.trim().is_empty() && !l.starts_with('\t'))
        .map(str::trim)
        .collect();
    (!error.is_empty()).then(|| error.join(" "))
}

/// The line the game prints when it has drawn its first frame.
pub const GAME_FIRST_FRAME: &str = "Horizon: first frame";

/// A graphics API whose driver can crash natively at the renderer's start, before the game
/// can catch it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartCrash {
    Vulkan,
    OpenGl,
}

impl StartCrash {
    /// The API's name for the player.
    pub fn label(self) -> &'static str {
        match self {
            StartCrash::Vulkan => "Vulkan",
            StartCrash::OpenGl => "OpenGL",
        }
    }
}

/// The API a game's output ends in a crash on while its renderer started, and whether the game was
/// still asking that API for a GPU. The last adapter line (`Horizon renderer: <GPU> (<backend>,
/// <type>)`) names Vulkan or OpenGL (`Gl`), and no first frame follows. A native crash in a
/// graphics driver leaves no crash report, only those lines (#746, #18291). Without an adapter
/// line only Vulkan counts (#32817): a PC that has nothing but DirectX 12's software adapter must
/// not lose that one.
pub fn renderer_start_crash<S: AsRef<str>>(
    lines: impl IntoIterator<Item = S>,
) -> Option<(StartCrash, bool)> {
    let mut crashed = None;
    let mut asking_vulkan = false;
    for line in lines {
        let line = line.as_ref();
        if line.starts_with(GAME_FIRST_FRAME) {
            return None;
        }
        if let Some(backend) = adapter_backend(line) {
            asking_vulkan = false;
            crashed = match backend {
                "Vulkan" => Some((StartCrash::Vulkan, false)),
                "Gl" => Some((StartCrash::OpenGl, false)),
                _ => None,
            };
        } else if let Some(api) = asked_api(line) {
            asking_vulkan = api == "Vulkan";
        }
    }
    if asking_vulkan {
        return Some((StartCrash::Vulkan, true));
    }
    crashed
}

/// The API a line of the game's search for a GPU asks next: `Horizon renderer: asking <API> for a
/// graphics device`, or `Horizon renderer: trying <API> (<why the ones before gave none>)`.
fn asked_api(line: &str) -> Option<&str> {
    let step = line.strip_prefix("Horizon renderer: ")?;
    match step.strip_prefix("asking ") {
        Some(rest) => rest.strip_suffix(" for a graphics device"),
        None => Some(step.strip_prefix("trying ")?.split_once(" (")?.0),
    }
}

/// The backend an adapter line names: `Horizon renderer: <GPU> (<backend>, <type>)`, `<type>`
/// one of wgpu's device types. The start's step lines can end in a parenthesis too, such as
/// `device ready; configuring the surface (1280x720 Bgra8Unorm, Fifo)`.
fn adapter_backend(line: &str) -> Option<&str> {
    const DEVICE_TYPES: [&str; 5] = ["Other", "IntegratedGpu", "DiscreteGpu", "VirtualGpu", "Cpu"];
    let (_, tail) = line.strip_prefix("Horizon renderer: ")?.rsplit_once(" (")?;
    let (backend, kind) = tail.strip_suffix(')')?.split_once(", ")?;
    DEVICE_TYPES.contains(&kind).then_some(backend)
}

/// The game's graphics settings file in its home (the game's `graphics.rs`).
const GRAPHICS_FILE: &str = "horizon-graphics.txt";

/// Where the game notes the API whose driver hung while it was asked for a GPU (the game's
/// `gfx::safe_start::WATCHDOG_MARKER`). The next start takes the note, leaves `graphicsApi` on Auto
/// and goes on after that API, until the graphics driver changes.
const SKIP_API_FILE: &str = "horizon-gpu-watchdog-hung";

/// Has the next start in `home` skip Vulkan, whose driver crashed while the game asked it for a
/// GPU. False when a note can't be written, or when the last one is still there: that game is older
/// than the note (2026-11-22) and would ask Vulkan again.
fn skip_vulkan_next_start(home: &Path) -> bool {
    let note = home.join(SKIP_API_FILE);
    fs::remove_file(&note).is_err() && fs::write(&note, "api:vulkan\n").is_ok()
}

/// Whether `home`'s game already starts Auto on another API than Vulkan (`watchdogApi`). It asked
/// Vulkan only because that one gave no GPU, and would drop a note about it.
fn skips_vulkan(home: &Path) -> bool {
    crate::instances::read_text_capped(&home.join(GRAPHICS_FILE), crate::instances::MAX_TEXT_FILE)
        .is_ok_and(|text| {
            let held = text.lines().rev().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                (key.trim() == "watchdogApi").then(|| value.trim().to_ascii_lowercase())
            });
            matches!(held.as_deref(), Some("dx12" | "opengl"))
        })
}

/// The graphics API (the game's setting name, and its label) Auto switches to after a native
/// crash at the renderer's start on `crashed`. Windows: DirectX 12 (#746), which then never
/// tries Vulkan or OpenGL again, so an Intel HD 4000 whose OpenGL driver crashes gets WARP
/// (#18291). Linux: OpenGL after Vulkan, where Auto also runs Mesa's hasvk on Ivy Bridge and
/// Haswell, which Mesa itself calls incomplete there (#4293); nothing after OpenGL, which Auto
/// normally reaches only because Vulkan had no device (see `start_crash_action_with_env`). `None` where the game has no other API (macOS:
/// Metal only).
pub fn start_crash_fallback(crashed: StartCrash, os: &str) -> Option<(&'static str, &'static str)> {
    match (crashed, os) {
        (_, "macos") => None,
        (_, "windows") => Some(("dx12", "DirectX 12")),
        (StartCrash::Vulkan, _) => Some(("opengl", "OpenGL")),
        (StartCrash::OpenGl, _) => None,
    }
}

/// Where a manual graphics API selection lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualApiSource {
    HorizonGraphics,
    OptionsTxt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfiguredApi {
    Auto,
    Manual {
        source: ManualApiSource,
        api: &'static str,
        label: &'static str,
    },
}

/// What the launcher tells the player after a native crash at the renderer's start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartCrashAction {
    /// `graphicsApi` was `auto` (or unset) and has been switched to `api_label`.
    Switched {
        crashed: &'static str,
        api_label: &'static str,
    },
    /// `graphicsApi` stays `auto`, and the next start skips the crashed API
    /// ([`skip_vulkan_next_start`]).
    Skipped { crashed: &'static str },
    /// An environment variable (`HORIZON_GRAPHICS_API` or `WGPU_BACKEND`) overrides config files.
    EnvOverride {
        crashed: &'static str,
        var_name: &'static str,
    },
    /// The player explicitly chose a graphics API, so settings were left untouched.
    Manual {
        crashed: &'static str,
        chosen: &'static str,
        source: ManualApiSource,
        fallback: Option<(&'static str, &'static str)>,
    },
}

fn env_graphics_override(horizon_api: Option<&str>, wgpu_backend: bool) -> Option<&'static str> {
    let horizon_active = horizon_api.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "auto" | "vulkan" | "dx12" | "opengl"
        )
    });
    match (wgpu_backend, horizon_active) {
        (true, true) => Some("WGPU_BACKEND and HORIZON_GRAPHICS_API"),
        (true, false) => Some("WGPU_BACKEND"),
        (false, true) => Some("HORIZON_GRAPHICS_API"),
        (false, false) => None,
    }
}

fn options_manual_api(home: &Path) -> Option<(&'static str, &'static str)> {
    let text = crate::instances::read_text_capped(
        &home.join("options.txt"),
        crate::instances::MAX_TEXT_FILE,
    )
    .ok()?;
    let mut last = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() == "preferredGraphicsBackend" {
            last = match value.trim().trim_matches('"') {
                "opengl" => Some(("opengl", "OpenGL")),
                "vulkan" => Some(("vulkan", "Vulkan")),
                _ => None,
            };
        }
    }
    last
}

fn configured_api(home: &Path) -> ConfiguredApi {
    if let Ok(text) = crate::instances::read_text_capped(
        &home.join(GRAPHICS_FILE),
        crate::instances::MAX_TEXT_FILE,
    ) {
        let mut last = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            if key.trim() == "graphicsApi" {
                let val = value.trim();
                last = if val.eq_ignore_ascii_case("opengl") {
                    Some((ManualApiSource::HorizonGraphics, "opengl", "OpenGL"))
                } else if val.eq_ignore_ascii_case("vulkan") {
                    Some((ManualApiSource::HorizonGraphics, "vulkan", "Vulkan"))
                } else if val.eq_ignore_ascii_case("dx12") {
                    Some((ManualApiSource::HorizonGraphics, "dx12", "DirectX 12"))
                } else {
                    None
                };
            }
        }
        if let Some((source, api, label)) = last {
            return ConfiguredApi::Manual { source, api, label };
        }
    }
    if let Some((api, label)) = options_manual_api(home) {
        return ConfiguredApi::Manual {
            source: ManualApiSource::OptionsTxt,
            api,
            label,
        };
    }
    ConfiguredApi::Auto
}

fn manual_crash_fallback(
    crashed: StartCrash,
    os: &str,
    chosen_api: &str,
) -> Option<(&'static str, &'static str)> {
    match os {
        "macos" => None,
        "windows" => {
            if chosen_api != "dx12" {
                Some(("dx12", "DirectX 12"))
            } else {
                None
            }
        }
        _ => match (chosen_api, crashed) {
            ("opengl", StartCrash::OpenGl) => Some(("vulkan", "Vulkan")),
            ("vulkan", StartCrash::Vulkan) => Some(("opengl", "OpenGL")),
            ("dx12", StartCrash::Vulkan) => Some(("opengl", "OpenGL")),
            ("dx12", StartCrash::OpenGl) => Some(("vulkan", "Vulkan")),
            // Chosen API failed cleanly and the other API fallback crashed.
            ("opengl", StartCrash::Vulkan) | ("vulkan", StartCrash::OpenGl) => None,
            _ => None,
        },
    }
}

/// Resolves a renderer start crash in `lines` on `os`: has the next start skip Vulkan when it
/// crashed while it was asked for a GPU ([`StartCrashAction::Skipped`]), or switches `run_home`
/// (and `game_home` when also on Auto) to the fallback API, reports
/// [`StartCrashAction::EnvOverride`] when an environment variable overrides settings, or reports [`StartCrashAction::Manual`] when the
/// player explicitly chose an API.
pub fn start_crash_action<S: AsRef<str>>(
    lines: impl IntoIterator<Item = S>,
    os: &str,
    run_home: &Path,
    game_home: &Path,
    build: &str,
) -> Option<StartCrashAction> {
    let horizon_api = std::env::var("HORIZON_GRAPHICS_API").ok();
    let wgpu_backend = std::env::var_os("WGPU_BACKEND").is_some();
    start_crash_action_with_env(
        lines,
        os,
        run_home,
        game_home,
        build,
        horizon_api.as_deref(),
        wgpu_backend,
    )
}

fn start_crash_action_with_env<S: AsRef<str>>(
    lines: impl IntoIterator<Item = S>,
    os: &str,
    run_home: &Path,
    game_home: &Path,
    build: &str,
    horizon_api_env: Option<&str>,
    wgpu_backend_env: bool,
) -> Option<StartCrashAction> {
    let (crashed, asking) = renderer_start_crash(lines)?;
    if let Some(var_name) = env_graphics_override(horizon_api_env, wgpu_backend_env) {
        return Some(StartCrashAction::EnvOverride {
            crashed: crashed.label(),
            var_name,
        });
    }
    match configured_api(run_home) {
        ConfiguredApi::Manual { source, api, label } => {
            if os == "macos" {
                return None;
            }
            Some(StartCrashAction::Manual {
                crashed: crashed.label(),
                chosen: label,
                source,
                fallback: manual_crash_fallback(crashed, os, api),
            })
        }
        ConfiguredApi::Auto => {
            if asking && skips_vulkan(run_home) {
                return None;
            }
            if asking && skip_vulkan_next_start(run_home) {
                return Some(StartCrashAction::Skipped {
                    crashed: crashed.label(),
                });
            }
            let (api, label) = start_crash_fallback(crashed, os).or_else(|| {
                // Auto may have bypassed a usable Vulkan driver after device losses.
                // A native OpenGL crash cannot leave the game's own loss marker.
                if crashed != StartCrash::OpenGl || os != "linux" {
                    return None;
                }
                let text = crate::instances::read_text_capped(
                    &run_home.join(GRAPHICS_FILE),
                    crate::instances::MAX_TEXT_FILE,
                )
                .ok()?;
                text.lines()
                    .any(|line| line.starts_with("lostDriver:Vulkan "))
                    .then_some(("auto", "Auto"))
            })?;
            match switch_after_start_crash(run_home, game_home, api, build) {
                Ok(true) => Some(StartCrashAction::Switched {
                    crashed: crashed.label(),
                    api_label: label,
                }),
                Ok(false) => None,
                Err(e) => {
                    eprintln!("Horizon launcher: could not switch to {label}: {e}");
                    None
                }
            }
        }
    }
}

/// Whether a game's exit can be a native crash in a graphics driver. On Windows, an NTSTATUS error
/// code such as 0xC0000005; Stop's `TerminateProcess` leaves exit code 1. On Unix, a signal other
/// than the SIGKILL Stop sends to the game's group or the SIGTERM and SIGINT of a shutdown; or
/// a fault reported by the run holder (`horizon_mod_package::holder::enter`). Older games
/// report every signal as 1, so retain their fallback when the renderer log also matches.
pub fn native_crash_exit(status: std::process::ExitStatus) -> bool {
    #[cfg(windows)]
    {
        status
            .code()
            .is_some_and(|code| code as u32 & 0xC000_0000 == 0xC000_0000)
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        match status.signal() {
            Some(signal) => ![libc::SIGKILL, libc::SIGTERM, libc::SIGINT].contains(&signal),
            // Wrappers can also return ordinary high exit codes. Recognize only native faults.
            None => status.code().is_some_and(|code| {
                code == 1
                    || matches!(
                        code - 128,
                        libc::SIGSEGV
                            | libc::SIGBUS
                            | libc::SIGILL
                            | libc::SIGABRT
                            | libc::SIGFPE
                            | libc::SIGTRAP
                    )
            }),
        }
    }
}

/// Switches the crashed run's home from Auto to `api`, and only when it was on Auto the game home
/// too: the GPU is the same for every profile, while an instance that chose its own API keeps
/// every home as it is. True when the run's home changed. Each home that changed to DirectX 12
/// records the switch and the game version `build` that crashed (`api_fallback`), so its
/// instance can show it and offer the way back; a record that can't be written changes nothing
/// else.
pub fn switch_after_start_crash(
    run_home: &Path,
    game_home: &Path,
    api: &str,
    build: &str,
) -> Result<bool, String> {
    if !switch_from_auto(run_home, api)? {
        return Ok(false);
    }
    let record = |home: &Path| {
        if api != "dx12" {
            return;
        }
        if let Err(e) = api_fallback::record_switch(home, "auto", api, build) {
            eprintln!("Horizon launcher: could not record the switch to {api}: {e}");
        }
    };
    record(run_home);
    if game_home != run_home {
        match switch_from_auto(game_home, api) {
            Ok(true) => record(game_home),
            Ok(false) => {}
            Err(e) => eprintln!("Horizon launcher: could not switch the game home to {api}: {e}"),
        }
    }
    Ok(true)
}

/// Whether `home`'s options.txt names a graphics API the player chose in Video Settings
/// (`preferredGraphicsBackend:"opengl"` or `"vulkan"`), which the game runs when `graphicsApi` is
/// unset or `auto` (the game's `settings.rs`).
fn options_choose_api(home: &Path) -> bool {
    crate::instances::read_text_capped(&home.join("options.txt"), crate::instances::MAX_TEXT_FILE)
        .is_ok_and(|text| {
            text.lines().any(|line| {
                line.split_once(':').is_some_and(|(key, value)| {
                    key.trim() == "preferredGraphicsBackend"
                        && matches!(value.trim().trim_matches('"'), "opengl" | "vulkan")
                })
            })
        })
}

/// Sets `graphicsApi:<api>` in `home`'s graphics settings when it is unset or `auto` and options.txt
/// names no API either. Drop automatic API holds that could override the new choice.
pub fn switch_from_auto(home: &Path, api: &str) -> Result<bool, String> {
    if options_choose_api(home) {
        return Ok(false);
    }
    let path = home.join(GRAPHICS_FILE);
    let text = match crate::instances::read_text_capped(&path, crate::instances::MAX_TEXT_FILE) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    // The effective value is the last line's (as `configured_api` and the game read it):
    // an earlier manual choice a later `auto` overrode does not block the switch.
    let mut effective: Option<String> = None;
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':') {
            if key.trim() == "graphicsApi" {
                effective = Some(value.trim().to_owned());
            }
        }
    }
    if effective.is_some_and(|v| !v.eq_ignore_ascii_case("auto")) {
        return Ok(false);
    }
    let mut lines: Vec<String> = Vec::new();
    let mut placed = false;
    for line in text.lines() {
        match line.split_once(':') {
            Some((key, _)) if key.trim() == "graphicsApi" => {
                if !placed {
                    lines.push(format!("graphicsApi:{api}"));
                    placed = true;
                }
            }
            Some((key, _))
                if matches!(key.trim(), "watchdogApi" | "watchdogDriver" | "lostDriver") => {}
            _ => lines.push(line.to_owned()),
        }
    }
    if !placed {
        lines.push(format!("graphicsApi:{api}"));
    }
    fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    horizon_platform::settings_file::write(&path, &(lines.join("\n") + "\n"))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// The last `lines` lines of `file`, or why it cannot be read.
fn tail_of(file: &Path, lines: usize) -> Result<String, String> {
    let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n") + "\n")
}

/// `logs --launcher`: the local launcher log only, never included in a game bug report.
pub fn read_launcher_log(lines: usize) -> Result<(PathBuf, String), String> {
    let path = crate::launcher_log::path();
    let text = tail_of(&path, lines.max(1))?;
    Ok((path, text))
}

/// `logs`: the end of the game's latest.log, or with `crash` its newest crash report. The path
/// read comes first.
pub fn read_logs(lines: usize, crash: bool) -> Result<(PathBuf, String), String> {
    if crash {
        let path = newest_crash_report()
            .ok_or_else(|| format!("No crash report in {}.", crash_reports_dir().display()))?;
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok((path, text));
    }
    let path = logs_dir().join("latest.log");
    let text = tail_of(&path, lines.max(1))?;
    Ok((path, text))
}

pub use horizon_server_launch::launch::split_args;

/// The extra game arguments the player set in Settings, split into words.
pub fn game_args() -> Vec<String> {
    split_args(&Settings::load().game_args)
}

/// Appends the player's extra game arguments, so they add to the launcher's own or override them.
pub fn append_game_args(cmd: &mut Command) {
    cmd.args(game_args());
}

/// Renderer workarounds a player may have exported to start the launcher itself (a transparent
/// window on old Mesa drivers): they belong to the launcher's own webview and must not reach the
/// game, which picks its own backend. Inherited, they left the client on CPU rendering at 2-3 FPS
/// (#7832).
pub const LAUNCHER_RENDER_ENV: [&str; 4] = [
    "LIBGL_ALWAYS_SOFTWARE",
    "GALLIUM_DRIVER",
    "WEBKIT_DISABLE_DMABUF_RENDERER",
    "WEBKIT_DISABLE_COMPOSITING_MODE",
];

fn strip_launcher_render_env(cmd: &mut Command) {
    for key in LAUNCHER_RENDER_ENV {
        cmd.env_remove(key);
    }
}

pub fn client_command(tag: &str) -> Command {
    client_command_in(tag, game_home())
}

/// A supervised launch leases a separate runtime slot and never uses the
/// player's game folder for that slot.
pub fn client_command_in(tag: &str, home: PathBuf) -> Command {
    let _ = fs::create_dir_all(&home);
    #[cfg(target_os = "android")]
    let mut cmd = crate::android::client(tag);
    #[cfg(not(target_os = "android"))]
    let mut cmd = Command::new(client_program(tag));
    if crate::developer_install::uses_developer(tag) {
        cmd.env("HORIZON_TELEMETRY_URL", "off");
    }
    crate::run_leases::mark(&mut cmd, &version_dir(tag));
    strip_launcher_render_env(&mut cmd);
    crate::telemetry::ping_only_if_allowed(&mut cmd, !Settings::load().ping_off);
    cmd.current_dir(&home)
        .env("HORIZON_HOME", &home)
        .env_remove("HORIZON_ACCOUNT_SESSIONS")
        .env_remove("HORIZON_LAUNCHER_EXE")
        .arg("--resources")
        .arg(resources(tag));
    // PipeWire remembers volume and mute per application name. The game's own name is
    // "PipeWire ALSA [horizon-client]", shared with development and test runs, where
    // muting it once left every later game silent: played from here it is "Horizon".
    if std::env::var_os("PIPEWIRE_PROPS").is_none() {
        cmd.env(
            "PIPEWIRE_PROPS",
            "{ application.name = \"Horizon\" media.role = \"Game\" }",
        );
    }
    cmd
}

/// The game's program: on macOS the one inside the version's Horizon.app, so the Dock and Cmd+Tab
/// show Horizon's name and icon (game_app.rs); the bare binary elsewhere, or if that fails.
pub(crate) fn client_program(tag: &str) -> PathBuf {
    let dir = version_dir(tag);
    #[cfg(target_os = "macos")]
    match crate::game_app::ensure(&dir) {
        Ok(program) => return program,
        Err(e) => eprintln!("Starting the game outside {}: {e}", crate::game_app::APP),
    }
    dir.join(CLIENT)
}

pub fn server_command(tag: &str, folder: &Path) -> Result<Command, String> {
    let program = version_dir(tag).join(CLIENT);
    let resources = resources(tag);
    // The program, its resources and the working folder must not be an instance's game
    // folder (or inside one, through a link): a server there mixes its files with the
    // player's saves and options.
    crate::instances::refuse_server_paths(&[folder, &program, &resources])?;
    let mut cmd = Command::new(program);
    if crate::developer_install::uses_developer(tag) {
        cmd.env("HORIZON_TELEMETRY_URL", "off");
    }
    crate::run_leases::mark(&mut cmd, &version_dir(tag));
    // A relative home would resolve again against the child's own working directory
    // (`<folder>/<folder>`), so refuse rather than fall back to the folder as given.
    let home = std::path::absolute(folder)
        .map_err(|e| format!("{}: {e}", plain(folder.to_path_buf()).display()))?;
    cmd.current_dir(folder);
    // The server's home is its folder, unless the launcher's own `HORIZON_HOME`
    // already relocates the game data: the child then inherits that instead.
    if std::env::var_os("HORIZON_HOME")
        .filter(|home| !home.is_empty())
        .is_none()
    {
        cmd.env("HORIZON_HOME", &home);
    }
    cmd.arg("--resources")
        .arg(resources)
        .args(["--dedicated", "--nogui"]);
    Ok(cmd)
}

pub fn eula_agreed(folder: &Path) -> bool {
    // Java properties, as the game reads it (ISO-8859-1 bytes): logical lines joined
    // over continuations, comments skipped, the last occurrence wins, keys and values
    // unescaped, trailing value space kept. A malformed escape refuses the whole file,
    // as the game's loader error does.
    let Ok(bytes) = fs::read(folder.join("eula.txt")) else {
        return false;
    };
    let text: Vec<char> = bytes.iter().map(|&b| char::from(b)).collect();
    fn unescape(chars: &[char]) -> Option<String> {
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            if c != '\\' {
                out.push(c);
                continue;
            }
            let next = *chars.get(i)?;
            i += 1;
            if next == 'u' {
                if i + 4 > chars.len() {
                    return None;
                }
                let mut value = 0u32;
                for &h in &chars[i..i + 4] {
                    value = value * 16 + h.to_digit(16)?;
                }
                i += 4;
                out.push(char::from_u32(value)?);
            } else {
                out.push(match next {
                    't' => '\t',
                    'r' => '\r',
                    'n' => '\n',
                    'f' => '\u{c}',
                    other => other,
                });
            }
        }
        Some(out)
    }
    let mut agreed = false;
    let mut logical: Vec<char> = Vec::new();
    let mut continuing = false;
    let mut physical: Vec<char> = Vec::new();
    let mut entries: Vec<Vec<char>> = Vec::new();
    let mut skip_lf = false;
    for &c in text.iter().chain(std::iter::once(&'\n')) {
        if skip_lf {
            skip_lf = false;
            if c == '\n' {
                continue;
            }
        }
        if c == '\r' {
            skip_lf = true;
        }
        if c == '\n' || c == '\r' {
            // A comment physical line is dropped whole: like Java's reader, it never
            // continues onto the next line, so `# ...\\` cannot swallow the next entry.
            if !continuing
                && physical
                    .iter()
                    .find(|c| !matches!(c, ' ' | '\t' | '\u{c}'))
                    .is_some_and(|c| matches!(c, '#' | '!'))
            {
                physical.clear();
                continue;
            }
            // A continued segment's leading whitespace goes, its trailing backslash too.
            let mut piece: Vec<char> = if continuing {
                physical
                    .iter()
                    .skip_while(|c| matches!(c, ' ' | '\t' | '\u{c}'))
                    .copied()
                    .collect()
            } else {
                std::mem::take(&mut physical)
            };
            let trailing = piece.iter().rev().take_while(|&&b| b == '\\').count();
            if trailing % 2 == 1 {
                piece.pop();
                logical.extend(piece);
                continuing = true;
            } else {
                logical.extend(piece);
                entries.push(std::mem::take(&mut logical));
                continuing = false;
            }
            physical.clear();
        } else {
            physical.push(c);
        }
    }
    if continuing && !logical.is_empty() {
        entries.push(logical);
    }
    for line in &entries {
        let mut start = 0;
        while start < line.len() && matches!(line[start], ' ' | '\t' | '\u{c}') {
            start += 1;
        }
        if start >= line.len() || matches!(line[start], '#' | '!') {
            continue;
        }
        let mut key_len = start;
        let mut value_start = line.len();
        let mut has_sep = false;
        let mut preceding_backslash = false;
        while key_len < line.len() {
            let c = line[key_len];
            if (c == '=' || c == ':') && !preceding_backslash {
                value_start = key_len + 1;
                has_sep = true;
                break;
            } else if matches!(c, ' ' | '\t' | '\u{c}') && !preceding_backslash {
                value_start = key_len + 1;
                break;
            }
            preceding_backslash = c == '\\' && !preceding_backslash;
            key_len += 1;
        }
        while value_start < line.len() {
            let c = line[value_start];
            if !matches!(c, ' ' | '\t' | '\u{c}') {
                if !has_sep && (c == '=' || c == ':') {
                    has_sep = true;
                } else {
                    break;
                }
            }
            value_start += 1;
        }
        let (Some(key), Some(value)) = (
            unescape(&line[start..key_len]),
            unescape(&line[value_start..]),
        ) else {
            return false;
        };
        if key == "eula" {
            agreed = value.eq_ignore_ascii_case("true");
        }
    }
    agreed
}

/// Writes eula.txt as vanilla's server expects it, once the player agreed in the launcher.
pub fn agree_eula(folder: &Path) -> Result<(), String> {
    agree_eula_in(folder, &game_home(), &data_dir())
}

fn agree_eula_in(folder: &Path, game_home: &Path, data: &Path) -> Result<(), String> {
    // Before the folder is made or anything written in it.
    crate::instances::refuse_server_path_in(folder, game_home, data)?;
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let text = "#By changing the setting below to TRUE you are indicating your agreement to our EULA (https://aka.ms/MinecraftEULA).\neula=true\n";
    fs::write(folder.join("eula.txt"), text).map_err(|e| e.to_string())
}

// ----- Shared steps for the front ends -----------------------------------------------------------

/// A requested installed version, or the launcher's default Nightly resolution.
pub fn resolve_version(requested: Option<&str>) -> Result<String, String> {
    let installed = installed();
    if let Some(tag) = requested {
        return installed
            .iter()
            .find(|t| *t == tag)
            .cloned()
            .ok_or_else(|| format!("{tag} is not installed."));
    }
    let settings = Settings::load();
    crate::nightly::latest_for(&installed, settings.selected.as_deref())
        .ok_or_else(no_version_installed)
}

/// What a command that needs an installed version says when there is none: the way to get one.
pub fn no_version_installed() -> String {
    use crate::i18n::tr;
    format!(
        "{} {}",
        tr("No version is installed yet."),
        tr("Run `horizon-launcher install latest` to get one.")
    )
}

/// Removes an installed version unless an instance or program uses it. Refreshes the compatibility
/// selection if it pointed at the removed build.
pub fn remove_version(tag: &str) -> Result<(), String> {
    remove(tag)?;
    crate::storage::eviction::request_cleanup();
    // The version is gone either way: a failed selection refresh must not
    // report the completed removal as a failure (a stale pick naming the tag
    // resolves through the installed fallbacks).
    if let Err(e) = refresh_selection_after_removal(tag) {
        eprintln!("Removed {tag}, but the selection could not be refreshed: {e}");
    }
    Ok(())
}

fn refresh_selection_after_removal(tag: &str) -> Result<(), String> {
    Settings::edit_selection(None, |settings| {
        if ![settings.selected.as_deref(), settings.following.as_deref()].contains(&Some(tag)) {
            return false;
        }
        let newest = crate::nightly::latest_for(&installed(), None);
        settings.selected = newest.clone();
        settings.following = newest;
        true
    })
}

/// How many of the newest managed versions of each kind stay installed by default.
const KEEP_NEWEST: usize = 2;

/// Only Nightlies installed by an update may be removed automatically. Absence of this marker
/// means a manual install or a version from an older launcher whose origin is unknown.
const AUTO_INSTALLED: &str = ".auto-installed";

pub(crate) fn auto_installed(tag: &str) -> bool {
    version_dir(tag).join(AUTO_INSTALLED).is_file()
}

pub fn mark_auto_installed(tag: &str) -> Result<(), String> {
    let dir = version_dir(tag);
    if !dir.join(COMPLETE).is_file() {
        return Err(format!("{tag} is not installed."));
    }
    fs::write(dir.join(AUTO_INSTALLED), "").map_err(|e| e.to_string())
}

/// Keep the newest releases and automatically installed Nightlies separately. Manual and legacy
/// Nightlies are outside the quota. Instance versions stay protected.
fn stale_versions(
    installed: &[String],
    keep: usize,
    protected: &[String],
    auto: impl Fn(&str) -> bool,
) -> Vec<String> {
    let (mut releases, mut nightlies) = (0, 0);
    installed
        .iter()
        .filter(|t| {
            if is_game_tag(t) {
                releases += 1;
                releases > keep
            } else if crate::nightly::date_of(t).is_some() && auto(t) {
                nightlies += 1;
                nightlies > keep
            } else {
                false
            }
        })
        .filter(|t| !protected.contains(t))
        .cloned()
        .collect()
}

/// Whether a running program was started from the version's folder: the game and a server take
/// their program and `--resources` from it. Windows refuses to delete a running program's files,
/// so there the delete itself fails. A listing we cannot read — `ps` missing, failing, or
/// answering something else — counts as running: a removal is the wrong place to guess.
#[cfg(unix)]
pub(crate) fn in_use(tag: &str) -> bool {
    let folder = format!("{}/", version_dir(tag).display());
    // A client started as `./horizon-client` from its own folder names no absolute path, and its
    // relative `--resources` names the folder by its last component only (#18393 review).
    let named = format!("{tag}/");
    Command::new("ps")
        .args(["-A", "-ww", "-o", "args="])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_none_or(|out| {
            let listing = String::from_utf8_lossy(&out.stdout);
            listing.contains(&folder) || listing.contains(&named)
        })
}

#[cfg(windows)]
pub(crate) fn in_use(tag: &str) -> bool {
    crate::windows_runtime::in_use(&version_dir(tag))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn in_use(_tag: &str) -> bool {
    false
}

/// Deletes the release versions nothing needs after an install or update, unless the player
/// turned that off, keeping the just-installed version, the newest few, and the builds in use.
/// Failed removals are logged. Returns the versions deleted.
pub fn prune_old_versions(just_installed: &str) -> Vec<String> {
    let Ok(settings) = Settings::load_checked() else {
        return Vec::new();
    };
    if !settings.auto_prune() {
        return Vec::new();
    }
    let installed = installed();
    let mut protected = match crate::instances::protected_versions(&installed, &settings) {
        Ok(protected) => protected,
        Err(e) => {
            eprintln!("Could not check instance versions before pruning: {e}");
            return Vec::new();
        }
    };
    protected.push(just_installed.to_owned());
    prune_versions(stale_versions(
        &installed,
        settings.keep_newest(),
        &protected,
        auto_installed,
    ))
}

fn prune_versions(candidates: Vec<String>) -> Vec<String> {
    let mut gone = Vec::new();
    for tag in candidates {
        if crate::native_mods::resource_dependents(&tag) {
            eprintln!("Keeping old version {tag}: a native build uses its resources.");
            continue;
        }
        if in_use(&tag) {
            eprintln!("Keeping old version {tag}: the game is running from it.");
            continue;
        }
        match remove(&tag) {
            Ok(()) => {
                eprintln!("Removed old version {tag}.");
                gone.push(tag);
            }
            Err(e) => eprintln!("Could not remove old version {tag}: {e}"),
        }
    }
    gone
}

/// The Minecraft folder to prepare from: the one given, the one chosen in the launcher, or the
/// official launcher's default. It may be absent when imported files can be reused.
pub fn minecraft_dir(requested: Option<PathBuf>) -> Result<PathBuf, String> {
    Ok(requested
        .or(Settings::load().minecraft_dir)
        .or_else(default_minecraft_dir)
        .unwrap_or_else(|| prepare::artifacts::minecraft_dir(None)))
}

/// The server folder: the one given, the one chosen in the launcher, or `server/` in the data folder.
pub fn server_dir(requested: Option<PathBuf>) -> PathBuf {
    requested
        .or(Settings::load().server_dir)
        .unwrap_or_else(|| data_dir().join("server"))
}

/// Why `tag` can't run or be built on yet ([`ready`]).
#[derive(Debug, PartialEq, Eq)]
pub enum NotReady {
    /// A native build whose base version isn't installed: the words to show.
    Reinstall(String),
    /// This version, `tag`'s own or a native build's base, is installed but not prepared.
    Unprepared(String),
}

impl From<NotReady> for String {
    fn from(not: NotReady) -> Self {
        match not {
            NotReady::Reinstall(error) => error,
            NotReady::Unprepared(tag) => prepare_hint(&tag),
        }
    }
}

/// What the command line says when `tag` (a version that is prepared itself, never a native
/// build) is not prepared. The window prepares it instead (#18659).
pub fn prepare_hint(tag: &str) -> String {
    format!(
        "{tag} is not prepared yet. Prepare it first: `horizon-launcher prepare --version {tag}` \
         uses your own Minecraft {v}, or downloads it from Mojang for the signed-in account \
         that owns it.",
        v = game_version(tag)
    )
}

/// Whether `tag` is prepared, with the run-time reports it needs completed when another copy has
/// them; else why not, naming the version to prepare.
pub fn ready(tag: &str) -> Result<(), NotReady> {
    let about = crate::native_mods::about(tag);
    if let Some(about) = &about {
        if !version_dir(&about.base).join(COMPLETE).is_file() {
            return Err(NotReady::Reinstall(crate::i18n::trf(
                "This native build needs its base version {base}; reinstall it.",
                &[("base", &about.base)],
            )));
        }
    }
    let tag = about.as_ref().map_or(tag, |about| about.base.as_str());
    // Before the check: a damaged report it cannot replace makes the version unprepared.
    complete_reports(&versions_dir(), tag);
    if check_prepared(tag) {
        Ok(())
    } else {
        Err(NotReady::Unprepared(tag.to_owned()))
    }
}

/// [`ready`], its refusal as the command line words it.
pub fn need_prepared(tag: &str) -> Result<(), String> {
    ready(tag).map_err(String::from)
}

/// The client's command, once the owner gate lets it start and its resources are prepared. Past
/// the gate, a sign-in that can't be renewed (no network, expired) still lets the game start,
/// offline.
pub fn client(tag: &str) -> Result<Command, String> {
    client_as(tag, None)
}

/// [`client`] with the account to recheck once the game runs ([`client_as_with_recheck`]).
pub fn client_with_recheck(tag: &str) -> Result<(Command, Option<String>), String> {
    client_as_with_recheck(tag, None)
}

/// What the command line adds to a refusal to play for want of an account.
pub const SIGN_IN_HINT: &str = "Sign in with `horizon-launcher account sign-in`.";

/// Start the game straight into a friend's world: `--server friend:CODE`.
pub fn join_friend(cmd: &mut Command, code: &str) -> Result<(), String> {
    horizon_friends::invite::parse_detailed(code).map_err(|e| e.to_string())?;
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    cmd.arg("--server")
        .arg(format!("{}{code}", horizon_friends::ADDRESS_PREFIX));
    Ok(())
}

/// The dedicated server's command in `folder`, once prepared and the EULA is agreed to.
pub fn server(tag: &str, folder: &Path, accept_eula: bool) -> Result<Command, String> {
    // Before the folder is made, the EULA written, or anything else touched.
    crate::instances::refuse_server_path_in(folder, &game_home(), &data_dir())?;
    if let Some(error) = game_architecture_launch_error(tag) {
        return Err(error);
    }
    need_prepared(tag)?;
    if accept_eula {
        agree_eula(folder)?;
    }
    if !eula_agreed(folder) {
        return Err("Running a server needs your agreement to the Minecraft EULA (https://aka.ms/MinecraftEULA). Accept it to continue.".into());
    }
    fs::create_dir_all(folder)
        .map_err(|e| format!("{}: {e}", plain(folder.to_path_buf()).display()))?;
    let folder = std::path::absolute(folder)
        .map_err(|e| format!("{}: {e}", plain(folder.to_path_buf()).display()))?;
    server_command(tag, &folder)
}

mod release_selection;

/// One release's notes: the tag given, or the newest.
pub fn release_notes(tag: Option<&str>) -> Result<Release, String> {
    let releases = releases()?;
    match tag {
        Some(tag) => release_selection::by_tag(&releases, tag)
            .cloned()
            .ok_or_else(|| format!("No Horizon release is tagged {tag}.")),
        None => releases
            .into_iter()
            .next()
            .ok_or_else(|| "No release is published yet.".into()),
    }
}

/// A process whose output is kept: the last `LOG_KEEP` lines, and its result once it ends.
pub struct Logged {
    pub running: Running,
    pub log: Arc<Mutex<KeptLog>>,
    pub exit: Arc<Mutex<Option<Result<(), String>>>>,
}

pub const LOG_KEEP: usize = 2000;

/// The last `LOG_KEEP` lines, and how many there have been.
#[derive(Default)]
pub struct KeptLog {
    lines: std::collections::VecDeque<String>,
    seen: usize,
}

impl KeptLog {
    fn push(&mut self, line: String) {
        self.lines.push_back(line);
        self.seen += 1;
        if self.lines.len() > LOG_KEEP {
            self.lines.pop_front();
        }
    }

    /// How many lines there have been: what [`Self::since`] takes to give the later ones.
    pub fn seen(&self) -> usize {
        self.seen
    }

    pub fn tail(&self, lines: usize) -> Vec<String> {
        let skip = self.lines.len().saturating_sub(lines);
        self.lines.iter().skip(skip).cloned().collect()
    }

    /// The lines after the `seen`th, as far as they are kept. The number of lines kept doesn't tell them
    /// apart: it stays the same once older ones go.
    pub fn since(&self, seen: usize) -> Vec<String> {
        self.tail(self.seen.saturating_sub(seen))
    }
}

impl Logged {
    pub fn start(job: Job, cmd: Command) -> Result<Self, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let running = spawn(job, cmd, tx)?;
        let log = Arc::new(Mutex::new(KeptLog::default()));
        let exit = Arc::new(Mutex::new(None));
        let (l, e) = (log.clone(), exit.clone());
        std::thread::spawn(move || {
            for msg in rx {
                match msg {
                    Msg::Line(_, line) => {
                        l.lock().unwrap_or_else(|e| e.into_inner()).push(line);
                    }
                    Msg::Exit(_, result) => {
                        *e.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(result.map_err(String::from))
                    }
                    _ => {}
                }
            }
        });
        Ok(Self { running, log, exit })
    }

    pub fn finished(&self) -> Option<Result<(), String>> {
        self.exit.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn tail(&self, lines: usize) -> Vec<String> {
        self.log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tail(lines)
    }

    pub fn wait(&self) -> Result<(), String> {
        loop {
            if let Some(result) = self.finished() {
                return result;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// Asks a server to stop, and kills it if it has not after `grace`.
    pub fn stop(&mut self, grace: std::time::Duration) {
        self.running.send("stop");
        let start = std::time::Instant::now();
        while self.finished().is_none() && start.elapsed() < grace {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if self.finished().is_none() {
            self.running.kill();
        }
    }
}

// ----- Updates -----------------------------------------------------------------------------------

/// What a check found: a Horizon build newer than every installed one, and a newer launcher.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Updates {
    pub horizon: Option<Release>,
    pub launcher: Option<Release>,
    /// Why the launcher's own releases could not be read: the window says so instead of calling a
    /// launcher it never heard about up to date.
    pub launcher_error: Option<String>,
}

/// The newest installable game release, skipping pre-releases.
fn latest_installable_update(releases: &[Release]) -> Option<&Release> {
    releases.iter().find(|r| r.asset.is_some() && !r.prerelease)
}

/// Nightlies of the same date keep their signed catalog order when both are listed.
fn compare_catalog_versions(a: &str, b: &str, releases: &[Release]) -> std::cmp::Ordering {
    let by_version = compare_versions(a, b);
    if !by_version.is_eq() || a == b {
        return by_version;
    }
    let rank = |tag: &str| {
        releases
            .iter()
            .position(|release| release.nightly.is_some() && release.tag == tag)
    };
    rank(a).zip(rank(b)).map_or(by_version, |(a, b)| b.cmp(&a))
}

/// The current installable Nightly or release, if it isn't installed and no installed version
/// is newer. Keep the full catalog here so an unavailable same-day build still orders updates.
pub fn horizon_update(releases: &[Release], installed: &[String]) -> Option<Release> {
    let newest = latest_installable_update(releases)?;
    let newer = !installed.contains(&newest.tag)
        && installed
            .iter()
            .all(|t| compare_catalog_versions(&newest.tag, t, releases).is_ge());
    newer.then(|| newest.clone())
}

/// The newest launcher release with an archive for this platform, if newer than this launcher
/// ([`own_tag`]: a launcher from before 0.2 takes any `launcher@` release).
pub fn launcher_update(releases: &[Release]) -> Option<Release> {
    launcher_update_from(releases, &own_tag())
}

fn launcher_update_from(releases: &[Release], own: &str) -> Option<Release> {
    releases
        .iter()
        .find(|r| r.asset.is_some())
        .filter(|r| compare_launcher_versions(&r.tag, own).is_gt())
        .cloned()
}

/// Load the game's release list and both update kinds from the same snapshot. A list error
/// reaches both.
/// `fresh`: the bases are asked now, never the list read in the last [`FRESH`] (the Versions
/// page's Refresh). Links and the minimum version follow every verified list.
pub fn releases_and_updates(
    fresh: bool,
    on_releases: impl FnOnce(Result<(Vec<Release>, Links), String>),
) -> Result<Updates, String> {
    releases_and_updates_with(
        || release_list_with(fresh),
        installed,
        |_| launcher_releases(),
        on_releases,
    )
}

fn releases_and_updates_with(
    load: impl FnOnce() -> Result<crate::dist::Snapshot, String>,
    installed: impl FnOnce() -> Vec<String>,
    launchers: impl FnOnce(&horizon_release_sign::dist::Releases) -> Result<Vec<Release>, String>,
    on_releases: impl FnOnce(Result<(Vec<Release>, Links), String>),
) -> Result<Updates, String> {
    let snapshot = load();
    let list = match snapshot
        .as_ref()
        .map_err(String::clone)
        .and_then(|s| s.releases())
    {
        Ok(found) => found,
        Err(e) => {
            on_releases(Err(e.clone()));
            return Err(e);
        }
    };
    let releases = game_releases(list);
    let installed_versions = installed();
    let horizon = horizon_update(&releases, &installed_versions)
        .or_else(|| architecture_update(&releases, &installed_versions));
    on_releases(Ok((releases, list_links(list))));
    let (launcher, launcher_error) = match launchers(list) {
        Ok(launcher_releases) => (launcher_update(&launcher_releases), None),
        Err(e) => (None, Some(e)),
    };
    Ok(Updates {
        horizon,
        launcher,
        launcher_error,
    })
}

/// If the selected installed game has the wrong architecture, offer the same release again so
/// the preference also applies when there is no newer game version.
fn architecture_update(releases: &[Release], installed: &[String]) -> Option<Release> {
    if !can_choose_game_architecture() {
        return None;
    }
    let settings = Settings::load();
    let tag = crate::instances::selected_with(&settings)
        .installed_version(installed, settings.selected.as_deref())?;
    if !is_game_tag(&tag) {
        return None;
    }
    let release = releases.iter().find(|release| release.tag == tag)?;
    needs_game_architecture_install(&tag, release).then(|| release.clone())
}

/// A release-list check for both kinds of update.
pub fn check_updates() -> Result<Updates, String> {
    releases_and_updates(false, |_| {})
}

mod update_selection;
pub use update_selection::{select_after_update, selection_after_install, InstallCause};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    Select,
    Update,
    DownloadOnly,
}

/// Installs `tag` (or with "latest" the newest release, pre-releases left out).
pub fn install_tag(tag: &str, mode: InstallMode, progress: impl Fn(f32)) -> Result<String, String> {
    install_tag_with(
        tag,
        mode,
        || Ok([releases()?, release_selection::snapshot(tag)?].concat()),
        |release| install(release, progress),
    )
}

fn install_tag_with(
    tag: &str,
    mode: InstallMode,
    releases: impl FnOnce() -> Result<Vec<Release>, String>,
    download: impl FnOnce(&Release) -> Result<(), String>,
) -> Result<String, String> {
    let as_update = mode == InstallMode::Update;
    let target = if mode != InstallMode::Select {
        None
    } else {
        let settings = Settings::load_checked()?;
        let id = settings
            .instance
            .clone()
            .unwrap_or_else(|| crate::instances::selected_with(&settings).id);
        Some(crate::instances::manual_install_target(id)?)
    };
    let releases = releases()?;
    let release = if tag == "latest" {
        latest_installable_update(&releases).ok_or_else(|| crate::refusals::no_build(None))?
    } else {
        release_selection::by_tag(&releases, tag)
            .ok_or_else(|| format!("No Horizon release is tagged {tag}."))?
    };
    if release.asset.is_none() {
        if release.withdrawn {
            return Err(crate::refusals::withdrawn());
        }
        return Err(crate::refusals::no_build(Some(&release.tag)));
    }
    let before = installed();
    let downgrade = nightly_downgrade(release, &releases, &before);
    if let Some(warning) = &downgrade {
        eprintln!("{warning}");
    }
    download(release)?;
    if mode == InstallMode::DownloadOnly {
        return Ok(release.tag.clone());
    }
    if as_update && release.nightly.is_some() {
        if let Err(e) = mark_auto_installed(&release.tag) {
            eprintln!("Could not mark updated Nightly {}: {e}", release.tag);
        }
    }
    if as_update {
        // A rollback keeps the selection, but still needs readable settings before cleanup.
        Settings::edit_selection(Some(&before), |settings| {
            downgrade.is_none()
                && settings.apply_install(
                    &release.tag,
                    &before,
                    &installed(),
                    InstallCause {
                        update: true,
                        instance: None,
                    },
                )
        })?;
    } else if let Some(target) = target {
        crate::instances::finish_manual_install(&target, &release.tag)?;
    }
    if as_update && release.nightly.is_some() {
        crate::nightly::after_update(&release.tag);
    }
    prune_old_versions(&release.tag);
    Ok(release.tag.clone())
}

/// A warning when `release` is a Nightly older than a Nightly already installed: a rollback, which is
/// allowed, but never what an update should do silently (an older build served as the current one
/// shows its own date, since that date is signed). None otherwise.
pub fn nightly_downgrade(
    release: &Release,
    releases: &[Release],
    installed: &[String],
) -> Option<String> {
    release.nightly.as_ref()?;
    let newest = installed
        .iter()
        .filter(|v| crate::nightly::date_of(v).is_some())
        .filter(|v| compare_catalog_versions(&release.tag, v, releases).is_lt())
        .max_by(|a, b| compare_catalog_versions(a, b, releases))?;
    Some(crate::i18n::trf(
        "{tag} is older than {newest}, which is installed: installing it as a rollback. The selection \
         only moves to it when you pick it.",
        &[("tag", &release.tag), ("newest", newest)],
    ))
}

/// The launcher's own path, read once at start: after a self-update the running file is gone.
pub fn exe_path() -> &'static Path {
    &started_from().0
}

/// [`exe_path`] and the file that was there at start ([`file_id`]).
fn started_from() -> &'static (PathBuf, Option<(u64, u64)>) {
    static EXE: std::sync::OnceLock<(PathBuf, Option<(u64, u64)>)> = std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        #[cfg(target_os = "android")]
        let exe = crate::android::program();
        #[cfg(not(target_os = "android"))]
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(LAUNCHER_BINARY));
        let id = file_id(&exe);
        (exe, id)
    })
}

/// A file's device and inode; None when it can't be read, and on Windows.
fn file_id(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Whether another launcher was put in this one's place on macOS while it runs (an update from
/// another window or the terminal, or Horizon.app replaced by hand). Keychain then refuses this
/// process a new sign-in, because its code isn't what is on disk (#27130).
pub fn replaced_while_running() -> bool {
    let (exe, started) = started_from();
    cfg!(target_os = "macos") && replaced(exe, *started)
}

/// A file that is gone doesn't count: a restart couldn't start it.
fn replaced(exe: &Path, started: Option<(u64, u64)>) -> bool {
    matches!((started, file_id(exe)), (Some(then), Some(now)) if then != now)
}

/// The AppImage this launcher runs from, when it does: the runtime sets `$APPIMAGE` to the file it
/// mounted and `$APPDIR` to the mount, while [`exe_path`] then names a copy inside that read-only
/// mount, gone with it. Updating and restarting work on this file, and the menu entry, shortcuts and
/// agent configurations start it.
pub fn appimage_path() -> Option<PathBuf> {
    appimage_path_in(
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::var_os("APPDIR").as_deref(),
        exe_path(),
    )
}

/// `$APPIMAGE`, if it names a file still there and this binary runs from inside `$APPDIR`. Both
/// variables reach every child of an AppImage: a launcher a different AppImage's program started
/// must never take that program's file for its own (an update would overwrite it).
fn appimage_path_in(
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
    exe: &Path,
) -> Option<PathBuf> {
    let appdir = Path::new(appdir?);
    if !appdir.is_absolute() || !exe.starts_with(appdir) {
        return None;
    }
    appimage
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
}

/// The file a self-update replaces and a restart starts: the AppImage when the launcher runs from
/// one, the binary this process started from otherwise.
pub fn update_target() -> PathBuf {
    appimage_path().unwrap_or_else(|| exe_path().to_path_buf())
}

/// The launcher archive this build installs from: the AppImage's when it runs from one (a `.tar.gz`
/// binary would be written inside the read-only mount), this platform's otherwise.
pub fn launcher_asset() -> Option<&'static str> {
    launcher_asset_running_from(appimage_path().is_some())
}

fn launcher_asset_running_from(appimage: bool) -> Option<&'static str> {
    if appimage {
        LAUNCHER_APPIMAGE_ASSET
    } else {
        LAUNCHER_ASSET
    }
}

/// Development builds and `HORIZON_LAUNCHER_NO_SELF_UPDATE` never replace themselves.
pub fn self_update_allowed() -> bool {
    !cfg!(debug_assertions) && std::env::var_os("HORIZON_LAUNCHER_NO_SELF_UPDATE").is_none()
}

/// The version in `horizon-launcher --version`'s output (`horizon-launcher 0.1.5`).
fn parse_version_output(out: &str) -> Option<&str> {
    out.trim()
        .strip_prefix("horizon-launcher ")
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// The version of the launcher binary now at `path`, which is not this process's once another
/// update (the command line, another window) has replaced the file. It waits for the answer
/// however long it takes: an update that couldn't read a newer launcher in place would put an
/// older one over it.
pub(crate) fn installed_launcher_version(path: &Path) -> Option<String> {
    let mut cmd = crate::process::command(path);
    crate::update_handoff::handoff_env(&mut cmd, false)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let out = cmd.output().ok()?;
    parse_version_output(&String::from_utf8_lossy(&out.stdout)).map(String::from)
}

/// [`installed_launcher_version`] for a file that must prove it is a launcher (the mirror bridge,
/// which refuses whatever doesn't answer). Only a run that ends within `limit` and succeeds
/// answers: one still running then is killed and reaped, and neither it nor a failed run counts,
/// whatever it printed. The limit covers that process only: a process it started may outlive
/// this call. A run that succeeded gets at least `grace` to hand its output over.
pub(crate) fn launcher_version_within(
    path: &Path,
    limit: std::time::Duration,
    grace: std::time::Duration,
) -> Option<String> {
    use std::time::{Duration, Instant};
    let mut cmd = crate::process::command(path);
    crate::update_handoff::handoff_env(&mut cmd, false)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + limit;
    let stdout = child.stdout.take()?;
    // Read beside the wait: output larger than the pipe holds would otherwise keep it running.
    let (sent, read) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.take(4096).read_to_end(&mut out);
        let _ = sent.send(out);
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    // A run that ended just before the limit still gets a moment to hand its output over. A
    // process it started that holds the output doesn't hold this call any longer than that.
    let left = deadline.saturating_duration_since(Instant::now());
    let out = read.recv_timeout(left.max(grace)).ok()?;
    parse_version_output(&String::from_utf8_lossy(&out)).map(String::from)
}

/// Puts `new` at `exe`, the path this launcher started from. The running process keeps its
/// file (unlinked) and works on. Unix only: `self_replace` asks the system where the running
/// binary is, and Linux answers "<path> (deleted)" once the file has been replaced, so a second
/// update in the same run failed with "No such file or directory". `before_swap` sees the copy
/// that is about to take `exe`'s place, last thing before it does; an error stops the update there.
#[cfg(unix)]
fn replace_binary(new: &Path, exe: &Path, before_swap: SwapCheck) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = exe.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "the launcher has no folder")
    })?;
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    let temp = dir.join(format!(".{}", copy_name(&name)));
    let mode = fs::metadata(exe).map_or(0o755, |m| m.permissions().mode() | 0o111);
    copy_to_new(new, &temp)?;
    let result = fs::set_permissions(&temp, fs::Permissions::from_mode(mode))
        .and_then(|_| before_swap(&temp))
        .and_then(|_| fs::rename(&temp, exe));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Windows keeps a running binary from being written or deleted but lets it be renamed: the
/// running one steps aside to `<name>.old-<pid>-<n>` in its folder, the new one takes its path,
/// and a later start removes the old file (`remove_replaced_binaries`). The `self_replace` crate
/// did this by copying the launcher under a random hidden name and starting that copy to delete
/// the original through a hidden `cmd.exe`, which Microsoft Defender quarantines as
/// Trojan:Script/Wacatac (#3175). `before_swap` as on Unix: before the running one steps aside.
#[cfg(not(unix))]
fn replace_binary(new: &Path, exe: &Path, before_swap: SwapCheck) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU32, Ordering};
    // A second update in the same run moves the first one's binary aside too.
    static MOVED: AtomicU32 = AtomicU32::new(0);
    let dir = exe.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "the launcher has no folder")
    })?;
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    let pid = std::process::id();
    let temp = dir.join(copy_name(&name));
    let old = dir.join(format!(
        "{name}.old-{pid}-{}",
        MOVED.fetch_add(1, Ordering::Relaxed)
    ));
    copy_to_new(new, &temp)?;
    if let Err(e) = before_swap(&temp) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    match fs::rename(exe, &old) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
        _ => {}
    }
    if let Err(e) = fs::rename(&temp, exe) {
        let _ = fs::remove_file(&temp);
        return Err(match fs::rename(&old, exe) {
            Ok(()) => e,
            Err(restore) => not_put_back(e, &old, exe, &restore),
        });
    }
    Ok(())
}

/// What [`replace_binary`] does with the copy about to take the launcher's place.
type SwapCheck<'a> = &'a dyn Fn(&Path) -> std::io::Result<()>;

/// The name of the copy that takes `name`'s place, new for each attempt: this process's id and
/// the time (`<name>.update-<pid>-<nanoseconds>`), so a copy a killed update left behind never
/// stands in the way.
fn copy_name(name: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{name}.update-{}-{now}", std::process::id())
}

/// Copies `new` to `temp`, a new file: anything already at `temp`, a link included, is refused
/// and left as it is, never followed or written through.
fn copy_to_new(new: &Path, temp: &Path) -> std::io::Result<()> {
    let mut from = fs::File::open(new)?;
    let mut to = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)?;
    if let Err(e) = std::io::copy(&mut from, &mut to) {
        drop(to);
        let _ = fs::remove_file(temp);
        return Err(e);
    }
    Ok(())
}

/// The new launcher didn't take `exe`'s place, and the old one, moved aside to `old`, couldn't be
/// put back either: both errors, and where the old launcher is, so a player or support can rename
/// it back. It stays there: nothing removes it while `exe` is missing.
#[cfg_attr(unix, allow(dead_code))]
fn not_put_back(
    e: std::io::Error,
    old: &Path,
    exe: &Path,
    restore: &std::io::Error,
) -> std::io::Error {
    std::io::Error::new(
        e.kind(),
        format!(
            "{e}. Putting the old launcher back also failed ({restore}): it is {}; rename it to \
             {} to use it again.",
            old.display(),
            exe.display()
        ),
    )
}

/// The file every launcher locks to replace the launcher at `target` ([`lock_update`]): beside
/// what is replaced (the `.app` bundle on macOS, else the file), so launchers of either version
/// lock the same one.
pub(crate) fn update_lock_file(target: &Path) -> PathBuf {
    let place = app_bundle(target).unwrap_or(target);
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    place.with_file_name(format!("{name}.lock"))
}

/// Locks `lock` for one replacement, waiting while another launcher holds it. Reading the version
/// in place, replacing it and putting the old one back after a failure happen under it, and the
/// startup cleanup ([`remove_replaced_binaries`]) takes it too. Two windows that staged the same
/// release and closed then go one after the other: the second reads the version the first put in
/// and changes nothing. Released when the file is dropped.
pub(crate) fn lock_update(lock: &Path) -> Result<fs::File, String> {
    fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|e| format!("Could not lock {}: {e}", lock.display()))
}

/// Deletes the binaries earlier self-updates moved aside (`replace_binary`), and the copies of an
/// update that stopped before its new binary took its place (`<name>.update-<pid>-<nanoseconds>`,
/// or `<name>.update-<pid>` from older launchers). The one the
/// launcher just restarted from is still exiting, so this keeps trying for a few seconds in the
/// background; one that stays in use (another launcher window) goes on a later start.
#[cfg(windows)]
pub fn remove_replaced_binaries() {
    let exe = exe_path();
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) else {
        return;
    };
    let dir = dir.to_path_buf();
    let name = name.to_string_lossy().into_owned();
    let lock = update_lock_file(exe);
    std::thread::spawn(move || {
        for _ in 0..10 {
            if remove_replaced_once(&dir, &name, std::process::id(), &lock) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

/// Suffixes written by Windows setup and self-update beside the launcher executable:
/// `.update-<pid>`, `.update-<pid>-<nanoseconds>` ([`copy_name`]) and `.old-<pid>-<n>`.
pub(crate) fn is_windows_update_copy(suffix: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let pair = |s: &str| {
        s.split_once('-')
            .is_some_and(|(pid, n)| number(pid) && number(n))
    };
    suffix
        .strip_prefix(".update-")
        .is_some_and(|s| number(s) || pair(s))
        || suffix.strip_prefix(".old-").is_some_and(pair)
}

/// One pass of [`remove_replaced_binaries`]: true when nothing is left. Nothing goes while a
/// launcher holds the update lock, whose `.update-` copy and the `.old-` file it would put
/// back after a failure are in use.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn remove_replaced_once(dir: &Path, name: &str, own_pid: u32, lock: &Path) -> bool {
    let Ok(lock) = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)
    else {
        return false;
    };
    if lock.try_lock().is_err() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    let own = format!("{name}.update-{own_pid}");
    // This process's copies: `<own>` and, one per attempt, `<own>-<nanoseconds>` ([`copy_name`]).
    let is_own = |file: &str| {
        file.strip_prefix(&own)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    };
    let mut left = false;
    for entry in entries.flatten() {
        let file = entry.file_name();
        let file = file.to_string_lossy();
        if !is_own(&file) && file.strip_prefix(name).is_some_and(is_windows_update_copy) {
            left |= fs::remove_file(entry.path()).is_err();
        }
    }
    !left
}

/// The app bundle the launcher runs from (`…/Horizon.app` for `…/Horizon.app/Contents/MacOS/
/// horizon-launcher`), or None for a bare binary, as launchers before the .app shipped.
pub fn app_bundle(exe: &Path) -> Option<&Path> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app")
        .then_some(app)
}

/// Finds the first `*.app` folder under `dir`.
fn find_app(dir: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.extension().is_some_and(|e| e == "app") {
                return Some(path);
            }
            if let Some(found) = find_app(&path) {
                return Some(found);
            }
        }
    }
    None
}

/// Puts a verified app bundle in place, retaining old bundles until no process uses them.
#[cfg(target_os = "macos")]
fn replace_bundle(new: &Path, app: &Path) -> Result<(), String> {
    crate::mac_update::replace_bundle(new, app)
}

/// Retired macOS launchers are removed only once their executable is no longer in use.
/// The GUI runs this on a worker after its first frame; CLI and MCP run it before their command.
pub fn cleanup_launcher_updates() {
    #[cfg(target_os = "macos")]
    if let Some(app) = app_bundle(exe_path()) {
        crate::mac_update::cleanup(app);
    }
}

#[cfg(not(target_os = "macos"))]
fn replace_bundle(_new: &Path, _app: &Path) -> Result<(), String> {
    Err("App bundles are a macOS thing.".into())
}

/// A launcher release downloaded and checked against its signed SHA256SUMS, waiting to take this
/// launcher's place: the new AppImage, `.app` bundle or binary, in a stage folder of its own inside
/// [`update_work_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Staged {
    pub tag: String,
    pub payload: PathBuf,
    /// The signed SHA-256 of the archive beside it, checked again just before it goes in
    /// ([`place_checked`]).
    pub sha256: String,
}

/// Where launcher updates are downloaded and unpacked before one takes this launcher's place. Each
/// has its own folder in here, `<pid>-<nonce>`, named after the process that made it, because a
/// stage waits there until its window closes and other launchers stage updates meanwhile.
pub fn update_work_dir() -> PathBuf {
    data_dir().join(".launcher-update")
}

/// How long a stage whose process has gone is kept: the installer may still be working from it.
/// The window marks it when it hands it over ([`PendingUpdate::hand_over`]), so this counts from there.
const STAGE_GRACE: std::time::Duration = std::time::Duration::from_secs(60 * 60);
const HANDED_OVER: &str = "handed-over";
const UNPACKED: &str = "unpacked";
/// The archive's name in a stage says how to open it, in the installer too.
static ARCHIVE_ENDINGS: [&str; 3] = [".tar.gz", ".AppImage", ".zip"];

fn archive_name(url: &str) -> String {
    let ending = ARCHIVE_ENDINGS
        .iter()
        .find(|ending| url.ends_with(**ending))
        .unwrap_or(&".zip");
    format!("download{ending}")
}

/// The process that made the stage folder called `name`; None for any other name.
fn stage_owner(name: &str) -> Option<u32> {
    let (pid, nonce) = name.split_once('-')?;
    if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    pid.parse().ok()
}

pub(crate) fn new_stage_folder(work: &Path) -> Result<PathBuf, String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let nonce: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let stage = work.join(format!("{}-{nonce}", std::process::id()));
    fs::create_dir_all(work).map_err(|e| e.to_string())?;
    fs::create_dir(&stage).map_err(|e| e.to_string())?;
    Ok(stage)
}

/// The stage folder directly under `work` that holds `payload`. None for a path anywhere else,
/// which is not an update a launcher staged, and which nothing may delete or install.
pub fn stage_folder(work: &Path, payload: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut inside = payload.strip_prefix(work).ok()?.components();
    let Component::Normal(name) = inside.next()? else {
        return None;
    };
    stage_owner(name.to_str()?)?;
    let rest: Vec<_> = inside.collect();
    (!rest.is_empty() && rest.iter().all(|c| matches!(c, Component::Normal(_))))
        .then(|| work.join(name))
}

/// Removes the stage holding `payload`, and only that one.
pub fn remove_stage(work: &Path, payload: &Path) {
    if let Some(stage) = stage_folder(work, payload) {
        let _ = fs::remove_dir_all(stage);
    }
}

/// Owns the exact directory created by this worker, even during download or a data move.
struct StageDirectory {
    path: PathBuf,
    handed_over: bool,
}

impl Drop for StageDirectory {
    fn drop(&mut self) {
        if !self.handed_over {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// The worker, its queued message and the window pass this single cleanup owner along.
pub struct PendingUpdate {
    directory: StageDirectory,
    staged: Staged,
}

impl PendingUpdate {
    pub(crate) fn prepare(
        work: &Path,
        fill: impl FnOnce(&Path) -> Result<Staged, String>,
    ) -> Result<Self, String> {
        let directory = StageDirectory {
            path: new_stage_folder(work)?,
            handed_over: false,
        };
        let staged = fill(&directory.path)?;
        Ok(Self { directory, staged })
    }

    pub(crate) fn hand_over(
        mut self,
        spawn: impl FnOnce(&Staged) -> Result<(), String>,
    ) -> Result<(), String> {
        // Other launchers cannot identify the installer by the worker's PID. Start the
        // grace period before spawning, but leave cleanup armed until the spawn succeeds.
        let _ = fs::write(self.directory.path.join(HANDED_OVER), b"");
        spawn(&self.staged)?;
        self.directory.handed_over = true;
        Ok(())
    }
}

/// Removes what a crash or a killed window left behind: stages whose process has gone and that
/// nothing touched for [`STAGE_GRACE`], and the files launchers before stage folders kept directly
/// in `work`. A stage whose process is alive stays however old it is; when its number has been
/// reused, it only stays longer.
fn remove_abandoned_stages(work: &Path, now: std::time::SystemTime, alive: impl Fn(u32) -> bool) {
    let Ok(entries) = fs::read_dir(work) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .and_then(stage_owner)
            .is_some_and(&alive)
        {
            continue;
        }
        let path = entry.path();
        let touched = [path.clone(), path.join(HANDED_OVER)]
            .iter()
            .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
            .max();
        let abandoned =
            touched.is_some_and(|t| now.duration_since(t).is_ok_and(|age| age >= STAGE_GRACE));
        if abandoned {
            let _ = match entry.file_type() {
                Ok(kind) if kind.is_dir() => fs::remove_dir_all(&path),
                _ => fs::remove_file(&path),
            };
        }
    }
}

/// Whether process `pid` is running. One this user may not look at counts as running.
#[cfg(unix)]
pub(crate) fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 sends nothing, it only asks whether the process is there.
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

/// Whether process `pid` is running. One this user may not look at counts as running.
#[cfg(windows)]
pub(crate) fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked before use and closed once; `code` outlives the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        // An exited process stays openable while something holds a handle to it.
        let running = GetExitCodeProcess(handle, &mut code) != 0 && code as i32 == STILL_ACTIVE;
        CloseHandle(handle);
        running
    }
}

pub(crate) fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = horizon_release_sign::Sha256::default();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(hash.hex());
        }
        hash.update(&buf[..n]);
    }
}

/// Checks the stage's archive against the signed SHA-256 again, then hands `place` the launcher
/// from those same bytes: an AppImage is the archive, anything else is unpacked afresh, whatever
/// has happened to the stage since it was downloaded. Nothing is placed when the bytes differ.
pub fn place_checked(
    work: &Path,
    staged: &Staged,
    place: impl FnOnce(&Staged) -> Result<(), String>,
) -> Result<(), String> {
    let not_staged = || {
        format!(
            "{} is not a launcher update this launcher downloaded.",
            staged.payload.display()
        )
    };
    let stage = stage_folder(work, &staged.payload).ok_or_else(not_staged)?;
    let archive = ARCHIVE_ENDINGS
        .iter()
        .map(|ending| stage.join(format!("download{ending}")))
        .find(|path| path.is_file())
        .ok_or_else(not_staged)?;
    horizon_release_sign::check(&staged.tag, &staged.sha256, &file_sha256(&archive)?)?;
    // What goes in is found in the checked bytes again; only whether it is the archive itself (an
    // AppImage) comes from the stage.
    let payload = if staged.payload == archive {
        archive
    } else {
        let fresh = stage.join("checked");
        let _ = fs::remove_dir_all(&fresh);
        unpack(&archive, &archive.to_string_lossy(), &fresh)?;
        launcher_in(&fresh)?
    };
    place(&Staged {
        payload,
        ..staged.clone()
    })
}

/// Whether `installed`, the launcher in place, is already the release `tag` or a newer one.
pub(crate) fn already_in_place(installed: Option<&str>, tag: &str) -> bool {
    match (installed, launcher_version(tag)) {
        (Some(installed), Some(target)) => compare_launcher_versions(installed, target).is_ge(),
        _ => false,
    }
}

/// Downloads a launcher release and puts it in place of this one. The running process keeps
/// working; `restart` starts the new one. When the file there already is that release or
/// a newer one (updated from the command line or another window), there is nothing to do.
pub fn self_update(release: &Release, progress: impl Fn(f32)) -> Result<(), String> {
    if let Some(pending) = stage_update(release, &progress)? {
        let target = update_target();
        let _lock = lock_update(&update_lock_file(&target))?;
        // An installer may have put this release in while this one downloaded.
        let staged = &pending.staged;
        if !already_in_place(installed_launcher_version(&target).as_deref(), &staged.tag) {
            let work = pending.directory.path.parent().expect("stage under work");
            place_checked(work, staged, place_staged)?;
        }
    }
    progress(1.0);
    Ok(())
}

/// Whether `url` names a file of this fork's own releases: the only place this launcher takes a
/// replacement from. Horizon publishes launchers under the same `launcher@X.Y.Z` tags, and one
/// installed here updates itself away from the fork.
fn from_this_fork(url: &str) -> bool {
    url.starts_with(&format!(
        "https://github.com/{LAUNCHER_REPO}/releases/download/"
    ))
}

/// Downloads and unpacks a launcher release next to this one without putting it in place yet
/// ([`place_checked`] does, in this process or in the installer `update_handoff` starts), in a new
/// stage folder that no other launcher writes to. None when the file there already is that release
/// or a newer one. A file outside this fork's releases is refused ([`from_this_fork`]).
pub fn stage_update(
    release: &Release,
    progress: impl Fn(f32),
) -> Result<Option<PendingUpdate>, String> {
    let (url, size) = release
        .asset
        .clone()
        .ok_or("This launcher release has no build for this platform.")?;
    let target = launcher_version(&release.tag).unwrap_or("0");
    if !from_this_fork(&url) {
        return Err(crate::i18n::trf(
            "Not installing {url}: this launcher updates itself only from {repo}'s releases.",
            &[("url", &url), ("repo", LAUNCHER_REPO)],
        ));
    }
    if installed_launcher_version(&update_target())
        .is_some_and(|v| v != VERSION && compare_launcher_versions(&v, target).is_ge())
    {
        return Ok(None);
    }
    let work = update_work_dir();
    remove_abandoned_stages(&work, std::time::SystemTime::now(), process_alive);
    PendingUpdate::prepare(&work, |stage| {
        // Fork releases are not signed by Horizon's key: the stage keeps the archive's own
        // SHA-256, so `place_checked` still refuses bytes that changed after the download.
        fill_stage(stage, &release.tag, &url, size, &progress)
    })
    .map(Some)
}

/// The launcher archive `asset` of `tag`, as the snapshot offers it ([`offered_launcher`]), with
/// the `SHA256SUMS` and signature that prove it. Each base's pair is checked together: a wrong
/// pair gives way to the next base.
#[cfg(test)]
pub(crate) fn launcher_pinned(
    snapshot: &crate::dist::Snapshot,
    tag: &str,
    own: &str,
    asset: &str,
) -> Result<(Pinned, [Vec<u8>; 2]), String> {
    let (entry, file) = offered_launcher(snapshot, tag, own, asset)?;
    let bases = &snapshot.releases()?.bases;
    let names = [horizon_release_sign::SUMS, horizon_release_sign::SIGNATURE];
    let proof = crate::dist::small_set_from(bases, tag, &names, crate::dist::MAX_SUMS, |files| {
        let [sums, signature] = [&files[0], &files[1]].map(|f| f.clone().unwrap_or_default());
        let text = String::from_utf8_lossy(&signature);
        entry.check_launcher_sums(file, &sums, &text, &snapshot.roles)?;
        Ok([sums, signature])
    })?
    .ok_or_else(|| format!("{tag} is on none of Horizon's download hosts."))?;
    Ok((pinned_file(bases, entry, asset)?, proof))
}

/// `tag` and its file `asset` when the snapshot offers them as an update for the launcher `own`:
/// only a strictly newer launcher the list names.
fn offered_launcher<'a>(
    snapshot: &'a crate::dist::Snapshot,
    tag: &str,
    own: &str,
    asset: &str,
) -> Result<
    (
        &'a horizon_release_sign::dist::Tag,
        &'a horizon_release_sign::dist::File,
    ),
    String,
> {
    let not_offered = || format!("{tag} is not a launcher update Horizon's releases list offers.");
    if launcher_version(tag).is_none() || compare_launcher_versions(tag, own).is_le() {
        return Err(not_offered());
    }
    let entry = snapshot.releases()?.tag(tag).ok_or_else(not_offered)?;
    Ok((entry, entry.file(asset).ok_or_else(not_offered)?))
}

/// `staged` as the handoff's own snapshot still offers it to the launcher `own`: the stage's
/// `SHA256SUMS` and signature checked again with today's roles, and the archive's SHA-256 taken
/// from the list's pin, never from whoever started the handoff.
pub(crate) fn offered_stage(
    snapshot: &crate::dist::Snapshot,
    work: &Path,
    staged: &Staged,
    own: &str,
) -> Result<Staged, String> {
    let stage = stage_folder(work, &staged.payload).ok_or_else(|| {
        format!(
            "{} is not a launcher update this launcher downloaded.",
            staged.payload.display()
        )
    })?;
    // Fork releases are not signed by Horizon's key: their stage carries no SHA256SUMS and no
    // signature, and no signed list names them. The archive still has to be the bytes `fill_stage`
    // hashed, which `place_checked` checks just before it goes in.
    if !stage.join(horizon_release_sign::SUMS).is_file() {
        return Ok(staged.clone());
    }
    let asset = launcher_asset().unwrap_or_default();
    let (entry, file) = offered_launcher(snapshot, &staged.tag, own, asset)?;
    let read = |name| fs::read(stage.join(name)).map_err(|e| e.to_string());
    let signature = read(horizon_release_sign::SIGNATURE)?;
    let sums = read(horizon_release_sign::SUMS)?;
    entry.check_launcher_sums(
        file,
        &sums,
        &String::from_utf8_lossy(&signature),
        &snapshot.roles,
    )?;
    Ok(Staged {
        sha256: file.sha256.clone(),
        ..staged.clone()
    })
}

/// Saves `url` as `to`, with `size` checked when the release named one (0: the server's
/// `Content-Length`). Fork releases carry no signed checksum: the stage hashes the bytes itself.
fn download_fork_asset(
    url: &str,
    size: u64,
    to: &Path,
    progress: &impl Fn(f32),
) -> Result<(), String> {
    let response = get(url)?;
    let size = match size {
        0 => response
            .header("Content-Length")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        n => n,
    };
    let name = url.rsplit('/').next().unwrap_or(url);
    save_checked_until(
        response.into_reader(),
        size,
        name,
        "",
        to,
        progress,
        &|| Ok(()),
    )
}

fn fill_stage(
    stage: &Path,
    tag: &str,
    url: &str,
    size: u64,
    progress: &impl Fn(f32),
) -> Result<Staged, String> {
    let archive = stage.join(archive_name(url));
    download_fork_asset(url, size, &archive, progress)?;
    let sha256 = file_sha256(&archive)?;
    let staged = |payload| {
        Ok(Staged {
            tag: tag.to_owned(),
            payload,
            sha256: sha256.clone(),
        })
    };
    // An AppImage is the whole program: the new one takes the place of the file `$APPIMAGE` names
    // (the running mount keeps its copy until `restart` starts it). Its archive is not a `.tar.gz`
    // to unpack, so this comes before the unpacking below.
    if appimage_path().is_some() {
        if !url.ends_with(".AppImage") {
            return Err(format!(
                "{tag} is not an AppImage, and this launcher runs from one. Install it from its release page instead."
            ));
        }
        return staged(archive);
    }
    let unpacked = stage.join(UNPACKED);
    unpack(&archive, url, &unpacked)?;
    staged(launcher_in(&unpacked)?)
}

/// What takes this launcher's place from the unpacked archive `unpacked`. A launcher inside
/// Horizon.app replaces the whole bundle (its Info.plist, icon and signature belong with the
/// binary); a bare binary, as older launchers are, only the binary, which the macOS archive also
/// holds (Horizon.app/Contents/MacOS/horizon-launcher).
fn launcher_in(unpacked: &Path) -> Result<PathBuf, String> {
    if app_bundle(exe_path()).is_some() {
        if let Some(new) = find_app(unpacked) {
            return Ok(new);
        }
    }
    find_file(unpacked, LAUNCHER_BINARY)
        .ok_or_else(|| "The download has no launcher binary.".into())
}

/// Puts a [`stage_update`]d launcher where this one runs from: the AppImage, the `.app` bundle
/// or the binary. [`place_checked`] calls this with the bytes it has just checked.
pub fn place_staged(staged: &Staged) -> Result<(), String> {
    let new = &staged.payload;
    if let Some(appimage) = appimage_path() {
        replace_binary(new, &appimage, &|_| Ok(())).map_err(|e| {
            format!(
                "Could not replace the AppImage at {}: {e}",
                appimage.display()
            )
        })?;
        return Ok(());
    }
    match app_bundle(exe_path()) {
        Some(app) if new.extension().is_some_and(|e| e == "app") => replace_bundle(new, app),
        _ => place_staged_at(staged, exe_path(), &|_| Ok(())),
    }
}

/// Puts a staged launcher binary at `target`: this launcher's own file, or the one a mirror
/// launcher's window named ([`crate::update_handoff`]'s bridge, which checks the copy and the
/// file it replaces in `before_swap`).
pub(crate) fn place_staged_at(
    staged: &Staged,
    target: &Path,
    before_swap: SwapCheck,
) -> Result<(), String> {
    replace_binary(&staged.payload, target, before_swap).map_err(|e| {
        format!(
            "Could not replace the launcher at {}: {e}",
            target.display()
        )
    })?;
    // An installed launcher's Uninstall entry names the new version (installer.rs).
    #[cfg(windows)]
    crate::installer::after_update(target, launcher_version(&staged.tag).unwrap_or(VERSION));
    Ok(())
}

/// The website's install page, where a launcher that can't update itself sends the player.
pub fn download_page(website: &str) -> String {
    format!("{}/docs/install", website.trim_end_matches('/'))
}

/// Whether this copy of the launcher can't put a new one in its place: its folder is read-only (a
/// disk image, or the read-only copy macOS runs a downloaded app from until it is moved, its "App
/// Translocation"), or on Windows it runs from the temporary folder, where Explorer and archive
/// tools run a program opened inside a `.zip` (and delete it later). Such a copy is told to download
/// the launcher again (#9287). Elsewhere a launcher unpacked in /tmp replaces itself fine.
pub fn cannot_replace_itself() -> bool {
    let target = update_target();
    let place = app_bundle(&target).unwrap_or(&target);
    place.parent().is_none_or(|dir| {
        !writable(dir) || (cfg!(windows) && in_temp_folder(dir, &std::env::temp_dir()))
    })
}

/// Whether a package manager owns this launcher: the update target is classified, rather than
/// the executable inside an AppImage's mount. Asked while the sidebar is drawn, and the launcher
/// doesn't move while it runs, so the path is resolved once.
pub fn package_managed_launcher() -> bool {
    static MANAGED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MANAGED.get_or_init(|| {
        let target = update_target();
        let target = target.canonicalize().unwrap_or(target);
        crate::update_recovery::package_managed(&target)
    })
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".horizon-write-check-{}", std::process::id()));
    let made = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    let _ = fs::remove_file(&probe);
    made
}

/// `dir` is the temporary folder or inside it, however either is spelled: %TEMP% can use an
/// account's short name (`C:\Users\USERNA~1\...`) while the launcher's own path has the long one.
fn in_temp_folder(dir: &Path, temp: &Path) -> bool {
    let resolved = |path: &Path| plain(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    resolved(dir).starts_with(resolved(temp))
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if entry.file_name() == name {
            return Some(path);
        }
    }
    None
}

/// Starts the launcher again (the updated binary, or the replaced AppImage) with the same
/// arguments in place of this one: on Linux the process becomes the new binary (exec), on Windows
/// and macOS the new one starts and this one exits. On macOS because Keychain's server keeps what
/// it knows of a process, and exec keeps the process. Returns only when the new one could not
/// start.
pub fn restart() -> String {
    restart_with(false)
}

/// [`restart`], marked as the restart for links.json's `min_launcher` when `for_minimum`
/// (`update_handoff::MIN_RESTARTED_ENV`).
pub fn restart_with(for_minimum: bool) -> String {
    prepare_job::stop_on_quit();
    let target = update_target();
    let mut cmd = restart_command(&target, std::env::args_os().skip(1), for_minimum);
    #[cfg(all(unix, not(target_os = "macos")))]
    let error = {
        use std::os::unix::process::CommandExt;
        cmd.exec()
    };
    #[cfg(any(not(unix), target_os = "macos"))]
    let error = match cmd.spawn() {
        Ok(_) => std::process::exit(0),
        Err(e) => e,
    };
    format!(
        "Could not start {}: {error}. Close the launcher and open it again.",
        target.display()
    )
}

fn restart_command(
    target: &Path,
    args: impl IntoIterator<Item = std::ffi::OsString>,
    for_minimum: bool,
) -> Command {
    let mut cmd = Command::new(target);
    crate::update_handoff::handoff_env(&mut cmd, for_minimum)
        .env("HORIZON_LAUNCHER_RESTARTED", "1")
        .args(args);
    cmd
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Job {
    Prepare,
    Client,
    Server,
}

/// A running process; its output arrives as `Msg::Line`, its end as `Msg::Exit`.
pub struct Running {
    pub child: Arc<Mutex<Child>>,
    pub stdin: Option<ChildStdin>,
    pub told: Arc<Mutex<Told>>,
}

/// What of a process's output and end the window is told.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Told {
    /// Its lines, then its `Msg::Exit`.
    #[default]
    All,
    /// Only its `Msg::BehindExit`: it runs behind another game.
    Behind,
    /// Nothing more: its end was sent.
    Ended,
}

pub use crate::run_leases::control::startup_cleanup;
pub use play_log::{prepare_command, starting, RuntimeGuard};

/// Spawn a terminal-attached game through the same lifetime protocol as GUI launches.
pub fn spawn_attached(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    crate::run_leases::spawn(cmd, false, None)
}

mod game_start;
pub use game_start::{
    hand_over, has_started, spawn, stage, start_game, stop_start, stop_unless_started,
    take_late_stop, Launched, RunFolder, Started,
};

mod settings;
pub use settings::{Appearance, Settings, WhilePlaying};

#[cfg(test)]
#[path = "backend/java_tests.rs"]
mod java_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_lock::poison_lock;

    /// Try again asks the network even right after a failure, automatic checks still wait, and
    /// presses while a request runs share its answer.
    #[test]
    fn try_again_asks_for_the_lists_at_once_and_never_twice_at_a_time() {
        use std::time::{Duration, Instant};
        let asks = ListAsks::new();
        let failed = || Err::<(), _>("No connection");
        assert!(asks.ask(None, failed).is_some());
        assert!(asks.ask(None, failed).is_none());
        assert!(asks.ask(Some(Instant::now()), failed).is_some());
        assert!(asks.ask(None, failed).is_none());

        let (sent, second) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            let asked = asks.ask(Some(Instant::now()), || {
                let pressed = Some(Instant::now());
                for _ in 0..3 {
                    let (asks, sent) = (&asks, sent.clone());
                    threads.spawn(move || asks.ask(pressed, || sent.send(())));
                }
                second.recv_timeout(Duration::from_millis(100)).is_err()
            });
            assert_eq!(asked, Some(true), "a second request ran beside the first");
        });
        assert!(second.try_recv().is_err(), "a press asked once more");
    }

    #[test]
    fn only_a_reused_mojang_manifest_is_passed_to_both_older_commands() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let source = dir.join(PREPARER_CRATE).join("src/main.rs");
        let manifest = dir.join(".local/minecraft/9.9/manifest.json");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        let mojang = br#"{"id":"9.9"}"#;
        let prism = br#"{"id":"9.9","mainJar":{}}"#;
        let mut pins = sources::Pins::for_version("9.9", "original");
        pins.manifests.push(sources::sha1_hex(mojang));
        for (bytes, import, supports, expected) in [
            (mojang.as_slice(), false, true, true),
            (prism.as_slice(), false, true, false),
            (mojang.as_slice(), true, true, false),
            (mojang.as_slice(), false, false, false),
        ] {
            fs::write(&source, if supports { "--version-json" } else { "" }).unwrap();
            fs::write(&manifest, bytes).unwrap();
            let jar = import.then_some(Path::new("server.jar"));
            let (prepare, sounds) =
                external_prepare_commands(Path::new("preparer"), dir, dir, &pins, jar);
            for command in [prepare, sounds] {
                let mut args = command.get_args();
                assert_eq!(
                    args.any(|arg| arg == "--version-json"),
                    expected,
                    "{command:?}"
                );
                if expected {
                    assert_eq!(args.next().map(Path::new), Some(manifest.as_path()));
                }
            }
        }
    }

    #[test]
    fn disk_use_does_not_recurse_through_links() {
        let dir = std::env::temp_dir().join(format!("horizon-disk-use-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        const SIZE: u64 = 1 << 20;
        fs::write(dir.join("sub/a.txt"), vec![1u8; SIZE as usize]).unwrap();
        #[cfg(windows)]
        let (dir_link, file_link) = (
            std::os::windows::fs::symlink_dir,
            std::os::windows::fs::symlink_file,
        );
        #[cfg(unix)]
        let (dir_link, file_link) = (std::os::unix::fs::symlink, std::os::unix::fs::symlink);
        // Windows refuses links without Developer Mode or admin rights.
        for made in [
            dir_link(dir.join("sub"), dir.join("dirlink")),
            file_link(dir.join("sub/a.txt"), dir.join("filelink")),
            file_link(dir.join("missing-target"), dir.join("brokenlink")),
            dir_link(dir.clone(), dir.join("cycle")),
        ] {
            assert!(cfg!(windows) || made.is_ok(), "{made:?}");
        }
        let name = dir.file_name().unwrap().to_str().unwrap().to_string();
        let (each, total) = disk_use_of(dir.parent().unwrap(), &[name]);
        assert!((SIZE..2 * SIZE).contains(&total), "{total}");
        assert_eq!(each[0].1, total);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A releases list as a test writes it, in the shape GitHub's release JSON had: a tag per
    /// `tag_name`, its `name` as the title and each asset's name and size. Drafts were never public.
    pub(crate) fn listed(json: &serde_json::Value) -> horizon_release_sign::dist::Releases {
        let zero = "0".repeat(64);
        let tags = json
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| !r["draft"].as_bool().unwrap_or(false))
            .map(|r| horizon_release_sign::dist::Tag {
                tag: r["tag_name"].as_str().unwrap_or_default().to_owned(),
                title: r["name"].as_str().unwrap_or_default().to_owned(),
                sums: zero.clone(),
                files: r["assets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| horizon_release_sign::dist::File {
                        name: a["name"].as_str().unwrap_or_default().to_owned(),
                        sha256: zero.clone(),
                        size: a["size"].as_u64().unwrap_or(0),
                    })
                    .collect(),
                minecraft: r["minecraft"]
                    .as_str()
                    .or_else(|| r["minecraft_version"].as_str())
                    .map(str::to_owned),
            })
            .collect();
        horizon_release_sign::dist::Releases {
            tags,
            objects: Default::default(),
            links: serde_json::Value::Null,
            bases: vec!["https://dl.example/{tag}/{file}".to_owned()],
        }
    }

    /// A plain-http address off the loopback is refused before any request: a loader profile
    /// naming such a repository (for its jars and their `.sha1` files) gets no download.
    #[test]
    fn a_plain_http_fetch_off_the_loopback_is_refused() {
        for url in [
            "http://maven.fabricmc.net/org/ow2/asm/asm/9.7/asm-9.7.jar",
            "http://maven.fabricmc.net/org/ow2/asm/asm/9.7/asm-9.7.jar.sha1",
            "ftp://maven.example/x.jar",
        ] {
            let error = get_bytes(url).unwrap_err();
            assert!(error.contains("HTTPS"), "{url}: {error}");
        }
    }

    /// A loopback http address may redirect only to a secure address: a `302` on to a
    /// plain-http remote host is refused before it is asked for, while a redirect staying
    /// on the loopback is followed.
    #[test]
    fn a_loopback_redirect_is_judged_hop_by_hop() {
        fn serving(answers: &'static [&'static str]) -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/start", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                for (n, stream) in listener.incoming().enumerate() {
                    let Ok(mut stream) = stream else { return };
                    let _ = stream.read(&mut [0; 4096]);
                    let answer = answers.get(n).copied().unwrap_or(
                        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody",
                    );
                    let _ = stream.write_all(answer.as_bytes());
                }
            });
            url
        }

        let remote = serving(&[
            "HTTP/1.1 302 Found\r\nLocation: http://evil.example/x.jar\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]);
        let error = get_bytes(&remote).unwrap_err();
        assert!(error.contains("HTTPS"), "{error}");

        let local = serving(&[
            "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]);
        assert_eq!(get_bytes(&local).unwrap(), b"body");
    }

    #[test]
    fn refresh_returns_the_minimum_and_links_from_the_verified_list() {
        let keys = crate::dist::tests::Keys::new();
        let snapshot = keys.snapshot_of(serde_json::json!({
            "tags": [], "bases": ["https://dl.example/{tag}/{file}"],
            "links": {"website": "https://example.org", "min_launcher": "0.3.0"}
        }));
        let mut shown = None;
        releases_and_updates_with(
            || Ok(snapshot),
            Vec::new,
            |_| Ok(Vec::new()),
            |catalog| shown = Some(catalog.unwrap().1),
        )
        .unwrap();
        let links = shown.unwrap();
        assert_eq!(links.website, "https://example.org");
        assert_eq!(links.min_launcher.as_deref(), Some("0.3.0"));
    }

    #[test]
    fn offline_releases_stay_visible_after_an_online_refresh() {
        use horizon_release_sign::dist_store::{refresh, Anchor};
        let keys = crate::dist::tests::Keys::new();
        let roles = keys.roles(1);
        let anchor = Anchor {
            root: keys.root(),
            chain: &[&roles],
        };
        let dir = tempfile::tempdir().unwrap();
        let bases = ["https://dl.example/{tag}/{file}".to_owned()];
        let bytes = keys.releases_at(
            1,
            1,
            serde_json::json!([{
                "tag": "v0.3.0", "title": "Historical release", "sums": "0".repeat(64), "files": []
            }]),
        );
        let check = |online: bool| {
            let result = refresh(dir.path(), &anchor, &bases, |url, _| {
                if online && url.ends_with("/releases.json") {
                    Ok(bytes.clone())
                } else {
                    Err("offline".into())
                }
            })
            .unwrap();
            let mut shown = None;
            releases_and_updates_with(
                || Ok(result.snapshot),
                Vec::new,
                |_| Ok(Vec::new()),
                |catalog| shown = Some(catalog.unwrap()),
            )
            .unwrap();
            let (rows, links) = shown.unwrap();
            assert_eq!(rows[0].tag, "v0.3.0");
            assert_eq!(links, Links::default());
        };
        check(true);
        check(false);
    }

    /// Horizon-free: a Java instance without an account uses the name the Horizon game made up
    /// (`horizon-player.txt`); an absent or empty name reads as none.
    #[test]
    fn the_games_made_up_name_is_read_for_offline_play() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(game_name_in(dir.path()), None);
        fs::write(
            dir.path().join("horizon-player.txt"),
            "name:Player12345\nskin:classic\n",
        )
        .unwrap();
        assert_eq!(game_name_in(dir.path()).as_deref(), Some("Player12345"));
        fs::write(dir.path().join("horizon-player.txt"), "name:\n").unwrap();
        assert_eq!(game_name_in(dir.path()), None);
    }

    /// A launcher installs only when its `SHA256SUMS` is the one the list pins and is signed for
    /// its tag by the launcher keys, and only when it is strictly newer.
    #[test]
    fn a_launcher_whose_signed_sums_and_list_pin_disagree_is_refused() {
        use horizon_release_sign::{sha256_hex, sums_file};
        const TAG: &str = "launcher@0.3.0";
        let keys = crate::dist::tests::Keys::new();
        let asset = "horizon-launcher-linux-x86_64.tar.gz";
        let sums = sums_file(&[(asset.into(), sha256_hex(b"launcher"))]);
        let other = sums_file(&[(asset.into(), sha256_hex(b"other"))]);
        let serve = |sums: &str, signature: String| {
            crate::dist::tests::serve(vec![
                (format!("{TAG}/SHA256SUMS"), sums.as_bytes().to_vec()),
                (format!("{TAG}/SHA256SUMS.sig"), signature.into_bytes()),
            ])
        };
        let snapshot = |pinned: &str, bases: Vec<String>| {
            let tags = serde_json::json!([{
                "tag": TAG, "title": TAG, "sums": sha256_hex(pinned.as_bytes()),
                "files": [{"name": asset, "sha256": sha256_hex(b"launcher"), "size": 8}]
            }]);
            keys.snapshot_at(tags, &bases.iter().collect::<Vec<_>>())
        };
        let pinned = |snapshot: &crate::dist::Snapshot, own: &str, tag: &str| {
            launcher_pinned(snapshot, tag, own, asset)
        };
        let good = serve(&sums, keys.launcher.sign(TAG, sums.as_bytes()));
        let listed = snapshot(&sums, vec![good.clone()]);
        let (ok, proof) = pinned(&listed, "launcher@0.2.0", TAG).unwrap();
        assert_eq!((ok.sha256, ok.size), (sha256_hex(b"launcher"), Some(8)));
        assert_eq!(proof[0], sums.as_bytes());
        // Signed by the launcher key, but not the SHA256SUMS the list pins.
        let unpinned = serve(&other, keys.launcher.sign(TAG, other.as_bytes()));
        let at = |pinned_sums: &str, base: &String| snapshot(pinned_sums, vec![base.clone()]);
        assert!(pinned(&at(&sums, &unpinned), "launcher@0.2.0", TAG).is_err());
        // The pinned, launcher-signed SHA256SUMS names other bytes for the file than the list.
        assert!(pinned(&at(&other, &unpinned), "launcher@0.2.0", TAG).is_err());
        // The pinned SHA256SUMS signed by a key that isn't a launcher key, or for another tag.
        for signature in [
            keys.releases.sign(TAG, sums.as_bytes()),
            keys.launcher.sign("launcher@0.3.1", sums.as_bytes()),
        ] {
            let base = serve(&sums, signature);
            assert!(pinned(&at(&sums, &base), "launcher@0.2.0", TAG).is_err());
        }
        // A base whose pair doesn't verify gives way to the next.
        let both = snapshot(&sums, vec![unpinned, good]);
        assert!(pinned(&both, "launcher@0.2.0", TAG).is_ok());
        // Only a strictly newer launcher, and only one the list offers.
        for own in ["launcher@0.3.0", "launcher@0.4.0"] {
            assert!(pinned(&listed, own, TAG).is_err(), "{own}");
        }
        assert!(pinned(&listed, "launcher@0.2.0", "launcher@0.3.1").is_err());
    }

    /// A listed build installs only from the `SHA256SUMS` the list pins, at the list's SHA-256
    /// and size.
    #[test]
    fn an_install_takes_only_the_sums_the_list_pins() {
        use horizon_release_sign::sha256_hex;
        let sums = b"pinned sums".to_vec();
        let entry = |digest: String| horizon_release_sign::dist::Tag {
            tag: "nightly-2026-12-06-11cd443".into(),
            title: String::new(),
            sums: digest,
            files: vec![horizon_release_sign::dist::File {
                name: "horizon.zip".into(),
                sha256: "a".repeat(64),
                size: 7,
            }],
            minecraft: None,
        };
        let bases = [crate::dist::tests::serve(vec![(
            "nightly-2026-12-06-11cd443/SHA256SUMS".into(),
            sums.clone(),
        )])];
        let pinned = listed_file(&bases, &entry(sha256_hex(&sums)), "horizon.zip").unwrap();
        assert_eq!(pinned.sha256, "a".repeat(64));
        assert_eq!(pinned.size, Some(7));
        assert!(listed_file(&bases, &entry(sha256_hex(b"other")), "horizon.zip").is_err());
        assert!(listed_file(&bases, &entry(sha256_hex(&sums)), "other.zip").is_err());
    }

    /// A snapshot named by its tag installs only with `SHA256SUMS` signed for exactly that version
    /// by the keys given (the current release keys).
    #[test]
    fn a_snapshot_by_name_needs_its_own_signature_by_a_current_key() {
        use horizon_release_sign::{sha256_hex, sums_file, SigningKey};
        const SNAPSHOT: &str = "snapshot-2026-11-13-bbbbbbb";
        let (key, other) = (
            SigningKey::generate().unwrap().0,
            SigningKey::generate().unwrap().0,
        );
        let sums = sums_file(&[("horizon.zip".into(), sha256_hex(b"game"))]);
        let served = |signature: String| {
            [crate::dist::tests::serve(vec![
                (format!("{SNAPSHOT}/SHA256SUMS"), sums.clone().into_bytes()),
                (
                    format!("{SNAPSHOT}/SHA256SUMS.v2.sig"),
                    signature.into_bytes(),
                ),
            ])]
        };
        let by_name = |bases: &[String], key: &SigningKey, names| {
            release_selection::by_name(bases, &[key.public()], SNAPSHOT, names)
        };
        let bases = served(key.sign(SNAPSHOT, sums.as_bytes()));
        let pinned = by_name(&bases, &key, ("horizon.zip", None)).unwrap();
        assert_eq!((pinned.sha256, pinned.size), (sha256_hex(b"game"), None));
        assert!(by_name(&bases, &other, ("horizon.zip", None)).is_err());
        let elsewhere = served(key.sign("snapshot-2026-11-12-aaaaaaa", sums.as_bytes()));
        assert!(by_name(&elsewhere, &key, ("horizon.zip", None)).is_err());
        // A base whose pair doesn't verify gives way to the next.
        let both = [elsewhere[0].clone(), bases[0].clone()];
        assert_eq!(
            by_name(&both, &key, ("horizon.zip", None)).unwrap().sha256,
            sha256_hex(b"game")
        );
        // On Windows ARM64, the x64 build from the same signed sums when there is no ARM64 one.
        let fallback = by_name(&bases, &key, ("horizon-arm64.zip", Some("horizon.zip"))).unwrap();
        assert_eq!(fallback.name, "horizon.zip");
        assert!(by_name(&bases, &key, ("horizon-arm64.zip", None)).is_err());
    }

    /// The newest Nightly the list offers is the current build; older ones are rollbacks.
    #[test]
    fn the_newest_listed_nightly_is_the_current_build() {
        let asset = "horizon-linux-x86_64.tar.gz";
        let tag = |tag: &str, title: &str| serde_json::json!({"tag_name": tag, "name": title, "assets": [{"name": asset, "size": 1}]});
        let list = serde_json::json!([
            tag("nightly-2026-12-03-8c40222", "Nightly 2026-12-03 · 8c40222"),
            tag("nightly-2026-12-06-11cd443", "Nightly 2026-12-06 · 11cd443"),
            tag("launcher@0.2.109", "launcher"),
            tag("sdk-11cd443", "sdk"),
        ]);
        let releases = game_releases_with(&listed(&list), Some(asset), None);
        let shown: Vec<_> = releases
            .iter()
            .map(|r| (r.tag.as_str(), r.prerelease, r.nightly.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "nightly-2026-12-06-11cd443",
                    false,
                    Some("nightly-2026-12-06-11cd443")
                ),
                (
                    "nightly-2026-12-03-8c40222",
                    true,
                    Some("nightly-2026-12-03-8c40222")
                ),
            ]
        );
        assert_eq!(
            releases[0].asset,
            Some((
                "https://dl.example/nightly-2026-12-06-11cd443/horizon-linux-x86_64.tar.gz".into(),
                1
            ))
        );
        assert_eq!(installable_updates(&releases).len(), 1);
    }

    #[test]
    fn the_newest_installable_nightly_is_current_for_each_platform() {
        let newest = "nightly-2026-12-06-11cd443";
        let mac_nightly = "nightly-2026-12-06-f1bb66f";
        let older = "nightly-2026-11-21-0123456";
        let mac_arm = "horizon-macos-arm64.zip";
        let mac_intel = "horizon-macos-x64.zip";
        let windows_x64 = "horizon-windows-x64.zip";
        let windows_arm = "horizon-windows-arm64.zip";
        let tag = |tag: &str, title: &str, assets: &[&str]| {
            serde_json::json!({
                "tag_name": tag,
                "name": title,
                "assets": assets.iter().map(|name| serde_json::json!({
                    "name": name, "size": 1,
                })).collect::<Vec<_>>(),
            })
        };
        let list = listed(&serde_json::json!([
            tag(older, "Nightly 2026-11-21 · 0123456", &[mac_arm, mac_intel]),
            tag(newest, "Nightly 2026-12-06 · 11cd443", &[windows_x64]),
            tag(
                mac_nightly,
                "Nightly 2026-12-06 · f1bb66f",
                &[mac_arm, mac_intel]
            ),
        ]));

        for mac_asset in [mac_arm, mac_intel] {
            let releases = game_releases_with(&list, Some(mac_asset), None);
            assert_eq!(releases.len(), 3);
            assert_eq!(releases[0].tag, newest);
            assert!(releases[0].asset.is_none());
            assert!(releases[0].prerelease);
            assert_eq!(releases[2].tag, older);
            assert!(releases[2].prerelease);

            let eligible = installable_updates(&releases);
            assert_eq!(eligible.len(), 1);
            let current = latest(&eligible).unwrap();
            assert_eq!(current.tag, mac_nightly);
            assert_eq!(
                current.asset,
                Some((format!("https://dl.example/{mac_nightly}/{mac_asset}"), 1))
            );
            assert_eq!(horizon_update(&releases, &[]).unwrap().tag, mac_nightly);
            assert!(horizon_update(&releases, &[newest.into()]).is_none());
            assert!(horizon_update(&releases, &["nightly-2026-12-07-0123456".into()]).is_none());
            assert!(nightly_downgrade(current, &releases, &[newest.into()]).is_some());
        }

        let windows = game_releases_with(&list, Some(windows_arm), Some(windows_x64));
        let eligible = installable_updates(&windows);
        let current = latest(&eligible).unwrap();
        assert_eq!(current.tag, newest);
        assert_eq!(
            current.asset,
            Some((format!("https://dl.example/{newest}/{windows_x64}"), 1))
        );

        let unavailable = game_releases_with(&list, Some("horizon-linux-x86_64.tar.gz"), None);
        assert_eq!(unavailable.len(), 3);
        assert!(unavailable.iter().all(|release| release.asset.is_none()));
        assert!(installable_updates(&unavailable).is_empty());
        // Another platform still has each of them.
        assert!(unavailable.iter().all(|release| !release.withdrawn));
    }

    /// An old Nightly whose game files were taken down keeps its SDK index in the list: it is gone
    /// for every platform, not missing for this one.
    #[test]
    fn a_nightly_with_only_its_sdk_index_left_is_withdrawn() {
        let entry = |tag: &str, assets: &[&str]| {
            serde_json::json!({
                "tag_name": tag,
                "name": tag,
                "assets": assets.iter().map(|name| serde_json::json!({
                    "name": name, "size": 1,
                })).collect::<Vec<_>>(),
            })
        };
        let list = listed(&serde_json::json!([
            entry(
                "nightly-2026-12-24-ee172b7",
                &["horizon-windows-x64.zip", "sdk.json"]
            ),
            entry(
                "nightly-2026-12-23-4d72ee1",
                &["horizon-macos-arm64.zip", "sdk.json"]
            ),
            entry("nightly-2026-12-20-c666da0", &["sdk.json"]),
        ]));
        let releases = game_releases_with(&list, Some("horizon-windows-x64.zip"), None);
        let state: Vec<_> = releases
            .iter()
            .map(|r| (r.asset.is_some(), r.withdrawn))
            .collect();
        assert_eq!(state, [(true, false), (false, false), (false, true)]);
    }

    /// The `nightly` alias tag keeps its catalog place among Nightlies of its day: installed
    /// through the alias, its build is never "updated" to an older build of the same day.
    #[test]
    fn the_nightly_alias_keeps_its_catalog_order_within_a_day() {
        let asset = "horizon-linux-x86_64.tar.gz";
        let (alias, earlier) = ("nightly-2026-12-06-bbbbbbb", "nightly-2026-12-06-aaaaaaa");
        let tag = |tag: &str, title: &str| serde_json::json!({"tag_name": tag, "name": title, "assets": [{"name": asset, "size": 1}]});
        let list = listed(&serde_json::json!([
            tag("nightly", "Nightly 2026-12-06 · bbbbbbb"),
            tag(earlier, "Nightly 2026-12-06 · aaaaaaa"),
        ]));
        let releases = game_releases_with(&list, Some(asset), None);
        assert_eq!(
            releases.iter().map(|r| r.tag.as_str()).collect::<Vec<_>>(),
            [alias, earlier]
        );
        assert_eq!(
            release_selection::by_tag(&releases, "nightly").unwrap().tag,
            alias
        );
        assert_eq!(horizon_update(&releases, &[]).unwrap().tag, alias);
        assert!(horizon_update(&releases, &[alias.into()]).is_none());
        assert_eq!(
            horizon_update(&releases, &[earlier.into()]).unwrap().tag,
            alias
        );
        assert!(nightly_downgrade(&releases[1], &releases, &[alias.into()]).is_some());
        assert!(nightly_downgrade(&releases[0], &releases, &[earlier.into()]).is_none());
    }

    #[test]
    fn the_downgrade_warning_names_the_catalog_newest_installed_build() {
        let asset = "horizon-linux-x86_64.tar.gz";
        let tag = |tag: &str, title: &str| serde_json::json!({"tag_name": tag, "name": title, "assets": [{"name": asset, "size": 1}]});
        let list = listed(&serde_json::json!([
            tag("nightly", "Nightly 2026-12-06 · bbbbbbb"),
            tag("nightly-2026-12-06-ccccccc", "Nightly 2026-12-06 · ccccccc"),
            tag("nightly-2026-12-06-aaaaaaa", "Nightly 2026-12-06 · aaaaaaa"),
        ]));
        let releases = game_releases_with(&list, Some(asset), None);
        // Installing the oldest build of the day while the catalog-newest
        // (listed first) and a middle build are installed: the warning names
        // the catalog-newest, not the last same-day build in the list.
        let warning = nightly_downgrade(
            &releases[2],
            &releases,
            &[
                "nightly-2026-12-06-bbbbbbb".into(),
                "nightly-2026-12-06-ccccccc".into(),
            ],
        )
        .unwrap();
        assert!(
            warning.contains("older than nightly-2026-12-06-bbbbbbb"),
            "{warning}"
        );
    }

    use std::cmp::Ordering::*;
    use std::ffi::OsStr;

    fn pe_architecture(bytes: &[u8]) -> Option<GameArchitecture> {
        if bytes.get(..2)? != b"MZ" {
            return None;
        }
        let pe = u32::from_le_bytes(bytes.get(0x3c..0x40)?.try_into().ok()?) as usize;
        if bytes.get(pe..pe.checked_add(4)?)? != b"PE\x00\x00" {
            return None;
        }
        architecture_for_pe_machine(u16::from_le_bytes(
            bytes
                .get(pe.checked_add(4)?..pe.checked_add(6)?)?
                .try_into()
                .ok()?,
        ))
    }

    /// Run each removal in a child with its own launcher directories. Only the child gets the root.
    fn removal_test_root(key: &str, test: &str) -> Option<std::ffi::OsString> {
        if let Some(root) = std::env::var_os(key) {
            return Some(root);
        }
        let root = tempfile::tempdir().unwrap();
        assert!(Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", test])
            .env(key, root.path())
            .env("HORIZON_LAUNCHER_HOME", root.path())
            .env("HORIZON_HOME", root.path().join("home"))
            .env("XDG_DATA_HOME", root.path().join("xdg-data"))
            .env("XDG_CONFIG_HOME", root.path().join("xdg-config"))
            .env("HORIZON_LAUNCHER_TRASH", root.path().join("trash"))
            .env("HORIZON_LAUNCHER_CLIPBOARD", root.path().join("clipboard"))
            .env("HORIZON_LAUNCHER_DESKTOP", root.path().join("desktop"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_NO_AUDIO", "1")
            .status()
            .unwrap()
            .success());
        None
    }

    #[test]
    #[cfg(windows)]
    fn failed_removal_is_incomplete_and_can_be_retried() {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(root) = removal_test_root(
            "REMOVE_TEST_ROOT",
            "backend::tests::failed_removal_is_incomplete_and_can_be_retried",
        ) else {
            return;
        };
        let versions = PathBuf::from(root).join("versions");
        let dir = versions.join("v0.2.0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(COMPLETE), b"").unwrap();
        fs::write(
            dir.join(CLIENT),
            horizon_platform::mod_package::holder::CAPABILITY,
        )
        .unwrap();
        crate::run_leases::publish(&dir).unwrap();
        let running = fs::File::options()
            .read(true)
            .share_mode(1)
            .open(dir.join(CLIENT))
            .unwrap();
        assert!(crate::cache_cleanup::delete_game_unit(&dir).is_err());
        assert!(installed_in(&versions).is_empty());
        assert!(!dir.join(COMPLETE).exists());
        drop(running);
        crate::cache_cleanup::delete_game_unit_observed(&dir, || {
            assert!(matches!(
                crate::run_leases::installation(),
                Err(crate::native_cache::Error::Busy)
            ));
        })
        .unwrap();
        assert!(!dir.exists());
    }

    /// [#18393](https://github.com/horizon-rust/horizon/issues/18393): a client from before the
    /// capability marker takes no runtime lease and never can, so nothing but the process check
    /// can prove its folder unused — and a shared cache, which any installed build reads without
    /// a lease, stays refused.
    #[test]
    fn a_version_whose_client_predates_runtime_leases_is_removed() {
        let Some(root) = removal_test_root(
            "LEGACY_REMOVE_TEST_ROOT",
            "backend::tests::a_version_whose_client_predates_runtime_leases_is_removed",
        ) else {
            return;
        };
        let root = PathBuf::from(root);
        let versions = root.join("versions");
        let dir = versions.join("v0.1.0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(COMPLETE), b"").unwrap();
        fs::write(dir.join(CLIENT), b"pre-holder game").unwrap();
        assert_eq!(installed_in(&versions), vec!["v0.1.0".to_owned()]);
        // Shared units are read by any installed build, this one included: no proof can free
        // one while a build without leases is installed.
        let cache = root.join("cache/github");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("pack.hpack"), b"whole pack").unwrap();
        assert!(matches!(
            crate::cache_cleanup::delete_game_unit(&cache),
            Err(crate::native_cache::Error::UnprovenExclusion)
        ));
        assert_eq!(fs::read(cache.join("pack.hpack")).unwrap(), b"whole pack");
        // Latest now resolves to a different installation.
        let newer = versions.join("v0.2.0");
        fs::create_dir(&newer).unwrap();
        fs::write(newer.join(COMPLETE), b"").unwrap();
        remove_version("v0.1.0").unwrap();
        assert!(!dir.exists());
        assert_eq!(installed_in(&versions), ["v0.2.0"]);
    }

    /// The removal is irreversible, so it stands when the selection refresh
    /// after it cannot load the settings: the call still succeeds and the
    /// folder is gone (a stale pick resolves through the installed fallbacks).
    #[test]
    fn a_version_is_removed_even_when_the_selection_refresh_fails() {
        let Some(root) = removal_test_root(
            "REMOVE_SETTINGS_FAIL_ROOT",
            "backend::tests::a_version_is_removed_even_when_the_selection_refresh_fails",
        ) else {
            return;
        };
        let root = PathBuf::from(root);
        let versions = root.join("versions");
        let dir = versions.join("v0.1.0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(COMPLETE), b"").unwrap();
        let newer = versions.join("v0.2.0");
        fs::create_dir(&newer).unwrap();
        fs::write(newer.join(COMPLETE), b"").unwrap();
        // Following the removed tag is what the refresh rewrites; the default
        // instance resolves through the newer installed build meanwhile.
        let settings = Settings {
            following: Some("v0.1.0".into()),
            ..Settings::default()
        };
        settings.save().unwrap();
        // The refresh's save writes `settings.{pid}.tmp` first: a directory
        // there makes it fail after the version is already removed.
        fs::create_dir(root.join(format!("settings.{}.tmp", std::process::id()))).unwrap();
        remove_version("v0.1.0").unwrap();
        assert!(!dir.exists(), "the version folder is removed");
    }

    /// [#18393](https://github.com/horizon-rust/horizon/issues/18393): the proof is the check that
    /// nothing runs from the version, so a version somebody still runs is refused whole — the
    /// completion marker stays and the folder stays listed — and the same call removes it once
    /// that program is gone.
    #[test]
    #[cfg(windows)]
    fn a_running_legacy_version_is_refused_whole_and_removed_once_it_closes() {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(root) = removal_test_root(
            "OPEN_LEGACY_TEST_ROOT",
            "backend::tests::a_running_legacy_version_is_refused_whole_and_removed_once_it_closes",
        ) else {
            return;
        };
        let root = PathBuf::from(root);
        let versions = root.join("versions");
        let dir = versions.join("v0.1.0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(COMPLETE), b"").unwrap();
        fs::write(dir.join(CLIENT), b"pre-holder game").unwrap();
        let newer = versions.join("v0.2.0");
        fs::create_dir(&newer).unwrap();
        fs::write(newer.join(COMPLETE), b"").unwrap();
        // A running image refuses writes the way the loader's own handle does, which is what the
        // check standing in for the missing lease looks at.
        let running = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(dir.join(CLIENT))
            .unwrap();
        assert!(remove_version("v0.1.0").is_err());
        assert!(
            dir.join(COMPLETE).exists(),
            "the version stays whole for the retry"
        );
        assert_eq!(installed_in(&versions), ["v0.2.0", "v0.1.0"]);
        drop(running);
        remove_version("v0.1.0").unwrap();
        assert!(!dir.exists());
        assert_eq!(installed_in(&versions), ["v0.2.0"]);
    }

    /// [#18393](https://github.com/horizon-rust/horizon/issues/18393): the dependency veto belongs
    /// to the one removal path, so an automatic cleanup stops at a base an installed native build
    /// takes its resources from as well — not only a removal a player asks for.
    #[test]
    fn a_version_a_native_build_takes_its_resources_from_is_kept() {
        let Some(root) = removal_test_root(
            "DEPENDENT_BASE_TEST_ROOT",
            "backend::tests::a_version_a_native_build_takes_its_resources_from_is_kept",
        ) else {
            return;
        };
        let root = PathBuf::from(root);
        let versions = root.join("versions");
        let base = versions.join("nightly-2026-11-13-9f42064");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join(COMPLETE), b"").unwrap();
        fs::write(base.join(CLIENT), b"pre-holder game").unwrap();
        let build = versions.join("native-phone");
        fs::create_dir_all(&build).unwrap();
        fs::write(build.join(COMPLETE), b"").unwrap();
        fs::write(
            build.join("native-mods.json"),
            format!(
                r#"{{"base":"nightly-2026-11-13-9f42064","horizon":"{}","target":"client","left_out":[]}}"#,
                "0".repeat(40)
            ),
        )
        .unwrap();
        let newer = versions.join("nightly-2026-11-14-aaaaaaa");
        fs::create_dir(&newer).unwrap();
        fs::write(newer.join(COMPLETE), b"").unwrap();
        let refused = remove_version("nightly-2026-11-13-9f42064").unwrap_err();
        assert!(refused.contains("native-phone"), "{refused}");
        assert!(
            base.join(CLIENT).exists(),
            "the base stays while it is needed"
        );
        remove_version("native-phone").unwrap();
        remove_version("nightly-2026-11-13-9f42064").unwrap();
        assert!(!base.exists());
    }

    /// A canonical path loses Windows' verbatim prefix on a drive (horizon-mixins' output
    /// check stats `\\?\C:`, the volume itself, which Windows refuses, os error 1), and keeps
    /// it where there is no drive form.
    #[test]
    fn a_canonical_windows_path_loses_only_a_drives_verbatim_prefix() {
        let plain = |p: &str| plain(PathBuf::from(p));
        assert_eq!(
            plain(r"\\?\C:\Users\me\AppData\Roaming\horizon-launcher\native"),
            PathBuf::from(r"C:\Users\me\AppData\Roaming\horizon-launcher\native")
        );
        // A share has no drive form to fall back to; other paths have no prefix.
        assert_eq!(
            plain(r"\\?\UNC\server\share\native"),
            PathBuf::from(r"\\?\UNC\server\share\native")
        );
        assert_eq!(
            plain("/home/me/.local/share/horizon-launcher/native"),
            PathBuf::from("/home/me/.local/share/horizon-launcher/native")
        );
    }

    /// [#5189](https://github.com/horizon-rust/horizon/issues/5189): MinGW-w64's tools can't
    /// read a non-ASCII path, so the build root is the data folder's resolved ASCII spelling —
    /// which a link's target or a short (8.3) name already is.
    #[test]
    fn the_build_dir_is_a_path_the_tools_can_read() {
        assert!(ascii(Path::new(
            r"C:\Users\me\AppData\Roaming\horizon-launcher"
        )));
        assert!(!ascii(Path::new(
            r"C:\Users\Кириченко Павло\AppData\Roaming\horizon-launcher"
        )));
        assert!(!ascii(Path::new("/høme/me/horizon-launcher")));
        // A space splits windres' include folders, which matters on Windows only.
        let spaced = Path::new(r"C:\Users\Jane Doe\AppData\Roaming\horizon-launcher");
        assert!(ascii(spaced));
        assert_eq!(tool_safe(spaced), !cfg!(windows));
        let built = build_dir();
        assert!(ascii(&built) || cfg!(windows), "{}", built.display());
        // Resolved: the build never sees a link in the path (where the answer is the data
        // folder itself, so already resolved — Windows' other spellings aren't its own).
        if ascii(&built) {
            assert_eq!(
                built,
                built
                    .canonicalize()
                    .map(plain)
                    .unwrap_or_else(|_| built.clone())
            );
        }
    }

    /// The launcher downloads Mojang's game files (client jar, libraries, assets) only for an
    /// account the services said owns the game: never without one, and never past the gate by
    /// the developer option (`Settings::dev_offline`), whose pass has no owner.
    #[test]
    fn mojang_downloads_only_for_an_owner() {
        let dir = std::env::temp_dir().join(format!("horizon-owner-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pins = sources::Pins::read(&serde_json::json!({ "minecraft": {
            "version": "26.3",
            "client_sha1": "00",
            "manifest_sha1": "00",
        }}))
        .unwrap();
        let asked = std::sync::Mutex::new(Vec::<String>::new());
        let fetch = |url: &str| -> Result<Vec<u8>, String> {
            asked.lock().unwrap().push(url.to_string());
            Err("no network in tests".into())
        };
        let log = |_: String| {};
        let cancel = AtomicBool::new(false);
        let refused = download_for(
            &pins,
            &dir,
            Err(account::NoOwner::default()),
            false,
            &fetch,
            &cancel,
            &log,
        )
        .unwrap_err();
        // Ordinary prepare appends the refusal to the missing-Minecraft diagnostic.
        let diagnostic = sources::not_found(&pins.version, &[], Path::new("chosen")) + &refused;
        let (_, remedies) = diagnostic.split_once("\nTo fix it:").unwrap();
        assert_eq!(
            remedies,
            "\n  • Play 26.3 once in the official Minecraft launcher, or in Prism Launcher, \
             MultiMC, the Modrinth App, ATLauncher, GDLauncher or Dawn Client, then prepare again.\
             \n  • Or choose the folder where your launcher keeps Minecraft 26.3 (Minecraft \
             folder › Choose… in the launcher, --minecraft on the command line).\
             \n  • Sign in with a Microsoft account that owns Minecraft: Java Edition to download \
             26.3 from Mojang."
        );
        let no_owner = || Ok(account::Launch::default());
        for (pass, signed_in) in [
            (Err(account::NoOwner::default()), true),
            (no_owner(), false),
            (no_owner(), true),
        ] {
            assert!(download_for(&pins, &dir, pass, signed_in, &fetch, &cancel, &log).is_err());
        }
        assert!(asked.lock().unwrap().is_empty());
        assert!(!dir.exists());
        // An owner: Mojang is asked (and the download fails here, without network).
        let owner = account::Account {
            uuid: "069a79f444e94726a5befca90e38aaf5".into(),
            name: "Notch".into(),
            skin: None,
            cape: None,
        };
        let secrets = serde_json::from_str(
            r#"{"refresh_token":"r","minecraft_token":"t","minecraft_expires_at":1,"owns":true}"#,
        )
        .unwrap();
        let pass = Ok(account::Launch {
            owner: Some((owner, secrets)),
            ..Default::default()
        });
        assert!(download_for(&pins, &dir, pass, true, &fetch, &cancel, &log).is_err());
        assert!(!asked.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);

        // A store that lacks assets is not filled for a non-owner either: nothing is asked.
        fs::create_dir_all(dir.join("assets/indexes")).unwrap();
        fs::write(
            dir.join("assets/indexes/34.json"),
            r#"{"objects":{"a":{"hash":"00","size":1}}}"#,
        )
        .unwrap();
        asked.lock().unwrap().clear();
        for (pass, signed_in) in [(Err(account::NoOwner::default()), true), (no_owner(), true)] {
            assert!(download_for(&pins, &dir, pass, signed_in, &fetch, &cancel, &log).is_err());
        }
        assert!(asked.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);

        // In the sources: one call downloads the game, in `download_for`, and the only caller
        // of that asks the strict gate. Game-file hosts appear nowhere else.
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src.clone()];
        let mut sources = Vec::new();
        while let Some(path) = files.pop() {
            if path.is_dir() {
                files.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else if path.extension().is_some_and(|e| e == "rs") {
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                let in_tests = name.contains("tests") || path.parent().unwrap() != src;
                // The code alone: test modules (this one included) come after it.
                // A Windows checkout has CRLF line ends: the searches below look for "\n".
                let mut text = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
                text.truncate(text.find("#[cfg(test)]").unwrap_or(text.len()));
                sources.push((name, in_tests, text));
            }
        }
        let calls: Vec<_> = sources
            .iter()
            .filter(|(_, tests, _)| !tests)
            .flat_map(|(name, _, text)| {
                text.matches("mojang::download_http(")
                    .map(move |_| name.as_str())
            })
            .collect();
        assert_eq!(calls, ["backend.rs"]);
        let backend = &sources.iter().find(|(n, ..)| n == "backend.rs").unwrap().2;
        let body = |f: &str| {
            let start = backend.find(&format!("\nfn {f}(")).unwrap();
            &backend[start..start + backend[start + 1..].find("\n}\n").unwrap()]
        };
        assert!(body("download_for").contains("mojang::download_http("));
        assert!(body("download_for_owner").contains("account::launch_fresh("));
        assert!(!body("download_for_owner").contains("launch_for_game("));
        // `download_for` is defined once and called once, by `download_for_owner`.
        assert_eq!(backend.matches("download_for(").count(), 2);
        assert!(body("download_for_owner").contains("download_for("));
        // Refilling an incomplete store asks the same gate and names no host or download itself.
        assert!(body("refill_own_store").contains("download_for_owner("));
        assert!(!body("refill_own_store").contains("mojang::"));
        // It runs at start-up, never on Play, which also runs `complete_assets`.
        let public = |f: &str| {
            let start = backend
                .find(&format!(
                    "
pub fn {f}("
                ))
                .unwrap();
            &backend[start
                ..start
                    + backend[start + 1..]
                        .find(
                            "
}
",
                        )
                        .unwrap()]
        };
        assert!(public("reuse_prepared_everywhere").contains("refill_own_store("));
        assert!(!public("complete_assets").contains("refill_own_store("));
        for host in [
            "piston-data",
            "libraries.minecraft.net",
            "resources.download.minecraft.net",
        ] {
            for (name, tests, text) in &sources {
                assert!(
                    *tests || name == "mojang.rs" || !text.contains(host),
                    "{name} names {host}"
                );
            }
        }
    }

    /// A preparation that reuses the imported game files still reads the assets from the
    /// launcher that has them: a Prism Launcher instance's are in the launcher root, linked into
    /// the official layout (jan.sonki on Discord: silent, grey title screen since 0.2.48).
    #[test]
    fn reused_imports_take_the_assets_from_the_launcher_that_has_them() {
        let dir =
            std::env::temp_dir().join(format!("horizon-reused-assets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let client = b"fake client jar";
        let manifest = br#"{"id": "26.3"}"#;
        let write = |path: &str, data: &[u8]| {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        let prism = "PrismLauncher";
        write(
            &format!("{prism}/libraries/com/mojang/minecraft/26.3/minecraft-26.3-client.jar"),
            client,
        );
        write(&format!("{prism}/assets/indexes/34.json"), b"{}");
        let instance = dir.join(prism).join("instances/26.3/minecraft");
        fs::create_dir_all(&instance).unwrap();
        let pins = sources::Pins::read(&serde_json::json!({ "minecraft": {
            "version": "26.3",
            "client_sha1": sources::sha1_hex(client),
            "manifest_sha1": sources::sha1_hex(manifest),
        }}))
        .unwrap();
        let linked = dir.join("linked");
        let fetch = |_: &str| Ok(manifest.to_vec());
        let lines = std::cell::RefCell::new(Vec::new());
        let log = |line: String| lines.borrow_mut().push(line);
        let resolved = sources::resolve(&instance, &pins, &[], &linked, None, &fetch, &log);
        let folder = prepare_store::assets_folder(resolved, &instance, "26.3", &log);
        assert_eq!(folder, linked);
        assert!(folder.join("assets/indexes/34.json").is_file());

        // Nothing found: the chosen folder, and a line saying what the game will lack.
        let empty = dir.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let resolved = sources::resolve(&empty, &pins, &[], &linked, None, &fetch, &log);
        assert_eq!(
            prepare_store::assets_folder(resolved, &empty, "26.3", &log),
            empty
        );
        assert!(lines.borrow().last().unwrap().contains("will be silent"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn native_resources_resolve_to_the_base_and_prevent_its_removal() {
        const ACTOR: &str = "HORIZON_RESOURCE_TEST_ACTOR";
        if std::env::var_os(ACTOR).is_none() {
            let home = tempfile::tempdir().unwrap();
            assert!(Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "backend::tests::native_resources_resolve_to_the_base_and_prevent_its_removal",
                    "--nocapture"
                ])
                .env(ACTOR, "1")
                .env("HORIZON_LAUNCHER_HOME", home.path())
                .status()
                .unwrap()
                .success());
            return;
        }
        let base = format!("resource-test-{}", std::process::id());
        let native = format!("native-resource-test-{}", std::process::id());
        let base_dir = version_dir(&base);
        let native_dir = version_dir(&native);
        fs::create_dir_all(&base_dir).unwrap();
        fs::create_dir_all(&native_dir).unwrap();
        fs::write(base_dir.join(COMPLETE), "").unwrap();
        fs::write(native_dir.join(COMPLETE), "").unwrap();
        fs::write(native_dir.join("native-mods.json"), serde_json::json!({
            "base": base, "horizon": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "target": "client"
        }).to_string()).unwrap();
        assert_eq!(resources(&native), resources(&base));
        assert_eq!(
            prepared_in(&native),
            base,
            "preparing the build prepares its base"
        );
        assert_eq!(prepared_in(&base), base);
        // What `prepare --version` resolves to: the base it prepares, and the build it names.
        assert_eq!(
            prepare_target(&native),
            (base.clone(), Some(native.clone()))
        );
        assert_eq!(prepare_target(&base), (base.clone(), None));
        assert!(crate::native_mods::resource_dependents(&base));
        assert!(remove_version(&base).is_err());
        assert!(base_dir.join(COMPLETE).exists());
        fs::remove_dir_all(&base_dir).unwrap();
        let error = need_prepared(&native).unwrap_err();
        assert!(error.contains(&base), "{error}");
        fs::remove_dir_all(&native_dir).unwrap();
        assert!(!crate::native_mods::resource_dependents(&base));
    }

    #[test]
    fn resources_without_sounds_are_reported() {
        let dir = std::env::temp_dir().join(format!("horizon-no-sounds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("assets/minecraft/textures")).unwrap();
        fs::write(dir.join(RESOURCES_MANIFEST), "{}").unwrap();
        assert!(!sounds_in(&dir));
        fs::write(dir.join("assets/minecraft/sounds.json"), "{}").unwrap();
        assert!(sounds_in(&dir));
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(
            resources_summary(true, true, "26.3"),
            "Prepared for Minecraft 26.3"
        );
        let silent = resources_summary(true, false, "26.3");
        assert!(silent.contains("without its sounds") && silent.contains("Prepare again"));
        // Not prepared says only that, sounds or not.
        assert_eq!(
            resources_summary(false, false, "26.3"),
            resources_summary(false, true, "26.3")
        );
    }

    #[test]
    fn each_mac_picks_the_build_for_its_processor() {
        assert_eq!(
            platform_assets("macos", "aarch64"),
            Some((
                "horizon-macos-arm64.zip",
                "horizon-launcher-macos-arm64.zip"
            ))
        );
        assert_eq!(
            platform_assets("macos", "x86_64"),
            Some(("horizon-macos-x64.zip", "horizon-launcher-macos-x64.zip"))
        );
        assert_eq!(
            platform_assets("windows", "x86_64"),
            Some((
                "horizon-windows-x64.zip",
                "horizon-launcher-windows-x64.zip"
            ))
        );
        assert_eq!(
            platform_assets("windows", "aarch64"),
            Some((
                "horizon-windows-arm64.zip",
                "horizon-launcher-windows-arm64.zip"
            ))
        );
        assert_eq!(platform_assets("linux", "aarch64"), None);
        assert_eq!(platform_assets("macos", "x86"), None);
        assert_eq!(
            ASSET,
            platform_assets(std::env::consts::OS, std::env::consts::ARCH).map(|(game, _)| game)
        );
        assert_eq!(
            game_fallback_for("windows", "aarch64"),
            Some("horizon-windows-x64.zip")
        );
        assert_eq!(game_fallback_for("windows", "x86_64"), None);
        assert_eq!(game_fallback_for("macos", "aarch64"), None);
    }

    /// A snapshot is never listed, so no update or version list offers it, even once one is
    /// installed (`release_selection::snapshot` finds one by its tag alone).
    #[test]
    fn a_snapshot_is_never_offered_or_picked_as_an_update() {
        const SNAPSHOT: &str = "snapshot-2026-11-13-bbbbbbb";
        let zip = "horizon-windows-x64.zip";
        let asset = |tag: &str| serde_json::json!([{"name": zip, "browser_download_url": format!("https://example.test/{tag}/{zip}"), "size": 1}]);
        let list = serde_json::json!([
            {"tag_name": SNAPSHOT, "name": "Snapshot 2026-11-13 · bbbbbbb", "prerelease": true,
             "published_at": "2026-11-13T10:00:00Z", "assets": asset(SNAPSHOT)},
            {"tag_name": "nightly", "name": "Nightly 2026-11-12 · aaaaaaa", "prerelease": true,
             "published_at": "2026-11-12T10:00:00Z", "assets": asset("nightly")},
            {"tag_name": "v0.2.81", "name": "v0.2.81", "published_at": "2026-10-01T10:00:00Z",
             "assets": asset("v0.2.81")},
        ]);
        let releases = game_releases_with(&listed(&list), Some(zip), None);
        assert_eq!(
            releases.iter().map(|r| r.tag.as_str()).collect::<Vec<_>>(),
            ["nightly-2026-11-12-aaaaaaa", "v0.2.81"]
        );
        for installed in [vec![], vec![SNAPSHOT.to_owned()]] {
            let update = horizon_update(&releases, &installed).unwrap();
            assert_eq!(update.tag, "nightly-2026-11-12-aaaaaaa", "{installed:?}");
        }
        // A snapshot the developer selected stays selected when that Nightly installs as an
        // update, whether it is the only version installed or beside a release.
        for installed in [
            vec![SNAPSHOT.to_owned()],
            vec![SNAPSHOT.to_owned(), "v0.2.81".into()],
        ] {
            assert!(
                !select_after_update(Some(SNAPSHOT), &installed),
                "{installed:?}"
            );
        }
    }

    /// The ARM64 Windows launcher installs the ARM64 build where a release has one, and the x64
    /// build (under emulation) from the releases that have only that, checked against that file's
    /// signed checksum.
    #[test]
    fn an_arm64_windows_launcher_falls_back_to_the_x64_game() {
        let (arm, x64) = ("horizon-windows-arm64.zip", "horizon-windows-x64.zip");
        let asset = |name: &str, url: &str| serde_json::json!({"name": name, "browser_download_url": url, "size": 1});
        let list = serde_json::json!([
            {"tag_name": "v2026.11.05", "assets": [
                asset(x64, "https://example.test/v2026.11.05/horizon-windows-x64.zip"),
                asset(arm, "https://example.test/v2026.11.05/horizon-windows-arm64.zip")]},
            {"tag_name": "v2026.11.04", "assets": [
                asset(x64, "https://example.test/v2026.11.04/horizon-windows-x64.zip")]},
            {"tag_name": "v2026.11.03", "assets": []},
        ]);
        let releases = game_releases_with(&listed(&list), Some(arm), Some(x64));
        let urls: Vec<_> = releases
            .iter()
            .map(|r| {
                r.asset
                    .as_ref()
                    .map(|(url, _)| url.rsplit('/').next().unwrap())
            })
            .collect();
        assert_eq!(urls, [Some(arm), Some(x64), None]);
        let tags = listed(&list);
        let installs: Vec<_> = releases
            .iter()
            .map(|r| listed_asset(tags.tag(&r.tag).unwrap(), Some(arm), Some(x64)))
            .collect();
        assert_eq!(installs, [Some(arm), Some(x64), None]);

        // An x64 launcher, on any Windows, never looks at the ARM64 build.
        let x64_only = game_releases_with(&listed(&list), Some(x64), None);
        assert!(x64_only[..2]
            .iter()
            .all(|r| r.asset.as_ref().unwrap().0.ends_with(x64)));
    }

    #[test]
    fn a_game_architecture_choice_is_independent_of_the_launcher_process() {
        let (arm, x64) = ("horizon-windows-arm64.zip", "horizon-windows-x64.zip");
        // GetNativeSystemInfo reports ARM64 even when std::env::consts::ARCH is x86_64.
        assert!(supports_game_architecture_choice(
            "windows",
            Some("aarch64")
        ));
        assert!(!supports_game_architecture_choice(
            "windows",
            Some("x86_64")
        ));
        assert!(!supports_game_architecture_choice("linux", Some("aarch64")));

        // An x64 launcher keeps the legacy x64 default, but can opt into ARM64.
        assert_eq!(
            game_assets_for("windows", Some("aarch64"), "x86_64", GameArchitecture::Auto),
            Some((x64, None))
        );
        assert_eq!(
            game_assets_for(
                "windows",
                Some("aarch64"),
                "x86_64",
                GameArchitecture::Arm64
            ),
            Some((arm, Some(x64)))
        );

        // The ARM64 launcher defaults to ARM64 and can choose x64 for compatibility.
        assert_eq!(
            game_assets_for(
                "windows",
                Some("aarch64"),
                "aarch64",
                GameArchitecture::Auto
            ),
            Some((arm, Some(x64)))
        );
        assert_eq!(
            game_assets_for("windows", Some("aarch64"), "aarch64", GameArchitecture::X64),
            Some((x64, None))
        );

        // Native x64 Windows and the other platforms keep their old process-based selection.
        assert_eq!(
            game_assets_for("windows", Some("x86_64"), "x86_64", GameArchitecture::Arm64),
            Some((x64, None))
        );
        assert_eq!(
            game_assets_for("linux", None, "x86_64", GameArchitecture::Arm64),
            Some(("horizon-linux-x86_64.tar.gz", None))
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_native_architecture_detection_sees_the_host_under_emulation() {
        let native = native_windows_architecture().expect("supported Windows machine");
        assert!(matches!(native, "x86_64" | "aarch64"));
        if std::env::var_os("HORIZON_TEST_EXPECT_NATIVE_ARM64").is_some() {
            assert_eq!(std::env::consts::ARCH, "x86_64");
            assert_eq!(native, "aarch64");
        }
        if native == "aarch64" {
            assert!(supports_game_architecture_choice("windows", Some(native)));
            let (asset, fallback) = game_assets_for(
                "windows",
                Some(native),
                std::env::consts::ARCH,
                GameArchitecture::Auto,
            )
            .unwrap();
            if std::env::consts::ARCH == "x86_64" {
                assert_eq!((asset, fallback), ("horizon-windows-x64.zip", None));
            } else {
                assert_eq!(
                    (asset, fallback),
                    ("horizon-windows-arm64.zip", Some("horizon-windows-x64.zip"))
                );
            }
        }
    }

    #[test]
    fn selected_architecture_uses_available_assets_and_only_the_safe_fallback() {
        let arm = "horizon-windows-arm64.zip";
        let x64 = "horizon-windows-x64.zip";
        let asset = |name: &str| serde_json::json!({"name": name, "browser_download_url": format!("https://example.test/{name}"), "size": 1});
        let list = serde_json::json!([
            {"tag_name": "v2026.11.05", "assets": [asset(x64), asset(arm)]},
            {"tag_name": "v2026.11.04", "assets": [asset(x64)]},
            {"tag_name": "v2026.11.03", "assets": []}
        ]);

        let arm_choice = game_releases_with(&listed(&list), Some(arm), Some(x64));
        assert_eq!(
            arm_choice
                .iter()
                .map(|release| release
                    .asset
                    .as_ref()
                    .and_then(|(url, _)| url.rsplit('/').next()))
                .collect::<Vec<_>>(),
            [Some(arm), Some(x64), None]
        );
        let tags = listed(&list);
        let installed = |release: &Release, asset, fallback| {
            listed_asset(tags.tag(&release.tag).unwrap(), asset, fallback)
        };
        assert_eq!(installed(&arm_choice[0], Some(arm), Some(x64)), Some(arm));
        assert_eq!(installed(&arm_choice[1], Some(arm), Some(x64)), Some(x64));
        assert_eq!(installed(&arm_choice[2], Some(arm), Some(x64)), None);

        let x64_choice = game_releases_with(&listed(&list), Some(x64), None);
        assert!(x64_choice.iter().take(2).all(|release| release
            .asset
            .as_ref()
            .unwrap()
            .0
            .ends_with(x64)));
        assert_eq!(
            installed(&arm_choice[0], Some(x64), None),
            Some(x64),
            "the choice at install time picks the file, never the release's shown address"
        );
        assert_eq!(installed(&arm_choice[1], Some(arm), None), None);
    }

    /// The file installed is chosen from the list's pins, whatever the bases' addresses look like.
    #[test]
    fn a_base_with_the_file_in_its_query_still_installs() {
        let name = "horizon-linux-x86_64.tar.gz";
        let mut releases = listed(&serde_json::json!([
            {"tag_name": "v2026.11.05", "assets": [{"name": name, "size": 1}]}
        ]));
        releases.bases = vec!["https://m.example/download/{tag}?file={file}".into()];
        let shown = game_releases_with(&releases, Some(name), None);
        assert_eq!(
            shown[0].asset.as_ref().unwrap().0,
            format!("https://m.example/download/v2026.11.05?file={name}")
        );
        let entry = releases.tag("v2026.11.05").unwrap();
        assert_eq!(listed_asset(entry, Some(name), None), Some(name));
    }

    #[test]
    fn selected_game_build_and_safe_fallback_satisfy_the_saved_choice() {
        let fallback = InstalledGameArchitecture {
            requested: GameArchitecture::Arm64,
            binary: GameArchitecture::X64,
        };
        assert!(installed_architecture_matches(
            GameArchitecture::Arm64,
            fallback
        ));
        assert!(installed_architecture_matches(
            GameArchitecture::X64,
            fallback
        ));
        assert!(!installed_architecture_matches(
            GameArchitecture::Arm64,
            InstalledGameArchitecture {
                requested: GameArchitecture::X64,
                binary: GameArchitecture::X64,
            }
        ));
    }

    #[test]
    fn updates_reinstall_only_when_the_selected_game_architecture_needs_a_new_build() {
        let arm_fallback = InstalledGameArchitecture {
            requested: GameArchitecture::Arm64,
            binary: GameArchitecture::X64,
        };
        let old_x64 = InstalledGameArchitecture {
            requested: GameArchitecture::X64,
            binary: GameArchitecture::X64,
        };
        let arm = InstalledGameArchitecture {
            requested: GameArchitecture::Arm64,
            binary: GameArchitecture::Arm64,
        };

        assert!(!game_architecture_install_needed(
            GameArchitecture::Arm64,
            GameArchitecture::X64,
            Some(arm_fallback),
        ));
        assert!(game_architecture_install_needed(
            GameArchitecture::Arm64,
            GameArchitecture::X64,
            Some(old_x64),
        ));
        assert!(game_architecture_install_needed(
            GameArchitecture::Arm64,
            GameArchitecture::Arm64,
            Some(arm_fallback),
        ));
        assert!(!game_architecture_install_needed(
            GameArchitecture::Arm64,
            GameArchitecture::Arm64,
            Some(arm),
        ));
    }

    #[test]
    fn native_mod_builds_report_when_the_selected_game_has_no_matching_compiler() {
        assert_eq!(
            native_mod_architecture_message(GameArchitecture::X64, GameArchitecture::Arm64),
            Some(
                "Native mods cannot build for the selected ARM64 game yet. The available compiler builds x64 only."
            )
        );
        assert_eq!(
            native_mod_architecture_message(GameArchitecture::Arm64, GameArchitecture::X64),
            Some(
                "Native mods cannot build for the selected x64 game yet. This ARM64 launcher has no matching compiler."
            )
        );
        assert_eq!(
            native_mod_architecture_message(GameArchitecture::Arm64, GameArchitecture::Arm64),
            None
        );
    }

    #[test]
    fn windows_pe_machine_types_identify_the_installed_game_architecture() {
        let pe = |machine: u16| {
            let mut bytes = vec![0; 0x86];
            bytes[..2].copy_from_slice(b"MZ");
            bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            bytes[0x80..0x84].copy_from_slice(b"PE\x00\x00");
            bytes[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
            bytes
        };
        assert_eq!(pe_architecture(&pe(0x8664)), Some(GameArchitecture::X64));
        assert_eq!(pe_architecture(&pe(0xaa64)), Some(GameArchitecture::Arm64));
        assert_eq!(pe_architecture(b"not a PE executable"), None);
    }

    /// launcher.yml publishes a release even when its ARM64 build failed. An ARM64 launcher then
    /// stays on its version until a release has its own zip: it never takes the x64 one.
    #[test]
    fn an_arm64_launcher_skips_a_release_without_its_zip() {
        let (arm, x64) = (
            "horizon-launcher-windows-arm64.zip",
            "horizon-launcher-windows-x64.zip",
        );
        let asset = |name: &str| serde_json::json!({"name": name, "browser_download_url": format!("https://example.test/{name}"), "size": 1});
        let list = serde_json::json!([
            {"tag_name": "launcher@0.30.0", "assets": [asset(x64)]},
            {"tag_name": "launcher@0.29.0", "assets": [asset(x64), asset(arm)]},
        ]);
        let releases = parse_releases(&listed(&list), Some(arm), is_launcher_tag);
        assert!(launcher_update_from(&releases, "launcher@0.29.0").is_none());
        let update = launcher_update_from(&releases, "launcher@0.28.0").unwrap();
        assert_eq!(update.tag, "launcher@0.29.0");
        assert!(update.asset.unwrap().0.ends_with(arm));
    }

    /// Every launcher asset a launcher looks for is one the fork's release workflow builds and
    /// publishes. The game's own assets still come from the upstream releases, which this fork
    /// does not build.
    #[test]
    fn game_platform_assets_are_published() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let launcher = fs::read_to_string(repo.join(".github/workflows/launcher.yml")).unwrap();
        for (os, arch, _, launcher_asset) in PLATFORMS {
            assert!(
                launcher.contains(&format!("asset: {launcher_asset}")),
                "launcher.yml builds no {launcher_asset} ({os} {arch})"
            );
        }
    }

    #[test]
    fn game_launch_omits_the_launcher_path() {
        let cmd = client_command("v2026.10.13");
        assert!(cmd
            .get_envs()
            .any(|(key, value)| key == "HORIZON_LAUNCHER_EXE" && value.is_none()));
    }

    #[test]
    fn the_game_plays_under_its_own_audio_stream_name() {
        if std::env::var_os("PIPEWIRE_PROPS").is_some() {
            return;
        }
        let cmd = client_command("v2026.10.13");
        let props = cmd
            .get_envs()
            .find(|(k, _)| *k == "PIPEWIRE_PROPS")
            .and_then(|(_, v)| v);
        assert!(props.is_some_and(|v| {
            v.to_string_lossy()
                .contains("application.name = \"Horizon\"")
        }));
    }

    #[test]
    fn a_crash_after_the_vulkan_adapter_line_and_before_the_first_frame_is_a_start_crash() {
        let start = [
            "Horizon: resources loaded in 11.3s; 35723 block states, 1658 items, 67 biomes",
            "Horizon renderer: Intel(R) HD Graphics 530 (Vulkan, IntegratedGpu)",
        ];
        let vulkan = Some((StartCrash::Vulkan, false));
        assert_eq!(renderer_start_crash(start), vulkan);
        // Step lines after the adapter, one ending in a parenthesis, keep it a start crash.
        let step = [
            start[1],
            "Horizon renderer: device ready; configuring the surface (1920x1080 Bgra8Unorm, Fifo)",
            "Horizon renderer: creating the pipelines",
        ];
        assert_eq!(renderer_start_crash(step), vulkan);
        // A crash after the first frame is the game's, not the renderer start's.
        let later = [start[1], "Horizon: first frame after 812 ms"];
        assert_eq!(renderer_start_crash(later), None);
        // Already on DirectX 12, or no renderer yet: nothing to switch.
        let dx12 = ["Horizon renderer: Intel(R) HD Graphics 530 (Dx12, IntegratedGpu)"];
        assert_eq!(renderer_start_crash(dx12), None);
        assert_eq!(renderer_start_crash(&start[..1]), None);
        // Vulkan failed to open and DirectX 12 took over: its line is the last adapter.
        assert_eq!(renderer_start_crash([start[1], dx12[0]]), None);
    }

    /// #18291, #18518: Intel's OpenGL 4.0 driver for Ivy Bridge dies building the pipelines; the
    /// game's output, as #18518 reported it, from its first renderer line to its last.
    #[test]
    fn a_crash_after_the_opengl_adapter_line_and_before_the_first_frame_is_an_opengl_start_crash() {
        let log = [
            "Horizon renderer: asking Vulkan for a graphics device",
            "Horizon renderer: trying DirectX 12 (Vulkan surface: Failed to create surface for any enabled backend: {})",
            "Horizon renderer: DirectX 12 has no conformant adapter (DirectX 12: only a software adapter (Microsoft Basic Render Driver)); asking again for the ones wgpu hides as non-conformant",
            "Horizon renderer: trying OpenGL (Vulkan surface: Failed to create surface for any enabled backend: {}; DirectX 12: only a software adapter (Microsoft Basic Render Driver))",
            "Horizon renderer: Intel(R) HD Graphics (Gl, IntegratedGpu)",
            "Horizon renderer: requesting the device (driver 4.0.0 - Build 10.18.10.5161) with features [CLEAR_TEXTURE | TIMESTAMP_QUERY] and the adapter's limits (buffers up to 2147483647 bytes)",
            "Horizon renderer: device ready; configuring the surface (1280x720 Bgra8Unorm, Fifo)",
            "Horizon renderer: HDR output not offered by this display",
            "Horizon renderer: creating the pipelines",
        ];
        assert_eq!(renderer_start_crash(log), Some((StartCrash::OpenGl, false)));
        let framed = [log[4], log[8], "Horizon: first frame after 2310 ms"];
        assert_eq!(renderer_start_crash(framed), None);
        // Vulkan had a device but OpenGL took over later: OpenGL's crash, not Vulkan's.
        let vulkan = "Horizon renderer: Intel(R) HD Graphics 4000 (Vulkan, IntegratedGpu)";
        assert_eq!(
            renderer_start_crash([vulkan, log[4], log[8]]),
            Some((StartCrash::OpenGl, false))
        );
        // #32817: Vulkan's driver dies while it is asked for a GPU, and other threads go on. Once
        // another API was asked, the crash is not that one.
        let asking = |lines: &[&str]| renderer_start_crash(lines);
        let loading = "Horizon: UI bundle ready after 610 ms";
        assert_eq!(asking(&[log[0], loading]), Some((StartCrash::Vulkan, true)));
        assert_eq!(asking(&log[..2]), None);
        assert_eq!(asking(&log[..4]), None);
        assert_eq!(
            asking(&[log[0], vulkan, log[1]]),
            Some((StartCrash::Vulkan, false))
        );
    }

    /// #32817: on Auto the next start skips Vulkan after it crashed while it was asked for a GPU; a
    /// game too old to take the note gets the API switch instead. The player's own choice and the
    /// environment's stay.
    #[test]
    fn a_vulkan_crash_while_asking_for_a_gpu_skips_vulkan_on_auto_only() {
        let home = tempfile::tempdir().unwrap();
        let (note, settings) = (
            home.path().join(SKIP_API_FILE),
            home.path().join(GRAPHICS_FILE),
        );
        let crash = |env| {
            let (home, log) = (
                home.path(),
                ["Horizon renderer: asking Vulkan for a graphics device"],
            );
            start_crash_action_with_env(log, "windows", home, home, "", env, false)
        };

        fs::write(&settings, "graphicsApi:vulkan\n").unwrap();
        assert!(matches!(
            crash(None),
            Some(StartCrashAction::Manual {
                crashed: "Vulkan",
                fallback: Some(("dx12", _)),
                ..
            })
        ));
        fs::write(&settings, "graphicsApi:auto\n").unwrap();
        assert!(matches!(
            crash(Some("vulkan")),
            Some(StartCrashAction::EnvOverride { .. })
        ));
        assert!(!note.exists());

        assert_eq!(
            crash(None),
            Some(StartCrashAction::Skipped { crashed: "Vulkan" })
        );
        assert_eq!(fs::read_to_string(&note).unwrap(), "api:vulkan\n");
        assert_eq!(fs::read_to_string(&settings).unwrap(), "graphicsApi:auto\n");

        // The next start left the note: an older game.
        assert!(matches!(
            crash(None),
            Some(StartCrashAction::Switched { .. })
        ));
        assert_eq!(fs::read_to_string(&settings).unwrap(), "graphicsApi:dx12\n");
        assert!(!note.exists());
    }

    /// A game that skips Vulkan already and crashes in it as its last resort drops another note:
    /// nothing is written or promised.
    #[test]
    fn a_vulkan_crash_behind_a_hold_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let settings = home.path().join(GRAPHICS_FILE);
        let held = "graphicsApi:auto\nwatchdogApi:opengl\n";
        fs::write(&settings, held).unwrap();
        let log = [
            "Horizon renderer: asking OpenGL for a graphics device",
            "Horizon renderer: asking Vulkan for a graphics device",
        ];
        assert_eq!(
            start_crash_action_with_env(log, "linux", home.path(), home.path(), "", None, false),
            None
        );
        assert!(!home.path().join(SKIP_API_FILE).exists());
        assert_eq!(fs::read_to_string(&settings).unwrap(), held);
    }

    /// Where each start crash sends Auto: DirectX 12 on Windows after either (#746, #18291);
    /// on Linux OpenGL after Vulkan (#4293) and nothing after OpenGL; nothing on macOS.
    #[test]
    fn a_start_crash_falls_back_by_api_and_system() {
        let (vulkan, gl) = (StartCrash::Vulkan, StartCrash::OpenGl);
        let api = |crashed, os| start_crash_fallback(crashed, os).map(|(api, _)| api);
        assert_eq!(api(vulkan, "windows"), Some("dx12"));
        assert_eq!(api(gl, "windows"), Some("dx12"));
        assert_eq!(api(vulkan, "linux"), Some("opengl"));
        assert_eq!(api(gl, "linux"), None);
        assert_eq!(api(vulkan, "macos"), None);
        assert_eq!(api(gl, "macos"), None);
    }

    #[test]
    fn a_renderer_start_crash_switches_auto_to_dx12_once() {
        let home = std::env::temp_dir().join(format!("horizon-dx12-switch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        // No settings file yet: one with the API alone.
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(true));
        assert_eq!(
            fs::read_to_string(home.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:dx12\n"
        );
        // Already DirectX 12, or the player's own Vulkan: left alone.
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(false));
        fs::write(home.join(GRAPHICS_FILE), "sky:false\ngraphicsApi:vulkan\n").unwrap();
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(false));
        // Auto becomes DirectX 12 and the other settings stay.
        fs::write(
            home.join(GRAPHICS_FILE),
            "sky:false\ngraphicsApi:auto\nfog:true\n",
        )
        .unwrap();
        #[cfg(unix)]
        let mut open = fs::File::open(home.join(GRAPHICS_FILE)).unwrap();
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(true));
        #[cfg(unix)]
        {
            let mut old = String::new();
            std::io::Read::read_to_string(&mut open, &mut old).unwrap();
            assert_eq!(old, "sky:false\ngraphicsApi:auto\nfog:true\n");
        }
        assert_eq!(
            fs::read_to_string(home.join(GRAPHICS_FILE)).unwrap(),
            "sky:false\ngraphicsApi:dx12\nfog:true\n"
        );
        // Duplicate lines: the last one is the effective value, as everywhere else.
        fs::write(
            home.join(GRAPHICS_FILE),
            "graphicsApi:vulkan\ngraphicsApi:auto\n",
        )
        .unwrap();
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(true));
        assert_eq!(
            fs::read_to_string(home.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:dx12\n"
        );
        fs::write(
            home.join(GRAPHICS_FILE),
            "graphicsApi:auto\ngraphicsApi:vulkan\n",
        )
        .unwrap();
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(false));
        assert_eq!(
            fs::read_to_string(home.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:auto\ngraphicsApi:vulkan\n"
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// Stop ends a starting game too, without a report: only a driver's crash switches the API.
    #[test]
    fn stop_is_not_a_native_crash() {
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            let exit = |code: u32| native_crash_exit(std::process::ExitStatus::from_raw(code));
            assert!(exit(0xC000_0005), "access violation");
            assert!(exit(0xC000_0409), "fail fast");
            assert!(!exit(1), "Stop's TerminateProcess");
            assert!(!exit(0));
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            // Raw wait statuses: a signal number alone, or an exit code shifted by 8.
            let exit = |raw: i32| native_crash_exit(std::process::ExitStatus::from_raw(raw));
            for signal in [libc::SIGSEGV, libc::SIGABRT, libc::SIGBUS] {
                assert!(exit(signal));
                assert!(exit((128 + signal) << 8));
            }
            for signal in [libc::SIGKILL, libc::SIGTERM, libc::SIGINT] {
                assert!(!exit(signal));
                assert!(!exit((128 + signal) << 8));
            }
            assert!(exit(1 << 8), "older run holders");
            assert!(!exit(101 << 8), "Rust panic");
            assert!(!exit(2 << 8));
        }
    }

    /// Video Settings' Graphics API (options.txt) is the player's own choice under `graphicsApi:auto`.
    #[test]
    fn an_api_chosen_in_options_txt_is_not_switched() {
        let home = std::env::temp_dir().join(format!("horizon-options-api-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(GRAPHICS_FILE), "graphicsApi:auto\n").unwrap();
        fs::write(
            home.join("options.txt"),
            "version:4790\npreferredGraphicsBackend:\"opengl\"\n",
        )
        .unwrap();
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(false));
        assert_eq!(
            fs::read_to_string(home.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:auto\n"
        );
        fs::write(
            home.join("options.txt"),
            "version:4790\npreferredGraphicsBackend:\"default\"\n",
        )
        .unwrap();
        assert_eq!(switch_from_auto(&home, "dx12"), Ok(true));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn linux_opengl_start_crash_releases_deferred_vulkan_only_on_auto() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(GRAPHICS_FILE);
        let crash = || {
            start_crash_action_with_env(
                ["Horizon renderer: GPU (Gl, IntegratedGpu)"],
                "linux",
                home.path(),
                home.path(),
                "",
                None,
                false,
            )
        };
        fs::write(
            &file,
            "graphicsApi:auto\nlostDriver:Vulkan GPU\nvsync:true\n",
        )
        .unwrap();
        assert_eq!(
            crash(),
            Some(StartCrashAction::Switched {
                crashed: "OpenGL",
                api_label: "Auto"
            })
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "graphicsApi:auto\nvsync:true\n"
        );
        assert_eq!(crash(), None);
        let manual = "graphicsApi:opengl\nlostDriver:Vulkan GPU\n";
        fs::write(&file, manual).unwrap();
        assert!(matches!(crash(), Some(StartCrashAction::Manual { .. })));
        assert_eq!(fs::read_to_string(file).unwrap(), manual);
    }

    #[test]
    fn launcher_switch_after_an_opengl_crash_replaces_the_games_api_holds() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(GRAPHICS_FILE);
        fs::write(
            &file,
            "graphicsApi:auto\nwatchdogApi:opengl\nwatchdogDriver:Gl gpu\nlostDriver:Dx12 gpu\nsafeStart:Dx12 gpu\n",
        )
        .unwrap();
        assert_eq!(
            switch_after_start_crash(home.path(), home.path(), "dx12", "nightly-1"),
            Ok(true)
        );
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            "graphicsApi:dx12\nsafeStart:Dx12 gpu\n"
        );
        assert_eq!(switch_from_auto(home.path(), "vulkan"), Ok(false));
    }

    /// An instance that chose its own API crashes: neither its home nor the game home switches.
    #[test]
    fn a_start_crash_switches_the_game_home_only_after_the_crashed_runs_own() {
        let root = std::env::temp_dir().join(format!("horizon-run-switch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (run, game) = (root.join("instance"), root.join("game"));
        fs::create_dir_all(&run).unwrap();
        fs::create_dir_all(&game).unwrap();
        fs::write(run.join(GRAPHICS_FILE), "graphicsApi:opengl\n").unwrap();
        fs::write(game.join(GRAPHICS_FILE), "graphicsApi:auto\n").unwrap();
        assert_eq!(
            switch_after_start_crash(&run, &game, "dx12", "nightly-1"),
            Ok(false)
        );
        assert_eq!(
            fs::read_to_string(game.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:auto\n"
        );
        assert!(!run.join(api_fallback::FILE).exists());
        assert!(!game.join(api_fallback::FILE).exists());
        // On Auto, the run's home and the game home both switch.
        fs::write(run.join(GRAPHICS_FILE), "graphicsApi:auto\n").unwrap();
        assert_eq!(
            switch_after_start_crash(&run, &game, "dx12", "nightly-1"),
            Ok(true)
        );
        for home in [&run, &game] {
            assert_eq!(
                fs::read_to_string(home.join(GRAPHICS_FILE)).unwrap(),
                "graphicsApi:dx12\n"
            );
            // Each home that switched says so, and asks its instance's player about it.
            let switch = api_fallback::read(home).switch.unwrap();
            assert_eq!(
                (
                    switch.from.as_str(),
                    switch.to.as_str(),
                    switch.build.as_str()
                ),
                ("auto", "dx12", "nightly-1")
            );
            assert!(api_fallback::notice(home, "windows").is_some());
        }
        // Linux's switch to OpenGL stays as it was: no record and no notice.
        for home in [&run, &game] {
            fs::write(
                home.join(GRAPHICS_FILE),
                "graphicsApi:auto
",
            )
            .unwrap();
            fs::remove_file(home.join(api_fallback::FILE)).unwrap();
        }
        assert_eq!(
            switch_after_start_crash(&run, &game, "opengl", "nightly-1"),
            Ok(true)
        );
        for home in [&run, &game] {
            assert!(!home.join(api_fallback::FILE).exists());
            assert_eq!(api_fallback::notice(home, "linux"), None);
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// #4293: an Ivy Bridge on Linux whose Vulkan driver (Mesa's hasvk) crashes at the renderer's
    /// start plays on OpenGL next time.
    #[test]
    fn a_vulkan_start_crash_on_linux_switches_auto_to_opengl() {
        let (api, _) = start_crash_fallback(StartCrash::Vulkan, "linux").unwrap();
        let home = std::env::temp_dir().join(format!("horizon-gl-switch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(GRAPHICS_FILE), "graphicsApi:auto\nvsync:true\n").unwrap();
        assert_eq!(switch_from_auto(&home, api), Ok(true));
        assert_eq!(
            fs::read_to_string(home.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:opengl\nvsync:true\n"
        );
        // The next crash (OpenGL had no GPU either and Vulkan ran again) leaves it: no loop.
        assert_eq!(switch_from_auto(&home, api), Ok(false));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn start_crash_action_guides_players_who_chose_their_own_api() {
        let root =
            std::env::temp_dir().join(format!("horizon-manual-crash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let gl_log = [
            "Horizon renderer: Intel(R) HD Graphics 4000 (Gl, IntegratedGpu)",
            "Horizon renderer: creating the pipelines",
        ];
        let vk_log = [
            "Horizon renderer: Intel(R) HD Graphics 4000 (Vulkan, IntegratedGpu)",
            "Horizon renderer: creating the pipelines",
        ];

        // Manual graphicsApi:opengl keeps the setting and returns Manual guidance.
        fs::write(root.join(GRAPHICS_FILE), "graphicsApi:opengl\n").unwrap();
        assert_eq!(
            start_crash_action_with_env(gl_log, "windows", &root, &root, "", None, false),
            Some(StartCrashAction::Manual {
                crashed: "OpenGL",
                chosen: "OpenGL",
                source: ManualApiSource::HorizonGraphics,
                fallback: Some(("dx12", "DirectX 12")),
            })
        );
        assert_eq!(
            fs::read_to_string(root.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:opengl\n"
        );

        // Chosen API differs from crashed adapter: graphicsApi:opengl on Linux, OpenGL fails cleanly,
        // fallback Vulkan crashes -> reports OpenGL as chosen, Vulkan as crashed, no OpenGL loop.
        assert_eq!(
            start_crash_action_with_env(vk_log, "linux", &root, &root, "", None, false),
            Some(StartCrashAction::Manual {
                crashed: "Vulkan",
                chosen: "OpenGL",
                source: ManualApiSource::HorizonGraphics,
                fallback: None,
            })
        );

        // Manual OpenGL on Linux guides the player to Vulkan, while Auto OpenGL stays None.
        assert_eq!(
            start_crash_action_with_env(gl_log, "linux", &root, &root, "", None, false),
            Some(StartCrashAction::Manual {
                crashed: "OpenGL",
                chosen: "OpenGL",
                source: ManualApiSource::HorizonGraphics,
                fallback: Some(("vulkan", "Vulkan")),
            })
        );

        // options.txt guidance when graphicsApi is Auto (case-insensitive) and last preferredGraphicsBackend is manual.
        fs::write(root.join(GRAPHICS_FILE), "graphicsApi:AUTO\n").unwrap();
        fs::write(
            root.join("options.txt"),
            "version:4790\npreferredGraphicsBackend:\"default\"\npreferredGraphicsBackend:\"opengl\"\n",
        )
        .unwrap();
        assert_eq!(
            start_crash_action_with_env(gl_log, "windows", &root, &root, "", None, false),
            Some(StartCrashAction::Manual {
                crashed: "OpenGL",
                chosen: "OpenGL",
                source: ManualApiSource::OptionsTxt,
                fallback: Some(("dx12", "DirectX 12")),
            })
        );
        // Last options.txt entry wins when it returns to "default".
        fs::write(
            root.join("options.txt"),
            "version:4790\npreferredGraphicsBackend:\"opengl\"\npreferredGraphicsBackend:\"default\"\n",
        )
        .unwrap();
        assert_eq!(configured_api(&root), ConfiguredApi::Auto);
        assert_eq!(
            fs::read_to_string(root.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:AUTO\n"
        );

        // Inherited environment override (single and both variables) leaves files untouched and names them.
        fs::remove_file(root.join("options.txt")).unwrap();
        assert_eq!(
            start_crash_action_with_env(gl_log, "windows", &root, &root, "", Some("opengl"), false),
            Some(StartCrashAction::EnvOverride {
                crashed: "OpenGL",
                var_name: "HORIZON_GRAPHICS_API",
            })
        );
        assert_eq!(
            start_crash_action_with_env(gl_log, "windows", &root, &root, "", None, true),
            Some(StartCrashAction::EnvOverride {
                crashed: "OpenGL",
                var_name: "WGPU_BACKEND",
            })
        );
        assert_eq!(
            start_crash_action_with_env(gl_log, "windows", &root, &root, "", Some("vulkan"), true),
            Some(StartCrashAction::EnvOverride {
                crashed: "OpenGL",
                var_name: "WGPU_BACKEND and HORIZON_GRAPHICS_API",
            })
        );
        assert_eq!(
            fs::read_to_string(root.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:AUTO\n"
        );

        // Auto (case-insensitive) switches to DirectX 12 on Windows and returns Switched.
        assert_eq!(
            start_crash_action_with_env(gl_log, "windows", &root, &root, "", None, false),
            Some(StartCrashAction::Switched {
                crashed: "OpenGL",
                api_label: "DirectX 12",
            })
        );
        assert_eq!(
            fs::read_to_string(root.join(GRAPHICS_FILE)).unwrap(),
            "graphicsApi:dx12\n"
        );

        // Auto OpenGL on Linux keeps one-way fallback (None).
        fs::write(root.join(GRAPHICS_FILE), "graphicsApi:auto\n").unwrap();
        assert_eq!(
            start_crash_action_with_env(gl_log, "linux", &root, &root, "", None, false),
            None
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extra_game_arguments_split_like_a_shell() {
        assert!(split_args("").is_empty());
        assert!(split_args("   ").is_empty());
        assert_eq!(split_args("--server-thread"), ["--server-thread"]);
        assert_eq!(
            split_args("--render-distance 32 --server-thread"),
            ["--render-distance", "32", "--server-thread"]
        );
        // Quotes keep a word with spaces together; either kind works.
        assert_eq!(
            split_args("--name 'Two Words' --world \"My World\""),
            ["--name", "Two Words", "--world", "My World"]
        );
        assert_eq!(
            split_args("-javaagent:\"C:\\Program Files\\Agent\\agent.jar\" -Dfoo=\"bar baz\""),
            [
                "-javaagent:C:\\Program Files\\Agent\\agent.jar",
                "-Dfoo=bar baz"
            ]
        );
        assert_eq!(
            split_args(
                "-javaagent:C:\\Games\\agent.jar -Duser.name=O'Brien -Xmx2G -Dunc=\"\\\\server\\share\""
            ),
            [
                "-javaagent:C:\\Games\\agent.jar",
                "-Duser.name=O'Brien",
                "-Xmx2G",
                "-Dunc=\\\\server\\share",
            ]
        );
        // An empty quoted word is still a word.
        assert_eq!(split_args("--name \"\""), ["--name", ""]);
        // Unquoted backslashes stay literal; `\"` escapes inside double quotes.
        assert_eq!(split_args("\"a\\\"b\" 'c\\d'"), ["a\"b", "c\\d"]);
    }

    #[test]
    fn the_game_arguments_setting_round_trips_and_reaches_the_command() {
        let settings = Settings::parse(r#"{"game_args":"--server-thread"}"#);
        assert_eq!(settings.game_args, "--server-thread");
        // Unset in an older settings.json: no arguments, and nothing is written for them.
        let old = Settings::parse(r#"{"installed":true}"#);
        assert_eq!(old.game_args, "");
        assert!(!serde_json::to_string(&old).unwrap().contains("game_args"));

        let mut cmd = Command::new("true");
        cmd.args(split_args("--server-thread --render-distance 40"));
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["--server-thread", "--render-distance", "40"]);
    }

    #[test]
    fn tags_never_mix() {
        assert!(is_game_tag("v2026.10.13"));
        assert!(!is_game_tag("launcher-v0.2.0"));
        assert!(!is_game_tag("vnext"));
        assert_eq!(launcher_version("launcher-v0.2.0"), Some("0.2.0"));
        assert_eq!(launcher_version("launcher@0.2.0"), Some("0.2.0"));
        assert!(!is_game_tag("launcher@0.2.0"));
        assert!(is_game_tag("v0.2.0"));
        assert!(is_launcher_tag("launcher@0.2.0"));
        assert_eq!(launcher_version("v2026.10.13"), None);
        assert_eq!(launcher_version("launcher-vx"), None);
        let list = serde_json::json!([
            {"tag_name": "v2026.10.12", "assets": [{"name": "horizon-linux-x86_64.tar.gz", "browser_download_url": "u", "size": 1}]},
            {"tag_name": "launcher-v9.0.0", "assets": [{"name": "horizon-launcher-linux-x86_64.tar.gz", "browser_download_url": "u", "size": 1}]},
            {"tag_name": "v2026.10.13", "assets": []},
            {"tag_name": "launcher-v0.0.1", "draft": true, "assets": []},
        ]);
        let game: Vec<_> = parse_releases(&listed(&list), ASSET, is_game_tag)
            .into_iter()
            .map(|r| r.tag)
            .collect();
        assert_eq!(game, ["v2026.10.13", "v2026.10.12"]);
        let launcher: Vec<_> = parse_releases(&listed(&list), LAUNCHER_ASSET, is_launcher_tag)
            .into_iter()
            .map(|r| r.tag)
            .collect();
        assert_eq!(launcher, ["launcher-v9.0.0"]);
    }

    /// Rolling a release back (`gh release edit <tag> --draft`, docs/release-flow.md) makes the
    /// previous one the newest again: it is what `install latest` and the update check offer.
    #[test]
    fn withdrawn_release_is_never_offered() {
        let asset = ASSET.unwrap_or("horizon-linux-x86_64.tar.gz");
        let list = serde_json::json!([
            {"tag_name": "v2026.10.15.1", "draft": true, "assets": [{"name": asset, "browser_download_url": "bad", "size": 1}]},
            {"tag_name": "v2026.10.15", "assets": [{"name": asset, "browser_download_url": "good", "size": 1}]},
            {"tag_name": "v2026.10.14", "assets": [{"name": asset, "browser_download_url": "old", "size": 1}]},
        ]);
        let releases = parse_releases(&listed(&list), Some(asset), is_game_tag);
        assert!(releases.iter().all(|r| r.tag != "v2026.10.15.1"));
        assert_eq!(
            latest(&releases).map(|r| r.tag.as_str()),
            Some("v2026.10.15")
        );
        let offered = |installed: &[&str]| {
            let installed: Vec<String> = installed.iter().map(|t| t.to_string()).collect();
            horizon_update(&releases, &installed).map(|r| r.tag)
        };
        assert_eq!(offered(&["v2026.10.14"]), Some("v2026.10.15".into()));
        assert_eq!(offered(&[]), Some("v2026.10.15".into()));
        // Who installed the withdrawn one is not told to "update" to an older version.
        assert_eq!(offered(&["v2026.10.15.1", "v2026.10.14"]), None);
    }

    #[test]
    fn the_window_stays_while_playing_unless_picked() {
        assert_eq!(Settings::parse("{}").while_playing, WhilePlaying::Stay);
        let hide = Settings::parse(r#"{"while_playing": "hide", "game_args": "--x"}"#);
        assert_eq!(hide.while_playing, WhilePlaying::Hide);
        let future = Settings::parse(r#"{"while_playing": "fade", "game_args": "--x"}"#);
        assert_eq!(
            (future.while_playing, future.game_args.as_str()),
            (WhilePlaying::Stay, "--x")
        );
        assert_eq!(
            WhilePlaying::parse("Minimise"),
            Some(WhilePlaying::Minimize)
        );
        assert_eq!(WhilePlaying::parse("off"), Some(WhilePlaying::Stay));
        assert_eq!(WhilePlaying::parse("close"), None);
        for w in WhilePlaying::ALL {
            let text = serde_json::to_string(&w).unwrap();
            assert_eq!(text, format!("\"{}\"", w.name()));
        }
        let here = WhilePlaying::Hide.here();
        assert_eq!(here == WhilePlaying::Hide, cfg!(target_os = "macos"));
    }

    #[test]
    fn the_game_architecture_defaults_to_auto_and_persists_manual_choices() {
        assert_eq!(
            Settings::parse("{}").game_architecture,
            GameArchitecture::Auto
        );
        let arm = Settings::parse(r#"{"game_architecture":"arm64","game_args":"--x"}"#);
        assert_eq!(
            (arm.game_architecture, arm.game_args.as_str()),
            (GameArchitecture::Arm64, "--x")
        );
        let saved = serde_json::to_value(&arm).unwrap();
        assert_eq!(saved["game_architecture"], "arm64");

        let unknown = Settings::parse(r#"{"game_architecture":"future","game_args":"--x"}"#);
        assert_eq!(
            (unknown.game_architecture, unknown.game_args.as_str()),
            (GameArchitecture::Auto, "--x")
        );
        assert_eq!(GameArchitecture::parse("X64"), Some(GameArchitecture::X64));
        assert_eq!(GameArchitecture::parse("other"), None);
    }

    #[test]
    fn the_language_follows_the_system_unless_picked() {
        use crate::i18n::Language;
        assert_eq!(Settings::parse("{}").language, None);
        let fr = Settings::parse(r#"{"language": "fr"}"#);
        assert_eq!(fr.language(), Language::French);
        let future = Settings::parse(r#"{"language": "tlh", "game_args": "--x"}"#);
        assert_eq!((future.language, future.game_args.as_str()), (None, "--x"));
        let saved = serde_json::to_value(Settings::default()).unwrap();
        assert!(saved.get("language").is_none(), "unset is left out");
    }

    #[test]
    fn glass_and_blur_default_to_the_mockups_and_stay_in_range() {
        let unset = Settings::parse("{}");
        assert_eq!((unset.glass_tint(), unset.glass_blur()), (0.06, 24.));
        let set = Settings::parse(r#"{"glass": 12, "blur": 8.5}"#);
        assert_eq!((set.glass_tint(), set.glass_blur()), (0.12, 8.5));
        let wild = Settings::parse(r#"{"glass": 90, "blur": -3}"#);
        assert_eq!((wild.glass_tint(), wild.glass_blur()), (0.16, 0.));
        // Not a number: the default, and the other settings survive.
        let wrong = Settings::parse(r#"{"glass": "frosty", "blur": null, "game_args": "--x"}"#);
        assert_eq!(
            (
                wrong.glass_tint(),
                wrong.glass_blur(),
                wrong.game_args.as_str()
            ),
            (0.06, 24., "--x")
        );
    }

    #[test]
    fn the_accent_is_violet_unless_picked_and_an_unknown_one_keeps_the_rest() {
        use crate::themes::Accent;
        assert_eq!(Settings::parse("{}").accent, Accent::VIOLET);
        let teal =
            Settings::parse(r#"{"accent": "teal", "background": "background-0123456789ab.png"}"#);
        assert_eq!(
            (teal.accent, teal.background.as_deref()),
            (Accent::TEAL, Some("background-0123456789ab.png"))
        );
        let future = Settings::parse(r#"{"accent": "plaid", "game_args": "--x"}"#);
        assert_eq!(
            (future.accent, future.game_args.as_str()),
            (Accent::VIOLET, "--x")
        );
    }

    #[test]
    fn an_old_appearance_moves_to_a_theme_and_an_unknown_one_keeps_the_rest() {
        assert_eq!(Settings::parse("{}").appearance, Appearance::Dark);
        assert_eq!(Settings::parse("{}").theme, None);
        // Light, alone or under a theme, opens on Taiga and keeps the rest.
        for text in [
            r#"{"appearance": "light", "game_args": "--x"}"#,
            r#"{"appearance": "light", "theme": "deep_ocean", "game_args": "--x"}"#,
        ] {
            let light = Settings::parse(text);
            assert_eq!(
                (
                    light.appearance,
                    light.theme.as_deref(),
                    light.game_args.as_str()
                ),
                (Appearance::Dark, Some("taiga"), "--x"),
                "{text}"
            );
        }
        // Dark and the system's keep the saved theme's look.
        for appearance in ["dark", "system"] {
            let text = format!(r#"{{"appearance": "{appearance}", "theme": "nord"}}"#);
            let kept = Settings::parse(&text);
            assert_eq!(
                (kept.appearance, kept.theme.as_deref()),
                (Appearance::Dark, Some("nord"))
            );
        }
        let future =
            Settings::parse(r#"{"appearance": "sepia", "theme": "nord", "game_args": "--x"}"#);
        assert_eq!(
            (
                future.appearance,
                future.theme.as_deref(),
                future.game_args.as_str()
            ),
            (Appearance::Dark, Some("nord"), "--x")
        );
        // Saved back as dark, so a migrated light stays on Taiga only until the player picks.
        let text = serde_json::to_string(&Settings::parse(r#"{"appearance": "light"}"#)).unwrap();
        assert!(text.contains(r#""appearance":"dark""#), "{text}");
    }

    #[test]
    fn the_old_update_channel_settings_are_dropped_and_the_rest_kept() {
        for old in [
            r#"{"update_channel": "alpha", "game_args": "--x", "selected": "v0.2.0"}"#,
            r#"{"update_channel": "stable", "game_args": "--x", "selected": "v0.2.0"}"#,
            r#"{"beta_builds": true, "game_args": "--x", "selected": "v0.2.0"}"#,
            r#"{"beta_builds": false, "update_channel": "nightly", "game_args": "--x", "selected": "v0.2.0"}"#,
        ] {
            let settings = Settings::parse(old);
            assert_eq!(settings.game_args, "--x", "{old}");
            assert_eq!(settings.selected.as_deref(), Some("v0.2.0"), "{old}");
            let saved = serde_json::to_value(&settings).unwrap();
            assert!(saved.get("update_channel").is_none(), "{old}");
            assert!(saved.get("beta_builds").is_none(), "{old}");
        }
    }

    #[test]
    fn the_version_is_the_one_the_release_workflow_injects() {
        assert_eq!(version_or(Some("0.4.2")), "0.4.2");
        assert_eq!(version_or(Some("")), env!("CARGO_PKG_VERSION"));
        assert_eq!(version_or(None), env!("CARGO_PKG_VERSION"));
        assert_eq!(
            VERSION,
            option_env!("HORIZON_LAUNCHER_VERSION")
                .filter(|v| !v.is_empty())
                .unwrap_or(env!("CARGO_PKG_VERSION"))
        );
        // Self-update compares releases with that version: this launcher's own release is no update.
        let r = |tag: String| Release {
            tag,
            name: String::new(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("u".into(), 1)),
            withdrawn: false,
            prerelease: false,
            nightly: None,
            minecraft: None,
        };
        assert!(launcher_update(&[r(own_tag())]).is_none());
        assert_eq!(launcher_version(&own_tag()), Some(VERSION));
        assert_eq!(
            parse_version_output(&format!("horizon-launcher {VERSION}\n")),
            Some(VERSION)
        );
    }

    /// The window names the Horizon launcher the fork is built from beside its own version, and
    /// neither the label nor `launcher/upstream.txt` (which the release workflow reads) may look
    /// like a version: the tag, `--version` and every comparison take [`VERSION`] alone.
    #[test]
    fn the_version_shown_names_the_horizon_launcher_it_is_built_from() {
        let upstream = UPSTREAM_VERSION.trim();
        assert_eq!(
            launcher_version_label(),
            format!("{VERSION} (Horizon {upstream})")
        );
        let parts: Vec<&str> = upstream.split('.').collect();
        assert_eq!(parts.len(), 3, "{upstream}");
        assert!(parts.iter().all(|p| p.parse::<u64>().is_ok()), "{upstream}");
    }

    /// The fork and Horizon publish `launcher@X.Y.Z` releases under the same numbering: a
    /// replacement may only come from the fork's own releases.
    #[test]
    fn a_launcher_replacement_comes_only_from_this_forks_releases() {
        let fork = format!(
            "https://github.com/{LAUNCHER_REPO}/releases/download/launcher@0.2.32/horizon-launcher.exe"
        );
        assert!(from_this_fork(&fork));
        assert!(!from_this_fork(&fork.replace(LAUNCHER_REPO, REPO)));
        assert!(!from_this_fork(&format!(
            "https://example.test/{LAUNCHER_REPO}/releases/download/launcher@0.2.32/horizon-launcher.exe"
        )));
    }

    #[test]
    fn an_older_nightly_installs_as_a_rollback_with_a_warning() {
        let nightly = |tag: &str| Release {
            tag: tag.into(),
            name: String::new(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("u".into(), 1)),
            withdrawn: false,
            prerelease: false,
            nightly: Some("nightly".into()),
            minecraft: None,
        };
        let installed = [
            "v0.2.81".to_owned(),
            "nightly-2026-10-28-0c02067".to_owned(),
        ];
        let warning =
            nightly_downgrade(&nightly("nightly-2026-10-21-aaaaaaa"), &[], &installed).unwrap();
        assert!(
            warning.contains("older than nightly-2026-10-28-0c02067"),
            "{warning}"
        );
        assert!(
            nightly_downgrade(&nightly("nightly-2026-10-29-bbbbbbb"), &[], &installed).is_none()
        );
        assert!(
            nightly_downgrade(&nightly("nightly-2026-10-28-0c02067"), &[], &installed).is_none()
        );
        // No Nightly installed, or a release: nothing to warn about.
        assert!(
            nightly_downgrade(&nightly("nightly-2026-10-21-aaaaaaa"), &[], &installed[..1])
                .is_none()
        );
        let mut release = nightly("v0.2.80");
        release.nightly = None;
        assert!(nightly_downgrade(&release, &[], &installed).is_none());
    }

    #[test]
    fn a_launcher_knows_which_line_it_was_released_on() {
        // launcher.yml gives the tag; before it did, a release had only its `launcher-v` version.
        assert_eq!(
            own_tag_of(Some("launcher@0.2.3"), Some("0.2.3")),
            "launcher@0.2.3"
        );
        assert_eq!(
            own_tag_of(Some("launcher-v0.17.0"), Some("0.17.0")),
            "launcher-v0.17.0"
        );
        assert_eq!(own_tag_of(None, Some("0.16.0")), "launcher-v0.16.0");
        assert_eq!(own_tag_of(Some(""), Some("0.16.0")), "launcher-v0.16.0");
        // A build from source is on the 0.2 line.
        assert_eq!(
            own_tag_of(None, None),
            format!("launcher@{}", env!("CARGO_PKG_VERSION"))
        );
    }

    /// The update path to 0.2 (docs/versioning.md): launchers from before it take the last
    /// `launcher-v` release, which takes every `launcher@` one.
    #[test]
    fn launchers_from_before_0_2_update_to_it() {
        let r = |tag: &str| Release {
            tag: tag.into(),
            name: String::new(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("u".into(), 1)),
            withdrawn: false,
            prerelease: false,
            nightly: None,
            minecraft: None,
        };
        let mut list = vec![
            r("launcher-v0.16.0"),
            r("launcher@0.2.0"),
            r("launcher-v0.17.0"),
            r("launcher@0.2.1"),
        ];
        list.sort_by(|a, b| compare_versions(&b.tag, &a.tag));
        let tags: Vec<_> = list.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(
            tags,
            [
                "launcher@0.2.1",
                "launcher@0.2.0",
                "launcher-v0.17.0",
                "launcher-v0.16.0"
            ]
        );
        let offered = |own: &str| launcher_update_from(&list, own).map(|r| r.tag);
        assert_eq!(offered("launcher-v0.16.0"), Some("launcher@0.2.1".into()));
        assert_eq!(offered("launcher-v0.17.0"), Some("launcher@0.2.1".into()));
        assert_eq!(offered("launcher@0.2.0"), Some("launcher@0.2.1".into()));
        assert_eq!(offered("launcher@0.2.1"), None);
        assert_eq!(offered("launcher@0.3.0-rc.1"), None);
        // The old launchers' own check only sees `launcher-v` tags: 0.17.0 is their way over.
        let old_scheme: Vec<_> = list
            .iter()
            .filter(|r| r.tag.starts_with(OLD_LAUNCHER_TAG_PREFIX))
            .cloned()
            .collect();
        assert_eq!(
            launcher_update_from(&old_scheme, "launcher-v0.16.0").map(|r| r.tag),
            Some("launcher-v0.17.0".into())
        );
    }

    /// A launcher in an AppImage updates with the AppImage's own file: the `.tar.gz` binary would
    /// be written inside the AppImage's read-only mount.
    #[test]
    fn an_appimage_updates_with_the_appimage() {
        assert_eq!(launcher_asset_running_from(false), LAUNCHER_ASSET);
        assert_eq!(launcher_asset_running_from(true), LAUNCHER_APPIMAGE_ASSET);
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(
            launcher_asset_running_from(true),
            Some("horizon-launcher-linux-x86_64.AppImage")
        );
    }

    /// The fork's release feed is the launcher's fallback when GitHub's API rate-limits the address
    /// (60 reads an hour, shared): it names the tags, so the newest launcher is still offered, with
    /// this platform's file at its download address.
    #[test]
    fn the_release_feed_still_offers_the_newest_launcher() {
        let Some(asset) = launcher_asset() else {
            return; // a platform the fork builds no launcher for
        };
        let feed = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Release notes from horizon-free</title>
  <entry>
    <id>tag:github.com,2008:Repository/1/launcher@0.2.16</id>
    <updated>2026-11-05T22:18:51Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/0CYBER/horizon-free/releases/tag/launcher%400.2.16"/>
    <title>Horizon Launcher (free) 0.2.16</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/launcher@0.2.17</id>
    <updated>2026-11-06T09:30:00Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/0CYBER/horizon-free/releases/tag/launcher%400.2.17"/>
    <title>Horizon Launcher (free) 0.2.17</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/nightly-2026-11-05</id>
    <updated>2026-11-05T12:00:00Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/0CYBER/horizon-free/releases/tag/nightly-2026-11-05"/>
    <title>Nightly</title>
  </entry>
</feed>"#;
        let releases = feed_releases(feed);
        assert_eq!(releases.len(), 2, "a Nightly is not a launcher release");
        let newest = launcher_update_from(&releases, "launcher@0.2.16").expect("0.2.17 is newer");
        assert_eq!(newest.tag, "launcher@0.2.17");
        assert_eq!(newest.date, "2026-11-06");
        assert_eq!(newest.name, "Horizon Launcher (free) 0.2.17");
        let (url, size) = newest.asset.expect("this platform's file");
        assert_eq!(
            size, 0,
            "the feed has no sizes: download reads Content-Length"
        );
        assert_eq!(
            url,
            format!("https://github.com/{LAUNCHER_REPO}/releases/download/launcher@0.2.17/{asset}")
        );
        assert!(launcher_update_from(&releases, "launcher@0.2.17").is_none());
    }

    /// A launcher list that cannot be read is reported rather than called up to date, and the game
    /// updates from the response the check already had still arrive.
    #[test]
    fn a_launcher_list_that_fails_is_reported() {
        let snapshot = crate::dist::tests::Keys::new().snapshot(serde_json::json!([]));
        let updates = releases_and_updates_with(
            || Ok(snapshot),
            Vec::new,
            |_| Err("GitHub's rate limit was reached for your network".into()),
            |_| {},
        )
        .unwrap();
        assert!(updates.launcher.is_none());
        assert!(updates
            .launcher_error
            .as_deref()
            .unwrap_or_default()
            .contains("rate limit"));
    }

    /// A program opened inside a `.zip` runs from the temporary folder, under a name that depends on
    /// the tool, and is deleted later: an update written there is lost, so such a copy is told to
    /// download the launcher again (#9287). A folder of the same look elsewhere is a real install.
    #[test]
    fn a_launcher_run_from_the_temp_folder_is_a_temporary_copy() {
        let temp = Path::new("/tmp/t");
        let inside = |dir: &str| in_temp_folder(Path::new(dir), temp);
        assert!(inside("/tmp/t"));
        assert!(inside(
            "/tmp/t/Temp12_horizon-launcher-windows-x64.zip/inner"
        ));
        assert!(inside("/tmp/t/7zO8A1B2C3D"));
        assert!(!inside("/tmp/tools"));
        assert!(!inside("/home/me/Temp1_horizon.zip"));
    }

    /// The same folder spelled two ways, as %TEMP% and the launcher's own path can be on an account
    /// with a short name: `temp_dir()` as the system gives it against its resolved form, and a
    /// spelling through `..`, which a literal comparison misses on every system.
    #[test]
    fn the_temp_folder_is_recognized_however_it_is_spelled() {
        let root = scratch("temp-spelling");
        let temp = root.join("temp");
        let app = temp.join("Temp1_horizon.zip");
        let outside = root.join("installed");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&outside).unwrap();

        assert!(in_temp_folder(
            &app,
            &root.join("installed").join("..").join("temp")
        ));
        assert!(!in_temp_folder(&outside, &temp));

        let system = std::env::temp_dir();
        let long = system.canonicalize().unwrap();
        let copy = long.join(format!("horizon-temp-copy-{}", std::process::id()));
        fs::create_dir_all(&copy).unwrap();
        let found = in_temp_folder(&copy, &system);
        let _ = fs::remove_dir_all(&copy);
        assert!(found);
        let _ = fs::remove_dir_all(root);
    }

    /// A fresh folder for one test, under the temporary folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn stage_named(work: &Path, pid: u32) -> PathBuf {
        let stage = work.join(format!("{pid}-0123456789abcdef0123456789abcdef"));
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("download.zip"), b"archive").unwrap();
        stage
    }

    /// A crashed launcher's stage goes, and nothing another process may still use does: a live
    /// process's however old, a recent one whose process has gone, and one handed to an installer
    /// after sitting in a long-lived window, though its folder is old.
    #[test]
    fn only_abandoned_stages_are_cleaned_up() {
        let work = scratch("stage-cleanup");
        let live = stage_named(&work, 100);
        let crashed = stage_named(&work, 200);
        let handed_over = stage_named(&work, 300);
        let old_launcher_file = work.join("download");
        fs::write(&old_launcher_file, b"partial").unwrap();
        let is_alive = |pid: u32| pid == 100;
        let later = std::time::SystemTime::now() + 2 * STAGE_GRACE;
        let marker = fs::File::create(handed_over.join(HANDED_OVER)).unwrap();
        marker.set_modified(later).unwrap();
        drop(marker);

        remove_abandoned_stages(&work, std::time::SystemTime::now(), is_alive);
        assert!(
            crashed.exists(),
            "gone only just now: its installer may be working"
        );

        remove_abandoned_stages(&work, later, is_alive);
        assert_eq!(fs::read(live.join("download.zip")).unwrap(), b"archive");
        assert!(handed_over.join("download.zip").exists());
        assert!(!crashed.exists());
        assert!(!old_launcher_file.exists());
        let _ = fs::remove_dir_all(work);
    }

    /// Each stage is its own folder, and removing one leaves another process's as it was. Only a
    /// path inside a stage folder removes anything.
    #[test]
    fn removing_a_stage_leaves_the_others_alone() {
        let work = scratch("stage-remove");
        let mine = new_stage_folder(&work).unwrap();
        let theirs = new_stage_folder(&work).unwrap();
        assert_ne!(mine, theirs);
        fs::write(theirs.join("download.zip"), b"their download").unwrap();
        fs::write(mine.join("download.zip"), b"mine").unwrap();

        remove_stage(&work, &work.join("unpacked").join("horizon-launcher"));
        remove_stage(&work, &mine.join("..").join("horizon-launcher"));
        remove_stage(&work, &work);
        assert!(mine.exists() && theirs.exists());

        remove_stage(&work, &mine.join("download.zip"));
        assert!(!mine.exists());
        assert_eq!(
            fs::read(theirs.join("download.zip")).unwrap(),
            b"their download"
        );
        let _ = fs::remove_dir_all(work);
    }

    /// A download that doesn't match keeps nothing, not even a temporary file, and doesn't touch a
    /// finished file already there. One that matches appears under its name only.
    #[test]
    fn a_download_takes_its_name_only_after_the_hash_check() {
        let dir = scratch("save-checked");
        let to = dir.join("download.zip");
        let bytes: &[u8] = b"the launcher";
        let right = horizon_release_sign::sha256_hex(bytes);
        let wrong = horizon_release_sign::sha256_hex(b"something else");
        fs::write(&to, b"finished earlier").unwrap();

        assert!(
            save_checked_until(bytes, 0, "asset", &wrong, &to, &|_: f32| {}, &|| Ok(())).is_err()
        );
        assert_eq!(fs::read(&to).unwrap(), b"finished earlier");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        save_checked_until(bytes, 0, "asset", &right, &to, &|_: f32| {}, &|| Ok(())).unwrap();
        assert_eq!(fs::read(&to).unwrap(), bytes);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    /// A stopped download reads nothing after the stop, ends with the stop's words and keeps
    /// no temporary file (#19300).
    #[test]
    fn a_stopped_download_reads_no_further_and_keeps_nothing() {
        struct Endless<'a>(&'a std::cell::Cell<u32>);
        impl Read for Endless<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0.set(self.0.get() + 1);
                buf.fill(7);
                Ok(buf.len())
            }
        }
        let dir = scratch("save-stopped");
        let to = dir.join("download.zip");
        let reads = std::cell::Cell::new(0);
        let stop = || match reads.get() >= 3 {
            true => Err("stopped".to_string()),
            false => Ok(()),
        };
        let result = save_checked_until(
            Endless(&reads),
            1 << 30,
            "asset",
            &horizon_release_sign::sha256_hex(b""),
            &to,
            &|_: f32| {},
            &stop,
        );
        assert_eq!(result.unwrap_err(), "stopped");
        assert_eq!(reads.get(), 3);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_process_that_has_exited_is_not_alive() {
        assert!(process_alive(std::process::id()));
        // The test binary itself, which exits at once on an option it doesn't know.
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        drop(child);
        assert!(!process_alive(pid));
    }

    /// A launcher whose folder takes no new file (a disk image, macOS's translocated copy of an
    /// app it was not moved from) can't put the new one in place.
    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_takes_no_update() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("horizon-read-only-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert!(writable(&dir));
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        // root writes anywhere.
        if unsafe { libc::geteuid() } != 0 {
            assert!(!writable(&dir));
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "the probe is removed"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `$APPIMAGE` names the file the runtime mounted; a path that is not there (moved or deleted
    /// since the launcher started) is no AppImage, and the launcher updates its own binary again.
    /// Nor is one inherited from another AppImage's program: the binary has to run from `$APPDIR`.
    // AppImages are Linux's, and the paths below are absolute only on Unix.
    #[cfg(unix)]
    #[test]
    fn only_an_appimage_file_counts() {
        let mount = OsStr::new("/tmp/.mount_Horizon123");
        let exe = Path::new("/tmp/.mount_Horizon123/usr/bin/horizon-launcher");
        assert_eq!(appimage_path_in(None, Some(mount), exe), None);
        assert_eq!(
            appimage_path_in(Some(OsStr::new("Horizon.AppImage")), Some(mount), exe),
            None,
            "a relative path is no $APPIMAGE"
        );
        assert_eq!(
            appimage_path_in(
                Some(OsStr::new("/nonexistent/Horizon.AppImage")),
                Some(mount),
                exe
            ),
            None
        );
        let file = std::env::temp_dir().join(format!("horizon-appimage-{}", std::process::id()));
        std::fs::write(&file, b"#!AppImage").unwrap();
        assert_eq!(
            appimage_path_in(Some(file.as_os_str()), Some(mount), exe),
            Some(file.clone())
        );
        // Inherited from another AppImage: this launcher is installed elsewhere.
        let elsewhere = Path::new("/home/a/.local/bin/horizon-launcher");
        assert_eq!(
            appimage_path_in(Some(file.as_os_str()), Some(mount), elsewhere),
            None
        );
        assert_eq!(appimage_path_in(Some(file.as_os_str()), None, exe), None);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn game_0_2_follows_every_date_release() {
        assert_eq!(compare_versions("v0.2.0", "v2026.10.19.15"), Greater);
        assert_eq!(compare_versions("v0.2.0", "v2026.10.21"), Greater);
        assert_eq!(compare_versions("v2099.12.31.9", "v0.2.0"), Less);
        assert_eq!(compare_versions("v0.2.1", "v0.2.0"), Greater);
        assert_eq!(compare_versions("v0.2.10", "v0.2.9"), Greater);
        assert_eq!(compare_versions("v0.3.0", "v0.2.57"), Greater);
        assert_eq!(compare_versions("v0.2.0", "v0.2.0"), Equal);
        // Pre-releases come before their release and after the one before.
        assert_eq!(compare_versions("v0.3.0-rc.1", "v0.3.0"), Less);
        assert_eq!(compare_versions("v0.3.0-rc.1", "v0.2.9"), Greater);
        assert_eq!(compare_versions("v0.3.0-beta.11", "v0.3.0-beta.2"), Greater);
        assert_eq!(compare_versions("v0.3.0-rc.1", "v0.3.0-beta.9"), Greater);
        assert_eq!(compare_versions("v0.3.0-beta.1", "v0.3.0-beta"), Greater);
        assert_eq!(compare_versions("v0.3.0-alpha", "v0.3.0-1"), Greater);
        assert_eq!(compare_versions("v0.2.1-beta.1", "v2026.10.21"), Greater);
        // Launcher and game tags of 0.2 compare alike; old launcher tags stay below.
        assert_eq!(
            compare_versions("launcher@0.2.0", "launcher-v0.16.0"),
            Greater
        );
        assert_eq!(compare_versions("launcher@0.2.0", "v0.2.0"), Equal);

        let mut sorted = vec![
            "v2026.10.19.15".to_string(),
            "v0.2.1".into(),
            "v0.2.0".into(),
            "v2026.10.21".into(),
        ];
        sorted.sort_by(|a, b| compare_versions(b, a));
        assert_eq!(
            sorted,
            ["v0.2.1", "v0.2.0", "v2026.10.21", "v2026.10.19.15"]
        );
    }

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(compare_versions("v2026.10.13", "v2026.10.12"), Greater);
        assert_eq!(compare_versions("v2026.9.30", "v2026.10.1"), Less);
        assert_eq!(compare_versions("v2026.10.13.1", "v2026.10.13"), Greater);
        assert_eq!(compare_versions("0.10.0", "0.9.9"), Greater);
        assert_eq!(compare_versions("launcher-v1.2", "1.2.0"), Equal);
        assert_eq!(compare_versions("1.0.0-rc1", "1.0.0"), Equal);
    }

    #[test]
    fn updates() {
        let r = |tag: &str| Release {
            tag: tag.into(),
            name: String::new(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("u".into(), 1)),
            withdrawn: false,
            prerelease: false,
            nightly: None,
            minecraft: None,
        };
        let releases = [r("v2026.10.13"), r("v2026.10.12")];
        assert_eq!(
            horizon_update(&releases, &["v2026.10.12".into()]).map(|r| r.tag),
            Some("v2026.10.13".into())
        );
        assert!(horizon_update(&releases, &["v2026.10.13".into()]).is_none());
        assert!(launcher_update(&[r("launcher-v0.0.1")]).is_none());
        assert!(launcher_update(&[r("launcher@99.0.0")]).is_some());
        assert!(launcher_update_from(&[r("launcher-v99.0.0")], "launcher-v0.16.0").is_some());
        let installed = ["v2026.10.12".to_string(), "v2026.10.1".to_string()];
        assert!(select_after_update(Some("v2026.10.12"), &installed));
        assert!(!select_after_update(Some("v2026.10.1"), &installed));
        assert!(select_after_update(None, &installed));
        // A Nightly follows updates only from the newest one: an older pick is a rollback.
        let nightlies = [
            "nightly-2026-11-11-bbbbbbb".to_string(),
            "nightly-2026-11-10-aaaaaaa".to_string(),
        ];
        assert!(select_after_update(
            Some("nightly-2026-11-11-bbbbbbb"),
            &nightlies
        ));
        assert!(!select_after_update(
            Some("nightly-2026-11-10-aaaaaaa"),
            &nightlies
        ));
        assert!(!select_after_update(Some("developer-abc"), &[]));
        assert!(!select_after_update(Some("developer-abc"), &installed));
        assert!(!select_after_update(
            Some("imported-2026-11-01-abcdef0"),
            &["imported-2026-11-01-abcdef0".to_string()]
        ));
    }

    #[test]
    fn an_instance_install_of_a_newer_nightly_moves_a_following_selection_not_a_pick() {
        let (n18, n19, n20) = (
            "nightly-2026-11-18-dd67b76",
            "nightly-2026-11-19-f00125f",
            "nightly-2026-11-20-0a875da",
        );
        let list = |tags: &[&str]| tags.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let pinned = |nightly| InstallCause {
            update: false,
            instance: Some(nightly),
        };
        let update = InstallCause {
            update: true,
            instance: None,
        };
        // A follower on n18; an instance pinned to n19 on Nightly installs it: the selection
        // follows, and the next update moves it on again.
        let (before, now) = (list(&[n18]), list(&[n19, n18]));
        assert_eq!(
            selection_after_install(Some(n18), Some(n18), n19, &before, &now, pinned(true)),
            Some(true)
        );
        let (before, now) = (list(&[n19, n18]), list(&[n20, n19, n18]));
        assert_eq!(
            selection_after_install(Some(n19), Some(n19), n20, &before, &now, update),
            Some(true)
        );
        // Use on the older n18 over n19: neither an instance's n20 nor the update moves it.
        assert_eq!(
            selection_after_install(Some(n18), Some(n19), n20, &before, &now, pinned(true)),
            None
        );
        assert_eq!(
            selection_after_install(Some(n18), Some(n19), n20, &before, &now, update),
            None
        );
        // n19 installed by hand while it was the newest (or a settings file from before
        // `following`): a pick, which an instance's n20 leaves. An update still moves it, as
        // before, and from then on it follows.
        assert_eq!(
            selection_after_install(Some(n19), None, n20, &before, &now, pinned(true)),
            None
        );
        assert_eq!(
            selection_after_install(Some(n19), None, n20, &before, &now, update),
            Some(true)
        );
        // Use on the newest, the way back the picker names: the next update follows on.
        assert_eq!(
            selection_after_install(Some(n19), Some(n18), n20, &before, &now, update),
            Some(true)
        );
        // An instance download without a matching pin leaves an existing selection alone.
        assert_eq!(
            selection_after_install(Some(n19), Some(n19), n20, &before, &now, pinned(false)),
            None
        );
        // An older build for an instance never moves the selection back.
        let (before, now) = (list(&[n20, n19]), list(&[n20, n19, n18]));
        assert_eq!(
            selection_after_install(Some(n20), Some(n20), n18, &before, &now, pinned(true)),
            None
        );
        // Installed by hand: selected as a pick, never followed.
        let by_hand = InstallCause {
            update: false,
            instance: None,
        };
        assert_eq!(
            selection_after_install(Some(n20), Some(n20), n18, &before, &now, by_hand),
            Some(false)
        );
        // A launcher without a selection takes what an instance installed, as before.
        assert_eq!(
            selection_after_install(None, None, n18, &[], &list(&[n18]), pinned(false)),
            Some(true)
        );
    }

    #[test]
    fn an_older_launchers_selection_changed_during_a_download_stays() {
        let (n17, n18, n19) = (
            "nightly-2026-11-17-1234567",
            "nightly-2026-11-18-dd67b76",
            "nightly-2026-11-19-f00125f",
        );
        // The window saw a follower on n18. While n19 downloaded for a pinned instance, an older
        // launcher saved n17 in the compatibility fields.
        let window = Settings {
            selected: Some(n18.into()),
            following: Some(n18.into()),
            ..Settings::default()
        };
        let mut saved = Settings::parse(&serde_json::to_string(&window).unwrap());
        saved.selected = Some(n17.into());
        let mut window = window;
        window.selection_from(&saved);
        let installed = [n19.to_string(), n18.to_string(), n17.to_string()];
        let cause = InstallCause {
            update: false,
            instance: Some(true),
        };
        assert_eq!(
            selection_after_install(
                window.selected.as_deref(),
                window.following.as_deref(),
                n19,
                &installed[1..],
                &installed,
                cause
            ),
            None
        );
        assert_eq!(window.selected.as_deref(), Some(n17));
    }

    #[test]
    fn a_legacy_follower_on_the_newest_follows_an_instance_install() {
        let (n19, n20) = ("nightly-2026-11-19-f00125f", "nightly-2026-11-20-0a875da");
        let n18 = "nightly-2026-11-18-dd67b76";
        // A settings file from before `following`, on the newest installed Nightly.
        let legacy = format!(r#"{{"selected": "{n19}"}}"#);
        let mut settings = Settings::parse(&legacy);
        settings.adopt_legacy_selection(&[n19.into(), n18.into()]);
        assert_eq!(settings.following.as_deref(), Some(n19));
        // n20 installed for a pinned instance before the next update: the selection follows.
        let now = [n20, n19, n18].map(String::from);
        let pinned = InstallCause {
            update: false,
            instance: Some(true),
        };
        let after = |s: &Settings| {
            selection_after_install(
                s.selected.as_deref(),
                s.following.as_deref(),
                n20,
                &now[1..],
                &now,
                pinned,
            )
        };
        assert_eq!(after(&settings), Some(true));
        // On an older one, it stays a pick.
        let mut older = Settings::parse(&format!(r#"{{"selected": "{n18}"}}"#));
        older.adopt_legacy_selection(&[n19.into(), n18.into()]);
        assert_eq!(older.following, None);
        assert_eq!(after(&older), None);
        // An explicit null distinguishes a legacy pick from a file from before `following`.
        let text = serde_json::to_string(&older).unwrap();
        assert!(text.contains(r#""following":null"#), "{text}");
    }

    #[test]
    fn a_legacy_selection_is_judged_at_install_completion_against_the_list_before_it() {
        let (n18, n19, n20) = (
            "nightly-2026-11-18-dd67b76",
            "nightly-2026-11-19-f00125f",
            "nightly-2026-11-20-0a875da",
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let before = [n19, n18].map(String::from);
        let now = [n20, n19, n18].map(String::from);
        let unpinned = InstallCause {
            update: false,
            instance: Some(false),
        };
        // A file from before `following` on f00125f, the newest; an unpinned instance installs
        // 0a875da and its completion reads the file. The selection stays and follows, and the
        // completion's save writes that.
        fs::write(&file, format!(r#"{{"selected": "{n19}"}}"#)).unwrap();
        let mut settings = Settings::load_for_install_from(&file, &before);
        assert!(!settings.apply_install(n20, &before, &now, unpinned));
        assert_eq!(settings.selected.as_deref(), Some(n19));
        assert_eq!(settings.following.as_deref(), Some(n19));
        let saved = serde_json::to_string(&settings).unwrap();
        assert!(
            saved.contains(&format!(r#""following":"{n19}""#)),
            "{saved}"
        );
        // The next update moves it on.
        let next = "nightly-2026-11-21-1111111";
        let later = [next, n20, n19, n18].map(String::from);
        let update = InstallCause {
            update: true,
            instance: None,
        };
        let mut reloaded = Settings::parse(&saved);
        assert!(reloaded.apply_install(next, &now, &later, update));
        assert_eq!(reloaded.following.as_deref(), Some(next));
        // A legacy pick of an older build stays a pick through the same completion.
        fs::write(&file, format!(r#"{{"selected": "{n18}"}}"#)).unwrap();
        let mut picked = Settings::load_for_install_from(&file, &before);
        assert!(!picked.apply_install(n20, &before, &now, unpinned));
        assert_eq!(
            (picked.selected.as_deref(), picked.following.as_deref()),
            (Some(n18), None)
        );
        assert!(serde_json::to_string(&picked)
            .unwrap()
            .contains(r#""following":null"#));
    }

    #[test]
    fn loading_a_legacy_settings_file_never_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let text = r#"{"selected": "nightly-2026-11-19-f00125f", "a_newer_key": 1}"#;
        fs::write(&file, text).unwrap();
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        let _ = Settings::load_from(&file);
        let _ = Settings::load_for_install_from(&file, &[]);
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), modified);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_removed_selection_moves_to_the_newest_left_which_follows() {
        let left = ["v0.2.49".to_string(), "v0.2.48".to_string()];
        let mut kept = Settings {
            selected: Some("v0.2.48".into()),
            ..Settings::default()
        };
        kept.keep_installed_selection(&left);
        assert_eq!(
            (kept.selected.as_deref(), kept.following.as_deref()),
            (Some("v0.2.48"), None)
        );
        let mut gone = Settings {
            selected: Some("v0.2.47".into()),
            ..Settings::default()
        };
        gone.keep_installed_selection(&left);
        assert_eq!(
            (gone.selected.as_deref(), gone.following.as_deref()),
            (Some("v0.2.49"), Some("v0.2.49"))
        );
        let mut none = Settings::default();
        none.keep_installed_selection(&left);
        assert_eq!(none.selected.as_deref(), Some("v0.2.49"));
        let mut empty = Settings {
            selected: Some("v0.2.47".into()),
            ..Settings::default()
        };
        empty.keep_installed_selection(&[]);
        assert_eq!((empty.selected, empty.following), (None, None));
    }

    #[test]
    fn nightlies_of_one_day_are_ordered_by_when_they_came_out() {
        let (a, b, c) = (
            "nightly-2026-11-19-5ef7734",
            "nightly-2026-11-19-f00125f",
            "nightly-2026-11-20-0a875da",
        );
        let published = |t: &str| {
            match t {
                "nightly-2026-11-19-5ef7734" => Some("2026-11-20 02:32"),
                "nightly-2026-11-19-f00125f" => Some("2026-11-19 15:33"),
                "nightly-2026-11-20-0a875da" => Some("2026-11-20 11:18"),
                _ => None,
            }
            .map(str::to_owned)
        };
        for listing in [[a, b, c], [b, a, c], [c, b, a]] {
            let mut tags: Vec<String> = listing.iter().map(|t| t.to_string()).collect();
            assert!(newest_first(&mut tags, published));
            assert_eq!(tags, [c, a, b]);
        }
        // Not known yet: still one order whatever the folder listing, and said so.
        for listing in [[a, b], [b, a]] {
            let mut tags: Vec<String> = listing.iter().map(|t| t.to_string()).collect();
            assert!(!newest_first(&mut tags, |_| None));
            assert_eq!(tags, [b, a]);
        }
    }

    #[test]
    fn game_releases_require_safe_install_names_and_valid_nightly_dates() {
        let list = serde_json::json!([
            {"tag_name":"nightly","name":"Nightly 2026-02-30 · abc","assets":[]},
            {"tag_name":"v1./bad","assets":[]},
            {"tag_name":"v1.2","assets":[]}
        ]);
        let releases = game_releases_with(&listed(&list), None, None);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].tag, "v1.2");
    }

    /// The Nightly is the only build Horizon ships (docs/release-flow.md): every launcher takes the
    /// current one as its update, over every release; the last week's are listed, never offered.
    #[test]
    fn every_launcher_updates_to_the_current_nightly() {
        let asset = ASSET.unwrap_or("horizon-linux-x86_64.tar.gz");
        let build = |url: &str| serde_json::json!([{"name": asset, "browser_download_url": url, "size": 1}]);
        let list = serde_json::json!([
            {"tag_name": "nightly-2026-10-28-9b772b2", "name": "Nightly 2026-10-28 · 9b772b2", "prerelease": true,
             "published_at": "2026-10-28T09:58:01Z", "assets": build("n")},
            {"tag_name": "launcher@0.2.21", "assets": []},
            {"tag_name": "v0.2.95", "assets": build("r")},
            {"tag_name": "nightly-2026-10-28-83f15fa", "name": "Nightly 2026-10-28 · 83f15fa", "prerelease": true,
             "published_at": "2026-10-28T07:54:57Z", "assets": build("d")},
            {"tag_name": "nightly-2026-10-27-7954902", "name": "Nightly 2026-10-27 · 7954902", "prerelease": true,
             "published_at": "2026-10-28T00:15:40Z", "assets": build("e")},
        ]);
        let releases = game_releases(&listed(&list));
        let listed: Vec<_> = releases
            .iter()
            .map(|r| (r.tag.as_str(), r.nightly.as_deref(), r.prerelease))
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "nightly-2026-10-28-9b772b2",
                    Some("nightly-2026-10-28-9b772b2"),
                    false
                ),
                (
                    "nightly-2026-10-28-83f15fa",
                    Some("nightly-2026-10-28-83f15fa"),
                    true
                ),
                (
                    "nightly-2026-10-27-7954902",
                    Some("nightly-2026-10-27-7954902"),
                    true
                ),
                ("v0.2.95", None, false),
            ]
        );
        let offered = |installed: &[&str]| {
            let installed: Vec<String> = installed.iter().map(|t| t.to_string()).collect();
            horizon_update(&releases, &installed).map(|r| r.tag)
        };
        let current = Some("nightly-2026-10-28-9b772b2".to_string());
        // A player of the release channel, a new player, one on an older Nightly of the same day.
        assert_eq!(offered(&["v0.2.95", "v0.2.94"]), current);
        assert_eq!(offered(&[]), current);
        assert_eq!(offered(&["nightly-2026-10-28-83f15fa", "v0.2.95"]), current);
        assert_eq!(offered(&["nightly-2026-10-28-9b772b2"]), None);
        // Nightlies come after every release in every list.
        assert!(compare_versions("nightly-2026-10-27-7954902", "v0.2.95").is_gt());
        assert!(
            compare_versions("nightly-2026-10-28-9b772b2", "nightly-2026-10-27-7954902").is_gt()
        );
    }

    /// Players move to the Nightly at their next check: whoever was on the newest release, on a
    /// Nightly, or on nothing. A release picked by hand stays picked.
    #[test]
    fn players_of_the_newest_release_move_to_the_nightly() {
        let installed = [
            "nightly-2026-10-27-7954902".to_string(),
            "v0.2.95".into(),
            "v0.2.90".into(),
        ];
        assert!(select_after_update(Some("v0.2.95"), &installed));
        assert!(select_after_update(
            Some("nightly-2026-10-27-7954902"),
            &installed
        ));
        assert!(select_after_update(None, &installed));
        assert!(!select_after_update(Some("v0.2.90"), &installed));
        assert!(select_after_update(
            Some("v0.2.95"),
            &["v0.2.95".to_string()]
        ));
    }

    #[test]
    fn new_versions_install_automatically_unless_turned_off() {
        // No settings file, an old one that never mentioned it, and 0.1.1's default `false`.
        assert!(Settings::parse("").auto_install());
        assert!(Settings::parse("{}").auto_install());
        assert!(
            Settings::parse(r#"{"selected": "v2026.10.13", "auto_install": false}"#).auto_install()
        );
        assert!(Settings::parse(r#"{"install_new_versions": true}"#).auto_install());
        assert!(!Settings::parse(r#"{"install_new_versions": false}"#).auto_install());
        // Saving after the player turned it off keeps it off.
        let off = Settings {
            install_new_versions: Some(false),
            ..Settings::default()
        };
        assert!(!Settings::parse(&serde_json::to_string(&off).unwrap()).auto_install());
        // The selection rule is unchanged: the new version is selected only from the newest.
        let installed = ["v2026.10.12".to_string(), "v2026.10.1".to_string()];
        assert!(select_after_update(Some("v2026.10.12"), &installed));
        assert!(!select_after_update(Some("v2026.10.1"), &installed));
    }

    /// A launcher on `0.2.80-rc.1` updates to `0.2.80`: the installer doesn't take the
    /// prerelease in place for the release (it restarted the same prerelease forever), and the
    /// update check and the download agree.
    #[test]
    fn a_prerelease_launcher_is_below_its_release_everywhere() {
        assert!(!already_in_place(Some("0.2.80-rc.1"), "launcher@0.2.80"));
        assert!(already_in_place(Some("0.2.80"), "launcher@0.2.80"));
        assert!(already_in_place(Some("0.2.81"), "launcher@0.2.80"));
        assert!(compare_launcher_versions("0.2.80-rc.1", "launcher@0.2.80").is_lt());
        let release = Release {
            tag: "launcher@0.2.80".into(),
            name: String::new(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("u".into(), 1)),
            withdrawn: false,
            prerelease: false,
            nightly: None,
            minecraft: None,
        };
        assert!(
            launcher_update_from(std::slice::from_ref(&release), "launcher@0.2.80-rc.1").is_some()
        );
        assert!(launcher_update_from(&[release], "launcher@0.2.80").is_none());
    }

    /// The restart when the new launcher is already in place carries the minimum's mark too.
    #[test]
    fn a_restart_for_the_minimum_is_marked() {
        let marked = |cmd: &Command| {
            cmd.get_envs().any(|(key, value)| {
                key == crate::update_handoff::MIN_RESTARTED_ENV && value == Some("1".as_ref())
            })
        };
        let command =
            |for_minimum| restart_command(Path::new("l"), ["play"].map(Into::into), for_minimum);
        assert!(marked(&command(true)));
        assert!(!marked(&command(false)));
    }

    /// What an update does: the running file moves aside and a new one takes its path.
    #[cfg(unix)]
    #[test]
    fn a_launcher_replaced_while_it_runs_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("horizon-launcher");
        fs::write(&exe, "old").unwrap();
        let started = file_id(&exe);
        assert!(!replaced(&exe, started), "the same file");
        fs::rename(&exe, dir.path().join("old")).unwrap();
        assert!(!replaced(&exe, started), "nothing there to restart into");
        fs::write(&exe, "new").unwrap();
        assert!(replaced(&exe, started));
    }

    /// The restart after an update never passes on the handoff's variables this launcher was given.
    #[test]
    fn a_restart_drops_the_handoff_variables() {
        let cmd = restart_command(Path::new("l"), ["play"].map(Into::into), false);
        for name in [
            "HORIZON_LAUNCHER_UPDATE_TARGET",
            "HORIZON_LAUNCHER_UPDATE_SHA256",
        ] {
            assert!(cmd
                .get_envs()
                .any(|(key, value)| key == name && value.is_none()));
        }
    }

    /// When the old launcher can't be put back either, both errors are said, with where it is.
    #[test]
    fn a_failed_put_back_says_where_the_old_launcher_is() {
        let e = not_put_back(
            std::io::Error::other("rename failed"),
            Path::new("/l/horizon-launcher.exe.old-7-0"),
            Path::new("/l/horizon-launcher.exe"),
            &std::io::Error::other("denied"),
        )
        .to_string();
        for part in [
            "rename failed",
            "denied",
            "horizon-launcher.exe.old-7-0",
            "rename it to /l/horizon-launcher.exe",
        ] {
            assert!(e.contains(part), "{e}");
        }
    }

    #[test]
    fn links_fall_back_to_the_built_in_ones() {
        let defaults = Links::default();
        assert_eq!(defaults.discord, "https://discord.gg/playhorizon");
        assert_eq!(defaults.sponsor, "https://opencollective.com/horizonrust");
        assert_eq!(defaults.website, "https://playhorizon.dev");
        assert_eq!(
            Links::parse(r#"{"website":"https://example.org","docs":" "}"#),
            Links {
                website: "https://example.org".into(),
                docs: String::new(),
                ..defaults.clone()
            }
        );
        // The signed list still carries the pre-GitHub docs address; it moves to the
        // GitHub spelling (any other project's address on the old host is untouched).
        let stale = format!(
            "{}{}",
            horizon_addresses::GITLAB_REPO_PREFIX,
            "blob/main/docs/modding/src/introduction.md"
        );
        assert_eq!(
            Links::parse(&format!(r#"{{"docs":"{stale}"}}"#)).docs,
            format!(
                "{}{}",
                horizon_addresses::GITHUB_REPO_PREFIX,
                "blob/main/docs/modding/src/introduction.md"
            )
        );
        let other = format!(
            "{}blob/main/README.md",
            horizon_addresses::GITLAB_REPO_PREFIX
                .replace("horizon-rust/horizon", "someone-else/project")
        );
        assert_eq!(
            Links::parse(&format!(r#"{{"docs":"{other}"}}"#)).docs,
            other
        );
        // The file on main says the same thing as the defaults.
        assert_eq!(Links::parse(include_str!("../links.json")), defaults);
        // Unreadable or missing, offline included: the defaults.
        assert_eq!(Links::parse(""), defaults);
        assert_eq!(Links::parse("<html>404</html>"), defaults);
        assert_eq!(Links::parse("[1]"), defaults);
        assert_eq!(Links::parse(r#"{"discord": 5}"#), defaults);
        // No minimum launcher unless the file names a version; a malformed one is none, in the
        // built-in file too, where it must not stop the launcher.
        assert_eq!(defaults.min_launcher, None);
        for unset in ["\"\"", "80", r#""0.2.8O""#, "null", "[]"] {
            let key = format!(r#""min_launcher": {unset}"#);
            assert_eq!(Links::parse(&format!("{{{key}}}")), defaults);
            let file = include_str!("../links.json").replacen('{', &format!("{{{key}, "), 1);
            assert_eq!(Links::defaults_from(&file).min_launcher, None, "{file}");
        }
        assert_eq!(
            Links::parse(r#"{"min_launcher": "0.2.80"}"#)
                .min_launcher
                .as_deref(),
            Some("0.2.80")
        );
        // A link the OS would open as another scheme keeps the built-in one.
        for bad in [
            "file:///etc/passwd",
            "smb://host/share",
            "javascript:alert(1)",
            "http://x.y",
            "x://y",
        ] {
            assert_eq!(
                Links::parse(&format!(
                    r#"{{"discord": "{bad}", "sponsor": "{bad}", "website": "{bad}", "docs": "{bad}"}}"#
                )),
                defaults
            );
        }
        // A key that is missing keeps its default; a new address replaces it; empty hides it.
        assert_eq!(
            Links::parse(r#"{"discord": "https://x.y/z"}"#),
            Links {
                discord: "https://x.y/z".into(),
                ..defaults.clone()
            }
        );
        assert_eq!(
            Links::parse(r#"{"discord": "", "sponsor": " "}"#),
            Links {
                discord: String::new(),
                sponsor: String::new(),
                ..defaults.clone()
            }
        );
        // A key this launcher does not know is ignored.
        assert_eq!(Links::parse(r#"{"mastodon": "https://x.y/z"}"#), defaults);
    }

    #[test]
    fn a_drawn_page_asks_the_disk_once_and_the_launch_check_asks_again() {
        use std::time::{Duration, Instant};
        let dir =
            std::env::temp_dir().join(format!("horizon-launcher-cached-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(RESOURCES_MANIFEST), "{}").unwrap();
        for name in REQUIRED_RUNTIME_REPORTS {
            fs::write(dir.join(name), "{}").unwrap();
        }
        fs::write(dir.join("items.json"), "{}").unwrap();
        let version = dir.join("version-folder");
        let cache = Mutex::new(PreparedCache::default());
        let t0 = Instant::now();
        // The page's question: without the cache each of these would run the check.
        let disk_reads = std::cell::Cell::new(0);
        let draw = |now| {
            cached_prepared(&cache, &version, now, || {
                disk_reads.set(disk_reads.get() + 1);
                prepared_at(&dir)
            })
        };
        assert!(draw(t0), "a complete folder is prepared");

        // A table is emptied behind the cache (a killed export): a frame still answers from
        // memory, without touching the disk, for hundreds of frames.
        fs::write(dir.join("items.json"), "").unwrap();
        for frame in 1..=500 {
            assert!(draw(t0 + Duration::from_millis(frame)), "frame {frame}");
        }
        assert_eq!(disk_reads.get(), 1, "500 frames read the disk once");

        // Before a launch the folder is checked on the disk, and finds the empty table.
        assert!(
            !checked_prepared(&cache, &version, &dir, t0),
            "an empty table is caught"
        );
        // ... and the pages then show it without checking again.
        assert!(!draw(t0 + Duration::from_secs(1)));
        assert_eq!(disk_reads.get(), 1);

        // Repaired, the folder is believed prepared again once the answer is dropped or old.
        fs::write(dir.join("items.json"), "{}").unwrap();
        assert!(!draw(t0 + Duration::from_secs(2)), "still the old answer");
        cache.lock().unwrap().0.clear();
        assert!(draw(t0 + Duration::from_secs(2)));
        assert_eq!(disk_reads.get(), 2);
        fs::write(dir.join("items.json"), "").unwrap();
        assert!(draw(t0 + Duration::from_secs(3)), "answer is a second old");
        assert!(
            !draw(t0 + Duration::from_secs(2) + PREPARED_TTL),
            "past the time limit a change made by another process shows"
        );
        assert_eq!(disk_reads.get(), 3);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_version_keeps_its_own_prepared_answer() {
        let now = std::time::Instant::now();
        let cache = Mutex::new(PreparedCache::default());
        let (a, b) = (Path::new("versions/a"), Path::new("versions/b"));
        assert!(cached_prepared(&cache, a, now, || true));
        assert!(!cached_prepared(&cache, b, now, || false));
        assert!(cached_prepared(&cache, a, now, || unreachable!(
            "a is known"
        )));
        assert!(!cached_prepared(&cache, b, now, || unreachable!(
            "b is known"
        )));
    }

    #[test]
    fn a_prepared_folder_with_an_empty_table_is_not_prepared() {
        let dir =
            std::env::temp_dir().join(format!("horizon-launcher-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(!prepared_at(&dir), "no manifest is not prepared");

        fs::write(dir.join(RESOURCES_MANIFEST), "{}").unwrap();
        for name in REQUIRED_RUNTIME_REPORTS {
            fs::write(dir.join(name), "{}").unwrap();
        }
        assert!(prepared_at(&dir));

        fs::write(dir.join(RESOURCES_MANIFEST), r#"{"resource_files":22000}"#).unwrap();
        assert!(!prepared_at(&dir));
        let grass = dir.join("assets/minecraft/textures/colormap/grass.png");
        fs::create_dir_all(grass.parent().unwrap()).unwrap();
        fs::write(grass, b"grass").unwrap();
        assert!(prepared_at(&dir));

        // A missing command report is accepted so an older installation can be repaired from a
        // matching source, while a killed export that left an empty one needs preparation again.
        fs::write(dir.join("commands.json"), "").unwrap();
        assert!(
            !prepared_at(&dir),
            "an empty command report is not prepared"
        );
        fs::write(dir.join("commands.json"), "{}\n").unwrap();
        assert!(prepared_at(&dir));

        // A killed export left the biggest table empty: Play must prepare
        // again instead of starting a game that crashes on it.
        fs::write(dir.join("gameplay-facts.json"), "").unwrap();
        assert!(!prepared_at(&dir));

        fs::write(dir.join("gameplay-facts.json"), "{}").unwrap();
        assert!(prepared_at(&dir));

        fs::write(dir.join(RESOURCES_MANIFEST), "").unwrap();
        assert!(!prepared_at(&dir), "an empty manifest is not prepared");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ready_rejects_a_version_without_runtime_reports() {
        const ROOT: &str = "READY_MISSING_RUNTIME_REPORTS_ROOT";
        if std::env::var_os(ROOT).is_none() {
            let root = tempfile::tempdir().unwrap();
            assert!(Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "backend::tests::ready_rejects_a_version_without_runtime_reports",
                ])
                .env(ROOT, root.path())
                .env("HORIZON_LAUNCHER_HOME", root.path())
                .env("HORIZON_HOME", root.path().join("home"))
                .status()
                .unwrap()
                .success());
            return;
        }
        let tag = "nightly-missing-runtime-reports";
        let version = version_dir(tag);
        fs::create_dir_all(version.join(".local/horizon-client/26.4")).unwrap();
        fs::write(version.join(COMPLETE), "").unwrap();
        fs::write(
            version.join("research-lock.json"),
            r#"{"minecraft":{"version":"26.4","server_sha1":"server"}}"#,
        )
        .unwrap();
        fs::write(resources(tag).join(RESOURCES_MANIFEST), "{}").unwrap();
        assert_eq!(
            ready(tag),
            Err(NotReady::Unprepared(tag.to_owned())),
            "a manifest without registries.json must be prepared again"
        );

        // The launcher page's cached preparation check repairs an older folder from its own
        // generator output before deciding whether Play needs preparation.
        let scratch_tag = "nightly-scratch-runtime-reports";
        let scratch = version_dir(scratch_tag);
        fs::create_dir_all(scratch.join(".local/horizon-client/26.4")).unwrap();
        fs::write(scratch.join(COMPLETE), "").unwrap();
        fs::write(
            scratch.join("research-lock.json"),
            r#"{"minecraft":{"version":"26.4","server_sha1":"scratch"}}"#,
        )
        .unwrap();
        fs::write(resources(scratch_tag).join(RESOURCES_MANIFEST), "{}").unwrap();
        fs::create_dir_all(scratch.join(".local/datagen/out/reports")).unwrap();
        fs::write(
            scratch.join(".local/datagen/out/reports/registries.json"),
            "{}",
        )
        .unwrap();
        assert!(!resources(scratch_tag).join("registries.json").exists());
        assert!(is_prepared(scratch_tag));
        assert!(resources(scratch_tag).join("registries.json").is_file());

        // A report-less donor is what older `reuse_prepared` could copy before readiness checked
        // runtime reports. The current copy refuses that donor, and the new version remains
        // unprepared instead of starting with a manifest that cannot load its registries.
        let source = version_dir("nightly-report-donor");
        fs::create_dir_all(source.join(".local/horizon-client/26.4.1")).unwrap();
        fs::write(source.join(COMPLETE), "").unwrap();
        fs::write(
            source.join("research-lock.json"),
            r#"{"minecraft":{"version":"26.4.1","client_sha1":"client","server_sha1":"donor"}}"#,
        )
        .unwrap();
        fs::create_dir_all(source.join("mods/horizon/src/test/java/dev/horizonlab/parity"))
            .unwrap();
        fs::write(
            source.join(
                "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java",
            ),
            "",
        )
        .unwrap();
        fs::create_dir_all(source.join(PREPARER_CRATE).join("src")).unwrap();
        fs::write(
            source.join(PREPARER_CRATE).join("src/lib.rs"),
            include_str!("../../crates/horizon-prepare/src/lib.rs"),
        )
        .unwrap();
        fs::write(
            resources("nightly-report-donor").join(RESOURCES_MANIFEST),
            r#"{"schema":7}"#,
        )
        .unwrap();
        fs::create_dir_all(resources("nightly-report-donor").join("worldgen")).unwrap();
        fs::write(
            resources("nightly-report-donor").join("worldgen/biomes.json"),
            "{}",
        )
        .unwrap();
        let target = "nightly-report-copy";
        let target_dir = version_dir(target);
        fs::create_dir_all(target_dir.join(".local/horizon-client/26.4.1")).unwrap();
        fs::write(target_dir.join(COMPLETE), "").unwrap();
        fs::write(
            target_dir.join("research-lock.json"),
            r#"{"minecraft":{"version":"26.4.1","client_sha1":"client","server_sha1":"target"}}"#,
        )
        .unwrap();
        fs::create_dir_all(target_dir.join("mods/horizon/src/test/java/dev/horizonlab/parity"))
            .unwrap();
        fs::write(
            target_dir.join(
                "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java",
            ),
            "",
        )
        .unwrap();
        fs::create_dir_all(target_dir.join(PREPARER_CRATE).join("src")).unwrap();
        fs::write(
            target_dir.join(PREPARER_CRATE).join("src/lib.rs"),
            include_str!("../../crates/horizon-prepare/src/lib.rs"),
        )
        .unwrap();
        assert_eq!(reuse_prepared(&versions_dir(), target), None);
        // Different server pins correctly prevent a report copy, so this is the no-source case.
        fs::write(
            target_dir.join("research-lock.json"),
            r#"{"minecraft":{"version":"26.4.1","client_sha1":"client","server_sha1":"donor"}}"#,
        )
        .unwrap();
        assert_eq!(reuse_prepared(&versions_dir(), target), None);
        assert!(!resources(target).join(RESOURCES_MANIFEST).exists());
        fs::remove_dir_all(source).unwrap();
        assert_eq!(
            ready(target),
            Err(NotReady::Unprepared(target.to_owned())),
            "reuse without a same-jar report source must still ask for preparation"
        );
    }

    #[test]
    fn a_prepared_version_gets_a_data_file_that_holds_its_files() {
        use horizon_platform::prepared_files::FILE_NAME;
        let resources =
            std::env::temp_dir().join(format!("horizon-launcher-data-file-{}", std::process::id()));
        let _ = fs::remove_dir_all(&resources);
        let recipe = resources.join("data/minecraft/recipe/stick.json");
        fs::create_dir_all(recipe.parent().unwrap()).unwrap();
        fs::write(&recipe, "{\"stick\":1}").unwrap();

        // Not prepared yet: nothing to hold.
        write_data_file(&resources).unwrap();
        assert!(!resources.join(FILE_NAME).exists());

        fs::write(resources.join(RESOURCES_MANIFEST), "{}").unwrap();
        for name in REQUIRED_RUNTIME_REPORTS {
            fs::write(resources.join(name), "{}").unwrap();
        }
        write_data_file(&resources).unwrap();
        let written = fs::read(resources.join(FILE_NAME)).unwrap();
        let held = b"{\"stick\":1}";
        assert!(written.windows(held.len()).any(|w| w == held));

        // One already there stays: the game judges whether it can use it.
        fs::write(resources.join(FILE_NAME), "kept").unwrap();
        write_data_file(&resources).unwrap();
        assert_eq!(fs::read(resources.join(FILE_NAME)).unwrap(), b"kept");
        fs::remove_dir_all(&resources).unwrap();
    }

    fn fresh_versions(name: &str) -> PathBuf {
        let versions =
            std::env::temp_dir().join(format!("horizon-launcher-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&versions);
        versions
    }

    fn version_writer(versions: &Path) -> impl Fn(&str, &str, &str) + '_ {
        move |tag: &str, path: &str, text: &str| {
            let path = versions.join(tag).join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    #[test]
    fn a_new_version_reuses_resources_prepared_by_a_compatible_one() {
        let versions = fresh_versions("test");
        let oracle = "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java";
        let camera = "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaCameraOracle.java";
        let collision =
            "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaCollisionOracle.java";
        let write = version_writer(&versions);
        let release = |tag: &str, minecraft: &str| {
            write(tag, COMPLETE, "");
            let lock = serde_json::json!({"minecraft": {"version": minecraft, "client_sha1": "c", "server_sha1": "s"}});
            write(tag, "research-lock.json", &lock.to_string());
            write(tag, "tools/prepare_native_client.py", "schema 7");
            write(tag, oracle, "heightmap");
            write(tag, collision, "collision");
            write(tag, camera, tag); // Not an exporter: it may change freely.
        };
        let prepared = |tag: &str, minecraft: &str| {
            let manifest =
                serde_json::json!({"schema": 7, "collision_exporters_sha256": {collision: "x"}});
            write(
                tag,
                &format!(".local/horizon-client/{minecraft}/{RESOURCES_MANIFEST}"),
                &manifest.to_string(),
            );
            for name in REQUIRED_RUNTIME_REPORTS {
                write(
                    tag,
                    &format!(".local/horizon-client/{minecraft}/{name}"),
                    "{}",
                );
            }
            write(
                tag,
                &format!(".local/horizon-client/{minecraft}/worldgen/biomes.json"),
                "{}",
            );
        };
        let is_prepared = |tag: &str| prepared_at(&resources_at(&versions.join(tag)));

        release("v2026.10.13", "26.3");
        prepared("v2026.10.13", "26.3");
        release("v2026.10.12", "26.2");
        prepared("v2026.10.12", "26.2");
        // A data file names its own root: the new version writes its own.
        let data_file = horizon_platform::prepared_files::FILE_NAME;
        write(
            "v2026.10.13",
            &format!(".local/horizon-client/26.3/{data_file}"),
            "written for v2026.10.13",
        );
        release("v2026.10.13.1", "26.3");
        // Not while an install swaps the folder it would copy from.
        let swapping = version_lock_in(&versions, "v2026.10.13", true).unwrap();
        assert_eq!(reuse_prepared(&versions, "v2026.10.13.1"), None);
        drop(swapping);
        let donor = versions.join("v2026.10.13");
        let held = try_preparation_locks(&donor, &resources_at(&donor)).unwrap();
        assert_eq!(reuse_prepared(&versions, "v2026.10.13.1"), None);
        drop(held);
        let repairing = resources_at(&versions.join("v2026.10.13.1")).join(prepare::PREPARING);
        fs::create_dir_all(repairing.parent().unwrap()).unwrap();
        fs::write(&repairing, b"").unwrap();
        assert_eq!(reuse_prepared(&versions, "v2026.10.13.1"), None);
        fs::remove_file(repairing).unwrap();
        assert_eq!(
            reuse_prepared(&versions, "v2026.10.13.1"),
            Some("v2026.10.13".into())
        );
        assert!(is_prepared("v2026.10.13.1"));
        assert!(resources_at(&versions.join("v2026.10.13.1"))
            .join("worldgen/biomes.json")
            .exists());
        assert!(!resources_at(&versions.join("v2026.10.13.1"))
            .join(data_file)
            .exists());
        assert!(resources_at(&versions.join("v2026.10.13"))
            .join(data_file)
            .exists());
        let left: Vec<_> = fs::read_dir(versions.join("v2026.10.13.1/.local/horizon-client"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["26.3"]);
        // Already prepared: nothing to do.
        assert_eq!(reuse_prepared(&versions, "v2026.10.13.1"), None);

        // Another Minecraft version, a changed exporter or a changed prepare script: prepare again.
        release("v2026.10.14", "26.4");
        assert_eq!(reuse_prepared(&versions, "v2026.10.14"), None);
        release("v2026.10.15", "26.3");
        write("v2026.10.15", collision, "collision, fixed");
        assert_eq!(reuse_prepared(&versions, "v2026.10.15"), None);
        release("v2026.10.16", "26.3");
        write("v2026.10.16", "tools/prepare_native_client.py", "schema 8");
        assert_eq!(reuse_prepared(&versions, "v2026.10.16"), None);
        assert!(!is_prepared("v2026.10.15") && !is_prepared("v2026.10.16"));

        // A version an older launcher installed without preparing it is caught up by the sweep
        // that starting the window, `versions` and `update` run; the incompatible ones stay as
        // they are, and a second sweep has nothing to do.
        release("v2026.10.17", "26.3");
        assert_eq!(
            reuse_prepared_in(&versions),
            [("v2026.10.17".to_string(), "v2026.10.13.1".to_string())]
        );
        assert!(is_prepared("v2026.10.17"));
        assert!(!is_prepared("v2026.10.15") && !is_prepared("v2026.10.16"));
        assert!(reuse_prepared_in(&versions).is_empty());

        // Versions with horizon-prepare: its sources are the preparer, so the same sources
        // reuse each other's resources, and a change or a version without them prepares again.
        let crate_file = "crates/horizon-prepare/src/lib.rs";
        release("v2026.10.18", "26.3");
        write("v2026.10.18", crate_file, "rust preparer");
        assert_eq!(reuse_prepared(&versions, "v2026.10.18"), None);
        prepared("v2026.10.18", "26.3");
        release("v2026.10.19", "26.3");
        write("v2026.10.19", crate_file, "rust preparer");
        assert_eq!(
            reuse_prepared(&versions, "v2026.10.19"),
            Some("v2026.10.18".into())
        );
        release("v2026.10.20", "26.3");
        write("v2026.10.20", crate_file, "rust preparer, changed");
        assert_eq!(reuse_prepared(&versions, "v2026.10.20"), None);
        let _ = fs::remove_dir_all(&versions);
    }

    #[test]
    fn prepared_resources_follow_the_preparers_output_version() {
        let versions = fresh_versions("output-test");
        let write = version_writer(&versions);
        let lib = "crates/horizon-prepare/src/lib.rs";
        // A preparer with its sources (as releases ship them) and the exporters it runs.
        let release = |tag: &str, code: &str| {
            write(tag, COMPLETE, "");
            let lock = serde_json::json!({"minecraft": {"version": "26.3", "client_sha1": "c", "server_sha1": "s"}});
            write(tag, "research-lock.json", &lock.to_string());
            write(tag, "crates/horizon-prepare/Cargo.toml", "[package]");
            write(tag, "crates/horizon-prepare/build.rs", "fn main() {}");
            write(tag, lib, code);
            for name in LEGACY_EXPORTERS {
                write(
                    tag,
                    &format!("mods/horizon/src/test/java/dev/horizonlab/parity/{name}"),
                    name,
                );
            }
        };
        let prepared = |tag: &str| {
            write(
                tag,
                &format!(".local/horizon-client/26.3/{RESOURCES_MANIFEST}"),
                r#"{"schema": 7}"#,
            );
            for name in REQUIRED_RUNTIME_REPORTS {
                write(tag, &format!(".local/horizon-client/26.3/{name}"), "{}");
            }
            write(tag, ".local/horizon-client/26.3/facts.json", tag);
        };
        let facts = |tag: &str| {
            fs::read_to_string(resources_at(&versions.join(tag)).join("facts.json")).ok()
        };

        // The preparer's code changed, not what it makes: the resources are kept.
        release(
            "v0.3.0",
            "pub const OUTPUT_VERSION: u32 = 1;\nfn prepare() {}",
        );
        prepared("v0.3.0");
        release(
            "v0.3.1",
            "pub const OUTPUT_VERSION: u32 = 1;\nfn prepare() { faster() }",
        );
        assert_eq!(reuse_prepared(&versions, "v0.3.1"), Some("v0.3.0".into()));
        assert_eq!(facts("v0.3.1").as_deref(), Some("v0.3.0"));
        // Its output changed, so the number did: prepare again.
        release(
            "v0.3.2",
            "pub const OUTPUT_VERSION: u32 = 2;\nfn prepare() {}",
        );
        assert_eq!(reuse_prepared(&versions, "v0.3.2"), None);
        assert_eq!(facts("v0.3.2"), None);
        // Another Minecraft jar, same number: prepare again.
        release(
            "v0.3.3",
            "pub const OUTPUT_VERSION: u32 = 1;\nfn prepare() {}",
        );
        let lock = serde_json::json!({"minecraft": {"version": "26.3", "client_sha1": "other", "server_sha1": "s"}});
        write("v0.3.3", "research-lock.json", &lock.to_string());
        assert_eq!(reuse_prepared(&versions, "v0.3.3"), None);

        // A preparer from before the number is known by its fingerprint.
        release("v0.2.64", "fn prepare() {}");
        let fingerprint = legacy_fingerprint(&versions.join("v0.2.64")).unwrap();
        let legacy = [(fingerprint.as_str(), 1)];
        let at = |tag: &str| output_version_in(&versions.join(tag), &legacy);
        assert_eq!(at("v0.2.64"), Some(1));
        assert_eq!(at("v0.3.2"), Some(2));
        // Line endings as checked out don't count; an exporter's or the sources' change does.
        write(
            "v0.2.64",
            "mods/horizon/src/test/java/dev/horizonlab/parity/ParityData.java",
            "ParityData.java\r",
        );
        assert_eq!(at("v0.2.64"), Some(1));
        write(
            "v0.2.64",
            "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaCollisionOracle.java",
            "changed",
        );
        assert_eq!(at("v0.2.64"), None);
        release("v0.2.65", "fn prepare() { changed() }");
        assert_eq!(at("v0.2.65"), None);
        // A folder without the preparer's sources has no number.
        assert_eq!(output_version_in(&versions.join("missing"), &legacy), None);
        let _ = fs::remove_dir_all(&versions);
    }

    #[test]
    fn an_interrupted_copy_is_swept_and_the_next_one_completes() {
        let versions = fresh_versions("sweep-test");
        let write = version_writer(&versions);
        let release = |tag: &str| {
            write(tag, COMPLETE, "");
            let lock = serde_json::json!({
                "minecraft": {"version": "26.3", "client_sha1": "c", "server_sha1": "s"}
            });
            write(tag, "research-lock.json", &lock.to_string());
        };
        let oracle = "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java";
        release("v1");
        write("v1", oracle, "heightmap");
        write(
            "v1",
            &format!(".local/horizon-client/26.3/{RESOURCES_MANIFEST}"),
            r#"{"schema": 7}"#,
        );
        for name in REQUIRED_RUNTIME_REPORTS {
            write("v1", &format!(".local/horizon-client/26.3/{name}"), "{}");
        }
        write(
            "v1",
            ".local/horizon-client/26.3/worldgen/biomes.json",
            "{}",
        );
        release("v2");
        write("v2", oracle, "heightmap");
        // Copies killed before they renamed their folder, from earlier starts.
        let parent = versions.join("v2/.local/horizon-client");
        fs::create_dir_all(&parent).unwrap();
        // A copy of a running process is left alone.
        let live = parent.join(format!(".26.3.partial-{}-9", std::process::id()));
        fs::create_dir_all(&live).unwrap();
        assert!(sweep_copy_partials(&parent, "26.3", process_alive));
        assert!(live.exists());
        fs::remove_dir_all(&live).unwrap();
        for partial in [
            format!(".26.3.partial-{}-0", u32::MAX),
            format!(".26.3.partial-{}-1", u32::MAX - 1),
        ] {
            fs::create_dir_all(parent.join(&partial)).unwrap();
            fs::write(parent.join(&partial).join("half"), b"half").unwrap();
        }
        assert_eq!(reuse_prepared(&versions, "v2"), Some("v1".into()));
        assert!(resources_at(&versions.join("v2"))
            .join("worldgen/biomes.json")
            .is_file());
        let left: Vec<_> = fs::read_dir(&parent)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["26.3"]);
        // One left beside an already prepared version goes too, and nothing is copied again.
        fs::create_dir_all(parent.join(format!(".26.3.partial-{}-0", u32::MAX))).unwrap();
        assert_eq!(reuse_prepared(&versions, "v2"), None);
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&versions);
    }

    #[test]
    fn a_native_build_never_copies_resources_into_its_own_folder() {
        let versions = fresh_versions("native-copy-test");
        let write = version_writer(&versions);
        let lock = serde_json::json!({
            "minecraft": {"version": "26.3", "client_sha1": "c", "server_sha1": "s"}
        });
        for tag in ["v1", "native-test"] {
            write(tag, COMPLETE, "");
            write(tag, "research-lock.json", &lock.to_string());
            // A donor the preparer sources match, or it is rejected for another reason and the
            // test can't tell the native guard from that.
            write(
                tag,
                "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java",
                "",
            );
        }
        write(
            "v1",
            &format!(".local/horizon-client/26.3/{RESOURCES_MANIFEST}"),
            r#"{"schema": 7}"#,
        );
        for name in REQUIRED_RUNTIME_REPORTS {
            write("v1", &format!(".local/horizon-client/26.3/{name}"), "{}");
        }
        write(
            "v1",
            ".local/horizon-client/26.3/worldgen/biomes.json",
            "{}",
        );
        // A native build reads its base's files: its own folder is neither filled nor kept.
        let parent = versions.join("native-test/.local/horizon-client");
        fs::create_dir_all(parent.join(format!(".26.3.partial-{}-0", u32::MAX))).unwrap();
        assert_eq!(reuse_prepared(&versions, "native-test"), None);
        assert!(!parent.join("26.3").exists());
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
        assert!(resources_at(&versions.join("v1"))
            .join("worldgen/biomes.json")
            .is_file());
        // The control: the same donor is compatible with an ordinary version, so the None above
        // is the native guard, not a rejected donor.
        write("ordinary", COMPLETE, "");
        write("ordinary", "research-lock.json", &lock.to_string());
        write(
            "ordinary",
            "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java",
            "",
        );
        assert_eq!(reuse_prepared(&versions, "ordinary"), Some("v1".into()));
        assert!(resources_at(&versions.join("ordinary"))
            .join("worldgen/biomes.json")
            .is_file());
        let _ = fs::remove_dir_all(&versions);
    }

    #[test]
    fn a_recycled_pid_does_not_block_resource_reuse() {
        let versions = fresh_versions("copy-lock-test");
        let parent = versions.join("v2/.local/horizon-client");
        fs::create_dir_all(&parent).unwrap();
        let lock_of = |partial: &Path| {
            partial.with_file_name(format!(
                "{}.lock",
                partial.file_name().unwrap().to_string_lossy()
            ))
        };
        // A killed copy leaves its folder behind, and a live process may have reused its pid.
        let stale = parent.join(format!(".26.3.partial-{}-0", std::process::id()));
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("half"), b"half").unwrap();
        // Its lock is free, so it is not a running copy: swept despite the live pid.
        fs::File::create(lock_of(&stale)).unwrap();
        assert!(!sweep_copy_partials(&parent, "26.3", process_alive));
        assert!(!stale.exists());
        assert!(!lock_of(&stale).exists());
        // A copy that is really running holds its lock.
        let running = parent.join(format!(".26.3.partial-{}-1", std::process::id()));
        fs::create_dir_all(&running).unwrap();
        let lock = fs::File::create(lock_of(&running)).unwrap();
        lock.try_lock().unwrap();
        assert!(sweep_copy_partials(&parent, "26.3", process_alive));
        assert!(running.exists());
        // A parallel fork may still hold its pre-exec copy of the descriptor, and so the lock.
        lock.unlock().unwrap();
        drop(lock);
        assert!(!sweep_copy_partials(&parent, "26.3", process_alive));
        assert!(!running.exists());
        assert!(!lock_of(&running).exists());
        // An orphaned lock whose staging folder was never created is swept once unlocked, and
        // treated as a live copy while held.
        let orphan_lock = parent.join(format!(".26.3.partial-{}-2.lock", std::process::id()));
        let held_orphan = fs::File::create(&orphan_lock).unwrap();
        held_orphan.try_lock().unwrap();
        assert!(sweep_copy_partials(&parent, "26.3", process_alive));
        assert!(orphan_lock.exists());
        held_orphan.unlock().unwrap();
        drop(held_orphan);
        assert!(!sweep_copy_partials(&parent, "26.3", process_alive));
        assert!(!orphan_lock.exists());
        let _ = fs::remove_dir_all(&versions);
    }

    #[test]
    fn reuse_prepared_creates_missing_parent_before_locking() {
        let versions = fresh_versions("missing-parent-test");
        let write = version_writer(&versions);
        let lock = serde_json::json!({
            "minecraft": {"version": "26.3", "client_sha1": "c", "server_sha1": "s"}
        });
        let oracle = "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java";
        for tag in ["v1", "fresh"] {
            write(tag, COMPLETE, "");
            write(tag, "research-lock.json", &lock.to_string());
            write(tag, oracle, "heightmap");
        }
        write(
            "v1",
            &format!(".local/horizon-client/26.3/{RESOURCES_MANIFEST}"),
            r#"{"schema": 7}"#,
        );
        for name in REQUIRED_RUNTIME_REPORTS {
            write("v1", &format!(".local/horizon-client/26.3/{name}"), "{}");
        }
        write(
            "v1",
            ".local/horizon-client/26.3/worldgen/biomes.json",
            "{}",
        );
        // Fresh target has no `.local/horizon-client` parent yet.
        let parent = versions.join("fresh/.local/horizon-client");
        assert!(!parent.exists());
        assert_eq!(reuse_prepared(&versions, "fresh"), Some("v1".into()));
        assert!(resources_at(&versions.join("fresh"))
            .join("worldgen/biomes.json")
            .is_file());
        let left: Vec<_> = fs::read_dir(&parent)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["26.3"]);
        // When the parent cannot be created (blocked by a file), the copy is skipped rather than
        // proceeding unlocked.
        write("blocked", COMPLETE, "");
        write("blocked", "research-lock.json", &lock.to_string());
        write("blocked", oracle, "heightmap");
        write("blocked", ".local", "not a dir");
        assert_eq!(reuse_prepared(&versions, "blocked"), None);
        let _ = fs::remove_dir_all(&versions);
    }

    /// Where the filesystem has hard links and no clones (NTFS, ext4), a version that takes over
    /// another's resources adds no second copy of the jar's files, and neither version can
    /// change the other: not by writing what an exporter wrote, not by being deleted.
    #[test]
    fn versions_share_the_jars_files_and_nothing_that_is_rewritten() {
        let versions = tempfile::tempdir().unwrap();
        let versions = versions.path();
        let write = |tag: &str, path: &str, data: &[u8]| {
            let path = versions.join(tag).join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        let oracle = "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java";
        let lock = serde_json::json!({"minecraft": {"version": "26.3", "client_sha1": "c", "server_sha1": "s"}});
        // The real preparer's line, which the launcher reads from the version folder.
        let preparer = include_str!("../../crates/horizon-prepare/src/lib.rs");
        for tag in ["v1", "v2", "old"] {
            write(tag, COMPLETE, b"");
            write(tag, "research-lock.json", lock.to_string().as_bytes());
            write(tag, oracle, b"heightmap");
            let preparer = match tag {
                "old" => preparer.replace("pub const REPLACES_SHARED_FILES", "// "),
                _ => preparer.to_string(),
            };
            write(
                tag,
                &format!("{PREPARER_CRATE}/src/lib.rs"),
                preparer.as_bytes(),
            );
        }
        let root = ".local/horizon-client/26.3";
        let (sound, tag_file) = (
            "assets/minecraft/sounds/a.ogg",
            "data/minecraft/tags/a.json",
        );
        let texture = vec![7u8; 3 << 20];
        write(
            "v1",
            &format!("{root}/{RESOURCES_MANIFEST}"),
            b"{\"schema\": 7}",
        );
        for name in REQUIRED_RUNTIME_REPORTS {
            write("v1", &format!("{root}/{name}"), b"{}");
        }
        write("v1", &format!("{root}/worldgen/biomes.json"), b"{}");
        write("v1", &format!("{root}/{sound}"), &texture);
        write("v1", &format!("{root}/{tag_file}"), b"[1]");
        let big = "assets/minecraft/textures/a.png";
        write("v1", &format!("{root}/{big}"), &texture);
        write_data_file(&versions.join("v1").join(root)).unwrap();
        assert_eq!(reuse_prepared(versions, "v2"), Some("v1".into()));
        assert!(prepared_files::usable(&versions.join("v2").join(root)));
        let at = |tag: &str, name: &str| versions.join(tag).join(root).join(name);
        for name in [sound, tag_file, "worldgen/biomes.json", RESOURCES_MANIFEST] {
            assert_eq!(
                fs::read(at("v2", name)).unwrap(),
                fs::read(at("v1", name)).unwrap(),
                "{name}"
            );
        }

        // Each version is measured whole, the shared file once in the total. A filesystem that
        // clones gives the copy an identity of its own, so only NTFS is certain here.
        let tags = ["v1".to_string(), "v2".to_string()];
        let (each, total) = disk_use_of(versions, &tags);
        let size = texture.len() as u64;
        // The sound, the texture and the data file's copy of the texture.
        assert!(each.iter().all(|(_, bytes)| *bytes >= 3 * size), "{each:?}");
        if cfg!(windows) {
            assert!(total < 4 * size, "{total} for {each:?}");
        }

        // A version whose preparer writes into the files gets its own copies.
        assert!(reuse_prepared(versions, "old").is_some());
        assert!(!at("old", prepared_files::FILE_NAME).exists());
        fs::write(at("old", sound), b"written in place").unwrap();
        for tag in ["v1", "v2"] {
            assert_eq!(fs::read(at(tag, sound)).unwrap(), texture, "{tag}");
        }

        // What preparing again rewrites in place stays each version's own.
        fs::write(at("v2", "worldgen/biomes.json"), b"{\"new\": 1}").unwrap();
        assert_eq!(fs::read(at("v1", "worldgen/biomes.json")).unwrap(), b"{}");
        fs::remove_dir_all(versions.join("v1")).unwrap();
        assert_eq!(fs::read(at("v2", sound)).unwrap(), texture);
        assert_eq!(fs::read(at("v2", tag_file)).unwrap(), b"[1]");
        assert!(prepared_files::usable(&versions.join("v2").join(root)));
    }

    #[test]
    fn prepared_versions_get_the_run_time_reports_without_preparing_again() {
        let versions = fresh_versions("reports-test");
        let write = version_writer(&versions);
        let release = |tag: &str, server: &str| {
            write(tag, COMPLETE, "");
            let lock = serde_json::json!({"minecraft": {"version": "26.3", "client_sha1": "c", "server_sha1": server}});
            write(tag, "research-lock.json", &lock.to_string());
            write(
                tag,
                &format!(".local/horizon-client/26.3/{RESOURCES_MANIFEST}"),
                "{}",
            );
        };
        let resources = |tag: &str| resources_at(&versions.join(tag));
        let datagen = |tag: &str, name: &str| {
            write(
                tag,
                &format!(".local/datagen/out/reports/{name}"),
                &format!(r#"{{"from":"{tag}"}}"#),
            );
        };

        // Prepared before the reports shipped with the resources: its own scratch output.
        release("v2026.10.13", "s");
        datagen("v2026.10.13", "registries.json");
        datagen("v2026.10.13", "commands.json");
        // Resources copied from it: the reports come from the version that ran the generator.
        release("v2026.10.14", "s");
        // Another server jar: the reports of the others would be wrong, and it has none.
        release("v2026.10.15", "other");
        assert!(reuse_prepared_in(&versions).is_empty());
        for tag in ["v2026.10.13", "v2026.10.14"] {
            for name in RUNTIME_REPORTS {
                assert_eq!(
                    fs::read_to_string(resources(tag).join(name)).unwrap(),
                    r#"{"from":"v2026.10.13"}"#
                );
            }
        }
        assert!(!resources("v2026.10.15").join("registries.json").exists());
        assert!(!complete_reports(&versions, "v2026.10.15"));
        // Once there they stay as they are, even when the scratch output is gone.
        fs::remove_dir_all(versions.join("v2026.10.13/.local/datagen")).unwrap();
        assert!(complete_reports(&versions, "v2026.10.13"));
        let left = fs::read_dir(resources("v2026.10.14"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .filter(|n| n.contains("partial"))
            .count();
        assert_eq!(left, 0);
        let _ = fs::remove_dir_all(&versions);
    }

    #[test]
    fn a_damaged_report_is_never_copied_and_is_repaired_or_asks_for_prepare() {
        let versions = fresh_versions("damaged-report-test");
        let write = version_writer(&versions);
        let lock = serde_json::json!({"minecraft": {"version": "26.3", "client_sha1": "c", "server_sha1": "s"}});
        let release = |tag: &str| {
            write(tag, COMPLETE, "");
            write(tag, "research-lock.json", &lock.to_string());
            write(
                tag,
                "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaHeightmapOracle.java",
                "",
            );
        };
        let resources = |tag: &str| resources_at(&versions.join(tag));
        let prepared = |tag: &str, registries: &str| {
            release(tag);
            let file = |name: &str| format!(".local/horizon-client/26.3/{name}");
            write(tag, &file(RESOURCES_MANIFEST), "{}");
            write(tag, &file("registries.json"), registries);
            write(tag, &file("commands.json"), "{}\n");
        };
        let registries = |tag: &str| fs::read_to_string(resources(tag).join("registries.json"));
        let zeros = "\0\0\0\0";

        // The first donor in line is cut off: the next one serves, and it repairs the first.
        prepared("v1", "{\"good\": {}}\n");
        // Older preparers skip damaged files that are still present.
        let commands = resources("v1").join("commands.json");
        fs::write(&commands, zeros).unwrap();
        write("v1", ".local/datagen/out/reports/commands.json", zeros);
        assert!(!complete_reports(&versions, "v1"));
        assert!(!commands.exists());
        assert!(!versions
            .join("v1/.local/datagen/out/reports/commands.json")
            .exists());
        assert!(!prepared_at(&resources("v1")));
        fs::write(&commands, "{}").unwrap();
        assert!(prepared_at(&resources("v1")));

        // Cut off where its ends still look whole.
        prepared("v2", "{\"cut\": {}");
        release("v3");
        assert_eq!(reuse_prepared(&versions, "v3"), Some("v1".into()));
        fs::write(resources("v2").join("registries.json"), "{\"cut\": ").unwrap();
        // Not while a preparation holds its lock.
        let lock_file = resources("v2").join(prepare::LOCK);
        let preparing = fs::File::create(lock_file).unwrap();
        preparing.lock().unwrap();
        assert!(!complete_reports(&versions, "v2"));
        assert_eq!(registries("v2").unwrap(), "{\"cut\": ");
        drop(preparing);
        assert!(complete_reports(&versions, "v2"));
        assert_eq!(registries("v2").unwrap(), registries("v1").unwrap());

        // Damaged everywhere, the generator's own output too: removed, and Prepare is asked for.
        for tag in ["v1", "v2", "v3"] {
            fs::write(resources(tag).join("registries.json"), zeros).unwrap();
        }
        write("v1", ".local/datagen/out/reports/registries.json", zeros);
        write("v1", ".local/datagen/out/.cache/reports", "");
        release("v4");
        assert!(reuse_prepared_in(&versions).is_empty());
        for tag in ["v1", "v2", "v3"] {
            assert!(registries(tag).is_err());
            assert!(!prepared_at(&resources(tag)));
        }
        assert!(!versions
            .join("v1/.local/datagen/out/reports/registries.json")
            .exists());
        assert!(!versions.join("v1/.local/datagen/out/.cache").exists());

        // One prepared again serves the others at the next start.
        fs::write(resources("v2").join("registries.json"), "{}").unwrap();
        reuse_prepared_in(&versions);
        for tag in ["v1", "v3", "v4"] {
            assert!(prepared_at(&resources(tag)), "{tag}");
            assert_eq!(registries(tag).unwrap(), "{}");
        }
        let _ = fs::remove_dir_all(&versions);
    }

    #[test]
    fn prepared_versions_get_what_the_asset_store_adds_without_preparing_again() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-launcher-packs-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let (versions, store, empty) = (dir.join("versions"), dir.join("store"), dir.join("none"));
        let write = |path: PathBuf, data: &[u8]| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        // An official launcher folder whose asset store holds the two packs, a panorama (fake
        // 2x2 PNG headers), Unifont, a language and the sound list.
        let background = "minecraft/textures/gui/title/background";
        let png = |n: u8| {
            let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x02\0\0\0\x02".to_vec();
            data.push(n);
            data
        };
        let mut assets: Vec<(String, Vec<u8>)> = prepare::BUILT_IN_PACKS
            .iter()
            .map(|name| (name.to_string(), name.as_bytes().to_vec()))
            .collect();
        for face in ["0", "1", "2", "3", "4", "5", "overlay"] {
            assets.push((
                format!("{background}/panorama_{face}.png"),
                png(face.as_bytes()[0]),
            ));
        }
        for name in [
            "minecraft/font/include/unifont.json",
            "minecraft/font/unifont.zip",
            "pack.mcmeta",
            "minecraft/lang/fr_fr.json",
            "minecraft/sounds.json",
        ] {
            assets.push((name.into(), format!("{{\"{name}\": 1}}").into_bytes()));
        }
        let mut index = serde_json::Map::new();
        for (name, data) in &assets {
            let hash = sources::sha1_hex(data);
            write(
                store.join("assets/objects").join(&hash[..2]).join(&hash),
                data,
            );
            index.insert(
                name.clone(),
                serde_json::json!({"hash": hash, "size": data.len()}),
            );
        }
        let index = serde_json::json!({ "objects": index }).to_string();
        write(store.join("assets/indexes/7.json"), index.as_bytes());
        let manifest = serde_json::json!({
            "id": "9.9",
            "assetIndex": {"id": "7", "sha1": sources::sha1_hex(index.as_bytes())},
            "downloads": {"client": {"sha1": "c"}, "server": {"sha1": "s"}},
            "javaVersion": {"majorVersion": 25},
        })
        .to_string();
        write(store.join("versions/9.9/9.9.json"), manifest.as_bytes());
        fs::create_dir_all(&empty).unwrap();
        // The client jar's 1x1 placeholder.
        let placeholder = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01";
        let release = |tag: &str, prepared: bool| {
            let root = versions.join(tag);
            write(root.join(COMPLETE), b"");
            let lock = serde_json::json!({"minecraft": {"version": "9.9", "java_major": 25,
                "client_sha1": "c", "server_sha1": "s", "manifest_sha1": sources::sha1_hex(manifest.as_bytes())}});
            write(root.join("research-lock.json"), lock.to_string().as_bytes());
            if prepared {
                let resources = resources_at(&root);
                write(resources.join(RESOURCES_MANIFEST), b"{}");
                write(resources.join("assets/minecraft/lang/en_us.json"), b"{}");
                write(
                    resources.join("assets/minecraft/lang/deprecated.json"),
                    b"{}",
                );
                write(
                    resources
                        .join("assets")
                        .join(background)
                        .join("panorama_0.png"),
                    placeholder,
                );
            }
        };
        let lines = std::cell::RefCell::new(Vec::new());
        let log = |line: String| lines.borrow_mut().push(line);
        let asset = |tag: &str, name: &str| {
            fs::read(resources_at(&versions.join(tag)).join("assets").join(name)).ok()
        };

        // Resources prepared without any of them: a folder without an asset store is skipped.
        release("v0.2.1", true);
        let data_file = horizon_platform::prepared_files::FILE_NAME;
        write(
            resources_at(&versions.join("v0.2.1")).join(data_file),
            b"older",
        );
        complete_assets_in(
            &versions,
            "v0.2.1",
            || vec![empty.clone(), store.clone()],
            &log,
        );
        // Written before them, it would answer "missing" for what was just added.
        assert!(!resources_at(&versions.join("v0.2.1"))
            .join(data_file)
            .exists());
        assert_eq!(
            *lines.borrow(),
            [
                "Built-in pack assets ready: 2 files, 0.0 MB",
                "Panorama assets ready: 7 files, 0.0 MB",
                "Font assets ready: 2 files, 0.0 MB",
                "Language assets ready: 2 files, 0.0 MB",
                "Sound assets ready: 1 files, 0.0 MB",
            ]
        );
        for (name, data) in &assets {
            assert_eq!(asset("v0.2.1", name).as_ref(), Some(data), "{name}");
        }
        // Nothing else is prepared again.
        let resources = resources_at(&versions.join("v0.2.1"));
        assert_eq!(fs::read(resources.join(RESOURCES_MANIFEST)).unwrap(), b"{}");

        // No asset store anywhere: one line each, the version stays prepared, and no second try.
        lines.borrow_mut().clear();
        release("v0.2.2", true);
        write(
            resources_at(&versions.join("v0.2.2")).join(data_file),
            b"kept",
        );
        complete_assets_in(&versions, "v0.2.2", || vec![empty.clone()], &log);
        complete_assets_in(&versions, "v0.2.2", || vec![empty.clone()], &log);
        // Nothing was added: its data file is still good.
        assert!(resources_at(&versions.join("v0.2.2"))
            .join(data_file)
            .exists());
        let what = lines
            .borrow()
            .iter()
            .map(|line| line.split(" not added: ").next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            what,
            [
                "v0.2.2: Programmer Art and High Contrast",
                "v0.2.2: The title panorama",
                "v0.2.2: The Unifont glyphs",
                "v0.2.2: The languages",
                "v0.2.2: The sounds",
            ]
        );
        assert!(resources_at(&versions.join("v0.2.2"))
            .join(RESOURCES_MANIFEST)
            .exists());
        assert_eq!(
            asset("v0.2.2", &format!("{background}/panorama_0.png")).as_deref(),
            Some(&placeholder[..])
        );

        // Only fonts missing: should_refill_own_store is true, complete_assets_in fills only fonts.
        lines.borrow_mut().clear();
        release("v0.2.4", true);
        for (name, data) in &assets {
            let path = resources_at(&versions.join("v0.2.4"))
                .join("assets")
                .join(name);
            write(path, data);
        }
        let font_json = resources_at(&versions.join("v0.2.4"))
            .join("assets/minecraft/font/include/unifont.json");
        let font_zip =
            resources_at(&versions.join("v0.2.4")).join("assets/minecraft/font/unifont.zip");
        let _ = fs::remove_file(&font_json);
        let _ = fs::remove_file(&font_zip);
        let res_v4 = resources_at(&versions.join("v0.2.4"));
        assert_eq!(
            prepare::missing_extras(&res_v4),
            [("fonts", "the Unifont glyphs")]
        );
        assert!(should_refill_own_store(&store, &res_v4));
        complete_assets_in(
            &versions,
            "v0.2.4",
            || vec![empty.clone(), store.clone()],
            &log,
        );
        assert_eq!(*lines.borrow(), ["Font assets ready: 2 files, 0.0 MB"]);
        assert!(prepare::missing_extras(&res_v4).is_empty());
        assert!(!should_refill_own_store(&store, &res_v4));
        assert!(font_zip.is_file());

        // Not prepared, or complete: nothing to do, without even looking for a Minecraft folder.
        lines.borrow_mut().clear();
        release("v0.2.3", false);
        let unasked = || -> Vec<PathBuf> { unreachable!("no folder is needed") };
        complete_assets_in(&versions, "v0.2.3", unasked, &log);
        complete_assets_in(&versions, "v0.2.1", unasked, &log);
        assert!(lines.borrow().is_empty());
        assert!(!resources_at(&versions.join("v0.2.3")).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_the_app_bundle_around_the_binary() {
        let exe = Path::new("/Applications/Horizon.app/Contents/MacOS/horizon-launcher");
        assert_eq!(
            app_bundle(exe),
            Some(Path::new("/Applications/Horizon.app"))
        );
        assert_eq!(app_bundle(Path::new("/Users/me/horizon-launcher")), None);
        assert_eq!(
            app_bundle(Path::new("/x/Contents/MacOS/horizon-launcher")),
            None
        );
        let work = std::env::temp_dir().join(format!("horizon-find-app-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(work.join("dist/Horizon.app/Contents/MacOS")).unwrap();
        assert_eq!(find_app(&work), Some(work.join("dist/Horizon.app")));
        let _ = fs::remove_dir_all(&work);
    }

    /// The whole update of an app bundle, as the release ships it: signed, zipped with `ditto`,
    /// unpacked by the launcher, swapped in place of the installed one, still valid.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_bundle_updates_in_place() {
        use std::os::unix::fs::PermissionsExt;
        let work = std::env::temp_dir().join(format!("horizon-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        let make = |dir: &Path, version: &str| {
            let app = dir.join("Horizon.app");
            fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            fs::create_dir_all(app.join("Contents/Resources")).unwrap();
            let bin = app.join("Contents/MacOS/horizon-launcher");
            // This test binary, not a system one: an ad-hoc re-signed arm64e system binary is killed on
            // GitHub's macOS 15 runners.
            fs::copy(std::env::current_exe().unwrap(), &bin).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(app.join("Contents/Resources/version"), version).unwrap();
            fs::write(
                app.join("Contents/Info.plist"),
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>CFBundleExecutable</key><string>horizon-launcher</string>\
                 <key>CFBundleIdentifier</key><string>dev.horizon.test</string>\
                 <key>CFBundlePackageType</key><string>APPL</string></dict></plist>\n",
            )
            .unwrap();
            let signed = Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&app)
                .status()
                .unwrap();
            assert!(signed.success());
            app
        };
        let installed = make(&work.join("Applications"), "1.0.0");
        let release = make(&work.join("release"), "2.0.0");
        let zip = work.join("release.zip");
        let zipped = Command::new("ditto")
            .args(["-c", "-k", "--norsrc", "--noextattr", "--keepParent"])
            .arg(&release)
            .arg(&zip)
            .status()
            .unwrap();
        assert!(zipped.success());
        unpack(&zip, "release.zip", &work.join("unpacked")).unwrap();
        let new = find_app(&work.join("unpacked")).unwrap();
        replace_bundle(&new, &installed).unwrap();
        let version = fs::read_to_string(installed.join("Contents/Resources/version")).unwrap();
        assert_eq!(version, "2.0.0");
        let bin = installed.join("Contents/MacOS/horizon-launcher");
        assert!(
            // Lists no test and runs none.
            Command::new(&bin)
                // reexec_include_ignored: skip, `--list` names no real test and runs none
                .args(["--list", "--exact", "no test has this name"])
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap()
                .success(),
            "still executable"
        );
        let valid = Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(&installed)
            .status()
            .unwrap();
        assert!(valid.success(), "the updated bundle's signature holds");
        let left: Vec<_> = fs::read_dir(work.join("Applications"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(
            left,
            ["Horizon.app"],
            "nothing staged or moved aside is left"
        );

        // A bundle changed after it was signed is refused, and the installed one stays.
        let tampered = make(&work.join("tampered"), "3.0.0");
        fs::write(tampered.join("Contents/Resources/version"), "3.0.1").unwrap();
        assert!(replace_bundle(&tampered, &installed).is_err());
        let version = fs::read_to_string(installed.join("Contents/Resources/version")).unwrap();
        assert_eq!(version, "2.0.0");
        let left = fs::read_dir(work.join("Applications")).unwrap().count();
        assert_eq!(left, 1, "nothing staged is left");
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn launcher_versions_read_from_the_binary() {
        assert_eq!(
            parse_version_output("horizon-launcher 0.1.5\n"),
            Some("0.1.5")
        );
        assert_eq!(parse_version_output("something else"), None);
        assert_eq!(parse_version_output(""), None);
        // This test binary is not a launcher: no version, so an update goes ahead.
        assert_eq!(
            installed_launcher_version(&std::env::current_exe().unwrap()),
            None
        );
        assert_eq!(
            installed_launcher_version(Path::new("/nonexistent/horizon-launcher")),
            None
        );
    }

    /// The launcher's file was replaced while it ran (an update from the command line, or an
    /// earlier one): the next replacement still lands at the path it started from.
    #[cfg(unix)]
    #[test]
    fn a_replaced_binary_is_replaced_again_at_its_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("horizon-launcher-replace-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("horizon-launcher");
        fs::write(&exe, "old").unwrap();
        // Another update swaps the file under the running launcher.
        fs::write(dir.join("other"), "other update").unwrap();
        // Set, not left to the umask: under 0002 the write makes it 0664 (#19730).
        fs::set_permissions(dir.join("other"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::rename(dir.join("other"), &exe).unwrap();
        fs::write(dir.join("new"), "new").unwrap();
        replace_binary(&dir.join("new"), &exe, &|_| Ok(())).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
        // The file there keeps its mode, made executable (the swapped-in one was 0644).
        assert_eq!(
            fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // Gone altogether: it is put back, executable.
        fs::remove_file(&exe).unwrap();
        replace_binary(&dir.join("new"), &exe, &|_| Ok(())).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(
            fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );
        // No temporary file is left beside it.
        let mut names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["horizon-launcher", "new"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A link already where the new launcher's copy goes is refused, not followed: the file it
    /// points to stays as it is, and so does the link.
    #[cfg(unix)]
    #[test]
    fn a_link_where_the_copy_goes_is_not_followed() {
        let dir =
            std::env::temp_dir().join(format!("horizon-launcher-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("elsewhere"), "kept").unwrap();
        let link = dir.join(format!(".{}", copy_name("horizon-launcher")));
        std::os::unix::fs::symlink(dir.join("elsewhere"), &link).unwrap();
        fs::write(dir.join("new"), "new").unwrap();
        let refused = copy_to_new(&dir.join("new"), &link).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(dir.join("elsewhere")).unwrap(), "kept");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A version run that ends just before its limit still answers, though a process it left
    /// behind holds its output a moment longer; one holding it for long doesn't hold the call.
    #[cfg(unix)]
    #[test]
    fn a_version_run_that_ends_in_time_is_heard_out() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};
        let dir =
            std::env::temp_dir().join(format!("horizon-launcher-grace-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("horizon-launcher");
        let holds = dir.join("holds");
        let body = "#!/bin/sh\necho 'horizon-launcher 0.2.109-mirror.4'\nsleep $(cat \"${0%/*}/holds\") &\nexit 0\n";
        // A parallel fork can inherit our writable descriptor until exec and
        // leave the new script busy. Open it only in the writer child.
        assert!(std::process::Command::new("sh")
            .args(["-c", r#"printf %s "$1" > "$2""#, "write-probe", body])
            .arg(&script)
            .status()
            .unwrap()
            .success());
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        // Started once without a limit: macOS checks a new script before its first start, which
        // takes half a second, or many when other new programs start too.
        fs::write(&holds, "0").unwrap();
        assert!(std::process::Command::new(&script)
            .output()
            .unwrap()
            .status
            .success());
        let run = |time: &str| {
            fs::write(&holds, time).unwrap();
            let started = Instant::now();
            let version = launcher_version_within(
                &script,
                Duration::from_millis(500),
                Duration::from_secs(3),
            );
            (version, started.elapsed())
        };
        // Ends at once; its output closes 1 s later, after the 0.5 s limit but well within the
        // 3 s grace.
        let (version, _) = run("1");
        assert_eq!(version.as_deref(), Some("0.2.109-mirror.4"));
        // Its output stays open for 10 s: given up after the grace.
        let (version, took) = run("10");
        assert_eq!(version, None);
        assert!(took < Duration::from_secs(6), "{took:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A copy an earlier update left under its process's name (one that was killed, whose id this
    /// process now has) doesn't stop the next replacement, and is left as it is.
    #[test]
    fn a_left_over_copy_does_not_stop_the_next_update() {
        let dir =
            std::env::temp_dir().join(format!("horizon-launcher-leftover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("horizon-launcher");
        fs::write(&exe, "old").unwrap();
        let name = format!("horizon-launcher.update-{}", std::process::id());
        let left = dir.join(if cfg!(unix) { format!(".{name}") } else { name });
        fs::write(&left, "left over").unwrap();
        fs::write(dir.join("new"), "new").unwrap();
        replace_binary(&dir.join("new"), &exe, &|_| Ok(())).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(fs::read_to_string(&left).unwrap(), "left over");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pruning_keeps_the_newest_and_the_protected() {
        let tags = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let installed = tags(&[
            "v0.2.91", "v0.2.90", "v0.2.88", "v0.2.85", "v0.2.80", "nightly",
        ]);
        assert_eq!(
            stale_versions(&installed, 2, &tags(&["v0.2.85"]), |_| false),
            tags(&["v0.2.88", "v0.2.80"])
        );
        // A protected version among the newest still leaves the newest `keep` in place.
        assert_eq!(
            stale_versions(&installed, 2, &tags(&["v0.2.91"]), |_| false),
            tags(&["v0.2.88", "v0.2.85", "v0.2.80"])
        );
        assert!(stale_versions(&installed, 9, &[], |_| false).is_empty());
    }

    fn in_cli_settings_home(test: &str) -> bool {
        if std::env::var_os("HORIZON_TEST_CLI_SETTINGS").is_some() {
            return true;
        }
        let root = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", test])
            .env("HORIZON_TEST_CLI_SETTINGS", "1")
            .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
            .env("HORIZON_HOME", root.path().join("game"))
            .env(
                "HORIZON_LAUNCHER_LOCATION_FILE",
                root.path().join("location.json"),
            )
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    fn cli_release(tag: &str) -> Release {
        Release {
            tag: tag.into(),
            name: tag.into(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("fixture".into(), 1)),
            withdrawn: false,
            prerelease: false,
            nightly: crate::nightly::date_of(tag).map(|_| "nightly".into()),
            minecraft: None,
        }
    }

    #[test]
    fn reinstalling_a_held_build_leaves_the_selected_instance_alone() {
        use crate::instances;
        if !in_cli_settings_home(
            "backend::tests::reinstalling_a_held_build_leaves_the_selected_instance_alone",
        ) {
            return;
        }
        let old = "nightly-2026-11-21-aaaaaaa";
        let latest = "nightly-2026-11-22-bbbbbbb";
        let publish = |tag: &str| {
            fs::create_dir_all(version_dir(tag)).unwrap();
            fs::write(version_dir(tag).join(COMPLETE), "").unwrap();
        };
        publish(latest);
        let held = instances::create("Modded", None).unwrap();
        instances::edit_id(&held.id, |m| m.held.on = Some(old.into())).unwrap();
        let other = instances::create("Other", None).unwrap();
        instances::pin_installed_version(&other.id, Some(latest)).unwrap();
        instances::select(&other.id).unwrap();
        let install = |release: Release, fetch: fn(&Release) -> Result<(), String>| {
            install_tag_with(old, InstallMode::DownloadOnly, || Ok(vec![release]), fetch)
        };
        let mut withdrawn = cli_release(old);
        withdrawn.withdrawn = true;
        withdrawn.asset = None;
        assert!(install(withdrawn, |_| panic!("withdrawn")).is_err());
        assert!(install(cli_release(old), |_| Err("offline".into())).is_err());
        let target = || instances::find_id(&held.id).unwrap();
        assert_eq!(target().missing_pin(&installed()), Some(old));
        assert_eq!(instances::selected().version.as_deref(), Some(latest));
        install_tag_with(
            old,
            InstallMode::DownloadOnly,
            || Ok(vec![cli_release(old)]),
            |_| {
                publish(old);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(target().resolve_version(None).unwrap(), old);
        assert!(target().follows_horizon());
        assert_eq!(instances::selected().id, other.id);
        assert_eq!(instances::selected().version.as_deref(), Some(latest));
    }

    fn update_with_settings(tag: &str, during: &[u8]) -> Result<String, String> {
        let path = data_dir().join("settings.json");
        let release = cli_release(tag);
        install_tag_with(
            tag,
            InstallMode::Update,
            || Ok(vec![release]),
            |_| {
                let dir = version_dir(tag);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join(COMPLETE), "").unwrap();
                fs::write(&path, during).unwrap();
                Ok(())
            },
        )
    }

    #[test]
    fn cli_switches_preserve_unrelated_preferences() {
        if !in_cli_settings_home("backend::tests::cli_switches_preserve_unrelated_preferences") {
            return;
        }
        let path = data_dir().join("settings.json");
        fs::create_dir_all(data_dir()).unwrap();
        let mut expected = serde_json::json!({
            "selected": "v0.2.96", "following": null, "game_args": "--keep",
            "future_preference": {"enabled": true}, "cli_path": true
        });
        fs::write(&path, expected.to_string()).unwrap();
        let read =
            || serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap();

        Settings::set_cli_path(false).unwrap();
        expected["cli_path"] = false.into();
        assert_eq!(read(), expected);

        Settings::set_desktop_entry(true).unwrap();
        expected["desktop_entry"] = true.into();
        assert_eq!(read(), expected);
    }

    #[test]
    fn cli_update_keeps_the_settings_saved_during_download() {
        if !in_cli_settings_home(
            "backend::tests::cli_update_keeps_the_settings_saved_during_download",
        ) {
            return;
        }
        let path = data_dir().join("settings.json");
        let result = update_with_settings("v0.2.96", b"{");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{");
        assert!(result.unwrap_err().contains("settings.json"));

        let mut latest = serde_json::json!({
            "selected": "v0.2.96", "prune_old_versions": false,
            "game_args": "--changed", "future_preference": {"enabled": true}
        });
        update_with_settings("v0.2.97", latest.to_string().as_bytes()).unwrap();
        latest["selected"] = "v0.2.97".into();
        latest["following"] = "v0.2.97".into();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved, latest);

        let pick = r#"{"selected":"v0.2.96","following":null,"prune_old_versions":false}"#;
        update_with_settings("v0.2.98", pick.as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), pick);
    }

    #[test]
    fn cli_rollback_rejects_malformed_settings_before_pruning() {
        if !in_cli_settings_home(
            "backend::tests::cli_rollback_rejects_malformed_settings_before_pruning",
        ) {
            return;
        }
        let older = "nightly-2026-11-18-dd67b76";
        let rollback = "nightly-2026-11-19-f00125f";
        let newest = "nightly-2026-11-20-0a875da";
        // The automatic Nightly is eligible for Nightly cleanup, the third release for pruning.
        let previous = [older, newest, "v0.2.96", "v0.2.97", "v0.2.98"];
        for tag in previous {
            let dir = version_dir(tag);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(CLIENT), b"pre-holder game").unwrap();
            fs::write(dir.join(COMPLETE), "").unwrap();
        }
        mark_auto_installed(older).unwrap();
        let path = data_dir().join("settings.json");
        let broken = br#"{"prune_old_versions":false,"#;
        let result = update_with_settings(rollback, broken);
        assert_eq!(fs::read(&path).unwrap(), broken);
        for tag in previous {
            assert!(is_installed(tag), "{tag} was removed after a failed read");
            assert_eq!(
                fs::read(version_dir(tag).join(CLIENT)).unwrap(),
                b"pre-holder game"
            );
        }
        assert!(result.unwrap_err().contains("settings.json"));

        // The valid rollback still leaves a follower on the newer Nightly.
        let pick = format!(
            r#"{{"selected":"{newest}","following":"{newest}","prune_old_versions":false}}"#
        );
        update_with_settings(rollback, pick.as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), pick);
    }

    #[test]
    fn manual_install_changes_only_the_instance_selected_when_it_started() {
        use crate::instances;
        if std::env::var_os("HORIZON_TEST_MANUAL_INSTALL").is_none() {
            let root = tempfile::tempdir().unwrap();
            assert!(Command::new(std::env::current_exe().unwrap())
                .args(["--include-ignored", "--exact", "backend::tests::manual_install_changes_only_the_instance_selected_when_it_started"])
                .env("HORIZON_TEST_MANUAL_INSTALL", "1")
                .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
                .env("HORIZON_HOME", root.path().join("game"))
                .env("HORIZON_LAUNCHER_LOCATION_FILE", root.path().join("location.json"))
                .status().unwrap().success());
            return;
        }
        let (old, newer, newest) = ("v0.2.90", "v0.2.97", "v0.3.0");
        let marker = |tag: &str| -> std::io::Result<()> {
            let dir = version_dir(tag);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join(CLIENT), b"pre-holder game")?;
            fs::write(dir.join(COMPLETE), "")
        };
        marker(newer).unwrap();
        marker(newest).unwrap();
        let first = instances::create("First", None).unwrap();
        let second = instances::create("Second", None).unwrap();
        instances::pin_installed_version(&second.id, Some(newest)).unwrap();
        let install = |tag: &str, while_downloading: &dyn Fn()| {
            instances::select(&first.id).unwrap();
            let release = Release {
                tag: tag.into(),
                name: tag.into(),
                body: String::new(),
                date: String::new(),
                time: String::new(),
                asset: Some(("fixture".into(), 1)),
                withdrawn: false,
                prerelease: false,
                nightly: None,
                minecraft: None,
            };
            install_tag_with(
                tag,
                InstallMode::Select,
                || Ok(vec![release]),
                |release| {
                    instances::select(&second.id)?;
                    while_downloading();
                    marker(&release.tag).map_err(|e| e.to_string())
                },
            )
            .unwrap()
        };
        assert_eq!(install(old, &|| {}), old);
        assert_eq!(
            instances::find(&first.id).unwrap().version.as_deref(),
            Some(old)
        );
        assert_eq!(instances::selected().version.as_deref(), Some(newest));
        assert_eq!(install(newest, &|| {}), newest);
        assert_eq!(instances::find(&first.id).unwrap().version, None);
        assert_eq!(instances::selected().version.as_deref(), Some(newest));

        // The old build was eligible for pruning once the original instance stopped playing it.
        assert!(!is_installed(old));
        let delete_first = || fs::remove_dir_all(&first.home).unwrap();
        let replace_first = || {
            delete_first();
            let replacement = instances::create("First", None).unwrap();
            assert_eq!(replacement.id, first.id);
            instances::manual_install_target(replacement.id).unwrap();
        };
        assert_eq!(install(old, &replace_first), old);
        assert_eq!(instances::find(&first.id).unwrap().version, None);
        assert_eq!(instances::selected().version.as_deref(), Some(newest));
        assert!(is_installed(old));

        assert_eq!(install(old, &delete_first), old);
        assert!(instances::find(&first.id).is_err());
        assert_eq!(instances::selected().version.as_deref(), Some(newest));
        assert!(is_installed(old));
    }

    #[test]
    fn pruning_rechecks_candidates_after_an_instance_pins_one() {
        let Some(root) = std::env::var_os("PRUNE_INSTANCE_TEST_ROOT") else {
            let root = tempfile::tempdir().unwrap();
            assert!(Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "backend::tests::pruning_rechecks_candidates_after_an_instance_pins_one"
                ])
                .env("PRUNE_INSTANCE_TEST_ROOT", root.path())
                .env("HORIZON_LAUNCHER_HOME", root.path())
                .env("HORIZON_HOME", root.path().join("game"))
                .env(
                    "HORIZON_LAUNCHER_LOCATION_FILE",
                    root.path().join("location.json")
                )
                .status()
                .unwrap()
                .success());
            return;
        };
        let latest = "nightly-2026-11-22-aaaaaaa";
        let newly_pinned = "nightly-2026-11-21-bbbbbbb";
        let unused = "nightly-2026-11-20-ccccccc";
        for tag in [latest, newly_pinned, unused] {
            let dir = version_dir(tag);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(COMPLETE), b"").unwrap();
            fs::write(dir.join(CLIENT), b"pre-holder game").unwrap();
            mark_auto_installed(tag).unwrap();
        }
        let installed = installed();
        let protected =
            crate::instances::protected_versions(&installed, &Settings::default()).unwrap();
        let candidates = stale_versions(&installed, 1, &protected, auto_installed);
        assert_eq!(candidates, [newly_pinned, unused]);

        crate::instances::use_version_for(crate::instances::DEFAULT, newly_pinned).unwrap();
        assert_eq!(prune_versions(candidates), [unused]);
        assert!(version_dir(newly_pinned).join(COMPLETE).is_file());
        assert!(!PathBuf::from(root).join("versions").join(unused).exists());
    }

    #[test]
    fn pruning_removes_unused_nightlies_when_the_instance_follows_updates() {
        let installed = [
            "nightly-2026-11-05-f319701",
            "nightly-2026-11-04-6475f62",
            "nightly-2026-11-03-f42ef42",
            "nightly-2026-10-31-d91cab6",
        ]
        .map(String::from);
        // The default instance follows the selected version, so it adds no pin.
        let protected = [installed[0].clone()];
        assert_eq!(
            stale_versions(&installed, 2, &protected, |_| true),
            ["nightly-2026-11-03-f42ef42", "nightly-2026-10-31-d91cab6"]
        );
    }

    #[test]
    fn pruning_keeps_selected_and_instance_pinned_nightlies() {
        let installed = [
            "nightly-2026-11-05-f319701",
            "nightly-2026-11-04-6475f62",
            "nightly-2026-11-03-f42ef42",
            "nightly-2026-11-01-c9d474d",
            "nightly-2026-10-31-d91cab6",
        ]
        .map(String::from);
        // A manual selection and a different instance's pin both survive the keep limit.
        let protected = [installed[2].clone(), installed[4].clone()];
        assert_eq!(
            stale_versions(&installed, 1, &protected, |_| true),
            ["nightly-2026-11-04-6475f62", "nightly-2026-11-01-c9d474d"]
        );
        assert!(stale_versions(&installed, 5, &protected, |_| true).is_empty());
    }

    #[test]
    fn pruning_keeps_releases_separate_from_nightlies_and_local_builds() {
        let installed = [
            "native-local-build",
            "imported-2026-11-05-abcdef0",
            "nightly-2026-11-05-f319701",
            "nightly-2026-11-04-6475f62",
            "v0.2.91",
            "v0.2.90",
        ]
        .map(String::from);
        assert!(stale_versions(&installed, 2, &[], |_| true).is_empty());
        assert_eq!(
            stale_versions(&installed, 1, &[], |_| true),
            ["nightly-2026-11-04-6475f62", "v0.2.90"]
        );
    }

    #[test]
    fn pruning_preserves_manual_and_legacy_nightlies() {
        let root =
            std::env::temp_dir().join(format!("horizon-prune-origin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let installed = [
            "nightly-2026-11-05-aaaaaaa", // automatically updated, selected
            "nightly-2026-11-04-bbbbbbb", // installed manually
            "nightly-2026-11-03-ccccccc", // automatically updated
            "nightly-2026-11-02-ddddddd", // from an older launcher; origin unknown
            "nightly-2026-11-01-eeeeeee", // automatically updated
        ]
        .map(String::from);
        for tag in [&installed[0], &installed[2], &installed[4]] {
            let dir = root.join(tag);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(AUTO_INSTALLED), "").unwrap();
        }
        let auto = |tag: &str| root.join(tag).join(AUTO_INSTALLED).is_file();
        assert_eq!(
            stale_versions(&installed, 2, &[installed[0].clone()], auto),
            [installed[4].clone()]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn crash_reports_are_found_and_summarised() {
        let dir =
            std::env::temp_dir().join(format!("horizon-launcher-crash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let start = std::time::SystemTime::now() - std::time::Duration::from_secs(2);
        assert!(crash_report_in_since(&dir, start).is_none());
        fs::create_dir_all(&dir).unwrap();
        let report = "---- Horizon Crash Report ----\n// Details below.\n\nTime: 2026-10-14 09:05:07\nDescription: Unexpected error\n\npanicked at src/game.rs:10:5:\nboom\n\t0: horizon_client::game::frame\n";
        fs::write(dir.join("crash-2026-10-14_09.05.07-client.txt"), report).unwrap();
        fs::write(dir.join("notes.txt"), "x").unwrap();
        assert_eq!(
            crash_report_in_since(&dir, start).unwrap(),
            dir.join("crash-2026-10-14_09.05.07-client.txt")
        );
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        assert!(crash_report_in_since(&dir, later).is_none());
        assert_eq!(
            crash_summary(report).as_deref(),
            Some("panicked at src/game.rs:10:5: boom")
        );
        assert_eq!(crash_summary("no report"), None);
        let stale = "Description: Horizon crashed\n\nresources do not match Horizon's pinned data version\nPrepare resources with the launcher, or: horizon-prepare --prepare\n\n\tat main\n";
        assert!(crash_needs_prepare(&crash_summary(stale).unwrap()));
        assert!(crash_needs_prepare("Run horizon-prepare again"));
        assert!(crash_needs_prepare(
            "assets/minecraft/textures/colormap/grass.png: entity not found"
        ));
        assert!(!crash_needs_prepare("panicked at src/game.rs:10:5: boom"));
        let log = dir.join("latest.log");
        fs::write(&log, "a\nb\nc\n").unwrap();
        assert_eq!(tail_of(&log, 2).unwrap(), "b\nc\n");
        assert_eq!(tail_of(&log, 100).unwrap(), "a\nb\nc\n");
        assert!(tail_of(&dir.join("missing.log"), 5).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_notes() {
        let text = markdown_to_text(
            "# Title\n\nSome *words* and [a link](https://x.y).\n\n- one\n- two\n",
        );
        assert_eq!(
            text,
            "Title\n\nSome words and a link (https://x.y).\n\n- one\n- two\n"
        );
    }

    #[test]
    fn the_game_does_not_inherit_the_launchers_renderer_workarounds() {
        let mut cmd = Command::new("true");
        cmd.env("GALLIUM_DRIVER", "llvmpipe")
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
            .env("WEBKIT_DISABLE_COMPOSITING_MODE", "1")
            .env("PIPEWIRE_PROPS", "kept");
        strip_launcher_render_env(&mut cmd);
        let envs = cmd.get_envs().collect::<std::collections::HashMap<_, _>>();
        for key in LAUNCHER_RENDER_ENV {
            assert_eq!(envs.get(OsStr::new(key)), Some(&None), "{key} is removed");
        }
        // Only the launcher's own workarounds go: the rest of the environment still reaches the game.
        assert_eq!(
            envs.get(OsStr::new("PIPEWIRE_PROPS")),
            Some(&Some(OsStr::new("kept")))
        );
    }

    /// A player deleted a version's folder while the window was open: Prepare and Play refuse
    /// with one sentence, never the folder's OS error, and the window's list and selection are
    /// read again from the disk.
    #[test]
    fn a_version_deleted_while_the_window_is_open_is_refused_and_the_list_refreshed() {
        let scratch = tempfile::tempdir().unwrap();
        let versions = scratch.path().join("versions");
        for tag in ["scratch-a", "scratch-b"] {
            fs::create_dir_all(versions.join(tag)).unwrap();
            fs::write(versions.join(tag).join(COMPLETE), b"").unwrap();
        }
        let mut settings = Settings {
            selected: Some("scratch-a".into()),
            ..Settings::default()
        };
        assert_eq!(gone_from(&versions, &["scratch-a"]), None);

        fs::remove_dir_all(versions.join("scratch-a")).unwrap();
        let (gone, installed) = gone_from(&versions, &["scratch-a", "scratch-b"]).unwrap();
        assert_eq!(gone, "scratch-a");
        assert_eq!(installed, ["scratch-b"]);
        settings.keep_installed_selection(&installed);
        assert_eq!(settings.selected.as_deref(), Some("scratch-b"));

        // Back before Reinstall was pressed (another process replacing it): the list again.
        assert_eq!(installed_again_in(&versions, "scratch-a"), None);
        fs::create_dir_all(versions.join("scratch-a")).unwrap();
        fs::write(versions.join("scratch-a").join(COMPLETE), b"").unwrap();
        let mut again = installed_again_in(&versions, "scratch-a").unwrap();
        again.sort();
        assert_eq!(again, ["scratch-a", "scratch-b"]);

        // The whole `versions` folder gone: nothing left to select.
        fs::remove_dir_all(&versions).unwrap();
        let (gone, installed) = gone_from(&versions, &["scratch-b"]).unwrap();
        assert_eq!((gone.as_str(), installed.len()), ("scratch-b", 0));

        // Prepare itself, for a version not on the disk (the command line, or a delete while
        // the window's check was already past): the sentence, not `canonicalize`'s error.
        let error = preparer(
            "deleted-scratch-version",
            scratch.path(),
            MinecraftFrom::Install,
            &|_| {},
            &prepare_job::Stop::Window(&std::sync::atomic::AtomicBool::new(false)),
        )
        .err()
        .unwrap();
        assert_eq!(
            error,
            "deleted-scratch-version is no longer on this computer."
        );
    }

    /// The only folders with the game lack one of its libraries and the download from Mojang
    /// failed: one sentence naming the library, and the window offers the download again.
    #[test]
    fn incomplete_minecraft_files_name_the_library_and_offer_the_download() {
        let _guard = MOJANG_OFFERED_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let download = "\n  • Downloading 26.3 from Mojang needs your Microsoft account";
        let chosen = Path::new("chosen");
        let checked = vec![(chosen.to_path_buf(), "no Minecraft 26.3 client jar".into())];
        let error = incomplete_or_not_found(
            "26.3",
            &checked,
            chosen,
            Some("azure-json-1.4.0.jar".into()),
            download,
        );
        assert_eq!(
            error,
            "Your Minecraft 26.3 files are incomplete (azure-json-1.4.0.jar is missing). \
             Downloading 26.3 from Mojang needs your Microsoft account"
        );
        assert!(prepare_offers_mojang());
        // Nothing found at all: every folder looked in, as before.
        let error = incomplete_or_not_found("26.3", &checked, chosen, None, download);
        assert!(
            error.starts_with("Minecraft 26.3 was not found."),
            "{error}"
        );
        assert!(error.ends_with(download), "{error}");
    }

    #[test]
    fn a_full_log_still_gives_the_lines_after_a_command() {
        let mut log = KeptLog::default();
        log.push("Starting".into());
        let before = log.seen();
        log.push("Done".into());
        assert_eq!(log.since(before), ["Done"]);
        for line in 0..LOG_KEEP * 2 {
            log.push(line.to_string());
        }
        assert_eq!(log.tail(usize::MAX).len(), LOG_KEEP);
        let before = log.seen();
        assert!(log.since(before).is_empty());
        log.push("There are 0 of a max of 20 players online:".into());
        assert_eq!(
            log.since(before),
            ["There are 0 of a max of 20 players online:"]
        );
        assert_eq!(log.since(0).len(), LOG_KEEP);
    }

    #[test]
    fn a_poisoned_log_and_exit_slots_recover() {
        let child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let logged = Logged {
            running: Running {
                child: Arc::new(Mutex::new(child)),
                stdin: None,
                told: Arc::default(),
            },
            log: Arc::new(Mutex::new(KeptLog {
                lines: ["one".to_owned()].into(),
                seen: 1,
            })),
            exit: Arc::new(Mutex::new(Some(Ok(())))),
        };
        poison_lock(&logged.log);
        assert_eq!(logged.tail(10), ["one".to_owned()]);
        poison_lock(&logged.exit);
        assert_eq!(logged.finished(), Some(Ok(())));
        poison_lock(&logged.running.child);
        assert!(logged
            .running
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
            .is_ok());
        // Reaped above, so killing it signals nothing.
        logged.running.kill();
    }

    #[test]
    fn eula_agreed_follows_java_properties_semantics() {
        let dir = std::env::temp_dir().join(format!("horizon-eula-parse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let check = |text: &[u8]| {
            fs::write(dir.join("eula.txt"), text).unwrap();
            eula_agreed(&dir)
        };
        assert!(check(b"eula=true\n"));
        assert!(check(b"eula = true\n"));
        assert!(check(b"eula:true\n"));
        assert!(check(b"eula TRUE\n"));
        assert!(check(b"# comment\neula=true\n"));
        // A comment ending in a backslash does not continue: the next line still counts.
        assert!(check(b"# comment\\\neula=true\n"), "comment continuation");
        assert!(
            check(b"! comment\\\neula=true\n"),
            "bang comment continuation"
        );
        assert!(
            !check(b"eula=true\neula=false\n"),
            "the last occurrence wins"
        );
        assert!(!check(b"eula=false\n"));
        assert!(!check(b"#eula=true\n"));
        assert!(!check(b"eula=yes\n"));
        assert!(!check(b"other=true\n"));
        // A continued line joins: the eula on the next physical line is part of `other`.
        assert!(!check(b"other=x\\\neula:true\n"));
        assert!(
            check(b"eula=tr\\\n u\\\n e\n"),
            "multi-segment continuation"
        );
        // CRLF line endings: a continuation before CRLF still joins, and plain CRLF
        // entries parse like LF ones.
        assert!(
            !check(b"other=x\\\r\neula:true\r\n"),
            "CRLF continuation joins"
        );
        assert!(check(b"eula=true\r\n"), "CRLF entry");
        assert!(check(b"# comment\\\r\neula=true\r\n"), "CRLF comment");
        // A bare key overrides with an empty value.
        assert!(!check(b"eula:true\neula\n"));
        assert!(check(b"eula\neula=true\n"));
        // Escaped keys decode before comparing.
        assert!(!check(b"eula:true\neul\\u0061=false\n"));
        // Trailing space is part of the value.
        assert!(!check(b"eula:true \n"));
        assert!(check(b"eula:true\n"));
        // Latin-1 bytes the UTF-8 reader refused are fine here.
        assert!(check(b"eula=true\n# caf\xe9\n"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn agreeing_to_the_eula_never_writes_into_an_instance() {
        let root =
            std::env::temp_dir().join(format!("horizon-eula-instance-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (game, data) = (root.join("horizon"), root.join("launcher"));
        let alpha = game.join("instances/alpha");
        fs::create_dir_all(&alpha).unwrap();
        fs::write(alpha.join("options.txt"), "fov:90\n").unwrap();
        let refused = agree_eula_in(&alpha, &game, &data).unwrap_err();
        assert!(refused.contains("alpha"), "{refused}");
        assert!(!alpha.join("eula.txt").exists());
        assert_eq!(
            fs::read_to_string(alpha.join("options.txt")).unwrap(),
            "fov:90\n"
        );
        // The default instance's folder itself is refused the same way.
        let refused = agree_eula_in(&game, &game, &data).unwrap_err();
        assert!(refused.contains("Horizon"), "{refused}");
        assert!(!game.join("eula.txt").exists());
        #[cfg(unix)]
        {
            // `missing/../alias`: making `missing` would traverse `..` onto the link and
            // write into alpha. Refused before anything is created.
            let safe = root.join("safe");
            fs::create_dir_all(&safe).unwrap();
            std::os::unix::fs::symlink(&alpha, safe.join("alias")).unwrap();
            let via = safe.join("missing/../alias");
            let refused = agree_eula_in(&via, &game, &data).unwrap_err();
            assert!(refused.contains("alpha"), "{refused}");
            assert!(!safe.join("missing").exists());
            assert!(!alpha.join("eula.txt").exists());
        }
        // An ordinary server folder outside the instances still agrees and writes.
        let server = root.join("servers/mine");
        agree_eula_in(&server, &game, &data).unwrap();
        assert!(eula_agreed(&server));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_server_command_refuses_the_game_home_and_builds_elsewhere() {
        let refused = server_command("nightly", &game_home()).unwrap_err();
        assert!(refused.contains("Horizon"), "{refused}");
        let folder =
            std::env::temp_dir().join(format!("horizon-server-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        assert!(server_command("nightly", &folder).is_ok());
        let _ = fs::remove_dir_all(&folder);
    }
}

mod messages;
pub use messages::{Msg, PlayFound};
