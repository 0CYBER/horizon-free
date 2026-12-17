//! The player's fluid immersion over the resident scene: `Entity.updateFluidInteraction`
//! (water, waterlogged blocks, bubble columns and lava, with their currents), the
//! water-entry splash and the fall resets that hinge on touching water.
use super::*;
use horizon_world::{
    entity_fluid::{
        CurrentTarget, EntityFluidInteraction, FluidInteractionWorld, FluidMembership,
        FluidSections, FluidTagId,
    },
    entity_fluid_tick::{self, EntityFluidTickWorld},
    fluid::{FluidHeightWorld, FluidKind, FluidState, FluidStateTable},
    fluid_flow::FluidFlowWorld,
    fluid_shape::FluidShapeCache,
    water_splash::{self, SplashParticle, WaterSplashWorld},
    world_ray::{RayBlockMode, RayError, RayFluidMode, RayResult, RayWorld, clip_world},
};
use std::{io, sync::Mutex};

/// `FluidTags.WATER` and `FluidTags.LAVA`, the fluids with a current.
pub const WATER: FluidTagId = FluidTagId(0);
pub const LAVA: FluidTagId = FluidTagId(1);

/// Per-state fluid facts the player's immersion and fall-reset rays read.
pub struct FluidResources {
    states: FluidStateTable,
    /// `LavaCauldronBlock` is a block contact, not a fluid state.
    pub(crate) lava_cauldron: Option<BlockStateId>,
    /// `isFaceSturdy(FULL)` per `Direction` (bit = ordinal).
    sturdy: Vec<u8>,
    /// `#minecraft:blocks_fluid_flow` membership.
    blocks_flow: Vec<bool>,
    /// `IceBlock` and its subclasses.
    ice: Vec<bool>,
    /// A bubble column that drags down (`DRAG_DOWN`).
    bubble_drag: Vec<bool>,
    /// `FlowingFluid.shapes`: the shape of the first query of each fluid
    /// state, kept for the whole process like the registered fluid's map.
    pub shapes: Mutex<FluidShapeCache>,
}
impl FluidResources {
    pub fn new(assets: &Assets, facts: &crate::blocks::BlockFacts) -> Result<Self> {
        Self::from_registry(assets.registry, facts, &assets.blocks_fluid_flow)
    }
    /// Build fluid queries from the same registry, block facts and flow tag as the scene.
    pub fn from_registry(
        registry: &horizon_world::registry::BlockRegistry,
        facts: &crate::blocks::BlockFacts,
        blocks_fluid_flow: &BTreeSet<String>,
    ) -> Result<Self> {
        Ok(Self {
            states: FluidStateTable::new(registry)?,
            lava_cauldron: registry.default_state("minecraft:lava_cauldron"),
            sturdy: facts.states.iter().map(|s| s.sturdy_full).collect(),
            blocks_flow: facts
                .states
                .iter()
                .map(|s| blocks_fluid_flow.contains(&*s.name))
                .collect(),
            ice: facts
                .states
                .iter()
                .map(|s| s.has_class("IceBlock"))
                .collect(),
            bubble_drag: (0..facts.states.len())
                .map(|i| column_drags(registry, BlockStateId(i as _)))
                .collect(),
            shapes: Mutex::new(FluidShapeCache::default()),
        })
    }
    pub fn fluid(&self, state: BlockStateId) -> FluidState {
        self.states.get(state).unwrap_or(FluidState::EMPTY)
    }
    /// The per-block-state fluid table built from the block registry.
    pub fn states(&self) -> &FluidStateTable {
        &self.states
    }
    /// `BlockState.isFaceSturdy(FULL)` on that face.
    pub fn sturdy(&self, state: BlockStateId, d: Direction) -> bool {
        self.sturdy
            .get(state.0 as usize)
            .is_some_and(|s| s & 1 << d as u8 != 0)
    }
    /// `#minecraft:blocks_fluid_flow` membership.
    pub fn blocks_flow(&self, state: BlockStateId) -> bool {
        self.blocks_flow
            .get(state.0 as usize)
            .copied()
            .unwrap_or(false)
    }
    /// `IceBlock` or one of its subclasses.
    pub fn ice(&self, state: BlockStateId) -> bool {
        self.ice.get(state.0 as usize).copied().unwrap_or(false)
    }
    /// A bubble column state's `DRAG_DOWN`.
    pub fn bubble_drag(&self, state: BlockStateId) -> bool {
        self.bubble_drag
            .get(state.0 as usize)
            .copied()
            .unwrap_or(false)
    }
}
/// The player's `EntityFluidInteraction` and the water flags around it.
#[derive(Clone)]
pub struct PlayerFluids {
    pub interaction: EntityFluidInteraction,
    /// `Entity.wasTouchingWater` (`isInWater`).
    pub was_touching_water: bool,
    /// `Entity.wasEyeInWater`.
    pub was_eye_in_water: bool,
    /// Edited admission for the previous eye sample, or the vanilla answer when absent.
    pub(crate) previous_swimmable_eye: Option<bool>,
    /// `Entity.firstTick`: no splash, and no lava, until the first base tick ends.
    pub first_tick: bool,
    /// The dimension's `FAST_LAVA` (the Nether), set by the game.
    pub fast_lava: bool,
    /// The boat the player sits in (`Entity.getVehicle`), set by the game.
    pub boat: Option<RiddenBoat>,
}
/// What `AbstractBoat.modifyPassengerFluidInteractionBox` reads of a boat.
#[derive(Clone, Copy, Debug)]
pub struct RiddenBoat {
    /// `AbstractBoat.isUnderWater`.
    pub under_water: bool,
    /// The top of the boat's box (`getBoundingBox().maxY`).
    pub max_y: f64,
}
impl Default for PlayerFluids {
    fn default() -> Self {
        Self {
            interaction: EntityFluidInteraction::new([WATER, LAVA]),
            was_touching_water: false,
            was_eye_in_water: false,
            previous_swimmable_eye: None,
            first_tick: true,
            fast_lava: false,
            boat: None,
        }
    }
}
fn is_tagged(kind: FluidKind, tag: FluidTagId) -> bool {
    if tag == WATER {
        matches!(kind, FluidKind::Water | FluidKind::FlowingWater)
    } else {
        matches!(kind, FluidKind::Lava | FluidKind::FlowingLava)
    }
}
impl PlayerMotion {
    pub fn fluid_height(&self, tag: FluidTagId) -> f64 {
        self.fluids.interaction.fluid_height(&FluidTags, tag)
    }
    pub fn is_eye_in_fluid(&self, tag: FluidTagId) -> bool {
        self.fluids.interaction.is_eye_in_fluid(&FluidTags, tag)
    }
    /// `LocalPlayer.isUnderWater`: `wasUnderwater`, the eye sample `Player.tick`
    /// takes before the base tick (`Entity.isUnderWater` also needs the body
    /// still in water).
    pub fn is_under_water(&self) -> bool {
        self.fluids.was_eye_in_water
    }
    /// `Entity.isInLava`.
    pub fn is_in_lava(&self) -> bool {
        !self.fluids.first_tick && self.fluids.interaction.is_in_fluid(&FluidTags, LAVA)
    }
}
/// `BubbleColumnBlock.entityInside` for an entity that is not the player (a mob,
/// a dropped item, an ender pearl): the bubble columns its box touches push it
/// up or drag it down, harder at the surface (`Entity.handleOnAboveBubbleColumn`
/// and `handleOnInsideBubbleColumn`). Returns whether it was inside a column
/// below the surface, which resets its fall distance.
pub fn bubble_column_push(
    world: &World,
    registry: &horizon_world::registry::BlockRegistry,
    facts: &crate::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
    bounds: Aabb,
    velocity: &mut Vec3,
) -> bool {
    bubble_column_push_over(world, registry, facts, collision, bounds, velocity, |_| {})
}
/// [`bubble_column_push`], telling `surface` the position of each column block
/// the entity is at the top of: `handleOnAboveBubbleColumn` sends the splash and
/// bubble particles over it (`Entity.sendBubbleColumnParticles`).
pub fn bubble_column_push_over(
    world: &World,
    registry: &horizon_world::registry::BlockRegistry,
    facts: &crate::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
    bounds: Aabb,
    velocity: &mut Vec3,
    mut surface: impl FnMut(BlockPos),
) -> bool {
    let drag = |state| column_drags(registry, state);
    let mut reset_fall = false;
    bubble_columns_touching(world, &drag, facts, collision, bounds, |pos, column| {
        reset_fall |= column.push(velocity);
        if column.surface {
            surface(pos);
        }
    });
    reset_fall
}
/// The column blocks `bounds` touches that it is at the top of: where the
/// particles of `Entity.sendBubbleColumnParticles` start.
pub fn bubble_column_surfaces(
    world: &World,
    registry: &horizon_world::registry::BlockRegistry,
    facts: &crate::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
    bounds: Aabb,
) -> Vec<BlockPos> {
    let drag = |state| column_drags(registry, state);
    let mut surfaces = Vec::new();
    bubble_columns_touching(world, &drag, facts, collision, bounds, |pos, column| {
        if column.surface {
            surfaces.push(pos);
        }
    });
    surfaces
}
/// Every bubble column block the box touches (`Entity.getInsideBlockPoints`).
fn bubble_columns_touching(
    world: &World,
    drag: &dyn Fn(BlockStateId) -> bool,
    facts: &crate::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
    bounds: Aabb,
    mut each: impl FnMut(BlockPos, BubbleColumn),
) {
    let b = bounds.deflate(Vec3::new(
        f64::from(1.0e-5f32),
        f64::from(1.0e-5f32),
        f64::from(1.0e-5f32),
    ));
    let (lo, hi) = (b.min_position(), b.max_position());
    // Most boxes are in sections without a bubble column: their palettes say
    // so without reading a cell (a missing chunk reads as air there too).
    let cells = (
        [
            lo.x.floor() as i32,
            lo.y.floor() as i32,
            lo.z.floor() as i32,
        ],
        [
            hi.x.ceil() as i32 - 1,
            hi.y.ceil() as i32 - 1,
            hi.z.ceil() as i32 - 1,
        ],
    );
    if (0..3)
        .all(|i| cells.0[i] <= cells.1[i] && i64::from(cells.1[i]) - i64::from(cells.0[i]) <= 64)
        && !world.may_hold(cells.0, cells.1, |s| {
            &*facts.get(s).name == "minecraft:bubble_column"
        })
    {
        return;
    }
    for x in lo.x.floor() as i32..=(hi.x.ceil() as i32 - 1) {
        for y in lo.y.floor() as i32..=(hi.y.ceil() as i32 - 1) {
            for z in lo.z.floor() as i32..=(hi.z.ceil() as i32 - 1) {
                let pos = BlockPos::new(x, y, z);
                if let Some(column) = column_at(world, drag, facts, collision, pos) {
                    each(pos, column);
                }
            }
        }
    }
}
/// A bubble column block as `BubbleColumnBlock.entityInside` sees it: whether
/// it drags down (`DRAG_DOWN`), and whether it is the surface (nothing above it
/// to collide with and no fluid there).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BubbleColumn {
    pub drag: bool,
    pub surface: bool,
}
impl BubbleColumn {
    /// `Entity.handleOnAboveBubbleColumn` at the surface (it throws harder),
    /// else `handleOnInsideBubbleColumn`. Returns whether it was inside below
    /// the surface, which resets the fall distance.
    pub fn push(self, velocity: &mut Vec3) -> bool {
        velocity.y = match (self.surface, self.drag) {
            (true, true) => (-0.9_f64).max(velocity.y - 0.03),
            (true, false) => 1.8_f64.min(velocity.y + 0.1),
            (false, true) => (-0.3_f64).max(velocity.y - 0.03),
            (false, false) => 0.7_f64.min(velocity.y + 0.06),
        };
        !self.surface
    }
}
/// The bubble column at `pos`, if there is one.
pub fn bubble_column_at(
    world: &World,
    registry: &horizon_world::registry::BlockRegistry,
    facts: &crate::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
    pos: BlockPos,
) -> Option<BubbleColumn> {
    column_at(
        world,
        &|state| column_drags(registry, state),
        facts,
        collision,
        pos,
    )
}
/// [`bubble_column_at`] with the column's drag read from `fluids`, for an entity whose tick
/// has no block registry at hand (an experience orb).
pub fn bubble_column_at_fluids(
    world: &World,
    fluids: &FluidResources,
    facts: &crate::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
    pos: BlockPos,
) -> Option<BubbleColumn> {
    column_at(
        world,
        &|state| fluids.bubble_drag(state),
        facts,
        collision,
        pos,
    )
}
/// A bubble column state's `drag` property.
fn column_drags(registry: &horizon_world::registry::BlockRegistry, state: BlockStateId) -> bool {
    registry
        .state(state)
        .and_then(|s| s.properties.get("drag"))
        .is_some_and(|d| d == "true")
}
fn column_at(
    world: &World,
    drag: &dyn Fn(BlockStateId) -> bool,
    facts: &crate::blocks::BlockFacts,
    collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
    pos: BlockPos,
) -> Option<BubbleColumn> {
    let state = world.block(pos.x, pos.y, pos.z);
    if &*facts.get(state).name != "minecraft:bubble_column" {
        return None;
    }
    let drag = drag(state);
    let above = world.block(pos.x, pos.y + 1, pos.z);
    // stateAbove.getCollisionShape(level, pos): the shape is asked
    // at the column's own position.
    let mut scene = SceneCollisions {
        world,
        binding: collision,
        subject: None,
    };
    let context = horizon_world::collision_context::CollisionContext::empty(false);
    let surface = collision
        .collision_shape_with_context(&mut scene, above, pos, &context)
        .is_ok_and(|shape| shape.is_empty())
        && facts.get(above).fluid == crate::blocks::Fluid::None;
    Some(BubbleColumn { drag, surface })
}
/// Which fluids `FluidTags.WATER` and `FluidTags.LAVA` hold.
pub struct FluidTags;
impl FluidMembership for FluidTags {
    fn fluid_in_tag(&self, kind: FluidKind, tag: FluidTagId) -> bool {
        is_tagged(kind, tag)
    }
}
impl MotionWorld<'_, '_, '_> {
    pub(super) fn fluid_at(&self, p: BlockPos) -> FluidState {
        self.resources.fluids.fluid(self.block(p))
    }
    pub(super) fn is_dry_air_fast(&self) -> bool {
        let p = &*self.player;
        if p.fluids.first_tick
            || p.fluids.was_touching_water
            || p.fluids.was_eye_in_water
            || p.is_in_lava()
            || p.swimming
            || p.spectator
            || p.fire_ticks > 0
            || !p.fluids.interaction.trackers().is_empty()
            || p.fluids.boat.is_some()
        {
            return false;
        }
        let b = p.bounds().deflate(Vec3::new(0.001, 0.001, 0.001));
        let (a, c) = (b.min_position(), b.max_position());
        if !a.is_finite()
            || !c.is_finite()
            || !p.position.y.is_finite()
            || !p.dimensions.eye_height.is_finite()
        {
            return false;
        }
        let eye_y =
            (p.position.y + f64::from(p.dimensions.eye_height) - 0.111_111_11).floor() as i32;
        let mut low = BlockPos::new(a.x.floor() as i32, a.y.floor() as i32, a.z.floor() as i32);
        let mut high = BlockPos::new(
            (c.x.ceil() as i32).wrapping_sub(1),
            (c.y.ceil() as i32).wrapping_sub(1),
            (c.z.ceil() as i32).wrapping_sub(1),
        );
        low.y = low.y.min(eye_y);
        high.y = high.y.max(eye_y);
        if low.x > high.x
            || low.y > high.y
            || low.z > high.z
            || i64::from(high.x) - i64::from(low.x) > 8
            || i64::from(high.y) - i64::from(low.y) > 8
            || i64::from(high.z) - i64::from(low.z) > 8
        {
            return false;
        }
        for cz in (low.z >> 4)..=(high.z >> 4) {
            for cx in (low.x >> 4)..=(high.x >> 4) {
                let Some(chunk) = self.scene.chunks.get(&(cx, cz)) else {
                    return false;
                };
                let z_lo = low.z.max(cz << 4);
                let z_hi = high.z.min((cz << 4) + 15);
                let x_lo = low.x.max(cx << 4);
                let x_hi = high.x.min((cx << 4) + 15);
                for z in z_lo..=z_hi {
                    for x in x_lo..=x_hi {
                        for y in low.y..=high.y {
                            if self.resources.fluids.fluid(chunk.block(x, y, z)).kind()
                                != FluidKind::Empty
                            {
                                return false;
                            }
                        }
                    }
                }
            }
        }
        true
    }

    fn can_swim_in(&self, fluid: FluidKind) -> bool {
        let mut allowed = is_tagged(fluid, WATER);
        native_can_swim_in_fluid(
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            fluid.name(),
            self.player.status.fire_resistance,
            &mut allowed,
        );
        allowed
    }

    pub(super) fn touching_swimmable_fluid(&self) -> bool {
        let fluids = &self.player.fluids;
        let trackers = fluids.interaction.trackers();
        if trackers.is_empty() || !crate::native_client_hooks::can_swim_in_fluid_listened() {
            return fluids.was_touching_water;
        }
        trackers.iter().any(|tracker| {
            tracker.height > 0.0
                && (!is_tagged(tracker.fluid, WATER) || fluids.was_touching_water)
                && self.can_swim_in(tracker.fluid)
        })
    }

    pub(super) fn eyes_in_swimmable_fluid(&self) -> bool {
        self.player
            .fluids
            .previous_swimmable_eye
            .unwrap_or(self.player.is_under_water())
    }

    fn feet_fluid(&self) -> FluidKind {
        self.fluid_at(BlockPos::containing(self.player.position))
            .kind()
    }

    fn sample_swimmable_eyes(&self, starting: bool) -> Option<(bool, bool)> {
        let trackers = self.player.fluids.interaction.trackers();
        if trackers.is_empty() || !crate::native_client_hooks::can_swim_in_fluid_listened() {
            return None;
        }
        let feet = starting.then(|| self.feet_fluid());
        let mut eye_allowed = false;
        let mut can_start = false;
        for tracker in trackers.iter().filter(|tracker| tracker.eyes_inside) {
            let eye = tracker.fluid;
            if self.can_swim_in(eye) {
                eye_allowed = true;
                can_start |= feet.is_some_and(|feet| {
                    feet.same_family(eye) && (feet == eye || self.can_swim_in(feet))
                });
            }
        }
        Some((eye_allowed, can_start))
    }

    pub(super) fn edit_player_fluid_travel(
        &self,
        lava_deep: Option<bool>,
        values: &mut horizon_world::living_fluid::FluidTravelValues,
    ) {
        let tag = if lava_deep.is_some() { LAVA } else { WATER };
        let Some(tracker) = self
            .player
            .fluids
            .interaction
            .trackers()
            .iter()
            .filter(|tracker| tracker.height > 0.0 && is_tagged(tracker.fluid, tag))
            .max_by(|a, b| a.height.total_cmp(&b.height))
        else {
            return;
        };
        let deep = lava_deep.unwrap_or_else(|| tracker.height > self.player.fluid_jump_threshold());
        native_living_fluid_travel(LivingFluidTravelCall {
            context: self.loop_context,
            values: mod_api::__private::LivingFluidTravelCall {
                entity: self.player.entity_id as u32,
                kind: "minecraft:player",
                fluid: tracker.fluid.name(),
                deep,
                fire_resistance: self.player.status.fire_resistance,
                acceleration: &mut values.acceleration,
                horizontal_drag: &mut values.horizontal_drag,
                vertical_drag: &mut values.vertical_drag,
                falling_adjustment: &mut values.falling_adjustment,
                extra_gravity_factor: &mut values.extra_gravity_factor,
                climb_impulse: &mut values.climb_impulse,
            },
        });
    }

    /// `Entity.baseTick`'s fluid phase: `wasEyeInWater`, `updateFluidInteraction`,
    /// swimming and remaining fire, lava's fall halving, then the first-tick clear.
    pub fn fluid_base_tick(&mut self) -> Result<()> {
        if self.is_dry_air_fast() {
            self.player.fluids.previous_swimmable_eye = None;
            return Ok(());
        }
        self.player.fluids.was_eye_in_water = self.player.is_eye_in_fluid(WATER);
        let wants_swim = !self.player.flying && !self.player.is_passenger && self.player.sprinting;
        let swim_eyes = self.sample_swimmable_eyes(wants_swim && !self.player.swimming);
        self.player.fluids.previous_swimmable_eye = swim_eyes.map(|(allowed, _)| allowed);
        self.update_fluids()?;
        // `Player.updateSwimming`'s flying guard over `Entity.updateSwimming`,
        // whose both branches need `!isPassenger()`: a rider keeps no swim, so
        // the server's copy of a guest who boards a boat while swimming is not
        // left in the swimming box (eye 0.4) in the seat, at the waterline,
        // where the boat drowned and suffocated them (#4427).
        self.player.swimming = wants_swim
            && if self.player.swimming {
                self.touching_swimmable_fluid()
            } else {
                swim_eyes.map_or_else(
                    || self.player.is_under_water() && is_tagged(self.feet_fluid(), WATER),
                    |(_, can_start)| can_start,
                )
            };
        self.tick_remaining_fire()?;
        if self.player.is_in_lava() {
            self.player.fall_distance *= 0.5;
        }
        self.player.fluids.first_tick = false;
        Ok(())
    }
    /// `Entity.updateFluidInteraction`: immersion heights, then touching water
    /// resets the fall and splashes on entry, then the currents push.
    pub fn update_fluids(&mut self) -> Result<bool> {
        let mut interaction = std::mem::take(&mut self.player.fluids.interaction);
        let result = entity_fluid_tick::update(&mut interaction, self, WATER, LAVA, 1_000_000);
        self.player.fluids.interaction = interaction;
        result.map_err(|e| e.to_string().into())
    }
    /// `ClipContext.Fluid.WATER` in a fall-reset ray: the water's shape.
    pub(super) fn water_clip(&mut self, from: Vec3, to: Vec3, p: BlockPos) -> Result<bool> {
        let fluid = self.fluid_at(p);
        if !is_tagged(fluid.kind(), WATER) {
            return Ok(false);
        }
        let resources = self.resources;
        let shape = resources
            .fluids
            .shapes
            .lock()
            .map_err(|_| "fluid shape cache poisoned")?
            .shape(self, fluid, p)?;
        Ok(shape.clip(from, to, p).is_some())
    }
}
impl FluidMembership for MotionWorld<'_, '_, '_> {
    fn fluid_in_tag(&self, kind: FluidKind, tag: FluidTagId) -> bool {
        is_tagged(kind, tag)
    }
}
impl CurrentTarget for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn is_player_class(&self) -> bool {
        true
    }
    fn velocity(&mut self) -> Result<Vec3> {
        Ok(self.player.velocity)
    }
    fn add_delta_movement(&mut self, delta: Vec3) -> Result<()> {
        // Entity.addDeltaMovement and setDeltaMovement keep only finite values.
        let v = self.player.velocity;
        let sum = Vec3::new(v.x + delta.x, v.y + delta.y, v.z + delta.z);
        if delta.is_finite() && sum.is_finite() {
            self.player.velocity = sum;
        }
        Ok(())
    }
}
impl FluidInteractionWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type Chunk = ();
    fn interaction_box(&mut self) -> Result<Option<Aabb>> {
        // Entity.getFluidInteractionBox: the box less 0.001, then the vehicle's
        // say (`AbstractBoat.modifyPassengerFluidInteractionBox`).
        let b = self.player.bounds().deflate(Vec3::new(0.001, 0.001, 0.001));
        let Some(boat) = self.player.fluids.boat.filter(|boat| !boat.under_water) else {
            return Ok(Some(b));
        };
        let (lo, hi) = (b.min_position(), b.max_position());
        // A boat that reaches the passenger's head shelters all of it; else
        // only what lies above the boat's top counts.
        if boat.max_y >= hi.y {
            return Ok(None);
        }
        Ok(Some(Aabb::new(
            Vec3::new(lo.x, lo.y.max(boat.max_y), lo.z),
            hi,
        )))
    }
    fn loaded_chunk(&mut self, x: i32, z: i32) -> Result<Option<()>> {
        Ok(self.scene.chunks.contains_key(&(x, z)).then_some(()))
    }
    fn chunk_sections(&mut self, _: ()) -> Result<FluidSections<'_>> {
        // Resident sections keep no fluid count: scanning the box finds no
        // fluid where a section without fluid would have skipped it.
        let layout = self.scene.layout();
        Ok(FluidSections {
            minimum_section_y: layout.min_y() >> 4,
            has_fluid: crate::chunk::every_section(layout),
        })
    }
    fn bounding_box_min_y(&self) -> f64 {
        self.player.bounds().min_position().y
    }
    fn block_x(&self) -> i32 {
        self.player.position.x.floor() as i32
    }
    fn eye_y(&mut self) -> Result<f64> {
        Ok(self.player.position.y + f64::from(self.player.dimensions.eye_height))
    }
    fn block_z(&self) -> i32 {
        self.player.position.z.floor() as i32
    }
    fn fluid_state(&mut self, p: BlockPos) -> Result<FluidState> {
        Ok(self.fluid_at(p))
    }
    fn fluid_height(&mut self, f: FluidState, p: BlockPos) -> Result<f32> {
        f.height_at(self, [p.x, p.y, p.z])
    }
    fn camera_height(&mut self, f: FluidState, p: BlockPos) -> Result<f32> {
        f.camera_height_at(self, [p.x, p.y, p.z])
    }
    fn flow(&mut self, f: FluidState, p: BlockPos) -> Result<Vec3> {
        super::pushing_flow(self.loop_context, self, f, p)
    }
}
impl EntityFluidTickWorld for MotionWorld<'_, '_, '_> {
    /// `Player.isPushedByFluid`: not while flying.
    fn is_pushed_by_fluid(&mut self) -> Result<bool> {
        Ok(!self.player.flying)
    }
    fn reset_fall_distance(&mut self) -> Result<()> {
        self.player.fall_distance = 0.0;
        Ok(())
    }
    fn was_touching_water(&self) -> bool {
        self.player.fluids.was_touching_water
    }
    fn first_tick(&self) -> bool {
        self.player.fluids.first_tick
    }
    fn water_splash(&mut self) -> Result<()> {
        // `Player.doWaterSplashEffect`: spectators skip the effect (and its random draws).
        if self.player.spectator {
            return Ok(());
        }
        water_splash::water_splash(self, 1_000_000).map_err(|e| e.to_string())?;
        Ok(())
    }
    fn set_was_touching_water(&mut self, value: bool) {
        self.player.fluids.was_touching_water = value;
    }
    fn fast_lava(&mut self) -> Result<bool> {
        Ok(self.player.fluids.fast_lava)
    }
}
impl FluidHeightWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn fluid(&mut self, p: [i32; 3]) -> Result<FluidState> {
        Ok(self.fluid_at(BlockPos::new(p[0], p[1], p[2])))
    }
    fn sturdy_down(&mut self, p: [i32; 3]) -> Result<bool> {
        let state = MotionWorld::block(self, BlockPos::new(p[0], p[1], p[2]));
        Ok(self.resources.fluids.sturdy(state, Direction::Down))
    }
}
impl FluidFlowWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type Block = BlockStateId;
    fn fluid(&mut self, p: BlockPos) -> Result<FluidState> {
        Ok(self.fluid_at(p))
    }
    fn block(&mut self, p: BlockPos) -> Result<BlockStateId> {
        Ok(MotionWorld::block(self, p))
    }
    fn blocks_fluid_flow(&self, s: BlockStateId) -> bool {
        self.resources.fluids.blocks_flow(s)
    }
    fn is_ice_class(&self, s: BlockStateId) -> bool {
        self.resources.fluids.ice(s)
    }
    fn is_face_sturdy(&mut self, s: BlockStateId, _: BlockPos, d: Direction) -> Result<bool> {
        Ok(self.resources.fluids.sturdy(s, d))
    }
}
/// `Entity.doWaterSplashEffect` draws the pitch and particle offsets from the
/// player. Only the sound's playback seed comes from the client level.
impl WaterSplashWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    type Entity = ();
    /// `Player.getSwimHighSpeedSplashSound` when true, else `getSwimSplashSound`.
    type Sound = bool;
    fn this_entity(&self) {}
    fn controlling_passenger(&mut self) -> Result<Option<()>> {
        Ok(None)
    }
    fn velocity(&mut self, _: ()) -> Result<Vec3> {
        Ok(self.player.velocity)
    }
    fn splash_sound(&mut self, high_speed: bool) -> Result<bool> {
        Ok(high_speed)
    }
    fn random_float(&mut self) -> Result<f32> {
        Ok(self.player.random.next_float())
    }
    fn random_double(&mut self) -> Result<f64> {
        Ok(self.player.random.next_double())
    }
    fn play_sound(&mut self, high_speed: bool, volume: f32, pitch: f32) -> Result<()> {
        self.player.events.push(MotionEvent::Splash {
            high_speed,
            volume,
            pitch,
        });
        Ok(())
    }
    fn position(&self) -> Vec3 {
        self.player.position
    }
    fn width(&self) -> f32 {
        self.player.dimensions.width
    }
    fn particle(&mut self, kind: SplashParticle, position: Vec3, velocity: Vec3) -> Result<()> {
        self.player.events.push(MotionEvent::SplashParticle {
            bubble: matches!(kind, SplashParticle::Bubble),
            position,
            velocity,
        });
        Ok(())
    }
    fn splash_event(&mut self) -> Result<()> {
        // The SPLASH game event: sculk listens to the player's moves itself.
        self.player.events.push(MotionEvent::SplashEvent);
        Ok(())
    }
}

/// Supplies fluid states, `minecraft:water` tag membership, and fluid voxel shapes
/// for a `RayWorld` when [`clip_world_with_fluids`] runs with a non-`None` fluid mode.
pub trait FluidRayProvider {
    type Error;
    fn fluid_state(&mut self, block: BlockStateId) -> std::result::Result<FluidState, Self::Error>;
    fn fluid_is_water(&mut self, state: FluidState) -> std::result::Result<bool, Self::Error>;
    fn fluid_shape(
        &mut self,
        state: FluidState,
        pos: BlockPos,
    ) -> std::result::Result<VoxelShape, Self::Error>;
}

/// Wraps a block-only `RayWorld` with a [`FluidRayProvider`] so `clip_world` can
/// evaluate fluid hits without imposing fluid lookups or `last_block` bookkeeping on
/// block-only callers.
struct FluidRays<'a, W, F> {
    world: &'a mut W,
    fluids: F,
    last_block: BlockStateId,
}

impl<W, F> RayWorld for FluidRays<'_, W, F>
where
    W: RayWorld<Block = BlockStateId>,
    F: FluidRayProvider<Error = W::Error>,
{
    type Error = W::Error;
    type Block = BlockStateId;
    type Fluid = FluidState;

    fn clip_height(&self) -> Option<std::ops::Range<i32>> {
        self.world.clip_height()
    }

    fn block_state(&mut self, p: BlockPos) -> std::result::Result<BlockStateId, Self::Error> {
        let state = self.world.block_state(p)?;
        // clip_world asks for the fluid immediately after the block at the same cell.
        self.last_block = state;
        Ok(state)
    }

    fn fluid_state(&mut self, _: BlockPos) -> std::result::Result<FluidState, Self::Error> {
        self.fluids.fluid_state(self.last_block)
    }

    fn block_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        mode: RayBlockMode,
    ) -> std::result::Result<VoxelShape, Self::Error> {
        self.world.block_shape(state, p, mode)
    }

    fn interaction_shape(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
    ) -> std::result::Result<VoxelShape, Self::Error> {
        self.world.interaction_shape(state, p)
    }

    fn fluid_is_source(&mut self, state: FluidState) -> std::result::Result<bool, Self::Error> {
        Ok(state.is_source())
    }

    fn fluid_is_empty(&mut self, state: FluidState) -> std::result::Result<bool, Self::Error> {
        Ok(state.kind() == FluidKind::Empty)
    }

    fn fluid_is_water(&mut self, state: FluidState) -> std::result::Result<bool, Self::Error> {
        self.fluids.fluid_is_water(state)
    }

    fn fluid_shape(
        &mut self,
        state: FluidState,
        p: BlockPos,
    ) -> std::result::Result<VoxelShape, Self::Error> {
        self.fluids.fluid_shape(state, p)
    }
}

/// Fluid provider backed by a resident [`World`], its [`FluidStateTable`], the `minecraft:water`
/// fluid tag set mods read, and the shared [`FluidShapeCache`].
pub struct FluidClip<'a> {
    pub world: &'a World,
    pub fluids: &'a FluidStateTable,
    pub water_tag: Option<&'a std::collections::HashSet<String>>,
    pub shapes: &'a Mutex<FluidShapeCache>,
}

impl FluidHeightWorld for FluidClip<'_> {
    type Error = io::Error;

    fn fluid(&mut self, position: [i32; 3]) -> io::Result<FluidState> {
        if !(self.world.bottom_y()..self.world.top_y()).contains(&position[1])
            || !self
                .world
                .chunks
                .contains_key(&(position[0] >> 4, position[2] >> 4))
        {
            return Ok(FluidState::EMPTY);
        }
        let state = self.world.block(position[0], position[1], position[2]);
        Ok(self.fluids.get(state).unwrap_or(FluidState::EMPTY))
    }

    fn sturdy_down(&mut self, _: [i32; 3]) -> io::Result<bool> {
        Ok(false)
    }
}

impl FluidRayProvider for FluidClip<'_> {
    type Error = io::Error;

    fn fluid_state(&mut self, block: BlockStateId) -> io::Result<FluidState> {
        Ok(self.fluids.get(block).unwrap_or(FluidState::EMPTY))
    }

    fn fluid_is_water(&mut self, state: FluidState) -> io::Result<bool> {
        Ok(state.kind() != FluidKind::Empty
            && self
                .water_tag
                .is_some_and(|tag| tag.contains(state.kind().name())))
    }

    fn fluid_shape(&mut self, state: FluidState, pos: BlockPos) -> io::Result<VoxelShape> {
        let mut cache = self
            .shapes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        cache.shape(self, state, pos)
    }
}

/// Clip a ray against blocks and optional fluids through `horizon_world::world_ray::clip_world`.
///
/// When `fluids` is [`RayFluidMode::None`], `make_fluids` is never called and no fluid lookups
/// occur. Only water-tag matching needs installed tags.
pub fn clip_world_with_fluids<W, F>(
    world: &mut W,
    start: Vec3,
    end: Vec3,
    blocks: RayBlockMode,
    fluids: RayFluidMode,
    max_visits: usize,
    make_fluids: impl FnOnce() -> F,
) -> std::result::Result<RayResult, RayError<W::Error>>
where
    W: RayWorld<Block = BlockStateId>,
    F: FluidRayProvider<Error = W::Error>,
{
    if fluids == RayFluidMode::None {
        return clip_world(world, start, end, blocks, RayFluidMode::None, max_visits);
    }
    let mut wrapped = FluidRays {
        world,
        fluids: make_fluids(),
        last_block: BlockStateId(0),
    };
    clip_world(&mut wrapped, start, end, blocks, fluids, max_visits)
}

#[cfg(test)]
mod fluid_clip_tests {
    use super::*;
    use crate::chunk::Chunk;
    use horizon_core::geometry::Aabb;
    use horizon_world::registry::BlockRegistry;
    use std::{
        collections::HashSet,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct MiniRayWorld<'a> {
        world: &'a World,
        shapes: Vec<VoxelShape>,
    }

    impl RayWorld for MiniRayWorld<'_> {
        type Error = io::Error;
        type Block = BlockStateId;
        type Fluid = ();

        fn block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
            if !(self.world.bottom_y()..self.world.top_y()).contains(&p.y)
                || !self.world.chunks.contains_key(&(p.x >> 4, p.z >> 4))
            {
                return Err(io::Error::other("ray entered an unloaded block"));
            }
            Ok(self.world.block(p.x, p.y, p.z))
        }

        fn fluid_state(&mut self, _: BlockPos) -> io::Result<()> {
            Ok(())
        }

        fn block_shape(
            &mut self,
            state: BlockStateId,
            _: BlockPos,
            _: RayBlockMode,
        ) -> io::Result<VoxelShape> {
            Ok(self.shapes[state.0 as usize].clone())
        }

        fn interaction_shape(&mut self, _: BlockStateId, _: BlockPos) -> io::Result<VoxelShape> {
            Ok(VoxelShape::empty())
        }

        fn fluid_is_source(&mut self, _: ()) -> io::Result<bool> {
            Ok(false)
        }

        fn fluid_is_empty(&mut self, _: ()) -> io::Result<bool> {
            Ok(true)
        }

        fn fluid_is_water(&mut self, _: ()) -> io::Result<bool> {
            Ok(false)
        }

        fn fluid_shape(&mut self, _: (), _: BlockPos) -> io::Result<VoxelShape> {
            Ok(VoxelShape::empty())
        }
    }

    struct CountingFluids<'a> {
        inner: FluidClip<'a>,
        lookups: &'a AtomicUsize,
    }

    impl FluidRayProvider for CountingFluids<'_> {
        type Error = io::Error;

        fn fluid_state(&mut self, block: BlockStateId) -> io::Result<FluidState> {
            self.lookups.fetch_add(1, Ordering::Relaxed);
            self.inner.fluid_state(block)
        }

        fn fluid_is_water(&mut self, state: FluidState) -> io::Result<bool> {
            self.lookups.fetch_add(1, Ordering::Relaxed);
            self.inner.fluid_is_water(state)
        }

        fn fluid_shape(&mut self, state: FluidState, pos: BlockPos) -> io::Result<VoxelShape> {
            self.lookups.fetch_add(1, Ordering::Relaxed);
            self.inner.fluid_shape(state, pos)
        }
    }

    #[test]
    fn fluid_clip_matrix_matches_vanilla_modes_shapes_and_ties() {
        let facts_json = br#"{
            "defaults": {
                "minecraft:air": 0,
                "minecraft:stone": 1,
                "minecraft:water": 2,
                "minecraft:lava": 5,
                "minecraft:oak_slab": 7
            },
            "states": [
                ["air", true, false, "", "minecraft:air"],
                ["stone", false, false, "", "minecraft:stone"],
                ["water0", false, false, "", {"id": "minecraft:water", "properties": {"level": "0"}}],
                ["water4", false, false, "", {"id": "minecraft:water", "properties": {"level": "4"}}],
                ["water8", false, false, "", {"id": "minecraft:water", "properties": {"level": "8"}}],
                ["lava0", false, false, "", {"id": "minecraft:lava", "properties": {"level": "0"}}],
                ["lava4", false, false, "", {"id": "minecraft:lava", "properties": {"level": "4"}}],
                ["slab_bot", false, false, "", {"id": "minecraft:oak_slab", "properties": {"type": "bottom", "waterlogged": "true"}}],
                ["slab_top", false, false, "", {"id": "minecraft:oak_slab", "properties": {"type": "top", "waterlogged": "true"}}]
            ]
        }"#;
        let registry = BlockRegistry::from_facts_json(facts_json.as_slice()).unwrap();
        let fluid_table = FluidStateTable::new(&registry).unwrap();
        let (
            air,
            stone,
            water_src,
            water_flow,
            water_fall,
            lava_src,
            lava_flow,
            slab_bot,
            slab_top,
        ) = (
            BlockStateId(0),
            BlockStateId(1),
            BlockStateId(2),
            BlockStateId(3),
            BlockStateId(4),
            BlockStateId(5),
            BlockStateId(6),
            BlockStateId(7),
            BlockStateId(8),
        );
        let shapes = vec![
            VoxelShape::empty(),
            VoxelShape::block(),
            VoxelShape::empty(),
            VoxelShape::empty(),
            VoxelShape::empty(),
            VoxelShape::empty(),
            VoxelShape::empty(),
            VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap(),
            VoxelShape::from_box(Aabb::new(
                Vec3::new(0.0, 0.5, 0.0),
                Vec3::new(1.0, 1.0, 1.0),
            ))
            .unwrap(),
        ];

        let items: HashSet<String> = [
            "minecraft:water".to_owned(),
            "minecraft:flowing_water".to_owned(),
        ]
        .into_iter()
        .collect();
        let mut water_includes_lava = items.clone();
        water_includes_lava.insert("minecraft:lava".to_owned());

        let mut world = World::new(air, 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));

        let clip = |world: &World,
                    tag: &HashSet<String>,
                    from: Vec3,
                    to: Vec3,
                    mode: RayFluidMode|
         -> std::result::Result<RayResult, RayError<io::Error>> {
            let mut rays = MiniRayWorld {
                world,
                shapes: shapes.clone(),
            };
            let cache = Mutex::new(FluidShapeCache::default());
            clip_world_with_fluids(
                &mut rays,
                from,
                to,
                RayBlockMode::Outline,
                mode,
                usize::MAX,
                || FluidClip {
                    world,
                    fluids: &fluid_table,
                    water_tag: Some(tag),
                    shapes: &cache,
                },
            )
        };

        // 1. Matrix of fluid states x RayFluidMode (downward ray into y=64).
        let cases: &[(BlockStateId, [bool; 4], f64)] = &[
            // (state, [None, SourceOnly, Any, Water], expected hit y from above)
            (water_src, [false, true, true, true], 64.0 + 8.0 / 9.0),
            (water_flow, [false, false, true, true], 64.0 + 4.0 / 9.0),
            (water_fall, [false, false, true, true], 64.0 + 8.0 / 9.0),
            (lava_src, [false, true, true, false], 64.0 + 8.0 / 9.0),
            (lava_flow, [false, false, true, false], 64.0 + 4.0 / 9.0),
        ];
        let modes = [
            RayFluidMode::None,
            RayFluidMode::SourceOnly,
            RayFluidMode::Any,
            RayFluidMode::Water,
        ];
        let oracle = std::env::var("HORIZON_FLUID_HITS").ok();
        let mut expected = oracle.as_deref().map(|s| s.split(','));
        for &(block, hits, expected_y) in cases {
            world.set(1, 64, 1, block).unwrap();
            for (mode, &should_hit) in modes.iter().zip(hits.iter()) {
                let res = clip(
                    &world,
                    &items,
                    Vec3::new(1.5, 65.5, 1.5),
                    Vec3::new(1.5, 63.5, 1.5),
                    *mode,
                )
                .unwrap();
                assert_eq!(!res.miss, should_hit, "block={block:?} mode={mode:?}");
                if let Some(hits) = &mut expected {
                    let hit = hits.next().unwrap();
                    assert_eq!(res.miss, hit == "miss");
                    if !res.miss {
                        assert!((res.hit.location.y - hit.parse::<f64>().unwrap()).abs() < 1e-7);
                    }
                }
                if should_hit {
                    assert_eq!(res.hit.block, BlockPos::new(1, 64, 1));
                    assert_eq!(res.hit.direction, Direction::Up);
                    assert!(
                        (res.hit.location.y - expected_y).abs() < 1e-5,
                        "block={block:?} mode={mode:?} got {} want {expected_y}",
                        res.hit.location.y
                    );
                }
            }
        }

        // 2. Custom `minecraft:water` fluid tag containing lava stops a `Water` ray.
        world.set(1, 64, 1, lava_src).unwrap();
        let tagged_lava = clip(
            &world,
            &water_includes_lava,
            Vec3::new(1.5, 65.5, 1.5),
            Vec3::new(1.5, 63.5, 1.5),
            RayFluidMode::Water,
        )
        .unwrap();
        assert!(!tagged_lava.miss);
        assert_eq!(tagged_lava.hit.block, BlockPos::new(1, 64, 1));

        // 3. Waterlogged slabs: bottom slab exposes water surface above (8/9) while top slab
        //    has its solid top at 1.0 (block wins over water below); horizontal tie at x=1.0
        //    is won by the solid block (`solid_distance <= liquid_distance`).
        world.set(1, 64, 1, slab_bot).unwrap();
        let hit_water_over_slab = clip(
            &world,
            &items,
            Vec3::new(1.5, 65.5, 1.5),
            Vec3::new(1.5, 64.0, 1.5),
            RayFluidMode::SourceOnly,
        )
        .unwrap();
        assert!(!hit_water_over_slab.miss);
        assert!((hit_water_over_slab.hit.location.y - (64.0 + 8.0 / 9.0)).abs() < 1e-5);

        let hit_slab_only = clip(
            &world,
            &items,
            Vec3::new(1.5, 65.5, 1.5),
            Vec3::new(1.5, 64.0, 1.5),
            RayFluidMode::None,
        )
        .unwrap();
        assert!(!hit_slab_only.miss);
        assert!((hit_slab_only.hit.location.y - 64.5).abs() < 1e-5);

        // Tie at x=1.0, y=64.25: both bottom slab and its water hit at x=1.0; solid wins.
        let tie_hit = clip(
            &world,
            &items,
            Vec3::new(0.5, 64.25, 1.5),
            Vec3::new(1.5, 64.25, 1.5),
            RayFluidMode::Any,
        )
        .unwrap();
        assert!(!tie_hit.miss);
        assert_eq!(tie_hit.hit.direction, Direction::West);
        assert!((tie_hit.hit.location.x - 1.0).abs() < 1e-6);

        // Waterlogged top slab: ray from below hits water at y=64.0 (before slab at 64.5);
        // ray from above hits solid top at y=65.0 (ahead of water at 64 + 8/9).
        world.set(1, 64, 1, slab_top).unwrap();
        let from_below = clip(
            &world,
            &items,
            Vec3::new(1.5, 63.5, 1.5),
            Vec3::new(1.5, 65.5, 1.5),
            RayFluidMode::Water,
        )
        .unwrap();
        assert!(!from_below.miss);
        assert_eq!(from_below.hit.direction, Direction::Down);
        assert!((from_below.hit.location.y - 64.0).abs() < 1e-6);

        let from_above = clip(
            &world,
            &items,
            Vec3::new(1.5, 65.5, 1.5),
            Vec3::new(1.5, 63.5, 1.5),
            RayFluidMode::Water,
        )
        .unwrap();
        assert!(!from_above.miss);
        assert_eq!(from_above.hit.direction, Direction::Up);
        assert!((from_above.hit.location.y - 65.0).abs() < 1e-6);

        // 4. Neighbour-dependent height: water under water has full height 1.0.
        world.set(1, 64, 1, water_src).unwrap();
        world.set(1, 65, 1, water_src).unwrap();
        let full_height = clip(
            &world,
            &items,
            Vec3::new(0.5, 64.95, 1.5),
            Vec3::new(1.5, 64.95, 1.5),
            RayFluidMode::Water,
        )
        .unwrap();
        assert!(!full_height.miss);
        assert_eq!(full_height.hit.block, BlockPos::new(1, 64, 1));
        assert_eq!(full_height.hit.direction, Direction::West);

        // Starting inside fluid sets `inside`.
        let inside = clip(
            &world,
            &items,
            Vec3::new(1.5, 64.5, 1.5),
            Vec3::new(1.5, 64.2, 1.5),
            RayFluidMode::Any,
        )
        .unwrap();
        assert!(!inside.miss);
        assert!(inside.hit.inside);

        // 5. Block in front of fluid vs block behind fluid.
        world.set(1, 65, 1, air).unwrap();
        world.set(2, 64, 1, water_src).unwrap();
        world.set(1, 64, 1, stone).unwrap();
        let front = clip(
            &world,
            &items,
            Vec3::new(0.5, 64.5, 1.5),
            Vec3::new(3.5, 64.5, 1.5),
            RayFluidMode::Any,
        )
        .unwrap();
        assert_eq!(front.hit.block, BlockPos::new(1, 64, 1));

        world.set(1, 64, 1, water_src).unwrap();
        world.set(2, 64, 1, stone).unwrap();
        let fluid_first = clip(
            &world,
            &items,
            Vec3::new(0.5, 64.5, 1.5),
            Vec3::new(3.5, 64.5, 1.5),
            RayFluidMode::Any,
        )
        .unwrap();
        assert_eq!(fluid_first.hit.block, BlockPos::new(1, 64, 1));
        let skip_fluid = clip(
            &world,
            &items,
            Vec3::new(0.5, 64.5, 1.5),
            Vec3::new(3.5, 64.5, 1.5),
            RayFluidMode::None,
        )
        .unwrap();
        assert_eq!(skip_fluid.hit.block, BlockPos::new(2, 64, 1));

        // 6. Zero fluid provider builds and zero fluid lookups on RayFluidMode::None.
        let builds = AtomicUsize::new(0);
        let lookups = AtomicUsize::new(0);
        let mut rays = MiniRayWorld {
            world: &world,
            shapes: shapes.clone(),
        };
        let cache = Mutex::new(FluidShapeCache::default());
        let none_res = clip_world_with_fluids(
            &mut rays,
            Vec3::new(0.5, 64.5, 1.5),
            Vec3::new(3.5, 64.5, 1.5),
            RayBlockMode::Outline,
            RayFluidMode::None,
            usize::MAX,
            || {
                builds.fetch_add(1, Ordering::Relaxed);
                CountingFluids {
                    inner: FluidClip {
                        world: &world,
                        fluids: &fluid_table,
                        water_tag: Some(&items),
                        shapes: &cache,
                    },
                    lookups: &lookups,
                }
            },
        )
        .unwrap();
        assert_eq!(none_res.hit.block, BlockPos::new(2, 64, 1));
        assert_eq!(builds.load(Ordering::Relaxed), 0);
        assert_eq!(lookups.load(Ordering::Relaxed), 0);

        // Tag availability affects only WATER, not intrinsic source/empty predicates.
        for (mode, x) in [
            (RayFluidMode::Any, 1),
            (RayFluidMode::SourceOnly, 1),
            (RayFluidMode::Water, 2),
        ] {
            let no_tags = clip_world_with_fluids(
                &mut rays,
                Vec3::new(0.5, 64.5, 1.5),
                Vec3::new(3.5, 64.5, 1.5),
                RayBlockMode::Outline,
                mode,
                usize::MAX,
                || FluidClip {
                    world: &world,
                    fluids: &fluid_table,
                    water_tag: None,
                    shapes: &cache,
                },
            )
            .unwrap();
            assert_eq!(no_tags.hit.block, BlockPos::new(x, 64, 1));
        }

        // 7. Unloaded chunk and NaN refusal without loading chunks.
        let chunks_before = world.chunks.len();
        assert!(
            clip(
                &world,
                &items,
                Vec3::new(15.5, 64.5, 1.5),
                Vec3::new(17.5, 64.5, 1.5),
                RayFluidMode::Any,
            )
            .is_err()
        );
        assert!(
            clip(
                &world,
                &items,
                Vec3::new(f64::NAN, 64.5, 1.5),
                Vec3::new(1.5, 64.5, 1.5),
                RayFluidMode::Any,
            )
            .is_err()
        );
        assert_eq!(world.chunks.len(), chunks_before);

        // 8. >4096-cell traversal without a fixed visit limit.
        let mut long_world = World::new(air, 0);
        for cx in 0..=260 {
            long_world
                .chunks
                .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
        }
        long_world.set(4120, 64, 1, water_src).unwrap();
        let long_hit = clip(
            &long_world,
            &items,
            Vec3::new(0.5, 64.5, 1.5),
            Vec3::new(4125.5, 64.5, 1.5),
            RayFluidMode::Water,
        )
        .unwrap();
        assert!(!long_hit.miss);
        assert_eq!(long_hit.hit.block, BlockPos::new(4120, 64, 1));
    }

    #[test]
    fn fluid_rays_forwards_clip_height_above_top_y() {
        struct HeightClampedRayWorld<'a> {
            world: &'a World,
            shapes: Vec<VoxelShape>,
        }

        impl RayWorld for HeightClampedRayWorld<'_> {
            type Error = io::Error;
            type Block = BlockStateId;
            type Fluid = ();

            fn clip_height(&self) -> Option<std::ops::Range<i32>> {
                Some(self.world.bottom_y()..self.world.top_y())
            }

            fn block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
                if !self.world.chunks.contains_key(&(p.x >> 4, p.z >> 4)) {
                    return Err(io::Error::other("ray entered an unloaded column"));
                }
                if !(self.world.bottom_y()..self.world.top_y()).contains(&p.y) {
                    return Ok(self.world.air);
                }
                Ok(self.world.block(p.x, p.y, p.z))
            }

            fn fluid_state(&mut self, _: BlockPos) -> io::Result<()> {
                Ok(())
            }

            fn block_shape(
                &mut self,
                state: BlockStateId,
                _: BlockPos,
                _: RayBlockMode,
            ) -> io::Result<VoxelShape> {
                Ok(self.shapes[state.0 as usize].clone())
            }

            fn interaction_shape(
                &mut self,
                _: BlockStateId,
                _: BlockPos,
            ) -> io::Result<VoxelShape> {
                Ok(VoxelShape::empty())
            }

            fn fluid_is_source(&mut self, _: ()) -> io::Result<bool> {
                Ok(false)
            }

            fn fluid_is_empty(&mut self, _: ()) -> io::Result<bool> {
                Ok(true)
            }

            fn fluid_is_water(&mut self, _: ()) -> io::Result<bool> {
                Ok(false)
            }

            fn fluid_shape(&mut self, _: (), _: BlockPos) -> io::Result<VoxelShape> {
                Ok(VoxelShape::empty())
            }
        }

        let facts_json = br#"{
            "defaults": {
                "minecraft:air": 0,
                "minecraft:water": 1
            },
            "states": [
                ["air", true, false, "", "minecraft:air"],
                ["water0", false, false, "", {"id": "minecraft:water", "properties": {"level": "0"}}]
            ]
        }"#;
        let registry = BlockRegistry::from_facts_json(facts_json.as_slice()).unwrap();
        let fluid_table = FluidStateTable::new(&registry).unwrap();
        let (air, water_src) = (BlockStateId(0), BlockStateId(1));
        let shapes = vec![VoxelShape::empty(), VoxelShape::empty()];
        let cache = Mutex::new(FluidShapeCache::default());

        let mut world = World::new(air, 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let top = world.top_y();
        world.set(1, top - 1, 1, water_src).unwrap();

        let mut rays = HeightClampedRayWorld {
            world: &world,
            shapes,
        };
        let make_fluids = || FluidClip {
            world: &world,
            fluids: &fluid_table,
            water_tag: None,
            shapes: &cache,
        };

        // Horizontal ray above top_y in a loaded column returns a miss, not an error.
        let high_y = f64::from(top) + 10.5;
        let miss = clip_world_with_fluids(
            &mut rays,
            Vec3::new(0.5, high_y, 1.5),
            Vec3::new(3.5, high_y, 1.5),
            RayBlockMode::Outline,
            RayFluidMode::Any,
            usize::MAX,
            make_fluids,
        )
        .unwrap();
        assert!(miss.miss);

        // Downward ray from above top_y skips out-of-height air and hits the top fluid cell.
        let hit = clip_world_with_fluids(
            &mut rays,
            Vec3::new(1.5, high_y, 1.5),
            Vec3::new(1.5, f64::from(top - 2) + 0.5, 1.5),
            RayBlockMode::Outline,
            RayFluidMode::Any,
            usize::MAX,
            make_fluids,
        )
        .unwrap();
        assert!(!hit.miss);
        assert_eq!(hit.hit.block, BlockPos::new(1, top - 1, 1));
        assert_eq!(hit.hit.direction, Direction::Up);
    }
}
