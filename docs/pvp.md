# PvP & HUD

Settings PvP players expect from a client, on **Options → Horizon Settings... → PvP & HUD...**. Every one is
off by default (the crosshair, block outline, hit colour and hitbox options start at vanilla's look): a fresh install looks exactly like vanilla 26.4.1, and
turning one off restores vanilla.

## Fair play

Nothing here tells the player more than vanilla does or plays for them, so the game stays fine on servers
that ban unfair clients. That rules out, on purpose: entities on the minimap, freelook, auto-clicking or any
other automatic action, seeing through walls, and hitboxes beyond vanilla's F3+B. The HUD widgets read only
what this client already has: they send no packet and ask the server nothing, so an anticheat sees nothing new.
The reach widget measures your own last hit and never changes reach. The hitbox options only restyle what F3+B
already shows, and no line gets wider than vanilla's.
Three options do see further than vanilla would at that moment, and some strict servers ban fog or light
changes: clear water and clear lava (below), and a fixed time of day, whose sky light brightens a night.
They are off by default; check a server's rules before turning them on there.
Each feature is built from what it visibly does, never from another client's or mod's code.

## Where it lives

| Part | Code |
|---|---|
| Settings, parsing, the page's rows | `crates/horizon-client-render/src/pvp.rs` (stored in `horizon-extras.txt`, see [extras.md](extras.md)) |
| The page | `pvp_ui.rs` (`Page::Pvp`) on the settings shell: the pages and groups of `pvp::pages()`, HUD widgets first, with a search over all of them |
| Game glue | `crates/horizon-client/src/game/entities/pvp.rs` |
| What the engine draws differently | `horizon_hooks::look` (`Look`, PvP & HUD's fields set each frame from the options by `Pvp::apply`); the engine reads it only in `game/interface/look.rs`, under the `Game::pvp_*` names in `game/entities/pvp.rs` |

A build without `horizon-extras` ([forking.md](forking.md)) has no page to change these, so it plays by their
defaults whatever a copied settings file says (`Game::pvp_options`).

## The page

- A switch's own settings (`Opt::parent`) show under it while it is on. The search finds them either way.
- A number is a slider (`Opt::range`).
- A colour's row shows a sample of it. A press opens its picker under the row and another closes it: the palette
  (with Off and Inverted where the option has them), a field of saturation and brightness, and a slider each for
  hue, saturation and brightness, which the keyboard and a controller use.
- A colour's code (`#RRGGBB`) is beside its sample. A press on it, or typing while the row has the focus, writes
  or pastes another, with or without the `#`; it counts once all six digits are in. Only Inverted and Off, which
  have no code, are named.
- **Reset**, under the preset, puts every option here back to its default, widget corners included. **Undo** takes
  back what changed since the page opened.
- The settings file keeps a palette colour by its name and any other as `#rrggbb`.

## Crosshair (default vanilla's)

- Shape (cross, T, X, circle, square, dot only), arm size 1-12, gap 0-8, thickness 1-4 GUI pixels, a
  colour (Inverted, as vanilla's crosshair blends, or a solid one), a black outline and a centre dot.
- The defaults are vanilla's crosshair: a 15-pixel cross, one pixel thick, inverting what is under it. While
  nothing is changed, vanilla's own sprite draws, a resource pack's included (`Crosshair::changed`).
- There is no switch: a change alone is enough, here and for the block outline and hit colour. Older settings files
  have one for each; where it was off, that part starts at vanilla's (`Pvp::switched_off`).
- Colour on entities: another colour while the crosshair is on a living entity, the same target vanilla's
  attack indicator reads (`crosshairPickEntity`).
- The attack indicator, the F3 axes and the spectator rules stay vanilla's; only the sprite is replaced.
- Cost: the pixels are worked out once per settings change (`CrosshairCache`); a frame adds a few quads.

## Block outline (default vanilla's)

- Colour (solid), opacity 10-100%, thickness 1-4 times vanilla's width, and an optional fill that tints the
  targeted block's faces at 25%. The defaults are vanilla's: black at 40%, vanilla's width.
- With Accessibility's high contrast outline, the colour replaces the bright stroke and the black one stays.
- The fill draws each box of the block's shape (`getShape`, the boxes the outline's edges come from) as
  translucent faces after translucent terrain, 0.002 out from the block. Only while the outline shows.
- Cost: the stroke is vanilla's draw with another colour and width; the fill adds at most a few dozen quads.

## Hit colour (default vanilla's)

- The colour hurt mobs and players flash, and how much of it covers them (0-100%). The defaults are
  vanilla's: `OverlayTexture`'s red over 30%.
- The texel rides in the frame's uniforms (`colored_count.y`, 0 for vanilla's), so changing it costs nothing.
- Shader packs keep vanilla's red (`pack_entities::entity_color`).

## Hitboxes (default vanilla's)

How the hitboxes F3+B shows are drawn. F3+B still turns them on and off, for the same entities, and walls hide them
as before.

- **Eye height line** (`hitboxEyeLine`, default on): the red line at a living entity's eyes.
- **Look direction line** (`hitboxLookLine`, default on): the blue arrow along an entity's view.
- **Line thickness** (`hitboxThickness`, in tenths of a pixel, 10 to 25, default 25): every line's width. Below 1
  pixel a line has gaps. Vanilla's 2.5 is the most: a line is centred on the box's edge, so a wider one would show
  past the hitbox and past a wall's corner. The engine holds that limit too (`look::Hitboxes::line_width`).
- **Hitbox colour** (`hitboxColour`, default white): the box's, solid. The eye and look lines, a rider's yellow
  slab and the ender dragon's green parts keep vanilla's colours.

A mod that replaces the F3+B renderer draws its own. Code: `Gizmos::show_hitboxes`, styled by `Look::hitboxes`.

## HUD widgets (each default off)

Boxes in the screen corners, placed like the minimap and mods' boxes (`extras_hud::Corners`), each in a corner of
its own, with an optional dark background (on by default). F3's debug screen takes the top corners as it does from
mods' boxes. Code: `crates/horizon-pvp-hud/src/pvp_hud.rs` (lines, cache, layout) and `game/entities/pvp.rs`.

- **Armour** (bottom right): each piece worn, head first, with the uses left as a number or a percent, coloured
  like the item's durability bar (green to red). Only what the inventory already shows. **Gap between pieces**
  (`hudArmourGap`, 0 to 16 GUI pixels, default 2) spreads them.
- **Effects** (top right): icon, name and level, time left, for every active effect; in place of vanilla's
  icons there (`Hud.extractEffects`), as the inventory's effect panels show them.
- **Held item count** (bottom right): how many of the held item the inventory and off hand hold; with a bow or
  crossbow, the arrows. Hidden for a single item.

Cost: a widget keeps its lines (`pvp_hud::Widget`) and rebuilds them only when what it shows changes (a piece
takes damage, an effect's second ticks, the count changes); a frame reads a few slots, compares, and adds the
box's quads. With nothing changing, a frame allocates nothing.
- **Ping** (top left): the latency the server's player list reports for you (the tab list's bars as a number); nothing until the server's first latency update, up to 30 s after joining.
  Multiplayer only.
- **Coordinates** (top left): block position and the direction faced (`Direction.fromYRot`), as F3 shows them.
  Hidden whenever F3 is reduced (`reducedDebugInfo`: the option, the game rule or the server), so it never shows
  what the server hides.
- **Server address** (top left): the address you joined (`net::shown_address`: invite codes stay hidden).
  Multiplayer only.
- **Combo counter** (top left): your hits in a row, each counted when the server reports an entity hurt with you
  as the damage's direct entity (`ClientboundDamageEventPacket`: melee and spear hits, not arrows or fire). A
  report that names no attacker counts once, within a second of a swing at that entity. Back to 0 when you are hurt or
  3 seconds pass without a hit. It counts what the game already shows (the target's hurt flash).
- **FPS** (`hudFps`, top left): the frames drawn in the last second, as F3's first line counts them.
- **Clicks per second** (`hudCps`, top left): your left and right presses in the last second, "CPS: 8 | 3".
  Counted from the mouse buttons while playing (no screen open); nothing is sent for them.
- **Keystrokes** (`hudKeys`, bottom left): W A S D, both mouse buttons with their clicks per second, and jump,
  lit while held. The letters follow your key bindings.
- **Clock** (`hudClock`, top right): your computer's local time, HH:MM.
- **Reach** (`hudReach`, top left): for 3 seconds after you hit an entity, how far from your eyes the hit
  landed (the pick's distance to its box), "Reach: 2.87". It reads the pick the attack already used.
- **Speed** (`hudSpeed`, top left): your speed across the ground in blocks per second, over the last quarter
  second; a teleport reads 0.

Each `hud…` option has a `hud…Corner` beside it. With every widget off, a frame costs one test of the options.

Style, for every widget: **Background opacity** (`hudOpacity`, 0 to 100, default 47, under the background
switch), **Text colour** (`hudTextColour`, default white; coloured lines such as durability keep their colour)
and **Text shadow** (`hudShadow`, default on).

Layout: a widget moved by hand stays where it was put, as `hudPlace:<widget>,<x>,<y>,<scale>` lines (`x` and `y`
are fractions of the room the screen leaves beside the widget, so it stays on screen after a resize; `corner` instead of them keeps the corner; scale in
percent, 50 to 200). Widgets without such a line keep their corner. `pvp_hud::Layout`, `pvp_hud::snap`.

**HUD editor**: the **Edit HUD** button at the top of the PvP & HUD page, over the preset (in a world), or the **HUD editor key** (unbound by
default). The game pauses where it can; each widget that is on gets a frame. Drag one anywhere: it snaps to the
screen's edges and middle and to the other widgets' edges (the guides show where). The mouse wheel over a widget
scales it by 10%, a right click puts it back in its corner at 100%, and the buttons set the text colour, shadow,
background and its opacity, put every widget back in its corner at 100% (Reset), or close the editor (Esc too). The layout is saved when it closes.
Code: `game/interface/hud_editor.rs`.

## Enchantment levels as numbers (`numericEnchants`, default off)

`Enchantment.getFullname` with the level as a number ("Sharpness 5", also past vanilla's numerals: "Sharpness 255")
wherever the client names an enchantment (tooltips, the enchanting table's hint). A one-level enchantment still has
none ("Mending"). Code: `horizon_items::enchant::set_numeric_levels`, set each frame from the option.

## Enchantment glint colour (`glintColour`, default off)

The glint's shimmer in a solid colour: each sample's brightest channel over the colour, so the pattern, speed
and strength stay vanilla's (`entity.wgsl` `tinted_glint` for items in the world, held and worn armour,
`hud.wgsl` for items in the GUI). The colour rides in uniforms (`colored_count.z`, the HUD's `end_portal[2].yzw`),
so it costs nothing. Resource packs' core shaders and OptiFine CIT glints keep their own colours.

## Visual tweaks (each default off)

| Option | Key | What it does |
|---|---|---|
| Lower fire | `lowFire` (0-80%) | Moves the first-person fire overlay (`ScreenEffectRenderer.renderFire`) down by that share of its height. |
| Shield size | `shieldSize` (50-100%) | Scales the first-person shield toward the hand holding it. |
| Totem animation size | `totemSize` (25-100%) | Scales the totem of the item activation animation about its centre. |
| Clear water | `clearWater` | Water fog as vanilla's after 30 seconds under water (water vision 1), from the first tick. |
| Clear lava | `clearLava` | Lava fog as vanilla's with Fire Resistance (0 to 5 blocks), without the effect. |
| Snap camera on sneak | `sneakSnap` | Sneaking moves the eye height down at once instead of easing halfway each tick (`Camera.tick_with_eye_height`), as 1.8.9 did. |
| 1.8 crouch pose | `legacyCrouchPose` | In third person, a crouching humanoid bends as 1.8.9's `ModelBiped` did: the legs rise 3 and the head drops 1 (`crouch_offsets`), instead of vanilla sinking the body, arms and head. |

Both fog options stop at the clearest view vanilla itself gives, but they give it at once: 96 blocks of water
on entering instead of 24, and 5 blocks of lava without the effect instead of 1. That is an edge in a fight
(see Fair play).
There is no "no hurt camera" option: vanilla's Accessibility → Damage Tilt already sets the shake from 0 to 100%.

## Your view: time of day and weather (`viewTime`, `viewWeather`, default the world's)

The time of day (morning, noon, sunset, midnight) and the weather (clear, rain, thunder) this player sees. Only
the frame changes: the sky's colours, sun, moon and stars, the sky's light in the lightmap, the rain and its
fog (`Game::view_day_time`, `Game::view_weather` in `game/entities/pvp.rs`, from the look). The world's `day_time` and weather, and all
that plays by them (mobs, crops, beds, riptide, rain sounds), stay the server's, and nothing is sent to it.
The moon keeps the world's phase. Only a client of a server draws it (single player's window is one), in the
Overworld.

## Chat (each default off)

| Option | Key | What it does |
|---|---|---|
| Timestamps | `chatTimestamps` | The local time a message came in, before it, in grey (`horizon.chat.timestamp`). |
| Compact chat | `chatCompact` | A message equal to the one before it (same text, kind and tag, neither signed) raises that one's count, "(x3)", instead of adding lines. |
| Copy on click | `chatCopy` | In the open chat, a click on a message where the click has no action of its own copies the message's text (without time or count). |
| Chat search | `chatSearch` | Ctrl+F in the open chat: the box takes a query and only the messages holding it (any case) show. Enter, Esc or Ctrl+F again stops. |

They change how `chat::Chat` lays its lines out (`ChatQol`, `set_search`): the 100 messages it keeps are the same,
so turning an option off shows them as before. Code: `chat.rs`, `game/interface/chat.rs`.

## Combat feel (`combatFeel`, default Modern)

**Legacy (1.8.9)** draws fights as 1.8.9 did, from its own client (`ItemRenderer`, read for the numbers only):
the item held in first person sits, swings, eats, drinks and draws a bow along 1.8.9's poses, a sword is held up
to block while you hold use (with nothing in the off hand drawn), and the hand doesn't dip after each hit. The
attack indicator is hidden unless **Attack indicator in Legacy** (`combatIndicator`) keeps it. Items whose
resource pack moves them in hand, and the ones 1.8.9 didn't have (crossbow, trident, spear, brush...), keep
26.4.1's poses. 1.8.9 tinted no armour red on a hit, so the hurt flash is the same in both.
Legacy also leaves out what 1.9 added around a hit: the sweep arc and the damage hearts a server sends, and
with **1.8 hit sounds** (`combatSounds`) the `entity.player.attack.*` sounds (strong, weak, crit, sweep,
knockback, no damage); hurt sounds and crit particles stay. `pvp::Combat`.

It is only the look: the client sends a server exactly what Modern sends (same attacks, same timing, no
block-hit packets), so vanilla servers and their anticheats see nothing new. Code: `first_person.rs`
(`legacy_item_pose`), the hand in `game.rs`.

## 1.8 combat in worlds you host (`combatRules`, default off)

The other options only change the look; this one changes the rules, so it applies only where Horizon is the
server: single player (its server thread) and the worlds you open to LAN, at once when switched, and a dedicated
server whose `server.toml` has `[combat]` `legacy = true` ([hosting.md](hosting.md)). Servers you join keep their
own rules. The rule is the server's (`horizon_hooks::server_rules`): this option sets it in a world you host
and `server.toml` on a dedicated server, while the Legacy sound and particle filters above stay the client's
and never change what the server resolves. Melee hits follow 1.8.9's `EntityPlayer.attackTargetEntityWithCurrentItem`:

- no attack cooldown (every hit is full strength) and no sweep;
- weapon damage as in 1.8.9: base 1, plus 4 for a sword, 3 for an axe, 2 for a pickaxe, 1 for a shovel, plus the
  material (wood and gold 0, stone 1, iron 2, diamond 3; netherite 4 and copper 1, which 1.8.9 didn't have);
  items 1.8.9 didn't have (trident, mace...) keep 26.4.1's damage;
- Strength multiplies by 1 + 1.3 per level, Weakness subtracts 0.5 per level;
- Sharpness adds 1.25 per level, Smite and Bane of Arthropods 2.5 per level against their targets;
- a critical hit (×1.5) needs a fall, not a charge, and can be a sprinting hit.
- knockback on players as `EntityLivingBase.knockBack`: it lifts a player in the air too (combos), and knockback
  resistance is a chance to take none instead of a cut; the sprint and Knockback push is added on top (0.1 up)
  instead of halving the motion first.

Code: `crates/horizon-client/src/legacy_combat.rs` (the formulas, with their 1.8.9 sources),
`game/world/legacy_rules.rs`; `lan_e2e.py --check legacy-pvp` measures it between two games.

## PvP preset

The **PvP preset** button (first on the PvP & HUD page and on Horizon Extras) turns on, in one click: the armour and effects widgets, vanilla's Toggle Sprint (Controls), lower fire (40% unless
already set), and the official FPS counter and keystrokes (with CPS) native mods when they are installed
(`pvp::PRESET_MODS`). It only turns things on and keeps each option's own settings, so any of them can be turned
back off by hand. Code: `pvp::apply_preset`.
