//! The engine: the game itself, run headless (`horizon-client --dedicated`, crates/horizon-client
//! game/interface/dedicated/mod.rs). It reads the vanilla files the supervisor writes, takes console commands on stdin and
//! logs on stdout.

use horizon_platform::mod_package::runtime_leases::Claim;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use horizon_platform::mod_package::{holder, runtime_leases, selection::LaunchArguments};
use horizon_server_launch::config::{Entities, ParallelTick, Regions};
use std::process::Command;
use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpStream},
    path::Path,
    process::{Child, Stdio},
    time::Duration,
};

/// Exit code requesting a supervised restart.
pub const RESTART_EXIT_CODE: i32 = 75;

/// Checks that the game program starts at all: `--help` loads no game files, so it fails only when the
/// system can't load the program, as on a Linux without the ALSA and udev libraries the full game links
/// (the server build doesn't). The reason, with what to install.
pub fn check_starts(program: &Path) -> Result<(), String> {
    probe(program, false)
}

fn supports_web_policy(reply: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(reply)
        .is_ok_and(|value| value["server_mod_http"].as_u64() == Some(1))
}

fn probe(program: &Path, web_policy: bool) -> Result<(), String> {
    let mut command = crate::process::command(program);
    command
        .env_remove("HORIZON_APPROVED_MOD_HTTP")
        .env_remove("HORIZON_SUPERVISED")
        .env_remove("HORIZON_CLIENT_WEB_GRANTS")
        .env_remove("HORIZON_CLIENT_WEB_REVIEW");
    let output = command
        .arg(if web_policy { "--launch-api" } else { "--help" })
        .stdin(Stdio::null())
        .stdout(if web_policy {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("the game ({}) can't start: {e}", program.display()))?;
    if output.status.success() {
        if web_policy && !supports_web_policy(&output.stdout) {
            return Err("This engine does not support supervised mod HTTP decisions. Update the engine or remove [mod_http] before starting.".into());
        }
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(start_failure(program, output.status.code(), &stderr))
}

/// What to tell the owner when the game program exits at once.
fn start_failure(program: &Path, code: Option<i32>, stderr: &str) -> String {
    let reason = stderr
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut text = format!(
        "the game ({}) can't start{}{}",
        program.display(),
        code.map_or(String::new(), |c| format!(" (exit status {c})")),
        if reason.is_empty() {
            String::new()
        } else {
            format!(": {reason}")
        }
    );
    if reason.contains("error while loading shared libraries")
        && (reason.contains("libasound") || reason.contains("libudev"))
    {
        text.push_str(
            "\nThe full game needs ALSA's and udev's libraries (libasound.so.2, libudev.so.1). Install the \
             server build, which needs neither (packaging/server/install.sh picks it on Linux), or the \
             libraries:\n  Debian, Ubuntu: sudo apt install libasound2 libudev1   (Ubuntu 24.04 and later: \
             libasound2t64)\n  Fedora, RHEL: sudo dnf install alsa-lib systemd-libs\n  Arch: sudo pacman -S \
             alsa-lib systemd-libs\n  NixOS: enable programs.nix-ld with alsa-lib and udev in its libraries",
        );
    }
    text
}

/// The files `horizon-prepare` derives from the game and the engine reads at start (docs/hosting.md: a folder
/// prepared before `registries.json` and `commands.json` were kept stops with "registries.json not found").
const PREPARED_FILES: [&str; 4] = [
    "facts.json",
    "block-tags.json",
    "registries.json",
    "commands.json",
];

/// Folders of the client's own assets the engine loads fonts and textures from at start.
const PREPARED_DIRS: [&str; 2] = ["assets/minecraft/font", "assets/minecraft/textures"];

/// Checks a prepared folder before the engine starts on it, so a half-copied or stale folder is named
/// instead of surfacing as the engine's `os error 2` at every restart. Checks what the manifest
/// (`horizon-resources.json`, written last by `horizon-prepare`) records: the derived files are there and
/// match the hashes it holds, and the asset folders the engine loads from aren't empty.
pub fn check_prepared(resources: &Path) -> Result<(), String> {
    let manifest = std::fs::read_to_string(resources.join("horizon-resources.json"))
        .map_err(|e| format!("horizon-resources.json: {e}"))
        .and_then(|text| {
            serde_json::from_str::<serde_json::Value>(&text)
                .map_err(|e| format!("horizon-resources.json is not valid JSON ({e})"))
        });
    let mut problems = Vec::new();
    for name in PREPARED_FILES {
        if !resources.join(name).is_file() {
            problems.push(format!("{name} is missing"));
        }
    }
    match &manifest {
        Ok(manifest) => {
            for (name, key) in [
                ("facts.json", "facts_sha256"),
                ("block-tags.json", "block_tags_sha256"),
            ] {
                let Some(expected) = manifest.get(key).and_then(|v| v.as_str()) else {
                    continue;
                };
                if let Ok(actual) = sha256_file(&resources.join(name))
                    && !actual.eq_ignore_ascii_case(expected)
                {
                    problems.push(format!(
                        "{name} is not the file the preparation wrote (checksum differs)"
                    ));
                }
            }
        }
        Err(e) => problems.push(e.clone()),
    }
    for dir in PREPARED_DIRS {
        let empty = std::fs::read_dir(resources.join(dir))
            .map_or(true, |mut entries| entries.next().is_none());
        if empty {
            problems.push(format!("{dir} is missing or empty"));
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(format!(
        "the prepared game files in {} are incomplete or damaged:\n  {}\nPrepare them again with \
         `horizon-prepare --prepare --server-jar PATH` (or the launcher), or copy the whole prepared folder to \
         the server again.",
        resources.display(),
        problems.join("\n  ")
    ))
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Resolve a release switch just once for engines that need a capability
/// probe. Keep the executable open until spawn. The runtime leases continue
/// to refer to its release directory, not the descriptor path.
struct WebReader {
    release: std::path::PathBuf,
    executable: std::path::PathBuf,
    file: std::fs::File,
    initial: std::fs::Metadata,
}

impl WebReader {
    fn open(program: &Path) -> std::io::Result<Self> {
        let release = program.canonicalize()?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Deny writes and replacement between checking and starting.
            options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
        }
        let file = options.open(&release)?;
        let executable = release.clone();
        #[cfg(target_os = "linux")]
        let executable = {
            use std::os::{fd::AsRawFd, unix::fs::FileExt};
            let mut magic = [0; 4];
            if file.read_at(&mut magic, 0)? == 4 && magic == *b"\x7fELF" {
                // The kernel opens this same file at both execs. A script
                // interpreter, unlike ELF, would need the descriptor after exec.
                format!("/proc/self/fd/{}", file.as_raw_fd()).into()
            } else {
                executable
            }
        };
        let initial = file.metadata()?;
        Ok(Self {
            release,
            executable,
            file,
            initial,
        })
    }

    fn confirm(&self) -> std::io::Result<()> {
        let held = self.file.metadata()?;
        let selected = self.release.metadata()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (held.dev(), held.ino()) != (selected.dev(), selected.ino()) {
                return Err(std::io::Error::other(
                    "The server engine changed during startup",
                ));
            }
        }
        if held.len() != self.initial.len()
            || held.modified()? != self.initial.modified()?
            || held.len() != selected.len()
            || held.modified()? != selected.modified()?
        {
            return Err(std::io::Error::other(
                "The server engine changed during startup",
            ));
        }
        Ok(())
    }
}

/// Starts the engine in the server folder, with its console and log piped to the supervisor and its status
/// on the control endpoint. The returned claims on the folders the game leases must live as long as it
/// does (empty for a game the launcher does not manage).
pub fn spawn(
    program: &Path,
    resources: &Path,
    dir: &Path,
    low_memory: bool,
    parallel_tick: ParallelTick,
    entities: &Entities,
    regions: &Regions,
    transfers: Option<&str>,
) -> Result<(Child, Vec<Claim>), String> {
    let config = horizon_server_launch::config::Config::load(dir)?;
    let reader = (!config.mod_http.is_default())
        .then(|| WebReader::open(program))
        .transpose()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let executable = reader.as_ref().map_or(program, |r| r.executable.as_path());
    let release = reader.as_ref().map_or(program, |r| r.release.as_path());
    let mut command = command(
        executable,
        resources,
        dir,
        low_memory,
        parallel_tick,
        entities,
        regions,
        transfers,
    )
    .map_err(|e| format!("{}: {e}", program.display()))?;
    command.envs(config.launch.variables()?);
    let claims = lease(release, &command, dir)?;
    if let Some(reader) = &reader {
        reader.confirm().map_err(|e| e.to_string())?;
        probe(executable, true)?;
    }
    // Inspect the engine and all its libraries *after* the capability probe.
    crate::permissions::prepare(dir, release, &config, &mut command);
    if let Some(reader) = &reader {
        reader.confirm().map_err(|e| e.to_string())?;
    }
    let mut command = config.launch.wrap(command);
    let child = command
        .spawn()
        .map_err(|e| format!("{}: {e}", command.get_program().display()))?;
    Ok((child, claims))
}

/// What the launcher's launch does for a game it starts, for a game the supervisor starts: the release
/// it runs from carries its completion marker, and the units the game leases by itself are registered
/// and held. The supervisor re-reads the release before every start, so this covers the restart an
/// update switches to; a game installed outside a launcher registry takes no leases, and nothing is
/// written into its folder.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn lease(program: &Path, command: &Command, dir: &Path) -> Result<Vec<Claim>, String> {
    let program =
        std::path::absolute(program).map_err(|e| format!("{}: {e}", program.display()))?;
    let folder = program
        .parent()
        .ok_or_else(|| format!("the game program {} has no folder", program.display()))?;
    let install = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    // The game looks for the launcher's registry in the folders above its own, and takes no leases
    // when it finds none.
    let Some(data) = install
        .ancestors()
        .find(|folder| folder.join("run-leases").is_dir())
        .map(Path::to_path_buf)
    else {
        return Ok(Vec::new());
    };
    let data = data.canonicalize().unwrap_or(data);
    let directory = std::path::absolute(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let selection = LaunchArguments::for_command(command).map_err(|e| e.to_string())?;
    let units =
        holder::lease_paths(&program, &selection, &data, &directory).map_err(|e| e.to_string())?;
    // A copied release has no marker of the version it came from; the game opens `.installed` in the
    // folder it runs from. Only the runtime's own release copies are ours to complete: the marker is
    // what lists a version as installed, so a version under `versions/` that the cleanup invalidated
    // keeps it missing even when `[engine] engine.path` starts the game from there.
    let released = install.starts_with(data.join("server-runtime").join("releases"));
    if released
        && units
            .iter()
            .any(|(unit, complete)| *complete && *unit == install)
    {
        runtime_leases::write_completion(&install)
            .map_err(|e| format!("{}: {e}", install.display()))?;
    }
    runtime_leases::lease_units(&program, &selection, &data, &directory)
        .map_err(|e| format!("{}: {e}", install.display()))
}

/// Platforms without the desktop runtime holder take no leases and write no completion markers.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn lease(_program: &Path, _command: &Command, _dir: &Path) -> Result<Vec<Claim>, String> {
    Ok(Vec::new())
}

/// The command `spawn` runs.
fn command(
    program: &Path,
    resources: &Path,
    dir: &Path,
    low_memory: bool,
    parallel_tick: ParallelTick,
    entities: &Entities,
    regions: &Regions,
    transfers: Option<&str>,
) -> std::io::Result<Command> {
    let mut command = horizon_server_launch::command_with_transfers(
        program, resources, dir, low_memory, transfers,
    )?;
    command.env("HORIZON_SUPERVISED", "1");
    // `[engine] parallel_tick`: the game's switch, for a host that cannot set its environment. Off leaves
    // the variable alone, so one the operator set still works; Auto hands the decision to the game's own
    // machine, which then shares only the heavy ticks.
    match parallel_tick {
        ParallelTick::Off => {}
        ParallelTick::On => {
            command.env("HORIZON_PARALLEL_TICK", "1");
        }
        ParallelTick::Auto => {
            command.env("HORIZON_PARALLEL_TICK", "auto");
        }
    }
    // `[regions] enabled`: region ticking has a switch of its own (`HORIZON_REGIONS`), which `parallel_tick` alone
    // never turns on. It runs on the parallel tick's helpers, so it turns that on too.
    // A variable the operator already set wins, so `HORIZON_PARALLEL_TICK=0` or `HORIZON_REGIONS=0` still turn it off.
    if regions.enabled {
        for (name, value) in [("HORIZON_REGIONS", "1"), ("HORIZON_PARALLEL_TICK", "1")] {
            if std::env::var_os(name).is_none() {
                command.env(name, value);
            }
        }
    }
    // `[entities] dab`: the game's switch and its three numbers (mobs/dab.rs). Off leaves the variables alone.
    if entities.dab {
        command
            .env("HORIZON_DAB", "1")
            .env(
                "HORIZON_DAB_START_DISTANCE",
                entities.dab_start_distance.to_string(),
            )
            .env(
                "HORIZON_DAB_MAX_TICK_FREQ",
                entities.dab_max_tick_freq.to_string(),
            )
            .env(
                "HORIZON_DAB_ACTIVATION_DIST_MOD",
                entities.dab_activation_dist_mod.to_string(),
            );
    }
    // `[entities] max_collisions`: the cap on the pushes of a mob's tick. 0 (vanilla) leaves the variable alone.
    if entities.max_collisions > 0 {
        command.env(
            "HORIZON_MAX_ENTITY_COLLISIONS",
            entities.max_collisions.to_string(),
        );
    }
    Ok(command)
}

/// How long a [`Control`] waits for each reply.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// A connection to the game's control endpoint: one JSON line asked, one answered.
pub struct Control {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
}

impl Control {
    pub fn connect(dir: &Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(horizon_server_launch::control_path(dir))?;
        let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "not a control endpoint");
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| bad())?;
        let port = v["port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .ok_or_else(bad)?;
        let token = v["token"].as_str().ok_or_else(bad)?;
        let writer = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        writer.set_read_timeout(Some(REPLY_TIMEOUT))?;
        let mut control = Self {
            reader: BufReader::new(writer.try_clone()?),
            writer,
        };
        let reply = control.ask(&format!("auth {token}"))?;
        if reply["ok"] != true {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the game refused the token",
            ));
        }
        Ok(control)
    }

    /// How long [`Self::ask`] waits for a reply; [`REPLY_TIMEOUT`] unless changed.
    pub fn set_reply_timeout(&self, wait: Duration) -> std::io::Result<()> {
        // On the socket that reads: on Windows a clone keeps its own timeout.
        self.reader.get_ref().set_read_timeout(Some(wait))
    }

    pub fn ask(&mut self, line: &str) -> std::io::Result<serde_json::Value> {
        // One request: the endpoint reads a line per request, so a line break would make the
        // rest a request of its own. Refused before anything is sent.
        if line.contains(['\n', '\r']) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a request is one line",
            ));
        }
        writeln!(self.writer, "{line}")?;
        self.writer.flush()?;
        let mut reply = String::new();
        if self.reader.read_line(&mut reply)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        serde_json::from_str(&reply)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    #[test]
    #[ignore = "daily"]
    fn a_request_with_a_line_break_is_refused_unsent() {
        let dir = std::env::temp_dir().join(format!("horizon-control-line-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(
            horizon_server_launch::control_path(&dir),
            format!("{{\"port\": {port}, \"token\": \"t\"}}"),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                tx.send(line.trim().to_owned()).unwrap();
                line.clear();
                let _ = writer.write_all(b"{\"ok\":true}\n");
            }
        });
        let mut control = Control::connect(&dir).unwrap();
        for request in [
            "console kick Kim0 x\nconsole op Mallory",
            "console say a\rb",
        ] {
            let refused = control.ask(request).unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
        }
        control.ask("console list").unwrap();
        drop(control);
        let heard: Vec<String> = rx.iter().collect();
        assert_eq!(
            heard,
            ["auth t", "console list"],
            "nothing of the refused requests was sent"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn low_memory_turns_huge_pages_off_for_the_game() {
        let thp = |low_memory| {
            let dir = std::env::temp_dir();
            let command = command(
                Path::new("horizon-client"),
                &dir,
                &dir,
                low_memory,
                ParallelTick::Off,
                &Entities::default(),
                &Regions::default(),
                None,
            )
            .unwrap();
            command
                .get_envs()
                .find(|(k, _)| *k == "MIMALLOC_ALLOW_THP")
                .and_then(|(_, v)| v.map(|v| v.to_owned()))
        };
        assert_eq!(thp(true).as_deref(), Some(std::ffi::OsStr::new("0")));
        assert_eq!(thp(false), None);
    }

    /// `[engine] parallel_tick` reaches the game as its variable: nothing for Off (so one the operator
    /// set still applies), `1` for On and `auto` for Auto, which the game then decides itself.
    #[test]
    fn parallel_tick_reaches_the_game_only_when_it_is_set() {
        let switch = |parallel_tick| {
            let dir = std::env::temp_dir();
            let command = command(
                Path::new("horizon-client"),
                &dir,
                &dir,
                false,
                parallel_tick,
                &Entities::default(),
                &Regions::default(),
                None,
            )
            .unwrap();
            command
                .get_envs()
                .find(|(k, _)| *k == "HORIZON_PARALLEL_TICK")
                .and_then(|(_, v)| v.map(|v| v.to_owned()))
        };
        assert_eq!(switch(ParallelTick::Off), None);
        assert_eq!(
            switch(ParallelTick::On).as_deref(),
            Some(std::ffi::OsStr::new("1"))
        );
        assert_eq!(
            switch(ParallelTick::Auto).as_deref(),
            Some(std::ffi::OsStr::new("auto"))
        );
    }

    #[test]
    fn regions_reach_the_game_only_when_they_are_on() {
        let env = |regions: Regions, name: &str| {
            let dir = std::env::temp_dir();
            let command = command(
                Path::new("horizon-client"),
                &dir,
                &dir,
                false,
                ParallelTick::Off,
                &Entities::default(),
                &regions,
                None,
            )
            .unwrap();
            command
                .get_envs()
                .find(|(k, _)| *k == name)
                .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
        };
        let on = Regions {
            enabled: true,
            ..Regions::default()
        };
        assert_eq!(
            env(on.clone(), "HORIZON_PARALLEL_TICK").as_deref(),
            Some("1")
        );
        assert_eq!(env(on, "HORIZON_REGIONS").as_deref(), Some("1"));
        assert_eq!(env(Regions::default(), "HORIZON_REGIONS"), None);
    }

    #[test]
    fn dab_reaches_the_game_only_when_it_is_on() {
        let env = |entities: Entities, name: &str| {
            let dir = std::env::temp_dir();
            let command = command(
                Path::new("horizon-client"),
                &dir,
                &dir,
                false,
                ParallelTick::Off,
                &entities,
                &Regions::default(),
                None,
            )
            .unwrap();
            command
                .get_envs()
                .find(|(k, _)| *k == name)
                .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
        };
        let on = Entities {
            dab: true,
            dab_start_distance: 16,
            dab_max_tick_freq: 10,
            dab_activation_dist_mod: 7,
            ..Entities::default()
        };
        assert_eq!(env(on.clone(), "HORIZON_DAB").as_deref(), Some("1"));
        assert_eq!(
            env(on.clone(), "HORIZON_DAB_START_DISTANCE").as_deref(),
            Some("16")
        );
        assert_eq!(
            env(on.clone(), "HORIZON_DAB_MAX_TICK_FREQ").as_deref(),
            Some("10")
        );
        assert_eq!(
            env(on, "HORIZON_DAB_ACTIVATION_DIST_MOD").as_deref(),
            Some("7")
        );
        assert_eq!(env(Entities::default(), "HORIZON_DAB"), None);
        let capped = Entities {
            max_collisions: 8,
            ..Entities::default()
        };
        assert_eq!(
            env(capped, "HORIZON_MAX_ENTITY_COLLISIONS").as_deref(),
            Some("8")
        );
        assert_eq!(
            env(Entities::default(), "HORIZON_MAX_ENTITY_COLLISIONS"),
            None
        );
    }

    #[test]
    fn transfers_reach_the_game_only_when_they_are_on() {
        let args = |transfers: Option<&str>| {
            let dir = std::env::temp_dir();
            let command = command(
                Path::new("horizon-client"),
                &dir,
                &dir,
                false,
                ParallelTick::Off,
                &Entities::default(),
                &Regions::default(),
                transfers,
            )
            .unwrap();
            command
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert!(!args(None).iter().any(|a| a == "--transfers"));
        let on = args(Some("expect_seconds=10"));
        let at = on.iter().position(|a| a == "--transfers").unwrap();
        assert_eq!(on[at + 1], "expect_seconds=10");
        // Before `--dedicated`: what follows it is vanilla's server arguments.
        assert!(at < on.iter().position(|a| a == "--dedicated").unwrap());
    }

    /// A folder as `horizon-prepare` leaves it, as far as `check_prepared` looks.
    fn prepared_folder(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("horizon-server-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in PREPARED_DIRS {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("file"), "x").unwrap();
        }
        for file in PREPARED_FILES {
            std::fs::write(root.join(file), file).unwrap();
        }
        let manifest = serde_json::json!({
            "facts_sha256": sha256_file(&root.join("facts.json")).unwrap(),
            "block_tags_sha256": sha256_file(&root.join("block-tags.json")).unwrap(),
        });
        std::fs::write(root.join("horizon-resources.json"), manifest.to_string()).unwrap();
        root
    }

    #[test]
    fn a_complete_prepared_folder_passes() {
        let root = prepared_folder("complete");
        assert_eq!(check_prepared(&root), Ok(()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_files_and_folders_are_named() {
        let root = prepared_folder("missing");
        std::fs::remove_file(root.join("registries.json")).unwrap();
        std::fs::remove_dir_all(root.join("assets/minecraft/font")).unwrap();
        let text = check_prepared(&root).unwrap_err();
        assert!(text.contains("registries.json is missing"), "{text}");
        assert!(
            text.contains("assets/minecraft/font is missing or empty"),
            "{text}"
        );
        assert!(!text.contains("commands.json"), "{text}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_empty_asset_folder_counts_as_missing() {
        let root = prepared_folder("empty");
        std::fs::remove_file(root.join("assets/minecraft/textures/file")).unwrap();
        let text = check_prepared(&root).unwrap_err();
        assert!(
            text.contains("assets/minecraft/textures is missing or empty"),
            "{text}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_changed_derived_file_is_reported() {
        let root = prepared_folder("changed");
        std::fs::write(root.join("facts.json"), "damaged").unwrap();
        let text = check_prepared(&root).unwrap_err();
        assert!(
            text.contains("facts.json is not the file the preparation wrote"),
            "{text}"
        );
        assert!(!text.contains("block-tags.json"), "{text}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_broken_manifest_is_reported() {
        let root = prepared_folder("manifest");
        std::fs::write(root.join("horizon-resources.json"), "{").unwrap();
        let text = check_prepared(&root).unwrap_err();
        assert!(
            text.contains("horizon-resources.json is not valid JSON"),
            "{text}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_missing_library_says_what_to_install() {
        let program = Path::new("/opt/horizon/horizon-client");
        let text = start_failure(
            program,
            Some(127),
            "/opt/horizon/horizon-client: error while loading shared libraries: libasound.so.2: cannot open \
             shared object file: No such file or directory\n",
        );
        assert!(text.starts_with(
            "the game (/opt/horizon/horizon-client) can't start (exit status 127): /opt/horizon/horizon-client: \
             error while loading shared libraries: libasound.so.2"
        ));
        assert!(text.contains("sudo apt install libasound2 libudev1"));
        // Another library: no ALSA advice (the server build, horizon-engine, links neither).
        let engine = start_failure(
            Path::new("/opt/horizon/horizon-engine"),
            Some(127),
            "/opt/horizon/horizon-engine: error while loading shared libraries: libgcc_s.so.1: cannot open \
             shared object file: No such file or directory\n",
        );
        assert!(!engine.contains("libasound"), "{engine}");
        let other = start_failure(program, Some(1), "something else\n");
        assert_eq!(
            other,
            "the game (/opt/horizon/horizon-client) can't start (exit status 1): something else"
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn a_relative_folder_reaches_the_game_whole() {
        use std::os::unix::fs::PermissionsExt;
        // Relative to this process's folder (the crate's, under cargo test), as `--dir srv` gives it.
        let root = PathBuf::from(format!("reldir-test-{}", std::process::id()));
        let server = root.join("srv");
        std::fs::create_dir_all(server.join(".horizon")).unwrap();
        std::fs::create_dir_all(root.join("res")).unwrap();
        // A game that checks, from its own folder, the folders it was given.
        let game = root.join("game");
        std::fs::write(
            &game,
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do case \"$1\" in --resources) r=$2; shift;; \
             --control-socket) c=$2; shift;; esac; shift; done\n\
             [ -d \"$r\" ] && [ -d \"$(dirname \"$c\")\" ] && [ -f server.toml ]\n",
        )
        .unwrap();
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(server.join("server.toml"), "").unwrap();
        // ETXTBSY: see `check_written`.
        let mut tries = 0;
        let status = loop {
            match spawn(
                &std::path::absolute(&game).unwrap(),
                &root.join("res"),
                &server,
                false,
                ParallelTick::Off,
                &Entities::default(),
                &Regions::default(),
                None,
            ) {
                Err(e) if e.contains("Text file busy") && tries < 50 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                child => {
                    // The claims stay held until the game this test started is gone.
                    let (mut child, _claims) = child.unwrap();
                    break child.wait();
                }
            }
        };
        std::fs::remove_dir_all(&root).unwrap();
        let status = status.unwrap();
        assert!(status.success(), "{status}");
    }

    #[test]
    fn a_legacy_engine_cannot_consume_the_supervised_policy() {
        assert!(!supports_web_policy(br#"{"launch_api":1}"#));
        assert!(!supports_web_policy(b"usage: horizon-client"));
        assert!(!supports_web_policy(br#"{"server_mod_http":2}"#));
        assert!(supports_web_policy(br#"{"server_mod_http":1}"#));
    }

    #[cfg(unix)]
    #[test]
    fn a_new_release_at_the_same_path_requires_a_fresh_probe() {
        let dir = prepared_folder("web-reader");
        let path = dir.join("engine");
        std::fs::write(&path, b"first").unwrap();
        let reader = WebReader::open(&path).unwrap();
        reader.confirm().unwrap();
        std::fs::write(dir.join("updated"), b"other").unwrap();
        std::fs::rename(dir.join("updated"), &path).unwrap();
        assert!(reader.confirm().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "daily"]
    fn a_linux_reader_can_start_from_its_held_executable() {
        let reader = WebReader::open(&std::env::current_exe().unwrap()).unwrap();
        reader.confirm().unwrap();
        check_starts(&reader.executable).unwrap();
        reader.confirm().unwrap();
    }

    /// `check_starts` on a script this test process just wrote. Another test's spawn can fork while the
    /// script's write handle is still open, and its child keeps that handle until it execs: running the
    /// script meanwhile fails with ETXTBSY (Linux), so that one error is retried.
    #[cfg(unix)]
    fn check_written(program: &Path) -> Result<(), String> {
        for _ in 0..50 {
            match check_starts(program) {
                Err(e) if e.contains("Text file busy") => {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
                other => return other,
            }
        }
        check_starts(program)
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn the_check_runs_the_program() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("horizon-server-check-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let script = |name: &str, body: &str| {
            let path = root.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        assert_eq!(check_written(&script("starts", "exit 0")), Ok(()));
        let fails = script("fails", "echo 'no luck' >&2; exit 3");
        assert_eq!(
            check_written(&fails),
            Err(format!(
                "the game ({}) can't start (exit status 3): no luck",
                fails.display()
            ))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The launcher's data folder with a registry, a release it copied and the server's folder.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn managed(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let data = root.join("data");
        std::fs::create_dir_all(data.join("run-leases")).unwrap();
        let install = data.join("server-runtime/releases/v1");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(data.join("server-runtime/game-files/horizon-client/26.3"))
            .unwrap();
        let server = data.join("servers/survival");
        std::fs::create_dir_all(&server).unwrap();
        (install, server, data)
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn a_managed_release_gets_its_marker_and_its_units() {
        let root =
            std::env::temp_dir().join(format!("horizon-engine-lease-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (install, server, _data) = managed(&root);
        let program = install.join("horizon-client.exe");
        std::fs::write(&program, "game").unwrap();
        let resources = root.join("data/server-runtime/game-files/horizon-client/26.3");
        let command = horizon_server_launch::command(&program, &resources, &server, false).unwrap();
        // An update switches `current` to a release nobody prepared: the start prepares it.
        let claims = lease(&program, &command, &server).unwrap();
        assert!(!claims.is_empty(), "the units the game leases are held");
        assert_eq!(
            std::fs::metadata(install.join(".installed")).unwrap().len(),
            0
        );
        drop(claims);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unmanaged_install_is_left_alone() {
        let root =
            std::env::temp_dir().join(format!("horizon-engine-unmanaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install = root.join("releases/v1");
        std::fs::create_dir_all(&install).unwrap();
        let program = install.join("horizon-client.exe");
        std::fs::write(&program, "game").unwrap();
        let server = root.join("server");
        std::fs::create_dir_all(&server).unwrap();
        let command = horizon_server_launch::command(&program, &install, &server, false).unwrap();
        // No launcher registry above the game: the game takes no leases, so nothing is written.
        assert!(lease(&program, &command, &server).unwrap().is_empty());
        assert!(!install.join(".installed").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `[engine] engine.path` may name a launcher version whose marker Windows cleanup removed
    /// because it couldn't rename the folder. The game still takes its leases there, but the marker
    /// is what lists the version as installed: only the runtime's own release copies are completed.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn a_launcher_version_keeps_the_marker_the_cleanup_removed() {
        let root =
            std::env::temp_dir().join(format!("horizon-engine-version-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(data.join("run-leases")).unwrap();
        let install = data.join("versions/26.3");
        std::fs::create_dir_all(&install).unwrap();
        let program = install.join("horizon-client.exe");
        std::fs::write(&program, "game").unwrap();
        let server = data.join("servers/survival");
        std::fs::create_dir_all(&server).unwrap();
        let command = horizon_server_launch::command(&program, &install, &server, false).unwrap();
        let claims = lease(&program, &command, &server).unwrap();
        assert!(
            !claims.is_empty(),
            "the units the game leases are still held"
        );
        assert!(!install.join(".installed").exists());
        drop(claims);
        let _ = std::fs::remove_dir_all(&root);
    }
}
