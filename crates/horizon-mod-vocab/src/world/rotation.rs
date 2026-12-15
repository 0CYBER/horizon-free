//! A block state mirrored and turned as a structure template places it (vanilla's
//! `BlockState.mirror` and `BlockState.rotate`, and NeoForge's
//! `IBlockExtension.rotate(state, level, pos, rotation)`), which the parts of the state's block
//! may answer in `mirror` and `rotate`.
use crate::{BlockState, StructureMirror, StructureRotation};

/// A structure template is about to place `state` at `pos` mirrored by `mirror`, before it turns
/// it: `mirrored` starts at the game's own mirrored state, and the parts of `state`'s block may
/// set another state of that block.
#[inline(never)]
pub fn native_mirror(
    context: &crate::OwningWorldgen<'_>,
    state: BlockState,
    pos: [i32; 3],
    mirror: StructureMirror,
    mirrored: &mut BlockState,
) {
    crate::dispatch_mirror(context, state, pos, mirror, mirrored);
}

/// A structure template is about to place `state`, already mirrored, at `pos` turned by
/// `rotation`: `rotated` starts at the game's own turned state, and the parts of `state`'s block
/// may set another state of that block.
#[inline(never)]
pub fn native_rotate(
    context: &crate::OwningWorldgen<'_>,
    state: BlockState,
    pos: [i32; 3],
    rotation: StructureRotation,
    rotated: &mut BlockState,
) {
    crate::dispatch_rotate(context, state, pos, rotation, rotated);
}
