# Connected textures a mod picks

Casings, vaults, tank windows and framed glass draw one big picture across many blocks: each face shows the
tile of a sheet that matches which neighbours it joins. Resource-pack connected textures (OptiFine's CTM, Fusion)
join a face to the neighbours of the same block, or with `connect=state` to those of the very same block state. When
joining depends on more than that (a vault joins the vault blocks whose `axis` and `large` match, whatever their other
properties; a tank's window depends on the tank's shape), a client native mod picks each face's tile itself, as
Create's `ConnectedTextureBehaviour` and `CTSpriteShiftEntry` do. In Horizon that is a `FaceSpritePicker`,
registered once in `register_face_sprite_pickers`.

```rust,ignore
use mod_api::prelude::*;
use mod_api::{
    BlockAndTintGetter, Direction, FaceSpritePicker, PickedFace, RegisterFaceSpritePickersEvent,
    SpritePick,
};
use std::sync::Arc;

/// Sprites of the registration, by index.
const OWN: u32 = 0;
const SHEET: u32 = 1;

/// A vault side joins the vault blocks beside it that belong to the same vault: the ones whose
/// `axis` and `large` properties match. The sheet is 4 by 4 tiles; the tile is the join mask.
struct VaultSides;
impl FaceSpritePicker for VaultSides {
    fn pick(&self, face: &PickedFace<'_>, level: &dyn BlockAndTintGetter) -> SpritePick {
        if face.sprite != OWN || matches!(face.side, Direction::Up | Direction::Down) {
            return SpritePick::Keep;
        }
        let same = |offset: [i32; 3]| {
            let pos = [0, 1, 2].map(|i| face.pos[i] + offset[i]);
            let other = level.block_state(pos);
            let property = |state: &mod_api::BlockState, name| {
                state.property(face.metadata, name).ok().flatten()
            };
            other == *face.state
                || other.block() == face.state.block()
                    && property(&other, "axis") == property(face.state, "axis")
                    && property(&other, "large") == property(face.state, "large")
        };
        // Left and right along the face, seen from outside it.
        let [rx, rz] = match face.side {
            Direction::North => [-1, 0],
            Direction::South => [1, 0],
            Direction::West => [0, 1],
            _ => [0, -1],
        };
        let mask = u32::from(same([0, 1, 0]))
            | u32::from(same([0, -1, 0])) << 1
            | u32::from(same([-rx, 0, -rz])) << 2
            | u32::from(same([rx, 0, rz])) << 3;
        let (column, row) = ((mask % 4) as f32, (mask / 4) as f32);
        SpritePick::Sprite {
            sprite: SHEET,
            uv: [column / 4.0, row / 4.0, (column + 1.0) / 4.0, (row + 1.0) / 4.0],
        }
    }
}

impl Hooks for MyMod {
    fn register_face_sprite_pickers(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterFaceSpritePickersEvent<'_>,
    ) {
        event.pickers.register(
            Arc::new(VaultSides),
            vec!["mymod:item_vault".into()],
            vec!["mymod:block/vault_side".into(), "mymod:block/vault_side_connected".into()],
        );
    }
}
```

What the mesher does with it:

- It asks only for the faces of the registered blocks whose own sprite is in the list, every time their section
  meshes, on its worker threads. `face.sprite` says which one. Every other block, and every block while no mod
  registers a picker, meshes as before without a call into a mod.
- Every sprite in the list goes into the block atlas at each resource load, so a sheet that no block model names
  is there to pick. A resource pack can replace those textures like any other.
- `SpritePick::Sprite { sprite, uv }` draws the face with that sprite, its texture coordinates squeezed into the
  rectangle `uv`: a face that showed the whole of its own sprite shows that rectangle of the new one. The face
  keeps its tint, light, shading and render pass. A sprite index past the list or a `uv` outside 0 to 1 keeps the
  face as it was, with one log line; a picker that panics is asked no more.
- A face drawn with an accepted `SpritePick::Sprite` skips resource-pack connected textures. Faces the picker
  answers with `SpritePick::Keep`, and the rest of the block, keep them.

`level` is the section's chunk and its eight neighbours: block states, their properties through
`face.metadata`, fluids and light, but no block entities, so keep what decides the join (the multiblock's shape, its
size, its axis) in block state properties, as Create does. A block change remeshes the blocks within one of it, so
read only the face's own block, its six neighbours and the diagonals between them. A picker runs on several threads
at once and has no `Host`: keep it free of mutable state.

## Joins by block alone: no code

A mod's assets are a resource layer under the player's packs, so where joining depends on the block alone (a casing
joining casings of its own kind, shingles, framed glass) a content mod needs no picker: it ships OptiFine CTM
properties files for its blocks under `assets/<namespace>/optifine/ctm/` (`matchBlocks=mymod:andesite_casing`,
`method=ctm`, `tiles=0-46`), which the game reads as it reads a resource pack's, and a player's pack can still
replace them. Pick in code what those rules can't say. The hook's notes are in the
[hook notes](../../reference/hook-notes.md#face-sprite-pickers).
