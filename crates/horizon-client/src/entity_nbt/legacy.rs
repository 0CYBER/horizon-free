use super::*;

/// Per-entity save keys an older Minecraft wrote and the datafixer renamed or
/// dropped (`datafix::fixes_b`, `fixes_old`, `fixes_a`, `fixes_legacy`), which
/// vanilla 26.3 reads for backward compatibility where it reads them at all
/// and never writes in `addAdditionalSaveData`. The modern name beside each
/// is the only one a 26.3 save carries. Keys another kind does write stay:
/// `Size` is a slime's, `Variant` a horse's or axolotl's, `Facing` an item
/// frame's, `Type` a fox's.
pub(super) fn legacy_keys(id: &str) -> &'static [&'static str] {
    match id.strip_prefix("minecraft:").unwrap_or(id) {
        "vex" => &["BoundX", "BoundY", "BoundZ", "LifeTicks"],
        "phantom" => &["AX", "AY", "AZ", "Size"],
        "pig" | "strider" => &["Saddle", "saddle"],
        "horse" => &["Saddle", "SaddleItem", "saddle", "ArmorItem"],
        "donkey" | "mule" | "skeleton_horse" | "zombie_horse" => {
            &["Saddle", "SaddleItem", "saddle"]
        }
        "camel" | "camel_husk" => &["SaddleItem", "saddle"],
        "llama" | "trader_llama" => &["SaddleItem", "saddle", "DecorItem"],
        // Added with the `equipment` slots, so no legacy saddle key of their
        // own; a carried one is still one 26.3 never writes.
        "happy_ghast" | "nautilus" | "zombie_nautilus" => &["Saddle", "SaddleItem", "saddle"],
        "frog" => &["Variant"],
        "cat" => &["CatType"],
        "turtle" => &[
            "HasEgg",
            "HomePosX",
            "HomePosY",
            "HomePosZ",
            "TravelPosX",
            "TravelPosY",
            "TravelPosZ",
        ],
        "wolf" | "iron_golem" | "polar_bear" | "enderman" | "zombified_piglin" => {
            &["AngerTime", "AngryAt"]
        }
        "bee" => &["AngerTime", "AngryAt", "HivePos", "FlowerPos"],
        "villager" => &["Riches", "Willing"],
        "hopper_minecart" => &["TransferCooldown"],
        "wandering_trader" => &["WanderTarget"],
        "witch" | "ravager" | "pillager" | "illusioner" | "evoker" | "vindicator" => {
            &["PatrolTarget"]
        }
        "item_frame" | "glow_item_frame" | "leash_knot" => &["TileX", "TileY", "TileZ"],
        "painting" => &["TileX", "TileY", "TileZ", "Motive", "Facing"],
        "tnt" => &["TNTFuse"],
        "armor_stand" => &[
            "HandItems",
            "ArmorItems",
            "HandDropChances",
            "ArmorDropChances",
        ],
        _ => &[],
    }
}

/// Strip the loaded compound's obsolete per-entity keys ([`legacy_keys`]) and
/// the `FallDistance` every entity renamed to `fall_distance`. Encoding
/// overlays onto the loaded compound, so without this the legacy keys linger
/// in fresh saves and `/data get entity` where vanilla's fresh
/// `saveWithoutId` output carries only the current fields. Unowned keys
/// (command tags, `CustomData`, mod data) are not touched.
pub fn strip_legacy_entity_keys(tag: &mut Tag) {
    let Tag::Compound(map) = tag else { return };
    remove_map(map, "FallDistance");
    let Some(id) = text(get_map(map, "id")) else {
        return;
    };
    for key in legacy_keys(&id) {
        remove_map(map, key);
    }
    // A mod's entity keeps all of the following.
    let Some(path) = id.strip_prefix("minecraft:") else {
        return;
    };
    // Before 1.9.
    remove_map(map, "AttackTime");
    if old_equipment_is_held(map) {
        remove_map(map, "Equipment");
    }
    // The numeric dimension id every entity saved before 1.16.
    if matches!(
        get_map(map, "Dimension"),
        Some(Tag::Byte(_) | Tag::Short(_) | Tag::Int(_))
    ) {
        remove_map(map, "Dimension");
    }
    if path.ends_with("minecart") {
        // `DisplayState` took their place.
        remove_map(map, "DisplayTile");
        remove_map(map, "CustomDisplayTile");
    }
    // `BoatSplitFix` moves the wood into the id and leaves `Type` behind.
    if path.ends_with("_boat") || path.ends_with("_raft") {
        remove_map(map, "Type");
    }
    // Only beside the slot that holds the armor now: never the only copy.
    if matches!(path, "horse" | "llama" | "trader_llama") && slot_is_filled(map, "body") {
        remove_map(map, "body_armor_item");
    }
}

/// Whether `equipment` holds an item in `slot`. `ItemIdFix` makes an unknown id air, which is no
/// item. One that differs from an old field's is newer.
pub(super) fn slot_is_filled(map: &Compound, slot: &str) -> bool {
    get_map(map, "equipment")
        .and_then(|equipment| item_from_nbt(equipment.get(slot)?))
        .is_some()
}

/// Whether every item of the `Equipment` list from before 1.9 has its slot of `equipment` filled
/// (`EntityEquipmentToArmorAndHandFix`, then `EquipmentFormatFix`). Otherwise the list may be
/// the only copy of an item.
pub(super) fn old_equipment_is_held(map: &Compound) -> bool {
    let Some(Tag::List(items)) = get_map(map, "Equipment") else {
        return false;
    };
    let slots = ["mainhand", "feet", "legs", "chest", "head"];
    items.iter().enumerate().all(|(i, item)| {
        matches!(item, Tag::Compound(c) if c.is_empty())
            || slots.get(i).is_some_and(|slot| slot_is_filled(map, slot))
    })
}
