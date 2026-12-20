//! Scoped position-write observer and client-mod `move_local_by` entry for [`MotionWorld`].
use super::{MotionWorld, PlayerMotion, Result};
use horizon_core::geometry::Vec3;
use horizon_world::entity_move::{self, MoverType};
use horizon_world::entity_obstruction::EntityIdentity;

/// Snapshot of the moving player at the moment `Entity.setPosRaw` writes its position,
/// before `Entity.move` updates collision flags, ground, fall, and velocity.
#[derive(Clone, Copy, Debug)]
pub struct PlayerPositionWrite {
    pub from: Vec3,
    pub to: Vec3,
    pub on_ground: bool,
    pub velocity: Vec3,
}

thread_local! {
    static WRITES: std::cell::RefCell<Option<Vec<PlayerPositionWrite>>> =
        const { std::cell::RefCell::new(None) };
}

/// Capture section changes during a borrowed motion pass. Restore an enclosing pass on unwind.
pub fn record_player_writes<R>(f: impl FnOnce() -> R) -> (R, Vec<PlayerPositionWrite>) {
    struct Reset(Option<Vec<PlayerPositionWrite>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            WRITES.set(self.0.take());
        }
    }
    let _reset = Reset(WRITES.replace(Some(Vec::new())));
    (f(), WRITES.take().expect("active motion pass"))
}

pub(super) fn notify_position_written(from: Vec3, to: Vec3, player: &PlayerMotion) {
    WRITES.with_borrow_mut(|writes| {
        if let Some(writes) = writes
            && horizon_core::position::SectionPos::containing(from)
                != horizon_core::position::SectionPos::containing(to)
        {
            writes.push(PlayerPositionWrite {
                from,
                to,
                on_ground: player.ground.on_ground,
                velocity: player.velocity,
            });
        }
    });
}

impl MotionWorld<'_, '_, '_> {
    pub(super) fn entity_identity(&self) -> EntityIdentity {
        EntityIdentity(u64::try_from(self.player.entity_id).unwrap_or(0))
    }

    /// `Entity.move(MoverType.SELF, movement)` for a client mod's `move_local_player_by`:
    /// runs ordinary collision-resolved movement (step height, ground, velocity, edge
    /// backoff, block speed factor) and records the movement for `applyEffectsFromBlocks`
    /// without firing the server-only `entity_move` hook or auto-jump, returning the actual
    /// displacement made.
    pub fn move_local_by(&mut self, movement: Vec3) -> Result<Vec3> {
        let before = self.player.position;
        entity_move::move_entity(self, MoverType::SelfMovement, movement)?;
        Ok(self.player.position.subtract(before))
    }
}
