# Level sounds

Implement `play_level_sound_at_position` or `play_level_sound_at_entity` to edit
or cancel a level sound before it is broadcast (server) or played (client).
Match the hook's `HostSide` to distinguish the requests; the event's sound,
source, volume and pitch describe that side's request, and original volume and
pitch remain available after edits. Returning `Flow::Cancel` suppresses that
request. A server cancellation sends no packet, so there is no client request.

Incoming sound packets, including `/playsound`, ask the client level hooks.
An entity-sound packet stays bound to its emitter. UI clicks, engine-local
sounds and `ClientHost::play_local_sound` do not ask these level hooks; the
sound engine's `play_sound` hook remains a separate, later interception point.

Client-predicted level sounds and `LocalPlayer.playSound` use those same hooks.
Canceling their sound does not cancel the player action or undo a predicted
block change. A local player's ordinary sound is an `AtEntity` request but
plays at the requested position; only a genuinely entity-bound sound
(such as a goat horn) follows its emitter after playback starts.

Server mods broadcast a level sound with `LevelRef::play_sound(host, sound, at, source, volume, pitch)`.
To leave one player out, use `LevelRef::play_sound_except(host, sound, at, source, volume, pitch, except)`:
passing `Some(player)` as `except` matches vanilla's `Level.playSound(except, ...)` and leaves that
player's client out (for example, when their own client already predicted the sound); a fake player
has no client and leaves no one out, while a stale handle queues nothing and returns `false`. Pass
`None` to broadcast to every nearby player.

| Client route | Level event | Vanilla call being represented |
| --- | --- | --- |
| Placement confirmation, predicted doors/buttons/levers | AtPosition | `BlockItem.place`, block `useWithoutItem` → `Level.playSound` |
| Waxing, tool transforms, bucket use | AtPosition | `HoneycombItem.useOn`, tool `useOn`, `BucketItem` → `Level.playSound` |
| Game-event arrow hit (Players), pufferfish sting (Neutral), elder-guardian curse (Hostile) | AtPosition | `ClientPacketListener.handleGameEvent` → `Level.playSound` |
| Own steps, swimming, splash, amethyst chime, honey slide, fall | AtEntity | `Entity`/`LivingEntity` → virtual `LocalPlayer.playSound` |
| Own hurt/death, bundle menu clicks, consume effects | AtEntity | `LivingEntity`, `BundleItem`, `Consumable` → `LocalPlayer.playSound` |
| Player-bound sounds, including the local goat horn | AtEntity | `Level.playSound(except, entity, ...)` |
| Block-breaking/level-event effects, explosions, pickup packets | None | Client-level `playLocalSound` or direct sound manager playback |
| Dragon/fang/sniffer local effects, ticking ambience, UI | None | Entity-local effects, sound instances or widgets, not `playSeededSound` |

## A private sound at a position

A puzzle mod can ring a bell at a hidden door for just the player who found a
clue. `PlayerRef::play_sound_at` works from native and Wasm server mods.

```rust,ignore
fn hint(
    host: &mut dyn mod_api::ServerHost,
    player: mod_api::PlayerRef,
    door: [f64; 3],
) -> Result<(), mod_api::PlayerSoundRefusal> {
    player.play_sound_at(host, "minecraft:block.bell.use", mod_api::SoundSource::Blocks,
                         door, 1.0, 1.0)
}
```

Use `player.play_sound` for a cue at the listener's feet. Both calls address
one player. The server sends the cue even at a distance, and the client applies
its usual attenuation and volume settings. A sound inside a transaction waits
for the outermost commit and is dropped if the listener is no longer available.

`Unavailable` means the player cannot be reached. `InvalidParameters` covers
malformed identifiers, names longer than 32,767 characters, positions outside
the sound packet's range, and negative or non-finite volume or pitch.
`UnknownEvent` means the server's registry lacks that `minecraft:` event. Custom events travel by name.

## Engine playback and live parameters

`play_sound` also observes transient playback updates. `event.starting` is true for a
new sound or loop replay and false for a live playback update. `event.instance` identifies the same engine-local
instance across those calls. At an update only volume and pitch edits apply;
`None` stops playback. Invalid edited volume (negative or non-finite) or pitch
(non-positive or non-finite) refuses that refresh. Updates do not replay the sound,
resolve a different source, or modify the instance's stored settings.

## Sound seeds

Vanilla's `Level.playSound` draws a seed from `soundSeedGenerator` and then
forwards it to `playSeededSound`. Server mods that need the same two-step flow
— for example, drawing a seed before deciding whether to broadcast a sound —
can split the call into:

- `level.next_sound_seed(host)` to draw the next seed from the server's
  sound-seed stream without playing anything;
- `level.play_seeded_sound(host, sound, at, source, volume, pitch, except, seed)`
  to play a positional sound with that seed and an optional excluded player;
- `entity.play_seeded_bound_sound(host, sound, source, volume, pitch, except, seed)`
  to play an entity-bound sound with that seed and an optional excluded player.

Seeded playback sends the supplied seed directly without advancing the
sound-seed stream, while unseeded `play_sound` / `play_bound_sound` and
`next_sound_seed` each advance it by one draw. Horizon currently shares one
server-wide sound-seed stream across levels, where vanilla draws from each
level's own generator.

## Block break sounds

Implement a client `BlockPart::play_break_sound` to play a custom break sound through `ClientHost`
or suppress vanilla's break sound when a block breaks (corresponding to NeoForge's
`IClientBlockExtensions.playBreakSound`). It fires on both level event 2001 and client-predicted
breaks, only on the client window (never on the server thread and never for air). Return
`Flow::Cancel` to skip the vanilla break sound; destroy particles are unaffected.

## Sounds of viewed levels

A client mod that shows another level, as Immersive Portals shows a portal's far side, hears it
through `viewed_level_sound`, a client-only Horizon hook with no NeoForge counterpart. The server
sends a level's sounds to a client that views it, from `horizon:levels` revision 3: only to one
whose chunks of that level hold the sound's chunk, and whose area there has its centre chunk within
the sound's broadcast distance plus 16 blocks. The engine plays none of them by itself. The hook
gets the viewed level's handle, the sound, its source, its position in that level, its volume,
pitch and seed, and `play_at`, which starts as `None`:

```rust,ignore
fn viewed_level_sound(&self, _: &mut dyn ClientHost, e: &mut ViewedLevelSoundEvent) {
    // Through the nearest portal: where it opens in the player's level, and quieter with distance.
    if let Some((opening, distance)) = self.portal_towards(e.level, e.position) {
        *e.play_at = Some(opening);
        e.volume = (e.volume - distance as f32 / 16.0).max(0.0);
    }
}
```

Left `None`, the sound is not played. Set, it plays at that position in the player's level as a
sound packet of that level plays (no distance delay), with the volume and pitch the listeners left
and the server's seed. A `play_at` that is not finite, or a volume or pitch that is not finite and at
least 0, plays nothing. Which portal and how loud are the mod's to decide. Sounds of the player's own
level never ask this hook. A sound bound to an entity of a viewed level comes with that entity's
position there, is sent only while the client tracks the entity there, and plays at `play_at`
without following it. With no listener a viewed sound costs one check.
