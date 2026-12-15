//! Small replaceable decisions that native mods rewrite with mixins (a module of its own with public-only
//! imports, so the launcher can copy it into a patched build). Vanilla values: nothing changes without a mod.
use horizon_world::food::Difficulty;
use horizon_world::living_air::ClimbMotion;

/// The difficulty `FoodData.tick` reads (Peaceful Hunger answers another one); the world's by default.
#[horizon_mod_api_macros::replaceable]
pub fn food_difficulty(world: Difficulty) -> Difficulty {
    world
}

/// Whether Peaceful's free regeneration runs on a world of this difficulty (`ServerPlayer.tickRegeneration`).
#[horizon_mod_api_macros::replaceable]
pub fn peaceful_regeneration_applies(world: Difficulty) -> bool {
    world == Difficulty::Peaceful
}

/// How many bees a hive holds (`BeehiveBlockEntity.MAX_OCCUPANTS`): vanilla's 3. Saved hives with more bees keep them.
#[horizon_mod_api_macros::replaceable]
pub fn hive_occupant_limit(vanilla: usize) -> usize {
    vanilla
}

/// The player's climbing numbers (`LivingEntity.handleOnClimbable`): vanilla's.
#[horizon_mod_api_macros::replaceable]
pub fn climb_motion(vanilla: ClimbMotion) -> ClimbMotion {
    vanilla
}
