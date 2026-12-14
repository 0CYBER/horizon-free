use crate::game::Game;
use horizon_client::blocks::MAP_COLORS;
use horizon_core::position::BlockPos;
use horizon_world::registry::BlockStateId;

/// Maximum valid `MapColor` id (`MAP_COLORS` holds ids `0..=61`).
const MAX_MAP_COLOR_ID: u8 = (MAP_COLORS.len() - 1) as u8;

/// Accepts a part's `MapColor` id if it is within `0..=61`, otherwise falls back to `default`.
fn accept_map_color(answer: u8, default: u8) -> Result<u8, u8> {
    if answer <= MAX_MAP_COLOR_ID {
        Ok(answer)
    } else {
        Err(default)
    }
}

impl Game<'_> {
    /// `BlockState.getMapColor(level, pos)` for `state` at `pos`: the state's own `MapColor` id
    /// unless a `BlockPart::map_color` on its block changes it. Answers above 61 are refused once
    /// per block and fall back to the state's own colour.
    pub(super) fn map_color_at(&mut self, state: BlockStateId, pos: BlockPos) -> u8 {
        let default = self.res.facts().get(state).map_color;
        if !crate::game::api_values::block_state::block_listens(mod_api::HookId::MapColor, state) {
            return default;
        }
        let mut color = default;
        self.native_map_color(self.dim.level(), pos, state, &mut color);
        match accept_map_color(color, default) {
            Ok(valid) => valid,
            Err(fallback) => {
                let name = self.res.facts().get(state).name.clone();
                if self.maps.bad_color_warned.insert(name.clone()) {
                    log::warn!(
                        "Horizon: BlockPart::map_color for {name} returned out-of-range id {color} (max {MAX_MAP_COLOR_ID}); keeping default {fallback}"
                    );
                }
                fallback
            }
        }
    }

    /// `Block.defaultBlockState().getMapColor(level, pos)` for `block`, falling back to `fallback`
    /// if the block is absent from the registry.
    pub(super) fn default_map_color(&mut self, block: &str, pos: BlockPos, fallback: u8) -> u8 {
        let Some(state) = self.pack.assets.registry.default_state(block) else {
            return fallback;
        };
        self.map_color_at(state, pos)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_MAP_COLOR_ID, accept_map_color};
    use crate::game::Game;
    use mod_api::{BlockPart, Hooks, Host, MapColorEvent, ModEntry, Mods, Registrar};
    use std::sync::Arc;

    #[test]
    fn accept_map_color_allows_valid_ids_and_falls_back_when_out_of_range() {
        assert_eq!(accept_map_color(0, 11), Ok(0));
        assert_eq!(accept_map_color(18, 11), Ok(18));
        assert_eq!(accept_map_color(MAX_MAP_COLOR_ID, 11), Ok(MAX_MAP_COLOR_ID));
        assert_eq!(accept_map_color(MAX_MAP_COLOR_ID + 1, 11), Err(11));
        assert_eq!(accept_map_color(200, 11), Err(11));
        assert_eq!(accept_map_color(u8::MAX, 10), Err(10));
    }

    #[derive(Clone)]
    struct FixedColor(u8);
    #[mod_api::horizon_part]
    impl BlockPart for FixedColor {
        fn map_color(&self, _host: &dyn Host, event: &mut MapColorEvent) {
            event.color = self.0;
        }
    }

    #[derive(Clone)]
    struct PosColor;
    #[mod_api::horizon_part]
    impl BlockPart for PosColor {
        fn map_color(&self, _host: &dyn Host, event: &mut MapColorEvent) {
            event.color = if event.pos.x == 0 { 29 } else { 30 };
        }
    }

    struct MapColorMod;
    #[mod_api::__subscriptions]
    impl Hooks for MapColorMod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let stone = r.block_key("minecraft:stone");
            r.block_part(stone, FixedColor(18));
            let cobble = r.block_key("minecraft:cobblestone");
            r.block_part(cobble, FixedColor(200));
            let glass = r.block_key("minecraft:oak_planks");
            r.block_part(glass, FixedColor(0));
            let brick = r.block_key("minecraft:bricks");
            r.block_part(brick, PosColor);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_part_decides_the_map_colour_of_its_block() {
        let mods: Mods = vec![ModEntry::new("map_color_test", Box::new(MapColorMod))].into();
        mod_platform::testing::with_mods(mods.clone(), || {
            crate::game::api_values::install_parts(&mods).unwrap();
            crate::game::native_entity_refs::tests::with_game(|game: &mut Game<'_>| {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                let registry = game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let dirt = registry.default_state("minecraft:dirt").unwrap();
                let cobble = registry.default_state("minecraft:cobblestone").unwrap();
                let planks = registry.default_state("minecraft:oak_planks").unwrap();
                let bricks = registry.default_state("minecraft:bricks").unwrap();

                // Column (2, z=2): stone -> part overrides to 18.
                game.world.set(2, 64, 2, stone).unwrap();
                // Column (3, z=2): dirt (no part) -> keeps default 10.
                game.world.set(3, 64, 2, dirt).unwrap();
                // Column (4, z=2): cobblestone -> part answers 200 (out of range), keeps 11.
                game.world.set(4, 64, 2, cobble).unwrap();
                // Column (5, z=2): oak_planks (part answers 0 / NONE) over stone (part answers 18).
                game.world.set(5, 64, 2, stone).unwrap();
                game.world.set(5, 65, 2, planks).unwrap();
                // Columns (0, z=2) and (1, z=2): bricks -> position-dependent 29 vs 30.
                game.world.set(0, 64, 2, bricks).unwrap();
                game.world.set(1, 64, 2, bricks).unwrap();

                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        horizon_core::geometry::Vec3::new(4.5, 70.0, 4.5),
                    )
                    .unwrap(),
                );
                let map_id = 0;
                game.maps.data.insert(
                    map_id,
                    super::super::MapData::fresh(0.0, 0.0, 0, "minecraft:overworld"),
                );
                // Update all 16 column stripes so every x in 0..=5 is painted.
                for _ in 0..16 {
                    game.update_map(map_id);
                }
                let map = game.maps.data.get(&map_id).unwrap();
                let color_at = |x: i32, z: i32| {
                    let img_x = (x + 64) as usize;
                    let img_y = (z + 64) as usize;
                    map.colors[img_y * 128 + img_x] >> 2
                };
                assert_eq!(color_at(2, 2), 18, "stone overridden by part");
                assert_eq!(color_at(3, 2), 10, "dirt without part keeps default");
                assert_eq!(color_at(4, 2), 11, "out-of-range 200 falls back to 11");
                assert_eq!(color_at(5, 2), 18, "part returning 0 (NONE) scans below");
                assert_eq!(color_at(0, 2), 29, "bricks at x=0");
                assert_eq!(color_at(1, 2), 30, "bricks at x=1");
            });
        });
    }
}
