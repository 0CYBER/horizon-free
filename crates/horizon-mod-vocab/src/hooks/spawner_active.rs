//! The `spawner_active` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Whether a monster spawner is active this tick (`BaseSpawner.isNearPlayer`).
    ///
    /// Asked once per tick on the server before the spawn delay counts down (for both spawner
    /// blocks and spawner minecarts, with the `spawnerBlocksWork` game rule still applied after),
    /// and on the client before a spawner block spins its display mob and emits smoke/flame
    /// particles. `active` starts as vanilla's answer: whether an alive, non-spectator player is
    /// within `RequiredPlayerRange` (or always true for a negative range).
    ///
    /// Set `active` to `true` to run a spawner without players nearby, or `false` to idle one
    /// beside a player. The spawner's saved `RequiredPlayerRange` is never rewritten. `spawner`
    /// is `ActiveSpawner::Block { pos }` for a spawner block or `ActiveSpawner::Minecart { entity }`
    /// for a spawner minecart; trial spawners have their own player-detection rules and are not
    /// asked. A spawner minecart is asked only when the game can name its entity; when it has no
    /// entity epoch the vanilla answer stands and listeners are not asked.
    ///
    /// Register on both sides and return the same answer so client visuals match server ticks.
    /// With no listener registered, the game pays a single subscription check and keeps vanilla's
    /// answer unchanged. A listener should be a pure function of its inputs: the hook is asked
    /// every tick on both sides, ticks can be replayed, and in integrated play a side-effectful
    /// listener runs on both sides and can double-count.
    #[notes = r#"## Monster spawner activity

- **`spawner_active(dimension, spawner, active)`**: decide whether a monster spawner (`ActiveSpawner::Block` or `ActiveSpawner::Minecart`) is active this tick, asked where vanilla's `BaseSpawner.isNearPlayer` checks player proximity. `active` starts as vanilla's answer (an alive, non-spectator player within `RequiredPlayerRange`, or always true when negative). Set it `true` to tick without players nearby or `false` to idle beside a player, without rewriting saved `RequiredPlayerRange`. On the server it runs once per tick before the delay counts down (the `spawnerBlocksWork` rule still applies after it); on the client it gates a spawner block's display-mob spin and flame/smoke particles. Trial spawners are not asked. A spawner minecart is asked only when the game can name its entity; when it has no entity epoch the vanilla answer stands and listeners are not asked. Register on both sides and return the same answer so client visuals match server ticks; a listener should be a pure function of its inputs, because the hook is asked every tick on both sides, ticks can be replayed, and in integrated play a side-effectful listener runs on both sides and can double-count. With no listener, the game checks subscription once and keeps vanilla's answer."#]
    #[hook(side = "both", contract = "listen", host = "read", cancellable = false)]
    fn spawner_active();
}
