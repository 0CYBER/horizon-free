//! The `mod_container_viewers` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0128

pub trait Hooks {
    /// The number of non-spectator players and copper golems with the mod
    /// container at `pos` of `dimension` open went from `previous` to `viewers`
    /// (`ContainerOpenersCounter`). Opens and closes update the count immediately.
    /// While open, `recheckOpeners` catches viewers lost without closing every
    /// five ticks. The first open and last close emit container game events
    /// while the block is present. Once for each change, with no player's
    /// state swapped in. Server-side.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (vanilla ContainerOpenersCounter; NeoForge adds no event or extension for it); PlayerContainerEvent.Open and Close fire per player"
    )]
    fn mod_container_viewers();
}
