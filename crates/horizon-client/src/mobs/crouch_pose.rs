//! The 1.8.9 crouch pose (`legacyCrouchPose` in `horizon-extras.txt`): a
//! Horizon PvP & HUD tweak, off by default, so a plain client poses exactly
//! as vanilla. The option only reaches this flag through `horizon-extras`
//! (the game crate); the shared client library always compiles it.

use super::anim::CrouchOffsets;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether crouching humanoids take the 1.8.9 pose instead of vanilla's,
/// set by the game each tick from the PvP & HUD option.
static LEGACY_CROUCH_POSE: AtomicBool = AtomicBool::new(false);

/// Set the flag from the PvP & HUD option.
pub fn set(on: bool) {
    LEGACY_CROUCH_POSE.store(on, Ordering::Relaxed);
}

/// Whether the 1.8.9 crouch pose is selected.
pub fn enabled() -> bool {
    LEGACY_CROUCH_POSE.load(Ordering::Relaxed)
}

/// The body's y in 1.8.9's `ModelBiped` crouch, against vanilla 26.3's 3.2:
/// 1.8.9 leaves the body where it stands and raises the legs instead.
const BODY_Y: f32 = 0.0;

/// 1.8.9's `ModelBiped` crouch offsets: the same body pitch and arm pitch
/// as vanilla, but the body stays put while the legs rise and the head drops.
pub(super) fn offsets() -> CrouchOffsets {
    CrouchOffsets {
        body_xrot: 0.5,
        arm_xrot: 0.4,
        leg_y: -3.0,
        leg_z: 4.0,
        head_y: 1.0,
        body_y: BODY_Y,
        arm_y: 0.0,
    }
}

/// How far a part attached to the torso (a shoulder parrot, elytra wings)
/// moves from its vanilla crouch offset: the torso's y against vanilla's.
/// 0 unless the legacy pose is on.
pub fn attachment_y() -> f32 {
    attachment_y_for(enabled())
}

/// [`attachment_y`] for a caller that already knows whether the legacy pose is selected.
pub fn attachment_y_for(legacy: bool) -> f32 {
    if legacy { BODY_Y - 3.2 } else { 0.0 }
}
