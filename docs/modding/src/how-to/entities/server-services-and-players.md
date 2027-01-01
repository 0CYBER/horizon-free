# Server services and player handles

Use `ServerHost` services to run commands, send messages and find connected
players. Native and wasm mods use the same calls.

## Services

| Accessor | Operations |
|---|---|
| `host.commands()` | `run_command(line)` runs through the console command path with permission level 4. `feedback(text)` answers the command source. |
| `host.messages()` | `broadcast(text)` fires the broadcast hook and writes to the server log. `text_allowed(text)` answers from the server's word list (`server.toml` `[chat_filter]`, the only thing it filters): `Some(true)` without one, `None` inside a player's hook. |
| `host.messages().console_log(mod_id, level, line)` | Writes `line` to the server console and log at `ConsoleLevel::Info`, `Warn` or `Error`, prefixed `[mod_id] `, cut to 4096 bytes. Refuses an empty or over-64-byte mod id with `ConsoleLogRefusal` and logs nothing. This is also the way to answer a console command after it returned: its sender is the console. |
| `host.players()` | `server_players()` returns `Vec<PlayerRef>` in connection order. `acting_player()` returns the optional player whose state is active in the hook. `player_by_name(name)` finds a connected real player by case-insensitive account name, not nickname. `singleplayer_profile()` returns the integrated server's launch `GameProfile` (before the owner joins and after they leave), or `None` on a dedicated server or client. |
| `host.profiles()` | `resolve_name(name)` and `resolve_id(uuid)` ask the game's Minecraft profile resolver, the one behind dynamic player heads and `/fetchprofile`, for an account's profile. The first call answers `ProfileResolution::Pending`; poll it from `server_tick` for `Done(Some(profile))`, or `Done(None)` when there is no such account or the lookup failed (for example, a rate-limited lookup). `Done(None)` does not prove the account is missing. The resolver caches answers, paces a mod's new lookups at 60 a minute, and reaches Mojang's services whatever the server's online mode. |
| `host.levels()` | `list_levels()` returns loaded server levels in vanilla dimension order, or an empty list before a server world opens. |

Player and level lookup services accept `&dyn ServerHost` and do not mutate the
world. These services are unavailable on `Host`, `ClientHost` and restricted
level hosts. Block and fluid scheduling uses `LevelTicksHost`;
`tick_stats()` belongs to `ServerHost`.

On a client, `host.chat_line(Text::literal("Local notice"))?` adds a line only to
the local chat HUD and history. It sends no packet and does not fire
`client_chat_received`. Handle its `Result<(), mod_api::TextFormError>`: text
exceeding the boundary's size or nesting limits is refused before reaching the HUD.

For a changing status, use `host.chat_line_tagged("status", line)?` to add a
line or update it in place. `host.chat_remove_tagged("status")` removes it
from the HUD and scrollback. Tags are private to the calling mod. Earlier
messages remain in logs and control events.

`host.clear_chat(clear_sent)` clears the whole chat HUD, and with `clear_sent`
the sent messages the up arrow walks (commands stay). To keep the chat when the
game would clear it (a new world or server, F3+D), implement
`Hooks::client_chat_clear` and return `Flow::Cancel`. Lines kept across a world or
server change lose their command, dialog and custom clicks; links, copying and
hover text stay. The hook is not asked about a
mod's own `clear_chat`.

### Fabric's chat events

A chat mod ported from Fabric uses two hooks. Each both changes `message` and, with `Flow::Cancel`, keeps the line
from being sent or shown, so an `ALLOW` and a `MODIFY` listener become one:

| Fabric | Horizon |
|---|---|
| `ClientSendMessageEvents.ALLOW_CHAT`, `MODIFY_CHAT` | `client_chat`; `original_message` is the text as typed. Only chat typed on the chat screen, not commands. |
| `ClientReceiveMessageEvents.ALLOW_CHAT` | `client_chat_received` with `system` false; `sender`, `chat_type` and `player_message` say who sent what |
| `ClientReceiveMessageEvents.ALLOW_GAME`, `MODIFY_GAME` | `client_chat_received` with `system` true; `overlay` is true for the action bar |

### Client chat history

Implement `Hooks::chat_history_capacity` to extend the local chat's history. The
query runs once at client startup; it is not repeated when joining a world or
server, receiving a message, or opening the chat screen. The event's `vanilla`
field is `100`. Return `None` to leave the choice to the next listener, or
`Some(16_384)` for the largest history. The first answer wins in hook order;
the client clamps it to `100..=16_384`.

The resulting cap applies separately to retained messages, wrapped display
lines, and the submissions recalled with the Up and Down arrows. A message
wrapping to several lines occupies one message slot but several display slots.
The separate persisted command history in `command_history.txt` is unchanged.

## Running a command as an entity

`host.commands().run_command` runs as the console. To run a line as a player or another entity instead, at a level
you choose, call `entity.run_command(host, line, PermissionLevel::Gamemasters)`: `@s` is that entity, `~` its
position, and only a player is answered. It returns `false` for a line that fails, a stale or removed entity, and an
entity outside the level in place (a player in another level included, since that level is parked while the hook
runs). To run a command in another level, do it from a moment in that level or from a task scheduled there.

## Identity and location

Read identity through `player.uuid()`, `player.name(host)`,
`player.permission_level(host)`, `player.is_singleplayer_owner(host)` and
`player.address(host)`. `is_singleplayer_owner(host)` compares the connected
player's name case-insensitively with `host.players().singleplayer_profile()`,
independent of permission level, and returns `false` on a dedicated server, on a
client, or for a stale handle. The address is the
connection IP without a port, including the forwarded address behind a Velocity
proxy. An acting player without a known connection has an empty address.

`player.connect_address(host)` gives the host and port the client typed to connect (`play.example.com`, 25570): the
name a server with several was reached by, which is not the IP in `address`. It is the handshake's own, cut at its first
NUL (where a proxy appends its data), and a transfer's is the one the transferring server gave. It is `None` for a
fake player, the single-player owner and a client that typed nothing. A mod can announce a resource pack URL under it
that this client can reach.

`player.protocol_version(host)` gives the network protocol number of the release the client is on, 769 for a 1.21.4
client on a server that accepts older ones. A client on the server's own release has `host.game_protocol_version()`, so
a mod can tell a player that their version can't show something, or put the version in a tab list. Behind a Horizon
proxy that translates it is still the client's own. It is `None` for a fake player.

The online list includes connected players during nested player turns. Name,
permission and address reads work for connected players whose bodies are displaced
by another player's turn; stale handles are refused. Entity and living handles
provide world-state reads, which require a resolvable body.

`player.locale(host)` reads the latest language code the player sent, such as `de_de`.
A help menu can use it to pick a translation when the menu opens, even if the mod missed
`client_information_updated` at login. Match the code against the languages the mod supports
and fall back to a default for an unknown code. A stale handle, an unavailable player or a
player without a client (such as a fake player) gives `None`.

`player.level(host)` returns the authoritative `LevelRef`;
`player.dimension(host)` returns its dimension `Identifier`, including registered
custom dimensions. Both accept `&dyn Host`. On a server they identify the player's
current dimension, even when another dimension is ticking. On a client they
identify the local player's level. Unknown, disconnected, replaced or stale handles
return `None`.

## Health and network entity ID

A `PlayerRef` gives you the player's UUID. To read health, first call
`player.entity()` for its `EntityRef`, then `host.living(entity)` for its
`LivingRef`. Call `health(host)` and `max_health(host)` on that handle. Both
return health points, where two points make one heart. Maximum health includes
attribute modifiers. Use `entity.id()` for the network entity ID that entity
events carry, and `player.uuid()` for persistent player identity.

```rust
use mod_api::{PlayerRef, ServerHost};

fn player_health(host: &dyn ServerHost, player: PlayerRef) -> Option<(u32, f32, f32)> {
    let entity = player.entity();
    let living = host.living(entity)?;
    Some((entity.id(), living.health(host)?, living.max_health(host)?))
}
```

Handle `None` when the player has no body available to this hook or the handle
has gone stale. A network ID comes from the entity handle itself, so reading
`entity.id()` does not check that the entity still exists.

## Profiles and skins

Two server-side lookups answer different questions.

`host.profile_by_uuid(uuid)` and `host.profile_by_name(name)` (any case) return the `GameProfile`
the server already knows: an online player's, with its properties, else the name from the user
cache (`usercache.json`, on a dedicated server), without properties. Neither asks Mojang, and
`None` means neither the server nor its cache knows the player. `player.profile(host)` returns a
connected or acting player's login profile, including the signed `textures` property.

`host.profiles().resolve_name("Notch")` (or `resolve_id(uuid)`) asks the game's own Minecraft
profile resolver, the one behind dynamic player heads and `/fetchprofile`, for an account's current
session-server profile. This is the asynchronous Mojang lookup, and it works whatever the server's
online mode. The first call answers `ProfileResolution::Pending` while the background lookup runs;
poll it from a command or `server_tick` until `ProfileResolution::Done(Some(profile))` with the
account's UUID, current name and properties, or `ProfileResolution::Done(None)` when there is no
such account or the lookup failed (for example, Mojang rate-limited it). `Done(None)` does not
prove the account is missing; retry later when the distinction matters. Calls through
`host.profiles()` are paced at 60 new lookups a minute; `/fetchprofile` and the game's own skin
lookups take the game path and are not paced. `Pending` can also mean that budget is refilling;
poll again later. The resolver caches answers and uses the TLS stack the game already links, so a
mod needs no HTTP client of its own. Keep the result in your own state; do not block a login hook
on it.

To change a skin, `player.set_profile_property(host, "textures", value, signature)` sets the
`textures` property (Mojang's base64 value and its signature). Other players see it once
`player.refresh(host)` sends the player to them again; the player's own client keeps its current
skin until they change level or join again, unless the mod calls `player.apply_skin(host)` instead:
it sends the player to the others again (as `player.refresh`) and sends the player's own client its
own player-list entry again, so their own view shows the new skin without a rejoin. It returns
`false` for a stale or unavailable player, a fake player, or a player not yet placed in a level (a
login still under way). A property set this way is published and returned by
`profile_by_uuid` and `profile_by_name`; `player.profile(host)` keeps returning the properties the
player logged in with. The `player_login_profile` hook below does this before the login success
instead, so the player's own client gets the skin at once and no refresh is needed.

## A player's profile at login

`player_login_profile` runs once for each accepted login, after the name,
whitelist, ban and server-full checks and before the login success is sent, with
the UUID and name the login authenticated and the profile's `properties`. A skin
or identity mod replaces the `textures` property there; the login success and the
player list then carry the changed profile. It has no `Host` (it runs on the
connection thread), so answer from the arguments and your mod's own state alone,
and keep the list inside the profile's limits: at most 16 properties, names of 64
UTF-16 units, values of 32767 and signatures of 1024. A list past a limit is
refused and the login's own properties are sent. `player_login` follows later and
can still refuse the player.

`player.send_resource_pack(host, url, sha1, required, prompt)` (`player_send_resource_pack`) offers one player a resource pack while they play, as Paper's `Player#setResourcePack` does. Its id is the name UUID of the url, so offering the same url again replaces the pack; the answer comes back through `resource_pack_status`. `player.set_view_distance(host, chunks)` (`player_set_view_distance`) sets one player's radius, from 2 up to the server's view distance, until their client sends its settings again. `host.log_file()` is the path of the server log.

`player.select_entities(host, token)` (`player_select_entities`) resolves one selector such as `@a` or `@e[type=villager]` as that player's command would, and returns the entities it names, or `None` when the text is not exactly one selector. `player_spawn_location` lets a mod change where a joining player is placed (level, position, look) before the login is sent. `player_teleport_cause` and `player_game_mode_cause` tell the cause of a teleport (`command`, `spectate`, `ender_pearl`, `chorus_fruit`, `nether_portal`, `end_portal`, `end_gateway`) and of a game mode change (`command`, `switcher`, `plugin`, `hardcore_death`); `mob_effect_added_detail` hears every effect given to a mob or player, with its duration and cause. `player.is_collidable(host)` says whether others collide with a player (not a spectator, not on a `never` team), and `entity_damaged_detail` names an armor stand as the victim of a hit.

`player.set_sneaking(host, sneaking)` (`player_set_sneaking`) sets the shift-key state a server player or a guest crouches by, so the crouching pose and hitbox follow, as Paper's `Player#setSneaking` does. A fake player takes it too, which shows a fake player crouched. It returns `false` for a stale handle, a client, or a player the server does not hold in place.

`player.hold_up(host)` (`player_hold_up`) says that your mod holds the player up on something the server doesn't know as a block or an entity, such as a turning platform or a train. It counts for the rest of the server tick and through the next, so call it every tick the player stands there. Meanwhile the player isn't kicked for flying, the anticheat's `ground` check takes their claim of the ground, and their fall distance stays zero. It moves nobody: on the client, correct your player in the `local_player_moved` hook, which runs after their own move and before it is reported to the server, with `move_local_player_by`, `set_local_player_on_ground` and `reset_local_fall_distance` (`set_local_player_velocity` there changes the next tick's move). `local_is_on_ground` and `local_fall_distance` read what the move left there. The anticheat's `prediction` check still compares the moves with the player's keys.

`entity.set_swimming(host, swimming)` (`entity_set_swimming`) sets the swimming flag of a server player or a guest, the one the next water update reads, as Paper's `Entity#setSwimming` does. It returns `false` for a mob, which keeps its own swim, and for a stale handle.

`entity.refresh_dimensions(host)` (`entity_refresh_dimensions`) recalculates a mob's or a server player's size the way vanilla's `Entity.refreshDimensions` does, asking `entity_size` again even though the pose and vanilla size did not change: for a form change that resizes the entity while the cached answer would still hold. The new answer's width, height and eye height take effect at once. A mob whose box grew is moved to the nearest free spot where it fits, as `fudgePositionAfterSizeChange` does for a small mob past its first tick; a player is never fudged, so it keeps its feet. It resizes the server's copy, including a guest's, where collision and movement read it. A client is not sent an arbitrary answer: as with `entity_size`, each side computes its own, so a guest's own client takes the answer on its next pose or `minecraft:scale` change. It returns `false` for another kind, a stale handle, or on a client.

`entity.detonate(host)` (`entity_detonate`) explodes an entity now: a primed TNT explodes where it stands with its power, as `PrimedTnt.explode` does, and a creeper is lit and explodes at once, as `Creeper.explodeCreeper` does. The entity is gone after its explosion. It returns `false`, changing nothing, for a stale handle, a kind that does not explode, or when the explosion itself fails.

`entity.set_fall_distance(host, distance)` (`entity_set_fall_distance`) sets the blocks a server player, a guest or a mob has fallen, as Paper's `Entity#setFallDistance` does, so the next landing hurts by that much. It returns `false` for another kind, a client, a stale handle or a value that is not finite; `entity_reset_fall_distance` is the zero.

`entity.set_fuse(host, ticks)` (`entity_set_fuse`) sets the ticks left before a primed TNT explodes, as vanilla's `PrimedTnt.setFuse` and Paper's `TNTPrimed#setFuseTicks` do. A fuse of `0` or less explodes it on its next tick. It returns `false`, changing nothing, for a negative count, a stale handle or an entity that is not primed TNT (a creeper's fuse is its swell, not this).

## Messages and visibility

Send a message with `player.tell(host, text)`, `player.action_bar(host, text)` or
`player.tab_list(host, header, footer)`. Show a title as `/title` does with
`player.subtitle(host, text)` (kept for the next title), then `player.title(host, text)`;
`player.title_times(host, fade_in, stay, fade_out)` sets the ticks (a negative value keeps
that timing) and `player.clear_title(host, reset)` takes them off, resetting the timings to
10, 70 and 20 with `reset`. Messaging reaches acting and connected
players, including displaced online records, and refuses stale or disconnected
identities.

| Method | Behavior |
|---|---|
| `set_nickname(host, nickname)` | Changes the name shown in chat and the Tab list; `None` restores the account name. Commands, selectors, logs and events use the real name. Validate the nickname's length, filtering and conflicts yourself. |
| `set_sleep_ignored(host, ignored)` | Controls exclusion from the sleep count. |
| `disconnect(host, reason)` | Disconnects the player with a `Text` reason, as `/kick` does, also inside their own hook or a payload handler (the connection closes after it). Answers `false` for a stale or unavailable handle, the single-player owner and a player already being disconnected (the first reason stands). A fake player's kick keeps the first reason and completes at the next hub poll through the shared leave path. A reason the `Text` form checks refuse returns `TextFormError` before anything changes. |
| `hide(host, permission)` | Hides the player from players below the supplied permission level, starting next tick; `None` restores visibility. Hidden players disappear from the world and Tab list, and their join and leave messages are suppressed for those viewers. |

Nickname and sleep settings require an online player. These settings survive
reconnections until the server stops or you change them. Visibility is stored by
UUID: you can use a retained handle after disconnection until its world epoch
closes. You cannot target arbitrary offline UUIDs. Retain the handle value, not a
borrowed service.

`player.set_sidebar(host, Some(Sidebar::new(title, vec![SidebarLine::new(text, Some(value))])))` shows a
sidebar on that one player's client, in place of the one shown before; `None` takes it away. Up to 15 lines
are shown, top first, each with its text and an optional right-hand value. The sidebar is not stored in the
world's scoreboard, so `/scoreboard` and other players do not see it, and it is gone when the player leaves.
It returns `Ok(false)` for a player who is not online; a text the boundary refuses changes nothing.

To show one player different data for an entity than everyone else has, call
`player.send_entity_data(host, entity, data)` with an `EntityViewData`: any of a
`custom_name` (or `remove_custom_name`), `custom_name_visible`, the shared `flags` byte
(invisible, glowing, crouching, ...) and the `pose`. That player's client is sent one
`ClientboundSetEntityDataPacket`; the server's own state and every other client are
untouched. A per-player hologram text or a seat pose only the sitter sees is built on it. The
entity's next data change, or its pairing again after the viewer left its range, gives the
viewer the real values back, so a mod that keeps a view sends it again from
`player_start_tracking`. The call refuses with `EntityViewError`: `Client`, `Stale`,
`NoConnection` for a fake viewer, `StaleEntity`, `Empty` when no field is set, `Conflict` for a
name together with its removal, `Text` for a name the text boundary refuses, and `TooLarge` for a
name the network encoding cannot carry (over 65,535 bytes of modified UTF-8 or past the network NBT
quota); nothing is sent then. Each field is replaced on its own: the server keeps no per-viewer
override, so a later change it sends for a field (the flags, say) shows that field's real value
again while the other replaced fields stay as sent.

The statistics of a player who is not online are read with `host.offline_player_statistics(uuid)`: the same
JSON text `player.statistics(host)` returns, taken from the player's `stats/<uuid>.json` file as of the
last save (use `player.statistics(host)` for someone online, whose live counters are newer). It is `None` for a player with no file, a file that is not a `stats` object of whole numbers that fit an `i32`, a file over 4 MiB, and on a client or in a remote world. It only reads: the file is never written.

To change only the name in the Tab list, use `player.set_list_name(host, Some(text))`.
Everyone sees the new name at once, colours included; `None` shows the nickname or real
name again. The name is kept by UUID until a mod sets it again or the server stops, also
across a leave and rejoin. The `player_tab_list_name_format` hook still has the last word,
and chat, name tags and commands keep the real name. The call returns `false` for a stale
handle, an unavailable server list or a player who is not online.

For a private team role, call
`viewer.set_list_name_for(host, teammate, Some(Text::literal("[Scout] Ada")))`.
Only this viewer sees the label. It overrides the usual formatting and subsequent
global name changes for this Tab entry. Pass `None` to show the current formatted
name again. Removing the entry, including a hide or disconnect, ends the override.

The viewer must be on this server region. The target may be on another region.
`TabListNameRefusal::NotListed` means the viewer is missing the entry or cannot
see the target. No entry is added. `Unavailable` covers stale handles and a
viewer without a client here. `TooLarge` means the text cannot be sent.

To show a number under one player's name on one client only, use
`player.set_display_score(host, slot, target, Some(score))`: `PlayerScoreSlot::TabList` is next to
the name in the Tab list and `PlayerScoreSlot::BelowName` is under the name in the world. `None`
takes the target's number out of that slot. Only that viewer's client gets the scoreboard
objective and display, so `/scoreboard` and the other players do not see it. It returns `false`
for a stale or offline viewer or target, or a fake viewer without a client.

To keep join, leave, death, advancement or private message lines about other players from one player, use
`player.hide_messages(host, &[PlayerMessageKind::Join, PlayerMessageKind::Leave])`. The list replaces the one
set before, an empty one sends everything again, and `player.hidden_messages(host)` reads it back.

To hide one entity, a player included, from one player's client only, call
`entity.set_visible_to(host, viewer, false)` (Paper's `Player.hideEntity`): the entity tracker
stops pairing it with that client and removes it from it on the next pass, while everyone else
still sees it. `true` shows it again and `entity.visible_to(host, viewer)` reads the
state. A mod uses it for a per-player hologram, a vanish that only some players honour, or a
helper entity only its owner should see. It is kept by the entity's UUID until shown again or
the viewer leaves; a rejoin starts with nothing hidden. A hidden player stays in the viewer's
Tab list (`hide` lists them out too), and chat is not filtered. The calls return whether
anything changed, and refuse with `EntityVisibilityRefusal`: `Client`, `Stale`, `NoConnection` for a
fake viewer and `StaleEntity` for an entity handle that names nothing or the viewer's own player.
To show every client an entity as another type, call `entity.set_disguise(host, Some(kind))` (`None`
shows it as itself again). The spawn packet names `kind` and the entity's data is cut to the entries
every type shares (flags, custom name, pose and the like); the real type's own entries, attributes and
equipment are not sent. The server's entity is untouched: its type, hitbox, AI and every `entity.*` read stay
the real ones. Clients that track it are sent it again at once, so mods hear its tracking stop and start.
The disguise is kept by the entity's UUID until a mod clears it, so a mod that removes the entity clears it
first. It refuses with `EntityDisguiseRefusal`: `Client`, `StaleEntity` and `Unsupported` for
`minecraft:player` and a type of a mod.

Four calls change what one player's client shows and nothing on the server; each refuses with
`ViewerPresentationRefusal` (`Client`, `Stale`, `NoConnection`, then its own):
`player.set_camera_entity(host, Some(entity))` points the view at an entity the client tracks (`None`
gives it back to the player; `StaleEntity`); `player.set_profile_name(host, Some(name))` sets the name
the other clients' player list gives the player, 1 to 16 printable ASCII characters (`InvalidName`), which
shows once the player is sent again with `player.refresh(host)`, while chat, commands and scoreboards keep the real
name; `player.set_score_text(host, slot, target, score, Some(text))` shows `text` instead of the
number of `target`'s score in the objective shown in `slot` (`DisplaySlot::List`, `Sidebar`, `BelowName` or
`TeamSidebar(colour)`; `NoObjective`, `EmptyTarget`, `TooLarge`), and `None` sends the score with the objective's own format; and
`player.show_block_entity(host, pos, state, nbt)` is `show_block` with a block entity's data for the
client to draw (a sign's text, a banner, a skull), refusing `NoBlockEntity` for a state without one.

To show one player something nobody else sees, `viewer.spawn_client_entity(host, spec)` spawns
an entity on that client alone (a text display for a name tag, say) and returns its id;
`viewer.move_client_entity(host, id, position, yaw, pitch)` moves it and `viewer.remove_client_entity(host, id)`
takes it away. The spec names the entity type, the position and the data entries as the client reads
them (`EntityDataItem`: index, serializer id, value in its wire form); an entry that does not decode
is refused before anything is sent. The entity is not in the server's level, so it has no
collision or AI and is not saved, and the client forgets it when the player changes level,
respawns or leaves. Refusals are `ClientEntityRefusal`: `Client`, `Stale`, `NoConnection`,
`UnknownKind`, `InvalidData`, `UnknownEntity` and `TooMany`.

`player.send_entity_data` changes one viewer's view of a real entity once; the game's next data
change for that entity replaces it. `viewer.watch_entity_data(host, entity, Some(data))`
keeps the view: it is put over every data packet the game sends that viewer for the entity (and
over its pairing), so a glow bit only teammates see survives the entity's own flag changes (a
sneak). The whole flags byte is replaced, so the mod sends the bits it wants kept. `None` lets go
(the real values return with the entity's next data change). The view is kept by the entity's UUID
until released or the viewer leaves.

A fake entity has no equipment of its own: `viewer.set_client_entity_equipment(host, id, slots, stacks)`
shows that client the stacks (`None` empties a slot), and its pose, name and other looks are data
entries of the spawn spec. With these a crowd of NPCs needs no server entity at all.

`entity.set_rotation_for(host, viewer, yaw, pitch, head_yaw)` turns a real entity for one player only
(a rotation and a head packet to that client; nothing is stored, so everyone else sees its real
rotation). An NPC that looks at each player on its own sends one per player and tick.

A claim mod can stop an angler pulling a protected animal out of an area.
During `player_fish` state 4, get the angler with `host.player(event.player)`.
Use `angler.fishing_hook(host)` and then `hook.hooked_in(host)` to identify
the entity before deciding whether to return `Flow::Cancel`. Cancellation leaves
the bobber attached. The hook lookup returns `None` before a cast, after
retrieval, or while the hook is unavailable. The catch lookup returns `None`
when the hook holds nothing or the entity has gone away.

`entity.launch_fishing_hook(host, velocity)` casts a fishing bobber for a living entity that is not a
player (a mannequin holding a rod): it starts at the entity's eye, flies, floats and rests on blocks,
and the clients draw its line to the entity. It catches nothing, is not saved and is not an
`EntityRef`: the call returns its id on the clients. A second cast replaces the first;
`entity.reel_in_fishing_hook(host)` takes it away, and it goes with its owner (or past 32 blocks from
it). `player.open_mount_inventory(host, entity)` opens a horse's, donkey's, mule's, llama's, camel's
or nautilus' saddle, armor and chest screen for the player, tamed or not.

`host.team_packet_body(spec)` encodes a scoreboard team packet (`TeamPacketSpec`: `Create`,
`Remove`, `Update`, `Join`, `Leave`) to the bytes `player_send_packet` takes for
`minecraft:set_player_team`. Sent to one player, a team's colour (and so the glow outline
colour of its members) shows for that player only; nothing on the server changes.

The reads `player.latency(host)`, `player.hidden(host)` and `player.nickname(host)`
return what the calls above set. Latency is the Tab list ping in milliseconds
(`Option<i32>`, `0` until the first keep-alive answer). `hidden` is the level
`hide` set, `None` when shown (`Option<Option<u8>>`). `nickname` is the nickname
in place of the player's name, `None` when there is none (`Option<Option<String>>`).
An outer `None` means a stale or unavailable player for all three, a client or an
unjoinable world for `hidden`, and no server list for `nickname`.

`host.text_from_legacy` reads Bukkit's hex colour strings as well as the sixteen colour codes. `ChatColor.of("#ff00aa")` writes `§x§f§f§0§0§a§a`; the call turns that into the colour `#ff00aa` and, as any colour code does, clears the decorations before it. A `§x` that is not followed by six `§`-and-digit pairs is dropped like an unknown code, and the font's own reading of `§` codes (names, signs, item text) is unchanged: only this call reads the form. `&#ff00aa` is not read; convert it to the `§x` form first, as `&` codes are replaced with `§` first.

## The server list

Changing what the server list shows (a MOTD with colours or a random line, an icon, fake counts, a hidden player list):
the `server_list_ping` hook is heard once for each status request, on the game thread, before the answer goes out.
`protocol`, `virtual_host` (the host the client typed, without its port) and `address` (the client's IP, empty for an
integrated server's own player) are read-only; `motd` (`Text`),
`favicon` (`Option<Vec<u8>>`, PNG bytes), `online`, `max_players`, `sample` (`Vec<(String, u128)>`, a name and the UUID
the list shows) and `hide_players` start as vanilla's answer. `hide_players` leaves out the whole players part;
`cancel` closes the connection without an answer. At most 64 sample entries are kept, and an icon that is not a PNG
is dropped. An answer longer than a client reads (32767 characters) is replaced by the plain one, and so is any answer
the mods do not finish within half a second. With no listener the request is not put to the game thread at all.
The legacy ping of pre-1.7 clients is not asked.
`host.player_last_played(uuid)` answers when a player, on or off, last played (`Option<i64>`, milliseconds since the Unix epoch). A player who is on reads the current time. A player who is off reads when their player file was last saved, which is their leaving, or a periodic save of a player who has since gone. `None` means the server has no file for that UUID, so the player never joined, and also that no world is open. For a player who is not on, `player_last_played(uuid).is_some()` is Paper's `hasPlayedBefore`.

## Turning bots away

Two hooks hear a connection before the server has spent anything on it. Both run off the game thread and have no
`Host`, so keep what they need in your mod behind a `Mutex` or atomics, answer quickly, and log or act on the world
later from `server_tick`.

`connection_accepted` hears every socket the listener accepts, with its IP `address`, before a byte is read: status
pings, the legacy ping, logins and sockets past the connection limit. `Flow::Cancel` closes it with no reply. It runs on
the listener's thread, so while it runs no other connection is accepted.

`player_login_start` hears a login's `address`, `name`, `protocol` and `host` before encryption and the Mojang lookup.
`Flow::Cancel` disconnects the client with `reason`, or a plain "Disconnected". The name is only what the client claims;
`player_login` hears the authenticated one later.

Behind a proxy, `address` in all three hooks (these and `server_list_ping`) is the proxy's.

## Resource packs

`player.push_resource_pack(host, ResourcePackOffer)` offers one player's client a pack while they play, as
`ClientboundResourcePackPushPacket` does; `player.pop_resource_pack(host, Some(id))` takes it off again, and `None`
takes off every pack the server pushed, the `resource-pack` of `server.properties` included. Build the offer with
`ResourcePackOffer::new(id, url)` and set `sha1` (40 hex digits, or empty for no check), `required` and `prompt`.
A pack pushed with the id of one the client holds replaces it; other ids stack. The client downloads the zip itself,
so the URL must be reachable from that player.
Like vanilla, popping does not retract an offer still waiting in an unanswered consent prompt;
accepting that prompt can load the pack later. It is not a pending-offer cancellation API.

`resource_pack_status_v2(player, name, pack, status)` hears the answers with the pack's id, including while the
player is dead; `resource_pack_status(player, name, status)` keeps its three arguments and its firing point.
`required` changes only
what the client's screen offers: the server does not disconnect a player who declines a pack a mod pushed (it does
so only for the `server.properties` pack), so a mod that needs the pack kicks on status 1 or 2 itself. Answers to the
`server.properties` pack are given before the player has joined and are not heard. Both calls return
`Result<(), PlayerPackRefusal>`: `Client`, `Stale`, `NoConnection`, and for a push `UrlTooLong` (over 32767
UTF-16 code units), `HashTooLong` (over 40 UTF-16 code units) and `BadPrompt` (text the boundary refuses); a refused
call sends nothing. Characters outside the BMP count as two code units.

## Chat lines and respawn

Keeping a public chat line from some players (an ignore list, a chat channel, a party chat): the `chat_recipient`
hook is asked once for each placed receiver, the sender included, before any of them is sent the line, with the
`sender`, `sender_name`, the `message` players see and the `recipient`. Set `hidden` and that one receiver is sent
nothing, no chat index and no pending acknowledgement; the others still get the line signed as it was sent, so its
signature verifies for them. It covers a player's chat after `server_chat` let it through and `/say` and `/me`, signed
or not; whispers (`/msg`) are not public and are not asked here. It is not a second `server_chat`: that hook is heard once
for a typed line and cancels it for everyone, while this one is per receiver and also covers `/say` and `/me`. With no
listener nothing is asked or allocated. A wasm listener's fault or timeout answers nothing, so the line is sent. The
server's log keeps every line, hidden or not.

Keeping one player's whisper from one recipient (an ignore list that also covers `/msg`, a mute, a channel that
restricts who may whisper whom): the `whisper_recipient` hook is asked once per target, before that target's incoming
line is sent, with the `sender`, `sender_name`, the `message` the recipient would see and the `recipient`. Set `hidden`
and that one target is not sent the incoming line; the sender's outgoing line is still sent, once per target, and the
command result is unchanged, so an ignored sender cannot probe whether they are being ignored. It covers every
player-to-player path: a guest's packet, a command, captured command output, region roster targets, and a command
another region forwarded for its targets. Console, command-block,
and other non-player whispers are not asked and are always delivered. It composes with
`player_hide_messages` of `PlayerMessageKind::Whisper`: either control hiding the line is enough, and neither changes
the other's state. With no listener nothing is asked or allocated. A wasm listener's fault or timeout answers nothing,
so the line is sent. The sender's state may be swapped in: a guest's packet and command paths ask inside that guest's
turn, so work that must run outside every player's hook (respawning, say) has to be deferred, to `server_tick` for
example.

`player.respawn(host)` presses the Respawn button for a dead player, as their client's does (`PERFORM_RESPAWN`): they
are placed at their respawn point or the world spawn and `player_respawned` is heard. Call it outside every player's
hook (from `server_tick`, say). It returns `Result<(), RespawnRefusal>`, and each refusal changes nothing, checked in
this order: `Client`, `InPlayerHook` (a player's state is swapped in), `Stale` (no player on this server behind the
handle), `NoConnection` (a fake player, or the world's own player in a single-player world, which respawns through its
own screen) and `Alive` (health above 0 and the game not won: the case the button ignores; a player who has won the game and is watching the End poem is respawned even alive, on the next server tick, as the button does).

`player.set_velocity(host, [x, y, z])` sets a server player's velocity in blocks a tick and sends it to their client, as
Paper's `Player.setVelocity` does (`player_set_velocity`, `WorldOnly` access). The value replaces the player's velocity,
where `entity_push` adds to it, and the client moves by it from its next tick. It returns `false`, with the velocity
unchanged, for a stale or unavailable player, a displaced outer player or a component that is not finite.
`entity_set_velocity` refuses players.

`entity.move_self(host, [dx, dy, dz])` moves an entity immediately, in blocks, through the collision sweep,
step-up and ground check (`Entity.move(SELF)`, `WorldOnly`). Use this for a conveyor or moving platform, not
`set_velocity` or a teleport. A player's own walking and look remain independent; this does not dismount
or rotate a rider. A valid move stopped by a wall returns `true`; a stale handle, canceled move, invalid
destination or unsupported body returns `false`.

Use it in the entity's active server level. A connected player must be loaded and using a Horizon client
that negotiated additive movement; vanilla and older Horizon clients are refused before anything moves.
Players sleeping, spectating through another entity, riding, or waiting for a teleport or level arrival
are not moved. Independently simulated mobs, armor stands, dropped items, orbs, falling blocks, TNT,
projectiles, fireworks, tridents, declared general entities and empty vehicles can move; occupied
vehicles, attached and unsimulated entities cannot.

For a declared general entity, `kind(host)` is its registered type, also used by `@e[type=…]`.
`set_rotation` and `/rotate` turn it without leaving its seat. A same-level `teleport_to` or
`/tp` moves the vehicle with its passengers. Targeting a rider directly first requests a
dismount. A canceled dismount leaves the rider in place. Both forms of `/tp` still count
the selected targets in feedback and `execute store result`, as vanilla does. Use `move_by`
on the root to shift a tree by whole blocks without losing the root's velocity.

A part can do this during `general_entity_tick`. A pending `discard` or `/kill` makes the row
unavailable to handles and selectors immediately. Passengers leave at removal, subject to the
mount hook. If the hook vetoes a player's dismount, the server retains the removed
vehicle until the player can leave, including for LAN guests. A general tree cannot
change levels during the general entity tick walk.

## Player rules and sleep

Reads accept `Host`; writes accept `ServerHost`.

| Method | Behavior |
|---|---|
| `may_interact(host, pos)` | Checks spawn protection and the world border for the player. Returns `None` if the player is unavailable or in another level. Check applicable build and item rules before a write as well. |
| `may_use_item_at(host, pos, face, stack)` | Applies `Player.mayUseItemAt`: builders may use the item; adventure and spectator players need matching `can_place_on`. |
| `can_harm(host, other)` | Applies `ServerPlayer.canHarmPlayer`, including the `pvp` rule and teams. |
| `respawn_config(host)` | Reads the respawn point; `Some(None)` means no point is set. |
| `set_respawn_config(host, config)` | Sets the point as `/spawnpoint` does, including the `player_set_spawn` veto. Refuses stale, unavailable or dead players, unknown dimensions, non-finite yaw and canceled changes. |
| `text_filtering(host)` | Reads the option announced by the player's client. |
| `sleep_ignored(host)` | Reads the sleep-count exclusion setting. |
| `counts_for_sleep(host)` | Reports whether the player counts toward the night skip. |
| `sleep_timer(host)` / `set_sleep_timer(host, ticks)` | Reads or writes `Player.sleepCounter`, from 0 to 109; 100 means slept long enough. The write refuses larger values, fake players, guests in another level and stale players. |

A second disconnect on a guest already leaving is a no-op and keeps the first reason.

Vetoing a player's movement: the `player_move` hook hears each validated movement report whose position or rotation differs from the player's last reported location, after the server's own checks and before the report is committed, with the exact `from`, `to` and both rotations. The last reported location is kept on the player's connection, apart from the accepted position: it is the position given to the listener before it runs, and the destination of every server-side teleport (a join, a teleport in the level, a level change, a respawn, the resend of an unconfirmed teleport and the correction after a veto); `from` is that location. Set `cancel` and the report is not applied; the client is sent back to the accepted position and rotation. The veto adds no anticheat violation of its own, but the report was already seen by the server's own checks and by the anticheat's record of the client's ticks before the hook, so what a violation of those would have done still happens. The engine applies no threshold, so a mod that wants to ignore small moves compares the two positions itself (`(to - from).length() < 1.0 / 16.0` skips anything under 1/16 of a block). A held report is ruled on in the same tick; that player's later packets (further reports, the end of the client tick, pongs) wait in order behind it, then go on in that tick, so each later report is heard from the one before. A report is out of time at its 21st tick, counting the tick it was held at as the first: it is dropped with the correction, never committed, even when a ruling arrives after that; a disconnect, teleport or level change drops it cleanly. Not heard: the first tick in a level (the tick after a join or a level change; the second is heard), a player riding something (`vehicle_moved` hears the vehicle), any teleport (its confirmation is validated and committed without the hook, at the teleport's target, and so is the veto's own correction; a report that arrives while a teleport is unconfirmed is not heard either) and a passage crossing (its caller reads the position at once, so the report is committed in place). The first report after a teleport that passed validation is heard, with the teleport's destination as its `from`. With no listener nothing is held or copied; with one, the cost is a held report for each moving player a tick. A fault or an epoch timeout in a wasm listener answers nothing: it is not a veto and the report is committed, like every cancellable hook; the fault is logged, counted against the mod and stops the mod's group for the session. A native listener that never returns is out of scope: it blocks the game thread like any native code, and the 20-tick deadline covers only a report held pending across ticks.

Reading every movement packet (an anticheat): `player_move` hears only a report whose position or rotation differs from the last reported one, so a stand-still or ground-flag packet never reaches it. The `player_move_packet(player, to, to_rotation, on_ground, has_position, has_rotation)` hook is heard once for every validated movement packet of a guest, also one that changes nothing, with the packet's own on-ground flag as the client sent it and whether the packet carried a position and a rotation (a status-only packet carries neither, and `to` and `to_rotation` then repeat the player's own). It is heard with the player's state swapped in, before `player_move` hears the same packet, and cannot cancel; a veto stays `player_move`'s. A guest is heard at most 8 packets a tick (`MOVE_PACKET_BUDGET`); the ones over it wait, in order, for the next ticks, at most 256 of them (the oldest are dropped past that), so one client cannot make the listeners run for its whole backlog at once. Not heard: the first tick in a level, a teleport's confirmation and a passage crossing. With no listener nothing is queued.

## Text conversions

`host.text_from_json(json)` reads one JSON or SNBT component the way `/tellraw`
does and returns `Result<Option<Text>, TextFormError>`: `Ok(None)` when it does
not parse as a single component, `Err` when the text is over the size or
nesting limits. An object needs one content key (`text`, `translate`, `keybind`,
`score`, `selector`, `nbt` with a source, or an inline object); a `type`
binds alone and the other content keys are ignored, a null `type` counts as
absent. `text` must be a string, `extra` a non-empty list (null counts as
absent), `selector` a selector and `nbt` an NBT path that parse, and a style
field that is present and wrong (`color`, `shadow_color`, the format flags,
`click_event`, `hover_event`, `insertion`, `font`) refuses the whole component.
A translation's `fallback` and an `nbt` component's `interpret`, `plain` and
`separator` of the wrong kind are dropped instead. An object whose only content
key is `index` is refused, as in vanilla; Horizon follows vanilla there. JSON
escapes such as `\u0041` are decoded.

`host.text_from_legacy("§cRed")` reads `§` formatting codes as
the font draws them; `&` codes are not read, so replace `&` with `§` first.
Both work on either side.

`text.plain()` returns the characters of a `Text` and its children with no
styling, as Adventure's plain-text serializer writes them, apart from translation
placeholders. A translation uses its
`fallback` template with each plain `%s` replaced by the next argument's plain text
(`%1$s` and `%%` stay as written, unlike `render`; this is not Adventure's behaviour for those),
and the key when there is no fallback; a selector gives its pattern unresolved,
and a score, an NBT path or an inline object gives nothing. An advancement's
title is `host.advancement(id)` then its `display.title`; call `plain()` on it.

## Server clock, rules and distances

`level.set_clock_time(host, ticks)` does what `/time set` does in that level's
default clock; `time_skip` fires with cause `mod` and a mod can keep the old
time. `level.set_game_rule(host, "keep_inventory", GameRuleValue::Bool(true))`
does what `/gamerule` does and fires `game_rule_changed` with no actor. Both
return `false` for a stale handle, a client, or a value the rule refuses.

On a server, `host.tick_times()` returns the last 100 tick durations in
nanoseconds (the tick numbered `n` at index `n % 100`; `tick_stats()` has the
average). `host.tick_rate_is_frozen()` reads `TickRateManager.isFrozen`
(`/tick freeze`), returning `Some(true)` while ticking is frozen (including
during `/tick step` ticks), `Some(false)` when running, and `None` on a client.
`host.server_view_distance()` and `host.server_simulation_distance()`
read the distances in chunks; `host.server_set_view_distance(d)` (2 to 32) and
`host.server_set_simulation_distance(d)` (0 to 32) change them live on a
dedicated server and return `false` otherwise. `server.properties` is not
written.

Mob and packet diagnostics are separate switches that are off by default.
`host.mob_cost_sampling(true)` times each mob's own tick, riders included, summed
by level and mob type; `host.take_mob_costs()` returns what was sampled since the
last call, costliest first, and clears it. `host.count_packets(true)` counts every
player's play packets by id and direction, for the whole server;
`player.take_packet_counts(host)` returns one player's counts since the last call
and clears them. Both switches return `false` on a client.

A timed profiler session answers a `/spark profiler` style command. `host.profiler_start(ProfileScope::new(level, duration_ticks, filter))`
starts it from the next tick for 1 to 72000 ticks and returns a `ProfileHandle`; the engine ends it itself and
keeps the report until the next session. `host.profiler_report(handle)` returns a `ProfileReport`: each mod hook's
calls and inclusive nanoseconds (`mods`; `mod_calls_dropped` counts calls the profiler had no room for on a very
busy server), the tick's named steps (`systems`, e.g. `tick_mobs`, `tick_items`), mob types, block entity types and,
at `ProfileLevel::Chunks`, chunks, each list costliest first and cut to 64 rows; `filter` keeps the rows whose name
contains the text. `host.profiler_stop(handle)` ends it early. Entity types are mobs only; the other entity kinds
show as their step. Nothing is timed while no session runs. `ProfileRefusal` names why a start did nothing
(`ModProfilerBusy`: `/modprofile` or a trace holds the mod timings). `host.event_trace_start(player_uuid, limit)`
records every mod listener that ran in that player's turns (all listeners for `None`) as an `EventTraceEntry`
(`hook_name`, `mod_id`, `nanos`), up to `limit` (4096 at most); `event_trace_take` drains them and `event_trace_stop`
ends the trace. A trace does not say whether a listener cancelled its event.
`player.outbound_queue(host)` returns the packets and bytes waiting to leave a player's connection and whether the
tick still holds some (`OutboundQueue`); `host.block_state_registry_size()` and `host.biome_registry_size()` return
the lengths of the block state table and of the world's biome table.

## Protecting sign text

A town mod can let visitors write on a sign when they place it and reserve later
edits for staff. In the server hook `player_open_sign_pre`, use `event.placed`,
`event.player` and `event.sign.position(host)` to decide whether to return
`Flow::Cancel`. The `front` field identifies the side. Refusing the editor grants
no write permission and sends no `player_open_sign` notice. Refusing the first
edit still leaves the placed sign in the world. Sign commands, wax and dyes keep
their usual interaction rules.

## World mutation: chunks, blocks shown and placed as a player

For mods that write blocks by other means (an editor's own section writes, a schematic) and then have to make the game and the client agree. Server only. Each method returns `Result` and names every refusal; a refusal changes nothing.

| Method | Behavior |
|---|---|
| `level.relight_chunks(host, &[[cx, cz]])` | Queues the given loaded chunks of the level in place, and the loaded chunks around them, to be lit again whole at the level's next light update, as `edit_blocks` and `level.check_light` queue theirs; nothing is lit during the call. A column whose eight neighbours are not all loaded waits until they are. The light that changed goes to the players who see it. There is no completion event: read the light on a later tick (`level.brightness`), or `chunk.resend` once it is there. Returns how many columns were queued, the ring included (columns not loaded or already waiting are not counted). Refuses with `ChunkRefusal::{Stale, Client, NotInPlace, TooManyChunks { asked, max }}` when the call has more than 256 chunks or would take the level's queue past 4096 columns; `max` is what a call may take now. |
| `chunk.resend(host)` | Queues the loaded chunk to go whole (light, block entities, biomes) to its watchers at the end of the tick, as an `edit_blocks` chunk does. `Ok` with nothing sent when nobody watches. Refuses with `ChunkRefusal::{Stale, Client, NotInPlace, NotLoaded}`. |
| `player.sees(host, target)` | Whether the player's client is shown `target` by the tracker's rule (`ServerPlayer.broadcastToPlayer`): a spectator only to spectators watching through their own camera, a player hidden with `hide` only to players of at least that level. Distance is not part of it. Refuses with `PlayerWorldRefusal::{Client, Stale, NoConnection}` (a fake player is no viewer or target). |
| `player.ack_block_changes(host, sequence)` | Acknowledges the player's block actions up to `sequence` for an action a mod handled on its own channel; the ack goes after the next tick's block changes, taking the maximum pending sequence. A lower value after a higher one has no effect. Any nonnegative value is accepted; a value too high can end pending client predictions early. Refuses with `Client`, `Stale`, `NoConnection` and `NegativeSequence { sequence }`. |
| `player.show_block(host, pos, state)` | One block update to that player alone; the world is unchanged and the real block returns when it or its chunk is next sent, so a mod sends it again while it wants it shown. The override is not remembered and does not itself acknowledge or clear pending client predictions. Refuses with `Client`, `Stale`, `NoConnection`, `UnknownState` and `PositionNotSendable { pos }` (y outside -2048..=2047, x or z outside -33554432..33554432: the packet's position wraps there). |
| `player.revert_block_change(host, level, pos)` | The undo of `show_block`: one block update to that player alone with the block the world has at `pos` now, so a fake block (a preview, an edit's outline) goes back to the real one without a chunk resend. The world is not changed. Refuses with `Client`, `Stale`, `NoConnection`, `StaleLevel`, `OtherLevel` (not the level the player is in), `OutOfWorld { pos }`, `NotLoaded { pos }` (the chunk is not loaded) and `PositionNotSendable { pos }`. |
| `player.place_block(host, level, pos, state, update_neighbour_shapes)` | `level.set_block` with a placement's flags (neighbours told and, unless `update_neighbour_shapes` is false, their shapes updated; the block entity follows that write), then `Block.setPlacedBy` of the block standing there (including `BlockPart::set_placed_by` with no placer and no stack, and no item part notice), in the player's turn (a bed gets its head, a door its upper half). It is not vanilla's use-on and not "as player" in the full sense: no survival, obstruction, build-permission or spawn-protection check, no `placed_block` advancement or statistic, no sound, no game event, no item used, and `setPlacedBy` gets no placer. Refuses with `Client`, `Stale`, `Dead`, `StaleLevel`, `OtherLevel` (not the level in place, where the player is), `UnknownState`, `OutOfWorld { pos }`, `NotLoaded { pos }` and `Unchanged` (that state already stands there). |
| `level.set_placed_by(host, pos, stack)` | Runs `Block.setPlacedBy` for the block already standing at `pos` with no placer and an optional read-only `stack`: vanilla `setPlacedBy` work followed by `BlockPart::set_placed_by`. Does not notify `ItemPart::on_block_placed_by`. Writes through `ServerHost` join the active transaction, if any. Returns `Ok(true)` when run, `Ok(false)` for a stale/parked handle, client, or unloaded/out-of-height position. |

`edit_blocks` leaves out the runs in chunks that aren't loaded. A mod that writes far from the players (a block
log's rollback) loads those chunks first and keeps them while it writes: `chunk.set_transient_forced(host,
controller, operation, true, false)` on each chunk, under one `operation` id of its own; then, once `chunk.loaded(host)`
is true for all of them (check each tick, or count the `chunk_load` hooks), the edit, with `block_entity_replace_data`
for the chests and signs it restores; then the same call with `false` lets them go. The ticket is never saved, so a
restart in the middle leaves nothing held. Load a large area in batches: each forced chunk stays in memory until its
ticket goes.

A chunk loader can farm monsters with nobody near: register its controller with `TicketFootprint::Compact1x1` (the
centre chunk) or `Compact3x3` and, on a dedicated server, hold the centre chunk with
`chunk.set_transient_loader(host, controller, operation, ChunkLoader::at(block), true)`, where `block` is the loader's
block in that chunk (a saved `set_mod_forced` ticket with natural spawning needs no extra call: its owner block is the
loader). Monsters then spawn and despawn by their distance from that block as from a player there: none within 24
blocks, none past 128, and they take no room in players' mob cap. Each centre holds at most 12, and no more than the
monster limit (70) leaves after the hostile mobs within 128 blocks of its block. With several loaders in one chunk, one
of them stands for it: one that spawns monsters, then the larger. Each chunk with room gets one attempt on every tick
monsters spawn, chunks near a player spawn as usual, and cage spawners still need a player.
`ChunkLoader::at(block).without_monsters()` spawns none but keeps the rest.

Where Horizon differs from vanilla: vanilla sends and relights per edit and has no call that lights a set of chunks at once, so `relight_chunks` only queues the work (256 chunks a call, 4096 columns waiting) and never stalls the server thread; `show_block` and `place_block` check the position and the state before anything runs, where vanilla's packet and `setBlock` would wrap or ignore them.

A command usage may also name `<pos:vec3>` (`Vec3Argument.vec3()`): the point typed, delivered as `CommandArgumentValue::Vec3([f64; 3])`. A whole x or z is the block's centre (`1` is `1.5`) and y is as typed; relative and local coordinates resolve against the command's source. Fewer than three numbers, or text, is a parse error and the command does not run.
## Console and player limit

For a mod that mirrors or drives the server's console (a Discord console channel, a remote assistant) or
sets how many players may be on. Server only.

| Call | Behavior |
|---|---|
| `console_line` hook | Every accepted line the server logs (what its console prints and `logs/latest.log` keeps, including flood notices written to the log): `level` (`INFO`, `WARN` or `ERROR`), the `thread` it names and the `message` without time or thread. Runs on dedicated and integrated servers: lines are collected from every thread starting on the first tick a mod listens, heard on the server thread at the start of the next server tick in the order logged so a listener may use the host, and undelivered lines are discarded at server shutdown. A line a `console_line` listener logs itself is not collected, so a listener that logs what it hears does not feed itself. At most 4096 earliest lines wait between two ticks, each kept to its first 8192 bytes of `message` and 128 of `thread` (cut at a character boundary); newer lines still reach the operator log while their tap copies are dropped; a `console_line_v2` listener hears the same lines with that dropped count in `dropped` on the first event of the batch (`0` on subsequent events). Lines logged before the first tick a mod listens are not heard. Paper has no event for this (plugins add a Log4j appender), and neither has NeoForge. |
| `host.commands().run_command_with_output(line)` | `run_command` with its feedback kept, on the same run path and source (the console's: one leading slash dropped, permission level 4, from the overworld's spawn): the same `CommandResult` as `entity.run_command_with_output` (see [server commands](server-commands.md)), with `success` (what `run_command` returns) and `feedback`, what the console would print as plain text, at most 256 lines of 4096 bytes each (further lines dropped, a longer one cut at a character boundary). Only the command's own feedback is kept, never lines logged meanwhile. A command that ran and failed is `success: false` with its message in `feedback`. A line run where no server is open to players, or empty once whitespace and the slash are dropped, runs nothing and is `success: false` with no feedback, as `run_command` answers `false` for it; there is no refusal type, as nothing here tells those apart from a failure that `run_command` cannot. The dedicated console's own commands (`stop`, `op`, `whitelist`, `ban`) are not reached and answer as a command that failed. A call made while another one runs captures its own feedback; the outer capture keeps what it had. |
| `host.log_file()` | The path of the `latest.log` this run writes (`logs/` under the game's home, beside `server.properties` on a dedicated server). It is a plain path: relative when the game's home is, and whether the file exists or could be opened is not checked. Read-only for the mod, and no lines are copied: listen to `console_line` for those. Not on wasm (a wasm mod has no file system). |
| `host.commands().command_info(label)` | Paper's `Server.getCommandMap().getCommand(label)`: the command the label names (a leading slash dropped), as a `CommandInfo` with `name`, `aliases` (vanilla's roots that redirect to it), `usages`, `level` (the lowest a mod's usages ask, or vanilla's permission) and `vanilla`. A native mod's registered usages are looked up first, then vanilla's root, with an alias resolved (`tp` gives `teleport`). `None` when neither has it. Reads only. Horizon has no permission nodes, so the level is the answer; the owning mod is not reported. |
| `host.commands().command_names()` | The root names of every command the server answers, native mods' and vanilla's (aliases included), sorted, each once. Empty without a server world. |
| `host.commands().detach_reply()` / `host.commands().reply_later(handle, line)` | A reply a command gives after it returned, as a plugin keeps the `CommandSender` and writes to it from a task. Inside a `run_mod_command` listener `detach_reply` keeps the command's source and returns a `CommandReplyHandle` (`None` anywhere else, and for a player's command with no acting player); the handle is `Copy`, one handle may answer many times, and the 64 newest of a session are kept. `reply_later` tells that source the `Text` as `feedback` would have: the console's line goes to the server log (one log line per text line, control characters turned into spaces, each cut at 4096 bytes), a player's goes to their chat (not while `send_command_feedback` is off), a command block's or minecart's to its last output. A silenced source and a command block that is gone take the line and drop it, as vanilla's do. Refuses with `CommandReplyRefusal::Unknown` (a handle the game did not give out, or let go), `SourceGone` (the player left) or `BadText` (deeper than 512 component nodes), delivering nothing. RCON's reply has been sent when the command returned, so a delayed answer to an RCON source goes to the log as the console's. |
| `host.server_max_players()` / `host.server_set_max_players(n)` | Paper's `Server.getMaxPlayers` and `setMaxPlayers`: the limit logins are refused beyond and the server list shows, live. The read is `None` where no server is open to players, its one reason. The write takes effect from the next login and ping, changes players already on nothing, and does not write `server.properties` (a restart goes back to it, as Paper's does; the management protocol's `max_players` setting does write it). Zero is taken. Refuses, changing nothing, with `PlayerLimitRefusal::NotOpen` or `TooHigh { maximum }` for a limit above `i32::MAX`, vanilla's `int`. |
| `host.server_ban_list(kind)` | Paper's `Bukkit.getBanList(BanList.Type)` and `getEntries`: the entries of the name bans (`BanListKind::Players`, `banned-players.json`) or the address bans (`BanListKind::Ips`, `banned-ips.json`), as the files hold them, each with its `created`, `source`, `expires` (none for a ban that does not end) and `reason`. Read only, live. An expired ban stays listed until the server checks it. Empty on a client, an integrated server and where no server list is loaded. |
| `ban_changed` hook | An entry was added to or removed from the name or address ban list, whatever changed it (`/ban`, `/pardon`, `/ban-ip`, `/pardon-ip`, the management protocol, the chat filter, the anticheat): the list (`BanListKind`), `added` and the entry as `server_ban_list` reports it. A `clear` says one removal per entry. Heard at the start of the next server tick, in the order made; a change before the first tick a mod listens is not heard. At most 4096 wait between two ticks, the oldest dropped with no notice. A ban that merely runs out is not reported as a removal; track expiry with the `expires` field of `BanRecord`. Paper fires no event for it. |
| `host.whitelist_add(uuid, name)` | Paper's `OfflinePlayer.setWhitelisted(true)`: adds the player to the dedicated server's whitelist (`whitelist.json`, saved at once) and returns `true`. It returns `false`, changing nothing, when the UUID is already listed, when the name is not 1 to 16 ASCII letters, digits or underscores, where no server list is loaded, and when the list could not be saved (the failure is logged; the list is put back as it was, but if that save fails too the file may differ from the list). An online player is not kicked, and the whitelist's on or off state is not changed. Server only. |
| `host.server_whitelist()` | Paper's `Bukkit.getWhitelistedPlayers()`: the entries of the dedicated server's whitelist (`whitelist.json`) in the list's order, each a profile with its UUID and name and no properties (the file keeps none). Read only, live. Empty on a client, an integrated server and where no server list is loaded. Adding or removing an entry is a separate call. |
| `host.server_is_whitelisted(uuid)` | Bukkit's `OfflinePlayer.isWhitelisted`: whether the UUID has an entry in the dedicated server's whitelist, read live. It answers the entry, not the gate, so an op who is not listed is false. False on a client, an integrated server, and where no list is loaded. Read only. |
| `host.whitelist_remove(uuid)` | Paper's `OfflinePlayer.setWhitelisted(false)`: removes the player with this UUID from the dedicated server's whitelist (`whitelist.json`, saved at once) and returns `true`. It returns `false`, changing nothing, when the UUID is not listed, where no server list is loaded, and when the list could not be saved (the failure is logged; the list is put back as it was, but if that save fails too the file may differ from the list). An online player is not kicked, and the whitelist's on or off state is not changed. Server only. |
## Inventory, ender chest and saved data

For mods that copy or edit a player whole (a player-data sync, `/invsee`, `/endersee`). Server only, online players only: a handle for an offline player, a stale one and a client answer `None` on a read and a named `PlayerDataRefusal` on a write.

| Method | Behavior |
|---|---|
| `inventory_slots(host)` | The non-empty slots by `Inventory`'s numbers, lowest first: 0 to 35 the main inventory (0 to 8 the hotbar), 36 feet, 37 legs, 38 chest, 39 head, 40 off hand, 41 body, 42 saddle. A stack mods can't be handed (an item the world lacks, as a removed mod leaves in a save) is left out. `None` when no online player is behind the handle. |
| `set_inventory_slot(host, slot, stack)` | `Inventory.setItem`: `None` empties the slot; there is no item check, so a worn slot takes any item. The client is sent the slot with the tick's inventory sync, and an open inventory menu shows the written stack. Returns `Result<(), PlayerDataRefusal>`; each refusal writes nothing: `Stale` (no online player), `Client`, `Dead`, `SlotOutOfRange { slot, last: 42 }` (never a panic), `Stack(StackWriteError)` (a count or damage the item does not allow, an item the world lacks) and `Unreadable` (the slot holds a stack `inventory_slots` leaves out; empty it with `None` first to give that stack up). |
| `update_inventory_slot(host, slot, stack)` | The slot's own stack changed in place, as code edits it (an energy item charged in an armour slot): when the slot holds the same item, it takes `stack` with no equip sound and no equip game event, so a worn stack rewritten every tick is not heard each tick; attribute modifiers and the client's slot follow. Another item or an empty slot is an equip, written as `set_inventory_slot` writes it. Refuses as `set_inventory_slot` does. |
| `ender_chest(host)` / `set_ender_chest_slot(host, slot, stack)` | The same pair for the 27 ender chest slots, 0 to 26, with `SlotOutOfRange { last: 26 }`; an open ender chest menu shows the written stack. |
| `give_stack(host, stack)` | Gives one stack as `/give` does: matching stacks, then empty slots, and what does not fit is thrown from the player's eyes for that player alone, with no pickup delay. Refuses with `Stale`, `Client`, `Dead` or `Stack`, giving nothing. |
| `take_inventory(host)` | Takes everything the player carries (slots 0 to 42, as `inventory_slots` lists them) out of every slot in one write and returns it, as `inventory_slots` lists it, the slots now empty: a grave collecting a keep-inventory player's items. It is the one write a dead player allows. Refuses, taking nothing, with `Stale` (no online player behind the handle) and `Client`. A player carrying nothing returns an empty list. An open transaction journals it: an abort restores the items. |
| `swap_hands(host)` | Trades the main and off hand stacks, as the F key does for a player who is not a spectator. Returns `true` when they were swapped. The `player_swap_hands` hook is not heard for this call, and an item in use is not stopped. Refused with `false`, nothing changed, for a spectator, a client, and a stale or dead handle. |
| `drop_selected(host, whole_stack)` | `Player.drop(true)` as the drop key does: the selected stack thrown from the eyes, one item or all of it when `whole_stack`. Returns `true` when a stack was thrown; `false` for an empty hand, a spectator, a stack a held item's part or a listener keeps, a client, and a stale or dead handle, with nothing thrown. Nothing is predicted client side, so the next inventory sync shows the removal. |
| `persistent_data(host)` / `set_persistent_data(host, data)` | The compound mods keep on a player (NeoForge's `getPersistentData`), saved with the player under `NeoForgeData`; an empty compound removes it. It is never sent to a client and a change raises no notification. On a death respawn and on the first exit from the End only its `PlayerPersisted` sub-compound is carried over, whatever its type, and every other key is lost; dimension changes, later End exits and teleports keep all of it. Refuses with `Stale`, `Client`, `Dead` and `TooDeep` (data 512 levels deep or more in the player's file). For ports; new mods use attachments. |
| `host.item_from_snbt(snbt)` | The stack an SNBT item compound stands for, read as a saved item is: `{id:"minecraft:stone",count:3,components:{...}}` (`count` 1 when missing). Returns `None` for text that is not one compound (anything but whitespace after it included), a `count` outside 1 to 99 (refused, not clamped), air and an item the world lacks. It also refuses text over 2 MiB or nested past 512 levels: that is this API's own safety bound, the one place it differs from vanilla, whose SNBT parser has no size or depth limit (deep text overflows its stack); the figures are binary NBT's limits, taken so mod-supplied text cannot overflow the parser. |
| `host.item_to_snbt(&stack)` | The stack written as an SNBT item compound, as a saved item is and `Tag.toString` prints it; `item_from_snbt` reads it back to the same stack. Components the item has by default are left out. Returns `None` for air, an item the world lacks, a `count` outside 1 to 99, and components SNBT text cannot carry: an infinity, NaN or negative zero, text over 2 MiB, or nesting past 512 levels. |

A stack in an inventory slot, the ender chest or `give_stack` keeps all its components. Mods that move inventories between servers can write back a stack read from a slot unchanged. `item_from_snbt` does not apply the item's stack or damage limits, so its result can still be refused on write with `Err(Stack(StackWriteError))`.

Player inventory writes use vanilla numbers: 0 to 35 main (0 to 8 hotbar),
36 to 39 armour feet to head, 40 offhand, 41 body, 42 saddle.
`ItemPlace::PlayerSlot` uses 100 to 103 for armour and -106 for offhand.
The inventory menu has no slot for body or saddle. The player data writes
(`set_inventory_slot` and `update_inventory_slot`, `take_inventory`, `swap_hands`, `set_ender_chest_slot`, `give_stack`, `set_persistent_data`)
are undone by an open transaction abort; equipment effects and overflow drops
wait for the outermost commit. `drop_selected` is not undone: the thrown item is already an entity in the world, and putting the stack back into the slot would duplicate it.

## Scoreboard teams

`host.team(name)` gives a team handle or `None`; `host.add_team(name)` makes a new team (`Err(NameTaken)` when it exists,
`Err(Unavailable)` for an empty name, one with a space or one the saved scoreboard could not keep).
`host.team_set_color(team, Some(TeamColor::Red))` sets its color to one of the sixteen chat colors, `None` for no color,
as `/team modify <team> color` does, and is `true` only when the color changed. `host.team_join(team, holder)` moves a
`ScoreHolder` (`Player`, `Entity` or a `Name`) into the team: `Ok(true)` when it moved, `Ok(false)` when it was on that
team already, `Err(UnknownHolder)` for a holder the scoreboard cannot key and `Err(Stale)` for a team that is gone.
`host.team_leave(team, holder)` takes the holder out of that team (`true` when it was on it) and `host.team_remove(team)`
deletes a team and leaves its members with none. Teams are kept in the world's scoreboard, which the server saves, and
members take the color in every client from the next tick's sync. A team handle resolves again on each call and goes
stale when its team is removed or the world is opened again. Server only: a refused call changes nothing.

`host.team_set_see_friendly_invisibles(team, false)` is `/team modify <team> seeFriendlyInvisibles`: whether members see their invisible teammates (a new team does). It returns whether the value changed, so the same value again, a stale team and a client all read `false`.

Set the text around each member's name with `host.team_set_prefix(team.clone(), Text::literal("[A] "))?`
and `host.team_set_suffix(team.clone(), Text::literal(" +"))?`. An empty component clears that decoration.
Both return whether the text changed and refuse a component that would break the save or team packet.
Use `host.team_set_name_tag_visibility(team.clone(), TeamNameTagVisibility::HideForOtherTeams)`
and `host.team_set_collision_rule(team.clone(), TeamCollisionRule::Never)` for the other two rules.
These correspond to the `nametagVisibility` and `collisionRule` options of `/team modify`.

Read the synchronized values on either side with `team.clone().prefix(host)?`, `team.clone().suffix(host)?`,
`team.clone().name_tag_visibility(host)` and `team.collision_rule(host)`. Each returns `None` if the team is gone.

## Scoreboard objectives, display slots and scores

Use the server host to change the same scoreboard that `/scoreboard` edits and the world saves.
This example awards one point and shows the standings.

```rust
use mod_api::{DisplaySlot, PlayerRef, ScoreEntry, ScoreHolder, ScoreboardError, ServerHost, Text};

fn award(host: &mut dyn ServerHost, player: PlayerRef) -> Result<i32, ScoreboardError> {
    let points = match host.objective("points") {
        Some(points) => points,
        None => {
            let points = host.add_objective("points", "dummy")?;
            points.set_display_name(host, Text::literal("Points"))?;
            points
        }
    };
    host.set_display_objective(DisplaySlot::Sidebar, Some(points))?;
    let entry = ScoreEntry::new(points, ScoreHolder::Player(player));
    host.change_score(&entry, 1)
}
```

`host.objectives()` includes objectives that aren't displayed. `points.settings(host)?` reads the name,
criterion, `read_only` flag, title, render type and automatic display update setting.
`points.set_render_type(host, ObjectiveRenderType::Hearts)` changes how the player list draws the value.
`points.set_display_auto_update(host, true)` copies a live holder's display name on subsequent writes.
`points.remove(host)` removes the objective, its scores and all its slot assignments. A command can do the same.
An `ObjectiveRef` and entries made from it go stale on removal or reopening the world, even if a new objective
has exactly the same name. Look it up again after a world load.

`host.display_objective(slot)` reads exactly `List`, `Sidebar`, `BelowName` or `TeamSidebar(TeamColor::Red)`
(and the other team colors). `host.set_display_objective(slot, None)` clears just that slot. The server
sends an objective and its scores to clients when it is displayed, and stops when the last assignment goes away.

`host.scoreboard_scores(points)?` returns every stored `ScoreRow` on the objective, including offline
players, zero scores and hidden `#` names. Each row has a holder key, signed value and optional display name.
The scoreboard's iteration order is independent of the HUD's sorting and display limit.

`ScoreEntry::new` takes a `ScoreHolder` for a player by profile name, a non-player entity by UUID or a literal
`Name` without selector or wildcard expansion. It doesn't create the score. `host.score_value(&entry)?`
is `None` when absent and `Some(0)` for a stored zero. `host.set_score(&entry, value)` sets it.
`host.change_score(&entry, delta)` adds a signed amount starting at zero and returns the result, wrapping as
a Java integer. `host.reset_score(&entry)` removes it on that objective alone and returns whether it existed.
Use `dummy` for mod-managed scores. As in commands, setting or changing a game-managed score like `health`
returns `ScoreboardError::ReadOnly`, but a reset can still remove it.
Names use command characters (`A-Z`, `a-z`, `0-9`, `_`, `.`, `+`, `-`). Invalid names or criteria, stale
handles, unavailable world access and values that cannot be saved and sent are refused without a partial edit.

`host.scoreboard_score(holder, objective)` reads a holder's score on one objective of the world's
scoreboard, the value `/scoreboard players get <holder> <objective>` shows. The holder is the
scoreboard's key: a player's name, an entity's UUID as text, or a name as written. It returns
`None` when the holder has no score on that objective, the objective does not exist, or on a
client and a remote world (the server keeps the scoreboard).

## Spectator target

`player.spectator_target(host)` is the entity a spectating player's view is on (`ServerPlayer.getCamera`, Paper's `Player#getSpectatorTarget`): `Some(Some(entity))` while they watch one, `Some(None)` through their own eyes (or through a camera that has no entity handle: a dragon part, primed TNT, a falling block), and `None` for a stale, offline or fake player and on a client. A voice-chat mod uses it to let a spectator hear as the player they watch. The `player_start_spectating_entity` and `player_stop_spectating_entity` hooks tell the changes.

`player.anti_xray_active(host)` says whether a terrain view a mod selected for the player (`player_set_terrain_view`) applies to the level they are in now, so a mod that copies blocks the client holds can warn that the client's terrain is not the world. It reads `None` for a stale, offline or fake player and on a client. Horizon has no built-in anti-xray: the rules come from a mod's terrain view.

## Letting a refused move stand

The server refuses a player's move that covers too much ground in one packet (`MoveFail::TooQuickly`), that the blocks stop short of where the client claims to be (`Wrongly`) or that puts the player into a block they did not already touch (`ClippedIntoBlock`), and sends the client back. The `player_move_check` hook (Paper's `PlayerFailMoveEvent`) is asked once for each check a move fails; return `Flow::Cancel` and that check is skipped, so the move stands with no correction and no log line. It is asked only while a mod listens, never for a move a mod's own `entity_move` decision refused, and not for the single-player owner or a spectator, sleeper or passenger. It takes no `Host`: a mod that exempts players by permission keeps its own set, filled at `player_login`. A creative-flight or camera mod uses it for speeds and for noclip.

## A player's own weather and time

`player.set_weather(host, rain, thunder)` (`Player#setPlayerWeather`) makes that player's client show rain and thunder of those strengths (0 to 1, rain above 0 is raining) whatever the level's weather does, and `player.set_time(host, ticks, relative)` (`Player#setPlayerTime`) sets their day clock: `ticks` more than the level's when `relative`, or fixed at `ticks` with the clock stopped. Each is sent at once and kept: the level's weather changes no longer reach that player, and a level's time jump (`/time set`) reaches a relative one with their offset and a fixed one not at all. `player.reset_weather(host)` and `player.reset_time(host)` send the level's own again. A change of level and the player leaving also end them. All four return `false` for a value that is not finite, a stale, offline or fake player, a player in another level than the one in place, and on a client. A region mod uses them for a weather or time lock inside a region.

## Compass target

`player.set_compass_target(host, [x, y, z])` points that player's compasses at a block of the level they are in (`Player#setCompassTarget`), by sending them the spawn position. Recovery and lodestone compasses keep their own targets. The game sends the world's spawn again on a respawn, a change of level and `/setworldspawn`, which replaces the target; a mod that wants it to stay sends it again then. It returns `false` for a stale or offline player and on a client. A ray cast for `/locate`-style commands is `entity.pick(host, distance)`.

## Advancement progress

For mods that carry a player's advancements between servers. Server only. `player.advancements(host)` returns
the progress as the JSON text `PlayerAdvancements.save` writes (each started advancement's `criteria`, with grant
dates, and `done`, plus `DataVersion`), or `None` for a stale or unavailable player and on a client.
`player.set_advancements(host, json)` replaces the whole progress from a JSON object, as a loaded file does:
advancements and criteria this server lacks are dropped, nothing is awarded (no toast, chat line or reward), and
the client receives the full tree with its next update. A hook that replaces the progress while a gameplay grant
runs does not make that grant complete an advancement: what it imported is not rewarded. It returns `false`,
changing nothing, for input that is not a JSON object, for a grant date that is not a date this server can send
(a number, other text, a year out of range), and for a player who cannot take it: a stale or unavailable handle, a
dead or not connected player, a client, or a world with no server list.

`player.award_advancement(host, id, criterion)` awards one criterion of a loaded advancement `id` to the player
(`PlayerAdvancements.award`), as `/advancement grant` does: with `criterion` `None` it grants each criterion not yet
granted, but nothing at all once the advancement is done. It fires `player_advancement_progress`, pays the
completion's rewards and toast in the player's own level, and queues the progress update to their client.
`player.revoke_advancement(host, id, criterion)` takes a criterion (all of them with `None`) back
(`PlayerAdvancements.revoke`), without touching the rewards already given. Both return whether progress changed,
and `false`, changing nothing, for an unknown advancement or criterion, a fake, stale or unavailable player, and
on a client. An award inside the awarding player's own progress listener is the one completion: a listener that
completes the advancement while it is being completed does not pay a second reward.

## Player statistics

Statistics are read and replaced whole, not one at a time. `player.statistics(host)` returns all of a player's
statistics as the JSON text of their `stats/<uuid>.json` save file, or `None` for a stale or unavailable player and on
a client. `player.set_statistics(host, json)` replaces all of them with a JSON object of that form and returns `false`,
changing nothing, for text that is not an object or for a stale, unavailable or dead player. A statistic the text lacks
goes back to 0, scoreboard criteria follow the changed values, and the client sees them on its next request. Server only;
`player_stat_award` is not heard.

Measuring a client's transaction round trip (a lag-compensating anticheat): send the player a `ping` with `player_send_packet` and hear the answer in `player_pong(player, name, id)`, which carries the number the ping had; the time between the two is finer than the keep-alive average `player_latency` reads. The engine's own pings (a recording's end-of-tick ping, whose id is the server tick) are answered here too, so pick ids that tell apart from small tick numbers. The hook is heard only for a pong that answers a ping the server sent on that connection, once per ping (an unsolicited or repeated pong, or an answer to a ping older than 30 seconds, is dropped), in order with the guest's other packets, with their state swapped in, and cannot cancel; with no listener nothing is queued.
## Online mode of the server

`ConfigServerHost::server_online_mode()` (server side) returns the dedicated server's `online-mode` setting, as
Paper's `Bukkit.getOnlineMode` does. It is `Option<bool>`: `None` off a dedicated server and before it listens,
where a client or an integrated game has no such setting.
## Loaded mods

`ConfigHost::loaded_mod_ids()` (metadata, both sides) returns the ids of every mod loaded at startup, in dispatch
order: the list Paper's `PluginManager#getPlugins` gives for plugins. A mod is loaded when its id is in the list;
the list does not change while the process runs, and a mod the player switched off in Options > Mods still appears.

## Item entities of a level

`level_item_entities(level)` lists every dropped item entity of a level with its complete stack, as
`(entity, stack)` pairs in the level's entity order. It returns `None` for a stale handle, a level not in
place and on a client. An item held out while it ticks is left out. Use `level_entities_in` with a box when only
the items near one place are needed.

A claim mod can keep drops inside a protected region with `item_despawn_pre`.
Check `event.level`, `event.pos` and `event.stack` and return `Flow::Cancel` to give
the drop another 6000 ticks. The `event.item` handle identifies the drop, but
the item is out of the level during its tick. Read its position from the event.

A positive `item_expire` extension runs first and skips this check. Only a drop
that still expires reaches the server's `item_despawn` notice. Pickup, merging,
damage and falling into the void never ask for a lifetime extension.

## Entity broadcast range

`ConfigServerHost::entity_range_percent()` (server side) returns the entity broadcast range the server hosts with,
in percent of vanilla's (`entity-broadcast-range-percentage` of server.properties). It is `100` when no server is
hosting a world, which is vanilla's default. Read only.

## A player who is not online

`host.offline_player_data(uuid)` returns the saved player file of a player who is not connected (`players/data/<uuid>.dat`)
as the vanilla player compound, or None when there is no file, the file is not a compound, or the world is remote. A file
saved by an older version is upgraded to the current format as it is read (and stamped with the current `DataVersion`), so
handing the compound back through `host.set_offline_player_data(uuid, data)` rewrites the file in the current format. It only
reads. `host.set_offline_player_data(uuid, data)` replaces that file whole, the way a save writes it. It refuses with
`OfflinePlayerDataRefusal::Online` while the player is connected, from the start of their login until their connection
has closed and the save of their leave is written: change a connected player through the player writes
(their inventory, ender chest and hands), since their file is written again when they leave. A client or a remote world
gets `NoServer`, and a file that cannot be written gets `Write`; nothing is changed by a refusal.

`level.world_uid(host)` is a stable UUID (`u128`) of a level, made when first asked and kept in `uid.dat` in the level's
folder, so a mod can key its data by it across restarts. `host.pre_login_permission_level(uuid)` gives the permission level
(0 to 4) a UUID holds or will get, for a `player_login` handler that has no `PlayerRef` yet; it returns `None` on a
client and where no server is open to players.

`host.create_offline_player_data(uuid, name)` writes a fresh file for a UUID that never joined, so the writes above have
something to edit: empty inventory and ender chest, full health and food, the world's default game mode, the Overworld at
the world spawn and `bukkit.lastKnownName` set to `name`. It refuses with `OfflinePlayerDataRefusal::Exists` when a file
(or its backup) is already there, and otherwise like `set_offline_player_data`.

`host.translate("death.attack.lava")` gives the language template the server
has for a key, placeholders left in (`None` for an unknown key). A dedicated
server reads `en_us` plus any resource pack on top, so every player gets the
same text. `text.render(host)` flattens a `Text` to plain text through it, with
`%s`, `%1$s` and `%%` filled from the arguments; an unknown key falls back to
the component's `fallback`, then to the key. Styles are dropped, and a score,
NBT value or inline object renders as nothing. Use it to log a death or
advancement message as text without bundling any game file.
