//! The commands that manage a server in the background (docs/server.md, section 5): `start`, `stop`,
//! `restart`, `status`, `cmd`, `report` and `logs`. They talk to the running supervisor through the control API.

use crate::{api::Client, backup, signals, supervisor};
use horizon_server_launch::config;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// How long `start` waits for the game's `Done`, and `stop` for the server to end.
const START_TIMEOUT: Duration = Duration::from_secs(300);
const STOP_TIMEOUT: Duration = Duration::from_secs(180);

fn running(dir: &Path) -> Result<Client, String> {
    Client::open(dir)?.ok_or_else(|| format!("no server is running in {}", dir.display()))
}

/// `cmd`, `kick` and `report` need the game itself. A supervisor that is up while the
/// game is stopped (`stop` from in-game or RCON leaves it so) would otherwise wait
/// `START_TIMEOUT` for a game that no one is starting.
pub(crate) fn game_running(client: &Client) -> Result<(), String> {
    if client.call("GET", "/api/v1/status", None)?["phase"] == "stopped" {
        return Err("the game isn't running: `horizon-server start` starts it".into());
    }
    Ok(())
}

/// `start`: `run` in the background, its output in logs/supervisor.log; returns once the game is up.
pub fn start(dir: &Path) -> Result<(), String> {
    if let Some(client) = Client::open(dir)? {
        let status = client.call("GET", "/api/v1/status", None)?;
        if status["phase"] != "stopped" {
            return Err(format!("a server is already running in {}", dir.display()));
        }
        if backup::path_override().is_some() {
            let (_, server_path) = server_backups(&client, &config::Config::load(dir)?)?;
            check_override_against_server(dir, &server_path)?;
        }
        client.call("POST", "/api/v1/start", None)?;
        wait_running(&client, None)?;
        println!("The server is running.");
        return Ok(());
    }
    config::Config::load(dir)?;
    // Left by a supervisor that was killed: the new one writes its own.
    let endpoint = dir.join(".horizon/api.json");
    let _ = std::fs::remove_file(&endpoint);
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let log_path = logs.join("supervisor.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("{}: {e}", log_path.display()))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command.arg("--dir").arg(dir);
    if let Some(path) = backup::path_override() {
        command.arg("--backups-path").arg(path);
    }
    command
        .arg("run")
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    // Its own process group: closing this terminal doesn't stop the server.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut command,
        windows_sys::Win32::System::Threading::DETACHED_PROCESS
            | windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP,
    );
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let deadline = Instant::now() + START_TIMEOUT;
    print!("Starting");
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            println!();
            return Err(format!(
                "the server stopped ({status}); see {}",
                log_path.display()
            ));
        }
        // Only once the new supervisor holds the folder (its endpoint is there) may we look: probing the
        // lock any earlier could take it from under it.
        if endpoint.exists()
            && let Ok(Some(client)) = Client::open(dir)
            && let Ok(status) = client.call("GET", "/api/v1/status", None)
            && status["phase"] == "running"
        {
            println!(
                "\nThe server is running (pid {}). `horizon-server status` shows how it does, \
                 `horizon-server stop` stops it.",
                child.id()
            );
            return Ok(());
        }
        if Instant::now() > deadline {
            println!();
            return Err(format!(
                "the game isn't up after {} s; it may still be starting: see {}",
                START_TIMEOUT.as_secs(),
                log_path.display()
            ));
        }
        print!(".");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// `stop` and `restart`.
pub fn stop(dir: &Path, restart: bool) -> Result<(), String> {
    let client = running(dir)?;
    if restart {
        let before = client.call("GET", "/api/v1/status", None)?["engine_pid"].as_u64();
        client.call("POST", "/api/v1/restart", None)?;
        print!("Restarting");
        wait_running(&client, before)?;
        println!("\nThe game is running again.");
        return Ok(());
    }
    client.call("POST", "/api/v1/stop", None)?;
    let deadline = Instant::now() + STOP_TIMEOUT;
    while supervisor::lock_if_idle(dir)?.is_none() {
        if Instant::now() > deadline {
            return Err("the server is still stopping".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("Stopped.");
    Ok(())
}

/// Waits until the game is up: a new one when `replaced` is the engine's pid before a restart.
fn wait_running(client: &Client, replaced: Option<u64>) -> Result<(), String> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        let status = client.call("GET", "/api/v1/status", None)?;
        if status["phase"] == "running" && status["engine_pid"].as_u64() != replaced {
            return Ok(());
        }
        if status["phase"] == "stopping" || (status["phase"] == "stopped" && replaced.is_some()) {
            return Err("the server is stopping".into());
        }
        if Instant::now() > deadline {
            return Err(format!(
                "the game isn't up after {} s; `horizon-server logs` shows why",
                START_TIMEOUT.as_secs()
            ));
        }
        if replaced.is_some() {
            print!(".");
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// `cmd`: one console command, and what it printed.
pub fn command(dir: &Path, words: &[String]) -> Result<(), String> {
    if words.is_empty() {
        return Err("cmd needs a console command, for example: horizon-server cmd list".into());
    }
    let client = running(dir)?;
    // A game that is starting or restarting takes the command once it is up.
    game_running(&client)?;
    wait_running(&client, None)?;
    let reply = client.call(
        "POST",
        "/api/v1/command",
        Some(&json!({ "line": words.join(" ") })),
    )?;
    for line in reply["output"].as_array().into_iter().flatten() {
        println!("{}", line.as_str().unwrap_or_default());
    }
    Ok(())
}

/// `players [--json]`: who is online, the operators, the whitelist and the bans; a stopped server's lists
/// are read from its files.
pub fn players(dir: &Path, as_json: bool) -> Result<(), String> {
    let v = match Client::open(dir)? {
        Some(client) => client.call("GET", "/api/v1/players", None)?,
        None => serde_json::from_str(
            &crate::admin::players(&crate::api::Shared::with_install(dir, None)).body,
        )
        .map_err(|e| e.to_string())?,
    };
    if as_json {
        println!("{v}");
        return Ok(());
    }
    let list = |key: &str, describe: &dyn Fn(&Value) -> String| -> String {
        let items: Vec<String> = v[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(describe)
            .collect();
        if items.is_empty() {
            "none".into()
        } else {
            items.join(", ")
        }
    };
    let name = |p: &Value| p["name"].as_str().unwrap_or_default().to_owned();
    let because = |b: &Value| match b["reason"].as_str() {
        Some(reason) => format!(" ({reason})"),
        None => String::new(),
    };
    let online = list("online", &|p| match p["op_level"].as_i64() {
        Some(level) if level > 0 => format!("{} (op {level}, {} ms)", name(p), p["ping_ms"]),
        _ => format!("{} ({} ms)", name(p), p["ping_ms"]),
    });
    match v["max_players"].as_u64() {
        Some(max) => println!(
            "Online ({}/{max}): {online}",
            v["online"].as_array().map_or(0, Vec::len)
        ),
        None => println!("Online: the game isn't running"),
    }
    println!(
        "Operators: {}",
        list("ops", &|o| format!("{} ({})", name(o), o["level"]))
    );
    let white: Vec<String> = v["whitelist"]["players"]
        .as_array()
        .into_iter()
        .flatten()
        .map(name)
        .collect();
    println!(
        "Whitelist ({}): {}",
        if v["whitelist"]["enabled"] == true {
            "on"
        } else {
            "off"
        },
        if white.is_empty() {
            "none".into()
        } else {
            white.join(", ")
        }
    );
    println!(
        "Banned: {}",
        list("bans", &|b| format!("{}{}", name(b), because(b)))
    );
    println!(
        "Banned addresses: {}",
        list("ip_bans", &|b| format!(
            "{}{}",
            b["ip"].as_str().unwrap_or_default(),
            because(b)
        ))
    );
    Ok(())
}

/// `kick NAME [REASON]`, `ban NAME [REASON]`, `pardon NAME`, `ban-ip ADDRESS|NAME [REASON]`, `pardon-ip
/// ADDRESS`: the vanilla command on a running server, or a file-backed edit while it is stopped.
pub fn moderate(dir: &Path, command: &str, words: &[String]) -> Result<(), String> {
    let Some(target) = words.first() else {
        return Err(format!(
            "{command} needs a player's name{}",
            if command.ends_with("-ip") {
                " or an address"
            } else {
                ""
            }
        ));
    };
    // File-backed moderation uses the same stopped-server path as `op` and `whitelist`; while a
    // supervisor is running, lists::run falls through to the game's vanilla console command.
    if command != "kick" {
        return crate::lists::run(dir, command, words);
    }
    let mut body = json!({});
    let key = if target.parse::<std::net::IpAddr>().is_ok() {
        "ip"
    } else {
        "name"
    };
    body[key] = json!(target);
    if words.len() > 1 {
        body["reason"] = json!(words[1..].join(" "));
    }
    let client = running(dir)?;
    game_running(&client)?;
    wait_running(&client, None)?;
    let reply = client.call("POST", &format!("/api/v1/players/{command}"), Some(&body))?;
    for line in reply["output"].as_array().into_iter().flatten() {
        println!("{}", line.as_str().unwrap_or_default());
    }
    Ok(())
}

/// `report [SECONDS] [--no-samples]`: records a capture into `reports/profile-<time>Z.hzperf`, prints a few lines on it and where it went.
pub fn report(dir: &Path, words: &[String]) -> Result<(), String> {
    let (seconds, line) = report_line(words)?;
    let client = running(dir)?;
    game_running(&client)?;
    wait_running(&client, None)?;
    let reports = dir.join("reports");
    let before = capture_files(&reports);
    let reply = client.call("POST", "/api/v1/command", Some(&json!({ "line": line })))?;
    for line in reply["output"].as_array().into_iter().flatten() {
        println!("{}", line.as_str().unwrap_or_default());
    }
    println!("Recording for {seconds} s...");
    // The file grows from the start and is finished a moment after the last tick; checking it earlier re-inflates it for nothing.
    let started = Instant::now();
    let deadline = started + Duration::from_secs(seconds + 60);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        if started.elapsed().as_secs() < seconds {
            continue;
        }
        if let Some(path) = capture_files(&reports)
            .into_iter()
            .find(|p| !before.contains(p))
            && horizon_platform::perf_format::files::is_complete(&path).unwrap_or(false)
        {
            match horizon_platform::perf_format::server_brief(&path) {
                Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
                Err(e) => println!("(no summary: {e})"),
            }
            println!(
                "{}",
                horizon_platform::perf_format::files::saved_line(&path)
            );
            return Ok(());
        }
    }
    Err(format!(
        "no capture in {} after {} s: is the game on a release with `horizon-report`?",
        reports.display(),
        seconds + 60
    ))
}

/// The seconds and the console line for `report`'s words: `[SECONDS] [--no-samples] [--profile]`.
fn report_line(words: &[String]) -> Result<(u64, String), String> {
    let usage = "report takes the seconds to record, 1 to 600 (60 by default), and --no-samples";
    let mut seconds = None;
    let mut flags = String::new();
    for word in words {
        if matches!(word.as_str(), "--no-samples" | "--profile") {
            flags.push(' ');
            flags.push_str(word);
            continue;
        }
        match (
            word.parse::<u64>().ok().filter(|s| (1..=600).contains(s)),
            seconds,
        ) {
            (Some(s), None) => seconds = Some(s),
            _ => return Err(usage.into()),
        }
    }
    let seconds = seconds.unwrap_or(60);
    Ok((seconds, format!("horizon-report {seconds}{flags}")))
}

/// The captures in `reports/`.
fn capture_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(horizon_platform::perf_format::files::is_capture_name)
        })
        .collect()
}

/// `panel`: a one-time login link for the web panel.
pub fn panel(dir: &Path) -> Result<(), String> {
    let reply = running(dir)?.call("POST", "/api/v1/panel/login", None)?;
    let url = reply["url"].as_str().unwrap_or_default();
    println!(
        "Open this link in your browser (it works once, for 10 minutes):\n  {url}\n\
         From another computer: put a tailnet address in [panel] bind, or forward the port first:\n  \
         ssh -L {port}:{target} <this server>",
        port = url
            .split('/')
            .nth(2)
            .and_then(|h| h.rsplit_once(':'))
            .map_or("8130", |(_, p)| p),
        target = url.split('/').nth(2).unwrap_or("127.0.0.1:8130"),
    );
    Ok(())
}

/// `status [--json]`.
pub fn status(dir: &Path, as_json: bool) -> Result<(), String> {
    let Some(client) = Client::open(dir)? else {
        if as_json {
            println!("{}", json!({ "phase": "stopped" }));
        } else {
            println!("Stopped.");
        }
        return Ok(());
    };
    let status = client.call("GET", "/api/v1/status", None)?;
    if as_json {
        println!("{status}");
    } else {
        print!("{}", describe(&status));
    }
    Ok(())
}

/// The status for people: three short lines.
fn describe(status: &Value) -> String {
    let mut out = String::new();
    let phase = status["phase"].as_str().unwrap_or("?");
    let uptime = status["engine_uptime_seconds"]
        .as_u64()
        .or(status["uptime_seconds"].as_u64())
        .map_or_else(String::new, |s| format!(", up {}", duration(s)));
    let crashes = match status["crashes"].as_u64() {
        Some(0) | None => String::new(),
        Some(n) => format!(
            ", {n} crash{} (last: {})",
            if n == 1 { "" } else { "es" },
            status["last_crash"].as_str().unwrap_or("?")
        ),
    };
    out += &format!("{}{uptime}{crashes}\n", capitalised(phase));
    let sample = &status["sample"];
    let game = &sample["game"];
    if let Some(tps) = game["tps"].as_f64() {
        let mspt = &game["mspt"];
        out += &format!(
            "TPS {tps:.1}, MSPT {:.1} ms average, {:.1} ms P95{}\n",
            mspt["average"].as_f64().unwrap_or(0.0),
            mspt["p95"].as_f64().unwrap_or(0.0),
            if game["paused"] == true {
                " (paused: nobody online)"
            } else {
                ""
            }
        );
        let names: Vec<&str> = game["players"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["name"].as_str())
            .collect();
        out += &format!(
            "{} of {} players{}{}, {} chunks loaded\n",
            names.len(),
            game["max_players"].as_u64().unwrap_or(0),
            if names.is_empty() { "" } else { ": " },
            names.join(", "),
            game["chunks"].as_u64().unwrap_or(0)
        );
    }
    let ram = sample["rss_bytes"]
        .as_f64()
        .map(|b| format!("RAM {:.2} GB", b / 1e9));
    let cpu = sample["cpu_percent"]
        .as_f64()
        .map(|c| format!("CPU {c:.0} % of a core"));
    let usage: Vec<String> = ram.into_iter().chain(cpu).collect();
    if !usage.is_empty() {
        out += &format!("{}\n", usage.join(", "));
    }
    let update = &status["update"];
    if let Some(busy) = update["busy"].as_str() {
        out += &format!("Updating: {busy}\n");
    } else if let Some(tag) = update["available"].as_str() {
        out += &format!(
            "Horizon {tag} is out (this server runs {}): `horizon-server update` installs it\n",
            update["installed"].as_str().unwrap_or("?")
        );
    }
    out
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        3600..86_400 => format!("{} h {:02} min", secs / 3600, secs / 60 % 60),
        _ => format!("{} d {} h", secs / 86_400, secs / 3600 % 24),
    }
}

/// The backups the running supervisor reports, and the folder its own configuration resolved.
fn server_backups(
    client: &Client,
    config: &config::Config,
) -> Result<(Vec<backup::Backup>, String), String> {
    let reply = client.call("GET", "/api/v1/backups", None)?;
    let path = reply["path"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| backup::path_text(config));
    let list = reply["backups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            Some(backup::Backup {
                name: b["name"].as_str()?.to_owned(),
                bytes: b["bytes"].as_u64().unwrap_or(0),
            })
        })
        .collect();
    Ok((list, path))
}

fn check_override_against_server(dir: &Path, server_path: &str) -> Result<(), String> {
    if let Some(local) = backup::path_override()
        && !backup::same_directory(dir, &local, server_path)
    {
        return Err(format!(
            "the running server keeps backups in {server_path}, not {local}: stop it or use its path"
        ));
    }
    Ok(())
}

/// `backup [NAME]`: through the running server (it saves first), or straight from the files.
pub fn backup(dir: &Path, name: Option<&str>) -> Result<(), String> {
    let config = config::Config::load(dir)?;
    let client = Client::open(dir)?;
    let shown = if let Some(client) = client {
        let (_, server_path) = server_backups(&client, &config)?;
        check_override_against_server(dir, &server_path)?;
        let reply = client.call_within(
            "POST",
            "/api/v1/backups",
            Some(&json!({ "name": name })),
            Duration::from_secs(3600),
        )?;
        let made = reply["name"].as_str().unwrap_or_default().to_owned();
        reply["path"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}/{}", server_path.trim_end_matches(['/', '\\']), made))
    } else {
        let _lock = supervisor::lock_world(dir)?;
        let file = backup::file_name(std::time::SystemTime::now(), name)?;
        backup::create(dir, &config, &file)?;
        backup::display_path(&config, &file)
    };
    println!("Backed up to {shown}");
    Ok(())
}

/// `backups [--json]`: the backups, newest first.
pub fn backups(dir: &Path, as_json: bool) -> Result<(), String> {
    let config = config::Config::load(dir)?;
    let (all, backups_dir) = if let Some(client) = Client::open(dir)? {
        let (all, server_path) = server_backups(&client, &config)?;
        check_override_against_server(dir, &server_path)?;
        (all, dir.join(&server_path))
    } else {
        let all = backup::list_checked(dir, &config)?;
        let dir = backup::checked_directory(dir, &config)?
            .unwrap_or_else(|| backup::directory(dir, &config));
        (all, dir)
    };
    if as_json {
        let list: Vec<Value> = all
            .iter()
            .map(|b| {
                let modified = std::fs::metadata(backups_dir.join(&b.name))
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
                json!({ "name": b.name, "bytes": b.bytes, "modified": modified })
            })
            .collect();
        println!("{}", Value::Array(list));
        return Ok(());
    }
    if all.is_empty() {
        println!("No backups yet: `horizon-server backup` makes one.");
    }
    for b in all {
        println!("{:>10}  {}", size(b.bytes), b.name);
    }
    Ok(())
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} kB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

/// `restore NAME [--yes]`: the backup's world in place of the current one (moved aside, not deleted). A
/// running server restarts with it. With a dimension, only that one comes back and the rest of the world stays.
pub fn restore(dir: &Path, name: &str, dimension: Option<&str>, yes: bool) -> Result<(), String> {
    let config = config::Config::load(dir)?;
    let dimension = dimension
        .map(backup::dimension_folder)
        .transpose()?
        .map(|d| d.0);
    let client = Client::open(dir)?;
    let (name, label) = if let Some(client) = client.as_ref() {
        let (list, server_path) = server_backups(client, &config)?;
        check_override_against_server(dir, &server_path)?;
        let label = backup::label_for_path(&server_path);
        let resolved = backup::find_in(&list, &label, name)?;
        (resolved, label)
    } else {
        let backups = backup::checked_directory(dir, &config)?
            .unwrap_or_else(|| backup::directory(dir, &config));
        let all = backup::list_in(&backups);
        let label = backup::label(&config);
        let resolved = backup::find_in(&all, &label, name)?;
        (resolved, label)
    };
    let what = match &dimension {
        Some(d) => format!("the dimension {d} with {name}'s"),
        None => format!("the world with {name}"),
    };
    if !yes {
        if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            return Err("restore replaces the world: pass --yes to confirm".into());
        }
        print!("Replace {what}? What it replaces is kept in {label}. [y/N] ");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !answer.trim().eq_ignore_ascii_case("y") && !answer.trim().eq_ignore_ascii_case("yes") {
            println!("Nothing changed.");
            return Ok(());
        }
    }
    if let Some(client) = client {
        let before = client.call("GET", "/api/v1/status", None)?["engine_pid"].as_u64();
        client.call(
            "POST",
            "/api/v1/restore",
            Some(&json!({ "name": name, "dimension": dimension })),
        )?;
        print!("Restoring {name}: restarting the game with it");
        wait_running(&client, before)?;
        println!(
            "\nThe game is running on the restored world; `horizon-server logs` has the details."
        );
        return Ok(());
    }
    let _lock = supervisor::lock_world(dir)?;
    let done = match &dimension {
        Some(d) => backup::restore_dimension(dir, &config, &name, d)?,
        None => backup::restore(dir, &config, &name)?,
    };
    match done {
        Some(old) => println!(
            "Restored {name}; the world it replaced is in {}",
            old.display()
        ),
        None => println!("Restored {name}"),
    }
    Ok(())
}

/// `convert [--world PATH] --into native|anvil [--verify] [--keep-staging]`:
/// delegate offline world conversion to the configured game binary so it runs with the
/// server's own registries, mods and datapacks.
pub fn convert(dir: &Path, args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: horizon-server [--dir DIR] convert [--world PATH] --into native|anvil [--verify] [--keep-staging]";
    let mut world = None;
    let mut into = None;
    let mut keep_staging = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--world" if world.is_none() => {
                world = Some(PathBuf::from(iter.next().ok_or(USAGE)?));
            }
            "--into" if into.is_none() => {
                let value = iter.next().ok_or(USAGE)?;
                match value.as_str() {
                    "native" | "anvil" => into = Some(value.as_str()),
                    _ => return Err(format!("--into expects 'native' or 'anvil'\n{USAGE}")),
                }
            }
            "--verify" => {}
            "--keep-staging" if !keep_staging => keep_staging = true,
            other => return Err(format!("convert: unknown option {other}\n{USAGE}")),
        }
    }
    let into = into.ok_or(USAGE)?;
    if Client::open(dir)?.is_some() {
        return Err(format!(
            "cannot convert while the server in {} is running; stop it first (`horizon-server stop`)",
            dir.display()
        ));
    }
    let _lock = supervisor::lock_world(dir)?;
    let config = config::Config::load(dir)?;
    let program = horizon_server_launch::program(&config, dir)?;
    let resources = horizon_server_launch::resources(&config, dir, Some(&program))?;
    let world = world.unwrap_or_else(|| dir.join(&config.world.name));
    let mut command = convert_command(&program, dir, &resources, &world, into, keep_staging);
    let status = command
        .status()
        .map_err(|e| format!("running {}: {e}", program.display()))?;
    if !status.success() {
        return Err(format!(
            "world conversion failed ({})",
            status.code().map_or_else(
                || "terminated by signal".into(),
                |code| format!("exit status {code}")
            )
        ));
    }
    Ok(())
}

fn convert_command(
    program: &Path,
    dir: &Path,
    resources: &Path,
    world: &Path,
    into: &str,
    keep_staging: bool,
) -> std::process::Command {
    // The game changes into its game dir before reading its arguments, so a relative `--dir`
    // would resolve the other paths below it a second time.
    let absolute = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut command = crate::process::command(program);
    command
        .arg("--game-dir")
        .arg(absolute(dir))
        .arg("--resources")
        .arg(absolute(resources))
        .arg("convert")
        .arg(absolute(world))
        .arg("--into")
        .arg(into)
        .arg("--server");
    if keep_staging {
        command.arg("--keep-staging");
    }
    command
}

/// The last `count` lines of a stopped server's log. A player's or a mod's bytes in it, or a write cut short,
/// don't hide the rest.
fn saved_log(dir: &Path, count: usize) -> Result<Vec<String>, String> {
    let path = dir.join("logs/latest.log");
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let last = &lines[lines.len().saturating_sub(count)..];
    Ok(last.iter().map(|line| (*line).to_owned()).collect())
}

/// `logs [-f] [-n N]`: the last lines, from the running server or else from logs/latest.log.
pub fn logs(dir: &Path, follow: bool, count: usize) -> Result<(), String> {
    let Some(client) = Client::open(dir)? else {
        if follow {
            return Err("no server is running to follow".into());
        }
        for line in saved_log(dir, count)? {
            println!("{line}");
        }
        return Ok(());
    };
    let reply = client.call("GET", "/api/v1/logs?since=0", None)?;
    let lines = reply["lines"].as_array().cloned().unwrap_or_default();
    for line in &lines[lines.len().saturating_sub(count)..] {
        println!("{}", line.as_str().unwrap_or_default());
    }
    if !follow {
        return Ok(());
    }
    signals::install();
    let mut next = reply["next"].as_u64().unwrap_or(0);
    while signals::requests() == 0 {
        std::thread::sleep(Duration::from_millis(500));
        let Ok(reply) = client.call("GET", &format!("/api/v1/logs?since={next}"), None) else {
            break;
        };
        for line in reply["lines"].as_array().into_iter().flatten() {
            println!("{}", line.as_str().unwrap_or_default());
        }
        next = reply["next"].as_u64().unwrap_or(next);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(w: &[&str]) -> Vec<String> {
        w.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_stopped_servers_log_is_read_past_a_line_that_is_not_utf_8() {
        let dir = std::env::temp_dir().join(format!("horizon-server-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::write(
            dir.join("logs/latest.log"),
            b"first\ncaf\xe9\nStopping the server\n",
        )
        .unwrap();
        logs(&dir, false, 50).unwrap();
        let all = ["first", "caf\u{FFFD}", "Stopping the server"];
        assert_eq!(saved_log(&dir, 50).unwrap(), all);
        assert_eq!(saved_log(&dir, 2).unwrap(), all[1..]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn convert_forwards_absolute_paths_to_the_game_it_moves_into_the_server_folder() {
        let command = convert_command(
            Path::new("horizon-engine"),
            Path::new("srv"),
            Path::new("srv/resources"),
            Path::new("srv/world"),
            "native",
            false,
        );
        let args: Vec<PathBuf> = command.get_args().map(PathBuf::from).collect();
        for flag in ["--game-dir", "--resources", "convert"] {
            let at = args.iter().position(|arg| arg == Path::new(flag)).unwrap();
            assert!(args[at + 1].is_absolute(), "{flag} {:?}", args[at + 1]);
        }
    }

    #[test]
    fn report_words_become_the_console_line() {
        assert_eq!(report_line(&[]).unwrap(), (60, "horizon-report 60".into()));
        assert_eq!(
            report_line(&words(&["--no-samples", "90"])).unwrap(),
            (90, "horizon-report 90 --no-samples".into())
        );
        assert_eq!(
            report_line(&words(&["600", "--profile"])).unwrap().1,
            "horizon-report 600 --profile"
        );
        for bad in [
            &["0"][..],
            &["601"],
            &["30", "40"],
            &["--seconds"],
            &["abc"],
        ] {
            assert!(report_line(&words(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_captures_named_by_the_game_are_waited_for() {
        let dir = std::env::temp_dir().join(format!("hz-cli-captures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "profile-20251107-143844Z.hzperf",
            "profile-20251107-143844Z-renamed.hzperf",
            "perf-2025-11-07_14-38-44Z.txt",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let found = capture_files(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [dir.join("profile-20251107-143844Z.hzperf")]);
    }

    /// A stopped game says so at once; before, the command waited `START_TIMEOUT`
    /// (5 minutes) for a game that no one was starting.
    #[test]
    fn a_command_on_a_stopped_game_says_so_at_once() {
        let dir = std::env::temp_dir().join(format!("hz-cli-stopped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        {
            // The supervisor holds the folder lock for as long as it runs.
            let _lock = supervisor::lock(&dir).unwrap();
            let shared = crate::api::Shared::new(&dir);
            shared.set_phase(crate::api::Phase::Stopped);
            let _api = crate::api::start(shared).unwrap();
            let started = Instant::now();
            let error = command(&dir, &words(&["list"])).unwrap_err();
            assert!(error.contains("`horizon-server start`"), "{error}");
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the refusal took {:?}",
                started.elapsed()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_reads_well() {
        let status = json!({
            "phase": "running",
            "engine_uptime_seconds": 7380,
            "crashes": 1,
            "last_crash": "signal: 9 (SIGKILL)",
            "sample": {
                "rss_bytes": 1_420_000_000u64,
                "cpu_percent": 12.4,
                "game": {
                    "tps": 20.0,
                    "mspt": { "average": 3.12, "p95": 7.9 },
                    "players": [{ "name": "Alex" }, { "name": "Steve" }],
                    "max_players": 20,
                    "chunks": 1234,
                    "paused": false
                }
            }
        });
        assert_eq!(
            describe(&status),
            "Running, up 2 h 03 min, 1 crash (last: signal: 9 (SIGKILL))\n\
             TPS 20.0, MSPT 3.1 ms average, 7.9 ms P95\n\
             2 of 20 players: Alex, Steve, 1234 chunks loaded\n\
             RAM 1.42 GB, CPU 12 % of a core\n"
        );
        assert_eq!(
            describe(&json!({ "phase": "starting", "uptime_seconds": 4 })),
            "Starting, up 4 s\n"
        );
        assert_eq!(
            describe(&json!({
                "phase": "running",
                "update": { "installed": "v2026.10.18", "available": "v2026.10.19" }
            })),
            "Running\nHorizon v2026.10.19 is out (this server runs v2026.10.18): `horizon-server update` installs it\n"
        );
        assert_eq!(
            describe(
                &json!({ "phase": "restarting", "update": { "busy": "Starting the game on v2" } })
            ),
            "Restarting\nUpdating: Starting the game on v2\n"
        );
    }

    #[test]
    fn convert_validates_arguments_and_backup_refuses_conversion_journal() {
        let dir = std::env::temp_dir().join(format!("hz-cli-convert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let world = dir.join("world");
        std::fs::create_dir_all(&world).unwrap();

        assert!(convert(&dir, &words(&["--help"])).is_ok());
        assert!(convert(&dir, &[]).is_err());
        assert!(convert(&dir, &words(&["--into", "bogus"])).is_err());
        assert!(convert(&dir, &words(&["--unknown"])).is_err());

        std::fs::write(
            world.join(horizon_platform::world::world_storage::CONVERT_JOURNAL),
            b"native\n",
        )
        .unwrap();
        let config = config::Config::default();
        let err = backup::create(&dir, &config, "blocked.zip").unwrap_err();
        assert!(err.contains("re-run the conversion"), "{err}");

        let cmd = convert_command(
            Path::new("horizon-engine"),
            &dir,
            Path::new("/res"),
            &world,
            "native",
            true,
        );
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "--server"), "{args:?}");
        assert!(args.iter().any(|a| a == "--keep-staging"), "{args:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
