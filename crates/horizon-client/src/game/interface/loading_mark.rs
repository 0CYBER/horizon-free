// game-module-cfg: feature = "horizon-extras"
//! Horizon's mark on the branded loading overlay, where vanilla draws Mojang's logo.

use horizon_client::level_loading::{LogoFill, logo_layout};
use mod_api::LoadingOverlayStyle;

/// Horizon's tile color (`docs/media/brand/icon.svg`), as ARGB.
const TILE: u32 = 0xFF16_181F;
/// The mark (`docs/media/brand/mark-dark.svg`) as ARGB: the stems above the line.
const STEM: u32 = 0xFFEC_EDF3;
/// The stems' reflection below the line, at 36 % strength.
const REFLECTION: u32 = 0x5CEC_EDF3;
/// The horizon line in Horizon's violet.
const LINE: u32 = 0xFF9A_86FF;

/// Put Horizon's tile color behind the overlay (black stays when the Monochrome Logo option
/// is on), and return the mark for a GUI `w` x `h`: on the brand's 16 grid, scaled from the
/// logo's height, two stems four units tall above a one-unit line that runs edge to edge,
/// and their reflection below it.
pub(in crate::game) fn brand(
    style: &mut LoadingOverlayStyle,
    dark: bool,
    w: f32,
    h: f32,
) -> [LogoFill; 5] {
    if !dark {
        style.background = TILE;
    }
    let (_, _, _, logo_height) = logo_layout(w, h);
    let (cx, cy) = ((w as i32) / 2, (h as i32) / 2);
    let unit = (logo_height / 6).max(1);
    let line_top = cy - unit / 2;
    let stem = |dx: i32, top: i32, color| ([cx + dx * unit, top, 2 * unit, 4 * unit], color);
    [
        stem(-4, line_top - 4 * unit, STEM),
        stem(2, line_top - 4 * unit, STEM),
        stem(-4, line_top + unit, REFLECTION),
        stem(2, line_top + unit, REFLECTION),
        ([0, line_top, w as i32, unit], LINE),
    ]
}
