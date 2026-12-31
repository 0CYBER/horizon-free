//! `horizon-launcher <subcommand>`: the same steps as the window, from a terminal. Every
//! command goes through `backend`; this file only parses arguments and prints.
mod args;
mod content;
mod developer_builds;
mod instance;
mod instance_output;
mod mods;
mod native_build;
#[path = "cli_native_permission.rs"]
mod native_permission_impl;
mod play;
mod preferences;
mod progress;
mod reports;
mod settings_output;
mod system;
mod versions;

use args::*;
use instance_output::{instance_json, instance_line, total_line};
use native_permission_impl::{github_native, native_permission, registry_consent};
use progress::{native_progress, progress};
use settings_output::settings_json;
use system::{old_launcher_note, say_held};

#[cfg(test)]
use clap::Parser;
use horizon_launcher::account::{self, Accounts};
use horizon_launcher::backend::{self, InstallMode, Release};
use horizon_launcher::github_mods;
use horizon_launcher::held_update;
use horizon_launcher::i18n::{tr, trf};
use horizon_launcher::instances;
use horizon_launcher::loaders;
use horizon_launcher::native_mods;
use horizon_launcher::other_launchers;
use horizon_launcher::server_list;
use horizon_launcher::storage::Storage;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The CLI's definition, for the MCP tools generated from it (cli_tools.rs).
pub fn command() -> clap::Command {
    <Cli as clap::CommandFactory>::command()
}

/// The commands that exist for AI agents: hidden and refused while No AI is on. Every other
/// command stays: the launcher, packagers and scripts need them, and none drives the game.
pub const AI_COMMANDS: [&str; 2] = ["mcp", "agent-config"];

/// Whether this launch asked for a new window even though one is already open
/// (`--new-window`): recorded by `run` for the startup gate, which runs after
/// CLI dispatch has decided this is a desktop launch.
static NEW_WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn new_window_requested() -> bool {
    NEW_WINDOW.load(std::sync::atomic::Ordering::Relaxed)
}

/// The keys `settings` sets.
const SETTING_KEYS: [&str; 14] = [
    "selected-version",
    "minecraft-dir",
    "server-dir",
    "install-new-versions",
    "prune-old-versions",
    "keep-versions",
    "game-architecture",
    "proxy",
    "custom-cert-path",
    "while-playing",
    "language",
    "accent",
    "background",
    "cache-limit-gib",
];

fn on_off(value: &str) -> Result<bool, String> {
    match value {
        "on" | "true" => Ok(true),
        "off" | "false" => Ok(false),
        _ => Err(format!("{value}: say on or off")),
    }
}

fn set_setting(s: &mut backend::Settings, key: &str, value: &str) -> Result<(), String> {
    // One trim for every branch, as the GUI's setters and the value parsers
    // do: a whitespace-only proxy clears the setting (not `Some("")`), a
    // padded `default` still resets, and padded numbers/`on` parse.
    let value = value.trim();
    let folder =
        |value: &str| (!value.is_empty() && value != "default").then(|| PathBuf::from(value));
    match key {
        "minecraft-dir" => s.minecraft_dir = folder(value),
        "server-dir" => s.server_dir = folder(value),
        "install-new-versions" => s.install_new_versions = Some(on_off(value)?),
        "prune-old-versions" => s.prune_old_versions = Some(on_off(value)?),
        "keep-versions" => {
            s.keep_versions = match value {
                "default" => None,
                n => Some(
                    n.parse::<usize>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| format!("{value}: say a number from 1, or default"))?,
                ),
            }
        }
        "game-architecture" => {
            let choice = backend::GameArchitecture::parse(value).ok_or_else(|| {
                tr("Say auto, x64 or arm64 for the game architecture.").to_string()
            })?;
            if choice != backend::GameArchitecture::Auto && !backend::can_choose_game_architecture()
            {
                return Err(
                    tr("Manual game architectures are available on Windows ARM only.").into(),
                );
            }
            s.game_architecture = choice;
        }
        "while-playing" => {
            s.while_playing = backend::WhilePlaying::parse(value)
                .ok_or_else(|| format!("{value}: say stay, minimize or hide"))?
        }
        "accent" => {
            use horizon_launcher::themes::Accent;
            s.accent = Accent::parse(value).ok_or_else(|| {
                let names: Vec<_> = Accent::ALL.iter().map(|a| a.name()).collect();
                format!(
                    "{value}: say {}, a colour like #2563eb or a hue in degrees (0 to 360)",
                    names.join(", ")
                )
            })?
        }
        "background" => {
            s.background = match value.trim() {
                "default" | "" => None,
                file => Some(horizon_launcher::themes::keep_background(
                    &backend::data_dir(),
                    std::path::Path::new(file),
                )?),
            }
        }
        "language" => {
            use horizon_launcher::i18n::Language;
            s.language = match value.trim() {
                "system" | "default" => None,
                code => Some(Language::parse(code).ok_or_else(|| {
                    trf(
                        "{value}: say system or a language code such as en, fr or de",
                        &[("value", value)],
                    )
                })?),
            }
        }
        "cache-limit-gib" => {
            s.cache_limit_gib = match value {
                "default" => None,
                n => Some(
                    n.parse::<u64>()
                        .ok()
                        .filter(|n| matches!(n, 0 | 10 | 25 | 50 | 100))
                        .ok_or_else(|| {
                            tr("Enter a cache limit in GiB; 0 disables automatic cleanup.")
                                .to_string()
                        })?,
                ),
            };
        }
        "proxy" => {
            if value == "default" || value.is_empty() {
                s.proxy = None;
            } else if let Some(why) = horizon_launcher::proxy::refuse(value) {
                return Err(why);
            } else {
                s.proxy = Some(value.trim().to_string());
            }
        }
        "custom-cert-path" => {
            if value == "default" || value.is_empty() {
                s.custom_cert_path = None;
            } else {
                horizon_launcher::proxy::validate_cert_file(value)?;
                s.custom_cert_path = Some(value.to_string());
            }
        }
        _ => return Err(format!("No setting {key}.")),
    }
    Ok(())
}

fn reject_native_build_json_diagnostics(
    as_json: bool,
    timings: bool,
    verbose: bool,
) -> Result<(), String> {
    if as_json && (timings || verbose) {
        return Err(tr("--timings and --verbose cannot be used with --json.").into());
    }
    Ok(())
}

fn validate_cli(cli: &Cli) -> Result<(), String> {
    if let Some(Cmd::NativeBuild {
        timings, verbose, ..
    }) = &cli.command
    {
        reject_native_build_json_diagnostics(cli.json, *timings, *verbose)?;
    }
    Ok(())
}

/// Runs a subcommand and returns the exit code, or None when the window should open.
pub fn run() -> Option<i32> {
    use clap::FromArgMatches;
    let no_ai = backend::no_ai();
    let mut definition = command();
    if no_ai {
        // Hidden from the help too; a call still gets the refusal below.
        for name in AI_COMMANDS {
            definition = definition.mut_subcommand(name, |c| c.hide(true));
        }
    }
    let cli = definition
        .try_get_matches()
        .and_then(|matches| Cli::from_arg_matches(&matches))
        .unwrap_or_else(|e| {
            crate::startup::cleanup_updates();
            e.exit()
        });
    if let Err(e) = validate_cli(&cli) {
        crate::startup::cleanup_updates();
        eprintln!("error: {e}");
        return Some(1);
    }
    if cli.new_window && cli.command.is_none() {
        NEW_WINDOW.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let command = cli.command?;
    // A command may return or exec before background work finishes; only the GUI defers this.
    crate::startup::cleanup_updates();
    // Never log arguments (paths, credentials, etc.) or account activity.
    let step = match command {
        Cmd::Install { .. } => Some("CLI install"),
        Cmd::ImportBuild { .. } => Some("CLI import build"),
        Cmd::Remove { .. } => Some("CLI remove"),
        Cmd::Prepare { .. } => Some("CLI prepare"),
        Cmd::Play { .. } => Some("CLI play"),
        Cmd::Update { .. } => Some("CLI update"),
        _ => None,
    };
    if let Some(step) = step {
        horizon_launcher::launcher_log::start();
        horizon_launcher::launcher_log::info(step);
    }
    // Displaying or editing preferences must let the command handle settings read errors.
    // Selecting a version still needs the instance migration, like other instance commands.
    let settings_only = match &command {
        Cmd::Settings { key, .. } => key.as_deref() != Some("selected-version"),
        Cmd::GameArgs { .. } => true,
        _ => false,
    };
    if !settings_only {
        // Retire the old permission format for launchers sharing this home.
        let _ = horizon_launcher::native_status::migrate_native_consents_on_disk();
    }
    held_update::finish_started();
    let migration = if settings_only {
        Ok(())
    } else {
        instances::absorb_held_selection()
    };
    let result = migration.and_then(|()| match command {
        Cmd::Mcp | Cmd::AgentConfig { .. } if no_ai => Err(horizon_platform::no_ai::REFUSAL.into()),
        Cmd::Mcp => crate::mcp::serve().map(|()| 0),
        command => {
            let result = execute(command, cli.json);
            // A game it started has ended (attached) or none did (an error): a session file it
            // didn't read goes now.
            account::discard_unread_sessions();
            result
        }
    });
    if let Some(step) = step {
        horizon_launcher::launcher_log::outcome(step, matches!(result, Ok(0)));
    }
    Some(match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    })
}

fn json(value: serde_json::Value) {
    println!("{}", serde_json::to_string_pretty(&value).unwrap());
}

/// Runs a game process in this terminal and reports how it ended.
fn attached(cmd: Command) -> Result<i32, String> {
    attached_with_recheck(cmd, None)
}

/// [`attached`], rechecking `recheck`'s ownership on a thread once the game spawned (the
/// thread runs beside the wait): a game that played on its kept answer is asked about again
/// while it runs, and a start that never spawned asks nothing.
fn attached_with_recheck(cmd: Command, recheck: Option<String>) -> Result<i32, String> {
    let (mut cmd, mut runtime) = backend::prepare_command(cmd)?;
    if let Some(warning) = runtime.warning.take() {
        eprintln!("warning: {warning}");
    }
    let mut child = backend::starting(&mut cmd, |cmd| {
        backend::spawn_attached(cmd)
            .map_err(|e| format!("Could not start {:?}: {e}", cmd.get_program()))
    })?;
    let recheck_thread = recheck.map(|uuid| {
        std::thread::spawn(move || {
            let _ = account::session::recheck_with_progress(&uuid, &|_| {});
        })
    });
    let status = child
        .wait()
        .map_err(|e| format!("Could not start {:?}: {e}", cmd.get_program()));
    // Joined before returning: a game that exits at once must not let this
    // process end before the recheck has saved its answer (a fresh "no"
    // blocks the next Play); a long game leaves the thread long done, so
    // the join is immediate then.
    if let Some(thread) = recheck_thread {
        let _ = thread.join();
    }
    let status = status?;
    #[cfg(unix)]
    {
        horizon_launcher::process::supervisor::exit_code(status).map_err(|error| error.to_string())
    }
    #[cfg(not(unix))]
    {
        status.code().ok_or_else(|| format!("Exited with {status}"))
    }
}

fn release_json(r: &Release) -> serde_json::Value {
    serde_json::json!({
        "tag": r.tag, "name": r.name, "date": r.date, "prerelease": r.prerelease,
        "available_here": r.asset.is_some(), "installed": backend::installed().contains(&r.tag),
    })
}

fn execute(command: Cmd, as_json: bool) -> Result<i32, String> {
    if matches!(command, Cmd::Versions { .. } | Cmd::Update { .. }) {
        for (tag, from) in backend::reuse_prepared_everywhere() {
            if !as_json {
                eprintln!("Prepared {tag} with the resources of {from}.");
            }
        }
    }
    match command {
        Cmd::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut self::command(),
                "horizon-launcher",
                &mut std::io::stdout(),
            );
        }
        Cmd::Versions { installed: true } => versions::installed(as_json)?,
        Cmd::Versions { installed: false } => versions::available(as_json)?,
        Cmd::Install { tag, download_only } => versions::install(tag, download_only, as_json)?,
        Cmd::Storage { clear } => preferences::storage(clear)?,
        Cmd::NativeLock {
            folder,
            update_lock,
        } => native_mods::registry_lock(&folder, update_lock)?,
        Cmd::NativeBuild {
            sync_internals,
            catalog,
            catalog_output,
            folder,
            server_output,
            allow_jar_downloads,
            instance,
            version,
            update,
            trust_native_code,
            profile,
            mixins_from_source,
            back_up_worlds,
            timings,
            verbose,
        } => native_build::run(
            native_build::Options {
                sync_internals,
                catalog,
                catalog_output,
                folder,
                server_output,
                allow_jar_downloads,
                instance,
                version,
                update,
                trust_native_code,
                profile,
                mixins_from_source,
                back_up_worlds,
                timings,
                verbose,
            },
            as_json,
        )?,
        Cmd::DeveloperInstall(args) => developer_builds::install(args, as_json)?,
        Cmd::Remove { tag } => {
            backend::remove_version(&tag)?;
            println!("Removed {tag}.");
        }
        Cmd::ImportBuild {
            path,
            version,
            trust_unsigned,
        } => developer_builds::import(&path, version.as_deref(), trust_unsigned, as_json)?,
        Cmd::Prepare {
            minecraft,
            download,
            version,
        } => return play::prepare(minecraft, download, version),
        Cmd::Play {
            allow_jar_downloads,
            version,
            instance,
            world,
            creative,
            join,
            server,
            arg,
            account,
        } => {
            return play::run(play::Options {
                allow_jar_downloads,
                version,
                instance,
                world,
                creative,
                join,
                server,
                arg,
                account,
            })
        }
        Cmd::Server {
            dir,
            version,
            accept_eula,
            allow_jar_downloads,
        } => return play::server(dir, version, accept_eula, allow_jar_downloads),
        Cmd::Notes { tag } => versions::notes(tag, as_json)?,
        Cmd::Account { action } => {
            system::account_command(action.unwrap_or(AccountCmd::List), as_json)?
        }
        Cmd::Data { action } => system::data(action.unwrap_or(DataCmd::Status), as_json)?,
        Cmd::Benchmark { repeats } => {
            let path = crate::perf::benchmark(repeats.max(1))?;
            if as_json {
                json(serde_json::json!({ "report": path }));
            } else {
                println!("{}", path.display());
            }
        }
        Cmd::Links => {
            let links = backend::links();
            if as_json {
                json(serde_json::to_value(&links).unwrap());
            } else {
                for (name, url) in [
                    ("Website", &links.website),
                    ("Documentation", &links.docs),
                    ("Discord", &links.discord),
                    ("Sponsor", &links.sponsor),
                ] {
                    println!("{name:<8} {}", if url.is_empty() { "(none)" } else { url });
                }
            }
        }
        Cmd::NoAi { state } => preferences::no_ai(state, as_json)?,
        Cmd::AgentConfig { test: true, .. } => {
            let tools = horizon_launcher::agents::self_test(&backend::update_target())?;
            if as_json {
                json(serde_json::json!({ "answered": true, "tools": tools }));
            } else {
                println!("The MCP server answered with {tools} tools.");
            }
        }
        Cmd::AgentConfig { client, .. } => {
            use horizon_launcher::agents;
            let exe = &backend::update_target();
            if as_json {
                let mut all = agents::json(exe);
                if let Some(id) = &client {
                    all["clients"] = all["clients"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|c| c["id"] == id.as_str())
                        .cloned()
                        .collect();
                }
                json(all);
                return Ok(0);
            }
            for c in agents::clients(exe)
                .iter()
                .filter(|c| client.as_ref().is_none_or(|id| id == c.id))
            {
                println!("{}", c.name);
                if let Some(line) = c.add_line() {
                    println!("  Add it with:  {line}");
                }
                println!("  Or put this in {}:", c.file);
                for line in c.config.lines() {
                    println!("    {line}");
                }
                println!();
            }
            println!("Then ask your agent to say hello: it can call the links tool, or play.");
        }
        Cmd::Settings { key, value } => preferences::settings(key, value, as_json)?,
        Cmd::GameArgs { args } => preferences::game_args(args, as_json)?,
        Cmd::ShareLog { instance } => reports::share(instance, as_json)?,
        Cmd::UnshareLog { shared } => reports::unshare(shared)?,
        Cmd::Logs {
            lines,
            crash,
            launcher,
        } => reports::logs(lines, crash, launcher, as_json)?,
        Cmd::Update { check } => system::update(check, as_json)?,
        Cmd::DistReset => {
            eprintln!(
                "Dropping Horizon's saved update lists: the launcher accepts the lists its hosts \
                serve now, even ones older than those it had."
            );
            horizon_launcher::dist::reset()?;
            horizon_launcher::dist::refresh()?.snapshot.releases()?;
            println!("Horizon's update lists were fetched again.");
        }
        Cmd::BugReport { text, log } => reports::bug_report(text, log, as_json)?,
        Cmd::DesktopEntry { remove } => {
            backend::Settings::set_desktop_entry(!remove)?;
            if remove {
                horizon_launcher::desktop::remove()?;
                println!("Removed Horizon from the applications menu.");
            } else {
                horizon_launcher::desktop::install(backend::exe_path())?;
                println!("Horizon is in the applications menu.");
            }
        }
        Cmd::CliPath { remove } => {
            backend::Settings::set_cli_path(!remove)?;
            if remove {
                horizon_launcher::cli_path::remove()?;
                println!("{}", tr("Removed Horizon's command line tool."));
            } else {
                let installed = horizon_launcher::cli_path::install(backend::exe_path())?;
                println!(
                    "{}",
                    trf(
                        "Linked {path}.",
                        &[("path", &installed.link.display().to_string())]
                    )
                );
                if installed.startup.is_some() {
                    println!("{}", tr("Open a new Terminal to use it."));
                }
            }
        }
        Cmd::Worlds { action } => content::worlds(
            action.unwrap_or(WorldsCmd::List { instance: None }),
            as_json,
        )?,
        Cmd::Packs { action } => content::game_packs(
            action.unwrap_or(PacksCmd::List {
                kind: None,
                instance: None,
            }),
            as_json,
        )?,
        Cmd::Screenshots { action } => content::screenshots(
            action.unwrap_or(ScreenshotsCmd::List { instance: None }),
            as_json,
        )?,
        Cmd::Multiplayer { action } => content::multiplayer(
            action.unwrap_or(MultiplayerCmd::List { instance: None }),
            as_json,
        )?,
        Cmd::Instance { action } => instance::run(action.unwrap_or(InstanceCmd::List), as_json)?,
        Cmd::Modpack { action } => {
            return content::modpack(action.unwrap_or(ModpackCmd::List), as_json)
        }
        Cmd::Mods { action } => {
            mods::run(action.unwrap_or(ModsCmd::List { instance: None }), as_json)?
        }
        Cmd::Servers { action } => system::servers(action.unwrap_or(ServersCmd::List), as_json)?,
        Cmd::Rust { action } => system::rust(action.unwrap_or(RustCmd::Status), as_json)?,
        Cmd::Java { action } => system::java(action.unwrap_or(JavaCmd::List), as_json)?,
        Cmd::Mcp => unreachable!(),
    }
    Ok(0)
}

#[cfg(test)]
#[path = "cli_catalog_tests.rs"]
mod catalog_tests;
#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod tests;
