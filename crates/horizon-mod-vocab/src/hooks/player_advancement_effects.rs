//! The `player_advancement_effects` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// A player completed an advancement. Cancel to withhold this completion's
    /// rewards, toast and announcement. The progress stays recorded. Already
    /// completed advancements do not pay out again without a revoke and grant.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (AdvancementEarnEvent only reports completion)"
    )]
    fn player_advancement_effects();
}
