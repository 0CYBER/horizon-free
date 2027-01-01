//! Saved chunks in far terrain: `Persistent`'s far sampler reads each
//! level's saved chunks (`decode_lod_surfaces`) over the generator's far
//! samples, for tiles fine enough to show them, and the generator only for
//! tiles with a chunk not saved. A chunk queued to be saved again drops its
//! decoded columns at once (`far_changes`): edits show in the next sample.
use super::*;
use far_changes::Changed;
use std::sync::atomic::AtomicBool;

/// A saved chunk's far columns as read: decoded from its record, or its
/// far summary (`far_summaries`), which has every tile stride but one.
#[derive(Clone)]
pub(super) enum SavedFar {
    Columns(LodSurfaces),
    Reduced(Arc<far_summaries::Reduced>),
}
impl SavedFar {
    /// The column `width` blocks wide from `x z` in the chunk
    /// (`Column::reduced`); None when only the decoded chunk has it.
    fn reduced(&self, x: usize, z: usize, width: usize) -> Option<crate::lod::Column> {
        match self {
            Self::Columns(columns) => Some(crate::lod::Column::reduced(columns, x, z, width)),
            Self::Reduced(reduced) => reduced.column(x, z, width).cloned(),
        }
    }
    fn columns(&self) -> Option<&LodSurfaces> {
        match self {
            Self::Columns(columns) => Some(columns),
            Self::Reduced(_) => None,
        }
    }
}

/// Saved chunks kept read for far terrain (each up to tens of kilobytes),
/// and for how long: edits saved later show after it.
const LOD_DECODED: usize = 1024;
const LOD_DECODED_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// The coarsest far tile spacing whose columns read saved chunks: 64 blocks
/// a column (`L6`, aggregating the `width = 16` summaries of the `4x4` saved
/// chunks covering each cell), and 4 with Reduced far detail
/// (`LodSampler::set_approximate`). Servers speaking `horizon:lod` cap their
/// samplers at 16 via `LodSampler::set_max_saved_stride`.
pub(super) const SAVED_LOD_STRIDE: i32 = 64;
const SAVED_LOD_STRIDE_CHUNK: i32 = 16;
const SAVED_LOD_STRIDE_REDUCED: i32 = 4;
pub(super) struct SavedLodSampler<G: ChunkGenerator> {
    pub(super) generator: Arc<Persistent<G>>,
    pub(super) inner: Box<dyn crate::streaming::LodSampler>,
    pub(super) cache: std::collections::VecDeque<((i32, i32), Option<SavedFar>)>,
    pub(super) details: Vec<crate::streaming::LodDetail>,
    /// Reduced far detail: saved chunks only in tiles up to
    /// `SAVED_LOD_STRIDE_REDUCED` blocks a column.
    pub(super) approximate: bool,
    /// Coarsest stride that reads saved chunks when not `approximate`.
    pub(super) max_saved_stride: i32,
    /// Chunks the generator decorated for far terrain alone, kept from
    /// earlier sessions; saved chunks take precedence over them.
    pub(super) generated: Arc<crate::lod::cache::DiskCache>,
    /// The generator's far samples from earlier sessions (`lod::bake`).
    pub(super) bake: Option<Arc<crate::lod::bake::LodBake>>,
    /// The save's change log read up to here (`cache` is as of then).
    pub(super) seen: u64,
    /// Nothing reads the details any more (`LodSampler::set_stop`).
    pub(super) stop: Arc<AtomicBool>,
}
impl<G: ChunkGenerator> SavedLodSampler<G> {
    /// Forget the decoded chunks saved again since the last call, and read
    /// again the details waiting for `drain_details` that were read before
    /// such a save.
    fn catch_up(&mut self) {
        let changed = self.generator.save.far_changes().since(&mut self.seen);
        let touched = |key: &(i32, i32)| match &changed {
            Changed::Chunks(chunks) => chunks.contains(key),
            Changed::All => true,
        };
        if matches!(&changed, Changed::Chunks(chunks) if chunks.is_empty()) {
            return;
        }
        self.cache.retain(|(key, _)| !touched(key));
        if !self.details.iter().any(|(key, _)| touched(key)) {
            return;
        }
        let details = std::mem::take(&mut self.details);
        for (key, columns) in details {
            let columns = if touched(&key) {
                // Read again as `request_detail` reads it; one neither saved
                // nor generated in an earlier session is left out, and far
                // terrain asks for it again.
                match self
                    .saved_columns(key)
                    .or_else(|| self.generated.get(key.0, key.1))
                {
                    Some(columns) => columns,
                    None => continue,
                }
            } else {
                columns
            };
            self.details.push((key, columns));
        }
    }
    /// Chunk `key`'s saved far columns, decoded (`full`) or as its summary
    /// has them where it has one; None where it isn't saved.
    fn saved(&mut self, key: (i32, i32), full: bool) -> Option<SavedFar> {
        let index = self.cache.iter().position(|(at, _)| *at == key);
        let cached = match index.map(|index| self.cache.remove(index).unwrap()) {
            Some((_, Some(SavedFar::Reduced(_)))) | None if full => (
                key,
                self.generator.save.lod_saved_shared(
                    key.0,
                    key.1,
                    true,
                    &self.generator.registry,
                    &self.generator.biomes,
                ),
            ),
            Some(cached) => cached,
            None => (
                key,
                self.generator.save.lod_saved_shared(
                    key.0,
                    key.1,
                    false,
                    &self.generator.registry,
                    &self.generator.biomes,
                ),
            ),
        };
        let saved = cached.1.clone();
        self.cache.push_front(cached);
        self.cache.truncate(128);
        saved
    }
    fn saved_columns(&mut self, key: (i32, i32)) -> Option<LodSurfaces> {
        self.saved(key, true)?.columns().cloned()
    }
    /// The saved column `width` blocks wide from block `x z`, None where its
    /// chunk isn't saved. For `width > 16` (`32`, `64`), aggregates the
    /// `16`-wide summary column of every chunk in the aligned `side x side`
    /// cell.
    fn saved_column(&mut self, x: i32, z: i32, width: i32) -> Option<crate::lod::Column> {
        if width > SAVED_LOD_STRIDE_CHUNK {
            return self.saved_coarse_column(x, z, width);
        }
        let key = (x >> 4, z >> 4);
        let (cx, cz, width) = ((x & 15) as usize, (z & 15) as usize, width as usize);
        // One block a column: only the chunk itself has it.
        if width > 1
            && let Some(column) = self.saved(key, false)?.reduced(cx, cz, width)
        {
            return Some(column);
        }
        let columns = self.saved_columns(key)?;
        Some(crate::lod::Column::reduced(&columns, cx, cz, width))
    }
    fn saved_coarse_column(&mut self, x: i32, z: i32, width: i32) -> Option<crate::lod::Column> {
        // Require chunk-aligned origins so aliased offsets (multiples of 16)
        // never silently shift a coarse cell onto the wrong chunk footprint.
        if width <= SAVED_LOD_STRIDE_CHUNK
            || !(width as u32).is_power_of_two()
            || (x & 15) != 0
            || (z & 15) != 0
        {
            return None;
        }
        let side = (width >> 4) as usize;
        let (cx0, cz0) = (x >> 4, z >> 4);
        // Bail out before reading any summary or decoding any chunk when a
        // pending delete/proto or (on Anvil) a cached region header says any
        // chunk in the cell is absent. Native backends defer existence checks
        // to `lod_saved_coarsest`.
        for dz in 0..side as i32 {
            for dx in 0..side as i32 {
                if self.generator.save.saved_chunk_present(cx0 + dx, cz0 + dz) == Some(false) {
                    return None;
                }
            }
        }
        let mut columns = Vec::with_capacity(side * side);
        for dz in 0..side as i32 {
            for dx in 0..side as i32 {
                let key = (cx0 + dx, cz0 + dz);
                let column = if let Some((_, cached)) = self.cache.iter().find(|(at, _)| *at == key)
                {
                    match cached.as_ref()? {
                        SavedFar::Reduced(reduced) => reduced.column(0, 0, 16)?.clone(),
                        SavedFar::Columns(cols) => crate::lod::Column::reduced(cols, 0, 0, 16),
                    }
                } else {
                    self.generator.save.lod_saved_coarsest(
                        key.0,
                        key.1,
                        &self.generator.registry,
                        &self.generator.biomes,
                    )?
                };
                columns.push(column);
            }
        }
        Some(crate::lod::Column::reduced_square(&columns, side))
    }
    fn saved_stride_limit(&self) -> i32 {
        if self.approximate {
            SAVED_LOD_STRIDE_REDUCED
        } else {
            self.max_saved_stride
        }
    }
}
impl<G: ChunkGenerator> crate::streaming::LodSampler for SavedLodSampler<G> {
    fn fork(&self) -> Option<Box<dyn crate::streaming::LodSampler>> {
        Some(Box::new(Self {
            generator: self.generator.clone(),
            inner: self.inner.fork()?,
            cache: Default::default(),
            details: Vec::new(),
            approximate: self.approximate,
            max_saved_stride: self.max_saved_stride,
            generated: self.generated.clone(),
            bake: self.bake.clone(),
            seen: self.generator.save.far_changes().end(),
            stop: self.stop.clone(),
        }))
    }
    fn set_approximate(&mut self, approximate: bool) {
        self.approximate = approximate;
        self.inner.set_approximate(approximate);
    }
    fn set_max_saved_stride(&mut self, stride: i32) {
        self.max_saved_stride = stride;
        self.inner.set_max_saved_stride(stride);
    }
    fn set_stop(&mut self, stop: &Arc<AtomicBool>) {
        self.stop = stop.clone();
        self.inner.set_stop(stop);
    }
    /// Its decoded chunks: every thread has up to 128 of its own, and `lod_decoded` drops its
    /// share of them after [`LOD_DECODED_TTL`] only for these to keep them in memory.
    fn rest(&mut self) {
        self.cache = Default::default();
        self.inner.rest();
    }
    fn request_detail(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        self.catch_up();
        let mut missing = Vec::new();
        for &key in chunks {
            // Each may be read from disk, and changing dimension waits for this thread.
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            // Generated chunks from earlier sessions answer only these
            // requests: reading them for every sampled cell of a coarse tile
            // slowed sampling more than it saved.
            if let Some(columns) = self
                .saved_columns(key)
                .or_else(|| self.generated.get(key.0, key.1))
            {
                self.details.push((key, columns));
            } else {
                missing.push(key);
            }
        }
        self.inner.request_detail(&missing, center);
    }
    fn drain_details(&mut self) -> Vec<crate::streaming::LodDetail> {
        // A chunk saved since it was asked for: read again (here, and the
        // details waiting in `catch_up`), not taken from what was read when
        // it was asked for.
        self.catch_up();
        let mut details = std::mem::take(&mut self.details);
        for (key, generated) in self.inner.drain_details() {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            // A generation batch also returns neighbouring, unrequested chunks.
            // Their saved builds must take precedence too.
            let columns = self.saved_columns(key).unwrap_or_else(|| {
                self.generated.put(key.0, key.1, &generated);
                generated
            });
            details.push((key, columns));
        }
        details
    }
    fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<crate::lod::Column> {
        self.catch_up();
        // Saved chunks show in tiles up to `max_saved_stride` (64 blocks a
        // column in singleplayer, 16 on `horizon:lod` servers). With Reduced
        // far detail only up to 4 (within about a kilometre): coarser tiles
        // keep the generator's terrain, which saved chunks were made from,
        // since reading saved summaries for wide cells can hold the far view
        // back in large saves. Edits that far away show once their tiles
        // refine on approach.
        let limit = self.saved_stride_limit();
        let cell = |index: usize| {
            (
                x + (index % side) as i32 * stride,
                z + (index / side) as i32 * stride,
            )
        };
        let saved: Vec<Option<crate::lod::Column>> = if stride <= limit {
            (0..side * side)
                .map(|index| {
                    let (wx, wz) = cell(index);
                    self.saved_column(wx, wz, stride)
                })
                .collect()
        } else {
            Vec::new()
        };
        // Every column saved: the generator has nothing to add.
        if !saved.is_empty() && saved.iter().all(Option::is_some) {
            return saved.into_iter().flatten().collect();
        }
        let approximate = self.approximate;
        let baked = (self.bake.as_ref()).and_then(|b| b.grid(approximate, [x, z], stride, side));
        let mut columns = baked.unwrap_or_else(|| {
            let columns = self.inner.grid(x, z, stride, side);
            if let Some(bake) = &self.bake {
                bake.put_grid(approximate, [x, z], stride, side, &columns);
            }
            columns
        });
        for (column, saved) in columns.iter_mut().zip(saved) {
            if let Some(saved) = saved {
                *column = saved;
            }
        }
        columns
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface> {
        self.column(x, z).surface
    }
    fn column(&mut self, x: i32, z: i32) -> crate::lod::Column {
        self.reduced_column(x, z, 1)
    }
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> crate::lod::Column {
        self.catch_up();
        if width <= self.saved_stride_limit()
            && let Some(column) = self.saved_column(x, z, width)
        {
            return column;
        }
        self.inner.reduced_column(x, z, width)
    }
}

/// A saved chunk whose record couldn't be read or decoded.
struct Unread;

fn prune_lod_decoded(decoded: &mut LodDecoded) -> bool {
    decoded
        .chunks
        .retain(|_, (at, _)| at.elapsed() < LOD_DECODED_TTL);
    decoded.order.retain(|k| decoded.chunks.contains_key(k));
    if decoded.chunks.capacity() > decoded.chunks.len().saturating_mul(2) {
        decoded.chunks.shrink_to_fit();
    }
    if decoded.order.capacity() > decoded.order.len().saturating_mul(2) {
        decoded.order.shrink_to_fit();
    }
    !decoded.chunks.is_empty()
}

impl SaveDir {
    /// Evicts decoded far-LOD chunks older than `LOD_DECODED_TTL`, drops stale
    /// queue keys left by `far_saved`, and shrinks oversized backing storage.
    /// Returns whether any entries remain.
    pub fn prune_expired_lod_decoded(&self) -> bool {
        let mut decoded = self.lod_decoded.lock().unwrap();
        prune_lod_decoded(&mut decoded)
    }

    /// Clears `lod_decoded` and kept `far_regions` headers, shrinking their
    /// backing storage.
    pub fn clear_lod_caches(&self) {
        {
            let mut decoded = self.lod_decoded.lock().unwrap();
            decoded.chunks.clear();
            decoded.chunks.shrink_to_fit();
            decoded.order.clear();
            decoded.order.shrink_to_fit();
        }
        self.far_regions.clear();
    }

    /// The chunks queued to this level's region files (`queue`).
    pub fn far_changes(&self) -> &far_changes::FarChanges {
        &self.outstanding.far
    }
    /// `chunks` were queued to be saved, readable from the pending writes:
    /// logged and their decoded columns dropped under the decoded columns'
    /// lock (taken before the log's, as `lod_saved_shared` takes them), so
    /// a far read that sees the log can't find the old columns still kept,
    /// and one that read before the log doesn't keep what it read.
    pub(super) fn far_saved(&self, chunks: impl Iterator<Item = (i32, i32)> + Clone) {
        let mut decoded = self.lod_decoded.lock().unwrap();
        self.outstanding.far.push(chunks.clone());
        for key in chunks {
            decoded.chunks.remove(&key);
        }
    }
    /// Clear `chunks` from the region files and wait for it, as a test's
    /// stand-in for any save of them.
    #[cfg(test)]
    pub(crate) fn clear_chunks(&self, chunks: &[(i32, i32)]) -> Result<()> {
        let records = chunks.iter().map(|&key| (key, None)).collect();
        self.write_records("region", records, true)
    }
    /// Whether chunk `x z` is known to be saved: `Some(true)` for a pending
    /// chunk/tag write or existing Anvil record, `Some(false)` for a pending
    /// delete/proto or missing Anvil record, and `None` where only
    /// `lod_saved_coarsest` can tell: on native backends, and while the
    /// chunk's region is being written.
    pub(super) fn saved_chunk_present(&self, x: i32, z: i32) -> Option<bool> {
        if let Ok(pending) = self.pending.lock()
            && let Some((_, record)) = pending.get(&(Folder::Region, x, z))
        {
            return Some(!matches!(record, Record::Delete | Record::Proto(..)));
        }
        if self.backend.is_some() {
            return None;
        }
        Some(self.far_saved_at(x, z)?.is_some())
    }
    /// Chunk `x z`'s saved columns reduced to a single `16`-wide column for
    /// coarse tiles (`stride = 32, 64`). Reads `lod_decoded` and
    /// `far_summaries` without inserting into (or evicting) `lod_decoded`.
    pub(super) fn lod_saved_coarsest(
        &self,
        x: i32,
        z: i32,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<crate::lod::Column> {
        if let Some((at, saved)) = self.lod_decoded.lock().unwrap().chunks.get(&(x, z))
            && at.elapsed() < LOD_DECODED_TTL
        {
            return match saved {
                SavedFar::Reduced(reduced) => reduced.column(0, 0, 16).cloned(),
                SavedFar::Columns(columns) => Some(crate::lod::Column::reduced(columns, 0, 0, 16)),
            };
        }
        let before = self.far_changes().end();
        let pending = (self.pending.lock().ok()?).contains_key(&(Folder::Region, x, z));
        let summaries = self.outstanding.summaries.get().filter(|_| !pending);
        if let Some(summaries) = summaries
            && let Some(timestamp) = self.far_timestamp(x, z)
        {
            if let far_summaries::CoarseSummary::Column(column) =
                summaries.read_coarsest(x, z, timestamp)
            {
                return column;
            }
            let read = self.far_columns(x, z, assets, biomes);
            if let Ok(columns) = &read
                && summaries.settled(timestamp)
                && self.far_timestamp(x, z) == Some(timestamp)
                && !self.far_changes().changed_since(before, (x, z))
            {
                let reduced = columns.as_deref().map(far_summaries::Reduced::of);
                summaries.write(x, z, timestamp, reduced.as_ref());
            }
            return read
                .ok()
                .flatten()
                .map(|columns| crate::lod::Column::reduced(&columns, 0, 0, 16));
        }
        self.lod_surfaces(x, z, assets, biomes)
            .map(|columns| crate::lod::Column::reduced(&columns, 0, 0, 16))
    }
    /// `lod_saved`, read once for all far sampling threads: each saved
    /// chunk lies under far tiles of several levels, sampled on any thread.
    pub(super) fn lod_saved_shared(
        &self,
        x: i32,
        z: i32,
        full: bool,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<SavedFar> {
        if let Some((at, columns)) = self.lod_decoded.lock().unwrap().chunks.get(&(x, z))
            && at.elapsed() < LOD_DECODED_TTL
            && (!full || matches!(columns, SavedFar::Columns(_)))
        {
            return Some(columns.clone());
        }
        let before = self.far_changes().end();
        let columns = self.lod_saved(x, z, full, assets, biomes)?;
        let mut decoded = self.lod_decoded.lock().unwrap();
        // Queued to be saved again while it was read: what was read may be
        // the old save, not kept (`far_saved` logs the change under this
        // lock).
        if self.far_changes().changed_since(before, (x, z)) {
            return Some(columns);
        }
        let needs_prune = decoded.order.front().is_some_and(|k| {
            decoded
                .chunks
                .get(k)
                .is_none_or(|(at, _)| at.elapsed() >= LOD_DECODED_TTL)
        });
        if needs_prune {
            prune_lod_decoded(&mut decoded);
        }
        let fresh = (std::time::Instant::now(), columns.clone());
        if decoded.chunks.insert((x, z), fresh).is_none() {
            decoded.order.push_back((x, z));
            while decoded.order.len() > LOD_DECODED {
                if let Some(old) = decoded.order.pop_front() {
                    decoded.chunks.remove(&old);
                }
            }
        }
        Some(columns)
    }
    /// Read far summaries of this level's chunks, and write them where they
    /// are missing (`far_summaries`): far terrain reads this level.
    pub(super) fn keep_far_summaries(&self, assets: &crate::assets::Assets, biomes: &Biomes) {
        (self.outstanding.summaries)
            .get_or_init(|| Arc::new(far_summaries::FarSummaries::new(&self.root, assets, biomes)));
    }
    /// A saved chunk's far columns: unless `full` is asked for, its summary
    /// where one was written from its record as saved now; else decoded from
    /// the record (and the summary written where it was missing, unless the
    /// chunk was saved again meanwhile).
    pub(super) fn lod_saved(
        &self,
        x: i32,
        z: i32,
        full: bool,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<SavedFar> {
        // A save queues the chunk (`pending`), then logs it: a save that
        // raced this read is in the log since `before`, or still pending.
        let before = self.far_changes().end();
        let pending = (self.pending.lock().ok()?).contains_key(&(Folder::Region, x, z));
        let summaries = self
            .outstanding
            .summaries
            .get()
            .filter(|_| !pending && !full);
        // No timestamp while the region is being written: decoded below.
        if let Some(summaries) = summaries
            && let Some(timestamp) = self.far_timestamp(x, z)
        {
            if let far_summaries::Summary::Columns(reduced) = summaries.read(x, z, timestamp) {
                return reduced.map(SavedFar::Reduced);
            }
            let read = self.far_columns(x, z, assets, biomes);
            // A record that couldn't be read or decoded writes no summary:
            // the next read tries again. The clock first: a save queued
            // after the checks that follow takes its timestamp later, past
            // the settled second, so the summary can't pass as its.
            if let Ok(columns) = &read
                && summaries.settled(timestamp)
                && self.far_timestamp(x, z) == Some(timestamp)
                && !self.far_changes().changed_since(before, (x, z))
            {
                let reduced = columns.as_deref().map(far_summaries::Reduced::of);
                summaries.write(x, z, timestamp, reduced.as_ref());
            }
            return read.ok().flatten().map(SavedFar::Columns);
        }
        self.lod_surfaces(x, z, assets, biomes)
            .map(SavedFar::Columns)
    }
    pub(super) fn lod_surfaces(
        &self,
        x: i32,
        z: i32,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> Option<LodSurfaces> {
        self.far_columns(x, z, assets, biomes).ok().flatten()
    }
    /// A saved chunk's far columns, None for a proto chunk (it has none), or
    /// `Unread` where its record couldn't be read or decoded.
    fn far_columns(
        &self,
        x: i32,
        z: i32,
        assets: &crate::assets::Assets,
        biomes: &Biomes,
    ) -> std::result::Result<Option<LodSurfaces>, Unread> {
        match self
            .far_chunk(x, z, &assets.registry, biomes)
            .ok_or(Unread)?
        {
            BackendChunk::Chunk(chunk) => Ok(Some(decode_chunk_lod_surfaces(
                &chunk, assets, biomes, self.shape,
            ))),
            BackendChunk::Tag(root) => {
                // Proto saves may still be missing decoration from their neighbors.
                if super::chunk_status(&root.tag)
                    .is_some_and(|status| status != "minecraft:full" && status != "full")
                {
                    return Ok(None);
                }
                let columns = decode_lod_surfaces(
                    &root,
                    assets,
                    biomes,
                    self.shape.column(),
                    self.shape.sky_light,
                );
                columns.map(Some).ok_or(Unread)
            }
        }
    }
}

fn chunk_lod_light_layers(chunk: &Chunk, shape: LevelShape) -> Box<[u8]> {
    let layout = shape.column();
    let sky_light = shape.sky_light;
    let top_sky = chunk
        .lit
        .then(|| {
            chunk
                .sections
                .iter()
                .rposition(|s| s.light.any_not(0xF0, 0xF0))
        })
        .flatten();
    let chunk_min_section = chunk.min_y() >> 4;
    let layout_min_section = layout.min_y() >> 4;
    let mut light = vec![0u8; layout.sections() * 4096].into_boxed_slice();
    let mut above = [if sky_light { 15u8 } else { 0 }; 256];
    for li in (0..layout.sections()).rev() {
        let section_y = layout_min_section + li as i32;
        let chunk_si = shape
            .has_section(section_y)
            .then(|| {
                section_y
                    .checked_sub(chunk_min_section)
                    .and_then(|d| usize::try_from(d).ok())
                    .filter(|&si| si < chunk.sections.len())
            })
            .flatten();
        let out = &mut light[li * 4096..(li + 1) * 4096];
        if chunk.lit
            && let Some(si) = chunk_si
        {
            let section_light = &chunk.sections[si].light;
            let has_sky = sky_light && top_sky.is_some_and(|top| si <= top + 1);
            let has_block = section_light.any(15);
            if !has_sky && !has_block {
                for (index, value) in out.iter_mut().enumerate() {
                    *value = above[index & 255] << 4;
                }
            } else if let Light::Uniform(v) = *section_light {
                let block = if has_block { v & 15 } else { 0 };
                if has_sky {
                    out.fill((v & 0xF0) | block);
                } else {
                    for (index, value) in out.iter_mut().enumerate() {
                        *value = above[index & 255] << 4 | block;
                    }
                }
            } else {
                for (index, value) in out.iter_mut().enumerate() {
                    let raw = section_light.get(index);
                    let sky = if has_sky {
                        raw >> 4
                    } else {
                        above[index & 255]
                    };
                    let block = if has_block { raw & 15 } else { 0 };
                    *value = sky << 4 | block;
                }
            }
        } else {
            for (index, value) in out.iter_mut().enumerate() {
                *value = above[index & 255] << 4;
            }
        }
        // Missing sky layers inherit the bottom layer above, as `lod_light_layers` does.
        for (index, value) in above.iter_mut().enumerate() {
            *value = out[index] >> 4;
        }
    }
    light
}

enum SectionBiomes {
    Uniform(u16),
    Quart,
    Block,
}

fn unpack_section_biomes(
    section: &Section,
    biomes: &Biomes,
    values: &mut [u16; 4096],
    raw_buf: &mut [u32; 4096],
) -> SectionBiomes {
    let resolve = |raw: u32| biomes.id(&biomes.saved_name(raw as u16));
    if let Some(raw) = section.biomes.uniform() {
        return SectionBiomes::Uniform(resolve(raw));
    }
    let entries = section.biomes.strategy().entries();
    let len = if entries == 64 { 64 } else { 4096 };
    if let Some(raw_palette) = section.biomes.palette() {
        let mapped: Vec<u16> = raw_palette.iter().map(|&raw| resolve(raw)).collect();
        section
            .biomes
            .unpack_ids_mapped_u16(&mut values[..len], &mapped);
    } else {
        section.biomes.unpack(&mut raw_buf[..len]);
        let mut cache: crate::fast_hash::FxHashMap<u32, u16> = Default::default();
        for (dst, &raw) in values[..len].iter_mut().zip(&raw_buf[..len]) {
            *dst = *cache.entry(raw).or_insert_with(|| resolve(raw));
        }
    }
    if entries == 64 {
        SectionBiomes::Quart
    } else {
        SectionBiomes::Block
    }
}

fn classify_chunk_block(
    raw_id: u32,
    registry: &BlockRegistry,
    properties: &crate::assets::Properties,
    water_state: Option<BlockStateId>,
) -> Option<(BlockStateId, bool, bool)> {
    let state = BlockStateId(raw_id);
    let descriptor = registry.state(state)?;
    Some(classify_lod_state(
        state,
        &descriptor.name,
        properties,
        water_state,
    ))
}

fn decode_chunk_lod_surfaces(
    chunk: &Chunk,
    assets: &crate::assets::Assets,
    biomes: &Biomes,
    shape: LevelShape,
) -> LodSurfaces {
    decode_chunk_lod_surfaces_with(chunk, &assets.registry, &assets.properties, biomes, shape)
}

fn decode_chunk_lod_surfaces_with(
    chunk: &Chunk,
    registry: &BlockRegistry,
    properties: &crate::assets::Properties,
    biomes: &Biomes,
    shape: LevelShape,
) -> LodSurfaces {
    let layout = shape.column();
    let water_state = registry.default_state("minecraft:water");
    let mut columns: Box<[crate::lod::Column; 256]> =
        Box::new(std::array::from_fn(|_| crate::lod::Column {
            surface: None,
            spans: crate::lod::Spans::new(),
        }));
    let mut water = [None; 256];
    let light = chunk_lod_light_layers(chunk, shape);
    let chunk_min_section = chunk.min_y() >> 4;
    let layout_min_section = layout.min_y() >> 4;
    let mut indices = [0u16; 4096];
    let mut raw_blocks = [0u32; 4096];
    let mut biome_values = [0u16; 4096];
    let mut biome_raw = [0u32; 4096];
    let mut block_palette = Vec::new();
    let mut global_cache: crate::fast_hash::FxHashMap<u32, Option<(BlockStateId, bool, bool)>> =
        Default::default();

    for li in (0..layout.sections()).rev() {
        let section_y = layout_min_section + li as i32;
        if !shape.has_section(section_y) {
            continue;
        }
        let Some(chunk_si) = section_y
            .checked_sub(chunk_min_section)
            .and_then(|d| usize::try_from(d).ok())
            .filter(|&si| si < chunk.sections.len())
        else {
            continue;
        };
        let section = &chunk.sections[chunk_si];

        enum SectionBlocks {
            Uniform(BlockStateId, bool),
            Paletted,
            Global,
        }

        let mode =
            if let Some(raw_id) = section.blocks.uniform() {
                match classify_chunk_block(raw_id, registry, properties, water_state) {
                    Some((state, fluid, true)) => SectionBlocks::Uniform(state, fluid),
                    _ => continue,
                }
            } else if let Some(raw_palette) = section.blocks.palette() {
                block_palette.clear();
                block_palette.extend(raw_palette.iter().map(|&raw_id| {
                    classify_chunk_block(raw_id, registry, properties, water_state)
                }));
                if !block_palette.iter().flatten().any(|&(_, _, kept)| kept) {
                    continue;
                }
                section.blocks.unpack_ids(&mut indices);
                SectionBlocks::Paletted
            } else {
                section.blocks.unpack(&mut raw_blocks);
                global_cache.clear();
                let mut any_kept = false;
                for &raw_id in &raw_blocks {
                    let entry = *global_cache.entry(raw_id).or_insert_with(|| {
                        classify_chunk_block(raw_id, registry, properties, water_state)
                    });
                    if matches!(entry, Some((_, _, true))) {
                        any_kept = true;
                    }
                }
                if !any_kept {
                    continue;
                }
                SectionBlocks::Global
            };

        let biome_mode = unpack_section_biomes(section, biomes, &mut biome_values, &mut biome_raw);
        for z in 0..16 {
            for x in 0..16 {
                let cell = z * 16 + x;
                let column = &mut columns[cell];
                for y in (0..16).rev() {
                    let block_index = y * 256 + cell;
                    let (state, fluid) = match mode {
                        SectionBlocks::Uniform(state, fluid) => (state, fluid),
                        SectionBlocks::Paletted => {
                            let Some((state, fluid, true)) =
                                block_palette[usize::from(indices[block_index])]
                            else {
                                continue;
                            };
                            (state, fluid)
                        }
                        SectionBlocks::Global => {
                            let Some((state, fluid, true)) = global_cache[&raw_blocks[block_index]]
                            else {
                                continue;
                            };
                            (state, fluid)
                        }
                    };
                    let biome = match biome_mode {
                        SectionBiomes::Uniform(id) => id,
                        SectionBiomes::Quart => biome_values[(y / 4) * 16 + (z / 4) * 4 + x / 4],
                        SectionBiomes::Block => biome_values[block_index],
                    };
                    let height = section_y * 16 + y as i32 + 1;
                    if column.surface.is_none() {
                        if fluid {
                            water[cell].get_or_insert((height, state));
                        } else {
                            column.surface = Some(crate::lod::Surface {
                                height,
                                state,
                                water: water[cell],
                                biome,
                            });
                        }
                    }
                    let face_light =
                        lod_face_light(&light, x, (height - 1 - layout.min_y()) as usize, z);
                    let min = (height - 1) as i16;
                    let max = height as i16;
                    if let Some(previous) = column.spans.last_mut()
                        && previous.min == max
                        && (previous.state, previous.biome, previous.light)
                            == (state, biome, face_light)
                    {
                        previous.min = min;
                    } else {
                        column.spans.push(crate::lod::Span {
                            min,
                            max,
                            state,
                            biome,
                            light: face_light,
                        });
                    }
                }
            }
        }
    }
    let sections = &chunk.sections;
    for (cell, column) in columns.iter_mut().enumerate() {
        column.spans.reverse();
        column.mark_snow(|y| {
            let y = (y - chunk.min_y()) as usize;
            sections
                .get(y / 16)
                .and_then(|s| registry.state(BlockStateId(s.blocks.get(y % 16 * 256 + cell))))
                .is_some_and(|block| block.name == "minecraft:snow")
        });
    }
    Arc::from(columns)
}

#[cfg(test)]
mod tests;
