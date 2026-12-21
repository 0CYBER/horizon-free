//! The `attack_entity` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0044

pub trait Hooks {
    /// A player attacks the entity `entity` (`Entity.getId`) of type `kind`
    /// (`minecraft:item_frame`, `minecraft:cow`, `minecraft:player`) standing
    /// at `pos` in the level `dimension`. On a direct attack this runs after
    /// the reach check and before `Player.attack` spends the swing's charge.
    /// Canceling prevents the attack, including damage and knockback.
    ///
    /// Sweeps, mace pushes, spear contacts and player-fired arrows or tridents
    /// can also check an individual target before applying the effect. These
    /// checks can run after the swing. Canceling protects only that target.
    /// Attack strength then describes the player's current cooldown.
    /// Server-side. `host.players().acting_player()` identifies the attacker.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "AttackEntityEvent"
    )]
    fn attack_entity();
}
