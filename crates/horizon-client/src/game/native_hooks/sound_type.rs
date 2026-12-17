use super::*;
use horizon_client::block_sounds::SoundLevel;
use mod_api::{BlockSoundCause, BlockSoundType};

/// The read-only level view that `BlockPart::sound_type_v2` reads on either side.
pub(in crate::game) struct SoundView<'a>(pub(in crate::game) &'a SoundLevel<'a>);

impl SoundView<'_> {
    /// `IBlockExtension.getSoundType`: the sound type of `state` at `pos` is being read to play
    /// the sound `cause` names (`entity` is the stepping, landing, placing or digging entity, or
    /// `None` for a break or a placement by no entity). Asked on the side that plays the sound.
    pub(in crate::game) fn native_sound_type_v2(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        entity: Option<(u32, &str)>,
        cause: BlockSoundCause,
        sound: &mut BlockSoundType,
    ) {
        self.fire_sound_type_v2(pos, state, entity, cause, sound);
    }
}
