//! A light table entry point for the pack formats' tests, without exposing the private method
//! to native mods: only this crate's tests and builds with `test-support` have it.

use super::{Renderer, Sky};

impl Renderer {
    /// The 16×16 light table a pack's light palettes make, as the renderer fills it.
    pub fn cpu_lightmap_pixels_for_test(
        palettes: Option<&dyn crate::pack_hooks::Lightmaps>,
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
    ) -> [u8; 16 * 16 * 4] {
        Self::cpu_lightmap_pixels(
            palettes,
            sky,
            darkness,
            gamma,
            night_vision,
            flicker,
            boss_darken,
        )
    }
}
