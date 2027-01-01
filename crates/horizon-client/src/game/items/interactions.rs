//! Server `minecraft:interaction` entities (`Interaction`): invisible boxes a
//! server (Denizen, Nexo) uses for clickable areas. They are pickable, render
//! nothing, and an interact ends at them: `SUCCESS` when they respond (the arm
//! swings), `CONSUME` otherwise (the click still goes to the server, nothing
//! behind them is used).
use super::Game;
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::entity_data::Value;

/// `Interaction.makeBoundingBox`: `getDimensions().makeBoundingBox(pos)`, whose
/// width is a square about the position's x and z and whose height rises from
/// it (the position is the box's bottom centre, not the model's). The settings
/// are synced ones (`DATA_WIDTH`, `DATA_HEIGHT`) or the saved `width`/`height`.
fn box_at(position: Vec3, width: f32, height: f32) -> Aabb {
    let half = f64::from(width) / 2.0;
    // `EntityDimensions.makeBoundingBox` builds the box with the `AABB`
    // constructor, which min/max-sorts each axis: a negative synced or saved
    // height (or width) flips the box rather than collapsing it.
    Aabb::new(
        Vec3::new(position.x - half, position.y, position.z - half),
        Vec3::new(
            position.x + half,
            position.y + f64::from(height),
            position.z + half,
        ),
    )
}

/// `Interaction`'s synced data and box: `DATA_WIDTH` (8), `DATA_HEIGHT` (9)
/// and `DATA_RESPONSE` (10), from its `defineSynchedData`.
pub(super) struct RemoteInteraction {
    pub position: Vec3,
    pub width: f32,
    pub height: f32,
    /// Where a passenger sits: the height, once the server has sent a size. Until then
    /// `Entity.dimensions` stay the type's, 0 by 0, though the box is 1 by 1 from the start.
    pub seat_height: f32,
    pub response: bool,
    /// `Entity.getVehicle`: ModelEngine's hitboxes ride the pivot that
    /// carries them.
    pub vehicle: Option<u32>,
}

impl RemoteInteraction {
    pub fn new(position: [f64; 3]) -> Self {
        Self {
            position: Vec3::new(position[0], position[1], position[2]),
            width: 1.0,
            height: 1.0,
            seat_height: 0.0,
            response: false,
            vehicle: None,
        }
    }
    /// `Entity.positionRider`'s move: a passenger is placed on its vehicle's
    /// seat, not moved on its own.
    pub fn ride_to(&mut self, at: glam::DVec3) {
        self.position = Vec3::new(at.x, at.y, at.z);
    }
    /// `Interaction.refreshDimensions`: `width` square about the entity's
    /// x and z, from its feet up `height` (its position is the box's bottom
    /// centre, not the model's).
    pub fn bounds(&self) -> Aabb {
        box_at(self.position, self.width, self.height)
    }
    pub fn metadata(&mut self, values: &[(u8, i32, Value)]) {
        for (index, _, value) in values {
            match (index, value) {
                (8, Value::Float(width)) => self.width = *width,
                (9, Value::Float(height)) => self.height = *height,
                (10, Value::Bool(response)) => self.response = *response,
                _ => {}
            }
        }
        if values.iter().any(|(index, ..)| matches!(index, 8 | 9)) {
            self.seat_height = self.height;
        }
    }
}

impl Game<'_> {
    /// An `Interaction` keeps `Entity`'s no-op interpolation handler: the
    /// server's position replaces its own at once.
    pub(super) fn move_remote_interaction(&mut self, id: i32, position: [f64; 3]) {
        if let Some(i) = self.interactions.get_mut(&id) {
            i.position = Vec3::new(position[0], position[1], position[2]);
        }
    }
    pub(super) fn remote_interaction_data(&mut self, id: i32, values: &[(u8, i32, Value)]) -> bool {
        let Some(i) = self.interactions.get_mut(&id) else {
            return false;
        };
        i.metadata(values);
        true
    }
}

/// Whether an entity id names `minecraft:interaction`.
pub(super) fn is_interaction(kind: &str) -> bool {
    matches!(kind, "minecraft:interaction" | "interaction")
}

/// `Interaction.PlayerAction`: the player and the game time of the last
/// attack or use, as `PlayerAction.CODEC` saves it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PlayerAction {
    pub player: [i32; 4],
    pub timestamp: i64,
}

impl PlayerAction {
    fn from_tag(tag: Option<&horizon_core::nbt::Tag>) -> Option<Self> {
        use horizon_core::nbt::Tag;
        let tag = tag?;
        let Tag::IntArray(player) = tag.get("player")? else {
            return None;
        };
        let timestamp = horizon_client::save::number(tag.get("timestamp"))?;
        Some(Self {
            player: player.as_slice().try_into().ok()?,
            timestamp,
        })
    }
    fn to_tag(self) -> horizon_core::nbt::Tag {
        use horizon_core::nbt::Tag;
        Tag::compound([
            ("player", Tag::IntArray(self.player.to_vec())),
            ("timestamp", Tag::Long(self.timestamp)),
        ])
    }
}

/// A server `Interaction`'s saved settings
/// (`Interaction.readAdditionalSaveData` / `addAdditionalSaveData`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct InteractionState {
    pub width: f32,
    pub height: f32,
    /// Whether the size ever differed from the default. Until then `Entity.dimensions`, which
    /// seats the passengers, stay the type's, 0 by 0, though the box is 1 by 1 from the start.
    pub resized: bool,
    pub response: bool,
    pub attack: Option<PlayerAction>,
    pub interaction: Option<PlayerAction>,
}

impl InteractionState {
    /// The box these settings make for an entity at `position`: the server's own
    /// `minecraft:interaction` is kept as its saved data, so its box comes from
    /// there rather than from synced data.
    pub fn bounds(&self, position: Vec3) -> Aabb {
        box_at(position, self.width, self.height)
    }
    /// `Entity.dimensions`, as `[width, height]`: a passenger sits on top of them.
    pub fn seat_size(&self) -> [f32; 2] {
        if self.resized {
            [self.width, self.height]
        } else {
            [0.0; 2]
        }
    }
    /// `Interaction.readAdditionalSaveData`: the dimensions, optional action records and response.
    pub fn from_tag(tag: &horizon_core::nbt::Tag) -> Self {
        let float = |key| horizon_client::save::float(tag.get(key)).unwrap_or(1.0) as f32;
        let (width, height) = (float("width"), float("height"));
        Self {
            width,
            height,
            resized: [width, height] != [1.0; 2],
            response: horizon_client::entity_nbt::flag(tag, "response"),
            attack: PlayerAction::from_tag(tag.get("attack")),
            interaction: PlayerAction::from_tag(tag.get("interaction")),
        }
    }
    /// `Interaction.addAdditionalSaveData`: the settings, and each action when set.
    pub fn write(&self, c: &mut horizon_core::nbt::Compound) {
        use horizon_core::nbt::Tag;
        c.insert("width".into(), Tag::Float(self.width.to_bits()));
        c.insert("height".into(), Tag::Float(self.height.to_bits()));
        for (key, action) in [("attack", self.attack), ("interaction", self.interaction)] {
            match action {
                Some(action) => {
                    c.insert(key.into(), action.to_tag());
                }
                None => {
                    c.remove(&key.into());
                }
            }
        }
        c.insert("response".into(), Tag::Byte(i8::from(self.response)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_is_centred_on_the_feet_and_grows_with_the_data() {
        let mut i = RemoteInteraction::new([10.0, 64.0, -3.0]);
        let b = i.bounds();
        assert_eq!(
            (b.min_position().components(), b.max_position().components()),
            ([9.5, 64.0, -3.5], [10.5, 65.0, -2.5])
        );
        i.metadata(&[
            (8, 0, Value::Float(2.2)),
            (9, 0, Value::Float(2.2)),
            (10, 0, Value::Bool(true)),
        ]);
        let b = i.bounds();
        let half = f64::from(2.2f32) / 2.0;
        let height = f64::from(2.2f32);
        let (lo, hi) = (b.min_position().components(), b.max_position().components());
        for (got, want) in lo.iter().zip([10.0 - half, 64.0, -3.0 - half]) {
            assert!((got - want).abs() < 1e-6, "{lo:?}");
        }
        for (got, want) in hi.iter().zip([10.0 + half, 64.0 + height, -3.0 + half]) {
            assert!((got - want).abs() < 1e-6, "{hi:?}");
        }
        assert!(i.response);
    }
    #[test]
    fn a_negative_height_flips_the_box_like_the_aabb_constructor() {
        // `AABB(double,double,double,double,double,double)` min/max-sorts
        // every axis, so a negative height puts the box below the position
        // instead of collapsing it to a plane at the feet.
        let mut i = RemoteInteraction::new([10.0, 64.0, -3.0]);
        i.metadata(&[(9, 0, Value::Float(-2.0))]);
        let b = i.bounds();
        assert_eq!(
            (b.min_position().components(), b.max_position().components()),
            ([9.5, 62.0, -3.5], [10.5, 64.0, -2.5])
        );
        // A negative width flips x and z the same way.
        i.metadata(&[(8, 0, Value::Float(-2.0))]);
        let b = i.bounds();
        assert_eq!(
            (b.min_position().components(), b.max_position().components()),
            ([9.0, 62.0, -4.0], [11.0, 64.0, -2.0])
        );
    }
    #[test]
    fn a_riding_hitbox_moves_with_its_pivot() {
        let mut i = RemoteInteraction::new([10.0, 64.0, -3.0]);
        i.vehicle = Some(9);
        i.ride_to(glam::DVec3::new(12.0, 65.5, -3.0));
        assert_eq!(i.position, Vec3::new(12.0, 65.5, -3.0));
        let b = i.bounds();
        assert_eq!(
            (b.min_position().components(), b.max_position().components()),
            ([11.5, 65.5, -3.5], [12.5, 66.5, -2.5])
        );
    }
}
