//! The platform's look, given to the engine's extension point at startup (docs/layers.md): the
//! bundled faces for text drawn before any resource pack has a font (the boot screen, the
//! missing-resources window). The menus vanilla doesn't have keep the engine's own look
//! (`menu_style`'s `NEUTRAL`: vanilla's surfaces, greys and the pack's font). The window icon is
//! branding, so the official executable gives it ([`crate::set_icon_png`]).
use horizon_client::menu_style::{self, Fonts};
use horizon_theme as theme;

/// Give the engine the bundled faces; call it once, before the first window opens. No menu
/// style is given, so the menus draw in `NEUTRAL`.
pub(crate) fn give_menus() {
    menu_style::install_bundled_fonts(Fonts {
        regular: theme::fonts::GEIST_REGULAR,
        medium: theme::fonts::GEIST_MEDIUM,
        semibold: theme::fonts::GEIST_SEMIBOLD,
        mono: theme::fonts::GEIST_MONO,
    });
}
