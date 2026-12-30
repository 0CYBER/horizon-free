//! Chunk sections, saved chunks and chunk erasure for native mods: a column's blocks, biomes and
//! light as text palettes (`chunk_sections`), the same read from the region files off the tick
//! (`level_read_saved_chunk`), and the saved chunks erased while the server runs (`level_delete_chunks`).
use super::Game;
use horizon_client::blocks::BlockFacts;
use horizon_client::fast_hash::FxHashMap;
use horizon_client::{chunk::Chunk, save::SaveDir, world::World};
use horizon_world::registry::{BlockRegistry, BlockStateId};
use mod_api::{ChunkRef, LevelRef, SavedChunkState, SectionData};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

/// Reads that wait for their mod at once.
const MAX_READS: usize = 256;
/// How long a finished or running read waits to be taken before it is dropped.
const READ_LIFETIME: Duration = Duration::from_secs(600);
/// Threads that read saved chunks.
const READERS: usize = 2;
/// The most chunks one `level_delete_chunks` takes.
const MAX_DELETES: usize = 4096;

/// What `sections_of` needs to name a chunk's states and biomes.
pub(super) struct SectionTables<'a> {
    pub registry: &'a BlockRegistry,
    pub facts: &'a BlockFacts,
    pub biomes: &'a horizon_client::biome::Biomes,
    /// Air, cave air and void air.
    pub airs: [BlockStateId; 3],
    /// Whether the level has sky light.
    pub sky_light: bool,
}

/// Every section of `chunk`, bottom to top, as a mod reads it.
pub(super) fn sections_of(chunk: &Chunk, tables: &SectionTables<'_>) -> Vec<SectionData> {
    let lit = chunk.lit || chunk.light_loaded;
    let first = chunk.min_y() >> 4;
    let mut out = Vec::with_capacity(chunk.sections.len());
    for index in 0..chunk.sections.len() {
        let y0 = (first + index as i32) * 16;
        let mut states: Vec<BlockStateId> = Vec::new();
        let mut counts: Vec<u32> = Vec::new();
        // Block -> palette slot. A run of the same block (air, stone) skips the lookup, the rest uses the fast hasher:
        // a SipHash lookup per block was about a third of the time of reading a chunk (squaremap profile, 2026-12-02).
        let mut slots: FxHashMap<u32, u16> = FxHashMap::default();
        let mut last: Option<(u32, u16)> = None;
        let mut blocks = Vec::with_capacity(4096);
        let mut block_light = vec![0u8; 2048];
        let mut sky_light = vec![0u8; 2048];
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let id = chunk.block(x, y0 + y, z);
                    let slot = match last {
                        Some((prev, slot)) if prev == id.0 => slot,
                        _ => {
                            let slot = *slots.entry(id.0).or_insert_with(|| {
                                states.push(id);
                                counts.push(0);
                                (states.len() - 1) as u16
                            });
                            last = Some((id.0, slot));
                            slot
                        }
                    };
                    counts[slot as usize] += 1;
                    blocks.push(slot);
                    if lit {
                        let at = ((y << 8) | (z << 4) | x) as usize;
                        let light = chunk.light(x, y0 + y, z);
                        let shift = (at & 1) as u32 * 4;
                        block_light[at >> 1] |= (light & 15) << shift;
                        sky_light[at >> 1] |= (light >> 4) << shift;
                    }
                }
            }
        }
        let mut non_empty = 0u32;
        let mut fluid = 0u32;
        for (state, count) in states.iter().zip(&counts) {
            if !tables.airs.contains(state) {
                non_empty += count;
            }
            if tables.facts.get(*state).fluid_level > 0 {
                fluid += count;
            }
        }
        let block_palette = states
            .iter()
            .map(|id| {
                tables
                    .registry
                    .state(*id)
                    .map(super::native_block_states::serialize)
                    .unwrap_or_default()
            })
            .collect();
        let mut biome_ids: Vec<u16> = Vec::new();
        let mut biomes = Vec::with_capacity(64);
        for qy in 0..4 {
            for qz in 0..4 {
                for qx in 0..4 {
                    let biome = chunk.biome(qx * 4, y0 + qy * 4, qz * 4);
                    let slot = match biome_ids.iter().position(|b| *b == biome) {
                        Some(slot) => slot,
                        None => {
                            biome_ids.push(biome);
                            biome_ids.len() - 1
                        }
                    };
                    biomes.push(slot as u8);
                }
            }
        }
        out.push(SectionData {
            y: first + index as i32,
            non_empty_blocks: non_empty as u16,
            fluid_cells: fluid as u16,
            block_palette,
            blocks,
            biome_palette: biome_ids
                .iter()
                .map(|id| tables.biomes.get(*id).name.clone())
                .collect(),
            biomes,
            block_light: lit.then_some(block_light),
            sky_light: (lit && tables.sky_light).then_some(sky_light),
        });
    }
    out
}

/// A read of a saved chunk: running on a reader, or finished with the chunk (None: not saved).
enum Slot {
    Running,
    Done(Option<Box<Chunk>>),
}

struct Entry {
    level: LevelRef,
    at: Instant,
    slot: Slot,
}

fn live_read(
    entries: &mut HashMap<u64, Entry>,
    level: LevelRef,
    read: u64,
    now: Instant,
) -> Option<&Entry> {
    if now.duration_since(entries.get(&read)?.at) >= READ_LIFETIME {
        entries.remove(&read);
        return None;
    }
    entries.get(&read).filter(|e| e.level == level)
}

struct Job {
    id: u64,
    save: Arc<SaveDir>,
    registry: BlockRegistry,
    biomes: Arc<horizon_client::biome::Biomes>,
    pos: (i32, i32),
}

struct Reads {
    next: Mutex<u64>,
    entries: Arc<Mutex<HashMap<u64, Entry>>>,
    jobs: mpsc::Sender<Job>,
}

/// The reads of every level, shared by the one game in the process; ids are never given twice.
fn reads() -> &'static Reads {
    static READS: OnceLock<Reads> = OnceLock::new();
    READS.get_or_init(|| {
        let (jobs, queue) = mpsc::channel::<Job>();
        let queue = Arc::new(Mutex::new(queue));
        let entries: Arc<Mutex<HashMap<u64, Entry>>> = Arc::default();
        for n in 0..READERS {
            let (queue, entries) = (queue.clone(), entries.clone());
            let _ = std::thread::Builder::new()
                .name(format!("horizon-saved-chunk-{n}"))
                .spawn(move || {
                    loop {
                        // The queue lock is held only while waiting for the next job.
                        let job = match queue.lock() {
                            Ok(queue) => queue.recv(),
                            Err(_) => return,
                        };
                        let Ok(job) = job else {
                            return;
                        };
                        let chunk = job
                            .save
                            .load_far(job.pos.0, job.pos.1, &job.registry, &job.biomes)
                            .map(Box::new);
                        if let Ok(mut entries) = entries.lock()
                            && let Some(entry) = entries.get_mut(&job.id)
                        {
                            entry.slot = Slot::Done(chunk);
                        }
                    }
                });
        }
        Reads {
            next: Mutex::new(1),
            entries,
            jobs,
        }
    })
}

impl Game<'_> {
    fn section_tables(&self, world: &World) -> Option<SectionTables<'_>> {
        let registry = &self.pack.assets.registry;
        Some(SectionTables {
            registry,
            facts: self.res.facts(),
            biomes: world_biomes!(self),
            airs: [
                registry.default_state("minecraft:air")?,
                registry.default_state("minecraft:cave_air")?,
                registry.default_state("minecraft:void_air")?,
            ],
            sky_light: world.shape.sky_light,
        })
    }

    /// `chunk_sections`: the sections of a loaded chunk of the level in place, or on a client
    /// of the level it shows or one it views.
    pub(super) fn chunk_sections(&self, chunk: ChunkRef) -> Option<Vec<SectionData>> {
        let world = self.native_level_view_world(chunk.level())?;
        let [x, z] = chunk.pos();
        let loaded = world.chunks.get(&(x, z))?;
        Some(sections_of(loaded, &self.section_tables(world)?))
    }

    /// Whether a mod may read or erase saved chunks of `level`: the level in place of a server.
    fn saved_chunks_allowed(&self, level: LevelRef) -> bool {
        self.is_logical_server()
            && self.level_handle_current(level)
            && self.dim.key() == level.dimension()
    }

    /// `level_read_saved_chunk`: queue the read of the saved chunk `pos` and give its id.
    pub(super) fn level_read_saved_chunk(&mut self, level: LevelRef, pos: [i32; 2]) -> Option<u64> {
        if !self.saved_chunks_allowed(level) || !super::native_level_refs::chunk_in_world(pos) {
            return None;
        }
        let reads = reads();
        let id = {
            let mut entries = reads.entries.lock().ok()?;
            let now = Instant::now();
            entries.retain(|_, e| now.duration_since(e.at) < READ_LIFETIME);
            if entries.len() >= MAX_READS {
                return None;
            }
            let mut next = reads.next.lock().ok()?;
            let id = *next;
            *next += 1;
            entries.insert(
                id,
                Entry {
                    level,
                    at: now,
                    slot: Slot::Running,
                },
            );
            id
        };
        let job = Job {
            id,
            save: self.save.clone(),
            registry: self.pack.assets.registry.clone(),
            biomes: world_biomes_arc(self),
            pos: (pos[0], pos[1]),
        };
        if reads.jobs.send(job).is_err() {
            reads.entries.lock().ok()?.remove(&id);
            return None;
        }
        Some(id)
    }

    /// `saved_chunk_state`.
    pub(super) fn level_saved_chunk_state(
        &self,
        level: LevelRef,
        read: u64,
    ) -> Option<SavedChunkState> {
        if !self.saved_chunks_allowed(level) {
            return None;
        }
        let mut entries = reads().entries.lock().ok()?;
        let entry = live_read(&mut entries, level, read, Instant::now())?;
        Some(match &entry.slot {
            Slot::Running => SavedChunkState::Pending,
            Slot::Done(Some(_)) => SavedChunkState::Ready,
            Slot::Done(None) => SavedChunkState::Missing,
        })
    }

    /// `saved_chunk_take`: the sections of a finished read, which is forgotten with this call.
    pub(super) fn level_saved_chunk_take(
        &mut self,
        level: LevelRef,
        read: u64,
    ) -> Option<Vec<SectionData>> {
        if !self.saved_chunks_allowed(level) {
            return None;
        }
        let entry = {
            let mut entries = reads().entries.lock().ok()?;
            let entry = live_read(&mut entries, level, read, Instant::now())?;
            if matches!(entry.slot, Slot::Running) {
                return None;
            }
            entries.remove(&read)?
        };
        let Slot::Done(Some(chunk)) = entry.slot else {
            return None;
        };
        let tables = self.section_tables(&self.world)?;
        let chunk: &Chunk = &chunk;
        Some(sections_of(chunk, &tables))
    }

    /// `level_delete_chunks`: erase the saved chunks that nothing holds.
    pub(super) fn level_delete_chunks(
        &mut self,
        level: LevelRef,
        chunks: &[(i32, i32)],
    ) -> Option<usize> {
        if !self.saved_chunks_allowed(level) || chunks.len() > MAX_DELETES {
            return None;
        }
        let mut erase: Vec<(i32, i32)> = chunks
            .iter()
            .copied()
            // On an aliased level a chunk's records are its stored chunk's.
            .map(|(x, z)| self.world.chunks.canonical((x, z)))
            .filter(|&(x, z)| {
                super::native_level_refs::chunk_in_world([x, z])
                    && !self.world.chunks.contains_key(&(x, z))
                    && !self.streaming.is_commanded(x, z)
                    && !self.streaming.mod_holds(x, z)
                    && !self.chunk_owned_elsewhere((x, z))
            })
            .collect();
        erase.sort_unstable();
        erase.dedup();
        self.save.delete_chunks(&erase).ok()?;
        Some(erase.len())
    }
}

/// The biome table a worker decodes with, as the level in place reads it.
fn world_biomes_arc(game: &Game<'_>) -> Arc<horizon_client::biome::Biomes> {
    match &game.world_biomes {
        Some(biomes) => biomes.clone(),
        None => game.res.biomes().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::api_values::TryIntoApi;
    use super::super::native_entity_refs::tests::with_game;
    use horizon_client::chunk::Chunk;
    use mod_api::SavedChunkState;
    use std::sync::Arc;

    #[test]
    fn a_finished_read_expires_on_lookup_without_another_request() {
        use super::{Entry, READ_LIFETIME, Slot, live_read};
        use mod_api::{DimensionKey, LevelRef, WorldEpoch};
        use std::{collections::HashMap, time::Instant};

        let level = LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD);
        let at = Instant::now();
        let mut entries = HashMap::from([(
            1,
            Entry {
                level,
                at,
                slot: Slot::Done(Some(Box::new(Chunk::empty(0, 0)))),
            },
        )]);
        assert!(live_read(&mut entries, level, 1, at).is_some());
        assert!(live_read(&mut entries, level, 1, at + READ_LIFETIME).is_none());
        assert!(entries.is_empty());
    }

    /// Nibble order: even blocks in the low nibble, as the saved layers store them.
    #[test]
    fn nibble_order_puts_even_blocks_low() {
        let mut bytes = [0u8; 2];
        for (at, light) in [(0usize, 0x3u8), (1, 0x5), (2, 0x7)] {
            bytes[at >> 1] |= light << ((at & 1) as u32 * 4);
        }
        assert_eq!(bytes, [0x53, 0x07]);
    }

    /// `chunk_sections` on a chunk with one stone block at (1, 64, 1): section 4 holds it at index
    /// 17 and counts one non-empty block, section 0 is all air, a chunk that is not loaded gives None.
    #[test]
    #[ignore = "daily"]
    fn chunk_sections_give_palettes_counts_and_refuse_unloaded_chunks() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(1, 64, 1, stone).unwrap();
            let loaded = game.level_chunk_ref(level, [0, 0]).unwrap();
            let sections = loaded.sections(game).unwrap();
            assert!(sections.len() > 4);
            assert!(sections.windows(2).all(|w| w[1].y == w[0].y + 1));
            let low = sections.iter().find(|s| s.y == 0).unwrap();
            assert_eq!(low.non_empty_blocks, 0);
            let section = sections.iter().find(|s| s.y == 4).unwrap();
            assert_eq!(section.blocks.len(), 4096);
            assert_eq!(section.biomes.len(), 64);
            assert_eq!(section.non_empty_blocks, 1);
            assert_eq!(section.fluid_cells, 0);
            let at = usize::from(section.blocks[17]);
            assert_eq!(section.block_palette[at], "minecraft:stone");
            assert!(
                section
                    .biomes
                    .iter()
                    .all(|b| usize::from(*b) < section.biome_palette.len())
            );
            assert_eq!(section.block_light, None, "an unlit chunk has no light");
            let far = game.level_chunk_ref(level, [9, 9]).unwrap();
            assert_eq!(far.sections(game), None);
        });
    }

    /// A saved chunk is read off the tick: pending first, then ready with its light, taken once;
    /// a chunk the save does not hold is missing; and `level_delete_chunks` erases an unloaded
    /// saved chunk at once but leaves a loaded one alone.
    #[test]
    #[ignore = "daily"]
    fn saved_chunks_read_off_the_tick_and_delete_only_unloaded_ones() {
        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let registry = &game.pack.assets.registry.clone();
            let mut saved = Chunk::empty(3, 3);
            saved.lit = true;
            game.save
                .save(&[Arc::new(saved)], registry, game.res.biomes())
                .unwrap();
            let wait = |game: &mut super::Game<'_>, id: u64| {
                for _ in 0..500 {
                    let state = level.saved_chunk_state(game, id).unwrap();
                    if state != SavedChunkState::Pending {
                        return state;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                panic!("the read did not finish");
            };
            let ready = level.read_saved_chunk(game, [3, 3]).unwrap();
            assert_eq!(wait(game, ready), SavedChunkState::Ready);
            let sections = level.saved_chunk_take(game, ready).unwrap();
            assert!(sections.iter().all(|s| s.block_light.is_some()));
            assert_eq!(level.saved_chunk_state(game, ready), None, "taken once");
            assert_eq!(level.saved_chunk_take(game, ready), None);
            let absent = level.read_saved_chunk(game, [40, 40]).unwrap();
            assert_eq!(wait(game, absent), SavedChunkState::Missing);
            assert_eq!(level.saved_chunk_take(game, absent), None);

            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let erased = level.delete_chunks(game, &[(3, 3), (0, 0)]).unwrap();
            assert_eq!(erased, 1, "the loaded chunk stays");
            assert!(game.save.load(3, 3, registry, game.res.biomes()).is_none());
        });
    }

    /// `update_shape` on a fence with stone to its east gives the connected state; nothing is written.
    #[test]
    #[ignore = "daily"]
    fn update_shape_reads_the_state_a_neighbour_gives_without_writing() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let registry = &game.pack.assets.registry;
            let fence = registry.default_state("minecraft:oak_fence").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            game.world.set(1, 64, 1, fence).unwrap();
            let shaped = level
                .update_shape(
                    game,
                    [1, 64, 1],
                    horizon_core::geometry::Direction::East,
                    stone.try_into_api().unwrap(),
                )
                .unwrap();
            let fence_api: mod_api::BlockState = fence.try_into_api().unwrap();
            assert_ne!(shaped, fence_api, "the fence connects east");
            assert_eq!(game.world.block(1, 64, 1), fence);
            assert_eq!(
                level.update_shape(
                    game,
                    [100, 64, 100],
                    horizon_core::geometry::Direction::East,
                    stone.try_into_api().unwrap()
                ),
                None,
                "not loaded"
            );
        });
    }
}
