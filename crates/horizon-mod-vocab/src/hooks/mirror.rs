//! The `mirror` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A structure template is about to place the block `state` at `pos` mirrored by `mirror`
    /// (`BlockBehaviour.mirror`, where vanilla runs `state.mirror(mirror).rotate(rotation)`):
    /// `mirrored` starts at the game's own answer (vanilla's table, or a mod block's
    /// template's). Set it to another state of the same block to use that instead; `rotate` is
    /// asked next, with that state. A state of another block, or one the game does not have, is
    /// refused and the game's answer kept. Asked where `rotate` is for a template's blocks. A
    /// whole template that is not mirrored asks with `StructureMirror::None` too, as vanilla's
    /// `placeInWorld` does: answer with the same state then. A legacy piece that is not mirrored
    /// does not ask, as vanilla's `placeBlock`. Server-side, on the worldgen worker threads and on the
    /// server thread, with the server's worldgen `context`: no `Host`, no writes;
    /// `context.state_with_property` builds states. A panicking part is contained and the game's
    /// answer kept. Diverges from upstream: new hook.
    #[notes = r#"## Mirrored block states

- **`BlockPart::mirror(context, event)`** (`MirrorEvent { state, pos, mirror }`, `event.mirrored`): vanilla's `BlockBehaviour.mirror(state, mirror)`, asked as a structure template places a block, where vanilla runs `state.mirror(mirror).rotate(rotation)`. `event.state` is the state the template holds, `event.pos` is where the block goes and `event.mirror` the template's mirror: `LeftRight` swaps north and south, `FrontBack` east and west. `event.mirrored` starts at the game's own mirrored state; set it to another state of the same block, typically built with `context.state_with_property(event.state, "hinge", "left")`, to use that instead. `BlockPart::rotate` is asked next, with that state. A state of another block, or one this game does not have, is refused with a warning and the game's answer kept.
- **Where it is asked.** World generation's structures (`StructureTemplate.placeInWorld`, and the legacy pieces' `placeBlock` when the piece is mirrored), `/place template` and the structure block, and the snapshots the host's `structure_template` reads. As in vanilla, a whole template that is not mirrored asks with `StructureMirror::None`: answer with the same state then. A legacy piece that is not mirrored does not ask. A template's filters and jigsaw connectors turn their blocks without mirroring them, so they ask only `rotate`.
- **What it reads.** The same worldgen `context` as `rotate`, on the worldgen worker threads and the server thread, so it is a pure function of its inputs: the same seed gives the same world.
- **Panics.** A panicking part is contained with a warning and the game's answer kept.
- **Cost.** With no part subscribed, one subscription check per placed block; with one, a table lookup and the state conversions per placed block."#]
    #[hook(
        side = "server",
        contract = "collect",
        out = "mirrored",
        context = "worldgen",
        scope = "block",
        key = "state",
        target = "mod_api::world::rotation::native_mirror"
    )]
    fn mirror();
}
