//! `[anticheat.recorder]`: the flag-window recorder's settings (docs/anticheat.md). Off by default.

use serde::{Deserialize, Serialize};

/// The flag-window recorder: around each flag (and in a sample of clean play) the seconds of a
/// player's movement the replay took in are written to a file, to play again with later builds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecorderConfig {
    pub enabled: bool,
    /// Only start incident windows on alerts or kicks. Retain the independent baseline sample.
    pub alerts_only: bool,
    /// Where the windows go, relative to the server's folder.
    pub dir: String,
    /// Seconds kept before a flag, and recorded after it; a flag in a window still open makes it
    /// go on, to at most `max_seconds` from its start.
    pub before_seconds: u32,
    pub after_seconds: u32,
    pub max_seconds: u32,
    /// The share of player-minutes of clean play written too, 0 to 1.
    pub sample_rate: f64,
    /// No window is written while the disk has less free, in gigabytes, or once the day's
    /// windows reach `max_mb_per_day` megabytes.
    pub min_free_gb: f64,
    pub max_mb_per_day: f64,
    /// Hard cap across all kept windows in `dir`, in megabytes; oldest windows are evicted first
    /// to stay within this limit.
    pub max_total_mb: f64,
    /// Windows older than this many days are deleted.
    pub retention_days: u32,
    /// Also persist involved participants' windows on PvP deaths (evidence collection only).
    pub record_pvp_deaths: bool,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            alerts_only: false,
            dir: "anticheat-windows".into(),
            before_seconds: 30,
            after_seconds: 10,
            max_seconds: 120,
            sample_rate: 0.01,
            min_free_gb: 5.0,
            max_mb_per_day: 500.0,
            max_total_mb: 2048.0,
            retention_days: 14,
            record_pvp_deaths: true,
        }
    }
}

impl RecorderConfig {
    pub fn check(&self) -> Result<(), String> {
        if !(0.0..=1.0).contains(&self.sample_rate) {
            return Err("anticheat.recorder: sample_rate is a share from 0 to 1".into());
        }
        if [self.min_free_gb, self.max_mb_per_day, self.max_total_mb]
            .iter()
            .any(|v| !v.is_finite() || *v < 0.0)
        {
            return Err(
                "anticheat.recorder: min_free_gb, max_mb_per_day and max_total_mb are numbers from 0 up"
                    .into(),
            );
        }
        if self.max_seconds < self.after_seconds || self.max_seconds == 0 {
            return Err(
                "anticheat.recorder: max_seconds is at least after_seconds, and above 0".into(),
            );
        }
        if self.enabled && self.dir.is_empty() {
            return Err("anticheat.recorder: dir is the folder the windows go to".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// The section docs/anticheat.md shows reads as the defaults: its keys are the settings'.
    #[test]
    fn the_documented_section_reads_as_the_defaults() {
        let docs = include_str!("../../../docs/anticheat.md");
        let section = &docs[docs.find("## Flag windows").expect("the docs' section")..];
        let start = section.find("```toml").unwrap() + "```toml".len();
        let end = start + section[start..].find("```").unwrap();
        let config = crate::Config::from_server_toml(&section[start..end]).unwrap();
        assert_eq!(config.recorder, super::RecorderConfig::default());
    }
}
