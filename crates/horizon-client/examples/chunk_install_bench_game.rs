//! Bench-only parent module for the real `remote_chunks.rs`.
//!
//! `ChunkFormat`/`column` are `pub(super)` and `column_with_scratch` is
//! private to `crate::game::remote_chunks` in the `horizon-client` crate
//! (its module declaration is generated private, `Game` is a private struct),
//! so no example target can name them through the library. Including the
//! production file unchanged under a bench-local `game` module is the one
//! route that runs the real install path: every type it names
//! (`Chunk`/`Section`/`Light`/`Streaming`/`World`, palettes, wire packets)
//! is the real `horizon_client_lib` one, and the `Game` below only supplies
//! the field/method surface the file's own `impl Game` blocks touch. Those
//! blocks are never called here; only `ChunkFormat::column` (which calls the
//! real `column_with_scratch` -> `decode_light_into` -> `copy_nibble_layer`)
//! is driven.
use horizon_client::streaming::Streaming;
use horizon_client::world::World;
use horizon_mod_runtime::attachments::{Holder, ResidentAttachments};
use horizon_protocol::registry::DimensionType;
use horizon_world::registry::BlockStateId;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::Arc;

#[allow(dead_code)]
#[path = "../src/game/network/remote_chunks.rs"]
pub mod remote_chunks;

use remote_chunks::ChunkFormat;

/// The ring-slot index of the game's connection state: it names no column here.
#[derive(Default)]
pub struct RemoteChunkSlots;

#[allow(dead_code)]
impl RemoteChunkSlots {
    fn insert(&mut self, _view_distance: i32, _pos: (i32, i32)) -> Vec<(i32, i32)> {
        Vec::new()
    }
    fn record(&mut self, _view_distance: i32, _pos: (i32, i32)) {}
}

/// The fields of the game's connection state that `remote_chunks.rs` reads.
#[allow(dead_code)]
pub struct RemoteState {
    chunk_center: (i32, i32),
    view_distance: i32,
    chunk_slots: RemoteChunkSlots,
    heard_level: Option<String>,
    chunk_format: Arc<ChunkFormat>,
    attachments: HashMap<Holder, ResidentAttachments>,
}

/// Stand-in for the game's private `Game` struct, with the real `World` and
/// `Streaming` types it holds in production.
#[allow(dead_code)]
pub struct Game<'a> {
    _marker: PhantomData<&'a ()>,
    remote: Option<RemoteState>,
    world: World,
    streaming: Streaming,
}

#[allow(dead_code)]
impl Game<'_> {
    fn native_client_chunk_load(&mut self, _dimension: &str, _chunk: [i32; 2]) {}
    fn native_client_chunk_unload(&mut self, _dimension: &str, _chunk: [i32; 2]) {}
    fn native_client_level(&self) -> Option<mod_api::LevelRef> {
        None
    }
    fn notify_chunk_block_entities_unloaded(
        &mut self,
        _level: mod_api::LevelRef,
        _chunk: (i32, i32),
    ) {
    }
    fn forget_chunk_passages(&mut self, _x: i32, _z: i32) {}
    fn client_jukeboxes_removed(&mut self, _column: (i32, i32)) {}
    fn remote_chunk_in_range(&self, _x: i32, _z: i32) -> bool {
        true
    }
    fn chunk_inside_remote_range(_center: (i32, i32), _distance: i32, _x: i32, _z: i32) -> bool {
        true
    }
    fn forget_remote_columns(
        &mut self,
        _gone: &mut horizon_client::fast_hash::FxHashSet<(i32, i32)>,
        _keep_terrain: bool,
    ) -> Vec<(i32, i32)> {
        Vec::new()
    }
    fn sync_block_entity(
        &mut self,
        _pos: (i32, i32, i32),
        _previous: Option<BlockStateId>,
        _state: BlockStateId,
    ) {
    }
    fn remote_block_entity_data(
        &mut self,
        _pos: [i32; 3],
        _kind: i32,
        _source: mod_api::BlockEntityDataSource,
        _tag: &horizon_core::nbt::Tag,
    ) {
    }
    fn bind_remote_attachment(&mut self, _holder: Holder) {}
    fn ask_chunk_light_emission(&mut self, _key: (i32, i32)) {}
    fn ask_updated_light_emission(&mut self, _key: (i32, i32), _sections: &[usize]) {}
}

/// A production chunk format, behind the one call the bench times.
pub struct BenchFormat(ChunkFormat);

impl BenchFormat {
    pub fn new(dimension: &DimensionType, biome_map: Vec<u16>, biome_bits: u8) -> Self {
        Self(ChunkFormat::new(dimension, biome_map, biome_bits))
    }

    pub fn decode(
        &self,
        packet: &horizon_protocol::packets::play::LevelChunkWithLight,
    ) -> Result<horizon_client::chunk::Chunk, String> {
        self.0.column(packet)
    }
}
