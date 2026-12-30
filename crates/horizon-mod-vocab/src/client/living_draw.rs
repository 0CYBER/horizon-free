//! A living entity drawn in the world by a mod (`BlockEntityDrawContext::draw_living` and
//! `WorldDrawContext::draw_living`): the mob in a display cage or a spawner, a statue, a hologram.

use crate::{GuiEntityError, LightCoords};

/// How a [`GuiEntity`](crate::GuiEntity) stands when it is drawn in the world: what vanilla's
/// `LivingEntityRenderState` takes from the entity's own movement. The rest of its state stays as
/// the entity has it: its [`Pose`](crate::Pose), a swing of its arm, an item in use, its hurt and
/// death time.
///
/// Angles are Minecraft's: degrees, `0` faces south (`+z`), `90` west (`-x`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LivingPose {
    /// The body's yaw.
    pub body_yaw: f32,
    /// The head's yaw, of the world and not of the body.
    pub head_yaw: f32,
    /// The head's pitch, down is positive.
    pub head_pitch: f32,
    /// How far the walk has come (`walkAnimationPos`): add the speed each tick.
    pub walk_position: f32,
    /// How far the limbs swing (`walkAnimationSpeed`), `0` standing to `1` at a run.
    pub walk_speed: f32,
    /// The entity's age in ticks, a partial tick included (`ageInTicks`): what idle movement
    /// such as a zombie's arms or a blaze's rods follows. Not below `0`.
    pub age: f32,
}

impl LivingPose {
    /// Standing still at age `0`, with body and head turned to `yaw`.
    pub fn facing(yaw: f32) -> Self {
        Self {
            body_yaw: yaw,
            head_yaw: yaw,
            ..Self::default()
        }
    }
    /// The same pose with the head turned to `yaw` and `pitch`.
    pub fn looking(mut self, yaw: f32, pitch: f32) -> Self {
        self.head_yaw = yaw;
        self.head_pitch = pitch;
        self
    }
    /// The same pose `position` into a walk at `speed`.
    pub fn walking(mut self, position: f32, speed: f32) -> Self {
        self.walk_position = position;
        self.walk_speed = speed;
        self
    }
    /// The same pose at `age` ticks.
    pub fn aged(mut self, age: f32) -> Self {
        self.age = age;
        self
    }
    /// Every number is finite and the age is not below 0.
    pub fn is_drawable(&self) -> bool {
        [
            self.body_yaw,
            self.head_yaw,
            self.head_pitch,
            self.walk_position,
            self.walk_speed,
            self.age,
        ]
        .iter()
        .all(|v| v.is_finite())
            && self.age >= 0.0
    }
}

/// Where [`WorldDrawContext::draw_living`](crate::WorldDrawContext::draw_living) draws an entity.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct WorldLiving {
    /// The entity's feet, in the world.
    pub origin: [f64; 3],
    /// How it stands. `None` draws it as it is: an entity of the level in its own pose this
    /// frame, a new one standing still and facing south.
    pub pose: Option<LivingPose>,
    /// Its size, `1` for its own. More than `0`.
    pub scale: f32,
    /// The light on it. `None` takes the level's at the block of `origin`.
    pub light: Option<LightCoords>,
}

impl WorldLiving {
    /// At `origin`, as it is, in its own size and the light there.
    pub fn new(origin: [f64; 3]) -> Self {
        Self {
            origin,
            pose: None,
            scale: 1.0,
            light: None,
        }
    }
    /// The same in `pose`.
    pub fn posed(mut self, pose: LivingPose) -> Self {
        self.pose = Some(pose);
        self
    }
    /// The same `scale` times its size.
    pub fn scaled(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }
    /// The same lit by `light`.
    pub fn lit(mut self, light: LightCoords) -> Self {
        self.light = Some(light);
        self
    }
}

/// The most entities [`WorldDrawContext::draw_living`](crate::WorldDrawContext::draw_living) draws in one
/// view, those out of view not counted.
pub const WORLD_LIVING_LIMIT: u32 = 1024;

/// Why an entity was not drawn in the world. Nothing of the call is drawn then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum LivingDrawError {
    /// The [`GuiEntity`](crate::GuiEntity) can't be made or found, by the cause a screen names.
    Entity(GuiEntityError),
    /// A number of the pose, the placement or the draw's own transform is not finite, the age is
    /// below `0`, or the scale is not more than `0`.
    BadPose,
    /// Called from inside another entity drawn this way, by its renderer or a layer.
    Nested,
    /// The view has [`WORLD_LIVING_LIMIT`] entities, or the draw has no room for this one.
    CapacityExceeded,
}

impl std::fmt::Display for LivingDrawError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entity(error) => error.fmt(f),
            Self::BadPose => f.write_str("the pose or placement is not drawable"),
            Self::Nested => f.write_str("an entity drawn in the world can't draw another"),
            Self::CapacityExceeded => f.write_str("no room for another entity in this draw"),
        }
    }
}

impl std::error::Error for LivingDrawError {}

impl From<GuiEntityError> for LivingDrawError {
    fn from(error: GuiEntityError) -> Self {
        Self::Entity(error)
    }
}
