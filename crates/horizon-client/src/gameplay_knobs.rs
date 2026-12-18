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

/// The player's state a climbing rule reads (Better Climbing: descent by pitch, a sneak-only clamp,
/// collisions climb only while pushing forward).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClimbContext {
    /// `Entity.xRot`: positive looks down.
    pub pitch: f32,
    /// The vertical speed before the climbing rule.
    pub velocity_y: f64,
    pub on_ground: bool,
    pub shift_key_down: bool,
    /// `LocalPlayer.zza`: the forward input after `modifyInput` (positive pushes forward).
    pub forward_impulse: f32,
    /// `xxa`: the sideways input.
    pub strafe_impulse: f32,
    /// The client's own prediction of its player (false on a server).
    pub client_side: bool,
}

/// [`climb_motion`] with the player's state: replace this one for a rule that reads it. By default
/// it answers `climb_motion(vanilla)`, so a mod replacing that one keeps working.
#[horizon_mod_api_macros::replaceable]
pub fn climb_motion_in(vanilla: ClimbMotion, context: &ClimbContext) -> ClimbMotion {
    let _ = context;
    climb_motion(vanilla)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_context_knob_answers_the_plain_one_by_default() {
        let context = ClimbContext {
            pitch: 60.0,
            forward_impulse: 1.0,
            client_side: true,
            ..ClimbContext::default()
        };
        assert_eq!(
            climb_motion_in(ClimbMotion::VANILLA, &context),
            climb_motion(ClimbMotion::VANILLA)
        );
    }
}
