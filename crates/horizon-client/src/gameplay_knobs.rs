//! Small replaceable decisions that native mods rewrite with mixins (a module of its own with public-only
//! imports, so the launcher can copy it into a patched build). Vanilla values: nothing changes without a mod.
use crate::items::Items;
use crate::mobs::Mob;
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

/// A villager's food value of `item` (`Villager.FOOD_POINTS`): the `villager_food` component's, 0 for a non-food. Smarter Farmers
/// widens it to every non-meat food.
#[horizon_mod_api_macros::replaceable]
pub fn villager_food_points(items: &Items, item: &str, vanilla: i32) -> i32 {
    let _ = (items, item);
    vanilla
}

/// Whether villager `m` picks up and walks to the dropped `item` (`Villager.wantsToPickUp`); `vanilla` is the engine's answer
/// (food, the profession's requested items, `#minecraft:villager_picks_up`).
#[horizon_mod_api_macros::replaceable]
pub fn villager_wants_item(m: &Mob, items: &Items, item: &str, vanilla: bool) -> bool {
    let _ = (m, items, item);
    vanilla
}

/// Whether the sweet berry bush pricks mob `m` (`SweetBerryBushBlock.entityInside`); vanilla: always (the bush still slows it).
#[horizon_mod_api_macros::replaceable]
pub fn berry_bush_pricks(m: &Mob) -> bool {
    let _ = m;
    true
}
