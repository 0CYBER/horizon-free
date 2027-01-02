//! Entity fluid immersion trackers and current accumulation across update ticks.
use crate::fluid::{EntityFluidRules, FluidKind, FluidState};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FluidTagId(pub u32);
pub trait FluidMembership {
    fn fluid_in_tag(&self, fluid: FluidKind, tag: FluidTagId) -> bool;
}
/// The fluid a tracker is keyed by: 26.4 registers each fluid once, so its
/// flowing levels share the source's registry holder and tracker.
fn tracker_fluid(kind: FluidKind) -> FluidKind {
    match kind {
        FluidKind::FlowingWater => FluidKind::Water,
        FluidKind::FlowingLava => FluidKind::Lava,
        FluidKind::ModFlowing(fluid) => FluidKind::Mod(fluid),
        other => other,
    }
}
#[derive(Clone, Copy, Debug)]
pub struct FluidTracker {
    pub fluid: FluidKind,
    pub was_in_fluid: bool,
    pub pos: Option<BlockPos>,
    pub height: f64,
    pub eyes_inside: bool,
    pub touched_while_moving: bool,
    pub current: Option<CurrentAccumulator>,
}
impl FluidTracker {
    /// `Tracker.reset`: a tracker that held nothing is dropped; one that held
    /// fluid remembers so until the next update, and its current is cleared.
    fn reset(&mut self) -> bool {
        if self.height == 0.0 && !self.eyes_inside {
            return true;
        }
        self.was_in_fluid = true;
        self.pos = None;
        self.height = 0.0;
        self.eyes_inside = false;
        self.touched_while_moving = false;
        if let Some(current) = &mut self.current {
            current.reset();
        }
        false
    }
}
/// An entity's depth in a mod fluid that acts on entities.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModFluidImmersion {
    /// The fluid's source form.
    pub fluid: FluidKind,
    pub rules: EntityFluidRules,
    pub height: f64,
    /// The smallest of every such fluid the entity is in.
    pub fall_distance_modifier: f32,
}
impl ModFluidImmersion {
    /// Two fluids an entity is in: the deeper one, with the smaller fall modifier of both.
    pub fn deepest(self, other: Self) -> Self {
        let deepest = if other.height > self.height {
            other
        } else {
            self
        };
        Self {
            fall_distance_modifier: self
                .fall_distance_modifier
                .min(other.fall_distance_modifier),
            ..deepest
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct CurrentAccumulator {
    pub height: f64,
    pub accumulated: Vec3,
    pub count: i32,
}
impl Default for CurrentAccumulator {
    fn default() -> Self {
        Self {
            height: 0.0,
            accumulated: Vec3::ZERO,
            count: 0,
        }
    }
}
pub trait CurrentTarget {
    type Error;
    fn is_player_class(&self) -> bool;
    fn velocity(&mut self) -> Result<Vec3, Self::Error>;
    /// Entity.addDeltaMovement, including finite-addition filtering and a fresh
    /// velocity read. Entity-specific overrides remain the provider's dispatch.
    fn add_delta_movement(&mut self, delta: Vec3) -> Result<(), Self::Error>;
}
impl CurrentAccumulator {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn accumulate(&mut self, current: Vec3) {
        self.accumulated = add(self.accumulated, current);
        self.count = self.count.wrapping_add(1);
    }
    /// `CurrentAccumulator.getImpulse`: nothing from no samples or a current
    /// under 1e-5 squared; a player takes the average, anything else the
    /// direction, either scaled by the fluid's flow scale.
    pub fn impulse(&self, player: bool, speed: f64) -> Vec3 {
        if self.count == 0 || self.accumulated.length_squared() < f64::from(1.0e-5f32) {
            return Vec3::ZERO;
        }
        let current = if player {
            self.accumulated.scale(1.0 / f64::from(self.count))
        } else {
            self.accumulated.normalize()
        };
        current.scale(speed)
    }
}
pub struct FluidSections<'a> {
    pub minimum_section_y: i32,
    pub has_fluid: &'a [bool],
}
pub trait FluidInteractionWorld: FluidMembership {
    type Error;
    type Chunk: Copy;
    fn interaction_box(&mut self) -> Result<Option<Aabb>, Self::Error>;
    /// FULL chunk lookup without generating/loading absent chunks.
    fn loaded_chunk(&mut self, x: i32, z: i32) -> Result<Option<Self::Chunk>, Self::Error>;
    fn chunk_sections(&mut self, chunk: Self::Chunk) -> Result<FluidSections<'_>, Self::Error>;
    fn bounding_box_min_y(&self) -> f64;
    fn block_x(&self) -> i32;
    fn eye_y(&mut self) -> Result<f64, Self::Error>;
    fn block_z(&self) -> i32;
    fn fluid_state(&mut self, position: BlockPos) -> Result<FluidState, Self::Error>;
    fn fluid_height(&mut self, state: FluidState, position: BlockPos) -> Result<f32, Self::Error>;
    fn camera_height(&mut self, state: FluidState, position: BlockPos) -> Result<f32, Self::Error>;
    fn flow(&mut self, state: FluidState, position: BlockPos) -> Result<Vec3, Self::Error>;
    /// `Fluid.getFlowScale`: water's constant, lava's fast or slow attribute.
    fn flow_scale(&mut self, fluid: FluidKind) -> Result<f64, Self::Error>;
}
#[derive(Debug)]
pub enum FluidInteractionError<E> {
    World(E),
    NonFiniteBounds,
    BudgetExceeded,
}
impl<E: fmt::Display> fmt::Display for FluidInteractionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::World(e) => e.fmt(f),
            Self::NonFiniteBounds => f.write_str("nonfinite immersion bounds"),
            Self::BudgetExceeded => f.write_str("immersion query budget exceeded"),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for FluidInteractionError<E> {}
fn spend<E>(budget: &mut usize) -> Result<(), FluidInteractionError<E>> {
    if *budget == 0 {
        return Err(FluidInteractionError::BudgetExceeded);
    }
    *budget -= 1;
    Ok(())
}
fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}
fn java_max(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        a
    } else if b.is_nan() {
        b
    } else if a == 0.0 && b == 0.0 {
        f64::from_bits(a.to_bits() & b.to_bits())
    } else {
        a.max(b)
    }
}
/// Every required chunk must be loaded, even after a wet section is found.
/// Chunk order is Z then X; section order is ascending Y without early success.
pub fn has_fluid_and_loaded<W: FluidInteractionWorld>(
    world: &mut W,
    min: BlockPos,
    max: BlockPos,
    budget: &mut usize,
) -> Result<bool, FluidInteractionError<W::Error>> {
    let mut present = false;
    for z in (min.z >> 4)..=(max.z >> 4) {
        for x in (min.x >> 4)..=(max.x >> 4) {
            spend(budget)?;
            let Some(chunk) = world
                .loaded_chunk(x, z)
                .map_err(FluidInteractionError::World)?
            else {
                return Ok(false);
            };
            let sections = world
                .chunk_sections(chunk)
                .map_err(FluidInteractionError::World)?;
            for y in (min.y >> 4)..=(max.y >> 4) {
                spend(budget)?;
                let index = y.wrapping_sub(sections.minimum_section_y);
                if index >= 0 && (index as usize) < sections.has_fluid.len() {
                    present |= sections.has_fluid[index as usize];
                }
            }
        }
    }
    Ok(present)
}
#[derive(Clone, Default)]
pub struct EntityFluidInteraction {
    trackers: Vec<FluidTracker>,
}
impl EntityFluidInteraction {
    pub fn trackers(&self) -> &[FluidTracker] {
        &self.trackers
    }
    fn get_or_create_tracker(&mut self, fluid: FluidKind) -> usize {
        if let Some(index) = self
            .trackers
            .iter()
            .position(|t| t.fluid.same_family(fluid))
        {
            return index;
        }
        self.trackers.push(FluidTracker {
            fluid: tracker_fluid(fluid),
            was_in_fluid: false,
            pos: None,
            height: 0.0,
            eyes_inside: false,
            touched_while_moving: false,
            current: None,
        });
        self.trackers.len() - 1
    }
    /// `visitedFluidDuringMovement`: the fluid touched while moving gets a
    /// tracker even outside an update scan.
    pub fn visited_fluid_during_movement(&mut self, fluid: FluidKind) {
        let index = self.get_or_create_tracker(fluid);
        self.trackers[index].touched_while_moving = true;
    }
    /// `EntityFluidInteraction.getFluidPos(FluidTags.WATER)`: the first
    /// water tracker's last scanned position, if any.
    pub fn fluid_pos(&self) -> Option<BlockPos> {
        self.trackers
            .iter()
            .find(|t| matches!(t.fluid, FluidKind::Water | FluidKind::FlowingWater))
            .and_then(|t| t.pos)
    }
    pub fn fluid_height<W: FluidMembership>(&self, tags: &W, tag: FluidTagId) -> f64 {
        let mut height = 0.0;
        for t in &self.trackers {
            if t.height > height && tags.fluid_in_tag(t.fluid, tag) {
                height = t.height;
            }
        }
        height
    }
    /// The mod fluid the entity is deepest in, of those that act on entities.
    pub fn mod_fluid(&self) -> Option<ModFluidImmersion> {
        self.trackers
            .iter()
            .filter(|t| t.height > 0.0)
            .filter_map(|t| {
                let rules = t.fluid.entity_rules()?;
                Some(ModFluidImmersion {
                    fluid: t.fluid,
                    rules,
                    height: t.height,
                    fall_distance_modifier: rules.fall_distance_modifier,
                })
            })
            .reduce(ModFluidImmersion::deepest)
    }
    /// Whether the eyes are in a mod fluid that drowns.
    pub fn eyes_in_drowning_mod_fluid(&self) -> bool {
        self.trackers
            .iter()
            .any(|t| t.eyes_inside && t.fluid.entity_rules().is_some_and(|r| r.can_drown))
    }
    pub fn is_in_fluid<W: FluidMembership>(&self, tags: &W, tag: FluidTagId) -> bool {
        self.fluid_height(tags, tag) > 0.0
    }
    /// `EntityFluidInteraction.getFallDistanceMultiplier`: water zeroes a
    /// fall (at once when touched while moving), lava halves it, the
    /// smallest multiplier among fluids with height wins. A mod's fluid
    /// has the modifier it declares.
    pub fn fall_distance_multiplier(&self) -> f32 {
        let mut result = 1.0f32;
        for t in &self.trackers {
            let multiplier = match t.fluid {
                FluidKind::Water => 0.0,
                FluidKind::Lava => 0.5,
                fluid => fluid
                    .entity_rules()
                    .map_or(1.0, |rules| rules.fall_distance_modifier),
            };
            if t.touched_while_moving && multiplier == 0.0 {
                return 0.0;
            }
            if t.height > 0.0 {
                result = result.min(multiplier);
            }
        }
        result
    }
    pub fn is_eye_in_fluid<W: FluidMembership>(&self, tags: &W, tag: FluidTagId) -> bool {
        self.trackers
            .iter()
            .any(|t| t.eyes_inside && tags.fluid_in_tag(t.fluid, tag))
    }
    /// `applyCurrentsTo`: every tracker's impulse, each at its fluid's flow
    /// scale, summed into one push; a nearly still body is lifted to the
    /// minimum push. Nothing is read or pushed without trackers.
    pub fn apply_currents_to<W>(
        &self,
        world: &mut W,
    ) -> Result<(), <W as FluidInteractionWorld>::Error>
    where
        W: FluidInteractionWorld + CurrentTarget<Error = <W as FluidInteractionWorld>::Error>,
    {
        if self.trackers.is_empty() {
            return Ok(());
        }
        let mut total = Vec3::ZERO;
        for tracker in &self.trackers {
            if let Some(current) = &tracker.current {
                let scale = world.flow_scale(tracker.fluid)?;
                let impulse = current.impulse(world.is_player_class(), scale);
                total = add(total, impulse);
            }
        }
        let velocity = world.velocity()?;
        let summed = (velocity.x + total.x, velocity.z + total.z);
        if summed.0 * summed.0 + summed.1 * summed.1 < 9.0e-6
            && total.length() > f64::from(1.0e-5f32)
            && total.length() < 0.0045000000000000005
        {
            total = total.normalize().scale(0.0045000000000000005);
        }
        world.add_delta_movement(total)
    }
    /// Reset previous tick state before any query. Provider failures and budget
    /// exhaustion retain all preceding tracker/current writes.
    pub fn update<W: FluidInteractionWorld>(
        &mut self,
        world: &mut W,
        ignore_current: bool,
        mut budget: usize,
    ) -> Result<bool, FluidInteractionError<W::Error>> {
        self.trackers.retain_mut(|t| !t.reset());
        let Some(bounds) = world
            .interaction_box()
            .map_err(FluidInteractionError::World)?
        else {
            return Ok(false);
        };
        let a = bounds.min_position();
        let b = bounds.max_position();
        if [a.x, a.y, a.z, b.x, b.y, b.z]
            .iter()
            .any(|v| !v.is_finite())
        {
            return Err(FluidInteractionError::NonFiniteBounds);
        }
        let low = BlockPos::new(a.x.floor() as i32, a.y.floor() as i32, a.z.floor() as i32);
        let high = BlockPos::new(
            (b.x.ceil() as i32).wrapping_sub(1),
            (b.y.ceil() as i32).wrapping_sub(1),
            (b.z.ceil() as i32).wrapping_sub(1),
        );
        if !has_fluid_and_loaded(
            world,
            BlockPos::new(low.x.wrapping_sub(1), low.y, low.z.wrapping_sub(1)),
            BlockPos::new(high.x.wrapping_add(1), high.y, high.z.wrapping_add(1)),
            &mut budget,
        )? {
            return Ok(false);
        }
        let base_y = world.bounding_box_min_y();
        let block_x = world.block_x();
        let eye = world.eye_y().map_err(FluidInteractionError::World)?;
        let block_z = world.block_z();
        let mut last: Option<(FluidKind, usize, bool)> = None;
        for x in low.x..=high.x {
            for y in low.y..=high.y {
                for z in low.z..=high.z {
                    spend(&mut budget)?;
                    let p = BlockPos::new(x, y, z);
                    let state = world.fluid_state(p).map_err(FluidInteractionError::World)?;
                    if state.kind() == FluidKind::Empty {
                        continue;
                    }
                    let surface = f64::from(y)
                        + f64::from(
                            world
                                .fluid_height(state, p)
                                .map_err(FluidInteractionError::World)?,
                        );
                    if surface < a.y {
                        continue;
                    }
                    let kind = state.kind();
                    let (_, index, has_current) = if let Some(entry) =
                        last.filter(|(k, _, _)| k.same_family(kind))
                    {
                        entry
                    } else {
                        let index = self.get_or_create_tracker(kind);
                        let has_current = if ignore_current {
                            false
                        } else {
                            if self.trackers[index].current.is_none() {
                                self.trackers[index].current = Some(CurrentAccumulator::default());
                            }
                            true
                        };
                        let entry = (kind, index, has_current);
                        last = Some(entry);
                        entry
                    };
                    self.trackers[index].pos = Some(p);
                    if x == block_x && z == block_z && eye >= f64::from(y) {
                        let top = f64::from(y)
                            + f64::from(
                                world
                                    .camera_height(state, p)
                                    .map_err(FluidInteractionError::World)?,
                            );
                        if eye <= top {
                            self.trackers[index].eyes_inside = true;
                        }
                    }
                    self.trackers[index].height =
                        java_max(surface - base_y, self.trackers[index].height);
                    if has_current {
                        let mut flow =
                            world.flow(state, p).map_err(FluidInteractionError::World)?;
                        let tracker = &mut self.trackers[index];
                        let current = tracker.current.as_mut().expect("current created above");
                        current.height = java_max(tracker.height, current.height);
                        if current.height < 0.4 {
                            flow = flow.scale(current.height);
                        }
                        current.accumulate(flow);
                    }
                }
            }
        }
        Ok(last.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body the interaction pushes: the player flag and the velocity it
    /// reads are the only things `apply_currents_to` asks for.
    struct Body {
        player: bool,
        velocity: Vec3,
        added: Vec3,
    }
    impl CurrentTarget for Body {
        type Error = std::convert::Infallible;
        fn is_player_class(&self) -> bool {
            self.player
        }
        fn velocity(&mut self) -> Result<Vec3, Self::Error> {
            Ok(self.velocity)
        }
        fn add_delta_movement(&mut self, delta: Vec3) -> Result<(), Self::Error> {
            self.added = self.added.add_vector(delta);
            Ok(())
        }
    }
    impl FluidMembership for Body {
        fn fluid_in_tag(&self, _: FluidKind, _: FluidTagId) -> bool {
            false
        }
    }
    impl FluidInteractionWorld for Body {
        type Error = std::convert::Infallible;
        type Chunk = ();
        fn interaction_box(&mut self) -> Result<Option<Aabb>, Self::Error> {
            Ok(None)
        }
        fn loaded_chunk(&mut self, _: i32, _: i32) -> Result<Option<()>, Self::Error> {
            Ok(None)
        }
        fn chunk_sections(&mut self, _: ()) -> Result<FluidSections<'_>, Self::Error> {
            unreachable!()
        }
        fn bounding_box_min_y(&self) -> f64 {
            0.0
        }
        fn block_x(&self) -> i32 {
            0
        }
        fn eye_y(&mut self) -> Result<f64, Self::Error> {
            Ok(0.0)
        }
        fn block_z(&self) -> i32 {
            0
        }
        fn fluid_state(&mut self, _: BlockPos) -> Result<FluidState, Self::Error> {
            Ok(FluidState::EMPTY)
        }
        fn fluid_height(&mut self, _: FluidState, _: BlockPos) -> Result<f32, Self::Error> {
            Ok(0.0)
        }
        fn camera_height(&mut self, _: FluidState, _: BlockPos) -> Result<f32, Self::Error> {
            Ok(0.0)
        }
        fn flow(&mut self, _: FluidState, _: BlockPos) -> Result<Vec3, Self::Error> {
            Ok(Vec3::ZERO)
        }
        fn flow_scale(&mut self, _: FluidKind) -> Result<f64, Self::Error> {
            Ok(0.014)
        }
    }
    fn interaction_with(samples: &[Vec3]) -> EntityFluidInteraction {
        let mut acc = CurrentAccumulator::default();
        for sample in samples {
            acc.accumulate(*sample);
        }
        let mut interaction = EntityFluidInteraction::default();
        interaction.trackers.push(FluidTracker {
            fluid: FluidKind::Water,
            was_in_fluid: false,
            pos: None,
            height: 0.5,
            eyes_inside: false,
            touched_while_moving: false,
            current: Some(acc),
        });
        interaction
    }

    /// `CurrentAccumulator.getImpulse`: a body that is not a player takes the
    /// direction of the accumulated current, so two samples of one block push
    /// as hard as one; a player takes their average.
    #[test]
    fn a_current_pushes_a_player_by_its_average_and_anything_else_by_its_direction() {
        let interaction = interaction_with(&[Vec3::new(1.0, 0.0, 0.0)]);
        let mut mob = Body {
            player: false,
            velocity: Vec3::ZERO,
            added: Vec3::ZERO,
        };
        interaction.apply_currents_to(&mut mob).unwrap();
        assert!((mob.added.x - 0.014).abs() < 1e-12, "mob: {}", mob.added.x);
        let interaction = interaction_with(&[Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0)]);
        let mut mob = Body {
            player: false,
            velocity: Vec3::ZERO,
            added: Vec3::ZERO,
        };
        interaction.apply_currents_to(&mut mob).unwrap();
        assert!(
            (mob.added.x - 0.014).abs() < 1e-12,
            "a second sample does not double a mob's push: {}",
            mob.added.x
        );
        let mut player = Body {
            player: true,
            velocity: Vec3::ZERO,
            added: Vec3::ZERO,
        };
        interaction.apply_currents_to(&mut player).unwrap();
        assert!(
            (player.added.x - 0.014).abs() < 1e-12,
            "the average of two (1,0,0) samples is (1,0,0): {}",
            player.added.x
        );
    }

    /// The same body with a single weak sample: a nearly still body gets the
    /// 0.0045 lift; a body already moving on x takes the small push as it is.
    #[test]
    fn a_weak_current_on_a_still_body_is_lifted_to_the_minimum() {
        // A tenth of a block a tick: 0.0014 once scaled, under the minimum.
        let interaction = interaction_with(&[Vec3::new(0.1, 0.0, 0.0)]);
        let mut player = Body {
            player: true,
            velocity: Vec3::ZERO,
            added: Vec3::ZERO,
        };
        interaction.apply_currents_to(&mut player).unwrap();
        assert!(
            (player.added.x - 0.0045).abs() < 1e-12,
            "{}",
            player.added.x
        );
        let mut moving = Body {
            player: true,
            velocity: Vec3::new(0.05, 0.0, 0.0),
            added: Vec3::ZERO,
        };
        interaction.apply_currents_to(&mut moving).unwrap();
        assert!(
            (moving.added.x - 0.0014).abs() < 1e-12,
            "{}",
            moving.added.x
        );
    }

    /// `getImpulse` is zero with no samples, and when the accumulated current
    /// is under the 1e-5 of a squared length.
    #[test]
    fn no_current_and_a_current_under_the_threshold_push_nothing() {
        let mut body = Body {
            player: false,
            velocity: Vec3::ZERO,
            added: Vec3::ZERO,
        };
        EntityFluidInteraction::default()
            .apply_currents_to(&mut body)
            .unwrap();
        assert_eq!(body.added, Vec3::ZERO);
        let interaction = interaction_with(&[Vec3::new(0.001, 0.0, 0.0)]);
        interaction.apply_currents_to(&mut body).unwrap();
        assert_eq!(body.added, Vec3::ZERO);
    }
}
