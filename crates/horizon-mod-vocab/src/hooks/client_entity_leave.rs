//! The `client_entity_leave` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// An entity the server showed this client is leaving the client's level (vanilla's
    /// `ClientLevel.removeEntity`), other players included: the counterpart of
    /// [`entity_constructing`](Self::entity_constructing) on a client. Told once for each, just
    /// before the client lets go of it, so `entity` still answers every read and its attachments
    /// are still there; after the call the handle no longer names this entity. A server can
    /// use its id again (at once with `Replaced`), so keep `uuid` for later, not the handle.
    /// `kind` is its type (`minecraft:zombie`), `uuid` its UUID and `position` where the client
    /// last had it. `reason` is what the client knows ([`ClientEntityLeaveReason`]): a server says an entity is gone,
    /// not whether it died, was picked up or went out of view.
    ///
    /// When the whole level goes, it is told for every entity in it, by id, before
    /// `client_chunk_unload` and `client_level_unload`, and on leaving a server or world after
    /// `client_player_logging_out`. Not told for this client's own player. A primed TNT that goes
    /// off or a trident back in its owner's hand is gone from the client a moment before the
    /// server says so: it is told then, with the last position the server gave. Client-side.
    #[notes = r##"## Entities leaving the client

`client_entity_leave` tells a client mod that an entity is going: drop what you keep for it (a
trail, a health bar, a sound, a radar dot). It is told while `event.entity` still answers, so
a last read of its health or its attachments works:

```rust
fn client_entity_leave(&self, host: &mut dyn ClientHost, event: &mut ClientEntityLeaveEvent<'_>) {
    self.trails.lock().unwrap().remove(&event.entity);
}
```

`entity_constructing` is its other end. `reason` tells a server's removal (`Removed`: it died, was
taken or went out of view; the server doesn't say which) from an id the server gave to another
entity (`Replaced`) and from the level going with everything in it (`LevelClosed`). A listener only
reads: the client's entities belong to the server."##]
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "EntityLeaveLevelEvent (on the client)",
        fabric = "ClientEntityEvents.ENTITY_UNLOAD"
    )]
    fn client_entity_leave();
}
