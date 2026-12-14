//! The `client_break_progress` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Block crack progress at `pos` in `dimension` for `breaker` was reported
    /// to the client level (`ClientLevel.destroyBlockProgress`): `progress` in
    /// `0..=9` is the visible crack stage; any other value clears that
    /// breaker's crack. Fired for server `BlockDestruction` packets and for
    /// the local player's dig lifecycle (start with `-1`, every dig tick with
    /// the current stage including repeated stages, and `-1` on finished break
    /// or stop). Mod calls to `LevelRef::set_client_break_progress` do not
    /// trigger this hook. Only on a client of a server (single player's window
    /// included); never on the server thread. Client-side.
    #[notes = r##"## Client break progress

`client_break_progress(dimension, breaker, pos, progress)` runs on a client of
a server (single player's window included) whenever the client level is told of
block crack progress (`ClientLevel.destroyBlockProgress`). `progress` `0..=9`
is the visible crack stage; any other value (such as `-1`) clears that
breaker's crack.

- Server `BlockDestruction` packets (`ClientPacketListener.handleBlockDestruction`)
  report the packet's breaker entity id, position and progress after the client
  updates its crack map.
- Local digging (`MultiPlayerGameMode`) reports with the local player's entity
  id: `-1` when a non-instant dig starts (`startDestroyBlock`), the current
  destroy stage on every tick of `continueDestroyBlock` (including repeated
  stages), `-1` after a finished break resets progress, and `-1` when a dig
  stops (`stopDestroyBlock`).

Because every dig tick reports even when the stage has not changed, listeners
should stay lightweight. Calls to `LevelRef::set_client_break_progress` do not
re-enter this hook. Single player's server thread never fires it."##]
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "none (NeoForge has no client block-destruction-progress event)"
    )]
    fn client_break_progress();
}
