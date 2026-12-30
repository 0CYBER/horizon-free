# Lesson 5: Hooks, events and hosts

In this lesson you learn the shape every code mod has: a **hook** is one moment in the game — a tick, a block
broken, a player joining. Your mod implements the hooks it needs as methods of `mod_api::Hooks`, and the game
calls each subscribed mod with the moment's **event** and a **host**, its typed view of the game.

## The four kinds of hook

What a hook's return value means depends on its kind:

| Kind | Meaning | Return |
| --- | --- | --- |
| **Listen** | A notice: every subscribed mod is called. | nothing |
| **Cancellable** | The mod may stop the game's action. | `Flow::Cancel` stops it and skips later mods; `Flow::Continue` lets it run |
| **Replacement** | The first mod to answer wins. | `Option`: the first `Some` is used |
| **Collection** | Every mod adds to a list in the event. | nothing; the list is a field of the event |

The event is a generated struct named after the hook, in CamelCase plus `Event`. A number or `bool` a mod may
change is a plain field, written back once every mod has run, even after a `Cancel`; anything else a mod may
change, a game struct or a list, is a `&mut` field. One event goes through every mod, so each sees the changes
made before it.

## Cancel a moment

This mod makes `minecraft:stone` unbreakable. It listens to `break_block` and cancels the moment for positions
it protects:

```rust,ignore
#[mod_api::horizon_mod]
impl Hooks for Protection {
    // Runs before mods at the default priority, 0; higher runs first.
    #[listener(priority = 100)]
    fn break_block(&self, host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
        if self.protected(host, event.pos) { Flow::Cancel } else { Flow::Continue }
    }
}
```

## Order between mods

Mods run in dependency order: a mod after the mods it depends on. A hook method may carry
`#[listener(priority = <i32>, receive_cancelled, packets = [...])]`, all optional:

- mods run by descending `priority` (0 when omitted), then in dependency order;
- with `receive_cancelled`, the mod is called even after an earlier mod cancels the event, and can read and
  clear `event.cancelled`. It compiles only on a hook a mod may cancel.
- on a `client_packet_body` listener, native and wasm mods can select packet type ids with
  `packets = ["minecraft:ping", "player_position"]`. A single string also works. Omit `packets`
  for every body or use `[]` for none. This leaves `client_packet` listeners independent.
- on a native `serverbound_packet_body` listener, `packets` selects the packet type ids the listener hears
  (`minecraft:sign_update`, or `sign_update`); omitted means every play packet. Wasm mods cannot use it.
  Selection does not change order, edits or cancellation, and `serverbound_packet` listeners stay independent.

Every cancellable hook's event has a `cancelled` field: a mod without `receive_cancelled` always sees `false`,
because it is not called once the event is cancelled. A mod that receives cancelled events and sets the field
back to `false` lets the game's behaviour run. `#[listener]` is for a mod's hooks only; a Part is called for its
own object, in no order.

## Hosts are typed by side

- Server hooks receive a `ServerHost`, client hooks a `ClientHost`; a hook that fires on both sides receives a
  `HostSide` to match on. A call on the wrong side does not compile.
- Handles in the event (a player, an entity, a level) have their own methods: reads take the host, writes take a
  server host.
- Hook methods take `&self` and require `Send + Sync`. One mod instance serves both the window's game and the
  server-thread game, so two hooks of the same mod can run at the same time: keep mutable state behind interior
  mutability, and hold no lock across a host call that can fire a hook of yours.
- A few hooks run on other threads (the mesher, skin and worldgen workers); their docs say so. They get no
  `Host` that writes, or none at all.

## The crate shape

```rust,ignore
use mod_api::{self, Hooks};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    // The hooks this mod needs.
}
```

The marked impl must be at the crate root. If the build reports "cannot find function `hooks`", the marked impl
is in a submodule.

## Key ideas

- A hook is a moment; four kinds decide what returning from it means.
- `Flow::Cancel` stops the game's action; priority and `receive_cancelled` order the mods.
- The host is typed by side, the event by the moment.

## Next

- [Lesson 6: Parts: behaviour for one object](06-parts.md) — a moment that belongs to one block, item or entity
  type.
- [Hooks and the Host](../concepts/hooks-and-the-host.md) — dispatch, shared state and the level hosts.
- [Writing hooks](../start/writing-hooks.md) — the crate root, the hook factory, events and hosts.
- [The mod API reference](../reference/api.md) — every hook's exact signature.
