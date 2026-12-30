# Fake players

`host.fake_player(level, uuid, name)` creates or retrieves a player with no connection in the level in place, as
NeoForge's `FakePlayerFactory` does for machines such as deployers and block breakers.
The tab list, player counts, sleeping, statistics and player-data saves leave it out.
`player.is_fake(host)` tells one apart and `player.remove_fake(host)` removes it silently.

`player.disconnect(host, reason)` instead kicks the fake with a `Text` reason, as `/kick` by name or selector does.
The first reason stands; removal completes at the next hub poll, after any current action returns.
The shared leave path broadcasts the leave line and fires `player_kicked` and `player_logged_out` (version 2),
even though a fake has no preceding `player_logged_in`. It still writes no player-data save.
Silent `remove_fake` sends no kick, leave line or logout notification.

## Keeping a farm active

New fakes have no effect on chunk loading or spawning. To park a bot at a farm, call a helper
like this once from `server_tick` while the farm's level is in place. A command hook can
record a request for the next tick.

```rust
use mod_api::{FakePlayerPresence, LevelRef, ServerHost};

fn park_bot(host: &mut dyn ServerHost, level: LevelRef, uuid: u128, at: [f64; 3])
    -> Option<FakePlayerPresence>
{
    let bot = host.fake_player(level, uuid, "FarmBot")?;
    if !bot.entity().teleport_to(host, at, None) {
        return None;
    }
    let mut presence = FakePlayerPresence::default();
    presence.chunk_tickets = true;
    presence.natural_spawning = true;
    presence.despawn_protection = true;
    presence.spawners = true;
    bot.set_fake_presence(host, presence).ok()
}
```

Each flag works independently. Enable just the ones the farm needs.

| Flag | Effect while the bot is alive |
|---|---|
| `chunk_tickets` | Load and tick chunks around the bot at the server's view and simulation distances. The rings follow movement and teleports. |
| `natural_spawning` | Include the bot in natural spawning ranges, exclusion distances and mob caps. |
| `despawn_protection` | Include it in the nearest-player distance for despawning. Ordinary mob targeting stays unchanged. |
| `spawners` | Activate monster spawner blocks and spawner minecarts within their configured range. Trial spawners still require real players. |

The last three flags need chunks that already tick or `chunk_tickets`. Normal game rules,
spectator checks and the server's pause-when-empty setting still apply.

`set_fake_presence` replaces all four choices and returns the previous ones. The server
uses the new choices on its next simulation pass. With regions enabled, each region reads
the most recent positions and choices published by the server at the start of its tick.
On refusal the call returns `ActionRefused::NotFake`
for a real player, `Stale` for a missing, departing or out-of-level fake, or `Busy` inside
a guest turn, action or transaction. The example skips the change on any of these errors.
Retrieving the same fake keeps its choices. Pass `FakePlayerPresence::default()` to turn
them all off, or remove the fake to discard them.

## Actions

`player.perform_action(host, action)` makes it act as a player does, through the game's own path for the action, as
that player's packet would run it:
- `PlayerAction::UseOn { hand, pos, hit }` is a click on a block (`ServerPlayerGameMode.useItemOn`): reach, the
  hit's place on the block, the build height, spawn protection and the border, then the block's use and the item's
  `useOn`, which is how a block item is placed;
- `PlayerAction::UseItem { hand }` is a use in the air (`ServerPlayerGameMode.useItem`), by the item's own ray from
  the player's eyes and look: a bucket clicked on a block passes, as vanilla's does, and empties when used.
- `PlayerAction::InteractOn { hand, target, location }` interacts with that entity (`Player.interactOn`),
  after the border and interaction-range checks, with the hit relative to its origin. A passed click does not
  fall back to using the item in the air. The fake keeps its own supplied look, rather than aiming a new ray;
- `PlayerAction::Attack { target }` is a hit with the main hand (`handleInteract`'s ATTACK, then `Player.attack`):
  the border and the attack range, the native mods' `attack_entity`, then the blow on a player, a mob or another
  entity, or a fireball, wind charge or shulker bullet turned back. The blow is scaled by the attack strength, as a
  player's is, so a fake that hits every tick does a fraction of a full blow. Mobs do not select the fake as a retaliation target;
- `PlayerAction::BreakBlock { pos }` breaks the block at once (`ServerPlayerGameMode.destroyBlock`): reach, the build
  height, spawn protection and the border, then the game mode's and the held tool's rules (adventure mode can't, a
  sword in creative can't, and outside creative a block with destroy time -1, such as bedrock, cannot be broken), the native mods' `break_block`, `player_destroyed_block` once the block is out (its `state` is read just before the removal, so a sheared tripwire reads disarmed where vanilla passes `Block.destroy` the armed state), the tool's wear and the drops. There is no digging time:
  a machine that digs over time counts its own progress and breaks the block when it is done.

Its items are its own inventory: set the stack in its hand first (through `ENTITY_ITEMS` or an `ItemPlace`), and
read what is left after. The answer says what happened:

| Answer | Meaning |
|---|---|
| `Ok(ActionOutcome::Consumed)` | Vanilla's `InteractionResult` consumed (a success or a consume), the blow landed, or the block broke |
| `Ok(ActionOutcome::Passed)` | Nothing used the click, a mod or the game stopped the blow, or the block stayed |
| `Ok(ActionOutcome::EffectBlocked(effect))` | The click ran, but what it would start was stopped: a menu or screen, sleeping, riding, or going to another dimension (`FakeEffect`). The click's own side effects remain: the swing seen by others, the hooks that run before the use, vanilla's `Success` |
| `Err(ActionRefused::…)` | The action is refused before it runs; see the reasons below. |

| Refusal | Meaning |
|---|---|
| `NotFake` | The handle belongs to a real player. |
| `Stale` | The handle is stale or the fake is removed. |
| `Busy` | Another player's turn, an open transaction or another `perform_action` is running. |
| `OutOfReach` | The target is out of reach, or the hit is not on the supplied block. |
| `Protected` | The target is outside build height or the world border, or under spawn protection. |
| `InvalidSetup` | The supplied eye position, rotation or entity hit is non-finite. |
| `InvalidTarget` | The entity is the fake itself or is not in its level. |
| `InvalidStack(StackWriteError)` | The supplied stack is rejected before player state is swapped or the action runs. |


## Scoped actions

For a machine using an isolated stack, `player.perform_action_scoped(host, action, setup)` composes that same
persistent player's action with temporary state. Build `PlayerActionSetup::new(stack, eye, yaw, pitch,
secondary_use)`: the fake acts in survival with a fresh standing body (eye height 1.62), that stack in its main
hand, and no other inventory or equipment. Its supplied rotation is used for item rays. Secondary use holds
semantic sneak without changing that standing eye height. No second player is created.

The `ScopedActionResult` contains `outcome` (the same `ActionOutcome`), `held` (the nonempty main-hand remainder)
and `other` (other nonempty inventory stacks, then offhand, carried stack and armor). These stacks are returned
to the caller, not kept by the fake. The fake's persistent body, inventory, game mode, look, secondary-use state
and action timers are restored even on refusal; world changes and the usual interaction/Parts hooks remain.
The ordinary fake safety rules apply: no screens, sleep, rides, dimension travel, online participation,
statistics, advancement credit or network connection. Neither action method can run inside another player turn
or an open transaction; the action's own ordinary write paths run transactionally.

## Movement

A fake has a body of its own and no client behind it, so a mod drives it. `player.simulate_move(host, input)`
predicts one movement tick from a `PlayerInput` (forward and strafe -1..1, jump, sneak, sprint, yaw, pitch and
the velocity the last tick returned) with the game's own movement code, without changing the fake;
`player.apply_move(host, input)` runs that tick and keeps it: the fake's position, velocity, look, ground and
sprint become the result, and the next call starts from there. Both answer a `SimulatedMove` (position,
velocity, on ground, horizontal collision, sprinting), and `None` for a stale handle, a dead, spectator or
riding player, or invalid input. `apply_move` takes only a fake (a real player's client owns its movement) and
refuses inside another player's turn. Call them from a server tick hook (`server_tick`) to walk a bot; attacks
and item uses stay `perform_action`.

Both movement calls account for [solid general entities](../world/spawning.md) when clipping a move and
pushing a player out of a wall. A player can carry a solid passenger without colliding with it.

## Secondary use

On either side, `player.entity().is_shift_key_down(host)` reads semantic secondary use rather than a physical
key mapping or a crouching pose. On the client obtain the reachable local handle with `host.local_player()`
(or `host.entity(id)`); it reads live secondary use even before the next movement tick updates the body's
shift flag. On the server the existing entity flag is read, including a scoped fake's setup. Stale handles and
clients without a joined local player return `None`.

What a machine does beyond a player's action stays in the mod: its own mining progress and catching world drops.
Scoped actions retain player reach, protection and border checks; eye placement is supplied by the mod.
