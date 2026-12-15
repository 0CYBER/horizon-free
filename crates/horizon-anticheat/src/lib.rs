//! The dedicated server's anticheat (docs/anticheat.md), without the game: the `[anticheat]` section of
//! `server.toml`, each player's violation levels, and the rules of the checks. The server's hub
//! (`horizon_client::lan`) feeds it what players send and carries out what it decides.
//!
//! It is on by default, and so is every check, but only the checks that have shown no false positive
//! act on their own: `combat`, which a vanilla client can't trip, and `ground`, which players who
//! weren't cheating never took near its thresholds on the official server; the others log only until
//! they have (their `setback`, `alert` and `kick` are 0). `enabled = false` turns the anticheat, or one
//! check, off. A check that fails *flags* the player: its violation level (VL) rises by the flag's
//! weight and falls back by `decay` a second. From `setback` on, the move or action is cancelled (the
//! player is sent back where the server last had them); from `alert` on, online operators and the
//! console are told; from `kick` on, the player is disconnected. A check's kicks are counted per player
//! across sessions ([`Strikes`]), and the kick that reaches its `ban_after` bans the player instead
//! (`banned-players.json`, reason "Horizon anticheat: <check>"). Any threshold at 0 turns that action
//! off.
//!
//! The checks are written from vanilla 26.3's own rules and from what cheats are publicly described to
//! do, never from another anticheat's code.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod combat;
pub mod recorder;
pub mod shadow;
pub mod timer;

pub use recorder::RecorderConfig;

#[cfg(test)]
mod fuzz_tests;

/// What one check's violation level leads to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Actions {
    pub setback: f32,
    pub alert: f32,
    pub kick: f32,
    /// Violation level lost each second.
    pub decay: f32,
    /// The kick, counting this check's earlier ones for the player, that bans instead; 0: never.
    pub ban_after: u32,
}

macro_rules! checks {
    ($(
        $(#[$doc:meta])*
        $field:ident: $Check:ident => $Config:ident [$setback:expr, $alert:expr, $kick:expr, $decay:expr, $ban_after:expr] {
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
                pub setback: f32,
                pub alert: f32,
                pub kick: f32,
                pub decay: f32,
                pub ban_after: u32,
                $( $(#[$xdoc])* pub $extra: $ty, )*
            }

            impl Default for $Config {
                fn default() -> Self {
                    Self {
                        enabled: true,
                        setback: $setback,
                        alert: $alert,
                        kick: $kick,
                        decay: $decay,
                        ban_after: $ban_after,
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
            /// Tell online operators of an alert in their chat (the console and the log always are).
            pub alerts: bool,
            /// The permission level a player needs to see alerts, 0 to 4 (an operator's level is at
            /// most 4).
            pub alert_level: u8,
            /// Every flag, one line each, relative to the server's folder; empty: no file.
            pub log: String,
            /// The players' kicks by check ([`Strikes`]), relative to the server's folder; empty: kept
            /// only while the server runs.
            pub strikes: String,
            /// Spare more players than vanilla's floating kick, as the Season 3 server did: one standing
            /// within wider reach of a happy ghast, a shulker, a boat or a raft, one riding a flying or
            /// levitating mount, and one whose vehicle rests on a happy ghast or a shulker. Standing
            /// exactly on a vanilla-collidable entity is vanilla's own support and is always spared;
            /// the wider reach allowed here is off by default.
            pub lenient_floating: bool,
            $(pub $field: $Config,)*
            /// `[anticheat.recorder]`: windows of play around each flag, written to files.
            pub recorder: RecorderConfig,
        }

        impl Default for Config {
            fn default() -> Self {
                Self {
                    enabled: true,
                    alerts: true,
                    alert_level: 2,
                    log: "logs/anticheat.log".into(),
                    strikes: "anticheat-strikes.json".into(),
                    lenient_floating: false,
                    $($field: $Config::default(),)*
                    recorder: RecorderConfig::default(),
                }
            }
        }

        impl Config {
            /// Whether `check` runs: the anticheat and the check both on.
            pub fn runs(&self, check: Check) -> bool {
                self.enabled && match check { $(Check::$Check => self.$field.enabled,)* }
            }

            pub fn actions(&self, check: Check) -> Actions {
                match check {
                    $(Check::$Check => {
                        let c = &self.$field;
                        Actions {
                            setback: c.setback,
                            alert: c.alert,
                            kick: c.kick,
                            decay: c.decay,
                            ban_after: c.ban_after,
                        }
                    })*
                }
            }
        }
    };
}

checks! {
    /// Timer: more client ticks than the server's clock allows (a sped-up game). Vanilla's client ends
    /// every tick with ServerboundClientTickEndPacket, at the server's tick rate; each one spends a tick's
    /// time from a balance that wall-clock time fills, capped so a pause can't be saved up for a burst.
    /// It logs only by default; once trusted: `setback = 2`, `alert = 5`, `kick = 20`.
    timer: Timer => TimerConfig [0.0, 0.0, 0.0, 0.1, 0] {
        /// How far ahead of the clock, in milliseconds, a client may get before it is flagged.
        tolerance_ms: f64 = 300.0,
        /// The most time, in milliseconds, a quiet connection banks for the ticks that follow (a lag
        /// spike's backlog arrives at once).
        max_lag_ms: f64 = 1000.0,
    }

    /// Ground: a move that says it ends on the ground with nothing there to stand on: no-fall (claiming
    /// the ground to skip fall damage) and walking on water. The claim is dropped, so vanilla's
    /// fall damage follows (the player is never sent back: `setback = 0` makes the check log only), and
    /// a player that keeps claiming is kicked; it bans only with a `ban_after` set (0, never, by default). A claim standing still isn't
    /// judged while the server has the player at rest (no fall to skip). On the official server's first two hours (67 players), every player who
    /// wasn't flying or walking on water peaked at level 7 (4 claims standing still in one second); the
    /// ones who were, at 113 to 3749.
    ground: Ground => GroundConfig [10.0, 15.0, 30.0, 2.0, 0] {}

    /// Prediction: each move played again from the client's own inputs with vanilla's movement code,
    /// and compared (speed, step, fly, jesus...). Each player's client ticks are recorded
    /// (horizon-client's `lan::prediction::record`), with a ping a tick to place what the server changes,
    /// and played again (`lan::prediction`). A move that lands farther than `tolerance` from the
    /// replay flags, by how far it lands (one `tolerance` off weighs 1, at most 5 a tick), and the
    /// setback puts the player back where its moves last agreed. A tick near what the replay can't
    /// play yet (another entity, a block change or abilities the client hadn't seen, a moving piston,
    /// a chunk the client doesn't have, a riptide launch) is excused, and so are the ticks after it
    /// until the moves agree again. It logs only by default; once trusted: `setback = 5`, `alert = 15`,
    /// `kick = 60`.
    prediction: Prediction => PredictionConfig [0.0, 0.0, 0.0, 2.0, 0] {
        /// How far, in blocks, a move may land from where the replay puts it.
        tolerance: f64 = 0.03,
    }

    /// Blatant: ground-speed movement far above what the replay allows (not in
    /// water/gliding/flying/riding; with no direction key told, once it is more than a slide),
    /// or flight far faster across or up than it. Logs only by default; tuned for setback/kick via
    /// `server.toml` (`setback = 20`, `alert = 20`, `kick = 60`, `ban_after = 3`).
    blatant: Blatant => BlatantConfig [0.0, 0.0, 0.0, 1.0, 0] {
        /// Horizontal blocks/tick above the replay that count as a gross speed tick.
        speed: f64 = 0.25,
        /// The shadow score ([`shadow`]): it logs only, a "would kick" line. Each gross tick weighs
        /// how many times its limit it went over by, 1 to 5, against `shadow_kick` with
        /// `shadow_decay` a second; and `shadow_ticks` gross ticks within `shadow_window_s`
        /// seconds would kick too. `shadow_kick = 0` or `shadow_ticks = 0` turns that part off.
        shadow_kick: f32 = 28.0,
        shadow_decay: f32 = 0.3,
        shadow_ticks: u32 = 40,
        shadow_window_s: u32 = 600,
    }

    /// Combat: attacks vanilla's client can't send (`combat`): one with no swing after it (a kill aura
    /// that hides its swing), or a second entity attacked in the same client tick (vanilla attacks the
    /// one entity under the crosshair, picked once a tick). Each flags once; from `setback` on the
    /// player's attacks are dropped. A vanilla client never trips it, so it kicks by default; it bans
    /// only with a `ban_after` set (0, never, by default).
    combat: Combat => CombatConfig [2.0, 5.0, 20.0, 0.5, 0] {}
}

/// How many checks there are.
pub const CHECKS: usize = Check::ALL.len();

impl Check {
    /// Short, plain-English reason and hint shown on an anticheat kick screen, without exposing
    /// internal violation levels or thresholds.
    pub fn kick_hint(self) -> &'static str {
        match self {
            Check::Combat => "invalid combat actions (disable combat or auto-attack mods)",
            Check::Timer => "client tick speed mismatch (disable timer/speed mods)",
            Check::Ground | Check::Prediction | Check::Blatant => {
                "invalid movement (disable movement or flight mods)"
            }
        }
    }
}

impl Config {
    /// The `[anticheat]` section of a whole `server.toml`; the default (on) when it has none.
    pub fn from_server_toml(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct File {
            #[serde(default)]
            anticheat: Config,
        }
        // Other sections are the supervisor's to check: only this one is read here.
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

    /// Thresholds can't be negative, and neither can the timer's milliseconds. `alert_level` is a
    /// permission level, 0 to 4.
    pub fn check(&self) -> Result<(), String> {
        // No player's level is above 4 (`ops.json` and `op-permission-level` are read as 0 to 4),
        // so a higher one would tell no operator, without a word.
        if self.alert_level > 4 {
            return Err("anticheat: alert_level is a permission level from 0 to 4".into());
        }
        for &c in Check::ALL {
            let a = self.actions(c);
            if [a.setback, a.alert, a.kick, a.decay]
                .iter()
                .any(|v| !v.is_finite() || *v < 0.0)
            {
                return Err(format!(
                    "anticheat.{}: setback, alert, kick and decay are numbers from 0 up",
                    c.name()
                ));
            }
        }
        // A negative tolerance flags a client on time every tick, and so does a cap below minus the
        // tolerance (the balance rests at the cap); NaN never flags, or never caps the balance. No
        // negative number of milliseconds means anything, so all are refused.
        if [self.timer.tolerance_ms, self.timer.max_lag_ms]
            .iter()
            .any(|v| !v.is_finite() || *v < 0.0)
        {
            return Err(
                "anticheat.timer: tolerance_ms and max_lag_ms are numbers of milliseconds from 0 up"
                    .into(),
            );
        }
        let tolerance = self.prediction.tolerance;
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err("anticheat.prediction: tolerance is a number of blocks above 0".into());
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
        self.recorder.check()
    }
}

/// How many times each check kicked each player, kept across sessions (`strikes`, a JSON object of
/// players' UUIDs to check names to counts): the kick that reaches a check's `ban_after` is a ban.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Strikes(pub BTreeMap<String, BTreeMap<String, u32>>);

impl Strikes {
    /// Player `uuid` was kicked by `check`: its kicks by it so far, this one included, and whether this
    /// one bans. A ban starts the count again, so a player an operator pardons is kicked before the
    /// next ban.
    pub fn kick(&mut self, uuid: &str, check: Check, ban_after: u32) -> (u32, bool) {
        let count = self
            .0
            .entry(uuid.to_owned())
            .or_default()
            .entry(check.name().to_owned())
            .or_default();
        *count = count.saturating_add(1);
        let kicks = *count;
        let ban = ban_after > 0 && kicks >= ban_after;
        if ban {
            *count = 0;
        }
        (kicks, ban)
    }
}

/// What a flag leads to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Verdict {
    /// The check's violation level after the flag.
    pub vl: f32,
    /// Cancel the move or action.
    pub setback: bool,
    /// Tell operators and the console (at most once a second per check).
    pub alert: bool,
    pub kick: bool,
}

/// One player's anticheat state. Clean players cost nothing: levels only change when a check flags.
#[derive(Clone, Debug, Default)]
pub struct Player {
    vl: [f32; CHECKS],
    /// When each check last flagged, in milliseconds of the server's clock (its decay runs from
    /// there).
    flagged: [f64; CHECKS],
    /// When each check last alerted, in the same milliseconds.
    alerted: [Option<f64>; CHECKS],
    pub timer: timer::Balance,
    /// When `timer` was last given the time that passed: the player's own clock, not its hub's, as a
    /// player of a resident region is ticked by the region's hub and, when the region lands, by the
    /// server's.
    pub timer_at: Option<std::time::Instant>,
    /// The server tick and height where the ground last held the player.
    pub ground: Option<(u64, f64)>,
    /// Where `ground` last dropped a claim of the ground.
    pub ground_refused: Option<[f64; 3]>,
    /// The attacks of the client tick being heard.
    pub attacks: combat::Attacks,
    /// Blatant's shadow score.
    pub shadow: shadow::Shadow,
}

/// What [`Player::vl`] and [`Player::flag`] count a server tick as, in milliseconds: a tick at
/// vanilla's default rate of 20 a second.
const TICK_MS: f64 = 50.0;

/// A second, in milliseconds: what `decay` and the pace of alerts are counted in.
const SECOND_MS: f64 = 1000.0;

/// Upper bound on any check's violation level so log-only drift cannot grow unbounded.
const MAX_VL: f32 = 200.0;

impl Player {
    /// The check's violation level at server tick `tick`, each tick counted as a twentieth of a
    /// second ([`Player::vl_at`]).
    pub fn vl(&self, config: &Config, check: Check, tick: u64) -> f32 {
        self.vl_at(config, check, tick as f64 * TICK_MS)
    }

    /// The check's violation level at `now`, in milliseconds of the server's clock, with its decay
    /// since the last flag: `decay` for each second of that clock, whatever the tick rate (`/tick
    /// rate` or `/tick sprint` change how many ticks a second takes, not the second).
    pub fn vl_at(&self, config: &Config, check: Check, now: f64) -> f32 {
        let i = check as usize;
        let seconds = ((now - self.flagged[i]) / SECOND_MS).max(0.0) as f32;
        (self.vl[i] - config.actions(check).decay * seconds).max(0.0)
    }

    /// `check` failed with this weight at server tick `tick`, each tick counted as a twentieth of a
    /// second ([`Player::flag_at`]).
    pub fn flag(&mut self, config: &Config, check: Check, weight: f32, tick: u64) -> Verdict {
        self.flag_at(config, check, weight, tick as f64 * TICK_MS)
    }

    /// `check` failed with this weight at `now`, in milliseconds of the server's clock: the level
    /// decays by `decay` a second of it, and alerts come at most once a second of it.
    pub fn flag_at(&mut self, config: &Config, check: Check, weight: f32, now: f64) -> Verdict {
        let i = check as usize;
        let a = config.actions(check);
        let cap = MAX_VL.max(a.setback).max(a.alert).max(a.kick);
        // A weight that measures nothing (NaN, below 0) raises nothing: `min` took a NaN level to
        // the cap, which kicks, and a negative one left the level below 0.
        let weight = if weight > 0.0 { weight } else { 0.0 };
        let vl = (self.vl_at(config, check, now) + weight).min(cap);
        self.vl[i] = vl;
        self.flagged[i] = now;
        let reached = |threshold: f32| threshold > 0.0 && vl >= threshold;
        let alert = reached(a.alert) && self.alerted[i].is_none_or(|t| now >= t + SECOND_MS);
        if alert {
            self.alerted[i] = Some(now);
        }
        Verdict {
            vl,
            setback: reached(a.setback),
            alert,
            kick: reached(a.kick),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Config {
        Config {
            enabled: true,
            ..Config::default()
        }
    }

    /// A weight that measures nothing (not a number, below 0) raises no level: a NaN one took the
    /// level straight to its cap, which kicks, and a negative infinity left it below 0 for good.
    #[test]
    fn a_weight_that_is_not_a_number_from_0_up_flags_nothing() {
        let mut c = Config::default();
        c.blatant.setback = 12.0;
        c.blatant.alert = 12.0;
        c.blatant.kick = 35.0;
        for weight in [f32::NAN, f32::NEG_INFINITY, -1.0, -0.0] {
            let mut p = Player::default();
            assert_eq!(p.flag(&c, Check::Blatant, 3.0, 10).vl, 3.0);
            let v = p.flag(&c, Check::Blatant, weight, 10);
            assert_eq!(
                (v.vl, v.setback, v.alert, v.kick),
                (3.0, false, false, false),
                "{weight}"
            );
            assert_eq!(p.vl(&c, Check::Blatant, 10), 3.0, "{weight}");
        }
        // An infinite one is as heavy as a weight gets: the cap.
        let v = Player::default().flag(&c, Check::Blatant, f32::INFINITY, 10);
        assert_eq!((v.vl, v.kick), (MAX_VL, true));
    }

    #[test]
    fn on_by_default_but_only_combat_and_ground_act() {
        let c = Config::from_server_toml("[server]\nport = 25565\n").unwrap();
        assert_eq!(c, Config::default());
        for &check in Check::ALL {
            assert!(c.runs(check), "{}", check.name());
            let a = c.actions(check);
            let acts = [a.setback, a.alert, a.kick] != [0.0; 3];
            assert_eq!(
                acts,
                matches!(check, Check::Combat | Check::Ground),
                "{}",
                check.name()
            );
        }
        let off = Config::from_server_toml("[anticheat]\nenabled = false\n").unwrap();
        assert!(Check::ALL.iter().all(|&check| !off.runs(check)));
    }

    #[test]
    fn reads_its_section() {
        let text = "[server]\nport = 1\n[anticheat]\nenabled = true\n[anticheat.timer]\nkick = 0\ntolerance_ms = 500\n";
        let c = Config::from_server_toml(text).unwrap();
        assert!(c.runs(Check::Timer));
        assert_eq!(c.timer.kick, 0.0);
        assert_eq!(c.timer.tolerance_ms, 500.0);
        assert_eq!(c.timer.alert, TimerConfig::default().alert);
        let zero = "[anticheat]\n[anticheat.prediction]\ntolerance = 0\n";
        assert!(Config::from_server_toml(zero).is_err());
        let off = "[anticheat]\nenabled = true\n[anticheat.timer]\nenabled = false\n";
        assert!(!Config::from_server_toml(off).unwrap().runs(Check::Timer));
    }

    /// Each check's own table, found by the check's name, turns that check off and sets its
    /// thresholds, and leaves every other check as it was.
    #[test]
    fn each_checks_table_is_its_own() {
        for &check in Check::ALL {
            let text = format!("[anticheat.{}]\nenabled = false\nkick = 7\n", check.name());
            let c = Config::from_server_toml(&text).unwrap();
            for &other in Check::ALL {
                let (runs, kick) = (c.runs(other), c.actions(other).kick);
                if other == check {
                    assert!(!runs && kick == 7.0, "{}", check.name());
                } else {
                    let default = Config::default().actions(other).kick;
                    assert!(
                        runs && kick == default,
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
        assert!(Config::from_server_toml("[anticheat.timer]\nkick = -1\n").is_err());
    }

    /// `alert_level` 5 or more would tell no operator: a player's permission level is at most 4.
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

    /// A negative `tolerance_ms` flags a client on time every tick, and so does a `max_lag_ms` below
    /// `-tolerance_ms` (the balance rests at the cap); a NaN turns the check (or its cap) off without a
    /// word. Every negative or non-finite value is refused, as a negative threshold is.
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
            setback: 2.0,
            alert: 3.0,
            kick: 5.0,
            decay: 1.0,
            ..TimerConfig::default()
        };
        let mut p = Player::default();
        let v = p.flag(&c, Check::Timer, 1.0, 100);
        assert_eq!((v.setback, v.alert, v.kick), (false, false, false));
        let v = p.flag(&c, Check::Timer, 1.0, 100);
        assert_eq!((v.vl, v.setback, v.alert), (2.0, true, false));
        let v = p.flag(&c, Check::Timer, 1.0, 100);
        assert!(v.alert && !v.kick);
        // At most one alert a second.
        assert!(!p.flag(&c, Check::Timer, 0.5, 110).alert);
        // 3 at tick 110 (half a level gone, half added); two seconds later two more are gone.
        assert_eq!(p.vl(&c, Check::Timer, 150), 1.0);
        assert_eq!(p.vl(&c, Check::Timer, 10_000), 0.0);
        let v = p.flag(&c, Check::Timer, 5.0, 10_000);
        assert!(v.kick && v.alert);
    }

    /// `decay` and the pace of alerts count seconds of the server's clock: at 100 ticks a second
    /// (`/tick rate 100`) 100 ticks are a second, not five, and at 10 ticks a second 10 are.
    #[test]
    fn decay_and_alerts_count_seconds_of_the_clock() {
        let mut c = on();
        c.timer = TimerConfig {
            alert: 1.0,
            decay: 1.0,
            ..TimerConfig::default()
        };
        for tick_ms in [10.0, 100.0] {
            let at = |tick: u32| f64::from(tick) * tick_ms;
            let ticks_a_second = (1000.0 / tick_ms) as u32;
            let mut p = Player::default();
            assert!(p.flag_at(&c, Check::Timer, 3.0, at(1)).alert);
            // Half a second later: half a level gone, and no second alert yet.
            let half = 1 + ticks_a_second / 2;
            assert_eq!(
                p.vl_at(&c, Check::Timer, at(half)),
                2.5,
                "{tick_ms} ms ticks"
            );
            assert!(!p.flag_at(&c, Check::Timer, 0.5, at(half)).alert);
            // A second after the first alert, the next one comes.
            assert!(
                p.flag_at(&c, Check::Timer, 0.5, at(1 + ticks_a_second))
                    .alert
            );
            assert_eq!(p.vl_at(&c, Check::Timer, at(1 + 10 * ticks_a_second)), 0.0);
        }
        // Server ticks given as ticks are twentieths of a second, as before.
        let mut p = Player::default();
        p.flag(&c, Check::Timer, 3.0, 20);
        assert_eq!(
            p.vl(&c, Check::Timer, 30),
            p.vl_at(&c, Check::Timer, 1500.0)
        );
        assert_eq!(p.vl(&c, Check::Timer, 30), 2.5);
    }

    #[test]
    fn the_kick_that_reaches_ban_after_bans() {
        // No check bans by default (`ban_after = 0`): a ban is the operator's choice.
        let c = Config::default();
        for &check in Check::ALL {
            assert_eq!(c.actions(check).ban_after, 0, "{}", check.name());
        }
        let mut s = Strikes::default();
        assert_eq!(s.kick("a", Check::Combat, 2), (1, false));
        // Another player, another check: their own counts.
        assert_eq!(s.kick("b", Check::Combat, 2), (1, false));
        assert_eq!(s.kick("a", Check::Timer, 2), (1, false));
        assert_eq!(s.kick("a", Check::Combat, 2), (2, true));
        // Pardoned, the player is kicked once more before the next ban.
        assert_eq!(s.kick("a", Check::Combat, 2), (1, false));
        // 0 never bans; 1 bans at the first kick.
        assert_eq!(s.kick("c", Check::Timer, 0), (1, false));
        assert_eq!(s.kick("c", Check::Timer, 0), (2, false));
        assert_eq!(s.kick("d", Check::Ground, 1), (1, true));
    }

    /// The counts are kept across restarts while `server.toml` may change: a player already past a
    /// `ban_after` that was lowered, or set on a check that never banned, is banned at its next kick.
    #[test]
    fn a_player_past_a_lowered_ban_after_is_banned_at_the_next_kick() {
        let mut s = Strikes::default();
        assert_eq!(s.kick("a", Check::Combat, 3), (1, false));
        assert_eq!(s.kick("a", Check::Combat, 3), (2, false));
        // `ban_after = 3` lowered to 1.
        assert_eq!(s.kick("a", Check::Combat, 1), (3, true));
        for _ in 0..4 {
            s.kick("b", Check::Timer, 0);
        }
        // `timer` given `ban_after = 2` after four kicks that never banned.
        assert_eq!(s.kick("b", Check::Timer, 2), (5, true));
        assert_eq!(s.kick("b", Check::Timer, 2), (1, false));
    }

    #[test]
    fn zero_turns_an_action_off() {
        let mut c = on();
        c.timer.kick = 0.0;
        let mut p = Player::default();
        assert!(!p.flag(&c, Check::Timer, 1000.0, 1).kick);
    }

    /// Every check's `setback`, `alert`, `kick` and `decay` must be a number from 0 up: a negative,
    /// NaN or infinite one is refused with an error naming the check, as the section's other
    /// mistakes are; 0 is allowed (the action off, or no decay).
    #[test]
    fn every_checks_thresholds_and_decay_are_numbers_from_0_up() {
        for &check in Check::ALL {
            for key in ["setback", "alert", "kick", "decay"] {
                for bad in ["-1", "nan", "inf"] {
                    let text = format!("[anticheat.{}]\n{key} = {bad}\n", check.name());
                    let e = Config::from_server_toml(&text).expect_err(&text);
                    assert!(
                        e.starts_with(&format!("anticheat.{}:", check.name())),
                        "{text}: {e}"
                    );
                }
                let zero = format!("[anticheat.{}]\n{key} = 0\n", check.name());
                assert!(Config::from_server_toml(&zero).is_ok(), "{zero}");
            }
        }
    }

    #[test]
    fn blatant_config_validates_speed_and_defaults_log_only() {
        let c = Config::default();
        assert_eq!(c.blatant.speed, 0.25);
        assert_eq!(c.blatant.decay, 1.0);
        assert_eq!(c.blatant.setback, 0.0);
        assert!(Config::from_server_toml("[anticheat.blatant]\nspeed = 0\n").is_err());
        let tuned = Config::from_server_toml(
            "[anticheat.blatant]\nsetback = 20\nalert = 20\nkick = 60\nban_after = 3\nspeed = 0.3\n",
        )
        .unwrap();
        assert_eq!(tuned.blatant.setback, 20.0);
        assert_eq!(tuned.blatant.kick, 60.0);
        assert_eq!(tuned.blatant.ban_after, 3);
        assert_eq!(tuned.blatant.speed, 0.3);
    }

    #[test]
    fn violation_level_is_capped_at_max_vl() {
        let c = on();
        let mut p = Player::default();
        for t in 0..100u64 {
            p.flag(&c, Check::Prediction, 5.0, t);
        }
        assert!(p.vl(&c, Check::Prediction, 100) <= MAX_VL);
        assert_eq!(p.flag(&c, Check::Prediction, 50.0, 100).vl, MAX_VL);
    }

    #[test]
    fn check_kick_hints_and_names_cover_every_check() {
        for &check in Check::ALL {
            assert_eq!(Check::from_name(check.name()), Some(check));
            assert!(!check.kick_hint().is_empty(), "{}", check.name());
        }
        assert_eq!(Check::from_name("unknown"), None);
        assert_eq!(
            Check::Combat.kick_hint(),
            "invalid combat actions (disable combat or auto-attack mods)"
        );
        assert_eq!(
            Check::Timer.kick_hint(),
            "client tick speed mismatch (disable timer/speed mods)"
        );
        for movement in [Check::Ground, Check::Prediction, Check::Blatant] {
            assert_eq!(
                movement.kick_hint(),
                "invalid movement (disable movement or flight mods)"
            );
        }
    }
}
