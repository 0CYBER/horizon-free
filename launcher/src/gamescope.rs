//! The launcher's scale under gamescope (Steam's Game Mode, or a gamescope nested in a desktop).
//!
//! gamescope's Xwayland reports its one monitor as 100 × 160 mm whatever the screen, and sets no
//! `Xft.dpi`, so GPUI took the scale from that size: 3.0 on a 1920 × 1080 Xwayland, which laid the
//! launcher out for 640 × 360 and filled the screen with it. A gamescope screen is a fixed one the
//! player can't resize, so the launcher picks the scale itself, from the screen's width.

/// The width, in logical pixels, the launcher is laid out for under gamescope: about the Steam
/// Deck's panel, so Game Mode looks as the launcher does on its desktop.
#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
const WIDTH: f32 = 1280.0;

/// Under gamescope, tells GPUI the scale to use (`GPUI_X11_SCALE_FACTOR`), unless the player set
/// one. Call before GPUI starts; GUI startup only, so CLI invocations skip the X11 probe.
pub fn set_scale() {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        if std::env::var_os("GPUI_X11_SCALE_FACTOR").is_some() {
            return;
        }
        if let Some(width) = gamescope_width() {
            std::env::set_var("GPUI_X11_SCALE_FACTOR", scale_for(width).to_string());
        }
    }
}

/// The width in pixels of gamescope's monitor, when `DISPLAY` is a gamescope Xwayland: RandR
/// names its monitor `gamescope`. None for any other X server, or none at all.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn gamescope_width() -> Option<u16> {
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
    let monitor = monitors.monitors.first()?;
    let name = connection.get_atom_name(monitor.name).ok()?.reply().ok()?;
    (name.name == b"gamescope").then_some(monitor.width)
}

/// The scale that lays a screen `width` pixels wide out about [`WIDTH`] wide, in quarter steps
/// and never below 1.
#[cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]
fn scale_for(width: u16) -> f32 {
    ((f32::from(width) / WIDTH * 4.0).round() / 4.0).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::scale_for;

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
}
