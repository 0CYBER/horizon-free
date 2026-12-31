//! What the launcher just did, said for 4.2 s (the mockup's `say`): on a wide window (1280 px
//! and more) a line in the top bar between the pages and the account, right-aligned at 70 %;
//! narrower, a glass toast along the window's bottom (`hzl-float`, 20 px corners).
//!
//! Any handler can say something, even one with only `&mut App`: the line waits here and the
//! launcher's drain (every 80 ms) draws it, then lets it go.

use super::*;
use crate::glass_ui::{self as ui, white};
use horizon_theme::glass::ink;
use std::path::Path;
use std::sync::Mutex;

/// How long a line stays (`setTimeout(…, 4200)`).
const SHOWN: Duration = Duration::from_millis(4200);

/// How long a line takes to fade out once its time is up.
const LEAVE: Duration = horizon_theme::MOVE.duration();

/// The line, when it was said, and its number (a new one restarts the 4.2 s).
static LINE: Mutex<Option<(String, Instant, u64)>> = Mutex::new(None);

/// Says `text` now, in place of whatever was said before.
pub(super) fn say(text: impl Into<String>) {
    let mut line = LINE.lock().unwrap_or_else(|e| e.into_inner());
    let n = line.as_ref().map_or(1, |l| l.2 + 1);
    *line = Some((text.into(), Instant::now(), n));
}

/// The line still showing, its number, and whether its time is up (it is fading out).
fn current() -> Option<(String, u64, bool)> {
    let mut line = LINE.lock().unwrap_or_else(|e| e.into_inner());
    if line
        .as_ref()
        .is_some_and(|l| l.1.elapsed() >= SHOWN + LEAVE)
    {
        *line = None;
    }
    line.as_ref()
        .map(|l| (l.0.clone(), l.2, l.1.elapsed() >= SHOWN))
}

/// Whether `line` is drawn floating over the page rather than in the top bar, which would cut
/// a long one short.
fn floats(line: &str, glass: bool, wide: bool, covered: bool) -> bool {
    !(glass && wide && !covered && crate::mods_page::toasts(line))
}

/// What the toast is saying now.
#[cfg(test)]
pub(super) fn said() -> Option<String> {
    current().map(|line| line.0)
}

/// How far the line is in, 0 to 1: it fades in as it is said and out when its time is up, and
/// a new line said while one fades out turns back from where it was.
fn shown(leaving: bool) -> f32 {
    crate::motion::toward("toast", !leaving, crate::motion::POP)
}

/// `/Users/me/x` as `~/x`, as the mockup writes folders.
pub(super) fn tilde(path: &Path) -> String {
    let shown = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && shown.starts_with(&home) => {
            format!("~{}", &shown[home.len()..])
        }
        _ => shown,
    }
}

/// Opens `path` in the system's file manager (or its app), and says so.
pub(super) fn open(cx: &mut App, path: &Path) {
    cx.open_with_system(path);
    say(trf("Opened {path}", &[("path", &tilde(path))]));
}

impl Launcher {
    /// From the drain: whether the line changed (a new one, or the last one gone).
    pub(super) fn toast_tick(&mut self) -> bool {
        let now = current();
        let leaving = now.as_ref().is_some_and(|l| l.2);
        let n = now.map(|l| l.1);
        // A line fading out is drawn again so its fade starts on time, without a pointer move.
        let changed = n != self.toast_seen || leaving;
        self.toast_seen = n;
        changed
    }

    /// The top bar's line, on a wide window (`hidden … xl:block`).
    pub(super) fn toast_in_topbar(&self) -> Option<Div> {
        (self.window_width >= 1280.).then(|| {
            let line = current().filter(|l| crate::mods_page::toasts(&l.0));
            let p = line.as_ref().map_or(0., |l| shown(l.2));
            ui::text(13., FontWeight::NORMAL, 0.7)
                .flex_1()
                .min_w_0()
                .pl(px(16.))
                .text_right()
                .truncate()
                .opacity(p)
                .children(line.map(|l| l.0))
        })
    }

    /// The toast along the bottom, on a narrower window (`xl:hidden`), and on any window while
    /// the consent or owner screen covers the top bar: the root draws it above them. The Blocks
    /// look has no top bar line, so it always floats there, on its own plate.
    pub(super) fn toast_float(&self) -> Option<Div> {
        let t = self.theme;
        let covered = self.asking_consent() || self.asking_owner();
        let (said, _, leaving) = current()?;
        if !floats(&said, t.glass, self.window_width >= 1280., covered) {
            return None;
        }
        let p = shown(leaving);
        let (toast, line) = if t.glass {
            let line = ui::text(13., FontWeight::NORMAL, ink::FULL).text_color(white(ink::FULL));
            (crate::glass::float(20.), line)
        } else {
            let toast = plate(&t).bg(t.page);
            (toast, text(theme::LABEL).text_color(t.ink))
        };
        Some(
            div()
                .absolute()
                .left(px(16.))
                .right(px(16.))
                .bottom(px(16.))
                // As wide as what it says, in the middle.
                .flex()
                .justify_center()
                .child(
                    toast
                        .relative()
                        // A long line wraps inside the window.
                        .min_w_0()
                        .px(px(16.))
                        .py(px(12.))
                        .opacity(p)
                        .top(px(crate::motion::POP_RISE * (1. - p)))
                        .child(line.relative().child(said)),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::floats;

    #[test]
    fn a_line_too_long_for_the_top_bar_floats_whole() {
        assert!(!floats("Short.", true, true, false));
        assert!(floats(&"A long reason. ".repeat(12), true, true, false));
    }
}
