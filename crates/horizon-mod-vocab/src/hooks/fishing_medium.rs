//! The `fishing_medium` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Whether the fishing bobber `entity` at `position`, which is not in water, floats here
    /// all the same: over lava, in the void under an island, on a cloud. Answer
    /// `Some(FishingMedium::new(surface))`; in the block of `surface` or below, the bobber
    /// floats, waits, bites and reels in as in water, and counts as open water. The first
    /// answer wins. `owner` is where its caster stands, None on a client that doesn't
    /// track them.
    ///
    /// Asked each tick for a flying or floating bobber that is out of water and hooked to
    /// no entity: on the server for its bobbers, and on each client that draws one, which
    /// predicts its movement. Answer the same on both, from the position and what both
    /// sides know, or the client draws the bobber sinking until the server moves it back.
    /// On a client rely on the values given here: a drawn bobber's `entity` may answer
    /// no reads.
    #[hook(
        side = "both",
        contract = "replace",
        out = "medium",
        host = "read",
        neoforge = "none (vanilla FishingHook.tick floats only in water; NeoForge adds no event for another medium)",
        cancellable = false
    )]
    fn fishing_medium(
        entity: EntityRef,
        dimension: &str,
        position: Vec3,
        owner: Option<Vec3>,
        medium: &mut Option<FishingMedium>,
    );
}
