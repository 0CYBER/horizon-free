//! The resource pack formats vanilla doesn't read (OptiFine's, Polytone's) on the engine's
//! extension points ([`horizon_client_render::pack_hooks`]). Platform code (docs/layers.md): the
//! startup installs it ([`install`]) before any pack loads, and nothing in the engine names it.

mod colors;
mod creative_tabs;
mod custom_sky;
mod item_bars;
#[cfg(test)]
mod lightmap_tests;
mod lightmaps;

use horizon_client_render::resource_source::ResourceSource;
use std::path::Path;
use std::sync::Arc;

use horizon_client_render::pack_hooks::PackFormats;

/// OptiFine's and Polytone's formats.
pub struct Formats;

impl PackFormats for Formats {
    fn colors(
        &self,
        root: &ResourceSource,
    ) -> Option<horizon_client_render::pack_palette::PackColors> {
        Some(colors::read(root))
    }

    fn emissive_suffix(&self, root: &ResourceSource) -> Option<String> {
        Some(horizon_optifine::emissive::suffix(root))
    }

    fn custom_sky(
        &self,
        root: &horizon_client_render::resource_source::ResourceSource,
    ) -> Option<Arc<dyn horizon_client_render::custom_sky::SkyLayers>> {
        let sky = custom_sky::CustomSky::load(root);
        (!sky.is_empty()).then(|| Arc::new(sky) as _)
    }

    fn lightmaps(
        &self,
        root: &ResourceSource,
    ) -> Option<Arc<dyn horizon_client_render::pack_hooks::Lightmaps>> {
        lightmaps::load(root)
    }

    fn item_bars(
        &self,
        root: &ResourceSource,
    ) -> Option<Arc<dyn horizon_client_render::pack_palette::ItemBars>> {
        item_bars::read(root)
    }

    fn mob_textures(
        &self,
        root: &ResourceSource,
    ) -> Option<horizon_client_render::pack_hooks::MobPackTextures> {
        Some(horizon_optifine::mob_textures::scan(root).into())
    }

    fn creative_tab_modifiers(
        &self,
        root: &Path,
    ) -> Vec<Box<dyn horizon_client_render::pack_hooks::TabModifier>> {
        creative_tabs::read(root)
    }
}

/// Installs these formats ([`horizon_client_render::pack_hooks::install`]); the game does at startup.
pub fn install() {
    horizon_client_render::pack_hooks::install(&Formats);
}
