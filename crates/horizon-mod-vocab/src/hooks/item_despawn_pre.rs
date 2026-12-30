//! The `item_despawn_pre` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// A dropped item on the server reached its lifetime and no `item_expire`
    /// extension kept it. Cancel to give it another 6000 ticks and skip the
    /// `item_despawn` notice. The item is held out while it ticks. Use `item`
    /// for identity and read `level`, `pos` and `stack` directly from the event.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "none (NeoForge has ItemExpireEvent for lifetime changes)"
    )]
    fn item_despawn_pre();
}
