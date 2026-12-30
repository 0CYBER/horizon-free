//! The `entity_gravity` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// Edit gravity for players and mobs in ordinary air travel or for dropped
    /// items, falling blocks and arrows. `gravity` starts at `[0, -g, 0]` in blocks
    /// per tick squared. Each listener sees the previous answer. An invalid
    /// final vector (nonfinite or outside -1..=1 on any axis) falls back to
    /// the original gravity. `NoGravity` and ticks without a gravity step skip
    /// this hook. Requires a both-side mod and a pure decision for prediction.
    /// Beyond NeoForge (no counterpart). Diverges from upstream: new hook.
    #[notes = r#"## Redirecting gravity

- **`entity_gravity(context, entity, kind, position, gravity)`** gives a mod
  the entity handle, type key and world position at the gravity step.
  Edit the acceleration vector in blocks per tick squared for this step.
  For example, `*event.gravity = [0.0, 0.0, event.gravity[1]]` redirects
  the downward pull towards negative Z. Set all three components to zero
  to let the entity coast. Existing motion and drag still apply.
- Items and falling blocks take gravity before the move. Ordinary, tipped
  and spectral arrows take it after their flight and drag. An item floating
  in fluid, a lodged arrow and an entity with `NoGravity` skip the decision.
- Players and mobs in `LivingEntity.travelInAir` take gravity after moving
  and before drag, with attributes and Slow Falling already applied. Zero
  gravity, levitation, swimming and gliding skip the hook, as do creative
  flight, spectator mode and passenger movement for players. Collision axes,
  jumping, fluid flow and the camera are unchanged.
- Declare `side = "both"`. Keep the rule deterministic on both sides, including
  replay. The handle's epoch is local to its world. Clients on a server without
  matching gameplay mods keep the server's vanilla gravity. Each listener sees
  the previous vector. If the final vector has a nonfinite component or any
  component outside `[-1, 1]`, the entire change is discarded."#]
    #[hook(
        side = "both",
        contract = "listen",
        context = "loop",
        cancellable = false,
        target = "horizon_client_lib::entity_rules::native_entity_gravity",
        neoforge = "none (no gravity vector event at Entity.applyGravity or LivingEntity.travelInAir)"
    )]
    fn entity_gravity();
}
