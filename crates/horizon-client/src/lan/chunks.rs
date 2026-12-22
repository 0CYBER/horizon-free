//! Encoding resident chunks for the wire: ClientboundLevelChunkWithLightPacket
//! (sections with their paletted containers, block entities and the sky and
//! block DataLayers) and the section block-change batches.
use crate::{
    chunk::{Chunk, ColumnLayout, LevelShape, Light, Section},
    containers::{BlockEntity, ModBlockEntity},
    fast_hash::{FxHashMap, FxHashSet},
    mobs::spawner::{SpawnDataExt, SpawnerExt},
    section_mask::SectionMask,
};
use horizon_core::nbt::{Compound, Tag};
use horizon_protocol::{
    buf::{BitSet, Codec, List, Writer, check_network_nbt, set_bit},
    chunk::{BLOCKS, BlockEntityInfo, ChunkData, Heightmaps, LightData, Paletted, Strategy},
    packets::play::{ChunkBiomeData, LevelChunkWithLight},
    registry::{Builtin, ceil_log2},
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
};

use super::chunk_cache::{self, Gate, Policy, Why, Zone, now_ms, stats};
use super::terrain_view::{self, Neighbours, Rules};

const NON_AIR: u8 = 1;
const FLUID: u8 = 2;
const ENTITY: u8 = 4;

/// A mod block entity's update tag (`BlockEntity.getUpdateTag`), what
/// clients get of it; none sends no tag.
pub type ModUpdateTag = fn([i32; 3], mod_api::LevelRef, &ModBlockEntity) -> Option<Compound>;

/// The vanilla block entity type of a block (BlockEntityType.validBlocks).
pub fn block_entity_type(name: &str) -> Option<&'static str> {
    if crate::block_entity_types::factory_valid(name) == Some(false) {
        return None;
    }
    let n = crate::block_entity_types::factory_block(name).strip_prefix("minecraft:")?;
    Some(match n {
        "chest" => "minecraft:chest",
        "trapped_chest" => "minecraft:trapped_chest",
        "ender_chest" => "minecraft:ender_chest",
        "barrel" => "minecraft:barrel",
        "furnace" => "minecraft:furnace",
        "blast_furnace" => "minecraft:blast_furnace",
        "smoker" => "minecraft:smoker",
        "hopper" => "minecraft:hopper",
        "dispenser" => "minecraft:dispenser",
        "dropper" => "minecraft:dropper",
        "brewing_stand" => "minecraft:brewing_stand",
        "beacon" => "minecraft:beacon",
        "bell" => "minecraft:bell",
        "campfire" | "soul_campfire" => "minecraft:campfire",
        "enchanting_table" => "minecraft:enchanting_table",
        "jukebox" => "minecraft:jukebox",
        "lectern" => "minecraft:lectern",
        "spawner" => "minecraft:mob_spawner",
        "comparator" => "minecraft:comparator",
        "daylight_detector" => "minecraft:daylight_detector",
        "conduit" => "minecraft:conduit",
        "decorated_pot" => "minecraft:decorated_pot",
        "moving_piston" => "minecraft:piston",
        "structure_block" => "minecraft:structure_block",
        "jigsaw" => "minecraft:jigsaw",
        "command_block" | "chain_command_block" | "repeating_command_block" => {
            "minecraft:command_block"
        }
        "end_portal" => "minecraft:end_portal",
        "end_gateway" => "minecraft:end_gateway",
        "sculk_sensor" => "minecraft:sculk_sensor",
        "calibrated_sculk_sensor" => "minecraft:calibrated_sculk_sensor",
        "sculk_catalyst" => "minecraft:sculk_catalyst",
        "sculk_shrieker" => "minecraft:sculk_shrieker",
        "crafter" => "minecraft:crafter",
        "potent_sulfur" => "minecraft:potent_sulfur",
        "chiseled_bookshelf" => "minecraft:chiseled_bookshelf",
        "trial_spawner" => "minecraft:trial_spawner",
        "vault" => "minecraft:vault",
        "beehive" | "bee_nest" => "minecraft:beehive",
        "suspicious_sand" | "suspicious_gravel" => "minecraft:brushable_block",
        "creaking_heart" => "minecraft:creaking_heart",
        "test_block" => "minecraft:test_block",
        "test_instance_block" => "minecraft:test_instance_block",
        n if n.ends_with("shulker_box") => "minecraft:shulker_box",
        n if n.ends_with("_wall_hanging_sign") || n.ends_with("_hanging_sign") => {
            "minecraft:hanging_sign"
        }
        n if n.ends_with("_sign") => "minecraft:sign",
        n if n.ends_with("_banner") => "minecraft:banner",
        n if n.ends_with("_head") || n.ends_with("_skull") => "minecraft:skull",
        n if n.ends_with("_shelf") => "minecraft:shelf",
        n if n.ends_with("copper_golem_statue") => "minecraft:copper_golem_statue",
        _ => return None,
    })
}

/// Per-state facts and registry ids for encoding chunks.
pub struct ChunkEncoder {
    /// What encoding a section needs, shared with the warm-up threads.
    coder: Arc<SectionCoder>,
    /// These state tables never change after construction. Detached encoders share
    /// them with the server while keeping separate wire and heightmap caches.
    /// Block entity type id per state (-1 for none).
    entity_types: Arc<[i32]>,
    /// Vanilla chest types, separate from other containers stored as `BlockEntity::Chest`.
    chest_types: [i32; 3],
    /// A native state's declared type, sent only for a matching instance.
    mod_entities: Arc<[Option<Arc<str>>]>,
    /// The mods' update tags (`native_block_entity_update_tag`).
    pub mod_update_tag: Option<ModUpdateTag>,
    /// The level handle passed to `mod_update_tag` (`LevelRef`).
    pub mod_level: mod_api::LevelRef,
    /// The states with `trial_spawner_state=active`, whose trial spawner
    /// update tag holds `next_mob_spawns_at`.
    pub trial_active: Vec<u32>,
    /// The block registry id of each state's block, for BlockEvent.
    pub block_ids: Arc<[i32]>,
    /// The save's tables, for the heightmaps.
    pub tables: Option<Arc<crate::save::SaveTables>>,
    /// Sections already looked at, by address (see `Encoded`).
    cache: SectionCache,
    /// Each column's heightmaps, with the sections they were made from.
    heights: std::sync::Mutex<HashMap<(i32, i32), Heights>>,
    /// Whether to retain encoded wire sections and heightmaps across sends (the original rule,
    /// `Policy::legacy`: more than one player). Only a second recipient, or a resend of an
    /// unchanged section, reads them back, so with one player, or players whose views do
    /// not overlap, they would only hold memory.
    retain_wire: AtomicBool,
    /// The columns players are sent together this tick (`chunk_cache::overlap_zones`): what is
    /// sent there may be sent again.
    zones: Mutex<Vec<Zone>>,
    /// The batch being encoded: what an earlier batch kept and a later one reads is a hit.
    batch: AtomicU32,
    /// `now_ms` of the last sweep of the caches.
    maintained: AtomicU32,
    /// The level's sections among a column's: all of them in the Overworld,
    /// y 0 to 255 in the Nether and the End (`DimensionType` min_y and height).
    sections: std::ops::Range<usize>,
    /// The column of the level's chunks, which `sections` counts in.
    column: ColumnLayout,
    /// Whether the level has sky light (`DimensionType.hasSkyLight`).
    sky: bool,
}

/// Per-state flags and biome ids: all a section's encoding reads.
struct SectionCoder {
    flags: Vec<u8>,
    /// Network biome id per internal biome index.
    biome_ids: Vec<i32>,
    /// Plains' network id, sent for an index past `biome_ids`: a placeholder for a saved
    /// biome the world lacks, which plays as plains.
    biome_fallback: i32,
    biome_bits: u8,
}

/// A column's client heightmaps, valid while it holds the same sections.
struct Heights {
    sections: Vec<std::sync::Weak<Section>>,
    maps: ColumnHeightmaps,
    /// Whether they are retained for sending again, not just held for the batch that made them.
    kept: bool,
    /// The batch that made them (`ChunkEncoder::batch`).
    batch: u32,
    /// `now_ms` when kept and when last read, the reads, and what making them cost (µs).
    made: u32,
    used: u32,
    hits: u32,
    cost_us: u32,
}

impl Heights {
    fn bytes(&self) -> usize {
        std::mem::size_of::<std::sync::Weak<Section>>() * self.sections.capacity()
            + self
                .maps
                .iter()
                .map(|(_, v)| v.capacity() * 8 + 24)
                .sum::<usize>()
    }
}

/// Heightmap type ids with their packed long arrays.
type ColumnHeightmaps = Arc<Vec<(i32, Vec<i64>)>>;

type HeightMap = HashMap<(i32, i32), Heights>;

/// A column's cached heightmaps, while it holds the sections they were made
/// from.
fn cached_heights(heights: &HeightMap, chunk: &Chunk) -> Option<ColumnHeightmaps> {
    let h = heights.get(&(chunk.x, chunk.z))?;
    let same = h.sections.len() == chunk.sections.len()
        && h.sections
            .iter()
            .zip(&chunk.sections)
            .all(|(w, s)| std::ptr::eq(w.as_ptr(), Arc::as_ptr(s)));
    same.then(|| h.maps.clone())
}

/// [`cached_heights`] for a send: a read of what an earlier batch kept is a hit.
fn read_heights(heights: &mut HeightMap, chunk: &Chunk, batch: u32) -> Option<ColumnHeightmaps> {
    let maps = cached_heights(heights, chunk)?;
    let h = heights.get_mut(&(chunk.x, chunk.z))?;
    if h.kept && h.batch != batch {
        let now = now_ms();
        stats().heights.lookups.fetch_add(1, Ordering::Relaxed);
        stats().heights.hit(
            h.bytes(),
            now.wrapping_sub(h.made),
            u64::from(h.cost_us) * 1000,
        );
        h.hits += 1;
        h.used = now;
    }
    Some(maps)
}

/// A column's heightmaps leave `heights` for `why`.
fn forget_heights(heights: &mut HeightMap, key: (i32, i32), why: Why) {
    if let Some(h) = heights.remove(&key)
        && h.kept
    {
        stats().heights.dropped(why, h.bytes(), h.hits);
    }
}

fn clear_heights(heights: &mut HeightMap, why: Why) {
    for (_, h) in heights.drain() {
        if h.kept {
            stats().heights.dropped(why, h.bytes(), h.hits);
        }
    }
}

/// Cache a column's heightmaps with the sections they were made from. The
/// original rule drops the columns whose sections are gone once there are many.
fn keep_heights(
    heights: &mut HeightMap,
    key: (i32, i32),
    sections: &[Arc<Section>],
    maps: &ColumnHeightmaps,
    made: Made,
) {
    if Policy::get().legacy && heights.len() >= CACHE_SWEEP / 4 {
        heights.retain(|_, h| {
            let live = h.sections.iter().all(|w| w.strong_count() > 0);
            if !live && h.kept {
                stats().heights.dropped(Why::Dead, h.bytes(), h.hits);
            }
            live
        });
        if heights.len() >= CACHE_SWEEP / 8 {
            clear_heights(heights, Why::Budget);
        }
    }
    forget_heights(heights, key, Why::Other);
    let now = now_ms();
    let h = Heights {
        sections: sections.iter().map(Arc::downgrade).collect(),
        maps: maps.clone(),
        kept: made.kept,
        batch: made.batch,
        made: now,
        used: now,
        hits: 0,
        cost_us: made.cost_us,
    };
    if h.kept {
        stats()
            .heights
            .stored(h.bytes(), u64::from(h.cost_us) * 1000);
    }
    heights.insert(key, h);
}

/// Where a cached thing came from.
#[derive(Clone, Copy)]
struct Made {
    /// Retained for later, or only held for the batch.
    kept: bool,
    batch: u32,
    cost_us: u32,
}

/// What a resident section gives the wire, kept while the section is
/// unchanged. Resident sections are immutable behind `Arc` (edits go through
/// `Arc::make_mut`, which moves an edited section to a new address while a
/// `Weak` points at the old one), and the `Weak` keeps the old address from
/// being reused: the same address is the same, unchanged section.
struct Encoded {
    section: std::sync::Weak<Section>,
    non_air: bool,
    /// LevelChunkSection.write, and its block entity blocks.
    wire: Option<(Arc<[u8]>, Entities)>,
    /// Whether the wire is retained for sending again, not just held for the batch that made it.
    kept: bool,
    /// The batch that made the wire (`ChunkEncoder::batch`).
    batch: u32,
    /// The column it was kept for (`MAX`: unknown).
    col: (i32, i32),
    /// `now_ms` when the wire was made and when it was last read, the reads, and what making it
    /// cost (µs).
    made: u32,
    used: u32,
    hits: u32,
    cost_us: u32,
}

fn wire_len((bytes, entities): &Warmed) -> usize {
    bytes.len() + entities.len() * std::mem::size_of::<(u16, u32)>()
}

impl Encoded {
    fn new(coder: &SectionCoder, section: &Arc<Section>) -> Self {
        Self {
            section: Arc::downgrade(section),
            non_air: coder.non_air(section),
            wire: None,
            kept: false,
            batch: 0,
            col: (i32::MAX, i32::MAX),
            made: 0,
            used: 0,
            hits: 0,
            cost_us: 0,
        }
    }

    /// Drop the wire (what is left is the tiny `non_air`): `bytes` is the map's count.
    fn release(&mut self, bytes: &mut usize, why: Why) {
        if let Some(wire) = self.wire.take() {
            let n = wire_len(&wire);
            *bytes -= n;
            if self.kept {
                stats().sections.dropped(why, n, self.hits);
            }
            self.kept = false;
        }
    }
}

/// The sections looked at, by address, and the bytes of their wires.
#[derive(Default)]
struct SectionMap {
    map: FxHashMap<usize, Encoded>,
    /// The bytes of every wire here, kept or only held for a batch.
    bytes: usize,
    /// Addresses sent once, for second-hit admission (no `Weak`: a reused address only
    /// admits a wire early).
    seen: FxHashSet<usize>,
}

type SectionCache = std::sync::Mutex<SectionMap>;

impl SectionMap {
    fn len(&self) -> usize {
        self.map.len()
    }
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    fn capacity(&self) -> usize {
        self.map.capacity()
    }
    #[cfg(test)]
    fn values(&self) -> impl Iterator<Item = &Encoded> {
        self.map.values()
    }
    fn get(&self, key: &usize) -> Option<&Encoded> {
        self.map.get(key)
    }

    /// The original rule: past many entries, drop those of sections that are gone, and all
    /// of them if that is not enough.
    fn legacy_sweep(&mut self) {
        if Policy::get().legacy && self.map.len() >= CACHE_SWEEP {
            self.retain_live(Why::Dead);
            if self.map.len() >= CACHE_SWEEP / 2 {
                self.clear(Why::Budget);
            }
        }
    }

    /// A section's entry, made with `non_air` when missing.
    fn entry(&mut self, coder: &SectionCoder, section: &Arc<Section>) -> &mut Encoded {
        self.legacy_sweep();
        self.map
            .entry(Arc::as_ptr(section) as usize)
            .or_insert_with(|| Encoded::new(coder, section))
    }

    /// Store a wire made at `made.batch`, kept for later or only for the batch.
    fn store(&mut self, coder: &SectionCoder, section: &Arc<Section>, wire: Warmed, made: Made) {
        let n = wire_len(&wire);
        let now = now_ms();
        self.legacy_sweep();
        let e = self
            .map
            .entry(Arc::as_ptr(section) as usize)
            .or_insert_with(|| Encoded::new(coder, section));
        e.release(&mut self.bytes, Why::Other);
        e.wire = Some(wire);
        e.kept = made.kept;
        e.batch = made.batch;
        e.made = now;
        e.used = now;
        e.hits = 0;
        e.cost_us = made.cost_us;
        self.bytes += n;
        if made.kept {
            stats().sections.stored(n, u64::from(made.cost_us) * 1000);
        }
    }

    /// The wire of a section, counting a read of one kept by an earlier batch as a hit.
    fn read(&mut self, key: usize, batch: u32) -> Option<Warmed> {
        let e = self.map.get_mut(&key)?;
        let wire = e.wire.clone()?;
        if e.kept && e.batch != batch {
            let now = now_ms();
            stats().sections.lookups.fetch_add(1, Ordering::Relaxed);
            stats().sections.hit(
                wire_len(&wire),
                now.wrapping_sub(e.made),
                u64::from(e.cost_us) * 1000,
            );
            e.hits += 1;
            e.used = now;
        }
        Some(wire)
    }

    fn retain_live(&mut self, why: Why) {
        let bytes = &mut self.bytes;
        self.map.retain(|_, e| {
            if e.section.strong_count() > 0 {
                return true;
            }
            e.release(bytes, why);
            false
        });
        if self.map.capacity() > self.map.len().saturating_mul(2).max(1024) {
            self.map.shrink_to_fit();
        }
    }

    /// Drop the wires, keeping the entries' `non_air`.
    fn clear_wires(&mut self, why: Why) {
        let bytes = &mut self.bytes;
        for e in self.map.values_mut() {
            e.release(bytes, why);
        }
    }

    fn clear(&mut self, why: Why) {
        self.clear_wires(why);
        self.map.clear();
        self.seen.clear();
    }

    fn remove(&mut self, key: usize, why: Why) {
        if let Some(mut e) = self.map.remove(&key) {
            e.release(&mut self.bytes, why);
        }
    }

    /// Drop the sections that are gone, and wires kept and unread for `ttl_ms`.
    fn sweep(&mut self, now: u32, ttl_ms: &dyn Fn((i32, i32)) -> u32) {
        self.retain_live(Why::Dead);
        let bytes = &mut self.bytes;
        for e in self.map.values_mut() {
            // What a batch made and never settled (no `clear_batch_wire`) goes after a while too.
            let ttl = if e.kept { ttl_ms(e.col) } else { STRAY_MS };
            if e.wire.is_some() && now.wrapping_sub(e.used) > ttl {
                e.release(bytes, Why::Old);
            }
        }
        if self.seen.len() > 1 << 16 {
            self.seen.clear();
            self.seen.shrink_to_fit();
        }
    }

    /// Drop the kept wires read longest ago until `excess` bytes are freed.
    fn evict(&mut self, excess: usize) -> usize {
        let mut kept: Vec<(u32, usize)> = self
            .map
            .iter()
            .filter(|(_, e)| e.kept && e.wire.is_some())
            .map(|(k, e)| (e.used, *k))
            .collect();
        kept.sort_unstable();
        let before = self.bytes;
        for (_, key) in kept {
            if before - self.bytes >= excess {
                break;
            }
            if let Some(e) = self.map.get_mut(&key) {
                e.release(&mut self.bytes, Why::Budget);
            }
        }
        before - self.bytes
    }
}

impl SectionCoder {
    /// LevelChunkSection.hasOnlyAir, negated.
    fn non_air(&self, section: &Section) -> bool {
        let non_air = |v: u32| self.flags.get(v as usize).copied().unwrap_or(0) & NON_AIR != 0;
        // The palette first: most sections are all air, or one block.
        if !section.blocks.maybe_has(non_air) {
            false
        } else if let Some(v) = section.blocks.uniform() {
            non_air(v)
        } else {
            // Stops at the first block, usually near the bottom.
            (0..BLOCKS).any(|i| non_air(section.blocks.get(i)))
        }
    }

    /// The wire of a section and what it took (µs).
    fn timed_wire(&self, section: &Section) -> (Warmed, u32) {
        let start = std::time::Instant::now();
        let wire = self.wire(section);
        (
            wire,
            start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32,
        )
    }
}

fn section_wire(
    coder: &SectionCoder,
    cache: &SectionCache,
    section: &Arc<Section>,
    batch: u32,
    retain: bool,
) -> Warmed {
    let key = Arc::as_ptr(section) as usize;
    let cached = cache.lock().unwrap().read(key, batch);
    if let Some(wire) = cached {
        return wire;
    }
    let (wire, cost_us) = coder.timed_wire(section);
    stats().sections.lookups.fetch_add(1, Ordering::Relaxed);
    // Only a wire kept for later is stored: nothing ends this encode, as a batch's end settles
    // what `warm` made.
    if retain && Policy::get().sections {
        let made = Made {
            kept: true,
            batch,
            cost_us,
        };
        cache
            .lock()
            .unwrap()
            .store(coder, section, wire.clone(), made);
    }
    wire
}

fn occupied(
    coder: &SectionCoder,
    cache: &SectionCache,
    sections: &std::ops::Range<usize>,
    chunk: &Chunk,
) -> SectionMask {
    let mut bits = SectionMask::EMPTY;
    let mut entries = cache.lock().unwrap();
    for (i, s) in chunk.sections[sections.clone()].iter().enumerate() {
        let non_air = if s.blocks.bits() == 0 {
            coder
                .flags
                .get(s.blocks.get(0) as usize)
                .is_some_and(|f| f & NON_AIR != 0)
        } else {
            entries.entry(coder, s).non_air
        };
        if non_air {
            bits.insert(i);
        }
    }
    bits
}

/// A section's blocks that have a block entity type, as (index, state) in
/// index order (y, then z, then x).
type Entities = Arc<[(u16, u32)]>;

/// `Paletted::from_values`' palette (distinct values in first-seen order)
/// and each entry's index in it, from a list palette's stored ids (`raw`
/// indexes `list`), with how many entries use each stored id. A value the
/// stored palette holds twice still gets one network index.
fn network_palette(list: &[u32], raw: &[u16]) -> (Vec<i32>, Vec<u32>, Vec<i16>) {
    let mut map = vec![u32::MAX; list.len()];
    let mut uses = vec![0i16; list.len()];
    let mut palette: Vec<i32> = Vec::with_capacity(list.len());
    let mut ids = Vec::with_capacity(raw.len());
    for &r in raw {
        let r = usize::from(r);
        uses[r] += 1;
        if map[r] == u32::MAX {
            let v = list[r] as i32;
            map[r] = match palette.iter().position(|&p| p == v) {
                Some(i) => i as u32,
                None => {
                    palette.push(v);
                    palette.len() as u32 - 1
                }
            };
        }
        ids.push(map[r]);
    }
    (palette, ids, uses)
}

impl SectionCoder {
    /// LevelChunkSection.write, and its block entity blocks.
    fn wire(&self, section: &Section) -> (Arc<[u8]>, Entities) {
        let (encoded, entities) = self.section(section);
        let mut w = horizon_protocol::buf::Writer::new();
        w.data.reserve(encoded.wire_size());
        encoded.write(&mut w);
        (w.data.into(), entities.into())
    }

    fn section(&self, section: &Section) -> (horizon_protocol::chunk::Section, Vec<(u16, u32)>) {
        let (mut non_empty, mut fluids, mut entities) = (0i16, 0i16, Vec::new());
        let mut count = |state: u32, n: i16| {
            let f = self.flags.get(state as usize).copied().unwrap_or(0);
            if f & NON_AIR != 0 {
                non_empty += n;
                if f & FLUID != 0 {
                    fluids += n;
                }
            }
            f & ENTITY != 0
        };
        let global_bits = crate::chunk::block_strategy().global_bits;
        // One block everywhere (all air, mostly): what from_values would give.
        let uniform = section.blocks.uniform();
        let mut raw: [u16; BLOCKS];
        let states = if let Some(v) = uniform {
            if count(v, BLOCKS as i16) {
                entities = (0..BLOCKS as u16).map(|i| (i, v)).collect();
            }
            Paletted {
                bits: 0,
                palette: vec![v as i32],
                data: Vec::new(),
            }
        } else if let Some(list) = {
            // Only a section with more than one block needs the ids' buffer (most are one block of air).
            raw = [0u16; BLOCKS];
            section.blocks.unpack_ids(&mut raw)
        } {
            // The stored palette's ids, renumbered in first-seen order: the
            // palette from_values would find in the values, without them.
            let (palette, ids, uses) = network_palette(list, &raw);
            let mut any_entity = false;
            for (&v, &n) in list.iter().zip(&uses) {
                if n > 0 {
                    any_entity |= count(v, n);
                }
            }
            if any_entity {
                for (i, &r) in raw.iter().enumerate() {
                    let v = list[usize::from(r)];
                    if self.flags.get(v as usize).copied().unwrap_or(0) & ENTITY != 0 {
                        entities.push((i as u16, v));
                    }
                }
            }
            Paletted::from_palette(palette, &ids, Strategy::Blocks, global_bits)
        } else {
            let mut unpacked = [0u32; BLOCKS];
            section.unpack(&mut unpacked);
            let mut values = [0i32; BLOCKS];
            for (i, &v) in unpacked.iter().enumerate() {
                if count(v, 1) {
                    entities.push((i as u16, v));
                }
                values[i] = v as i32;
            }
            Paletted::from_values(&values, Strategy::Blocks, global_bits)
        };
        (
            horizon_protocol::chunk::Section {
                non_empty,
                fluids,
                states,
                biomes: self.biomes(section),
            },
            entities,
        )
    }

    /// The section's biome container (`PalettedContainerRO.write`'s), in
    /// network biome ids: 26.4's, a biome per block.
    fn biomes(&self, section: &Section) -> Paletted {
        let net = |v: u32| {
            self.biome_ids
                .get(usize::from(v as u16))
                .copied()
                .unwrap_or(self.biome_fallback)
        };
        if let Some(v) = section.biomes.uniform() {
            return Paletted {
                bits: 0,
                palette: vec![net(v)],
                data: Vec::new(),
            };
        }
        // The stored palette's ids, renumbered in first-seen order as the blocks are, without
        // reading and re-palettising a value per block.
        let mut stored = [0u16; BLOCKS];
        let list = if section.biomes.strategy().entries() == BLOCKS {
            section.biomes.unpack_ids(&mut stored)
        } else {
            // A quart-resolution section: each block reads its 4x4x4 cell (`biome_at_block`).
            let mut cells = [0u16; 64];
            let list = section.biomes.unpack_ids(&mut cells);
            if list.is_some() {
                for (j, id) in stored.iter_mut().enumerate() {
                    *id = cells[(j >> 6 & 48) | (j >> 4 & 12) | (j >> 2 & 3)];
                }
            }
            list
        };
        let Some(list) = list else {
            return self.biomes_from_values(section);
        };
        let network: Vec<u32> = list.iter().map(|&v| net(v) as u32).collect();
        let (palette, ids, _) = network_palette(&network, &stored);
        Paletted::from_palette(palette, &ids, Strategy::BlockBiomes, self.biome_bits)
    }

    /// [`Self::biomes`] value by value: what the stored palette's ids must give.
    fn biomes_from_values(&self, section: &Section) -> Paletted {
        let mut values = [0i32; BLOCKS];
        for (j, v) in values.iter_mut().enumerate() {
            *v = self
                .biome_ids
                .get(usize::from(section.biome_at_block(j) as u16))
                .copied()
                .unwrap_or(self.biome_fallback);
        }
        Paletted::from_values(&values, Strategy::BlockBiomes, self.biome_bits)
    }
}

/// Sections kept before the ones no longer resident are dropped (the original rule).
const CACHE_SWEEP: usize = 1 << 15;

/// How long what a batch made may stay when nothing ended the batch, in ms.
const STRAY_MS: u32 = 10_000;

/// Listed uncached section occurrences below which a batch is encoded on the tick's thread
/// alone: waking the warm-up threads costs more than a few sections.
const WARM_MIN: usize = 16;

/// The work a batch needs, each piece taken by whichever thread is free
/// first: the heightmaps of its columns not cached yet, then its sections
/// not cached yet, and what each gave (a section: its wire bytes and, with
/// varying light, its layers).
struct Warm {
    coder: Arc<SectionCoder>,
    /// The heightmaps' tables, the column's min_y and the level's (min_y,
    /// height).
    heightmaps: Option<(Arc<crate::save::SaveTables>, i32, i32, i32)>,
    columns: Vec<((i32, i32), Vec<Arc<Section>>)>,
    heights: Vec<OnceLock<ColumnHeightmaps>>,
    /// What each column's heightmaps took (µs).
    heights_cost: Vec<AtomicU32>,
    sections: Vec<Arc<Section>>,
    next: AtomicUsize,
    done: Vec<OnceLock<Warmed>>,
    /// What each section took to encode (µs).
    cost: Vec<AtomicU32>,
}
type Warmed = (Arc<[u8]>, Entities);
impl Warm {
    /// Take work until none is left.
    fn run(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if let Some((_, sections)) = self.columns.get(i) {
                if let Some((tables, column_min_y, min_y, height)) = &self.heightmaps {
                    let start = std::time::Instant::now();
                    let maps = crate::save::client_heightmaps_in(
                        sections,
                        *column_min_y,
                        tables,
                        *min_y,
                        *height,
                    );
                    self.heights_cost[i].store(
                        start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32,
                        Ordering::Relaxed,
                    );
                    let _ = self.heights[i].set(Arc::new(maps));
                }
                continue;
            }
            let i = i - self.columns.len();
            let Some(s) = self.sections.get(i) else {
                return;
            };
            let (wire, cost_us) = self.coder.timed_wire(s);
            self.cost[i].store(cost_us, Ordering::Relaxed);
            let _ = self.done[i].set(wire);
        }
    }
}

/// Columns below which their bodies are written on the tick's thread alone.
const BODIES_MIN: usize = 4;

/// The immutable inputs a worker needs to project and serialize sections.
#[derive(Clone)]
pub(super) struct TerrainEncoder {
    coder: Arc<SectionCoder>,
    tables: Option<Arc<crate::save::SaveTables>>,
    sections: std::ops::Range<usize>,
    min_y: i32,
    sky: bool,
}

/// Each worker keeps a small ordinary section cache. It never takes the network thread's lock.
#[derive(Default)]
pub(super) struct TerrainSections {
    coder: Option<std::sync::Weak<SectionCoder>>,
    entries: FxHashMap<usize, Encoded>,
    /// The bytes of the wires held, counted in `Stats::worker_bytes`.
    bytes: usize,
}

impl TerrainSections {
    fn clear(&mut self) {
        self.entries.clear();
        stats()
            .worker_bytes
            .fetch_sub(self.bytes, Ordering::Relaxed);
        self.bytes = 0;
    }

    fn wire(&mut self, coder: &Arc<SectionCoder>, section: &Arc<Section>) -> Warmed {
        if self
            .coder
            .as_ref()
            .is_none_or(|old| old.as_ptr() != Arc::as_ptr(coder))
        {
            self.clear();
            self.coder = Some(Arc::downgrade(coder));
        }
        if self.entries.len() >= 128 {
            self.clear();
        }
        let e = self
            .entries
            .entry(Arc::as_ptr(section) as usize)
            .or_insert_with(|| Encoded::new(coder, section));
        if e.wire.is_none() {
            let wire = coder.wire(section);
            let n = wire_len(&wire);
            self.bytes += n;
            stats().worker_bytes.fetch_add(n, Ordering::Relaxed);
            e.wire = Some(wire);
        }
        e.wire.clone().unwrap()
    }
}

impl Drop for TerrainSections {
    fn drop(&mut self) {
        self.clear();
    }
}

fn eligible_terrain_section(section: &Section, y: i32, rules: &Rules) -> bool {
    let uniform = section.blocks.uniform();
    let palette = uniform
        .as_ref()
        .map(std::slice::from_ref)
        .or_else(|| section.blocks.palette());
    rules.eligible(y, palette)
}

impl TerrainEncoder {
    pub(super) fn encode(
        &self,
        chunk: &Chunk,
        neighbours: &Neighbours,
        rules: &Rules,
        faces: &mut terrain_view::Faces,
    ) -> TerrainWires {
        let own = (chunk.x, chunk.z);
        let wires = self
            .sections
            .clone()
            .map(|i| {
                let section = &chunk.sections[i];
                let y = chunk.min_y() + 16 * i as i32;
                if !eligible_terrain_section(section, y, rules) {
                    return None;
                }
                let mut original = [0; 4096];
                section.unpack(&mut original);
                let mut values = original;
                for (index, value) in values.iter_mut().enumerate() {
                    let x = chunk.x * 16 + (index & 15) as i32;
                    let z = chunk.z * 16 + (index >> 4 & 15) as i32;
                    let pos = (x, y + (index >> 8) as i32, z);
                    let shown = rules.state(pos, *value, |p @ (x, ny, z)| {
                        if (y..y + 16).contains(&ny) && terrain_view::column(p) == own {
                            return Some(original[crate::chunk::index(x, ny, z)]);
                        }
                        if terrain_view::column(p) == own {
                            return terrain_view::known(chunk, x, ny, z);
                        }
                        let face = terrain_view::adjacent(own)
                            .position(|key| key == terrain_view::column(p))?;
                        let state = neighbours[face]
                            .as_deref()
                            .and_then(|other| terrain_view::known(other, x, ny, z));
                        faces.read(face, p, rules.covers(state));
                        state
                    });
                    if shown != *value {
                        faces.conceal(pos, *value);
                    }
                    *value = shown;
                }
                if original == values {
                    return None;
                }
                let section = Section {
                    blocks: Section::from_blocks(&values),
                    biomes: section.biomes.clone(),
                    light: Light::Uniform(0),
                };
                let (encoded, mut entities) = self.coder.section(&section);
                // Even a replacement that has the same entity kind must not expose the original tag.
                entities.retain(|&(i, state)| original[usize::from(i)] == state);
                let mut writer = Writer::new();
                writer.data.reserve(encoded.wire_size());
                encoded.write(&mut writer);
                Some((writer.data.into(), entities.into()))
            })
            .collect();
        TerrainWires(wires)
    }
}

/// The transformed sections of a column. Missing entries use the ordinary section cache.
#[derive(Default)]
pub(super) struct TerrainWires(Vec<Option<Warmed>>);

impl TerrainWires {
    pub(super) fn unchanged(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }
}

/// A complete packet with an empty list at its tag slot. Live tags never enter the cache.
pub(super) struct TerrainBody {
    near: Arc<[u8]>,
    far: Option<Arc<[u8]>>,
    tag_offset: usize,
    candidates: Vec<(u16, u16, u32)>,
}

impl TerrainBody {
    pub(super) fn bytes(&self) -> usize {
        self.near.len()
            + self.far.as_ref().map_or(0, |b| b.len())
            + self.candidates.capacity() * std::mem::size_of::<(u16, u16, u32)>()
    }

    pub(super) fn static_body(&self, far: bool) -> &Arc<[u8]> {
        if far {
            self.far.as_ref().unwrap_or(&self.near)
        } else {
            &self.near
        }
    }

    pub(super) fn has_entities(&self) -> bool {
        !self.candidates.is_empty()
    }
}

impl TerrainEncoder {
    pub(super) fn matches(&self, current: &ChunkEncoder) -> bool {
        Arc::ptr_eq(&self.coder, &current.coder)
            && self.sections == current.sections
            && self.min_y == current.level().0
            && self.sky == current.sky
            && match (&self.tables, &current.tables) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }

    pub(super) fn occupied(&self, chunk: &Chunk) -> SectionMask {
        chunk.sections[self.sections.clone()]
            .iter()
            .enumerate()
            .filter_map(|(i, section)| self.coder.non_air(section).then_some(i))
            .collect()
    }

    pub(super) fn proto_occupied(&self, sections: SectionMask) -> SectionMask {
        sections
            .iter()
            .filter(|i| self.sections.contains(i))
            .map(|i| i - self.sections.start)
            .collect()
    }

    pub(super) fn body(
        &self,
        chunk: &Chunk,
        wires: TerrainWires,
        around: SectionMask,
        include_far: bool,
        sections: &mut TerrainSections,
    ) -> TerrainBody {
        let mut candidates = Vec::new();
        let wires = self
            .sections
            .clone()
            .zip(wires.0)
            .map(|(index, wire)| {
                let (bytes, entities) =
                    wire.unwrap_or_else(|| sections.wire(&self.coder, &chunk.sections[index]));
                candidates.extend(
                    entities
                        .iter()
                        .map(|&(cell, state)| (index as u16, cell, state)),
                );
                bytes
            })
            .collect();
        let heightmaps = self
            .tables
            .as_ref()
            .map(|tables| {
                Arc::new(crate::save::client_heightmaps_in(
                    &chunk.sections,
                    chunk.min_y(),
                    tables,
                    self.min_y,
                    16 * self.sections.len() as i32,
                ))
            })
            .unwrap_or_default();
        let mut prepared = Prepared {
            x: chunk.x,
            z: chunk.z,
            heightmaps,
            wires,
            tags: vec![0],
            sections: chunk.sections[self.sections.clone()].to_vec(),
            around,
            sky: self.sky,
        };
        let (near, tag_offset) = prepared.write_with_tag_slot();
        let far = (include_far && around != SectionMask::ALL).then(|| {
            prepared.around = SectionMask::ALL;
            Arc::from(prepared.write())
        });
        TerrainBody {
            near: near.into(),
            far,
            tag_offset,
            candidates,
        }
    }
}

/// A column's body with what reads the level done: its sections' bytes, heightmaps and tags.
/// The light layers and the final write only read immutable data.
struct Prepared {
    x: i32,
    z: i32,
    heightmaps: ColumnHeightmaps,
    wires: Vec<Arc<[u8]>>,
    /// The block entities as `List<BlockEntityInfo>` writes them.
    tags: Vec<u8>,
    /// The level's sections of the column.
    sections: Vec<Arc<Section>>,
    around: SectionMask,
    sky: bool,
}
impl Prepared {
    /// The body as `Clientbound::encode` gives it for LevelChunkWithLight,
    /// written once into a buffer of its final size.
    fn write(&self) -> Vec<u8> {
        self.write_with_tag_slot().0
    }

    fn write_with_tag_slot(&self) -> (Vec<u8>, usize) {
        let lights = light_sections(&self.sections, self.around, SectionLight::of);
        let buffer: usize = self.wires.iter().map(|w| w.len()).sum();
        // The masks, counts and lengths fit the 64 bytes.
        let size = 64
            + self
                .heightmaps
                .iter()
                .map(|(_, h)| 10 + 8 * h.len())
                .sum::<usize>()
            + buffer
            + self.tags.len()
            + lights.len() * 2 * (2048 + 3);
        let mut w = Writer::new();
        w.data.reserve(size);
        w.varint(horizon_protocol::ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT);
        w.i32(self.x);
        w.i32(self.z);
        Heightmaps::write(&*self.heightmaps, &mut w);
        w.varint(buffer as i32);
        for wire in &self.wires {
            w.bytes(wire);
        }
        let tag_offset = w.data.len();
        w.bytes(&self.tags);
        write_light(&lights, self.sky, &mut w);
        (w.data, tag_offset)
    }
}

/// Bodies to finish, each taken by whichever thread is free first. A body
/// another thread is still writing is waited for (`OnceLock::get_or_init`).
struct Bodies {
    columns: Vec<Prepared>,
    next: AtomicUsize,
    done: Vec<OnceLock<std::sync::Mutex<Vec<u8>>>>,
}
impl Bodies {
    /// Take work until none is left.
    fn run(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            let Some(column) = self.columns.get(i) else {
                return;
            };
            self.done[i].get_or_init(|| {
                let body = column.write();
                // Compression is the other big cost of a column: do it here, on every core,
                // not on each connection's writer thread.
                super::conn::precompress(&body);
                std::sync::Mutex::new(body)
            });
        }
    }
}

/// What the warm-up threads take.
#[derive(Clone)]
enum Job {
    Warm(Arc<Warm>),
    Bodies(Arc<Bodies>),
}
impl Job {
    fn run(&self) {
        match self {
            Self::Warm(job) => job.run(),
            Self::Bodies(job) => job.run(),
        }
    }
    /// Whether this is the job behind `ptr`.
    fn is(&self, ptr: *const ()) -> bool {
        match self {
            Self::Warm(job) => Arc::as_ptr(job).cast::<()>() == ptr,
            Self::Bodies(job) => Arc::as_ptr(job).cast::<()>() == ptr,
        }
    }
}

/// The warm-up threads (one per core besides the tick's) and the job they
/// take: its number, and the job while it has work left to take.
struct WarmPool {
    job: std::sync::Mutex<(u64, Option<Job>)>,
    ready: std::sync::Condvar,
}
impl WarmPool {
    /// Hand `job` to the threads.
    fn post(&self, job: Job) {
        {
            let mut slot = self.job.lock().unwrap();
            slot.0 += 1;
            slot.1 = Some(job);
        }
        self.ready.notify_all();
    }
    /// Everything of the job behind `ptr` is claimed: it leaves the slot.
    fn clear(&self, ptr: *const ()) {
        let mut slot = self.job.lock().unwrap();
        if slot.1.as_ref().is_some_and(|j| j.is(ptr)) {
            slot.1 = None;
        }
    }
}

/// The warm-up threads, started the first time; none on a single core or
/// when no thread could start.
fn warm_pool() -> Option<&'static WarmPool> {
    static POOL: OnceLock<Option<Arc<WarmPool>>> = OnceLock::new();
    POOL.get_or_init(|| {
        let threads = horizon_threads::sizing::for_pool(horizon_threads::sizing::Pool::ChunkEncode);
        let pool = Arc::new(WarmPool {
            job: Default::default(),
            ready: Default::default(),
        });
        let started = (0..threads)
            .filter(|i| {
                let pool = pool.clone();
                std::thread::Builder::new()
                    .name(format!("horizon-chunk-encode-{i}"))
                    .spawn(move || {
                        let mut done = 0;
                        let mut release_seen = horizon_threads::release_seen();
                        loop {
                            let job = {
                                let mut slot = pool.job.lock().unwrap();
                                while slot.0 == done {
                                    // Between jobs, give back what the server
                                    // freed into this thread's heap when it
                                    // asks (`release_everywhere`).
                                    let (next, wait) = pool
                                        .ready
                                        .wait_timeout(slot, horizon_threads::RELEASE_POLL)
                                        .unwrap();
                                    slot = next;
                                    if wait.timed_out()
                                        && horizon_threads::release_asked(&mut release_seen)
                                    {
                                        drop(slot);
                                        horizon_threads::release_free_memory();
                                        slot = pool.job.lock().unwrap();
                                    }
                                }
                                done = slot.0;
                                slot.1.clone()
                            };
                            if let Some(job) = job {
                                job.run();
                            }
                            // Asked while jobs keep coming (no gap for the
                            // timed check above): give it back between two.
                            if horizon_threads::release_asked(&mut release_seen) {
                                horizon_threads::release_free_memory();
                            }
                        }
                    })
                    .is_ok()
            })
            .count();
        (started > 0).then_some(pool)
    })
    .as_deref()
}
impl ChunkEncoder {
    /// `biome_names`: the internal biome list in order; `biome_registry`:
    /// the synchronized biome entries in network order.
    pub fn new(
        states: impl IntoIterator<Item = (Arc<str>, bool)>,
        builtin: &Builtin,
        biome_names: &[String],
        biome_registry: &[String],
    ) -> Self {
        Self::with_signs(
            states.into_iter().map(|(name, fluid)| (name, fluid, None)),
            builtin,
            biome_names,
            biome_registry,
        )
    }

    /// The encoder with each state's sign form from its template's class: mod
    /// signs reuse vanilla's sign block entity types.
    pub fn with_signs(
        states: impl IntoIterator<Item = (Arc<str>, bool, Option<crate::blocks::SignForm>)>,
        builtin: &Builtin,
        biome_names: &[String],
        biome_registry: &[String],
    ) -> Self {
        Self::with_types(
            states,
            builtin,
            biome_names,
            biome_registry,
            crate::block_entity_types::current(),
        )
    }

    pub(super) fn with_types(
        states: impl IntoIterator<Item = (Arc<str>, bool, Option<crate::blocks::SignForm>)>,
        builtin: &Builtin,
        biome_names: &[String],
        biome_registry: &[String],
        declared: Option<&crate::block_entity_types::BlockEntityTypes>,
    ) -> Self {
        let types = builtin.get("minecraft:block_entity_type");
        let blocks = builtin.get("minecraft:block");
        let mut flags = Vec::new();
        let mut entity_types = Vec::new();
        let mut mod_entities = Vec::new();
        let mut block_ids = Vec::new();
        for (name, has_fluid, sign) in states {
            let air = matches!(
                &*name,
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            );
            let mut f = 0u8;
            if !air {
                f |= NON_AIR;
                if has_fluid {
                    f |= FLUID;
                }
            }
            let modded = declared.and_then(|d| d.type_for(&name));
            let t = modded
                .or_else(|| sign.map(crate::blocks::SignForm::block_entity_type))
                .or_else(|| block_entity_type(&name))
                .and_then(|t| types.and_then(|ids| ids.id(t)))
                .unwrap_or(-1);
            if t >= 0 {
                f |= ENTITY;
            }
            flags.push(f);
            entity_types.push(t);
            mod_entities.push(modded.map(Arc::from));
            block_ids.push(blocks.and_then(|b| b.id(&name)).unwrap_or(0));
        }
        let biome_ids = biome_names
            .iter()
            .map(|n| {
                biome_registry
                    .iter()
                    .position(|b| b == n)
                    .map_or(0, |i| i as i32)
            })
            .collect();
        Self {
            coder: Arc::new(SectionCoder {
                flags,
                biome_ids,
                biome_fallback: biome_registry
                    .iter()
                    .position(|b| b == "minecraft:plains")
                    .map_or(0, |i| i as i32),
                biome_bits: ceil_log2(biome_registry.len()),
            }),
            entity_types: entity_types.into(),
            chest_types: [
                "minecraft:chest",
                "minecraft:trapped_chest",
                "minecraft:ender_chest",
            ]
            .map(|name| types.and_then(|ids| ids.id(name)).unwrap_or(-1)),
            mod_entities: mod_entities.into(),
            mod_update_tag: None,
            mod_level: mod_api::LevelRef::new(
                mod_api::WorldEpoch::new(0),
                mod_api::DimensionKey::OVERWORLD,
            ),
            trial_active: Vec::new(),
            block_ids: block_ids.into(),
            tables: None,
            cache: Default::default(),
            heights: Default::default(),
            retain_wire: AtomicBool::new(true),
            zones: Mutex::default(),
            batch: AtomicU32::new(1),
            maintained: AtomicU32::new(0),
            sections: 0..ColumnLayout::VANILLA.sections(),
            column: ColumnLayout::VANILLA,
            sky: true,
        }
    }

    /// `ClientboundChunksBiomesPacket.ChunkBiomeData`: the column's biome
    /// containers, one per section of the level (`extractChunkData`).
    pub fn biome_data(&self, chunk: &Chunk) -> ChunkBiomeData {
        let biomes: Vec<Paletted> = chunk.sections[self.sections.clone()]
            .iter()
            .map(|s| self.coder.biomes(s))
            .collect();
        ChunkBiomeData::from_biomes([chunk.x, chunk.z], &biomes)
    }

    /// The original rule (`Policy::legacy`): whether more than one player is on; turning it off
    /// drops what is kept.
    pub fn set_retain_wire(&self, retain: bool) {
        let prev = self.retain_wire.swap(retain, Ordering::Relaxed);
        if prev && !retain && Policy::get().legacy {
            clear_heights(&mut self.heights.lock().unwrap(), Why::Other);
            self.cache.lock().unwrap().clear_wires(Why::Other);
        }
    }

    /// The columns two or more players are sent this tick: only what is sent there is kept for
    /// sending again, and what was kept elsewhere ages out sooner.
    pub fn set_zones(&self, zones: Vec<Zone>) {
        if !zones.is_empty() {
            chunk_cache::note_overlap();
        }
        *self.zones.lock().unwrap() = zones;
    }

    /// Whether a column is in a zone: sent to more than one player, or about to be.
    pub fn in_zone(&self, key: (i32, i32)) -> bool {
        chunk_cache::in_zones(&self.zones.lock().unwrap(), key)
    }

    /// Whether anything is kept for sending again at all.
    fn retaining(&self) -> bool {
        match Policy::get().gate {
            Gate::Always => true,
            Gate::Never => false,
            Gate::Guests => self.retain_wire.load(Ordering::Relaxed),
            Gate::Overlap => !self.zones.lock().unwrap().is_empty(),
        }
    }

    /// Whether what is sent of a column is kept for sending again.
    fn admits(&self, key: (i32, i32)) -> bool {
        match Policy::get().gate {
            Gate::Always => true,
            Gate::Never => false,
            Gate::Guests => self.retain_wire.load(Ordering::Relaxed),
            Gate::Overlap => self.in_zone(key),
        }
    }

    /// End a batch of columns (`warm`, then their bodies): what the batch made and nobody is
    /// likely to read again goes, what may be read again stays, as the policy admits it. A
    /// section's wire is kept while players' views overlap, and with `second` only once it
    /// is sent for the second time; heightmaps likewise.
    pub fn clear_batch_wire(&self, columns: &[&Chunk]) {
        let batch = self.batch.fetch_add(1, Ordering::Relaxed);
        let policy = Policy::get();
        let retaining = self.retaining();
        let admit: Vec<bool> = columns.iter().map(|c| self.admits((c.x, c.z))).collect();
        let st = stats();
        st.batches.fetch_add(1, Ordering::Relaxed);
        if retaining {
            st.batches_retaining.fetch_add(1, Ordering::Relaxed);
        }
        {
            let mut cache = self.cache.lock().unwrap();
            let cache = &mut *cache;
            for (chunk, &admit) in columns.iter().zip(&admit) {
                for s in &chunk.sections[self.sections.clone()] {
                    let key = Arc::as_ptr(s) as usize;
                    let Some(e) = cache.map.get_mut(&key) else {
                        continue;
                    };
                    if e.wire.is_none() || e.kept || e.batch != batch {
                        continue;
                    }
                    // Made by this batch and not kept yet.
                    let second = !policy.second_hit || !cache.seen.insert(key);
                    if admit && policy.sections && second {
                        e.kept = true;
                        e.col = (chunk.x, chunk.z);
                        e.made = now_ms();
                        e.used = e.made;
                        let n = e.wire.as_ref().map_or(0, wire_len);
                        stats().sections.stored(n, u64::from(e.cost_us) * 1000);
                    } else {
                        e.release(&mut cache.bytes, Why::Other);
                    }
                }
            }
        }
        {
            let mut heights = self.heights.lock().unwrap();
            for (chunk, &admit) in columns.iter().zip(&admit) {
                let key = (chunk.x, chunk.z);
                let Some(h) = heights.get_mut(&key) else {
                    continue;
                };
                if h.kept || h.batch != batch {
                    continue;
                }
                if admit && policy.heights {
                    h.kept = true;
                    h.made = now_ms();
                    h.used = h.made;
                    stats()
                        .heights
                        .stored(h.bytes(), u64::from(h.cost_us) * 1000);
                } else {
                    heights.remove(&key);
                }
            }
        }
        if !policy.legacy {
            self.enforce_budget();
        }
    }

    /// Sweep the caches now and then: sections that are gone, and what nobody read for as long
    /// as the policy lets it stay (longer while views overlap, a moment when they do not).
    /// Called each tick.
    pub fn maintain(&self) {
        let policy = Policy::get();
        if policy.legacy {
            return;
        }
        let now = now_ms();
        let last = self.maintained.load(Ordering::Relaxed);
        if now.wrapping_sub(last) < 2_000 {
            return;
        }
        self.maintained.store(now, Ordering::Relaxed);
        // What is kept where players are sent the same columns stays for the long limit, the
        // rest only for the short one.
        let zones = self.zones.lock().unwrap().clone();
        let ttl = |col| {
            if Policy::get().legacy || chunk_cache::in_zones(&zones, col) {
                policy.ttl_ms
            } else {
                policy.idle_ttl_ms
            }
        };
        self.cache.lock().unwrap().sweep(now, &ttl);
        {
            let mut heights = self.heights.lock().unwrap();
            let gone: Vec<_> = heights
                .iter()
                .filter_map(|(k, h)| {
                    if h.sections.iter().any(|w| w.strong_count() == 0) {
                        Some((*k, Why::Dead))
                    } else if now.wrapping_sub(h.used) > if h.kept { ttl(*k) } else { STRAY_MS } {
                        Some((*k, Why::Old))
                    } else {
                        None
                    }
                })
                .collect();
            for (key, why) in gone {
                forget_heights(&mut heights, key, why);
            }
            if heights.capacity() > heights.len().saturating_mul(2).max(1024) {
                heights.shrink_to_fit();
            }
        }
        self.enforce_budget();
    }

    /// Drops dead section/heightmap cache entries and shrinks oversized backing
    /// tables after a view-distance shrink settles (#19332).
    pub fn shrink_to_fit(&self) {
        {
            let mut cache = self.cache.lock().unwrap();
            cache.retain_live(Why::Dead);
            if cache.seen.capacity() > cache.seen.len().saturating_mul(2).max(1024) {
                cache.seen.shrink_to_fit();
            }
        }
        let mut heights = self.heights.lock().unwrap();
        let dead: Vec<_> = heights
            .iter()
            .filter_map(|(k, h)| {
                h.sections
                    .iter()
                    .any(|w| w.strong_count() == 0)
                    .then_some(*k)
            })
            .collect();
        for key in dead {
            forget_heights(&mut heights, key, Why::Dead);
        }
        heights.shrink_to_fit();
    }

    /// Drop the sections and heightmaps read longest ago while the three caches hold more
    /// than their shared budget.
    fn enforce_budget(&self) {
        let budget = chunk_cache::budget();
        let held = chunk_cache::retained_bytes();
        if held <= budget {
            return;
        }
        // Down to nine tenths, so that the next batch does not evict again.
        let mut excess = held - budget * 9 / 10;
        excess -= self.cache.lock().unwrap().evict(excess).min(excess);
        if excess > 0 {
            let mut heights = self.heights.lock().unwrap();
            let mut kept: Vec<_> = heights
                .iter()
                .filter(|(_, h)| h.kept)
                .map(|(k, h)| (h.used, *k))
                .collect();
            kept.sort_unstable();
            for (_, key) in kept {
                if excess == 0 {
                    break;
                }
                let n = heights.get(&key).map_or(0, Heights::bytes);
                forget_heights(&mut heights, key, Why::Budget);
                excess = excess.saturating_sub(n);
            }
        }
    }

    /// The client heightmaps (Heightmap.prime over the column), from the
    /// cache while the column's sections are unchanged.
    fn heightmaps(&self, chunk: &Chunk, tables: &crate::save::SaveTables) -> ColumnHeightmaps {
        let batch = self.batch.load(Ordering::Relaxed);
        let cached = read_heights(&mut self.heights.lock().unwrap(), chunk, batch);
        if let Some(maps) = cached {
            return maps;
        }
        let (min_y, height) = self.level();
        let start = std::time::Instant::now();
        let maps = Arc::new(crate::save::client_heightmaps_in(
            &chunk.sections,
            chunk.min_y(),
            tables,
            min_y,
            height,
        ));
        stats().heights.lookups.fetch_add(1, Ordering::Relaxed);
        if self.retaining() && Policy::get().heights {
            let mut heights = self.heights.lock().unwrap();
            keep_heights(
                &mut heights,
                (chunk.x, chunk.z),
                &chunk.sections,
                &maps,
                Made {
                    kept: true,
                    batch,
                    cost_us: start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32,
                },
            );
        }
        maps
    }

    /// The level's min_y and height (`DimensionType`), the heightmaps' range.
    fn level(&self) -> (i32, i32) {
        (
            self.column.section_y(self.sections.start),
            16 * self.sections.len() as i32,
        )
    }

    /// Drop the encoded sections and heightmaps kept for sending again, with
    /// their tables' memory: nobody is on to send them to.
    pub fn forget_cache(&self) {
        self.cache.lock().unwrap().clear(Why::Other);
        *self.cache.lock().unwrap() = SectionMap::default();
        let mut heights = self.heights.lock().unwrap();
        clear_heights(&mut heights, Why::Other);
        *heights = HashMap::new();
    }

    /// The section entries and the column heightmaps cached, each as (entries, bytes).
    pub fn cache_census(&self) -> [(usize, usize); 2] {
        use std::mem::size_of;
        let (entries, sections, wire) = {
            let cache = self.cache.lock().unwrap();
            (
                cache.len(),
                cache.capacity() * (size_of::<(usize, Encoded)>() + 1),
                cache.bytes,
            )
        };
        let heights = self.heights.lock().unwrap();
        let maps: usize = heights
            .values()
            .map(|h| {
                h.sections.capacity() * size_of::<std::sync::Weak<Section>>()
                    + h.maps
                        .iter()
                        .map(|(_, v)| v.capacity() * 8 + 24)
                        .sum::<usize>()
            })
            .sum();
        [
            (entries, sections + wire),
            (
                heights.len(),
                maps + heights.capacity() * (size_of::<((i32, i32), Heights)>() + 1),
            ),
        ]
    }
    #[cfg(test)]
    fn cached<T>(&self, section: &Arc<Section>, read: impl FnOnce(&mut Encoded) -> T) -> T {
        read(self.cache.lock().unwrap().entry(&self.coder, section))
    }

    fn section_wire(&self, section: &Arc<Section>) -> Warmed {
        section_wire(
            &self.coder,
            &self.cache,
            section,
            self.batch.load(Ordering::Relaxed),
            self.retaining(),
        )
    }
    /// Encode for a level of `shape`: its chunks hold `shape.column()`, of
    /// which the level's own sections go on the wire.
    pub fn set_dimension(&mut self, shape: LevelShape) {
        let column = shape.column();
        let lo = usize::try_from((shape.min_y - column.min_y()) >> 4).unwrap_or(0);
        let n = usize::try_from(shape.height >> 4).unwrap_or(0);
        self.column = column;
        self.sections = lo.min(column.sections())..(lo + n).min(column.sections());
        self.sky = shape.sky_light;
        // The heightmaps depend on the level's height.
        clear_heights(self.heights.get_mut().unwrap(), Why::Other);
    }
    pub fn entity_type(&self, state: u32) -> Option<i32> {
        self.entity_types
            .get(state as usize)
            .filter(|t| **t >= 0)
            .copied()
    }
    /// Native entities must match the state's declared type, for chunks and updates alike.
    pub fn entity_matches(&self, state: u32, entity: Option<&BlockEntity>) -> bool {
        match self
            .mod_entities
            .get(state as usize)
            .and_then(Option::as_deref)
        {
            Some(kind) => matches!(entity, Some(BlockEntity::Mod(m)) if m.id() == kind),
            None => !matches!(entity, Some(BlockEntity::Mod(_))),
        }
    }

    /// The update tag of the block entity at `pos` (`getUpdateTag`): a
    /// mod's from its hook, a vanilla one's from [`entity_tag`].
    pub fn update_tag(
        &self,
        pos: (i32, i32, i32),
        state: u32,
        entity: &BlockEntity,
    ) -> Option<Tag> {
        match entity {
            BlockEntity::Mod(m) => {
                let tag = self
                    .mod_update_tag
                    .and_then(|tag| tag([pos.0, pos.1, pos.2], self.mod_level, m));
                // The shapes it published for its block go beside the mod's tag.
                match m.shapes_tag() {
                    Some(shapes) => {
                        let mut tag = tag.unwrap_or_default();
                        tag.insert(crate::containers::SHAPES_KEY.into(), Tag::Compound(shapes));
                        Some(Tag::Compound(tag))
                    }
                    None => tag.map(Tag::Compound),
                }
            }
            _ => entity_tag(entity, self.trial_active.contains(&state)),
        }
    }

    /// The empty vanilla chest snapshot for a terrain reveal. Chunk records elide
    /// the empty tag, but a standalone block-entity packet requires a compound.
    pub(super) fn chest_snapshot_tag(&self, state: u32, entity: &BlockEntity) -> Option<Tag> {
        (matches!(entity, BlockEntity::Chest(_))
            && self.chest_types.contains(&self.entity_type(state)?))
        .then(|| Tag::Compound(Compound::new()))
    }

    /// The tag of a block change at `pos`: [`Self::update_tag`] with a mod's
    /// queued one-shot fields taken and put over it. It takes them, so build it
    /// once, with viewers, and send it to them all; a chunk or a single player's
    /// resend uses `update_tag`, which leaves them for such a change. Fields that would take the
    /// tag past what a client reads (`buf::check_network_nbt`) are dropped, and the plain
    /// `update_tag` goes instead: no viewer is disconnected or misses the change.
    pub fn change_tag(
        &self,
        pos: (i32, i32, i32),
        state: u32,
        entity: &BlockEntity,
    ) -> Option<Tag> {
        let tag = self.update_tag(pos, state, entity);
        let BlockEntity::Mod(m) = entity else {
            return tag;
        };
        let Some(fields) = m.take_client_update_fields() else {
            return tag;
        };
        let mut merged = match &tag {
            Some(Tag::Compound(tag)) => tag.clone(),
            _ => Compound::new(),
        };
        merged.extend(fields);
        let merged = Tag::Compound(merged);
        match check_network_nbt(&merged) {
            Ok(()) => Some(merged),
            Err(e) => {
                log::warn!(
                    "[lan] {} at {pos:?}: one-shot client update fields dropped: {e}",
                    m.id()
                );
                tag
            }
        }
    }
    /// Whether the state holds a fluid (water, lava, or a waterlogged block).
    pub fn has_fluid(&self, state: u32) -> bool {
        self.coder
            .flags
            .get(state as usize)
            .is_some_and(|f| f & FLUID != 0)
    }
    pub fn is_air(&self, state: u32) -> bool {
        self.coder
            .flags
            .get(state as usize)
            .is_none_or(|f| f & NON_AIR == 0)
    }

    /// The chunk column with its light and block entities.
    /// The non-air sections of a column as bits (LevelChunkSection.hasOnlyAir).
    pub(super) fn occupied(&self, chunk: &Chunk) -> SectionMask {
        occupied(&self.coder, &self.cache, &self.sections, chunk)
    }

    /// The non-air sections of the column and its neighbours, as bits. A
    /// neighbour still a proto chunk counts too, as vanilla's light storage
    /// counts a neighbour at INITIALIZE_LIGHT (#4294).
    fn around(
        &self,
        chunk: &Chunk,
        world: &crate::world::World,
        protos: &dyn Fn(i32, i32) -> Option<SectionMask>,
    ) -> SectionMask {
        let mut around = SectionMask::EMPTY;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (x, z) = (chunk.x + dx, chunk.z + dz);
                if let Some(c) = world.chunks.get(&(x, z)) {
                    around |= self.occupied(c);
                } else if let Some(sections) = protos(x, z) {
                    // Column sections: this level's range from 0.
                    for i in sections.iter() {
                        if self.sections.contains(&i) {
                            around.insert(i - self.sections.start);
                        }
                    }
                }
            }
        }
        around
    }

    /// The chunk column with its light and block entities, as the body
    /// `Clientbound::encode` gives for its LevelChunkWithLight. `world` gives
    /// the neighbouring columns, whose sections decide which light layers
    /// exist. It is written once into a buffer of its final size: the cached
    /// sections and light layers go straight to it, with no packet built and
    /// copied again first.
    pub fn body_in(&self, chunk: &Chunk, world: &crate::world::World) -> Vec<u8> {
        self.body_with(chunk, world, &|_, _| None)
    }
    /// [`Self::body_in`], with `protos` giving the non-air sections of a
    /// neighbour that is still a proto chunk.
    pub fn body_with(
        &self,
        chunk: &Chunk,
        world: &crate::world::World,
        protos: &dyn Fn(i32, i32) -> Option<SectionMask>,
    ) -> Vec<u8> {
        self.body(
            chunk,
            &world.block_entities,
            self.around(chunk, world, protos),
        )
    }

    /// A lit resident far column, with its live block entities and every light layer:
    /// neighbours outside the loading buffer need not be loaded just to send it.
    pub(super) fn body_far(&self, chunk: &Chunk, world: &crate::world::World) -> Vec<u8> {
        self.body(chunk, &world.block_entities, SectionMask::ALL)
    }

    /// Resident transforms read only the section coder and level range.
    pub(super) fn terrain_encoder(&self) -> TerrainEncoder {
        TerrainEncoder {
            coder: self.coder.clone(),
            tables: self.tables.clone(),
            sections: self.sections.clone(),
            min_y: self.level().0,
            sky: self.sky,
        }
    }

    pub(super) fn terrain_eligible(&self, chunk: &Chunk, rules: &Rules) -> bool {
        self.sections.clone().any(|i| {
            eligible_terrain_section(&chunk.sections[i], chunk.min_y() + 16 * i as i32, rules)
        })
    }

    pub(super) fn terrain_body(
        &self,
        chunk: &Chunk,
        world: &crate::world::World,
        body: &TerrainBody,
        far: bool,
    ) -> Arc<[u8]> {
        let packet = body.static_body(far);
        let mut tags: Vec<_> = body
            .candidates
            .iter()
            .filter_map(|&(s, index, state)| {
                self.chunk_entity_info(chunk, &world.block_entities, usize::from(s), index, state)
            })
            .collect();
        if tags.is_empty() {
            return packet.clone();
        }
        Self::order_chunk_entities(chunk, &mut tags);
        let mut writer = Writer::new();
        List::<BlockEntityInfo>::write(&tags, &mut writer);
        let mut bytes = Vec::with_capacity(packet.len() - 1 + writer.data.len());
        bytes.extend_from_slice(&packet[..body.tag_offset]);
        bytes.extend_from_slice(&writer.data);
        bytes.extend_from_slice(&packet[body.tag_offset + 1..]);
        bytes.into()
    }

    pub(super) fn terrain_body_alone(
        &self,
        chunk: &Chunk,
        neighbours: &Neighbours,
        rules: &Rules,
    ) -> (Vec<u8>, terrain_view::Faces) {
        let mut faces = terrain_view::Faces::saved(neighbours);
        let wires = self
            .terrain_encoder()
            .encode(chunk, neighbours, rules, &mut faces);
        // The tags a reveal of a concealed block sends, from the same snapshot as the body.
        for hidden in faces.concealed_mut() {
            let Some(kind) = self.entity_type(hidden.state) else {
                continue;
            };
            let entity = chunk
                .block_entities
                .iter()
                .find(|(pos, _)| *pos == hidden.pos)
                .and_then(|(pos, entity)| self.update_tag(*pos, hidden.state, entity));
            hidden.tag = entity
                .or_else(|| pot_tag(chunk, hidden.pos))
                .map(|tag| (kind, tag));
        }
        let entities: FxHashMap<_, _> = chunk.block_entities.iter().cloned().collect();
        let body = self
            .prepare_view(chunk, &entities, SectionMask::ALL, Some(&wires))
            .write();
        self.release_read(chunk);
        (body, faces)
    }

    /// Drop what encoding one saved column cached (its sections' wires and its heightmaps): the
    /// column is dropped once sent, so nothing else will reuse them.
    fn release_read(&self, chunk: &Chunk) {
        let mut cache = self.cache.lock().unwrap();
        for s in &chunk.sections {
            cache.remove(Arc::as_ptr(s) as usize, Why::Other);
        }
        drop(cache);
        forget_heights(
            &mut self.heights.lock().unwrap(),
            (chunk.x, chunk.z),
            Why::Other,
        );
    }

    /// An encoder of the same level with caches of its own, for threads that encode saved chunks no
    /// level holds (`lan::far`).
    pub fn detached(&self) -> Self {
        Self {
            coder: self.coder.clone(),
            entity_types: self.entity_types.clone(),
            chest_types: self.chest_types,
            mod_entities: self.mod_entities.clone(),
            mod_update_tag: self.mod_update_tag,
            mod_level: self.mod_level,
            trial_active: self.trial_active.clone(),
            block_ids: self.block_ids.clone(),
            tables: self.tables.clone(),
            cache: Default::default(),
            heights: Default::default(),
            retain_wire: AtomicBool::new(self.retain_wire.load(Ordering::Relaxed)),
            zones: Mutex::new(self.zones.lock().unwrap().clone()),
            batch: AtomicU32::new(1),
            maintained: AtomicU32::new(0),
            sections: self.sections.clone(),
            column: self.column,
            sky: self.sky,
        }
    }
    /// The body of a column read from the save that no level holds: its own block entities, and every
    /// light section (as `light_update`; no neighbour is at hand to tell which exist). Nothing of it
    /// stays cached: the column is dropped once sent.
    pub fn body_alone(&self, chunk: &Chunk) -> Vec<u8> {
        let entities: HashMap<_, _> = chunk.block_entities.iter().cloned().collect();
        let body = self.body(chunk, &entities, SectionMask::ALL);
        self.release_read(chunk);
        body
    }

    /// Make what these columns need and is not cached yet (their heightmaps
    /// and sections) before their bodies are made, shared out to the warm-up
    /// threads: a batch of new terrain costs mostly its sections' first
    /// encoding. This thread takes work too until none is left, then caches
    /// what is done; it never waits for the other threads (they keep their
    /// results to themselves until then), and what one of them is still on
    /// is made again by `body_in`, the same.
    pub fn warm(&self, columns: &[&Chunk]) {
        let Some(job) = self.job(columns) else {
            return;
        };
        let Some(pool) = warm_pool() else {
            return;
        };
        let job = Arc::new(job);
        pool.post(Job::Warm(job.clone()));
        job.run();
        pool.clear(Arc::as_ptr(&job).cast());
        self.keep(&job);
    }

    /// The work `warm` shares out: the heightmaps of the columns and the
    /// distinct sections not cached yet; none when there is too little to wake the
    /// warm-up threads for.
    fn job(&self, columns: &[&Chunk]) -> Option<Warm> {
        let stale: Vec<((i32, i32), Vec<Arc<Section>>)> = match &self.tables {
            Some(_) => {
                let heights = self.heights.lock().unwrap();
                let mut seen = crate::fast_hash::FxHashSet::default();
                columns
                    .iter()
                    .filter(|c| seen.insert((c.x, c.z)) && cached_heights(&heights, c).is_none())
                    .map(|c| ((c.x, c.z), c.sections.clone()))
                    .collect()
            }
            None => Vec::new(),
        };
        let mut sections: Vec<Arc<Section>> = {
            let cache = self.cache.lock().unwrap();
            columns
                .iter()
                .flat_map(|c| &c.sections[self.sections.clone()])
                .filter(|s| {
                    cache
                        .get(&(Arc::as_ptr(s) as usize))
                        .is_none_or(|e| e.wire.is_none())
                })
                .cloned()
                .collect()
        };
        if sections.len() + stale.len() < WARM_MIN {
            return None;
        }
        let mut seen = crate::fast_hash::FxHashSet::default();
        sections.retain(|s| seen.insert(Arc::as_ptr(s)));
        let (min_y, height) = self.level();
        Some(Warm {
            coder: self.coder.clone(),
            heightmaps: self
                .tables
                .clone()
                .map(|t| (t, self.column.min_y(), min_y, height)),
            heights: stale.iter().map(|_| OnceLock::new()).collect(),
            heights_cost: stale.iter().map(|_| AtomicU32::new(0)).collect(),
            columns: stale,
            done: sections.iter().map(|_| OnceLock::new()).collect(),
            cost: sections.iter().map(|_| AtomicU32::new(0)).collect(),
            sections,
            next: AtomicUsize::new(0),
        })
    }

    /// Cache what a job's threads have finished.
    fn keep(&self, job: &Warm) {
        let batch = self.batch.load(Ordering::Relaxed);
        {
            let mut heights = self.heights.lock().unwrap();
            for (((key, sections), done), cost) in
                job.columns.iter().zip(&job.heights).zip(&job.heights_cost)
            {
                if let Some(maps) = done.get() {
                    stats().heights.lookups.fetch_add(1, Ordering::Relaxed);
                    let made = Made {
                        kept: false,
                        batch,
                        cost_us: cost.load(Ordering::Relaxed),
                    };
                    keep_heights(&mut heights, *key, sections, maps, made);
                }
            }
        }
        // Held for this batch; `clear_batch_wire` keeps what the policy admits.
        let mut cache = self.cache.lock().unwrap();
        for ((s, done), cost) in job.sections.iter().zip(&job.done).zip(&job.cost) {
            if let Some(wire) = done.get() {
                stats().sections.lookups.fetch_add(1, Ordering::Relaxed);
                let made = Made {
                    kept: false,
                    batch,
                    cost_us: cost.load(Ordering::Relaxed),
                };
                cache.store(&self.coder, s, wire.clone(), made);
            }
        }
    }

    fn body<E: std::hash::BuildHasher>(
        &self,
        chunk: &Chunk,
        block_entities: &HashMap<(i32, i32, i32), BlockEntity, E>,
        around: SectionMask,
    ) -> Vec<u8> {
        self.prepare(chunk, block_entities, around).write()
    }

    /// What of a column's body reads the level or the caches.
    fn prepare<E: std::hash::BuildHasher>(
        &self,
        chunk: &Chunk,
        block_entities: &HashMap<(i32, i32, i32), BlockEntity, E>,
        around: SectionMask,
    ) -> Prepared {
        self.prepare_view(chunk, block_entities, around, None)
    }

    fn prepare_view<E: std::hash::BuildHasher>(
        &self,
        chunk: &Chunk,
        block_entities: &HashMap<(i32, i32, i32), BlockEntity, E>,
        around: SectionMask,
        view: Option<&TerrainWires>,
    ) -> Prepared {
        let (wires, entities) = self.blocks(chunk, block_entities, view);
        let heightmaps = self.heightmaps_of(chunk);
        // Before the light: their tags' size is only known once written.
        let mut tags = Writer::new();
        List::<BlockEntityInfo>::write(&entities, &mut tags);
        Prepared {
            x: chunk.x,
            z: chunk.z,
            heightmaps,
            wires,
            tags: tags.data,
            sections: chunk.sections[self.sections.clone()].to_vec(),
            around,
            sky: self.sky,
        }
    }

    /// [`Self::body_with`] for each of `chunks`, in their order. What reads
    /// the level is done here, column by column as `body_with` does; the
    /// light layers and the writing, most of a body's cost, go to the warm-up
    /// threads too when there are enough columns. This thread takes bodies
    /// as well and waits only for the ones still being written.
    pub fn bodies_with(
        &self,
        chunks: &[&Chunk],
        world: &crate::world::World,
        protos: &dyn Fn(i32, i32) -> Option<SectionMask>,
    ) -> Vec<Vec<u8>> {
        let columns: Vec<Prepared> = chunks
            .iter()
            .map(|c| self.prepare(c, &world.block_entities, self.around(c, world, protos)))
            .collect();
        let pool = if columns.len() >= BODIES_MIN {
            warm_pool()
        } else {
            None
        };
        let Some(pool) = pool else {
            return columns.iter().map(Prepared::write).collect();
        };
        let job = Arc::new(Bodies {
            done: columns.iter().map(|_| OnceLock::new()).collect(),
            columns,
            next: AtomicUsize::new(0),
        });
        pool.post(Job::Bodies(job.clone()));
        job.run();
        pool.clear(Arc::as_ptr(&job).cast());
        job.columns
            .iter()
            .zip(&job.done)
            .map(|(c, done)| {
                let body = done.get_or_init(|| std::sync::Mutex::new(c.write()));
                std::mem::take(&mut *body.lock().unwrap())
            })
            .collect()
    }

    /// ClientboundLightUpdatePacket for the light sections over `changed` (a
    /// bit per section of the column, `sectionLightChanged`), as vanilla's
    /// `ClientboundLightUpdatePacketData` writes them, with both kinds of
    /// each section (Horizon's light engine doesn't tell them apart; the
    /// client keeps the same light either way). A section changed as its
    /// last block went (light dimming around a removed block) is sent too:
    /// a client not tracking the block would otherwise keep its old light.
    pub fn light_update(&self, chunk: &Chunk, changed: SectionMask) -> Vec<u8> {
        let first = self.sections.start;
        // Light section b holds the column's section first + b - 1.
        let lights: Vec<(usize, SectionLight)> = (1..=self.sections.len())
            .filter(|&b| changed.contains(first + b - 1))
            .map(|b| (b, SectionLight::of(&chunk.sections[first + b - 1])))
            .collect();
        horizon_protocol::packets::play::Clientbound::LightUpdate(
            horizon_protocol::packets::play::LightUpdate {
                x: chunk.x,
                z: chunk.z,
                light: light_data_of(&lights, self.sky),
            },
        )
        .encode()
    }

    pub fn encode<E: std::hash::BuildHasher>(
        &self,
        chunk: &Chunk,
        block_entities: &HashMap<(i32, i32, i32), BlockEntity, E>,
    ) -> LevelChunkWithLight {
        let mut packet = self.encode_blocks(chunk, block_entities);
        packet.light = self.light_data(chunk, SectionMask::ALL);
        packet
    }

    /// The packet without its light.
    fn encode_blocks<E: std::hash::BuildHasher>(
        &self,
        chunk: &Chunk,
        block_entities: &HashMap<(i32, i32, i32), BlockEntity, E>,
    ) -> LevelChunkWithLight {
        let (wires, block_entities) = self.blocks(chunk, block_entities, None);
        LevelChunkWithLight {
            x: chunk.x,
            z: chunk.z,
            chunk: ChunkData {
                heightmaps: self.heightmaps_of(chunk).to_vec(),
                buffer: wires.concat(),
                block_entities,
            },
            light: LightData {
                sky_mask: Vec::new(),
                block_mask: Vec::new(),
                empty_sky_mask: Vec::new(),
                empty_block_mask: Vec::new(),
                sky: Vec::new(),
                block: Vec::new(),
            },
        }
    }

    fn heightmaps_of(&self, chunk: &Chunk) -> ColumnHeightmaps {
        self.tables
            .as_ref()
            .map(|t| self.heightmaps(chunk, t))
            .unwrap_or_default()
    }

    /// The level's sections on the wire, and the column's block entities in
    /// the packet's order.
    fn blocks<E: std::hash::BuildHasher>(
        &self,
        chunk: &Chunk,
        block_entities: &HashMap<(i32, i32, i32), BlockEntity, E>,
        view: Option<&TerrainWires>,
    ) -> (Vec<Arc<[u8]>>, Vec<BlockEntityInfo>) {
        let mut wires = Vec::with_capacity(self.sections.len());
        let mut entity_infos = Vec::new();
        for (i, s) in chunk
            .sections
            .iter()
            .enumerate()
            .skip(self.sections.start)
            .take(self.sections.len())
        {
            let (encoded, entities) = view
                .and_then(|view| view.0.get(i - self.sections.start)?.clone())
                .unwrap_or_else(|| self.section_wire(s));
            // The section's block entity blocks, kept with its bytes, in the
            // order a scan of every block would find them.
            entity_infos.extend(entities.iter().filter_map(|&(index, state)| {
                self.chunk_entity_info(chunk, block_entities, i, index, state)
            }));
            wires.push(encoded);
        }
        Self::order_chunk_entities(chunk, &mut entity_infos);
        (wires, entity_infos)
    }

    fn chunk_entity_info<E: std::hash::BuildHasher>(
        &self,
        chunk: &Chunk,
        block_entities: &HashMap<(i32, i32, i32), BlockEntity, E>,
        section: usize,
        index: u16,
        state: u32,
    ) -> Option<BlockEntityInfo> {
        let kind = self.entity_type(state)?;
        let x = i32::from(index & 15);
        let z = i32::from(index >> 4 & 15);
        let y = chunk.min_y() + section as i32 * 16 + i32::from(index >> 8);
        let pos = (chunk.x * 16 + x, y, chunk.z * 16 + z);
        let entity = block_entities.get(&pos);
        if !self.entity_matches(state, entity) {
            return None;
        }
        Some(BlockEntityInfo {
            packed_xz: ((x << 4) | z) as i8,
            y: y as i16,
            kind,
            tag: entity
                .and_then(|e| self.update_tag(pos, state, e))
                .or_else(|| pot_tag(chunk, pos))
                .filter(|t| !matches!(t, Tag::Compound(c) if c.is_empty()))
                .unwrap_or(Tag::End),
        })
    }

    fn order_chunk_entities(chunk: &Chunk, entity_infos: &mut Vec<BlockEntityInfo>) {
        // A loaded chunk's block entities enter its maps in the save's order
        // (ChunkAccess.pendingBlockEntities, then LevelChunk.blockEntities):
        // keys that share a bucket keep that order. Others follow in scan order.
        if let Some(order) = chunk.saved.as_ref().map(|s| &s.block_entity_order)
            && !order.is_empty()
        {
            let at = |e: &BlockEntityInfo| {
                let pos = (
                    chunk.x * 16 + i32::from(e.packed_xz as u8 >> 4),
                    i32::from(e.y),
                    chunk.z * 16 + i32::from(e.packed_xz as u8 & 15),
                );
                order.iter().position(|p| *p == pos).unwrap_or(usize::MAX)
            };
            entity_infos.sort_by_key(at);
        }
        java_hash_order(entity_infos, |e| {
            (
                chunk.x * 16 + i32::from(e.packed_xz as u8 >> 4),
                i32::from(e.y),
                chunk.z * 16 + i32::from(e.packed_xz as u8 & 15),
            )
        });
    }

    /// ClientboundLightUpdatePacketData: the light layers of the sections
    /// that exist around the column (`around`: the non-air sections of it
    /// and its neighbours), written from the sections' own light.
    fn light_data(&self, chunk: &Chunk, around: SectionMask) -> LightData {
        light_data_of(&self.light_sections(chunk, around), self.sky)
    }

    fn light_sections(&self, chunk: &Chunk, around: SectionMask) -> Vec<(usize, SectionLight)> {
        light_sections(
            &chunk.sections[self.sections.clone()],
            around,
            SectionLight::of,
        )
    }
}

/// The order LevelChunk.getBlockEntities() iterates in: a fastutil
/// Object2ObjectOpenHashMap keyed by BlockPos (linear probing from
/// HashCommon.mix(hashCode), grown at 3/4 by reinserting from the top of
/// the table, iterated from the top down), filled in the order of the
/// java.util.HashMap of pending block entities that the loaded chunk's list
/// (`items` in section order) went through.
fn java_hash_order<T>(items: &mut Vec<T>, pos: impl Fn(&T) -> (i32, i32, i32)) {
    // Vec3i.hashCode.
    let hash = |&(x, y, z): &(i32, i32, i32)| {
        y.wrapping_add(z.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(x)
    };
    let keys: Vec<i32> = items.iter().map(|i| hash(&pos(i))).collect();
    // java.util.HashMap: buckets in index order, insertion order within one.
    let mut capacity = 16usize;
    while keys.len() * 4 > capacity * 3 {
        capacity *= 2;
    }
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by_key(|&i| {
        ((keys[i] ^ ((keys[i] as u32) >> 16) as i32) as u32 as usize) & (capacity - 1)
    });
    // Object2ObjectOpenHashMap.
    let mix = |h: i32| {
        let h = h.wrapping_mul(0x9E37_79B9_u32 as i32) as u32;
        (h ^ (h >> 16)) as usize
    };
    let put = |table: &mut Vec<Option<usize>>, i: usize| {
        let mask = table.len() - 1;
        let mut at = mix(keys[i]) & mask;
        while table[at].is_some() {
            at = (at + 1) & mask;
        }
        table[at] = Some(i);
    };
    // Default expected size 16: HashCommon.arraySize(16, 0.75) = 32 slots.
    let mut table: Vec<Option<usize>> = vec![None; 32];
    for (size, &i) in order.iter().enumerate() {
        put(&mut table, i);
        // insert: `if (size++ >= maxFill) rehash(arraySize(size + 1, f))`.
        let max_fill = (table.len() * 3).div_ceil(4).min(table.len() - 1);
        if size >= max_fill {
            let grown = ((size + 2) * 4).div_ceil(3).next_power_of_two().max(2);
            let old = std::mem::replace(&mut table, vec![None; grown]);
            for &j in old.iter().rev().flatten() {
                put(&mut table, j);
            }
        }
    }
    let iteration: Vec<usize> = table.iter().rev().flatten().copied().collect();
    let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
    items.extend(iteration.into_iter().filter_map(|i| slots[i].take()));
}

/// The update tag of a block entity (getUpdateTag) for what the client shows.
/// `trial_active`: its block state is `trial_spawner_state=active`, which a
/// trial spawner's tag depends on.
pub fn entity_tag(entity: &BlockEntity, trial_active: bool) -> Option<Tag> {
    match entity {
        BlockEntity::Sign(sign) => Some(Tag::compound(sign.encode())),
        BlockEntity::Spawner(s) => Some(s.update_tag()),
        BlockEntity::Brushable(b) => {
            let mut entries = Vec::new();
            if let Some(face) = b.hit_direction {
                entries.push(("hit_direction", Tag::Byte(face as i8)));
            }
            if let Some(item) = &b.item {
                entries.push(("item", crate::save::item_to_nbt(item)));
            }
            Some(Tag::compound(entries))
        }
        // StructureBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::StructureBlock(b) => Some(Tag::compound(b.save())),
        // JigsawBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::JigsawBlock(b) => Some(Tag::compound(b.save())),
        // TestBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::TestBlock(b) => Some(Tag::compound(b.save())),
        // TestInstanceBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::TestInstanceBlock(b) => Some(Tag::compound(b.save())),
        BlockEntity::Shelf(s) => Some(Tag::compound([
            ("Items", crate::save::encode_items(&s.items)),
            (
                "align_items_to_bottom",
                Tag::Byte(i8::from(s.align_to_bottom)),
            ),
        ])),
        // BannerBlockEntity.getUpdateTag: saveWithoutMetadata, so the patterns,
        // the custom name and the components.
        BlockEntity::Banner(b) => {
            let mut entries = Vec::new();
            if !b.layers.is_empty() {
                entries.push(("patterns", crate::banner::layers_to_nbt(&b.layers)));
            }
            if let Some(name) = &b.name {
                entries.push(("CustomName", name.clone()));
            }
            entries.push(("components", Tag::Compound(b.components.clone())));
            Some(Tag::compound(entries))
        }
        // VaultBlockEntity.getUpdateTag: the shared data, which holds the display item.
        BlockEntity::Vault(v) => Some(v.update_tag()),
        // TrialSpawnerStateData.getUpdateTag: next_mob_spawns_at (ACTIVE only,
        // 0 included) and the spawn data the mob is drawn from.
        BlockEntity::TrialSpawner(t) => {
            let mut entries = Vec::with_capacity(2);
            if trial_active {
                entries.push(("next_mob_spawns_at", Tag::Long(t.next_mob_spawns_at)));
            }
            if let Some(d) = &t.next_spawn_data {
                entries.push(("spawn_data", d.encode()));
            }
            (!entries.is_empty()).then(|| Tag::compound(entries))
        }
        // SkullBlockEntity: the profile is the whole reason a head differs.
        BlockEntity::Skull(s) => {
            let mut entries = Vec::new();
            if let Some(profile) = &s.profile {
                entries.push(("profile", profile.clone()));
            }
            if let Some(sound) = &s.note_block_sound {
                entries.push(("note_block_sound", Tag::String(sound.as_str().into())));
            }
            if let Some(name) = &s.custom_name {
                entries.push(("custom_name", name.clone()));
            }
            Some(Tag::compound(entries))
        }
        // BeaconBlockEntity.getUpdateTag: saveCustomOnly, the effects and the
        // levels (no name or lock is kept here).
        BlockEntity::Beacon(b) => {
            let mut entries = Vec::new();
            if let Some(effect) = &b.primary {
                entries.push(("primary_effect", Tag::String(effect.as_str().into())));
            }
            if let Some(effect) = &b.secondary {
                entries.push(("secondary_effect", Tag::String(effect.as_str().into())));
            }
            entries.push(("Levels", Tag::Int(b.levels)));
            Some(Tag::compound(entries))
        }
        // TheEndGatewayBlockEntity.getUpdateTag: saveCustomOnly, so the age the
        // client's beam counts from, the exit and ExactTeleport when set.
        BlockEntity::EndGateway(g) => {
            let mut entries = vec![("Age", Tag::Long(g.age))];
            if let Some(exit) = g.exit_portal {
                entries.push(("exit_portal", Tag::IntArray(exit.to_vec())));
            }
            if g.exact_teleport {
                entries.push(("ExactTeleport", Tag::Byte(1)));
            }
            Some(Tag::compound(entries))
        }
        // CreakingHeartBlockEntity.getUpdateTag: saveCustomOnly, the protector.
        BlockEntity::CreakingHeart(h) => Some(Tag::compound(
            h.creaking
                .map(|(_, uuid)| ("creaking", crate::save::uuid_tag(uuid))),
        )),
        // ConduitBlockEntity.getUpdateTag: saveCustomOnly, which for a conduit
        // is its `Target` alone. The empty tag of a conduit that stopped
        // hunting still goes out (remote.rs loads it): it clears the target.
        BlockEntity::Conduit(target) => Some(Tag::compound(
            target.map(|uuid| ("Target", Tag::IntArray(uuid.to_vec()))),
        )),
        // No getUpdatePacket: these, chests, hives, command blocks and the rest.
        BlockEntity::Jukebox(_) | BlockEntity::Lectern(_) => None,
        // CampfireBlockEntity.getUpdateTag: the items alone.
        BlockEntity::Campfire(c) => Some(Tag::compound([(
            "Items",
            crate::save::encode_items(&c.items),
        )])),
        _ => None,
    }
}

/// The update tag of the decorated pot at `pos` (DecoratedPotBlockEntity.getUpdateTag,
/// saveCustomOnly). A pot is not a block entity here: its tag is the chunk's saved one.
pub fn pot_tag(chunk: &Chunk, pos: (i32, i32, i32)) -> Option<Tag> {
    let at = chunk.saved.as_ref()?.block_entities.iter().find(|t| {
        t.get("id") == Some(&Tag::String("minecraft:decorated_pot".into()))
            && t.get("x") == Some(&Tag::Int(pos.0))
            && t.get("y") == Some(&Tag::Int(pos.1))
            && t.get("z") == Some(&Tag::Int(pos.2))
    })?;
    let entries: Vec<_> = ["sherds", "LootTable", "LootTableSeed", "item"]
        .into_iter()
        .filter_map(|k| {
            let mut value = at.get(k)?.clone();
            if k == "item" {
                crate::save::strip_provenance(&mut value);
            }
            Some((k, value))
        })
        .collect();
    (!entries.is_empty()).then(|| Tag::compound(entries))
}

/// Light sections run from one below the world to one above it. A layer
/// exists where vanilla's light storage keeps one: within one section of a
/// non-air section of this column or a neighbouring one (`around`, index i
/// for section i; LayerLightSectionStorage.updateSectionStatus). An existing
/// layer is sent, or marked empty when all dark; the others are left out.
#[cfg(test)]
fn light_data(sections: &[Arc<Section>], around: SectionMask) -> LightData {
    let lights = light_sections(sections, around, SectionLight::of);
    light_data_of(&lights, true)
}

/// A light section's two DataLayers, written from a resident section's own
/// light (a layer it keeps is already a DataLayer), or one value everywhere.
enum SectionLight {
    /// A section, and whether its sky and its block layer hold any light.
    Of(Arc<Section>, bool, bool),
    /// Sky light in the high nibble, block light in the low one.
    Uniform(u8),
}
impl SectionLight {
    fn of(section: &Arc<Section>) -> Self {
        match section.light {
            Light::Uniform(v) => Self::Uniform(v),
            ref light => Self::Of(section.clone(), light.any(0xF0), light.any(15)),
        }
    }
    /// Whether the sky and the block layer hold any light.
    fn any(&self) -> (bool, bool) {
        match self {
            Self::Of(_, sky, block) => (*sky, *block),
            Self::Uniform(v) => (v >> 4 != 0, v & 15 != 0),
        }
    }
    /// Append the sky or the block layer's 2048 bytes.
    fn put(&self, sky: bool, out: &mut Vec<u8>) {
        let fill = |out: &mut Vec<u8>, n: u8| out.resize(out.len() + 2048, n | n << 4);
        match self {
            Self::Uniform(v) => fill(out, if sky { v >> 4 } else { v & 15 }),
            Self::Of(section, ..) => section.light.extend_layer(sky, out),
        }
    }
}

/// The existing light sections, by index from below the world, with their
/// layers (`section` giving a section of the world's).
fn light_sections(
    sections: &[Arc<Section>],
    around: SectionMask,
    section: impl Fn(&Arc<Section>) -> SectionLight,
) -> Vec<(usize, SectionLight)> {
    let n = sections.len();
    // Light section b holds chunk section b - 1.
    let exists =
        |b: usize| (b.saturating_sub(2)..=b.min(n - 1)).any(|s| s + 2 >= b && around.contains(s));
    (0..n + 2)
        .filter(|&b| exists(b))
        .map(|b| {
            let light = match b {
                // Below the world nothing is lit; above it the sky is full.
                0 => SectionLight::Uniform(0),
                _ if b == n + 1 => SectionLight::Uniform(0xF0),
                _ => section(&sections[b - 1]),
            };
            (b, light)
        })
        .collect()
}

/// The four masks of ClientboundLightUpdatePacketData (sky, block, empty
/// sky, empty block); a level without sky light has no sky storage at all.
fn light_masks(lights: &[(usize, SectionLight)], sky: bool) -> [Vec<u8>; 4] {
    let mut masks: [Vec<u8>; 4] = Default::default();
    for (b, light) in lights {
        let (sky_any, block_any) = light.any();
        if sky {
            set_bit(&mut masks[if sky_any { 0 } else { 2 }], *b);
        }
        set_bit(&mut masks[if block_any { 1 } else { 3 }], *b);
    }
    masks
}

/// The layers sent of one kind: those with any light.
fn sent_layers(
    lights: &[(usize, SectionLight)],
    sky: bool,
) -> impl Iterator<Item = &SectionLight> + Clone {
    lights.iter().map(|(_, l)| l).filter(move |l| {
        let (sky_any, block_any) = l.any();
        if sky { sky_any } else { block_any }
    })
}

fn light_data_of(lights: &[(usize, SectionLight)], sky: bool) -> LightData {
    let [sky_mask, block_mask, empty_sky_mask, empty_block_mask] = light_masks(lights, sky);
    let layers = |kind: bool| -> Vec<Vec<u8>> {
        sent_layers(lights, kind)
            .map(|l| {
                let mut layer = Vec::with_capacity(2048);
                l.put(kind, &mut layer);
                layer
            })
            .collect()
    };
    LightData {
        sky_mask,
        block_mask,
        empty_sky_mask,
        empty_block_mask,
        sky: if sky { layers(true) } else { Vec::new() },
        block: layers(false),
    }
}

/// LightData.write, from the layers themselves.
fn write_light(lights: &[(usize, SectionLight)], sky: bool, w: &mut Writer) {
    for mask in light_masks(lights, sky) {
        BitSet::write(&mask, w);
    }
    for kind in [true, false] {
        let layers = sent_layers(lights, kind).filter(|_| sky || !kind);
        w.varint(layers.clone().count() as i32);
        for l in layers {
            w.varint(2048);
            l.put(kind, &mut w.data);
        }
    }
}

#[cfg(test)]
mod light_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, MIN_Y, SECTIONS};
    use horizon_core::nbt::JavaString;
    use horizon_protocol::packets::play;

    #[test]
    fn block_entity_blocks_are_recognised() {
        assert_eq!(
            block_entity_type("minecraft:oak_sign"),
            Some("minecraft:sign")
        );
        assert_eq!(
            block_entity_type("minecraft:oak_wall_hanging_sign"),
            Some("minecraft:hanging_sign")
        );
        assert_eq!(
            block_entity_type("minecraft:red_shulker_box"),
            Some("minecraft:shulker_box")
        );
        assert_eq!(block_entity_type("minecraft:stone"), None);
    }

    #[test]
    fn block_entities_come_from_the_cached_section_in_scan_order() {
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:chest",
            "minecraft:oak_sign",
        ]
        .map(|n| (Arc::<str>::from(n), false));
        let encoder = ChunkEncoder::new(states, &builtin, &[], &[]);
        let mut chunk = Chunk::empty(2, -3);
        for (x, y, z, state) in [(15, 3, 0, 2), (0, 3, 15, 3), (4, 3, 4, 1), (7, 40, 2, 2)] {
            chunk.set(x, MIN_Y + y, z, state);
        }
        // Every block of a section looked at, as the scan did before the cache.
        let scan = |chunk: &Chunk| {
            let mut found = Vec::new();
            for (i, s) in chunk.sections.iter().enumerate() {
                for y in 0..16 {
                    for z in 0..16 {
                        for x in 0..16 {
                            let state = s.get(crate::chunk::index(x, y, z));
                            if let Some(kind) = encoder.entity_type(state) {
                                found.push((x, MIN_Y + i as i32 * 16 + y, z, kind));
                            }
                        }
                    }
                }
            }
            // Then the order the packet gives them, as encode_blocks does.
            java_hash_order(&mut found, |e| {
                (chunk.x * 16 + e.0, e.1, chunk.z * 16 + e.2)
            });
            found
        };
        let sent = |chunk: &Chunk| {
            let packet = encoder.encode(chunk, &HashMap::new());
            let infos = packet.chunk.block_entities;
            infos
                .iter()
                .map(|e| {
                    let xz = e.packed_xz as u8;
                    (
                        i32::from(xz >> 4),
                        i32::from(e.y),
                        i32::from(xz & 15),
                        e.kind,
                    )
                })
                .collect::<Vec<_>>()
        };
        let expected = scan(&chunk);
        assert_eq!(expected.len(), 3);
        assert_eq!(sent(&chunk), expected);
        // From the cache the second time, and after an edit.
        assert_eq!(sent(&chunk), expected);
        chunk.set(15, MIN_Y + 3, 0, 0);
        chunk.set(9, MIN_Y + 3, 9, 3);
        assert_eq!(sent(&chunk), scan(&chunk));
    }

    /// Shared types are resolved per state; undeclared and stale entities stay off the wire.

    #[test]
    fn shared_block_entity_types_supply_chunks_updates_and_detached_encoders() {
        use crate::block_entity_types::BlockEntityTypes;
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7},
                "test:machine": {"protocol_id": 49},
                "test:casing": {"protocol_id": 50}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [
                ("test:press".into(), "test:machine".into()),
                ("test:mill".into(), "test:machine".into()),
            ]
            .into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
        );
        let states = [
            "minecraft:air",
            "test:press",
            "test:mill",
            "test:press",
            "test:casing",
        ]
        .map(|n| {
            (
                Arc::<str>::from(n),
                false,
                (n == "test:press").then_some(crate::blocks::SignForm {
                    hanging: false,
                    wall: false,
                }),
            )
        });
        let mut encoder = ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types));
        for state in [1, 2, 3] {
            assert_eq!(encoder.entity_type(state), Some(49));
        }
        assert_eq!(
            encoder.entity_type(4),
            None,
            "no implicit type=block fallback"
        );
        encoder.mod_update_tag = Some(|pos, _, entity| {
            let mut tag = Compound::new();
            tag.insert(
                "active".into(),
                entity.nbt.get(&JavaString::from("active"))?.clone(),
            );
            tag.insert("x".into(), Tag::Int(pos[0]));
            Some(tag)
        });
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(1, MIN_Y + 2, 3, 1);
        chunk.set(5, MIN_Y + 2, 5, 4);
        chunk.set(2, MIN_Y + 2, 3, 2);
        chunk.set(3, MIN_Y + 2, 3, 3);
        chunk.set(4, MIN_Y + 2, 3, 1); // declared, but no instance
        let mut machine = ModBlockEntity::new("test:machine".into(), Default::default());
        machine.nbt.insert("active".into(), Tag::Byte(1));
        machine.nbt.insert("recipe".into(), Tag::Int(7));
        let mut block_entities = HashMap::from([
            (
                (1, MIN_Y + 2, 3),
                BlockEntity::Mod(Box::new(machine.clone())),
            ),
            ((2, MIN_Y + 2, 3), BlockEntity::Mod(Box::new(machine))),
            (
                (3, MIN_Y + 2, 3),
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "test:wrong".into(),
                    Default::default(),
                ))),
            ),
        ]);
        assert!(!encoder.entity_matches(1, None));
        assert!(!encoder.entity_matches(3, block_entities.get(&(3, MIN_Y + 2, 3))));
        let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
        assert_eq!(infos.len(), 2, "only the two matching entities are sent");
        for info in &infos {
            assert_eq!((info.kind, info.y), (49, (MIN_Y + 2) as i16));
            let mut expected = Compound::new();
            expected.insert("active".into(), Tag::Byte(1));
            expected.insert("x".into(), Tag::Int(i32::from(info.packed_xz as u8 >> 4)));
            assert_eq!(info.tag, Tag::Compound(expected));
        }
        // As does an encoder for saved chunks past the view distance (`lan::far`).
        let far = encoder.detached().encode(&chunk, &block_entities);
        assert_eq!(far.chunk.block_entities.len(), 2);
        for info in far.chunk.block_entities {
            let original = infos
                .iter()
                .find(|i| i.packed_xz == info.packed_xz)
                .unwrap();
            assert_eq!(info.tag, original.tag);
        }
        // The alternate property state of press uses the same type.
        block_entities.insert(
            (3, MIN_Y + 2, 3),
            block_entities[&(1, MIN_Y + 2, 3)].clone(),
        );
        let all = encoder.encode(&chunk, &block_entities).chunk.block_entities;
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|e| e.kind == 49));
        // An empty tag is not sent either (BlockEntityInfo.create).
        encoder.mod_update_tag = Some(|_, _, _| Some(Compound::new()));
        let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
        assert_eq!(infos[0].tag, Tag::End);
        // Without the hook, nothing of it is sent.
        encoder.mod_update_tag = None;
        let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
        assert_eq!(infos[0].tag, Tag::End);
    }

    /// A chunk leaves queued one-shot fields alone; a change's tag takes them, once.
    #[test]
    fn only_a_changes_tag_takes_queued_client_update_fields() {
        use crate::block_entity_types::BlockEntityTypes;
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type":{"entries":{"test:machine":{"protocol_id":49}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [("test:machine".into(), "test:machine".into())].into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
        );
        let states = ["minecraft:air", "test:machine"].map(|n| (Arc::<str>::from(n), false, None));
        let mut encoder = ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types));
        encoder.mod_update_tag =
            Some(|_, _, entity| (!entity.nbt.is_empty()).then(|| entity.nbt.clone()));
        let mut chunk = Chunk::empty(0, 0);
        let pos = (1, MIN_Y + 2, 3);
        chunk.set(pos.0, pos.1, pos.2, 1);
        let progress = (JavaString::from("progress"), Tag::Int(7));
        let effect = (JavaString::from("effect"), Tag::Int(23));
        let machine = ModBlockEntity::new(
            "test:machine".into(),
            crate::containers::ModBlockEntityFields {
                nbt: Compound::from([progress.clone()]),
                ..Default::default()
            },
        );
        machine.set_client_update_fields(Compound::from([effect.clone()]));
        let entities = HashMap::from([(pos, BlockEntity::Mod(Box::new(machine)))]);
        let plain = Tag::Compound(Compound::from([progress.clone()]));
        for _ in 0..2 {
            let sent = encoder.encode(&chunk, &entities).chunk.block_entities;
            assert_eq!(sent[0].tag, plain);
        }
        assert_eq!(
            encoder.update_tag(pos, 0, &entities[&pos]),
            Some(plain.clone())
        );
        assert_eq!(
            encoder.change_tag(pos, 0, &entities[&pos]),
            Some(Tag::Compound(Compound::from([progress, effect.clone()])))
        );
        // Fields a client can't read (one byte past vanilla's 2 MiB network quota, or one tag past
        // the 262,144 it allows) are dropped: the change still sends the plain tag, nothing waits.
        let BlockEntity::Mod(queued) = &entities[&pos] else {
            unreachable!()
        };
        for unreadable in [
            Tag::ByteArray(vec![0; 2_097_153]),
            Tag::List(vec![Tag::Byte(0); 262_145]),
        ] {
            queued.set_client_update_fields(Compound::from([(
                JavaString::from("effect"),
                unreadable,
            )]));
            assert_eq!(
                encoder.change_tag(pos, 0, &entities[&pos]),
                Some(plain.clone())
            );
            assert!(!queued.has_client_update_fields());
        }
        assert_eq!(encoder.change_tag(pos, 0, &entities[&pos]), Some(plain));
        // A block entity whose mod sends no tag still sends its fields, alone.
        let silent = ModBlockEntity::new("test:machine".into(), Default::default());
        silent.set_client_update_fields(Compound::from([effect.clone()]));
        let silent = BlockEntity::Mod(Box::new(silent));
        assert_eq!(
            encoder.change_tag(pos, 0, &silent),
            Some(Tag::Compound(Compound::from([effect])))
        );
        assert_eq!(encoder.change_tag(pos, 0, &silent), None);
    }

    /// A mod's sign is of vanilla's block entity type, as its block is on
    /// `BlockEntityType.SIGN`'s list, and goes out with its text. Another mod
    /// block's type stays its own, and a sign block entity on it stays out.
    #[test]
    fn a_mods_sign_goes_out_with_vanillas_type_and_its_text() {
        use crate::blocks::SignForm;

        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:sign": {"protocol_id": 7},
                "minecraft:hanging_sign": {"protocol_id": 8},
                "test:notice": {"protocol_id": 49},
                "test:lantern": {"protocol_id": 50},
                "test:casing": {"protocol_id": 51}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "test:notice",
            "test:lantern",
            "test:casing",
        ]
        .map(|n| (Arc::<str>::from(n), false));
        let states = states.map(|(name, fluid)| {
            let form = match &*name {
                "test:notice" => Some(SignForm {
                    hanging: false,
                    wall: false,
                }),
                "test:lantern" => Some(SignForm {
                    hanging: true,
                    wall: true,
                }),
                _ => None,
            };
            (name, fluid, form)
        });
        let encoder = ChunkEncoder::with_signs(states, &builtin, &[], &[]);
        let (notice, lantern, casing) = ((1, MIN_Y + 2, 3), (5, MIN_Y + 2, 5), (9, MIN_Y + 2, 9));
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(notice.0, notice.1, notice.2, 1);
        chunk.set(lantern.0, lantern.1, lantern.2, 2);
        chunk.set(casing.0, casing.1, casing.2, 3);
        let mut sign = crate::signs::SignData::default();
        sign.front.lines[0] = "Hello".into();
        let hanging = crate::signs::SignData {
            hanging: true,
            ..Default::default()
        };
        let block_entities = HashMap::from([
            (notice, BlockEntity::Sign(sign.clone())),
            (lantern, BlockEntity::Sign(hanging.clone())),
            (casing, BlockEntity::Sign(sign.clone())),
        ]);
        let infos = encoder.encode(&chunk, &block_entities).chunk.block_entities;
        let sent = |kind: i32| infos.iter().find(|i| i.kind == kind).map(|i| &i.tag);
        assert_eq!(sent(7), Some(&Tag::compound(sign.encode())));
        assert_eq!(sent(8), Some(&Tag::compound(hanging.encode())));
        assert_eq!(infos.len(), 2, "the casing is no sign: {infos:?}");
        // The same encoder supplies the type and fresh tag for incremental
        // BlockEntityData packets, even after the chunk's section was cached.
        sign.back.lines[0] = "Back".into();
        sign.front.color = 9;
        sign.back.glowing = true;
        sign.waxed = true;
        let entity = BlockEntity::Sign(sign);
        assert_eq!(encoder.entity_type(1), Some(7));
        assert_eq!(encoder.entity_type(2), Some(8));
        let tag = encoder.update_tag(notice, 1, &entity).unwrap();
        let mut nbt = match tag {
            Tag::Compound(fields) => fields,
            _ => panic!("sign update is not a compound"),
        };
        nbt.insert("id".into(), Tag::String("minecraft:sign".into()));
        for (axis, value) in ["x", "y", "z"]
            .into_iter()
            .zip([notice.0, notice.1, notice.2])
        {
            nbt.insert(axis.into(), Tag::Int(value));
        }
        let (_, loaded) = crate::save::decode_block_entity(&Tag::Compound(nbt)).unwrap();
        assert!(
            matches!((&loaded, &entity), (BlockEntity::Sign(a), BlockEntity::Sign(b)) if a == b)
        );
        let changed = HashMap::from([(notice, entity)]);
        for encoder in [encoder.detached(), encoder] {
            let sent = encoder.encode(&chunk, &changed).chunk.block_entities;
            assert_eq!(
                sent.iter().find(|i| i.kind == 7).unwrap().tag,
                encoder.update_tag(notice, 1, &changed[&notice]).unwrap()
            );
        }
    }

    pub(super) fn encoder() -> ChunkEncoder {
        let states = ["minecraft:air", "minecraft:stone", "minecraft:water"]
            .map(|n| (Arc::<str>::from(n), n.ends_with("water")));
        ChunkEncoder::new(states, &Builtin::default(), &[], &[])
    }

    /// The bytes on the wire for a section, encoded afresh.
    fn fresh(encoder: &ChunkEncoder, section: &Section) -> Vec<u8> {
        let mut w = horizon_protocol::buf::Writer::new();
        encoder.coder.section(section).0.write(&mut w);
        w.data
    }

    #[test]
    fn provenance_pot_update_bytes_hide_outer_and_nested_stack_ids() {
        use crate::items::ItemStack;
        use horizon_core::provenance::{StackId, with_disk_codec};

        let encode = |outer, inner| {
            let mut item = ItemStack::new("minecraft:shulker_box", 1);
            let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
            item.stack_id = outer;
            sword.stack_id = inner;
            item.data_mut().container.push((0, sword));
            let saved = with_disk_codec(|| crate::save::item_to_nbt(&item));
            let mut chunk = Chunk::empty(0, 0);
            Arc::make_mut(chunk.saved.get_or_insert_default())
                .block_entities
                .push(Tag::compound([
                    ("id", Tag::String("minecraft:decorated_pot".into())),
                    ("x", Tag::Int(0)),
                    ("y", Tag::Int(64)),
                    ("z", Tag::Int(0)),
                    ("item", saved.clone()),
                ]));
            let tag = pot_tag(&chunk, (0, 64, 0)).unwrap();
            let bytes = horizon_core::nbt::write_network(&tag, Default::default()).unwrap();
            (saved, bytes)
        };
        let (plain, plain_bytes) = encode(StackId::NONE, StackId::NONE);
        let (tracked, tracked_bytes) = encode(StackId::new(5, 32), StackId::new(5, 33));
        assert_ne!(plain, tracked, "fixture actually stores both identities");
        assert_eq!(tracked_bytes, plain_bytes);
    }

    #[test]
    fn provenance_chunk_packet_keeps_disk_ids_private() {
        use crate::items::ItemStack;
        use horizon_core::provenance::StackId;
        let states = ["minecraft:air", "minecraft:chest", "minecraft:oak_shelf"]
            .map(|name| (Arc::<str>::from(name), false));
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type":{"entries":{"minecraft:chest":{"protocol_id":1},"minecraft:shelf":{"protocol_id":2}}}}"#,
        ).unwrap();
        let mut encoder = ChunkEncoder::new(states, &builtin, &[], &[]);
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(0, 64, 0, 1);
        chunk.set(1, 64, 0, 2);
        let untracked = ItemStack::new("minecraft:netherite_sword", 1);
        let mut tracked = untracked.clone();
        tracked.stack_id = StackId::new(5, 32);
        let encode = |encoder: &mut ChunkEncoder, item: ItemStack| {
            let chest = BlockEntity::Chest(vec![Some(item.clone())]);
            let shelf = BlockEntity::Shelf(Box::new(crate::chunk::block_entity::Shelf {
                items: [Some(item), None, None],
                ..Default::default()
            }));
            let entities = HashMap::from([((0, 64, 0), chest), ((1, 64, 0), shelf)]);
            let sent = encoder.encode(&chunk, &entities).chunk.block_entities;
            assert!(
                !sent.is_empty(),
                "shelf stack must be transmitted by the chunk packet"
            );
            sent.into_iter()
                .map(|entity| entity.tag)
                .collect::<Vec<_>>()
        };
        let plain = encode(&mut encoder, untracked);
        let tracked = encode(&mut encoder, tracked);
        assert_eq!(tracked, plain);
        assert!(
            tracked
                .iter()
                .all(|tag| !format!("{tag:?}").contains("horizon:stack_id"))
        );
    }

    #[test]
    fn uniform_and_mixed_biomes_keep_the_network_palette() {
        let names = ["minecraft:plains".to_owned(), "minecraft:desert".to_owned()];
        let encoder = ChunkEncoder::new(
            [(Arc::<str>::from("minecraft:air"), false)],
            &Builtin::default(),
            &names,
            &[names[1].clone(), names[0].clone()],
        );
        let mut section = Section {
            biomes: horizon_core::paletted::PalettedContainer::new(BLOCK_BIOME_STRATEGY, 0),
            ..Section::default()
        };
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted {
                bits: 0,
                palette: vec![1],
                data: Vec::new()
            }
        );
        let mut quart = Section::default();
        quart.biomes.set(63, 1);
        let mut expanded = [1; BLOCKS];
        for y in 12..16 {
            for z in 12..16 {
                expanded[y * 256 + z * 16 + 12..y * 256 + z * 16 + 16].fill(0);
            }
        }
        assert_eq!(
            encoder.coder.biomes(&quart),
            Paletted::from_values(&expanded, Strategy::BlockBiomes, 1)
        );
        section.biomes.set(13, 1);
        let mut expected = [1; BLOCKS];
        expected[13] = 0;
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted::from_values(&expected, Strategy::BlockBiomes, 1)
        );
        section.biomes.set(13, 0);
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted {
                bits: 0,
                palette: vec![1],
                data: Vec::new()
            }
        );
        // An index past the table (a placeholder for a saved biome the world lacks) is sent as
        // plains, network id 1 here, not as whichever biome sorts first.
        section.biomes =
            horizon_core::paletted::PalettedContainer::new(section.biomes.strategy(), 99);
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted {
                bits: 0,
                palette: vec![1],
                data: Vec::new()
            }
        );
    }

    #[test]
    fn stored_biome_ids_give_the_network_palette_a_value_per_block_would() {
        let names: Vec<String> = ["plains", "desert", "forest", "taiga", "swamp", "beach"]
            .iter()
            .map(|n| format!("minecraft:{n}"))
            .collect();
        let encoder = ChunkEncoder::new(
            [(Arc::<str>::from("minecraft:air"), false)],
            &Builtin::default(),
            &names,
            &names,
        );
        // Quart and per-block sections of two to six biomes, one of them a stored index past the table.
        for (strategy, entries) in [(BLOCK_BIOME_STRATEGY, BLOCKS), (BIOME_STRATEGY, 64)] {
            for kinds in 2..=7u32 {
                let mut section = Section {
                    biomes: horizon_core::paletted::PalettedContainer::new(strategy, 0),
                    ..Section::default()
                };
                for i in 0..entries {
                    section.biomes.set(i, ((i * 7 + i / 5) as u32) % kinds);
                }
                assert_eq!(
                    encoder.coder.biomes(&section),
                    encoder.coder.biomes_from_values(&section),
                    "{entries} entries, {kinds} kinds"
                );
            }
        }
    }

    #[test]
    fn a_batch_encodes_each_shared_section_once() {
        let encoder = encoder();
        let air = Arc::new(Section::default());
        let mut stone = Section::default();
        stone.blocks = horizon_core::paletted::PalettedContainer::new(stone.blocks.strategy(), 1);
        let stone = Arc::new(stone);
        let mut edited = Chunk::empty(9, 9);
        edited.set(3, MIN_Y + 40, 5, 2);
        let mixed = edited.sections[2].clone();
        let (mut a, mut b) = (Chunk::empty(0, 0), Chunk::empty(1, 0));
        for (i, s) in a.sections.iter_mut().enumerate() {
            *s = if i % 2 == 0 {
                air.clone()
            } else {
                stone.clone()
            };
        }
        for (i, s) in b.sections.iter_mut().enumerate() {
            *s = if i % 3 == 0 {
                stone.clone()
            } else {
                air.clone()
            };
        }
        a.sections[7] = mixed.clone();
        b.sections[5] = mixed.clone();
        let job = encoder.job(&[&a, &b]).unwrap();
        assert_eq!(job.sections.len(), 3);
        job.run();
        encoder.keep(&job);
        for s in [&air, &stone, &mixed] {
            let kept = encoder
                .cached(s, |e| e.wire.clone())
                .expect("kept by the job");
            assert_eq!(&*kept.0, fresh(&encoder, s));
        }
        for c in [&a, &b] {
            let expected: Vec<u8> = c.sections.iter().flat_map(|s| fresh(&encoder, s)).collect();
            assert_eq!(encoder.encode(c, &HashMap::new()).chunk.buffer, expected);
        }
    }

    #[test]
    fn uniform_and_mixed_sections_report_the_same_occupancy() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        for (i, state) in [(1, 1), (4, 2), (10, 99)] {
            let section = Arc::make_mut(&mut chunk.sections[i]);
            section.blocks =
                horizon_core::paletted::PalettedContainer::new(section.blocks.strategy(), state);
        }
        chunk.set(1, MIN_Y + 7 * 16, 1, 1);
        assert_eq!(encoder.occupied(&chunk), SectionMask::from_iter([1, 4, 7]));
        chunk.set(1, MIN_Y + 7 * 16, 1, 0);
        assert_eq!(encoder.occupied(&chunk), SectionMask::from_iter([1, 4]));
    }

    #[test]
    fn cached_sections_follow_edits() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(1, MIN_Y + 2, 3, 1);
        let before = encoder.encode(&chunk, &HashMap::new());
        assert_eq!(encoder.occupied(&chunk), SectionMask::single(0));
        assert_eq!(
            &*encoder.section_wire(&chunk.sections[0]).0,
            fresh(&encoder, &chunk.sections[0])
        );
        // An edit moves the section: the cache sees a new one.
        chunk.set(4, MIN_Y + 20, 4, 2);
        chunk.set(1, MIN_Y + 2, 3, 0);
        assert_eq!(encoder.occupied(&chunk), SectionMask::single(1));
        let after = encoder.encode(&chunk, &HashMap::new());
        assert_ne!(before.chunk.buffer, after.chunk.buffer);
        let mut expected = Vec::new();
        for s in &chunk.sections {
            expected.extend(fresh(&encoder, s));
        }
        assert_eq!(after.chunk.buffer, expected);
    }

    #[test]
    fn light_layers_pack_two_blocks_per_byte() {
        let mut chunk = Chunk::empty(0, 0);
        let mut light = Box::new([0u8; 4096]);
        for (i, v) in light.iter_mut().enumerate() {
            *v = (i * 37 % 251) as u8;
        }
        Arc::make_mut(&mut chunk.sections[3]).light = Light::full(&light);
        let data = light_data(&chunk.sections, SectionMask::ALL);
        // Layer 4 holds section 3. Below the world (layer 0) there is no sky
        // light, so the sky layers listed start at layer 1; section 3 has the
        // only block light.
        let (sky, block) = (&data.sky[3], &data.block[0]);
        for j in 0..4096 {
            let (s, b) = if j & 1 == 0 {
                (sky[j >> 1] & 15, block[j >> 1] & 15)
            } else {
                (sky[j >> 1] >> 4, block[j >> 1] >> 4)
            };
            assert_eq!((s, b), (light[j] >> 4, light[j] & 15), "block {j}");
        }
    }

    #[test]
    fn cached_light_follows_edits() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        let mut light = Box::new([0x5Au8; 4096]);
        Arc::make_mut(&mut chunk.sections[2]).light = Light::full(&light);
        let first = encoder.encode(&chunk, &HashMap::new()).light;
        assert_eq!(first, light_data(&chunk.sections, SectionMask::ALL));
        // Relighting moves the section, so the cached layers aren't reused.
        light[7] = 0xF3;
        Arc::make_mut(&mut chunk.sections[2]).light = Light::full(&light);
        let second = encoder.encode(&chunk, &HashMap::new()).light;
        assert_ne!(first, second);
        assert_eq!(second, light_data(&chunk.sections, SectionMask::ALL));
        // Sent again unchanged (a player coming back in range), the same light.
        assert_eq!(encoder.encode(&chunk, &HashMap::new()).light, second);
    }

    /// A light update carries the layers of the sections that changed, and
    /// only those.
    #[test]
    fn light_updates_carry_the_changed_sections() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        // Sky light 5 and block light 10 in section 2, others in section 5.
        Arc::make_mut(&mut chunk.sections[2]).light = Light::full(&Box::new([0x5A; 4096]));
        Arc::make_mut(&mut chunk.sections[5]).light = Light::full(&Box::new([0x21; 4096]));
        let mut changed = SectionMask::EMPTY;
        changed.insert(2);
        let bytes = encoder.light_update(&chunk, changed);
        let mut r = horizon_protocol::buf::Reader::new(&bytes);
        let id = r.varint().unwrap();
        let Ok(play::Clientbound::LightUpdate(update)) = play::Clientbound::decode(id, r.rest())
        else {
            panic!("not a light update");
        };
        let light = update.light;
        // Light section 3 holds section 2, the only one sent.
        let bit = horizon_protocol::buf::bit;
        let sent = |mask: &[u8]| {
            (0..SECTIONS + 2)
                .filter(|&b| bit(mask, b))
                .collect::<Vec<_>>()
        };
        assert_eq!(sent(&light.sky_mask), [3]);
        assert_eq!(sent(&light.block_mask), [3]);
        assert_eq!(light.sky, [vec![0x55; 2048]]);
        assert_eq!(light.block, [vec![0xAA; 2048]]);
    }

    #[test]
    fn light_masks_cover_the_world_plus_borders() {
        let chunk = Chunk::empty(0, 0);
        // A column with nothing around it has no light layers at all.
        assert!(
            light_data(&chunk.sections, SectionMask::EMPTY)
                .sky
                .is_empty()
        );
        let data = light_data(&chunk.sections, SectionMask::ALL);
        // Default sections are full sky light and no block light.
        assert_eq!(data.sky.len(), SECTIONS + 1);
        assert_eq!(data.block.len(), 0);
        assert_eq!(data.sky[0][0], 0xFF);
        assert!(horizon_protocol::buf::bit(&data.empty_block_mask, 5));
    }

    #[test]
    fn the_body_is_the_packet_encoded() {
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:chest",
            "minecraft:oak_sign",
        ]
        .map(|n| (Arc::<str>::from(n), false));
        let mut encoder = ChunkEncoder::new(states, &builtin, &[], &[]);
        let mut chunk = Chunk::empty(-7, 12);
        // Every kind of light section: uniform dark, uniform lit, sky and
        // block light varying, none at all.
        let mut light = Box::new([0u8; 4096]);
        for (i, v) in light.iter_mut().enumerate() {
            *v = (i * 53 % 256) as u8;
        }
        Arc::make_mut(&mut chunk.sections[4]).light = Light::full(&light);
        Arc::make_mut(&mut chunk.sections[5]).light = Light::Uniform(0x07);
        Arc::make_mut(&mut chunk.sections[6]).light = Light::Uniform(0);
        Arc::make_mut(&mut chunk.sections[7]).light = Light::full(&Box::new([0x30; 4096]));
        for (x, y, z, state) in [
            (3, 70, 9, 1),
            (5, 70, 5, 2),
            (0, -60, 15, 2),
            (15, 300, 0, 1),
            (8, 64, 1, 3),
        ] {
            chunk.set(x, y, z, state);
        }
        // A sign's update tag goes with the column.
        let mut entities = HashMap::new();
        entities.insert(
            (-7 * 16 + 8, 64, 12 * 16 + 1),
            BlockEntity::Sign(crate::signs::SignData::default()),
        );
        let packet = |encoder: &ChunkEncoder, around: SectionMask| {
            let mut packet = encoder.encode_blocks(&chunk, &entities);
            packet.light = encoder.light_data(&chunk, around);
            horizon_protocol::packets::play::Clientbound::LevelChunkWithLight(packet).encode()
        };
        let sent = encoder
            .encode_blocks(&chunk, &entities)
            .chunk
            .block_entities;
        assert_eq!(sent.len(), 3);
        assert!(sent.iter().any(|e| e.tag != Tag::End));
        for around in [
            SectionMask::EMPTY,
            SectionMask::single(0),
            SectionMask::from_iter([5, 7]),
            SectionMask::single(23),
            SectionMask::ALL,
        ] {
            assert_eq!(
                encoder.body(&chunk, &entities, around),
                packet(&encoder, around),
                "around {around:?}"
            );
        }
        encoder.set_dimension(LevelShape::NETHER);
        assert_eq!(
            encoder.body(&chunk, &entities, SectionMask::ALL),
            packet(&encoder, SectionMask::ALL)
        );
    }

    /// Columns whose sections and heightmaps the warm-up threads made give
    /// the bytes each gives on its own, also with a column twice and its
    /// neighbours' sections deciding the light layers.
    #[test]
    fn stored_palette_ids_pack_as_the_values_do() {
        // Lists with values held twice and ids no entry uses, as `set` can
        // leave them, at every list width blocks use.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for len in [2usize, 3, 15, 16, 17, 40, 200, 256] {
            let list: Vec<u32> = (0..len).map(|_| next(30_000) as u32).collect();
            let mut list = list;
            list[len - 1] = list[0];
            let used = (len - 1).max(1) as u64;
            let raw: Vec<u16> = (0..BLOCKS).map(|_| next(used) as u16).collect();
            let values: Vec<i32> = raw.iter().map(|&r| list[usize::from(r)] as i32).collect();
            let (palette, ids, uses) = network_palette(&list, &raw);
            assert_eq!(
                Paletted::from_palette(palette, &ids, Strategy::Blocks, 15),
                Paletted::from_values(&values, Strategy::Blocks, 15),
                "{len} stored ids"
            );
            assert_eq!(
                uses.iter().map(|&n| i32::from(n)).sum::<i32>(),
                BLOCKS as i32
            );
        }
    }

    #[test]
    fn warmed_columns_give_the_same_bodies() {
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:sign": {"protocol_id": 7}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:water",
            "minecraft:oak_sign",
        ]
        .map(|n| (Arc::<str>::from(n), n.ends_with("water")));
        let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
        for x in -2..2 {
            for z in -2..2 {
                let mut chunk = Chunk::empty(x, z);
                let n = (x * 7 + z * 13).rem_euclid(17);
                for i in 0..40 + n * 30 {
                    let (bx, bz) = ((i * 5 + n) % 16, (i * 11) % 16);
                    chunk.set(bx, MIN_Y + (i * 37 + n * 50) % 384, bz, 1 + (i % 3) as u32);
                }
                let mut light = Box::new([0u8; 4096]);
                for (i, v) in light.iter_mut().enumerate() {
                    *v = (i * 31 + n as usize) as u8;
                }
                Arc::make_mut(&mut chunk.sections[(n % 24) as usize]).light = Light::full(&light);
                world.block_entities.insert(
                    (x * 16 + 2, 70, z * 16 + 3),
                    BlockEntity::Sign(crate::signs::SignData::default()),
                );
                chunk.set(2, 70, 3, 3);
                world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        let mut keys: Vec<(i32, i32)> =
            (-2..2).flat_map(|x| (-2..2).map(move |z| (x, z))).collect();
        keys.push(keys[5]);
        let chunks: Vec<&Chunk> = keys
            .iter()
            .map(|k| &**world.chunks.get(k).unwrap())
            .collect();
        // (air, fluid, blocks motion, blocks motion and is not leaves) per state.
        let tables = Arc::new(crate::save::SaveTables::for_heightmaps(
            crate::assets::Properties::for_tests(&[
                (true, false, false, false),
                (false, false, true, true),
                (false, true, true, true),
                (false, false, false, false),
            ]),
        ));
        let mut alone = ChunkEncoder::new(states.clone(), &builtin, &[], &[]);
        alone.tables = Some(tables.clone());
        let expected: Vec<Vec<u8>> = chunks.iter().map(|c| alone.body_in(c, &world)).collect();
        let mut warmed = ChunkEncoder::new(states.clone(), &builtin, &[], &[]);
        warmed.tables = Some(tables);
        let bodies = |encoder: &ChunkEncoder| -> Vec<Vec<u8>> {
            chunks.iter().map(|c| encoder.body_in(c, &world)).collect()
        };
        assert!(chunks.len() * SECTIONS >= WARM_MIN);
        warmed.warm(&chunks);
        assert_eq!(bodies(&warmed), expected);
        // Run on this thread alone, the job makes every column's heightmaps
        // (once for the column there twice) and sections.
        let mut cold = ChunkEncoder::new(states, &builtin, &[], &[]);
        cold.tables = alone.tables.clone();
        let job = cold.job(&chunks).unwrap();
        assert_eq!((job.columns.len(), job.sections.len()), (16, 16 * SECTIONS));
        job.run();
        cold.keep(&job);
        assert_eq!(cold.heights.lock().unwrap().len(), 16);
        assert_eq!(bodies(&cold), expected);
        // Again, from the cache, with nothing left to warm.
        warmed.warm(&chunks);
        assert_eq!(bodies(&warmed), expected);
        warmed.warm(&[]);
    }

    /// A far chunk's body (`lan::far`) leaves nothing of it cached, and is the same each time.
    #[test]
    fn a_body_alone_leaves_nothing_cached() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(3, -1);
        chunk.set(1, 64, 1, 1);
        let body = encoder.body_alone(&chunk);
        assert!(encoder.cache.lock().unwrap().is_empty());
        assert!(encoder.heights.lock().unwrap().is_empty());
        assert_eq!(encoder.detached().body_alone(&chunk), body);
        assert_eq!(encoder.body_alone(&chunk), body);
    }

    #[test]
    fn a_nether_column_sends_its_sixteen_sections_without_sky_light() {
        let chunk = Chunk::empty(0, 0);
        let mut encoder = ChunkEncoder::new(
            [("minecraft:air".into(), false)],
            &Builtin::default(),
            &[],
            &[],
        );
        let overworld = encoder.encode(&chunk, &HashMap::new());
        encoder.set_dimension(LevelShape::NETHER);
        let nether = encoder.encode(&chunk, &HashMap::new());
        // An all-air section is the same bytes wherever it is.
        let per_section = overworld.chunk.buffer.len() / SECTIONS;
        assert_eq!(nether.chunk.buffer.len(), per_section * 16);
        assert!(nether.light.sky.is_empty() && nether.light.sky_mask.is_empty());
        // Block light layers: one below and one above the sixteen sections.
        assert!(horizon_protocol::buf::bit(
            &nether.light.empty_block_mask,
            17
        ));
        assert!(!horizon_protocol::buf::bit(
            &nether.light.empty_block_mask,
            18
        ));
    }

    #[test]
    fn a_tall_column_sends_its_whole_height() {
        let shape = LevelShape::new(-64, 2096, 2096, true, false).unwrap();
        let mut chunk = Chunk::with_layout(0, 0, shape.column());
        chunk.set(3, 2000, 4, 1);
        let mut encoder = encoder();
        let vanilla = encoder.encode(&Chunk::empty(0, 0), &HashMap::new());
        encoder.set_dimension(shape);
        let tall = encoder.encode(&chunk, &HashMap::new());
        // 131 sections, one of them holding stone instead of air: longer than
        // 131 air sections, and the sky light layers reach one above the top.
        let per_section = vanilla.chunk.buffer.len() / SECTIONS;
        assert!(tall.chunk.buffer.len() > per_section * 131);
        assert_eq!(tall.light.sky.len(), 132);
    }

    #[test]
    fn beacon_gateway_and_heart_update_tags_load_on_the_client() {
        use crate::containers::{Beacon, CreakingHeart, EndGateway};
        // What a client loads from the tag (handleBlockEntityData).
        let load = |id: &str, entity: BlockEntity| {
            let Some(Tag::Compound(mut tag)) = entity_tag(&entity, false) else {
                panic!("no update tag for {id}");
            };
            tag.insert("id".into(), Tag::String(id.into()));
            for k in ["x", "y", "z"] {
                tag.insert(k.into(), Tag::Int(0));
            }
            crate::save::decode_block_entity(&Tag::Compound(tag))
                .expect("loads")
                .1
        };
        let beacon = Beacon {
            levels: 4,
            primary: Some("minecraft:speed".into()),
            secondary: Some("minecraft:regeneration".into()),
            ..Default::default()
        };
        let beacon = BlockEntity::Beacon(Box::new(beacon));
        // getUpdateTag (saveCustomOnly) carries Levels; loadAdditional never reads them.
        assert_eq!(
            entity_tag(&beacon, false).unwrap().get("Levels"),
            Some(&Tag::Int(4))
        );
        let BlockEntity::Beacon(b) = load("minecraft:beacon", beacon) else {
            panic!("not a beacon");
        };
        assert_eq!(b.levels, 0);
        assert_eq!(b.primary.as_deref(), Some("minecraft:speed"));
        assert_eq!(b.secondary.as_deref(), Some("minecraft:regeneration"));
        let gateway = EndGateway {
            age: 150,
            exit_portal: Some([8, 100, 0]),
            exact_teleport: false,
        };
        let tag = entity_tag(&BlockEntity::EndGateway(gateway.clone()), false).unwrap();
        assert_eq!(tag.get("ExactTeleport"), None);
        let BlockEntity::EndGateway(g) = load(
            "minecraft:end_gateway",
            BlockEntity::EndGateway(gateway.clone()),
        ) else {
            panic!("not a gateway");
        };
        assert_eq!(g, gateway);
        let exact = EndGateway {
            exact_teleport: true,
            ..gateway
        };
        let tag = entity_tag(&BlockEntity::EndGateway(exact.clone()), false).unwrap();
        assert_eq!(tag.get("ExactTeleport"), Some(&Tag::Byte(1)));
        let BlockEntity::EndGateway(g) = load(
            "minecraft:end_gateway",
            BlockEntity::EndGateway(exact.clone()),
        ) else {
            panic!("not a gateway");
        };
        assert_eq!(g, exact);
        let heart = CreakingHeart {
            creaking: Some((Some(7), [1, 2, 3, 4])),
            ..Default::default()
        };
        let BlockEntity::CreakingHeart(h) = load(
            "minecraft:creaking_heart",
            BlockEntity::CreakingHeart(Box::new(heart)),
        ) else {
            panic!("not a creaking heart");
        };
        assert_eq!(h.creaking, Some((None, [1, 2, 3, 4])));
        // Without a protector the tag is empty.
        let lone = entity_tag(&BlockEntity::CreakingHeart(Box::default()), false);
        assert_eq!(
            lone,
            Some(Tag::Compound(horizon_core::nbt::Compound::new()))
        );
    }

    #[test]
    fn trial_spawner_update_tag_has_the_countdown_only_when_active() {
        let spawner = |next_mob_spawns_at| {
            BlockEntity::TrialSpawner(Box::new(crate::chunk::block_entity::TrialSpawner {
                next_mob_spawns_at,
                ..Default::default()
            }))
        };
        let countdown = |tag: Option<Tag>| tag.and_then(|t| t.get("next_mob_spawns_at").cloned());
        // getUpdateTag(ACTIVE) writes it whatever its value, 0 included.
        assert_eq!(
            countdown(entity_tag(&spawner(1234), true)),
            Some(Tag::Long(1234))
        );
        assert_eq!(countdown(entity_tag(&spawner(0), true)), Some(Tag::Long(0)));
        // Any other state leaves it out: no spawn data either, so no tag.
        assert_eq!(entity_tag(&spawner(1234), false), None);
        // The encoder decides from the block state of the spawner.
        let mut encoder = ChunkEncoder::new(
            [
                "minecraft:air",
                "minecraft:trial_spawner",
                "minecraft:trial_spawner",
            ]
            .map(|n| (Arc::<str>::from(n), false)),
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        encoder.trial_active = vec![2];
        let at = (0, 64, 0);
        assert_eq!(
            countdown(encoder.update_tag(at, 2, &spawner(7))),
            Some(Tag::Long(7))
        );
        assert_eq!(encoder.update_tag(at, 1, &spawner(7)), None);
    }

    /// The section map counts the bytes of the wires it holds, and lets go of the wires of
    /// sections that are gone, of those unread for too long, and of the least recently read ones
    /// when it has to make room.
    #[test]
    fn the_section_map_drops_gone_sections_old_wires_and_the_least_read() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        for y in [2, 20, 40, 60] {
            chunk.set(1, MIN_Y + y, 3, 1);
        }
        let sections: Vec<_> = (0..4).map(|i| chunk.sections[i].clone()).collect();
        let keys: Vec<usize> = sections.iter().map(|s| Arc::as_ptr(s) as usize).collect();
        let key = |i: usize| keys[i];
        let mut map = SectionMap::default();
        let made = Made {
            kept: true,
            batch: 1,
            cost_us: 7,
        };
        for s in &sections {
            let wire = encoder.coder.wire(s);
            map.store(&encoder.coder, s, wire, made);
        }
        let held = |map: &SectionMap| {
            map.values()
                .filter_map(|e| e.wire.as_ref())
                .map(wire_len)
                .sum::<usize>()
        };
        assert!(map.bytes > 0);
        assert_eq!(map.bytes, held(&map));
        // A wire read by a later batch is a hit: it counts, and is not the least recently read.
        for (i, used) in [(0, 50), (1, 10), (2, 30), (3, 40)] {
            map.map.get_mut(&key(i)).unwrap().used = used;
        }
        assert!(map.read(key(1), 2).is_some());
        assert_eq!(map.map[&key(1)].hits, 1);
        map.map.get_mut(&key(1)).unwrap().used = 10;
        // Room for one wire: the least recently read go until it is made.
        let one = wire_len(map.map[&key(2)].wire.as_ref().unwrap());
        assert!(map.evict(one) >= one);
        assert!(
            map.map[&key(1)].wire.is_none(),
            "the oldest read goes first"
        );
        assert_eq!(map.bytes, held(&map));
        // Wires unread for longer than the limit go; what was read lately stays.
        map.sweep(60, &|_| 25);
        let live: Vec<_> = (0..4)
            .filter(|&i| map.map[&key(i)].wire.is_some())
            .collect();
        assert_eq!(live, [0, 3]);
        assert_eq!(map.bytes, held(&map));
        // A section nothing holds any more goes, entry and all.
        let gone = key(0);
        drop(chunk);
        drop(sections);
        map.sweep(60, &|_| u32::MAX);
        assert!(map.get(&gone).is_none());
        assert_eq!(map.bytes, held(&map));
    }

    /// What a batch made and nobody settled does not stay for ever.
    #[test]
    fn a_wire_held_for_a_batch_that_never_ended_goes_after_a_while() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(1, MIN_Y + 2, 3, 1);
        let section = chunk.sections[0].clone();
        let mut map = SectionMap::default();
        let made = Made {
            kept: false,
            batch: 1,
            cost_us: 0,
        };
        map.store(&encoder.coder, &section, encoder.coder.wire(&section), made);
        assert!(map.bytes > 0);
        let now = now_ms();
        map.sweep(now, &|_| STRAY_MS);
        assert!(map.bytes > 0, "still wanted by its batch");
        map.sweep(now.wrapping_add(STRAY_MS + 1), &|_| STRAY_MS);
        assert_eq!(map.bytes, 0);
    }

    #[test]
    fn solo_mode_reuses_warmed_batch_then_clears_wire_and_heightmaps() {
        let mut encoder = encoder();
        let tables = Arc::new(crate::save::SaveTables::for_heightmaps(
            crate::assets::Properties::for_tests(&[
                (true, false, false, false),
                (false, false, true, true),
                (false, true, true, true),
            ]),
        ));
        encoder.tables = Some(tables.clone());
        let mut world = crate::world::World::new(horizon_world::registry::BlockStateId(0), 0);
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(1, MIN_Y + 2, 3, 1);
        chunk.set(2, MIN_Y + 20, 4, 2);
        world.chunks.insert((0, 0), Arc::new(chunk));
        let col = &*world.chunks[&(0, 0)];

        // Without retention an uncached encode leaves no wire or heightmaps cached.
        encoder.set_retain_wire(false);
        let expected = encoder.body_in(col, &world);
        assert!(encoder.heights.lock().unwrap().is_empty());
        assert!(
            encoder
                .cache
                .lock()
                .unwrap()
                .values()
                .all(|e| e.wire.is_none())
        );

        // Warming stages heightmaps and wire bytes; heightmaps() and section_wire() reuse them
        // while retention is off, and clear_batch_wire() drops them afterward while keeping
        // `non_air` entries intact.
        let job = encoder.job(&[col]).unwrap();
        job.run();
        encoder.keep(&job);
        let warmed_maps = cached_heights(&encoder.heights.lock().unwrap(), col)
            .expect("warm populated heightmaps");
        let warmed_wire = encoder
            .cached(&col.sections[0], |e| e.wire.clone())
            .expect("warm populated section wire");
        assert!(Arc::ptr_eq(&encoder.heightmaps(col, &tables), &warmed_maps));
        assert!(Arc::ptr_eq(
            &encoder.section_wire(&col.sections[0]).0,
            &warmed_wire.0
        ));
        assert_eq!(encoder.body_in(col, &world), expected);
        encoder.clear_batch_wire(&[col]);
        assert!(encoder.heights.lock().unwrap().is_empty());
        assert!(
            encoder
                .cache
                .lock()
                .unwrap()
                .values()
                .all(|e| e.wire.is_none())
        );
        assert!(!encoder.cache.lock().unwrap().is_empty());

        // Retention keeps what a batch made across clear_batch_wire(), and a later batch reads it back.
        encoder.set_retain_wire(true);
        encoder.set_zones(vec![(0, 0, 0, 0)]);
        let job = encoder.job(&[col]).unwrap();
        job.run();
        encoder.keep(&job);
        assert_eq!(encoder.body_in(col, &world), expected);
        encoder.clear_batch_wire(&[col]);
        assert_eq!(encoder.heights.lock().unwrap().len(), 1);
        assert!(
            encoder
                .cache
                .lock()
                .unwrap()
                .values()
                .any(|e| e.wire.is_some())
        );
        assert_eq!(encoder.body_in(col, &world), expected);
        // The original rule drops what is kept when retention ends; the others let it age out.
        encoder.set_retain_wire(false);
        encoder.set_zones(Vec::new());
        if Policy::get().legacy {
            assert!(encoder.heights.lock().unwrap().is_empty());
            assert!(
                encoder
                    .cache
                    .lock()
                    .unwrap()
                    .values()
                    .all(|e| e.wire.is_none())
            );
        }
    }

    #[test]
    fn section_map_retain_live_shrinks_capacity_after_mass_section_drop() {
        let encoder = encoder();
        let mut map = SectionMap::default();
        let mut sections: Vec<Arc<Section>> =
            (0..3000).map(|_| Arc::new(Section::default())).collect();
        for section in &sections {
            map.entry(&encoder.coder, section);
        }
        assert_eq!(map.len(), 3000);
        let cap_before = map.capacity();
        assert!(cap_before >= 3000);

        sections.truncate(100);
        map.retain_live(Why::Dead);
        assert_eq!(map.len(), 100);
        assert!(
            map.capacity() * 2 <= cap_before,
            "expected capacity to shrink by >=2x after dropping 2900/3000 sections: before={cap_before}, after={}",
            map.capacity()
        );
    }
}
