# Delayed tasks

Use `host.schedule_task` to receive a callback after a delay in server ticks. It corresponds to
vanilla's `MinecraftServer.tell(new TickTask(getTickCount() + delay, runnable))`. A closure cannot
cross into a wasm mod or outlive the host a hook borrows, so the callback is a hook: the mod passes
a `u64` token and `Hooks::scheduled_task` hands it back.

```rust,ignore
const REMINDER: u64 = 1;

#[mod_api::horizon_mod]
impl Hooks for MyMod {
    fn player_logged_in(&self, host: &mut dyn ServerHost, _: &mut PlayerLoggedInEvent<'_>) {
        // 20 server ticks later: one second at the normal rate.
        if let Ok(id) = host.schedule_task(20, REMINDER) {
            // Keep `id` if the reminder may need to be withdrawn: host.cancel_task(id).
        }
    }

    fn scheduled_task(&self, _host: &mut dyn ServerHost, event: &mut ScheduledTaskEvent<'_>) {
        if event.owner != "mymod" || event.token != REMINDER {
            return; // every mod is asked about every task
        }
        // The task has fired and its id is spent.
    }
}
```

| Call | Meaning |
| --- | --- |
| `host.schedule_task(delay_ticks, token) -> Result<TaskId, ScheduleError>` | A task due `delay_ticks` server ticks later. `0` and `1` both mean the next tick. |
| `host.cancel_task(id) -> bool` | Withdraws a task. True only if it is yours and pending. |
| `host.schedule_entity_task(entity, delay_ticks, token) -> Result<Option<TaskId>, ScheduleError>` | A task for one entity: it runs in the game that holds the entity when it is due. `Ok(None)`: no such entity. |
| `host.schedule_chunk_task(chunk, delay_ticks, token) -> Result<TaskId, ScheduleError>` | A task for one chunk: it runs in the game that owns the chunk when it is due. |
| `Hooks::scheduled_task(host, event)` | The callback: on the server thread for `schedule_task`, in the entity's or chunk's game for the others. |

**Timing.** Delays count ticks the server runs: a paused integrated server does not advance them. A
task fires at the start of its due tick, right after `server_tick`'s start phase, in the order the
tasks were scheduled. A task never fires in the tick that scheduled it, whichever hook scheduled it,
the tick's start hook and `scheduled_task` itself included: it fires on a later tick.

**Ownership.** The task belongs to the mod whose hook called `schedule_task`; the game takes that from
the running hook, never from an argument. Outside a mod's hook the call returns
`ScheduleError::NotInMod`. `cancel_task` answers false for another mod's id, an unknown one, and one
that has fired or been cancelled. Every mod hears `scheduled_task` for every due task, so a mod
compares `owner` with its own id and ignores the rest. Ids are never reused in a world.

**Limits.** A mod may have `MAX_PENDING_TASKS` (4096) tasks waiting; the next `schedule_task` returns
`ScheduleError::TooMany` until one fires or is cancelled. A task that panics does not drop the others
due on the same tick: they run, and the panic goes on afterwards as any hook's does.

**Lifetime.** The queue belongs to the running world. It is dropped when the world opens or closes
(including a failed open or close), and is never saved. A mod that must outlive a restart writes its
deadline to its own storage and schedules again when the world opens. A mod's tasks are not cancelled
when the mod unloads; the world's close is the end of them.

## Tasks with regions on

With [regions](https://github.com/horizon-rust/horizon/blob/main/docs/hosting.md#region-ticking-regions) on, a level is ticked by several games at once, one on each
region's thread, and the server's thread runs the global tick and the ground no region owns. A
mod's hooks for a player or a chunk run in the game that holds it, as Folia's schedulers run
them, and a task runs by where it was scheduled:

| Scheduler | Runs | Folia |
| --- | --- | --- |
| `schedule_task` | The global tick, on the server's thread | `GlobalRegionScheduler` |
| `schedule_entity_task` | The game that holds the entity when the task is due, wherever it walked or was handed to | `EntityScheduler` |
| `schedule_chunk_task` | The game that owns the chunk when the task is due | `RegionScheduler` |

An entity or chunk task fires at the start of its level's tick in that game: with regions off,
at the start of the level's part of the server tick, after `server_tick`'s start phase. An entity
task whose entity no game has held for 100 ticks after it was due (it died, left the server or
was unloaded) is dropped without firing. The three share the ids, the limit and `cancel_task`.

What a mod reads of a player another region holds (their name, level, position, rotation,
health, game mode and permission level, at most a tick old) answers in every game, and what it
sends them (a chat line, the action bar, the Tab list's header and footer, a sidebar, a payload)
and their nickname, Tab list name and hide reach them from every game. Anything else (their
inventory, a menu, a teleport, their effects) is their region's: schedule an entity task for
them and do it in `scheduled_task`.

```rust,ignore
const HEAL: u64 = 2;

fn heal_later(host: &mut dyn ServerHost, player: PlayerRef) {
    // Runs where the player is when it is due, also in another region.
    let _ = host.schedule_entity_task(player.entity(), 1, HEAL);
}
```

A player's inventory is the same: `server_player_inventory` and `server_move_inventory_stack` answer
`PlayerInventoryError::Elsewhere` for a player another region holds (never their saved file, which their region
would save over), and a move between two regions is two calls in two tasks. `server_take_inventory_stack` takes the
exact stack out of one inventory and `server_give_inventory_stack` puts one whole into another, each in the game of
the player it is about: take where the stack is, give where it goes, and give it back where it came from when the
second is refused, so the stack is never in two inventories. Players who are off the server are read from their file
by any game.

The mod keeps which player a token is for itself (a map from the `TaskId` to the player): the
event names the task, not its entity.

## Spare time in a tick

`host.server_has_time()` says whether time remains before the next server tick is due (NeoForge's `ServerTickEvent.hasTime` and `LevelTickEvent.hasTime`, vanilla's `MinecraftServer.haveTime`).
A listener of `server_tick` or of a level tick (`level_tick_pre`, `level_tick_post`) that has optional work, such
as a cache rebuild, checks it and leaves the rest for a later tick when it is false. It is always true on a
client and outside a scheduled server tick, so the same code runs on both sides.

```rust,ignore
fn level_tick_pre(&self, host: HostSide, _: &mut LevelTickPreEvent) {
    if let HostSide::Server(host) = host
        && host.server_has_time()
    {
        self.rebuild_next_cache_entry();
    }
}
```
