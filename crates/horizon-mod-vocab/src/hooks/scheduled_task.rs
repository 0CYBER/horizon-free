//! The `scheduled_task` hooks: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A task a mod scheduled with `schedule_task` is due, at the start of the server tick it
    /// was due on, after `server_tick`'s start phase, in the order the tasks were scheduled; one
    /// scheduled with `schedule_entity_task` or `schedule_chunk_task`, at the start of the tick
    /// of the game that holds its entity or chunk. `id` is the id the call returned, `owner` the
    /// `[mod] id` of the mod that scheduled it and `token` the value it passed. Every mod is
    /// asked about every task, so a mod ignores tasks it does not own. Server-side.
    #[notes = r#"## Delayed tasks

`host.schedule_task(delay_ticks, token)` asks for a call back after `delay_ticks` server ticks
and `host.cancel_task(id)` withdraws it, the stand-in for vanilla's
`MinecraftServer.tell(new TickTask(getTickCount() + delay, runnable))`. A closure cannot cross
into a wasm mod or outlive the borrowed host, so the callback is this hook: `Hooks::scheduled_task`
gets the `TaskId`, the `owner` (the scheduling mod's `[mod] id`) and the `token` the mod passed,
on the server thread, at the start of the due tick right after `server_tick`'s start phase. Every
mod is asked about every task, so a mod ignores tasks whose `owner` is not its own.

A delay counts ticks the server runs: a paused integrated server does not advance it, and `0`
and `1` both mean the next tick. Tasks due on the same tick run in the order they were
scheduled. A task scheduled from `scheduled_task` itself runs no earlier than the next tick.
`schedule_task` must be called from inside a mod's hook (`ScheduleError::NotInMod` otherwise),
and a mod may have `MAX_PENDING_TASKS` waiting at once (`ScheduleError::TooMany`). Ids are
never reused in a world. `cancel_task` answers true if the task was still waiting and the
caller's own; a fired, unknown or another mod's id answers false.

### Where a task runs

With regions on (docs/hosting.md), a level is ticked by several games at once, each on its own
thread: one per region, and the server's thread for the global tick and the ground no region
owns. A mod's hook runs in the game that holds the player or chunk it is about, and so does a
task, by where it was scheduled:

- `schedule_task(delay_ticks, token)`: the global tick, on the server's thread. For the
  server's own work: a timer, a file, a broadcast.
- `schedule_entity_task(entity, delay_ticks, token)`: the game that holds the entity when the
  task is due, at the start of its level's tick. It follows the entity across regions; a task
  whose entity no game holds 100 ticks after it was due is dropped. `Ok(None)`: the handle
  names no entity.
- `schedule_chunk_task(chunk, delay_ticks, token)`: the game that owns the chunk when the task
  is due, at the start of its level's tick (the server's for ground no region owns).

With regions off there is one game: an entity or chunk task runs at the start of its level's
part of the server tick, after `server_tick`'s start phase. The three share the ids, the
`MAX_PENDING_TASKS` limit and `cancel_task`, and their delays count the server's ticks. A task
for a player another region holds is the way to change that player: what a mod reads of them
(their name, level, place, health, game mode) answers from any region, and a message, the Tab
list's header and footer, a sidebar, a nickname, a Tab list name or a hide reaches them from
any region, but their inventory, their menus and their body are their region's.

The queue belongs to the running world: it is dropped when the world closes and is never saved,
so a task never leaks into the next world and a mod that must outlive a restart writes its
deadline to its own storage and schedules again when the world opens."#]
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (vanilla MinecraftServer.tell(TickTask); NeoForge adds no event for it)",
        cancellable = false
    )]
    fn scheduled_task();
}
