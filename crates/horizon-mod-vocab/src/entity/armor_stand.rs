//! Armor stand pose rotations and synced display flags (`ArmorStand`).

/// An armor stand's six limb rotations (`ArmorStand.getHeadPose` through
/// `getRightLegPose`), in degrees `[x, y, z]`.
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ArmorStandPose {
    /// Head rotation in degrees (`ArmorStand.getHeadPose`, `DATA_HEAD_POSE`).
    pub head: [f32; 3],
    /// Body rotation in degrees (`ArmorStand.getBodyPose`, `DATA_BODY_POSE`).
    pub body: [f32; 3],
    /// Left arm rotation in degrees (`ArmorStand.getLeftArmPose`, `DATA_LEFT_ARM_POSE`).
    pub left_arm: [f32; 3],
    /// Right arm rotation in degrees (`ArmorStand.getRightArmPose`, `DATA_RIGHT_ARM_POSE`).
    pub right_arm: [f32; 3],
    /// Left leg rotation in degrees (`ArmorStand.getLeftLegPose`, `DATA_LEFT_LEG_POSE`).
    pub left_leg: [f32; 3],
    /// Right leg rotation in degrees (`ArmorStand.getRightLegPose`, `DATA_RIGHT_LEG_POSE`).
    pub right_leg: [f32; 3],
}

impl ArmorStandPose {
    /// Constructs a pose from its six `[x, y, z]` rotations in degrees.
    pub fn new(
        head: [f32; 3],
        body: [f32; 3],
        left_arm: [f32; 3],
        right_arm: [f32; 3],
        left_leg: [f32; 3],
        right_leg: [f32; 3],
    ) -> Self {
        Self {
            head,
            body,
            left_arm,
            right_arm,
            left_leg,
            right_leg,
        }
    }
}

/// An armor stand's synced display flags (`ArmorStand.DATA_CLIENT_FLAGS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ArmorStandFlags {
    /// Whether the stand is small (`ArmorStand.isSmall`, bit `0x01`).
    pub small: bool,
    /// Whether the stand shows arms (`ArmorStand.showArms`, bit `0x04`).
    pub show_arms: bool,
    /// Whether the stand shows its stone base plate (`ArmorStand.showBasePlate`, bit `0x08` clear).
    pub show_base_plate: bool,
    /// Whether the stand is a marker (`ArmorStand.isMarker`, bit `0x10`).
    pub marker: bool,
}

impl ArmorStandFlags {
    /// Constructs a stand's display flags.
    pub fn new(small: bool, show_arms: bool, show_base_plate: bool, marker: bool) -> Self {
        Self {
            small,
            show_arms,
            show_base_plate,
            marker,
        }
    }
}
