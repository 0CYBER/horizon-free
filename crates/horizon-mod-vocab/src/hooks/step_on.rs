//! The `step_on` block part, distinct from the server's `block_step_on` notification.

pub trait Hooks {
    /// `Block.stepOn`: a grounded player, mob or dropped item stands on this part's
    /// block at `pos`. `entity` identifies the stepper in this world. `body` is its
    /// motion and posture at contact, before any part edits. `client_side` identifies
    /// prediction, including a replay of client movement on the server. No host
    /// is borrowed.
    ///
    /// Edit `velocity` (blocks per tick) and `stuck` (next-move multipliers,
    /// all zero to clear) on both sides. Each part sees earlier accepted edits.
    /// Neither changes the completed landing, fall distance or impulse context.
    /// `damage` starts at zero for each part. The server sums accepted requests
    /// into one generic hit before inside effects. Prediction never deals damage.
    /// Non-finite results, negative damage or multipliers, a refused reply or a
    /// panic discard just this part's edits. Nothing else is written back.
    #[notes = r#"## Stepping on a block

- **`BlockPart::step_on(event)`** runs on the selected support state, including vanilla blocks, before `entity_inside`. A client predicts its own player's and dropped items' movement. Register on both sides and make the same `velocity` and `stuck` edits on each. `event.entity` is the stepper’s `EntityRef`. `event.body` is the original contact snapshot. Only `event.velocity`, `event.stuck` and the part's own `event.damage` are outputs. Invalid or refused replies and panics discard only that part's edits. The server applies the combined damage once. The existing `block_step_on` notification remains server-only and only for mod blocks."#]
    #[hook(
        side = "both",
        contract = "collect",
        out = "velocity",
        scope = "block",
        key = "state",
        neoforge = "none (vanilla Block.stepOn; NeoForge adds no event or extension for it)"
    )]
    fn step_on(
        dimension: &str,
        client_side: bool,
        entity: EntityRef,
        kind: &str,
        state: BlockState,
        pos: BlockPos,
        body: SweptEntity,
        velocity: &mut [f64; 3],
        stuck: &mut [f64; 3],
        damage: &mut f32,
    );
}
