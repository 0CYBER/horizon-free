//! OptiFine lightmap pictures on the renderer's light palette hook.

use horizon_client_render::{
    environment::Sky, hud, pack_hooks::Lightmaps, resource_source::ResourceSource,
};
use horizon_optifine::lightmap::Lightmaps as Pictures;
use std::sync::Arc;

/// OptiFine's pictures as the renderer's light palettes. Both the trait and the picture type
/// are other crates', so this crate's own type carries the implementation (the orphan rule).
struct OptifineLightmaps(Pictures);

pub(super) fn load(root: &ResourceSource) -> Option<Arc<dyn Lightmaps>> {
    let pictures = Pictures::load(root, |bytes| {
        // Bound both dimensions before allocating the decoder's output buffer.
        let (width, height) = hud::png_bytes_size(bytes)?;
        if width > hud::MAX_ATLAS_SIZE || !matches!(height, 32 | 64) {
            return None;
        }
        hud::decode_bytes(bytes).ok()
    })?;
    Some(Arc::new(OptifineLightmaps(pictures)))
}

impl Lightmaps for OptifineLightmaps {
    fn columns(&self, sky: &Sky, flicker: f32, night_vision: bool) -> Option<[[f32; 3]; 32]> {
        // The 26.3 day timeline's sky light factor runs from 0.24 at night to 1 at noon.
        let daylight = (sky.sky_light_factor - 0.24) / 0.76;
        self.0.columns(
            sky.lightmap_world,
            sky.lightmap_weather,
            daylight,
            sky.lightning_flash,
            flicker,
            night_vision,
        )
    }
}
