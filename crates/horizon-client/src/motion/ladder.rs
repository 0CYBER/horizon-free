//! `LivingEntity.onClimbable` for the player: the block it stands in, and the mods' say on whether
//! that block is a ladder (`native_is_ladder`, in `motion`) and on whether the block under an open
//! trapdoor makes it one (`native_makes_open_trapdoor_above_climbable`).
use super::*;
use horizon_world::living_air::ClimbMotion;

/// Whether an open trapdoor above a block climbs like a ladder
/// (`IBlockExtension.makesOpenTrapdoorAboveClimbable`, which `LivingEntity.onClimbable` asks of
/// the block under the open trapdoor an entity stands in) is being decided. `state` is that
/// block's state at `pos` and `trapdoor` the trapdoor's state; `climbable` starts with vanilla's
/// answer, a `minecraft:ladder` facing the trapdoor's way, and the block's parts may change it.
/// Fires on replayed ticks too, so a listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_makes_open_trapdoor_above_climbable(
    context: &LoopContext,
    state: BlockStateId,
    pos: BlockPos,
    trapdoor: BlockStateId,
    climbable: &mut bool,
) {
    crate::native_client_hooks::makes_open_trapdoor_above_climbable(
        context, state, pos, trapdoor, climbable,
    );
}

impl ClimbingWorld for MotionWorld<'_, '_, '_> {
    type Error = std::convert::Infallible;
    fn is_spectator(&mut self) -> std::result::Result<bool, Self::Error> {
        Ok(self.player.spectator)
    }
    fn block_position(&mut self) -> std::result::Result<BlockPos, Self::Error> {
        Ok(BlockPos::containing(self.player.position))
    }
    fn in_block_state(&mut self) -> std::result::Result<BlockStateId, Self::Error> {
        Ok(self.block(BlockPos::containing(self.player.position)))
    }
    fn is_fall_flying(&mut self) -> std::result::Result<bool, Self::Error> {
        Ok(self.player.fall_flying)
    }
    fn block_state(
        &mut self,
        position: BlockPos,
    ) -> std::result::Result<BlockStateId, Self::Error> {
        Ok(self.block(position))
    }
    fn set_last_climbable_position(&mut self, position: BlockPos) {
        self.player.last_climbable = Some(position);
    }
    fn adjust_ladder(&mut self, position: BlockPos, state: BlockStateId, tagged: bool) -> bool {
        let mut ladder = tagged
            || self
                .collision_binding
                .cached_shapes()
                .is_scaffolding_collision(state);
        native_is_ladder(
            self.loop_context,
            self.player.entity_id as u32,
            position,
            state,
            &mut ladder,
        );
        ladder
    }
    fn adjust_trapdoor_ladder(
        &mut self,
        position: BlockPos,
        state: BlockStateId,
        trapdoor: BlockStateId,
        ladder: bool,
    ) -> bool {
        let mut climbable = ladder;
        native_makes_open_trapdoor_above_climbable(
            self.loop_context,
            state,
            position,
            trapdoor,
            &mut climbable,
        );
        climbable
    }
}

impl LivingAirWorld for MotionWorld<'_, '_, '_> {
    type Error = Box<dyn std::error::Error>;
    fn movement_support_position(&mut self) -> Result<BlockPos> {
        self.support(movement_support::MOVEMENT_SUPPORT_OFFSET)
    }
    fn on_ground(&mut self) -> Result<bool> {
        Ok(self.player.ground.on_ground)
    }
    fn block_friction(&mut self, p: BlockPos) -> Result<f32> {
        let state = self.block(p);
        let mut friction = self.resources.blocks.get(state)?.coefficients.friction;
        let (context, id) = (self.loop_context, self.player.entity_id as u32);
        native_friction(context, id, "minecraft:player", p, state, &mut friction);
        self.player.slippery = friction > 0.6;
        Ok(friction)
    }
    fn friction_modifier(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:friction_modifier")
    }
    fn speed(&mut self) -> Result<f32> {
        let mut speed = self.player.attribute("minecraft:movement_speed")? as f32;
        let view = crate::health::LiveEntityView::player(self.player, None);
        native_living_speed(
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            &view,
            &mut speed,
        );
        Ok(speed)
    }
    fn flying_speed(&mut self) -> Result<f32> {
        let mut speed = if self.player.flying {
            // Player.getFlyingSpeed: abilities speed, doubled when sprinting.
            self.player.flying_speed * if self.player.sprinting { 2.0 } else { 1.0 }
        } else if self.player.sprinting {
            0.025999999
        } else {
            0.02
        };
        let view = crate::health::LiveEntityView::player(self.player, None);
        native_living_flying_speed(
            self.loop_context,
            self.player.entity_id as u32,
            "minecraft:player",
            &view,
            &mut speed,
        );
        Ok(speed)
    }
    fn yaw(&mut self) -> Result<f32> {
        Ok(self.player.yaw)
    }
    fn input_rotation(&mut self) -> Result<(f32, f32)> {
        Ok(self.player.movement_trig.sin_cos(self.player.yaw))
    }
    fn velocity(&self) -> Vec3 {
        self.player.velocity
    }
    fn set_velocity(&mut self, v: Vec3) -> Result<()> {
        self.player.velocity = v;
        Ok(())
    }
    fn on_climbable(&mut self) -> Result<bool> {
        self.climbable()
    }
    fn reset_fall_distance(&mut self) -> Result<()> {
        self.player.fall_distance = 0.0;
        Ok(())
    }
    fn in_scaffolding(&mut self) -> Result<bool> {
        let state = self.block(BlockPos::containing(self.player.position));
        Ok(
            self.assets.registry.state(state).unwrap().name == "minecraft:scaffolding"
                || self
                    .collision_binding
                    .cached_shapes()
                    .is_scaffolding_collision(state),
        )
    }
    /// Vanilla's climbing numbers, which a native mod may replace (`gameplay_knobs::climb_motion`), or
    /// replace with the player's state in view (`gameplay_knobs::climb_motion_in`).
    fn climb_motion(&mut self) -> Result<ClimbMotion> {
        let p = &self.player;
        let context = crate::gameplay_knobs::ClimbContext {
            pitch: p.pitch,
            velocity_y: p.velocity.y,
            on_ground: p.ground.on_ground,
            shift_key_down: p.shift_key_down,
            forward_impulse: p.applied_input[1],
            strafe_impulse: p.applied_input[0],
            client_side: p.client_side,
        };
        Ok(crate::gameplay_knobs::climb_motion_in(
            ClimbMotion::VANILLA,
            &context,
        ))
    }
    fn suppressing_ladder_slide(&mut self) -> Result<bool> {
        Ok(self.player.shift_key_down && !(self.player.client_side && self.player.flying))
    }
    fn is_player_class(&self) -> bool {
        true
    }
    fn move_self(&mut self, gate: &mut MoveGate, v: Vec3) -> Result<()> {
        MotionWorld::move_self(self, gate, v)
    }
    fn horizontal_collision(&self) -> bool {
        self.player.collision.horizontal
    }
    fn jumping(&self) -> bool {
        self.player.jumping
    }
    fn was_in_powder_snow(&self) -> bool {
        self.player.was_in_powder_snow
    }
    fn can_walk_powder_snow(&mut self) -> Result<bool> {
        let mut can_walk = self.player.leather_boots;
        if let Some(pos) = self.player.powder_snow_contact {
            crate::motion::powder_snow_walkable(
                self.loop_context,
                self.player.entity_id as u32,
                pos,
                &mut can_walk,
            );
        }
        Ok(can_walk)
    }
    fn levitation_amplifier(&mut self) -> Result<Option<i32>> {
        Ok(self.player.status.levitation)
    }
    fn is_client_side(&mut self) -> Result<bool> {
        Ok(self.player.client_side)
    }
    fn has_chunk_at(&mut self, p: BlockPos) -> Result<bool> {
        // `ClientLevel.hasChunk` always returns `true`, so client physics falls
        // under gravity even over unloaded chunks rather than at -0.1 a tick.
        Ok(self.player.client_side || self.scene.chunks.contains_key(&(p.x >> 4, p.z >> 4)))
    }
    fn effective_gravity(&mut self) -> Result<f64> {
        living_motion::effective_gravity(self)
    }
    fn redirected_gravity(&self, gravity: f64) -> Option<Vec3> {
        // Player.travel restores vertical motion during creative flight. A
        // sideways acceleration would escape that restore and steer the flyer.
        let p = &*self.player;
        if p.flying || p.spectator || p.is_passenger {
            return None;
        }
        crate::entity_rules::gravity_override(
            self.loop_context,
            p.entity_id as u32,
            || "minecraft:player",
            p.position,
            gravity,
        )
    }
    fn y(&self) -> f64 {
        self.player.position.y
    }
    fn minimum_y(&mut self) -> Result<i32> {
        Ok(self.scene.shape.min_y)
    }
    fn discard_friction(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn air_drag_modifier(&mut self) -> Result<f64> {
        self.player.attribute("minecraft:air_drag_modifier")
    }
    fn omnidirectional_air_mover(&mut self) -> Result<bool> {
        Ok(false)
    }
}
