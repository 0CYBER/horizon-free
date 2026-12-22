//! Face sprite pickers, as a client mod registers them in `register_face_sprite_pickers`: connected
//! textures a mod picks per position (Create's `ConnectedTextureBehaviour` and
//! `CTSpriteShiftEntry`), for casings, vaults and tank windows whose faces join only the blocks a
//! mod says they join.
//!
//! The chunk mesher asks a block's picker for each face of its model that draws one of the
//! picker's sprites, every time it meshes the section, on its worker threads: like a block tint
//! source, a picker gets no `Host` and keeps no mutable state.
use crate::{BlockAndTintGetter, BlockMetadata, BlockState, Direction};
use std::sync::Arc;

/// One face the mesher asks a [`FaceSpritePicker`] about: a face of the block at `pos` whose
/// texture is one of the sprites the picker was registered with.
#[derive(Clone, Copy)]
#[non_exhaustive]
// no wire: native-only; lent to a picker on a meshing worker for one call.
pub struct PickedFace<'a> {
    /// The block's state.
    pub state: &'a BlockState,
    /// What `state.property(metadata, ...)` reads its properties from.
    pub metadata: &'a dyn BlockMetadata,
    /// The block's position in the world.
    pub pos: [i32; 3],
    /// The side the face looks toward (the model's `facing`, after the blockstate's rotation).
    pub side: Direction,
    /// The face's own sprite: its index in the registration's `sprites`.
    pub sprite: u32,
}

impl<'a> PickedFace<'a> {
    /// The face the mesher asks about; mods only read one.
    // hidden: the mesher builds it; a mod receives it.
    #[doc(hidden)]
    pub const fn new(
        state: &'a BlockState,
        metadata: &'a dyn BlockMetadata,
        pos: [i32; 3],
        side: Direction,
        sprite: u32,
    ) -> Self {
        Self {
            state,
            metadata,
            pos,
            side,
            sprite,
        }
    }
}

/// What a face draws, as a [`FaceSpritePicker`] answers.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the mesher draws each case; a new one must be handled there
// no wire: native-only, returned on a meshing worker.
pub enum SpritePick {
    /// The face as its model draws it.
    Keep,
    /// Sprite `sprite` (an index in the registration's `sprites`) instead, the face's own texture
    /// coordinates squeezed into `uv`, `[u0, v0, u1, v1]` within that sprite (each 0 to 1): a face
    /// showing its whole sprite then shows that rectangle of the new one. `[0.0, 0.0, 1.0, 1.0]`
    /// shows the whole of it; a quarter of an 8 by 8 sheet of tiles at column 2, row 5 is
    /// `[0.25, 0.625, 0.375, 0.75]`, as Create's `CTSpriteShiftEntry.getTargetU` and `getTargetV`
    /// place a tile.
    Sprite {
        /// The sprite's index in the registration's `sprites`.
        sprite: u32,
        /// The rectangle of it the face shows.
        uv: [f32; 4],
    },
}

/// A mod's face sprite picker: chooses, per position, the sprite a face of its blocks draws. Held by
/// the game and asked on the meshing workers, so it keeps no mutable state.
pub trait FaceSpritePicker: Send + Sync + 'static {
    /// The sprite of `face`, which draws one of the registration's sprites. `level` reads the
    /// section's chunk and its eight neighbours, as a block tint source's does: block states (and
    /// with `face.metadata` their properties), fluids and light. A neighbour change remeshes the
    /// blocks one away from it, so a pick that reads only the blocks around the face's own (its
    /// six neighbours and the diagonals between them) stays up to date. Block entities are not
    /// part of it. Asked every time the section meshes; a picker that panics is asked no more.
    fn pick(&self, face: &PickedFace<'_>, level: &dyn BlockAndTintGetter) -> SpritePick;
}

/// The picker registry `register_face_sprite_pickers` hands out.
pub trait FaceSpritePickers {
    /// `picker` picks the sprites of the faces of `blocks` that draw one of `sprites`. Blocks are
    /// ids, a mod's (`mymod:casing`) or vanilla's; a later registration for a block replaces the
    /// earlier one. `sprites` are block atlas sprites (`mymod:block/casing`,
    /// `mymod:block/casing_connected`): the faces drawing them are asked about, the picks name them
    /// by index, and each resource load puts them in the block atlas, so a sheet of tiles no model
    /// names is there too.
    fn register(
        &mut self,
        picker: Arc<dyn FaceSpritePicker>,
        blocks: Vec<String>,
        sprites: Vec<String>,
    );
}

/// One registration of a [`FaceSpritePicker`]: its blocks and its sprites.
#[derive(Clone)]
#[non_exhaustive]
// no wire: process-local registration storage; pickers run on the meshing workers.
pub struct FaceSpritePickerRegistration {
    /// The picker.
    pub picker: Arc<dyn FaceSpritePicker>,
    /// The blocks it picks for, by id.
    pub blocks: Vec<String>,
    /// The sprites its faces and picks name, by index.
    pub sprites: Vec<String>,
}

/// The game's [`FaceSpritePickers`]: the registrations in order.
#[derive(Default)]
// exhaustive: its field is private; the game builds it
// no wire: process-local registration storage; pickers run on the meshing workers.
pub struct FaceSpritePickerRegistry {
    registrations: Vec<FaceSpritePickerRegistration>,
}

impl FaceSpritePickers for FaceSpritePickerRegistry {
    fn register(
        &mut self,
        picker: Arc<dyn FaceSpritePicker>,
        blocks: Vec<String>,
        sprites: Vec<String>,
    ) {
        self.registrations.push(FaceSpritePickerRegistration {
            picker,
            blocks,
            sprites,
        });
    }
}

impl FaceSpritePickerRegistry {
    /// The registrations, in registration order.
    pub fn into_registrations(self) -> Vec<FaceSpritePickerRegistration> {
        self.registrations
    }
}
