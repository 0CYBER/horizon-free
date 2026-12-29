# Client effects and tooltips

Use client services to edit tooltips, draw extra camera views and change local sound output. See the [API reference](../../reference/api.md) for the generated signatures.

## Reading the tooltip preference

Read `ClientHost::gui_options().advanced_item_tooltips` for the current
`advancedItemTooltips` preference (F3+H). The snapshot reflects the current client
setting on native and wasm; request a new snapshot after a toggle. This is separate
from the advanced flag supplied to an individual tooltip request.

## Adding tooltip lines

Use `ItemPart::tooltip` for an attached item's own lines at the vanilla
`Item.appendHoverText` position, after the name and before component lines.
Use `Hooks::item_tooltip` for NeoForge's global `ItemTooltipEvent` moment: it
receives every item's finished tooltip, including the parts' earlier lines,
component lines and advanced information. No attached part is needed for a
global listener, so this is also how a mod edits vanilla or other mods' tooltips.
The global event supplies the stack, display settings, player IDs, and the
request's `advanced` and `creative` flags on native and wasm alike.
Vanilla enchantment descriptions, including those on enchanted books, retain
their root `TextContent::Translatable { key, .. }`. Match that key (for example,
`enchantment.minecraft.sharpness`), not the displayed name, level, or color.

To restrict a tooltip edit to the enchanting table, read the live topmost
screen from the hook's `&dyn ClientHost`:

```rust,ignore
let enchanting_table_is_open = host.current_screen().is_some_and(|screen| {
    screen.id == "inventory" && screen.menu.as_deref() == Some("minecraft:enchantment")
});
```

A chest and the player's inventory also report `inventory`, but with a
different or absent menu type. If a dialog or prompt covers the enchanting
table, the query reports the covering screen instead. Normal play returns
`None`. The query works on native and Wasm without subscribing to screen hooks.

## Drawing a second world camera

Native internals mods can request extra world cameras through `world_views` and
consume their textures in `world_view_drawn`. These are raw renderer callbacks, not
portable API callbacks: wasm mods cannot use them. Construct a `WorldView` with a
stable ID, camera, yaw, pitch, field of view and pixel size, and push it to the
`WorldViews` the hook hands you. The hook is asked once a frame. Up to eight
views with distinct IDs are taken, with sides limited to 4096 pixels and the
device limit, and 4 x 4096 x 4096 pixels in all. `push` refuses any other view
with a `WorldViewRefusal` naming it and the reason, and logs each refusal once.
Each view culls the world with its own frustum, and the player's view keeps its
own culling. Entities and block entities are built for what the camera or any
view sees; entity occlusion culling (the `entityCulling` setting) proves an entity
hidden from the player's camera only, so it is off for a frame with views, and an
entity behind a hill from the player still reaches a view that sees it. These
callbacks have no Wire form.

For a view seen in another view, such as a portal seen through a portal, push the
outer view first and add `with_parent(outer_id)` to the inner one. Views nest up to
depth 5; depth 6 is refused. The inner view is drawn first, so in the outer view's
`world_view_drawn` its picture is this frame's: draw it into the outer view's
target there. `WorldViewDrawn` carries each view's `parent` and `nesting_depth`.

For a view through a portal, add `with_clip_plane([x, y, z, d])`: nothing behind
that world-space plane is drawn, and the camera must be behind it. In such a view
an entity wins the depth test against terrain up to 1/1024 of its distance in
front of it (about 1 block at 1024 blocks). For a mirror,
give the camera reflected through it and add `with_mirror()`: the picture is
flipped left to right, with face culling flipped to match, so the same faces are
culled as in an unmirrored view. A clip plane with a zero normal, a value that is
not finite, or the camera in front of it refuses the view.

A view draws the player's level unless it names another with
`with_level(Some(level))`, a `LevelRef` from `host.level(dimension)`; `None` is the
player's level, and so is a handle naming it. Viewed levels are not drawn yet: a view
of any other level (one the server keeps open for viewing, a handle from an earlier
epoch, a level closed or never open) is refused as `WorldViewRefusalReason::Level`
and logged once. The handle is resolved once a frame, so a stale one is refused from
the next frame on.

Use `world_view_drawn` to copy a still to your own buffer or draw into the supplied
target with its encoder. Copy a picture you need to preserve: targets are reused
while requested and retired when absent. Views draw before `world_drawn`, where
you can composite their pictures into the player's frame. Extra cameras increase
rendering work and do not include particles, weather, hands or shader-pack passes.
Extra views also omit the sun, moon, stars, clouds and block outline. Translucent
terrain uses the player camera's sorting. See the generated `world_views` hook notes
for the rendering contract.

Views draw the player's own level for now. The other levels a server opens for the
client (viewed levels) are meshed only while a view names one, after the player's own
level's work and on one worker at a time, and their meshes stay 5 seconds after no view
names the level. Once views of a viewed level are drawn, such a view draws the sections
meshed so far and nothing where a section is not meshed yet.

## Matching the frame's sky and light

A pass in `world_drawn` that draws its own picture (a map, a hologram, a view's
composite) can sit in the frame's light with `WorldDrawn::look` (`WorldLook`): the
fog's colour and distances as the terrain mixes them, unit world directions to the
sun, the moon and the body lighting the frame, `sunAngle`, the sky, ambient and block
light colours, the sunrise glow, star brightness, under water and water's fog colour,
and night vision. With a shader pack on, the directions follow the pack's
`sunPathRotation` and `shader_pack` is set: the pack's own sky, fog, lighting and
tonemap are its shader code and are already in `color`, so copy from `color` to match
them exactly, and use `look` for what the pack's uniforms were built from.

## Muffling sounds

`ClientHost::muffle_sounds(amount, lowpass, ticks, exempt)` temporarily muffles the sound output, for example to accompany ringing ears after a nearby blast:

- `amount`, from 0 to 1, is the fraction of every sound's volume taken away.
- `lowpass`, from 0 to 1, dulls the output, from untouched to a 300 Hz low-pass.
- Both effects start at full strength and fade linearly over `ticks` client ticks. The fade waits while the game is paused.
- The sound events in `exempt` remain clear, including ones already playing. Use this for the mod's ringing sound. Other sounds already playing, music and interface clicks are muffled too.

A new call replaces the current muffle; `ticks` of 0 ends it immediately. The effect belongs to the sound output, so every splitscreen player hears it. The call refuses an amount or strength outside 0 to 1, more than 64 exempt events, or an exempt event that is not a namespaced sound ID, without changing the output. Server code cannot call this client-only service.

Play the accompanying sound through `ClientHost::play_local_sound` with a `SoundPlay`.

For interface sounds, `SoundPlay::ui(id)` plays at the listener without distance attenuation, at volume and
pitch `1.0`. To match an ordinary vanilla button click, use
`SoundPlay::ui("minecraft:ui.button.click").with_volume(0.25)`.

## Per-sound filters and shared reverbs

`SoundPlay::effects` (`SoundEffects`, defaulting to `SoundEffects::NONE`) lets a client mod shape an individual sound's gain, direct filtering, and sends to three shared reverb buses. Set it through `SoundPlay::with_effects` (for `play_local_sound`) or by editing `sound.effects` in `Hooks::play_sound`.

Every range is inclusive at both ends, and cutoffs are in hertz independent of the output's sample rate:

| Field | Range | Off / open |
| --- | --- | --- |
| `gain` | `0.0..=1.0` | `1.0` (unchanged) |
| `direct` | `0.0..=1.0` | `1.0` (full direct sound) |
| `lowpass` | `20.0..=20_000.0` Hz | `20_000.0` (open) |
| `highpass` | `0.0..=20_000.0` Hz | `0.0` (off) |
| `room`, `hall`, `cavern` | `0.0..=1.0` | `0.0` (no send) |
| `reverb_lowpass` | `20.0..=20_000.0` Hz | `20_000.0` (open) |

- `SoundEffects::valid` refuses NaN, infinities, and out-of-range values without clamping. Invalid effects refuse a `play_local_sound` or `play_sound` start, or stop the channel on a live refresh.
- Inside the mixer, direct-sound filter cutoffs are capped at `0.49` × the output sample rate.
- The first output buffer uses the starting effects, even if an edit arrives before playback. Live edits (`starting == false` in `play_sound`) glide across one output buffer. Ticking sounds refresh periodically. Changing a category's volume also refreshes matching non-ticking sounds, so the hook can change their effects or stop them with an invalid edit.
- `sound_play` can change volume and pitch or cancel playback. To edit effects, use `sound.effects` in `Hooks::play_sound`.
- Reverb can ring out after an individual sound stops. Changing levels or reloading resources clears that player's tails without cutting off other splitscreen players.
- When `effects == SoundEffects::NONE`, the sound runs through the unchanged plain mixing path.

The three shared reverb buses are fixed eight-line feedback delay networks whose tails are muffled with the world while `muffle_sounds` is active:

| Bus | 60 dB decay | Damping |
| --- | --- | --- |
| `room` | 0.6 s | 7000 Hz |
| `hall` | 1.8 s | 4500 Hz |
| `cavern` | 4.0 s | 3000 Hz |

## Playing your own samples

`ClientHost::play_local_pcm(&sound, samples, rate, channels, start, after)` plays audio the mod decoded or made
itself, such as an emote's song, a recorded clip or a synthesised tune, for this player only:

- `samples` is signed 16-bit PCM, interleaved, with `channels` (1 or 2) samples to a frame at `rate` frames a
  second (8000 to 192000). The host copies them during the call.
- Playback begins `start` frames in, so a player who joins a song already under way hears it from the right
  place.
- `sound` is a `SoundPlay`, as for `play_local_sound`: its source's volume slider, volume, pitch, position,
  attenuation and looping apply, and the sound pauses with the game. Its event is not loaded. It names the
  play for `play_sound` hooks and `muffle_sounds` exemptions, and its subtitle shows if the resources have one.

The returned `SoundRef` works as `play_local_sound`'s does (`state`, `stop`, `fade`). `SoundRef::set_position`
moves a playing sound from the next audio update, so a song played at its player can follow them. Keep the
handle while the song plays and move it from a tick hook (`dancer_position` stands for however the mod finds
the player):

```rust
static SONG: std::sync::Mutex<Option<mod_api::SoundRef>> = std::sync::Mutex::new(None);

// When the emote starts: 48 kHz mono, joined 2.5 seconds in.
let play = mod_api::SoundPlay::at("mymod:emote.song", mod_api::SoundSource::Players, dancer_position(&*host));
*SONG.lock().unwrap() = host.play_local_pcm(&play, &pcm, 48_000, 1, 120_000, 0);

// Each client tick, while it plays:
fn client_tick_post(&self, host: &mut dyn mod_api::ClientHost, _: &mut mod_api::ClientTickPostEvent) {
    let mut song = SONG.lock().unwrap();
    if let Some(sound) = *song {
        // false once the song is over: let the handle go.
        if !sound.set_position(&*host, dancer_position(&*host)) {
            *song = None;
        }
    }
}
```

The call returns `None` and plays nothing for an empty clip, a `start` past its end, a rate or channel count
out of range, or more than 28 800 000 samples (ten minutes of mono at 48 kHz). Server code cannot call it.

## A 360-degree capture of the world

`ClientHost::panorama(PanoramaRequest::equirect("night/view.png", 1024))` looks all the way round from the player's eye and writes the result to `screenshots/panorama/night/view.png` in the game folder. The renderer draws six 90-degree cube faces as world views, one on each of six frames, into a target that is never shown, so the player sees no change and no frame stalls. The picture holds the world only: no HUD, hand, open screen, chat or overlay, and no mod GUI draw. `PanoramaFormat::Cube` writes six files instead, `view_south.png` to `view_down.png`. The call returns a ticket; poll `panorama_status(ticket)` for `Pending`, `Done(files)` or `Failed(reason)` (the last eight finished tickets are kept). It runs only while Agent Control is on and refuses, naming why, with `PanoramaRefusal::AgentControlOff`, `NoRenderer` (`--headless`), `NoWorld` (the title screen), `Busy` (one capture at a time), `Size` (16 to 4096 pixels a face) or `Path` (not a plain relative name).

## Showing another time or weather

`sky_environment` lets a client mod show the local player another time of day or weather, for example noon
while building, a clear sky for a recording, or night on a server where it is day. It is asked whenever the
frame reads the sky, with the frame's `partial` tick and the values the frame would draw:

| `SkyEnvironmentEvent` field | Meaning |
| --- | --- |
| `partial` | Ticks past the last tick, from 0 to 1 |
| `day_time` | The level's time of day (or PvP & HUD's view time); write it to show another |
| `rain` | The rain level from 0 to 1; write it to show more or less rain |
| `thunder` | The thunder level from 0 to 1; write it to show more or less thunder |

Only the picture follows: the sun, moon and stars, the sky's and fog's colour, the sky's light, clouds, and
falling rain or snow. The level's own clock and weather, gameplay (crops, mobs, beds) and the server keep
theirs, and nothing is sent. Rain and thunder count only in a dimension with weather. A level that is not finite
keeps the level's value, and the others are clamped to 0..=1. The hook may run more than once a frame, so
give the same answer each time. Only a client of a world (single player's included) asks it, never the game
that ticks the world. NeoForge has no counterpart; Java mods change `ClientLevel` with a mixin.

## Replacing the weather effects

`tick_weather_effects` fires once per client tick before vanilla's per-tick weather effects (`ClientLevel.tickWeatherEffects`): rain splash particles around the camera, smoke where rain hits lava, magma blocks and lit campfires, and the ambient rain sound. It supplies the active `dimension`, `game_time`, `camera` position and `rain` level, and runs even when `rain` is `0.0` or Horizon's Weather option is off so a mod can drive its own weather. Return `Flow::Cancel` to skip vanilla's splash scan, particles and ambient rain sound for that tick (leaving the rain sound timer unchanged), and spawn replacement particles with `ClientHost::add_particle` or sounds with `ClientHost::play_local_sound`. The rain and snow columns drawn each frame are not affected; cancel `render_weather` for those.

`render_weather` fires once a frame before vanilla's rain and snow columns are built (`WeatherEffectRenderer.render`) in a level that can have weather. It supplies the active `dimension`, `camera` position, frame `partial` tick and `rain` level, and also runs when dry or with Horizon's Weather option off. Return `Flow::Cancel` to skip the columns for that frame and draw your own precipitation, for example with `submit_custom_geometry`.

## Replacing footstep sounds

`entity_footstep` fires before the client plays a footstep for an entity (today the local player's own
steps). The event names the `entity` and its `kind`, the block `pos` and `state` it steps on, the `sound`,
`volume` and `pitch` the game is about to play (the block sound type's step with `sound_type` answers and
vanilla's step volume factor applied), and the `muffled`, `sneaking` and `swimming` flags. Set `cancelled` to
drop the vanilla step and play your own with `ClientHost::play_local_sound`, or leave it alone and play an
extra layer. The amethyst chime and the swim and splash sounds are not affected. NeoForge has no counterpart.

## Adding effects to a vanilla level event

`client_level_event` fires once for each level event the client plays (`LevelEventHandler.levelEvent`), before the
game's own sound and particles for it, which still play. The event names vanilla's numeric `LevelEvent` id (2001 a
block destroyed, with `data` the block state id; 2002 splash and 2007 instant-effect splash potions; 2004 a spawner's burst;
1500 a composter filling; 1501 lava fizzing; 2009 a sponge's steam; 1505 bone meal), the block `pos` and the event's
`data`. Add particles with `ClientHost::add_particle` or sounds with `ClientHost::play_local_sound`. It covers the
events in single player (the integrated server sends them like any server) and on a remote server; global
events (the end portal opening) and block events (a chest lid's open count) are not covered. NeoForge has no
counterpart.

## Fading or hiding the camera overlays

`camera_overlay_pre` is asked before each overlay `Hud.extractCameraOverlays` draws: `Vignette`, `Equipment` (a worn
item's `camera_overlay`, such as the carved pumpkin's blur), `PowderSnow`, `Portal` and `Spyglass`. `texture` says what
it draws. Change `alpha` (0 to 1) to fade it, or cancel the hook to leave it out. To draw your own in its place, use a
HUD layer registered below `minecraft:crosshair`. The block, water and fire overlays are
`extract_block_screen_effect`'s, and the nausea swirl is `nausea_distortion_pre`'s.

## Fading or cancelling Nausea's spin and swirl

`nausea_distortion_pre` is asked about `NauseaDistortion::Spin` (the level turning and stretching) and
`NauseaDistortion::Overlay` (the green swirl, at Distortion Effects below 100% and with no portal overlay showing).
Lower `strength` (0 to 1) to fade a part, or cancel the hook to leave it out. The player's options and the status effect
stay, and a nether portal still spins the view as strongly as the portal is.

## Rebuilding a section overlay

When the quads your `SectionGeometry` adds change without a block edit, first
publish the new data for the meshing workers. Then, from a client hook with a
mutable `ClientHost` such as `client_tick_post`, request just the affected meshes.
The calls work on native and Wasm. A renderer's worker callback has no host.

```rust,ignore
// One section at block origin [-16, 64, 0]. Use true to include its neighbours.
let marked = host.remesh_section([-1, 4, 0], false);

// For a moving overlay, clear its old footprint and draw its new one.
fn moved(host: &mut dyn ClientHost) -> Result<u64, LevelWriteError> {
    let old = host.remesh_sections([-16, 64, 0], [-1, 79, 15])?;
    let new = host.remesh_sections([0, 64, 0], [15, 79, 15])?;
    Ok(old + new)
}
```

A section coordinate is the block coordinate shifted right by four, including
for negatives. Blocks -16 through -1 are in section -1. With neighbours, a
loaded centre also marks the sections touching its faces, edges and corners.
A missing centre marks nothing. A box includes both corners and skips missing
chunks and heights outside the dimension. A minimum above its maximum on
any axis marks nothing.

Both calls return `Result<u64, LevelWriteError>`. The count is newly marked
sections, so overlapping requests can return `Ok(0)`. Work follows normal
render distance, lighting and worker limits. A change during a build gets a
new pass. Neither call loads chunks, changes blocks or refreshes the global
visibility and biome tables. Without a current client level or outside the
world phase the answer is `Err(LevelWriteError::Unavailable)`. On a level with
repeating terrain, all copies share a mesh and count once. A custom chunk alias
can implement `ChunkAlias::intersects_chunk_box` for large boxes. Without this
method, you can still request up to 4,096 chunk columns at once. The client
also checks larger boxes when it can bound the work by the number of loaded
columns or by a repeating pattern. Otherwise it returns the same error and
leaves every section untouched.

## Drawing a different block

`ClientHost::client_set_block(pos, state)` draws `state` where the server has another block, for this
client only (a ghost block), and `client_reset_block(pos)` draws the server's block again. Only the
picture changes, unless the mod also asks for [targeting](#clicking-through-ghost-blocks):

| Shows the ghost | Keeps the server's block |
| --- | --- |
| The terrain, with its neighbours' culled faces, ambient occlusion and connected textures, in every renderer (shader packs, their shadows and ray tracing too) | Collision, movement, raycasts, the crosshair and the block outline |
| The model a chest, sign, bed, banner or head draws, without data: closed, blank, plain | Block reads by mods, predicted places and breaks, block entities and what they draw beside their block (a campfire's food, a beacon's beam) |
| What is hidden behind blocks: caves, entities and particles | The world's light, rain, maps, far terrain and the terrain kept on disk |
| | Particles, sounds, breaking cracks, entity shadows and the view from inside a block |

A ghost changes nothing about the world's light: a ghost torch lights no blocks, though a shader pack or
ray tracing that finds its own light sources finds it. One that lets light through where the server's
block does not (air over stone) is drawn with the light around the hole falling in, so the faces it
uncovers are not black.

The server has the last word: its next update at the position ends the ghost, even one that repeats the
block or a piston it moves there, and so do the player's own place or break there, the column being sent again or unloaded, and a
login, respawn or change of level. Set it again from `client_block_changed` or `client_chunk_load` to
keep it. Both calls return `false` when nothing was done: `client_set_block` without a server
connection, for a position that is not loaded or a state the client does not know, `client_reset_block`
where there is no ghost.

### Clicking through ghost blocks

`ClientHost::client_set_block_targeting(pos, true)` has the local player's crosshair read the ghost at
`pos` in place of the server's block, so a mod can hide a block and let the player click what is behind
it. `false` goes back. It is asked per ghost: a new ghost starts without it, and the mark ends with the
ghost. Setting another state where a marked ghost is changes that ghost, which stays marked. An air
ghost lets the look pass through; another state is picked by its own outline shape.

| Reads a marked ghost | Reads the server's block |
| --- | --- |
| The crosshair and the block outline, so what attacking, using and pick block aim at | Movement and collision |
| Which entities are in view: one behind a marked air ghost can be picked, attacked and used | Block reads and clips by mods, and the state the mod crosshair target reports |
| | Buckets, bottles, boats, spawn eggs and a brush's strokes (they trace their own ray), the F3 targeted block |

Only the pick changes. The click goes to the server's block at the picked position, with the usual
packet and prediction, and the server checks reach as always. A marked ghost of another state (a button
drawn over air) is picked, but the click acts on what the server has there; where that is air or a
fluid, attacking it is a miss.

A server answers a use of a block by sending that block and the one against the face used again. When a
ghost stands against the face you clicked, that ends it, even if the server's block there has not
changed (so `client_block_changed` stays silent). Set the ghost and the mark again to keep it; doing
both every tick is enough:

```rust,ignore
// In `client_tick_post`, for each block the mod hides.
if let Some(air) = host.block_state_id("minecraft:air")
    && host.client_set_block(pos, air)
{
    host.client_set_block_targeting(pos, true);
}
```

## Skipping or changing the totem animation

`item_activation` is asked once before the item activation animation starts: the item that flies up to the screen
when a totem of undying saves the player (`GameRenderer.displayItemActivation`). `event.stack` is the item the game
would show; change it to show another one, or cancel the hook to skip the animation. The totem's particles, sound and
rumble still happen. `ClientHost::show_item_activation(stack)` plays the animation with any item, as Java mods do with
`GameRenderer.displayItemActivation`; that call is not asked through `item_activation`.

```rust,ignore
fn item_activation(&self, _: &dyn ClientHost, event: &mut ItemActivationEvent<'_>) -> Flow {
    Flow::Cancel // no totem animation
}
```

## Pausing and stopping sounds by source

`ClientHost::sound_source_pause(source, paused)` pauses every sound of one `SoundSource` (`true`) or resumes them (`false`), for example to pause the game's music while a mod's own player runs:

- The pause lasts until the source is resumed. The game's own pause and unpause, and a level change, leave a paused source paused.
- The pause belongs to the client, not to the mod that asked for it. Every mod shares it and nothing counts the pauses: if two mods pause the music, the first one to resume it resumes it for both.
- A sound of a paused source that starts meanwhile starts paused if it is streamed (music discs are) or looping, and so does any sound of `SoundSource::Music`, streamed or not. Paused music therefore keeps its track, and the music manager starts no other. A track that starts paused shows no Now Playing toast. On resume each sound plays on from where it was, and one that started while paused plays from its start.
- Any other sound of a paused source doesn't start at all, as vanilla skips a sound whose volume is zero (music aside): a block breaking, a raindrop, a note block, or a mod's own one-shot from `play_local_sound`, whose `SoundRef` then reads `Stopped`. A paused sound keeps its channel until the resume, and channels are limited: held raindrops on a paused `SoundSource::Weather` would take them all within a minute, and then no sound of any source could start.
- Only sounds played on that source are affected: `SoundSource::Master` pauses the sounds played on master, not every sound.
- `SoundRef::state` reads a paused sound as `Playing`.

`ClientHost::sound_source_stop(source)` stops every sound of the source, paused ones included, as `/stopsound @s <source>` does. A delayed sound that hasn't started yet is left alone. Stopping `SoundSource::Music` skips the current track: the music manager waits its usual delay, 5 seconds with Music Frequency set to Constant, and starts the next one.

Both calls take `&self`, so any client hook can make them. They apply at the next audio update (once a client tick), before the `play_local_sound` plays asked for in the same tick: a sound played right after a stop of its source keeps playing, and one played on a paused source starts paused or not at all, as above. They act on this client's sounds; in splitscreen that is the calling player's, and the music is the first player's. Both return `false` on a server.

## The glowing outline's width

`entity_outline_radius(radius)` is asked once a frame in which glowing outlines are drawn. `radius` comes in as 2, the
`Radius` of vanilla's `entity_outline_box_blur`. Set it from 0 to 8: 1 is a thinner outline than
vanilla's and 8 a wide one. At 0 the edge is not spread and is left so faint it can hardly be seen. Anything else keeps
2. It applies to every outline on screen: which entities glow and their colours are `entity_outline`'s.
A resource pack that replaces the `entity_outline` chain keeps the pack's own radius.

```rust,ignore
fn entity_outline_radius(&self, _: &dyn ClientHost, event: &mut EntityOutlineRadiusEvent) {
    event.radius = 1.0; // thinner, for crowded rooms
}
```
