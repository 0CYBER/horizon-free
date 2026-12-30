//! Far summaries kept beside a level's chunks: each saved chunk's far
//! columns as the tiles coarser than a block a column read them (the chunk's
//! columns reduced to 2, 4, 8 and 16 blocks wide: [`Reduced`]), in region
//! files of their own under `data/horizon_far_summaries/` in the level's
//! folder, which vanilla never reads. A far read of a saved chunk is then one
//! small record instead of the whole chunk decoded. Tiles of one block a
//! column, the nearest, decode the chunk itself. Coarser tiles (`32` and `64`
//! blocks a column) read only each chunk's `16`-wide column
//! ([`FarSummaries::read_coarsest`]) and aggregate the `2x2` or `4x4` saved
//! chunks covering the cell with `Column::reduced_square`, keeping the
//! on-disk per-chunk [`FORMAT`] layout unchanged.
//!
//! Far terrain writes a chunk's summary when it first reads the chunk at a
//! stride a summary has and finds none (`SaveDir::lod_saved`, on its own
//! idle threads), not the region writer: the chunks saved most often are the
//! ones beside the players, whose tiles are one block a column. A summary
//! carries, as its record's timestamp, the one of the chunk record it was
//! made from, and is used only while the level's region file has the chunk
//! under that timestamp: a chunk saved again, by this game or another
//! program, makes it stale, and the next read writes it again. The
//! timestamp is in whole seconds, so a summary is written only of a record
//! saved before the current second, asked before the read checks that the
//! chunk wasn't saved again: a save after those checks is stamped with a
//! later second.
//!
//! A record holds its columns as bytes (`encode_reduced`): a palette of the
//! materials (block state, biome, light) its spans use, then each column's
//! spans as varints, each from the end of the one below. It names its game
//! version, its layout ([`FORMAT`]) and a hash of the block-state and biome
//! tables its numbers index ([`tables_hash`]): a record of another layout, or
//! of a world whose mods number its states otherwise, reads as missing and is
//! written again. A proto chunk, which far terrain doesn't read, has a record
//! that says so.
use super::*;
use crate::lod::{Column, Span};
use horizon_world::region::RegionFile;

/// The folder under the level's.
const FOLDER: &str = "data/horizon_far_summaries";
/// Region files kept open; past it all are closed.
const OPEN_REGIONS: usize = 64;
/// The layout of the records, under [`FORMAT_KEY`]. 1 (under
/// `HorizonFarTerrain`) kept every column at one block wide, as ints.
const FORMAT: i32 = 3;
const FORMAT_KEY: &str = "HorizonFarSummary";
/// The record of a chunk with no far columns (a proto chunk).
const NO_COLUMNS: &str = "HorizonFarNone";
/// The column widths a per-chunk summary keeps: every saved tile stride
/// within a chunk (`2`, `4`, `8`, `16`). Coarser strides (`32`, `64`)
/// aggregate the `16`-wide column across `2x2` or `4x4` saved chunks.
const WIDTHS: [usize; 4] = [2, 4, 8, 16];
/// Spans a column may hold in a record read back, and materials a record.
const MAX_SPANS: usize = 4096;
const MAX_MATERIALS: usize = 1 << 16;

/// A saved chunk's columns reduced to each of [`WIDTHS`] blocks wide
/// (`Column::reduced`), rows of `16 / width` from the chunk's north-west
/// corner: what a tile that coarse reads of it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Reduced([Vec<Column>; WIDTHS.len()]);

impl Reduced {
    pub(super) fn of(columns: &[Column; 256]) -> Self {
        Self(WIDTHS.map(|width| {
            let side = 16 / width;
            (0..side * side)
                .map(|i| Column::reduced(columns, i % side * width, i / side * width, width))
                .collect()
        }))
    }
    /// The column `width` blocks wide from `x z` in the chunk, when `width`
    /// is one kept and `x z` a multiple of it.
    pub(super) fn column(&self, x: usize, z: usize, width: usize) -> Option<&Column> {
        let level = WIDTHS.iter().position(|&w| w == width)?;
        if !x.is_multiple_of(width) || !z.is_multiple_of(width) || x >= 16 || z >= 16 {
            return None;
        }
        self.0[level].get(z / width * (16 / width) + x / width)
    }
}

pub(super) enum Summary {
    /// The chunk's columns as of the timestamp asked for.
    Columns(Option<Arc<Reduced>>),
    /// None written for it, or for another save of it, or by another layout
    /// or state table.
    Missing,
}

/// Only the chunk's `16`-wide column, for coarser strides (`32`, `64`) that
/// aggregate across `2x2` or `4x4` saved chunks.
pub(super) enum CoarseSummary {
    /// The chunk's `16`-wide column (`None` for a proto chunk).
    Column(Option<Column>),
    /// None written for it, or for another save of it, or by another layout
    /// or state table.
    Missing,
}

pub(super) struct FarSummaries {
    dir: PathBuf,
    /// [`tables_hash`] of the level's block states and biomes.
    tables: i64,
    /// Open region files, `None` for one that doesn't exist.
    regions: Mutex<crate::fast_hash::FxHashMap<(i32, i32), Option<RegionFile>>>,
    /// Seconds since 1970, as the region writer stamps the records.
    clock: fn() -> u64,
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl FarSummaries {
    pub(super) fn new(level: &Path, assets: &crate::assets::Assets, biomes: &Biomes) -> Self {
        Self {
            dir: level.join(FOLDER),
            tables: tables_hash(&assets.registry, biomes),
            regions: Default::default(),
            clock: unix_seconds,
        }
    }

    /// Whether a summary of a record saved at `timestamp` may be written
    /// now: the second it names is over, so a save of the chunk from now on
    /// has another timestamp. One saved again within its second would keep
    /// the timestamp, and the summary of the first save would pass as its.
    pub(super) fn settled(&self, timestamp: u32) -> bool {
        (self.clock)() > u64::from(timestamp)
    }

    /// The validated summary tag for chunk `x z` saved at `timestamp`, if
    /// present and matching [`FORMAT`], `DataVersion`, and [`Self::tables`].
    fn read_record(&self, x: i32, z: i32, timestamp: u32) -> Option<NamedTag> {
        let record = {
            let mut regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
            self.region(&mut regions, (x >> 5, z >> 5), false)
                .and_then(|region| region.read(ChunkPos::new(x, z)).ok().flatten())
        };
        let root = record
            .filter(|record| record.timestamp == timestamp)
            .and_then(|record| record.nbt(Limits::default()).ok())?;
        let tag = &root.tag;
        if tag.get(FORMAT_KEY) != Some(&Tag::Int(FORMAT))
            || tag.get("DataVersion") != Some(&Tag::Int(horizon_world::DATA_VERSION))
            || tag.get("States") != Some(&Tag::Long(self.tables))
        {
            return None;
        }
        Some(root)
    }

    /// Chunk `x z`'s summary, if one was written for its record saved at
    /// `timestamp`.
    pub(super) fn read(&self, x: i32, z: i32, timestamp: u32) -> Summary {
        let Some(root) = self.read_record(x, z, timestamp) else {
            return Summary::Missing;
        };
        let tag = &root.tag;
        if tag.get(NO_COLUMNS).is_some() {
            return Summary::Columns(None);
        }
        match tag.get("Columns") {
            Some(Tag::ByteArray(bytes)) => match decode_reduced(bytes) {
                Some(reduced) => Summary::Columns(Some(Arc::new(reduced))),
                None => Summary::Missing,
            },
            _ => Summary::Missing,
        }
    }

    /// Chunk `x z`'s `16`-wide summary column, without allocating the finer
    /// widths (`2`, `4`, `8`), for coarser tiles (`stride = 32, 64`).
    pub(super) fn read_coarsest(&self, x: i32, z: i32, timestamp: u32) -> CoarseSummary {
        let Some(root) = self.read_record(x, z, timestamp) else {
            return CoarseSummary::Missing;
        };
        let tag = &root.tag;
        if tag.get(NO_COLUMNS).is_some() {
            return CoarseSummary::Column(None);
        }
        match tag.get("Columns") {
            Some(Tag::ByteArray(bytes)) => match decode_coarsest(bytes) {
                Some(column) => CoarseSummary::Column(Some(column)),
                None => CoarseSummary::Missing,
            },
            _ => CoarseSummary::Missing,
        }
    }

    /// Write chunk `x z`'s summary, made from its record saved at `timestamp`.
    pub(super) fn write(&self, x: i32, z: i32, timestamp: u32, reduced: Option<&Reduced>) {
        let mut fields = vec![
            (FORMAT_KEY, Tag::Int(FORMAT)),
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            ("States", Tag::Long(self.tables)),
        ];
        fields.push(match reduced {
            Some(reduced) => ("Columns", Tag::ByteArray(encode_reduced(reduced))),
            None => (NO_COLUMNS, Tag::Byte(1)),
        });
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound(fields),
        };
        let Ok(record) =
            ChunkRecord::from_nbt(&root, Compression::Zlib, timestamp, Limits::default())
        else {
            return;
        };
        let mut regions = self.regions.lock().unwrap_or_else(|e| e.into_inner());
        let written = self
            .region(&mut regions, (x >> 5, z >> 5), true)
            .map(|region| region.write(ChunkPos::new(x, z), &record));
        if let Some(Err(e)) = written {
            log::debug!("Horizon: far summary of chunk {x} {z} not written: {e}");
        }
    }

    fn region<'a>(
        &self,
        regions: &'a mut crate::fast_hash::FxHashMap<(i32, i32), Option<RegionFile>>,
        key: (i32, i32),
        create: bool,
    ) -> Option<&'a mut RegionFile> {
        let path = || self.dir.join(format!("r.{}.{}.mca", key.0, key.1));
        if create && matches!(regions.get(&key), Some(None)) {
            regions.remove(&key);
        }
        if !regions.contains_key(&key) {
            if regions.len() >= OPEN_REGIONS {
                regions.clear();
            }
            if create {
                let _ = fs::create_dir_all(&self.dir);
            }
            let file = RegionFile::open_writable(path(), create).ok();
            regions.insert(key, file);
        }
        regions.get_mut(&key)?.as_mut()
    }
}

/// A hash of the block states (names and properties, by id) and the biomes
/// (names, by index) a record's numbers index, the same in every process
/// (FNV-1a).
fn tables_hash(registry: &horizon_world::registry::BlockRegistry, biomes: &Biomes) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut eat = |bytes: &[u8]| {
        // Each field ends with a byte no name holds.
        for &byte in bytes.iter().chain([&0xff]) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for id in 0..registry.len() {
        let Some(state) = registry.state(BlockStateId(id as u32)) else {
            continue;
        };
        eat(state.name.as_bytes());
        for (key, value) in &state.properties {
            eat(key.as_bytes());
            eat(value.as_bytes());
        }
        eat(b";");
    }
    eat(b"biomes");
    for biome in &biomes.list {
        eat(biome.name.as_bytes());
    }
    hash as i64
}

fn varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// `reduced` as bytes: the materials (state, biome, light) its spans use,
/// then for each width each column's span count and spans, each as its gap
/// from the one below (zigzag; the first from 0), its height and its
/// material's index.
fn encode_reduced(reduced: &Reduced) -> Vec<u8> {
    let mut materials: crate::fast_hash::FxHashMap<(u32, u16, u16), u32> = Default::default();
    let mut order = Vec::new();
    let mut body = Vec::new();
    for column in reduced.0.iter().flatten() {
        varint(&mut body, column.spans.len() as u32);
        let mut below = 0i32;
        for span in column.spans.iter() {
            let gap = i32::from(span.min) - below;
            varint(&mut body, ((gap << 1) ^ (gap >> 31)) as u32);
            varint(
                &mut body,
                (i32::from(span.max) - i32::from(span.min)) as u32,
            );
            let material = (span.state.0, span.biome, span.light);
            let index = *materials.entry(material).or_insert_with(|| {
                order.push(material);
                order.len() as u32 - 1
            });
            varint(&mut body, index);
            below = i32::from(span.max);
        }
    }
    let mut out = Vec::with_capacity(body.len() + order.len() * 4 + 4);
    varint(&mut out, order.len() as u32);
    for (state, biome, light) in order {
        varint(&mut out, state);
        varint(&mut out, u32::from(biome));
        varint(&mut out, u32::from(light));
    }
    out.extend_from_slice(&body);
    out
}

fn next_varint(bytes: &mut std::iter::Copied<std::slice::Iter<'_, u8>>) -> Option<u32> {
    let mut value = 0u32;
    for shift in (0..35).step_by(7) {
        let byte = bytes.next()?;
        value |= u32::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn decode_materials(
    bytes: &mut std::iter::Copied<std::slice::Iter<'_, u8>>,
) -> Option<Vec<(BlockStateId, u16, u16)>> {
    let count = usize::try_from(next_varint(bytes)?)
        .ok()
        .filter(|&n| n <= MAX_MATERIALS)?;
    let mut materials = Vec::with_capacity(count);
    for _ in 0..count {
        let state = BlockStateId(next_varint(bytes)?);
        let biome = u16::try_from(next_varint(bytes)?).ok()?;
        let light = u16::try_from(next_varint(bytes)?).ok()?;
        materials.push((state, biome, light));
    }
    Some(materials)
}

fn decode_column(
    bytes: &mut std::iter::Copied<std::slice::Iter<'_, u8>>,
    materials: &[(BlockStateId, u16, u16)],
    keep: bool,
) -> Option<Option<Column>> {
    let count = usize::try_from(next_varint(bytes)?)
        .ok()
        .filter(|&n| n <= MAX_SPANS)?;
    let mut column = if keep {
        let mut column = Column::default();
        column.spans.reserve(count);
        Some(column)
    } else {
        None
    };
    let mut below = 0i32;
    for _ in 0..count {
        let gap = next_varint(bytes)?;
        let min = below.checked_add((gap >> 1) as i32 ^ -((gap & 1) as i32))?;
        let max = min.checked_add(i32::try_from(next_varint(bytes)?).ok()?)?;
        let (state, biome, light) = *materials.get(usize::try_from(next_varint(bytes)?).ok()?)?;
        let span = Span {
            min: i16::try_from(min).ok()?,
            max: i16::try_from(max).ok()?,
            state,
            biome,
            light,
        };
        if let Some(column) = column.as_mut() {
            column.spans.push(span);
        }
        below = max;
    }
    Some(column)
}

/// `encode_reduced`'s columns, or `None` for bytes it doesn't write.
fn decode_reduced(bytes: &[u8]) -> Option<Reduced> {
    let mut bytes = bytes.iter().copied();
    let materials = decode_materials(&mut bytes)?;
    let mut levels = Vec::with_capacity(WIDTHS.len());
    for width in WIDTHS {
        let side = 16 / width;
        let mut columns = Vec::with_capacity(side * side);
        for _ in 0..side * side {
            columns.push(
                decode_column(&mut bytes, &materials, true)?.expect("keep = true returns a column"),
            );
        }
        levels.push(columns);
    }
    if bytes.next().is_some() {
        return None;
    }
    Some(Reduced(levels.try_into().ok()?))
}

/// Only the `16`-wide column from `encode_reduced`'s bytes, validating and
/// skipping the finer widths (`2`, `4`, `8`) without allocating their columns.
fn decode_coarsest(bytes: &[u8]) -> Option<Column> {
    let mut bytes = bytes.iter().copied();
    let materials = decode_materials(&mut bytes)?;
    let (&last, finer) = WIDTHS.split_last()?;
    debug_assert_eq!(last, 16);
    for &width in finer {
        let side = 16 / width;
        for _ in 0..side * side {
            decode_column(&mut bytes, &materials, false)?;
        }
    }
    let column =
        decode_column(&mut bytes, &materials, true)?.expect("keep = true returns a column");
    if bytes.next().is_some() {
        return None;
    }
    Some(column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_chunk_reads_back_its_summary_until_saved_again() {
        let Some((assets, biomes)) = resources() else {
            return;
        };
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        let ore = assets.registry.default_state("minecraft:iron_ore").unwrap();
        let chunk = |top: i32| {
            let mut chunk = Chunk::empty(0, 0);
            for i in 0..256i32 {
                for y in -64..=60 {
                    chunk.set(i & 15, y, i >> 4, stone.0);
                }
                // Ores and caves: spans every column but its neighbours.
                chunk.set(i & 15, (i * 7) % 100 - 60, i >> 4, ore.0);
                chunk.set(i & 15, (i * 13) % 90 - 50, i >> 4, 0);
            }
            for y in 61..top {
                chunk.set(3, y, 5, stone.0);
            }
            chunk.lit = true;
            encode(&chunk, &assets.registry, &biomes)
        };
        let dir =
            std::env::temp_dir().join(format!("horizon-far-summaries-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
        // A second on: a record just saved is settled.
        let summaries = Arc::new(FarSummaries {
            clock: || unix_seconds() + 1,
            ..FarSummaries::new(&dir, &assets, &biomes)
        });
        assert!(save.outstanding.summaries.set(summaries.clone()).is_ok());
        let coarse = |save: &SaveDir| save.lod_saved(0, 0, false, &assets, &biomes);
        save.write_records("region", vec![((0, 0), Some(chunk(100)))], true)
            .unwrap();
        let timestamp = save.far_timestamp(0, 0).unwrap();
        assert!(matches!(summaries.read(0, 0, timestamp), Summary::Missing));
        // The first coarse read decodes the chunk and writes its summary: the
        // chunk's columns reduced to every width but one, exactly.
        let Some(far_lod::SavedFar::Columns(decoded)) = coarse(&save) else {
            panic!("a chunk with no summary is decoded");
        };
        assert_eq!(decoded[5 * 16 + 3].surface.unwrap().height, 100);
        let Summary::Columns(Some(written)) = summaries.read(0, 0, timestamp) else {
            panic!("the read wrote the summary it was missing");
        };
        for width in [2, 4, 8, 16] {
            for (x, z) in [(0usize, 0usize), (4, 8), (8, 0)] {
                if x.is_multiple_of(width) && z.is_multiple_of(width) {
                    let column = written.column(x, z, width).unwrap();
                    assert_eq!(*column, Column::reduced(&decoded, x, z, width));
                }
            }
        }
        assert!(written.column(0, 0, 1).is_none() && written.column(2, 0, 4).is_none());
        assert!(matches!(coarse(&save), Some(far_lod::SavedFar::Reduced(_))));
        // One block a column: the chunk itself, never its summary.
        assert!(matches!(
            save.lod_saved(0, 0, true, &assets, &biomes),
            Some(far_lod::SavedFar::Columns(_))
        ));

        // Saved again a second later (by any game): the old summary is stale,
        // and the next coarse read writes the new one.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        save.write_records("region", vec![((0, 0), Some(chunk(200)))], true)
            .unwrap();
        let timestamp = save.far_timestamp(0, 0).unwrap();
        assert!(matches!(summaries.read(0, 0, timestamp), Summary::Missing));
        let Some(far_lod::SavedFar::Columns(read)) = coarse(&save) else {
            panic!("a chunk saved again is decoded again");
        };
        assert_eq!(read[5 * 16 + 3].surface.unwrap().height, 200);
        let Summary::Columns(Some(lazy)) = summaries.read(0, 0, timestamp) else {
            panic!("a read writes the summary it was missing");
        };
        assert_eq!(*lazy, Reduced::of(&read));
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chunk_saved_twice_within_a_second_reads_as_its_second_save() {
        let Some((assets, biomes)) = resources() else {
            return;
        };
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        let chunk = |top: i32| {
            let mut chunk = Chunk::empty(0, 0);
            for i in 0..256i32 {
                chunk.set(i & 15, 60, i >> 4, stone.0);
            }
            for y in 61..top {
                chunk.set(3, y, 5, stone.0);
            }
            chunk.lit = true;
            encode(&chunk, &assets.registry, &biomes)
        };
        let dir = std::env::temp_dir().join(format!(
            "horizon-far-summaries-second-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
        save.keep_far_summaries(&assets, &biomes);
        // The column 2 blocks wide over the tower, as a coarse read has it.
        let coarse = |save: &SaveDir| match save.lod_saved(0, 0, false, &assets, &biomes) {
            Some(far_lod::SavedFar::Columns(columns)) => Column::reduced(&columns, 2, 4, 2),
            Some(far_lod::SavedFar::Reduced(reduced)) => reduced.column(2, 4, 2).unwrap().clone(),
            None => panic!("the chunk is saved"),
        };
        for height in [100, 200] {
            save.write_records("region", vec![((0, 0), Some(chunk(height)))], true)
                .unwrap();
            let Some(far_lod::SavedFar::Columns(decoded)) =
                save.lod_saved(0, 0, true, &assets, &biomes)
            else {
                panic!("a full read decodes the chunk");
            };
            assert_eq!(decoded[5 * 16 + 3].surface.unwrap().height, height);
            assert_eq!(coarse(&save), Column::reduced(&decoded, 2, 4, 2));
        }
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The second the region writer stamps the race's records with.
    const SAVED: u32 = 1_800_000_000;

    thread_local! {
        /// What happens on this thread when a read next asks the clock.
        static ON_CLOCK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
    }

    /// A second after `SAVED`, once `ON_CLOCK` has run.
    fn clock_after_saved() -> u64 {
        if let Some(then) = ON_CLOCK.with(|hook| hook.borrow_mut().take()) {
            then();
        }
        u64::from(SAVED) + 1
    }

    #[test]
    fn a_save_within_the_second_of_the_record_read_leaves_no_summary_of_it() {
        let Some((assets, biomes)) = resources() else {
            return;
        };
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        let chunk = |top: i32| {
            let mut chunk = Chunk::empty(0, 0);
            for i in 0..256i32 {
                chunk.set(i & 15, 60, i >> 4, stone.0);
            }
            for y in 61..top {
                chunk.set(3, y, 5, stone.0);
            }
            chunk.lit = true;
            encode(&chunk, &assets.registry, &biomes)
        };
        let dir =
            std::env::temp_dir().join(format!("horizon-far-summaries-race-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let save = Arc::new(SaveDir::new(dir.clone(), LevelShape::OVERWORLD));
        save.regions.lock().unwrap().second = Some(SAVED);
        let summaries = Arc::new(FarSummaries {
            clock: clock_after_saved,
            ..FarSummaries::new(&dir, &assets, &biomes)
        });
        assert!(save.outstanding.summaries.set(summaries).is_ok());
        // The column 2 blocks wide over the tower, as a coarse read has it.
        let coarse = |save: &SaveDir| match save.lod_saved(0, 0, false, &assets, &biomes) {
            Some(far_lod::SavedFar::Columns(columns)) => Column::reduced(&columns, 2, 4, 2),
            Some(far_lod::SavedFar::Reduced(reduced)) => reduced.column(2, 4, 2).unwrap().clone(),
            None => panic!("the chunk is saved"),
        };
        save.write_records("region", vec![((0, 0), Some(chunk(100)))], true)
            .unwrap();
        // Saved again, in the same second, while the read of the first save
        // asks whether its second is over: the clock has moved on by then.
        let again = (save.clone(), chunk(200));
        ON_CLOCK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let (save, record) = again;
                save.write_records("region", vec![((0, 0), Some(record))], true)
                    .unwrap();
            }));
        });
        let first = coarse(&save);
        assert!(ON_CLOCK.with(|hook| hook.borrow().is_none()));
        assert_eq!(save.far_timestamp(0, 0), Some(SAVED));
        let Some(far_lod::SavedFar::Columns(second)) = save.lod_saved(0, 0, true, &assets, &biomes)
        else {
            panic!("a full read decodes the chunk");
        };
        assert_eq!(second[5 * 16 + 3].surface.unwrap().height, 200);
        let second = Column::reduced(&second, 2, 4, 2);
        assert_ne!(first, second);
        assert_eq!(coarse(&save), second, "the second save reads as itself");
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_proto_chunk_read_writes_a_summary_of_no_columns() {
        let Some((assets, biomes)) = resources() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "horizon-far-summaries-proto-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
        let summaries = Arc::new(FarSummaries {
            clock: || unix_seconds() + 1,
            ..FarSummaries::new(&dir, &assets, &biomes)
        });
        assert!(save.outstanding.summaries.set(summaries.clone()).is_ok());
        let record = |x: i32, status: &str| NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("xPos", Tag::Int(x)),
                ("zPos", Tag::Int(0)),
                ("Status", Tag::String(status.into())),
            ]),
        };
        // A proto chunk, and a full one whose sections can't be decoded.
        let records = vec![
            ((0, 0), Some(record(0, "minecraft:noise"))),
            ((1, 0), Some(record(1, "minecraft:full"))),
        ];
        save.write_records("region", records, true).unwrap();
        for x in [0, 1] {
            assert!(save.lod_saved(x, 0, false, &assets, &biomes).is_none());
        }
        let summary = |x| summaries.read(x, 0, save.far_timestamp(x, 0).unwrap());
        assert!(matches!(summary(0), Summary::Columns(None)));
        assert!(matches!(summary(1), Summary::Missing));
        drop(save);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_summary_of_another_state_table_or_layout_reads_as_missing() {
        let Some((assets, biomes)) = resources() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "horizon-far-summaries-tables-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let summaries = || FarSummaries::new(&dir, &assets, &biomes);
        let mut column = Column::default();
        column.spans.push(Span {
            min: -64,
            max: 70,
            state: BlockStateId(1),
            biome: 3,
            light: 240,
        });
        let reduced = Reduced::of(&std::array::from_fn(|_| column.clone()));
        let ours = summaries();
        ours.write(1, 2, 100, Some(&reduced));
        let Summary::Columns(Some(read)) = ours.read(1, 2, 100) else {
            panic!("the summary reads back");
        };
        assert_eq!(*read, reduced);
        // Another mod set numbers the states otherwise.
        let mut modded = summaries();
        modded.tables ^= 1;
        assert!(matches!(modded.read(1, 2, 100), Summary::Missing));
        // A record of the first layout (every column, as ints).
        let old = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("HorizonFarTerrain", Tag::Int(1)),
                ("columns", Tag::IntArray(vec![0; 512])),
            ]),
        };
        let record = ChunkRecord::from_nbt(&old, Compression::Zlib, 100, Limits::default());
        let mut regions = ours.regions.lock().unwrap();
        let region = ours.region(&mut regions, (0, 0), true).unwrap();
        region.write(ChunkPos::new(1, 2), &record.unwrap()).unwrap();
        drop(regions);
        assert!(matches!(ours.read(1, 2, 100), Summary::Missing));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_coarsest_matches_decode_reduced_and_rejects_corrupt_bytes() {
        let mut columns: [Column; 256] = std::array::from_fn(|i| {
            let mut column = Column::default();
            column.spans.push(Span {
                min: -64,
                max: 60 + (i % 3) as i16,
                state: BlockStateId(1 + (i % 4) as u32),
                biome: (i % 5) as u16,
                light: 240,
            });
            column
        });
        // Add a tall tower on one column so the 16-wide summary carries multiple spans.
        columns[5 * 16 + 3].spans.push(Span {
            min: 61,
            max: 180,
            state: BlockStateId(9),
            biome: 2,
            light: 0x00f0,
        });
        let reduced = Reduced::of(&columns);
        let bytes = encode_reduced(&reduced);
        let full = decode_reduced(&bytes).expect("valid encoded summary");
        let coarsest = decode_coarsest(&bytes).expect("valid coarsest column");
        assert_eq!(&coarsest, full.column(0, 0, 16).unwrap());
        assert_eq!(coarsest.spans.last().unwrap().max, 180);

        // Trailing bytes, truncation, and invalid material index are rejected.
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(decode_coarsest(&trailing).is_none());
        assert!(decode_coarsest(&bytes[..bytes.len() - 1]).is_none());
        let mut bad_material = Vec::new();
        varint(&mut bad_material, 0); // 0 materials
        varint(&mut bad_material, 1); // 1 span referencing missing material 0
        varint(&mut bad_material, 0);
        varint(&mut bad_material, 1);
        varint(&mut bad_material, 0);
        assert!(decode_coarsest(&bad_material).is_none());
    }

    #[test]
    fn read_coarsest_handles_format_2_and_rejects_old_or_stale_records() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-far-summaries-coarsest-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let make = |tables| FarSummaries {
            dir: dir.clone(),
            tables,
            regions: Default::default(),
            clock: unix_seconds,
        };
        let mut column = Column::default();
        column.spans.push(Span {
            min: -64,
            max: 64,
            state: BlockStateId(1),
            biome: 0,
            light: 240,
        });
        let mut tower = column.clone();
        tower.spans.push(Span {
            min: 64,
            max: 140,
            state: BlockStateId(2),
            biome: 1,
            light: 240,
        });
        let columns: [Column; 256] = std::array::from_fn(|i| {
            if i == 0 {
                tower.clone()
            } else {
                column.clone()
            }
        });
        let reduced = Reduced::of(&columns);
        let ours = make(42);
        ours.write(2, 3, 100, Some(&reduced));
        ours.write(4, 3, 100, None);

        // A record of the current FORMAT reads back cleanly through `read_coarsest`.
        let CoarseSummary::Column(Some(read)) = ours.read_coarsest(2, 3, 100) else {
            panic!("expected a coarsest column");
        };
        assert_eq!(read, *reduced.column(0, 0, 16).unwrap());
        // Proto chunk marker reads as `Column(None)`.
        assert!(matches!(
            ours.read_coarsest(4, 3, 100),
            CoarseSummary::Column(None)
        ));
        // Wrong timestamp or wrong state-table hash reads as `Missing`.
        assert!(matches!(
            ours.read_coarsest(2, 3, 101),
            CoarseSummary::Missing
        ));
        let other_tables = make(43);
        assert!(matches!(
            other_tables.read_coarsest(2, 3, 100),
            CoarseSummary::Missing
        ));

        // Legacy FORMAT = 1 and unknown FORMAT = 99 records read as `Missing` without crashing.
        for (cx, tag) in [
            (
                5,
                Tag::compound([
                    ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                    ("HorizonFarTerrain", Tag::Int(1)),
                    ("columns", Tag::IntArray(vec![0; 512])),
                ]),
            ),
            (
                6,
                Tag::compound([
                    (FORMAT_KEY, Tag::Int(99)),
                    ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                    ("States", Tag::Long(42)),
                    ("Columns", Tag::ByteArray(encode_reduced(&reduced))),
                ]),
            ),
        ] {
            let record = ChunkRecord::from_nbt(
                &NamedTag {
                    name: "".into(),
                    tag,
                },
                Compression::Zlib,
                100,
                Limits::default(),
            )
            .unwrap();
            let mut regions = ours.regions.lock().unwrap();
            let region = ours.region(&mut regions, (0, 0), true).unwrap();
            region.write(ChunkPos::new(cx, 3), &record).unwrap();
            drop(regions);
            assert!(matches!(
                ours.read_coarsest(cx, 3, 100),
                CoarseSummary::Missing
            ));
            assert!(matches!(ours.read(cx, 3, 100), Summary::Missing));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    fn resources() -> Option<(Arc<crate::assets::Assets>, Arc<Biomes>)> {
        let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES")?);
        let assets = Arc::new(crate::assets::Assets::load(&root).expect("assets"));
        let biomes = Arc::new(
            Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
                root,
            ))
            .expect("biomes"),
        );
        Some((assets, biomes))
    }
}
