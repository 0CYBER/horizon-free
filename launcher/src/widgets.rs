//! The blocky look's building blocks and the hover tracking every look shares.
use super::*;
use crate::a11y::A11yName;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Primary,
    Secondary,
    Ghost,
}

/// The element under the pointer. Hover looks ease in and out from it ([`motion::toward`])
/// rather than snapping.
pub(crate) struct HoverState {
    on: Option<SharedString>,
}

pub(crate) static HOVER: Mutex<HoverState> = Mutex::new(HoverState { on: None });

pub(crate) fn track_hover(el: Stateful<Div>, id: SharedString) -> Stateful<Div> {
    el.on_hover(move |hovered, window, _| note_hover(&id, *hovered, window))
}

/// Whether `id` is the element [`hover_fade`] shows hovered now.
pub(crate) fn hover_is(id: &SharedString) -> bool {
    hover_is_in(&HOVER, id)
}

fn hover_is_in(hover: &Mutex<HoverState>, id: &SharedString) -> bool {
    hover
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .on
        .as_ref()
        .is_some_and(|h| h == id)
}

/// Records that `id` is now hovered or not, for [`hover_fade`]: an element whose own hover
/// listener does more calls it.
pub(crate) fn note_hover(id: &SharedString, hovered: bool, window: &mut Window) {
    let mut state = HOVER.lock().unwrap_or_else(|e| e.into_inner());
    let is_on = state.on.as_ref().is_some_and(|h| h == id);
    if hovered && !is_on {
        state.on = Some(id.clone());
    } else if !hovered && is_on {
        state.on = None;
    }
    window.refresh();
}

/// A layer under an element's content that fades `color` in while it is hovered. `bleed` lets
/// it reach past the element on the left and right, as the hover plate of a list row does.
pub(crate) fn hover_layer(id: &SharedString, color: Hsla, radius: f32, bleed: f32) -> AnyElement {
    let layer = || {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-bleed))
            .right(px(-bleed))
            .rounded(px(radius))
    };
    hover_fade(id, layer, move |d, a| d.bg(color.opacity(color.a * a)))
}

/// The `layer` made while the element `id` (see [`track_hover`]) is hovered, eased in and out:
/// `paint` draws it at a strength from 0 (not shown) to 1. An element not hovered draws nothing,
/// so a long list costs no layers.
pub(crate) fn hover_fade(
    id: &SharedString,
    layer: impl FnOnce() -> Div,
    paint: impl Fn(Div, f32) -> Div + 'static,
) -> AnyElement {
    hover_ease(id, layer, paint, horizon_theme::QUICK)
}

/// [`hover_fade`] on any motion: the spring for the site's moving parts, QUICK for colour. A
/// leave partway through turns back from wherever the layer had got to ([`motion::toward`]).
pub(crate) fn hover_ease(
    id: &SharedString,
    layer: impl FnOnce() -> Div,
    paint: impl Fn(Div, f32) -> Div + 'static,
    on: horizon_theme::Motion,
) -> AnyElement {
    let hovered = hover_is(id);
    let t = motion::toward(&format!("{id}-{}", on.name), hovered, on);
    if !hovered && t <= 0. {
        // Not hovered: nothing to draw (out of the flow, so it takes no gap either).
        return div().absolute().into_any_element();
    }
    paint(layer(), t).into_any_element()
}

/// The element `el` itself — not a layer inside it — eased between its rest and hovered looks on
/// the spring, as the site's cards lift: `paint` draws it at a strength from 0 (rest) to 1
/// (hovered), and a leave turns back from wherever it had got to. `el` is made `relative()`, so a
/// `top` offset moves it without moving its neighbours.
pub(crate) fn hover_move(
    id: &SharedString,
    el: Stateful<Div>,
    paint: impl Fn(Stateful<Div>, f32) -> Stateful<Div> + 'static,
) -> AnyElement {
    let hovered = hover_is(id);
    let t = motion::toward(&format!("{id}-move"), hovered, motion::SPRING);
    if !hovered && t == 0. {
        return el.into_any_element();
    }
    paint(el.relative(), t).into_any_element()
}

thread_local! {
    /// The press transition for each button that has been clicked.
    static PRESSES: std::cell::RefCell<std::collections::HashMap<SharedString, motion::PressState>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Records left-button presses on `el` for [`press_fade`]. Mouse down and up are discrete input
/// events, unlike hover, so this does not ride the hover tracking that buttons avoid (#23838).
pub(crate) fn track_press(el: Stateful<Div>, id: SharedString) -> Stateful<Div> {
    let down = id.clone();
    let up = id.clone();
    let out = id;
    el.on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
        note_press(&down, true, window)
    })
    .on_mouse_up(gpui::MouseButton::Left, move |_, window, _| {
        note_press(&up, false, window)
    })
    .on_mouse_up_out(gpui::MouseButton::Left, move |_, window, _| {
        note_press(&out, false, window)
    })
}

fn note_press(id: &SharedString, down: bool, window: &mut Window) {
    let now = Instant::now();
    let changed = PRESSES.with_borrow_mut(|presses| {
        let Some(state) =
            motion::PressState::transition(presses.get(id).copied(), down, now, motion::still())
        else {
            return false;
        };
        presses.insert(id.clone(), state);
        true
    });
    if changed {
        window.refresh();
    }
}

/// The button's face `el` eased between its rest look and its pressed look: `paint` draws it at
/// a strength from 0 (rest) to 1 (pressed) on QUICK, and back out when released. Under reduced
/// motion the pressed look is drawn at once while down.
pub(crate) fn press_fade(
    id: &SharedString,
    el: Div,
    paint: impl Fn(Div, f32) -> Div + 'static,
) -> AnyElement {
    let state = PRESSES.with_borrow(|presses| presses.get(id).copied());
    let Some(state) = state else {
        return el.into_any_element();
    };
    let now = Instant::now();
    let still = motion::still();
    if !still && state.is_animating(now) {
        // GPUI schedules frames. Use elapsed time from the input event for painting and
        // reversing so the two paths agree even if the first repaint is delayed.
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let start = *START.get_or_init(|| state.changed);
        let key = ElementId::named_usize(
            format!("{id}-press"),
            state.changed.saturating_duration_since(start).as_nanos() as usize,
        );
        return el
            .with_animation(
                key,
                gpui::Animation::new(horizon_theme::QUICK.duration()),
                move |d, _| paint(d, state.strength_at(Instant::now(), false)),
            )
            .into_any_element();
    }
    let strength = state.strength_at(now, still);
    if strength == 0. {
        el.into_any_element()
    } else {
        paint(el, strength).into_any_element()
    }
}

/// Text set in one step of the type scale: headings (heading, title, display) in the pixel face.
pub(crate) fn text(step: theme::Step) -> Div {
    let d = div().text_size(px(step.px)).line_height(px(step.line_px()));
    let d = if step.mono {
        d.font_family(theme::MONO)
    } else if step.px >= theme::HEADING.px {
        d.font_family(theme::PIXEL)
    } else {
        d
    };
    if step.weight >= 500 {
        d.font_weight(FontWeight::MEDIUM)
    } else {
        d
    }
}

/// A release's tag as a title: mono, so its digits read at a glance.
pub(crate) fn version_tag(tag: &str) -> Div {
    div()
        .font_family(theme::MONO)
        .text_size(px(22.))
        .line_height(px(28.))
        .font_weight(FontWeight::MEDIUM)
        .child(
            horizon_launcher::nightly::label(tag)
                .or_else(|| build_import::label(tag))
                .unwrap_or_else(|| tag.trim_start_matches('v').to_string()),
        )
}

/// Horizon's mark: two stems, their reflection below, and the horizon across in the accent.
pub(crate) fn mark(size: f32, t: &Theme) -> Div {
    let u = size / 16.;
    let stem = |x: f32, y: f32, color: Hsla| {
        div()
            .absolute()
            .left(px(x * u))
            .top(px(y * u))
            .w(px(2. * u))
            .h(px(4. * u))
            .bg(color)
    };
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(stem(4., 3., t.ink))
        .child(stem(10., 3., t.ink))
        .child(stem(4., 8., t.ink.opacity(0.36)))
        .child(stem(10., 8., t.ink.opacity(0.36)))
        .child(
            div()
                .absolute()
                .left(px(u))
                .top(px(7. * u))
                .w(px(14. * u))
                .h(px(u))
                .bg(t.accent),
        )
}

/// The last thing the player did was press Tab: focused controls show a ring (a click focuses them
/// too, without one).
pub(crate) static KEYBOARD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Makes a control reachable with Tab and a controller's D-pad (`pad_nav`), pressed with Enter,
/// Space or A, with a ring when the keyboard or the controller put it in focus.
pub(crate) fn keyboard(el: Stateful<Div>, t: &Theme) -> Stateful<Div> {
    // A ring with a gap of page colour, so it shows around filled buttons too.
    let ring = vec![
        ring_shadow(t.accent, 4., false),
        ring_shadow(t.page, 1.5, false),
    ];
    keyboard_ring(el, crate::pad_nav::Kind::Control, ring)
}

/// Play, filling a button that clips what is drawn outside it, beside the button's own menu:
/// [`keyboard`] with the ring inside its edge in `ink`, the label's colour. Where a
/// controller's focus starts when nothing has it.
pub(crate) fn keyboard_home_inside(el: Stateful<Div>, ink: gpui::Hsla) -> Stateful<Div> {
    keyboard_ring(
        el,
        crate::pad_nav::Kind::Home,
        vec![ring_shadow(ink, 2., true)],
    )
}

/// A ring `spread` wide around (or, `inset`, inside) a control's edge. GPUI draws nothing for a
/// shadow without blur: half a pixel keeps it crisp.
fn ring_shadow(color: gpui::Hsla, spread: f32, inset: bool) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color,
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.5),
        spread_radius: px(spread),
        inset,
    }
}

fn keyboard_ring(
    el: Stateful<Div>,
    kind: crate::pad_nav::Kind,
    ring: Vec<gpui::BoxShadow>,
) -> Stateful<Div> {
    el.child(crate::pad_nav::mark(kind))
        .tab_index(0)
        .focus(move |s| {
            if KEYBOARD.load(Ordering::Relaxed) {
                s.shadow(ring)
            } else {
                s
            }
        })
}

/// A button: a block with a light bevel on top and a darker lip below, its label in the pixel
/// face. Primary (the one main action) is the violet face; Secondary a raised block; Ghost only
/// its label until the pointer is over it.
pub(crate) fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: Kind,
    t: &Theme,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let label = SharedString::from(tr(&label).to_string());
    let name = label.clone();
    let a11y_id = id.clone();
    if t.glass {
        return glass_ui::button(id, label, kind, t);
    }
    let t = *t;
    // The hover fill rides GPUI's own `:hover` style (composited over the face here), not a
    // tracked overlay layer: the layer is only drawn while tracked hover says the pointer is
    // on the button, and that state flipping under a still pointer flickers the button
    // (#23838). A `:hover` background never changes the button's size.
    let hover = match kind {
        Kind::Primary => t.on_face.opacity(0.10),
        Kind::Secondary => t.bevel.opacity(if t.glass { 0.10 } else { 0.35 }),
        Kind::Ghost => t.raised,
    };
    let hover_bg = match kind {
        Kind::Primary => t.face.blend(hover.opacity(hover.a)),
        Kind::Secondary => t.button.blend(hover.opacity(hover.a)),
        Kind::Ghost => hover.opacity(hover.a),
    };
    // The face moves inside the stateful button, so the press can ease it down and back without
    // changing the button's layout or the element callers attach `on_click` to.
    let face = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(theme::CONTROL))
        .px(px(14.))
        .font_family(theme::PIXEL)
        .text_size(px(15.))
        .font_weight(FontWeight::MEDIUM);
    let face = match kind {
        Kind::Primary => face
            .children(blocks::edges(t.face_bevel, t.face_lip, theme::LIP))
            .bg(t.face)
            .hover(move |s| s.bg(hover_bg))
            .text_color(t.on_face),
        Kind::Secondary => face
            .children(blocks::edges(t.button_bevel, t.lip, theme::LIP))
            .bg(t.button)
            .hover(move |s| s.bg(hover_bg))
            .text_color(t.ink),
        Kind::Ghost => face
            .text_color(t.muted)
            .hover(move |s| s.bg(hover_bg).text_color(t.ink)),
    };
    // The label sits on the block's face, above its lip; pressing pushes it down.
    let face = face.child(
        div()
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .pb(px(if kind == Kind::Ghost { 0. } else { 2. }))
            .child(label),
    );
    let face = press_fade(&id, face, move |d, p| {
        d.top(px(motion::PRESS * p))
            .opacity(1. - (1. - theme::PRESSED) * p)
    });
    let base = div()
        .id(id.clone())
        .relative()
        .flex()
        .flex_none()
        .cursor_pointer()
        .child(face);
    crate::a11y::control(
        a11y_id,
        keyboard(track_hover(track_press(base, id.clone()), id), &t),
        gpui::Role::Button,
        name,
    )
}

/// Bytes of a copied single line shown whole in a confirmation toast; a longer line is cut
/// to a preview of at most this many bytes.
const COPY_PREVIEW_BYTES: usize = 80;

/// What copying `text` says in the toast: short single-line text whole, as before; a long
/// single line as a short preview cut on a char boundary; multi-line text by its line count.
/// Only the wording is shortened — the caller still copies the full text.
pub(crate) fn copied_message(text: &str) -> String {
    let lines = text.lines().count();
    if lines > 1 {
        return trf("Copied {count} lines", &[("count", &lines.to_string())]);
    }
    if text.len() <= COPY_PREVIEW_BYTES {
        return trf("Copied {text}", &[("text", text)]);
    }
    let mut cut = COPY_PREVIEW_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    trf("Copied {text}…", &[("text", &text[..cut])])
}

/// Copies to the clipboard, or into `HORIZON_LAUNCHER_CLIPBOARD` when a test run sets it
/// (`horizon_launcher::desktop_seams`), without raising a toast. Use this when the button itself
/// shows confirmation.
pub(crate) fn copy_to_clipboard_quietly(cx: &mut App, item: gpui::ClipboardItem) {
    if let Some(file) = horizon_launcher::desktop_seams::clipboard_file() {
        let bytes = match item.entries().first() {
            Some(gpui::ClipboardEntry::Image(image)) => image.bytes.clone(),
            _ => item.text().unwrap_or_default().into_bytes(),
        };
        if let Err(e) = std::fs::write(&file, bytes) {
            eprintln!("{}: {e}", file.display());
        }
        return;
    }
    cx.write_to_clipboard(item.clone());
    #[cfg(target_os = "linux")]
    if let Some(text) = item.text() {
        sync_system_clipboard(text);
    }
    #[cfg(target_os = "windows")]
    if let Some(gpui::ClipboardEntry::Image(image)) = item.entries().first() {
        sync_windows_clipboard_image(&image.bytes, image.format);
    }
}

/// Copies to the clipboard, or into `HORIZON_LAUNCHER_CLIPBOARD` when a test run sets it
/// (`horizon_launcher::desktop_seams`).
pub(crate) fn copy_to_clipboard(cx: &mut App, item: gpui::ClipboardItem) {
    if let Some(text) = item.text() {
        glass_toast::say(copied_message(&text));
    }
    copy_to_clipboard_quietly(cx, item);
}

/// Copies a picture, without a toast. Whether it was copied: on Linux GPUI offers text only, so
/// the desktop's own tool has to take the picture, and without one the clipboard stays as it was.
pub(crate) fn copy_picture(cx: &mut App, image: gpui::Image) -> gpui::Task<bool> {
    #[cfg(target_os = "linux")]
    if horizon_launcher::desktop_seams::clipboard_file().is_none() {
        // Its own thread: `wl-copy` can wait until the desktop gives it the focus.
        let (done, taken) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let mime = Some(image.format.mime_type());
            let _ = done.send_blocking(give_to_desktop(&image.bytes, mime));
        });
        return cx.spawn(async move |_| taken.recv().await.unwrap_or(false));
    }
    copy_to_clipboard_quietly(cx, gpui::ClipboardItem::new_image(&image));
    gpui::Task::ready(true)
}

/// GPUI's Windows clipboard only writes custom registered formats (`"PNG"`, `"JFIF"`), omitting
/// standard `CF_DIB`. Without `CF_DIB`, Windows does not synthesize `CF_BITMAP`, so Chromium/
/// Electron apps, browsers, Discord, Paint and most Windows apps see no image on paste.
/// Write `CF_DIB` alongside the original registered format so every Windows app can paste it.
#[cfg(target_os = "windows")]
fn sync_windows_clipboard_image(bytes: &[u8], format: gpui::ImageFormat) {
    use std::ptr::{copy_nonoverlapping, null_mut};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::System::Ole::CF_DIB;

    let Some(dib) = horizon_launcher::screenshots::encode_dib(bytes) else {
        return;
    };

    unsafe fn set_bytes(format_id: u32, data: &[u8]) -> bool {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len());
        if hmem.is_null() {
            return false;
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            GlobalFree(hmem);
            return false;
        }
        copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
        GlobalUnlock(hmem);
        if SetClipboardData(format_id, hmem as HANDLE).is_null() {
            GlobalFree(hmem);
            return false;
        }
        true
    }

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                CloseClipboard();
            }
        }
    }

    let mut opened = false;
    for attempt in 0..5 {
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            opened = true;
            break;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if !opened {
        return;
    }
    let _guard = ClipboardGuard;

    unsafe {
        if EmptyClipboard() == 0 {
            return;
        }
        let _ = set_bytes(u32::from(CF_DIB), &dib);
        let native_name: Option<&[u16]> = match format {
            gpui::ImageFormat::Png => Some(&[b'P' as u16, b'N' as u16, b'G' as u16, 0]),
            gpui::ImageFormat::Jpeg => {
                Some(&[b'J' as u16, b'F' as u16, b'I' as u16, b'F' as u16, 0])
            }
            _ => None,
        };
        if let Some(name) = native_name {
            let registered = RegisterClipboardFormatW(name.as_ptr());
            if registered != 0 {
                let _ = set_bytes(registered, bytes);
            }
        }
    }
}

/// A Wayland compositor can ignore GPUI's copy: hand the text to the desktop's own tool too.
#[cfg(target_os = "linux")]
fn sync_system_clipboard(text: String) {
    if text.is_empty() {
        return;
    }
    // Off the UI thread: a tool can take its time.
    std::thread::spawn(move || give_to_desktop(text.as_bytes(), None));
}

/// [`offer_to_clipboard_tool`] with this session and its installed tools.
#[cfg(target_os = "linux")]
fn give_to_desktop(bytes: &[u8], mime: Option<&str>) -> bool {
    offer_to_clipboard_tool(
        bytes,
        mime,
        |variable| std::env::var_os(variable).is_some(),
        |tool| std::process::Command::new(tool),
    )
}

/// Gives `bytes` to the first clipboard tool that works in this session: `wl-copy` on Wayland,
/// `xclip` or `xsel` on X11. Whether one took them. `mime` is a picture's type, None for text;
/// `xsel` cannot name a type, so it only gets text.
#[cfg(target_os = "linux")]
fn offer_to_clipboard_tool(
    bytes: &[u8],
    mime: Option<&str>,
    session: impl Fn(&str) -> bool,
    command: impl Fn(&str) -> std::process::Command,
) -> bool {
    use std::io::Write;
    use std::process::Stdio;
    // The session's variable, the tool, its arguments and its option for the type.
    const TOOLS: [(&str, &str, &[&str], Option<&str>); 3] = [
        ("WAYLAND_DISPLAY", "wl-copy", &[], Some("--type")),
        ("DISPLAY", "xclip", &["-selection", "clipboard"], Some("-t")),
        ("DISPLAY", "xsel", &["--clipboard", "--input"], None),
    ];
    TOOLS.iter().any(|&(variable, tool, args, type_option)| {
        if !session(variable) {
            return false;
        }
        let mut command = command(tool);
        command.args(args);
        if let Some(mime) = mime {
            let Some(option) = type_option else {
                return false;
            };
            command.args([option, mime]);
        }
        let Ok(mut child) = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        // Closing the pipe tells the tool that the copy is complete.
        let whole = child
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(bytes).is_ok());
        child.wait().is_ok_and(|status| status.success()) && whole
    })
}

/// An on/off switch: a square knob sliding in a sunk track that turns violet when on.
pub(crate) fn switch(id: impl Into<SharedString>, on: bool, t: &Theme) -> Stateful<Div> {
    keyboard(switch_face(id, on, t), t)
}

/// The switch inside a control that provides its own keyboard focus.
pub(crate) fn switch_face(id: impl Into<SharedString>, on: bool, t: &Theme) -> Stateful<Div> {
    if t.glass {
        let look = glass_ui::look();
        return glass_ui::toggle_face(id, on, look.accent, look.on_accent);
    }
    let t = *t;
    let id: SharedString = id.into();
    let a11y_id = id.clone();
    let knob = if on { t.on_face } else { t.muted };
    let d = div()
        .id(id.clone())
        .relative()
        .flex_none()
        .w(px(44.))
        .h(px(24.))
        .cursor_pointer()
        .bg(if on { t.face } else { t.well })
        .child(
            div()
                .absolute()
                .top(px(2.))
                .size(px(16.))
                .bg(knob)
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(if on { t.face_lip } else { t.lip }),
                )
                .with_animation(
                    ElementId::named_usize(id, on as usize),
                    Animation::new(theme::MOVE).with_easing(ease_out_quint()),
                    move |d, p| d.left(px(if on { 2. + 20. * p } else { 22. - 20. * p })),
                ),
        );
    crate::a11y::switch(a11y_id, d, on)
}

/// A section's title inside a page: a pixel icon in the accent and the name in the pixel face.
pub(crate) fn section_title(label: &'static str, icon: &'static str, t: &Theme) -> Div {
    if glass_ui::flat() {
        return glass_ui::card_heading(tr(label)).px(px(16.)).pt(px(12.));
    }
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(blocks::icon(icon, 20., t.accent))
        .child(
            blocks::pixel(18., FontWeight::SEMIBOLD)
                .text_color(t.ink)
                .child(tr(label)),
        )
}

/// A segmented control: a sunk track, the chosen segment a raised block.
pub(crate) fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    current: T,
    t: &Theme,
    on_pick: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    if t.glass {
        return glass_ui::segments(id, options, current, t, on_pick);
    }
    let t = *t;
    div()
        .id(id)
        .flex()
        .flex_none()
        .p(px(2.))
        .gap(px(2.))
        .bg(t.well)
        .children(options.iter().map(|&(value, label)| {
            let active = current == value;
            let pick = on_pick.clone();
            keyboard(div().id(SharedString::from(format!("{id}-{label}"))), &t)
                .relative()
                .flex()
                .items_center()
                .h(px(theme::SEGMENT))
                .px(px(14.))
                .pb(px(2.))
                .font_family(theme::PIXEL)
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(t.button).text_color(t.ink).children(blocks::edges(
                        t.button_bevel,
                        t.lip,
                        3.,
                    ))
                })
                .when(!active, |d| {
                    d.text_color(t.muted).hover(move |s| s.text_color(t.ink))
                })
                .child(div().relative().child(tr(label)))
                .on_click(move |_: &ClickEvent, window, cx| pick(value, window, cx))
        }))
}

/// What the Play button does for the selected version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlayPress {
    Play,
    /// Not prepared, for an account that owns the game: prepare it (from the player's install,
    /// else downloaded from Mojang for that account), then play, as the official launcher does.
    PrepareThenPlay,
    /// Not prepared and no owner (signing in comes first), or busy preparing or playing.
    Nothing,
}

/// Account state uses the same semantic colors as the launcher's other notices. Keep a
/// distinct icon and the full label so color is never the only way to recognize a state.
pub(crate) fn account_status_line(
    status: Option<&account::session::Status>,
    progress: Option<&str>,
    t: &Theme,
) -> Div {
    use account::session::State;
    let (icon, color, label) = if let Some(progress) = progress {
        ("clock", t.muted, progress)
    } else {
        let (icon, color) = match status.map(|s| s.state) {
            Some(State::Ready) => ("check", t.success),
            Some(State::NeedsRefresh | State::Retry) => ("reload", t.warn),
            Some(State::SignInRequired) => ("user", t.danger),
            Some(State::OwnershipRequired) => ("info-box", t.danger),
            None => ("info-box", t.muted),
        };
        (
            icon,
            color,
            status.map_or("Sign-in not checked", |s| s.label()),
        )
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_color(color)
        .child(blocks::icon(icon, 14., color))
        .child(tr(label).to_owned())
}

/// Polling must handle each sign-in transition once. Replaying a completed sign-in
/// restarts every account's status worker and leaves the UI perpetually checking.
pub(crate) fn sign_in_change(
    shown: &mut Option<SignInState>,
    next: SignInState,
) -> Option<SignInState> {
    if shown.as_ref() == Some(&next) {
        return None;
    }
    *shown = Some(next.clone());
    Some(next)
}

/// `owner`: whether an account here owns the game, by the keychain (`Launcher::owner`).
pub(crate) fn play_press(prepared: bool, owner: Option<bool>, busy: bool) -> PlayPress {
    // Horizon-free: no account is needed to prepare the game either, since the preparation
    // comes from the player's own Minecraft install: Play prepares and then plays in one press,
    // even with no owner (and before the keychain has answered).
    let owner = if backend::OFFLINE_PLAY {
        Some(true)
    } else {
        owner
    };
    match (prepared, owner) {
        _ if busy => PlayPress::Nothing,
        (true, _) => PlayPress::Play,
        (false, Some(true)) => PlayPress::PrepareThenPlay,
        (false, _) => PlayPress::Nothing,
    }
}

/// What Play's button says for `press`, so its label is what a click does: "Prepare & play"
/// when it prepares first, "Sign in to play" when no account here owns the game (it does
/// nothing then; Horizon-free prepares instead, see [`play_press`]), "Play" otherwise (dimmed
/// while the keychain is still being read).
pub(crate) fn play_label(press: PlayPress, owner: Option<bool>) -> &'static str {
    match (press, owner) {
        (PlayPress::PrepareThenPlay, _) => "Prepare & play",
        (PlayPress::Nothing, Some(false)) => "Sign in to play",
        _ => "Play",
    }
}

/// Whether a shortcut that starts the game at once (a server's Join, a world's Play, a friend's
/// code, a pack's Play) starts it now: only when Play would play. Never while a preparation runs:
/// the game would open on half-written files.
pub(crate) fn starts_now(prepared: bool, preparing: bool, running: bool) -> bool {
    play_press(prepared, None, preparing || running) == PlayPress::Play
}

/// How the launcher's single running or starting game relates to the instance shown on Home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectedGameState<'a> {
    Idle,
    SelectedRunning { since: Instant },
    OtherRunning { id: Option<&'a str> },
    SelectedStarting,
    OtherStarting { id: Option<&'a str> },
}

/// Classifies the running or starting game against `selected_id`, so Home's play-time line and
/// Play/Stop controls only treat the started instance as running or starting (#20630).
pub(crate) fn selected_game_state<'a>(
    selected_id: Option<&str>,
    client_running: bool,
    client_run: Option<&'a (String, Instant)>,
    starting_client: bool,
    starting_instance: Option<&'a str>,
) -> SelectedGameState<'a> {
    if client_running {
        match (selected_id, client_run) {
            (Some(sel), Some((run_id, since))) if sel == run_id => {
                SelectedGameState::SelectedRunning { since: *since }
            }
            (_, run) => SelectedGameState::OtherRunning {
                id: run.map(|(id, _)| id.as_str()),
            },
        }
    } else if starting_client {
        match (selected_id, starting_instance) {
            (Some(sel), Some(start_id)) if sel == start_id => SelectedGameState::SelectedStarting,
            (_, start_id) => SelectedGameState::OtherStarting { id: start_id },
        }
    } else {
        SelectedGameState::Idle
    }
}

/// Looks up the active instance `id` in `instances`, returning its trimmed non-empty display name
/// and whether its Home view can be selected to reach Stop. Copied registry packs with
/// ambiguous IDs still need Stop on the current page.
pub(crate) fn other_game_info<'a>(
    instances: &'a [instances::Instance],
    id: Option<&str>,
) -> (Option<&'a str>, bool) {
    let Some(instance) = id.and_then(|id| instances.iter().find(|i| i.id == id)) else {
        return (None, false);
    };
    let name = Some(instance.name.trim()).filter(|s| !s.is_empty());
    let has_home = match instance.kind {
        instances::Kind::Default | instances::Kind::Own => true,
        instances::Kind::Pack => {
            crate::instances_page::registry_pack_on_home(instances, &instance.work).is_some()
        }
        instances::Kind::Port => false,
    };
    (name, has_home)
}

/// Status caption shown on Home's primary button when another instance is running or starting.
pub(crate) fn other_game_label(phase: crate::frame::RowPhase, name: Option<&str>) -> String {
    let name = name.map(str::trim).filter(|s| !s.is_empty());
    match (phase, name) {
        (crate::frame::RowPhase::Running, Some(instance)) => {
            trf("{instance} is running", &[("instance", instance)])
        }
        (crate::frame::RowPhase::Running, None) => tr("Another instance is running").into(),
        (crate::frame::RowPhase::Starting, Some(instance)) => {
            trf("{instance} is starting", &[("instance", instance)])
        }
        (crate::frame::RowPhase::Starting, None) => tr("Another instance is starting").into(),
    }
}

/// Whether `tag` can start being deleted now: it is installed, no instance plays it (`used_by`),
/// no install is writing it, and it is not already going. Another version deleting at the same
/// time does not stop it.
pub(crate) fn removable(
    installed: &[String],
    installing: Option<&str>,
    removing: &[String],
    used_by: &[&str],
    tag: &str,
) -> bool {
    used_by.is_empty()
        && installing != Some(tag)
        && installed.iter().any(|t| t == tag)
        && !removing.iter().any(|t| t == tag)
}

/// The row menu a press on a sidebar row leaves open: that row's, or none when it was already
/// that row's (the ⋮ and a right click on the row toggle the same way).
pub(crate) fn row_menu_after_press(
    open: Option<(String, bool)>,
    id: &str,
) -> Option<(String, bool)> {
    if open.as_ref().is_some_and(|(current, _)| current == id) {
        return None;
    }
    Some((id.to_owned(), false))
}

/// The row menu a press on row `id` leaves open when that same press may first have closed
/// a menu from outside it: `closed_at` is where the press went down and whose menu it
/// closed, `press_at` where this row's press went down. A press on the row whose menu just
/// closed leaves it closed; a press on another row moves the menu there; any other press
/// (a new one, at another position, or a keyboard click) toggles as
/// [`row_menu_after_press`] does.
pub(crate) fn row_menu_after_press_closed(
    open: Option<(String, bool)>,
    closed_at: Option<(Point<Pixels>, String)>,
    press_at: Option<Point<Pixels>>,
    id: &str,
) -> Option<(String, bool)> {
    let closed_owner = closed_at
        .filter(|(at, _)| press_at.as_ref() == Some(at))
        .map(|(_, owner)| owner);
    match closed_owner.as_deref() {
        Some(owner) if owner == id => None,
        Some(_) => Some((id.to_owned(), false)),
        None => row_menu_after_press(open, id),
    }
}

pub(crate) fn disabled(b: Stateful<Div>) -> Stateful<Div> {
    b.opacity(theme::DISABLED).cursor_default().tab_stop(false)
}

/// A page's title in the pixel face and one line on what it is for.
pub(crate) fn page_header(title: &str, description: &str, t: &Theme) -> Div {
    if t.glass {
        return glass_ui::page_head(tr(title), tr(description));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            blocks::pixel(36., FontWeight::SEMIBOLD)
                .text_color(t.ink)
                .child(tr(title).to_string()),
        )
        .child(
            text(theme::UI)
                .max_w(px(520.))
                .text_color(t.muted)
                .child(tr(description).to_string()),
        )
}

/// One row of a list, as its own panel: a name in the pixel face with an optional detail under
/// it, then a value or a control on the right. Rows were numbered in the quiet look; `_n` keeps
/// the call sites as they are.
/// How an available update is named: a Nightly by its title ("Nightly 2026-10-28 · 0c02067"), a
/// release by its tag.
pub(crate) fn update_name(release: &Release) -> &str {
    match release.nightly {
        Some(_) => &release.name,
        None => &release.tag,
    }
}

pub(crate) fn index_row(
    _n: usize,
    name: impl IntoElement,
    detail: Option<AnyElement>,
    right: Option<AnyElement>,
    t: &Theme,
) -> Div {
    if glass_ui::flat() {
        return glass_ui::setting_row(name, detail, right);
    }
    slot_row(None, name, detail, right, t)
}

/// The corners of a [`slot_row`]'s slot.
pub(crate) fn slot_radius() -> f32 {
    if glass_ui::flat() {
        8.
    } else {
        0.
    }
}

/// A row with an icon slot (`blocks::slot`, round at [`slot_radius`]) on its left: a project in the Mods page's lists.
pub(crate) fn slot_row(
    slot: Option<Div>,
    name: impl IntoElement,
    detail: Option<AnyElement>,
    right: Option<AnyElement>,
    t: &Theme,
) -> Div {
    if glass_ui::flat() {
        return div()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(16.))
            .py(px(12.))
            .children(slot)
            .child(
                glass_ui::setting_row(name, detail, right)
                    .p_0()
                    .bg(gpui::transparent_black())
                    .flex_1(),
            );
    }
    blocks::panel(t)
        .flex()
        .items_center()
        .gap(px(16.))
        .min_h(px(theme::ROW))
        .mb(px(8.))
        .px(px(16.))
        .py(px(12.))
        .children(slot)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    blocks::pixel(16., FontWeight::MEDIUM)
                        .text_color(t.ink)
                        .child(name),
                )
                .children(detail.map(|d| {
                    text(theme::CAPTION)
                        .text_color(t.muted)
                        .child(d)
                        .into_any_element()
                })),
        )
        .children(right)
}

/// Microsoft account actions go below the profile in the fixed-width glass card.
pub(crate) fn account_row(
    slot: Option<Div>,
    name: impl IntoElement,
    detail: Option<AnyElement>,
    actions: Div,
    t: &Theme,
) -> Div {
    if glass_ui::flat() {
        return div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(slot_row(slot, name, detail, None, t))
            .child(actions.flex_wrap().px(px(16.)).pb(px(12.)));
    }
    slot_row(slot, name, detail, Some(actions.into_any_element()), t)
}

/// A plate that stands apart from the page: notices, the console, the agents note.
pub(crate) fn plate(t: &Theme) -> Div {
    blocks::panel(t)
}

pub(crate) fn tab_action(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    t: &Theme,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    shell::action(id, shell::Action::Raised, t)
        .a11y_name(tr(&label).to_string())
        .child(shell::label(tr(&label).to_string()))
}

/// Floating text with no background
pub(crate) fn quiet_note(text_: impl Into<SharedString>, t: &Theme) -> Div {
    plate(t)
        .px(px(12.))
        .py(px(8.))
        .child(text(theme::CAPTION).text_color(t.muted).child(text_.into()))
}

/// Something went wrong: a dot in the danger colour, then what happened.
/// The Copy button's id in a [`notice`]: two notices can share a page, so the id follows
/// the text (the same error twice is the same banner anyway).
pub(crate) fn notice_copy_id(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("notice-copy-{:x}", hasher.finish())
}

pub(crate) fn notice(text_: String, t: &Theme) -> Div {
    let copied = text_.clone();
    let copy_id = notice_copy_id(&text_);
    plate(t)
        .flex()
        .gap(px(12.))
        .p(px(16.))
        .text_size(px(theme::UI.px))
        .line_height(px(21.))
        .text_color(t.ink)
        .border_l(px(6.))
        .child(
            div()
                .absolute()
                .top(px(-2.))
                .bottom(px(-2.))
                .left(px(-6.))
                .w(px(6.))
                .bg(t.danger),
        )
        .child(blocks::icon("info-box", 20., t.danger))
        .child(div().flex_1().min_w_0().child(text_))
        .child(
            button(copy_id, "Copy error", Kind::Ghost, t).on_click(move |_, _, cx| {
                copy_to_clipboard(cx, gpui::ClipboardItem::new_string(copied.clone()));
            }),
        )
}

/// An empty state: a short sentence, and the one thing to do about it.
pub(crate) fn centered(text_: &str, t: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(16.))
        .py(px(48.))
        .child(text(theme::UI).text_color(t.muted).child(text_.to_string()))
}

/// `1234` as `1,234`.
pub(crate) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A mono line in upper case: the status above a title, the footer's links.
pub(crate) fn caps(s: impl AsRef<str>) -> Div {
    // The glass look writes these as the mockup's small headings (`h3`): 13 px, medium.
    if glass_ui::on() {
        return glass_ui::text(13., FontWeight::MEDIUM, horizon_theme::glass::ink::BODY)
            .line_height(px(19.5))
            .child(s.as_ref().to_string());
    }
    text(theme::MICRO).child(s.as_ref().to_uppercase())
}

pub(crate) fn short(path: &std::path::Path) -> String {
    let home = dirs::home_dir().unwrap_or_default();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// A download's error as a player reads it: a lost connection is said plainly, without the
/// address and the system's error code; any other error stays as it is.
pub(crate) fn download_error(error: &str) -> String {
    if error.starts_with("No connection") {
        tr("Horizon couldn't reach the internet. Check your connection, then try again.")
            .to_string()
    } else {
        error.to_string()
    }
}

/// Why the releases list isn't loaded, without the list's own "could not be fetched", which the
/// page says already: a lost connection in plain words with its details under them, anything else
/// as `other` puts it.
pub(crate) fn list_error(error: &str, other: impl FnOnce(&str) -> String) -> String {
    let why = error
        .split_once(" could not be fetched: ")
        .map_or(error, |(_, why)| why);
    match why.starts_with("No connection") {
        true => format!("{}\n({why})", download_error(why)),
        false => other(why),
    }
}

pub(crate) fn megabytes(bytes: u64) -> String {
    if bytes < 1_000_000 {
        return tr("under 1 MB").to_string();
    }
    trf(
        "{count} MB",
        &[("count", &format!("{:.0}", bytes as f64 / 1_000_000.0))],
    )
}

/// A thin bar. A known fraction eases from its previous value; an unknown one shuttles slowly.
/// Progress: a plate-coloured track filling with the accent; work of unknown length shuttles.
pub(crate) fn progress_bar(fraction: Option<(f32, f32)>, t: &Theme) -> Div {
    // Night: a thin accent line on a plate's colour, square like the art. Glass: the mockup's
    // `Bar`, 4 px and round, in the accent's soft shade on white at 12 %.
    let n = t.night;
    let bar = div()
        .absolute()
        .top_0()
        .bottom_0()
        .bg(plate::alpha(n.accent, 1.))
        .when(t.glass, |d| {
            d.rounded_full()
                .bg(glass_ui::color(glass_ui::look().accent_soft))
        });
    let track = div()
        .relative()
        .flex_1()
        .h(px(6.))
        .bg(plate::alpha(n.card_hi, n.card_hi_alpha))
        .cut_straight()
        .when(t.glass, |d| {
            d.h(px(4.))
                .rounded_full()
                .bg(glass_ui::white(horizon_theme::glass::fill::ACTIVE))
        });
    match fraction {
        Some((from, to)) => {
            let (from, to) = (from.clamp(0.02, 1.), to.clamp(0.02, 1.));
            track.child(bar.left_0().with_animation(
                ElementId::named_usize("bar", (to * 1000.) as usize),
                Animation::new(theme::MOVE).with_easing(ease_out_quint()),
                move |d, p| d.w(relative(from + (to - from) * p)),
            ))
        }
        // Reduced motion holds the shuttle still where it can be seen (GPUI freezes a repeating
        // animation at its start, off the track).
        None if motion::still() => track.child(bar.left(relative(0.35)).w(relative(0.3))),
        None => track.child(
            bar.w(relative(0.3)).with_animation(
                "shuttle",
                Animation::new(Duration::from_millis(1600))
                    .repeat()
                    .with_easing(gpui::ease_in_out),
                |d, p| d.left(relative(-0.3 + 1.3 * p)),
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_lock::poison_lock;

    #[test]
    fn a_list_error_is_said_once_and_keeps_its_reason() {
        let said = |why: &str| {
            let error = format!("Horizon's releases list could not be fetched: {why}");
            list_error(&error, |why| format!("Not loaded. {why}"))
        };
        assert_eq!(
            said("No connection: timed out"),
            "Horizon couldn't reach the internet. Check your connection, then try again.\n\
             (No connection: timed out)"
        );
        assert_eq!(
            said("Download interrupted: reset"),
            "Not loaded. Download interrupted: reset"
        );
    }

    #[test]
    fn a_notices_copy_button_id_follows_its_text() {
        assert_eq!(notice_copy_id("boom"), notice_copy_id("boom"));
        assert_ne!(notice_copy_id("boom"), notice_copy_id("other boom"));
    }

    /// What a stand-in does with the copy: takes it, reads it but fails, or reads none of it.
    #[cfg(target_os = "linux")]
    const TAKES: &str = "cat > \"$0.bytes\"";
    #[cfg(target_os = "linux")]
    const FAILS: &str = "cat > \"$0.bytes\"; exit 1";
    #[cfg(target_os = "linux")]
    const READS_NOTHING: &str = ": > \"$0.bytes\"";

    /// Runs `offer_to_clipboard_tool` with only `tools` installed and returns whether one took
    /// the copy, with what each tool was given: its arguments, then the bytes. The stubs run
    /// through `sh`, because starting a file written a moment ago can fail while tests run at once.
    #[cfg(target_os = "linux")]
    fn offer_to_stubs(
        bytes: &[u8],
        mime: Option<&str>,
        session: &[&str],
        tools: &[(&str, &str)],
    ) -> (bool, Vec<(String, String, Vec<u8>)>) {
        let folder = tempfile::tempdir().unwrap();
        for (tool, does) in tools {
            let script = format!("printf '%s' \"$*\" > \"$0.args\"\n{does}\n");
            std::fs::write(folder.path().join(tool), script).unwrap();
        }
        let taken = offer_to_clipboard_tool(
            bytes,
            mime,
            |name| session.contains(&name),
            |tool| {
                let stub = folder.path().join(tool);
                if !stub.exists() {
                    return std::process::Command::new(stub);
                }
                let mut sh = std::process::Command::new("sh");
                sh.arg(stub);
                sh
            },
        );
        let mut given = Vec::new();
        for (tool, _) in tools {
            let stub = folder.path().join(tool);
            if let Ok(args) = std::fs::read_to_string(stub.with_extension("args")) {
                let bytes = std::fs::read(stub.with_extension("bytes")).unwrap();
                given.push((tool.to_string(), args, bytes));
            }
        }
        (taken, given)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_copied_picture_reaches_the_clipboard_tool_unchanged_with_its_type() {
        // Larger than a pipe holds, with every byte value: no text conversion may touch it.
        let picture: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 256) as u8).collect();
        let offer = |mime, session: &[&str], tools: &[(&str, &str)]| {
            offer_to_stubs(&picture, Some(mime), session, tools)
        };
        let gave = |tool: &str, args: &str| (tool.to_owned(), args.to_owned(), picture.clone());

        assert_eq!(
            offer("image/png", &["WAYLAND_DISPLAY"], &[("wl-copy", TAKES)]),
            (true, vec![gave("wl-copy", "--type image/png")])
        );
        assert_eq!(
            offer(
                "image/jpeg",
                &["DISPLAY"],
                &[("xclip", TAKES), ("xsel", TAKES)]
            ),
            (
                true,
                vec![gave("xclip", "-selection clipboard -t image/jpeg")]
            )
        );
        // A tool that fails is followed by the next one.
        assert_eq!(
            offer(
                "image/png",
                &["WAYLAND_DISPLAY", "DISPLAY"],
                &[("wl-copy", FAILS), ("xclip", TAKES)]
            ),
            (
                true,
                vec![
                    gave("wl-copy", "--type image/png"),
                    gave("xclip", "-selection clipboard -t image/png")
                ]
            )
        );
        // So is one that stops reading early, even if it reports success.
        let (taken, given) = offer(
            "image/png",
            &["WAYLAND_DISPLAY", "DISPLAY"],
            &[("wl-copy", READS_NOTHING), ("xclip", TAKES)],
        );
        assert!(taken);
        assert_eq!(
            given.last(),
            Some(&gave("xclip", "-selection clipboard -t image/png"))
        );
        // xsel would offer the picture as text, so it is not asked.
        assert_eq!(
            offer("image/png", &["DISPLAY"], &[("xsel", TAKES)]),
            (false, Vec::new())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn copied_text_still_goes_to_the_first_clipboard_tool_without_a_type() {
        let gave =
            |tool: &str, args: &str| (tool.to_owned(), args.to_owned(), b"hi \xc3\xa9".to_vec());
        assert_eq!(
            offer_to_stubs(
                "hi é".as_bytes(),
                None,
                &["WAYLAND_DISPLAY"],
                &[("wl-copy", TAKES)]
            ),
            (true, vec![gave("wl-copy", "")])
        );
        assert_eq!(
            offer_to_stubs("hi é".as_bytes(), None, &["DISPLAY"], &[("xsel", TAKES)]),
            (true, vec![gave("xsel", "--clipboard --input")])
        );
    }

    #[test]
    fn short_copied_text_is_shown_whole() {
        assert_eq!(copied_message("hello"), "Copied hello");
    }

    #[test]
    fn long_copied_line_is_previewed_on_a_char_boundary() {
        let long = "a".repeat(200);
        assert_eq!(copied_message(&long), format!("Copied {}…", "a".repeat(80)));

        // `é` is 2 bytes (79..81), so an 80-byte cut lands inside it and backs off to 79.
        let accented = format!("{}é{}", "a".repeat(79), "b".repeat(50));
        assert_eq!(
            copied_message(&accented),
            format!("Copied {}…", "a".repeat(79))
        );

        // `🦀` is 4 bytes (78..82), so the cut backs off to 78.
        let emoji = format!("{}🦀{}", "a".repeat(78), "b".repeat(50));
        assert_eq!(
            copied_message(&emoji),
            format!("Copied {}…", "a".repeat(78))
        );
    }

    #[test]
    fn a_poisoned_hover_state_recovers() {
        let id: SharedString = "poisoned-hover-probe".into();
        let other: SharedString = "not-hovered".into();
        let hover = std::sync::Mutex::new(HoverState {
            on: Some(id.clone()),
        });
        assert!(hover_is_in(&hover, &id));
        poison_lock(&hover);
        assert!(hover_is_in(&hover, &id));
        assert!(!hover_is_in(&hover, &other));
    }

    #[test]
    fn multiline_copied_text_is_reported_by_line_count() {
        assert_eq!(copied_message("one\ntwo\nthree"), "Copied 3 lines");
        assert_eq!(copied_message("one\r\ntwo"), "Copied 2 lines");
    }
}
