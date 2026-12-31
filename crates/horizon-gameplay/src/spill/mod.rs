//! Block-entity removal side effects (`BlockEntity.preRemoveSideEffects`) and
//! broken-block resource drops (`Block.dropResources`).
pub mod level;
pub mod pending;

#[cfg(test)]
mod tests;

pub use level::SpillLevel;
pub use pending::{
    BlockDrops, BlockItemDrop, DropState, ItemRandom, Pending, Spawn, Spill, UsedDrops,
    is_block_item, places_shulker_box, pop_position, pop_position_from_face, prepare_item_random,
    put_saved_entity, restore_saved_entity, retell_runs, saved_entity,
};
