//! `horizon-server`: host a Horizon server (docs/server.md). It keeps the server's settings in `server.toml`,
//! runs the game headless as the engine, and manages the vanilla files around it.

mod admin;
mod api;
mod backup;
mod cli;
mod console;
mod discord;
mod engine;
mod events;
mod hooks;
mod http;
mod import_resources;
mod init;
mod lists;
mod management;
mod management_methods;
mod management_schema;
mod management_tls;
mod mcp;
mod panel;
mod permissions;
mod process;
mod proxy;
mod prune;
mod query;
mod rcon;
#[cfg(test)]
mod reference;
mod service;
mod settings;
mod signals;
mod supervisor;
mod update;
mod websocket;

use horizon_server_launch::config;

use std::{path::PathBuf, process::ExitCode};

/// This release's version: release.yml builds it with `HORIZON_VERSION` from the tag
/// (docs/versioning.md); a build from source says Cargo.toml's.
const VERSION: &str = match option_env!("HORIZON_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};

const HELP: &str = "\
horizon-server: host a Horizon (Minecraft Java Edition 26.4.1) server

Usage: horizon-server [--dir DIR] [--backups-path DIR] <command>

  init        Set up a server here: the EULA, the world, the port, who may join (asks, or takes flags:
              --eula --world NAME --seed SEED --level-type ID --generator-settings JSON|@FILE --port N
              --whitelist/--no-whitelist --player NAME... --op NAME --offline --yes)
  run         Run the server in the foreground; type console commands, Ctrl-C stops it cleanly. It
              restarts the game if it crashes.
  start       Run the server in the background, or resume a stopped supervisor (output goes to logs/supervisor.log)
  stop, restart
  status [--json]
              Up or not, TPS, MSPT, players, RAM and CPU
  cmd COMMAND...
              Run a console command on the running server and print what it answers
  report [SECONDS] [--no-samples]
              Record a performance capture for SECONDS (default 60) into reports/profile-<time>Z.hzperf
              (no player data); prints its path and where to open it
  logs [-f] [-n N]
              The last N lines of the log (default 50); -f follows it
  console     Attach to the running server: its log as it happens, TPS, MSPT, players and RAM at the
              top, and a command line for console commands; Ctrl-D detaches
  mcp         An MCP server on stdin and stdout, for an AI agent to run and moderate the server
              (players, kick, ban, whitelist, logs, events, backups, settings, restart...)
  backup [NAME]
              Zip the world and the settings into the backups folder ([backups] path; backups/
              by default; a running server saves first and stays up)
  backups [--json]
              List the backups
  restore BACKUP [--dimension ID] [--yes]
              Put a backup's world in place (the current one is kept in the backups folder); a
              running server restarts with it. --dimension (like minecraft:the_nether) brings back
              only that dimension and leaves the rest of the world as it is
  convert [--world PATH] --into native|anvil [--verify] [--keep-staging]
              Experimental: convert the stopped server's world (or PATH) between Anvil and native
              chunk storage using the server's configured game binary and resources; keeps backups
  service install|uninstall|print [--system]
              Start the server at boot or login: a systemd unit on Linux (--system: for every user,
              with sudo), a launchd agent on macOS, a task at logon on Windows
  panel       A one-time login link for the web panel ([panel] in server.toml; 127.0.0.1:8130 by
              default)
  update [--check [--json]] [--version TAG] [--timeout SECONDS]
              Install the newest release in Horizon's signed list, back up the world and restart on
              it; goes back by itself if the game isn't up within the timeout (300 s).
              --archive FILE --version NAME installs an archive you have, unverified
  rollback    Back to the release used before the update
  permissions review
              List mod web destinations, inactive decisions and the selected engine fingerprint.
              With no [mod_http] requests, startup and review need no owner profile.
              If HOME is the server folder, set HORIZON_SERVER_PERMISSIONS_HOME to a private
              directory outside it for the supervisor and owner commands.
  permissions allow|deny REQUEST
              Decide one mod HTTP request. Restart a running engine to apply changes.
  permissions revoke REQUEST
              Remove the saved decision and review keys for this request, even for an older
              engine. Restart a running engine to apply changes.
  permissions delegate NAME REQUEST
              Issue a private review key for this request in the local panel. A new key for
              that name replaces the old one. Keep keys private and out of server logs.
              Exclude /api/v1/panel/mod-permissions from any reverse proxy.
  permissions withdraw NAME
              Revoke the named panel key immediately. This leaves its past decisions in place.
  config [--json]
              The settings in server.toml
  config set KEY=VALUE... [--json]
              Change settings (for example world.difficulty=hard server.max_players=10), checked first;
              a running server takes the difficulty, default game mode, whitelist, message of the day,
              player limit, view distance, simulation distance and the backup and update settings at
              once, the rest at its next start
  import FILE Write server.toml from a vanilla server.properties
  import-resources DIR
              Copy game files prepared elsewhere (by the launcher or horizon-prepare) into place, after
              checking they are complete and for this Minecraft version; the old copy stays on failure
  op NAME, deop NAME
  whitelist on|off|list, whitelist add|remove NAME
              Who may join (on the running server, or in the files when it is stopped)
  players [--json]
              Who is online, the operators, the whitelist and the bans
  kick NAME [REASON], ban NAME [REASON], pardon NAME, ban-ip ADDRESS|NAME [REASON], pardon-ip ADDRESS
              Moderate the running server, or edit ban files while it is stopped

  --dir DIR   The server folder (default: the current folder)
  --backups-path DIR
              Override [backups] path for this run (also HORIZON_BACKUPS_PATH); relative to the
              server folder or absolute

Settings live in server.toml; the server writes server.properties from it before every start.
";

/// Options before the raw console command of `cmd`; other subcommands keep
/// their existing global-option placement (including `run --dir DIR`).
fn global_flag_index(args: &[String], flag: &str) -> Option<usize> {
    let (mut at, mut found, mut cmd) = (0, None, false);
    while let Some(word) = args.get(at) {
        match word.as_str() {
            "--dir" | "--backups-path" => {
                if word == flag && found.is_none() {
                    found = Some(at);
                }
                at += 2; // The following word is this option's value, not another option.
            }
            "cmd" if !cmd => {
                cmd = true;
                at += 1;
            }
            _ => break, // The first console word starts the raw command; don't scan its payload.
        }
    }
    if cmd {
        found
    } else {
        args.iter().position(|a| a == flag)
    }
}

fn global_options(args: &mut Vec<String>) -> Result<(PathBuf, Option<String>), &'static str> {
    let mut dir = PathBuf::from(".");
    if let Some(i) = global_flag_index(args, "--dir") {
        if i + 1 >= args.len() {
            return Err("--dir needs a folder");
        }
        dir = PathBuf::from(args.remove(i + 1));
        args.remove(i);
    }
    let mut backups_path = None;
    if let Some(i) = global_flag_index(args, "--backups-path") {
        if i + 1 >= args.len() {
            return Err("--backups-path needs a folder");
        }
        let path = args.remove(i + 1);
        args.remove(i);
        if path.trim().is_empty() {
            return Err("--backups-path needs a folder");
        }
        backups_path = Some(path);
    }
    Ok((dir, backups_path))
}

/// Run the server CLI with the process's arguments.
pub fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let (dir, backups_path) = match global_options(&mut args) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("horizon-server: {e}");
            return ExitCode::from(2);
        }
    };
    if let Some(path) = backups_path {
        backup::set_path_override(path);
    }
    let result = match args.first().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => {
            print!("{HELP}");
            Ok(())
        }
        Some("version" | "-V" | "--version") => {
            println!("horizon-server {VERSION}");
            Ok(())
        }
        Some("init") => init_answers(&args[1..]).and_then(|a| init::run(&dir, a)),
        Some("run") => {
            let done = supervisor::run(&dir);
            signals::stopped();
            done
        }
        Some("start") => cli::start(&dir),
        Some("stop") => cli::stop(&dir, false),
        Some("restart") => cli::stop(&dir, true),
        Some("status") => cli::status(&dir, args[1..].iter().any(|a| a == "--json")),
        Some("cmd") => cli::command(&dir, &args[1..]),
        Some("report") => cli::report(&dir, &args[1..]),
        Some("logs") => logs(&dir, &args[1..]),
        Some("console") => console::run(&dir),
        Some("mcp") => mcp::serve(&dir),
        Some("panel") => cli::panel(&dir),
        Some("permissions") => permissions::command(&dir, &args[1..]),
        Some("backup") => cli::backup(&dir, args.get(1).map(String::as_str)),
        Some("backups") => cli::backups(&dir, args[1..].iter().any(|a| a == "--json")),
        Some("service") => service::command(&dir, &args[1..]),
        Some("restore") => match args.get(1) {
            Some(name) => {
                let rest = &args[2..];
                match rest.iter().position(|a| a == "--dimension") {
                    Some(i) if i + 1 >= rest.len() => {
                        Err("--dimension needs an id (like minecraft:the_nether)".into())
                    }
                    found => cli::restore(
                        &dir,
                        name,
                        found.map(|i| rest[i + 1].as_str()),
                        rest.iter().any(|a| a == "--yes"),
                    ),
                }
            }
            None => Err("restore needs a backup (`horizon-server backups` lists them)".into()),
        },
        Some("convert") => cli::convert(&dir, &args[1..]),
        Some("import-resources") => import_resources::command(&dir, &args[1..]),
        Some("import") => import(&dir, &args[1..]),
        Some("config") => settings::command(&dir, &args[1..]),
        Some("update") => update::command(&dir, &args[1..]),
        Some("rollback") => update::rollback(&dir, &args[1..]),
        Some(command @ ("op" | "deop" | "whitelist")) => lists::run(&dir, command, &args[1..]),
        Some("players") => cli::players(&dir, args[1..].iter().any(|a| a == "--json")),
        Some(command @ ("kick" | "ban" | "pardon" | "ban-ip" | "pardon-ip")) => {
            cli::moderate(&dir, command, &args[1..])
        }
        Some(other) => Err(format!(
            "unknown command {other}; `horizon-server help` lists them"
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("horizon-server: {e}");
            ExitCode::FAILURE
        }
    }
}

fn logs(dir: &std::path::Path, args: &[String]) -> Result<(), String> {
    let mut follow = false;
    let mut count = 50;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-f" | "--follow" => follow = true,
            "-n" => {
                count = it
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("-n needs a number of lines")?;
            }
            other => return Err(format!("logs: unknown option {other}")),
        }
    }
    cli::logs(dir, follow, count)
}

fn init_answers(args: &[String]) -> Result<init::Answers, String> {
    let mut answers = init::Answers::from_env()?;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "--eula" => answers.eula = true,
            "--yes" | "-y" => answers.yes = true,
            "--world" => answers.world = Some(value(arg)?),
            "--seed" => answers.seed = Some(value(arg)?),
            "--level-type" => answers.level_type = Some(value(arg)?),
            // Inline JSON, or `@FILE` for the JSON in a file.
            "--generator-settings" => {
                let given = value(arg)?;
                answers.generator_settings = Some(match given.strip_prefix('@') {
                    Some(file) => std::fs::read_to_string(file)
                        .map(|json| json.trim().to_owned())
                        .map_err(|e| format!("--generator-settings {given}: {e}"))?,
                    None => given,
                });
            }
            "--port" => {
                answers.port = Some(
                    value(arg)?
                        .parse()
                        .map_err(|_| "--port needs a number from 1 to 65535")?,
                );
            }
            "--whitelist" => answers.whitelist = Some(true),
            "--no-whitelist" => answers.whitelist = Some(false),
            "--player" => answers.players.push(value(arg)?),
            "--op" => answers.op = Some(value(arg)?),
            "--offline" => answers.online = Some(false),
            other => return Err(format!("init: unknown option {other}")),
        }
    }
    Ok(answers)
}

fn import(dir: &std::path::Path, args: &[String]) -> Result<(), String> {
    let [source] = args else {
        return Err("import needs the server.properties to read".into());
    };
    let target = dir.join(config::FILE);
    if target.exists() {
        return Err(format!(
            "{} already exists; move it away first",
            target.display()
        ));
    }
    let cfg = config::Config::import(&config::read_properties(std::path::Path::new(source))?)?;
    std::fs::write(&target, config::render(&cfg)).map_err(|e| e.to_string())?;
    println!("Wrote {}", target.display());
    Ok(())
}

#[cfg(test)]
mod global_options_tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    fn assert_options(args: &[&str], dir: &str, backup: Option<&str>, remaining: &[&str]) {
        let mut actual = words(args);
        let (actual_dir, actual_backup) = global_options(&mut actual).unwrap();
        assert_eq!(actual_dir, PathBuf::from(dir), "{args:?}");
        assert_eq!(actual_backup.as_deref(), backup, "{args:?}");
        assert_eq!(actual, words(remaining), "{args:?}");
    }

    #[test]
    fn cmd_payload_dir_is_not_a_server_option() {
        for args in [
            &["cmd", "say", "use", "--dir", "staging"][..],
            &["cmd", "say", "--dir"],
            &["cmd", "/say", "--dir", "staging"],
            &["cmd", "cmd", "--dir", "staging"],
        ] {
            assert_options(args, ".", None, args);
        }
    }

    #[test]
    fn cmd_payload_backup_path_is_not_a_server_option() {
        for args in [
            &["cmd", "say", "--backups-path"][..],
            &["cmd", "say", "use", "--backups-path", "old"],
            &["cmd", "say", "--dir", "staging", "--backups-path", "old"],
        ] {
            assert_options(args, ".", None, args);
        }
    }

    #[test]
    fn cmd_payload_flags_are_preserved_after_real_options() {
        assert_options(
            &[
                "--dir",
                "prod",
                "cmd",
                "say",
                "use",
                "--backups-path",
                "old",
            ],
            "prod",
            None,
            &["cmd", "say", "use", "--backups-path", "old"],
        );
        assert_options(
            &["--backups-path", "saved", "cmd", "say", "--dir", "staging"],
            ".",
            Some("saved"),
            &["cmd", "say", "--dir", "staging"],
        );
        assert_options(
            &[
                "cmd",
                "--dir",
                "prod",
                "--backups-path",
                "saved",
                "say",
                "--dir",
                "staging",
                "--backups-path",
                "old",
            ],
            "prod",
            Some("saved"),
            &["cmd", "say", "--dir", "staging", "--backups-path", "old"],
        );
    }

    #[test]
    fn cmd_as_an_option_value_is_not_the_subcommand() {
        assert_options(
            &["--dir", "cmd", "cmd", "say", "--backups-path", "old"],
            "cmd",
            None,
            &["cmd", "say", "--backups-path", "old"],
        );
        assert_options(
            &["--backups-path", "cmd", "cmd", "say", "--dir", "staging"],
            ".",
            Some("cmd"),
            &["cmd", "say", "--dir", "staging"],
        );
    }

    #[test]
    fn cmd_option_values_that_look_like_flags_stay_values() {
        assert_options(
            &["--backups-path", "--dir", "cmd", "list"],
            ".",
            Some("--dir"),
            &["cmd", "list"],
        );
        assert_options(
            &["cmd", "--dir", "--backups-path", "say", "text"],
            "--backups-path",
            None,
            &["cmd", "say", "text"],
        );
        assert_options(
            &[
                "--backups-path",
                "--dir",
                "--dir",
                "prod",
                "cmd",
                "say",
                "--backups-path",
                "old",
            ],
            "prod",
            Some("--dir"),
            &["cmd", "say", "--backups-path", "old"],
        );
        assert_options(
            &[
                "cmd",
                "--backups-path",
                "my backups",
                "--dir",
                "my server",
                "say",
                "--dir",
            ],
            "my server",
            Some("my backups"),
            &["cmd", "say", "--dir"],
        );
    }

    #[test]
    fn existing_global_options_and_quoted_command_work() {
        assert_options(&["run", "--dir", "staging"], "staging", None, &["run"]);
        assert_options(
            &[
                "restore",
                "world.zip",
                "--backups-path",
                "saved",
                "--dir",
                "prod",
                "--yes",
            ],
            "prod",
            Some("saved"),
            &["restore", "world.zip", "--yes"],
        );
        assert_options(
            &["--dir", "staging", "cmd", "say", "hello"],
            "staging",
            None,
            &["cmd", "say", "hello"],
        );
        assert_options(
            &["cmd", "--dir", "staging", "list"],
            "staging",
            None,
            &["cmd", "list"],
        );
        assert_options(
            &["--backups-path", "saved", "cmd", "--dir", "staging", "list"],
            "staging",
            Some("saved"),
            &["cmd", "list"],
        );
        assert_options(
            &["cmd", "--backups-path", "saved", "--dir", "staging", "list"],
            "staging",
            Some("saved"),
            &["cmd", "list"],
        );
        assert_options(
            &["cmd", "say use --dir staging --backups-path old"],
            ".",
            None,
            &["cmd", "say use --dir staging --backups-path old"],
        );
        assert_options(&["cmd"], ".", None, &["cmd"]);
        assert_options(&[], ".", None, &[]);
    }

    #[test]
    fn real_options_still_report_missing_values() {
        for (args, expected) in [
            (&["--dir"][..], "--dir needs a folder"),
            (&["run", "--dir"], "--dir needs a folder"),
            (&["cmd", "--dir"], "--dir needs a folder"),
            (&["--backups-path"], "--backups-path needs a folder"),
            (&["cmd", "--backups-path"], "--backups-path needs a folder"),
            (
                &["cmd", "--backups-path", " "],
                "--backups-path needs a folder",
            ),
        ] {
            assert_eq!(
                global_options(&mut words(args)).unwrap_err(),
                expected,
                "{args:?}"
            );
        }
    }
}
