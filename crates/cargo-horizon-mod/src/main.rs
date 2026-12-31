//! `cargo horizon-mod`: make Horizon content mods (`docs/modpacks.md`): blocks,
//! items, data and assets, no code. Code mods are native (docs/modding/src/how-to/native-mods.md).
//!
//! - `new <path> [--name "Name"]`: a content mod from the template; with
//!   `--template native|wasm [--horizon <build>]`, a code mod pinned to the current Nightly's
//!   SDK unless `--horizon` names another build (`nightly-<date>` or a sha), with that SDK fetched
//!   into `.horizon/sdk/` (`sdk_fetch.rs`).
//! - `update [--compatible-only] [--horizon <build>]`: compare and move this mod's SDK pins.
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
use horizon_mod_package::{Content, Manifest, Package, manifest::MANIFEST, sdk::Index};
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

const USAGE: &str = "\
usage: cargo horizon-mod <command>

  new <path> [--name \"Name\"] [--template content|native|wasm [--horizon <build>]]
  build [--wasm [--with <path>]...]
  run [--game <horizon-client>] [-- <game args>]
  check [--uses]
  check <file> [--kind <kind>] [--key <public key> --signature <file.minisig>] [--json]
  hooks <text> [--all]
  fits [<file.hmod>] [--build <name>]...
  update [--compatible-only] [--horizon <build>]
  sdk diff <build> <build>
  internals add <path>... [--kind <kind>]
  internals sync [--repo <path>]
  use-jar <path> [--take <prefix>]...
  wasm-std <out.wasm>
  registry build|review|check|list

The modding book: https://github.com/horizon-rust/horizon/blob/main/docs/modding/src/introduction.md
";

/// Whether `args` ask for the usage: `help` as the command, or `--help` or `-h` anywhere before
/// the arguments `run` passes to the game.
fn asks_for_help(args: &[String]) -> bool {
    args.first().is_some_and(|a| a == "help")
        || args
            .iter()
            .take_while(|a| *a != "--")
            .any(|a| a == "--help" || a == "-h")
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
    if asks_for_help(&args) {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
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
        _ => Err(USAGE.trim_end().into()),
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
    usage: "cargo horizon-mod update [--compatible-only] [--horizon <build>]",
    flags: &[
        cli::Flag::bool("--compatible-only"),
        cli::Flag::value("--horizon"),
    ],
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
    let root = Path::new(".");
    let strict = parsed.has("--compatible-only");
    // Use the very inventory that was compared, even if Nightly moves meanwhile.
    let index = match sdk_cmds::update_report(entry, root, horizon, strict)? {
        Some(index) => index,
        None if strict => return Err("Cannot verify API compatibility. SDK pins unchanged.".into()),
        None => {
            sdk_fetch::fetch_build(root, horizon.unwrap_or(horizon_release_sign::NIGHTLY))?.index
        }
    };
    move_pins(root, &index)?;
    println!("Run `cargo horizon-mod check`.");
    Ok(())
}

/// Makes the mod `args` asks for; a code mod's folder is returned, for its SDK to be fetched.
fn new(args: &[String]) -> Result<Option<PathBuf>, String> {
    new_from(args, &sdk_index)
}

/// [`new`] with the SDK a code mod is made for read by `sdk_index`.
fn new_from(
    args: &[String],
    sdk_index: &dyn Fn(Option<&str>) -> Result<Index, String>,
) -> Result<Option<PathBuf>, String> {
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
        Some(template @ ("native" | "wasm")) => {
            // Before the SDK is read, so a bad id asks no host for one.
            if id.len() > 64 {
                return Err(format!("mod id {id}: 64 characters at most"));
            }
            let index = sdk_index(parsed.value("--horizon"))?;
            (new_code(template == "native", &index, &fill)?, vec!["data"])
        }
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
        let build = if native { "build" } else { "build --wasm" };
        println!(
            "Created {} ({} mod id {id}). In that folder, run `cargo horizon-mod check` to validate the project \
             and fetch the SDK into .horizon/sdk/ if needed.\n\
             Run `cargo horizon-mod {build}` to make target/horizon-mod/{id}.hmod for sharing.",
            dir.display(),
            if native { "native" } else { "wasm" },
        );
        if native {
            println!(
                "Try it with `cargo horizon-mod run -- --resources PATH` in a scratch game.\n\
                 For a launcher instance, see https://github.com/horizon-rust/horizon/blob/main/docs/modding/src/start/first-mod.md#3-build-and-play"
            );
        }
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

/// FreeBSD 15.1 added `renameat2` to libc. Resolve it at run time so a binary still links and
/// starts on older releases; an absent symbol is reported as `ENOSYS` for the claim fallback.
#[cfg(target_os = "freebsd")]
fn renameat2_no_replace(from: &std::ffi::CStr, to: &std::ffi::CStr) -> std::io::Result<()> {
    type RenameAt2 = unsafe extern "C" fn(
        libc::c_int,
        *const libc::c_char,
        libc::c_int,
        *const libc::c_char,
        libc::c_uint,
    ) -> libc::c_int;
    // SAFETY: `dlsym` with `RTLD_DEFAULT` searches the loaded libc for the symbol.
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"renameat2".as_ptr()) };
    if symbol.is_null() {
        return Err(std::io::Error::from_raw_os_error(libc::ENOSYS));
    }
    // SAFETY: `dlsym` returned the address of `renameat2` from libc.
    let renameat2: RenameAt2 = unsafe { std::mem::transmute(symbol) };
    // SAFETY: both are valid NUL-terminated paths for the whole call.
    let done = unsafe {
        renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Moves the staged folder to `dir` without replacing anything that is there. Where the system has
/// a rename that refuses an existing name (Linux and FreeBSD `renameat2`, macOS `renamex_np`) that
/// is the publication. FreeBSD resolves `renameat2` at run time and uses the claim below on older
/// releases that do not export it. Elsewhere on Unix a rename replaces an empty folder, so `dir`
/// is claimed first with `create_dir` (which fails when the name is taken) and the rename only
/// replaces that claim, failing if anything was put in it meanwhile. On Windows `dir` is looked for
/// first: std's rename there replaces an existing empty folder too (Windows 10 1607+ on a file
/// system with POSIX rename semantics), so an empty folder made between the look and the rename
/// would be replaced; one with anything in it never is.
fn publish(staging: &Path, dir: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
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
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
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
    #[cfg(target_os = "freebsd")]
    let done = {
        renameat2_no_replace(from.as_c_str(), to.as_c_str())?;
        0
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

/// The SDK a code mod is made for: `--horizon`'s (a sha or a Nightly name), or the current
/// Nightly's, the build players have. Its game version, API and mixins revision are the mod's too,
/// whichever build this tool came from.
fn sdk_index(horizon: Option<&str>) -> Result<Index, String> {
    sdk_fetch::release_index(horizon.unwrap_or(horizon_release_sign::NIGHTLY))
}

/// Refuses an SDK whose pins a manifest can't carry: one of another content API line, which this
/// tool can't write or read, or one whose game version or mixins revision isn't one.
fn usable(index: &Index) -> Result<(), String> {
    let build = &index.build.commit;
    let (game, mixins) = (&index.build.game, &index.mixins.rev);
    let version = game.starts_with(|c: char| c.is_ascii_digit())
        && game
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !version {
        return Err(format!(
            "the SDK of build {build} names no Minecraft version: {game:?}"
        ));
    }
    if !horizon_mod_package::manifest::revision(mixins) {
        return Err(format!(
            "the SDK of build {build} names no mixins revision: {mixins:?}"
        ));
    }
    let (theirs, ours) = (&index.content_api, horizon_mod_package::manifest::API);
    if theirs == ours {
        return Ok(());
    }
    Err(format!(
        "the SDK of build {build} has mod API {theirs}, this cargo horizon-mod {ours}. Install that build's: \
         cargo install --locked --git https://github.com/horizon-rust/horizon --rev {build} cargo-horizon-mod"
    ))
}

/// Moves the mod's pins to the SDK `index` describes: a native mod's build, game version and mixins
/// revision, which belong together.
fn move_pins(dir: &Path, index: &Index) -> Result<(), String> {
    usable(index)?;
    let horizon = index.build.commit.as_str();
    let path = dir.join(MANIFEST);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let manifest = Manifest::parse(&text)?;
    let Some(native) = manifest.native.as_ref() else {
        // A wasm mod pins `[package.metadata.horizon] sdk`; `repin` moves it and drops the old SDK.
        sdk_fetch::repin(dir, horizon)?;
        println!("Pinned to Horizon {horizon}");
        return Ok(());
    };
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !manifest.internals.is_empty() {
        // arismoko/horizon#2593: these become the pinned catalogs with the mod's own modules applied.
        // An old build whose build data every host answers is gone, with none here that can be
        // used, doesn't hold the move back: nothing could verify its catalog. The declarations
        // follow the new catalog, uncompared, after the reason is shown once.
        let old = internals::load_old(dir, &native.horizon)?;
        let new = internals::load_target(dir, horizon)?;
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
    for (key, text) in [
        ("game", index.build.game.as_str()),
        ("horizon", horizon),
        ("mixins", &index.mixins.rev),
    ] {
        internals::set_string(doc["native"][key].as_value_mut().expect("native pin"), text);
    }
    let candidate = doc.to_string();
    // Before anything is written, so a refusal leaves the working manifest as it was.
    Manifest::parse(&candidate)?;
    internals::atomic_write_manifest(&path, candidate)?;
    sdk_fetch::drop_sdk(dir)?;
    println!("Pinned to Horizon {horizon}");
    Ok(())
}

/// The files of a flat code mod project, native or wasm, pinned to the build it is made for. Its
/// `Cargo.toml` names the SDK by path (`.horizon/sdk/api/crates/horizon-mod-api`); a native mod pins
/// its build in `[native] horizon`, a wasm mod in `[package.metadata.horizon] sdk`.
fn new_code(
    native: bool,
    index: &Index,
    fill: &dyn Fn(&str) -> String,
) -> Result<Vec<(String, String)>, String> {
    usable(index)?;
    let horizon = index.build.commit.as_str();
    let (manifest, metadata) = if native {
        let mut pins = toml_edit::Table::new();
        pins["game"] = toml_edit::value(&index.build.game);
        pins["horizon"] = toml_edit::value(horizon);
        pins["mixins"] = toml_edit::value(&index.mixins.rev);
        (
            format!(
                "{}\n[native]\n{pins}",
                include_str!("../template/native/horizon-mod.toml"),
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
        (
            "assets/{id}/lang/en_us.json",
            include_str!("../template/native/lang.json"),
        ),
        (MANIFEST, manifest.as_str()),
        (".gitignore", include_str!("../template/gitignore")),
    ]
    .map(|(file, text)| (fill(file), fill(text)))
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
mod tests;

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
