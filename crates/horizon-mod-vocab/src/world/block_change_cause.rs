//! Who or what changed a block (`block_changed_by`).

/// What caused a block change, as CoreProtect's users name it (`#fire`, `#piston`...).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BlockChangeCause {
    /// A player's action: breaking, placing, using an item or a block, trampling. Also what a
    /// player's action sets off at once (a torch on a broken block popping off).
    Player {
        /// The player's UUID.
        uuid: u128,
    },
    /// An entity's own doing: an enderman taking or leaving a block, a ravager or a wither
    /// breaking blocks, a sheep eating grass, a villager farming, a silverfish hiding, a falling
    /// block landing.
    Entity {
        /// Its type id (`minecraft:enderman`).
        kind: String,
        /// Its UUID.
        uuid: u128,
    },
    /// An explosion.
    Explosion {
        /// The type id of the entity that exploded (`minecraft:creeper`, `minecraft:tnt`), when
        /// one did; None for a bed or a respawn anchor going off, or a mod's blast with no entity.
        kind: Option<String>,
        /// That entity's UUID.
        uuid: Option<u128>,
    },
    /// Fire burning a block or spreading, and lava setting fire.
    Fire,
    /// A fluid flowing, or forming a block where two meet (cobblestone, obsidian, basalt).
    Fluid,
    /// A piston moving blocks.
    Piston,
    /// The world itself: leaves decaying, crops and trees growing, ice and snow melting, grass
    /// and vines spreading.
    Natural,
    /// A command: `/setblock`, `/fill`, `/clone` and any other, from a player, the console, a
    /// command block or a function.
    Command,
    /// A mod's own write (`edit_blocks`, `level_set_block`...).
    Mod {
        /// The mod's id.
        id: String,
    },
    /// None of the above could be told.
    Unknown,
}
