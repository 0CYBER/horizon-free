//! The client's settings, options, and UI screens above `horizon-client-render`.
#![forbid(unsafe_code)]

use horizon_client_render::{
    audio, clipboard, datapack, extras, font, gamepad, gfx, graphics, graphics_style,
    hdr_calibration, horizon_optifine, horizon_polytone, horizon_shader_api, horizon_shaders, hud,
    hud_kit, hud_overlays, keybinds, lang, lod, menu_style, mod_browser, mod_list, options_file,
    pack_browser, pack_screen, packs, pad_glyph, preedit, pvp, radial, random_source,
    resource_source, screen_draw, settings, shader_options, shader_pack_list, split_layout,
    split_map, text, ui, widgets, window,
};

#[cfg(any(test, feature = "test-support"))]
use horizon_client_render::bundled_text;

pub mod controller_ui;
pub(crate) mod extras_ui;
pub mod graphics_ui;
pub mod mods_screen;
pub mod multiline_edit;
pub mod options_ui;
pub mod pack_options_ui;
pub(crate) mod pvp_ui;
pub mod radial_editor;
pub mod radial_overlay;
pub mod settings_shell;
pub mod shader_ui;
pub mod split_profiles;
pub mod split_ui;
pub mod touch;
