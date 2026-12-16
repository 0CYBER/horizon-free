//! The `player_shield_disable_v2` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A server player's shield was disabled by a blocked melee hit, after
    /// `player_shield_disable`: the shield cooldown is set immediately after
    /// this call. `ticks` starts as the vanilla stun window: change it to
    /// lengthen or shorten it (0 starts no cooldown), or return
    /// `Flow::Cancel` to skip starting it. Either way the raised item still
    /// stops being used and its disabled sound still plays, as a cancelled
    /// `player_item_cooldown` leaves them. Paper's
    /// `PlayerShieldDisableEvent` is the counterpart, but it also exposes the
    /// damager, which this hook does not. Both shield-disable hooks run if
    /// registered. Server-side.
    ///
    /// This is a separate hook, not version 2 of `player_shield_disable`:
    /// changing that hook's signature would break mods built against its
    /// no-argument contract, so it stays as it was and this one adds the
    /// writable window beside it.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "cancel",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn player_shield_disable_v2();
}
