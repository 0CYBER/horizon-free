use super::{block_entity_id, encode_items, item_to_nbt, string, uuid_tag};
use crate::{
    beehive::BeehiveExt,
    mobs::{spawner::SpawnerExt, trial_spawner::TrialSpawnerExt},
};
use horizon_core::nbt::{Compound, Tag};

pub fn encode(p: (i32, i32, i32), e: &crate::containers::BlockEntity, block: &str) -> Tag {
    use crate::containers::BlockEntity;
    if let BlockEntity::Mod(m) = e {
        let mut map = m.nbt.clone();
        map.insert("id".into(), string(m.id()));
        if m.items.iter().any(Option::is_some) {
            map.insert("Items".into(), encode_items(&m.items));
        } else if super::randomizable_container(e, block) {
            // ContainerHelper.saveAllItems writes [] even before the slots are allocated.
            // A non-inventory Items field belongs to the mod. Pending loot is overlaid later.
            map.entry("Items".into())
                .or_insert_with(|| Tag::List(Vec::new()));
        }
        if let Some(shapes) = m.shapes() {
            map.insert(
                crate::containers::SHAPES_KEY.into(),
                Tag::Compound(shapes.to_tag()),
            );
        }
        for (key, v) in [("x", p.0), ("y", p.1), ("z", p.2)] {
            map.insert(key.into(), Tag::Int(v));
        }
        return Tag::Compound(map);
    }
    let components = match e {
        BlockEntity::Banner(b) => b.components.clone(),
        BlockEntity::CopperGolemStatue(components) => components.clone(),
        _ => Compound::new(),
    };
    // Inserted straight into the compound in the order the entries vec used
    // to collect, so a repeated key still resolves to the later value.
    let mut map = Compound::new();
    map.insert("id".into(), string(block_entity_id(e, block)));
    map.insert("x".into(), Tag::Int(p.0));
    map.insert("y".into(), Tag::Int(p.1));
    map.insert("z".into(), Tag::Int(p.2));
    map.insert("keepPacked".into(), Tag::Byte(0));
    map.insert("components".into(), Tag::Compound(components));
    match e {
        // EnderChestBlockEntity saves nothing of its own: the items are the player's.
        BlockEntity::Chest(_) if block == "minecraft:ender_chest" => {}
        BlockEntity::Chest(items) => {
            let list = encode_items(items);
            // ShulkerBoxBlockEntity.saveAdditional: `saveAllItems(.., false)`
            // writes no list for an empty box; other containers always do.
            let empty = matches!(&list, Tag::List(l) if l.is_empty());
            if !(empty && crate::containers::is_shulker_box_block(block)) {
                map.insert("Items".into(), list);
            }
        }
        BlockEntity::Furnace(f) => {
            map.insert("Items".into(), encode_items(&f.items));
            map.insert("lit_time_remaining".into(), Tag::Int(f.lit_remaining));
            map.insert("lit_total_time".into(), Tag::Int(f.lit_total));
            map.insert("cooking_time_spent".into(), Tag::Int(f.cooking_timer));
            map.insert("cooking_total_time".into(), Tag::Int(f.cooking_total));
            map.insert("speed_multiplier".into(), Tag::Float(f.speed.to_bits()));
            let used: Compound = f
                .recipes_used
                .iter()
                .map(|(id, count)| (id.as_str().into(), Tag::Int(*count as i32)))
                .collect();
            map.insert("RecipesUsed".into(), Tag::Compound(used));
        }
        BlockEntity::Brewing(b) => {
            map.insert("Items".into(), encode_items(&b.items));
            map.insert("BrewTime".into(), Tag::Int(b.brew_time));
            map.insert("total_brew_time".into(), Tag::Int(b.total_brew_time));
            map.insert("Fuel".into(), Tag::Int(b.fuel));
            map.insert("total_fuel".into(), Tag::Int(b.total_fuel));
            map.insert("speed_multiplier".into(), Tag::Float(b.speed.to_bits()));
        }
        BlockEntity::Sign(sign) => {
            for (key, value) in sign.encode() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::Jukebox(j) => {
            if let Some(record) = j.record() {
                map.insert("RecordItem".into(), item_to_nbt(record));
            }
            if j.song_clock_present {
                map.insert("ticks_since_song_started".into(), Tag::Long(j.ticks));
            }
            if let Some(position) = j.playlist_slot {
                map.insert("playlist_position".into(), Tag::Int(position));
            }
        }
        BlockEntity::Beacon(b) => {
            if let Some(p) = &b.primary {
                map.insert("primary_effect".into(), string(p));
            }
            if let Some(s) = &b.secondary {
                map.insert("secondary_effect".into(), string(s));
            }
            map.insert("Levels".into(), Tag::Int(b.levels));
        }
        BlockEntity::Lectern(l) => {
            if let Some(book) = &l.book {
                map.insert("Book".into(), item_to_nbt(book));
                // `LecternBlockEntity.saveAdditional` writes the page field as
                // it stands: loading and page turns clamp it, placing a book
                // (`setBook`) leaves it at 0 even for a pageless book.
                map.insert("Page".into(), Tag::Int(l.page));
            }
        }
        BlockEntity::Sculk(s) => {
            for (key, value) in s.to_nbt() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::Shelf(shelf) => {
            map.insert("Items".into(), encode_items(&shelf.items));
            map.insert(
                "align_items_to_bottom".into(),
                Tag::Byte(i8::from(shelf.align_to_bottom)),
            );
        }
        // ChiseledBookShelfBlockEntity.saveAdditional.
        BlockEntity::ChiseledBookshelf(b) => {
            map.insert("Items".into(), encode_items(&b.items));
            map.insert("last_interacted_slot".into(), Tag::Int(b.last_slot));
        }
        // CampfireBlockEntity.saveAdditional.
        BlockEntity::Campfire(c) => {
            map.insert("Items".into(), encode_items(&c.items));
            map.insert("CookingTimes".into(), Tag::IntArray(c.progress.to_vec()));
            map.insert("CookingTotalTimes".into(), Tag::IntArray(c.total.to_vec()));
        }
        BlockEntity::Crafter(c) => {
            map.insert("Items".into(), encode_items(&c.items));
            map.insert(
                "disabled_slots".into(),
                Tag::IntArray(
                    (0..9)
                        .filter(|&i| c.disabled[i])
                        .map(|i| i as i32)
                        .collect(),
                ),
            );
            map.insert("triggered".into(), Tag::Int(c.triggered));
            map.insert(
                "crafting_ticks_remaining".into(),
                Tag::Int(c.crafting_ticks),
            );
        }
        BlockEntity::Banner(b) => {
            if !b.layers.is_empty() {
                map.insert("patterns".into(), crate::banner::layers_to_nbt(&b.layers));
            }
            if let Some(name) = &b.name {
                map.insert("CustomName".into(), name.clone());
            }
        }
        BlockEntity::CreakingHeart(h) => {
            if let Some((_, uuid)) = h.creaking {
                map.insert("creaking".into(), uuid_tag(uuid));
            }
        }
        BlockEntity::Skull(s) => {
            if let Some(profile) = &s.profile {
                map.insert("profile".into(), profile.clone());
            }
            if let Some(sound) = &s.note_block_sound {
                map.insert("note_block_sound".into(), string(sound));
            }
            if let Some(name) = &s.custom_name {
                map.insert("custom_name".into(), name.clone());
            }
        }
        // TheEndGatewayBlockEntity.saveAdditional.
        BlockEntity::EndGateway(g) => {
            map.insert("Age".into(), Tag::Long(g.age));
            if let Some(exit) = g.exit_portal {
                map.insert("exit_portal".into(), Tag::IntArray(exit.to_vec()));
            }
            if g.exact_teleport {
                map.insert("ExactTeleport".into(), Tag::Byte(1));
            }
        }
        BlockEntity::Spawner(s) => {
            for (key, value) in s.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::TrialSpawner(s) => {
            for (key, value) in s.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::Vault(v) => {
            for (key, value) in v.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::Beehive(h) => {
            for (key, value) in h.to_nbt() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::CommandBlock(c) => {
            for (key, value) in c.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::StructureBlock(b) => {
            for (key, value) in b.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::JigsawBlock(b) => {
            for (key, value) in b.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::TestBlock(b) => {
            for (key, value) in b.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::TestInstanceBlock(b) => {
            for (key, value) in b.save() {
                map.insert(key.into(), value);
            }
        }
        BlockEntity::Brushable(b) => {
            if let Some(table) = &b.loot_table {
                map.insert("LootTable".into(), table.clone());
                if let Some(seed) = &b.table_seed_tag {
                    map.insert("LootTableSeed".into(), seed.clone());
                }
            } else if let Some(item) = &b.item {
                map.insert("item".into(), item_to_nbt(item));
            }
        }
        // ConduitBlockEntity.saveAdditional: EntityReference.store.
        BlockEntity::Conduit(target) => {
            if let Some(uuid) = target {
                map.insert("Target".into(), Tag::IntArray(uuid.to_vec()));
            }
        }
        // Encoded above; an enchanting table's CustomName is the block name.
        BlockEntity::DaylightDetector
        | BlockEntity::Bell
        | BlockEntity::EndPortal
        | BlockEntity::EnchantingTable
        | BlockEntity::CopperGolemStatue(_)
        | BlockEntity::Mod(_) => {}
        // PotentSulfurBlockEntity.saveAdditional.
        BlockEntity::PotentSulfur(sulfur) => {
            map.insert("countdown".into(), Tag::Int(sulfur.waiting_countdown));
        }
    }
    Tag::Compound(map)
}
