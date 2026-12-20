//! `cargo horizon-mod`: make Horizon content mods (`docs/modpacks.md`): blocks,
//! items, data and assets, no code. Code mods are native (docs/modding/src/how-to/native-mods.md).
//!
//! - `new <path> [--name "Name"]`: a content mod from the template; with
//!   `--template native|wasm [--horizon <build>]`, a code mod pinned to the current Nightly's
//!   SDK unless `--horizon` names another build (`nightly-<date>` or a sha), with that SDK fetched
//!   into `.horizon/sdk/` (`sdk_fetch.rs`).
//! - `update [--horizon <build>]`: repin this native mod and diff/refresh declared internals.
//! - `internals sync [--repo <path>]`: sync declarations for native or wasm mods.
//! - `internals add <path>… [--kind <kind>]`: declare internals from the prebuilt catalog.
//! - `build`: the `.hmod` in `target/horizon-mod/`, with the mod's `assets/`
//!   and `data/`; with `--wasm`, a Rust mod built to `mod.wasm` first (`wasm.rs`).
//! - `wasm-std <out.wasm>`: the standard library member the game ships for wasm mods.
//! - `run [--game <horizon-client>] [-- <game args>]`: build, then play with
//!   the mod.
//! - `check [--uses]` in a mod folder: `cargo check` for the host and wasm32, the package
//!   rules, and what the mod uses of its pinned build (`sdk_cmds.rs`).
//! - `check <file> [--json]`: what the registry checks of a submission
//!   (`.hmod`, `.hpack`, resource pack `.zip`, `.hshader`).
//! - `hooks <text> [--all]`: search the pinned build's hooks (or every item) offline.
//! - `sdk diff <build> <build>`: what changed in the surface between two builds.
//! - `fits [<file.hmod>] [--build <name>]…`: whether the mod fits each build; exit 0 when all
//!   do, 1 when one does not, 2 when it cannot be told.
//! - `registry build|review|check|list`: the registry repository's CI.
//! - `use-jar <path> [--take <prefix>]...`: list an exact original Java jar as a passive asset/data
//!   source, optionally layering only the `assets/` and `data/` prefixes it takes.
use horizon_mod_package::{Content, Manifest, Package, manifest::MANIFEST};
mod bounded;
mod check;
mod cli;
mod dev;
mod game_pins;
mod internals;
mod jar;
mod layouts;
mod recipe_compat;
mod registry;
mod sdk_cmds;
mod sdk_fetch;
mod uses_table;
mod wasm;

use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

fn is_compiler_wrapper(name: &str) -> bool {
    name.strip_suffix(".exe").unwrap_or(name).ends_with("rustc")
}

fn main() -> ExitCode {
    if let Some(code) = dev::rustc_wrapper() {
        return code;
    }
    // The uses scan parses a mod's source in a child, this program started again: run its part
    // and exit.
    let entry = mod_surface::child::child_entry();
    // Cargo runs `cargo-horizon-mod horizon-mod <args>`.
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if std::env::var_os("HORIZON_GROUP_WRAPPER").is_some()
        // `rustc`, or `rustc.exe` on Windows.
        && args
            .first()
            .is_some_and(|a| is_compiler_wrapper(a))
    {
        return match wasm::rustc(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    // Cargo runs this tool as the linker of a `build --wasm`.
    if let Ok(role) = std::env::var(wasm::LINK_ENV) {
        return match wasm::link(&role, args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().is_some_and(|a| a == "horizon-mod") {
        args.remove(0);
    }
    let result = match args.first().map(String::as_str) {
        Some("new") => new(&args[1..]).and_then(|code| match code {
            Some(dir) => fetched(&dir),
            None => Ok(()),
        }),
        Some("build") => build_command(entry, &args[1..]),
        Some("wasm-std") => wasm::wasm_std(&args[1..]),
        Some("run") => run(&args[1..]).map_err(|e| e.to_string()),
        Some("check") => check_command(
            entry,
            &args[1..],
            &mut io::stdout().lock(),
            &mut io::stderr().lock(),
        ),
        Some("hooks") => sdk_cmds::hooks(&args[1..]),
        Some("sdk") => sdk_cmds::sdk(&args[1..]),
        Some("fits") => return sdk_cmds::fits(entry, &args[1..]),
        Some("registry") => registry::main(&args[1..]),
        Some("use-jar") => jar::run(&args[1..]),
        Some("internals") => internals::run(&args[1..]),
        Some("update") => update_command(entry, &args[1..]),
        Some(command) => Err(format!("unknown cargo horizon-mod command `{command}`")),
        _ => Err("usage: cargo horizon-mod new <path> [--name \"Name\"] [--template content|native|wasm [--horizon <build>]] | update [--horizon <build>] | internals sync [--repo <path>] | internals add <path>… [--kind <kind>] | build [--wasm] | wasm-std <out.wasm> | run [--game <horizon-client>] [-- <game args>] | check [--uses] | check <file> [--kind <kind>] [--key <public key> --signature <file.minisig>] [--json] | hooks <text> [--all] | sdk diff <build> <build> | fits [<file.hmod>] [--build <name>]… | registry build|review|check|list | use-jar <path> [--take <prefix>]...".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Whether `dir` is a code mod's project: one with a `Cargo.toml`, which depends on the SDK.
fn code_project(dir: &Path) -> bool {
    dir.join("Cargo.toml").is_file()
}

/// The SDK the project at `dir` pins, fetched into its `.horizon/sdk/` when missing or stale; a
/// project inside a game checkout builds against that tree instead.
fn fetched(dir: &Path) -> Result<(), String> {
    if let Some(tree) = sdk_fetch::game_tree(dir)? {
        println!("Building against the game checkout {}", tree.display());
        return Ok(());
    }
    let sdk = sdk_fetch::ensure_sdk(dir)?;
    println!(
        "SDK {} (build {}) in {}",
        sdk.name,
        sdk.build,
        sdk.dir.display()
    );
    Ok(())
}

const NEW_SPEC: cli::Spec = cli::Spec {
    command: "new",
    usage: "cargo horizon-mod new <path>",
    flags: &[
        cli::Flag::value("--name"),
        cli::Flag::value("--template"),
        cli::Flag::value("--horizon"),
    ],
    positionals: cli::Positionals::exact(1),
    passthrough: false,
};

const BUILD_SPEC: cli::Spec = cli::Spec {
    command: "build",
    usage: "cargo horizon-mod build [--wasm [--with <path>]...]",
    flags: &[cli::Flag::bool("--wasm"), cli::Flag::multi("--with")],
    positionals: cli::Positionals::NONE,
    passthrough: false,
};

const UPDATE_SPEC: cli::Spec = cli::Spec {
    command: "update",
    usage: "cargo horizon-mod update [--horizon <build>]",
    flags: &[cli::Flag::value("--horizon")],
    positionals: cli::Positionals::NONE,
    passthrough: false,
};

const CHECK_SPEC: cli::Spec = cli::Spec {
    command: "check",
    usage: "cargo horizon-mod check [--uses] | check <file> [--kind <kind>] [--key <public key> --signature <file.minisig>] [--json]",
    flags: &[
        cli::Flag::bool("--uses"),
        cli::Flag::value("--kind"),
        cli::Flag::value("--key"),
        cli::Flag::value("--signature"),
        cli::Flag::bool("--json"),
    ],
    positionals: cli::Positionals::at_most(1),
    passthrough: false,
};

const RUN_SPEC: cli::Spec = cli::Spec {
    command: "run",
    usage: "cargo horizon-mod run [--game <horizon-client>] [-- <game args>]",
    flags: &[cli::Flag::value("--game")],
    positionals: cli::Positionals::NONE,
    passthrough: true,
};

fn build_command(entry: mod_surface::child::ChildEntry, args: &[String]) -> Result<(), String> {
    let root = Path::new(".");
    let mode = build_options(args)?;
    let is_wasm = matches!(mode, BuildMode::Wasm(_));
    build(entry, root, mode)?;
    if !is_wasm && dev::is_native_project(root)? {
        let built = dev::build_native(root)?;
        println!("Built native library {}", built.library_path.display());
        println!("Build log: {}", built.log_path.display());
    }
    Ok(())
}

fn update_command(entry: mod_surface::child::ChildEntry, args: &[String]) -> Result<(), String> {
    let parsed = UPDATE_SPEC.parse(args)?;
    let horizon = parsed.value("--horizon");
    // The build reported is the one pinned, however the list moves meanwhile.
    let reported = sdk_cmds::update_report(entry, Path::new("."), horizon)?;
    update(Path::new("."), reported.as_deref().or(horizon))?;
    println!("Run `cargo horizon-mod check`.");
    Ok(())
}

/// Makes the mod `args` asks for; a code mod's folder is returned, for its SDK to be fetched.
fn new(args: &[String]) -> Result<Option<PathBuf>, String> {
    let parsed = NEW_SPEC.parse(args)?;
    let template = parsed.value("--template");
    if matches!(template, None | Some("content")) && parsed.value("--horizon").is_some() {
        return Err("--horizon requires --template native or --template wasm".into());
    }
    let path = parsed.positionals()[0];
    let dir = Path::new(path);
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    let base = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("the path needs a folder name")?;
    let id: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let name = parsed
        .value("--name")
        .map_or_else(|| base.replace(['-', '_'], " "), str::to_string);
    // The name lands inside a TOML basic string, so it is escaped there; the id is [a-z0-9_] already.
    let name = toml_escape(&name);
    let fill = |t: &str| t.replace("{id}", &id).replace("{name}", &name);
    let (files, folders) = match template {
        None | Some("content") => (content_files(&fill), Vec::new()),
        Some(template @ ("native" | "wasm")) => (
            new_code(&id, template == "native", parsed.value("--horizon"), &fill)?,
            vec!["assets", "data"],
        ),
        Some(_) => return Err("--template is content, native or wasm".into()),
    };
    let code = !folders.is_empty();
    let manifest = files
        .iter()
        .find(|(file, _)| file == MANIFEST)
        .map(|(_, text)| text.as_str())
        .expect("every template has a manifest");
    // Checked before anything is written, so a bad id or name leaves nothing behind.
    let manifest = Manifest::parse(manifest)?;
    stage(dir, &files, &folders, |staged| {
        if code {
            return Ok(());
        }
        Content::read(staged, &manifest).map(|_| ())
    })?;
    if code {
        let native = manifest.native.is_some();
        let next = if native {
            format!("cd {} && cargo horizon-mod build", dir.display())
        } else {
            format!("cd {} && cargo horizon-mod build --wasm", dir.display())
        };
        println!(
            "Created {} ({} mod id {id}). Your editor resolves horizon-mod-api once the SDK is in .horizon/sdk/: \
             any cargo horizon-mod command fetches it in a fresh clone. Next: {next}",
            dir.display(),
            if native { "native" } else { "wasm" },
        );
        return Ok(Some(dir.to_owned()));
    }
    println!(
        "Created {} (mod id {id}). Next: cd {path} && cargo horizon-mod build, then copy \
         target/horizon-mod/{id}.hmod into your game folder's horizon-mods/ \
         (docs/modding/src/start/first-content-mod.md)",
        dir.display()
    );
    Ok(None)
}

/// `text` as the inside of a TOML basic string.
fn toml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// A block copying a vanilla one, with its model, name, loot, recipe and tag.
fn content_files(fill: &dyn Fn(&str) -> String) -> Vec<(String, String)> {
    [
        (
            MANIFEST,
            include_str!("../template/content/horizon-mod.toml"),
        ),
        (
            "data/{id}/horizon/block/glowing_amethyst.json",
            include_str!("../template/content/block.json"),
        ),
        (
            "assets/{id}/blockstates/glowing_amethyst.json",
            include_str!("../template/content/blockstate.json"),
        ),
        (
            "assets/{id}/models/block/glowing_amethyst.json",
            include_str!("../template/content/model.json"),
        ),
        (
            "assets/{id}/items/glowing_amethyst.json",
            include_str!("../template/content/item.json"),
        ),
        (
            "assets/{id}/lang/en_us.json",
            include_str!("../template/content/lang.json"),
        ),
        (
            "data/{id}/loot_table/blocks/glowing_amethyst.json",
            include_str!("../template/content/loot.json"),
        ),
        (
            "data/{id}/recipe/glowing_amethyst.json",
            include_str!("../template/content/recipe.json"),
        ),
        (
            "data/minecraft/tags/block/mineable/pickaxe.json",
            include_str!("../template/content/pickaxe.json"),
        ),
        (".gitignore", include_str!("../template/gitignore")),
    ]
    .map(|(file, text)| (fill(file), fill(text)))
    .into()
}

/// Writes `files` and empty `folders` into a staging folder beside `dir`, runs `check` on it, and
/// only then moves it to `dir`: a failure removes what this call made (the staging folder and the
/// parents it created, while empty) and nothing else, and an existing `dir` is never replaced.
fn stage(
    dir: &Path,
    files: &[(String, String)],
    folders: &[&str],
    check: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    dir.file_name()
        .and_then(|n| n.to_str())
        .ok_or("the path needs a folder name")?;
    // The parents this call made itself, shallowest first: `create_dir` says which ones were
    // already there (or appeared meanwhile), so a failure takes back only the former.
    let mut created: Vec<PathBuf> = Vec::new();
    let undo = |created: &[PathBuf]| {
        for made in created.iter().rev() {
            // Only while empty: a folder that gained content meanwhile stays.
            let _ = std::fs::remove_dir(made);
        }
    };
    for next in missing_parents(parent) {
        match std::fs::create_dir(next) {
            Ok(()) => created.push(next.to_path_buf()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && next.is_dir() => {}
            Err(e) => {
                undo(&created);
                return Err(format!("{}: {e}", next.display()));
            }
        }
    }
    // A short name that does not depend on the destination's, so a long folder name still stages.
    // `create_dir` fails when the name is taken, so this never removes a folder that was there.
    let mut staging = None;
    for n in 0..100 {
        let path = parent.join(format!(".hmod-new-{}-{n}", std::process::id()));
        match std::fs::create_dir(&path) {
            Ok(()) => {
                staging = Some(path);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                undo(&created);
                return Err(format!("{}: {e}", path.display()));
            }
        }
    }
    let Some(staging) = staging else {
        undo(&created);
        return Err(format!("{}: no free staging name", parent.display()));
    };
    let built = (|| {
        for (file, text) in files {
            let to = staging.join(file);
            std::fs::create_dir_all(to.parent().expect("a file in the mod"))
                .map_err(|e| e.to_string())?;
            std::fs::write(&to, text).map_err(|e| format!("{}: {e}", to.display()))?;
        }
        for folder in folders {
            std::fs::create_dir_all(staging.join(folder)).map_err(|e| e.to_string())?;
        }
        check(&staging)?;
        publish(&staging, dir)
    })();
    if built.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
        undo(&created);
    }
    built
}

/// The folders on the way to `parent` that do not exist yet, shallowest first. A relative path's
/// walk ends at its first component, never at the empty path.
fn missing_parents(parent: &Path) -> Vec<&Path> {
    let mut missing: Vec<&Path> = parent
        .ancestors()
        .take_while(|p| !p.as_os_str().is_empty() && !p.exists())
        .collect();
    missing.reverse();
    missing
}

/// Moves the staged folder to `dir` without replacing anything that is there. Where the system has
/// a rename that refuses an existing name (Linux `renameat2`, macOS `renamex_np`) that is the
/// publication. Elsewhere on Unix a rename replaces an empty folder, so `dir` is claimed first with
/// `create_dir` (which fails when the name is taken) and the rename only replaces that claim, failing
/// if anything was put in it meanwhile. On Windows `dir` is looked for first: std's rename there
/// replaces an existing empty folder too (Windows 10 1607+ on a file system with POSIX rename
/// semantics), so an empty folder made between the look and the rename would be replaced; one with
/// anything in it never is.
fn publish(staging: &Path, dir: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    match rename_no_replace(staging, dir) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(fail(e)),
        // The file system or kernel has no such rename: the claim below does the job.
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
            ) => {}
        Err(e) => return Err(fail(e)),
    }
    if cfg!(unix) {
        std::fs::create_dir(dir).map_err(fail)?;
        if let Err(e) = std::fs::rename(staging, dir) {
            let _ = std::fs::remove_dir(dir);
            return Err(fail(e));
        }
        Ok(())
    } else {
        if dir.exists() {
            return Err(format!("{}: already exists", dir.display()));
        }
        std::fs::rename(staging, dir).map_err(fail)
    }
}

/// `rename` that fails with `AlreadyExists` instead of replacing `to`, in one step.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    };
    let (from, to) = (c(from)?, c(to)?);
    #[cfg(target_os = "linux")]
    // SAFETY: both are valid NUL-terminated paths for the whole call.
    let done = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    // SAFETY: both are valid NUL-terminated paths for the whole call.
    let done = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if done == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The build a code mod pins: `--horizon`'s (a sha or a Nightly name), or the current Nightly's,
/// the build players have.
fn pin(horizon: Option<&str>) -> Result<String, String> {
    let text = horizon.unwrap_or(horizon_release_sign::NIGHTLY);
    let base = sdk_fetch::Base::from_env();
    let trust = sdk_fetch::Trust::read(&base, !horizon_mod_package::manifest::revision(text))?;
    sdk_fetch::resolve(&base, &trust, text)
}

/// Repins the native mod, reporting signature changes before writing. Its `Cargo.toml` names the
/// SDK by path, so only the pin moves; the next command fetches the new SDK.
fn update(dir: &Path, horizon: Option<&str>) -> Result<(), String> {
    let path = dir.join(MANIFEST);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let manifest = Manifest::parse(&text)?;
    let Some(native) = manifest.native.as_ref() else {
        // A wasm mod pins `[package.metadata.horizon] sdk`; `repin` moves it and drops the old SDK.
        let horizon = pin(horizon)?;
        sdk_fetch::repin(dir, &horizon)?;
        println!("Pinned to Horizon {horizon}");
        return Ok(());
    };
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let horizon = pin(horizon)?;
    if !manifest.internals.is_empty() {
        // arismoko/horizon#2593: these become the pinned catalogs with the mod's own modules applied.
        // An old build whose build data every host answers is gone, with none here that can be
        // used, doesn't hold the move back: nothing could verify its catalog. The declarations
        // follow the new catalog, uncompared, after the reason is shown once.
        let old = internals::load_old(dir, &native.horizon)?;
        let new = internals::load_target(dir, &horizon)?;
        if let Err(why) = &old {
            println!(
                "Not compared with Horizon {}: its build data can't be used or fetched again ({why})",
                native.horizon
            );
        }
        print!(
            "{}",
            internals::refresh(&manifest, &mut doc, old.as_deref().ok(), &new)?
        );
    }
    internals::set_string(
        doc["native"]["horizon"].as_value_mut().expect("native pin"),
        &horizon,
    );
    let candidate = doc.to_string();
    internals::atomic_write_manifest(&path, candidate)?;
    // The old pin's SDK goes; the next command fetches this one.
    sdk_fetch::repin(dir, &horizon)?;
    println!("Pinned to Horizon {horizon}");
    Ok(())
}

/// The files of a flat code mod project, native or wasm, pinned to the build it is made for. Its
/// `Cargo.toml` names the SDK by path (`.horizon/sdk/api/crates/horizon-mod-api`); a native mod pins
/// its build in `[native] horizon`, a wasm mod in `[package.metadata.horizon] sdk`.
fn new_code(
    id: &str,
    native: bool,
    horizon: Option<&str>,
    fill: &dyn Fn(&str) -> String,
) -> Result<Vec<(String, String)>, String> {
    if id.len() > 64 {
        return Err(format!("mod id {id}: 64 characters at most"));
    }
    let horizon = pin(horizon)?;
    let horizon = horizon.as_str();
    let (manifest, metadata) = if native {
        (
            format!(
                "{}\n[native]\ngame = \"{}\"\nhorizon = \"{horizon}\"\nmixins = \"{}\"\n",
                include_str!("../template/native/horizon-mod.toml"),
                horizon_mod_package::index::PINNED_GAME,
                horizon_mod_package::mixins_tool::REV,
            ),
            String::new(),
        )
    } else {
        (
            include_str!("../template/wasm/horizon-mod.toml").to_owned(),
            format!(
                "\n# The SDK build this mod is made for: `cargo horizon-mod update` moves it.\n[package.metadata.horizon]\nsdk = \"{horizon}\"\n"
            ),
        )
    };
    let cargo = include_str!("../template/native/api.toml").replace("{metadata}", &metadata);
    Ok([
        ("Cargo.toml", cargo.as_str()),
        ("src/lib.rs", include_str!("../template/native/lib.rs")),
        (MANIFEST, manifest.as_str()),
        (".gitignore", include_str!("../template/gitignore")),
    ]
    .map(|(file, text)| (file.to_owned(), fill(text)))
    .into())
}

#[derive(Debug)]
enum BuildMode {
    Standard,
    Wasm(Vec<PathBuf>),
}

fn build_options(args: &[String]) -> Result<BuildMode, String> {
    let parsed = BUILD_SPEC.parse(args)?;
    let is_wasm = parsed.has("--wasm");
    let with: Vec<PathBuf> = parsed.values("--with").iter().map(PathBuf::from).collect();
    if !is_wasm && !with.is_empty() {
        return Err("`--with` requires `--wasm` in `cargo horizon-mod build`".into());
    }
    if is_wasm {
        Ok(BuildMode::Wasm(with))
    } else {
        Ok(BuildMode::Standard)
    }
}

struct PackageOutput {
    root: PathBuf,
    dir: PathBuf,
    path: PathBuf,
}

impl PackageOutput {
    /// Validates `target/` and `target/horizon-mod/` under `root` (refusing symlinks) and unlinks
    /// any existing `target/horizon-mod/<id>.hmod` so a failed build cannot leave a stale package
    /// behind for a later `check` to accept.
    fn prepare(root: &Path, manifest: &Manifest) -> Result<Self, String> {
        Self::prepare_in(root, &root.join("target/horizon-mod"), manifest)
    }

    fn prepare_in(root: &Path, dir: &Path, manifest: &Manifest) -> Result<Self, String> {
        let output = Self {
            root: root.to_path_buf(),
            dir: dir.to_path_buf(),
            path: dir.join(format!("{}.hmod", manifest.id)),
        };
        output.validate_directories()?;
        output.remove_stale()?;
        Ok(output)
    }

    fn validate_directories(&self) -> Result<(), String> {
        if let Ok(rel) = self.dir.strip_prefix(&self.root) {
            let mut cursor = self.root.clone();
            for component in rel.components() {
                cursor.push(component);
                if !ensure_real_dir_or_missing(&cursor)? {
                    return Ok(());
                }
            }
        } else {
            ensure_real_dir_or_missing(&self.dir)?;
        }
        Ok(())
    }

    fn remove_stale(&self) -> Result<(), String> {
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(format!(
                "{}: refusing symlinked package output",
                self.path.display()
            )),
            Ok(meta) if !meta.is_file() => Err(format!(
                "{}: package output path is not a regular file",
                self.path.display()
            )),
            Ok(_) => match std::fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("{}: {e}", self.path.display())),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", self.path.display())),
        }
    }

    fn publish(&self, bytes: &[u8]) -> Result<(), String> {
        self.validate_directories()?;
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let partial = self.path.with_extension("hmod.partial");
        ensure_not_symlink_file(&partial)?;
        ensure_not_symlink_file(&self.path)?;
        // Write then rename, so a running game never reads half a file.
        std::fs::write(&partial, bytes).map_err(|e| format!("{}: {e}", partial.display()))?;
        std::fs::rename(&partial, &self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        Ok(())
    }
}

/// Returns `Ok(true)` if `dir` exists as a real (non-symlink) directory, `Ok(false)` if missing,
/// and `Err` if it is a symlink or non-directory.
fn ensure_real_dir_or_missing(dir: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "{}: refusing symlinked output directory",
            dir.display()
        )),
        Ok(meta) if !meta.is_dir() => Err(format!("{}: not a directory", dir.display())),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

fn ensure_not_symlink_file(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "{}: refusing symlinked package output",
            path.display()
        )),
        Ok(meta) if !meta.is_file() => Err(format!(
            "{}: package output path is not a regular file",
            path.display()
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn read_manifest(root: &Path) -> Result<Manifest, String> {
    let text = bounded::read(&root.join(MANIFEST), bounded::MAX_MANIFEST)?;
    Manifest::parse(&text)
}

/// Packs the mod in `root` into `target/horizon-mod/<id>.hmod`: the manifest and
/// the files in `assets/` and `data/`, and for a code mod its source and its uses table, scanned
/// against the pinned build (none for a mod made for exactly one build, or built against the game
/// checkout it lies in, which has no published surface to scan against).
fn build(
    entry: mod_surface::child::ChildEntry,
    root: &Path,
    mode: BuildMode,
) -> Result<(), String> {
    let manifest = read_manifest(root)?;
    let output = PackageOutput::prepare(root, &manifest)?;
    match mode {
        BuildMode::Wasm(additional) => {
            fetched(root)?;
            wasm::build(root, &additional)?;
        }
        BuildMode::Standard => {
            if code_project(root) {
                fetched(root)?;
            }
        }
    }
    let package = Package::read(root)?;
    let code = package.manifest.native.is_some() || package.manifest.wasm.is_some();
    let uses = if code && sdk_fetch::game_tree(root)?.is_none() {
        let sdk = sdk_fetch::ensure_sdk(root)?;
        match uses_table::scan_for_sdk(entry, root, &sdk)? {
            uses_table::Scanned::Uses(uses) => Some(uses.table(sdk.build).to_json().into_bytes()),
            uses_table::Scanned::Exact(_) => None,
            uses_table::Scanned::Unread(why) => {
                println!(
                    "note: no uses table packed ({why}); the package counts as made for build {} only.",
                    sdk.name
                );
                None
            }
        }
    } else {
        None
    };
    pack_prepared(root, &package, &output, uses.as_deref(), None)?;
    println!("Built {}", output.path.display());
    if package.manifest.native.is_some()
        && let Some(hint) = uses_table::package_hint(&output.path)
    {
        eprintln!("{hint}");
    }
    Ok(())
}

fn build_in(root: &Path) -> Result<PathBuf, String> {
    pack_into(root, &root.join("target/horizon-mod"), None, None)
}

fn pack_into(
    root: &Path,
    dir: &Path,
    uses: Option<&[u8]>,
    group_pins: Option<&game_pins::GamePins>,
) -> Result<PathBuf, String> {
    let manifest = read_manifest(root)?;
    let output = PackageOutput::prepare_in(root, dir, &manifest)?;
    let package = Package::read(root)?;
    pack_prepared(root, &package, &output, uses, group_pins)?;
    Ok(output.path)
}

fn pack_prepared(
    root: &Path,
    package: &Package,
    output: &PackageOutput,
    uses: Option<&[u8]>,
    group_pins: Option<&game_pins::GamePins>,
) -> Result<(), String> {
    let content = Content::read(root, &package.manifest)?;
    let report = horizon_mod_package::content::references::check(&content, &package.manifest)?;
    let warnings = report.format_warnings();
    if !warnings.is_empty() {
        eprintln!("{warnings}");
    }
    if report.has_errors() {
        return Err(report.format_errors());
    }
    if package.manifest.native.is_some() || package.manifest.wasm.is_some() {
        layouts::build(root, group_pins)?;
    }
    let mut files = package.directory_files(root)?;
    recipe_compat::normalize_legacy_ingredients(&mut files)?;
    if let Some(uses) = uses {
        files.insert(mod_surface::uses::USES_FILE.to_owned(), uses.to_vec());
    }
    let manifest = String::from_utf8(files.remove(MANIFEST).expect("selected manifest"))
        .map_err(|e| e.to_string())?;
    let files: Vec<_> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let bytes = Package::write_files(&manifest, &files)?;
    output.publish(&bytes)
}

fn check_command(
    entry: mod_surface::child::ChildEntry,
    args: &[String],
    stdout: &mut dyn io::Write,
    stderr: &mut dyn io::Write,
) -> Result<(), String> {
    let parsed = CHECK_SPEC.parse(args)?;
    if let Some(&file) = parsed.positionals().first() {
        if parsed.has("--uses") {
            return Err(format!(
                "`--uses` cannot be combined with file argument `{file}` in `cargo horizon-mod check`"
            ));
        }
        return check_file(
            file,
            parsed.value("--kind"),
            parsed.value("--key"),
            parsed.value("--signature"),
            parsed.has("--json"),
            stdout,
            stderr,
        );
    }
    for option in ["--kind", "--key", "--signature", "--json"] {
        if parsed.has(option) || parsed.value(option).is_some() {
            return Err(format!(
                "`{option}` requires a file argument for `cargo horizon-mod check <file>`"
            ));
        }
    }
    sdk_cmds::check_mod(entry, parsed.has("--uses"))
}

/// `check <file>`: the registry's checks of a submission, printed; fails
/// when one does.
#[cfg(test)]
fn check(
    args: &[String],
    stdout: &mut dyn io::Write,
    stderr: &mut dyn io::Write,
) -> Result<(), String> {
    let parsed = CHECK_SPEC.parse(args)?;
    let Some(&file) = parsed.positionals().first() else {
        return Err("cargo horizon-mod check <file>".into());
    };
    if parsed.has("--uses") {
        return Err(format!(
            "`--uses` cannot be combined with file argument `{file}` in `cargo horizon-mod check`"
        ));
    }
    check_file(
        file,
        parsed.value("--kind"),
        parsed.value("--key"),
        parsed.value("--signature"),
        parsed.has("--json"),
        stdout,
        stderr,
    )
}

fn check_file(
    file: &str,
    kind: Option<&str>,
    key: Option<&str>,
    signature_path: Option<&str>,
    json: bool,
    stdout: &mut dyn io::Write,
    stderr: &mut dyn io::Write,
) -> Result<(), String> {
    if key.is_some() != signature_path.is_some() {
        return Err("--key and --signature go together".into());
    }
    let path = Path::new(file);
    let kind = match kind {
        Some(k) => horizon_mod_package::index::Kind::from(k.to_string()),
        None => check::kind_of(path)
            .ok_or("pass --kind mod|modpack|resourcepack: the extension doesn't say")?,
    };
    let signature = signature_path
        .map(|p| std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}")))
        .transpose()?;
    let report = check::check(path, kind, key, signature.as_deref());
    if json {
        let json = match &report {
            Ok(r) => serde_json::json!({"ok": true, "report": r.json()}),
            Err(e) => serde_json::json!({"ok": false, "error": e}),
        };
        writeln!(stdout, "{json}").map_err(|e| e.to_string())?;
        return report.map(|_| ());
    }
    let report = report?;
    write!(stdout, "{}", report.text()).map_err(|e| e.to_string())?;
    if report.kind == horizon_mod_package::index::Kind::NativeMod
        && let Some(hint) = uses_table::package_hint(path)
    {
        writeln!(stderr, "{hint}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[derive(Debug)]
enum RunError {
    WasmMod,
    Build(String),
    Launch { game: String, error: std::io::Error },
    Exit(std::process::ExitStatus),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WasmMod => f.write_str(
                "wasm code mods build with `cargo horizon-mod build --wasm`, then run with `horizon-client --dev-mod target/horizon-mod/<id>.hmod`",
            ),
            Self::Build(error) => f.write_str(error),
            Self::Launch { game, error } => write!(
                f,
                "{game}: {error} (pass --game <path to horizon-client> or set HORIZON_CLIENT)"
            ),
            Self::Exit(status) => write!(f, "the game exited with {status}"),
        }
    }
}

impl std::error::Error for RunError {}

/// `run`'s own `--game` and the arguments after `--`, which are the game's and never read here.
fn run_options(args: &[String]) -> Result<(Option<&str>, &[String]), String> {
    let parsed = RUN_SPEC.parse(args)?;
    Ok((parsed.value("--game"), parsed.passthrough()))
}

fn run(args: &[String]) -> Result<(), RunError> {
    let (game, extra) = run_options(args).map_err(RunError::Build)?;
    let root = Path::new(".");
    if dev::is_native_project(root).map_err(RunError::Build)? {
        return dev::run_native(root, game, extra);
    }
    if root.join("Cargo.toml").is_file() {
        return Err(RunError::WasmMod);
    }
    // `run` packs content mods only, which carry no uses table.
    let path = build_in(root).map_err(RunError::Build)?;
    jar::stage_for_run(root, extra, &jar::default_jar_store()).map_err(RunError::Build)?;
    let game = game
        .map(str::to_string)
        .or_else(|| std::env::var("HORIZON_CLIENT").ok())
        .unwrap_or_else(|| "horizon-client".into());
    println!("Starting {game} with {}", path.display());
    let status = Command::new(&game)
        .arg("--dev-mod")
        .arg(&path)
        .args(extra)
        .status()
        .map_err(|error| RunError::Launch { game, error })?;
    status.success().then_some(()).ok_or(RunError::Exit(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_package_check_keeps_the_json_output_contract() {
        use serde_json::{Value, json};
        use sha2::{Digest, Sha256};
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("greeter.hmod");
        let pin = "0123456789abcdef0123456789abcdef01234567";
        let manifest = format!(
            "id = 'greeter'\nname = 'Greeter'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n\
             [native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
        );
        let cargo = b"[package]\nname = 'greeter'\nversion = '0.1.0'\n\
                      [dependencies]\nhorizon-mod-api = { path = '.horizon/sdk/api/crates/horizon-mod-api' }\n";
        let bytes =
            Package::write_files(&manifest, &[("Cargo.toml", cargo), ("src/lib.rs", b"")]).unwrap();
        fs::write(&path, &bytes).unwrap();

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let args = [path.to_str().unwrap().to_owned(), "--json".into()];
        check(&args, &mut stdout, &mut stderr).unwrap();

        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            json!({
                "ok": true,
                "report": {
                    "kind": "native-mod",
                    "id": "greeter",
                    "version": "0.1.0",
                    "api": format!("native-1/{pin}/{pin}"),
                    "side": null,
                    "capabilities": [],
                    "game": "26.3",
                    "requires": [],
                    "sha256": format!("{:x}", Sha256::digest(&bytes)),
                    "size": bytes.len(),
                    "signed": false,
                    "wasm": false
                }
            })
        );
        assert!(stderr.is_empty(), "{}", String::from_utf8_lossy(&stderr));
    }

    #[test]
    fn the_content_template_builds_and_checks_with_no_code() {
        let dir = std::env::temp_dir().join(format!("horizon-mod-content-{}", std::process::id()));
        let path = dir.join("gems");
        let new_args = [
            path.display().to_string(),
            "--template".into(),
            "content".into(),
        ];
        new(&new_args).unwrap();
        assert!(!path.join("Cargo.toml").exists());
        let recipe_path = "data/gems/recipe/legacy.json";
        std::fs::create_dir_all(path.join("data/gems/recipe")).unwrap();
        let source = br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"id":"minecraft:stick"}}"#;
        std::fs::write(path.join(recipe_path), source).unwrap();
        let hmod = build_in(&path).unwrap();
        assert_eq!(hmod, path.join("target/horizon-mod/gems.hmod"));
        let package = Package::read(&hmod).unwrap();
        let content = Content::read(&hmod, &package.manifest).unwrap();
        assert!(
            content
                .files
                .contains(&"data/gems/horizon/block/glowing_amethyst.json".into())
        );
        assert!(content.files.contains(&recipe_path.into()));
        assert_eq!(content.files.len(), 9, "{:?}", content.files);
        let packed = Package::entry(&hmod, recipe_path, 4096).unwrap().unwrap();
        let packed: serde_json::Value = serde_json::from_slice(&packed).unwrap();
        assert_eq!(packed["ingredients"][0], "minecraft:stone");
        assert_eq!(std::fs::read(path.join(recipe_path)).unwrap(), source);
        let report = check::check(&hmod, check::kind_of(&hmod).unwrap(), None, None).unwrap();
        assert!(
            report.text().contains("no code: content only"),
            "{}",
            report.text()
        );
        let executable = path.join("assets/gems/mod.wasm");
        std::fs::write(&executable, b"\0asm").unwrap();
        assert!(
            build_in(&path)
                .unwrap_err()
                .contains("unsupported executable file")
        );
        assert!(!hmod.exists());
        std::fs::remove_file(executable).unwrap();
        // Code is native now.
        std::fs::write(path.join("Cargo.toml"), "").unwrap();
        assert!(build_in(&path).unwrap_err().contains("native"));
        assert!(
            new(&[
                dir.join("x").display().to_string(),
                "--template".into(),
                "lua".into()
            ])
            .is_err()
        );
        let bad_dir = dir.join("typo");
        let err = new(&[
            bad_dir.display().to_string(),
            "--templat".into(),
            "native".into(),
        ])
        .unwrap_err();
        assert!(err.contains("--templat"), "{err}");
        assert!(!bad_dir.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn content_rejects_a_build_pin_before_creating_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gems");
        let mut args = vec![path.display().to_string(), "--horizon".into(), "abc".into()];
        assert!(new(&args).unwrap_err().contains("--horizon"));
        assert!(!path.exists());
        args.extend(["--template".into(), "content".into()]);
        assert!(new(&args).unwrap_err().contains("--horizon"));
        assert!(!path.exists());
    }

    #[test]
    fn a_quoted_name_reaches_the_manifest_unchanged_in_every_template() {
        let dir = tempfile::tempdir().unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let name = "-My \"Mod\" \\ back";
        for template in ["content", "native", "wasm"] {
            let path = dir.path().join(format!("quoted-{template}"));
            let mut args = vec![
                path.display().to_string(),
                "--name".into(),
                name.into(),
                "--template".into(),
                template.into(),
            ];
            if template != "content" {
                args.extend(["--horizon".into(), commit.into()]);
            }
            new(&args).unwrap();
            let manifest =
                Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
            assert_eq!(manifest.name, name, "{template}");
        }
    }

    #[test]
    fn a_name_with_a_newline_cannot_add_manifest_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sneaky");
        let name = "x\"\nversion = \"9.9.9";
        match new(&[path.display().to_string(), "--name".into(), name.into()]) {
            Ok(_) => {
                let manifest =
                    Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap())
                        .unwrap();
                assert_eq!(manifest.version, "0.1.0");
                assert_eq!(manifest.name, name);
            }
            Err(_) => assert!(!path.exists()),
        }
    }

    #[test]
    fn an_over_long_id_fails_before_anything_is_left_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let long = "a".repeat(65);
        for template in ["content", "native", "wasm"] {
            let path = dir.path().join(format!("{long}{template}"));
            let mut args = vec![
                path.display().to_string(),
                "--template".into(),
                template.into(),
            ];
            if template != "content" {
                args.extend(["--horizon".into(), commit.into()]);
            }
            let error = new(&args).unwrap_err();
            assert!(error.contains("id"), "{template}: {error}");
            assert!(!path.exists(), "{template}");
        }
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_failed_new_takes_back_the_parents_it_created_and_keeps_those_that_existed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("old")).unwrap();
        // A parent name no filesystem accepts: `fresh` is made, then the next component fails.
        let long = "x".repeat(300);
        let path = dir.path().join("old/fresh").join(&long).join("mod");
        assert!(new(&[path.display().to_string()]).is_err());
        assert!(dir.path().join("old").is_dir());
        assert!(!dir.path().join("old/fresh").exists());
        let path = dir.path().join("new/parents").join(&long).join("mod");
        assert!(new(&[path.display().to_string()]).is_err());
        assert!(!dir.path().join("new").exists());
    }

    #[test]
    fn publishing_never_replaces_a_destination_that_appeared_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("mine");
        // The folder shows up after `new` looked, while the staged one is being checked.
        let error = stage(&dest, &[("a.txt".into(), "x".into())], &[], |_| {
            std::fs::create_dir(&dest).unwrap();
            std::fs::write(dest.join("keep.txt"), "keep").unwrap();
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains("mine"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dest.join("keep.txt")).unwrap(),
            "keep"
        );
        assert!(!dest.join("a.txt").exists());
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[test]
    fn an_existing_empty_destination_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("mine");
        let error = stage(&dest, &[("a.txt".into(), "x".into())], &[], |_| {
            std::fs::create_dir(&dest).unwrap();
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains("mine"), "{error}");
        assert!(dest.is_dir());
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    }

    #[test]
    fn a_relative_parents_walk_stops_before_the_empty_path() {
        let missing = missing_parents(Path::new("zz-no-such-folder/inner"));
        assert_eq!(
            missing,
            [
                Path::new("zz-no-such-folder"),
                Path::new("zz-no-such-folder/inner")
            ]
        );
        assert!(missing_parents(Path::new("")).is_empty());
    }

    #[test]
    fn a_long_folder_name_still_stages() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a".repeat(250));
        stage(&dest, &[("a.txt".into(), "x".into())], &[], |_| Ok(())).unwrap();
        assert!(dest.join("a.txt").is_file());
    }

    #[test]
    fn a_failed_new_never_removes_a_folder_that_existed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("taken");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("mine.txt"), "keep").unwrap();
        assert!(new(&[path.display().to_string()]).is_err());
        assert_eq!(
            std::fs::read_to_string(path.join("mine.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn run_keeps_its_options_out_of_the_games_arguments() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let given = args(&["--game", "mine", "--", "--game", "foo", "--template", "x"]);
        let (game, extra) = run_options(&given).unwrap();
        assert_eq!(game, Some("mine"));
        assert_eq!(extra, ["--game", "foo", "--template", "x"]);
        // After `--` the tool's own flag names mean nothing.
        let given = args(&["--", "--game", "foo"]);
        let (game, extra) = run_options(&given).unwrap();
        assert_eq!(game, None);
        assert_eq!(extra, ["--game", "foo"]);
        assert_eq!(run_options(&[]).unwrap(), (None, &[][..]));
    }

    #[test]
    fn an_option_without_a_value_is_an_error_naming_it() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        for (given, option) in [
            (args(&["--game"]), "--game"),
            (args(&["--game", "--", "x"]), "--game"),
            (args(&["--game", "--template"]), "--game"),
        ] {
            let error = run_options(&given).unwrap_err();
            assert!(error.contains(option), "{error}");
        }
        // The same reading serves every command: a missing value never means the default.
        let given = args(&["gems", "--template"]);
        assert_eq!(
            NEW_SPEC.parse(&given).unwrap_err(),
            "--template needs a value"
        );
        let given = args(&["gems", "--template", "--horizon", "abc"]);
        assert_eq!(
            NEW_SPEC.parse(&given).unwrap_err(),
            "--template needs a value"
        );
        let given = args(&["gems", "--horizon", "abc"]);
        let parsed = NEW_SPEC.parse(&given).unwrap();
        assert_eq!(parsed.value("--horizon"), Some("abc"));
        assert_eq!(parsed.value("--name"), None);
        // A value after `--` is not this tool's.
        let given = args(&["--", "--game", "x"]);
        assert_eq!(run_options(&given).unwrap().0, None);
    }

    #[test]
    fn native_build_and_check_share_the_content_executable_boundary() {
        use horizon_mod_package::manifest::ContentFileError;
        use std::io::Write;

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("native-content-contract-{}", std::process::id()));
        let path = dir.join("mixed");
        let _ = std::fs::remove_dir_all(&dir);
        new(&[
            path.display().to_string(),
            "--template".into(),
            "native".into(),
            "--horizon".into(),
            "0123456789abcdef0123456789abcdef01234567".into(),
        ])
        .unwrap();
        let asset = "assets/mixed/program.bin";
        std::fs::create_dir_all(path.join("assets/mixed")).unwrap();
        std::fs::write(path.join(asset), b"ordinary asset").unwrap();
        // Only selected content ships, not the Git project's executable hooks.
        std::fs::create_dir_all(path.join(".git/hooks")).unwrap();
        std::fs::write(path.join(".git/hooks/pre-commit"), b"#!/bin/sh\nexit 0\n").unwrap();
        let hmod = build_in(&path).unwrap();
        let kind = check::kind_of(&hmod).unwrap();
        assert!(check::check(&hmod, kind.clone(), None, None).is_ok());

        // Model an externally supplied archive with executable bytes under an asset name.
        let original = std::fs::read(&hmod).unwrap();
        let mut input = zip::ZipArchive::new(std::io::Cursor::new(original)).unwrap();
        let mut output = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
        for i in 0..input.len() {
            let mut entry = input.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            output.start_file(&name, options).unwrap();
            if name == asset {
                output.write_all(b"MZ-not-an-asset").unwrap();
            } else {
                std::io::copy(&mut entry, &mut output).unwrap();
            }
        }
        std::fs::write(&hmod, output.finish().unwrap().into_inner()).unwrap();
        let expected = ContentFileError::Executable(asset.into()).to_string();
        assert_eq!(
            check::check(&hmod, kind, None, None).err().unwrap(),
            expected
        );
        std::fs::remove_file(&hmod).unwrap();
        std::fs::write(path.join(asset), b"MZ-not-an-asset").unwrap();
        assert_eq!(build_in(&path).unwrap_err(), expected);
        assert!(!hmod.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_native_template_packs_into_an_hmod_the_registry_accepts() {
        let dir = std::env::temp_dir().join(format!("horizon-mod-native-{}", std::process::id()));
        let path = dir.join("machine-mod");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let args = [
            path.display().to_string(),
            "--template".into(),
            "native".into(),
            "--horizon".into(),
            commit.into(),
        ];
        assert_eq!(new(&args).unwrap(), Some(path.clone()));
        let api = std::fs::read_to_string(path.join("Cargo.toml")).unwrap();
        // The SDK by path, never git: the build is the manifest's pin.
        assert!(
            api.contains(
                r#"horizon-mod-api = { path = ".horizon/sdk/api/crates/horizon-mod-api" }"#
            ),
            "{api}"
        );
        assert!(
            !api.contains("git") && !api.contains("[package.metadata.horizon]"),
            "{api}"
        );
        assert_eq!(sdk_fetch::pin(&path).unwrap(), commit);
        let hmod = build_in(&path).unwrap();
        let bundle = horizon_mod_package::index::native::Bundle::read(&hmod).unwrap();
        assert_eq!(bundle.manifest.id, "machine_mod");
        let names: Vec<_> = bundle.files.keys().map(String::as_str).collect();
        assert_eq!(names, ["Cargo.toml", "horizon-mod.toml", "src/lib.rs"]);
        assert!(path.join("horizon-mod.toml").is_file());
        for old in [
            "api",
            "mixins",
            "content",
            "native",
            "rust",
            "horizon-native.json",
            "horizon-mixin.toml",
        ] {
            assert!(!path.join(old).exists());
        }
        assert_eq!(
            check::kind_of(&hmod),
            Some(horizon_mod_package::index::Kind::NativeMod)
        );
        assert_eq!(check::kind_of(&dir.join("machine_mod.hnmod")), None);
        let report = check::check(&hmod, check::kind_of(&hmod).unwrap(), None, None).unwrap();
        assert!(report.text().contains("machine_mod"), "{}", report.text());
        assert!(
            new(&[
                dir.join("bad").display().to_string(),
                "--template".into(),
                "native".into(),
                "--horizon".into(),
                "main".into(),
            ])
            .unwrap_err()
            .contains("is not a build")
        );
        let newer = "89abcdef0123456789abcdef0123456789abcdef";
        update(&path, Some(newer)).unwrap();
        let manifest =
            Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(manifest.native.unwrap().horizon, newer);
        assert_eq!(
            std::fs::read_to_string(path.join("Cargo.toml")).unwrap(),
            api
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_wasm_template_pins_its_build_in_the_cargo_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let args = [
            path.display().to_string(),
            "--template".into(),
            "wasm".into(),
            "--horizon".into(),
            commit.into(),
        ];
        assert_eq!(new(&args).unwrap(), Some(path.clone()));
        let manifest =
            Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
        assert!(manifest.native.is_none() && manifest.wasm.is_none());
        assert_eq!(sdk_fetch::pin(&path).unwrap(), commit);
        let api = std::fs::read_to_string(path.join("Cargo.toml")).unwrap();
        assert!(
            api.contains(".horizon/sdk/api/crates/horizon-mod-api"),
            "{api}"
        );
        // The SDK the editor reads is never part of the mod or its repository.
        let ignored = std::fs::read_to_string(path.join(".gitignore")).unwrap();
        assert!(ignored.lines().any(|line| line == "/.horizon"), "{ignored}");
    }

    #[test]
    fn repeated_single_value_options_are_refused_before_creating_files() {
        let dir = tempfile::tempdir().unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let cases: &[(&str, &[&str])] = &[
            ("--name", &["--name", "First", "--name", "Second"]),
            (
                "--template",
                &["--template", "content", "--template", "native"],
            ),
            (
                "--horizon",
                &[
                    "--template",
                    "native",
                    "--horizon",
                    commit,
                    "--horizon",
                    commit,
                ],
            ),
        ];
        for (index, (flag_name, extra)) in cases.iter().enumerate() {
            let path = dir.path().join(format!("dup-{index}"));
            let mut args = vec![path.display().to_string()];
            args.extend(extra.iter().map(|s| (*s).to_owned()));
            let error = new(&args).unwrap_err();
            assert!(error.contains(flag_name), "{flag_name}: {error}");
            assert!(!path.exists(), "{flag_name}");
        }
        // A single leading dash in a value is still accepted.
        let dash = dir.path().join("dash-name");
        new(&[dash.display().to_string(), "--name".into(), "-dash".into()]).unwrap();
        let manifest =
            Manifest::parse(&std::fs::read_to_string(dash.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(manifest.name, "-dash");
    }

    #[test]
    fn content_templates_refuse_horizon_build_pin_before_writing_or_resolving() {
        let dir = tempfile::tempdir().unwrap();
        let cases: &[(&str, &[&str])] = &[
            ("default", &["--horizon", "not-a-build"]),
            (
                "explicit",
                &["--template", "content", "--horizon", "not-a-build"],
            ),
        ];
        for (label, extra) in cases {
            let path = dir.path().join(format!("content-pin-{label}"));
            let mut args = vec![path.display().to_string()];
            args.extend(extra.iter().map(|s| (*s).to_owned()));
            let error = new(&args).unwrap_err();
            assert!(error.contains("--horizon"), "{label}: {error}");
            assert!(!path.exists(), "{label}");
        }
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn failed_build_unlinks_stale_hmod_only_after_validating_invocation_and_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stale");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        new(&[
            path.display().to_string(),
            "--template".into(),
            "native".into(),
            "--horizon".into(),
            commit.into(),
        ])
        .unwrap();

        let hmod = build_in(&path).unwrap();
        assert!(hmod.is_file());

        // Invalid CLI option leaves the previous package untouched.
        assert!(
            build_options(&["--unknown".into()])
                .unwrap_err()
                .contains("--unknown")
        );
        assert!(hmod.is_file());

        // Malformed manifest leaves the previous package untouched.
        let manifest_path = path.join(MANIFEST);
        let good_manifest = std::fs::read_to_string(&manifest_path).unwrap();
        std::fs::write(&manifest_path, "id = [broken").unwrap();
        assert!(build_in(&path).is_err());
        assert!(hmod.is_file());
        std::fs::write(&manifest_path, &good_manifest).unwrap();

        // A failure after manifest validation removes the stale `.hmod`.
        std::fs::create_dir_all(path.join("assets/stale")).unwrap();
        std::fs::write(path.join("assets/stale/bad.bin"), b"MZ-not-an-asset").unwrap();
        assert!(
            build_in(&path)
                .unwrap_err()
                .contains("unsupported executable file")
        );
        assert!(!hmod.exists());
    }

    #[cfg(unix)]
    #[test]
    fn package_output_refuses_symlinks_without_modifying_targets() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("linked");
        new(&[
            path.display().to_string(),
            "--template".into(),
            "content".into(),
        ])
        .unwrap();

        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let sentinel = outside.join("linked.hmod");
        std::fs::write(&sentinel, b"keep").unwrap();

        // 1. Symlinked `target/` directory.
        symlink(&outside, path.join("target")).unwrap();
        let err = build_in(&path).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
        std::fs::remove_file(path.join("target")).unwrap();

        // 2. Symlinked `target/horizon-mod/` directory.
        std::fs::create_dir_all(path.join("target")).unwrap();
        symlink(&outside, path.join("target/horizon-mod")).unwrap();
        let err = build_in(&path).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
        std::fs::remove_file(path.join("target/horizon-mod")).unwrap();

        // 3. Symlinked `target/horizon-mod/<id>.hmod` output file.
        std::fs::create_dir_all(path.join("target/horizon-mod")).unwrap();
        let hmod_link = path.join("target/horizon-mod/linked.hmod");
        symlink(&sentinel, &hmod_link).unwrap();
        let err = build_in(&path).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(
            std::fs::symlink_metadata(&hmod_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
        std::fs::remove_file(&hmod_link).unwrap();

        // 4. Symlinked `target/horizon-mod/<id>.hmod.partial` staging file.
        let partial_link = path.join("target/horizon-mod/linked.hmod.partial");
        symlink(&sentinel, &partial_link).unwrap();
        let err = build_in(&path).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    }

    #[test]
    fn failed_build_removes_stale_package_and_reports_broken_reference() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("glowing-blocks");
        new(&[path.display().to_string()]).unwrap();
        let hmod = build_in(&path).unwrap();
        assert!(hmod.is_file());

        // Break the model's texture reference and rebuild: build must fail and delete the old hmod.
        std::fs::write(
            path.join("assets/glowing_blocks/models/block/glowing_amethyst.json"),
            r#"{"parent":"minecraft:block/cube_all","textures":{"all":"glowing_blocks:block/missing"}}"#,
        )
        .unwrap();
        let err = build_in(&path).unwrap_err();
        assert!(
            err.contains("assets/glowing_blocks/textures/block/missing.png"),
            "{err}"
        );
        assert!(
            !hmod.exists(),
            "failed build should remove stale {}",
            hmod.display()
        );
    }
}

#[cfg(test)]
mod wrapper_suffix_tests {
    #[test]
    fn compiler_names_keep_suffix_contract() {
        for (name, expected) in [
            ("diagnostic-rustc", true),
            ("xrustc", true),
            ("rustc", true),
            ("/path/to/rustc", true),
            ("rustc.exe", true),
            ("diagnostic-rustc.exe", true),
            ("rustc.custom", false),
            ("rustc-wrapper", false),
            ("cargo-horizon-mod", false),
            ("/rustc/tool", false),
        ] {
            assert_eq!(super::is_compiler_wrapper(name), expected, "{name}");
        }
    }
}
