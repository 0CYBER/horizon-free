//! What a start that lost its graphics device leaves for the next one (#19206). The window's
//! device loss writes [`MARKER`] beside `horizon-graphics.txt` (`Game::recover_device`); a
//! recovery that keeps presenting frames for [`HEALTHY_AFTER_RECOVERY`], or a clean exit, removes
//! it again. The next window client's start ([`take`]) turns a loss with HDR output on into a hold
//! kept in that file (`Graphics::safe_start`, key `safeStart`): HDR output stays off on that
//! driver until an HDR mode is chosen or the driver changes. Two consecutive starts that lose
//! the same device let Auto try other backends first. Offscreen renderers, split-screen
//! guests, dedicated servers and scripted starts never write the marker or take it.
use crate::graphics::{FILE, Graphics, GraphicsApi};
use std::time::{Duration, Instant};

/// Written beside [`FILE`] when the window's graphics device is lost.
pub const MARKER: &str = "horizon-device-lost";
/// Written beside [`FILE`] when [`super::device::arm_search_watchdog`] times out (#19573), and by
/// the launcher after Vulkan's driver crashed the game there (`skip_vulkan_next_start`, #32817).
pub const WATCHDOG_MARKER: &str = "horizon-gpu-watchdog-hung";

static WATCHDOG_DIR: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Records the settings directory for [`mark_watchdog_hang`] / [`clear_watchdog_hang`].
pub fn arm_watchdog_dir(dir: &std::path::Path) {
    if let Ok(mut guard) = WATCHDOG_DIR.lock() {
        *guard = Some(dir.to_path_buf());
    }
}

/// Writes [`WATCHDOG_MARKER`] with the hung `api` when a watchdog directory was armed,
/// `HORIZON_GRAPHICS_API` is not overriding the backend, and the search has not already completed.
/// Serialized with [`clear_watchdog_hang`] under `WATCHDOG_DIR`.
pub fn mark_watchdog_hang(searched: &std::sync::atomic::AtomicBool, api: GraphicsApi) {
    mark_watchdog_hang_with_env(searched, api, GraphicsApi::from_env().is_some());
}

fn mark_watchdog_hang_with_env(
    searched: &std::sync::atomic::AtomicBool,
    api: GraphicsApi,
    env_override: bool,
) {
    if env_override {
        return;
    }
    let Ok(guard) = WATCHDOG_DIR.lock() else {
        return;
    };
    if searched.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    if let Some(dir) = guard.as_ref() {
        let _ = std::fs::write(dir.join(WATCHDOG_MARKER), format!("api:{}\n", api.name()));
    }
}

/// Removes [`WATCHDOG_MARKER`] after a successful GPU device search, serialized with
/// [`mark_watchdog_hang`] under `WATCHDOG_DIR`.
pub fn clear_watchdog_hang() {
    let Ok(guard) = WATCHDOG_DIR.lock() else {
        return;
    };
    if let Some(dir) = guard.as_ref() {
        let _ = std::fs::remove_file(dir.join(WATCHDOG_MARKER));
    }
}

/// Next graphics API to try after `hung` timed out inside the driver on `os`.
pub fn fallback_api_for_hang(hung: GraphicsApi, os: &str) -> Option<GraphicsApi> {
    if os == "windows" {
        match hung {
            GraphicsApi::Auto | GraphicsApi::Vulkan => Some(GraphicsApi::Dx12),
            GraphicsApi::Dx12 => Some(GraphicsApi::OpenGl),
            GraphicsApi::OpenGl => None,
        }
    } else {
        match hung {
            GraphicsApi::Auto | GraphicsApi::Vulkan => Some(GraphicsApi::OpenGl),
            GraphicsApi::OpenGl | GraphicsApi::Dx12 => None,
        }
    }
}

/// Consumes [`WATCHDOG_MARKER`] in `dir` and, if `horizon-graphics.txt` still asks for the hung
/// API (or `auto`) and `HORIZON_GRAPHICS_API` is not set, records a `watchdogApi` hold in
/// `horizon-graphics.txt` without changing `graphicsApi` (#19573).
pub fn take_watchdog(dir: &std::path::Path, os: &str) -> Option<GraphicsApi> {
    take_watchdog_with_env(dir, os, GraphicsApi::from_env().is_some())
}

fn take_watchdog_with_env(
    dir: &std::path::Path,
    os: &str,
    env_override: bool,
) -> Option<GraphicsApi> {
    if env_override {
        return None;
    }
    let marker = dir.join(WATCHDOG_MARKER);
    let text = std::fs::read_to_string(&marker).ok()?;
    if os == "ios" {
        // Metal only: there is no other API to hold.
        let _ = std::fs::remove_file(&marker);
        return None;
    }
    let hung = text
        .lines()
        .find_map(|line| line.strip_prefix("api:"))
        .and_then(|v| GraphicsApi::from_name(v.trim()));
    let Some(hung) = hung else {
        let _ = std::fs::remove_file(&marker);
        return None;
    };
    let Some(next) = fallback_api_for_hang(hung, os) else {
        let _ = std::fs::remove_file(&marker);
        return None;
    };
    let file = dir.join(FILE);
    let settings = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            log::warn!(
                "Horizon renderer: the last start hung while picking a GPU ({}), but {FILE} can't be read ({e}); graphicsApi is unchanged",
                hung.name()
            );
            return None;
        }
    };
    let mut g = Graphics::parse(&settings);
    let current = g.effective_api();
    if current != GraphicsApi::Auto && current != hung {
        let _ = std::fs::remove_file(&marker);
        return None;
    }
    log::warn!(
        "Horizon renderer: the last start hung or crashed while picking a GPU with {}; holding graphics backend at {} for this driver",
        hung.name(),
        next.name()
    );
    g.watchdog_api = Some(next);
    g.watchdog_driver = None;
    if horizon_core::settings_file::write(&file, &g.serialize()).is_ok() {
        let _ = std::fs::remove_file(&marker);
    }
    Some(next)
}
/// How long a recovered device keeps presenting frames before its loss is forgiven: the same
/// minute in which `Game::recover_device` gives up on a second loss.
pub const HEALTHY_AFTER_RECOVERY: Duration = Duration::from_secs(60);

/// The window's graphics device was lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loss {
    /// The window's graphics driver (`output::window_driver`).
    pub driver: String,
    /// HDR output was on.
    pub hdr: bool,
}

/// The marker's text for a loss on a window whose driver is `driver`; `None` offscreen, which
/// never writes one.
pub fn loss_text(driver: Option<&str>, hdr: bool) -> Option<String> {
    Some(format!("driver:{}\nhdr:{hdr}\n", driver?))
}

/// What a marker's text says; `None` for one it can't read.
pub fn parse_marker(text: &str) -> Option<Loss> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
    };
    Some(Loss {
        driver: field("driver")?.trim().to_owned(),
        hdr: field("hdr")?.trim().parse().ok()?,
    })
}

/// Take the last launch's loss after Settings::load resolved both graphics files. Only a
/// second failed launch can change Auto's search. A durable HDR hold is not a failure count.
pub fn take(dir: &std::path::Path, g: &mut Graphics) -> Proof {
    let no_env = GraphicsApi::from_env().is_none() && std::env::var_os("WGPU_BACKEND").is_none();
    let auto = no_env && g.effective_api() == GraphicsApi::Auto;
    let proof = consume(dir, g, auto);
    *SEARCH.lock().unwrap_or_else(|e| e.into_inner()) = Search {
        avoid: if auto {
            g.lost_drivers.clone()
        } else {
            Vec::new()
        },
        skipped: Vec::new(),
        held: if no_env { held_api(g) } else { None },
    };
    proof
}

/// The API the watchdog holds Auto on; `None` when the player chose one.
fn held_api(g: &Graphics) -> Option<GraphicsApi> {
    g.watchdog_api.filter(|_| g.api == GraphicsApi::Auto)
}

fn consume(dir: &std::path::Path, g: &mut Graphics, auto: bool) -> Proof {
    let marker = dir.join(MARKER);
    let Ok(text) = std::fs::read_to_string(&marker) else {
        return Proof::default();
    };
    let Some(loss) = parse_marker(&text) else {
        let _ = std::fs::remove_file(&marker);
        return Proof::default();
    };
    let repeat = auto
        && text.lines().any(|line| line == "repeat:true")
        && matches!(
            loss.driver.split_once(' '),
            Some(("Vulkan" | "Dx12" | "Gl", _))
        );
    if loss.hdr {
        g.safe_start = Some(loss.driver.clone());
    }
    if repeat && !g.lost_drivers.contains(&loss.driver) {
        g.lost_drivers.push(loss.driver.clone());
    }
    let proof = Proof {
        previous: auto.then(|| loss.driver.clone()),
        ..Proof::default()
    };
    if loss.hdr || repeat {
        log::warn!(
            "Horizon renderer: applying recovery settings after device loss on {}",
            loss.driver
        );
        // Keep a marker we could not persist, including when load returned defaults for
        // an unreadable file. This window can still use the in-memory recovery settings.
        if std::fs::read_to_string(dir.join(FILE))
            .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
            || g.try_save(dir).is_err()
        {
            log::warn!("Horizon renderer: could not save recovery settings, keeping the marker");
            return proof;
        }
    }
    let _ = std::fs::remove_file(&marker);
    proof
}

/// Like the startup watchdog, the boot renderer and the game share one window search.
/// A driver change must take effect before opening the device, not one launch later.
#[derive(Default)]
struct Search {
    avoid: Vec<String>,
    skipped: Vec<String>,
    /// The watchdog's hold on Auto at the start.
    held: Option<GraphicsApi>,
}
static SEARCH: std::sync::Mutex<Search> = std::sync::Mutex::new(Search {
    avoid: Vec::new(),
    skipped: Vec::new(),
    held: None,
});

impl Search {
    fn skip(&mut self, driver: &str) -> bool {
        if !self.avoid.iter().any(|d| d == driver) {
            return false;
        }
        if !self.skipped.iter().any(|d| d == driver) {
            self.skipped.push(driver.to_owned());
        }
        true
    }

    /// Keep only failures actually encountered on this machine. If even the last
    /// backend failed, Auto's final pass had to reuse a deferred device. Start over.
    fn settle(&mut self, driver: &str) -> &[String] {
        if self.skipped.iter().any(|d| d == driver) {
            self.skipped.clear();
        }
        self.avoid.clone_from(&self.skipped);
        &self.skipped
    }
}

/// Whether the search starts with `api` because of the watchdog's hold, not the player's choice.
pub(super) fn holds(api: GraphicsApi) -> bool {
    SEARCH.lock().unwrap_or_else(|e| e.into_inner()).held == Some(api)
}

pub(super) fn skip_after_loss(info: &wgpu::AdapterInfo) -> bool {
    let mut search = SEARCH.lock().unwrap_or_else(|e| e.into_inner());
    !search.avoid.is_empty() && search.skip(&super::output::window_driver(info))
}

impl Graphics {
    /// An explicit selection, including Auto, releases the current and saved API holds.
    pub fn clear_api_holds(&mut self) {
        self.watchdog_api = None;
        self.watchdog_driver = None;
        SEARCH.lock().unwrap_or_else(|e| e.into_inner()).held = None;
        if !self.lost_drivers.is_empty() {
            self.lost_drivers.clear();
            *SEARCH.lock().unwrap_or_else(|e| e.into_inner()) = Search::default();
        }
    }

    /// Whether the device-loss hold keeps HDR output back on a window whose driver is `driver`.
    pub(crate) fn safe_start_holds_hdr(&self, driver: &str) -> bool {
        self.safe_start.as_deref() == Some(driver)
    }

    /// The window's renderer runs on `driver`: a device-loss or watchdog-step-down hold on another
    /// driver (an update, another GPU) is dropped, so HDR output and the configured `graphicsApi`
    /// are tried again. True when it changed.
    pub(crate) fn settle_safe_start(&mut self, driver: &str) -> bool {
        let mut changed = false;
        if self
            .safe_start
            .as_deref()
            .is_some_and(|held| held != driver)
        {
            self.safe_start = None;
            changed = true;
        }
        if !self.lost_drivers.is_empty() {
            let mut search = SEARCH.lock().unwrap_or_else(|e| e.into_inner());
            let retained = search.settle(driver);
            if self.lost_drivers != retained {
                self.lost_drivers = retained.to_vec();
                changed = true;
            }
        }
        if self.watchdog_api.is_some() {
            match self.watchdog_driver.as_deref() {
                None => {
                    self.watchdog_driver = Some(driver.to_owned());
                    changed = true;
                }
                Some(held) if held != driver => {
                    self.watchdog_api = None;
                    self.watchdog_driver = None;
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }
}

/// Removes the [`MARKER`] beside `options` (the player's `options.txt`).
pub fn clear(options: &std::path::Path) {
    let _ = std::fs::remove_file(options.with_file_name(MARKER));
}

/// Whether this run wrote the [`MARKER`], and when it may go as frames are presented:
/// [`HEALTHY_AFTER_RECOVERY`] after the recovery. A run never removes another one's.
#[derive(Clone, Debug, Default)]
pub struct Proof {
    previous: Option<String>,
    wrote: bool,
    healthy_at: Option<Instant>,
}
impl Proof {
    /// Only the previous launch counts. Rebuilding the same device twice in this
    /// process must not manufacture a second failed start.
    pub fn record(&mut self, marker: &std::path::Path, driver: Option<&str>, hdr: bool) {
        if let Some(mut text) = loss_text(driver, hdr) {
            if self.previous.as_deref() == driver {
                text.push_str("repeat:true\n");
            }
            if std::fs::write(marker, text).is_ok() {
                self.lost();
            }
        }
    }
    /// This run wrote the marker of a device loss.
    pub fn lost(&mut self) {
        self.wrote = true;
        self.healthy_at = None;
    }
    pub fn recovered(&mut self, now: Instant) {
        self.healthy_at = Some(now + HEALTHY_AFTER_RECOVERY);
    }
    /// A frame was presented at `now`: true, once, when this run's marker can go.
    pub fn presented(&mut self, now: Instant) -> bool {
        if self.previous.is_some() && !self.wrote && self.healthy_at.is_none() {
            self.recovered(now);
        }
        self.healthy_at.is_some_and(|at| now >= at) && self.exit()
    }
    /// The run ends cleanly: true when it has a marker of its own to remove.
    pub fn exit(&mut self) -> bool {
        std::mem::take(self).wrote
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NV: &str = "Dx12 10de:25a9 NVIDIA GeForce RTX 2050; ; 32.0.16.2124; os";
    const NV_NEW: &str = "Dx12 10de:25a9 NVIDIA GeForce RTX 2050; ; 32.0.16.2200; os";

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("horizon-safe-start-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Offscreen writes no marker; a window's reads back.
    #[test]
    fn offscreen_writes_no_marker_and_a_window_s_reads_back() {
        assert_eq!(loss_text(None, true), None);
        let text = loss_text(Some(NV), true).unwrap();
        let loss = Loss {
            driver: NV.into(),
            hdr: true,
        };
        assert_eq!(parse_marker(&text), Some(loss));
        assert_eq!(parse_marker("driver:x\n"), None);
        assert_eq!(parse_marker("driver:x\nhdr:fal"), None);
    }

    /// A loss with HDR output on is saved as a hold on its driver, keeping the file's other
    /// lines, and the marker goes; with HDR output off nothing is held.
    #[test]
    fn a_loss_with_hdr_on_is_held_once_saved() {
        let dir = scratch("take");
        let marker = dir.join(MARKER);
        std::fs::write(&marker, loss_text(Some(NV), false).unwrap()).unwrap();
        let mut g = Graphics::default();
        consume(&dir, &mut g, true);
        assert_eq!(g.safe_start, None);
        assert!(!marker.exists());
        assert!(!dir.join(FILE).exists());

        std::fs::write(dir.join(FILE), "hdrFailedStart:other\n").unwrap();
        std::fs::write(&marker, loss_text(Some(NV), true).unwrap()).unwrap();
        let mut g = Graphics::load(&dir);
        consume(&dir, &mut g, true);
        assert_eq!(g.safe_start.as_deref(), Some(NV));
        assert!(!marker.exists());
        let saved = Graphics::parse(&std::fs::read_to_string(dir.join(FILE)).unwrap());
        assert_eq!(saved.safe_start.as_deref(), Some(NV));
        assert_eq!(saved.hdr_failed_start.as_deref(), Some("other"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_consecutive_failed_starts_on_the_same_driver_defer_it_in_auto() {
        let dir = scratch("second_loss");
        let marker = dir.join(MARKER);
        let mut g = Graphics::default();
        let mut first = Proof::default();
        first.record(&marker, Some(NV), true);
        first.record(&marker, Some(NV), true);
        let mut second = consume(&dir, &mut g, true);
        assert!(g.lost_drivers.is_empty());
        assert_eq!(g.safe_start.as_deref(), Some(NV));
        let now = Instant::now();
        second.presented(now);
        second.presented(now + HEALTHY_AFTER_RECOVERY);
        second.record(&marker, Some(NV), false);
        let mut third = consume(&dir, &mut g, true);
        assert!(
            g.lost_drivers.is_empty(),
            "a healthy start broke the streak"
        );
        third.record(&marker, Some(NV_NEW), false);
        let mut fourth = consume(&dir, &mut g, true);
        assert!(g.lost_drivers.is_empty(), "updated driver");
        fourth.record(&marker, Some(NV_NEW), false);
        consume(&dir, &mut g, true);
        assert!(!marker.exists());
        let saved = Graphics::parse(&std::fs::read_to_string(dir.join(FILE)).unwrap());
        assert_eq!(saved.effective_api(), GraphicsApi::Auto);
        let mut search = Search {
            avoid: saved.lost_drivers,
            ..Default::default()
        };
        assert!(!search.skip(NV));
        assert!(search.skip(NV_NEW));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_defers_each_failed_device_until_it_runs_out_of_alternatives() {
        let dir = scratch("all_backends");
        let mut run = Proof::default();
        for (driver, expected) in [
            ("Vulkan gpu", vec!["Vulkan gpu"]),
            (NV, vec!["Vulkan gpu", NV]),
            ("Gl gpu", vec!["Vulkan gpu", NV, "Gl gpu"]),
        ] {
            for _ in 0..2 {
                run.record(&dir.join(MARKER), Some(driver), false);
                run = consume(&dir, &mut Graphics::load(&dir), true);
            }
            assert_eq!(Graphics::load(&dir).lost_drivers, expected);
        }
        let mut search = Search {
            avoid: Graphics::load(&dir).lost_drivers,
            ..Default::default()
        };
        assert!(search.skip("Vulkan gpu"));
        assert!(search.skip(NV));
        assert!(search.skip("Gl gpu"));
        assert!(search.settle("Vulkan gpu").is_empty());
        assert!(!search.skip("Vulkan gpu"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deferred_discrete_gpu_leaves_the_integrated_gpu_on_the_same_api_available() {
        use super::super::surface_setup::{AdapterChoice, pick_adapter};
        let mut search = Search {
            avoid: vec![NV.to_owned()],
            ..Default::default()
        };
        let choices = [
            (NV, wgpu::DeviceType::DiscreteGpu),
            ("Dx12 integrated", wgpu::DeviceType::IntegratedGpu),
        ]
        .map(|(driver, kind)| AdapterChoice {
            kind,
            presents: true,
            tried: search.skip(driver),
        });
        assert_eq!(pick_adapter(&choices, false), Some(1));
        assert_eq!(search.settle("Dx12 integrated"), [NV]);
    }

    #[test]
    fn an_options_preference_prevents_the_auto_fallback() {
        let dir = scratch("manual");
        let path = dir.join("options.txt");
        std::fs::write(
            &path,
            format!(
                "version:{}\npreferredGraphicsBackend:vulkan\n",
                horizon_world::DATA_VERSION
            ),
        )
        .unwrap();
        std::fs::write(dir.join(FILE), "graphicsApi:auto\n").unwrap();
        std::fs::write(
            dir.join(MARKER),
            format!("driver:{NV}\nhdr:false\nrepeat:true\n"),
        )
        .unwrap();
        let mut g = crate::settings::Settings::load(&path).horizon;
        take(&dir, &mut g);
        assert_eq!(g.effective_api(), GraphicsApi::Vulkan);
        assert!(g.lost_drivers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A settings file that can't be read (a folder in its place, on every system) is left
    /// alone. Recovery works in memory and the marker stays for a later start.
    #[test]
    fn an_unreadable_settings_file_keeps_the_marker() {
        let dir = scratch("unreadable");
        std::fs::create_dir(dir.join(FILE)).unwrap();
        std::fs::write(
            dir.join(MARKER),
            format!("driver:{NV}\nhdr:true\nrepeat:true\n"),
        )
        .unwrap();
        let mut g = Graphics::default();
        consume(&dir, &mut g, true);
        assert_eq!(g.safe_start.as_deref(), Some(NV));
        assert_eq!(g.lost_drivers, [NV]);
        assert!(dir.join(MARKER).exists());
        assert!(dir.join(FILE).is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The hold applies on its driver only, never offscreen (no driver), and goes when the
    /// window starts on another driver.
    #[test]
    fn the_hold_goes_with_the_driver() {
        let mut g = Graphics {
            safe_start: Some(NV.into()),
            ..Graphics::default()
        };
        assert!(super::super::output::held(&g, Some(NV)));
        assert!(!super::super::output::held(&g, None));
        assert!(!g.safe_start_holds_hdr(NV_NEW));
        assert!(!g.settle_safe_start(NV));
        assert!(g.settle_safe_start(NV_NEW));
        assert_eq!(g.safe_start, None);
    }

    /// Only the run that wrote the marker removes it: after a minute of frames following its
    /// recovery, or at a clean exit.
    #[test]
    fn a_run_removes_only_its_own_marker() {
        let t = Instant::now();
        let mut other = Proof::default();
        assert!(!other.presented(t + HEALTHY_AFTER_RECOVERY));
        assert!(!other.exit());

        let mut own = Proof::default();
        own.lost();
        own.recovered(t);
        assert!(!own.presented(t + Duration::from_secs(59)));
        assert!(own.presented(t + HEALTHY_AFTER_RECOVERY));
        assert!(!own.presented(t + Duration::from_secs(120)));
        assert!(!own.exit());

        own.lost();
        assert!(own.exit());
    }

    /// #32817: the launcher's note after a Vulkan crash leads the next start's search to OpenGL
    /// before software rendering; DirectX 12 the player chose stays alone.
    #[test]
    fn a_note_about_vulkan_opens_the_search_to_opengl() {
        use super::super::device::device_search;
        use wgpu::Backends;
        let dir = scratch("note");
        let search = |settings: &str| {
            std::fs::write(dir.join(FILE), settings).unwrap();
            std::fs::write(dir.join(WATCHDOG_MARKER), "api:vulkan\n").unwrap();
            take_watchdog_with_env(&dir, "windows", false);
            let g = Graphics::load(&dir);
            let api = g.effective_api();
            let held = held_api(&g) == Some(api);
            device_search(api, "windows", "x86_64", false, false, held)
        };
        let (dx12, gl) = (vec![Backends::DX12], vec![Backends::GL]);
        assert_eq!(
            search("graphicsApi:auto\n")[..3],
            [(dx12.clone(), false), (gl, false), (dx12.clone(), true)]
        );
        assert_eq!(
            search("graphicsApi:dx12\n"),
            [(dx12.clone(), false), (dx12, true)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watchdog_hang_steps_down_graphics_api_and_respects_manual_override() {
        let dir = scratch("watchdog_step_down");
        std::fs::write(dir.join(WATCHDOG_MARKER), "api:auto\n").unwrap();
        assert_eq!(
            take_watchdog_with_env(&dir, "windows", false),
            Some(GraphicsApi::Dx12)
        );
        assert!(!dir.join(WATCHDOG_MARKER).exists());
        let mut saved = Graphics::parse(&std::fs::read_to_string(dir.join(FILE)).unwrap());
        assert_eq!(saved.api, GraphicsApi::Auto);
        assert_eq!(saved.watchdog_api, Some(GraphicsApi::Dx12));
        assert_eq!(saved.effective_api(), GraphicsApi::Dx12);

        // Settling on the active driver keeps the hold; changing drivers drops it.
        assert!(saved.settle_safe_start(NV));
        assert_eq!(saved.watchdog_driver.as_deref(), Some(NV));
        assert!(!saved.settle_safe_start(NV));
        assert_eq!(saved.watchdog_api, Some(GraphicsApi::Dx12));
        assert!(saved.settle_safe_start(NV_NEW));
        assert_eq!(saved.watchdog_api, None);
        assert_eq!(saved.watchdog_driver, None);
        assert_eq!(saved.effective_api(), GraphicsApi::Auto);

        // Second hang on dx12 steps down to opengl on Windows without mutating graphicsApi.
        std::fs::write(dir.join(WATCHDOG_MARKER), "api:dx12\n").unwrap();
        assert_eq!(
            take_watchdog_with_env(&dir, "windows", false),
            Some(GraphicsApi::OpenGl)
        );
        let saved2 = Graphics::parse(&std::fs::read_to_string(dir.join(FILE)).unwrap());
        assert_eq!(saved2.api, GraphicsApi::Auto);
        assert_eq!(saved2.watchdog_api, Some(GraphicsApi::OpenGl));

        // Third hang on opengl has no further fallback.
        std::fs::write(dir.join(WATCHDOG_MARKER), "api:opengl\n").unwrap();
        assert_eq!(take_watchdog_with_env(&dir, "windows", false), None);

        // Manual override in horizon-graphics.txt is preserved.
        let manual = Graphics {
            api: GraphicsApi::OpenGl,
            ..Graphics::default()
        };
        manual.save(&dir);
        std::fs::write(dir.join(WATCHDOG_MARKER), "api:vulkan\n").unwrap();
        assert_eq!(take_watchdog_with_env(&dir, "windows", false), None);
        let after_manual = Graphics::parse(&std::fs::read_to_string(dir.join(FILE)).unwrap());
        assert_eq!(after_manual.api, GraphicsApi::OpenGl);
        assert_eq!(after_manual.watchdog_api, None);

        // Linux steps down from auto/vulkan to opengl without mutating graphicsApi.
        let linux_g = Graphics::default();
        linux_g.save(&dir);
        std::fs::write(dir.join(WATCHDOG_MARKER), "api:auto\n").unwrap();
        assert_eq!(
            take_watchdog_with_env(&dir, "linux", false),
            Some(GraphicsApi::OpenGl)
        );
        let after_linux = Graphics::parse(&std::fs::read_to_string(dir.join(FILE)).unwrap());
        assert_eq!(after_linux.api, GraphicsApi::Auto);
        assert_eq!(after_linux.watchdog_api, Some(GraphicsApi::OpenGl));

        // iOS has no other API: nothing is held, and the marker goes.
        Graphics::default().save(&dir);
        std::fs::write(dir.join(WATCHDOG_MARKER), "api:auto\n").unwrap();
        assert_eq!(take_watchdog_with_env(&dir, "ios", false), None);
        let after_ios = Graphics::parse(&std::fs::read_to_string(dir.join(FILE)).unwrap());
        assert_eq!(after_ios.watchdog_api, None);
        assert!(!dir.join(WATCHDOG_MARKER).exists());

        // HORIZON_GRAPHICS_API override skips both marking and stepping down the file setting.
        arm_watchdog_dir(&dir);
        let not_done = std::sync::atomic::AtomicBool::new(false);
        mark_watchdog_hang_with_env(&not_done, GraphicsApi::Vulkan, true);
        assert!(!dir.join(WATCHDOG_MARKER).exists());
        std::fs::write(dir.join(WATCHDOG_MARKER), "api:vulkan\n").unwrap();
        assert_eq!(take_watchdog_with_env(&dir, "windows", true), None);
        assert!(dir.join(WATCHDOG_MARKER).exists());
        let _ = std::fs::remove_file(dir.join(WATCHDOG_MARKER));

        // Delayed timeout callback after search completed must not leave a stale marker.
        let done = std::sync::atomic::AtomicBool::new(true);
        mark_watchdog_hang_with_env(&done, GraphicsApi::Vulkan, false);
        assert!(!dir.join(WATCHDOG_MARKER).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
