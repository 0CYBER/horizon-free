# Lesson 15: Put it together: a blood moon

In this lesson you read a whole mod. Some nights the moon rises red: the sky turns red, more monsters spawn, move
faster, hit harder and drop double experience, and nobody can sleep until dawn. It uses the pieces of the earlier
lessons together, on both sides of the game: hooks, an attachment, a config file, a command and tests.

The project is
[`docs/modding/examples/blood-moon`](https://github.com/horizon-rust/horizon/tree/main/docs/modding/examples/blood-moon):

| File | What it holds |
| --- | --- |
| `horizon-mod.toml` | The manifest: `side = "both"`, since the server runs the night and the client draws it |
| `src/lib.rs` | The code on this page |
| `assets/blood_moon/lang/en_us.json` | The lines players read |

To make it your own, start a project with `cargo horizon-mod new blood_moon --template wasm`, then copy `src/` and
`assets/` over it. Keep the new project's `Cargo.toml`: it pins the SDK, while the one in the repository points at
the checkout beside it.

## 1. Decide who knows what

The server decides when a blood moon rises. Clients only need to know whether it is up. So there is one piece of
state, on the overworld, which the server writes and clients read.

Start with the rule, as plain Rust that never touches the game:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:state}}
```

`night` is there so that each night is decided once. Without it, leaving and opening the world again would roll the
dice again.

## 2. Save it and send it

An [attachment](11-attachments.md) on the level does both. The codec saves the moon with the world, and `sync: true`
sends the same value to every player in the level, when it changes and when they arrive:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:attachment}}
```

## 3. Run the night

`level_tick_post` fires on both sides, so it receives a `HostSide`:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:tick}}
```

On the server, `Holder::Level` is the level that just ticked. Check that it is the overworld, then ask the rule what
the moon does at this time of day:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:server_tick}}
```

`with_random` draws from the level's own random numbers. `change` writes the attachment only when the moon changed,
so nothing is saved or sent on an ordinary tick:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:change}}
```

`risen` is a copy of the state in the mod itself. The spawning hooks of step 5 get a read-only `Host`, which cannot
read attachments. Hooks take `&self` and can run at the same time, so the copy is an atomic:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:mod}}
```

The mod stays loaded when a player leaves one world and opens another, so clear what belonged to the old one:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:new_world}}
```

In single player one `BloodMoon` serves both the server and the client. Keep their fields apart, as here, and never
let the client read `risen`: on someone else's server it is never set.

## 4. Turn the sky red

The client reads its synced copy each tick and moves a little towards it, so the sky fades instead of jumping:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:client_tick}}
```

`get_existing` answers `None` in a level without a moon, such as the Nether, and on a server without the mod. Both
fade the red away.

The drawing hooks run every frame, so they only mix a colour:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:sky}}
```

`FogType::Atmospheric` leaves water, lava and powder snow alone. [Sky, fog and clouds](../how-to/client/sky-fog-and-clouds.md)
lists the other hooks of the sky.

## 5. Make the night dangerous

Three hooks change the monsters:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:spawns}}
```

- `potential_spawns` lists what may spawn at a position. Raising `max` gives each group more tries, so more
  of them fill up; the mob's own group limit and the game's mob cap still apply.
- `finalize_spawn` lends the mob before it joins the level. `edits` changes that mob only. Checking for
  `SpawnReason::Natural` leaves spawners, spawn eggs and `/summon` alone.
- The tag is saved with the mob, so `living_experience_drop` knows it later, also after dawn or a restart.

Refusing sleep is one more:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:sleep}}
```

## 6. Let the server's owner decide

A `Server` [config file](10-settings.md) sets how often it happens:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:config}}
```

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:config_hooks}}
```

The game writes the default text when the file is missing, and calls `config_reloading` when someone saves it, so a
change applies without a restart. The file has one number, so the mod reads it by hand; use the `toml` crate for
more.

## 7. Add a command

Nobody wants to wait eight nights to test a mod. Level 2 is operators, and players in a world with commands on:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:command}}
```

The player may be in the Nether, where `Holder::Level` is the Nether. So the command leaves a note in `asked`, and
the overworld's next tick carries it out. A level without players or forced chunks doesn't tick, so that can be when someone comes
back. `feedback` answers the player right away.

Every line goes through one function, which also covers players who don't have the mod and its language file:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:text}}
```

## 8. Test the rule

The rule of step 1 needs no game, so its tests need no fake one:

```rust,ignore
{{#include ../../examples/blood-moon/src/lib.rs:tests}}
```

For code that does call the host, use [`FakeHost`](12-testing.md).

## 9. Play it

Build and install it as in [Lesson 4](04-wasm-mod.md), open a world with commands on, and run:

```text
/time set night
/bloodmoon start
```

The sky turns red in five seconds. Try a bed, then `/bloodmoon stop`.

## Make it yours

- Give the moon's monsters better loot with `living_drops`.
- Raise more monsters at once with the level's mob caps.
- Let players choose how red the sky gets, with a [setting](10-settings.md).

## Key ideas

- Write the rule as plain Rust first; the hooks around it stay short and the rule is easy to test.
- The server owns the state. A synced level attachment saves it and brings it to every client.
- Hooks with a read-only host read a copy that a tick keeps up to date.
- Run a command's work where its state lives, not where the player stands.

## Next

- [Lesson 13: Check and publish your mod](13-publish.md): share what you made.
- [Hooks and the Host](../concepts/hooks-and-the-host.md): which hooks run where, and what each host can do.
