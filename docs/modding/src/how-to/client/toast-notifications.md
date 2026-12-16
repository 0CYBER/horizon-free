# Toast notifications

A client mod can show a toast of its own, and filter every toast before it shows.

## Showing a toast

`ToastsClientHost::add_toast` shows a system toast (`SystemToast` in Java): a yellow title over an
optional white description.

```rust,ignore
use mod_api::prelude::*;
use mod_api::{ModToast, Text};

fn download_progress(host: &dyn ClientHost, percent: u32) {
    let toast = ModToast::new(Text::literal("Downloading maps"))
        .description(Text::literal(format!("{percent}% done")))
        .display_time(10_000)
        .token("download");
    if let Err(refused) = host.add_toast(toast) {
        log::debug!("no toast: {refused}");
    }
}
```

`display_time` is in milliseconds, 5000 when left out, and the player's Notification Time option
scales it. With a `token`, a toast of your mod that has the same token and still waits or shows takes
the new text and display time and its time starts again (`SystemToast.addOrUpdate`); otherwise a new
toast is added. Other mods' tokens are separate from yours.

`Ok(())` means the toast was accepted. On the next frame it goes through `toast_add` (below) as
`ToastKind::Mod`, your own listener included, so don't add a toast for each `Mod` toast you hear of.
It then takes a free slot on any screen, or waits for one in the order added. A tall toast takes as
many 32-pixel slots as it covers. Turning your mod off drops its toasts that aren't on screen yet.

A refusal queues nothing: `AddToastError::Text` (a component was refused at the boundary) or
`Unavailable` (a server's thread, which shows no toasts). Match it non-exhaustively.

## Filtering toasts

Implement `Hooks::toast_add` to filter a client notification before it enters its
queue (NeoForge `ToastAddEvent`). The hook receives a read-only `ClientHost` and
`ToastAddEvent`: `kind` is a `ToastKind`, and `title` and `description` are mutable
text components. Return `Flow::Cancel` to discard only that candidate, or
`Flow::Continue` after optionally replacing either component. No slot, animation
or toast sound is started for a cancelled candidate.

### Toast families and edits

The families are `Advancement`, `Recipe`, `Tutorial`, `System`, `Other` (including
now-playing music) and `Mod` (a toast a mod added). Match non-exhaustively. For advancement toasts, the title is
the task/goal/challenge label and the description is the advancement's name, not
its advancement-screen description. Recipe notifications keep their rotating
station/result icons; tutorial hints keep their progress bar. Edits change only
the displayed text, not these identities or lifetimes. Setting the optional
description to `None` removes that line.

### Admission rules

The hook runs for new additions, not in-place `addOrUpdate` changes to an existing
recipe or system toast. A cancelled tutorial hint is not retried every frame;
a later, different hint is a new candidate. Title-screen backup/access failures,
narrator notices, pack download/failure and chunk IO notices all use the same
admission point. Candidates produced during the initial resource loading screen wait until
the game can invoke the hook with a `ClientHost`. The pause screen's persistent song label
is HUD content, not a queued toast, and is not filtered by this hook.
