//! The `sleep_status_announce` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server is about to send the sleeping-status action-bar line in level
    /// `dimension` (`ServerLevel.announceSleepStatus`, reached from
    /// `updateSleepingPlayerList`). Fires after vanilla's own checks pass
    /// (`players_sleeping_percentage <= 100`, and not an unpublished single-player
    /// world) and before the overlay message is sent to guests or the host.
    /// `sleeping` is how many players are in bed, `active` is how many
    /// non-spectator players count in the level, `percentage` is the
    /// `players_sleeping_percentage` rule, `needed` is the sleeper count
    /// required to skip (after any `sleepers_needed` listeners), and `skipping`
    /// is whether `sleeping >= needed` (vanilla's "Sleeping through this night"
    /// line rather than "n/m players sleeping"). `line` starts as vanilla's
    /// component: replace or edit it to change what players receive, or return
    /// `Flow::Cancel` (setting `canceled`) so nobody gets the overlay line.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has no such event; vanilla ServerLevel.announceSleepStatus)",
        cancellable = true
    )]
    fn sleep_status_announce(
        dimension: &str,
        sleeping: i64,
        active: i64,
        percentage: i32,
        needed: i64,
        skipping: bool,
        line: &mut Text,
        canceled: &mut bool,
    );
}
