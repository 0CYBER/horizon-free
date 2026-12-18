//! Which of the blocks an entity's per-tick contact scans look for a state is,
//! one bit each, by the exact block names those scans compare: a palette's
//! entries can then say whether a section holds any of them without a name
//! compare per entry (see `BlockFacts::contact`).

/// `minecraft:air`, `minecraft:cave_air` and `minecraft:void_air`: `BlockState.isAir`.
pub const AIR: u16 = 1 << 0;
/// `minecraft:fire`: `FireBlock`, 1 damage.
pub const FIRE: u16 = 1 << 1;
/// `minecraft:soul_fire`: `SoulFireBlock`, 2 damage.
pub const SOUL_FIRE: u16 = 1 << 2;
/// `minecraft:cactus`.
pub const CACTUS: u16 = 1 << 3;
/// `minecraft:lava_cauldron`.
pub const LAVA_CAULDRON: u16 = 1 << 4;
/// `minecraft:bubble_column`.
pub const BUBBLE_COLUMN: u16 = 1 << 5;
/// `minecraft:powder_snow`.
pub const POWDER_SNOW: u16 = 1 << 6;
/// `minecraft:campfire` and `minecraft:soul_campfire`.
pub const CAMPFIRE: u16 = 1 << 7;
/// `minecraft:cobweb`.
pub const COBWEB: u16 = 1 << 8;
/// `minecraft:sweet_berry_bush`.
pub const SWEET_BERRY_BUSH: u16 = 1 << 9;
/// `minecraft:honey_block`.
pub const HONEY_BLOCK: u16 = 1 << 10;
/// `minecraft:wither_rose`.
pub const WITHER_ROSE: u16 = 1 << 11;
/// `minecraft:open_eyeblossom`.
pub const OPEN_EYEBLOSSOM: u16 = 1 << 12;
/// `minecraft:lava` (the block, not the fluid tag).
pub const LAVA: u16 = 1 << 13;
/// `minecraft:water_cauldron`: `LayeredCauldronBlock.entityInside` extinguishes.
pub const WATER_CAULDRON: u16 = 1 << 14;
/// `minecraft:powder_snow_cauldron`: `LayeredCauldronBlock.entityInside` extinguishes.
pub const POWDER_SNOW_CAULDRON: u16 = 1 << 15;

/// The bits of the block named `name`.
pub fn of(name: &str) -> u16 {
    match name {
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air" => AIR,
        "minecraft:fire" => FIRE,
        "minecraft:soul_fire" => SOUL_FIRE,
        "minecraft:cactus" => CACTUS,
        "minecraft:lava_cauldron" => LAVA_CAULDRON,
        "minecraft:bubble_column" => BUBBLE_COLUMN,
        "minecraft:powder_snow" => POWDER_SNOW,
        "minecraft:campfire" | "minecraft:soul_campfire" => CAMPFIRE,
        "minecraft:cobweb" => COBWEB,
        "minecraft:sweet_berry_bush" => SWEET_BERRY_BUSH,
        "minecraft:honey_block" => HONEY_BLOCK,
        "minecraft:wither_rose" => WITHER_ROSE,
        "minecraft:open_eyeblossom" => OPEN_EYEBLOSSOM,
        "minecraft:lava" => LAVA,
        "minecraft:water_cauldron" => WATER_CAULDRON,
        "minecraft:powder_snow_cauldron" => POWDER_SNOW_CAULDRON,
        _ => 0,
    }
}

/// The bits of each state, by state id, and an id no other table built in
/// this process has: a cache of what a table answered keys on the id, which,
/// unlike the table's address, a later table never reuses.
pub struct Table {
    pub id: u64,
    pub bits: Box<[u16]>,
}

/// The [`Table`] of `states`.
pub fn table(states: &[super::StateFacts]) -> Table {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    Table {
        id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        bits: states.iter().map(|state| of(&state.name)).collect(),
    }
}
