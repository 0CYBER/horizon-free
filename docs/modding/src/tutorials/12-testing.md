# Lesson 12: Test your mod with FakeHost

Test a mod without the game: enable the `testing` feature on your `horizon-mod-api` test dependency, then use
`testing::with_mods` to install a mods list and `testing::FakeHost` as the game.

## Turn the feature on for tests only

A native mod asks for the feature in its root crate's `[dev-dependencies]`, beside the plain `[dependencies]`
line, so only `cargo test` turns it on:

```toml
[dependencies]
horizon-mod-api = { path = ".horizon/sdk/api/crates/horizon-mod-api" }

[dev-dependencies]
horizon-mod-api = { path = ".horizon/sdk/api/crates/horizon-mod-api", features = ["testing"] }
```

`native-build` compiles the mod against the SDK's pinned features and never builds tests, so it accepts this
line. It refuses features asked for in `[dependencies]`, in a `[features]` table and in a local crate's
dependencies.

## Drive your hook with a fake game

`testing::FakeHost` is a server and client host built from one small fake per service: `registries` (item
reports, items with slots of their own, the loaded mods), `players` (who is online, their inventories by slot),
`level` (blocks, block entities with item slots, fluid tanks and energy storage, entities), `commands` and
`messages` (what ran and what was said), and `journal`, which keeps the players and the level on each
transaction and puts them back when it aborts. The fake has no client backend, so client handle writes refuse.

Set up the world through those fields, run your code with `&mut host`, then inspect the fakes. This example
moves three items between two containers:

```rust,ignore
use mod_api::testing::FakeHost;
use mod_api::prelude::ItemsHost;
use mod_api::{HostTransaction, ITEMS, ItemResource, ItemStack, ServerHost, move_resources};

let mut host = FakeHost::new();
let level = host.level.level();
host.level.block_entity([0, 64, 0]).with_items(1);
host.level.block_entity([1, 64, 0]).with_items(1);
let stone_id = mod_api::Identifier::parse("minecraft:stone").unwrap();
host.registries.resolve_items([stone_id.clone()]).unwrap();
let stone = ItemStack::new(host.item_key(&stone_id).unwrap(), 5).unwrap();
host.level.block_entity([0, 64, 0]).items.as_mut().unwrap().slots[0] = Some(stone);

let server: &mut dyn ServerHost = &mut host;
let from = level.capability(server, &ITEMS, [0, 64, 0], None).unwrap();
let into = level.capability(server, &ITEMS, [1, 64, 0], None).unwrap();
let moved = server.transaction(|host, tx| {
    move_resources(host, &from, &into, |_: &ItemResource| true, 3, tx)
});
assert_eq!(moved.ok(), Some(3));
let into = host.level.block_entity_at([1, 64, 0]).unwrap().items.as_ref().unwrap();
assert_eq!(into.count("minecraft:stone"), 3);
```

An unsupported host method panics with its name, so an unexpected call fails loudly. For a hook's dispatch
order and cancellation, install the mods list with `testing::with_mods` and call the hook's `dispatch_<hook>`
function to build the event as the game does. The full rules are in [Testing a mod](../concepts/testing.md).

## Key ideas

- `FakeHost` fakes each service a hook can reach, and journals transactions.
- Set up the world through the fakes, run your code, then assert on the fakes.
- `testing::with_mods` installs a mods list for dispatch tests.

## Next

- [Lesson 13: Check and publish your mod](13-publish.md) — the last steps.
- [Testing a mod](../concepts/testing.md) — `with_mods`, dispatch functions and writing your own double.
