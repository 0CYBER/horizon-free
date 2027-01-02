//! The player's fluid immersion over the resident scene: `Entity.updateFluidInteraction`
//! (water, waterlogged blocks, bubble columns and lava, with their currents), the
//! water-entry splash and the fall resets that hinge on touching water.
use super::*;
use horizon_world::{
    entity_fluid::{
        CurrentTarget, EntityFluidInteraction, FluidInteractionWorld, FluidMembership,
        FluidSections, FluidTagId, ModFluidImmersion,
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
        Self::from_registry(&assets.registry, facts, &assets.blocks_fluid_flow)
    }
    /// Build fluid queries from the same registry, block facts and flow tag as the scene.
    pub fn from_registry(
        registry: &horizon_world::registry::BlockRegistry,
        facts: &crate::blocks::BlockFacts,
        blocks_fluid_flow: &BTreeSet<String>,
    ) -> Result<Self> {
        Ok(Self {
            states: FluidStateTable::new(registry)?,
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
    /// `Player.wasUnderwater`: the sample from before the fluid phase.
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
            interaction: EntityFluidInteraction::default(),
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
    /// `Entity.isEyeInFluid` reads the current fluid interaction.
    pub fn is_eye_in_fluid(&self, tag: FluidTagId) -> bool {
        self.fluids.interaction.is_eye_in_fluid(&FluidTags, tag)
    }
    /// `LocalPlayer.isUnderWater`: `wasUnderwater`, the eye sample `Player.tick`
    /// takes before the base tick.
    pub fn is_under_water(&self) -> bool {
        self.fluids.was_eye_in_water
    }
    /// `Entity.isInLava`.
    pub fn is_in_lava(&self) -> bool {
        !self.fluids.first_tick && self.fluids.interaction.is_in_fluid(&FluidTags, LAVA)
    }
    /// The mod fluid that acts on the player: the player moves in it as in water.
    pub fn mod_fluid(&self) -> Option<ModFluidImmersion> {
        self.fluids.interaction.mod_fluid()
    }
    /// Whether the player is in water or a mod fluid that puts out fire.
    pub fn in_extinguishing_fluid(&self) -> bool {
        self.fluids.was_touching_water || self.mod_fluid().is_some_and(|m| m.rules.can_extinguish)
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
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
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
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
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
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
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
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
    bounds: Aabb,
    mut each: impl FnMut(BlockPos, BubbleColumn),
) {
    let b = bounds.deflate(Vec3::new(
        f64::from(1.0e-5f32),
        f64::from(1.0e-5f32),
        f64::from(1.0e-5f32),
    ));
    let (lo, hi) = (b.min_position(), b.max_position());
    let (lo, hi) = (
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
    // Most boxes are in sections without a bubble column: no cell to read.
    if !crate::block_contact::may_touch(
        world,
        facts,
        lo,
        hi,
        horizon_items::blocks::contact::BUBBLE_COLUMN,
    ) {
        return;
    }
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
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
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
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
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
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
    collision: &horizon_world::block_collision::BlockCollisionRegistry,
    pos: BlockPos,
) -> Option<BubbleColumn> {
    let state = world.block(pos.x, pos.y, pos.z);
    if facts.contact(state) & horizon_items::blocks::contact::BUBBLE_COLUMN == 0 {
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
                let Some(chunk) = self.scene.visible_chunk(cx, cz) else {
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
        let mut allowed =
            is_tagged(fluid, WATER) || fluid.entity_rules().is_some_and(|r| r.can_swim);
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

    /// Whether only water can be swum in here: no hook says otherwise, nor does a mod fluid the
    /// player touches.
    fn swims_in_water_only(&self) -> bool {
        let trackers = self.player.fluids.interaction.trackers();
        trackers.is_empty()
            || !crate::native_client_hooks::can_swim_in_fluid_listened()
                && !trackers.iter().any(|t| t.fluid.entity_rules().is_some())
    }

    pub(super) fn touching_swimmable_fluid(&self) -> bool {
        let fluids = &self.player.fluids;
        let trackers = fluids.interaction.trackers();
        if self.swims_in_water_only() {
            return fluids.was_touching_water;
        }
        trackers.iter().any(|tracker| {
            tracker.height > 0.0
                && (!is_tagged(tracker.fluid, WATER) || fluids.was_touching_water)
                && self.can_swim_in(tracker.fluid)
        })
    }

    pub(super) fn swim_sprint_conditions(&self, in_water: bool) -> crate::sprint::Conditions {
        let was_under_water = self
            .player
            .fluids
            .previous_swimmable_eye
            .unwrap_or_else(|| self.player.is_under_water());
        let swimmable_eye = self
            .sample_swimmable_eyes(false)
            .unwrap_or_else(|| self.player.is_eye_in_fluid(WATER));
        self.player
            .sprint_conditions_for_swim(in_water, was_under_water, swimmable_eye)
    }

    fn feet_fluid(&self) -> FluidKind {
        self.fluid_at(BlockPos::containing(self.player.position))
            .kind()
    }

    fn sample_swimmable_eyes(&self, starting: bool) -> Option<bool> {
        let trackers = self.player.fluids.interaction.trackers();
        if self.swims_in_water_only() {
            return None;
        }
        let feet = starting.then(|| self.feet_fluid());
        Some(trackers.iter().any(|tracker| {
            tracker.eyes_inside
                && self.can_swim_in(tracker.fluid)
                && feet.is_none_or(|feet| feet.same_family(tracker.fluid))
        }))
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

    /// `Player.updateIsUnderwater` precedes `Entity.baseTick`. Swimming uses
    /// the new eye sample from `updateFluidInteraction` in the same tick.
    pub fn fluid_base_tick(&mut self) -> Result<()> {
        if self.is_dry_air_fast() {
            self.player.fluids.previous_swimmable_eye = None;
            return Ok(());
        }
        self.player.fluids.was_eye_in_water = self.player.is_eye_in_fluid(WATER);
        self.player.fluids.previous_swimmable_eye = self.sample_swimmable_eyes(false);
        self.update_fluids()?;
        // `Player.updateSwimming`'s flying guard over `Entity.updateSwimming`,
        // whose both branches need `!isPassenger()`: a rider keeps no swim, so
        // the server's copy of a guest who boards a boat while swimming is not
        // left in the swimming box (eye 0.4) in the seat, at the waterline,
        // where the boat drowned and suffocated them (#4427).
        let wants_swim = !self.player.flying && !self.player.is_passenger && self.player.sprinting;
        self.player.swimming = wants_swim
            && if self.player.swimming {
                self.touching_swimmable_fluid()
            } else {
                self.sample_swimmable_eyes(true).unwrap_or_else(|| {
                    self.player.is_eye_in_fluid(WATER) && is_tagged(self.feet_fluid(), WATER)
                })
            };
        self.tick_remaining_fire()?;
        // No fall halving here any more: since 26.4 the fall update scales
        // the whole fall by the lava multiplier (0.5) after adding the drop.
        self.player.fluids.first_tick = false;
        Ok(())
    }
    /// `Entity.updateFluidInteraction`: immersion heights, splashes on water
    /// entry, then the currents push. The touching-water flag other motion
    /// code reads is the interaction's water answer after the update.
    pub fn update_fluids(&mut self) -> Result<bool> {
        let mut interaction = std::mem::take(&mut self.player.fluids.interaction);
        let result = entity_fluid_tick::update(&mut interaction, self, 1_000_000);
        let in_water = interaction.is_in_fluid(self, WATER);
        self.player.fluids.interaction = interaction;
        let changed = result.map_err(|e| e.to_string())?;
        self.player.fluids.was_touching_water = in_water;
        Ok(changed)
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
        Ok(self.scene.visible_chunk(x, z).map(|_| ()))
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
    fn flow_scale(&mut self, fluid: FluidKind) -> Result<f64> {
        Ok(match fluid {
            FluidKind::Water | FluidKind::FlowingWater => 0.014,
            FluidKind::Lava | FluidKind::FlowingLava => {
                if self.player.fluids.fast_lava {
                    0.007
                } else {
                    0.0023333333333333335
                }
            }
            fluid => fluid.mod_flow_scale(),
        })
    }
}
impl EntityFluidTickWorld for MotionWorld<'_, '_, '_> {
    /// `Player.isPushedByFluid`: not while flying.
    fn is_pushed_by_fluid(&mut self) -> Result<bool> {
        Ok(!self.player.flying)
    }
    fn first_tick(&self) -> bool {
        self.player.fluids.first_tick
    }
    fn water_splash(&mut self, fluid_pos: Option<BlockPos>) -> Result<()> {
        // `Player.doWaterSplashEffect`: spectators skip the effect (and its random draws).
        if self.player.spectator {
            return Ok(());
        }
        water_splash::water_splash(self, 1_000_000, fluid_pos).map_err(|e| e.to_string())?;
        Ok(())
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
    /// `Entity.doWaterSplashEffect` (26.4): the fluid height at the water
    /// tracker's position, or at the player's block position without one.
    fn splash_y(&mut self, fluid_pos: Option<BlockPos>) -> Result<f32> {
        let pos = fluid_pos.unwrap_or_else(|| BlockPos::containing(self.player.position));
        let state = self.fluid_at(pos);
        let height = state.height_at(self, [pos.x, pos.y, pos.z])?;
        Ok(((pos.y as f32) as f64).floor() as i32 as f32 + height)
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
            || !self.world.loaded(position[0], position[2])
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
mod fluid_clip_tests;
