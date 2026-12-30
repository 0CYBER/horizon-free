//! A living entity drawn in a screen (`DrawContext::entity`): vanilla's
//! `InventoryScreen.renderEntityInInventoryFollowsMouse` and
//! `renderEntityInInventory`, which recipe viewers' mob pages, Jade's entity
//! icon and Hostile Neural Networks' deep learner draw their mobs with.

use crate::{Compound, ItemStack};

/// Which living entity [`DrawContext::entity`](crate::DrawContext::entity) draws.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GuiEntity {
    /// A new entity of living type `kind` (`minecraft:zombie`, `mymod:golem`), made
    /// for the screen and never added to a level, loaded from `data` as `/summon
    /// <kind> ~ ~ ~ <data>` reads it (`{IsBaby:1b}`, a variant); empty `data` is
    /// the type's defaults. The game keeps the few it made last, so drawing the
    /// same `kind` and `data` every frame makes it once, as a screen that keeps
    /// its `LivingEntity` does.
    Kind {
        /// The living entity type's id.
        kind: String,
        /// The entity's saved fields, without `id` or `Pos`.
        data: Compound,
    },
    /// An entity of the client's level, as it is this frame (its equipment,
    /// its pose), turned for the screen: what `InventoryScreen` draws the
    /// player with. The handle is a client handle (`ClientHost::crosshair_target`).
    Existing(crate::EntityRef),
}

impl GuiEntity {
    /// A new entity of living type `kind` with its defaults.
    pub fn kind(kind: impl Into<String>) -> Self {
        Self::Kind {
            kind: kind.into(),
            data: Compound::new(),
        }
    }
    /// A new entity of living type `kind` loaded from `data`.
    pub fn with_data(kind: impl Into<String>, data: Compound) -> Self {
        Self::Kind {
            kind: kind.into(),
            data,
        }
    }
    /// An entity of the client's level.
    pub fn existing(entity: crate::EntityRef) -> Self {
        Self::Existing(entity)
    }
}

/// How a [`GuiEntity`] is turned.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GuiEntityLook {
    /// `renderEntityInInventoryFollowsMouse`: the body and head turned toward
    /// this point in GUI pixels (the cursor, as the inventory's player does),
    /// by vanilla's `atan((centre - point) / 40)` angles.
    At([f32; 2]),
    /// `renderEntityInInventory` with a turn of the mod's own: the body `yaw`
    /// degrees from facing the viewer (counterclockwise seen from above; a
    /// spinning mob adds to it each frame), the head pitched `pitch` degrees
    /// (down is positive), the head facing where the body does.
    Turned {
        /// The body's turn, degrees.
        yaw: f32,
        /// The head's pitch, degrees.
        pitch: f32,
    },
}

/// Where and how big a [`GuiEntity`] is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct GuiEntityView {
    /// The box (x0, y0, x1, y1, GUI pixels) the entity stands centred in;
    /// what lies outside it is cut off, as vanilla's picture-in-picture box.
    pub rect: [f32; 4],
    /// GUI pixels per block (vanilla's `size`: 30 for the inventory's player).
    pub size: f32,
    /// Blocks the entity is moved down from the box's centre (vanilla's
    /// `offsetY`: 0.0625 for the inventory's player).
    pub offset_y: f32,
    /// How it is turned.
    pub look: GuiEntityLook,
}

impl GuiEntityView {
    /// A view in the same units as its public fields.
    pub fn new(rect: [f32; 4], size: f32, offset_y: f32, look: GuiEntityLook) -> Self {
        Self {
            rect,
            size,
            offset_y,
            look,
        }
    }
}

/// Why [`DrawContext::entity`](crate::DrawContext::entity) drew nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GuiEntityError {
    /// No living entity type has that id (unknown, or not a living type).
    UnknownType,
    /// `data` names a different type in its `id`, or doesn't load as that type.
    BadData,
    /// The handle names no living entity of the client's level: stale, gone,
    /// a server handle, or an entity that isn't living.
    NoEntity,
    /// The box is empty, or `size`, `offset_y` or the look isn't finite, or
    /// `size` isn't positive.
    BadView,
    /// The context has no world to draw in (a drawing surface with no game).
    Unavailable,
}

impl std::fmt::Display for GuiEntityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownType => "no living entity type by that id",
            Self::BadData => "the entity data doesn't load as that type",
            Self::NoEntity => "the handle names no living entity of the client's level",
            Self::BadView => "the view's box, size, offset or look is not drawable",
            Self::Unavailable => "no game to draw the entity in",
        })
    }
}

impl std::error::Error for GuiEntityError {}

/// Why [`DrawContext::player_skin`](crate::DrawContext::player_skin) drew nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GuiPlayerSkinError {
    /// The client has no drawing resources, or the player model is still loading.
    Unavailable,
    /// The named image is not a 64 by 64 dynamic texture owned by the caller.
    BadTexture,
    /// The box, size, offset or look does not describe a drawable view.
    BadView,
}

impl std::fmt::Display for GuiPlayerSkinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "the player model is unavailable",
            Self::BadTexture => "the skin must be an owned 64 by 64 dynamic texture",
            Self::BadView => "the view's box, size, offset or look is not drawable",
        })
    }
}

impl std::error::Error for GuiPlayerSkinError {}

impl crate::NoBackend for GuiPlayerSkinError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// Which account [`DrawContext::player_profile`](crate::DrawContext::player_profile) previews.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GuiPlayerProfile {
    /// The game's local account. With offline play it uses the launcher's local skin when set.
    Local,
    /// A Minecraft profile UUID.
    ById(u128),
    /// A Minecraft profile name.
    ByName(String),
}

/// Why a GUI profile preview drew nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum GuiPlayerProfileError {
    /// This client has no drawing resources, or the player model is still loading.
    Unavailable,
    /// The lookup or upload is in progress. Try again on another frame.
    Pending,
    /// The box, size, offset or look does not describe a drawable view.
    BadView,
    /// The name or UUID was invalid, or the profile could not be resolved.
    BadProfile,
    /// The profile's skin could not be validated or loaded.
    BadTexture,
}

impl std::fmt::Display for GuiPlayerProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "the player model is unavailable",
            Self::Pending => "the profile or skin is still loading",
            Self::BadView => "the view's box, size, offset or look is not drawable",
            Self::BadProfile => "the player profile could not be resolved",
            Self::BadTexture => "the player's skin could not be loaded",
        })
    }
}

impl std::error::Error for GuiPlayerProfileError {}

impl crate::NoBackend for GuiPlayerProfileError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl GuiEntityView {
    /// Whether the view can be drawn: a non-empty box, a positive size, all finite.
    pub fn is_drawable(&self) -> bool {
        let look = match self.look {
            GuiEntityLook::At(p) => p.iter().all(|v| v.is_finite()),
            GuiEntityLook::Turned { yaw, pitch } => yaw.is_finite() && pitch.is_finite(),
        };
        let [x0, y0, x1, y1] = self.rect;
        let finite = [x0, y0, x1, y1, self.size, self.offset_y]
            .iter()
            .all(|v| v.is_finite());
        look && finite && x1 > x0 && y1 > y0 && self.size > 0.0
    }
}

/// What a previewed player wears and holds, for
/// [`DrawContext::player_skin_equipped`](crate::DrawContext::player_skin_equipped) and
/// [`DrawContext::player_profile_equipped`](crate::DrawContext::player_profile_equipped).
/// The stacks are only drawn: none is taken from or given to anyone. Each is drawn as
/// vanilla draws what its slot holds, so a stack its slot can't show (a stick in `chest`)
/// draws nothing.
#[derive(Clone, Default)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PlayerPreviewEquipment {
    /// A helmet, or what `CustomHeadLayer` puts on a head (a carved pumpkin, a skull).
    pub head: Option<ItemStack>,
    /// A chestplate, or an elytra, drawn as wings at their standing angles.
    pub chest: Option<ItemStack>,
    /// Leggings.
    pub legs: Option<ItemStack>,
    /// Boots.
    pub feet: Option<ItemStack>,
    /// The item in the right hand.
    pub main_hand: Option<ItemStack>,
    /// The item in the left hand.
    pub off_hand: Option<ItemStack>,
}

impl PlayerPreviewEquipment {
    /// Nothing worn and nothing held.
    pub fn new() -> Self {
        Self::default()
    }
    /// The same with `stack` on the head.
    pub fn with_head(mut self, stack: ItemStack) -> Self {
        self.head = Some(stack);
        self
    }
    /// The same with `stack` on the chest.
    pub fn with_chest(mut self, stack: ItemStack) -> Self {
        self.chest = Some(stack);
        self
    }
    /// The same with `stack` on the legs.
    pub fn with_legs(mut self, stack: ItemStack) -> Self {
        self.legs = Some(stack);
        self
    }
    /// The same with `stack` on the feet.
    pub fn with_feet(mut self, stack: ItemStack) -> Self {
        self.feet = Some(stack);
        self
    }
    /// The same with `stack` in the main hand.
    pub fn with_main_hand(mut self, stack: ItemStack) -> Self {
        self.main_hand = Some(stack);
        self
    }
    /// The same with `stack` in the off hand.
    pub fn with_off_hand(mut self, stack: ItemStack) -> Self {
        self.off_hand = Some(stack);
        self
    }
}

/// Why [`DrawContext::player_skin_equipped`](crate::DrawContext::player_skin_equipped) or
/// [`DrawContext::player_profile_equipped`](crate::DrawContext::player_profile_equipped)
/// drew nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PlayerEquippedPreviewError {
    /// This client has no drawing resources, or the player model is still loading.
    Unavailable,
    /// The profile lookup or skin upload is in progress. Try again on another frame.
    Pending,
    /// The box, size, offset or look does not describe a drawable view.
    BadView,
    /// The name or UUID was invalid, or the profile could not be resolved.
    BadProfile,
    /// The named image is not the caller's 64 by 64 dynamic texture, or the profile's skin
    /// could not be validated or loaded.
    BadTexture,
    /// A stack names an item, or holds components, that the game can't read.
    BadEquipment,
}

impl std::fmt::Display for PlayerEquippedPreviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "the player model is unavailable",
            Self::Pending => "the profile or skin is still loading",
            Self::BadView => "the view's box, size, offset or look is not drawable",
            Self::BadProfile => "the player profile could not be resolved",
            Self::BadTexture => "the skin could not be used",
            Self::BadEquipment => "a previewed stack can't be read",
        })
    }
}

impl std::error::Error for PlayerEquippedPreviewError {}

impl crate::NoBackend for PlayerEquippedPreviewError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
