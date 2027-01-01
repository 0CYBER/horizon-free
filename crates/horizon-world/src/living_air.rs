//! LivingEntity walking, climbing and airborne velocity integration.
use crate::move_gate::MoveGate;
use horizon_core::{
    geometry::{Vec3, trig},
    position::BlockPos,
};

pub trait LivingAirWorld {
    type Error;
    fn movement_support_position(&mut self) -> Result<BlockPos, Self::Error>;
    fn on_ground(&mut self) -> Result<bool, Self::Error>;
    fn block_friction(&mut self, position: BlockPos) -> Result<f32, Self::Error>;
    fn friction_modifier(&mut self) -> Result<f64, Self::Error>;
    fn speed(&mut self) -> Result<f32, Self::Error>;
    /// Includes entity-type overrides (notably Player).
    fn flying_speed(&mut self) -> Result<f32, Self::Error>;
    fn yaw(&mut self) -> Result<f32, Self::Error>;
    /// A client connected to an older server can use that release's yaw quantization.
    fn input_rotation(&mut self) -> Result<(f32, f32), Self::Error> {
        Ok(trig::sin_cos(f64::from(self.yaw()? * trig::DEG_TO_RAD)))
    }
    fn velocity(&self) -> Vec3;
    fn set_velocity(&mut self, velocity: Vec3) -> Result<(), Self::Error>;
    fn on_climbable(&mut self) -> Result<bool, Self::Error>;
    fn reset_fall_distance(&mut self) -> Result<(), Self::Error>;
    fn in_scaffolding(&mut self) -> Result<bool, Self::Error>;
    fn suppressing_ladder_slide(&mut self) -> Result<bool, Self::Error>;
    fn is_player_class(&self) -> bool;
    /// Bind to Entity.move(SELF, movement), including collision and landing.
    /// The `gate` is the invocation's move gate (arismoko/horizon#2414): the caller received
    /// it armed with the decision, and the mover applies what it decided.
    fn move_self(&mut self, gate: &mut MoveGate, movement: Vec3) -> Result<(), Self::Error>;
    fn horizontal_collision(&self) -> bool;
    fn jumping(&self) -> bool;
    fn was_in_powder_snow(&self) -> bool;
    fn can_walk_powder_snow(&mut self) -> Result<bool, Self::Error>;
    fn levitation_amplifier(&mut self) -> Result<Option<i32>, Self::Error>;
    fn is_client_side(&mut self) -> Result<bool, Self::Error>;
    fn has_chunk_at(&mut self, position: BlockPos) -> Result<bool, Self::Error>;
    fn effective_gravity(&mut self) -> Result<f64, Self::Error>;
    /// A different acceleration for this step, after the move and before
    /// drag. None keeps the scalar gravity applied by LivingEntity.travelInAir.
    fn redirected_gravity(&self, _gravity: f64) -> Option<Vec3> {
        None
    }
    fn y(&self) -> f64;
    fn minimum_y(&mut self) -> Result<i32, Self::Error>;
    fn discard_friction(&mut self) -> Result<bool, Self::Error>;
    fn air_drag_modifier(&mut self) -> Result<f64, Self::Error>;
    fn omnidirectional_air_mover(&mut self) -> Result<bool, Self::Error>;
    /// The numbers `LivingEntity.handleOnClimbable` and
    /// `handleRelativeFrictionAndCalculateMovement` use on a climbable block. Vanilla's by
    /// default; the player's impl is `#[replaceable]` so a native mod can change them.
    fn climb_motion(&mut self) -> Result<ClimbMotion, Self::Error> {
        Ok(ClimbMotion::VANILLA)
    }
}

/// What a climbable block does to the velocity of an entity in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClimbMotion {
    /// Horizontal speed limit (vanilla 0.15); infinite means no clamp.
    pub horizontal_limit: f64,
    /// Fastest descent, as a positive speed (vanilla 0.15).
    pub max_fall_speed: f64,
    /// Upward speed while jumping or pushing into a wall (vanilla 0.2).
    pub climb_up_speed: f64,
    /// Whether a horizontal collision alone climbs up (vanilla true; false needs `jumping`).
    pub climb_on_collision: bool,
}

impl ClimbMotion {
    pub const VANILLA: Self = Self {
        horizontal_limit: 0.15f32 as f64,
        max_fall_speed: 0.15f32 as f64,
        climb_up_speed: 0.2,
        climb_on_collision: true,
    };
}

pub fn modified_friction(friction: f32, modifier: f32) -> f32 {
    (1.0 - (1.0 - friction) * modifier).clamp(0.0, 1.0)
}
/// Entity.getInputVector: normalize only above unit length, then rotate using
/// the native float-angle sine table. Tiny input returns canonical positive zero.
pub fn input_vector(input: Vec3, speed: f32, yaw: f32) -> Vec3 {
    input_vector_with_rotation(
        input,
        speed,
        trig::sin_cos(f64::from(yaw * trig::DEG_TO_RAD)),
    )
}

/// `Entity.getInputVector` with the yaw's (sine, cosine) supplied by the mover.
pub fn input_vector_with_rotation(input: Vec3, speed: f32, (sin, cos): (f32, f32)) -> Vec3 {
    let length = input.length_squared();
    if length < 1.0e-7 {
        return Vec3::ZERO;
    }
    let input = if length > 1.0 {
        input.normalize()
    } else {
        input
    };
    let input = input.scale(f64::from(speed));
    let (sin, cos) = (f64::from(sin), f64::from(cos));
    Vec3::new(
        input.x * cos - input.z * sin,
        input.y,
        input.z * cos + input.x * sin,
    )
}
pub fn move_relative<W: LivingAirWorld>(
    world: &mut W,
    input: Vec3,
    speed: f32,
) -> Result<(), W::Error> {
    let input = input_vector_with_rotation(input, speed, world.input_rotation()?);
    // 26.4 `Entity.addDeltaMovement` drops a non-finite delta entirely.
    if input.is_finite() {
        let old = world.velocity();
        world.set_velocity(Vec3::new(old.x + input.x, old.y + input.y, old.z + input.z))?;
    }
    Ok(())
}
pub fn handle_on_climbable<W: LivingAirWorld>(
    world: &mut W,
    velocity: Vec3,
) -> Result<Vec3, W::Error> {
    let motion = world.climb_motion()?;
    handle_on_climbable_with(world, velocity, &motion)
}
fn handle_on_climbable_with<W: LivingAirWorld>(
    world: &mut W,
    mut velocity: Vec3,
    motion: &ClimbMotion,
) -> Result<Vec3, W::Error> {
    if world.on_climbable()? {
        world.reset_fall_distance()?;
        let limit = motion.horizontal_limit;
        velocity.x = velocity.x.clamp(-limit, limit);
        velocity.z = velocity.z.clamp(-limit, limit);
        // Math.max must propagate NaN.
        if !velocity.y.is_nan() {
            velocity.y = velocity.y.max(-motion.max_fall_speed);
        }
        if velocity.y < 0.0
            && !world.in_scaffolding()?
            && world.suppressing_ladder_slide()?
            && world.is_player_class()
        {
            velocity.y = 0.0;
        }
    }
    Ok(velocity)
}
pub fn friction_influenced_speed<W: LivingAirWorld>(
    world: &mut W,
    friction: f32,
) -> Result<f32, W::Error> {
    if world.on_ground()? {
        let speed = world.speed()?;
        if f64::from(friction) > 0.6 {
            Ok(speed * (0.21600002f32 / (friction * friction * friction)))
        } else {
            Ok(speed)
        }
    } else {
        world.flying_speed()
    }
}
pub fn relative_friction_movement<W: LivingAirWorld>(
    world: &mut W,
    gate: &mut MoveGate,
    input: Vec3,
    friction: f32,
) -> Result<Vec3, W::Error> {
    let speed = friction_influenced_speed(world, friction)?;
    move_relative(world, input, speed)?;
    let motion = world.climb_motion()?;
    let velocity = handle_on_climbable_with(world, world.velocity(), &motion)?;
    world.set_velocity(velocity)?;
    world.move_self(gate, world.velocity())?;
    let mut velocity = world.velocity();
    if world.horizontal_collision() || world.jumping() {
        if world.on_climbable()? {
            if (motion.climb_on_collision && world.horizontal_collision()) || world.jumping() {
                velocity.y = motion.climb_up_speed;
            }
        } else if world.was_in_powder_snow() && world.can_walk_powder_snow()? {
            // Powder snow lifts like vanilla; the climbing numbers are for climbable blocks only.
            velocity.y = ClimbMotion::VANILLA.climb_up_speed;
        }
    }
    Ok(velocity)
}
/// `LivingEntity.travelInAir` reads ground friction before movement and
/// drag and gravity afterwards, preserving any changes made during the move.
pub fn travel_in_air<W: LivingAirWorld>(
    world: &mut W,
    gate: &mut MoveGate,
    input: Vec3,
) -> Result<(), W::Error> {
    let support = world.movement_support_position()?;
    let friction = if world.on_ground()? {
        let friction = world.block_friction(support)?;
        modified_friction(friction, world.friction_modifier()? as f32)
    } else {
        1.0
    };
    let mut velocity = relative_friction_movement(world, gate, input, friction)?;
    if let Some(amplifier) = world.levitation_amplifier()? {
        velocity.y += (0.05 * f64::from(amplifier.wrapping_add(1)) - velocity.y) * 0.2;
    } else if !world.is_client_side()? || world.has_chunk_at(support)? {
        let gravity = world.effective_gravity()?;
        if let Some(delta) = world.redirected_gravity(gravity) {
            velocity = velocity.add_vector(delta);
        } else {
            velocity.y -= gravity;
        }
    } else {
        let y = world.y();
        velocity.y = if y > f64::from(world.minimum_y()?) {
            -0.1
        } else {
            0.0
        };
    }
    if !world.discard_friction()? {
        let modifier = world.air_drag_modifier()? as f32;
        let drag = modified_friction(0.91, modifier);
        let horizontal = friction * drag;
        let vertical = if world.omnidirectional_air_mover()? {
            drag
        } else {
            modified_friction(0.98, modifier)
        };
        velocity = Vec3::new(
            velocity.x * f64::from(horizontal),
            velocity.y * f64::from(vertical),
            velocity.z * f64::from(horizontal),
        );
    }
    world.set_velocity(velocity)
}

#[cfg(test)]
mod climb_tests {
    use super::*;

    struct Climber {
        velocity: Vec3,
        climbable: bool,
        collided: bool,
        jumping: bool,
        powder: bool,
        motion: ClimbMotion,
    }

    impl Climber {
        fn new(motion: ClimbMotion) -> Self {
            Self {
                velocity: Vec3::new(0.0, 0.0, 0.0),
                climbable: true,
                collided: false,
                jumping: false,
                powder: false,
                motion,
            }
        }
    }

    impl LivingAirWorld for Climber {
        type Error = ();
        fn movement_support_position(&mut self) -> Result<BlockPos, ()> {
            Ok(BlockPos::new(0, 0, 0))
        }
        fn on_ground(&mut self) -> Result<bool, ()> {
            Ok(false)
        }
        fn block_friction(&mut self, _: BlockPos) -> Result<f32, ()> {
            Ok(0.6)
        }
        fn friction_modifier(&mut self) -> Result<f64, ()> {
            Ok(1.0)
        }
        fn speed(&mut self) -> Result<f32, ()> {
            Ok(0.1)
        }
        fn flying_speed(&mut self) -> Result<f32, ()> {
            Ok(0.02)
        }
        fn yaw(&mut self) -> Result<f32, ()> {
            Ok(0.0)
        }
        fn velocity(&self) -> Vec3 {
            self.velocity
        }
        fn set_velocity(&mut self, velocity: Vec3) -> Result<(), ()> {
            self.velocity = velocity;
            Ok(())
        }
        fn on_climbable(&mut self) -> Result<bool, ()> {
            Ok(self.climbable)
        }
        fn reset_fall_distance(&mut self) -> Result<(), ()> {
            Ok(())
        }
        fn in_scaffolding(&mut self) -> Result<bool, ()> {
            Ok(false)
        }
        fn suppressing_ladder_slide(&mut self) -> Result<bool, ()> {
            Ok(false)
        }
        fn is_player_class(&self) -> bool {
            true
        }
        fn move_self(&mut self, _: &mut MoveGate, _: Vec3) -> Result<(), ()> {
            Ok(())
        }
        fn horizontal_collision(&self) -> bool {
            self.collided
        }
        fn jumping(&self) -> bool {
            self.jumping
        }
        fn was_in_powder_snow(&self) -> bool {
            self.powder
        }
        fn can_walk_powder_snow(&mut self) -> Result<bool, ()> {
            Ok(true)
        }
        fn levitation_amplifier(&mut self) -> Result<Option<i32>, ()> {
            Ok(None)
        }
        fn is_client_side(&mut self) -> Result<bool, ()> {
            Ok(false)
        }
        fn has_chunk_at(&mut self, _: BlockPos) -> Result<bool, ()> {
            Ok(true)
        }
        fn effective_gravity(&mut self) -> Result<f64, ()> {
            Ok(0.08)
        }
        fn y(&self) -> f64 {
            0.0
        }
        fn minimum_y(&mut self) -> Result<i32, ()> {
            Ok(-64)
        }
        fn discard_friction(&mut self) -> Result<bool, ()> {
            Ok(false)
        }
        fn air_drag_modifier(&mut self) -> Result<f64, ()> {
            Ok(1.0)
        }
        fn omnidirectional_air_mover(&mut self) -> Result<bool, ()> {
            Ok(false)
        }
        fn climb_motion(&mut self) -> Result<ClimbMotion, ()> {
            Ok(self.motion)
        }
    }

    fn lift(world: &mut Climber) -> f64 {
        relative_friction_movement(
            world,
            &mut MoveGate::default(),
            Vec3::new(0.0, 0.0, 0.0),
            0.6,
        )
        .unwrap()
        .y
    }

    #[test]
    fn a_replaced_climb_motion_changes_the_clamps_and_the_climb_speed() {
        let motion = ClimbMotion {
            horizontal_limit: 0.5,
            max_fall_speed: 1.0,
            climb_up_speed: 0.4,
            climb_on_collision: false,
        };
        let mut world = Climber::new(motion);
        let v = handle_on_climbable(&mut world, Vec3::new(0.3, -0.8, -0.7)).unwrap();
        assert_eq!((v.x, v.y, v.z), (0.3, -0.8, -0.5));
        let vanilla = handle_on_climbable(
            &mut Climber::new(ClimbMotion::VANILLA),
            Vec3::new(0.3, -0.8, -0.7),
        )
        .unwrap();
        assert_eq!(vanilla.x, f64::from(0.15f32));
        assert_eq!(vanilla.y, -f64::from(0.15f32));
        // Pushing into a wall alone no longer climbs; jumping climbs at the replaced speed.
        world.collided = true;
        assert_eq!(lift(&mut world), 0.0);
        world.jumping = true;
        assert_eq!(lift(&mut world), 0.4);
    }

    #[test]
    fn powder_snow_lift_ignores_the_climb_motion() {
        let motion = ClimbMotion {
            climb_up_speed: 0.0,
            climb_on_collision: false,
            ..ClimbMotion::VANILLA
        };
        let mut world = Climber::new(motion);
        world.climbable = false;
        world.powder = true;
        world.jumping = true;
        assert_eq!(lift(&mut world), 0.2);
    }
}
