//! The `fluid_gravity` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// Choose which face is down for a scheduled fluid tick at `pos`. `down`
    /// starts at `Direction::Down`. Each listener sees the previous answer.
    /// `fluid` is `water`, `lava` or a mod fluid's id. The server asks once
    /// after `fluid_tick` allows the tick, before recomputing its level.
    /// Beyond NeoForge (no counterpart). Diverges from upstream: new hook.
    #[notes = r#"## Redirecting fluid spread

Set `*event.down` to the world face a fluid falls through. All work for
this tick uses that face, including the level calculation, source conversion
and the slope search along the four perpendicular faces. Each new cell gets
its own decision when its scheduled tick runs. Positions passed to
`block_spread` and `create_fluid_source` remain world coordinates.

This changes scheduled spread only. Fluid surfaces, currents, immediate
block reactions and bucket placement keep their usual orientation. To
skip a tick entirely cancel `fluid_tick`. A cancelled tick schedules nothing."#]
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (no event to redirect FlowingFluid.spread)",
        target = "horizon_client::game::native_hooks::fluid_tick::GameLevel<'_>::native_fluid_gravity"
    )]
    fn fluid_gravity();
}
