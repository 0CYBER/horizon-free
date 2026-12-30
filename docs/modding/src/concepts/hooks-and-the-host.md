# Hooks and the Host

A **hook** is one moment in the game: a tick, a block broken, a player joining. Your mod implements the hooks it
needs as methods of `mod_api::Hooks`, and the game calls each subscribed mod with the moment's **event** and a
**host**, its typed view of the game. A moment that belongs to one object is a method of a [Part](parts.md)
instead, called only for the objects your mod attached it to.

![The game calls every mod that implements a hook, and a Part only for its own objects. Both receive an event and
reach the game through the Host, its handles, capabilities and attachments.](../images/hooks-parts.svg)

## Dispatch

Mods run in order of their listener priority, highest first, then in dependency order: a mod after the mods it
depends on. When a mod cancels an event, the mods after it are skipped, unless they receive cancelled events
([Listener priority and cancellation](#listener-priority-and-cancellation)).

What a hook's return value means depends on its kind:

- **Listen** hooks are notices: every subscribed mod is called.
- **Cancellable** hooks return `Flow`: `Flow::Cancel` stops the game's action and skips later mods.
- **Replacement** hooks return an `Option`: the first mod to answer `Some` wins.
- **Collection** hooks call every mod, each adding to a list in the event.

A hook with no receiver gets no `Host`.

## Explosion membership

`explosion_detonate` version 3 gives listeners the priming player's UUID in
`tnt_owner` for TNT with a known player owner. All other blasts pass `None`.
The event exposes mutable `blocks` and `entities` lists
before an explosion applies its effects. The initial entity query excludes the
exploding source. Remove entries to spare them, or add live handles to make them
eligible; additions still obey normal distance, exposure and immunity checks.
Stale or invalid handles are dropped and repeated IDs are visited once. A mod
can explicitly add a valid source handle back; per-kind immunity still applies.

The final list controls membership, not global effect ordering. Its order is
used for ordinary storage targets. Crystals/dragon and players retain their
earlier separate passes, while frames and other decorations run last in storage
order. Block positions are shuffled before destruction. An empty entity list
spares direct entity effects, not indirect consequences of destroying support
blocks. With no subscriber the game does not build a target list.

## Server level lifetime

Keep per-level state from `level_load` until `level_unload`. Once opened, the Overworld, Nether and
End stay open until the server stops or the level is explicitly reset. When the last player leaves,
unticketed chunks can unload, but a return does not fire another `level_load` or restart the level's
random stream. Use `chunk_unload` to release per-chunk state.

For level hooks and `LevelRef` random access, use this rule in place of the 300-tick limit in the
hook notes: **only extra levels close for idleness**, never the Nether or End. For the difference
between an idle close and an explicit unload, see [runtime levels](../how-to/world/runtime-levels.md).

## Saving and game events

To save from inside a hook, use `level.request_save(host)` so the save runs at the next settled
start-of-tick boundary. A synchronous `save-all` while an entity pass or held-out row is borrowed
fails with vanilla's `commands.save.failed` feedback and a failed command result, without saving.

To emit a vibration-producing game event, use `level.game_event(host, event, at, context)`.
`GameEventContext` carries an optional source entity and affected block state; see
[game events with context](../how-to/world/game-events.md) for listener semantics and refusals.

## Listener priority and cancellation

`#[listener]` on a hook method sets both, as NeoForge's `EventPriority` and `receiveCanceled` do. Two mods, each
its own crate:

```rust,ignore
#[mod_api::horizon_mod]
impl Hooks for Protection {
    // Runs before mods at the default priority, 0; higher runs first.
    #[listener(priority = 100)]
    fn break_block(&self, host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
        if self.protected(host, event.pos) { Flow::Cancel } else { Flow::Continue }
    }
}

#[mod_api::horizon_mod]
impl Hooks for Override {
    // Receives cancelled events and may clear cancellation.
    #[listener(priority = -100, receive_cancelled)]
    fn break_block(&self, host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
        if event.cancelled && self.allowed(host, event.pos) {
            event.cancelled = false;
        }
        Flow::Continue
    }
}
```

`priority` is an `i32`, 0 when omitted; mods of equal priority keep dependency order. Each hook's order is fixed once, when the mods are
installed. Every cancellable hook's event has a `cancelled` field: a mod without `receive_cancelled` always sees
`false`, since it is not called once the event is cancelled. A mod that receives cancelled events and sets it back to
`false` lets the game's behaviour run, and the mods after it are told again. An event the game hands over already
cancelled reaches only mods that receive cancelled events. `receive_cancelled` on a hook without a cancel does not
compile, and `#[listener]` is for a mod's hooks only: a part is called for its own thing, in no order.
A `client_packet_body` listener can select the packet types it hears with `packets = ["minecraft:ping"]`
or `packets = "ping"`. Native mods can also select `serverbound_packet_body` types such as
`sign_update`. Omitting `packets` selects every packet. The separate `client_packet` and
`serverbound_packet` listeners stay independent.

A mod that records what happened (a block log, an audit) listens last, `#[listener(priority = i32::MIN)]`, without
`receive_cancelled`: it is then told only of what every other mod let through, with their rewrites made, such as the
chat line `server_chat` sends or the lines `sign_changed` writes. A moment after the change, where one exists, is
safer still: `block_changed_by` for blocks, `armor_stand_manipulated` for an armor stand's items, `player_leaving` for
a player who is still in the world.

A mod's bulk edit (`edit_blocks`) is heard once it is done, one `block_changed_by` per change in the order the
changes were written: a position written twice is heard twice, and the second change's `old` is the first one's `new`.
Only the edit's final blocks can be read then (the host reads the world as it is), so a log keeps the states the events
carry rather than reading back intermediate ones.

Native and wasm mods use the same listener ordering and cancellation rules. Wasm subscription records carry the hook name, signed priority, and receive-cancelled flag through the shared-memory Wire boundary at load time. The event's `cancelled` field crosses with its other writable fields.

## Who an event is about

Newer hooks carry a handle (`EntityRef`, `LivingRef`, `PlayerRef`). Older ones carry an id, and the common ones among
them turn it into a handle: `event.player_ref(host)` for a player, `event.entity_ref(host)` for an entity.

```rust,ignore
fn living_death(&self, host: &mut dyn ServerHost, event: &mut LivingDeathEvent<'_>) -> Flow {
    let Some(entity) = event.entity_ref(host) else { return Flow::Continue };
    // …
}
```

Both answer `None` once the player or entity is gone, and `player_ref` also for a fake player. Ask inside the hook: an entity id can name another entity later, so
a mod that needs it afterwards keeps the handle, not the event. For an event without them, use `host.player(uuid)` or
`host.entity(id)`; a `LevelHost` has neither.

## Events and shared state

Each hook method takes its host, where it has one, and one event:

```rust,ignore
fn living_incoming_damage(
    &self,
    _level: &mut dyn LevelRandomHost,
    event: &mut LivingIncomingDamageEvent<'_>,
) -> Flow {
    if event.kind == "minecraft:pig" {
        let halved = event.container.new_damage() * 0.5;
        event.container.set_new_damage(halved);
    }
    Flow::Continue
}
```

The event is a generated struct named after the catalog hook, in CamelCase plus `Event`, with
the hook point's arguments as public fields: values as values and borrowed ones as references (`event.kind`). A
number or `bool` a mod may change is a plain field, written back once every mod has run, even after a `Cancel`;
anything else a mod may change, a game struct or a list, is a `&mut` field. A cancellation or replacement is
the return value; a collection hook's list is a field (`event.lines`). One event goes through every mod, so each
sees the changes before it. To exercise dispatch behavior, use the hook's dispatch function
([Testing a mod](testing.md)).

To change a hit by a factor rather than an amount, call `event.container.scale_original(factor)`. It multiplies the original and the new damage, leaves the reductions already taken alone, and returns `Err(ScaleRefusal::NotFinite)` or `Err(ScaleRefusal::Negative)` for a factor it refuses, with nothing changed.

The generator validates edited stack-list outputs inside each listener's owning scope. A refused stack
output retains the immediately preceding accepted value, not the event's initial value. Scalar
outputs and cancellation still commit; later listeners see the accepted stacks and run independently
under the usual cancellation rules. Each refused output logs one warning naming the mod, hook,
output and conversion error. This policy is identical for native and wasm listeners.

Hook methods take `&self` and require `Send + Sync`. The process-wide mod list is installed once, like mixin module statics. One mod instance serves both
the window's game and the server-thread game, so two hooks of the same mod can run at the same time, and a
`thread_local!` holds another value on each thread. A hook can also fire again inside
the same mod: for example, `LevelRef::set_block` fires `block_changed`, so hold no lock across a host call that can
fire a hook of yours. Mods keep mutable
state with interior mutability so these calls can share the instance safely. Data-load
hooks can run on any loading thread; item default changes must be identical on every side.

A few hooks do not run on the thread that ticks the world, and their docs say so. The mesher asks the
`SectionGeometry`, colour resolver, tint source and face sprite picker a mod registers (`add_section_geometry`,
`register_color_resolvers`, `register_block_tint_sources`, `register_face_sprite_pickers`) on its worker threads, and a
`SkinProcessor` (`register_skin_processors`) runs on the skin download workers. The worldgen Part methods
(`alter_ground`, `mirror`, `rotate`,
`on_tree_grow`) run on the worldgen worker threads as well as the server thread, and `block_entity_update_tag` runs on
another thread for a saved chunk sent past the view distance. These get no `Host` that writes, or none at all, so
keep no mutable state in them that another thread could reach. The worldgen Part methods' `WorldgenHost` reads the
server's registries, mod settings, `state_with_property` and `block_in_tag` (`BlockState.is(TagKey)` over the merged
block tags of its last resource load, the ones `LevelHost::block_in_tag` reads), so a plant's `may_place_on_v2` can
pick its ground by tag as vanilla's plants do.

`Hooks` contains global hooks. Scoped hooks belong to `BlockPart`, `BlockEntityPart`,
`ItemPart`, `MenuPart` or `FluidPart` and run for the registered object.

## Level hosts

`Host` itself has the registry lookups that need no level: `block_state_id(name)`, `block_state_string(state)`,
`block_state_default(block)`, and `block_state_nbt(state)` with `block_state_from_nbt(&nbt)`, which write and read a
state's saved NBT (`Name` and `Properties`, or a chunk palette's `id`/`properties`, read tolerantly as vanilla's
reader is: missing properties default and unknown ones are ignored).

Level hooks use access-specific hosts rather than `Host`. `LevelHost` provides
`block_state` through `LevelAccess::block_state`, client-side detection and
`state_with_property`. `state_string(state)` serializes the full name and properties, or returns `None`
for an unknown state; `min_y()` and `height()` read the level's build range. `state_block(state)` and
`state_property(state, key)` are the same registry lookup split into its two cheap parts: the block a
state belongs to, and one of its properties (a machine's `facing`), without serializing the whole
state string first — useful from a hook that only gets a `LevelHost` (`block_signal`,
`is_signal_source`) and wants to answer from its own blockstate. It also reads light and loaded state, through the game's own queries:
`brightness(LightLayer::Block | Sky, pos)` (`getBrightness`, the stored 0 to 15),
`raw_brightness(pos, sky_darken)` (`getRawBrightness`, which `CropBlock.randomTick` asks with 0)
and `is_loaded(pos)` (`Level.isLoaded`: inside the build height and in a loaded chunk),
`is_raining_at(pos)` (`Level.isRainingAt`, false where `pos` is not loaded) and `enabled_features()`
(`LevelReader.enabledFeatures`, a borrowed `FeatureFlags<'_>`). These queries do not allocate.
None of them loads a chunk. Light above the build height reads as full sky and below it as
none, and a chunk that isn't loaded reads as the game's query does (full sky, no block light),
so check `is_loaded` first. It also answers tag and fluid questions without a `Host`: `block_in_tag(block_key, tag)`,
`fluid_state(pos)` (`getFluidState`, `None` where the block read is),
`state_fluid_state(state)` and `fluid_in_tag(fluid_name, tag)`. Fluid reads return `FluidState` with a
`FluidKey`, amount, falling flag and engine-derived source flag; `is_empty()` and `is_source()` report
those states without a registry lookup. `block_state_id(name)` parses a block and properties, and `block_state_default(block)` gives a block's default state, as on `Host`; both return `None` for invalid input or unavailable context.

For [tag reads](registry-keys.md#item-values-and-tag-names), resolve a `TagKey` with `host.tags().key(&id)`.
Use `lookup_items`, `lookup_blocks` or `lookup_fluids` to distinguish an unavailable snapshot,
a missing tag and a bound list (possibly empty). `items`, `blocks` and `fluids` still give an
empty list for a missing tag. Before the first tag update, list and membership reads return
`None`. On a client, typed lookups for data pack tags return `Unavailable` until the server
supplies that registry. The first applied tag update also makes locally generated
`horizon:class/*` block tags readable, even if the server has yet to send block tags.
The `tags_updated` notice announces each applied update.
`default_components_bound` precedes `tags_updated` after item defaults are published and readable.
Both notices carry `TagsUpdateCause`: `ServerDataLoad { reload }` for the server's initial data
load or reload, and `ClientPacketReceived { integrated_server }` for a client's applied tags.
`should_update_static_data()` is true on the server and a remote client, but false on an
integrated client, whose server already updated the shared static data. Installing client tags
announces the bound defaults; it does not rebind those defaults.

`LevelHost` also carries redstone signal reads (`try_signal`, `try_direct_signal`, `try_direct_signal_to`, `try_best_neighbor_signal`, `try_has_neighbor_signal`) and `collision_shape(pos)`. The existing `LevelTicksHost` signal methods keep their non-optional results. Each `try_` signal read returns `Option`: `Some` on hosts that carry the simulation's ticks (placement, survival, tick, and shape-update hooks) and `None` where the callback's level has no signal view. `collision_shape(pos)` returns the block-local collision boxes at `pos` (empty for no collision; `None` for unloaded positions or outside the build height, without loading a chunk).

`LevelHost` also provides `block_entity_data_at(pos)`: it reads the current block entity at a position as saved data without identity metadata, the same shape as `block_entity_data(entity)`. It returns `None` when no block entity is there, its chunk is not loaded, or the view cannot read one. This is the read to use from a hook that knows a position without an entity handle, such as `analog_output`.

`LevelHost` has no random access: a draw from a read-only hook inside a level write would shift the level's random sequence away from vanilla's order. A hook that may draw is given a `LevelRandomHost`.
`LevelRandomHost::with_random` draws from the level on the side running the hook.
On the server it advances the same stream as `LevelRef::with_random`. On the client
it advances the stream used by client effects and local sounds, even in single player.
Client draws never advance the server's stream, so don't assume both sides draw the
same value when predicting movement.

`LevelRandomHost` provides vanilla's `Level.random` so
mod draws come in vanilla's order. Damage listeners (`living_incoming_damage`, `living_damage_pre`, `living_damage_post`) can call `level.hit()` on their `LevelRandomHost` to borrow a `HitHost` with read-only live views of the victim (`HitHost::victim`) and causing entity (`HitHost::causing`) as `LivingView`s, plus read-only access to their attachments via `view.holder()` (writes refuse with `AttachmentError::ReadOnlyHolder`). On wasm, `level.hit()` returns `None`: live bodies cannot cross the guest boundary. On a server, `level.hit_mut()` lends the same `HitHost` for writing in these hooks and `living_shield_block`: push an entity or set its velocity or invulnerable time, add or remove an effect, play a sound, send particles. They are queued, also when the hook cancels the hit: the hurt entity's own velocity and invulnerable time change before the hit goes on, the rest once it is over. `LevelTicksHost` adds scheduling through
`schedule_block_tick` and `schedule_fluid_tick`, while
`LevelWriteHost` adds random access, `set_block`, `set_block_property`, `play_sound` and
`send_particles` and `level_event` (`levelEvent`, queued in order with the write's own events)
and `explode` (a queued `Level.explode`, going off when the write's events play).
In a native `BlockPart::tick_block` callback, call `level.game_time()` on the
`LevelWriteHost` passed to the callback. It returns `Some(tick)` in game ticks
since the world started, using the same clock as the scheduler. It returns
`None` if a host has no level clock. This callback host read is native-only.

The level host of `living_incoming_damage` (a `LevelRandomHost`) also answers `hit_entity()` for the entity the hit is about: a read-only
`HitEntity` snapshot of its id, position (`Entity.position`), health and maximum health
(`LivingEntity.getHealth`/`getMaxHealth`), absorption hearts and whether it is alive. The hurt entity
is in the middle of its own tick and the level does not own it, so the hook cannot take an entity or
victim handle for it. The snapshot is read in the same tick, where `living_incoming_damage` runs, so a
listener can decide the hit on the victim's own state without queueing it to a later tick: to scale
the damage by its health fraction, read `hit_entity()`, then change `event.container` as usual.
Only that hook reads it, and only for its call in progress: `hit_entity()` is `None` in every other hook,
the other damage hooks (`living_damage_pre`, `living_damage_post`, `living_knockback` and the rest)
included.

Outside a write, a `LevelRef` plays level events, and their global form for every player on the server
([Playing level events](../how-to/world/level-events.md)).
`set_block(pos, state, flags)` is `Level.setBlock` on a whole state, as `LevelRef::set_block` takes it: it
removes the old block's block entity and creates the new block's in the write (`LevelChunk.setBlockState`), runs
the neighbour and shape updates `flags` ask for, and queues the write's level events in order. A mod block entity
it creates starts with the data the `block_entity` hook gives, which is fired in the write and receives the level
(`LevelSide`, read-only: vanilla's `newBlockEntity` gets no level), as the `Host`'s `native_set_block` fires it. It returns true when the block
changed, and false off an authoritative server, for a position that is not loaded or outside the build height,
an invalid state, or the state the block already has. It never loads a chunk. The game owns
the tick queue; mods do not pass it back to these helpers.

## Drawing

Frame drawing through `DrawContext`, `BlockEntityDrawContext` and `WorldDrawContext` stays
in `mod_api`. Raw GPU access is native-only, unstable and outside that API, in
`mod_render::render` (`horizon-mod-render`). Replace its frame functions with native HEAD mixins compiled against the prebuilt game.
`render_needs` collects requests; `world_drawn` runs before the hand and HUD, and
`hand_drawn` runs after the hand, on the render thread. Use API draw contexts for API-typed drawing.
