//! The launcher's scale under gamescope (Steam's Game Mode, or a gamescope nested in a desktop).
//!
//! gamescope's Xwayland reports its one monitor as 100 × 160 mm whatever the screen, and sets no
//! `Xft.dpi`, so GPUI took the scale from that size: 3.0 on a 1920 × 1080 Xwayland, which laid the
//! launcher out for 640 × 360 and filled the screen with it. A gamescope screen is a fixed one the
//! player can't resize, so the launcher picks the scale itself, from the screen's width, and keeps
//! its window inside what that leaves.

use std::sync::OnceLock;

/// The width, in logical pixels, the launcher is laid out for under gamescope: about the Steam
/// Deck's panel, so Game Mode looks as the launcher does on its desktop.
#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
const WIDTH: f32 = 1280.0;

/// The window the launcher opens, and the least it can be made: 1180 × 760 within a 1280 × 800
/// Deck screen, and never smaller than the layout needs.
const WINDOW: (f32, f32) = (1180.0, 760.0);
const LEAST: (f32, f32) = (960.0, 600.0);
/// Space left around the window on a gamescope screen, so it doesn't sit against its edges.
const MARGIN: f32 = 32.0;

/// The gamescope screen as it is laid out, in logical pixels (see [`set_scale`]). Set once, by
/// `set_scale`, and only under gamescope: elsewhere the launcher's usual window applies.
static SCREEN: OnceLock<(f32, f32)> = OnceLock::new();

/// Under gamescope, tells GPUI the scale to use (`GPUI_X11_SCALE_FACTOR`), unless the player set
/// one, and remembers the screen it lays out. Call before GPUI starts; GUI startup only, so CLI
/// invocations skip the X11 probe.
pub fn set_scale() {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let Some((width, height)) = gamescope_monitor() else {
            return;
        };
        let player = std::env::var("GPUI_X11_SCALE_FACTOR").ok();
        let scale = player
            .as_deref()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| scale_for(width));
        if player.is_none() {
            std::env::set_var("GPUI_X11_SCALE_FACTOR", scale.to_string());
        }
        let _ = SCREEN.set((f32::from(width) / scale, f32::from(height) / scale));
    }
}

/// The launcher's window and its least size: the usual ones, shrunk to fit a gamescope screen
/// when it is smaller in logical pixels than they are (a 1080p screen is 720 tall at scale 1.5),
/// so nothing is cut off and no control sits past the screen's edge.
pub fn window_sizes() -> ((f32, f32), (f32, f32)) {
    SCREEN.get().copied().map_or((WINDOW, LEAST), fitting)
}

/// [`window_sizes`]' sizes on a screen `screen` logical pixels across: the window, kept
/// [`MARGIN`] inside it, and the least size under that (GPUI doesn't clamp a window to its
/// screen, so a window larger than the screen would hang off it).
fn fitting(screen: (f32, f32)) -> ((f32, f32), (f32, f32)) {
    let room = ((screen.0 - MARGIN).max(1.0), (screen.1 - MARGIN).max(1.0));
    let window = (WINDOW.0.min(room.0), WINDOW.1.min(room.1));
    let least = (LEAST.0.min(window.0), LEAST.1.min(window.1));
    (window, least)
}

/// The size in pixels of gamescope's monitor, when `DISPLAY` is a gamescope Xwayland: RandR
/// names its monitor `gamescope`. None for any other X server, or none at all.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn gamescope_monitor() -> Option<(u16, u16)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    std::env::var_os("DISPLAY")?;
    let (connection, screen) = x11rb::connect(None).ok()?;
    let root = connection.setup().roots.get(screen)?.root;
    let monitors = connection
        .randr_get_monitors(root, true)
        .ok()?
        .reply()
        .ok()?;
    let named = monitors.monitors.iter().filter_map(|monitor| {
        let name = connection.get_atom_name(monitor.name).ok()?.reply().ok()?;
        Some((name.name, monitor.width, monitor.height))
    });
    monitor_of(named)
}

/// The gamescope monitor among `monitors`, each (name, width, height): its size. Not merely the
/// first one, which a docked screen can be.
#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
fn monitor_of<I, N>(mut monitors: I) -> Option<(u16, u16)>
where
    I: Iterator<Item = (N, u16, u16)>,
    N: AsRef<[u8]>,
{
    monitors
        .find(|(name, ..)| name.as_ref() == &b"gamescope"[..])
        .map(|(_, width, height)| (width, height))
}

/// The scale that lays a screen `width` pixels wide out about [`WIDTH`] wide, in quarter steps
/// and never below 1.
#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
fn scale_for(width: u16) -> f32 {
    ((f32::from(width) / WIDTH * 4.0).round() / 4.0).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::{fitting, monitor_of, scale_for};

    #[test]
    fn a_gamescope_screen_is_laid_out_about_the_decks_width() {
        // The Deck's own panel, Game Mode's 1080p Xwayland, a 1440p and a 4K screen when docked.
        assert_eq!(scale_for(1280), 1.0);
        assert_eq!(scale_for(1920), 1.5);
        assert_eq!(scale_for(2560), 2.0);
        assert_eq!(scale_for(3840), 3.0);
        // Narrower than the Deck: never shrunk below 1.
        assert_eq!(scale_for(800), 1.0);
    }

    #[test]
    fn the_window_keeps_its_size_on_the_deck_and_fits_a_shorter_screen() {
        // The Deck's panel at scale 1: the window the launcher always opened.
        assert_eq!(fitting((1280.0, 800.0)), ((1180.0, 760.0), (960.0, 600.0)));
        // 1080p at scale 1.5 is 720 logical pixels tall, less than the window: it gives way,
        // and the least size stays what the layout needs.
        assert_eq!(fitting((1280.0, 720.0)), ((1180.0, 688.0), (960.0, 600.0)));
        // Smaller than even the least: both come down to the room left.
        assert_eq!(fitting((900.0, 500.0)), ((868.0, 468.0), (868.0, 468.0)));
    }

    #[test]
    fn the_gamescope_monitor_is_found_beside_a_docked_one() {
        let monitors = [
            (&b"HDMI-1"[..], 3840, 2160),
            (&b"gamescope"[..], 1920, 1080),
        ];
        assert_eq!(monitor_of(monitors.iter().copied()), Some((1920, 1080)));
        assert_eq!(monitor_of(monitors[..1].iter().copied()), None);
    }
}
