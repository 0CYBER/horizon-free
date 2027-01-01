//! `PistonMovingBlockEntity.moveCollidedEntities` and `moveStuckEntities` for
//! the entities the game moves itself: the players and the mobs. A lid's push
//! rides along: the shulker box's (`ShulkerBoxBlockEntity.moveCollidedEntities`,
//! `Entity.move(MoverType.SHULKER_BOX, …)`) and the shulker's
//! (`Shulker.onPeekAmountChange`, `MoverType.SHULKER`) take the one `lid_push`.
//!
//! The geometry is in [`horizon_world::piston_push`]; this file supplies the
//! bodies and applies the movement the way `Entity.move(MoverType.PISTON, …)`
//! does: limited to 0.51 blocks per tick per axis (`Entity.limitPistonMovement`),
//! then run through the block collision scan, so a pushed entity stops at a
//! wall instead of passing through it.
#[path = "piston_push/displace.rs"]
mod displace;
use super::{
    Game,
    entity::{Entity, EntityHandle, with_entity, with_entity_mut},
    minecarts::CartHit,
    move_gate::MoveWho,
};
use horizon_client::block_entity_anim::Shulker;
use horizon_client::collisions::{
    EntityCollisions, PowderSnowSubject, SceneCollisions, no_collision_empty, with_piston_noclip,
};
use horizon_client::mobs::Species;
use horizon_client::motion::MotionWorld;
use horizon_core::geometry::{Aabb, Axis, Direction, ShapeOp, Vec3, border::BorderGeometry};
use horizon_core::position::BlockPos;
use horizon_world::{
    block_collision_scan::BlockCollisionWorld, collision_context::CollisionContext,
    entity_move::MoverType, level::data::PushReaction::IgnoreEntity, level::pistons::MovingPiston,
    move_gate::MoveGate, piston_movement::PistonMovement, piston_push,
    world_movement::EntityMovementWorld,
};

/// What one piston asks for this tick: where it is, its state, and the progress
/// `moveCollidedEntities` runs at (before the tick stores it).
pub(super) type Push = (BlockPos, MovingPiston, f32);

/// `Entity.pistonDeltas` for bodies without their own accumulator. A list
/// slot can change during a tick and a late-assigned entity id may still be
/// zero, so key by join sequence. Guests without a motion body use their connection.
#[derive(Default)]
pub(super) struct PistonDeltas {
    tick: i64,
    moves: std::collections::HashMap<PistonBody, PistonMovement>,
}

#[derive(Hash, PartialEq, Eq)]
enum PistonBody {
    Listed(horizon_client::join_seq::JoinSeq),
    Guest(u32),
}

/// What one shulker box asks for this tick (`moveCollidedEntities`): where it
/// is, its facing as a 3D data value, and the lid box it swept
/// (`Shulker.getProgressDeltaAabb`).
pub(super) type ShulkerPush = ([i32; 3], u8, [f64; 6]);

/// What an opening lid pushes with: `Entity.move`'s mover, and for a
/// shulker's, whom it leaves out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lid {
    /// `ShulkerBoxBlockEntity.moveCollidedEntities` (`MoverType.SHULKER_BOX`).
    Box,
    /// `Shulker.onPeekAmountChange` of the shulker with this id
    /// (`MoverType.SHULKER`): it leaves out the shulkers, the bodies with
    /// `noPhysics` and those sharing its root vehicle (`isPassengerOfSameVehicle`).
    Shulker(u32),
}

impl Lid {
    fn mover(self) -> MoverType {
        match self {
            Lid::Box => MoverType::ShulkerBox,
            Lid::Shulker(_) => MoverType::Shulker,
        }
    }
    fn shulker(self) -> Option<u32> {
        match self {
            Lid::Box => None,
            Lid::Shulker(id) => Some(id),
        }
    }
}

/// The first position of each moving piston in `block_ticks.moving_pistons`
/// and in `World::moving_pistons`, taken before a tick's pushes.
#[derive(Default)]
struct PistonIndex {
    ticked: horizon_client::fast_hash::FxHashMap<BlockPos, usize>,
    drawn: horizon_client::fast_hash::FxHashMap<[i32; 3], usize>,
}

/// `Entity.getStepHeight` of each body, read before the push.
struct StepHeights {
    player: f32,
    guests: horizon_client::fast_hash::FxHashMap<u32, f32>,
}

/// What the push needs from one entity.
#[derive(Clone, Copy)]
struct Body {
    bounds: Aabb,
    position: Vec3,
    on_ground: bool,
    step_height: f32,
    /// Standing on the piston's own block (`Entity.isSupportedBy`).
    supported: bool,
}

include!("piston_push/piston.rs");
include!("piston_push/shulker_lid.rs");
include!("piston_push/body_move.rs");

#[cfg(test)]
#[path = "piston_push/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "piston_push/order_tests.rs"]
mod order_tests;

#[cfg(test)]
#[path = "piston_push/h255_mob_piston_ground_tests.rs"]
mod h255_mob_piston_ground_tests;

#[cfg(test)]
#[path = "piston_push/lid_push_tests.rs"]
mod lid_push_tests;

#[cfg(test)]
#[path = "piston_push/idle_pass_tests.rs"]
mod idle_pass_tests;
