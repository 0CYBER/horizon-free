//! Core generator, LOD source, proto access, and worker context traits and types.
use crate::{chunk::Chunk, light::LightTables, mesher::MeshTables, section_mask::SectionMask};
use std::sync::Arc;

/// How long a worker waits with nothing to do before it gives back its
/// generator's scratch buffers ([`ChunkGenerator::idle`]).
pub const IDLE_RELEASE: std::time::Duration = std::time::Duration::from_secs(5);

/// A chunk under generation, opaque to the streamer.
pub type Proto = Box<dyn std::any::Any + Send>;
/// `ChunkGenerator::forget_starts_of` of a streamer's generator.
pub(super) type ForgetStartsOf = dyn Fn(&dyn Fn(i32, i32) -> bool) + Send + Sync;

/// A proto checked out for saving, before its worker takes ownership.
pub struct ProtoSave {
    pub pos: (i32, i32),
    pub proto: Proto,
}

/// Borrowed, read-only generation state, before serialization on the save worker.
/// Fields synthesized only by the encoder are not available through this view.
pub struct ProtoSnapshot<'a> {
    pub dimension: &'a str,
    pub pos: [i32; 2],
    pub proto: &'a Proto,
    pub access: &'a dyn ProtoAccess,
    pub status: horizon_world::chunk_status::ChunkStatus,
}
impl ProtoSnapshot<'_> {
    pub fn block(&self, pos: [i32; 3]) -> Option<u32> {
        self.access.block(self.proto, pos)
    }
}
/// Chunk generation in vanilla's stages: a neighbour-independent proto chunk
/// (biomes, noise, surface, carvers), decoration of a 3x3 neighbourhood
/// (FEATURES, which may write into neighbours), then conversion of a chunk
/// whose eight neighbours are decorated into a final column. Implementations
/// must be thread-safe; each worker of the shared pool
/// (`horizon_threads::jobs`) keeps one `Worker` per streamer, shared with the streamer's
/// forks ([`Streaming::fork`]).
pub trait ChunkGenerator: Send + Sync + 'static {
    type Worker: Send + 'static;
    fn worker(&self) -> Self::Worker;
    /// The persistent wrapper supplies starts from their owning chunk, in every dimension.
    fn set_saved_starts(
        &self,
        _source: Arc<horizon_world::worldgen::generator::SavedStructureStarts>,
    ) {
    }
    fn lod_sampler(self: Arc<Self>) -> Box<dyn LodSampler>
    where
        Self: Sized,
    {
        let worker = self.worker();
        Box::new(GeneratorSampler {
            generator: self,
            worker,
        })
    }
    /// An undecorated far-terrain column, without allocating gameplay chunks.
    fn lod_surface(
        &self,
        _worker: &mut Self::Worker,
        _x: i32,
        _z: i32,
    ) -> Option<crate::lod::Surface> {
        None
    }
    /// A previously saved final chunk, bypassing generation.
    fn load(&self, _x: i32, _z: i32) -> Option<Chunk> {
        None
    }
    /// `load` for a chunk that is generated already, and whether one may be saved that did not
    /// read: the generated one is then a stand-in for it ([`Chunk::stand_in`]).
    fn load_again(&self, x: i32, z: i32) -> (Option<Chunk>, bool) {
        (self.load(x, z), false)
    }
    /// The entities saved for a chunk apart from its terrain, for one that is generated: `load`
    /// returns a saved chunk's with it.
    fn read_entities(&self, _chunk: &mut Chunk) {}
    fn accept_entities(&self, _chunk: &mut Chunk) {}
    /// What a loaded chunk needs from the generator before the game uses it,
    /// on the worker that loaded it.
    fn prepare_loaded(&self, _worker: &mut Self::Worker, _chunk: &Chunk) {}
    /// The worker has had nothing to do for [`IDLE_RELEASE`]: give back what
    /// it keeps between jobs only to go faster.
    fn idle(&self, _worker: &mut Self::Worker) {}
    /// Every worker has had nothing to do for [`IDLE_RELEASE`]: give back the
    /// caches the workers share, which only spare work for chunks generated
    /// next to each other in a run. Results do not change.
    fn all_idle(&self) {}
    /// Nobody is near the chunks generated so far (an empty server): drop the structure starts
    /// kept for them, which later chunks next to them would otherwise read again. Their own
    /// chunks saved them, and a start is read back from there when it is needed.
    fn forget_kept_starts(&self) {}
    /// [`Self::forget_kept_starts`] for the chunks `which` names.
    fn forget_starts_of(&self, _which: &dyn Fn(i32, i32) -> bool) {}
    /// The chunks around those `which` names are generated: drop what the workers share only to
    /// sample their biomes less often. Results do not change.
    fn forget_samples_of(&self, _which: &dyn Fn(i32, i32) -> bool) {}
    fn proto(&self, worker: &mut Self::Worker, x: i32, z: i32) -> Proto;
    fn decorates(&self) -> bool {
        false
    }
    /// Decorate `region[4]`; the region is row-major (dz, dx) around it.
    fn decorate(&self, _worker: &mut Self::Worker, _region: &mut [Proto; 9]) {}
    /// Whether a chunk next to final ones (loaded from the save, as the
    /// chunks of a world an older version made) is decorated, its features
    /// spilling into them (`proto_beside_final`, `final_writes`), as vanilla's
    /// are; otherwise it is left undecorated.
    fn decorates_beside_final(&self) -> bool {
        false
    }
    /// The proto chunk of a final chunk, for a decoration region to hold: its
    /// blocks are `snapshot`'s.
    fn proto_beside_final(&self, _worker: &mut Self::Worker, _snapshot: &Chunk) -> Option<Proto> {
        None
    }
    /// What decoration wrote into the proto chunk of a final chunk: the blocks
    /// that differ from `snapshot`, as `([x, y, z], state)`.
    fn final_writes(&self, _snapshot: &Chunk, _proto: &Proto) -> Vec<([i32; 3], u32)> {
        Vec::new()
    }
    /// The block entities decoration made at the blocks `writes` put into a
    /// final chunk (a chest of a structure piece, a spawner), with their
    /// contents.
    fn final_block_entities(
        &self,
        _entries: &[(&Proto, &[([i32; 3], u32)])],
    ) -> Vec<((i32, i32, i32), crate::chunk::block_entity::BlockEntity)> {
        Vec::new()
    }
    fn finish(&self, proto: Proto) -> Chunk;
    /// Whether `proto` has been decorated (a saved one can come back decorated).
    fn is_decorated(&self, _proto: &Proto) -> bool {
        false
    }
    /// Generation status of a proto that can be saved, if known.
    fn proto_status(&self, _proto: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus> {
        None
    }
    /// Whether a proto chunk holds a generated column. A generator whose
    /// `proto` can fail says so here: the record of a failed generation is
    /// never decorated, finished or saved, and the column stays ungenerated
    /// and is asked for again, as vanilla leaves a chunk whose generation
    /// threw at its status instead of writing an empty one.
    fn generated(&self, _proto: &Proto) -> bool {
        true
    }
    /// Read an absolute block position from the proto without making a column copy.
    fn proto_block(&self, _proto: &Proto, _pos: [i32; 3]) -> Option<u32> {
        None
    }
    /// What to save of a proto chunk dropped before it became final.
    /// A decorated proto chunk's blocks as a column, to light a finished
    /// neighbour against (vanilla lights with neighbours at FEATURES).
    fn light_view(&self, _proto: &Proto) -> Option<Chunk> {
        None
    }
    /// A decorated proto chunk's column sections (`Chunk::sections`
    /// indexes) holding a block other than air: what its neighbours' light
    /// layers count once it is at INITIALIZE_LIGHT.
    fn non_air_sections(&self, _proto: &Proto) -> Option<SectionMask> {
        None
    }
    /// What the generator's shared caches hold: (name, entries, bytes, if
    /// known), for `horizon-ctl memory`.
    fn cache_census(&self) -> Vec<(&'static str, usize, Option<usize>)> {
        Vec::new()
    }
    /// A proto chunk's heap bytes by part, and its sections by bits per
    /// block, for `horizon-ctl memory` (`ProtoChunk::heap_bytes`).
    fn proto_heap_bytes(&self, _proto: &Proto) -> ([usize; 6], [usize; 16]) {
        ([0; 6], [0; 16])
    }
    fn saved_proto(&self, _proto: &Proto) -> Option<crate::chunk::SavedProto> {
        None
    }
    /// A proto chunk for [`Self::restore_proto`] to put `saved` onto, made without generating
    /// what `saved` replaces. None generates it with [`Self::proto`].
    fn resume_proto(
        &self,
        _worker: &mut Self::Worker,
        _saved: &crate::chunk::SavedProto,
    ) -> Option<Proto> {
        None
    }
    /// Put a saved proto chunk's state back onto `proto`.
    fn restore_proto(&self, _proto: &mut Proto, _saved: crate::chunk::SavedProto) {}
    /// Marks `proto` as made because its saved chunk did not read ([`Chunk::stand_in`]): the chunk
    /// it finishes as, and what is saved of it before, keep the mark.
    fn mark_stand_in(&self, proto: &mut Proto) {
        if let Some(chunk) = proto.downcast_mut::<Chunk>() {
            chunk.stand_in = true;
        }
    }
    /// Save proto chunks decoration wrote to, so that they come back as they
    /// were: generating them again would lose those writes.
    fn save_protos(&self, _protos: &[&Proto]) {}
    /// Save a column that finished after the player moved away: its
    /// neighbours' decoration is done, so it can't be generated again.
    fn save_finished(&self, _chunk: Chunk) {}
}
pub type LodDetail = ((i32, i32), Arc<[crate::lod::Column; 256]>);

/// Independent, thread-owned far-terrain sampling state.
pub trait LodSampler: Send {
    /// Independent sampling state; native detail generation stays with the owner.
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        None
    }
    fn request_detail(&mut self, _chunks: &[(i32, i32)], _center: [i32; 2]) {}
    fn drain_details(&mut self) -> Vec<LodDetail> {
        Vec::new()
    }
    /// Set once the far terrain is going away, for this sampler and its forks:
    /// nothing reads what they return any more, so long reads end early.
    fn set_stop(&mut self, _stop: &Arc<std::sync::atomic::AtomicBool>) {}
    /// Nothing was asked of it for a while: drop what the next request can read again.
    fn rest(&mut self) {}
    /// A loaded chunk's summary, made on the far-terrain worker.
    fn observed(&mut self, _key: (i32, i32), _columns: &Arc<[crate::lod::Column; 256]>) {}
    /// Reduced far detail (`graphics::FarDetail::Reduced`): `grid` may then
    /// approximate wide cells.
    fn set_approximate(&mut self, _approximate: bool) {}
    /// Caps the coarsest tile stride that reads saved chunks instead of the
    /// generator (used by servers whose tile cache tracks a fixed set of
    /// saved strides).
    fn set_max_saved_stride(&mut self, _stride: i32) {}
    fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface>;
    fn column(&mut self, x: i32, z: i32) -> crate::lod::Column {
        crate::lod::Column::from_surface(self.sample(x, z))
    }
    fn reduced_column(&mut self, x: i32, z: i32, _width: i32) -> crate::lod::Column {
        self.column(x, z)
    }
    /// `side` x `side` columns from (`x`, `z`), `stride` blocks apart; none
    /// when sampling failed and should be tried again later.
    fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<crate::lod::Column> {
        let mut columns = Vec::with_capacity(side * side);
        for dz in 0..side {
            for dx in 0..side {
                columns.push(self.reduced_column(
                    x + dx as i32 * stride,
                    z + dz as i32 * stride,
                    stride,
                ));
            }
        }
        columns
    }
}
pub trait LodSource: Send + Sync {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler>;
    /// Whether its samplers' `observed` chunks become its own (a server's
    /// kept terrain): tiles sampled without one are sampled again.
    fn keeps_observed(&self) -> bool {
        false
    }
    fn invalidated(&self) -> bool {
        false
    }
    fn validation_accepted(&self) -> bool {
        false
    }
    /// How many sampling threads it wants, when not what the machine's cores
    /// give (`lod::sampling_threads`): a source whose samplers wait for a
    /// server's reply, one request each, takes no CPU while they wait, so a
    /// machine with few cores still keeps as many requests waiting as the
    /// server allows.
    fn waiting_samplers(&self) -> Option<usize> {
        None
    }
}
pub(super) struct GeneratorSampler<G: ChunkGenerator> {
    generator: Arc<G>,
    worker: G::Worker,
}
impl<G: ChunkGenerator> LodSampler for GeneratorSampler<G> {
    fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface> {
        self.generator.lod_surface(&mut self.worker, x, z)
    }
}
impl<G: ChunkGenerator> LodSource for G {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        ChunkGenerator::lod_sampler(self)
    }
}
/// The generator's saving, for the streamer (which doesn't know its type).
/// Read-only access to checked-out generation state.
pub trait ProtoAccess: Send + Sync {
    fn status(&self, proto: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus>;
    fn block(&self, proto: &Proto, pos: [i32; 3]) -> Option<u32>;
}
impl<G: ChunkGenerator> ProtoAccess for G {
    fn status(&self, proto: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus> {
        self.proto_status(proto)
    }
    fn block(&self, proto: &Proto, pos: [i32; 3]) -> Option<u32> {
        self.proto_block(proto, pos)
    }
}
/// A streamer's hold on a chunk of a level that several streamers share ([`Streaming::own`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tenure {
    /// Which stretch of holding the chunk this is: another number once any other streamer may have held it, and
    /// never one given before, by whatever [`Streaming::own`] was set.
    pub since: u64,
    /// Whether the chunk may be in this streamer's world now: not while the holder before still has it, nor
    /// while this one is giving it up.
    pub open: bool,
}
/// [`Streaming::own`]: what the streamer holds of a chunk, `None` for one that is not its own.
pub type Own = Arc<dyn Fn(i32, i32) -> Option<Tenure> + Send + Sync>;
pub(super) trait Saves: LodSource + ProtoAccess {
    fn save_protos(&self, protos: &[&Proto]);
    fn save_finished(&self, chunk: Chunk);
    fn accept_entities(&self, chunk: &mut Chunk);
}
impl<G: ChunkGenerator> Saves for G {
    fn save_protos(&self, protos: &[&Proto]) {
        ChunkGenerator::save_protos(self, protos);
    }
    fn accept_entities(&self, chunk: &mut Chunk) {
        ChunkGenerator::accept_entities(self, chunk);
    }
    fn save_finished(&self, chunk: Chunk) {
        ChunkGenerator::save_finished(self, chunk);
    }
}

pub struct WorkerContext {
    pub assets: Arc<crate::assets::Assets>,
    pub render: Arc<crate::assets::RenderAssets>,
    pub tables: Arc<MeshTables>,
    pub biomes: Arc<crate::biome::Biomes>,
    pub light: Arc<LightTables>,
    /// The block states a mod hides from the mesher, by state id (`Mesher::hidden_states`); empty
    /// for none.
    pub hidden_states: Arc<[bool]>,
    /// The client `BlockPart` answers the mesher reads (`Mesher::part_tables`); empty for none.
    pub part_tables: Arc<crate::mesher::part_tables::PartTables>,
}
