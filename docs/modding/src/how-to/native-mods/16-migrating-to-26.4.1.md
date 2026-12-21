# Migrating a native mod from 26.3 to 26.4.1

A native mod is built against one exact game build ([The native route](../../concepts/native-route.md#it-is-tied-to-one-game-build)),
so moving from the 26.3 builds to 26.4.1 means rebuilding it against a build of the new game. This page lists the
mod API changes that make a 26.3-era mod fail to build, with the old code, the new code and why each changed.
A trial build of all 289 native mods in the registry against 26.4.1 failed on these. The count after each heading
is the number of mods that hit it.

Each change below also has a note in the game's `crates/horizon-mod-vocab/changes/` folder, and
`cargo horizon-mod update --horizon <commit>` prints what moving the pin breaks in your own mod, line by line, and
then moves the pin.

A mod with a `[[native.bridge]]`, `[[native.module]]` or `[[native.state]]` table is made for exactly one build.
`update` prints no changes for it and `fits` says it doesn't apply (exit status 2). Compare the builds with
`cargo horizon-mod sdk diff <old> <new>`, reread the game code your tables name, and build through the launcher.

## Checklist

1. Before you change the pin, run `cargo horizon-mod fits --build <commit>` ([Checking a mod against a build](14-checking-a-mod-against-a-build.md)).
   Once the manifest names the new build, `fits` has nothing left to compare. It is conservative: a mod it says
   does not fit may still compile, but is left out of the launcher's build until you publish a version with the
   new pin.
2. Move the pin: set `game = "26.4.1"` and set `horizon` and `mixins` to the commits of the build you target
   ([The `[native]` table](../../concepts/native-route.md#the-native-table)), or run
   `cargo horizon-mod update --horizon <commit>` to see what breaks while it moves the pin.
3. Fix the errors below, then rebuild with `cargo horizon-mod build`. A mod with a `[[native.mixin]]` row cannot
   be built that way: use the launcher's **Build** or `horizon-launcher native-build path/to/mod --trust-native-code`
   ([Building](../../concepts/native-route.md#building)).

A mod that hits none of these only needs step 1 and a rebuild.

## Structs you build field by field gained fields

`ModContainer` and `ModEnergyBuffer` (45 and 28 mods), and `Screen` (3 mods), are built with a struct literal, so a
new field is a compile error. All three derive `Default`.

**What changed.** `ModContainer`, `ModFluidTanks` and `ModEnergyBuffer` gained `facing: Option<String>`, the
block-state property their faces turn with, so a machine's sides follow its `FACING`
(#24778, commit `69cc7bae8da`). `Screen` gained `armor_x`,
`armor_y`, `offhand_x` and `offhand_y`, which place the player's armour and off-hand slots when a menu type opts in
with `player_equipment: true` (#22698, `d1b73e155e1`).

Old:

```rust
ModEnergyBuffer { capacity, max_insert, max_extract, insert_faces, extract_faces }
```

New. `facing: None` keeps the faces fixed to the world, as in 26.3. To make them follow the block, name its
direction property and write the faces for the block facing north.

```rust
ModEnergyBuffer {
    capacity, max_insert, max_extract, insert_faces, extract_faces,
    facing: None,
}
// A ModContainer literal keeps its fields and adds the new one the same way. `..Default::default()` fills
// only the fields you leave out, so it is for a field you added, never a replacement for slots or menu:
ModContainer { slots, faces, inputs, outputs, menu, ..Default::default() }
```

`ModFluidTanks` also gained `facing` and `filters`. It is `#[non_exhaustive]`, so a mod already builds it from
`Default::default()` and assigns fields, and keeps compiling.

## Screen slots are `ScreenSlot` (34 mods)

**What changed.** A slot in `Screen.slots` is now `Option<ScreenSlot>`, not `Option<[f32; 2]>`. It pairs the position
with an optional GUI sprite id drawn when the slot is empty, as vanilla's `Slot.getNoItemIcon` does (#22888,
`11daf645242`). `screen_draw_v2` also gives `event.pos`, the open block's position.

Old:

```rust
slots: vec![Some([8.0, 18.0]), Some([26.0, 18.0]), None],
```

New:

```rust
slots: vec![
    Some(ScreenSlot { position: [8.0, 18.0], no_item_icon: None }),
    Some(ScreenSlot { position: [26.0, 18.0], no_item_icon: Some("minecraft:container/slot/helmet".into()) }),
    None,
],
```

Add `..Default::default()` to your `Screen` literal for the four new position fields.

## `PlacementContext` has no `yaw`, `pitch` or `sneaking` (26, 7 and 2 mods)

**What changed.** A placement no longer always comes from a player. A dispenser or a falling block used to be given
invented look angles, so a mod could not tell a player looking south from a south-facing dispenser. The three flat
fields became `PlacementContext::source`, a `PlacementSource`: `Player { yaw, pitch, sneaking }` or
`Directional { direction }` (#22758, `e0de22f8684`; `BlockPart::state_for_placement` is now version 2).

Old:

```rust
fn state_for_placement(&self, host: &dyn LevelHost, event: &mut StateForPlacementEvent) -> Option<Option<BlockState>> {
    let (yaw, sneaking) = (event.context.yaw, event.context.sneaking);
    // ...
}
```

New. `PlacementSource` is `#[non_exhaustive]`, so a `match` needs a wildcard arm. A mod that built a
`PlacementContext` for a dry run uses `PlacementContext::new` for a player and `PlacementContext::directional` for a
placer without one.

```rust
fn state_for_placement(&self, host: &dyn LevelHost, event: &mut StateForPlacementEvent) -> Option<Option<BlockState>> {
    let (yaw, sneaking) = match event.context.source {
        PlacementSource::Player { yaw, sneaking, .. } => (yaw, sneaking),
        // A dispenser or similar: it has a direction, and no look angles or sneaking.
        PlacementSource::Directional { direction } => return self.facing_for(host, direction),
        _ => return None,
    };
    // ...
}
```

`PlacementSource::Player { pitch, .. }` gives the old `pitch`. Return `None` to keep the game's own state.

## `BlockPart::neighbor_changed` takes a `LevelWriteHost` (13 mods)

**What changed.** The host widened from `&mut dyn LevelTicksHost` to `&mut dyn LevelWriteHost`, so a part can write
blocks, play sounds and send particles inside `neighborChanged` without scheduling a tick (#22134, `0cc77e3c042`;
hook version 3). `LevelWriteHost` extends `LevelTicksHost`, so the calls you already make still work.

Old:

```rust
fn neighbor_changed(&self, level: &mut dyn LevelTicksHost, event: &mut NeighborChangedEvent) { /* ... */ }
```

New:

```rust
fn neighbor_changed(&self, level: &mut dyn LevelWriteHost, event: &mut NeighborChangedEvent) { /* ... */ }
```

## Block capability providers take a read-only host and an offer (12 and 4 mods)

**What changed.** `Registrar::block_capability` and `Registrar::block_entity_capability` (and their
`_before_game` forms) used to take a closure that built the handler. They now take a closure that inspects a
read-only `&dyn LevelHost` and calls `offer.offer(...)` to provide a handler lazily. That lets
`LevelHost::has_item_capability(pos, side)` ask whether a block offers a handler without building one or loading
chunks (#22861, `9e0f4b12e58`). The closure that builds the handler is the old closure: it gets the same
`&mut dyn ServerHost` and `BlockSide`.

- `block_capability`: 4 arguments became 6. Old `(host, at, state, block_entity)`, new
  `(host, pos, side, state, block_entity, offer)`.
- `block_entity_capability`: 2 arguments became 4. Old `(host, at)`, new `(host, pos, side, offer)`.

Old:

```rust
r.block_entity_capability(&ITEMS, &press, |host, at| Some(Box::new(PressItems::new(host, at))));
r.block_capability(&ENERGY, &cable, |host, at, state, entity| {
    entity.map(|_| Box::new(CableEnergy::new(host, at, state)))
});
```

New. Move the old body into `offer.offer(|host, at| ...)`; it returns the handler itself, not an `Option`, so
return early without calling `offer` where you used to return `None`.

```rust
r.block_entity_capability(&ITEMS, &press, |_, _, _, offer| {
    offer.offer(|host, at| Box::new(PressItems::new(host, at)));
});
r.block_capability(&ENERGY, &cable, |_, _, _, state, entity, offer| {
    if entity.is_some() {
        offer.offer(move |host, at| Box::new(CableEnergy::new(host, at, state)));
    }
});
```

The outer closure sees the world through the read-only `LevelHost`; only the builder closure gets the
`ServerHost`. Use `pos`, `side` and `state` for the decision, and copy what the builder needs into it with `move`.

## `ItemPart::use_animation` takes `&dyn Host` (6 mods)

**What changed.** The hook now runs on both sides with a read-only `&dyn Host`, so `ItemStack::use_animation(host)`
can consult it on the server and the client (#22879, `5cc439ccf0f`; hook version 2).

Old:

```rust
fn use_animation(&self, host: &dyn ClientHost, event: &mut UseAnimationEvent<'_>) { /* ... */ }
```

New:

```rust
fn use_animation(&self, host: &dyn Host, event: &mut UseAnimationEvent<'_>) { /* ... */ }
```

A body that used a `ClientHost`-only call must drop it or read the same value from `Host`. `ClientHost` extends
`Host`, so only the signature matters for the calls both have.

## `living_breathe` is server-side with a mutable host (1 mod)

**What changed.** The hook moved from the loop `context` and a flat id, type name and air pair to the owning
`&mut dyn ServerHost` and a `LivingRef`. A listener reads the entity's air through the host and can inspect
equipment and blocks and edit items, with its writes and answers applied in one transaction (#22776,
`a345373788c`; hook version 3). Because the host is `&mut`, the old `&dyn LoopContext` does not match.
`LivingBreatheEvent` lost its lifetime parameter, so `LivingBreatheEvent<'_>` is an error
("struct takes 0 lifetime arguments").

Old:

```rust
fn living_breathe(&self, _: &dyn LoopContext, event: &mut LivingBreatheEvent<'_>) {
    if event.kind == "minecraft:zombie" { event.can_breathe = true; }
}
```

New:

```rust
fn living_breathe(&self, host: &mut dyn ServerHost, event: &mut LivingBreatheEvent) {
    let entity = event.entity.entity();
    let air = entity.air_supply(host);
    let max_air = entity.max_air_supply(host);
    // `event.entity.id()` is the old numeric `entity`. The old `kind` string is the entity's type key:
    let is_zombie = host
        .entity_kind(event.entity.entity())
        .is_some_and(|key| host.entity_type_key_id(key) == "minecraft:zombie");
    if is_zombie {
        event.can_breathe = true;
    }
}
```

`can_breathe`, `consume` and `refill` are still set on the event. Implement `living_breathe` in your `Hooks`
impl as above. A named hook is a `Hooks` method, and the manifest schema rejects a `hook_version` key.
