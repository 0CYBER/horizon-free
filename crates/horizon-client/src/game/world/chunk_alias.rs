//! The level chunk alias hook, alone in its module: a `[[native.mixin]]` copy of a replaceable
//! function takes its module's imports with it, so this one imports nothing a mod's copy can't
//! reach.

use std::sync::Arc;

/// Which stored chunk each chunk position of level `dimension` names
/// (`horizon_core::chunk_alias`): none, in vanilla. A mod whose level closes on itself or links
/// two regions replaces this with a `[[native.mixin]]`; the level's chunks, blocks, block
/// entities, scheduled ticks and block events are then stored once and found from any alias.
/// Chunk tickets propagate where they were placed and hold the stored chunks they reach;
/// streaming, saves and `/forceload` key by the stored chunk, and a stored chunk is kept while an
/// alias of it beside the stored ones (`ChunkAlias::aliases_near`) is near a player.
/// Entities stay wherever they walked, so what starts at a stored block and reaches entities acts
/// at the block's alias nearest the nearest player (`ChunkAlias::nearest`): due block ticks,
/// block entity ticks, pistons, sculk listeners, the portal search, entity tracking and the
/// compass needle.
/// `horizon_core::chunk_alias::RepeatX` is the alias of a level whose X repeats.
/// Stored chunks closer than three chunks to an alias of themselves are not supported (a chunk's
/// neighbours would include itself). Asked once each time the server opens the level.
///
/// Worldgen follows it too: only stored chunks own structure starts, a region beside an aliased
/// edge decorates with its neighbours at their aliases and takes in the starts across the edge,
/// and far terrain is asked of the stored columns.
#[horizon_mod_api_macros::replaceable]
pub fn level_chunk_alias_for(
    dimension: &str,
    seed: i64,
) -> Option<Arc<dyn horizon_core::chunk_alias::ChunkAlias>> {
    let _ = (dimension, seed);
    None
}
