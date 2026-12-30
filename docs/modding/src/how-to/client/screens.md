# Screens, the inventory key and the sign editor

A client mod can close the screen a player has open, open the player's inventory, read which sign
the sign editor is on and fill in its lines. Closing and opening take the same paths as the keys the
player uses, and filled lines go out with the editor's ordinary close, so the server sees only the
packets of a normal client.

```rust
// Escape: close whatever is open.
if host.close_screen() {
    // a screen was open and is now closed
}

// The inventory key, key.inventory.
if host.open_inventory() {
    // the inventory screen is up (or the ridden vehicle's screen was asked for)
}

// Which sign the editor is on, if any.
if let Some(sign) = host.sign_editor() {
    let _ = (sign.pos, sign.front);
}

// Fill it in. The player sees the text and can go on editing it.
if host.set_sign_editor_lines(["Shop", "Diamonds", "", "5 each"].map(str::to_owned)) {
    // the four lines are in the editor, to be sent when it closes
}
```

`ClientHost::close_screen()` follows the screen's own Escape close. A container screen closes as the
player's container close: the client sends `ServerboundContainerClosePacket` with the menu's id and then
closes its copy of the menu. It never drops a container menu locally alone, which would leave the
server's menu open. A pause menu closes to the game, another screen runs its own close, and the sign
editor sends `ServerboundSignUpdatePacket` with the lines being edited, as Escape does. The death
screen does not close this way. The screen hooks' closing notices fire as they do for Escape. It returns
`false` when no screen is open.

`ClientHost::open_inventory()` does what `key.inventory` does: it opens the player's inventory screen
locally and sends nothing, because the player's menu is always open on the server. Riding a vehicle
with its own inventory (a tamed mount or a chest boat), it sends the open-inventory player command
(`ServerboundPlayerCommandPacket`) at the player's next tick instead, as the key's press is. It returns
`false` with a screen already open, for a spectator, in a portal transition, or with no world.

`ClientHost::sign_editor()` returns `Some(SignEditView { pos, front })` while the sign editor is open:
the sign's block position and whether its front side is being edited. It returns `None` with no sign
editor open, or outside a world. A close of the sign editor always sends the sign update, however it
closes; there is no close that skips it, because the vanilla client never omits that packet.

`ClientHost::set_sign_editor_lines(lines)` replaces all four lines of the open editor, top to bottom,
under the limits of typing them. Each line is emptied and then typed a character at a time: a
character a sign does not take (a control character or `§`) is skipped, and so is one that would make
the line wider than the sign allows (90 pixels, 60 on a hanging sign), while a later, narrower one may
still fit. Read `editor_overlay` to see what stayed. The line with the cursor stays the same, with the
cursor at its end and nothing selected. The call sends nothing and does not fire
`screen_char_typed_pre`. It returns `false`, changing nothing, with no sign editor open, with
something over it (a modal prompt, a book, a loading screen or its preview), or with a line longer
than 384 UTF-16 units, the most the server takes.

## Adding buttons to vanilla and title screens

A client mod can add clickable buttons to vanilla and title screens covered by `screen_render_post`.
`screen_widgets` receives the open `screen` and collects `ScreenWidget` buttons; the game draws
them with its own button art over the screen, highlights the one under the mouse, and routes a
left click on one to the owning mod's `screen_widget_click`:

```rust,ignore
#[mod_api::__subscriptions]
impl Hooks for AuthButton {
    fn screen_widgets(&self, _: &dyn ClientHost, event: &mut ScreenWidgetsEvent<'_>) {
        if matches!(event.screen.id, "multiplayer" | "title") {
            event.widgets.push(ScreenWidget::button(
                "auth",
                Text::translate("authme.button", Vec::new()),
                [8.0, 8.0, 100.0, 20.0],
            ));
        }
    }

    fn screen_widget_click(
        &self,
        _: &dyn ClientHost,
        event: &mut ScreenWidgetClickEvent<'_>,
    ) -> Option<bool> {
        (event.id == "auth").then_some(true)
    }
}
```

`rect` is `[x, y, width, height]` in GUI pixels; widgets with non-finite coordinates or
non-positive size are ignored. Inactive widgets are greyed out and take no click. `owner` on the
click event is always the mod whose `screen_widgets` added the widget, and only that mod is called.
Clicks use the last drawn positions. Return `Some(true)` to consume the press so the screen below does not act on it.

## Reading and decorating controls

`Hooks::screen_controls` runs after `screen_render_post`, on the same screens, including a
mod's own screen. `event.controls` is a read-only slice of this frame's registered controls.
It includes labelled controls, disabled buttons and focus targets such as rows, sliders,
tabs and fields. A label and its focus target
at the same rectangle count as one control. Read `kind` for a slider's value and track
or a tab's selection. Field contents are not exposed.

```rust,ignore
fn screen_controls(&self, _: &dyn ClientHost, event: &mut ScreenControlsEvent<'_>) {
    if event.screen.id == "paused" {
        for control in event.controls.iter().filter(|c| c.name == "back-to-game") {
            let mut style = ControlPresentation::new(control.id);
            style.outline = Some(0xff00_ff00);
            event.presentation.push(style);
        }
    }
}
```

`name` uses the registered control name when available. Otherwise the tree takes a slug
of the label before the colon or numbers the target, as in `row-0`. Repeated labels are
numbered in draw order. An anonymous row names a position. Keep `id` for this opening of
the screen only. It follows layout changes and GUI scaling. Keep retained groups alive
and update their rectangles on resize. Creating or cloning a group gives it a separate
identity, so it can be hidden without moving its decorations to a neighbouring group.
An id from a closed screen or
absent from this frame is ignored.

A decoration lasts until cleared or the screen closes. To clear it push
`ControlPresentation::new(id)` without colours. The last request wins. The game keeps up
to 64 decorations. `outline` is a one-pixel inner border and `tint` is an overlay with
alpha capped at 64. Both use ARGB. Neither changes hit boxes, enabled state, focus,
narration or what a button does.

## Retained controls on a mod screen

Keep one `mod_api::client::widgets::Widgets` per screen. Draw it from `screen_render_post`
and forward presses, drags, releases, keys and typed characters as in
`docs/modding/examples/wasm-widgets/src/widget_screen.rs`. Run
`cargo horizon-mod build --wasm` from `docs/modding/examples/wasm-widgets` to package
that example. After installing it, press F8 in a world to open the screen.
Also pass `event.screen.mouse` and `event.scroll` to `widgets.mouse_scrolled` from
`screen_mouse_scrolled_pre`. Cancel inputs whose `Outcome::handled()` is true.

```rust
use mod_api::{LabelLayout, Text};
use mod_api::client::widgets::*;

let mut widgets = Widgets::new();
let panel = widgets.add_scroll_panel(ScrollPanel::new(
    [8.0, 8.0, 156.0, 72.0], Text::literal("Audio"), 118.0,
));
let label = widgets.add_label(Label::new(
    [0.0, 0.0, 150.0, 18.0], Text::literal("Playback"), LabelLayout::Wrap,
));
let check = widgets.add_checkbox(Checkbox::new(
    [0.0, 20.0, 150.0, 20.0], Text::literal("Preview"), true,
));
let cycle = widgets.add_cycle_button(CycleButton::new(
    [0.0, 44.0, 150.0, 20.0], vec![Text::literal("Mono"), Text::literal("Stereo")], 1,
).unwrap());
let volume = widgets.add_slider(Slider::new([0.0, 90.0, 150.0], Text::literal("Volume"), 0.5));
for id in [label, check, cycle, volume] {
    assert!(widgets.in_panel(panel, id));
}
let list = widgets.add_selection_list(SelectionList::new(
    [172.0, 8.0, 132.0, 60.0], vec![Text::literal("Speakers"), Text::literal("Headset")], 20.0,
));
```

Attach children after a panel, using content-local coordinates. Leave six pixels at
the right for its scrollbar. Tab reveals children and pointer hits respect the viewport.
Use `widgets.visible_bounds(id)` to anchor tooltips to the visible part of a child.
Lists are a single Tab stop. Up/down, Home/End and Page Up/Down move the selection.
Enter submits it. Shift reverses a cycle button. `Changed(id)` means the value actually
changed, including keyboard nudges. Read it with `widgets.slider(id).unwrap().value()`,
`checkbox(id).unwrap().checked`, `cycle_button(id).unwrap().index()` or
`selection_list(id).unwrap().selected()`. A slider also returns `Settled(id)` once on
left release, even outside the track. Use it for a final drag commit. Arrow keys only send changes.

`Image::new(rect, sprite, src)` and `inscribed_sprite` centre a sprite region without
stretching it. Use `add_image` for decoration or `add_icon(Icon::new(image, label))`
for a narrated button returning `Pressed(id)`. For immediate drawing use
`draw.widget_label(rect, &text, layout, argb)` with `LabelLayout::Wrap`, `Scroll` or
`Ellipsis`, `host.text_split` for styled lines, and `draw.draw_menu_background(rect, in_world)`
for the game's menu background. These controls and drawing calls work on native and Wasm.

## Replacing a built-in screen

Answering `ScreenOpening::ModScreen` in `screen_opening` opens the answering mod's own screen instead
of the stock screen that was about to open. The first mod to answer wins, in load order, and no later
listener is asked, so two mods that both replace the same screen resolve by load order alone. Where a
mod's screen cannot open, the requested stock screen opens instead. The player's Allow Mod Screen
Replacement option governs these answers only: with it off, a `ModScreen` answer falls back to the
requested stock screen, while a mod opening its own screen over the world is unaffected.

`ClientHost::replaced_screen()` reports the stock screen a mod screen replaced, or the container
screen a mod screen covers when it opens over a server menu with `mod_screen_open_over_menu`. It
returns the same `ScreenIdentity` shape as `current_screen()`, with `menu` tracking the live menu type
where one can be derived. It is `None` for a mod screen opened over the world, and it clears when the
mod screen closes, another screen replaces it, the covered server menu closes, or the player
disconnects.

While a mod screen covers a container screen, the menu stays operable through the replacement:
`screen_menu()` answers the covered menu, slot holds and gives reads answer for it, and `menu_click()`
and `menu_close()` act on it through the usual prediction and container packets. The stock screen's
slot boxes and hovered-slot layout do not follow the replacement; a replacing mod lays out its own
slots. Pause follows the replaced screen: replacing the pause menu, options, or statistics pauses a
single-player game, replacing the inventory, chat, or creative screen does not, and a mod screen over
the world does not pause.

A mod screen may cover a title mode, under the same option. The replacement draws as a mod screen,
the not-affiliated notice is drawn over it after its own drawing, `replaced_screen()` reports the
covered mode's id, and Escape returns to the stock title mode, unless a `screen_opening` listener
returns `Cancel`, which keeps the replacement open; the close answer cannot cover it again.
`request_title` navigation works from the replacement. Protected title modes, onboarding and the
account ban notice, are never covered and preempt a replacement when they open.
Under a mod screen replacing the inventory, slot kinds, slot backing, slot holds and gives, the
carried stack and clicks work through the normal prediction and `ContainerClick` path; server
corrections win, and closing returns the carried stack exactly as stock. Under a mod screen replacing
the creative screen, the creative catalog and `destroy_carried` answer, while creative click
submission is refused because creative rules cannot be honoured through the `ContainerClick` path.
The recipe book panel and recipe placement and the stock exclusion areas do not follow a replacement:
`screen_exclusion()` answers only the `screen_exclusion_areas` hook areas, and the replacement
declares its own panels through that hook. A replacing mod that wants recipe placement must offer
its own handling, because recipe book placement still requires the stock inventory screen.
## Controller and keyboard navigation

Use `Hooks::screen_action_pre` on a mod-owned screen or a replaced game screen. `event.screen`
identifies the current screen. `event.input.action` reports a direction, tab-order step, activation,
back, stick scroll, or page change. `event.input.source` distinguishes controller from keyboard
without exposing hardware button numbers. Return `Flow::Cancel` when your mod handles the action;
the built-in screen does not act on it. An unhandled action keeps its normal behavior and timing.

Register the buttons with `DrawContext::widget_button` during rendering and let direction and Tab
actions continue. Controller and keyboard focus use those same registered targets. When `Activate`
arrives, compare `event.input.focused` with the rectangle you passed to `widget_button`, run your
button's action, and cancel. A replacement with its own focus model can instead consume the
navigation actions and maintain its selection. A gamepad's clicks, wheel and drags reach the
mouse hooks as the mouse's do.

The action hook follows the ready title and in-world screens; the startup loader, protected prompts,
and the on-screen keyboard keep their own input. Controller repeats and scroll speed use the
player's settings.

### Sliders, list rows, tabs and scrolling lists

A control you draw yourself joins the controller's focus as the game's own do with
`DrawContext::focus_target(rect, kind)`, and a list that scrolls with
`DrawContext::scroll_area(rect, amount, max)`. Neither draws anything. Call them every frame you
draw the control, from `screen_render_post`:

```rust,ignore
fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    if host.mod_screen() != Some(ID) {
        return;
    }
    let draw = &mut *event.draw;
    // A slider drawn on a button: the button first, then the target that makes it a slider.
    if draw.widget_button(self.volume_rect, &self.volume_label, true, false).is_err() {
        return;
    }
    let [x, _, w, _] = self.volume_rect;
    draw.focus_target(
        self.volume_rect,
        FocusKind::Slider { value: self.volume, track: [x + 4.0, w - 8.0] },
    );
    // Tabs.
    for (i, rect) in self.tab_rects.iter().enumerate() {
        draw.focus_target(*rect, FocusKind::Tab { selected: i == self.tab });
    }
    // A list in a clip: rows scrolled out of the clip aren't registered.
    if draw.push_clip(self.list_rect).is_err() {
        return;
    }
    for (i, rect) in self.row_rects(self.scroll).enumerate() {
        self.draw_row(draw, i, rect);
        draw.focus_target(rect, FocusKind::Row);
    }
    let _ = draw.pop_clip();
    draw.scroll_area(self.list_rect, self.scroll, self.max_scroll);
}
```

With these registered, the controller needs nothing else from the mod: its clicks, wheel and
drags still arrive through the screen's mouse hooks.

- **`FocusKind::Slider { value, track }`**: `value` is where the handle is drawn, 0 to 1, and
  `track` is `[x, width]`, where a click sets 0 and the width a click spans to 1. A takes hold of
  the slider instead of clicking its middle. While held, left and right click the track a pixel
  further each step (vanilla's arrow-key step), so your press handler moves the handle. A second A
  lets go.
- **`FocusKind::Row`**: A clicks the row. Tab takes a run of rows as one stop, as in the game's
  lists.
- **`FocusKind::Tab { selected }`**: the bumpers click the next or previous tab from the
  `selected` one.
- **`scroll_area`**: `amount` of `max` GUI pixels scrolled. A D-pad step past the last row the
  list shows scrolls it on, through `screen_mouse_scrolled_pre` as the mouse wheel does, and the
  focus moves on to the row that comes into view. Your wheel handler still decides which list
  receives a right-stick scroll.

Draw a button with `widget_button`, then register a target with the same rectangle to give it
the explicit kind. A target whose middle is
outside the open clip (`push_clip`) isn't registered. Rectangles and a slider's `track` follow the
translation (`translate`). Both calls return `true` when they registered. They return `false`, and
register nothing, for a rectangle that isn't finite or has no area, a slider whose numbers aren't
finite or whose track has no width, a list with nothing to scroll (`max` 0 or less), or a target
or list clipped away. Each frame accepts up to 1,024 targets and 1,024 lists. A slider's `value` is clamped to 0..=1 and `amount` to 0..=`max`. `FocusKind` is
`#[non_exhaustive]`. A `DrawContext` written before these calls (a test double) keeps building:
the defaults register nothing and return `false`. A wasm mod that calls them needs an engine that
has them.

## The mouse cursor over a mod's controls

The game shows a pointing hand over its buttons and an I-beam over its text fields. A mod that draws its own
controls asks for the same with `DrawContext::request_cursor(shape)`, vanilla's
`GuiGraphicsExtractor.requestCursor`, while the mouse is over one:

```rust,ignore
fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
    if host.mod_screen() != Some(ID) {
        return;
    }
    let [x, y, w, h] = self.divider;
    let [mx, my] = event.screen.mouse;
    if (x..x + w).contains(&mx) && (y..y + h).contains(&my) {
        event.draw.request_cursor(CursorShape::ResizeEw);
    }
}
```

`CursorShape` has vanilla's eight `CursorTypes`: `Arrow`, `Ibeam`, `Crosshair`, `PointingHand`, `ResizeNs`,
`ResizeEw`, `ResizeAll` and `NotAllowed`. The enum is `#[non_exhaustive]`.

- **One frame.** A request lasts for the frame it is made in, so ask in each frame the mouse is over your control.
  A frame that asks for nothing shows the arrow: there is nothing to reset when the mouse leaves or the screen
  closes.
- **The last request wins**, whether a mod or one of the game's widgets made it.
- **When it doesn't show.** While the pointer is grabbed (it is hidden), with the player's Allow Cursor Changes
  option off, or while the keyboard or a controller moves the focus.

## Grabbing the pointer on a mod's own screen

A mod's own screen (`mod_screen_open`) frees the pointer, as every screen does. A screen that turns a
view with the mouse (a world map that tilts, a model viewer) grabs it back for as long as it wants
mouse look, and reads the motion itself:

```rust
// client_tick_pre or an input hook (a `&mut dyn ClientHost`): hold the pointer while dragging.
host.mod_screen_grab_pointer(ID, dragging);

// Any hook, the screen's render included: the motion since the screen opened, summed.
if let Some([x, y]) = host.mod_screen_mouse_motion(ID) {
    let [dx, dy] = [x - self.last[0], y - self.last[1]];
    self.last = [x, y];
    self.turn(dx, dy);
}
```

`ClientHost::mod_screen_grab_pointer(mod_id, grab)` grabs or frees the window's pointer the way the world
grabs it: hidden, held in the window, its motion no longer moving the cursor. The player doesn't turn: the
motion goes to `ClientHost::mod_screen_mouse_motion(mod_id)`, in the raw device units the world's mouse look
turns by (right and down positive), summed from the screen's opening; it stays still while the pointer is free,
when a mod reads `cursor()` instead. The call returns `true` when the pointer is grabbed afterwards. It returns
`false` for a release, for a mod whose screen is not open, and for a window that cannot grab now (it is not
focused): the grab is then asked for again when the window gets the focus back. Any change of screen ends the
grab; Escape or `mod_screen_close` back to the world grabs the pointer for the world as before, and a screen
that replaces the mod's gets a free pointer.

## Moving the pointer

A screen that puts the pointer on what it edits, as Create's value settings board does
(`ValueSettingsScreen.setCursor`, which calls `GLFW.glfwSetCursorPos`), moves it with
`ClientHost::set_pointer(at)`, in GUI pixels, from any hook while a screen is open:

```rust,ignore
// screen_init_post or screen_mouse_scrolled_pre: the pointer onto the row being edited.
host.set_pointer([row_x + 8.0, row_y + 4.0]);
```

- A move asked for before a frame is drawn, as from `screen_init_post`, shows in that frame: a
  menu the server closes and opens again can be first drawn with the pointer where the player left
  it. One asked for from `screen_render_pre` or later shows from the next frame.
- Keep the place from `screen_render_post`'s `screen.mouse`. `screen_init_post` is raised for a
  menu the server opens, also one of the type already open; menus opened in turn before a frame
  are told once, and one a `screen_opening` listener refuses or replaces is not told.
- `cursor()` reads the new position at once. The move itself follows the hook, before the next
  input event or the frame after, as GLFW's cursor callback follows the call: until then `screen.mouse` is
  where the pointer was, except in the frame that shows the move; then the next screen mouse events, a drag if a button is held, and
  `screen_render_post`'s `screen.mouse` are at `at`. A controller driving the menu keeps it: the
  move is not the mouse taking over.
- The window's pointer goes to `at` times the GUI scale (`Window.getGuiScale`), in window pixels,
  where Create's `setCursor` puts it. As with GLFW, it moves only while the window has the focus. An
  agent's run (`--offscreen`, or a window no one has clicked) moves the game's pointer and leaves the
  person's where it is. `horizon-ctl input-log --origin game` lists each move with the window pixel it
  went to.
- It returns `false` and moves nothing when no screen is open, when the world or a mod's screen
  holds the pointer (`mod_screen_grab_pointer`), for a splitscreen player without the mouse, and for
  a coordinate that is not finite. Going back to the world before the move is made cancels it (the
  world grabs the pointer); a screen that replaced the screen gets it, as vanilla's free pointer
  stays where it is from screen to screen.

## Grabbing and releasing the pointer in the world

A mod that looks around without holding the pointer (free-look, freecam, a HUD editor over the
world with no screen open) releases it with `ClientHost::set_mouse_grabbed(false)` and takes it
back with `set_mouse_grabbed(true)`, as vanilla's `MouseHandler.releaseMouse` and `grabMouse` do
when a screen opens or closes. `ClientHost::mouse_grabbed()` reads the grab state
(`MouseHandler.mouseGrabbed`) from any client hook:

```rust
// client_tick_pre (a `&mut dyn ClientHost`), while playing with no screen open:
if self.freecam_active {
    host.set_mouse_grabbed(false);
}
let held = host.mouse_grabbed();
```

`set_mouse_grabbed(grabbed)` returns whether the pointer is grabbed after the call. A call that
changes the grab state puts the game's cursor at the window's centre, hidden while grabbed and
visible while free, as vanilla's grab and release do; a call that leaves the state as it was
doesn't move the cursor. Releasing also ends a grabbing mod screen's grab and cancels the regrab
owed when the window gets its focus back, so a mod that keeps the pointer free keeps it free
across a focus loss. A new grab is refused while a screen is open or the title is up (a mod's own
screen keeps `mod_screen_grab_pointer` for its grab), for a splitscreen player without the mouse,
and with no player. A pointer already grabbed, such as a mod screen's, stays grabbed and the call
returns `true`, so `true` doesn't mean no screen is open. A grab asked for while the window is unfocused returns `false` and is asked
again when the focus returns, unless a release came first.

A mod that wants the pointer to stay free whenever the game would take it cancels the grab at its
source instead of releasing it after the fact:

```rust
fn mouse_grab_pre(&self, _: &dyn ClientHost, _: &mut MouseGrabPreEvent) -> Flow {
    if self.freecam_active {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}
```

`mouse_grab_pre` fires once per free to grabbed change (`MouseHandler.grabMouse`), for the world,
for a grabbing mod screen and for `set_mouse_grabbed(true)`: not for a grab of an already grabbed
pointer, not for a release, and not when the window cannot grab now. A cancelled grab does
nothing: no grab, no warp to the centre and no held keys restored.

## Book and sign overlay hooks

The active editor has a stable `event.screen.id` in the screen render and input hooks:

| ID | `host.editor_overlay()` snapshot |
|---|---|
| `book_view` | `BookView`: zero-based `page`, displayed `page_count` (at least one), current page `text` as a component or `None`, optional `lectern` position, and `can_take` for its Take Book button. |
| `book_edit` | `BookEdit`: zero-based `page`, `page_count`, current page `text`, and `selection`. |
| `book_sign` | `BookSign`: proposed `title`, displayed `author`, and `selection` in the title box. |
| `sign_edit` | `Sign`: block `pos`, `front` side flag, `hanging: false`, the four displayed `lines`, zero-based focused `line`, and its `selection`. |
| `hanging_sign_edit` | The same `Sign` fields, with `hanging: true` (including wall-mounted hanging signs). |

Each `selection` is `[caret, anchor]` in Unicode scalar characters. These are owned, read-only
snapshots, available to native and Wasm mods. Request one only when you need the text; the hook
itself only carries the usual `ScreenView` (no menu, title or slots for these editors).
`screen.rect` gives `[x, y, width, height]` in GUI pixels around the stock editor and footer buttons,
not its full-screen shade. A covered editor does not receive hooks while a modal prompt or loading
screen owns the UI. The opening, initialization and closing notices still use their original IDs
(including `lectern` and `sign_editor`).

`screen_render_pre` runs before the editor's stock drawing. Cancel it to skip the editor (including
its shade, widgets and tooltips) without skipping the world, HUD, toasts or unrelated IME drawing.
Background runs after the stock background, Foreground after the editor's contents, and Post after
its tooltips. Only Post still runs when Pre cancels. Use the event's `draw` context to paint a
replacement there.

Mouse press, release, drag, wheel, named keys, typed characters and IME preedit reach the active
editor's cancellable pre hooks. Controller actions routed to the editor also reach the corresponding
pre hook; controls that only navigate the on-screen keyboard do not target the editor. Cancelling a
key does not cancel the separate typed-character event. In `screen_char_typed_pre` the editor's
`field` is `None`; use the snapshot to read it instead. Render cancellation alone does not change
input. Unconsumed input takes the stock editing, page navigation, close or save path and retains all
existing text checks and server validation.

### The text the editor submits

`client_sign_submit` runs as the sign editor closes, on a remote server and in the window's own world, with
the sign's `pos`, the `front` side flag and the four `lines` as typed. Change `event.lines` to submit other
text, or return `Flow::Cancel` to submit nothing:

```rust,ignore
fn client_sign_submit(&self, _: &dyn ClientHost, event: &mut ClientSignSubmitEvent<'_>) -> Flow {
    if event.lines[0] == ":heart:" {
        event.lines[0] = "\u{2764}".into();
    }
    Flow::Continue
}
```

A cancelled sign shows the text it had when the editor opened. A remote server is sent nothing, so it counts
this player as the sign's editor until they move out of reach.

## Reading and interacting with a container

`host.screen_menu()` returns the live menu only when its container screen is open, including the
normal player inventory but not creative tabs. In `container_mouse_input_pre`, `event.menu` is that
same handle. Button presses and releases, held-button movement and wheel scroll arrive after the
existing read-only screen Pre hook and before the screen acts. This hook has a mutable `ClientHost`.
Returning `Flow::Cancel` replaces the screen's handling of that input, including its usual Post
hook. If you take over a press and its drag, handle the matching release too; don't swallow the
release of a drag the screen itself started.

Use menu-order indices throughout. `menu.slot_count(host)` is the count, `menu.slot(host, index)`
and `menu.carried(host)` read live stacks (`Some(None)` is empty, outer `None` means unavailable),
and `menu.hovered_slot(host)` gives the screen's actual click target, even when empty. It follows
the game's hit margin, layout offsets and hidden slots; a narrow recipe book covering the menu
returns no hover. `menu.slot_kinds(host)` identifies known result slots, such as inventory
crafting slot 0. `menu.slot_holds(host, index, &candidate)` instead gives the maximum count the
slot can hold for that stack, including its components and the slot's own restrictions.
`Some(0)` means it won't accept that stack (e.g. stone into head armour, or into a result slot);
it does not identify the slot's role. This is not remaining space or a server promise.

```rust
use mod_api::{
    ClientHost, ContainerMouseInput, ContainerMouseInputPreEvent, Flow, Hooks, MenuClick,
    ScreenRenderPostEvent,
};

#[derive(Default)]
struct ContainerHelper;

#[mod_api::horizon_mod]
impl Hooks for ContainerHelper {
    fn container_mouse_input_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ContainerMouseInputPreEvent,
    ) -> Flow {
        // Example gesture: Alt + wheel up shift-clicks the hovered slot.
        if event.modifiers & 4 == 0
            || !matches!(event.input, ContainerMouseInput::Scroll([_, y]) if y > 0.0)
        {
            return Flow::Continue;
        }
        let menu = event.menu;
        let Some(slot) = menu.hovered_slot(host) else {
            return Flow::Continue;
        };
        if menu.click(host, &[MenuClick::QuickMove { slot }]) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        let Some(menu) = host.screen_menu() else { return };
        let Some(index) = menu.hovered_slot(host) else { return };
        let Some(boxes) = menu.slot_boxes(host) else { return };
        if let Some(&Some(rect)) = boxes.get(index) {
            event.draw.fill(rect, 0x66ff_a000);
        }
    }
}
```

`MenuClick::Clone` is refused outside creative mode. Server menus often read a middle click as a
third button, so `menu.middle_click(host, slot)` sends one in every game mode but spectator.
Outside creative no stack changes, here or on a vanilla server.

For a move plan, submit `Pickup` with `MouseButton::Left` or `Right`, `QuickMove` for
Shift-click, or `PickupAll` to collect matching stacks onto a stack already carried (the
ordinary double-click action). `Drag` submits a complete quick-craft gesture. These are the
ordinary predicted menu operations and server packets, not synthetic mouse input. A successful
submission is not acknowledgement. Reread `slot` and `carried` immediately to see prediction and
again on the next input or tick to see server corrections, rather than assuming the plan's state
is still current. Reacquire the handle and discard a pending plan if the screen closes, its handle
changes, or a read becomes unavailable. A stale handle cannot act on a replacement menu, even
when the server reuses the same window id.

`screen_render_post` already composites above the game's screen. Use the slot boxes in GUI
pixels to draw markers for locked slots as well as the highlight above. A hidden slot has no
box; while a narrow recipe book covers the menu there are no boxes to draw.

## Replacing the title splash

Native and Wasm mods can call `host.title_splash()` from the title's screen render hooks
(`event.screen.id == "title"`). It returns the exact text the client already picked, including
special-date and player-name splashes. It does not pick a new line each frame. If you cancel
`screen_render_pre` to replace the stock title drawing, you can still read the same text in
`screen_render_post`.
The loading frontend does not run screen render hooks until it hands the title to the game.

The result is `None` while another screen is active, when the player enables Hide Splash Texts, or
when no splash was selected.

## GUI-only in-world frames

A full-screen map can return `Flow::Cancel` from `render_frame` while `host.mod_screen()` is its
own screen. Paint the map in `screen_render_post` and use the regular screen input hooks. The
game presents the GUI over black in its usual SDR or HDR output, without preparing or drawing the
world. Full-frame screenshots and video export include the GUI; world icons and scene captures
wait for a world draw. Normal world rendering resumes on the next frame that does not request
GUI-only presentation, with fresh temporal history.

## Decorating Multiplayer rows

Implement the client hook `server_list_row_decorations` to draw on the saved servers in the title's
Multiplayer list. The event gives you the saved `name` and `address`, the full scrolled `rect`, and its
`visible_rect`. Both rectangles use `[x, y, width, height]` in GUI pixels. Position your decoration
relative to `rect`: the game clips the drawing to `visible_rect`, including at the scroll edges.
Hidden and offscreen entries, LAN games, the LAN scanner, and pages such as Add or Edit Server do not
fire the hook.
Native and WebAssembly client mods use the same hook and `DrawContext` methods.

`mouse` gives the pointer in GUI pixels only when it's over the visible part of the row. Append
`Text` lines to `tooltip` then; the screen places them after drawing its contents, outside the row
clip, and keeps its own ping or player tooltip lines first. You can test the pointer against your
sprite's rectangle if you want the tooltip only on the sprite. Keep saved addresses private; do not
log them or send them off the client.

```rust,ignore
fn server_list_row_decorations(
    &self,
    _: &dyn ClientHost,
    event: &mut ServerListRowDecorationsEvent<'_>,
) {
    let [x, y, w, _] = event.rect;
    let [sx, sy, sw, sh] = [x + w - 16.0, y + 23.0, 12.0, 8.0];
    let painted = event.draw.sprite(
        "example:gui/sprites/region_flag",
        [0.0, 0.0, 12.0, 8.0],
        [sx, sy, sw, sh],
        None,
    );
    if painted
        && let Some([mx, my]) = event.mouse
        && (sx..sx + sw).contains(&mx)
        && (sy..sy + sh).contains(&my)
    {
        event.tooltip.push(Text::literal("Server region"));
    }
}
```

## Reading and changing the saved servers

`host.saved_servers()` gives a client mod the servers on the player's Multiplayer list, in its order, each
a `SavedServer` with a `name` and an `address`. `add_saved_server` puts one at the end, as Add Server's Done
does, and `remove_saved_server` takes one off. They work on the title and in a world, and an open Multiplayer
list shows the change at once. Servers joined by Direct Connection and LAN games are not on the list.

The addresses are private player data, so a native mod asks for all three in its own manifest:

```toml
[native]
saved_servers = true
```

Without it, and for a wasm mod, each call answers `SavedServersError::NotPermitted`. The game doesn't ask the
player before a change: add or remove a server when they choose to, and don't add again one they deleted. Do
not log the addresses or send them off the client.

A modpack that brings its own server adds it from a button on its screen:

```rust,ignore
let server = SavedServer::new("My Pack", "play.example.net");
match host.add_saved_server(&server) {
    Ok(()) | Err(SavedServersError::AlreadySaved) => {}
    Err(error) => eprintln!("could not save the pack's server: {error}"),
}
```

To remove a server, pass it as `saved_servers` gave it: it is named, not numbered, so a list that changed in
between never loses another server. A change answers `Busy` while the player edits, deletes or drags a saved
server, and `File` when the list can't be read in full; that file is never overwritten. Each call reads the
file, so ask when your screen opens, not every frame.

## Quit Game

A native client mod with its own Quit Game confirmation can call `host.request_client_quit()`
after the player confirms. The call works from a title input hook's shared `ClientHost`.
It returns `true` when queued, then the client starts its normal shutdown after the hook
dispatch returns. This includes saving and stopping an open integrated server.
It returns `false` if a quit is already queued or underway, or when the host cannot quit
the primary window, for example on a headless client or a splitscreen guest.

## Replacing the saving-world screen

Native and wasm client mods can use `Hooks::closing_save_screen_draw` when the
window prepares a drawable saving-world frame, separately from ordinary
screen, HUD and frame hooks. It does not run on a suspended renderer, startup
or resource-reload frames, leaving a remote server, quitting from the title
without a save, or headless saves.

The event reports `ClosingSaveOperation::LeaveWorld` when closing a local world,
`QuitClient` when saving to exit, and `ExplicitSave` for control-socket `save` and
`save-all` only when they take the client-owned pending-save path and show this
screen. An explicit save already underway stays `ExplicitSave` even if a quit
is queued behind it. Integrated-server saves requested directly by those
commands do not show this screen.

`ClosingSaveStage` reports `Generation`, `Chunks`, `Entities`, `Writes`, or
`Server` (the client is waiting for the integrated server to save and stop).
`event.progress` is the default screen's coarse `[0, 1]` phase marker for
`Chunks`, `Entities`, and `Writes`. It is `None` during `Generation` and
`Server`: there is no measured progress for those waits.

Draw the entire replacement with `event.draw` in GUI pixels and return
`Some(())` to suppress the default drawing. Return `None` without drawing to
leave the decision to the next listener or Horizon. The first replacement
wins. This affects only the frame: mods cannot cancel, complete, or reschedule
the save through this hook. The default widget screen ID remains `saving`.

## Replacing loading and reload overlays

Native and wasm client mods can use `Hooks::reload_overlay_v2` to replace
resource-pack reloads (`ReloadOverlayCause::ResourceReload`), in-game shader
compiles/toggles (`ShaderCompile`), and mod-requested previews (`Preview`).
The event carries `event.state` (`cause`, `stage`, raw `progress`,
`smoothed_progress`, `elapsed_ms`, `delta_ms`, `finishing_ms`, and the resolved
`LoadingOverlayStyle`), the stock status `line`, and `event.draw` in GUI pixels.

Return `Some(ReloadOverlayReplacement)` to claim the frame (the first
replacement wins, running before `reload_overlay` v1 on resource reloads). Return
`None` without drawing to fall through to `reload_overlay` v1 for
`ResourceReload`, or directly to Horizon's stock painter for `ShaderCompile` and
`Preview`. `opaque` controls whether world rendering is skipped underneath and
satisfies deferred shader-swap gating; `block_input` gates input independently;
and `keep_alive` keeps calling the hook after `finishing_ms` becomes `Some` so a
custom exit animation can finish, capped at `MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS`.
Existing `reload_overlay` v1 listeners continue to work unchanged on resource
reloads when no v2 listener claims the frame.

## Taking a screenshot

`ClientHost::request_screenshot()` takes a screenshot as the screenshot key (F2) does. The next
frame is read back at the size F2 saves, the `screenshot` hook runs on it as it does for F2 (so every
mod's screenshot listener sees mod-started screenshots too, and may change, rename or cancel them), and
the PNG is written to the player's `screenshots` folder under vanilla's file name with F2's chat line.
`Ok(())` means the screenshot is queued, not yet written.

A mod-started screenshot never replaces a file. Each PNG is written to a temporary file in the same
folder and then published under its final name only if no file has that name: a name the hook picked
that already exists keeps the existing file, the new one is deleted, and the chat line reports the
failure. A failed write leaves no partial file. A name the hook picked may create at most one new
folder: a deeper path reports the failure and writes nothing.

It returns `Err(ScreenshotError)` and queues nothing:

| Error | When |
|---|---|
| `Busy` | a capture is queued or being read back, the `screenshot` hook is running, a screenshot is still being written, or a screenshot sequence runs |
| `BudgetExhausted` | mod-started screenshots have written 4 GiB this game session, shared by all mods |
| `Folder` | the `screenshots` folder could not be created |
| `Unavailable` | no window renders here: a server's thread or a client without a renderer |

One screenshot runs at a time, so a mod cannot queue a burst. The session budget counts each written
capture at its uncompressed size after the hook (4 bytes a pixel, 6 for an HDR copy), an upper bound on
the PNGs, and at least 1 MiB: about 500 screenshots at 1920 by 1080, 120 at 3840 by 2160, and never more
than 4096. A capture that would pass the budget once the hook has run is not written, and the chat line
reports the failure. The budget is reset when the game restarts. F2 itself is never limited.

## Moving and hiding a container screen's slots

A client mod that redraws a vanilla container screen (Legacy4J's inventory, crafting table or
furnace layouts, for example) can move the open screen's slots to its own artwork, or hide them, as
a Java screen sets `Slot.x`/`Slot.y` or deactivates a slot:

```rust
// Menu index 0 of a crafting table is its result: put it at (134, 30).
host.set_screen_slot(0, Some([134.0, 30.0]))?;
// On the same screen, hide the first slot of the player's inventory.
host.set_screen_slot(10, None)?;
// Where a slot is now, or None while hidden.
let result = host.screen_slot(0);
```

`slot` is a menu slot index, in the order `MenuRef::slot_boxes` uses. A position is the item's top
left corner in GUI pixels from the screen's `rect` top left (`leftPos`, `topPos`): the numbers a Java
`Slot` holds. From the next frame the slot (its item, its empty-slot icon and the recipe book's ghost
item) is drawn, hovered, highlighted, clicked, dragged over and given its tooltip at its new place,
and `MenuRef::slot_boxes` reports it there; a hidden slot is none of these, and `ScreenView.slots` no
longer counts it. A position outside the screen's image is allowed: a click on a moved slot there is
a click on the slot, where vanilla would count it outside the window, as a Java screen that places
slots outside its image widens `hasClickedOutside` over them. The screen's background is the mod's
to draw. `ClientHost::screen_slot()` reads the slot's place back at once, before the frame
that draws it.

Only the screen changes. Nothing is sent: the menu, its slot indices and the server keep every
slot, so a hidden slot keeps its item and a shift-click may still fill it, as with a deactivated
Java slot. The changes last until the screen closes or another menu replaces it; the next open
starts from the screen's own layout. Repeating a slot's current place changes nothing, so a screen
hook may call it every frame.

It returns `Err(ScreenSlotRefusal)` and changes nothing:

| Refusal | When |
|---|---|
| `NoScreen` | no container screen is open: another screen or none, the creative inventory, or a native mod's own screen for the menu, which places its slots itself |
| `NoSuchSlot` | the open menu has no slot of that index |
| `HiddenAtOpen` | showing a slot the screen did not lay out when it opened, as vanilla leaves a mount's missing saddle or body armour slot inactive (hiding it again is already so, and returns `Ok`) |
| `BadPosition` | a coordinate is not finite, or is more than 1,000,000 from `leftPos`/`topPos` either way (Java's `Slot.x` is an int) |
| `Unavailable` | on a server, or with no game backend |

## Files dropped onto the window

`Hooks::screen_files_dropped` delivers files dropped onto the game window to the currently open
screen (vanilla's `Screen.onFilesDrop`). Because the windowing layer emits one event per file, the
game collects all paths dropped during a single event-loop pass in delivery order and fires
`screen_files_dropped` once at the end of that pass (`about_to_wait`) with the full slice
(`&[PathBuf]`).

```rust,ignore
fn screen_files_dropped(
    &self,
    _: &dyn ClientHost,
    event: &mut ScreenFilesDroppedEvent<'_>,
) {
    if event.screen.id == "mod" {
        for path in event.paths {
            self.import(path);
        }
    }
}
```

The hook is observe-only: it has no cancel or handled flag, so built-in pack-drop handling on the
resource-pack and Create New World screens continues to run unchanged. Paths are passed through as
OS `PathBuf`s without UTF-8 conversion; the engine reads no dropped file and sends no packet.
Nothing is collected when no mod listens, and drops while no screen is open (or on connect,
loading, or modal prompt screens) fire nothing.

## Opening a link or folder

A client mod's screen or button can ask to open a web link or a folder on the player's computer
without needing `&mut dyn ClientHost` — both methods take `&self`, so they can be called directly
from screen input hooks such as `screen_mouse_button_pressed_pre`:

```rust,ignore
fn screen_mouse_button_pressed_pre(
    &self,
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonPressedPreEvent<'_>,
) -> Flow {
    if host.mod_screen() != Some(ID) || event.button != 0 {
        return Flow::Continue;
    }
    if self.wiki_button.contains(event.screen.mouse) {
        host.open_url("https://example.com/wiki");
        return Flow::Cancel;
    }
    if self.config_button.contains(event.screen.mouse) {
        host.open_folder(ClientFolder::Config);
        return Flow::Cancel;
    }
    Flow::Continue
}
```

- **`ClientHost::open_url(url)`** shows vanilla's untrusted link confirmation screen
  (`ConfirmLinkScreen`) over the current screen before anything opens: the player chooses **Yes**
  to open it in the system browser, **Copy to Clipboard**, or **No** / Escape to return to the
  screen underneath. Only `http://` and `https://` URLs with a non-empty host and no whitespace or
  control characters are accepted. Returns `false` for any other URL, while another link
  confirmation prompt is already open or queued, on a server, for a splitscreen guest, or in
  headless mode.
- **`ClientHost::open_folder(folder)`** opens one of three allowed folders in the desktop's file
  manager (`Blaze3D.openPath`), creating the folder first if it does not exist:
  - `ClientFolder::Config`: the calling mod's own `config/<mod id>/` folder
  - `ClientFolder::Data`: the calling mod's own `horizon-mod-data/<mod id>/` folder
  - `ClientFolder::Screenshots`: the player's `screenshots/` folder
  `ClientFolder` is `#[non_exhaustive]`. Returns `false` on a server, for a splitscreen guest, in
  headless mode, outside a mod call (for `Config` and `Data`), or if creating or opening the
  folder fails.

## The player's resource packs

`ClientHost::resource_packs()` lists the packs of the Resource Packs screen, for a pack screen of
the mod's own or a mod that looks different when a certain pack is on:

```rust,ignore
let dark = host
    .resource_packs()
    .iter()
    .any(|pack| pack.enabled && pack.id == "file/Dark GUI.zip");
```

The packs that are on come first, from the lowest priority to the highest (as `options.txt` has
them), then the others by id. `required` packs are always on, and `hidden` ones are left out of
the game's own screen. Each call reads the pack folder and every pack's metadata, so call it when
a screen opens or resources reload, not every frame. The list can't be
changed through this call. Inside `add_pack_finders` it leaves out the packs that mods add.
