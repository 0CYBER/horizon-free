# Horizon extras

Optional conveniences built into the client: fullbright, dynamic lights, your own name tag, hiding block-break particles, auto-reconnect,
Mouse Tweaks-style inventory controls, inventory sorting, a smooth chat and a music page.

Most extras start off. Chat message indicators are on, and a resource pack that replaces the vanilla
splashes also replaces modded splashes. Better Grass follows the resource pack by default.

Some options start on but only apply when you use their feature. These include smooth zoom,
zoom sensitivity adjustment, LOD zoom detail, clicks per second under keystrokes, splitscreen
player names, Mouse Tweaks wheel controls, hitbox eye and view lines, and HUD backgrounds and text shadows.

## Where they live

| Part | Code |
|---|---|
| Settings, parsing and saving | `crates/horizon-client-render/src/extras.rs` |
| FPS and click counters (for native mods) | `extras.rs` (pure logic, unit tested) |
| Dynamic lights: item glow, nearest sources | `crates/horizon-client-render/src/dynamic_light.rs` (unit tested), `game/interface/dynamic_lights.rs`, `terrain.wgsl` and `entity.wgsl` (`dynamic_block_light`) |
| HUD drawing (a native mod's minimap, corner stacking) | `crates/horizon-client/src/extras_hud.rs` |
| Minimap colours, tiles and image (for the Minimap native mod) | `crates/horizon-client-render/src/minimap.rs` |
| Reconnect policy and backoff | `crates/horizon-client/src/reconnect.rs`, a hook on the engine's connection lifecycle (`horizon_hooks`: `connecting`, `joined`, `left`, `ended`), registered in `game/interface/player_hooks.rs`; the engine shows and runs the attempt it plans (`last_server.rs`, `game/world/world_session.rs`); `game/interface/extras/reconnect.rs` hands it the setting |
| Game glue (input hooks, per-frame update) | `crates/horizon-client/src/game/interface/extras.rs`; each extra's own glue in a child module, `game/interface/extras/` |
| Mouse Tweaks-style controls, sort buttons | `extras/mods/inventory/src/tweaks.rs`, `extras/mods/inventory/src/sorting.rs` (the built-in `horizon_inventory` mod) |
| Sort order and its clicks | `extras/mods/inventory/src/plan.rs` (pure, unit tested) |
| The music page's rows, and the pools it filters | `options_ui.rs` (`Page::Music`), `crates/horizon-client/src/music.rs` (`track_groups`, `MusicManager::set_off`), `sound_events.rs` (`sound_except`) |
| The settings page | `options_ui.rs` (`Page::Extras`): **Options → Horizon Settings... → Extras...**; fullbright, dynamic lights and hiding block-break particles are on the graphics screen's Quality page instead (`graphics_ui.rs`, **Options → Video Settings...**) |

The settings are grouped by extra, under a header each, one to a row, and the strip
under the list says what the row in focus or under the pointer does. An
extra's own settings (its key, corner, size...) are greyed out while its switch
is off (`Item::parent`).

`game.rs` only gets one-line hooks (key, wheel, mouse, frame, HUD), so the
extras stay out of the way of other input and options work.

## Options storage

`horizon-extras.txt` beside `options.txt`, in the same `key:value` format as
`horizon-graphics.txt`. `options.txt` is untouched, so a vanilla client can share
the folder. Unknown or broken lines fall back to the defaults.

Extras' keys (the sort key) are Horizon settings stored in that file and bound on
the Extras page, not in vanilla's Key Binds screen: Horizon has no Horizon category
in Controls, and adding one would put a non-vanilla mapping into `options.txt`.

## The extras

### Spyglass look at the poles (`spyglassPolarLook`, default off)
- Looking up or down with a spyglass, the two axes of the look no longer cross the
  screen at the same rate: a small yaw turn of `d` degrees moves the picture sideways
  by about `d·cos(pitch)` and rolls it around the centre by `d·sin(pitch)` (exactly
  `atan2(sin d·cos p, cos d)`), so near the poles the picture barely moves sideways
  while the roll grows. Vanilla turns both axes at the same rate, which is why the
  horizontal look slows down as the pitch climbs.
- On, a scoped first-person yaw is multiplied by `1/cos(pitch)`
  (`spyglass_polar_look::yaw_scale`), which puts the sideways motion back; the pitch
  keeps vanilla's rate (`degrees_per_count`).
- The factor is held at 8×, so it stops growing at 82.8°: at the pole itself `1/cos`
  would be an infinity, and the roll the turn adds grows with the factor, so a bounded
  factor keeps that roll bounded too (still noticeably faster than at the horizon).
- Off — the default — the turn is vanilla's, bit for bit. The switch stays on this
  client; the server sees the turns it makes like any other turn. The maintainer
  decides whether vanilla's slow horizontal look near the poles should ever stop being
  the default.

### Chunk pregeneration (`pregen`, default off)
- Makes `/pregen` available in single-player and hosted LAN worlds, with the existing cheat and
  permission checks. It does not start generation: run `/pregen start` explicitly.
- Saved with the other Extras settings and applied immediately; no launch argument or restart is
  needed. `--pregen` still enables it for the whole run. Dedicated servers use their own property.
- Turning it off hides the command without cancelling an existing task; turn it on again to manage
  that task, or cancel it first. See [pregeneration](pregeneration.md).
- A Horizon crate, `horizon-pregen`, registered by `horizon-official`: its switch per splitscreen
  player, its line in `horizon-extras.txt` (same key) and its row in the Extras page's World group.
  The engine keeps the command and asks `horizon_hooks::Hooks::pregen_command` when a world opens
  and after a setting changes; the plain executable offers `/pregen` only with `--pregen`.

### Fullbright (`fullbright`, default off)
- Displays blocks and entities with a fully bright lightmap, including in dark caves.
- Turning it off restores the normal lightmap using the current brightness,
  time of day and effects. The brightness slider keeps its normal range.
- Held off on another's server (#3823): a multiplayer server or another player's LAN world draws the normal
  lightmap and the graphics screen hides the row, while the saved choice stays for the next world. Single
  player, a LAN host, a splitscreen seat in P1's world and a replay keep it (`fullbright_held`,
  `game/interface/options.rs`).
- Its own key, `key.fullbright` (Controls, unbound by default, saved in `horizon-extras.txt` as
  `fullbrightKey`), toggles it in play; client mods read and set it through the host's `fullbright` and
  `set_fullbright` (area `client_options`). Both change nothing while it is held off.

### Dynamic lights (`dynamicLights`, default off)
- A light source held by a player or mob (main or off hand), dropped as an item, or an entity on
  fire lights the blocks, entities and hand around it, as dynamic-light mods do. Not
  in vanilla; the idea is ported, not a mod's code (issue #814).
- An item glows like its block's default state (`getLightEmission`): torches 14, lanterns,
  glowstone, sea lanterns and jack o'lanterns 15, soul torches 10, a redstone torch 7; a lava bucket
  15. An entity on fire gives 15.
- Client-only, at render time: the light engine, meshes, saves and other players never see it.
  Each frame the game picks the 16 sources nearest the camera (within 96 blocks,
  `dynamic_light::select`); terrain.wgsl and entity.wgsl raise each vertex's block light to the
  source's level minus its distance in blocks when that is brighter, then light it through the
  lightmap as usual. The light doesn't stop at walls.
- Off: nothing is gathered and the shaders' loop runs zero times (the count is 0), so it costs
  nothing measurable (numbers in the pull request, #814).

<a id="moved-to-native-mods"></a>

### Moved to mods

**FPS Counter**, **Keystrokes** and **Zoom** are official WebAssembly mods in
horizon-rust/horizon-mods, alongside Coordinates HUD. Players install their current packages from the launcher's
Mods page; they do not require a local native build. The original Minimap and Recipes projects are legacy and
archived, with ports tracked in [horizon-mods#1214](https://github.com/horizon-rust/horizon-mods/issues/1214)
([official mods](modding/src/start/installing.md#horizons-own-mods)). The game keeps
the hook points they use (`crates/horizon-client/src/game/native_hooks/`), and `horizon-extras.txt` keeps the old
keys and `movedToMods`. A port reads its extra's old keys once through the mod API's `official_extra_settings`
(the keys of each mod id are `MOVED_KEYS` in `crates/horizon-client-render/src/extras.rs`). The Extras page keeps a **Zoom** row: the mod's switch and Settings button when
it is available, else a note saying to install it from the Mods page.

**Replay Studio**, the replay editor (the recordings browser, timeline, free camera and camera paths), is the
official Replay Studio mod (horizon-rust/horizon-mods#3482). The game keeps what it builds on: recording, `.mcpr`
playback, `/studio record|replay`, and the mod API for both ([recording](modding/src/how-to/client/recording.md),
[replay playback](modding/src/how-to/client/replay-playback.md)). A camera path the built-in editor saved stays in
its recording and opens in the mod.

The game retains minimap drawing hooks (`native_minimap` in `native_hooks/`, [Minimap support](modding/src/start/installing.md#horizons-own-mods)):
- a corner map (top right by default), square or round, small/medium/large, zoom 0.5 to 4 blocks per pixel, rotating
  with the player or north up, with the player arrow (vanilla's map decoration sprite);
- markers from `minimap_markers`: any listening mod pushes world positions, and the engine projects, clips, clamps
  and draws them over the image and under the arrow and the north letter;
- vanilla's `MapColor` per block, as map items use, with the map item's height shading and water-depth dithering;
- underground, in the Nether and under any roof, the floor around the player's height instead of the top block;
- one cached 16x16 tile per loaded chunk (packed map colour and height), filled nearest first and refreshed when
  blocks change within 0.3 ms a frame; the 128x128 image is recomposed only when the view moved or a tile changed, and
  uploaded into a dedicated atlas slot. With no mod showing a map, nothing runs.

### Own name tag (`ownNameTag`, default off)
- In third person (F5, either view), the player's own name shows above its head,
  as other players see it: the profile name in its team's prefix, suffix and
  colour, the below-name score under it within 10 blocks, faded and without the
  see-through copy while crouching. Vanilla never names the camera entity
  (`LivingEntityRenderer.shouldShowName`).
- Hidden in first person, while sleeping, in spectator mode, while invisible, and
  whenever the team's name tag visibility would hide it, exactly as the other
  players' tags (`game/interface/names.rs`, `own_name_tag`). Client-only: nothing is sent.
- A Horizon crate, `horizon-name-tag`, registered by `horizon-official`: its switch per
  splitscreen player, its line in `horizon-extras.txt` (same key) and its row in the Extras
  page's Third person group. The engine asks `horizon_hooks::Hooks::own_name_tag` each frame;
  the plain executable has no own name tag.

### Hide block-break particles (`hideBlockParticles`, default off)
- Hides the debris particles that burst from a block when it breaks
  (`ClientLevel.addDestroyBlockEffect`) and the crumbs off the face you mine
  (`addBreakingParticles`). Other particles (critical hits, smoke, rain...) are
  unchanged, and the block still breaks and drops as usual. Client-only:
  nothing is sent (`game.rs`, `destroy_particles` and `crack_particle`).

### Auto-reconnect (`autoReconnect`, default off)
- On the "Connection lost" screen after a multiplayer connection drops, a
  countdown "Reconnecting in N s" with a Cancel button, then a new connection
  to the same address.
- Backoff 5, 10, 20, 40, 60 s; at most 5 attempts, then it stops. The count
  only resets after staying connected for a minute, so a server that drops
  players at once never causes an endless loop.
- Never after a kick, a ban, a whitelist or version refusal, a duplicate login,
  an online-mode refusal (no account signed in), or a session refusal from the
  account's login (invalid session, banned from playing online, multiplayer
  disabled, the server failing to verify the username). Unreachable session
  servers, on either side, are retried with the same backoff.
- Online-mode servers: the retry joins with the account the game signed in
  with, held in memory for the whole run (`auth::current()`); nothing is
  written to disk.

### Keep channels for UI sounds (`uiSoundReserve`, default off)
- Positional sounds (a block breaking, a mob, an explosion) start only while at
  least 16 of the 247 static sound channels are free; sounds played to the
  listener (`relative`, or no attenuation: UI clicks, toasts) may take those 16.
  A flood of world sounds (a big explosion, `/fill … destroy`, a mod breaking
  hundreds of blocks at once) then can't stop the pause menu's clicks.
- Vanilla 26.4.1 gives all 247 to whatever starts first
  (`Library.acquireChannel` returns null once the pool is full); with the
  extra off Horizon does exactly that. Below 231 sounds at once nothing
  changes either way. Streaming sounds (music, records) are untouched
  (`sound_engine.rs`, `listener_reserve`). Client-only.

### macOS Shift hotbar scroll fix (`macosShiftHotbarScrollFix`, default off, macOS only)
- On macOS, holding Shift turns a vertical wheel scroll into a horizontal one
  with the same sign, and vanilla negates a horizontal-only scroll for the
  hotbar, so Shift plus the wheel runs backwards (MC-266429).
- On, while Shift is held on macOS, a horizontal-only wheel scroll keeps its
  sign for the hotbar and for the spectator menu, which reads the same wheel
  value in vanilla, so the slot changes in the direction scrolled.
- Off, the default, the wheel is vanilla's in every case. The switch is on
  Options, Controls, below vanilla's rows, and the choice is saved in
  `horizon-extras.txt`.

### Mouse Tweaks controls (`mouseTweaks`, default off; `mouseTweaksWheel`, default on)
In the player inventory, chest-like containers (chests, barrels, ender chests,
shulker boxes, hoppers, dispensers and droppers), furnaces (also blast furnaces
and smokers) and crafting tables, in singleplayer and on servers. Anvils,
enchanting tables, merchants, beacons, brewing stands, crafters and the other
workstations keep vanilla's controls:
- Right-drag holding a stack: one item goes into each slot entered, at once
  (slots holding another item, or full, are skipped).
- Left-drag holding a stack: each slot entered that holds the same item is
  gathered into the hand, when it all fits. This takes over only while
  vanilla's drag covers one slot, so a left-drag across empty slots still
  splits the stack as vanilla does.
- Shift + left-drag: every slot entered is quick-moved (with a stack in hand,
  only the slots of its item).
- The wheel over a slot, with an empty hand (`mouseTweaksWheel`): down moves
  one item where a Shift click would send it (vanilla's `quickMoveStack`: fuel
  to the fuel slot, a smeltable to the input, into the crafting grid, across a
  container, between hotbar and main inventory, an armour piece onto the
  player), up brings one of the same item from the other side.
- Nothing goes into a result slot. The wheel down over one takes one craft, or a
  furnace's whole output, to the inventory when it all fits (a result can't be
  split or put back); the wheel up over one does nothing, and it isn't a source
  for the wheel up elsewhere. A right-drag skips it, and a right press on it is
  vanilla's.

Every action is ordinary slot clicks (`ContainerClick` on a server), so a
vanilla server sees nothing unusual. With the extra off, the hooks return at
once and the screens click exactly as vanilla's (`tools/test_menu_click_parity.py`
and the container screen tests are unchanged).

### Sorting (`sort`, default off; `sortKey`, unbound)
- On every menu screen, by its slots' roles (`native_slot_roles`): a small
  button over the top right of its storage slots (chests, barrels, ender
  chests, shulker boxes, hoppers, dispensers, a mount's chest, a mod menu
  type's linked slots) and one right of the "Inventory" line (the main
  inventory; the hotbar is left alone), crafting tables and workstations
  included. The key, when bound on the Extras page, sorts the part under the
  cursor (the storage when over no slot).
- Partial stacks of one item merge, then the stacks go in creative tab order
  (the search tab's), then by name; full stacks before the partial one,
  empty slots last. It needs an empty hand.
- Done with ordinary left clicks planned by `inv_sort::plan`, so a vanilla
  server accepts it; a unit test replays the planned clicks through the menu
  engine on random chests.

### Smooth chat (`chatAnimation`, default off; `chatIndicator`, default on)
- A new chat line slides in from the left while it fades in over a quarter of
  a second (5 ticks, `INTRO_TICKS`/`INTRO_WIDTH` in `Chat::layout`), instead of
  appearing whole on the tick it arrives. Its background and its indicator bar
  move with it, and the fractional tick from `Game::clock` drives the motion, so
  it moves every frame and not 20 times a second.
- Only the unfocused chat (the HUD's) animates: with the chat screen open the
  history is drawn as vanilla draws it, so clicking a line lands on its text.
- **Message indicator** (`chatIndicator`) works independently of **Smooth chat**.
  Turning it off hides the coloured bar at the left of a line and keeps the message visible.

### Scroll wheel changes settings (`wheelCyclesListSettings`, default off)
- Off, as in vanilla, the wheel scrolls the list under the cursor, on every settings page, Video's
  included (`AbstractScrollArea.mouseScrolled`, `OptionsUi::wheel`, `GraphicsScreen::wheel_step`). Scrolling
  through a long page can't change an option that passes under the cursor (#5455, #9633). A cycle
  button outside a list, such as a world's Difficulty, still steps
  (`CycleButton.mouseScrolled`).
- On, the wheel over a button in a list changes the button's value too, and a button focused with
  the keyboard or a pad steps on the wheel wherever the cursor is. Client-only.

### Splitscreen (`splitscreen`, default off)

**Options → Horizon Settings... → Splitscreen...** turns local joining on or off at once.
In P1's single-player world, a controller P1 isn't using can press a button, then A to join
(or Y to play as P1, while P1 has no controller). The controller P1 plays with as the switch
changes stays P1's: **Give Up Pad** below hands it to a friend. With P1 on the keyboard and mouse
(the last press while playing, menus aside), one P1 used before asks to join like any other. Each
player picks an instance-local profile with its own options and saved progress. LB/RB on
the profile page move the view between shared positions, a new window or another monitor.
A joined player's **Splitscreen Settings** in the pause menu switches profiles in place;
Cancel keeps the current one. The switch is disabled while another player is joined; once
P1 is alone, turning it off restores the normal controller reader. Leaving it on while
alone keeps watching for joins without a compositor.

When Splitscreen is enabled, Play in the launcher also hands over its other signed-in
Microsoft accounts. They appear first in the profile picker, marked **(Microsoft)**, and
connect with their own sessions, skins and secure-chat keys. An account whose session is
unavailable appears as **(Offline)**: sign in again in the launcher and restart the game to
use it on an online-mode server. Launcher accounts cannot be forgotten from this page.

`HORIZON_SPLIT=N` remains a testing shortcut to enable it and add N-1 players.
The Setup map previews the monitors, windows and player views. Click a player (its name turns
yellow) and choose a window or monitor, or drag its tile onto a window, a place among another
window's players, or a monitor; then **Apply** to move the actual views. **Revert** and
**Done** discard unapplied moves. An emptied window closes only on Apply. A player joining or
leaving resets the draft so it cannot apply a move to the wrong seat. P1's pause-menu shortcut
opens Setup; another player's shortcut opens their profiles.

While a window has two or three players, a square at the bottom picks how they share it
(two: Auto, side by side, top and bottom; three: one wide on top, one tall on the left, side
by side); Apply saves it (`splitscreenTwo`, `splitscreenThree`). **Names** (top left,
`splitscreenNames`, on by default) keeps each player's name in the corner of their view; off,
it shows only for a moment when something changes. **Identify** makes every view say which
window it is in.

With a controller, A on a player's tile picks it up: left and right (or LB and RB) cycle where
it goes, the map showing it there, A drops it, B puts it back. **Give Up Pad** (top, while P1
has a controller in a world) frees P1's controller and offers it to join, for a friend to
press A; if nobody joins, the offer runs out, or it's declined, it drives P1 again. Disconnected
meanwhile, it is offered again if it comes back before the offer runs out, and drives P1 after (where
its id doesn't say it is that one, its first press does). With
P1's controllers turned off, a press on P1's own offers it the same way. A player whose controller
disconnected shows "(no controller)" on its tile; on Linux, when two of one model are away, neither
is known back by itself: A on one takes the player waiting longest. Other players' pause menus say **Leave** for disconnecting. `HORIZON_SPLIT_STATS=1` logs every 5 s where a frame's time
goes (each player's turn and render, the presents, the GPU wait) and each player's frame rate.
On a server P1 joined on this computer or its local network (a dedicated server, another
computer's LAN world: a loopback, private or link-local address, after the SRV redirect) the
others join the same server, each as its own profile. Anywhere else (a public server, even in
offline mode, or a friend's invite) an offline profile can't join: everyone who plays there owns
the game, so each player needs its own signed-in account. A name already on the server can't be
picked, and an online-mode server refuses offline profiles; both are said on the profile page
before it tries. A player the server turns away as it comes in picks again, told why; one kicked later
leaves; when P1 leaves the server, everyone does. The server's resource packs are asked once,
of P1: the others follow P1's answer.

### Music page (`musicPage`, default off; `musicOff`, none off by default)
- An extra like the rest: off, Music & Sounds is exactly vanilla's page and every
  pool plays as vanilla picks. On, it gains a **Music...** button.
- The page lists every track the loaded `sounds.json` can play
  (`SoundRegistry::tracks`): the built-in situations' own tracks first (menu,
  overworld, creative, underwater, the End, boss, credits), then the tracks only a
  biome's pool names, under **Overworld biomes** and **Nether biomes** (vanilla
  shares those between several biomes, so no heading claims one). A track a few
  pools share is listed once, from the first pool that names it, so every row has
  a pool its "play now" can use.
- **Left click** a track plays it now: it takes the music manager's slot (the track
  already playing stops), and the situation's own music waits until it ends.
- **On/Off** at the right of a row takes a track out of every pool it plays in, so
  a situation with all its tracks off plays nothing. Every track is on by default,
  so vanilla's random selection is unchanged; the off ones are `musicOff` in
  `horizon-extras.txt`.
- The pools are filtered where they are picked (`sound_except` in
  `sound_events.rs`), the manager is `music.rs`, and the page is in `options_ui.rs`.

### Modded splashes (`skipModdedSplashesIfVanillaModified`, default on)
- NeoForge's client setting of the same name, with no Extras page entry. On, a
  resource pack or a mod that provides `minecraft:texts/splashes.txt` replaces
  the title screen's whole splash pool; off, every namespace's
  `texts/splashes.txt` joins it (`crates/horizon-client/src/splashes.rs`). Read
  on each resource reload.

### Shader pack key (`shaderPackKey`, default `K`; `lastShaderPack`)
- Turns the currently picked shader pack off during play, or restores the last non-empty pick when pressed again.
- Rebound click-then-press on the Extras page (Escape unbinds it), and stored in `horizon-extras.txt` beside `lastShaderPack` so the toggled-off state and remembered pack survive restarting.
- Shared with the Shader Packs screen via `Settings::set_shader_pick`; `HORIZON_SHADER_PACK` overrides the pick and leaves the key a no-op.

### Finer far terrain while zoomed (`lodZoomDetail`, default on)
- Exposed as **LOD zoom detail** under **Video → Performance → Distant terrain**
  (kept with the renderer in `horizon-extras.txt`, not on the Extras page or in
  the Zoom mod). While a zoom magnifies far terrain (LOD Distance on), its tiles
  are planned finer, at the cost of more tiles while the zoom is held
  (`lod::ZoomAim`, `fov.rs`), and released afterward. Set `lodZoomDetail:false`
  or toggle it off in settings to disable.

### 3D title banner (`titleBannerMode`, default off)
- `Off` (default) — the title screen's 3D "Rust Edition" banner stays clean
  carved stone at neutral perspective (matching vanilla's static placement and
  silhouette).
- `Tilt` — after a minute idle on the main title screen (`60 s → 240 s`,
  excluding time spent in sub-screens), the banner smoothly wakes into
  cursor-following 3D tilt (`±3.2°` yaw, `±2.5°` pitch). Legacy
  `titleBannerParallax:true` configs map here.
- `Rust` — after a minute idle on the main title screen (`60 s → 240 s`), the
  "rust" letters creep with seeded organic rust oxidation while staying level.
- `Both` — enables idle 3D tilt and rust oxidation together. Custom
  resource-pack `edition.png` textures remain untouched in all modes.

## Shared rules

- All extras are hidden with F1 and drawn in the HUD layer: under screens, over
  the world, like vanilla's HUD. Extras in the top left corner give way to the
  debug screen (F3), which shows the FPS anyway.
- Corners stack: extras placed in the same corner stack downward (top corners)
  or upward (bottom corners) in the order a mod's minimap, then mods' panels. The top
  right corner starts below the status effect icons.

## Perf budget

Off: a flag check per frame per extra (no allocations, no world access).
A mod's minimap stays under 0.3 ms of CPU
per frame (tile budget) plus a 64 KiB texture upload when its image changes.
