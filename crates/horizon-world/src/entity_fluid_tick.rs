//! Entity water-entry effects and current forces around immersion updates.
use crate::entity_fluid::{
    CurrentTarget, EntityFluidInteraction, FluidInteractionError, FluidInteractionWorld,
};
use crate::fluid::FluidKind;
use horizon_core::position::BlockPos;
type WorldError<W> = <W as FluidInteractionWorld>::Error;
pub trait EntityFluidTickWorld:
    FluidInteractionWorld + CurrentTarget<Error = WorldError<Self>>
{
    fn is_pushed_by_fluid(&mut self) -> Result<bool, WorldError<Self>>;
    fn first_tick(&self) -> bool;
    /// `Entity.onEnterFluid` for water: `fluid_pos` is the water tracker's
    /// `getFluidPos(FluidTags.WATER)` position (null when it has none).
    fn water_splash(&mut self, fluid_pos: Option<BlockPos>) -> Result<(), WorldError<Self>>;
}
/// `Entity.updateFluidInteraction`: the immersion update with currents
/// ignored while not pushed, then water-entry splashes (skipped on the first
/// tick), then every fluid's current push while pushed.
pub fn update<W: EntityFluidTickWorld>(
    interaction: &mut EntityFluidInteraction,
    world: &mut W,
    budget: usize,
) -> Result<bool, FluidInteractionError<WorldError<W>>> {
    let ignore = !world
        .is_pushed_by_fluid()
        .map_err(FluidInteractionError::World)?;
    let changed = interaction.update(world, ignore, budget)?;
    if !world.first_tick() {
        for tracker in interaction.trackers() {
            if !tracker.was_in_fluid
                && tracker.height > 0.0
                && matches!(tracker.fluid, FluidKind::Water | FluidKind::FlowingWater)
            {
                let fluid_pos = interaction.fluid_pos();
                world
                    .water_splash(fluid_pos)
                    .map_err(FluidInteractionError::World)?;
            }
        }
    }
    if world
        .is_pushed_by_fluid()
        .map_err(FluidInteractionError::World)?
    {
        interaction
            .apply_currents_to(world)
            .map_err(FluidInteractionError::World)?;
    }
    Ok(changed)
}
