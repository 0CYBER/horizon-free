use crate::containers::BlockEntity;
use horizon_core::nbt::Tag;

/// Declared slot count of a mod block's container (via a native part's
/// `block_entity_container` or a content mod's block menu declaration).
pub fn mod_container_slots(block: &str) -> Option<usize> {
    if block.starts_with("minecraft:") {
        return None;
    }
    mod_api::__private::parts_installation::block_container(block)
        .map(|c| c.slots.min(256))
        .or_else(|| {
            let menu = crate::containers::mod_block_menu(block)?;
            crate::containers::MOD_MENUS
                .iter()
                .find(|(id, _)| *id == menu)
                .map(|(_, size)| *size)
                .or_else(|| crate::containers::mod_menu_type(menu).map(|m| m.slots))
        })
        .filter(|&slots| slots > 0)
}

/// Whether `entity` at `block` is a randomizable container (`RandomizableContainer`):
/// vanilla's chest-family containers (`Chest`) and any mod block entity whose block
/// declares container slots.
pub fn randomizable_container(entity: &BlockEntity, block: &str) -> bool {
    match entity {
        BlockEntity::Chest(_) => true,
        BlockEntity::Mod(m) if !m.id().is_empty() => mod_container_slots(block).is_some(),
        _ => false,
    }
}

/// Decode an entity at a known block, refusing undeclared IDs and invalid native membership.
/// Canonical membership wins; blocks absent from the table use vanilla membership.
pub fn decode_block_entity_for_block(
    tag: &Tag,
    block: &str,
) -> Option<((i32, i32, i32), BlockEntity)> {
    let mut decoded = super::decode_block_entity(tag)?;
    let saved_id = super::text(tag.get("id"))?;
    let valid = match &decoded.1 {
        BlockEntity::Mod(m) => crate::block_entity_types::valid(block, m.id()) == Some(true),
        _ => crate::block_entity_types::valid(block, &saved_id)
            .unwrap_or_else(|| decoded.1.fits(block)),
    };
    if !valid {
        return None;
    }
    if let BlockEntity::Mod(m) = &mut decoded.1
        && mod_container_slots(block).is_some()
    {
        // Only the table moves to pending_loot. Mod containers fill around saved stacks.
        m.nbt.remove(&"LootTable".into());
        m.nbt.remove(&"LootTableSeed".into());
    }
    Some(decoded)
}
