//! BlockGetter clipping: ordered block/fluid queries and interaction-face override.
use horizon_core::{
    geometry::{
        Aabb, BlockHit, Direction, TraversalError, Vec3, VoxelShape, sweep_intersected_blocks,
        traverse_blocks_in_height,
    },
    position::BlockPos,
};
use std::fmt;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RayBlockMode {
    Collider,
    Outline,
    Visual,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RayFluidMode {
    None,
    SourceOnly,
    Any,
    Water,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayResult {
    pub hit: BlockHit,
    pub miss: bool,
}
#[derive(Debug)]
pub enum RayError<E> {
    Traversal(TraversalError),
    World(E),
}
impl<E: fmt::Display> fmt::Display for RayError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Traversal(e) => e.fmt(f),
            Self::World(e) => e.fmt(f),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for RayError<E> {}
/// Block/shape providers retain the captured collision context for the query.
/// State handles must remain valid when later provider calls change the world.
pub trait RayWorld {
    type Error;
    type Block: Copy;
    type Fluid: Copy;
    /// Outside this height only query the column's first block for availability.
    /// No solid or fluid can be hit there.
    fn clip_height(&self) -> Option<std::ops::Range<i32>> {
        None
    }
    fn block_state(&mut self, p: BlockPos) -> Result<Self::Block, Self::Error>;
    fn fluid_state(&mut self, p: BlockPos) -> Result<Self::Fluid, Self::Error>;
    fn block_shape(
        &mut self,
        state: Self::Block,
        p: BlockPos,
        mode: RayBlockMode,
    ) -> Result<VoxelShape, Self::Error>;
    fn interaction_shape(
        &mut self,
        state: Self::Block,
        p: BlockPos,
    ) -> Result<VoxelShape, Self::Error>;
    fn fluid_is_source(&mut self, state: Self::Fluid) -> Result<bool, Self::Error>;
    fn fluid_is_empty(&mut self, state: Self::Fluid) -> Result<bool, Self::Error>;
    fn fluid_is_water(&mut self, state: Self::Fluid) -> Result<bool, Self::Error>;
    fn fluid_shape(&mut self, state: Self::Fluid, p: BlockPos) -> Result<VoxelShape, Self::Error>;
}
pub fn clip_with_interaction<W: RayWorld>(
    world: &mut W,
    start: Vec3,
    end: Vec3,
    p: BlockPos,
    shape: &VoxelShape,
    state: W::Block,
) -> Result<Option<BlockHit>, W::Error> {
    let mut hit = shape.clip(start, end, p);
    if let Some(hit) = &mut hit
        && let Some(interaction) = world.interaction_shape(state, p)?.clip(start, end, p)
        && interaction.location.subtract(start).length_squared()
            < hit.location.subtract(start).length_squared()
    {
        hit.direction = interaction.direction;
    }
    Ok(hit)
}
fn pick_fluid<W: RayWorld>(
    world: &mut W,
    state: W::Fluid,
    mode: RayFluidMode,
) -> Result<bool, W::Error> {
    match mode {
        RayFluidMode::None => Ok(false),
        RayFluidMode::SourceOnly => world.fluid_is_source(state),
        RayFluidMode::Any => Ok(!world.fluid_is_empty(state)?),
        RayFluidMode::Water => world.fluid_is_water(state),
    }
}
/// Finite rays only, with an explicit traversal budget. Budget/provider failures
/// preserve preceding queries and return an error rather than a fabricated miss.
pub fn clip_world<W: RayWorld>(
    world: &mut W,
    start: Vec3,
    end: Vec3,
    blocks: RayBlockMode,
    fluids: RayFluidMode,
    max_visits: usize,
) -> Result<RayResult, RayError<W::Error>> {
    let height = world.clip_height();
    let result = traverse_blocks_in_height(start, end, max_visits, height.as_ref(), |p| {
        let mut query = || -> Result<Option<BlockHit>, W::Error> {
            let block = world.block_state(p)?;
            if height.as_ref().is_some_and(|h| !h.contains(&p.y)) {
                return Ok(None);
            }
            let fluid = world.fluid_state(p)?;
            let shape = world.block_shape(block, p, blocks)?;
            let solid = clip_with_interaction(world, start, end, p, &shape, block)?;
            let liquid = if pick_fluid(world, fluid, fluids)? {
                world.fluid_shape(fluid, p)?.clip(start, end, p)
            } else {
                None
            };
            let solid_distance = solid.map_or(f64::MAX, |h| start.distance_squared(h.location));
            let liquid_distance = liquid.map_or(f64::MAX, |h| start.distance_squared(h.location));
            Ok(if solid_distance <= liquid_distance {
                solid
            } else {
                liquid
            })
        };
        match query() {
            Ok(Some(hit)) => Some(Ok(hit)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    })
    .map_err(RayError::Traversal)?;
    match result {
        Some(hit) => Ok(RayResult {
            hit: hit.map_err(RayError::World)?,
            miss: false,
        }),
        None => Ok(RayResult {
            hit: BlockHit {
                location: end,
                direction: Direction::approximate_nearest(start.subtract(end)),
                block: BlockPos::new(
                    end.x.floor() as i32,
                    end.y.floor() as i32,
                    end.z.floor() as i32,
                ),
                inside: false,
            },
            miss: true,
        }),
    }
}
/// Queries behind `ServerPlayer.fallDamageResettingHack` (26.4): the
/// FALLDAMAGE_RESETTING clip mode no longer exists. Each method is one native
/// call in visitation order; providers decide which of them trace a query.
pub trait FallResetHackWorld {
    type Error;
    type Block: Copy;
    type Fluid: Copy;
    fn block_state(&mut self, p: BlockPos) -> Result<Self::Block, Self::Error>;
    fn is_end_portal(&mut self, state: Self::Block) -> Result<bool, Self::Error>;
    fn is_end_gateway(&mut self, state: Self::Block) -> Result<bool, Self::Error>;
    fn is_nether_portal(&mut self, state: Self::Block) -> Result<bool, Self::Error>;
    fn nether_portal_delay_is_zero(&mut self) -> Result<bool, Self::Error>;
    fn fall_reset_tag(&mut self, state: Self::Block) -> Result<bool, Self::Error>;
    fn entity_inside_shape(
        &mut self,
        state: Self::Block,
        p: BlockPos,
    ) -> Result<VoxelShape, Self::Error>;
    fn fluid_of(&mut self, state: Self::Block) -> Result<Self::Fluid, Self::Error>;
    fn fluid_bounding_box(
        &mut self,
        fluid: Self::Fluid,
        p: BlockPos,
    ) -> Result<Option<Aabb>, Self::Error>;
    /// `EntityFluidInteraction.visitedFluidDuringMovement(fluid)` for a fluid
    /// the swept box collided with; the default records nothing.
    fn visited_fluid_during_movement(&mut self, _fluid: Self::Fluid) -> Result<(), Self::Error> {
        Ok(())
    }
    fn reset_fall_distance(&mut self) -> Result<(), Self::Error>;
}
#[derive(Debug)]
pub enum FallHackError<E> {
    Traversal(TraversalError),
    World(E),
}
impl<E: fmt::Display> fmt::Display for FallHackError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Traversal(e) => e.fmt(f),
            Self::World(e) => e.fmt(f),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for FallHackError<E> {}
/// A player box at `at`: `EntityDimensions` 0.6 by 1.8, widened from f32.
pub fn fall_reset_player_box(at: Vec3) -> Aabb {
    let half = f64::from(0.6f32 / 2.0f32);
    let height = f64::from(1.8f32);
    Aabb::new(
        Vec3::new(at.x - half, at.y, at.z - half),
        Vec3::new(at.x + half, at.y + height, at.z + half),
    )
}
/// The bounding box of a shape at `p`, or none when the shape is empty.
pub fn shape_bounding_box(shape: &VoxelShape, p: BlockPos) -> Option<Aabb> {
    let mut boxes = shape.boxes().iter();
    let first = boxes.next()?;
    let offset = Vec3::from_block(p);
    let mut min = first.min_position().components();
    let mut max = first.max_position().components();
    for b in boxes {
        for i in 0..3 {
            min[i] = min[i].min(b.min_position().components()[i]);
            max[i] = max[i].max(b.max_position().components()[i]);
        }
    }
    Some(Aabb::new(
        Vec3::new(min[0], min[1], min[2]).add_vector(offset),
        Vec3::new(max[0], max[1], max[2]).add_vector(offset),
    ))
}
/// `ServerPlayer.fallDamageResettingHack(to)` from `position() == from`: visit
/// every block intersected between the two positions, resetting fall distance
/// at portals and at tagged blocks whose entity-inside shape the movement
/// crosses, and noting any fluid whose shape box the entity sweeps through.
/// Returns the number of resets. A provider failure stops at that query.
pub fn fall_reset_hack<W: FallResetHackWorld>(
    world: &mut W,
    from: Vec3,
    to: Vec3,
    max_work: usize,
) -> Result<i32, FallHackError<W::Error>> {
    let entity_box = fall_reset_player_box(from);
    let mut positions = Vec::new();
    // `ServerPlayer.fallDamageResettingHack` calls
    // `forEachBlockIntersectedBetween(to, position(), getBoundingBox())`: the
    // box sits at the second endpoint, so the sweep runs `to` -> `from`.
    sweep_intersected_blocks(to, from, entity_box, max_work, |p, _step| {
        positions.push(p);
        true
    })
    .map_err(FallHackError::Traversal)?;
    let mut resets = 0i32;
    for p in positions {
        let state = world.block_state(p).map_err(FallHackError::World)?;
        let portal = world.is_end_portal(state).map_err(FallHackError::World)?
            || world.is_end_gateway(state).map_err(FallHackError::World)?
            || (world
                .is_nether_portal(state)
                .map_err(FallHackError::World)?
                && world
                    .nether_portal_delay_is_zero()
                    .map_err(FallHackError::World)?);
        if portal {
            world.reset_fall_distance().map_err(FallHackError::World)?;
            resets += 1;
        } else if world.fall_reset_tag(state).map_err(FallHackError::World)? {
            let shape = world
                .entity_inside_shape(state, p)
                .map_err(FallHackError::World)?;
            if shape.clip(to, from, p).is_some() {
                world.reset_fall_distance().map_err(FallHackError::World)?;
                resets += 1;
            }
        }
        let fluid = world.fluid_of(state).map_err(FallHackError::World)?;
        // `Entity.collidedWithFluid(fluid, pos, to, from)`: the box at `to`
        // moving by `from - to`.
        if let Some(fluid_box) = world
            .fluid_bounding_box(fluid, p)
            .map_err(FallHackError::World)?
            && entity_box
                .move_by(to.subtract(from))
                .collided_along_vector(from.subtract(to), &[fluid_box])
        {
            world
                .visited_fluid_during_movement(fluid)
                .map_err(FallHackError::World)?;
        }
    }
    Ok(resets)
}
