# Drawing on the HUD and in screens

A HUD layer, a screen or a tooltip hook draws through the `DrawContext` it is handed, in GUI pixels. Each call
is one of vanilla's `GuiGraphics` calls: `fill`, `text`, `sprite`, `item_stack` and the others. `gui_paint`
takes a buffer of `GuiDraw` ops for the same calls, with `Push` / `Pop` for the pose. Native and wasm mods use
the same methods and the same ops.

## Active control prompts

Resolve a glyph in the draw hook rather than caching it. `ClientHost::input_glyph` reads the
current vanilla mapping for the device the player used last; changing Jump in Controls affects the
next draw. On a controller it uses that player's binding, artwork family and Nintendo letter
setting. An unknown or unbound mapping returns `None`; a stick tilt is not a button binding.

```rust,ignore
use mod_api::{ClientHost, ControllerButton, GuiRenderPostEvent, prelude::*};

fn gui_render_post(&self, host: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
    let mut x = 20.0;
    for glyph in [
        host.input_glyph("key.jump"),
        host.mod_input_glyph("mymod", "zoom"),
        host.key_input_glyph("key.mouse.left"),
        host.controller_input_glyph(ControllerButton::South),
    ].into_iter().flatten() {
        event.batch.input_glyph(&glyph, [x, 20.0], 0xFFFF_FFFF);
        x += glyph.size()[0] + 4.0;
    }
}
```

`mod_input_glyph` uses the registered mapping's actual assigned key or mouse button, including
modifiers. It has no controller binding. Explicit physical queries don't follow the last input
method: a physical key names itself, and `South` denotes the bottom face button even when Nintendo
letter mode binds Jump to the right face button instead. A controller must be available for the
controller query. `glyph.label()` gives the displayed label for text alternatives.

`DrawContext::input_glyph` takes the top-left of the glyph's layout box in GUI pixels and an ARGB
colour multiplier. Opaque white preserves the artwork or key label's original colours. The game
draws through its own atlas and the current clip; the mod never needs a sprite name or UV.

## Inventory and hotbar animation

Use `screen_render_background` to draw between the container panel and its slots, or
`screen_render_foreground` to draw over the slots but under the carried stack and tooltips.
`screen_render_pre` can cancel stock screen drawing; `screen_render_post` runs after
tooltips even if Pre cancelled. These are the actual container render stages.

`screen_recipe_book_button_pre` fires immediately before the stock recipe book toggle
draws, even with the book closed. Use `event.screen.id` and `event.screen.menu` to identify
the screen. The player's own inventory has no menu id. Server menus report
`minecraft:crafting`, `minecraft:furnace`, `minecraft:blast_furnace` or `minecraft:smoker`.
`event.rect` is the toggle's `[x, y, width, height]` in GUI pixels. Draw a replacement there
with `event.draw` and return `Flow::Cancel` to skip both the normal and highlighted sprites.

The button still toggles the book. To consume a physical mouse press, check
`event.screen.mouse` against the latest bounds for this screen in
`screen_mouse_button_pressed_pre` and return `Flow::Cancel` there too. On the stock
inventory screen, controller presses bypass this hook and still toggle the book.
Refresh the bounds on every draw as opening the book can move the menu. Discard
them when the screen changes.

`recipe_book_render` draws on the same batch after the **open stock** recipe book's panel,
current page and alternatives, before Foreground and deferred tooltips. `event.rect` is
the panel in GUI pixels (`[x, y, width, height]`); `event.covers_menu` marks the narrow
mode in which the book owns input over the container slots. A closed book, a cancelled
screen, or a book supplied by a native mod screen does not fire this hook.

For an item redraw, save the callback's translation with `draw.push_translation()`,
apply a GUI-pixel offset with `draw.translate([dx, dy])`, and restore it with
`draw.pop_translation()`. `draw.translation()` reads the cumulative offset. It starts
at zero for each hook call, and a clip follows the translation **when opened**, then
stays fixed on screen. Translate the drawing without offsetting its input coordinates again.
Every listener of a hook call shares the translation and the clips, so pop and close what
you open: the game discards what is left open only when the hook call returns.

`gui_draw_item_with` draws both the icon and its decorations. Use
`gui_draw_item_decorations_with` to redraw **only** the bar, cooldown and count over an
already drawn icon, with `Some(text)` to override the count or `None` for the usual count.
The decoration-only helper does not re-enter `item_decorations`.

`draw.game_time_delta_ticks()` gives the gameplay timer's advance for the frame, not
`ScreenView.partial_tick` or the GUI easing delta. While the stock hotbar's items draw,
and in `gui_layer_post` for `minecraft:hotbar`, `draw.hotbar_origin()` gives the panel's
absolute GUI top-left. It is absent in other layers, on container slots, and when the
stock hotbar is hidden, cancelled, or replaced by the spectator hotbar.

On the engine side, `Game::draw_slot_item` and the HUD's `Game::draw_item` use the same
item-decoration path, with absolute GUI coordinates. `Game::draw_recipe_book` routes an
open stock book through its own painter, while native screens keep their own book draw
path. None of these draw stages changes the menu or sends a click.

## Transforming or replacing an item icon

`item_icon_draw` fires before the GUI draws an item's icon: the hotbar, container slots, the carried
stack on the cursor and the other screens' item icons. Its event carries the `stack`, the icon's top-left
`at`, the container screen `slot` it is drawn for (`-1` for none) and `carried` (the stack on the
cursor). Set `cancelled` to skip the stock icon and draw your own with the event's `draw`:
`draw.item_stack(stack, [at[0] - 2.0, at[1] - 2.0], 20.0)` draws it 25 % larger around its centre. The count, bar,
cooldown shade and `item_decorations` still follow at the normal place. The hook runs each frame a stack is
drawn, so keep it cheap; a mod that animates keeps its own state per container `slot` (scoped to the open screen), per `carried`
stack, and, for the hotbar and other icons that arrive with `slot = -1`, per `at`; it reads
`draw.game_time_delta_ticks()` for the frame time. `item_stack` called from this hook draws the item model only, so the
bar and count are not drawn twice. NeoForge has no counterpart.

## Changing or hiding an item's count

`item_count_text` is asked just before the count in an item's corner is drawn, wherever the shared decorations path
draws one. `event.text` arrives as the game would draw it (`"64"`, or a caller's own text: a quick craft drag's yellow
capped count, or a mod's `gui_draw_item_with` text) and `event.color` as white (`0xFFFFFFFF`, ARGB). Write a shorter
text, clear it to hide the count, or change the colour; the text stays right-aligned to the slot's corner. A caller's
own text is yours to keep or change, so leave text you don't recognise as it is. A stack of one shows no count and is
not asked about, unless its caller gives text of its own. The hook runs each frame a count is drawn, so keep it cheap.

```rust,ignore
fn item_count_text(&self, _: &dyn ClientHost, event: &mut ItemCountTextEvent<'_>) {
    let count = event.stack.count();
    if count >= 1000 {
        *event.text = format!("{:.1}k", count as f32 / 1000.0);
    }
}
```

## Slot highlight

`slot_highlight_draw(menu, slot, bounds, front, draw, canceled)` runs for the hovered slot of a container screen,
once for the part behind the item and once for the part over it. Draw your own with `draw` and return
`Flow::Cancel` to hide vanilla's sprite for that part.

## Replace the ping bars in the player list

Use the client hooks `tab_list_latency_width` and `tab_list_latency_draw` together. The first runs
before the visible list is laid out. Set `event.width` to the width your drawing needs in GUI pixels;
the default is 13, the maximum is 128, and a narrow screen can leave less space.

The second runs at each visible row's ping-icon slot. It provides `player_uuid`, the profile's
`player_name`, and `latency_ms` (negative means unknown). The game clips your drawing to `bounds`,
given as `[left, top, right, bottom]` with exclusive right and bottom edges. The rectangle may
be narrower than requested to keep the name and objective score clear. Return `Flow::Cancel` to
omit that row's ping bars, or `Flow::Continue` to leave them in place.

```rust,ignore
fn tab_list_latency_width(&self, _: &dyn ClientHost, event: &mut TabListLatencyWidthEvent) {
    event.width = 54;
}

fn tab_list_latency_draw(
    &self,
    _: &dyn ClientHost,
    event: &mut TabListLatencyDrawEvent<'_>,
) -> Flow {
    let [left, top, right, _] = event.bounds;
    if right <= left || event.latency_ms < 0 {
        return Flow::Continue;
    }
    let label = format!("{} ms", event.latency_ms);
    event.draw.text(&label, [left as f32 + 1.0, top as f32], 0xFFFF_FFFF, false);
    Flow::Cancel
}
```

## Scaled text

`DrawContext::text_scaled(text, at, argb, shadow, scale)` draws a line as `text` does, scaled by
`scale` about `at`: the glyphs and their shadow grow from the line's top left, as vanilla's pose
scale draws them. A text-size setting of 1.5 draws the line half again as wide and tall. Scale 1.0
is the unscaled draw; a scale that is not finite, zero or negative draws nothing. The drawn width
is `text_width(text) * scale`, which is what centring or right-aligning the line needs. It follows
the hook call's translation and clip as `text` does. In a `gui_paint` buffer, a `Push` with
`PoseOp::Scale` around a `GuiDraw::Text` op does the same.

## Gradient fills

`DrawContext::fill_gradient(rect, top, bottom)` is vanilla's `GuiGraphics.fillGradient`, the call screen
backgrounds and tooltips are drawn with. `rect` is `[x, y, w, h]` in GUI pixels, as `fill` takes it. `top` and
`bottom` are straight-alpha ARGB colours (`0xAARRGGBB`): `top` at `y`, blending to `bottom` at `y + h`.
With positive extents these are the visual top and bottom edges. Alpha blends with the colours, so a gradient can
fade out. The current HUD shader discards interpolated alpha below 0.004, not just exact zero; near-transparent
fragments can therefore differ from vanilla's exact-zero discard.

```rust,ignore
fn gui_render_post(&self, _: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
    // A panel shaded from dark purple at the top to black at the bottom.
    event.batch.fill_gradient([20.0, 20.0, 120.0, 60.0], 0xF010_0010, 0xF000_0000);
    // A shade that fades out downwards.
    event.batch.fill_gradient([20.0, 80.0, 120.0, 10.0], 0x8000_0000, 0x0000_0000);
}
```

In a `gui_paint` buffer the same call is the op `GuiDraw::FillGradient { x0, y0, x1, y1, top, bottom }`, with
vanilla's corner arguments: `top` stays on the `y0` edge and `bottom` on the `y1` edge.

- **Pose and clip.** A gradient follows the current pose (a `gui_paint` buffer's `Push`) and the hook call's
  clip (`push_clip`), as `fill` does. A clip that cuts the rectangle keeps the colour ramp: the cut edge has the
  colour that was there.
- **Empty or inverted.** Zero width or height draws nothing, as does inversion on exactly one axis.
  Inverting both axes (`w < 0` and `h < 0`, or `x1 < x0` and `y1 < y0`) draws sorted bounds with the
  colours flipped: the first colour stays on its input y edge, now the lower edge. This preserves vanilla's
  visible winding and colour placement. A `fill_gradient` rectangle with a NaN or infinite coordinate draws nothing.
  Zero-area calls are culled here; vanilla can retain their layering bounds without drawing pixels.
- **Cost.** One quad on the GUI batch, as `fill`; nothing is drawn or kept when a mod doesn't call it.
- **Wire layout.** `GuiDraw` gained the `FillGradient` variant: rebuild wasm mods against the new SDK.

## Frosted panels

`DrawContext::blur_region(rect, corner_radius, strength)` blurs what the frame drew before the call inside a
rounded rectangle, the world included, and leaves the rest of the screen sharp. It works in HUD overlays and in
screens. Draw the panel's tint and text after it:

```rust
let card = [8.0, 8.0, 120.0, 48.0];
event.batch.blur_region(card, 6.0, Some(8.0));
event.batch.fill(card, 0x4000_0000);
```

- **Strength.** The blur's reach in framebuffer pixels, up to 64, as `menuBackgroundBlurriness` counts it.
  `None` takes the player's setting, so nothing blurs with their menu blur off; a number is used as given.
  The call returns `true` when the request is accepted; rendering can still be skipped if resources are unavailable.
- **Limit.** A frame blurs four regions at most, over all mods and including ones off the screen. Further calls
  draw nothing and return `false`, with one log line per mod. Draw a more opaque tint when the call returns `false`.
- **Order.** Each call blurs what is under it at that point, so a later panel frosts an earlier one where they
  overlap. A tint drawn with square corners over rounded ones shows past them: keep the radius small, or draw
  the tint in the same shape.
- **Pose and clip.** As `fill`: it follows the current translation and the hook call's clip (`push_clip`).
  It is not an op of a `gui_paint` buffer.
- **Cost.** A copy and six passes over the rectangle and three strengths around it, per panel, each frame.
  Layered HDR also composites and copies the full frame for each panel. Frame generation stays off while a request is queued, as under the menu blur.

## Player faces

In a `gui_paint` buffer, `GuiDraw::PlayerFace { uuid, x, y, size, hat, flip, color }` draws a player's skin face
by UUID (vanilla's `PlayerFaceExtractor.extractRenderState`).

- **Layers and transform.** The face is drawn first, then the hat layer when `hat` is `true`, both `size`×`size`
  in GUI pixels with ARGB tint `color`, following the buffer's `Push` pose and the hook call's clip (`push_clip`).
  Setting `flip` draws the face upside down.
- **Skin lookup.** A UUID with a `PlayerInfo` on the current connection uses the skin drawn in the player list.
  Any other UUID resolves non-blockingly through the player-head skin cache, drawing that UUID's default skin
  until the texture is uploaded to the atlas. Nothing is inferred from a player name.
## Coloured triangles

`DrawContext::triangles(&[[GuiVertex; 3]])` draws untextured triangles for custom shapes that rectangles
cannot make: discs, rings, rounded panels, line icons and arrows. Each corner is a `GuiVertex { pos, argb }`
with a position `[x, y]` in GUI pixels and a straight-alpha ARGB colour (`0xAARRGGBB`) that blends across the
triangle. Either winding draws.

```rust,ignore
fn gui_render_post(&self, _: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
    let arrow = [[
        GuiVertex { pos: [20.0, 10.0], argb: 0xFFFF_CC00 },
        GuiVertex { pos: [32.0, 26.0], argb: 0xFFFF_4400 },
        GuiVertex { pos: [8.0, 26.0], argb: 0xFFFF_4400 },
    ]];
    event.batch.triangles(&arrow);
}
```

In a `gui_paint` buffer the same call is `GuiDraw::Triangles(Vec<[GuiVertex; 3]>)`.

- **Pose and clip.** Triangles follow the current translation / `gui_paint` pose stack (`Push`) and the hook
  call's clip (`push_clip`), keeping their per-corner colour ramp across clipped edges.
- **Non-finite corners.** If any corner in a call is NaN or infinite (before or after the active pose or
  translation), the whole call is refused and draws nothing.
- **Wire layout.** `GuiDraw` gained the `Triangles` variant: rebuild wasm mods against the new SDK.

## Rotated and cropped sprites

`DrawContext::sprite_quad(name, corners, uv, tint)` draws a sprite or a live dynamic texture as one
textured quad. `corners` are its four corners in GUI pixels in order round it, and `uv` gives each
corner's texture coordinate in sprite units: `[0.0, 0.0]` is the sprite's top left and `[1.0, 1.0]`
its bottom right. For a GUI sprite every UV must stay in `0.0..=1.0`; a live dynamic texture
samples UVs with its own sampler (repeat by default). A rotated map tile, a tilted inventory
preview or a skewed panel is one call.

```rust,ignore
fn gui_render_post(&self, _: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
    let centre = [40.0, 40.0];
    let (sin, cos) = 45.0f32.to_radians().sin_cos();
    let corners = [[-16.0, -16.0], [16.0, -16.0], [16.0, 16.0], [-16.0, 16.0]]
        .map(|[x, y]| [centre[0] + x * cos - y * sin, centre[1] + x * sin + y * cos]);
    event.batch.sprite_quad(
        "mymod:map_tile",
        corners,
        [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        None,
    );
}
```

- **Sprites and textures.** The names are those `sprite` takes: GUI sprites, registered atlas sprites
  and live dynamic textures. A live dynamic texture binds its own texture, so rotating cached tiles
  needs no pixel copy.
- **Pose and clip.** The quad follows the current translation / pose and the hook call's clip
  (`push_clip`) as `triangles` does.
- **Tint.** `tint` is straight-alpha ARGB (`0xAARRGGBB`) that multiplies every texel; `None` leaves
  the colours unchanged.
- **Refusals.** An unknown or freed sprite, a GUI sprite UV outside `0.0..=1.0`, or a corner, UV
  or translation that is NaN or infinite (before or after translation), returns `false` and
  draws nothing.

## Branded loading overlay (native client)

Implement `ModHooks::loading_overlay_style` to change the branded startup,
resource-pack reload, or settings preview. `LoadingOverlayStyleEvent` carries the
phase, normalized progress, and the mutable style for that frame. The hook is
not called for the unbranded bootstrap or world-joining screens; use
`level_loading_style` for world-joining screens.

```rust,ignore
fn loading_overlay_style(&self, event: &mut LoadingOverlayStyleEvent<'_>) {
    event.style.background = 0xFF10_1420;
    event.style.bar_background = Some(0xFF1A_2234);
    event.style.bar_fill = 0xFF85_D7FF;
    event.style.bar_border = 0xFFB4_D8F5;
    event.style.logo = LoadingOverlayLogo::ChannelDeltas {
        darken: 0xFF00_0010,
        lighten: 0xFF50_759B,
    };
}
```

Colors are straight-alpha ARGB. In Horizon builds the logo is Horizon's mark: two
stems, their reflection, and a line across the screen, drawn as solid fills in
fixed places. Builds without `horizon-extras` draw no logo on a black background.
`ChannelDeltas` subtracts RGB first, then adds RGB; each pass is scaled by the
logo's own color and alpha and by the supplied alpha. `Tint` uses ordinary alpha
blending, `Hidden` omits the logo, and `Original` leaves it unchanged.

From an in-game settings callback, call `host.preview_loading_overlay(ms)` to
show the same overlay with synthetic progress. It returns `false` when a preview
cannot start, for example when a real reload is underway. Its lifetime is
bounded; Escape or the controller's Back action dismisses it and returns to the
underlying settings screen. A preview does not reload resources or save settings.

## Skipping the screen on a dimension change

`level_loading_screen` is asked when a change of dimension is about to show its loading screen. Return
`Flow::Cancel` and the screen is not drawn: the new level and the HUD show while it loads.

```rust,ignore
fn level_loading_screen(
    &self,
    _host: &mut dyn ClientHost,
    event: &mut LevelLoadingScreenEvent<'_>,
) -> Flow {
    // A network's lobbies are dimensions of one world: keep the view while moving between them.
    if event.from.starts_with("lobby:") && event.to.starts_with("lobby:") {
        return Flow::Cancel;
    }
    Flow::Continue
}
```

Only the drawing changes. The player is held still until the level is ready, the load waits for the
same things and times out the same way, and the server is sent the same packets. So the player sees
the level before it can be played in: chunks still arriving, from where the player stands. A key that
opens a menu does what it does behind the drawn screen, so the menu is seen. It is not asked for
joining a world, for a respawn or teleport within one dimension, or for a travel into a viewed level,
which shows no screen.

## World loading screen (native client)

Implement `ModHooks::level_loading_style` to change the vanilla loading screen
shown while a world opens, a dimension transition runs, or a respawn loads.
`LevelLoadingStyleEvent` carries the `reason`, the normalized `progress` when one
is shown, and the mutable `LevelLoadingStyle` for that frame. The default is
`LevelLoadingStyle::new()`: the reason's stock background (panorama, portal
overlay or dark end fill), a black progress-bar track and a green fill. Colors
are straight-alpha ARGB; `background = Some(color)` covers the stock background
before the map, text and bar paint. A custom screen from
`dimension_transition_screen_draw` draws itself and does not call this hook; the
saving-world progress screen is not styled here either. Client only, not Wasm.

Read `host.dark_mojang_studios_background()` for `Options.darkMojangStudiosBackground`
at render time:

```rust,ignore
fn level_loading_style(
    &self,
    host: &dyn ClientHost,
    event: &mut LevelLoadingStyleEvent<'_>,
) {
    if host.dark_mojang_studios_background() {
        event.style.background = Some(0xFF10_1420);
        event.style.bar_background = 0xFF1A_2234;
        event.style.bar_fill = 0xFF85_D7FF;
    }
}
```

## Showing something only with a HUD layer

To draw a badge on the hotbar that goes away whenever the hotbar does, register a `HudElement` with
the hotbar as its `parent`:

```rust,ignore
fn register_hud_elements(
    &self,
    _: &RegistrationContext,
    event: &mut RegisterHudElementsEvent<'_>,
) {
    event.elements.push(HudElement::new(
        "mymod:badge",
        GuiLayerPlacement::Below("minecraft:hotbar".into()),
        "minecraft:hotbar",
    ));
}
```

Draw it in `gui_layer_draw`, like a layer from `register_gui_layers`. It shows exactly when its
parent draws something: not when another mod cancels the parent, and not when the parent has nothing
to draw, such as `minecraft:vehicle_health` off a mount. The parent may be a vanilla layer, a
`GuiLayer` or another element, and the element may be placed below or above it.

The `gui_layer` hooks fire for the element every frame, even if it turns out not to show, because
the parent may draw after it. What they drew is then taken back.

## Drawing over the crosshair

Use `gui_layer_post` with `event.layer == "minecraft:crosshair"` to draw above vanilla's crosshair
sprite and attack indicator. The event's `DrawContext` uses GUI pixels. The hook runs whenever the
crosshair layer is dispatched, including when a mod cancels `gui_layer_pre` and the vanilla layer is
skipped. Keep the same first-person, spectator and debug-crosshair gates as the indicator you are
adding. `ClientHost::crosshair_living()` is `true` when vanilla sees an alive
living target inside the current main-hand attack reach. `ClientHost::local_attack_strength_scale(0.0)`
reads the predicted main-hand charge used by the HUD.

```rust,ignore
fn gui_layer_post(
    &self,
    host: &dyn ClientHost,
    event: &mut GuiLayerPostEvent<'_>,
) {
    if event.layer != "minecraft:crosshair" || !host.crosshair_living() {
        return;
    }
    let [w, h] = event.draw.size();
    let [cx, cy] = [((w - 15.0) / 2.0).floor() + 7.0, ((h - 15.0) / 2.0).floor() + 7.0];
    event.draw.fill([cx - 3.0, cy - 3.0, 2.0, 1.0], 0xFFFFFFFF);
}
```

Use `gui_layer_pre` when the vanilla crosshair itself must be hidden or replaced. The existing
`gui_layer_post` surface also fires for a mod layer placed around the vanilla crosshair, so another
mod can wrap that layer in the same way.

## Which contextual bar is up

The bar above the hotbar is one of the jump bar, the locator bar, the experience bar, or none
(`Hud.nextContextualInfoState`). `host.current_contextual_bar()` reads that choice as a
`ContextualBar` (`Empty`, `Experience`, `Locator`, `JumpableVehicle`), the same value the
`minecraft:contextual_info_bar` layer body branches on. A mod painting in `gui_layer_post` gates
on it instead of re-deriving the choice from the waypoint, mount and experience reads, which
cannot see the jump recharge or the experience window's exceptions. It reports the choice, not
whether the HUD is drawn: F1 still hides the drawing. Outside a client world it is `Empty`.

`host.set_experience_bar_pinned(true)` pins vanilla's own experience bar as the contextual bar for
your mod, so it stays up over the locator bar with your layer painted over it; `false` releases
your mod's pin. Each mod holds its own pin, and the bar stays pinned while any enabled mod holds
one. The pin never beats the jump bar: while the player controls a jumpable mount it is
suppressed, the vanilla choice stands, and it takes effect again on dismount. In creative and
spectator there is no experience bar to pin. Set it from a tick or setup when a setting changes,
not from a draw hook; it returns `false`, recording nothing, when the call is not a mod's.

## Where vanilla's layers drew

A widget that keeps clear of vanilla's HUD reads where a layer drew with
`ClientHost::hud_layer_bounds(layer)`: the smallest `[x, y, w, h]` rectangle in GUI pixels, as
`fill` takes one, holding everything that layer drew in the last frame, its pose and clip
applied. `layer` is an id `gui_layer_pre` lists, or a layer a mod registered
(`register_gui_layers`).

```rust,ignore
fn gui_layer_draw(&self, host: &dyn ClientHost, event: &mut GuiLayerDrawEvent<'_>) {
    if event.layer != "armorhud:pieces" {
        return;
    }
    let [w, h] = event.draw.size();
    // Above the subtitles while they show, else in their corner.
    let bottom = match host.hud_layer_bounds("minecraft:subtitle_overlay") {
        Some([_, y, _, _]) => y - 2.0,
        None => h - 30.0,
    };
    event.draw.fill([w - 82.0, bottom - 20.0, 80.0, 20.0], 0x7800_0000);
}
```

- **What counts.** Only the layer's own drawing: what mods draw in its `gui_layer_pre` and
  `gui_layer_post` is left out. The box is measured from what the layer drew, so the subtitles'
  box is their background (vanilla's `SubtitleOverlay` box), the boss bars' covers every bar and
  name, the hotbar's its slots and selection, with the off-hand slot and the attack indicator
  while they show, the effects' every icon, and the chat's every line shown. A sprite's transparent edges and text
  shadows are inside it.
- **None.** A layer that drew nothing that frame reads `None`: a mod hid it (`Flow::Cancel` in
  `gui_layer_pre`), F1 or a canceled `render_gui_pre` hid the HUD, or it had nothing to show (no
  boss bar, subtitle, effect or recent chat line). So does an id no layer has.
- **One frame behind.** Every read in a frame, before or after the HUD draws, gets the boxes of
  the last frame that drew the HUD (a loading frame keeps them): a box follows its layer one
  frame late.
- **Cost.** The HUD keeps one box per layer, measured as it draws; the call is a lookup. Native
  and wasm mods make the same call.

## Showing a title

`set_title`, `set_subtitle`, `set_title_times` and `clear_titles` on the client
host mirror `Hud.setTitle`, `setSubtitle`, `setTimes` and `clearTitles`, next to
`show_action_bar`. A mod title shares the one slot with the server: a server
title packet replaces a mod's title and vice versa, and nothing is sent to the
server. The subtitle shows only under a title, and setting it does not restart
the timer. Fade times default to 10, 70 and 20 ticks; a negative value in
`set_title_times` keeps the current time for that part, and
`set_title_times(10, 70, 20)` restores the defaults. Read what is showing with
`client_titles()`.

## Replacing text in the Tab list, sidebar, titles, boss bars and text displays

`drawn_text(kind, text)` is asked for each text just before it is drawn: Tab list names, `list` objective numbers,
header and footer; the sidebar's title, lines and the number or text beside them; text display entities; the action
bar; the title and subtitle; and boss bar names. `kind` is
a `DrawnTextKind`; match it with a `_` arm, more may be added. `text` is a component tree (a name is often a team
prefix, the name and a suffix), so look in `children` too, and in a translation's `arguments`. A call does not mean the
text ends up on screen: a spectator's Tab score, or a text display culled at its glyphs, can still be asked about.

```rust
fn drawn_text(&self, _: &dyn ClientHost, event: &mut DrawnTextEvent<'_>) {
    fn hide(text: &mut mod_api::Text) {
        use mod_api::text::TextContent;
        match &mut text.content {
            TextContent::Literal(s) => *s = s.replace("Steve", "Alex"),
            TextContent::Translatable { arguments, .. } => arguments.iter_mut().for_each(hide),
            _ => {}
        }
        text.children.iter_mut().for_each(hide);
    }
    hide(event.text);
}
```

Column widths, the sidebar's width, a text display's wrapping and its background follow your text. Only the drawing
changes: `client_tab_list`, `client_sidebar`, `client_display_text`, `client_titles` and `client_boss_bars` still read
what the server sent, and the list keeps its order. It is asked every frame, so a changed answer shows at once. Chat, name tags and tooltips have hooks of
their own (`client_chat_received`, `render_name_tag`).

## Who the Tab list shows

`tab_list_players(entries)` runs while the player list is held up, with every listed player in vanilla's order. Reorder
`entries` or remove some, and the rows, faces and narration follow. The list still stops at 80 rows.

## Scaling and scrolling a tooltip

`render_tooltip_transform` runs once the positioner has placed a tooltip. `x`, `y`, `width` and `height` are its
content box (the frame's sprites reach up to 12 further on every side; vanilla's own art paints about 4 of them, a
resource pack or tooltip style may use all 12); set `scale` to shrink or grow the whole tooltip about `(x, y)` and `offset`
to move it afterwards. Nothing keeps the result on screen, which is what lets a mod scroll a tooltip taller than the
screen:

```rust
fn render_tooltip_transform(&self, _: &dyn ClientHost, event: &mut RenderTooltipTransformEvent<'_>) {
    // Shrink a tall tooltip towards half size; the wheel reaches what still hangs off.
    event.scale = (event.screen_height as f32 / (event.height + 8) as f32).clamp(0.5, 1.0);
    // Where the frame ends on screen: its sprites reach 12 past the box.
    let bottom = event.y as f32 + (event.height + 12) as f32 * event.scale;
    let hidden = (bottom - event.screen_height as f32).max(0.0);
    event.offset[1] = -self.scrolled().min(hidden);
}
```

Here `scrolled` is the mod's own count of what `screen_mouse_scrolled_pre` heard while the tooltip showed.
