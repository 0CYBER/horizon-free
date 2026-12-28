//! Local graphics trial planning. The caller persists the session before running each trial.
//!
//! A trial is one game process at one render distance and graphics API. GPU culling is never
//! changed: every trial runs it on `auto`.
//! The plan is a pure function of the trials so far: it compares the available APIs at a probe
//! render distance, then fits frame time against render distance to find where each preset's
//! frame-rate target is met, and checks those distances with real trials.

use serde::{Deserialize, Serialize};

use crate::{Frames, Gpu, Kind, Report, HISTOGRAM_EDGES_MS};

pub const SESSION_VERSION: u32 = 2;
pub const WORKLOAD_REVISION: u32 = 2;
pub const SCENES: [&str; 3] = ["dense-terrain", "entities", "particles-weather"];
pub const LOAD_METRIC: &str = "startup.world_ms";

pub const MIN_RD: u32 = 2;
pub const MAX_RD: u32 = 64;
/// Where the compared APIs are measured.
pub const PROBE_RD: u32 = 16;
/// Quick measures no higher than this unless the cached world and the machine allow it.
pub const QUICK_RD: u32 = 32;
/// Render distances the search lands on are multiples of this from [`PERFORMANCE_RD`] up, so a
/// result reads "40", not "41", and neighbouring trials aren't within noise of each other.
const STEP: u32 = 4;
/// Performance keeps at least this render distance while it can still hold [`TARGET_FPS`].
pub const PERFORMANCE_RD: u32 = 8;
pub const TARGET_FPS: f64 = 60.0;
/// A frame this long or longer is a stutter.
const STUTTER_MS: f64 = 50.0;
/// Smaller differences between two trials are not measurable with one or two short samples.
const NOISE_FLOOR: f64 = 0.05;
/// A quick trial that took longer than this to load at [`QUICK_RD`] or more stops quick from
/// measuring any higher.
pub const QUICK_SLOW_LOAD_MS: f64 = 15_000.0;
/// A CPU or GPU frame time must exceed the other by this much to be called the limit.
const LIMIT_MARGIN: f64 = 1.15;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub graphics_api: String,
    pub render_distance: u32,
}

impl Profile {
    fn with(&self, graphics_api: &str, render_distance: u32) -> Self {
        Self {
            graphics_api: graphics_api.into(),
            render_distance,
        }
    }
}

/// The search's render distances: multiples of [`STEP`] from [`PERFORMANCE_RD`] up.
fn snap(rd: u32) -> u32 {
    if rd < PERFORMANCE_RD {
        rd
    } else {
        rd / STEP * STEP
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub gpu_vendor: String,
    pub gpu_name: String,
    #[serde(default)]
    pub gpu_backend: String,
    pub driver: String,
    pub game_build: String,
    pub workload_revision: u32,
}

impl Identity {
    pub fn new(gpu: &Gpu, game_build: impl Into<String>) -> Self {
        Self {
            gpu_vendor: gpu.vendor.clone(),
            gpu_name: gpu.name.clone(),
            gpu_backend: gpu.backend.to_ascii_lowercase(),
            driver: gpu.driver.clone(),
            game_build: game_build.into(),
            workload_revision: WORKLOAD_REVISION,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Quick,
    Thorough,
}

impl Mode {
    pub fn scenario(self) -> &'static str {
        match self {
            Self::Quick => "autotune-quick",
            Self::Thorough => "autotune-thorough",
        }
    }

    pub fn repeats(self) -> u32 {
        match self {
            Self::Quick => 1,
            Self::Thorough => 2,
        }
    }

    /// Every trial counts, including failed ones.
    fn max_trials(self) -> usize {
        match self {
            Self::Quick => 8,
            Self::Thorough => 14,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Crashed,
    TimedOut,
    Unavailable,
    Interrupted,
    /// The GPU has no adapter for the API, so the game started another one instead.
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", content = "result", rename_all = "snake_case")]
pub enum Outcome {
    Measured(Measurement),
    Failed(Failure),
}

/// What held a trial's frame rate down, from the median CPU and GPU frame times.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Limit {
    Cpu,
    Gpu,
    Even,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub avg_fps: f64,
    pub low_1pct_fps: f64,
    /// The lowest and highest of the repeats; equal for one repeat.
    pub avg_range: [f64; 2],
    pub low_range: [f64; 2],
    pub stutters: u32,
    pub limit: Limit,
    /// Startup to a loaded world. Not part of any comparison; it bounds how far quick goes.
    pub load_ms: f64,
}

impl Measurement {
    /// As [`Self::from_report`] makes them: every number positive, every range in order.
    fn is_valid(&self) -> bool {
        [self.avg_fps, self.low_1pct_fps, self.load_ms]
            .iter()
            .chain(&self.avg_range)
            .chain(&self.low_range)
            .all(|&value| positive(value))
            && self.avg_range[0] <= self.avg_range[1]
            && self.low_range[0] <= self.low_range[1]
    }

    /// The relative spread of the repeats.
    fn spread(&self) -> f64 {
        (self.avg_range[1] - self.avg_range[0]) / self.avg_fps
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trial {
    pub profile: Profile,
    /// `None` marks the candidate in flight, not a candidate waiting to run.
    pub outcome: Option<Outcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Performance,
    Balanced,
    Quality,
}

/// Why a preset has the render distance it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The 1% low holds [`TARGET_FPS`].
    Holds60,
    /// The 1% low holds [`TARGET_FPS`] and the average holds the display's refresh rate.
    HoldsRefresh { hz: u32 },
    /// The display's refresh rate can't be held on average; this is the Performance setting.
    RefreshUnreachable { hz: u32 },
    /// Not even the minimum render distance holds [`TARGET_FPS`]; this is the fastest option.
    FastestBelow60,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    pub preset: Preset,
    pub profile: Profile,
    /// Beyond what any trial measured.
    pub estimated: bool,
    pub basis: Basis,
}

/// Reading one checks it: the search over its trials relies on what [`Session::new`] and
/// [`Session::finish_report`] keep true, which a damaged or edited file may not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Saved")]
pub struct Session {
    version: u32,
    identity: Identity,
    base: Profile,
    mode: Mode,
    apis: Vec<String>,
    /// The render distance the cached benchmark world supports.
    world_rd: u32,
    refresh_hz: Option<u32>,
    trials: Vec<Trial>,
    excluded: Vec<Profile>,
}

/// A [`Session`] as its file has it.
#[derive(Deserialize)]
struct Saved {
    version: u32,
    identity: Identity,
    base: Profile,
    mode: Mode,
    apis: Vec<String>,
    world_rd: u32,
    #[serde(default)]
    refresh_hz: Option<u32>,
    trials: Vec<Trial>,
    #[serde(default)]
    excluded: Vec<Profile>,
}

impl TryFrom<Saved> for Session {
    type Error = &'static str;

    fn try_from(saved: Saved) -> Result<Self, Self::Error> {
        let session = Self {
            version: saved.version,
            identity: saved.identity,
            base: saved.base,
            mode: saved.mode,
            apis: saved.apis,
            world_rd: saved.world_rd,
            refresh_hz: saved.refresh_hz,
            trials: saved.trials,
            excluded: saved.excluded,
        };
        // Another version has rules of its own, and the caller drops it by its number.
        if session.version == SESSION_VERSION {
            session.check()?;
        }
        Ok(session)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// The 1% low holds [`TARGET_FPS`].
    Quality,
    /// Also the average holds the display's refresh rate.
    Balanced,
}

/// Frame time as `a + b * rd^2` milliseconds.
#[derive(Clone, Copy, Debug)]
struct Fit {
    a: f64,
    b: f64,
}

impl Fit {
    /// Least squares through (render distance, milliseconds) points of at least two distances.
    fn through(points: &[(f64, f64)]) -> Option<Self> {
        let n = points.len() as f64;
        let (sx, sy) = points
            .iter()
            .fold((0.0, 0.0), |(sx, sy), &(d, y)| (sx + d * d, sy + y));
        let (mx, my) = (sx / n, sy / n);
        let sxx: f64 = points.iter().map(|&(d, _)| (d * d - mx).powi(2)).sum();
        if points.len() < 2 || sxx < 1e-9 {
            return None;
        }
        let sxy: f64 = points.iter().map(|&(d, y)| (d * d - mx) * (y - my)).sum();
        let b = (sxy / sxx).max(0.0);
        Some(Self { a: my - b * mx, b })
    }

    /// The highest render distance that keeps a frame within `ms`; `None` below [`MIN_RD`].
    fn rd_within(self, ms: f64) -> Option<u32> {
        let rd = if self.b <= 1e-9 {
            if self.a > ms {
                return None;
            }
            MAX_RD as f64
        } else if ms <= self.a {
            return None;
        } else {
            ((ms - self.a) / self.b).sqrt()
        };
        (rd >= f64::from(MIN_RD)).then(|| (rd.floor() as u32).min(MAX_RD))
    }
}

/// Where one target's search stands.
struct Search {
    /// The best answer so far; `None` when the target can't be reached.
    rd: Option<u32>,
    estimated: bool,
    /// The next render distance to measure, until the search has settled.
    check: Option<u32>,
}

impl Session {
    /// Supply explicit API names in preference order. A supported API already selected in `base`
    /// goes first. `auto` is not a distinct backend and never enters the comparison.
    /// `world_rd` is how far the cached benchmark world reaches.
    pub fn new(
        identity: Identity,
        base: Profile,
        mode: Mode,
        supported_apis: &[&str],
        world_rd: u32,
    ) -> Self {
        let mut apis: Vec<String> = Vec::new();
        let ordered = std::iter::once(base.graphics_api.as_str())
            .filter(|api| supported_apis.contains(api))
            .chain(supported_apis.iter().copied());
        for api in ordered {
            if backend(api).is_some() && !apis.iter().any(|a| a == api) {
                apis.push(api.into());
            }
        }
        Self {
            version: SESSION_VERSION,
            identity,
            base,
            mode,
            apis,
            world_rd: world_rd.clamp(QUICK_RD, MAX_RD),
            refresh_hz: None,
            trials: Vec::new(),
            excluded: Vec::new(),
        }
    }

    /// Whether this is a session that `new` and the trials after it can have made.
    fn check(&self) -> Result<(), &'static str> {
        let once = |api: &String| self.apis.iter().filter(|a| *a == api).count() == 1;
        if !self
            .apis
            .iter()
            .all(|api| backend(api).is_some() && once(api))
        {
            return Err("the graphics APIs aren't a list of known ones");
        }
        if !(QUICK_RD..=MAX_RD).contains(&self.world_rd) {
            return Err("the benchmark world's render distance is out of range");
        }
        if self.refresh_hz == Some(0) {
            return Err("the refresh rate is zero");
        }
        if self.trials.len() > self.mode.max_trials() {
            return Err("there are more trials than the mode runs");
        }
        for (index, trial) in self.trials.iter().enumerate() {
            let Profile {
                graphics_api,
                render_distance,
            } = &trial.profile;
            if !self.apis.contains(graphics_api) || !(MIN_RD..=MAX_RD).contains(render_distance) {
                return Err(
                    "a trial's graphics API or render distance is not one the search tries",
                );
            }
            match &trial.outcome {
                None if index + 1 < self.trials.len() => {
                    return Err("a trial before the last one has no outcome");
                }
                Some(Outcome::Measured(m)) if !m.is_valid() => {
                    return Err("a trial's measurement is not a positive number");
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn base(&self) -> &Profile {
        &self.base
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn trials(&self) -> &[Trial] {
        &self.trials
    }

    /// The display's refresh rate the worker reported, else 60.
    pub fn refresh_hz(&self) -> u32 {
        self.refresh_hz.unwrap_or(60)
    }

    pub fn is_complete(&self) -> bool {
        self.pending().is_none() && self.next_profile().is_none()
    }

    pub fn pending(&self) -> Option<&Trial> {
        self.trials.last().filter(|trial| trial.outcome.is_none())
    }

    /// A new run on the same GPU, driver and build does not revisit combinations that failed.
    pub fn reuse_exclusions(&mut self, previous: &Self) {
        if self.identity != previous.identity {
            return;
        }
        self.excluded.clone_from(&previous.excluded);
        for trial in &previous.trials {
            if matches!(
                trial.outcome,
                Some(Outcome::Failed(
                    Failure::Crashed
                        | Failure::TimedOut
                        | Failure::Interrupted
                        | Failure::Unsupported
                ))
            ) && !self.excluded.contains(&trial.profile)
            {
                self.excluded.push(trial.profile.clone());
            }
        }
    }

    /// Marks the next candidate pending. Persist this session before launching the child.
    pub fn begin_trial(&mut self) -> Option<&Trial> {
        if self.pending().is_some() {
            return None;
        }
        let profile = self.next_profile()?;
        self.trials.push(Trial {
            profile,
            outcome: None,
        });
        self.pending()
    }

    /// Consumes a pending trial, recording `Unavailable` if the report is not comparable.
    /// Returns false only if nothing was pending.
    pub fn finish_report(&mut self, report: &Report) -> bool {
        let Some(trial) = self.pending() else {
            return false;
        };
        let fell_back = report
            .hardware
            .gpu
            .as_ref()
            .zip(backend(&trial.profile.graphics_api))
            .is_some_and(|(gpu, wanted)| gpu.backend != wanted);
        if fell_back {
            return self.finish(Outcome::Failed(Failure::Unsupported));
        }
        let measured = Measurement::from_report(report, self.mode, &trial.profile, &self.identity);
        if measured.is_some() && self.refresh_hz.is_none() {
            self.refresh_hz = report
                .hardware
                .display
                .as_ref()
                .and_then(|d| d.refresh_hz)
                .filter(|&hz| hz > 0);
        }
        self.finish(measured.map_or(Outcome::Failed(Failure::Unavailable), Outcome::Measured))
    }

    /// On recovery, use `Interrupted` for a saved trial whose outcome isn't known.
    pub fn fail_pending(&mut self, reason: Failure) -> bool {
        self.finish(Outcome::Failed(reason))
    }

    fn finish(&mut self, outcome: Outcome) -> bool {
        let Some(trial) = self.trials.last_mut().filter(|t| t.outcome.is_none()) else {
            return false;
        };
        trial.outcome = Some(outcome);
        true
    }

    fn tried(&self, profile: &Profile) -> bool {
        self.excluded.contains(profile) || self.trials.iter().any(|t| &t.profile == profile)
    }

    /// The highest render distance this session will measure.
    pub fn measure_cap(&self) -> u32 {
        match self.mode {
            Mode::Thorough => MAX_RD,
            Mode::Quick => {
                let slow = self.trials.iter().any(|t| {
                    measured(t).is_some_and(|m| {
                        t.profile.render_distance >= QUICK_RD && m.load_ms > QUICK_SLOW_LOAD_MS
                    })
                });
                if slow {
                    QUICK_RD
                } else {
                    self.world_rd
                }
            }
        }
    }

    /// The trial that comes next, from the trials so far.
    fn next_profile(&self) -> Option<Profile> {
        if self.trials.len() >= self.mode.max_trials() {
            return None;
        }
        for api in &self.apis {
            let probe = self.base.with(api, PROBE_RD);
            if !self.tried(&probe) {
                return Some(probe);
            }
        }
        let chosen = self.chosen()?.0.clone();
        let points = self.points(&chosen);
        if points.len() < 2 {
            let second = self.second_distance(points.first()?.1);
            let profile = chosen.with(&chosen.graphics_api, second);
            return (!self.tried(&profile)).then_some(profile);
        }
        // The first target whose next check is still untried: a tried Quality check must not hide
        // Balanced's.
        [Target::Quality, Target::Balanced]
            .into_iter()
            .filter_map(|target| self.search(&chosen, target).check)
            .map(|rd| chosen.with(&chosen.graphics_api, rd))
            .find(|profile| !self.tried(profile))
    }

    fn second_distance(&self, probe: &Measurement) -> u32 {
        if probe.low_1pct_fps < TARGET_FPS {
            PERFORMANCE_RD
        } else if self.mode == Mode::Thorough {
            40
        } else {
            QUICK_RD
        }
    }

    /// The API measured fastest at the probe distance. A later trial only replaces an earlier
    /// one (the current API comes first) when it is measurably faster.
    fn chosen(&self) -> Option<(&Profile, &Measurement)> {
        self.trials
            .iter()
            .filter(|t| t.profile.render_distance == PROBE_RD)
            .filter_map(|t| measured(t).map(|m| (&t.profile, m)))
            .reduce(|best, next| if faster(next.1, best.1) { next } else { best })
    }

    /// Measured (render distance, measurement) for one API, by distance.
    fn points(&self, profile: &Profile) -> Vec<(u32, &Measurement)> {
        let mut points: Vec<_> = self
            .trials
            .iter()
            .filter(|t| t.profile.graphics_api == profile.graphics_api)
            .filter_map(|t| measured(t).map(|m| (t.profile.render_distance, m)))
            .collect();
        points.sort_by_key(|p| p.0);
        points.dedup_by_key(|p| p.0);
        points
    }

    fn search(&self, profile: &Profile, target: Target) -> Search {
        let hz = f64::from(self.refresh_hz());
        let points = self.points(profile);
        let passes = |m: &Measurement| {
            m.low_1pct_fps >= TARGET_FPS && (target == Target::Quality || m.avg_fps >= hz)
        };
        let series = |value: fn(&Measurement) -> f64| {
            let ms: Vec<_> = points
                .iter()
                .map(|(rd, m)| (f64::from(*rd), 1000.0 / value(m)))
                .collect();
            Fit::through(&ms)
        };
        let low_limit = 1000.0 / TARGET_FPS;
        let predicted = series(|m| m.low_1pct_fps).map(|fit| {
            let low = fit.rd_within(low_limit);
            match target {
                Target::Quality => low,
                Target::Balanced => series(|m| m.avg_fps)
                    .and_then(|avg| avg.rd_within(1000.0 / hz))
                    .and_then(|avg| low.map(|low| low.min(avg))),
            }
        });
        let hi = points.iter().filter(|p| !passes(p.1)).map(|p| p.0).min();
        let lo = points
            .iter()
            .filter(|p| passes(p.1) && hi.is_none_or(|h| p.0 < h))
            .map(|p| p.0)
            .max();
        let cap = self.measure_cap();
        let predicted = predicted.flatten().map(snap);
        let done = |rd: Option<u32>, estimated| Search {
            rd,
            estimated,
            check: None,
        };
        match (lo, hi) {
            (None, None) => done(None, false),
            (None, Some(MIN_RD)) => done(None, false),
            (None, Some(h)) => {
                let rd = predicted.unwrap_or(MIN_RD).clamp(MIN_RD, h - 1);
                Search {
                    rd: Some(rd),
                    estimated: true,
                    check: Some(rd),
                }
            }
            (Some(l), Some(h)) if h - l <= STEP => done(Some(l), false),
            // A slow trial lowered the cap to or below the last passing distance: nothing higher is
            // measured, so the estimate stands.
            (Some(l), Some(_)) if l >= cap => done(Some(l), false),
            (Some(l), Some(h)) => {
                // Between two measured distances: the fit's guess, kept a step from both ends
                // where there is room and else halfway, and never past the cap.
                let guess = if h - l > 2 * STEP {
                    predicted.unwrap_or((l + h) / 2).clamp(l + STEP, h - STEP)
                } else {
                    snap((l + h) / 2)
                };
                Search {
                    rd: Some(l),
                    estimated: false,
                    check: Some(guess.min(cap).clamp(l + 1, h - 1)),
                }
            }
            (Some(l), None) => {
                let p = predicted.unwrap_or(l).clamp(l, MAX_RD);
                if l >= cap || (self.mode == Mode::Quick && l >= p) {
                    done(Some(p), p > l)
                } else {
                    Search {
                        rd: Some(p),
                        estimated: p > l,
                        check: Some(p.max(l + STEP).min(cap)),
                    }
                }
            }
        }
    }

    /// Up to three presets from the chosen API; empty until a measured
    /// comparison exists. When no render distance holds 60 FPS, just the fastest option.
    pub fn recommendations(&self) -> Vec<Recommendation> {
        if !self.is_complete() {
            return Vec::new();
        }
        let Some((chosen, _)) = self.chosen() else {
            return Vec::new();
        };
        let at = |rd: u32| chosen.with(&chosen.graphics_api, rd);
        let quality = self.search(chosen, Target::Quality);
        let Some(quality_rd) = quality.rd else {
            return if self.points(chosen).len() < 2 {
                Vec::new()
            } else {
                vec![Recommendation {
                    preset: Preset::Performance,
                    profile: at(MIN_RD),
                    estimated: false,
                    basis: Basis::FastestBelow60,
                }]
            };
        };
        let performance_rd = quality_rd.min(PERFORMANCE_RD);
        let hz = self.refresh_hz();
        let balanced = self.search(chosen, Target::Balanced);
        let (balanced_rd, balanced_basis, balanced_estimated) = match balanced.rd {
            Some(rd) => (
                rd.min(quality_rd),
                Basis::HoldsRefresh { hz },
                balanced.estimated,
            ),
            None => (performance_rd, Basis::RefreshUnreachable { hz }, false),
        };
        vec![
            Recommendation {
                preset: Preset::Performance,
                profile: at(performance_rd),
                estimated: quality.estimated && quality_rd <= PERFORMANCE_RD,
                basis: Basis::Holds60,
            },
            Recommendation {
                preset: Preset::Balanced,
                profile: at(balanced_rd),
                estimated: balanced_estimated,
                basis: balanced_basis,
            },
            Recommendation {
                preset: Preset::Quality,
                profile: at(quality_rd),
                estimated: quality.estimated,
                basis: Basis::Holds60,
            },
        ]
    }
}

fn measured(trial: &Trial) -> Option<&Measurement> {
    match trial.outcome.as_ref()? {
        Outcome::Measured(m) => Some(m),
        Outcome::Failed(_) => None,
    }
}

/// Whether `a` is measurably faster than `b`: beyond the noise floor and both samples' spread.
fn faster(a: &Measurement, b: &Measurement) -> bool {
    let noise = NOISE_FLOOR.max(a.spread()).max(b.spread());
    a.avg_fps > b.avg_fps * (1.0 + noise)
}

fn backend(api: &str) -> Option<&str> {
    match api {
        "vulkan" | "dx12" | "metal" => Some(api),
        "opengl" => Some("gl"),
        _ => None,
    }
}

fn positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

fn harmonic(values: impl Iterator<Item = f64>) -> f64 {
    let (n, sum) = values.fold((0.0, 0.0), |(n, sum), v| (n + 1.0, sum + 1.0 / v));
    n / sum
}

impl Measurement {
    fn from_report(
        report: &Report,
        mode: Mode,
        profile: &Profile,
        identity: &Identity,
    ) -> Option<Self> {
        let repeats = mode.repeats() as usize;
        let gpu = report.hardware.gpu.as_ref()?;
        let same_backend = identity.gpu_backend.is_empty()
            || gpu.backend.eq_ignore_ascii_case(&identity.gpu_backend);
        if report.kind != Kind::Game
            || report.conditions.scenario.as_deref() != Some(mode.scenario())
            || report
                .conditions
                .repeats
                .is_some_and(|n| n != mode.repeats())
            || report.conditions.render_distance != Some(profile.render_distance)
            || gpu.backend != backend(&profile.graphics_api)?
            || !gpu
                .name
                .trim()
                .eq_ignore_ascii_case(identity.gpu_name.trim())
            || (same_backend
                && !identity.driver.trim().is_empty()
                && !gpu
                    .driver
                    .trim()
                    .eq_ignore_ascii_case(identity.driver.trim()))
            || report.frames.len() != SCENES.len() * repeats
        {
            return None;
        }

        let load = report.metrics.get(LOAD_METRIC)?;
        if load.n != 1 || !positive(load.mean) {
            return None;
        }

        let mut samples = [[None::<&Frames>; 2]; SCENES.len()];
        for frame in &report.frames {
            let scene = SCENES
                .iter()
                .position(|&name| name == frame.phase.as_str())?;
            let repeat = frame.repeat as usize;
            if repeat >= repeats
                || samples[scene][repeat].is_some()
                || frame.frames == 0
                || !positive(frame.seconds)
                || !positive(frame.avg_fps)
                || !positive(frame.low_1pct_fps)
            {
                return None;
            }
            samples[scene][repeat] = Some(frame);
        }
        let blocks = |repeat: usize| {
            samples
                .iter()
                .map(move |scene| scene[repeat].expect("every scene and repeat is present"))
        };
        if samples
            .iter()
            .any(|s| s[..repeats].iter().any(Option::is_none))
        {
            return None;
        }
        let per_repeat = |value: fn(&Frames) -> f64| -> Vec<f64> {
            (0..repeats)
                .map(|r| harmonic(blocks(r).map(value)))
                .collect()
        };
        let (avgs, lows) = (per_repeat(|f| f.avg_fps), per_repeat(|f| f.low_1pct_fps));
        let range = |values: &[f64]| {
            [
                values.iter().copied().fold(f64::INFINITY, f64::min),
                values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            ]
        };
        let all = || (0..repeats).flat_map(blocks);
        let stutter_bucket = HISTOGRAM_EDGES_MS.partition_point(|&edge| edge < STUTTER_MS);
        let stutters = all()
            .map(|f| {
                f.histogram
                    .get(stutter_bucket..)
                    .map_or(0, |tail| tail.iter().sum::<u64>())
            })
            .sum::<u64>()
            .min(u64::from(u32::MAX)) as u32;
        let mean = |value: fn(&Frames) -> Option<f64>| {
            let values: Vec<f64> = all().filter_map(value).collect();
            (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
        };
        let limit = match (mean(|f| f.cpu_p50_ms), mean(|f| f.gpu_p50_ms)) {
            (Some(cpu), Some(gpu)) if gpu > cpu * LIMIT_MARGIN => Limit::Gpu,
            (Some(cpu), Some(gpu)) if cpu > gpu * LIMIT_MARGIN => Limit::Cpu,
            (Some(_), Some(_)) => Limit::Even,
            _ => Limit::Unknown,
        };
        let (avg_fps, low_1pct_fps) = (
            harmonic(avgs.iter().copied()),
            harmonic(lows.iter().copied()),
        );
        (positive(avg_fps) && positive(low_1pct_fps)).then_some(Self {
            avg_fps,
            low_1pct_fps,
            avg_range: range(&avgs),
            low_range: range(&lows),
            stutters,
            limit,
            load_ms: load.mean,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{App, Conditions, Display, Hardware, FORMAT, VERSION};

    use super::*;

    const APIS: [&str; 4] = ["vulkan", "opengl", "auto", "vulkan"];

    fn session(mode: Mode, world_rd: u32) -> Session {
        let base = Profile {
            graphics_api: "auto".into(),
            render_distance: 12,
        };
        Session::new(
            Identity::new(&Gpu::default(), "build"),
            base,
            mode,
            &APIS,
            world_rd,
        )
    }

    fn report(mode: Mode, backend: &str, rd: u32, frame_ms: f32, hz: u32) -> Report {
        let mut report = Report {
            format: FORMAT.into(),
            version: VERSION,
            kind: Kind::Game,
            created: String::new(),
            app: App::default(),
            hardware: Hardware {
                gpu: Some(Gpu {
                    backend: backend.into(),
                    ..Gpu::default()
                }),
                display: Some(Display {
                    refresh_hz: Some(hz),
                    ..Display::default()
                }),
                ..Hardware::default()
            },
            conditions: Conditions {
                scenario: Some(mode.scenario().into()),
                repeats: Some(mode.repeats()),
                render_distance: Some(rd),
                ..Conditions::default()
            },
            metrics: Default::default(),
            frames: Vec::new(),
            ab: None,
            label: None,
            local: Vec::new(),
        };
        report.metric(LOAD_METRIC, &[500.0]);
        for scene in SCENES {
            for repeat in 0..mode.repeats() {
                report
                    .frames
                    .push(Frames::of(scene, repeat, &[frame_ms; 8], &[], &[]).unwrap());
            }
        }
        report
    }

    /// Runs a whole session against a machine whose frame time is `a + b * rd^2` ms on Vulkan
    /// and `gl_factor` times that on OpenGL.
    fn run(mode: Mode, world_rd: u32, hz: u32, (a, b): (f64, f64), gl_factor: f64) -> Session {
        let mut session = session(mode, world_rd);
        while let Some(trial) = session.begin_trial() {
            let rd = trial.profile.render_distance;
            let gl = trial.profile.graphics_api == "opengl";
            let ms = (a + b * f64::from(rd * rd)) * if gl { gl_factor } else { 1.0 };
            let backend = if gl { "gl" } else { "vulkan" };
            session.finish_report(&report(mode, backend, rd, ms as f32, hz));
        }
        session
    }

    fn rds(session: &Session) -> Vec<u32> {
        session
            .recommendations()
            .iter()
            .map(|r| r.profile.render_distance)
            .collect()
    }

    #[test]
    fn quick_estimates_past_its_cap_and_checks_the_refresh_target() {
        // 3 + 0.005 rd^2 ms: 60 FPS lows need rd^2 <= 2733 (rd 52), 144 Hz needs rd^2 <= 788 (28).
        let session = run(Mode::Quick, 32, 144, (3.0, 0.005), 1.5);
        let presets = session.recommendations();
        assert_eq!(rds(&session), [8, 28, 52]);
        assert_eq!(presets[2].profile.graphics_api, "vulkan");
        assert!(presets[2].estimated, "52 is above the 32 quick measures");
        assert!(!presets[1].estimated, "28 was measured");
        assert!(session
            .trials()
            .iter()
            .all(|t| t.profile.render_distance <= 32));
        assert!(session.trials().len() <= Mode::Quick.max_trials());
    }

    #[test]
    fn a_cached_world_to_64_lets_quick_measure_the_check_trial() {
        let session = run(Mode::Quick, 64, 60, (3.0, 0.005), 1.5);
        assert_eq!(rds(&session), [8, 52, 52]);
        assert!(!session.recommendations()[2].estimated);
        assert!(session
            .trials()
            .iter()
            .any(|t| t.profile.render_distance == 52));
    }

    #[test]
    fn a_slow_load_at_32_keeps_quick_from_going_higher() {
        let mut session = session(Mode::Quick, 64);
        assert_eq!(session.measure_cap(), 64);
        let profile = Profile {
            graphics_api: "vulkan".into(),
            render_distance: QUICK_RD,
        };
        let mut slow = report(Mode::Quick, "vulkan", QUICK_RD, 5.0, 60);
        slow.metric(LOAD_METRIC, &[QUICK_SLOW_LOAD_MS + 1.0]);
        let m = Measurement::from_report(&slow, Mode::Quick, &profile, &session.identity).unwrap();
        session.trials.push(Trial {
            profile,
            outcome: Some(Outcome::Measured(m)),
        });
        assert_eq!(session.measure_cap(), QUICK_RD);
    }

    #[test]
    fn a_pc_that_cannot_hold_60_is_told_so_with_the_fastest_option() {
        let session = run(Mode::Quick, 32, 60, (30.0, 0.01), 1.0);
        let presets = session.recommendations();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].preset, Preset::Performance);
        assert_eq!(presets[0].profile.render_distance, MIN_RD);
        assert_eq!(presets[0].basis, Basis::FastestBelow60);
    }

    #[test]
    fn a_refresh_rate_that_cannot_be_averaged_falls_back_to_performance() {
        // 400 Hz needs 2.5 ms, but even render distance 2 takes 3.02 ms.
        let session = run(Mode::Quick, 32, 400, (3.0, 0.005), 1.0);
        let presets = session.recommendations();
        assert_eq!(presets[1].profile.render_distance, 8);
        assert_eq!(presets[1].basis, Basis::RefreshUnreachable { hz: 400 });
    }

    #[test]
    fn the_fit_predicts_the_distance_for_a_frame_time() {
        // Through (8, 10 ms) and (16, 22 ms): 0.0625 rd^2 + 6. 16.67 ms is rd^2 = 170.7, so 13.
        let fit = Fit::through(&[(8.0, 10.0), (16.0, 22.0)]).unwrap();
        assert_eq!(fit.rd_within(1000.0 / 60.0), Some(13));
        assert_eq!(fit.rd_within(5.0), None);
        assert!(Fit::through(&[(8.0, 10.0), (8.0, 11.0)]).is_none());
    }

    #[test]
    fn a_difference_inside_the_noise_is_not_ranked() {
        let mut session = session(Mode::Quick, 32);
        // The current API first (vulkan, base `auto` picks none), then opengl 2% faster.
        session.begin_trial().unwrap();
        session.finish_report(&report(Mode::Quick, "vulkan", 16, 10.0, 60));
        session.begin_trial().unwrap();
        session.finish_report(&report(Mode::Quick, "gl", 16, 9.8, 60));
        assert_eq!(session.chosen().unwrap().0.graphics_api, "vulkan");

        let mut session = self::session(Mode::Quick, 32);
        session.begin_trial().unwrap();
        session.finish_report(&report(Mode::Quick, "vulkan", 16, 10.0, 60));
        session.begin_trial().unwrap();
        session.finish_report(&report(Mode::Quick, "gl", 16, 8.0, 60));
        assert_eq!(session.chosen().unwrap().0.graphics_api, "opengl");
    }

    #[test]
    fn every_distance_it_measures_is_a_multiple_of_4() {
        let session = run(Mode::Thorough, 64, 144, (3.0, 0.005), 1.5);
        let distances: Vec<_> = session
            .trials()
            .iter()
            .map(|t| t.profile.render_distance)
            .collect();
        assert!(distances.iter().all(|rd| rd % 4 == 0), "{distances:?}");
    }

    #[test]
    fn resumes_an_interruption_and_skips_what_failed() {
        let mut session = session(Mode::Quick, 32);
        assert_eq!(
            session.begin_trial().unwrap().profile.graphics_api,
            "vulkan"
        );
        let saved = serde_json::to_string(&session).unwrap();
        let mut session: Session = serde_json::from_str(&saved).unwrap();
        assert!(session.begin_trial().is_none());
        assert!(session.fail_pending(Failure::Interrupted));
        assert_eq!(
            session.trials()[0].outcome,
            Some(Outcome::Failed(Failure::Interrupted))
        );
        let next = session.begin_trial().unwrap().profile.clone();
        assert_eq!(next.graphics_api, "opengl");

        // A new run on the same GPU and build does not try the interrupted API again.
        let mut again = self::session(Mode::Quick, 32);
        again.reuse_exclusions(&session);
        assert_eq!(again.begin_trial().unwrap().profile.graphics_api, "opengl");
    }

    /// `session` read back from its JSON after `edit`.
    fn reread(
        session: &Session,
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> serde_json::Result<Session> {
        let mut saved = serde_json::to_value(session).unwrap();
        edit(&mut saved);
        serde_json::from_value(saved)
    }

    #[test]
    fn a_session_reads_back_as_it_was_after_every_trial() {
        for mode in [Mode::Quick, Mode::Thorough] {
            for (world_rd, hz, cost) in [
                (32, 144, (3.0, 0.005)),
                (64, 60, (3.0, 0.005)),
                (0, 60, (30.0, 0.01)),
                (900, 400, (3.0, 0.5)),
                (48, 240, (0.5, 0.0)),
            ] {
                let mut session = session(mode, world_rd);
                loop {
                    assert_eq!(reread(&session, |_| {}).unwrap(), session);
                    let Some(trial) = session.begin_trial() else {
                        break;
                    };
                    let rd = trial.profile.render_distance;
                    let gl = trial.profile.graphics_api == "opengl";
                    assert_eq!(reread(&session, |_| {}).unwrap(), session);
                    let ms = cost.0 + cost.1 * f64::from(rd * rd);
                    let backend = if gl { "gl" } else { "vulkan" };
                    session.finish_report(&report(mode, backend, rd, ms as f32, hz));
                }
            }
        }
    }

    #[test]
    fn a_damaged_session_is_not_read() {
        use serde_json::json;
        let session = run(Mode::Quick, 32, 144, (30.0, 0.01), 1.5);
        let last = session.trials.len() - 1;
        for (at, value) in [
            // A failing trial at 1 or 0 left the search no distance below it.
            ("/trials/0/profile/render_distance", json!(1)),
            ("/trials/0/profile/render_distance", json!(0)),
            ("/trials/0/profile/render_distance", json!(MAX_RD + 1)),
            ("/trials/0/profile/graphics_api", json!("auto")),
            ("/trials/0/outcome", json!(null)),
            ("/trials/0/outcome/result/avg_fps", json!(0.0)),
            ("/trials/0/outcome/result/low_1pct_fps", json!(-1.0)),
            ("/trials/0/outcome/result/load_ms", json!(0.0)),
            ("/trials/0/outcome/result/avg_range", json!([2.0, 1.0])),
            ("/trials/0/outcome/result/low_range", json!([0.0, 1.0])),
            ("/world_rd", json!(0)),
            ("/world_rd", json!(MAX_RD + 1)),
            ("/refresh_hz", json!(0)),
            ("/apis", json!(["vulkan", "opengl", "auto"])),
            ("/apis", json!(["vulkan", "opengl", "vulkan"])),
            ("/trials", json!(vec![session.trials[0].clone(); 9])),
        ] {
            let read = reread(&session, |saved| {
                *saved.pointer_mut(at).unwrap() = value.clone();
            });
            assert!(read.is_err(), "{at} = {value}");
        }
        // The trial in flight when the game stopped is the last one, and stays readable.
        let read = reread(&session, |saved| {
            saved["trials"][last]["outcome"] = json!(null);
        });
        assert!(read.unwrap().pending().is_some());
        // Another version is told by its number.
        let old = reread(&session, |saved| {
            saved["version"] = json!(1);
            saved["world_rd"] = json!(0);
        });
        assert_eq!(old.unwrap().version(), 1);
    }

    #[test]
    fn rejects_fallback_backends_wrong_distances_and_noncomparable_repeats() {
        let mut session = session(Mode::Thorough, 64);
        session.begin_trial().unwrap();
        // Vulkan was requested; the game fell back to OpenGL, which the GPU runs instead.
        session.finish_report(&report(Mode::Thorough, "gl", 16, 10.0, 60));
        assert_eq!(
            session.trials()[0].outcome,
            Some(Outcome::Failed(Failure::Unsupported))
        );

        session.begin_trial().unwrap();
        // The worker ran at another render distance than the one the trial asked for.
        session.finish_report(&report(Mode::Thorough, "gl", 12, 10.0, 60));
        assert_eq!(
            session.trials()[1].outcome,
            Some(Outcome::Failed(Failure::Unavailable))
        );
        assert!(session.recommendations().is_empty());
        assert!(session.begin_trial().is_none());
        assert!(session.is_complete());
    }
}
