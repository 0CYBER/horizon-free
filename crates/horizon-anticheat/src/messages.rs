//! Separated moderator-facing message catalog (`MessageKey` + `MessageCatalog`).
//!
//! Detection and case-tracking code emits structured `MessageKey` payloads; `EnglishCatalog`
//! renders them for the log, the console, in-game alerts and their hover details, so wording or
//! language can be swapped without touching detection logic.
use crate::{Check, CheckMode, Severity};

/// Structured, locale-independent moderator message keys.
#[derive(Clone, Debug)]
pub enum MessageKey<'a> {
    AlertShort {
        player: &'a str,
        check: Check,
        vl: f32,
        outcome: &'a str,
    },
    AlertHover {
        player: &'a str,
        check: Check,
        vl: f32,
        severity: Severity,
        confidence: f32,
        ping_ms: u16,
        jitter_ms: u16,
        server_tick_ms: f32,
        why: &'a str,
        ruled_out: &'a str,
        reliability: &'a str,
        outcome: &'a str,
    },
    AlertAggregated {
        player: &'a str,
        check: Check,
        count: u32,
        window_s: u32,
        peak_vl: f32,
    },
    CircuitBreakerTripped {
        check: Check,
        downgraded_to: CheckMode,
        cooldown_s: u64,
        distinct_players: u8,
        total_flags: u16,
    },
    KickReason {
        reason: &'a str,
    },
}

/// Renders structured `MessageKey` values into human-readable strings.
pub trait MessageCatalog: Send + Sync {
    fn render(&self, key: &MessageKey<'_>) -> String;
}

/// Default English moderator catalog.
#[derive(Clone, Copy, Debug, Default)]
pub struct EnglishCatalog;

impl MessageCatalog for EnglishCatalog {
    fn render(&self, key: &MessageKey<'_>) -> String {
        match key {
            MessageKey::AlertShort {
                player,
                check,
                vl,
                outcome,
            } => {
                if outcome.is_empty() {
                    format!("{player} failed {} (VL {vl:.1})", check.name())
                } else {
                    format!("{player} failed {} (VL {vl:.1}), {outcome}", check.name())
                }
            }
            MessageKey::AlertHover {
                player,
                check,
                vl,
                severity,
                confidence,
                ping_ms,
                jitter_ms,
                server_tick_ms,
                why,
                ruled_out,
                reliability,
                outcome,
            } => {
                let mut out = format!(
                    "{player} failed {}\nVL {vl:.1} | {} | conf {:.0}%\nPing {}ms (jitter {}ms) | Server tick {:.1}ms\nWhy: {why}\nRuled out: {ruled_out}",
                    check.name(),
                    severity.as_str(),
                    confidence * 100.0,
                    ping_ms,
                    jitter_ms,
                    server_tick_ms,
                );
                if !reliability.is_empty() {
                    out.push_str("\nData: ");
                    out.push_str(reliability);
                }
                if !outcome.is_empty() {
                    out.push_str("\nAction: ");
                    out.push_str(outcome);
                }
                out
            }
            MessageKey::AlertAggregated {
                player,
                check,
                count,
                window_s,
                peak_vl,
            } => {
                format!(
                    "{player}: {count} {} flags in the last {window_s}s (peak VL {peak_vl:.1})",
                    check.name()
                )
            }
            MessageKey::CircuitBreakerTripped {
                check,
                downgraded_to,
                cooldown_s,
                distinct_players,
                total_flags,
            } => {
                format!(
                    "Calibration warning: {} auto-downgraded to {:?} for {cooldown_s}s ({distinct_players} distinct players, {total_flags} flags)",
                    check.name(),
                    downgraded_to
                )
            }
            MessageKey::KickReason { reason } => (*reason).to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_catalog_renders_structured_keys() {
        let cat = EnglishCatalog;
        let short = cat.render(&MessageKey::AlertShort {
            player: "Steve",
            check: Check::Reach,
            vl: 6.5,
            outcome: "",
        });
        assert_eq!(short, "Steve failed reach (VL 6.5)");

        let hover = cat.render(&MessageKey::AlertHover {
            player: "Steve",
            check: Check::Reach,
            vl: 6.5,
            severity: Severity::High,
            confidence: 0.85,
            ping_ms: 48,
            jitter_ms: 6,
            server_tick_ms: 12.4,
            why: "attacked at 4.35b (allowed 3.47b)",
            ruled_out: "no knockback, ping within tolerance, TPS normal",
            reliability: "all signals available",
            outcome: "logged",
        });
        assert!(hover.contains("Why: attacked at 4.35b"));
        assert!(hover.contains("Ruled out: no knockback"));
    }
}
