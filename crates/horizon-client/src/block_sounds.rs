//! A block state's sound type as its parts answer (`IBlockExtension.getSoundType`): what the game
//! reads to play a block's step, fall, place or break sound, or a sniffer's dig.
use crate::biome::Biomes;
use crate::blocks::{BlockFacts, Sounds};
use crate::command::args::Registries;
use crate::items::Items;
use crate::mobs::{Mob, MobWorld};
use crate::motion::FluidResources;
use crate::world::World;
use horizon_core::{dimension::Dimension, position::BlockPos};
use horizon_world::{
    level::Behaviours,
    native_load_context::{LoopContext, LoopSide},
    registry::{BlockRegistry, BlockStateId},
};
use mod_api::{BlockSoundCause, BlockSoundType};
use std::sync::Arc;

/// Read-only view of the level on the side asking for a block's sound type
/// (`IBlockExtension.getSoundType`). Reads blocks, states, light, fluids, weather, enabled
/// features, tags and resident block entities without loading chunks or borrowing mutable game
/// state.
pub struct SoundLevel<'a> {
    pub loop_context: &'a LoopContext,
    pub world: &'a World,
    pub registry: &'a BlockRegistry,
    pub facts: Option<&'a BlockFacts>,
    pub fluid_tables: Option<&'a FluidResources>,
    pub behaviours: Option<&'a Behaviours>,
    pub biomes: Option<&'a Biomes>,
    pub items: Option<&'a Items>,
    pub block_registries: Option<&'a Registries>,
    pub enabled_features: Option<&'a Arc<[String]>>,
    pub api_level: Option<mod_api::LevelRef>,
    pub dimension: Dimension,
    pub raining: bool,
    pub client_side: bool,
}

impl<'a> SoundLevel<'a> {
    /// Build a read-only sound level view from a mob simulation's `MobWorld`.
    pub fn from_mob_world(w: &MobWorld<'a>) -> Self {
        let dimension = match w.level {
            horizon_core::LevelKey::NETHER => Dimension::Nether,
            horizon_core::LevelKey::END => Dimension::End,
            _ => Dimension::Overworld,
        };
        Self {
            loop_context: w.loop_context,
            world: w.world,
            registry: w.registry,
            facts: Some(w.facts),
            fluid_tables: Some(w.fluid_tables),
            behaviours: w.behaviours,
            biomes: Some(w.biomes),
            items: w.items,
            block_registries: w.block_registries,
            enabled_features: w.enabled_features,
            api_level: w.api_level,
            dimension,
            raining: w.raining,
            client_side: w.loop_context.side() == LoopSide::Client,
        }
    }
}

/// The sound type of a block state (`IBlockExtension.getSoundType`) is being read to play the
/// sound `cause` names. `sound` starts as the state's own and the block's parts may change it; an
/// answer whose volume or pitch is not finite and at least 0, or with an event that is not a
/// `namespace:path` id, is dropped whole for the state's own. `entity` is the stepping, landing,
/// placing or digging entity's id and type, `None` for a break or a placement by no entity. Fires
/// on the side that plays the sound, so a listener must be a pure function of its inputs.
#[inline(never)]
pub fn native_sound_type(
    context: &LoopContext,
    pos: BlockPos,
    state: BlockStateId,
    entity: Option<(u32, &str)>,
    cause: BlockSoundCause,
    sound: &mut BlockSoundType,
) {
    crate::native_client_hooks::sound_type(context, pos, state, entity, cause, sound);
}

/// `sounds`, a state's own sound type (`BlockState.getSoundType()`), as the mod API's record.
pub fn own(sounds: &Sounds) -> BlockSoundType {
    BlockSoundType {
        volume: sounds.volume,
        pitch: sounds.pitch,
        break_sound: Arc::clone(&sounds.break_sound),
        step: Arc::clone(&sounds.step),
        place: Arc::clone(&sounds.place),
        hit: Arc::clone(&sounds.hit),
        fall: Arc::clone(&sounds.fall),
    }
}

/// The sound type of `state` at `pos` for `cause`: the state's own (`facts`), through
/// [`native_sound_type`].
pub fn sound_type(
    context: &LoopContext,
    facts: &BlockFacts,
    pos: BlockPos,
    state: BlockStateId,
    entity: Option<(u32, &str)>,
    cause: BlockSoundCause,
) -> BlockSoundType {
    let mut sound = own(&facts.get(state).sounds);
    native_sound_type(context, pos, state, entity, cause, &mut sound);
    sound
}

/// Ask both generations in order, starting with the state's own sound type.
pub fn sound_type_v2(
    level: &SoundLevel<'_>,
    facts: &BlockFacts,
    pos: BlockPos,
    state: BlockStateId,
    entity: Option<(u32, &str)>,
    cause: BlockSoundCause,
) -> BlockSoundType {
    let mut sound = own(&facts.get(state).sounds);
    crate::native_client_hooks::sound_type_v2(level, pos, state, entity, cause, &mut sound);
    sound
}

impl MobWorld<'_> {
    /// The sound type of `state` at `pos` that the mob `m` steps or lands on (`cause`), as the
    /// block's parts answer.
    pub(crate) fn block_sound_type(
        &self,
        m: &Mob,
        [x, y, z]: [i32; 3],
        state: BlockStateId,
        cause: BlockSoundCause,
    ) -> BlockSoundType {
        let (pos, entity) = (BlockPos::new(x, y, z), Some((m.id, m.kind.id.as_str())));
        let level = SoundLevel::from_mob_world(self);
        sound_type_v2(&level, self.facts, pos, state, entity, cause)
    }
}
