//! A supervised private client. The owner lives until the game has saved and
//! exited. Neither its endpoint nor its files are chosen by the default launcher.
use crate::{Client, Failure, Session, evidence::Evidence, launch, secure_temp};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub(super) const START: Duration = Duration::from_secs(300);
const STOP: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

fn io(error: std::io::Error) -> Failure {
    Failure::unreachable(format!("isolated client: {error}"))
}

pub(super) fn check_owner(closed: &AtomicBool) -> Result<(), Failure> {
    if closed.load(Ordering::Acquire) {
        return Err(Failure::unreachable("isolated MCP owner disconnected"));
    }
    Ok(())
}

fn hex_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Embed the expected identity in the endpoint name. Even one-shot CLI clients
/// verify hello on the *same connection* that will carry their commands.
pub(super) fn endpoint_id(path: &Path) -> Option<&str> {
    let id = path.file_stem()?.to_str()?.strip_prefix("hz-agent-")?;
    hex_id(id).then_some(id)
}

/// The game normally unlinks its own endpoint. Also remove stale credentials
/// when it crashed or had to be killed. Drop after the child has been reaped.
struct Endpoint(Option<PathBuf>);

impl Endpoint {
    fn remove(&mut self) {
        if let Some(path) = self.0.take()
            && path
                .parent()
                .is_some_and(|parent| secure_temp::metadata(parent).is_ok())
            && secure_temp::metadata(&path).is_ok()
        {
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.remove();
    }
}

pub(super) fn verify(client: &mut Client, id: &str) -> Result<Value, Failure> {
    let hello = client.send("hello")?;
    if hello["session_id"] != id
        || !hello["protocol"]
            .as_str()
            .is_some_and(|s| crate::on_line(s, "0.1"))
    {
        return Err(Failure::unreachable(
            "wrong agent session or protocol on this endpoint",
        ));
    }
    Ok(hello)
}

struct Options {
    mode: String,
    game: PathBuf,
    resources: PathBuf,
    args: Vec<String>,
    required: Vec<String>,
    wait_world: bool,
    keep: bool,
    resume: Option<String>,
}

impl Options {
    fn parse(words: &[String]) -> Result<Self, Failure> {
        let mut mode = "rendered".to_owned();
        let mut game = None;
        let mut resources = None;
        let mut args = Vec::new();
        let mut required = Vec::new();
        let mut keep = false;
        let mut resume = None;
        let mut seen = HashSet::new();
        let mut iter = words.iter();
        while let Some(key) = iter.next() {
            let flag = key.as_str();
            if !seen.insert(flag) && !matches!(flag, "--require-mod" | "--dev-mod") {
                return Err(Failure::usage(format!("duplicate session option {flag}")));
            }
            if flag == "--keep" {
                keep = true;
                continue;
            }
            if flag == "--creative" {
                args.push(key.clone());
                continue;
            }
            let value = iter
                .next()
                .filter(|s| {
                    !s.is_empty() && !s.contains(['\n', '\r', '\0']) && !s.starts_with("--")
                })
                .ok_or_else(|| Failure::usage(format!("{flag} needs a value")))?;
            match flag {
                "--mode" if matches!(value.as_str(), "rendered" | "logic") => {
                    mode.clone_from(value)
                }
                "--game" => game = Some(PathBuf::from(value)),
                "--resources" => resources = Some(PathBuf::from(value)),
                "--resume" => resume = Some(value.clone()),
                "--require-mod" => required.push(value.clone()),
                "--dev-mod" => {
                    let path = std::path::absolute(value).map_err(io)?;
                    if !path.is_file() && !path.is_dir() {
                        return Err(Failure::usage(format!("no mod at {}", path.display())));
                    }
                    args.extend([key.clone(), path.display().to_string()]);
                }
                "--world"
                    if !value.contains(['\\', '/', ':'])
                        && !value.ends_with(['.', ' '])
                        && !value.trim().is_empty() =>
                {
                    args.extend([key.clone(), value.clone()])
                }
                "--seed" | "--server" => args.extend([key.clone(), value.clone()]),
                "--render-distance" | "--width" | "--height" | "--fps"
                    if value.parse::<u32>().is_ok_and(|n| n > 0) =>
                {
                    args.push(if flag == "--fps" {
                        "--agent-fps".to_owned()
                    } else {
                        key.clone()
                    });
                    args.push(value.clone());
                }
                _ => {
                    return Err(Failure::usage(format!(
                        "invalid session option or value for {flag}; see horizon-ctl help session"
                    )));
                }
            }
        }
        if seen.contains("--server")
            && ["--world", "--seed", "--creative"]
                .iter()
                .any(|k| seen.contains(k))
        {
            return Err(Failure::usage(
                "--server conflicts with local world options",
            ));
        }
        if mode == "logic"
            && ["--width", "--height", "--fps"]
                .iter()
                .any(|k| seen.contains(k))
        {
            return Err(Failure::usage("viewport options require rendered mode"));
        }
        let game = match game {
            Some(path) => std::path::absolute(path).map_err(io)?,
            None => std::env::current_exe()
                .map_err(io)?
                .with_file_name(launch::CLIENT),
        };
        if !game.is_file() {
            return Err(Failure::usage(format!(
                "no client at {}; pass --game PATH",
                game.display()
            )));
        }
        #[cfg(windows)]
        if !game
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(Failure::usage(
                "--game requires a Horizon executable (.exe)",
            ));
        }
        let beside = game.parent().unwrap();
        let resources = match resources {
            Some(path) => std::path::absolute(path).map_err(io)?,
            None => launch::prepared_resources(beside).unwrap_or_else(|| beside.join("resources")),
        };
        if !resources.join("horizon-resources.json").is_file() {
            return Err(Failure::usage(format!(
                "no horizon-resources.json in {}; pass --resources DIR",
                resources.display()
            )));
        }
        Ok(Self {
            mode,
            game,
            resources,
            args,
            required,
            wait_world: seen.contains("--world") || seen.contains("--server"),
            keep,
            resume,
        })
    }

    fn check(&self, hello: &Value) -> Result<(), Failure> {
        let caps = &hello["capabilities"];
        if hello["mode"] != self.mode
            || caps["render"] != (self.mode == "rendered")
            || caps["window"] != false
            || caps["physical_input"] != false
            || caps["virtual_input"] != true
            || caps["audio_output"] != false
            || caps["system_clipboard"] != false
        {
            return Err(Failure::unreachable(
                "the client did not start in the requested agent mode",
            ));
        }
        for wanted in &self.required {
            let enabled = hello["mods"]
                .as_array()
                .is_some_and(|mods| horizon_client::control::enabled_package(mods, wanted));
            if !enabled {
                return Err(Failure {
                    reply: json!({"error": format!("required mod {wanted} is missing, disabled or the wrong version"), "kind":"mod", "mods":hello["mods"]}),
                    status: crate::GAME_ERROR,
                });
            }
        }
        Ok(())
    }
}

/// A retained instance can only be addressed by its generated id. Its marker
/// exists only after successful shutdown. Removing it is the exclusive claim.
struct Instance {
    root: PathBuf,
    home: PathBuf,
    id: String,
    keep: bool,
}

impl Instance {
    fn open(base: &Path, options: &Options) -> Result<Self, Failure> {
        let (root, id) = if let Some(id) = &options.resume {
            if !id
                .split_once('-')
                .is_some_and(|(pid, h)| pid.parse::<u32>().is_ok() && hex_id(h))
            {
                return Err(Failure::usage(
                    "--resume needs the run_id of a retained session",
                ));
            }
            let root = base.join(format!("hz-{id}"));
            let meta = secure_temp::metadata(&root).map_err(io)?;
            if !meta.is_dir()
                || !secure_temp::metadata(&root.join("game"))
                    .map_err(io)?
                    .is_dir()
            {
                return Err(Failure::usage("invalid retained session directory"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt as _;
                let proof = secure_temp::create_private_dir(base, "hz-user").map_err(io)?;
                let uid = proof.metadata().map_err(io)?.uid();
                fs::remove_dir(proof).map_err(io)?;
                if meta.uid() != uid || meta.mode() & 0o077 != 0 {
                    return Err(Failure::usage(
                        "retained session is not private to this user",
                    ));
                }
            }
            let closed = root.join("closed");
            if !secure_temp::metadata(&closed).is_ok_and(|m| m.is_file()) {
                return Err(Failure::usage("session is active or did not close cleanly"));
            }
            secure_temp::check_tree(&root).map_err(io)?;
            fs::remove_file(closed)
                .map_err(|_| Failure::usage("session is active or did not close cleanly"))?;
            (root, id.clone())
        } else {
            let root = secure_temp::create_private_dir(base, "hz").map_err(io)?;
            let id = root.file_name().unwrap().to_string_lossy()[3..].to_owned();
            (root, id)
        };
        let instance = Self {
            home: root.join("game"),
            root,
            id,
            keep: options.keep || options.resume.is_some(),
        };
        if let Err(error) = instance.prepare_storage(options.resume.is_none()) {
            instance.undo_open(options)?;
            return Err(error);
        }
        Ok(instance)
    }

    // Only for setup failures before any child can have touched the save. Do not
    // make an active session or a crashed client resumable.
    fn undo_open(&self, options: &Options) -> Result<(), Failure> {
        if options.resume.is_some() {
            File::create_new(self.root.join("closed")).map_err(io)?;
        } else {
            fs::remove_dir_all(&self.root).map_err(io)?;
        }
        Ok(())
    }

    fn prepare_storage(&self, fresh: bool) -> Result<(), Failure> {
        if fresh {
            secure_temp::create_dir(&self.home).map_err(io)?;
            fs::write(
                self.home.join("options.txt"),
                "onboardAccessibility:false\n",
            )
            .map_err(io)?;
        }
        // Create parents first so a retained session cannot redirect a child through a link.
        let dirs = ["tmp", "cache", "home"].into_iter();
        #[cfg(windows)]
        let dirs = dirs.chain([
            "profile",
            "profile/AppData",
            "profile/AppData/Local",
            "profile/AppData/LocalLow",
            "profile/AppData/Roaming",
        ]);
        for subdir in dirs {
            let path = self.root.join(subdir);
            if !path.exists() {
                secure_temp::create_dir(&path).map_err(io)?;
            } else if !secure_temp::metadata(&path).map_err(io)?.is_dir() {
                return Err(Failure::usage("invalid session storage directory"));
            }
        }
        Ok(())
    }

    fn close(&self) -> Result<(), Failure> {
        if self.keep {
            // The content overlay contains links to prepared resources (junctions
            // on Windows). Retain saves and settings, but regenerate this cache
            // from the selected packages on resume. Never follow a replaced
            // parent or relax the closed-tree validation for user files.
            let cache = self.home.join(".horizon-cache");
            for path in [&self.root, &self.home, &cache] {
                match secure_temp::metadata(path) {
                    Ok(meta) if meta.is_dir() => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound && path == &cache => break,
                    _ => return Err(Failure::usage("invalid private cache directory")),
                }
            }
            if let Err(e) = fs::remove_dir_all(cache.join("mod-content"))
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(io(e));
            }
            File::create_new(self.root.join("closed")).map_err(io)?;
        } else {
            fs::remove_dir_all(&self.root).map_err(io)?;
        }
        Ok(())
    }

    /// No inherited launcher preferences, account session paths or default
    /// control socket. The probe gets exactly the same isolation as the game.
    fn command(&self, game: &Path) -> Command {
        let mut cmd = Command::new(game);
        cmd.current_dir(&self.home).env_clear();
        for key in [
            "PATH",
            "SystemRoot",
            "WINDIR",
            "SystemDrive",
            "COMSPEC",
            "PATHEXT",
            "LANG",
            "LC_ALL",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "WGPU_BACKEND",
            "WGPU_ADAPTER_NAME",
            "HORIZON_GRAPHICS_API",
            "HORIZON_DEVICE_OPEN_TIMEOUT",
            "RUST_LOG",
            "RUST_BACKTRACE",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        for key in [
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "HORIZON_HOME",
        ] {
            cmd.env(key, &self.home);
        }
        // NVIDIA's DX12 cache manager also derives paths relative to the profile.
        // Aliasing both AppData folders to USERPROFILE can hang D3D12CreateDevice.
        #[cfg(windows)]
        {
            let profile = self.root.join("profile");
            let data = profile.join("AppData");
            cmd.env("USERPROFILE", &profile)
                .env("LOCALAPPDATA", data.join("Local"))
                .env("APPDATA", data.join("Roaming"));
            // OBS's implicit Vulkan layer creates helper windows even without a surface.
            cmd.env("DISABLE_VULKAN_OBS_CAPTURE", "1");
        }
        #[cfg(not(windows))]
        for key in ["USERPROFILE", "LOCALAPPDATA", "APPDATA"] {
            cmd.env(key, &self.home);
        }
        for key in ["TEMP", "TMP", "TMPDIR", "XDG_RUNTIME_DIR"] {
            cmd.env(key, self.root.join("tmp"));
        }
        for key in [
            "XDG_CACHE_HOME",
            "MESA_SHADER_CACHE_DIR",
            "__GL_SHADER_DISK_CACHE_PATH",
            "CUDA_CACHE_PATH",
        ] {
            cmd.env(key, self.root.join("cache"));
        }
        for key in ["HOME", "TRASH", "CLIPBOARD", "DESKTOP"] {
            cmd.env(
                format!("HORIZON_LAUNCHER_{key}"),
                self.root.join(key.to_lowercase()),
            );
        }
        cmd.env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_TELEMETRY_URL", "off")
            .env("HORIZON_WORKER_THREADS", "2")
            .env("HORIZON_FAR_THREADS", "1")
            .env("HORIZON_SERVER_CORE", "0")
            .env("RAYON_NUM_THREADS", "2")
            .env("HORIZON_JOB_THREADS", "2")
            .env("HORIZON_NO_COMMAND_PROBES", "1")
            .env("HORIZON_NO_AUDIO", "1");
        cmd
    }

    /// Only an isolated launcher hands over a temporary directory containing
    /// the approved dependencies of this exact build. Do not expose it to the game.
    fn stage_jars(&self, source: &Path) -> Result<(), Failure> {
        if !source.is_absolute() || !secure_temp::metadata(source).map_err(io)?.is_dir() {
            return Err(Failure::usage("invalid launcher jar staging directory"));
        }
        let target = self.home.join("jars");
        // A retained session still holds the last launch's copies.
        match secure_temp::metadata(&target) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&target).map_err(io)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(Failure::usage("invalid private jar directory")),
        }
        secure_temp::create_dir(&target).map_err(io)?;
        for entry in fs::read_dir(source).map_err(io)? {
            let path = entry.map_err(io)?.path();
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !name.strip_suffix(".jar").is_some_and(|hash| {
                hash.len() == 128 && hash.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
            }) || !secure_temp::metadata(&path).map_err(io)?.is_file()
            {
                return Err(Failure::usage(
                    "invalid file in launcher jar staging directory",
                ));
            }
            let mut input = horizon_core::no_follow::open(fs::OpenOptions::new().read(true), &path)
                .map_err(io)?;
            let mut output = File::create_new(target.join(name)).map_err(io)?;
            std::io::copy(&mut input, &mut output).map_err(io)?;
        }
        Ok(())
    }

    fn probe(&self, game: &Path, developer: bool, closed: &AtomicBool) -> Result<(), Failure> {
        let (path, file) =
            secure_temp::create_new_with_random_retry(&self.root.join("launch-api.json"))
                .map_err(io)?;
        let mut cmd = self.command(game);
        cmd.arg("--launch-api")
            .stdin(Stdio::null())
            .stdout(file)
            .stderr(Stdio::null());
        let mut probe = Process::start(cmd)?;
        let status = probe.wait(STOP, Some(closed))?;
        let supported = status.success()
            && path.metadata().map_err(io)?.len() < 1024 * 1024
            && serde_json::from_slice::<Value>(&fs::read(path).map_err(io)?)
                .ok()
                .is_some_and(|api| {
                    api["options"].as_array().is_some_and(|list| {
                        list.iter()
                            .any(|o| o["name"] == "--agent-session" && o["value"].is_string())
                            && (!developer
                                || list.iter().any(|o| {
                                    o["name"] == "--developer-single-player" && o["value"].is_null()
                                }))
                    })
                });
        if !supported {
            return Err(Failure {
                reply: json!({"kind":"api", "error":"game lacks required launch options for this session; use a matching Horizon agent build"}),
                status: crate::API_MISMATCH,
            });
        }
        Ok(())
    }
}

struct Process {
    child: Child,
    #[cfg(windows)]
    _job: horizon_threads::process_job::ProcessJob,
}

impl Process {
    fn start(cmd: Command) -> Result<Self, Failure> {
        #[cfg(windows)]
        {
            horizon_threads::keep_stdio_from_children();
            let (child, job) =
                horizon_threads::process_job::ProcessJob::spawn_background(cmd).map_err(io)?;
            Ok(Self { child, _job: job })
        }
        #[cfg(not(windows))]
        {
            let mut cmd = cmd;
            Ok(Self {
                child: cmd.spawn().map_err(io)?,
            })
        }
    }

    fn wait(
        &mut self,
        limit: Duration,
        closed: Option<&AtomicBool>,
    ) -> Result<ExitStatus, Failure> {
        let until = Instant::now() + limit;
        loop {
            if let Some(closed) = closed {
                check_owner(closed)?;
            }
            if let Some(status) = self.child.try_wait().map_err(io)? {
                return Ok(status);
            }
            if Instant::now() >= until {
                return Err(Failure::timeout(
                    "timed out waiting for the agent process to exit",
                ));
            }
            thread::sleep(POLL);
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub(super) struct Game {
    process: Process,
    endpoint: Endpoint,
    instance: Instance,
    log: PathBuf,
    evidence: Evidence,
}

impl Game {
    fn launch(
        options: &Options,
        original_home: &Path,
        closed: &AtomicBool,
    ) -> Result<(Self, PathBuf), Failure> {
        let base = std::path::absolute(std::env::temp_dir()).map_err(io)?;
        let instance = Instance::open(&base, options)?;
        let mut evidence = Evidence::new(
            options.mode == "logic",
            options.wait_world,
            options.args.iter().any(|s| s == "--server"),
            options.required.len(),
        );
        let (log, file) =
            match secure_temp::create_new_with_random_retry(&instance.root.join("client.log")) {
                Ok(pair) => pair,
                Err(error) => {
                    instance.undo_open(options)?;
                    return Err(io(error));
                }
            };
        let start = || -> Result<(Process, PathBuf), Failure> {
            let developer = std::env::var_os("HORIZON_AGENT_DEVELOPER_SINGLE_PLAYER").as_deref()
                == Some(std::ffi::OsStr::new("1"));
            instance.probe(&options.game, developer, closed)?;
            if let Some(jars) = std::env::var_os("HORIZON_AGENT_JARS") {
                evidence.stage = "jars";
                instance.stage_jars(Path::new(&jars))?;
            }
            check_owner(closed)?;
            evidence.stage = "spawn";
            let id = secure_temp::random_hex().map_err(io)?;
            let mut socket = instance.root.join(format!("hz-agent-{id}.sock"));
            if cfg!(windows) || horizon_client::control::check_path(&socket).is_err() {
                socket.set_extension("json");
            }
            let mut cmd = instance.command(&options.game);
            // The launcher already checked the unsigned lineage and the launch
            // contract. Keep that single-player restriction in the child.
            if developer {
                cmd.arg("--developer-single-player");
            }
            let home = &instance.home;
            cmd.arg("--agent-session")
                .arg(&options.mode)
                .arg("--resources")
                .arg(&options.resources)
                .arg("--game-dir")
                .arg(home)
                .arg("--home")
                .arg(home)
                .arg("--player-dir")
                .arg(home)
                .arg("--control-socket")
                .arg(&socket)
                .arg("--no-pause")
                .args(&options.args)
                .env("HORIZON_AGENT_SESSION_ID", &id)
                .env(
                    "HORIZON_AGENT_REQUIRE_MODS",
                    json!(options.required).to_string(),
                )
                .env(
                    "HORIZON_AGENT_NO_AI_HOME",
                    std::path::absolute(original_home).map_err(io)?,
                )
                .env("HORIZON_AGENT_OWNER_STDIN", "1")
                .stdin(Stdio::piped())
                .stderr(file.try_clone().map_err(io)?)
                .stdout(file);
            Ok((Process::start(cmd)?, socket))
        };
        let (process, socket) = start().map_err(|mut f| {
            f.reply["log"] = json!(log);
            evidence.attach(&instance.root, None, &mut f);
            if instance.keep {
                let _ = instance.close();
            }
            f
        })?;
        evidence.stage = "endpoint";
        Ok((
            Self {
                process,
                endpoint: Endpoint(Some(socket.clone())),
                instance,
                log,
                evidence,
            },
            socket,
        ))
    }

    fn live(&mut self) -> Result<(), Failure> {
        if let Some(status) = self.process.child.try_wait().map_err(io)? {
            let mut f = Failure::unreachable(format!("the isolated client exited ({status})"));
            self.report(&mut f);
            return Err(f);
        }
        Ok(())
    }

    /// Retain at most the last requested frame locally next to the private
    /// log. Neither the image nor its path belongs in the redacted report.
    pub(super) fn read_frame(&mut self, path: &Path) -> std::io::Result<Vec<u8>> {
        use std::io::{Error, Read as _};
        const LIMIT: u64 = 64 * 1024 * 1024;
        horizon_core::no_follow::check_parents(path, &self.instance.root)?;
        if !secure_temp::metadata(path)?.is_file() {
            return Err(Error::other("expected a regular PNG file"));
        }
        let file = horizon_core::no_follow::open(File::options().read(true), path)?;
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(Error::other("invalid or oversized PNG"));
        }
        if fs::rename(path, self.log.with_extension("png")).is_ok() {
            self.evidence.frame_available = true;
        }
        Ok(bytes)
    }

    pub(super) fn report(&mut self, f: &mut Failure) {
        let status = self.process.child.try_wait().ok().flatten();
        if status.is_some() {
            f.reply["session_ended"] = json!(true);
            self.endpoint.remove();
        }
        f.reply["log"] = json!(self.log);
        self.instance.keep = true;
        self.evidence.attach(&self.instance.root, status, f);
    }

    pub(super) fn record(&mut self, line: &str, result: &mut Result<Value, Failure>) {
        self.evidence.note(line, result);
        if let Err(f) = result
            && (f.status == crate::UNREACHABLE || f.reply["kind"] == "timeout")
        {
            self.report(f);
        }
    }
}

impl Session {
    pub(super) fn log_home(&self) -> Result<&Path, Failure> {
        if self.isolated {
            Ok(&self.owned.as_ref().ok_or_else(not_started)?.instance.home)
        } else {
            Ok(&self.home)
        }
    }

    /// Between MCP calls, release an exited child without falling back to a
    /// different game. Its private evidence and credential cleanup survive exit.
    pub(super) fn reap_exited(&mut self) {
        if let Some(game) = &mut self.owned
            && game
                .process
                .child
                .try_wait()
                .is_ok_and(|status| status.is_some())
        {
            let _ = game.live();
            self.client = None;
            self.owned = None;
            self.held = false;
        }
    }

    pub(super) fn check_child(&mut self) -> Result<(), Failure> {
        check_owner(&self.owner_closed)?;
        self.allowed()?;
        let game = self.owned.as_mut().ok_or_else(not_started)?;
        horizon_core::no_ai::check(&game.instance.home).map_err(|_| Failure::denied())?;
        game.live()
    }

    pub(super) fn start_isolated(&mut self, words: &[String]) -> Result<Value, Failure> {
        self.allowed()?;
        if self.owned.is_some() {
            return Err(Failure::usage(
                "an isolated client already belongs to this session; quit it first",
            ));
        }
        let options = Options::parse(words)?;
        check_owner(&self.owner_closed)?;
        let until = Instant::now() + START;
        let (game, socket) = Game::launch(&options, &self.home, &self.owner_closed)?;
        self.socket = socket;
        self.client = None;
        self.owned = Some(game);
        self.held = false;
        self.exporting = false;
        let result = self.ready(&options, until);
        match result {
            Ok(info) => Ok(info),
            Err(mut f) => {
                self.owned.as_mut().unwrap().report(&mut f);
                let _ = self.finish_isolated(true);
                Err(f)
            }
        }
    }

    fn ready(&mut self, options: &Options, until: Instant) -> Result<Value, Failure> {
        let mut client = loop {
            self.check_child()?;
            if self.socket.exists()
                && let Ok(client) = Client::connect(
                    &self.socket,
                    Some(until.saturating_duration_since(Instant::now())),
                )
            {
                break client;
            }
            if Instant::now() >= until {
                return Err(Failure::timeout(
                    "timed out waiting for the private control endpoint",
                ));
            }
            thread::sleep(POLL);
        };
        client.owner_closed = Some(self.owner_closed.clone());
        client.startup = Some(until);
        let id = endpoint_id(&self.socket).unwrap().to_owned();
        self.owned.as_mut().unwrap().evidence.stage = "hello";
        let hello = verify(&mut client, &id)?;
        if let Some(line) = &self.api {
            crate::check_api(&mut client, line)?;
        }
        self.client = Some(client);
        let evidence = &mut self.owned.as_mut().unwrap().evidence;
        evidence.hello(&hello);
        evidence.stage = "capabilities";
        options.check(&hello)?;
        evidence.stage = "ready";
        let status = if options.wait_world {
            self.wait_ready(until.saturating_duration_since(Instant::now()))?
        } else {
            self.game("status")?
        };
        if options.mode == "rendered" {
            self.owned.as_mut().unwrap().evidence.stage = "first-ui";
            self.game("ui")?;
        }
        self.check_child()?;
        // World entry and renderer creation can finish after the initial handshake.
        let client = self.client.as_mut().unwrap();
        let hello = verify(client, &id)?;
        options.check(&hello)?;
        client.startup = None;
        client.timeout = self.timeout.or(Some(START));
        let game = self.owned.as_mut().unwrap();
        game.evidence.hello(&hello);
        game.evidence.stage = "running";
        Ok(json!({
            "ok":true, "pid":game.process.child.id(), "socket":self.socket, "session_id":id,
            "run_id":game.instance.id, "retained":game.instance.keep,
            "game":options.game, "resources":options.resources, "home":game.instance.home,
            "log":game.log, "mode":options.mode, "capabilities":hello["capabilities"],
            "mods":hello["mods"], "hello":hello, "status":status
        }))
    }

    /// CLI drivers send quit over a separate connection. MCP closes its own
    /// pipe on quit or EOF. Wait for exit before allowing a retained world to reopen.
    pub(super) fn finish_isolated(&mut self, stop: bool) -> Result<(), Failure> {
        let Some(mut game) = self.owned.take() else {
            return Ok(());
        };
        self.client = None;
        if stop {
            game.evidence.stage = "shutdown";
        }
        let mut finish = || -> Result<(), Failure> {
            let status = if stop {
                game.process.child.stdin.take();
                game.process.wait(STOP, None)?
            } else {
                loop {
                    if let Err(denied) = self.allowed() {
                        game.process.child.stdin.take();
                        // Allow the normal world save even when access was
                        // revoked from outside the supervised home.
                        let _ = game.process.wait(STOP, None);
                        return Err(denied);
                    }
                    if let Some(status) = game.process.child.try_wait().map_err(io)? {
                        break status;
                    }
                    thread::sleep(POLL);
                }
            };
            if !status.success() {
                return Err(Failure::unreachable(format!(
                    "isolated client exited with {status}"
                )));
            }
            Ok(())
        };
        let result = finish().map_err(|mut f| {
            game.report(&mut f);
            f
        });
        drop(game.process);
        drop(game.endpoint);
        result
            .and_then(|()| game.instance.close())
            .map_err(|mut f| {
                // The lease is terminal even if saving or removing the run failed.
                f.reply["session_ended"] = json!(true);
                f
            })
    }
}

fn not_started() -> Failure {
    Failure::unreachable("no isolated client; call launch first")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(dir: &Path) -> Options {
        fs::write(dir.join("horizon-resources.json"), b"{}").unwrap();
        Options::parse(&[
            "--game".into(),
            std::env::current_exe().unwrap().display().to_string(),
            "--resources".into(),
            dir.display().to_string(),
            "--keep".into(),
            "--require-mod".into(),
            "example@1.2".into(),
        ])
        .unwrap()
    }

    #[test]
    fn launcher_jar_handoff_is_a_private_copy_with_flat_names() {
        let dir = tempfile::tempdir().unwrap();
        let inputs = tempfile::tempdir().unwrap();
        let name = format!("{}.jar", "a".repeat(128));
        let source = inputs.path().join(&name);
        fs::write(&source, b"fixture").unwrap();
        let run = Instance::open(dir.path(), &options(dir.path())).unwrap();
        run.stage_jars(inputs.path()).unwrap();
        fs::write(&source, b"changed").unwrap();
        assert_eq!(
            fs::read(run.home.join("jars").join(name)).unwrap(),
            b"fixture"
        );
        let run = Instance::open(dir.path(), &options(dir.path())).unwrap();
        fs::write(inputs.path().join("other.txt"), b"extra").unwrap();
        assert!(run.stage_jars(inputs.path()).is_err());
    }

    #[test]
    fn a_resumed_session_takes_the_jars_of_its_new_launch() {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(dir.path());
        let first = tempfile::tempdir().unwrap();
        fs::write(first.path().join(format!("{}.jar", "a".repeat(128))), b"a").unwrap();
        let run = Instance::open(dir.path(), &opts).unwrap();
        run.stage_jars(first.path()).unwrap();
        run.close().unwrap();

        // The launcher hands over a folder of its own for each launch.
        let second = tempfile::tempdir().unwrap();
        let name = format!("{}.jar", "b".repeat(128));
        fs::write(second.path().join(&name), b"b").unwrap();
        opts.resume = Some(run.id.clone());
        let run = Instance::open(dir.path(), &opts).unwrap();
        run.stage_jars(second.path()).unwrap();
        let staged: Vec<_> = fs::read_dir(run.home.join("jars"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(staged, [std::ffi::OsString::from(name)]);
    }

    #[test]
    fn required_mod_must_be_enabled_and_match_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let opts = options(dir.path());
        let mut hello = json!({"mode":"rendered","capabilities":{"render":true, "window":false,
            "physical_input":false, "virtual_input":true, "system_clipboard":false, "audio_output":false},"mods":[]});
        assert_eq!(opts.check(&hello).unwrap_err().reply["kind"], "mod");
        hello["mods"] = json!([{"id":"example","version":"1.2","enabled":false}]);
        assert!(opts.check(&hello).is_err());
        hello["mods"][0]["enabled"] = json!(true);
        opts.check(&hello).unwrap();
        hello["capabilities"]["window"] = json!(true);
        assert!(opts.check(&hello).is_err());
        hello["capabilities"]["window"] = json!(false);
        hello["mods"][0]["version"] = json!("1.3");
        assert!(opts.check(&hello).is_err());
    }

    #[test]
    #[ignore = "daily"]
    fn isolated_quit_waits_for_exit_without_a_socket_reply() {
        const CHILD: &str = "HORIZON_CTL_QUIT_TEST_CHILD";
        if let Ok(code) = std::env::var(CHILD) {
            // Model a game that can finish its save but cannot reply on the socket.
            std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink()).unwrap();
            std::process::exit(code.parse().unwrap());
        }

        for code in [0, 23] {
            let dir = tempfile::tempdir().unwrap();
            let instance = Instance::open(dir.path(), &options(dir.path())).unwrap();
            let closed = instance.root.join("closed");
            let mut cmd = instance.command(&std::env::current_exe().unwrap());
            cmd.args([
                "--include-ignored",
                "--exact",
                "session::tests::isolated_quit_waits_for_exit_without_a_socket_reply",
            ])
            .env(CHILD, code.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null());

            let mut ctl = Session::new(dir.path().join("gone.json"), None);
            ctl.home = dir.path().to_owned();
            ctl.isolated = true;
            ctl.owned = Some(Game {
                process: Process::start(cmd).unwrap(),
                endpoint: Endpoint(None),
                log: instance.root.join("client.log"),
                instance,
                evidence: Evidence::new(true, true, false, 0),
            });
            let result = ctl.run(&["quit".into()]);
            if code == 0 {
                assert_eq!(result.unwrap()["ok"], true);
                assert!(closed.is_file());
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.reply["stage"], "shutdown");
                assert_eq!(error.reply["session_ended"], true);
                assert!(!closed.exists());
            }
            assert!(ctl.owned.is_none());
            assert!(ctl.run(&["quit".into()]).is_err());
        }
    }

    #[test]
    fn resume_is_exclusive_and_only_after_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(dir.path());
        let open = || Instance::open(dir.path(), &opts).unwrap();
        let first = open();
        let second = open();
        assert_ne!(first.home, second.home);
        fs::write(first.home.join("fixture"), b"kept").unwrap();
        opts.resume = Some(first.id.clone());
        assert!(Instance::open(dir.path(), &opts).is_err());
        first.close().unwrap();
        let resumed = Instance::open(dir.path(), &opts).unwrap();
        assert_eq!(fs::read(resumed.home.join("fixture")).unwrap(), b"kept");
        assert!(Instance::open(dir.path(), &opts).is_err());
        opts.resume = Some("../game".into());
        assert!(Instance::open(dir.path(), &opts).is_err());
    }

    #[test]
    fn failed_storage_setup_releases_only_the_claim_it_acquired() {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(dir.path());
        let run = Instance::open(dir.path(), &opts).unwrap();
        fs::write(run.home.join("fixture"), b"save").unwrap();
        run.close().unwrap();
        opts.resume = Some(run.id.clone());
        let cache = run.root.join("cache");
        fs::remove_dir(&cache).unwrap();
        fs::write(&cache, b"not a directory").unwrap();
        assert!(Instance::open(dir.path(), &opts).is_err());
        assert_eq!(fs::read(&cache).unwrap(), b"not a directory");
        fs::remove_file(&cache).unwrap();
        let reopened = Instance::open(dir.path(), &opts).unwrap();
        assert_eq!(fs::read(reopened.home.join("fixture")).unwrap(), b"save");
        assert!(Instance::open(dir.path(), &opts).is_err());
        assert!(!reopened.root.join("closed").exists());
    }

    #[test]
    fn probe_and_client_route_state_and_caches_under_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let opts = options(dir.path());
        let run = Instance::open(dir.path(), &opts).unwrap();
        let cmd = run.command(&opts.game);
        assert_eq!(cmd.get_current_dir(), Some(run.home.as_path()));
        for key in [
            "HOME",
            "HORIZON_HOME",
            "HORIZON_LAUNCHER_HOME",
            "TEMP",
            "APPDATA",
            "LOCALAPPDATA",
            "USERPROFILE",
            "XDG_RUNTIME_DIR",
            "XDG_CACHE_HOME",
            "MESA_SHADER_CACHE_DIR",
        ] {
            let value = cmd.get_envs().find(|(k, _)| *k == key).unwrap().1.unwrap();
            assert!(Path::new(value).starts_with(&run.root), "{key}");
            assert!(Path::new(value).is_dir(), "{key}");
        }
        #[cfg(windows)]
        {
            let path = |key: &str| {
                PathBuf::from(cmd.get_envs().find(|(k, _)| *k == key).unwrap().1.unwrap())
            };
            let profile = path("USERPROFILE");
            let data = profile.join("AppData");
            assert!(!profile.starts_with(&run.home));
            assert_eq!(path("LOCALAPPDATA"), data.join("Local"));
            assert_eq!(path("APPDATA"), data.join("Roaming"));
            assert!(data.join("LocalLow").is_dir());
        }
    }

    #[cfg(windows)]
    #[test]
    fn isolated_children_opt_out_of_obs_vulkan_capture() {
        let dir = tempfile::tempdir().unwrap();
        let opts = options(dir.path());
        let run = Instance::open(dir.path(), &opts).unwrap();
        let cmd = run.command(&opts.game);
        assert!(cmd.get_envs().any(|(key, value)| {
            key == "DISABLE_VULKAN_OBS_CAPTURE" && value == Some(std::ffi::OsStr::new("1"))
        }));
    }

    #[test]
    fn cleanup_removes_only_the_owned_credential_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("endpoint.json");
        fs::write(&path, b"old").unwrap();
        let mut endpoint = Endpoint(Some(path.clone()));
        endpoint.remove();
        assert!(!path.exists());
        fs::write(&path, b"new").unwrap();
        drop(endpoint);
        assert_eq!(fs::read(path).unwrap(), b"new");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn resume_refuses_a_link_to_an_external_save_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(dir.path());
        let run = Instance::open(dir.path(), &opts).unwrap();
        let external = tempfile::tempdir().unwrap();
        let saves = run.home.join("saves");
        #[cfg(unix)]
        std::os::unix::fs::symlink(external.path(), &saves).unwrap();
        #[cfg(windows)]
        if let Err(err) = std::os::windows::fs::symlink_dir(external.path(), &saves) {
            if err.raw_os_error() == Some(1314) {
                return;
            } // No symlink privilege
            panic!("{err}");
        }
        run.close().unwrap();
        opts.resume = Some(run.id.clone());
        assert!(Instance::open(dir.path(), &opts).is_err());
        assert!(run.root.join("closed").exists());
    }

    #[test]
    fn a_replaced_endpoint_never_receives_the_drivers_command() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir
            .path()
            .join("hz-agent-00000000000000000000000000000001.json");
        let server = horizon_client::control::Server::start(&socket).unwrap();
        let mut ctl = Session::new(socket, Some(Duration::from_secs(5)));
        ctl.home = dir.path().to_owned();
        let driver = thread::spawn(move || ctl.game("quit"));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut requests = Vec::new();
        while !driver.is_finished() {
            assert!(Instant::now() < deadline);
            if let Some(req) = server.try_recv() {
                requests.push(req.line);
                let _ = req
                    .reply
                    .send(json!({"protocol":"0.1.4","session_id":"another"}).to_string());
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(requests, ["hello"]);
        assert_eq!(
            driver.join().unwrap().unwrap_err().status,
            crate::UNREACHABLE
        );
    }
}
