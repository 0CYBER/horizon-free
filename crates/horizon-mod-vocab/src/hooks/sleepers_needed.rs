//! The `sleepers_needed` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// How many players must sleep to skip the night in level `dimension`
    /// (`SleepStatus.sleepersNeeded`, read by `ServerLevel.tick` and
    /// `ServerLevel.announceSleepStatus`). `percentage` is the level's
    /// `players_sleeping_percentage` game rule and `active` is the number of
    /// non-spectator players counted in the level. `needed` arrives with
    /// vanilla's count (`((active * percentage.max(0) + 99) / 100).max(1)`):
    /// change it to raise or lower the threshold for both the night-skip check
    /// and the sleeping-status announcement. The final value is clamped to
    /// `1..=active.max(1)` so a mod cannot skip the night with nobody in bed.
    /// Not asked when `percentage > 100` (where `canSleepThroughNights` is
    /// false and vanilla never skips or announces). Runs on the server with a
    /// read-only `Host`; do not mutate world state here.
    #[hook(
        side = "server",
        contract = "listen",
        host = "read",
        neoforge = "none (NeoForge has no such event; vanilla SleepStatus.sleepersNeeded)"
    )]
    fn sleepers_needed();
}
