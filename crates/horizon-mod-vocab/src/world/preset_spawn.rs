//! Where the initial Overworld spawn search starts for a mod's own world preset.
use crate::Compound;

/// A horizontal search suggestion for one world preset, registered through
/// [`register_preset_spawn_center`](crate::Registrar::register_preset_spawn_center).
/// The server still finds the final spawn height and a free player position.
pub trait PresetSpawnCenter: Send + Sync + 'static {
    /// Return an absolute block column `[x, z]`, or `None` to keep the generator's
    /// usual origin. The server starts its normal spiral at the containing chunk.
    /// `overworld` is this world's saved `minecraft:overworld` dimension stem,
    /// including any edits to the preset. The same seed can have different stems.
    fn center(&self, seed: i64, overworld: &Compound) -> Option<[i32; 2]>;
}

/// Lookup for the server's initial spawn search.
// hidden: mods register providers, only the server looks up the saved preset.
#[doc(hidden)]
pub fn preset_spawn_center(id: &str) -> Option<std::sync::Arc<dyn PresetSpawnCenter>> {
    crate::parts::installed()?
        .preset_spawn_centers
        .iter()
        .find(|(preset, _)| preset.as_ref() == id)
        .map(|(_, provider)| provider.clone())
}
