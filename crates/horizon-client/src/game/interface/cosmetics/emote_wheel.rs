//! The emote wheel (`key.emote`, B by default; bindable on a controller): the player's emotes
//! around the middle of the screen. Hover one and release the key, click it, or press its
//! number; Escape or the key again closes it. The game doesn't pause and nothing is sent to the
//! game server. It is a registered overlay screen (`horizon_hooks::screens`); the engine
//! forwards its trigger key, digits, Escape, clicks and trigger release here.

use crate::game::Game;
use horizon_hooks::screens::{Canvas, Entry, Host, Key, OverlayScreen};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Emotes on the wheel.
pub(in crate::game) const SLOTS: usize = 8;
/// The ring, in GUI pixels from the middle; inside `INNER` nothing is hovered.
const INNER: f32 = 30.0;
const OUTER: f32 = 92.0;
/// Held at least this long, releasing the key plays what is hovered (or closes); a tap leaves the
/// wheel open.
const HOLD: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Wheel {
    opened: Option<Instant>,
    hovered: Option<usize>,
}

/// The wheel's state, one per splitscreen seat (`horizon_hooks::seat`): the registered screen
/// is a single static, so its state cannot live on `Game`.
static WHEELS: Mutex<Vec<Wheel>> = Mutex::new(Vec::new());

fn wheel<R>(f: impl FnOnce(&mut Wheel) -> R) -> R {
    let mut wheels = WHEELS.lock().unwrap_or_else(PoisonError::into_inner);
    let seat = horizon_hooks::seat();
    if wheels.len() <= seat {
        wheels.resize_with(seat + 1, Wheel::default);
    }
    f(&mut wheels[seat])
}

/// The slice under a point `(dx, dy)` from the middle (GUI pixels, y down) of a wheel of `n`:
/// slice 0 is straight up, then clockwise. None in the dead middle or past the ring.
pub(in crate::game) fn slice_at(dx: f32, dy: f32, n: usize) -> Option<usize> {
    let r = dx.hypot(dy);
    if n == 0 || r < INNER || r > OUTER * 1.6 {
        return None;
    }
    let turn = std::f32::consts::TAU / n as f32;
    // Clockwise from up, centred on each slice.
    let angle = (dx.atan2(-dy) + turn / 2.0).rem_euclid(std::f32::consts::TAU);
    Some(((angle / turn) as usize).min(n - 1))
}

/// A point at `radius` and `angle` (radians clockwise from up) around `(cx, cy)`.
fn at(cx: f32, cy: f32, radius: f32, angle: f32) -> [f32; 2] {
    [cx + radius * angle.sin(), cy - radius * angle.cos()]
}

/// Plays the emote in `slot`, or closes when the slot holds none.
fn choose(host: &mut dyn Host, slot: usize) {
    let id = host.entries().get(slot).map(|entry| entry.id.clone());
    match id {
        Some(id) => host.choose(&id),
        None => host.close(),
    }
}

pub(in crate::game) struct EmoteWheel;

/// The registered screen; `cosmetics::register` registers it while cosmetics are enabled.
pub(in crate::game) static WHEEL: EmoteWheel = EmoteWheel;

impl OverlayScreen for EmoteWheel {
    fn id(&self) -> &'static str {
        "emote_wheel"
    }

    fn title(&self) -> &'static str {
        "horizon.emote_wheel.title"
    }

    fn control_name(&self) -> &'static str {
        "emote-wheel"
    }

    fn trigger(&self) -> Option<&'static str> {
        Some("key.emote")
    }

    fn enabled(&self) -> bool {
        super::enabled()
    }

    fn opened(&self, host: &mut dyn Host) {
        host.refresh();
        wheel(|wheel| {
            *wheel = Wheel {
                opened: Some(Instant::now()),
                hovered: None,
            }
        });
    }

    fn closed(&self) {
        wheel(|wheel| *wheel = Wheel::default());
    }

    fn key(&self, key: Key, host: &mut dyn Host) {
        match key {
            Key::Escape | Key::Trigger => host.close(),
            Key::Digit(slot) => choose(host, slot as usize),
        }
    }

    fn click(&self, host: &mut dyn Host) {
        match wheel(|wheel| wheel.hovered) {
            Some(slot) => choose(host, slot),
            None => host.close(),
        }
    }

    /// The emote key let go: a held press plays what is hovered, a tap keeps the wheel open.
    fn trigger_released(&self, host: &mut dyn Host) {
        let (held, hovered) = wheel(|wheel| {
            (
                wheel.opened.is_some_and(|at| at.elapsed() >= HOLD),
                wheel.hovered,
            )
        });
        if held || hovered.is_some() {
            match hovered {
                Some(slot) => choose(host, slot),
                None => host.close(),
            }
        }
    }

    fn draw(&self, canvas: &mut dyn Canvas, host: &mut dyn Host) {
        let names: Vec<String> = host
            .entries()
            .into_iter()
            .map(|entry| entry.label)
            .collect();
        let (w, h) = canvas.size();
        let (cx, cy) = (w / 2.0, h / 2.0);
        let n = names.len();
        // The cursor is in GUI pixels, as the canvas.
        let (mx, my) = canvas.cursor();
        let hovered = slice_at(mx - cx, my - cy, n);
        wheel(|wheel| wheel.hovered = hovered);
        // The ring: each slice a fan of quads, the hovered one brighter.
        let slices = n.max(1);
        let turn = std::f32::consts::TAU / slices as f32;
        let gap = 0.03;
        for i in 0..slices {
            let colour = match (n, hovered == Some(i)) {
                (0, _) => 0x9010_1018,
                (_, true) => 0xD0A9_8FFF,
                _ => 0xA010_1018,
            };
            let from = i as f32 * turn - turn / 2.0 + gap;
            let span = turn - 2.0 * gap;
            for k in 0..6 {
                let (a0, a1) = (
                    from + span * k as f32 / 6.0,
                    from + span * (k + 1) as f32 / 6.0,
                );
                canvas.quad(
                    [
                        at(cx, cy, INNER, a0),
                        at(cx, cy, OUTER, a0),
                        at(cx, cy, OUTER, a1),
                        at(cx, cy, INNER, a1),
                    ],
                    colour,
                );
            }
        }
        canvas.background();
        // Each slice's number and name, in the middle of its band.
        for (i, name) in names.iter().enumerate() {
            let [x, y] = at(cx, cy, (INNER + OUTER) / 2.0, i as f32 * turn);
            let label = format!("{} {name}", i + 1);
            let lw = canvas.text_width(&label);
            let colour = if hovered == Some(i) {
                u32::MAX
            } else {
                0xFFC8_C8D0
            };
            canvas.text(x - lw / 2.0, y - 4.0, &label, colour, true);
        }
        match (n, hovered) {
            (0, _) => {
                let key = "horizon.emote_wheel.empty";
                let tw = canvas.key_width(key);
                canvas.text_key(cx - tw / 2.0, cy - 4.0, key, u32::MAX, true);
            }
            (_, Some(i)) => {
                let tw = canvas.text_width(&names[i]);
                canvas.text(cx - tw / 2.0, cy - 4.0, &names[i], u32::MAX, true);
            }
            _ => {
                let key = "horizon.emote_wheel.title";
                let tw = canvas.key_width(key);
                canvas.text_key(cx - tw / 2.0, cy - 4.0, key, u32::MAX, true);
            }
        }
        let help = "horizon.emote_wheel.help";
        let hw = canvas.key_width(help);
        canvas.text_key(cx - hw / 2.0, cy + OUTER + 10.0, help, 0xFFA0_A0A8, true);
        canvas.foreground();
    }
}

/// What the wheel asks the engine for, on `Game`.
impl Host for Game<'_> {
    fn close(&mut self) {
        self.close_overlay();
    }

    fn choose(&mut self, id: &str) {
        self.close_overlay();
        self.play_emote(id);
    }

    fn entries(&mut self) -> Vec<Entry> {
        let ids: Vec<String> = self
            .owned_emotes()
            .iter()
            .take(SLOTS)
            .map(|e| e.id.clone())
            .collect();
        ids.into_iter()
            .map(|id| Entry {
                label: self.emote_name(&id),
                id,
            })
            .collect()
    }

    fn refresh(&mut self) {
        self.refresh_owned_emotes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_go_clockwise_from_the_top_with_a_dead_middle() {
        // Eight slices: up, up-right, right... each centred on its direction.
        assert_eq!(slice_at(0.0, -60.0, 8), Some(0));
        assert_eq!(slice_at(42.0, -42.0, 8), Some(1));
        assert_eq!(slice_at(60.0, 0.0, 8), Some(2));
        assert_eq!(slice_at(0.0, 60.0, 8), Some(4));
        assert_eq!(slice_at(-60.0, 0.0, 8), Some(6));
        // Just left of up is still the top slice; a bit more is the last.
        assert_eq!(slice_at(-10.0, -60.0, 8), Some(0));
        assert_eq!(slice_at(-35.0, -60.0, 8), Some(7));
        // The middle and far away: nothing. No emotes: nothing.
        assert_eq!(slice_at(5.0, 5.0, 8), None);
        assert_eq!(slice_at(0.0, -400.0, 8), None);
        assert_eq!(slice_at(0.0, -60.0, 0), None);
        // Two: top and bottom halves.
        assert_eq!(slice_at(50.0, -10.0, 2), Some(0));
        assert_eq!(slice_at(50.0, 10.0, 2), Some(1));
    }
}
