# Camera and collision reads

`ClientHost::is_paused()` reads the applied client pause state, not whether a pause
screen is open. A multiplayer game continues running while its pause screen is open.
The pause-change pre hook sees the old state; the post hook sees the new state.

`ClientHost::gui_scale()` reads the GUI scale in effect (`Window.getGuiScale`), at least 1,
or `None` without a window (a server, a headless run). Vanilla's `Window.calculateScale` resolves
it from the GUI Scale option and the window size: the option is a maximum, where 0 means automatic,
so a large window still resolves below it, and with the Unicode font forced an odd result is raised
by one. `ClientHost::gui_options().gui_scale` is only that option. `ClientHost::window_size()`
reads the framebuffer size in physical pixels (`Window.getWidth` / `getHeight`); divide it by this
scale, rounding up, for the GUI-scaled width and height (`Window.getGuiScaledWidth/Height`).

`ClientHost::playing()` is true while the player is in the world with nothing over it: no screen, title, sign
editor or book, so keys and zoom apply. `ClientHost::mapping(name)` reads a vanilla key mapping (`key.forward`,
`key.left`, `key.back`, `key.right`, `key.jump`, `key.sneak`, `key.sprint`, `key.attack`, `key.use`) as a
`Result<Option<KeyMapping>, TextFormError>`. `Ok(Some(mapping))` contains the held state in
`mapping.down` and the bound key's Controls label in `mapping.label`. Other names return
`Ok(None)`; an invalid label returns `TextFormError`, including components deeper than 512 nodes. Both read without `&mut`, so the HUD and screen hooks can ask them.

`ClientHost::select_hotbar_slot(slot)` chooses the local player's hotbar slot (0 to 8) as a number key
does (`Inventory.setSelectedSlot`), and sends nothing itself. The game sends the carried-item packet
exactly when it does for a key press: at the next tick's start at the latest, and before an attack, a
use, an interact, a release, a drop and a continued block break (not before a block break start), so a
selection made earlier in the same tick goes out before the action. One packet goes per change. A slot
above 8 is `OutOfRange { slot }`, a client with no world or player is `NoWorld`, and a spectator is
`Refused` (its number keys open the spectator menu); each leaves the selection unchanged. Read the slot
back with `player_selected_slot` on the local player. Native and wasm mods use the same call.

`ClientHost::clipboard_text()` reads the system clipboard (`KeyboardHandler.getClipboard`, empty text when it
holds none) and `ClientHost::set_clipboard_text(text)` writes it (`setClipboard`; empty text copies nothing).
For native mods, these still work only while the game handles a key, mouse or typed-text event from the
window or control socket. At other times or on a server, the read returns `None` and the write returns `false`
without copying. Vanilla's own clipboard shortcuts are unchanged.

Wasm mods cannot read or write the system clipboard through the host, even during input callbacks.
The host dispatcher returns `None` for reads and `false` for writes without copying, and the Wasm
loader refuses existing Wasm binaries that import `clipboard_text` or `set_clipboard_text` (including
shared text widgets built against an older SDK, whose Cut handler would otherwise delete the
selection) until they are rebuilt against the updated SDK. Shared text widgets built with the updated
SDK still accept typing, selection, navigation and deletion while ignoring Copy, Cut and Paste
shortcuts in Wasm.

## Camera snapshots and perspective

The `ClientHost::camera()` helper returns the most recently extracted world frame's camera, or none before one exists. Its position, interpolated eye height, partial tick, angles, final FOV, near/far planes and dimension accompany column-major view and projection matrices. The view is camera-relative and includes bob and spin; projection uses reversed Z. Earlier callbacks in a frame can see the previous frame. `block_collision(pos)` returns block-local `[min_x, min_y, min_z, max_x, max_y, max_z]` boxes with an empty collision context; unloaded blocks and collision errors give no boxes.

`ClientHost::project(at)` places a world point on this frame's screen, as vanilla's
`GameRenderer.projectPointToScreen`: normalised device x and y (-1 to 1, x right, y up) and a
reversed depth z. A HUD or screen hook turns it into GUI pixels with the `DrawContext`'s size
`[w, h]`: `((x + 1) / 2 * w, (1 - y) / 2 * h)`. It is `None` for a point behind the camera or a
non-finite one (vanilla returns a mirrored point there), outside a world, before extraction and between render frames. It is supported in GUI, screen
and world drawing callbacks after camera extraction, not setup or tick callbacks.

`ClientHost::set_local_rotation(yaw, pitch)` turns the local player's view, as vanilla's `setYRot`
and `setXRot` store it: yaw as given (not wrapped; the server wraps it), pitch `% 360` then clamped to
-90..90. The previous-frame angles move by the same amount, so the view doesn't jump. The call sends no
packet. The game's own player sync at the end of the client tick sends the look in its one move packet,
of the kind vanilla picks, and only while the camera is the player (a rider sends the rotation-only
packet). Several calls in one tick send the last values once, and a call after the sync goes out the
next tick. NaN or infinity returns `NotFinite` and changes nothing; outside a world the call returns
`NoWorld`. The server sees an ordinary client look, at tick granularity, as from a mouse.
`calculate_player_turn` changes how far the mouse turns the view; `set_local_rotation` sets it directly. `player_turn` fires before the view turns at all, with the turn's (`xo`, `yo`) in `Entity.turn` units (0.15 degrees each): change either to redirect the turn, or set `cancelled` to leave the view where it is. It catches every look source — mouse, pad, arrow keys and an agent's `turn` — where `calculate_player_turn` only shapes the mouse path.

`ClientHost::set_camera_type(type)` is a queued client-only effect and takes `&self`, so
shared callbacks such as `camera_pose` can request a perspective. `camera_type()` reports
the latest request immediately; several requests coalesce to the last one. Requests before
or during `camera_pose` apply before that frame's final camera, FOV and spectator post effects.
The pose hook runs only once: its explicit position or angle overrides survive a refreshed
vanilla camera. Requests from later render callbacks apply at the next frame's extraction.
Setting a type never emits `camera_type_cycle`; F5 alone cycles, and its final event choice
wins over requests made inside the cycle callback.

`camera_roll` turns the drawn camera about its view direction, in degrees, right after
`camera_pose`: at 90 the world's up is at the screen's left, as NeoForge's
`ViewportEvent.ComputeCameraAngles` roll. It starts at 0 each frame, is neither bounded nor
scaled by Distortion Effects (unlike `camera_shake`), and a value that isn't finite is 0. The
world, its culling, the billboards facing the camera and `Camera.view` follow it; the
first-person hand and the HUD stay level. It is a hook of its own rather than a field of
`CameraPoseEvent` so that wasm mods built before it keep loading.

## Easing the view

A mod that eases or swaps the view in `camera_pose` has two more calls:

- `camera_placement()` answers where vanilla put this frame's camera from: `eye`, the camera entity's eyes with the
  eye height as eased as the view has it, and `distance`, how far a third-person view pulled back after the camera
  distance and walls (0 in first person). Both are for the player's own angle. A mod that turns the view far near a
  wall clips again itself.
- `set_hand_follows_camera(true)` draws the first-person hand against the posed view, so it stays where vanilla shows
  it, with its sway. Ask each frame; each starts at `false`. It changes the drawing alone.

```rust,ignore
fn camera_pose(&self, host: &dyn ClientHost, event: &mut CameraPoseEvent<'_>) {
    let eased = self.ease(event.yaw, event.pitch);
    (event.yaw, event.pitch) = eased;
    host.set_hand_follows_camera(true);
    if let Some(placement) = host.camera_placement()
        && placement.distance > 0.0
    {
        *event.position = behind(placement.eye, eased, placement.distance);
    }
}
```

## Hurt feedback

Use `hurt_camera` to change vanilla's camera reaction itself. Multiply the event's `strength` to scale
the Damage Tilt setting, or set `hurt_dir` to `0.0` for a straight roll. Cancel the event to skip the
damage tilt and death twist for both the world and the first-person hand. The callback does not
change damage, walking bob, or additive `camera_shake`.

`heart_blink` changes the blink argument of the vanilla heart draw without replacing the health
layout or changing its history. From a writable client callback, `host.show_action_bar(text)` shows
a styled `Text` above this client's hotbar. It works on servers without operator access and does
not send a packet.

## Viewed levels

A server can open other levels for a client to view besides the one the player is in (`horizon:levels`,
as Immersive Portals' `ClientWorldLoader` keeps a `ClientLevel` per dimension). On a client,
`host.level("minecraft:the_nether")` also returns a handle for each such level while the server keeps it
open. Its block reads read the viewed level's own world, never the player's: `block_state`, `block`,
`block_property`, `clip`, `collision_boxes`, `has_collisions`, and the fluid reads built on
`block_state` (`fluid_shape`, `fluid_height`, `fluid_height_for_camera`, `fluid_can_be_replaced_with`).
So a mod can aim a ray or collide a box through a portal. They never write and never load a column: a
column the client doesn't hold is `None`, for a collision box as soon as its walk reaches one. `clip`
keeps its traversal limit and `collision_boxes` its cell cap.

`level.no_collision(host, None, aabb)` checks the viewed level's blocks and collidable
entities, including boats and living shulkers. It ignores the border. A source entity must
belong to the queried level, so passing the local player's handle to a viewed level returns
`None` even when the two worlds use the same entity IDs.

The handle is `None` while the server has the level closed. If the server closes the level and opens it
again within the same client level, the old handle reads again. A login, a reconfiguration or a respawn
into another level replaces the client level: the old handle stays stale for good, and the mod calls
`host.level` again once the server reopens the level. A respawn in the same level drops the viewed
levels too, but keeps the client level, so the old handle reads again after the reopen. Writes,
server-only reads, the other level reads and the entity reads (`entities_in`) refuse a viewed level.
Native and wasm mods use the same handle methods.

## Loaded map reads

Use `client_surface_columns(&columns, heightmap)` to paint loaded terrain. It returns one
entry per input `(x, z)`, in order: the same first-free Y as `client_surface_heights`, plus the
complete block state, unblended biome name, and sky and block light at the surface (`height - 1`).
For an empty column the state is air and biome and light are sampled at the build floor.
Unloaded columns are `None`; no client world or more than 65,536 columns is `Err` without
reading any column.

Poll `level_chunk_deltas(level, None)` with the client's current `host.level(dimension)` to
get the loaded chunk keys. Pass the returned `cursor` back on the next poll, including in
singleplayer. If `full` is true, replace the old roster: redraw every returned chunk, since its
blocks may have changed while the history was missed, and drop tiles for keys not in it. Otherwise
redraw keys marked `loaded` and remove those marked not loaded. The keys are unique and sorted by
chunk x and z. Reacquire the level handle when the client switches dimensions or reconnects (a
handle from an earlier connection returns `None`, even for the same dimension); missed history
automatically returns a full snapshot. Neither call loads chunks.

## Far terrain reads

A map drawing past the loaded chunks reads the far terrain the player already sees there:
`client_far_surface(&columns)` gives each block column's `TerrainColumn` (top solid height, its
block, the water's top and the biome) from the finest far tile sampled over it, whether or not
its chunk is loaded. A far tile's cell can be many blocks wide, so a far column is that cell's
reduced surface, and it comes from wherever the far terrain does: the world's generator, the
server's offer or chunks kept from earlier visits. It reads nothing new
from the server.

A column no tile covers yet is `None`, and every column is `None` while far terrain is off
(LOD Distance 0) or not started. The tiles follow the camera, so a column can go back to `None`
after the player moves away: keep what you read. Inside the loaded chunks read them instead
(`client_surface_columns`), since a far tile can lag an edit. No client world, or more than
65,536 columns in one call, is `Err` and reads nothing.

`client_lod_columns(&[(tile_x, tile_z, level)])` reads the exact retained CPU tiles, without
substituting another level. Each ready tile returns its cell width and 256 cells in
`z * 16 + x` order. A cell holds the top drawn material run, its half-open Y range, biome and
retained light, or `None` when empty. This also covers detailed runs without ground-picking
surface metadata. A missing tile is `None`, not 256 empty cells. A call can request at most
256 tiles and never schedules terrain or reads anything new from the server.

## Crosshair reads

`ClientHost::crosshair_target()` returns the ordinary interaction-range target as
`CrosshairTarget::Block { pos, state, hit }` or
`CrosshairTarget::Entity { entity, point }`. The block hit contains its world-space
location, face and inside flag; the entity point is also in world coordinates.
It uses the game's current targeting ray and block/entity reach, respects blocks
occluding entities, and returns `None` on a miss or without a client world.
It can be read with a screen open. `entity` is an `EntityRef` carrying the current
client level's epoch and network entity ID, including dragon parts. It becomes stale
when the client level is replaced or the client disconnects; a same-level respawn
keeps its epoch. It follows what a mod answered to `client_crosshair`. Unlike `view_hit` and `raycast`, this does not find blocks
in distant terrain or return a block behind a targeted entity.

`ClientHost::crosshair_living()` is the vanilla attack-indicator target check: it is
`true` for an alive living target inside the current main-hand attack reach,
and `false` otherwise or without a logged-in local client player.

`ClientHost::client_living_snapshot(entity)` reads a tracked living entity
as this client holds it, for a Jade or WAILA style tooltip over the
crosshair target: kind, health, maximum health, absorption, alive, baby,
tamed, sitting, the eight equipment slots in `EquipmentSlot` order, and
the active effects the client holds. It answers for the local player and
for entities the server tracks to this window, on any server, from state
already sent for rendering; it asks the server for nothing. `None` means
a stale handle, an untracked or non-living entity, or no client world. A
`None` field inside the snapshot means unknown here, never zero, empty or
false: a kind that cannot be tamed reads `tamed: None`, everything about an
entity reads `None` until the server's data for it arrived (the local
player's health until its first health packet, its equipment until its
inventory), and a tracked mob's effects read `None` until the server
sends effect state (it does so for its riders), while the local player's
empty effect list is `Some` because the client knows it. The snapshot is
a plain read-only value with no conversion into `LivingRef`;
`Host::living` on a client still resolves only the local player, because
that handle carries writes.

`ClientHost::client_display_text(entity)` reads the text of a text display the server shows this
client, such as a hologram label or timer, as the display draws it from the entity data the
server sent (a string's legacy `§` codes are applied as colours, not kept as characters, unlike
vanilla's `TextDisplay.getText`). It is empty
when the server sent none (the default), and `None` for a stale handle, an entity this client is
not shown, or another kind of entity.

`ClientHost::client_item_entity_stack(entity)` reads the stack of a dropped item entity the server
shows this client (`ItemEntity.getItem`), as this client holds it. It is `None` for a stale handle, an
entity this client is not shown, another kind of entity, or an empty or unreadable stack.

`ClientHost::client_entity_flags(entity)` reads whether an entity the server shows this client is
`invisible` and `glowing`, as the server synced them (`Entity.DATA_SHARED_FLAGS_ID`): use it to tell
an invisible armor stand that carries a label from a visible entity. An invisibility effect the
server does not send to this client reads as visible. `None` for a stale handle, an entity this
client is not shown (the local player included) or no client world.

A client `EntityRef` supports `bounding_box(host)`, `eye_height(host)` and
`eye_position(host)`. For the local player these use the current predicted body and pose;
for a tracked target they use the client's displayed body. Stale handles and entities the
client cannot read return `None`.

`attachment_point(host, attachment, index)` reads a named point of the entity's size
(`Entity.getAttachments`), on either side: `EntityAttachment::Passenger` where a rider sits,
`Vehicle` the entity's own point that goes there, `NameTag` where its name hangs and `WardenChest`.
They differ by type, pose and age, so use them for a health bar or a chat bubble instead of the
height. The point is relative to the entity and turned with it; add `position(host)`. The name is
drawn half a block above `NameTag`:

```rust
if let (Some([x, y, z]), Some([px, py, pz])) = (
    entity.position(host),
    entity.attachment_point(host, EntityAttachment::NameTag, 0),
) {
    let above_the_name = [x + px, y + py + 0.5 + 0.3, z + pz];
}
```

`index` picks the seat of a type with several (a happy ghast has four) and is 0 otherwise; past the
last point the answer is `None`. The points are the size's own: a rearing horse's slide and a
camel's two places come from their class as it seats a rider, and aren't in them.

The local `PlayerRef` also supports `within_entity_reach(host, target, rule)`: it reads the
predicted eyes, the target's displayed bounding box, the synchronized interaction-range
attribute and the main hand's attack-range component. `EntityReach::Interact` and `Container`
use strict limits; `Attack` includes the outer boundary. Only the local player can make this
client query, and the result sends nothing and authorizes no action on the server.

## Local player reads

These read the local player as the client sees it. None of them sends packets.

- `ClientHost::client_session().client_latency()` is the player's latency in milliseconds as the
  tab list draws it (`PlayerInfo.getLatency`): the server's smoothed keep-alive average, refreshed by
  the server's own broadcast. It reads 0 before the server's first measurement, as vanilla does, and
  `None` outside a world.
- `ClientHost::client_session().client_server_brand()` is the connected server's brand as it sent
  it on `minecraft:brand` (`ClientPacketListener.serverBrand`): "vanilla", "Paper", "horizon" and so
  on, the integrated server's in single player. `None` outside a world or before the server sends
  one.
- `host.client_scoreboard()` gives a read-only `ClientScoreboard` snapshot, or `None` outside a
  logged-in client world. This includes only the objectives and scores received by this connection,
  even in single player. `board.objective("points")` and `board.display_objective(DisplaySlot::Sidebar)`
  return a `ClientObjective` with its title, render type, slots and rows. `objective.score("Alex")`
  gives a `ScoreRow` with its holder key, raw `value` and optional display name. A missing row
  is `None`, distinct from zero. Hidden `#` names and rows beyond the HUD limit are included.
  Temporary personal sidebars and per-viewer slot objectives don't replace the received world
  assignments here. Ask again for updates. Editing the snapshot changes neither the HUD nor the server.
- `ClientHost::client_session().client_sidebar()` is the scoreboard sidebar as the HUD draws it:
  `ClientSidebar { title, lines }`, each `ClientSidebarLine` with the drawn `name` (display name or
  holder, with its team's prefix, suffix and colour), the `score` text after its number format
  (empty for a blank one) and the `value`. Lines come highest value first, then by holder name
  ignoring case (not the drawn `name`), without `#` holders and at most the 15 drawn. It is `None` with no objective in the sidebar
  or outside a world.
- `ClientHost::client_session().client_tab_list()` is the player list as the Tab overlay draws it:
  `ClientTabList { entries, header, footer }`. Each `ClientTabListEntry` has the profile `name`,
  `uuid`, `game_mode`, `latency` and the `display` text as drawn (`getNameForDisplay`: the display
  name the server set, else the name with its team's prefix, suffix and colour; italic for a
  spectator). Entries come in the overlay's order (`getPlayerInfos`: list order, spectators last,
  team name, name) and stop at the 80 it draws. Header and footer are `None` when empty. It is what
  this client has been sent and changes as the server updates the list; `None` outside a world.
  There is no NeoForge call for this: it is Horizon's own read.
- `host.client_session().should_hide_messages_from(uuid)` lets a voice chat or emote mod
  follow Social Interactions. Skip the sender when the result is `Some(true)`. That covers
  both hidden messages and the account's cached block list. The local player and the nil UUID
  give `Some(false)`. Outside a logged-in client world the result is `None`. The call reads
  one UUID, sends nothing and ignores unrelated settings such as friends-only chat. Until
  the block list arrives, only the player's own hide choices count.
- `ClientHost::client_session().client_waypoints()` is the locator bar's tracked waypoints:
  `ClientWaypoints { entries }`. Each `ClientWaypointEntry` has the waypoint's `id` (`Uuid` for
  a player's waypoint, `Name` for a named one), its `target` (`Block`, `Chunk`, `Azimuth` or
  `Empty`), the icon `style` (`waypoint_style` asset id) and the icon `color` as `0xRRGGBB`
  (`None` when the server sent none — the bar then colours the dot from the waypoint's id).
  Entries come in the order the server sent them. It is what this client has been sent and
  changes as the server tracks and untracks waypoints; `None` outside a world.
- `ClientHost::client_session().client_titles()` is the title, subtitle and action bar on screen
  now: `ClientTitles { title, subtitle, action_bar }`. Each is `None` once its timer has run out,
  and the subtitle shows only with a title. It is `None` outside a world.
- `ClientHost::client_session().client_boss_bars()` is the boss bars the window shows, in the
  order the server added them: `Vec<ClientBossBarEntry>` with each bar's `name` and `progress`
  (0 to 1, as drawn). It is `None` outside a world.
- `ClientHost::client_session().client_sent_movement()` is what this client last told the server
  about the local player: `ClientSentMovement { position, yaw, pitch, on_ground, sneak }`. The
  server works from these, not from the live player, so use them to predict where a teleport or a
  thrown item will start. A report a mod cancelled isn't counted. A teleport's answer is
  (keeping the on-ground flag), and so is a packet a mod sends itself. A passenger's moves carry
  no position, so `position` stays at the last one sent. It is `None` outside a world
  and until the first position has been sent.
- `ClientHost::client_session().client_fishing_hook()` is the local player's fishing hook:
  `ClientFishingHook { position, biting, open_water }`. `position` is the bobber's position as
  the client tracks it; `biting` is true while a fish is biting; `open_water` is the
  `FishingHook.calculateOpenWater` condition vanilla's loot predicate tests, computed
  live at the bobber's block on each read, so it answers during the lure wait too.
  Before the bobber has floated on water it only reflects the surroundings at its
  block, so a cast still in flight over land or high above water reads false. It is
  `None` outside a world or when no hook is out.
- `ClientHost::client_session().client_player_skins()` is the listed players' skins as the Tab
  overlay draws them: `ClientPlayerSkins { entries }`. Each `ClientPlayerSkin` has the player's
  `uuid`, the skin texture path `skin` (`skins/<hash>` for a downloaded skin, or a default like
  `entity/player/wide/steve`), `slim` for the Alex model, and `show_hat` for whether the overlay
  draws the hat layer. Draw the face with a `GuiDraw::Blit` of uv [8, 8], src [8, 8] over
  tex [64, 64], then the hat at uv [40, 8] when `show_hat` is true, the same blits the tab list
  uses. Entries come in no order; join on `uuid`. It is what this client has been sent and
  changes as skins download; `None` outside a world.
- `ClientHost::client_session().client_lectern(pos)` is the lectern block entity this client
  tracks at `pos`: `ClientLectern { pos, book, page }`, the book stack on it (or none) and its
  zero-based current page, read without opening the lectern screen. It is `None` outside a
  world or when no lectern is tracked there.
- `ClientHost::local_item_use()` is the item in use: `ItemUse { hand, ticks_used, ticks_remaining }`
  (`isUsingItem`, `getUsedItemHand`, `getTicksUsingItem`, `getUseItemRemainingTicks`).
  `ticks_used + ticks_remaining` is the use duration. It is `None` when no item is in use or no world
  is open.
- `ClientHost::local_attack_strength_scale(partial)` is the predicted melee recharge in
  `0.0..=1.0`, using the same ticker as the HUD. `local_attack_strength_delay()` gives the
  current full recharge in ticks, including attribute modifiers. A nonfinite `partial` or no
  local player gives `None` for the scale.
- `ClientHost::jump_riding_scale()` is the local player's mount jump charge in `0.0..=1.0`,
  matching the built-in jump bar (`LocalPlayer.getJumpRidingScale`). It returns `0.0` when not
  controlling a jumpable mount or outside a client world.
- `ClientHost::local_sleep_timer()` gives the timer that drives the bed overlay: awake is
  zero, sleep rises to 100, and the wake fade uses 100–109 before going back to zero.
  For current mining, use `host.local_player()?.block_breaking(host)`: it reads predicted
  local progress, not another player's visible crack overlay.
- `ClientHost::local_held_stack(hand)` gives the main- or offhand stack, with `None` for an
  empty hand. Use `ItemResource::of(&stack).value(host, &component)` for the effective value
  of a component such as `minecraft:container`, `minecraft:bundle_contents`,
  `minecraft:charged_projectiles`, or `minecraft:food`, including the item's defaults,
  stack changes and explicit removals.
- `ClientHost::local_held_cooldown_percent(hand)` reads the held stack's cooldown group:
  `0.0` means the hand is empty or the group is ready. `local_held_item_translation_key(hand)`
  reads the item's description ID, independent of custom names, pack display names and
  the client's language. `local_item_in_use()` gives the stack in the slot currently being
  used (including the offhand), alongside the timing from `local_item_use()`.
  These reads return `None` without a logged-in local player.
- `ClientHost::hover_name(&stack)` is `ItemStack.getHoverName()` as plain text: the custom name, else
  a written book's non-blank title, else the item's name in the client's language, without rarity
  colour or italics. An invalid stack reads an empty string.
- Reach is `targeting()` (below), which comes from the interaction-range attributes with the server's
  and equipment's modifiers. Menu slot numbers are `Slot.index`, the position in the menu's slot list
  that `menu_slot` and `menu_slot_count` take; `menu_slot_backing` gives the index in the backing container.

## Combat targeting

`ClientHost::targeting()` and `set_targeting(ClientTargeting)` control liquid picking,
entity occlusion and an optional crosshair entity override. Defaults preserve ordinary
vanilla targeting. Set `pick_liquids` to include source and flowing fluid shapes, or
`hit_through_walls` to ignore block occlusion for entity picks and attacks. An `entity`
override must name a live entity in this client level; stale or self handles make the
setter return `false` without changing the controls. The setter requires a logged-in
client world. An override is rechecked for reach, held-item range and occlusion when
used and disappears from reads after its level is replaced. While a mod's `client_crosshair`
answer holds, the crosshair follows that answer and `entity` reads as `None`.

Reach remains attribute-backed: use the server player's living handle and
`set_attribute_base(host, "minecraft:block_interaction_range", value)` or
`"minecraft:entity_interaction_range"`. The client reads reach directly from the
synced attributes. Client targeting controls do not grant extra server reach.

`client_attack_target` receives a mutable `targets` list before an ordinary melee click
(spear jabs use their existing path). It starts with the crosshair entity. Replace it
for redirection, append for multiple hits, or clear it to suppress an entity attack.
`Flow::Cancel` cancels the batch. There is no batch cap; duplicates are sent once
in first-occurrence order. Each target is checked again against live handles,
attackability, reach, held-item range and the occlusion control. Clearing an entity hit
does not mine the block behind it; an empty list on a block or miss keeps the ordinary
path. Each accepted hit uses normal attack packets and prediction. Server validation
and cooldowns apply. Native and wasm mods use the same typed API.
