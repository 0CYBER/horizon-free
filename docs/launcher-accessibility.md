# The launcher and screen readers

The launcher is a native GPUI Fast application. GPUI builds an
[AccessKit](https://accesskit.dev/) tree for every window and hands it to the
platform's accessibility layer: NSAccessibility on macOS (through
`gpui-fast-macos`, which depends on `accesskit_macos`), UI Automation on
Windows and AT-SPI on Linux. There is no web view and no HTML to add ARIA to:
what a screen reader sees is that tree.

## What the tree needs

An element is only in the tree when it has both an id and a role, and a control
with a role but no name is announced as a bare "button" or "switch". So every
interactive control needs:

- an `id` (all of the launcher's controls already have one),
- a `role` (`Button`, `Switch`, `Tab`, `TextInput`, `ListItem`, ...),
- a name (`aria_label`) and, where it applies, its state (`aria_toggled`,
  `aria_selected`, `aria_value`).

`launcher/src/a11y.rs` is where the launcher does this, as each control is
built:

- `a11y::control` sets a role and a name.
- `a11y::switch`, `tab`, `radio`, `text_input` and `list_item` add the state of
  that kind of control.
- `a11y::A11yName` names a control whose label is only known at the call site
  (an icon button has no text of its own).

The shared controls in `glass_ui.rs`, `widgets.rs` and `shell.rs` use these, so
the buttons, tabs, menu rows and switches they draw carry a role and, where the
helper knows the visible label, a name. The names go through `tr()` like every
other player-facing string.

## What is covered

- Glass and blocky buttons, quiet buttons, links, menu rows and dropdown choices.
- Top-bar and pill tabs, including the open one (`aria_selected`).
- Segmented controls, as a set of `RadioButton`s, including the difficulty
  strip in the server dialog and the edition switch on the top bar.
- On/off switches (`aria_toggled`), including the ones drawn inside a setting row.
  Their name is the row's label, which call sites still have to pass with
  `a11y_name`; only some do.
- Icon buttons in the launcher's chrome and pages, including the Linux and
  Windows window controls, Home's Play menu and folder buttons, the top-bar
  search, sign-in, sponsor and account controls, the rail's buttons and More
  pill, the tab-scroll arrows, the Wardrobe turn buttons, the gallery arrows on
  mod project pages, the build-route chip and the instance icon button.
- Inline chips and pills built by pages: the account chips in both looks, the
  Home version and What's new pills, the available-update chips on mod rows,
  the native route pill on Home mods, the top-bar SMP pill, and the filter
  chips on mod pages.
- Preset accent colours and instance icon colours and textures are
  `RadioButton`s. The Custom colour picker is a named `Button` whose expanded
  state reflects whether the hue strip is open.
- Sliders (`Slider` with `aria_value`): the Glass and Blur look sliders and the
  Java memory sliders.
- Steppers and their increment buttons: the server settings steppers and the
  create-server player count.
- Dropdown and select triggers (`Button` with `aria_expanded`):
  version, sort, language and world pickers.
- Disclosure and expand/collapse toggles (`Button` with `aria_expanded`): version
  groups, the Mods filters, the welcome "what's sent" detail, compiler output and
  the screenshots "show all".
- The friend-code and settings-search text fields (`TextInput` with the current
  value).
- Home's Worlds, Multiplayer, Installed mods and Packs lists, the command
  palette and language menu are `List`s whose rows carry their names; the
  launcher's dialogs (new/edit instance, server creation, settings, command
  palette, welcome, data collection, sign-in, update prompt, build import,
  build log, screenshot viewer and the unsaved-changes prompt) are named
  `Dialog` windows.

## What remains

- Sliders, steppers, dropdown triggers, popovers, context menus and disclosure
  toggles built by pages still need roles and names where they are not already
  covered. The hue and look strips, the server player and setting steppers, the
  sort and version pickers, the account and folder menus, and the patch-notes and
  version expanders are next.
- Larger inline page buttons, links, selection cards and checkboxes built by
  pages still need roles and names. `a11y::role` marks the control, `a11y_name`
  names it.
- Headings for sections and the remaining lists and popovers still need their
  structure exposed.
- Focus order and live regions: what is announced when a page opens or a
  download finishes, and where focus goes after a dialog closes.
- The tree has to be checked with real screen readers (VoiceOver on macOS, NVDA
  on Windows, Orca on Linux). A test cannot hear what they say.

## Checking a change

`a11y::tests::every_control_in_a_sample_screen_has_a_name` builds one of each
shared control and fails on any with an empty name. The log it reads is compiled
only in tests, so a frame costs nothing in a release build. When adding a
control, add it to the sample too.
