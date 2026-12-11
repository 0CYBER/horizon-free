use std::cell::Cell;

use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The crosshair targets a hangable entity: `kind` is `"painting"` or
    /// `"item_frame"` and `id` its network id. Set `canceled` to `true` and
    /// the entity is skipped: the look continues to the block behind it.
    pub(in crate::game) fn native_client_targeting(
        &self,
        kind: &str,
        id: i32,
        canceled: &mut bool,
    ) {
        // Re-entrancy guard: a native listener may call back into
        // `crosshair_target()` (and thus `native_client_targeting`) while a
        // `client_targeting` dispatch is in flight —
        // `crosshair_entity_hit()` → `remote_object_hit()` → `painting_hit()`
        // / `frame_hit()`. Without this guard the call re-enters
        // `fire_client_targeting` and recurses until the stack overflows.
        // While a guard is active, a nested call returns without re-dispatching
        // and without cancelling; the flag is always restored on drop, even
        // across early returns or unwinding.
        let guard = match ClientTargetingGuard::enter() {
            Some(guard) => guard,
            None => return,
        };
        self.fire_client_targeting(kind, id, canceled);
        // `guard` drops here (and on any unwind), restoring the flag.
        drop(guard);
    }
}

// Flag set while `native_client_targeting` is executing on this thread.
thread_local! {
    static CLIENT_TARGETING_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// RAII guard that marks `native_client_targeting` as active and restores the
/// flag on drop, preventing a re-entrant dispatch from recursing forever.
struct ClientTargetingGuard;

impl ClientTargetingGuard {
    /// Enter the guarded region. Returns `None` when already inside
    /// (re-entry): the caller must not re-dispatch and must not cancel.
    fn enter() -> Option<Self> {
        if CLIENT_TARGETING_ACTIVE.with(|active| active.get()) {
            return None;
        }
        CLIENT_TARGETING_ACTIVE.with(|active| active.set(true));
        Some(Self)
    }
}

impl Drop for ClientTargetingGuard {
    fn drop(&mut self) {
        CLIENT_TARGETING_ACTIVE.with(|active| active.set(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reentrant_client_targeting_is_not_redispatched() {
        // Simulate a listener being inside `native_client_targeting` (the
        // outer call). A nested call — as when the listener calls
        // `crosshair_target()` → `crosshair_entity_hit()` →
        // `remote_object_hit()` → `painting_hit()` / `frame_hit()` — must be
        // refused so `fire_client_targeting` is not re-dispatched and the
        // stack cannot overflow.
        let outer = ClientTargetingGuard::enter().expect("first entry should succeed");

        let inner = ClientTargetingGuard::enter();
        assert!(
            inner.is_none(),
            "a re-entrant client_targeting call must not dispatch or cancel"
        );

        // Leaving the outer call restores the flag so the hook stays usable.
        drop(outer);
        assert!(
            ClientTargetingGuard::enter().is_some(),
            "client_targeting must be usable again after the guard drops"
        );
    }
}
