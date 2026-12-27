//! Supervises graphics benchmark workers without giving them the player's game directory.
use horizon_bench::autotune::{
    Basis, Failure, Identity, Limit, Mode, Outcome, Preset, Profile, SESSION_VERSION, Session,
};
use horizon_bench::{Gpu, Report};
use horizon_client::benchmark::{
    WORLD, WORLD_GENERATION_FILE, WORLD_PROGRESS_FILE, WORLD_SCENARIO, WorldGeneration,
};
use horizon_client::graphics::{Graphics, GraphicsApi};
use horizon_client::graphics_ui::{
    BenchmarkAction, BenchmarkChange, BenchmarkLimit, BenchmarkOutcome, BenchmarkPreset,
    BenchmarkPresetView, BenchmarkReason, BenchmarkResult, BenchmarkView,
};
use horizon_client::settings::Settings;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(test)]
#[path = "graphics_tuning/transaction_tests.rs"]
mod transaction_tests;
#[path = "graphics_tuning/world.rs"]
mod world;

const STATE_DIR: &str = "graphics-benchmark";
/// A world generation that takes longer than this is abandoned.
const GENERATION_LIMIT: Duration = Duration::from_secs(20 * 60);
const WORKER_ENV: &str = "HORIZON_GRAPHICS_BENCHMARK_WORKER";

/// A single writer per instance. The lock is released by the OS if the supervisor dies.
pub(super) struct Journal {
    dir: PathBuf,
    _lock: File,
    path: PathBuf,
}

impl Journal {
    fn lock(game_dir: &Path, identity: &Identity) -> io::Result<Self> {
        let dir = game_dir.join(STATE_DIR);
        fs::create_dir_all(&dir)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("session.lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        reclaim_abandoned_trials(&dir);
        let path = session_path(&dir, identity);
        Ok(Self {
            dir,
            path,
            _lock: lock,
        })
    }

    fn load(game_dir: &Path, identity: &Identity) -> io::Result<Option<Session>> {
        read_json(&session_path(&game_dir.join(STATE_DIR), identity))
    }

    fn save(&self, session: &Session) -> io::Result<()> {
        write_json(&self.path, session)
    }

    /// Under the session lock, never replace a previous recovery copy.
    fn preserve_invalid(&self) -> io::Result<PathBuf> {
        for index in 0u64.. {
            let backup = self.path.with_extension(format!("corrupt-{index}.json"));
            if !backup.try_exists()? {
                fs::rename(&self.path, &backup)?;
                return Ok(backup);
            }
        }
        unreachable!()
    }

    fn run_trial(
        &self,
        resources: &Path,
        mode: Mode,
        profile: &Profile,
        world: &world::Cache,
    ) -> Result<Report, Failure> {
        let scratch = Scratch::new(&self.dir).map_err(|_| Failure::Unavailable)?;
        prepare_worker(&scratch.0, profile).map_err(|error| {
            log::warn!("Horizon graphics benchmark: couldn't prepare a trial: {error}");
            Failure::Unavailable
        })?;
        world
            .copy_to(
                &scratch.0.join("saves").join(WORLD),
                profile.render_distance,
            )
            .map_err(|error| {
                log::warn!(
                    "Horizon graphics benchmark: couldn't copy the benchmark world: {error}"
                );
                Failure::Unavailable
            })?;
        let worker = spawn_worker(&scratch.0, resources, mode.scenario())?;
        let deadline = match mode {
            Mode::Quick => Duration::from_secs(80),
            Mode::Thorough => Duration::from_secs(180),
        };
        let result =
            wait_for_report(worker, deadline, &mut || {}).and_then(|()| read_report(&scratch.0));
        if result.is_err() {
            log_worker_tail(&scratch.0);
        }
        result
    }

    /// Generates the world out to `radius` in a worker and leaves it in `staging`, which
    /// holds the previous world when this extends one. `progress` gets the fraction done.
    fn generate_world(
        &self,
        resources: &Path,
        radius: u32,
        staging: &Path,
        progress: &mut dyn FnMut(f64),
    ) -> io::Result<WorldGeneration> {
        let scratch = Scratch::new(&self.dir)?;
        let profile = Profile {
            graphics_api: "auto".into(),
            render_distance: radius,
        };
        prepare_worker(&scratch.0, &profile).map_err(io::Error::other)?;
        let world = scratch.0.join("saves").join(WORLD);
        fs::create_dir_all(world.parent().unwrap_or(&scratch.0))?;
        if staging.is_dir() {
            fs::rename(staging, &world)?;
        }
        let worker = spawn_worker(&scratch.0, resources, &format!("{WORLD_SCENARIO}{radius}"))
            .map_err(|failure| io::Error::other(format!("couldn't start a worker: {failure:?}")))?;
        let progress_file = scratch.0.join(WORLD_PROGRESS_FILE);
        let waited = wait_for_report(worker, GENERATION_LIMIT, &mut || {
            if let Some(done) = fs::read_to_string(&progress_file)
                .ok()
                .and_then(|text| text.trim().parse::<f64>().ok())
            {
                progress(done.clamp(0.0, 1.0));
            }
        });
        if let Err(failure) = waited {
            log_worker_tail(&scratch.0);
            return Err(io::Error::other(format!(
                "the world generation failed: {failure:?}"
            )));
        }
        let generation: WorldGeneration = read_json(&scratch.0.join(WORLD_GENERATION_FILE))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no world generation result"))?;
        fs::rename(&world, staging)?;
        Ok(generation)
    }
}

fn spawn_worker(dir: &Path, resources: &Path, scenario: &str) -> Result<Worker, Failure> {
    let game = std::env::current_exe().map_err(|_| Failure::Unavailable)?;
    let log = File::create(dir.join("worker.log")).map_err(|_| Failure::Unavailable)?;
    let stderr = log.try_clone().map_err(|_| Failure::Unavailable)?;
    Command::new(game)
        .current_dir(dir)
        .arg("--game-dir")
        .arg(dir)
        .arg("--resources")
        .arg(resources)
        .args(["--benchmark", scenario, "--no-pause"])
        .env(WORKER_ENV, "1")
        .env("HORIZON_HOME", dir.join("home"))
        .env("HORIZON_LAUNCHER_HOME", dir.join("launcher"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("HORIZON_LAUNCHER_TRASH", dir.join("trash"))
        .env("HORIZON_LAUNCHER_CLIPBOARD", dir.join("clipboard"))
        .env("HORIZON_LAUNCHER_DESKTOP", dir.join("desktop"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("HORIZON_NO_AUDIO", "1")
        .env_remove("HORIZON_GRAPHICS_API")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map(Worker)
        .map_err(|error| {
            log::warn!("Horizon graphics benchmark: couldn't start a trial: {error}");
            Failure::Unavailable
        })
}

/// Keep both driver failures and benchmark validation errors visible after cleanup.
fn log_worker_tail(dir: &Path) {
    if let Ok(output) = fs::read_to_string(dir.join("worker.log")) {
        for line in output
            .lines()
            .rev()
            .take(12)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            log::warn!("Horizon graphics benchmark worker: {line}");
        }
    }
}

fn read_report(dir: &Path) -> Result<Report, Failure> {
    let mut reports = fs::read_dir(dir.join("benchmarks"))
        .map_err(|_| Failure::Unavailable)?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"));
    let report = reports.next().ok_or(Failure::Unavailable)?;
    if reports.next().is_some() {
        return Err(Failure::Unavailable);
    }
    let contents = fs::read_to_string(report.path()).map_err(|_| Failure::Unavailable)?;
    Report::parse(&contents).map_err(|_| Failure::Unavailable)
}

fn short_hash(bytes: &[u8]) -> String {
    let key = Sha256::digest(bytes);
    key[..16]
        .iter()
        .fold(String::with_capacity(32), |mut name, byte| {
            use std::fmt::Write;
            write!(name, "{byte:02x}").expect("writing to string");
            name
        })
}

fn session_path(dir: &Path, identity: &Identity) -> PathBuf {
    let bytes = serde_json::to_vec(identity).expect("serializable benchmark identity");
    dir.join(format!("session-{}.json", short_hash(&bytes)))
}

fn undo_path(dir: &Path, options_path: &Path) -> PathBuf {
    dir.join(format!(
        "undo-{}.json",
        short_hash(options_path.to_string_lossy().as_bytes())
    ))
}

fn resolve_resources(dir: &Path, resources: PathBuf) -> PathBuf {
    let absolute = if resources.is_relative() {
        std::env::current_dir().map_or_else(|_| dir.join(&resources), |cwd| cwd.join(&resources))
    } else {
        resources
    };
    fs::canonicalize(&absolute).unwrap_or(absolute)
}

fn reclaim_abandoned_trials(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let is_trial = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("trial-"));
        if is_trial
            && entry.path().is_dir()
            && let Err(error) = fs::remove_dir_all(entry.path())
        {
            log::warn!(
                "Horizon graphics benchmark: couldn't reclaim abandoned trial folder {}: {error}",
                entry.path().display()
            );
        }
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(file)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let temporary = path.with_extension("new");
    let mut file = File::create(&temporary)?;
    serde_json::to_writer(&mut file, value).map_err(io::Error::other)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, path)?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn prepare_worker(dir: &Path, profile: &Profile) -> Result<(), String> {
    fs::write(
        dir.join("options.txt"),
        format!(
            "enableVsync:false\npauseOnLostFocus:false\nrenderDistance:{}\n",
            profile.render_distance
        ),
    )
    .map_err(|e| e.to_string())?;
    // On macOS Auto is Metal; unlike the other desktop backends it isn't an option key.
    let api = if profile.graphics_api == "metal" {
        "auto"
    } else {
        &profile.graphics_api
    };
    fs::write(
        dir.join(horizon_client::graphics::FILE),
        // GPU culling stays on auto: the benchmark never changes it.
        format!("graphicsApi:{api}\ngpuCulling:auto\n"),
    )
    .map_err(|e| e.to_string())
}

/// Start before entering graphics initialization, which may hang in the driver. Keeping the
/// pipe open is the only work the parent must do to keep its specific child alive.
pub(crate) fn exit_if_supervisor_is_gone() {
    if std::env::var_os(WORKER_ENV).as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    std::thread::spawn(|| {
        use std::io::Read;
        let mut input = io::stdin().lock();
        let mut buffer = [0_u8; 1];
        loop {
            match input.read(&mut buffer) {
                Ok(0) => std::process::exit(1),
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => std::process::exit(1),
            }
        }
    });
}

fn wait_for_report(
    mut worker: Worker,
    limit: Duration,
    tick: &mut dyn FnMut(),
) -> Result<(), Failure> {
    let start = Instant::now();
    loop {
        tick();
        match worker.0.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) | Err(_) => return Err(Failure::Crashed),
            Ok(None) if start.elapsed() >= limit => return Err(Failure::TimedOut),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

struct Scratch(PathBuf);
impl Scratch {
    fn new(parent: &Path) -> io::Result<Self> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = parent.join(format!("trial-{}-{now}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            log::warn!("Horizon graphics benchmark: couldn't remove its trial folder: {error}");
        }
    }
}

static TUNING: OnceLock<Mutex<Tuning>> = OnceLock::new();

struct Tuning {
    dir: PathBuf,
    options_path: PathBuf,
    resources: PathBuf,
    identity: Identity,
    backend: String,
    current: Profile,
    session: Option<Session>,
    undo: Option<Undo>,
    previous_hardware: bool,
    running: bool,
    /// Percent of the one-time benchmark world generated, while it generates.
    progress: Option<u32>,
    next_title_frame: Instant,
    error: bool,
    world_error: bool,
    view: Arc<BenchmarkView>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Undo {
    before: Profile,
    after: Profile,
}

/// Publish the new record (including `null` for Undo) before committing graphics.
/// No cleanup remains that could revive a consumed Undo on restart.
fn commit_profile(
    file: &Path,
    current: &mut Option<Undo>,
    next: Option<Undo>,
    save_graphics: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let publish = |record: &Option<Undo>| -> io::Result<()> {
        let text = serde_json::to_string(record).map_err(io::Error::other)?;
        horizon_core::settings_file::write_atomic(file, &text)
    };
    let sync_parent = || -> io::Result<()> {
        #[cfg(unix)]
        if let Some(parent) = file.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    };
    // A failed atomic write leaves the old file intact. A directory sync,
    // however, can fail after the rename has already committed.
    publish(&next)?;
    if let Err(error) = sync_parent().and_then(|_| save_graphics()) {
        if let Err(rollback) = publish(current).and_then(|_| sync_parent()) {
            return Err(io::Error::new(
                error.kind(),
                format!("{error}; could not restore {}: {rollback}", file.display()),
            ));
        }
        return Err(error);
    }
    *current = next;
    Ok(())
}

impl Tuning {
    fn open(
        dir: PathBuf,
        options_path: PathBuf,
        resources: PathBuf,
        settings: &Settings,
    ) -> Option<Self> {
        let resources = resolve_resources(&dir, resources);
        let adapter = horizon_client::gfx::adapter()?;
        let build = option_env!("HORIZON_COMMIT").map_or_else(
            || {
                // Source builds may have no embedded revision. An executable's metadata changes
                // on rebuild, but not on restart.
                let stamp = std::env::current_exe()
                    .ok()
                    .and_then(|p| fs::metadata(p).ok())
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
                format!("{}:{stamp:?}", env!("CARGO_PKG_VERSION"))
            },
            str::to_owned,
        );
        let mut backend = adapter.backend.to_ascii_lowercase();
        if backend == "gl" {
            backend = "opengl".into();
        }
        let gpu = Gpu {
            name: adapter.name,
            vendor: adapter.vendor,
            driver: adapter.driver,
            backend: adapter.backend,
            kind: adapter.kind,
            vram_mb: None,
        };
        let identity = Identity::new(&gpu, build);
        let (session, error) = match Journal::load(&dir, &identity) {
            Ok(session) => (
                session.filter(|s| s.version() == SESSION_VERSION && s.identity() == &identity),
                false,
            ),
            Err(error) => {
                log::warn!("Horizon graphics benchmark: couldn't read saved trials: {error}");
                (None, true)
            }
        };
        let previous_hardware = session.is_none()
            && fs::read_dir(dir.join(STATE_DIR)).is_ok_and(|mut entries| {
                entries.any(|entry| {
                    entry.is_ok_and(|entry| {
                        entry.file_name().to_str().is_some_and(|name| {
                            name.starts_with("session-") && name.ends_with(".json")
                        })
                    })
                })
            });
        let undo = read_json::<Option<Undo>>(&undo_path(&dir.join(STATE_DIR), &options_path))
            .unwrap_or_default()
            .flatten();
        let mut tuning = Self {
            dir,
            options_path,
            resources,
            identity,
            backend,
            current: profile(&settings.horizon, settings.render_distance),
            session,
            undo,
            previous_hardware,
            running: false,
            progress: None,
            next_title_frame: Instant::now(),
            error,
            world_error: false,
            view: Arc::default(),
        };
        tuning.refresh();
        Some(tuning)
    }

    fn recommendation(&self, preset: Preset) -> Option<Profile> {
        self.session
            .as_ref()?
            .recommendations()
            .into_iter()
            .find(|r| r.preset == preset)
            .map(|r| r.profile)
    }

    fn refresh(&mut self) {
        let recommendations = self
            .session
            .as_ref()
            .map_or_else(Vec::new, Session::recommendations);
        let presets: Vec<BenchmarkPresetView> = recommendations
            .iter()
            .map(|r| BenchmarkPresetView {
                preset: match r.preset {
                    Preset::Performance => BenchmarkPreset::Performance,
                    Preset::Balanced => BenchmarkPreset::Balanced,
                    Preset::Quality => BenchmarkPreset::Quality,
                },
                render_distance: r.profile.render_distance,
                reason: match r.basis {
                    Basis::Holds60 => BenchmarkReason::Holds60,
                    Basis::HoldsRefresh { hz } => BenchmarkReason::HoldsRefresh { hz },
                    Basis::RefreshUnreachable { hz } => BenchmarkReason::RefreshUnreachable { hz },
                    Basis::FastestBelow60 => BenchmarkReason::FastestBelow60,
                },
                estimated: r.estimated,
                changes: changes(&self.current, &r.profile),
            })
            .collect();
        let status = if self.error {
            "Couldn't read results. Try again."
        } else if self.world_error {
            "Couldn't prepare the world. Try again."
        } else if self.running && self.progress.is_some() {
            "Preparing the world (one time)"
        } else if self.running {
            "Running. Close Horizon to pause."
        } else if self.session.as_ref().is_some_and(|s| !s.is_complete()) {
            "Interrupted. It resumes next time."
        } else if presets.iter().any(|p| !p.changes.is_empty()) {
            "Done. Pick a preset below."
        } else if !presets.is_empty() {
            "Your settings match the results."
        } else if self.session.is_some() {
            "No usable result. See below."
        } else if self.previous_hardware {
            "Outdated results. Run a new benchmark."
        } else {
            "No benchmark has run yet."
        };
        let results = self
            .session
            .iter()
            .flat_map(Session::trials)
            .map(|trial| BenchmarkResult {
                api: api_label(&trial.profile.graphics_api),
                render_distance: trial.profile.render_distance,
                outcome: match &trial.outcome {
                    None => BenchmarkOutcome::Pending,
                    Some(Outcome::Failed(reason)) => BenchmarkOutcome::Failed(match reason {
                        Failure::Crashed => "Crashed (skipped)",
                        Failure::TimedOut => "Timed out (skipped)",
                        Failure::Interrupted => "Interrupted (skipped)",
                        Failure::Unavailable => "Didn't finish",
                        Failure::Unsupported => "Not supported by this GPU",
                    }),
                    Some(Outcome::Measured(m)) => BenchmarkOutcome::Measured {
                        average: m.avg_fps,
                        average_range: m.avg_range,
                        low: m.low_1pct_fps,
                        low_range: m.low_range,
                        stutters: m.stutters,
                        limit: match m.limit {
                            Limit::Cpu => BenchmarkLimit::Cpu,
                            Limit::Gpu => BenchmarkLimit::Gpu,
                            Limit::Even => BenchmarkLimit::Even,
                            Limit::Unknown => BenchmarkLimit::Unknown,
                        },
                    },
                },
            })
            .collect();
        self.view = Arc::new(BenchmarkView {
            status,
            progress: self.progress.filter(|_| self.running),
            can_start: !self.running,
            can_undo: !self.running
                && self
                    .undo
                    .as_ref()
                    .is_some_and(|undo| self.current == undo.after),
            presets,
            results,
        });
    }
}

fn profile(g: &Graphics, render_distance: i32) -> Profile {
    Profile {
        graphics_api: g.api.name().into(),
        render_distance: render_distance.max(0) as u32,
    }
}

fn api_label(api: &str) -> String {
    match api {
        "vulkan" => "Vulkan".into(),
        "dx12" => "DirectX 12".into(),
        "opengl" => "OpenGL".into(),
        "metal" => "Metal".into(),
        other => other.into(),
    }
}

/// What applying `after` over `before` changes. A Metal recommendation matches the macOS
/// `auto` setting, so it is no change.
fn changes(before: &Profile, after: &Profile) -> Vec<BenchmarkChange> {
    let mut result = Vec::new();
    let mut setting = |key: &'static str, before: String, after: String| {
        if before != after {
            result.push(BenchmarkChange {
                setting: key,
                before,
                after,
            });
        }
    };
    setting(
        "Render Distance",
        before.render_distance.to_string(),
        after.render_distance.to_string(),
    );
    if after.graphics_api != "metal" {
        setting(
            "Graphics API",
            api_label(&before.graphics_api),
            api_label(&after.graphics_api),
        );
    }
    result
}

/// Sets the graphics API of a profile; the render distance belongs to the settings.
fn set_profile(g: &mut Graphics, profile: &Profile) -> bool {
    let api = if cfg!(target_os = "macos") && profile.graphics_api == "metal" {
        Some(GraphicsApi::Auto)
    } else {
        GraphicsApi::from_name(&profile.graphics_api)
    };
    let Some(api) = api.filter(|a| GraphicsApi::choices().contains(a)) else {
        return false;
    };
    g.api = api;
    true
}

/// Called once a normal title-screen renderer has selected an adapter.
pub(super) fn ready_at_title(resources: &Path, settings: &Settings) {
    if TUNING.get().is_some()
        || !cfg!(feature = "horizon-extras")
        || worker()
        || std::env::var_os("HORIZON_GRAPHICS_API").is_some()
    {
        return;
    }
    let Some(tuning) = Tuning::open(
        super::Game::game_dir(),
        super::Game::options_path(),
        resources.to_owned(),
        settings,
    ) else {
        return;
    };
    if TUNING.set(Mutex::new(tuning)).is_ok() {
        let mut tuning = TUNING.get().unwrap().lock().unwrap();
        if tuning.session.as_ref().is_some_and(|s| !s.is_complete()) {
            start(&mut tuning, None);
        }
    }
}

pub(super) fn worker() -> bool {
    std::env::var_os(WORKER_ENV).as_deref() == Some(std::ffi::OsStr::new("1"))
}

pub(super) fn running() -> bool {
    TUNING
        .get()
        .is_some_and(|state| state.lock().unwrap().running)
}

/// Limit the idle title panorama while a separate process measures the GPU.
pub(super) fn title_redraw() -> Option<(bool, Instant)> {
    let mut tuning = TUNING.get()?.lock().unwrap();
    if !tuning.running {
        return None;
    }
    let now = Instant::now();
    let redraw = now >= tuning.next_title_frame;
    if redraw {
        tuning.next_title_frame = now + Duration::from_millis(125);
    }
    Some((redraw, tuning.next_title_frame))
}

pub(super) fn view(settings: &Settings) -> Option<Arc<BenchmarkView>> {
    let mut tuning = TUNING.get()?.lock().unwrap();
    let now = profile(&settings.horizon, settings.render_distance);
    if now != tuning.current {
        tuning.current = now;
        tuning.refresh();
    }
    Some(Arc::clone(&tuning.view))
}

/// Only the title may start a benchmark: a loaded world would compete with the worker.
pub(super) fn action(action: BenchmarkAction, settings: &mut Settings) -> bool {
    let Some(state) = TUNING.get() else {
        return false;
    };
    let mut tuning = state.lock().unwrap();
    if tuning.running {
        return false;
    }
    match action {
        BenchmarkAction::Quick => start(&mut tuning, Some(Mode::Quick)),
        BenchmarkAction::Thorough => start(&mut tuning, Some(Mode::Thorough)),
        BenchmarkAction::Apply(_) | BenchmarkAction::Undo => {
            let before = profile(&settings.horizon, settings.render_distance);
            tuning.current = before.clone();
            let Some(next) = (match action {
                BenchmarkAction::Apply(preset) => tuning.recommendation(match preset {
                    BenchmarkPreset::Performance => Preset::Performance,
                    BenchmarkPreset::Balanced => Preset::Balanced,
                    BenchmarkPreset::Quality => Preset::Quality,
                }),
                BenchmarkAction::Undo => tuning
                    .undo
                    .as_ref()
                    .filter(|u| u.after == before)
                    .map(|u| u.before.clone()),
                _ => unreachable!(),
            }) else {
                return false;
            };
            let mut g = settings.horizon.clone();
            if !set_profile(&mut g, &next) {
                return false;
            }
            let render_distance = i32::try_from(next.render_distance).unwrap_or(i32::MAX);
            let after = profile(&g, render_distance);
            if before == after {
                return false;
            }
            let options_dir = tuning
                .options_path
                .parent()
                .unwrap_or(&tuning.dir)
                .to_path_buf();
            let result = Journal::lock(&tuning.dir, &tuning.identity).and_then(|journal| {
                let undo_file = undo_path(&journal.dir, &tuning.options_path);
                let next =
                    matches!(action, BenchmarkAction::Apply(_)).then_some(Undo { before, after });
                commit_profile(&undo_file, &mut tuning.undo, next, || {
                    horizon_core::settings_file::write_atomic(
                        &options_dir.join(horizon_client::graphics::FILE),
                        &g.serialize(),
                    )
                })
            });
            if let Err(error) = result {
                tuning.error = true;
                tuning.refresh();
                log::warn!("Horizon graphics benchmark: couldn't save the undo state: {error}");
                return false;
            }
            settings.horizon = g;
            settings.render_distance = render_distance;
            tuning.current = profile(&settings.horizon, settings.render_distance);
            tuning.error = false;
            tuning.refresh();
            return true;
        }
    }
    false
}

fn start(tuning: &mut Tuning, mode: Option<Mode>) {
    let setup = (|| {
        let journal = Journal::lock(&tuning.dir, &tuning.identity)?;
        let current = match Journal::load(&tuning.dir, &tuning.identity) {
            Ok(session) => session,
            Err(error) if error.kind() == io::ErrorKind::InvalidData && mode.is_some() => {
                let backup = journal.preserve_invalid()?;
                log::warn!(
                    "Horizon graphics benchmark: preserved invalid journal at {}: {error}",
                    backup.display()
                );
                None
            }
            Err(error) => return Err(error),
        };
        let plan = match current {
            Some(session) if session.version() == SESSION_VERSION && !session.is_complete() => {
                Plan::Resume(session)
            }
            old => {
                let Some(mode) = mode else { return Ok(None) };
                Plan::Fresh { mode, old }
            }
        };
        Ok::<_, io::Error>(Some((journal, plan)))
    })();
    match setup {
        Ok(Some((journal, plan))) => {
            tuning.running = true;
            tuning.error = false;
            tuning.world_error = false;
            let resources = tuning.resources.clone();
            let identity = tuning.identity.clone();
            let choices: Vec<String> = std::iter::once(tuning.backend.as_str())
                .chain(GraphicsApi::choices().iter().map(|api| api.name()))
                .filter(|api| *api != "auto")
                .map(str::to_owned)
                .collect();
            let current = tuning.current.clone();
            match std::thread::Builder::new()
                .name("Graphics benchmark".into())
                .spawn(move || {
                    if let Err(error) = run(journal, plan, &resources, identity, current, &choices)
                    {
                        log::warn!("Horizon graphics benchmark: couldn't save a trial: {error}");
                        let mut tuning = TUNING.get().unwrap().lock().unwrap();
                        tuning.error = true;
                        tuning.running = false;
                        tuning.progress = None;
                        tuning.refresh();
                    }
                }) {
                Ok(_) => {}
                Err(error) => {
                    log::warn!("Horizon graphics benchmark: couldn't start supervisor: {error}");
                    tuning.error = true;
                    tuning.running = false;
                }
            }
        }
        Ok(None) => return,
        Err(error) => {
            log::warn!("Horizon graphics benchmark: couldn't open its journal: {error}");
            tuning.error = true;
        }
    }
    tuning.refresh();
}

/// What a supervisor starts from.
enum Plan {
    Resume(Session),
    Fresh { mode: Mode, old: Option<Session> },
}

fn run(
    journal: Journal,
    plan: Plan,
    resources: &Path,
    identity: Identity,
    current: Profile,
    choices: &[String],
) -> io::Result<()> {
    let mode = match &plan {
        Plan::Resume(session) => session.mode(),
        Plan::Fresh { mode, .. } => *mode,
    };
    let world = world::Cache::new(&journal.dir, &identity.game_build);
    let reached = world.ensure(mode, &mut |radius, staging| {
        publish_progress(Some(0));
        journal.generate_world(resources, radius, staging, &mut |done| {
            publish_progress(Some((done * 100.0).round() as u32));
        })
    });
    publish_progress(None);
    let world_rd = match reached {
        Ok(rd) => rd,
        Err(error) => {
            log::warn!("Horizon graphics benchmark: couldn't prepare the world: {error}");
            let mut tuning = TUNING.get().unwrap().lock().unwrap();
            tuning.world_error = true;
            tuning.running = false;
            tuning.refresh();
            return Ok(());
        }
    };
    let mut session = match plan {
        Plan::Resume(session) => session,
        Plan::Fresh { mode, old } => {
            let apis: Vec<&str> = choices.iter().map(String::as_str).collect();
            let mut session = Session::new(identity, current, mode, &apis, world_rd);
            if let Some(old) = old {
                session.reuse_exclusions(&old);
            }
            session
        }
    };
    if session.fail_pending(Failure::Interrupted) {
        journal.save(&session)?;
    }
    while let Some(trial) = session.begin_trial() {
        let candidate = trial.profile.clone();
        // If checkpointing fails, never enter an unrecorded driver or renderer configuration.
        journal.save(&session)?;
        publish_session(&session, true);
        match journal.run_trial(resources, session.mode(), &candidate, &world) {
            Ok(report) => {
                session.finish_report(&report);
            }
            Err(failure) => {
                session.fail_pending(failure);
            }
        }
        journal.save(&session)?;
    }
    journal.save(&session)?;
    drop(journal);
    publish_session(&session, false);
    Ok(())
}

fn publish_progress(percent: Option<u32>) {
    let mut tuning = TUNING.get().unwrap().lock().unwrap();
    tuning.progress = percent;
    tuning.refresh();
}

fn publish_session(session: &Session, running: bool) {
    let mut tuning = TUNING.get().unwrap().lock().unwrap();
    tuning.session = Some(session.clone());
    tuning.running = running;
    tuning.refresh();
}
