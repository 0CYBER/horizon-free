//! Base Entity fall-distance accumulation and landing callback ordering.
use horizon_core::{geometry::Vec3, position::BlockPos};

pub trait FallDamageWorld {
    type Error;
    type State: Copy;
    /// `EntityFluidInteraction.getFallDistanceMultiplier`: the smallest
    /// multiplier of the fluids in the interaction box (water 0, lava 0.5).
    fn fall_distance_multiplier(&mut self) -> Result<f32, Self::Error>;
    fn fall_distance(&self) -> f64;
    fn set_fall_distance(&mut self, distance: f64);
    fn fall_on(
        &mut self,
        state: Self::State,
        position: BlockPos,
        distance: f64,
    ) -> Result<(), Self::Error>;
    fn position(&self) -> Vec3;
    fn supporting_block(&self) -> Option<BlockPos>;
    fn block_state(&mut self, position: BlockPos) -> Result<Self::State, Self::Error>;
    fn hit_ground(&mut self, position: Vec3, state: Self::State) -> Result<(), Self::Error>;
    fn reset_fall_distance(&mut self) -> Result<(), Self::Error>;
}
/// `Entity.updateFallDistanceAndCheckFallDamage`: a downward step adds to the
/// fall in double (no float narrowing since 26.4), the whole fall is then
/// scaled by the fluids multiplier, and the landing check runs. Errors
/// preserve prior field changes and callbacks.
pub fn update_fall_distance_and_check_fall_damage<W: FallDamageWorld>(
    world: &mut W,
    dy: f64,
    on_ground: bool,
    state: W::State,
    position: BlockPos,
) -> Result<(), W::Error> {
    accumulate_fall_distance(world, dy)?;
    check_fall_damage(world, on_ground, state, position)
}
/// `Entity.updateFallDistanceAndCheckFallDamage`'s accumulation and scaling,
/// before the (possibly overridden) landing check.
pub fn accumulate_fall_distance<W: FallDamageWorld>(
    world: &mut W,
    dy: f64,
) -> Result<(), W::Error> {
    if dy < 0.0 {
        world.set_fall_distance(world.fall_distance() - dy);
    }
    let multiplier = world.fall_distance_multiplier()?;
    world.set_fall_distance(world.fall_distance() * f64::from(multiplier));
    Ok(())
}
/// `Entity.checkFallDamage`: the landing callbacks and reset, with no
/// accumulation of its own since 26.4. LivingEntity's landing particles and
/// other overrides wrap this base method separately.
pub fn check_fall_damage<W: FallDamageWorld>(
    world: &mut W,
    on_ground: bool,
    state: W::State,
    position: BlockPos,
) -> Result<(), W::Error> {
    if on_ground {
        if world.fall_distance() > 0.0 {
            world.fall_on(state, position, world.fall_distance())?;
            // Landing callbacks may move the entity or replace its support.
            let position = world.position();
            let state = if let Some(support) = world.supporting_block() {
                world.block_state(support)?
            } else {
                state
            };
            world.hit_ground(position, state)?;
        }
        world.reset_fall_distance()?;
    }
    Ok(())
}
