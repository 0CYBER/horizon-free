//! The `first_person_swing_duration` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// How many ticks this window's first-person hand takes to draw a swing, asked each time the
    /// local player is to swing `hand`, held attack included. `stack` is what the hand holds,
    /// `item_ticks` its swing component's duration and `ticks` comes in as vanilla's for this
    /// swing (`LivingEntity.getModifiedSwingDuration`: Haste, Conduit Power and Mining Fatigue
    /// applied). Set `ticks` to draw the swing slower or faster, within 1 to 1200; another value
    /// keeps vanilla's. Drawing only: the swing itself, what the server and other players see,
    /// the player model, and when hits and digs land stay vanilla's. A drawn swing restarts by
    /// vanilla's rule for its own duration. Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (NeoForge has no such event)",
        cancellable = false
    )]
    fn first_person_swing_duration();
}
