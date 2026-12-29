//! The dedicated server's anticheat (`docs/anticheat.md`), without game state: the `[anticheat]`
//! section of `server.toml`, each player's bounded violation state, check modes, structured flag
//! context, and pure check rules.
//!
//! # Policy
//! - **Never auto-ban or auto-kick:** all permanent punishments are issued manually by moderators.
//! - **Per-check modes:** `disabled`, `log_only`, `alert_only`, `flag_only`, and
//!   `flag_and_temporary_restriction` (which only drops/blocks the targeted invalid action).
//! - **Zero-allocation hot path:** fixed-size per-player state, wall-clock VL decay, observation
//!   windows so single isolated outliers do not trigger restrictions or alerts.

use std::fmt;

use serde::{Deserialize, Serialize};

pub mod autoclicker;
pub mod cases;
pub mod combat;
pub mod export;
pub mod fp_guard;
pub mod inventory;
pub mod messages;
pub mod packets;
pub mod recorder;
pub mod rotation;
pub mod shadow;
pub mod timer;
pub mod world;

pub use cases::{
    AlertDecision, Case, CaseLabel, CaseStore, CheckEvidence, CheckFamily, FlagReport, HistoryRing,
    HistorySample, LabelDecision, PlayerProfile, RecommendedAction,
};
pub use export::{AnticheatHook, ExportConfig, ExportEnvelope, ExportEvent, Exporter, unix_ms};
pub use fp_guard::{
    BreakerTrip, CircuitBreaker, CircuitBreakerConfig, GraceConfig, GraceReason, GraceState,
    JitterConfig, RuledOutFactors, SignalKind, SkipMetrics,
};
pub use messages::{EnglishCatalog, MessageCatalog, MessageKey};
pub use recorder::RecorderConfig;

#[cfg(test)]
mod fuzz_tests;

/// Operating mode for an individual anticheat check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckMode {
    /// Check is completely inactive and skipped on the hot path.
    Disabled,
    /// Record flags to the structured log only; no moderator alerts or restrictions.
    #[default]
    LogOnly,
    /// Record flags and notify online moderators / console; no temporary restrictions.
    AlertOnly,
    /// Record flags, track VL/confidence, and notify moderators; no temporary restrictions.
    FlagOnly,
    /// Record flags, notify moderators, and apply targeted temporary action restrictions
    /// (e.g. drop invalid hit or ground claim) without kicking or banning.
    FlagAndTemporaryRestriction,
}

impl CheckMode {
    pub fn is_enabled(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    pub fn allows_alerts(self) -> bool {
        matches!(
            self,
            Self::AlertOnly | Self::FlagOnly | Self::FlagAndTemporaryRestriction
        )
    }

    pub fn allows_restrictions(self) -> bool {
        matches!(self, Self::FlagAndTemporaryRestriction)
    }

    /// Whether flags in this mode are recorded into moderator review cases
    /// (consumed by the moderator case store introduced in the stacked case-review PR).
    pub fn records_case(self) -> bool {
        matches!(self, Self::FlagOnly | Self::FlagAndTemporaryRestriction)
    }

    /// Whether this mode allows optional, manually-enabled auto-kick.
    pub fn allows_kick(self) -> bool {
        matches!(self, Self::FlagAndTemporaryRestriction)
    }
}

/// Extensible punishment policy (`[anticheat.punishment]`).
///
/// Auto-ban is intentionally absent: all permanent punishments are issued manually by moderators.
/// Auto-kick is disabled by default (`allow_auto_kick = false`) and requires explicit opt-in both
/// here and on the individual check.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PunishmentConfig {
    /// Master switch for optional auto-kick (default: `false`).
    pub allow_auto_kick: bool,
    /// Player-facing kick message when an opt-in check triggers auto-kick.
    /// Empty uses the translatable `multiplayer.disconnect.kicked` key.
    pub kick_reason: String,
}

/// Severity classification attached to a flag for moderator triage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    #[default]
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

/// Bounded, zero-allocation structured context for a single anticheat flag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlagContext {
    pub player_id: u128,
    pub check: Check,
    pub timestamp_ms: f64,
    pub vl: f32,
    pub confidence: f32,
    pub severity: Severity,
    pub ping_ms: u16,
    pub jitter_ms: u16,
    pub server_tick_ms: f32,
    pub observed: f64,
    pub expected: f64,
    pub temp_restriction_applied: bool,
}

impl fmt::Display for FlagContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "player={:032x} check={} ts_ms={:.0} vl={:.1} conf={:.2} sev={} ping={}ms jitter={}ms tick_ms={:.1} obs={:.3} exp={:.3} restricted={}",
            self.player_id,
            self.check.name(),
            self.timestamp_ms,
            self.vl,
            self.confidence,
            self.severity.as_str(),
            self.ping_ms,
            self.jitter_ms,
            self.server_tick_ms,
            self.observed,
            self.expected,
            self.temp_restriction_applied,
        )
    }
}

/// What one check's thresholds and decay are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Actions {
    pub mode: CheckMode,
    pub restrict: f32,
    pub alert: f32,
    /// Violation level lost each second (wall-clock).
    pub decay: f32,
    /// How long a temporary restriction stays active (ms); 0 = single-action only.
    pub restrict_duration_ms: u32,
    /// Minimum samples within the observation window before alerting or restricting.
    pub min_samples: u8,
    /// Optional per-check opt-in auto-kick (requires `[anticheat.punishment] allow_auto_kick = true`).
    pub auto_kick: bool,
    /// VL threshold for optional auto-kick (0.0 = disabled).
    pub kick_vl: f32,
    /// Minimum confidence in `[0.0, 1.0]` required for optional auto-kick.
    pub kick_min_confidence: f32,
    /// Minimum independent signals required for optional auto-kick.
    pub kick_min_signals: u8,
}

/// Per-tick CPU budget for expensive anticheat work (such as movement replay).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetConfig {
    /// Maximum client ticks replayed per server tick across all players (0 = unlimited).
    pub max_replay_ticks_per_server_tick: u32,
    /// Maximum microseconds per server tick spent in anticheat replay (0 = unlimited).
    pub max_tick_budget_us: u32,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            max_replay_ticks_per_server_tick: 256,
            max_tick_budget_us: 2000,
        }
    }
}

macro_rules! checks {
    ($(
        $(#[$doc:meta])*
        $field:ident: $Check:ident => $Config:ident [$mode:expr, $restrict:expr, $alert:expr, $decay:expr, $dur_ms:expr, $min_samples:expr] {
            $( $(#[$xdoc:meta])* $extra:ident: $ty:ty = $default:expr, )*
        }
    )*) => {
        /// Every check, in the order of the players' violation levels.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Check { $($Check,)* }

        impl Check {
            pub const ALL: &[Check] = &[$(Check::$Check,)*];
            /// Its name in `server.toml` and in alerts.
            pub fn name(self) -> &'static str {
                match self { $(Check::$Check => stringify!($field),)* }
            }
            /// Look up a check by its `server.toml` / alert name.
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($field) => Some(Check::$Check),)*
                    _ => None,
                }
            }
        }

        $(
            $(#[$doc])*
            #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
            #[serde(default, deny_unknown_fields)]
            pub struct $Config {
                pub enabled: bool,
                pub mode: CheckMode,
                pub restrict: f32,
                pub alert: f32,
                pub decay: f32,
                pub restrict_duration_ms: u32,
                pub min_samples: u8,
                pub auto_kick: bool,
                pub kick_vl: f32,
                pub kick_min_confidence: f32,
                pub kick_min_signals: u8,
                $( $(#[$xdoc])* pub $extra: $ty, )*
            }

            impl Default for $Config {
                fn default() -> Self {
                    Self {
                        enabled: true,
                        mode: $mode,
                        restrict: $restrict,
                        alert: $alert,
                        decay: $decay,
                        restrict_duration_ms: $dur_ms,
                        min_samples: $min_samples,
                        auto_kick: false,
                        kick_vl: 0.0,
                        kick_min_confidence: 0.9,
                        kick_min_signals: 2,
                        $($extra: $default,)*
                    }
                }
            }
        )*

        /// `server.toml`'s `[anticheat]`: on by default.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct Config {
            pub enabled: bool,
            /// Tell online moderators of an alert in their chat (the console and the log always are).
            pub alerts: bool,
            /// The permission level a player needs to see alerts, 0 to 4 (an operator's level is at
            /// most 4).
            pub alert_level: u8,
            /// Every flag, one line each, relative to the server's folder; empty: no file.
            pub log: String,
            /// Spare more players than vanilla's floating kick, as the Season 3 server did.
            pub lenient_floating: bool,
            /// `[anticheat.budget]`: per-tick CPU budget for anticheat replay.
            pub budget: BudgetConfig,
            /// `[anticheat.punishment]`: extensible punishment policy (auto-kick default off, no auto-ban).
            pub punishment: PunishmentConfig,
            /// `[anticheat.grace]`: per-transition mute/grace windows.
            pub grace: GraceConfig,
            /// `[anticheat.jitter]`: dynamic jitter tolerance and unstable-connection skip settings.
            pub jitter: JitterConfig,
            /// `[anticheat.circuit_breaker]`: automatic FP circuit breaker.
            pub circuit_breaker: CircuitBreakerConfig,
            /// Sliding observation window duration in milliseconds (default: 5000.0).
            pub observation_window_ms: f64,
            $(pub $field: $Config,)*
            /// `[anticheat.recorder]`: windows of play around each flag, written to files.
            pub recorder: RecorderConfig,
            /// `[anticheat.export]`: versioned hash-chained JSONL export (unkeyed, not signed).
            pub export: ExportConfig,
        }

        impl Default for Config {
            fn default() -> Self {
                Self {
                    enabled: true,
                    alerts: true,
                    alert_level: 2,
                    log: "logs/anticheat.log".into(),
                    lenient_floating: false,
                    budget: BudgetConfig::default(),
                    punishment: PunishmentConfig::default(),
                    grace: GraceConfig::default(),
                    jitter: JitterConfig::default(),
                    circuit_breaker: CircuitBreakerConfig::default(),
                    observation_window_ms: OBSERVATION_WINDOW_MS,
                    $($field: $Config::default(),)*
                    recorder: RecorderConfig::default(),
                    export: ExportConfig::default(),
                }
            }
        }

        impl Config {
            /// Whether `check` runs: the anticheat and the check both enabled and not `Disabled`.
            pub fn runs(&self, check: Check) -> bool {
                self.enabled
                    && match check {
                        $(Check::$Check => self.$field.enabled && self.$field.mode.is_enabled(),)*
                    }
            }

            pub fn actions(&self, check: Check) -> Actions {
                match check {
                    $(Check::$Check => {
                        let c = &self.$field;
                        Actions {
                            mode: if c.enabled { c.mode } else { CheckMode::Disabled },
                            restrict: c.restrict,
                            alert: c.alert,
                            decay: c.decay,
                            restrict_duration_ms: c.restrict_duration_ms,
                            min_samples: c.min_samples,
                            auto_kick: c.auto_kick,
                            kick_vl: c.kick_vl,
                            kick_min_confidence: c.kick_min_confidence,
                            kick_min_signals: c.kick_min_signals,
                        }
                    })*
                }
            }
        }
    };
}

checks! {
    /// Timer: more client ticks than the server's clock allows (a sped-up game).
    /// Logs only by default; supports jitter and tick-spike tolerance scaling.
    timer: Timer => TimerConfig [CheckMode::LogOnly, 2.0, 5.0, 0.05, 0, 2] {
        /// How far ahead of the clock, in milliseconds, a client may get before it is flagged.
        tolerance_ms: f64 = 300.0,
        /// The most time, in milliseconds, a quiet connection banks for the ticks that follow.
        max_lag_ms: f64 = 1000.0,
        /// Multiplier on measured jitter (ms) added to `tolerance_ms`.
        jitter_factor: f64 = 1.5,
        /// Extra tolerance (ms) granted for server tick spikes above 50 ms.
        tick_spike_tolerance_ms: f64 = 100.0,
    }

    /// Ground: a move claiming to end on the ground with nothing solid underneath (no-fall / jesus).
    /// Drops only the false ground claim when restricted; never kicks or bans.
    ground: Ground => GroundConfig [CheckMode::FlagAndTemporaryRestriction, 4.0, 8.0, 2.0, 500, 2] {
        /// Base server ticks after leaving ground during which a ground claim is excused.
        grace_ticks: u64 = 10,
        /// Multiplier for extra grace ticks derived from player ping.
        ping_grace_scale: f64 = 1.0,
    }

    /// Prediction: client ticks replayed with vanilla movement code and compared against reported position.
    prediction: Prediction => PredictionConfig [CheckMode::LogOnly, 5.0, 15.0, 2.0, 0, 2] {
        /// How far, in blocks, a move may land from where the replay puts it.
        tolerance: f64 = 0.03,
        /// Keep late ping replies diagnostic even when prediction acts on movement.
        log_only_unanswered: bool = false,
        /// Additional block tolerance per 100 ms of jitter.
        jitter_tolerance_blocks: f64 = 0.0005,
    }

    /// Blatant: gross speed or air flight far above what the replay allows.
    blatant: Blatant => BlatantConfig [CheckMode::LogOnly, 20.0, 20.0, 1.0, 500, 2] {
        /// Horizontal blocks/tick above the replay that count as a gross speed tick.
        speed: f64 = 0.25,
        /// Shadow score thresholds (log-only diagnostic).
        shadow_kick: f32 = 28.0,
        shadow_decay: f32 = 0.3,
        shadow_ticks: u32 = 40,
        shadow_window_s: u32 = 600,
    }

    /// Combat: attacks vanilla's client cannot send (missing swing, multi-target in one tick).
    /// Drops invalid attacks when restricted; never kicks or bans.
    combat: Combat => CombatConfig [CheckMode::FlagAndTemporaryRestriction, 3.0, 6.0, 0.5, 1000, 2] {
        /// Extra ticks of swing grace across packet-coalescing boundaries.
        swing_grace_ticks: u8 = 1,
    }

    /// Packets: packets an unmodified client cannot send (an impossible pitch, hotbar slot, key, sprint,
    /// sequence or tick order, a pong nobody asked for). One flag is enough; flags only, never drops
    /// or restricts.
    packets: Packets => PacketsConfig [CheckMode::LogOnly, 1.0, 1.0, 0.05, 0, 1] {
    }

    /// Reach: server-side PvP attack distance validation with fast-path and latency margin.
    /// Logs only by default; silently skipped when target position is unavailable.
    reach: Reach => ReachConfig [CheckMode::LogOnly, 5.0, 8.0, 0.5, 0, 3] {
        /// Base survival attack reach in blocks.
        survival_reach: f64 = 3.0,
        /// Base creative attack reach in blocks.
        creative_reach: f64 = 5.0,
        /// Base margin (blocks) for movement interpolation / hitbox edge.
        base_margin: f64 = 0.35,
        /// Extra margin (blocks) per 100 ms of player ping.
        latency_margin_per_100ms: f64 = 0.25,
        /// Maximum latency margin (blocks) granted regardless of ping.
        max_latency_margin: f64 = 0.75,
    }

    /// Rotation: aim statistics (snap-and-return spikes and constant-velocity aimbot sweeps).
    rotation: Rotation => RotationConfig [CheckMode::LogOnly, 8.0, 10.0, 0.4, 0, 2] {
        /// Minimum angular delta (degrees) considered a snap spike.
        snap_deg: f64 = 75.0,
    }

    /// Autoclicker: clicks at one steady rate for ten seconds, which no hand holds.
    autoclicker: Autoclicker => AutoclickerConfig [CheckMode::LogOnly, 8.0, 10.0, 0.4, 0, 2] {
        /// Slower clicking is not judged: a held use key alone swings five times a second.
        min_clicks_per_second: f64 = 8.0,
        /// How far, in clicks, the count may stray from one steady rate and still be a machine's.
        max_drift_clicks: f64 = 1.1,
    }

    /// Criticals: hits claimed in the air after a hop too low for a jump, made up so that the
    /// server counts them as critical.
    criticals: Criticals => CriticalsConfig [CheckMode::LogOnly, 6.0, 8.0, 0.5, 0, 3] {
        /// A rise of at least this many blocks is taken for a real jump (its first tick rises 0.42).
        max_hop: f64 = 0.2,
    }

    /// WorldInteraction: fast-break, nuker, and scaffold/fast-place cadence anomalies.
    world_interaction: WorldInteraction => WorldInteractionConfig [CheckMode::LogOnly, 8.0, 10.0, 0.5, 0, 2] {
        /// Minimum fraction of expected dig ticks allowed before flagging fast-break.
        fast_break_factor: f64 = 0.55,
        /// Maximum distinct survival block breaks allowed in a single client tick.
        max_breaks_per_tick: u16 = 2,
        /// Maximum block placements per second before flagging fast-place/scaffold burst. A held use
        /// key places five; fast clicking places one for each click.
        max_places_per_second: u16 = 30,
    }

    /// Inventory: clicking inside open containers while sprinting on, or at impossible burst rates.
    inventory: Inventory => InventoryConfig [CheckMode::LogOnly, 6.0, 8.0, 0.5, 0, 2] {
        /// Maximum container clicks per second before flagging.
        max_clicks_per_second: u16 = 20,
    }
}

/// How many checks there are.
pub const CHECKS: usize = Check::ALL.len();

impl Config {
    /// The `[anticheat]` section of a whole `server.toml`; the default (on) when it has none.
    pub fn from_server_toml(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct File {
            #[serde(default)]
            anticheat: Config,
        }
        let mut table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut only = toml::Table::new();
        if let Some(section) = table.remove("anticheat") {
            only.insert("anticheat".into(), section);
        }
        let file: File = only
            .try_into()
            .map_err(|e: toml::de::Error| format!("[anticheat]: {e}"))?;
        file.anticheat.check()?;
        Ok(file.anticheat)
    }

    /// Validate all configuration bounds.
    pub fn check(&self) -> Result<(), String> {
        if self.alert_level > 4 {
            return Err("anticheat: alert_level is a permission level from 0 to 4".into());
        }
        for &c in Check::ALL {
            let a = self.actions(c);
            if [a.restrict, a.alert, a.decay]
                .iter()
                .any(|v| !v.is_finite() || *v < 0.0)
            {
                return Err(format!(
                    "anticheat.{}: restrict, alert and decay are numbers from 0 up",
                    c.name()
                ));
            }
            if a.min_samples == 0 || usize::from(a.min_samples) > WINDOW_SAMPLES {
                return Err(format!(
                    "anticheat.{}: min_samples must be between 1 and {WINDOW_SAMPLES}",
                    c.name()
                ));
            }
            if !a.kick_vl.is_finite() || a.kick_vl < 0.0 {
                return Err(format!(
                    "anticheat.{}: kick_vl must be a number from 0 up",
                    c.name()
                ));
            }
            if !a.kick_min_confidence.is_finite() || !(0.0..=1.0).contains(&a.kick_min_confidence) {
                return Err(format!(
                    "anticheat.{}: kick_min_confidence must be in 0..=1",
                    c.name()
                ));
            }
            if a.kick_min_signals == 0 {
                return Err(format!(
                    "anticheat.{}: kick_min_signals must be at least 1",
                    c.name()
                ));
            }
        }
        if [
            self.timer.tolerance_ms,
            self.timer.max_lag_ms,
            self.timer.jitter_factor,
            self.timer.tick_spike_tolerance_ms,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.0)
        {
            return Err(
                "anticheat.timer: tolerance_ms, max_lag_ms, jitter_factor and tick_spike_tolerance_ms must be >= 0"
                    .into(),
            );
        }
        if !self.ground.ping_grace_scale.is_finite() || self.ground.ping_grace_scale < 0.0 {
            return Err("anticheat.ground: ping_grace_scale must be >= 0".into());
        }
        let tolerance = self.prediction.tolerance;
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err("anticheat.prediction: tolerance is a number of blocks above 0".into());
        }
        if !self.prediction.jitter_tolerance_blocks.is_finite()
            || self.prediction.jitter_tolerance_blocks < 0.0
        {
            return Err("anticheat.prediction: jitter_tolerance_blocks must be >= 0".into());
        }
        let speed = self.blatant.speed;
        if !speed.is_finite() || speed <= 0.0 {
            return Err("anticheat.blatant: speed is a number of blocks above 0".into());
        }
        let (kick, decay) = (self.blatant.shadow_kick, self.blatant.shadow_decay);
        if [kick, decay].iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(
                "anticheat.blatant: shadow_kick and shadow_decay are numbers from 0 up".into(),
            );
        }
        if [
            self.reach.survival_reach,
            self.reach.creative_reach,
            self.reach.base_margin,
            self.reach.latency_margin_per_100ms,
            self.reach.max_latency_margin,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.0)
        {
            return Err("anticheat.reach: reach and margin settings must be >= 0".into());
        }
        if !self.rotation.snap_deg.is_finite() || self.rotation.snap_deg <= 0.0 {
            return Err("anticheat.rotation: snap_deg must be > 0".into());
        }
        if !self.autoclicker.min_clicks_per_second.is_finite()
            || self.autoclicker.min_clicks_per_second <= 0.0
        {
            return Err("anticheat.autoclicker: min_clicks_per_second must be > 0".into());
        }
        if !self.autoclicker.max_drift_clicks.is_finite() || self.autoclicker.max_drift_clicks < 0.0
        {
            return Err("anticheat.autoclicker: max_drift_clicks must be >= 0".into());
        }
        if !self.criticals.max_hop.is_finite() || self.criticals.max_hop < 0.0 {
            return Err("anticheat.criticals: max_hop must be >= 0".into());
        }
        if !self.world_interaction.fast_break_factor.is_finite()
            || !(0.0..=1.0).contains(&self.world_interaction.fast_break_factor)
        {
            return Err("anticheat.world_interaction: fast_break_factor must be in 0..=1".into());
        }
        self.grace.check()?;
        self.jitter.check()?;
        self.circuit_breaker.check()?;
        if !self.observation_window_ms.is_finite() || self.observation_window_ms <= 0.0 {
            return Err("anticheat: observation_window_ms must be > 0".into());
        }
        self.recorder.check()?;
        self.export.check()
    }
}

/// What a flag leads to. Never auto-bans; optional auto-kick is off by default.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Verdict {
    /// The check's violation level after the flag.
    pub vl: f32,
    /// Confidence score in `[0.0, 1.0]` based on observation window & VL.
    pub confidence: f32,
    /// Triage severity for moderators.
    pub severity: Severity,
    /// Whether this flag should be logged.
    pub log: bool,
    /// Tell moderators and the console (at most once a second per check).
    pub alert: bool,
    /// Apply temporary action restriction (e.g. drop hit or ground claim).
    pub restrict: bool,
    /// Apply optional kick (only when explicitly enabled in both `[anticheat.punishment]` and check config).
    pub kick: bool,
}

/// Sliding observation window capacity per check.
const WINDOW_SAMPLES: usize = 16;

/// One check's log lines of a player's glide turns, not written more than once in a while.
#[derive(Clone, Copy, Debug, Default)]
pub struct GlideLog {
    /// The server tick the last line was written.
    pub at: Option<u64>,
    /// The turns since that wrote none, and the farthest any of them landed off, in blocks.
    pub held: u32,
    pub worst: f64,
}

/// One player's bounded anticheat state. Clean players cost nothing and allocate nothing.
#[derive(Clone, Debug)]
pub struct Player {
    vl: [f32; CHECKS],
    /// When each check last flagged, in milliseconds of the server's clock.
    flagged: [f64; CHECKS],
    /// When each check last alerted, in the same milliseconds.
    alerted: [Option<f64>; CHECKS],
    /// Wall-clock timestamp (ms) until which a temporary restriction remains active.
    restricted_until: [f64; CHECKS],
    /// Sliding observation window timestamps (ms) per check (`f64::NEG_INFINITY` = empty).
    window_ts: [[f64; WINDOW_SAMPLES]; CHECKS],
    /// Independent signal bitmask paired with each observation window entry.
    window_sig: [[u16; WINDOW_SAMPLES]; CHECKS],
    /// Per-player grace/mute expiration timestamps.
    pub grace: GraceState,
    /// Bounded inline ring buffer of recent tick samples for moderator evidence.
    pub history: HistoryRing,
    /// Lag-compensated target position history when this player is attacked.
    pub target_history: combat::TargetHistory,
    /// Rotation / aim delta tracker.
    pub rotation: rotation::RotationTracker,
    /// Its clicks per client tick, for `autoclicker`.
    pub autoclicker: autoclicker::ClickTracker,
    /// World interaction tracker (fast-break / nuker / scaffold).
    pub world_tracker: world::WorldTracker,
    /// Its dig packets as they arrive, for `autoclicker` and `world_interaction`.
    pub digs: world::DigPackets,
    /// Inventory click tracker.
    pub inventory_tracker: inventory::InventoryTracker,
    /// Its height since the ground last held it, for `criticals`.
    pub hop: combat::Hop,
    /// The client ticks whose packets the game has handled.
    pub handled_ticks: u64,
    /// Wall-clock timestamp (ms) of the player's most recent attack (for rotation combat window).
    pub last_attack_ms: f64,
    pub timer: timer::Balance,
    /// When `timer` was last given the time that passed.
    pub timer_at: Option<std::time::Instant>,
    /// The server tick and height where the ground last held the player.
    pub ground: Option<(u64, f64)>,
    /// Where `ground` last dropped a claim of the ground.
    pub ground_refused: Option<[f64; 3]>,
    /// The attacks of the client tick being heard.
    pub attacks: combat::Attacks,
    /// What the client sent last, for `packets`.
    pub packets: packets::Packets,
    /// Blatant's shadow score.
    pub shadow: shadow::Shadow,
    /// A glide's log lines: `blatant`'s, then `prediction`'s.
    pub glides: [GlideLog; 2],
}

impl Default for Player {
    fn default() -> Self {
        Self {
            vl: [0.0; CHECKS],
            flagged: [0.0; CHECKS],
            alerted: [None; CHECKS],
            restricted_until: [0.0; CHECKS],
            window_ts: [[f64::NEG_INFINITY; WINDOW_SAMPLES]; CHECKS],
            window_sig: [[0; WINDOW_SAMPLES]; CHECKS],
            grace: GraceState::default(),
            timer: timer::Balance::default(),
            timer_at: None,
            ground: None,
            ground_refused: None,
            attacks: combat::Attacks::default(),
            packets: packets::Packets::default(),
            shadow: shadow::Shadow::default(),
            glides: Default::default(),
            history: HistoryRing::default(),
            target_history: combat::TargetHistory::default(),
            rotation: rotation::RotationTracker::default(),
            autoclicker: autoclicker::ClickTracker::default(),
            world_tracker: world::WorldTracker::default(),
            digs: world::DigPackets::default(),
            inventory_tracker: inventory::InventoryTracker::default(),
            hop: combat::Hop::default(),
            handled_ticks: 0,
            last_attack_ms: f64::NEG_INFINITY,
        }
    }
}

/// What [`Player::vl`] and [`Player::flag`] count a server tick as, in milliseconds.
const TICK_MS: f64 = 50.0;

/// Whether a second that began at tick `start` is over at `tick`, both by [`Player::action_tick`].
/// A tick before `start` is: the client's own clock took over from the server's.
fn second_over(start: u64, tick: u64) -> bool {
    tick.checked_sub(start).is_none_or(|ticks| ticks >= 20)
}

/// A second, in milliseconds.
const SECOND_MS: f64 = 1000.0;

/// Observation window duration in milliseconds (5 seconds).
const OBSERVATION_WINDOW_MS: f64 = 5000.0;

/// Upper bound on any check's violation level so log-only drift cannot grow unbounded.
const MAX_VL: f32 = 200.0;

impl Player {
    /// The client tick of the packet the game handles now: one server tick may handle many after a
    /// lag spike. Server ticks for a client that never ended one.
    pub fn action_tick(&self, server_tick: u64) -> u64 {
        if self.handled_ticks > 0 {
            self.handled_ticks
        } else {
            server_tick
        }
    }

    /// The check's violation level at server tick `tick`.
    pub fn vl(&self, config: &Config, check: Check, tick: u64) -> f32 {
        self.vl_at(config, check, tick as f64 * TICK_MS)
    }

    /// The check's violation level at `now` (wall-clock ms), with decay since the last flag.
    pub fn vl_at(&self, config: &Config, check: Check, now: f64) -> f32 {
        let i = check as usize;
        if !now.is_finite() {
            return self.vl[i];
        }
        let seconds = ((now - self.flagged[i]) / SECOND_MS).max(0.0) as f32;
        (self.vl[i] - config.actions(check).decay * seconds).max(0.0)
    }

    /// Whether a temporary restriction for `check` is currently active at `now` (ms).
    pub fn is_restricted(&self, config: &Config, check: Check, now: f64) -> bool {
        let a = config.actions(check);
        if !a.mode.allows_restrictions() || !now.is_finite() {
            return false;
        }
        let i = check as usize;
        now < self.restricted_until[i]
    }

    /// `check` failed with `weight` at server tick `tick`.
    pub fn flag(&mut self, config: &Config, check: Check, weight: f32, tick: u64) -> Verdict {
        self.flag_at(config, check, weight, tick as f64 * TICK_MS)
    }

    /// `check` failed with `weight` at `now` (wall-clock ms).
    pub fn flag_at(&mut self, config: &Config, check: Check, weight: f32, now: f64) -> Verdict {
        self.flag_with_signals(config, check, weight, now, 1)
    }

    /// `check` failed with `weight` at `now` (wall-clock ms) for `signal`, accumulating distinct
    /// independent signals in the sliding observation window.
    pub fn flag_with_signal(
        &mut self,
        config: &Config,
        check: Check,
        weight: f32,
        now: f64,
        signal: SignalKind,
    ) -> Verdict {
        self.flag_inner(config, check, weight, now, Some(signal as u16), 1)
    }

    /// `check` failed with `weight` at `now` (wall-clock ms) with `independent_signals` corroborating it.
    pub fn flag_with_signals(
        &mut self,
        config: &Config,
        check: Check,
        weight: f32,
        now: f64,
        independent_signals: u8,
    ) -> Verdict {
        self.flag_inner(config, check, weight, now, None, independent_signals)
    }

    fn flag_inner(
        &mut self,
        config: &Config,
        check: Check,
        weight: f32,
        now: f64,
        signal_bits: Option<u16>,
        explicit_signals: u8,
    ) -> Verdict {
        let a = config.actions(check);
        if !config.enabled || !a.mode.is_enabled() || !now.is_finite() {
            return Verdict::default();
        }
        if self.grace.active_for(check, now).is_some() {
            return Verdict {
                vl: self.vl_at(config, check, now),
                ..Verdict::default()
            };
        }
        let i = check as usize;
        let cap = MAX_VL.max(a.restrict).max(a.alert).max(
            if config.punishment.allow_auto_kick && a.auto_kick {
                a.kick_vl
            } else {
                0.0
            },
        );
        let weight = if weight.is_finite() && weight > 0.0 {
            weight
        } else {
            0.0
        };
        if weight == 0.0 {
            return Verdict {
                vl: self.vl_at(config, check, now),
                ..Verdict::default()
            };
        }

        let vl = (self.vl_at(config, check, now) + weight).min(cap);
        self.vl[i] = vl;
        self.flagged[i] = now;

        // Sliding observation window tracking: evict expired entries and record `(now, signal)`.
        let win = config.observation_window_ms.max(1.0);
        let sig = signal_bits.unwrap_or(0);
        let mut inserted = false;
        let mut oldest_idx = 0usize;
        let mut oldest_ts = f64::INFINITY;
        for idx in 0..WINDOW_SAMPLES {
            let slot = &mut self.window_ts[i][idx];
            if slot.is_finite() && (now - *slot > win || now < *slot) {
                *slot = f64::NEG_INFINITY;
                self.window_sig[i][idx] = 0;
            }
            if !slot.is_finite() && !inserted {
                *slot = now;
                self.window_sig[i][idx] = sig;
                inserted = true;
            }
            if *slot < oldest_ts {
                oldest_ts = *slot;
                oldest_idx = idx;
            }
        }
        if !inserted {
            self.window_ts[i][oldest_idx] = now;
            self.window_sig[i][oldest_idx] = sig;
        }
        let mut window_count = 0u8;
        let mut active_sig_mask = 0u16;
        for idx in 0..WINDOW_SAMPLES {
            let ts = self.window_ts[i][idx];
            if ts.is_finite() && now >= ts && now - ts <= win {
                window_count = window_count.saturating_add(1);
                active_sig_mask |= self.window_sig[i][idx];
            }
        }
        let independent_signals = if signal_bits.is_some() {
            active_sig_mask.count_ones().max(1).min(u32::from(u8::MAX)) as u8
        } else {
            explicit_signals
        };

        let min_samples = a.min_samples.max(1);
        let sample_ratio = (f32::from(window_count) / f32::from(min_samples)).min(1.0);
        let vl_ratio = if a.restrict > 0.0 {
            (vl / a.restrict).min(1.0)
        } else if a.alert > 0.0 {
            (vl / a.alert).min(1.0)
        } else {
            (vl / 10.0).min(1.0)
        };
        let raw_confidence = (0.5 * sample_ratio + 0.5 * vl_ratio).clamp(0.0, 1.0);
        let raw_severity = if raw_confidence >= 0.9 && vl >= a.alert.max(a.restrict).max(1.0) * 1.5
        {
            Severity::Critical
        } else if raw_confidence >= 0.75 && (a.alert > 0.0 && vl >= a.alert) {
            Severity::High
        } else if raw_confidence >= 0.5 {
            Severity::Medium
        } else {
            Severity::Low
        };
        let (confidence, severity) =
            fp_guard::cap_by_signals(raw_confidence, raw_severity, independent_signals);

        let samples_met = window_count >= min_samples;
        let reached = |threshold: f32| threshold > 0.0 && vl >= threshold;

        let alert = a.mode.allows_alerts()
            && samples_met
            && reached(a.alert)
            && self.alerted[i].is_none_or(|t| now >= t + SECOND_MS);
        if alert {
            self.alerted[i] = Some(now);
        }

        let restrict = a.mode.allows_restrictions() && samples_met && reached(a.restrict);
        if restrict && a.restrict_duration_ms > 0 {
            self.restricted_until[i] =
                self.restricted_until[i].max(now + f64::from(a.restrict_duration_ms));
        }
        let kick = config.punishment.allow_auto_kick
            && a.auto_kick
            && a.mode.allows_kick()
            && samples_met
            && reached(a.kick_vl)
            && confidence >= a.kick_min_confidence
            && independent_signals >= a.kick_min_signals;

        Verdict {
            vl,
            confidence,
            severity,
            log: true,
            alert,
            restrict,
            kick,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Config {
        Config::default()
    }

    #[test]
    fn player_state_is_bounded_and_compact() {
        // Keep per-player anticheat state compact (<= 6 KiB) and free of heap allocations.
        assert!(
            std::mem::size_of::<Player>() <= 6144,
            "Player size grew to {} bytes",
            std::mem::size_of::<Player>()
        );
    }

    #[test]
    fn a_weight_that_is_not_a_number_from_0_up_flags_nothing() {
        let mut c = Config::default();
        c.blatant.mode = CheckMode::FlagAndTemporaryRestriction;
        c.blatant.restrict = 12.0;
        c.blatant.alert = 12.0;
        c.blatant.min_samples = 1;
        for weight in [f32::NAN, f32::NEG_INFINITY, -1.0, -0.0] {
            let mut p = Player::default();
            assert_eq!(p.flag(&c, Check::Blatant, 3.0, 10).vl, 3.0);
            let v = p.flag(&c, Check::Blatant, weight, 10);
            assert_eq!((v.vl, v.restrict, v.alert), (3.0, false, false), "{weight}");
            assert_eq!(p.vl(&c, Check::Blatant, 10), 3.0, "{weight}");
        }
        // Infinite weight is ignored rather than spiking VL to MAX_VL.
        let mut p = Player::default();
        let v = p.flag(&c, Check::Blatant, f32::INFINITY, 10);
        assert_eq!((v.vl, v.restrict), (0.0, false));
    }

    #[test]
    fn on_by_default_and_no_auto_kick_or_ban() {
        let c = Config::from_server_toml("[server]\nport = 25565\n").unwrap();
        assert_eq!(c, Config::default());
        for &check in Check::ALL {
            assert!(c.runs(check), "{}", check.name());
            let mode = c.actions(check).mode;
            assert_eq!(
                mode.allows_restrictions(),
                matches!(check, Check::Combat | Check::Ground),
                "{}",
                check.name()
            );
        }
        let off = Config::from_server_toml("[anticheat]\nenabled = false\n").unwrap();
        assert!(Check::ALL.iter().all(|&check| !off.runs(check)));
    }

    #[test]
    fn check_modes_control_logging_alerts_and_restrictions() {
        let mut c = on();
        c.timer.restrict = 1.0;
        c.timer.alert = 1.0;
        c.timer.min_samples = 1;

        for (mode, exp_log, exp_alert, exp_restrict) in [
            (CheckMode::Disabled, false, false, false),
            (CheckMode::LogOnly, true, false, false),
            (CheckMode::AlertOnly, true, true, false),
            (CheckMode::FlagOnly, true, true, false),
            (CheckMode::FlagAndTemporaryRestriction, true, true, true),
        ] {
            c.timer.mode = mode;
            let mut p = Player::default();
            let v = p.flag_at(&c, Check::Timer, 5.0, 1000.0);
            assert_eq!(
                (v.log, v.alert, v.restrict),
                (exp_log, exp_alert, exp_restrict),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn observation_window_prevents_single_outlier_restriction() {
        let mut c = on();
        c.combat.restrict = 2.0;
        c.combat.alert = 2.0;
        c.combat.min_samples = 3;
        let mut p = Player::default();

        // Sample 1: VL >= restrict, but min_samples=3 not yet reached.
        let v1 = p.flag_at(&c, Check::Combat, 5.0, 1000.0);
        assert!(v1.log);
        assert!(!v1.restrict);
        assert!(!v1.alert);

        // Sample 2: still below min_samples.
        let v2 = p.flag_at(&c, Check::Combat, 1.0, 1200.0);
        assert!(!v2.restrict);

        // Sample 3 within 5s window: now triggers restriction & alert.
        let v3 = p.flag_at(&c, Check::Combat, 1.0, 1400.0);
        assert!(v3.restrict);
        assert!(v3.alert);
        assert!(p.is_restricted(&c, Check::Combat, 1500.0));
        // Expires after restrict_duration_ms (1000ms).
        assert!(!p.is_restricted(&c, Check::Combat, 2500.0));
    }

    #[test]
    fn reads_its_section() {
        let text = "[server]\nport = 1\n[anticheat]\nenabled = true\n[anticheat.timer]\nmode = \"flag_only\"\nrestrict = 4.0\ntolerance_ms = 500\n";
        let c = Config::from_server_toml(text).unwrap();
        assert!(c.runs(Check::Timer));
        assert_eq!(c.timer.mode, CheckMode::FlagOnly);
        assert_eq!(c.timer.restrict, 4.0);
        assert_eq!(c.timer.tolerance_ms, 500.0);
        assert_eq!(c.timer.alert, TimerConfig::default().alert);
        let zero = "[anticheat]\n[anticheat.prediction]\ntolerance = 0\n";
        assert!(Config::from_server_toml(zero).is_err());
        let off = "[anticheat]\nenabled = true\n[anticheat.timer]\nenabled = false\n";
        assert!(!Config::from_server_toml(off).unwrap().runs(Check::Timer));
    }

    #[test]
    fn each_checks_table_is_its_own() {
        for &check in Check::ALL {
            let text = format!(
                "[anticheat.{}]\nenabled = false\nrestrict = 7\n",
                check.name()
            );
            let c = Config::from_server_toml(&text).unwrap();
            for &other in Check::ALL {
                let (runs, restrict) = (c.runs(other), c.actions(other).restrict);
                if other == check {
                    assert!(!runs && restrict == 7.0, "{}", check.name());
                } else {
                    let default = Config::default().actions(other).restrict;
                    assert!(
                        runs && restrict == default,
                        "{} off: {}",
                        check.name(),
                        other.name()
                    );
                }
            }
        }
    }

    #[test]
    fn refuses_unknown_keys_and_negative_levels() {
        assert!(Config::from_server_toml("[anticheat]\nenable = true\n").is_err());
        assert!(Config::from_server_toml("[anticheat.timer]\nrestrict = -1\n").is_err());
        assert!(Config::from_server_toml("[anticheat.timer]\nmin_samples = 0\n").is_err());
    }

    #[test]
    fn refuses_an_alert_level_above_4() {
        for bad in [5, 255] {
            let text = format!("[anticheat]\nalert_level = {bad}\n");
            let e = Config::from_server_toml(&text).expect_err(&text);
            assert!(e.starts_with("anticheat: alert_level"), "{bad}: {e}");
        }
        for good in [0, 4] {
            let text = format!("[anticheat]\nalert_level = {good}\n");
            assert_eq!(Config::from_server_toml(&text).unwrap().alert_level, good);
        }
    }

    #[test]
    fn refuses_timer_settings_that_are_not_milliseconds_from_0_up() {
        for bad in [
            "tolerance_ms = -1",
            "tolerance_ms = nan",
            "tolerance_ms = inf",
            "max_lag_ms = -1",
            "max_lag_ms = nan",
        ] {
            let text = format!("[anticheat.timer]\n{bad}\n");
            let e = Config::from_server_toml(&text).expect_err(bad);
            assert!(e.starts_with("anticheat.timer:"), "{bad}: {e}");
        }
        let edge = "[anticheat.timer]\ntolerance_ms = 0\nmax_lag_ms = 0\n";
        assert!(Config::from_server_toml(edge).is_ok());
    }

    #[test]
    fn levels_rise_decay_and_act_in_order() {
        let mut c = on();
        c.timer = TimerConfig {
            mode: CheckMode::FlagAndTemporaryRestriction,
            restrict: 2.0,
            alert: 3.0,
            decay: 1.0,
            min_samples: 1,
            ..TimerConfig::default()
        };
        let mut p = Player::default();
        let v = p.flag(&c, Check::Timer, 1.0, 100);
        assert_eq!((v.restrict, v.alert), (false, false));
        let v = p.flag(&c, Check::Timer, 1.0, 100);
        assert_eq!((v.vl, v.restrict, v.alert), (2.0, true, false));
        let v = p.flag(&c, Check::Timer, 1.0, 100);
        assert!(v.alert && v.restrict);
        // At most one alert a second.
        assert!(!p.flag(&c, Check::Timer, 0.5, 110).alert);
        assert_eq!(p.vl(&c, Check::Timer, 150), 1.0);
        assert_eq!(p.vl(&c, Check::Timer, 10_000), 0.0);
    }

    #[test]
    fn decay_and_alerts_count_seconds_of_the_clock() {
        let mut c = on();
        c.timer = TimerConfig {
            mode: CheckMode::AlertOnly,
            alert: 1.0,
            decay: 1.0,
            min_samples: 1,
            ..TimerConfig::default()
        };
        for tick_ms in [10.0, 100.0] {
            let at = |tick: u32| f64::from(tick) * tick_ms;
            let ticks_a_second = (1000.0 / tick_ms) as u32;
            let mut p = Player::default();
            assert!(p.flag_at(&c, Check::Timer, 3.0, at(1)).alert);
            let half = 1 + ticks_a_second / 2;
            assert_eq!(
                p.vl_at(&c, Check::Timer, at(half)),
                2.5,
                "{tick_ms} ms ticks"
            );
            assert!(!p.flag_at(&c, Check::Timer, 0.5, at(half)).alert);
            assert!(
                p.flag_at(&c, Check::Timer, 0.5, at(1 + ticks_a_second))
                    .alert
            );
            assert_eq!(p.vl_at(&c, Check::Timer, at(1 + 10 * ticks_a_second)), 0.0);
        }
    }

    #[test]
    fn flag_context_formats_structured_fields() {
        let ctx = FlagContext {
            player_id: 0x069a79f4_44e9_4726_a5be_fca90e38aaf5,
            check: Check::Combat,
            timestamp_ms: 12345.0,
            vl: 4.5,
            confidence: 0.85,
            severity: Severity::High,
            ping_ms: 120,
            jitter_ms: 18,
            server_tick_ms: 14.2,
            observed: 2.0,
            expected: 1.0,
            temp_restriction_applied: true,
        };
        let s = ctx.to_string();
        assert!(s.contains("player=069a79f444e94726a5befca90e38aaf5"));
        assert!(s.contains("check=combat"));
        assert!(s.contains("vl=4.5"));
        assert!(s.contains("conf=0.85"));
        assert!(s.contains("sev=high"));
        assert!(s.contains("ping=120ms"));
        assert!(s.contains("jitter=18ms"));
        assert!(s.contains("tick_ms=14.2"));
        assert!(s.contains("restricted=true"));
    }

    #[test]
    fn timer_tolerates_high_jitter_packet_bursts_and_tps_drops() {
        let mut cfg = Config::default();
        cfg.timer.mode = CheckMode::FlagOnly;

        // 1. High ping + jitter (e.g. 250ms RTT, 60ms jitter) with occasional burst of 3 ticks
        let mut b = timer::Balance::default();
        for tick in 0..400u64 {
            b.elapse(50.0, &cfg.timer);
            let jitter = if tick % 7 == 0 { 60.0 } else { 15.0 };
            if tick % 5 == 0 {
                // Packet loss / burst: 0 ticks on tick-1, 2 ticks here
                for _ in 0..2 {
                    assert!(
                        b.tick_end_with_context(20.0, jitter, 50.0, &cfg.timer)
                            .is_none(),
                        "burst under jitter must not false-flag at tick {tick}"
                    );
                }
            } else if tick % 5 != 4 {
                assert!(
                    b.tick_end_with_context(20.0, jitter, 50.0, &cfg.timer)
                        .is_none(),
                    "steady jitter must not false-flag at tick {tick}"
                );
            }
        }

        // 2. Severe TPS drop (5 TPS -> 200ms server ticks) with 4 client ticks per server tick
        let mut b_tps = timer::Balance::default();
        for _ in 0..100 {
            b_tps.elapse(200.0, &cfg.timer);
            for _ in 0..4 {
                assert!(
                    b_tps
                        .tick_end_with_context(20.0, 20.0, 200.0, &cfg.timer)
                        .is_none(),
                    "5 TPS server lag must not false-flag timer"
                );
            }
        }
    }

    #[test]
    fn malformed_timer_and_combat_inputs_never_panic() {
        let cfg = Config::default();
        let mut b = timer::Balance::default();
        for bad_rate in [0.0, -5.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let _ = b.tick_end_with_context(bad_rate, f64::NAN, f64::INFINITY, &cfg.timer);
        }
        let mut p = Player::default();
        let v = p.flag_at(&cfg, Check::Combat, f32::NAN, f64::NAN);
        assert_eq!(v, Verdict::default());
        assert!(!p.is_restricted(&cfg, Check::Combat, f64::NAN));
    }

    #[test]
    fn combat_swing_grace_spares_packet_coalescing_boundary() {
        let mut attacks = combat::Attacks::default();
        // Attack arrives right before ClientTickEnd, swing arrives in the next tick.
        assert_eq!(attacks.attack(10), None);
        assert_eq!(attacks.tick_end_with_grace(1), None);
        attacks.swing();
        assert_eq!(attacks.tick_end_with_grace(1), None);

        // Sustained no-swing still gets caught reliably.
        assert_eq!(attacks.attack(10), None);
        assert_eq!(attacks.tick_end_with_grace(1), None);
        assert_eq!(attacks.attack(10), None);
        assert!(matches!(
            attacks.tick_end_with_grace(1),
            Some(combat::Foul::NoSwing(_))
        ));
    }

    #[test]
    fn disconnect_resets_player_state_and_restriction_expires() {
        let mut cfg = Config::default();
        cfg.combat.restrict = 2.0;
        cfg.combat.min_samples = 1;
        cfg.combat.restrict_duration_ms = 500;
        let mut p = Player::default();
        let v = p.flag_at(&cfg, Check::Combat, 3.0, 1000.0);
        assert!(v.restrict);
        assert!(p.is_restricted(&cfg, Check::Combat, 1200.0));
        assert!(!p.is_restricted(&cfg, Check::Combat, 1500.0));

        // Reconnect creates fresh Player::default() with zero VL / restriction.
        let p2 = Player::default();
        assert_eq!(p2.vl_at(&cfg, Check::Combat, 1200.0), 0.0);
        assert!(!p2.is_restricted(&cfg, Check::Combat, 1200.0));
    }

    #[test]
    fn reach_check_fast_path_and_latency_compensation() {
        let cfg = Config::default();
        // Close hit: fast-path returns None.
        let close = combat::ReachInput {
            attacker_eye: [0.0, 1.62, 0.0],
            target_pos: [1.5, 0.0, 0.0],
            target_half_width: 0.3,
            target_height: 1.8,
            creative: false,
            ping_ms: 50,
        };
        assert_eq!(combat::check_reach(close, &cfg.reach), None);

        // 3.6 blocks at 200ms ping: within 3.0 + 0.35 + 0.50 = 3.85 margin -> clean.
        let laggy_legit = combat::ReachInput {
            attacker_eye: [0.0, 1.62, 0.0],
            target_pos: [4.0, 0.0, 0.0],
            target_half_width: 0.3,
            target_height: 1.8,
            creative: false,
            ping_ms: 200,
        };
        assert_eq!(combat::check_reach(laggy_legit, &cfg.reach), None);

        // 5.2 blocks in survival: clearly exceeds max allowed -> flagged.
        let cheat = combat::ReachInput {
            attacker_eye: [0.0, 1.62, 0.0],
            target_pos: [5.6, 0.0, 0.0],
            target_half_width: 0.3,
            target_height: 1.8,
            creative: false,
            ping_ms: 50,
        };
        let foul = combat::check_reach(cheat, &cfg.reach).expect("reach foul");
        assert!(foul.observed > foul.allowed);

        // Missing/NaN target data is silently skipped.
        let bad = combat::ReachInput {
            target_pos: [f64::NAN, 0.0, 0.0],
            ..cheat
        };
        assert_eq!(combat::check_reach(bad, &cfg.reach), None);
    }

    #[test]
    fn alert_only_vs_flag_only_semantics_and_default_no_auto_kick() {
        assert!(!CheckMode::Disabled.records_case());
        assert!(!CheckMode::LogOnly.records_case());
        assert!(!CheckMode::AlertOnly.records_case());
        assert!(CheckMode::FlagOnly.records_case());
        assert!(CheckMode::FlagAndTemporaryRestriction.records_case());

        let mut cfg = Config::default();
        assert!(!cfg.punishment.allow_auto_kick);
        cfg.combat.min_samples = 1;
        cfg.combat.kick_vl = 1.0;
        cfg.combat.kick_min_confidence = 0.1;
        cfg.combat.kick_min_signals = 1;

        let mut p = Player::default();
        // Default allow_auto_kick = false AND combat.auto_kick = false -> never kicks.
        let v = p.flag_with_signals(&cfg, Check::Combat, 50.0, 1000.0, 3);
        assert!(!v.kick);

        // Even with allow_auto_kick = true, per-check auto_kick = false -> never kicks.
        cfg.punishment.allow_auto_kick = true;
        let v2 = p.flag_with_signals(&cfg, Check::Combat, 50.0, 2000.0, 3);
        assert!(!v2.kick);

        // With both enabled, still requires kick_min_signals and kick_min_confidence.
        cfg.combat.auto_kick = true;
        cfg.combat.kick_min_signals = 2;
        let v3 = p.flag_with_signals(&cfg, Check::Combat, 50.0, 3000.0, 1);
        assert!(!v3.kick);

        let v4 = p.flag_with_signals(&cfg, Check::Combat, 50.0, 4000.0, 2);
        assert!(v4.kick);
    }

    #[test]
    fn refuses_invalid_kick_policy_bounds() {
        assert!(Config::from_server_toml("[anticheat.combat]\nkick_vl = -1\n").is_err());
        assert!(
            Config::from_server_toml("[anticheat.combat]\nkick_min_confidence = 1.5\n").is_err()
        );
        assert!(Config::from_server_toml("[anticheat.combat]\nkick_min_signals = 0\n").is_err());
    }

    #[test]
    fn sliding_window_and_single_signal_cap_work_structurally() {
        let mut cfg = Config::default();
        cfg.reach.mode = CheckMode::FlagOnly;
        cfg.reach.alert = 2.0;
        cfg.reach.min_samples = 2;

        let mut p = Player::default();
        // Single signal within window: confidence capped <= 0.65, severity <= Medium.
        let v1 = p.flag_with_signal(&cfg, Check::Reach, 5.0, 1000.0, SignalKind::ReachDistance);
        let v2 = p.flag_with_signal(&cfg, Check::Reach, 5.0, 2000.0, SignalKind::ReachDistance);
        assert!(!v1.alert);
        assert!(v2.alert);
        assert!(
            v2.confidence <= 0.65,
            "single signal confidence={}",
            v2.confidence
        );
        assert!(
            v2.severity <= Severity::Medium,
            "single signal sev={:?}",
            v2.severity
        );

        // Second independent signal in the same sliding window unlocks High/Critical.
        let v3 = p.flag_with_signal(&cfg, Check::Reach, 5.0, 3000.0, SignalKind::HitboxAngle);
        assert!(v3.confidence > 0.65);
        assert!(v3.severity >= Severity::High);

        // Grace window mutes flagging cleanly without raising VL.
        let vl_before = p.vl_at(&cfg, Check::Reach, 3500.0);
        p.grace.grant(GraceReason::Teleport, 3500.0, &cfg.grace);
        let muted = p.flag_with_signal(&cfg, Check::Reach, 10.0, 4000.0, SignalKind::ReachDistance);
        assert!(!muted.log && !muted.alert && !muted.restrict);
        assert!(p.vl_at(&cfg, Check::Reach, 4000.0) <= vl_before);
    }
}
