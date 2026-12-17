//! Combined scan of the random, blinking and emissive entity textures in the active packs.

use crate::{blink::Blinks, emissive::Emissive, random_textures::RandomTextures};
use horizon_assets::resource_source::ResourceSource;

/// A pack's random variants and blink frames with their associated emissive overlays.
pub struct ScannedMobTextures {
    pub random: RandomTextures,
    pub blinks: Blinks,
    pub emissive: Emissive,
}

pub fn scan(root: &ResourceSource) -> ScannedMobTextures {
    let random = RandomTextures::scan(root);
    let blinks = Blinks::scan(root, &random);
    let mut emissive = Emissive::scan(root, &random);
    emissive.pair_beside(root, blinks.files());
    ScannedMobTextures {
        random,
        blinks,
        emissive,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_assets::resource_source::Resource;
    use std::collections::BTreeMap;

    #[test]
    fn scan_pairs_emissive_overlays_with_random_variant_blink_frames() {
        let base = ResourceSource::indexed(BTreeMap::from([(
            "assets/minecraft/textures/entity/zombie/zombie.png".to_owned(),
            Resource::bytes(Vec::new()),
        )]));
        let random_dir = "assets/minecraft/optifine/random/entity/zombie";
        let overlay = [
            ("zombie.properties", "textures.1=2\n"),
            ("zombie2.png", ""),
            ("zombie2_blink.png", ""),
            ("zombie2_blink_e.png", ""),
        ]
        .into_iter()
        .map(|(file, text)| {
            (
                format!("{random_dir}/{file}"),
                Resource::bytes(text.as_bytes().to_vec()),
            )
        })
        .collect();
        let tables = scan(&ResourceSource::layered(overlay, base));
        let variant = tables
            .random
            .get("entity/zombie/zombie")
            .unwrap()
            .texture(2)
            .unwrap();
        assert_eq!(variant, "minecraft:optifine/random/entity/zombie/zombie2");
        let blink = &tables.blinks.get(variant).unwrap().shut;
        let frame = "minecraft:optifine/random/entity/zombie/zombie2_blink";
        assert_eq!(blink, frame);
        let glow = "minecraft:optifine/random/entity/zombie/zombie2_blink_e";
        assert_eq!(tables.emissive.overlay(frame), Some(glow));
        let overlay_path = format!("{random_dir}/zombie2_blink_e.png");
        assert!(
            tables
                .emissive
                .files()
                .any(|entry| entry == (overlay_path.as_str(), glow))
        );
    }
}
