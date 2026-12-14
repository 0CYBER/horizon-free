//! Registered default dimensions of an entity type (`EntityType.getDimensions()`).

/// An entity type's registered bounding-box width, height, and eye height
/// (`EntityType.getDimensions()`): the type's default size before any live-entity modifiers
/// (baby scaling, scale attributes, poses, or `entity_size` hooks).
///
/// Returned by [`ItemsHost::entity_type_dimensions`](crate::prelude::ItemsHost::entity_type_dimensions).
/// This is `getDimensions()` and does not apply `EntityType.spawnDimensionsScale`; for
/// `EntityType.getSpawnAABB`, apply `spawnDimensionsScale * width / 2` on x and z and
/// `spawnDimensionsScale * height` up from y (scale `4.0` for slime and magma cube, `2.0` for
/// sulfur cube, `1.0` otherwise).
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct EntityTypeDimensions {
    /// Width of the entity's bounding box in blocks (`EntityDimensions.width()`).
    pub width: f32,
    /// Height of the entity's bounding box in blocks (`EntityDimensions.height()`).
    pub height: f32,
    /// Eye height above the entity's feet in blocks (`EntityDimensions.eyeHeight()`).
    pub eye_height: f32,
}

impl EntityTypeDimensions {
    // hidden: the game constructs dimensions from the entity-type registry; mods read the fields.
    #[doc(hidden)]
    pub fn new(width: f32, height: f32, eye_height: f32) -> Self {
        Self {
            width,
            height,
            eye_height,
        }
    }
}
