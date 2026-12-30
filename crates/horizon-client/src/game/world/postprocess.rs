//! LevelChunk.postProcessGeneration: positions that worldgen marked for
//! postprocessing (aquifer fluids next to open air, features' shape-dependent
//! blocks) are updated once the chunk is live, which starts cave waterfalls
//! and lava falls, raises bubble columns over magma and soul sand and fixes
//! block shapes against their neighbours.
use super::Game;
use horizon_client::world::BlockEntityExtras;
use horizon_client::{Result, blocks::Fluid};
use horizon_core::{nbt::Tag, position::BlockPos};
use horizon_world::level::UpgradeData;
use std::sync::Arc;

/// Block.UPDATE_INVISIBLE | UPDATE_KNOWN_SHAPE | UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS.
const POSTPROCESS_FLAGS: i32 = 276;

impl Game<'_> {
    pub(super) fn postprocess_chunks(&mut self) -> Result<()> {
        // The lit chunks with marks left whose 3×3 columns are resident, kept
        // between ticks instead of scanned (#11755); `ready` comes back sorted.
        let mut ready = self.postprocess_ready.ready(&self.world.chunks);
        if ready.is_empty() {
            return Ok(());
        }
        ready.sort_unstable();
        // The ticks the marks schedule go to the chunks' containers, which a
        // chunk that arrived since the last tick doesn't have yet
        // (`LevelChunk.registerTickContainerInLevel` comes before
        // `postProcessGeneration`).
        self.sync_tick_chunks();
        for key in ready {
            let Some((marks, upgrade)) = self.world.chunks.mutate_chunk(key, |chunk| {
                let chunk = Arc::make_mut(chunk);
                // Taken from what the chunk saves in the same step, so no
                // save holds the upgraded blocks with the data still to apply.
                let pending = chunk
                    .saved
                    .as_ref()
                    .is_some_and(|saved| saved.root.contains_key(&"UpgradeData".into()));
                let upgrade = pending
                    .then(|| {
                        Arc::make_mut(chunk.saved.as_mut()?)
                            .root
                            .remove(&"UpgradeData".into())
                    })
                    .flatten();
                (std::mem::take(&mut chunk.postprocess), upgrade)
            }) else {
                continue;
            };
            self.with_level(|b, level, ticks| {
                for [x, y, z] in marks {
                    let pos = BlockPos::new(x, y, z);
                    let state = level.world.block(x, y, z);
                    let facts = level.facts.get(state);
                    let (fluid, liquid_block) = (
                        facts.fluid != Fluid::None,
                        matches!(&*facts.name, "minecraft:water" | "minecraft:lava"),
                    );
                    if fluid {
                        b.scheduled_fluid_tick(level, ticks, pos);
                    }
                    if liquid_block {
                        // LiquidBlock.tick: bubble columns over soul sand and magma.
                        b.scheduled_block_tick(level, ticks, pos);
                    } else {
                        let updated = b.update_from_neighbour_shapes(level, ticks, pos, state);
                        if updated != state {
                            b.set_block(level, ticks, pos, updated, POSTPROCESS_FLAGS);
                        }
                    }
                }
            });
            if let Some(tag) = upgrade {
                self.upgrade_chunk(key, &UpgradeData::from_nbt(&tag));
            }
        }
        self.process_level_events()
    }

    /// `UpgradeData.upgrade`, after the marks as in
    /// `LevelChunk.postProcessGeneration`.
    fn upgrade_chunk(&mut self, key: (i32, i32), data: &UpgradeData) {
        // Vanilla may leave a chunk nothing changed unsaved and run this again;
        // saving it drops the data for good.
        self.world.mark_dirty(key);
        let swaps = self.with_level(|b, level, ticks| b.upgrade_chunk(level, ticks, key, data));
        for (one, two) in swaps {
            self.swap_chest_contents((one.x, one.y, one.z), (two.x, two.y, two.z));
        }
    }

    /// `ChestBlockEntity.swapContents`, with the saved form of the items, which
    /// holds what Horizon's model of a stack does not.
    fn swap_chest_contents(&mut self, one: (i32, i32, i32), two: (i32, i32, i32)) {
        use horizon_client::containers::BlockEntity;
        let items = |game: &Self, at| match game.world.block_entities.get(&at) {
            Some(BlockEntity::Chest(items)) => Some(items.clone()),
            _ => None,
        };
        let (Some(first), Some(second)) = (items(self, one), items(self, two)) else {
            return;
        };
        for (at, new) in [(one, second), (two, first)] {
            if let Some(BlockEntity::Chest(items)) = self.world.block_entities.get_mut(&at) {
                *items = new;
            }
            self.world.mark_dirty((at.0 >> 4, at.2 >> 4));
        }
        let mut first = self.world.block_entity_extras(one);
        let mut second = self.world.block_entity_extras(two);
        let saved = |extras: &mut BlockEntityExtras| match &mut extras.source {
            Some(Tag::Compound(map)) => map.remove(&"Items".into()),
            _ => None,
        };
        let (from_first, from_second) = (saved(&mut first), saved(&mut second));
        for (extras, items) in [(&mut first, from_second), (&mut second, from_first)] {
            if let (Some(Tag::Compound(map)), Some(items)) = (&mut extras.source, items) {
                map.insert("Items".into(), items);
            }
        }
        self.world.set_block_entity_extras(one, first);
        self.world.set_block_entity_extras(two, second);
    }
}

#[cfg(test)]
mod tests {
    use crate::game::regions::tests::with_worker_region;
    use horizon_client::{chunk::ChunkExtras, containers::BlockEntity, items::ItemStack};
    use horizon_core::nbt::parse_snbt;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn upgrade_data_runs_once_and_swaps_a_north_chests_contents() {
        with_worker_region(crate::game::Dim::Overworld, |game, _| {
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            let (west, east) = ((3, 64, 2), (4, 64, 2));
            for (at, item) in [(west, "minecraft:dirt"), (east, "minecraft:stone")] {
                game.world.set(at.0, at.1, at.2, chest).unwrap();
                let mut items = vec![None; 27];
                items[0] = Some(ItemStack::new(item, 1));
                game.world
                    .block_entities
                    .replace(at, BlockEntity::Chest(items));
            }
            let section = (64 - game.world.chunks.get(&(0, 0)).unwrap().min_y()) / 16;
            let tag = parse_snbt(&format!("{{Indices:{{\"{section}\":[I;{}]}}}}", 2 << 4 | 3))
                .unwrap()
                .0;
            game.world.chunks.mutate_chunk((0, 0), |chunk| {
                let mut extras = ChunkExtras::default();
                extras.root.insert("UpgradeData".into(), tag);
                Arc::make_mut(chunk).saved = Some(Arc::new(extras));
            });
            game.world.modified.remove(&(0, 0));

            game.postprocess_chunks().unwrap();

            let first = |at| match game.world.block_entities.get(&at) {
                Some(BlockEntity::Chest(items)) => items[0].as_ref().map(|s| s.item.to_string()),
                _ => None,
            };
            assert_eq!(first(west).as_deref(), Some("minecraft:stone"));
            assert_eq!(first(east).as_deref(), Some("minecraft:dirt"));
            let saved = game
                .world
                .chunks
                .get(&(0, 0))
                .unwrap()
                .saved
                .clone()
                .unwrap();
            assert!(
                !saved
                    .root
                    .keys()
                    .any(|key| key.to_string_lossy() == "UpgradeData")
            );
            assert!(game.world.modified.contains(&(0, 0)));
        });
    }
}
