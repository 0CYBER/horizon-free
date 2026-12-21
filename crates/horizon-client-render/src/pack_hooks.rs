//! The engine's extension points for resource pack formats vanilla doesn't read (OptiFine's,
//! Polytone's: platform code, docs/layers.md). The engine asks [`formats`] once per pack load and
//! gets engine types back (tables, or an object it calls at most once a frame), never a format's
//! own types. The platform installs its formats at startup ([`install`]); with none installed,
//! packs load as vanilla reads them.

use crate::resource_source::ResourceSource;
use horizon_optifine::{
    blink::Blinks, emissive::Emissive, mob_textures::ScannedMobTextures,
    random_textures::RandomTextures,
};
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Light contributions for sky levels 0..15 and block levels 0..15, in RGB byte units.
/// `None` keeps vanilla lighting for this dimension and effect.
pub trait Lightmaps: Send + Sync {
    fn columns(
        &self,
        sky: &crate::environment::Sky,
        flicker: f32,
        night_vision: bool,
    ) -> Option<[[f32; 3]; 32]>;
}

/// Tables loaded once per pack and read by the mob renderer during drawing.
pub struct MobPackTextures {
    pub random: RandomTextures,
    pub blinks: Blinks,
    pub emissive: Arc<Emissive>,
}

impl From<ScannedMobTextures> for MobPackTextures {
    fn from(scanned: ScannedMobTextures) -> Self {
        Self {
            random: scanned.random,
            blinks: scanned.blinks,
            emissive: Arc::new(scanned.emissive),
        }
    }
}

/// What the pack formats beyond vanilla's add to a pack. Each method reads one overlay of a pack
/// (its folder at `root`); the default is "nothing in this format".
pub trait PackFormats: Send + Sync {
    /// The colours the overlay replaces where vanilla hardcodes them.
    fn colors(&self, _root: &ResourceSource) -> Option<crate::pack_palette::PackColors> {
        None
    }

    /// The name ending of the overlay's emissive textures (`stone_e.png` beside `stone.png`),
    /// if its format has them.
    fn emissive_suffix(&self, _root: &ResourceSource) -> Option<String> {
        None
    }

    /// The sky layers the overlay draws over the vanilla sky, if it has any.
    fn custom_sky(
        &self,
        _root: &crate::resource_source::ResourceSource,
    ) -> Option<Arc<dyn crate::custom_sky::SkyLayers>> {
        None
    }

    /// The light palettes the overlay supplies, if any.
    fn lightmaps(&self, _root: &ResourceSource) -> Option<Arc<dyn Lightmaps>> {
        None
    }

    /// The durability bar colours the overlay sets by item, if any.
    fn item_bars(&self, _root: &ResourceSource) -> Option<Arc<dyn crate::pack_palette::ItemBars>> {
        None
    }

    /// The packs' entity-texture tables, if this provider handles the format.
    fn mob_textures(&self, _root: &ResourceSource) -> Option<MobPackTextures> {
        None
    }

    /// The creative tab modifiers of the packs merged at `root`, in load order.
    fn creative_tab_modifiers(&self, _root: &Path) -> Vec<Box<dyn TabModifier>> {
        Vec::new()
    }
}

/// A pack's change to creative tabs: items removed and added, another icon or name.
pub trait TabModifier: Send + Sync {
    /// Whether this modifier targets the given tab id (`minecraft:building_blocks`).
    fn aims_at(&self, tab: &str) -> bool;

    /// The tab's item ids after its removals and additions. `in_tag(item, tag)`: whether an
    /// item is in an item tag.
    fn apply(&self, items: &mut Vec<String>, in_tag: &dyn Fn(&str, &str) -> bool);

    /// The tab's new icon, an item id.
    fn icon(&self) -> Option<&str>;

    /// The tab's new name, a text component.
    fn name(&self) -> Option<&serde_json::Value>;
}

/// No format beyond vanilla's.
struct Vanilla;

impl PackFormats for Vanilla {}

static FORMATS: OnceLock<&'static dyn PackFormats> = OnceLock::new();

/// Installs the pack formats, before the first pack loads. The first call wins: later ones are
/// ignored, so each test or probe that needs the formats may install them.
pub fn install(formats: &'static dyn PackFormats) {
    let _ = FORMATS.set(formats);
}

/// The installed pack formats, or vanilla's alone.
pub fn formats() -> &'static dyn PackFormats {
    FORMATS.get().copied().unwrap_or(&Vanilla)
}
