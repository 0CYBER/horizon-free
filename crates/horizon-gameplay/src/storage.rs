//! Sound selection and position for opening, closing and refusing storage.
use horizon_client::containers::is_shulker_block;

/// Locked chests and both opener edges use the same midpoint for paired blocks.
pub fn chest_center(first: (i32, i32, i32), other: Option<(i32, i32, i32)>) -> [f64; 3] {
    match other {
        Some(second) => [
            f64::from(first.0 + second.0) / 2.0 + 0.5,
            f64::from(first.1) + 0.5,
            f64::from(first.2 + second.2) / 2.0 + 0.5,
        ],
        None => [
            f64::from(first.0) + 0.5,
            f64::from(first.1) + 0.5,
            f64::from(first.2) + 0.5,
        ],
    }
}

/// The sound when the first viewer opens or the last viewer closes a menu.
pub fn edge_sound(name: &str, open: bool) -> Option<&'static str> {
    let sound = if is_shulker_block(name) {
        if open {
            "minecraft:block.shulker_box.open"
        } else {
            "minecraft:block.shulker_box.close"
        }
    } else if name == "minecraft:ender_chest" {
        if open {
            "minecraft:block.ender_chest.open"
        } else {
            "minecraft:block.ender_chest.close"
        }
    } else if name.contains("chest") {
        horizon_client::mobs::transport_items::chest_hinge_sound(name, open)
    } else if name == "minecraft:barrel" {
        if open {
            "minecraft:block.barrel.open"
        } else {
            "minecraft:block.barrel.close"
        }
    } else {
        return None;
    };
    Some(sound)
}
