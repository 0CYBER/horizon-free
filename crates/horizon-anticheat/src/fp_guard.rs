//! Structural false-positive protection layer (`[anticheat.grace]`, `[anticheat.jitter]`,
//! `[anticheat.circuit_breaker]`): grace/mute windows, ruled-out factor tracking,
//! independent-signal confidence capping, dynamic jitter handling, skip metrics, and an
//! automatic per-check FP circuit breaker.
use crate::{CHECKS, Check, CheckMode, Severity};
use serde::{Deserialize, Serialize};

/// Legitimate transition or server condition that temporarily mutes relevant checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum GraceReason {
    Join = 0,
    Respawn = 1,
    Teleport = 2,
    DimensionChange = 3,
    GameModeChange = 4,
    ChunkLoad = 5,
    ServerLag = 6,
    Knockback = 7,
    VehicleTransition = 8,
}

pub const GRACE_REASONS: usize = 9;

impl GraceReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Join => "join",
            Self::Respawn => "respawn",
            Self::Teleport => "teleport",
            Self::DimensionChange => "dimension_change",
            Self::GameModeChange => "gamemode_change",
            Self::ChunkLoad => "chunk_load",
            Self::ServerLag => "server_lag",
            Self::Knockback => "knockback",
            Self::VehicleTransition => "vehicle_transition",
        }
    }

    fn applies_to(self, check: Check) -> bool {
        match self {
            Self::Respawn | Self::DimensionChange | Self::ServerLag => true,
            Self::Join => matches!(
                check,
                Check::Timer | Check::Ground | Check::Prediction | Check::Blatant
            ),
            Self::Teleport | Self::GameModeChange => !matches!(check, Check::Timer),
            Self::ChunkLoad => {
                matches!(check, Check::Ground | Check::Prediction | Check::Blatant)
            }
            Self::Knockback | Self::VehicleTransition => matches!(
                check,
                Check::Ground
                    | Check::Prediction
                    | Check::Blatant
                    | Check::Reach
                    | Check::Criticals
            ),
        }
    }
}

/// Configurable grace durations in milliseconds (`[anticheat.grace]`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GraceConfig {
    pub join_ms: f64,
    pub respawn_ms: f64,
    pub teleport_ms: f64,
    pub dimension_change_ms: f64,
    pub gamemode_change_ms: f64,
    pub chunk_load_ms: f64,
    pub server_lag_ms: f64,
    pub knockback_ms: f64,
    pub vehicle_transition_ms: f64,
}

impl Default for GraceConfig {
    fn default() -> Self {
        Self {
            join_ms: 4000.0,
            respawn_ms: 3000.0,
            teleport_ms: 2000.0,
            dimension_change_ms: 4000.0,
            gamemode_change_ms: 2000.0,
            chunk_load_ms: 2000.0,
            server_lag_ms: 2000.0,
            knockback_ms: 1500.0,
            vehicle_transition_ms: 1500.0,
        }
    }
}

impl GraceConfig {
    pub fn duration_ms(&self, reason: GraceReason) -> f64 {
        match reason {
            GraceReason::Join => self.join_ms,
            GraceReason::Respawn => self.respawn_ms,
            GraceReason::Teleport => self.teleport_ms,
            GraceReason::DimensionChange => self.dimension_change_ms,
            GraceReason::GameModeChange => self.gamemode_change_ms,
            GraceReason::ChunkLoad => self.chunk_load_ms,
            GraceReason::ServerLag => self.server_lag_ms,
            GraceReason::Knockback => self.knockback_ms,
            GraceReason::VehicleTransition => self.vehicle_transition_ms,
        }
    }

    pub fn check(&self) -> Result<(), String> {
        for (name, v) in [
            ("join_ms", self.join_ms),
            ("respawn_ms", self.respawn_ms),
            ("teleport_ms", self.teleport_ms),
            ("dimension_change_ms", self.dimension_change_ms),
            ("gamemode_change_ms", self.gamemode_change_ms),
            ("chunk_load_ms", self.chunk_load_ms),
            ("server_lag_ms", self.server_lag_ms),
            ("knockback_ms", self.knockback_ms),
            ("vehicle_transition_ms", self.vehicle_transition_ms),
        ] {
            if !v.is_finite() || v < 0.0 {
                return Err(format!("anticheat.grace: {name} must be >= 0"));
            }
        }
        Ok(())
    }
}

/// Fixed-size per-player grace expiration timestamps (wall-clock ms).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GraceState {
    until_ms: [f64; GRACE_REASONS],
}

impl GraceState {
    pub fn grant(&mut self, reason: GraceReason, now_ms: f64, cfg: &GraceConfig) {
        if !now_ms.is_finite() {
            return;
        }
        let dur = cfg.duration_ms(reason);
        if dur.is_finite() && dur > 0.0 {
            let idx = reason as usize;
            self.until_ms[idx] = self.until_ms[idx].max(now_ms + dur);
        }
    }

    pub fn active_for(&self, check: Check, now_ms: f64) -> Option<GraceReason> {
        if !now_ms.is_finite() {
            return None;
        }
        const ALL: [GraceReason; GRACE_REASONS] = [
            GraceReason::Join,
            GraceReason::Respawn,
            GraceReason::Teleport,
            GraceReason::DimensionChange,
            GraceReason::GameModeChange,
            GraceReason::ChunkLoad,
            GraceReason::ServerLag,
            GraceReason::Knockback,
            GraceReason::VehicleTransition,
        ];
        ALL.into_iter()
            .find(|&reason| reason.applies_to(check) && now_ms < self.until_ms[reason as usize])
    }
}

/// Dynamic jitter tolerance & unstable-connection skip settings (`[anticheat.jitter]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JitterConfig {
    /// Jitter (ms) above which checks begin relaxing tolerances.
    pub unstable_jitter_ms: u16,
    /// Jitter (ms) above which jitter-sensitive checks skip flagging to avoid FPs.
    pub skip_jitter_ms: u16,
}

impl Default for JitterConfig {
    fn default() -> Self {
        Self {
            unstable_jitter_ms: 80,
            skip_jitter_ms: 150,
        }
    }
}

impl JitterConfig {
    pub fn check(&self) -> Result<(), String> {
        if self.skip_jitter_ms > 0 && self.skip_jitter_ms < self.unstable_jitter_ms {
            return Err("anticheat.jitter: skip_jitter_ms must be >= unstable_jitter_ms".into());
        }
        Ok(())
    }

    /// Returns a tolerance multiplier >= 1.0 when jitter exceeds `unstable_jitter_ms`.
    pub fn tolerance_scale(&self, jitter_ms: u16) -> f64 {
        if jitter_ms <= self.unstable_jitter_ms || self.unstable_jitter_ms == 0 {
            1.0
        } else {
            1.0 + f64::from(jitter_ms - self.unstable_jitter_ms) / 100.0
        }
    }

    pub fn should_skip(&self, jitter_ms: u16) -> bool {
        self.skip_jitter_ms > 0 && jitter_ms >= self.skip_jitter_ms
    }
}

/// Bitmask of legitimate explanatory factors explicitly ruled out in the slow-path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuledOutFactors(pub u16);

impl RuledOutFactors {
    pub const NO_KNOCKBACK: u16 = 1 << 0;
    pub const NO_EFFECTS: u16 = 1 << 1;
    pub const NO_SPECIAL_SURFACE: u16 = 1 << 2;
    pub const NO_VEHICLE: u16 = 1 << 3;
    pub const NO_TELEPORT: u16 = 1 << 4;
    pub const NO_PISTON: u16 = 1 << 5;
    pub const CHUNKS_LOADED: u16 = 1 << 6;
    pub const PING_WITHIN_TOL: u16 = 1 << 7;
    pub const TPS_NORMAL: u16 = 1 << 8;
    pub const NO_GAMEMODE_CHANGE: u16 = 1 << 9;

    pub fn with(mut self, bit: u16) -> Self {
        self.0 |= bit;
        self
    }

    pub fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }

    pub fn summary(self) -> String {
        let mut parts = Vec::new();
        for (bit, label) in [
            (Self::NO_KNOCKBACK, "no knockback"),
            (Self::NO_EFFECTS, "no movement effects"),
            (Self::NO_SPECIAL_SURFACE, "normal surface"),
            (Self::NO_VEHICLE, "not in vehicle"),
            (Self::NO_TELEPORT, "no recent teleport"),
            (Self::NO_PISTON, "no moving piston"),
            (Self::CHUNKS_LOADED, "chunks loaded"),
            (Self::PING_WITHIN_TOL, "ping within tolerance"),
            (Self::TPS_NORMAL, "TPS normal"),
            (Self::NO_GAMEMODE_CHANGE, "no gamemode change"),
        ] {
            if self.has(bit) {
                parts.push(label);
            }
        }
        if parts.is_empty() {
            "none verified".into()
        } else {
            parts.join(", ")
        }
    }
}

/// Independent detection signal categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum SignalKind {
    TimerPace = 1 << 0,
    GroundSupport = 1 << 1,
    MovementReplay = 1 << 2,
    BlatantSpeed = 1 << 3,
    NoSwing = 1 << 4,
    MultiTarget = 1 << 5,
    ReachDistance = 1 << 6,
    HitboxAngle = 1 << 7,
    RotationPattern = 1 << 8,
    ClickCadence = 1 << 9,
    FakeCritical = 1 << 10,
    WorldBreak = 1 << 11,
    WorldPlace = 1 << 12,
    InventoryAction = 1 << 13,
}

/// Applies the independent-signal rule: a single isolated signal is capped at 0.65 confidence
/// and `Severity::Medium`. High/Critical requires multiple independent signals corroborating.
pub fn cap_by_signals(
    confidence: f32,
    severity: Severity,
    independent_signals: u8,
) -> (f32, Severity) {
    if independent_signals <= 1 {
        (
            confidence.min(0.65),
            if severity > Severity::Medium {
                Severity::Medium
            } else {
                severity
            },
        )
    } else {
        (confidence, severity)
    }
}

/// Automatic FP circuit breaker settings (`[anticheat.circuit_breaker]`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CircuitBreakerConfig {
    pub enabled: bool,
    pub window_ms: f64,
    /// This many players flagged by one check within the window trip it.
    pub max_distinct_players: u8,
    /// So do this many flags, from three players or more: each player counts for at most a third of them.
    pub max_flags_in_window: u16,
    pub cooldown_ms: f64,
    pub downgrade_to: CheckMode,
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            window_ms: 30_000.0,
            max_distinct_players: 5,
            max_flags_in_window: 30,
            cooldown_ms: 300_000.0,
            downgrade_to: CheckMode::LogOnly,
        }
    }
}

impl CircuitBreakerConfig {
    pub fn check(&self) -> Result<(), String> {
        if !self.window_ms.is_finite() || self.window_ms <= 0.0 {
            return Err("anticheat.circuit_breaker: window_ms must be > 0".into());
        }
        if !self.cooldown_ms.is_finite() || self.cooldown_ms < 0.0 {
            return Err("anticheat.circuit_breaker: cooldown_ms must be >= 0".into());
        }
        if self.max_distinct_players == 0
            || usize::from(self.max_distinct_players) > BREAKER_RING_CAP
            || self.max_flags_in_window == 0
            || usize::from(self.max_flags_in_window) > BREAKER_RING_CAP
        {
            return Err(format!(
                "anticheat.circuit_breaker: max_distinct_players and max_flags_in_window must be between 1 and {BREAKER_RING_CAP}"
            ));
        }
        if self.downgrade_to == CheckMode::FlagAndTemporaryRestriction {
            return Err(
                "anticheat.circuit_breaker: downgrade_to cannot be flag_and_temporary_restriction"
                    .into(),
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BreakerSample {
    ts_ms: f64,
    player_id: u128,
}

const BREAKER_RING_CAP: usize = 64;

/// Fewest players whose flags together can reach `max_flags_in_window`: a check that flags only one or two
/// players a lot has found cheaters, not failed.
const BREAKER_MIN_PLAYERS: u8 = 3;

fn mode_rank(mode: CheckMode) -> u8 {
    match mode {
        CheckMode::Disabled => 0,
        CheckMode::LogOnly => 1,
        CheckMode::AlertOnly => 2,
        CheckMode::FlagOnly => 3,
        CheckMode::FlagAndTemporaryRestriction => 4,
    }
}

/// Event emitted when the FP circuit breaker automatically downgrades a check.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BreakerTrip {
    pub check: Check,
    pub distinct_players: u8,
    pub total_flags: u16,
    pub cooldown_ms: f64,
    pub downgraded_to: CheckMode,
}

/// Zero-allocation per-check FP circuit breaker.
#[derive(Clone, Debug)]
pub struct CircuitBreaker {
    ring: [[BreakerSample; BREAKER_RING_CAP]; CHECKS],
    tripped_until: [f64; CHECKS],
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self {
            ring: [[BreakerSample::default(); BREAKER_RING_CAP]; CHECKS],
            tripped_until: [0.0; CHECKS],
        }
    }
}

impl CircuitBreaker {
    pub fn is_tripped(&self, check: Check, now_ms: f64) -> bool {
        now_ms.is_finite() && now_ms < self.tripped_until[check as usize]
    }

    pub fn effective_mode(
        &self,
        check: Check,
        configured: CheckMode,
        cfg: &CircuitBreakerConfig,
        now_ms: f64,
    ) -> CheckMode {
        if cfg.enabled && self.is_tripped(check, now_ms) && configured.is_enabled() {
            if mode_rank(cfg.downgrade_to) < mode_rank(configured) {
                cfg.downgrade_to
            } else {
                configured
            }
        } else {
            configured
        }
    }

    pub fn record_flag(
        &mut self,
        check: Check,
        player_id: u128,
        now_ms: f64,
        cfg: &CircuitBreakerConfig,
    ) -> Option<BreakerTrip> {
        if !cfg.enabled || !now_ms.is_finite() {
            return None;
        }
        let i = check as usize;
        if now_ms < self.tripped_until[i] {
            return None;
        }
        // A player at their share of the flags replaces their own oldest sample, so nobody can fill the ring
        // alone or push the other players' samples out of it.
        let share = usize::from(
            cfg.max_flags_in_window
                .div_ceil(u16::from(BREAKER_MIN_PLAYERS)),
        );
        let ring = &mut self.ring[i];
        let in_window = |s: &BreakerSample| s.ts_ms > 0.0 && now_ms - s.ts_ms <= cfg.window_ms;
        let at_share = ring
            .iter()
            .filter(|s| in_window(s) && s.player_id == player_id)
            .count()
            >= share;
        if let Some(oldest) = ring
            .iter_mut()
            .filter(|s| !at_share || (in_window(s) && s.player_id == player_id))
            .min_by(|a, b| a.ts_ms.total_cmp(&b.ts_ms))
        {
            *oldest = BreakerSample {
                ts_ms: now_ms,
                player_id,
            };
        }

        let mut total: u16 = 0;
        let mut distinct = [0u128; BREAKER_RING_CAP];
        let mut distinct_len: usize = 0;
        for sample in &self.ring[i] {
            if in_window(sample) {
                total = total.saturating_add(1);
                if !distinct[..distinct_len].contains(&sample.player_id) {
                    distinct[distinct_len] = sample.player_id;
                    distinct_len += 1;
                }
            }
        }
        let distinct_u8 = distinct_len.min(usize::from(u8::MAX)) as u8;
        if distinct_u8 >= cfg.max_distinct_players
            || (distinct_u8 >= BREAKER_MIN_PLAYERS && total >= cfg.max_flags_in_window)
        {
            self.tripped_until[i] = now_ms + cfg.cooldown_ms;
            self.ring[i] = [BreakerSample::default(); BREAKER_RING_CAP];
            return Some(BreakerTrip {
                check,
                distinct_players: distinct_u8,
                total_flags: total,
                cooldown_ms: cfg.cooldown_ms,
                downgraded_to: cfg.downgrade_to,
            });
        }
        None
    }
}

/// Counts how often checks were skipped due to missing/stale data, grace windows, jitter, or budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkipMetrics {
    pub missing_data: u64,
    pub stale_data: u64,
    pub grace_muted: u64,
    pub unstable_jitter: u64,
    pub budget_exceeded: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grace_windows_mute_only_relevant_checks_until_expiry() {
        let cfg = GraceConfig::default();
        let mut grace = GraceState::default();
        grace.grant(GraceReason::Knockback, 1000.0, &cfg);
        assert_eq!(
            grace.active_for(Check::Prediction, 1500.0),
            Some(GraceReason::Knockback)
        );
        assert_eq!(grace.active_for(Check::Timer, 1500.0), None);
        assert_eq!(grace.active_for(Check::Prediction, 3000.0), None);
    }

    #[test]
    fn single_signal_cap_limits_confidence_and_severity() {
        let (conf1, sev1) = cap_by_signals(0.95, Severity::Critical, 1);
        assert_eq!(conf1, 0.65);
        assert_eq!(sev1, Severity::Medium);

        let (conf2, sev2) = cap_by_signals(0.95, Severity::Critical, 2);
        assert_eq!(conf2, 0.95);
        assert_eq!(sev2, Severity::Critical);
    }

    #[test]
    fn circuit_breaker_trips_across_distinct_players_and_recovers() {
        let cfg = CircuitBreakerConfig::default();
        let mut cb = CircuitBreaker::default();
        let mut tripped = None;
        for id in 1..=5u128 {
            tripped = cb.record_flag(Check::Prediction, id, 10_000.0 + id as f64 * 100.0, &cfg);
        }
        let trip = tripped.expect("5 distinct players should trip breaker");
        assert_eq!(trip.check, Check::Prediction);
        assert_eq!(trip.distinct_players, 5);
        assert_eq!(
            cb.effective_mode(
                Check::Prediction,
                CheckMode::FlagAndTemporaryRestriction,
                &cfg,
                20_000.0
            ),
            CheckMode::LogOnly
        );
        // After cooldown_ms (300_000 ms), returns to configured mode.
        assert_eq!(
            cb.effective_mode(
                Check::Prediction,
                CheckMode::FlagAndTemporaryRestriction,
                &cfg,
                320_000.0
            ),
            CheckMode::FlagAndTemporaryRestriction
        );
    }

    #[test]
    fn one_flooding_player_never_trips_the_breaker_or_hides_a_storm() {
        let cfg = CircuitBreakerConfig::default();
        let mut cb = CircuitBreaker::default();
        let configured = CheckMode::FlagAndTemporaryRestriction;
        // Ten flags a second for a minute, with an accomplice's and one other player's now and then.
        let mut now = 10_000.0;
        for n in 0..600u32 {
            now += 100.0;
            assert_eq!(cb.record_flag(Check::Combat, 1, now, &cfg), None, "{n}");
            if n % 2 == 0 {
                assert_eq!(cb.record_flag(Check::Combat, 2, now, &cfg), None, "{n}");
            }
            if n % 100 == 0 {
                assert_eq!(cb.record_flag(Check::Combat, 3, now, &cfg), None, "{n}");
            }
            assert_eq!(
                cb.effective_mode(Check::Combat, configured, &cfg, now),
                configured
            );
        }
        // Two more players flagged while the flood goes on: five in the window, a storm.
        assert_eq!(cb.record_flag(Check::Combat, 4, now + 1.0, &cfg), None);
        for n in 0..100 {
            let now = now + 2.0 + f64::from(n);
            assert_eq!(cb.record_flag(Check::Combat, 1, now, &cfg), None, "{n}");
        }
        let trip = cb
            .record_flag(Check::Combat, 5, now + 200.0, &cfg)
            .expect("five players flagged");
        assert_eq!(trip.distinct_players, 5);
    }

    #[test]
    fn many_flags_shared_by_three_players_trip_the_breaker() {
        let cfg = CircuitBreakerConfig::default();
        let mut cb = CircuitBreaker::default();
        let mut trip = None;
        for n in 0..30u32 {
            assert_eq!(trip, None, "{n}");
            let player = u128::from(n % 3) + 1;
            trip = cb.record_flag(Check::Ground, player, 10_000.0 + f64::from(n), &cfg);
        }
        let trip = trip.expect("30 flags, ten from each of three players");
        assert_eq!((trip.distinct_players, trip.total_flags), (3, 30));
    }
}
