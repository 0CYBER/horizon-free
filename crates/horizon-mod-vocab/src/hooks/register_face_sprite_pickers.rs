//! The `register_face_sprite_pickers` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Connected textures a mod picks per position (Create's `ConnectedTextureBehaviour`):
    /// `register(picker, blocks, sprites)`, and the chunk mesher asks `picker` for the sprite of
    /// each face of `blocks` that draws one of `sprites`, from the block's position, state and
    /// neighbours, on its worker threads. Blocks are ids, a mod's or vanilla's, and a later
    /// registration for a block replaces the earlier one. Asked once at start on the client,
    /// before resources load; every resource load, a pack reload included, puts `sprites` in the
    /// block atlas and applies the registrations again. An id no block has is logged and skipped.
    ///
    /// Not on wasm: pickers run on the meshing workers once per face, which a wasm call per face
    /// would slow past what meshing affords.
    #[notes = r#"## Face sprite pickers

A face sprite picker draws connected textures that only the mod knows how to join, as Create's
`ConnectedTextureBehaviour` and `CTSpriteShiftEntry` do: an Item Vault joins the blocks of its own multiblock,
a Fluid Tank's window depends on the tank's shape, and a casing joins casings of its own kind. Resource-pack
connected textures (OptiFine's CTM, Fusion) can join by block or by complete block state; a picker can compare
selected state properties and other context.
`Hooks::register_face_sprite_pickers` registers a picker for some blocks and a list of block atlas sprites once at
start. Each time a section meshes, every face of those blocks whose sprite is one of the list asks the picker's
`pick(face, level)`, which answers `SpritePick::Keep` or `SpritePick::Sprite { sprite, uv }`: another sprite of
the list, the face's texture squeezed into the rectangle `uv` of it.

```rust,ignore
struct Casing;
impl FaceSpritePicker for Casing {
    fn pick(&self, face: &PickedFace<'_>, level: &dyn BlockAndTintGetter) -> SpritePick {
        // On the sides, join the casing above: the lower of the two tiles stacked in sprite 1.
        let above = level.block_state([face.pos[0], face.pos[1] + 1, face.pos[2]]);
        if matches!(face.side, Direction::Up | Direction::Down) || above.block() != face.state.block() {
            return SpritePick::Keep;
        }
        SpritePick::Sprite { sprite: 1, uv: [0.0, 0.5, 1.0, 1.0] }
    }
}

fn register_face_sprite_pickers(
    &self,
    _context: &RegistrationContext,
    event: &mut RegisterFaceSpritePickersEvent<'_>,
) {
    event.pickers.register(
        Arc::new(Casing),
        vec!["mymod:casing".into()],
        vec!["mymod:block/casing".into(), "mymod:block/casing_connected".into()],
    );
}
```

`face.sprite` is the index in the list of the face's own sprite, so one picker can serve a block whose sides and
ends differ. Every sprite in the list goes into the block atlas at each resource load, a sheet of tiles that no
model names included, and a pick naming an index past the list or a `uv` outside 0 to 1 keeps the face as it was,
with one log line. The new sprite takes the face's tint, light, shading and render pass. A face drawn with an
accepted `SpritePick::Sprite` skips resource-pack connected textures; faces answered with `SpritePick::Keep`, and the
block's other faces, keep them.

`level` reads the section's chunk and its eight neighbours, as a block tint source's does: block states, which
`face.state.property(face.metadata, "...")` and `level.block_state(pos).property(face.metadata, "...")` read the
properties of (Create keeps a vault's and a tank's shape in them), fluids and light. Block entities are not part of
it. A block change remeshes every block within one of it, so a pick that reads the six neighbours of the face's
block and the diagonals between them stays up to date. The picker runs on the meshing workers, so it keeps no
mutable state and gets no `Host`; one that panics is asked no more. Blocks no picker names, and every block while
no mod registers one, mesh as before and never call into a mod."#]
    #[hook(side = "client", contract = "listen", context = "registration")]
    fn register_face_sprite_pickers();
}
