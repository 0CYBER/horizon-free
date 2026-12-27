//! Moderator review cases, bounded per-player history windows, check-specific evidence,
//! alert aggregation, and moderator labeling feedback.
use crate::{Check, RuledOutFactors, Severity};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

/// Compact snapshot of one tick of player state, stored in a fixed per-player ring buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HistorySample {
    pub tick: u64,
    pub pos: [f64; 3],
    pub vel: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub dyaw: f32,
    pub dpitch: f32,
    pub on_ground: bool,
}

const HISTORY_RING_CAP: usize = 16;

/// Zero-allocation per-player ring buffer of recent tick samples.
/// Samples are copied into a `Case` only when a flag is recorded.
#[derive(Clone, Debug)]
pub struct HistoryRing {
    buf: [HistorySample; HISTORY_RING_CAP],
    head: usize,
    len: usize,
}

impl Default for HistoryRing {
    fn default() -> Self {
        Self {
            buf: [HistorySample::default(); HISTORY_RING_CAP],
            head: 0,
            len: 0,
        }
    }
}

impl HistoryRing {
    pub fn push(&mut self, sample: HistorySample) {
        if self.len > 0 {
            let newest = (self.head + self.len - 1) % HISTORY_RING_CAP;
            if self.buf[newest].tick == sample.tick {
                self.buf[newest] = sample;
                return;
            }
        }
        if self.len < HISTORY_RING_CAP {
            let tail = (self.head + self.len) % HISTORY_RING_CAP;
            self.buf[tail] = sample;
            self.len += 1;
        } else {
            self.buf[self.head] = sample;
            self.head = (self.head + 1) % HISTORY_RING_CAP;
        }
    }

    pub fn snapshot(&self) -> Vec<HistorySample> {
        let mut out = Vec::with_capacity(self.len);
        for i in 0..self.len {
            out.push(self.buf[(self.head + i) % HISTORY_RING_CAP]);
        }
        out
    }
}

/// Check family used to group related flags of the same player into one case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckFamily {
    Movement,
    Combat,
    World,
    Inventory,
    Timer,
    Packets,
}

impl CheckFamily {
    pub fn of(check: Check) -> Self {
        match check {
            Check::Timer => Self::Timer,
            Check::Ground | Check::Prediction | Check::Blatant => Self::Movement,
            Check::Combat
            | Check::Reach
            | Check::Rotation
            | Check::Autoclicker
            | Check::Criticals => Self::Combat,
            Check::WorldInteraction => Self::World,
            Check::Inventory => Self::Inventory,
            Check::Packets => Self::Packets,
        }
    }
}

/// Recommended triage action for moderators.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecommendedAction {
    Monitor,
    Spectate,
    Investigate,
    HighConfidence,
}

impl RecommendedAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Monitor => "monitor",
            Self::Spectate => "spectate",
            Self::Investigate => "investigate",
            Self::HighConfidence => "high_confidence",
        }
    }
}

/// Check-specific evidence summary attached to a case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckEvidence {
    Reach {
        observed_blocks: f64,
        allowed_blocks: f64,
        eye_height: f32,
        target_half_width: f32,
    },
    Movement {
        observed_offset: f64,
        expected_limit: f64,
        ruled_out: u16,
    },
    Timer {
        ahead_ms: f64,
        tolerance_ms: f64,
    },
    Combat {
        detail_code: u8,
        observed: f64,
        expected: f64,
    },
    Autoclicker {
        clicks_per_second: f64,
        drift_clicks: f64,
    },
    Rotation {
        mean_dyaw: f64,
        max_snap_deg: f64,
        gcd_anomaly: f64,
    },
    WorldInteraction {
        observed_ticks: f64,
        expected_ticks: f64,
        same_tick_actions: u16,
    },
    Inventory {
        clicks_in_window: u16,
        moving_while_open: bool,
    },
    Generic {
        observed: f64,
        expected: f64,
    },
}

/// Moderator decision label for case feedback & FP calibration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelDecision {
    Cheat,
    Legit,
    Unsure,
}

impl LabelDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cheat => "cheat",
            Self::Legit => "legit",
            Self::Unsure => "unsure",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "cheat" => Some(Self::Cheat),
            "legit" => Some(Self::Legit),
            "unsure" => Some(Self::Unsure),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseLabel {
    pub decision: LabelDecision,
    pub moderator: String,
    pub note: String,
    pub at_ms: f64,
}

/// Bounded moderator review case grouping related flags.
///
/// `check` and the fields from `flagged_ms` to `samples` all describe one flag, the strongest
/// (highest severity, then confidence): the one the case is ranked by. Of the latest flag only
/// `last_check` and `last_why` are kept.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Case {
    pub id: u64,
    pub player_id: u128,
    pub player_name: String,
    pub started_ms: f64,
    pub updated_ms: f64,
    pub family: CheckFamily,
    pub check: String,
    pub last_check: String,
    pub last_why: String,
    pub checks_mask: u32,
    pub flag_count: u32,
    pub total_vl: f32,
    pub peak_vl: f32,
    pub flagged_ms: f64,
    pub confidence: f32,
    pub severity: Severity,
    pub recommended_action: RecommendedAction,
    pub why: String,
    pub ruled_out: String,
    pub data_reliability: String,
    pub flag_pos: [f64; 3],
    pub dimension: String,
    pub ping_ms: u16,
    pub jitter_ms: u16,
    pub server_tick_ms: f32,
    pub evidence: CheckEvidence,
    pub samples: Vec<HistorySample>,
    pub label: Option<CaseLabel>,
}

/// Bounded per-player review profile (retained across reconnects; VL is never carried over).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PlayerProfile {
    pub player_id: u128,
    pub player_name: String,
    pub total_flags: u32,
    pub total_cases: u32,
    pub peak_vl_by_check: [f32; crate::CHECKS],
    pub recent_case_ids: VecDeque<u64>,
    pub legit_labels: u32,
    pub cheat_labels: u32,
    /// When the player was last flagged: the store lets the longest quiet profile go first.
    pub last_flag_ms: f64,
}

/// Alert aggregation / dedup state per (player, check).
#[derive(Clone, Copy, Debug, Default)]
struct AlertAgg {
    window_start_ms: f64,
    count: u32,
    peak_vl: f32,
    last_sent_ms: f64,
}

const MAX_CASES: usize = 256;
const MAX_PROFILES: usize = 512;
const DEFAULT_CASE_WINDOW_MS: f64 = 60_000.0;
const ALERT_AGG_WINDOW_MS: f64 = 20_000.0;

/// Input to record a flag into `CaseStore`.
pub struct FlagReport<'a> {
    pub player_id: u128,
    pub player_name: &'a str,
    pub check: Check,
    pub now_ms: f64,
    pub vl: f32,
    pub confidence: f32,
    pub severity: Severity,
    /// Whether this flag may be sent to chat at all: its check reached the alert threshold and
    /// alerts are on. The flag is recorded in its case either way.
    pub alert: bool,
    pub ping_ms: u16,
    pub jitter_ms: u16,
    pub server_tick_ms: f32,
    pub why: &'a str,
    pub ruled_out: RuledOutFactors,
    pub data_reliability: &'a str,
    pub flag_pos: [f64; 3],
    pub dimension: &'a str,
    pub evidence: CheckEvidence,
    pub samples: Vec<HistorySample>,
}

#[cfg(test)]
impl<'a> FlagReport<'a> {
    pub(crate) fn of(ctx: &crate::FlagContext, player_name: &'a str, why: &'a str) -> Self {
        Self {
            player_id: ctx.player_id,
            player_name,
            check: ctx.check,
            now_ms: ctx.timestamp_ms,
            vl: ctx.vl,
            confidence: ctx.confidence,
            severity: ctx.severity,
            alert: true,
            ping_ms: ctx.ping_ms,
            jitter_ms: ctx.jitter_ms,
            server_tick_ms: ctx.server_tick_ms,
            why,
            ruled_out: RuledOutFactors::default(),
            data_reliability: "ok",
            flag_pos: [0.0; 3],
            dimension: "minecraft:overworld",
            evidence: CheckEvidence::Generic {
                observed: ctx.observed,
                expected: ctx.expected,
            },
            samples: Vec::new(),
        }
    }
}

/// Chat alert decision returned by [`CaseStore::record_flag`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlertDecision {
    First,
    Suppressed,
    Summary { count: u32, peak_vl: f32 },
}

/// Bounded store of moderator cases, player review profiles, and alert aggregation state.
#[derive(Debug)]
pub struct CaseStore {
    next_id: u64,
    /// The file that keeps the numbers apart over restarts ([`Self::keep_numbers`]).
    numbers: Option<NumberFile>,
    cases: VecDeque<Case>,
    profiles: HashMap<u128, PlayerProfile>,
    alert_agg: HashMap<(u128, usize), AlertAgg>,
    pub case_window_ms: f64,
    pub alert_min_confidence: f32,
}

impl Default for CaseStore {
    fn default() -> Self {
        Self {
            next_id: 1,
            numbers: None,
            cases: VecDeque::with_capacity(MAX_CASES),
            profiles: HashMap::new(),
            alert_agg: HashMap::new(),
            case_window_ms: DEFAULT_CASE_WINDOW_MS,
            alert_min_confidence: 0.5,
        }
    }
}

/// Every number up to `reserved` may have been given out: the next run starts above it.
#[derive(Debug)]
struct NumberFile {
    path: PathBuf,
    reserved: u64,
    failure: Option<io::Error>,
}

/// How many case numbers one write to the file reserves.
const RESERVED_AT_ONCE: u64 = 1000;

impl NumberFile {
    /// Reserves the numbers from `next` on. The old file stays until the new one is whole.
    fn reserve(&mut self, next: u64) -> io::Result<()> {
        let reserved = next.saturating_add(RESERVED_AT_ONCE - 1);
        let new = self.path.with_extension("tmp");
        std::fs::write(&new, format!("{reserved}\n"))?;
        std::fs::rename(&new, &self.path)?;
        self.reserved = reserved;
        Ok(())
    }
}

/// 2026-01-01T00:00:00Z.
const FIRST_CASE_MS: u64 = 1_767_225_600_000;

impl CaseStore {
    /// A store that starts at the seconds since 2026 at `now_ms` (since 1970; an int until 2094, as
    /// the commands take), or above `last_id`, the last number in the export. Only
    /// [`Self::keep_numbers`] rules out a number of an earlier run.
    pub fn numbered_from(now_ms: u64, last_id: u64) -> Self {
        let seconds = now_ms.saturating_sub(FIRST_CASE_MS) / 1000;
        Self {
            next_id: seconds.max(last_id.saturating_add(1)),
            ..Self::default()
        }
    }

    /// Starts above every number an earlier run gave out, by the file at `path`, and keeps it for
    /// the next run. It is written now and once in [`RESERVED_AT_ONCE`] cases.
    pub fn keep_numbers(&mut self, path: &Path) -> io::Result<()> {
        let kept = match std::fs::read_to_string(path) {
            Ok(text) => (text.trim().parse::<u64>())
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        };
        self.next_id = (self.next_id).max(kept.as_ref().map_or(0, |last| last.saturating_add(1)));
        let mut numbers = NumberFile {
            path: path.to_owned(),
            reserved: 0,
            failure: None,
        };
        let written = numbers.reserve(self.next_id);
        self.numbers = Some(numbers);
        kept.and(written)
    }

    /// Why the file of [`Self::keep_numbers`] could not be written for a case since the last call.
    pub fn take_number_failure(&mut self) -> Option<io::Error> {
        self.numbers.as_mut()?.failure.take()
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        if let Some(numbers) = self.numbers.as_mut().filter(|n| id > n.reserved) {
            numbers.failure = numbers.reserve(id).err();
        }
        id
    }

    pub fn record_flag(&mut self, report: FlagReport<'_>) -> (u64, AlertDecision) {
        let family = CheckFamily::of(report.check);
        let check_bit = 1u32 << (report.check as u32);
        let ruled_out_str = report.ruled_out.summary();
        let recommended = if report.severity == Severity::Critical && report.confidence >= 0.85 {
            RecommendedAction::HighConfidence
        } else if report.severity >= Severity::High {
            RecommendedAction::Investigate
        } else if report.severity == Severity::Medium {
            RecommendedAction::Spectate
        } else {
            RecommendedAction::Monitor
        };

        let existing_idx = self.cases.iter().rposition(|c| {
            c.player_id == report.player_id
                && c.family == family
                && c.label.is_none()
                && report.now_ms - c.updated_ms <= self.case_window_ms
        });

        let mut created_new_case = false;
        let case_id = if let Some(idx) = existing_idx {
            let c = &mut self.cases[idx];
            c.updated_ms = report.now_ms;
            c.last_check = report.check.name().to_owned();
            c.last_why = report.why.to_owned();
            c.checks_mask |= check_bit;
            c.flag_count = c.flag_count.saturating_add(1);
            c.total_vl += report.vl;
            c.peak_vl = c.peak_vl.max(report.vl);
            let stronger = report
                .severity
                .cmp(&c.severity)
                .then_with(|| report.confidence.total_cmp(&c.confidence))
                .is_gt();
            if stronger {
                c.check = report.check.name().to_owned();
                c.flagged_ms = report.now_ms;
                c.confidence = report.confidence;
                c.severity = report.severity;
                c.recommended_action = recommended;
                c.why = report.why.to_owned();
                c.ruled_out = ruled_out_str;
                c.data_reliability = report.data_reliability.to_owned();
                c.flag_pos = report.flag_pos;
                c.dimension = report.dimension.to_owned();
                c.ping_ms = report.ping_ms;
                c.jitter_ms = report.jitter_ms;
                c.server_tick_ms = report.server_tick_ms;
                c.evidence = report.evidence;
                c.samples = report.samples;
            }
            c.id
        } else {
            created_new_case = true;
            if self.cases.len() >= MAX_CASES
                && let Some(evicted) = self.evict_case()
                && let Some(owner) = self.profiles.get_mut(&evicted.player_id)
            {
                // The history lists only cases that can still be opened; its totals stay.
                owner.recent_case_ids.retain(|id| *id != evicted.id);
            }
            let id = self.new_id();
            self.cases.push_back(Case {
                id,
                player_id: report.player_id,
                player_name: report.player_name.to_owned(),
                started_ms: report.now_ms,
                updated_ms: report.now_ms,
                family,
                check: report.check.name().to_owned(),
                last_check: report.check.name().to_owned(),
                last_why: report.why.to_owned(),
                checks_mask: check_bit,
                flag_count: 1,
                total_vl: report.vl,
                peak_vl: report.vl,
                flagged_ms: report.now_ms,
                confidence: report.confidence,
                severity: report.severity,
                recommended_action: recommended,
                why: report.why.to_owned(),
                ruled_out: ruled_out_str,
                data_reliability: report.data_reliability.to_owned(),
                flag_pos: report.flag_pos,
                dimension: report.dimension.to_owned(),
                ping_ms: report.ping_ms,
                jitter_ms: report.jitter_ms,
                server_tick_ms: report.server_tick_ms,
                evidence: report.evidence,
                samples: report.samples,
                label: None,
            });
            id
        };

        if self.profiles.len() >= MAX_PROFILES
            && !self.profiles.contains_key(&report.player_id)
            && let Some(evict) = self.longest_quiet_profile()
        {
            self.profiles.remove(&evict);
            self.alert_agg.retain(|&(pid, _), _| pid != evict);
        }
        if self.alert_agg.len() > MAX_PROFILES * 4 {
            self.alert_agg
                .retain(|_, a| report.now_ms - a.window_start_ms <= ALERT_AGG_WINDOW_MS);
        }
        let prof = self
            .profiles
            .entry(report.player_id)
            .or_insert_with(|| PlayerProfile {
                player_id: report.player_id,
                player_name: report.player_name.to_owned(),
                ..PlayerProfile::default()
            });
        prof.player_name = report.player_name.to_owned();
        prof.total_flags = prof.total_flags.saturating_add(1);
        prof.last_flag_ms = report.now_ms;
        let ci = report.check as usize;
        prof.peak_vl_by_check[ci] = prof.peak_vl_by_check[ci].max(report.vl);
        if created_new_case {
            prof.total_cases = prof.total_cases.saturating_add(1);
            if prof.recent_case_ids.len() >= 16 {
                prof.recent_case_ids.pop_front();
            }
            prof.recent_case_ids.push_back(case_id);
        }

        // Alert aggregation: suppress low-confidence chat noise; batch repeated alerts over 20s.
        // A flag that sends nothing leaves the window and its cooldown alone, or it would hide
        // the first alert behind it.
        let decision = if !report.alert || report.confidence < self.alert_min_confidence {
            AlertDecision::Suppressed
        } else {
            let agg = self.alert_agg.entry((report.player_id, ci)).or_default();
            if report.now_ms - agg.window_start_ms > ALERT_AGG_WINDOW_MS || agg.count == 0 {
                agg.window_start_ms = report.now_ms;
                agg.count = 1;
                agg.peak_vl = report.vl;
                agg.last_sent_ms = report.now_ms;
                AlertDecision::First
            } else {
                agg.count = agg.count.saturating_add(1);
                agg.peak_vl = agg.peak_vl.max(report.vl);
                if report.now_ms - agg.last_sent_ms >= 5000.0 {
                    agg.last_sent_ms = report.now_ms;
                    AlertDecision::Summary {
                        count: agg.count,
                        peak_vl: agg.peak_vl,
                    }
                } else {
                    AlertDecision::Suppressed
                }
            }
        };

        (case_id, decision)
    }

    /// Removes the case that matters least: one a moderator has labelled, else the least severe,
    /// and of those the one without a flag for longest.
    fn evict_case(&mut self) -> Option<Case> {
        let rank = |c: &Case| (c.label.is_none(), c.severity);
        let least = (0..self.cases.len()).min_by(|&a, &b| {
            let (a, b) = (&self.cases[a], &self.cases[b]);
            (rank(a).cmp(&rank(b))).then_with(|| a.updated_ms.total_cmp(&b.updated_ms))
        })?;
        self.cases.remove(least)
    }

    fn longest_quiet_profile(&self) -> Option<u128> {
        (self.profiles.iter())
            .min_by(|a, b| a.1.last_flag_ms.total_cmp(&b.1.last_flag_ms))
            .map(|(id, _)| *id)
    }

    pub fn get_case(&self, id: u64) -> Option<&Case> {
        self.cases.iter().find(|c| c.id == id)
    }

    /// Priority-sorted cases (highest severity, then that flag's confidence, then recency).
    pub fn list_cases(&self, check_filter: Option<&str>, limit: usize) -> Vec<&Case> {
        let filter_bit = check_filter
            .and_then(|f| Check::from_name(&f.to_ascii_lowercase()))
            .map(|c| 1u32 << (c as u32));
        let mut items: Vec<&Case> = self
            .cases
            .iter()
            .filter(|c| match (check_filter, filter_bit) {
                (None, _) => true,
                (Some(_), Some(bit)) => c.checks_mask & bit != 0,
                (Some(f), None) => c.last_check.eq_ignore_ascii_case(f),
            })
            .collect();
        items.sort_by(|a, b| {
            b.severity
                .cmp(&a.severity)
                .then_with(|| b.confidence.total_cmp(&a.confidence))
                .then_with(|| b.updated_ms.total_cmp(&a.updated_ms))
        });
        items.truncate(limit);
        items
    }

    pub fn top_players(&self, limit: usize) -> Vec<&PlayerProfile> {
        let mut list: Vec<&PlayerProfile> = self.profiles.values().collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.total_flags));
        list.truncate(limit);
        list
    }

    pub fn profile_by_name(&self, name: &str) -> Option<&PlayerProfile> {
        self.profiles
            .values()
            .find(|p| p.player_name.eq_ignore_ascii_case(name))
    }

    pub fn label_case(
        &mut self,
        id: u64,
        decision: LabelDecision,
        moderator: &str,
        note: &str,
        now_ms: f64,
    ) -> Option<&Case> {
        let idx = self.cases.iter().position(|c| c.id == id)?;
        let player_id = self.cases[idx].player_id;
        let prev_decision = self.cases[idx].label.as_ref().map(|l| l.decision);
        self.cases[idx].label = Some(CaseLabel {
            decision,
            moderator: moderator.to_owned(),
            note: note.to_owned(),
            at_ms: now_ms,
        });
        if let Some(prof) = self.profiles.get_mut(&player_id)
            && prev_decision != Some(decision)
        {
            match prev_decision {
                Some(LabelDecision::Cheat) => {
                    prof.cheat_labels = prof.cheat_labels.saturating_sub(1);
                }
                Some(LabelDecision::Legit) => {
                    prof.legit_labels = prof.legit_labels.saturating_sub(1);
                }
                _ => {}
            }
            match decision {
                LabelDecision::Cheat => prof.cheat_labels = prof.cheat_labels.saturating_add(1),
                LabelDecision::Legit => prof.legit_labels = prof.legit_labels.saturating_add(1),
                LabelDecision::Unsure => {}
            }
        }
        Some(&self.cases[idx])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No export, and each run starts with the clock behind the numbers of the one before.
    #[test]
    fn a_restart_after_a_burst_reuses_no_number_without_an_export() {
        let dir = std::env::temp_dir().join(format!("horizon-ac-cases-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("last-case");
        let _ = std::fs::remove_file(&file);
        let burst = RESERVED_AT_ONCE * 2 + 20;
        let mut used = std::collections::HashSet::new();
        for (now_s, cases) in [(100, burst), (105, 20), (0, 1), (110, 20)] {
            let mut store = CaseStore::numbered_from(FIRST_CASE_MS + now_s * 1000, 0);
            store.keep_numbers(&file).unwrap();
            for _ in 0..cases {
                let id = store.new_id();
                assert!(used.insert(id), "{id} at {now_s} s names two cases");
            }
            assert!(store.take_number_failure().is_none());
        }
        // A file that can't be read is told, and written anew.
        std::fs::write(&file, "?").unwrap();
        let mut store = CaseStore::numbered_from(FIRST_CASE_MS, 0);
        assert!(store.keep_numbers(&file).is_err());
        assert!(store.keep_numbers(&file).is_ok());
        // One that can't be written is told for the case that needed it.
        std::fs::remove_dir_all(&dir).unwrap();
        for _ in 0..RESERVED_AT_ONCE {
            store.new_id();
        }
        assert!(store.take_number_failure().is_none());
        store.new_id();
        assert!(store.take_number_failure().is_some());
    }

    #[test]
    fn groups_related_flags_and_supports_moderator_labeling() {
        let mut store = CaseStore::default();
        let mut ring = HistoryRing::default();
        ring.push(HistorySample {
            tick: 100,
            pos: [1.0, 64.0, 2.0],
            on_ground: true,
            ..HistorySample::default()
        });

        let (id1, _) = store.record_flag(FlagReport {
            player_id: 42,
            player_name: "Steve",
            check: Check::Reach,
            now_ms: 10_000.0,
            vl: 3.0,
            confidence: 0.65,
            severity: Severity::Medium,
            alert: true,
            ping_ms: 40,
            jitter_ms: 5,
            server_tick_ms: 10.0,
            why: "attacked at 4.1b",
            ruled_out: RuledOutFactors(RuledOutFactors::NO_KNOCKBACK | RuledOutFactors::TPS_NORMAL),
            data_reliability: "ok",
            flag_pos: [1.0, 64.0, 2.0],
            dimension: "minecraft:overworld",
            evidence: CheckEvidence::Reach {
                observed_blocks: 4.1,
                allowed_blocks: 3.5,
                eye_height: 1.62,
                target_half_width: 0.3,
            },
            samples: ring.snapshot(),
        });

        let (id2, _) = store.record_flag(FlagReport {
            player_id: 42,
            player_name: "Steve",
            check: Check::Combat,
            now_ms: 15_000.0,
            vl: 5.0,
            confidence: 0.90,
            severity: Severity::High,
            alert: true,
            ping_ms: 40,
            jitter_ms: 5,
            server_tick_ms: 10.0,
            why: "no swing",
            ruled_out: RuledOutFactors(RuledOutFactors::TPS_NORMAL),
            data_reliability: "ok",
            flag_pos: [1.0, 64.0, 2.0],
            dimension: "minecraft:overworld",
            evidence: CheckEvidence::Combat {
                detail_code: 1,
                observed: 1.0,
                expected: 0.0,
            },
            samples: ring.snapshot(),
        });

        assert_eq!(id1, id2);
        let c = store.get_case(id1).unwrap();
        assert_eq!(c.flag_count, 2);
        assert_eq!(c.samples.len(), 1);
        assert_eq!(c.severity, Severity::High);

        let labeled = store
            .label_case(id1, LabelDecision::Legit, "ModAlex", "lag spike", 16_000.0)
            .unwrap();
        assert_eq!(
            labeled.label.as_ref().unwrap().decision,
            LabelDecision::Legit
        );
        assert_eq!(store.profile_by_name("Steve").unwrap().legit_labels, 1);
    }

    #[test]
    fn a_flag_below_the_alert_threshold_does_not_start_the_chat_cooldown() {
        let mut store = CaseStore::default();
        let mut flag = |now_ms: f64, vl: f32, alert: bool| {
            store.record_flag(FlagReport {
                player_id: 42,
                player_name: "Steve",
                check: Check::Combat,
                now_ms,
                vl,
                confidence: 0.65,
                severity: Severity::Medium,
                alert,
                ping_ms: 40,
                jitter_ms: 5,
                server_tick_ms: 10.0,
                why: "no swing",
                ruled_out: RuledOutFactors::default(),
                data_reliability: "ok",
                flag_pos: [1.0, 64.0, 2.0],
                dimension: "minecraft:overworld",
                evidence: CheckEvidence::Generic {
                    observed: 1.0,
                    expected: 0.0,
                },
                samples: Vec::new(),
            })
        };
        let (case, below) = flag(10_000.0, 1.0, false);
        assert_eq!(below, AlertDecision::Suppressed);
        // A second later the burst crosses the threshold, then ends.
        assert_eq!(flag(11_000.0, 3.0, true), (case, AlertDecision::First));
        // The cooldown runs from the alert that was sent.
        assert_eq!(flag(12_000.0, 3.5, true).1, AlertDecision::Suppressed);
        assert_eq!(flag(15_500.0, 1.0, false).1, AlertDecision::Suppressed);
        assert_eq!(
            flag(16_000.0, 4.0, true).1,
            AlertDecision::Summary {
                count: 3,
                peak_vl: 4.0
            }
        );
        assert_eq!(store.get_case(case).unwrap().flag_count, 5);
    }

    /// One combat flag of player `P<player_id>`.
    fn combat_flag(store: &mut CaseStore, player_id: u128, now_ms: f64, severity: Severity) -> u64 {
        store
            .record_flag(FlagReport {
                player_id,
                player_name: &format!("P{player_id}"),
                check: Check::Combat,
                now_ms,
                vl: 3.0,
                confidence: 0.9,
                severity,
                alert: true,
                ping_ms: 40,
                jitter_ms: 5,
                server_tick_ms: 10.0,
                why: "no swing",
                ruled_out: RuledOutFactors::default(),
                data_reliability: "ok",
                flag_pos: [0.0; 3],
                dimension: "minecraft:overworld",
                evidence: CheckEvidence::Generic {
                    observed: 1.0,
                    expected: 0.0,
                },
                samples: Vec::new(),
            })
            .0
    }

    #[test]
    fn an_evicted_case_leaves_its_players_history() {
        let mut store = CaseStore::default();
        // Two cases of the first player, a case window apart, then others until one is evicted.
        let later = 2.0 * DEFAULT_CASE_WINDOW_MS;
        let evicted = combat_flag(&mut store, 0, 0.0, Severity::Medium);
        let kept = combat_flag(&mut store, 0, later, Severity::Medium);
        for player in 1..MAX_CASES as u128 {
            combat_flag(&mut store, player, later, Severity::Medium);
        }
        assert!(store.get_case(evicted).is_none() && store.get_case(kept).is_some());
        let first = store.profile_by_name("P0").unwrap();
        assert_eq!(first.recent_case_ids, [kept]);
        assert_eq!((first.total_cases, first.total_flags), (2, 2));
    }

    /// The case opened first stays while it is the worst one; a labelled one goes before any other.
    #[test]
    fn a_full_store_lets_the_least_important_case_go() {
        let mut store = CaseStore::default();
        let worst = combat_flag(&mut store, 0, 0.0, Severity::Critical);
        let ids: Vec<u64> = (1..MAX_CASES as u128)
            .map(|p| combat_flag(&mut store, p, p as f64, Severity::Medium))
            .collect();
        // The oldest medium case gets another flag: the one after it is quiet for longer.
        combat_flag(&mut store, 1, 5_000.0, Severity::Medium);
        combat_flag(&mut store, 1_000, 6_000.0, Severity::Low);
        assert!(store.get_case(worst).is_some() && store.get_case(ids[0]).is_some());
        assert!(store.get_case(ids[1]).is_none());
        store.label_case(worst, LabelDecision::Cheat, "Mod", "", 6_500.0);
        combat_flag(&mut store, 1_001, 7_000.0, Severity::Medium);
        assert!(store.get_case(worst).is_none());
    }

    #[test]
    fn a_full_store_lets_the_longest_quiet_profile_go() {
        let mut store = CaseStore::default();
        for player in 0..MAX_PROFILES as u128 {
            combat_flag(&mut store, player, player as f64, Severity::Medium);
        }
        // The first player is flagged again, so the second has been quiet for longest.
        combat_flag(&mut store, 0, 1_000.0, Severity::Medium);
        combat_flag(&mut store, 9_999, 1_001.0, Severity::Medium);
        assert!(store.profile_by_name("P0").is_some());
        assert!(store.profile_by_name("P1").is_none());
        assert_eq!(store.profiles.len(), MAX_PROFILES);
    }

    #[test]
    fn a_later_weaker_flag_does_not_replace_the_strongest_flags_evidence() {
        let mut store = CaseStore::default();
        let flag = |store: &mut CaseStore,
                    now_ms: f64,
                    check: Check,
                    severity,
                    confidence,
                    why: &str,
                    x: f64| {
            store
                .record_flag(FlagReport {
                    player_id: 42,
                    player_name: "Steve",
                    check,
                    now_ms,
                    vl: 3.0,
                    confidence,
                    severity,
                    alert: true,
                    ping_ms: 40,
                    jitter_ms: 5,
                    server_tick_ms: 10.0,
                    why,
                    ruled_out: RuledOutFactors::default(),
                    data_reliability: "ok",
                    flag_pos: [x, 64.0, 0.0],
                    dimension: "minecraft:overworld",
                    evidence: CheckEvidence::Generic {
                        observed: x,
                        expected: 0.0,
                    },
                    samples: vec![HistorySample {
                        pos: [x, 64.0, 0.0],
                        ..HistorySample::default()
                    }],
                })
                .0
        };
        let id = flag(
            &mut store,
            1_000.0,
            Check::Reach,
            Severity::High,
            0.9,
            "strong",
            1.0,
        );
        flag(
            &mut store,
            2_000.0,
            Check::Combat,
            Severity::Medium,
            0.95,
            "weak",
            2.0,
        );
        flag(
            &mut store,
            3_000.0,
            Check::Combat,
            Severity::High,
            0.6,
            "unsure",
            3.0,
        );
        let c = store.get_case(id).unwrap();
        assert_eq!((c.flag_count, c.severity), (3, Severity::High));
        assert_eq!(c.why, "strong");
        assert_eq!(c.flag_pos[0], 1.0);
        assert_eq!(c.samples[0].pos[0], 1.0);
        assert_eq!(
            c.evidence,
            CheckEvidence::Generic {
                observed: 1.0,
                expected: 0.0
            }
        );
        // The confidence that ranks the case is that flag's too, not a weaker flag's.
        assert_eq!((c.check.as_str(), c.confidence), ("reach", 0.9));
        assert_eq!(
            (c.last_check.as_str(), c.last_why.as_str()),
            ("combat", "unsure")
        );

        // A stronger one takes its place.
        flag(
            &mut store,
            4_000.0,
            Check::Combat,
            Severity::Critical,
            0.9,
            "stronger",
            4.0,
        );
        let c = store.get_case(id).unwrap();
        assert_eq!((c.why.as_str(), c.flag_pos[0]), ("stronger", 4.0));
        assert_eq!(c.recommended_action, RecommendedAction::HighConfidence);
    }
}
