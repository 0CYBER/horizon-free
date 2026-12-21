use crate::{
    ChunkCodec, Codec, TableResolver, is_native_record, native, read_tag, tables::TableHashes,
};
use horizon_client_lib::{
    chunk::{Chunk, Section},
    save::{BackendChunk, BackendContext},
};
use horizon_world::worldgen::blending::BlendingData;
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Weak},
};

const MAX_DELTA_SECTIONS: u32 = 8;
const MAX_DELTA_PERCENT: u64 = 60;
pub(crate) const MAX_TRACKED_POSITIONS: usize = 16_384;

pub enum SaveRecord {
    /// Replace the base. Delete the old delta atomically with this write, or only after it is durable.
    Full(Vec<u8>),
    /// Replace the delta without touching the base.
    Delta(Vec<u8>),
}

#[must_use]
pub struct PreparedSave {
    pub record: SaveRecord,
    position: (i32, i32),
    ticket: u64,
    issuer: Arc<()>,
    base: Base,
}

struct Base {
    stamp: u64,
    bytes: usize,
    mask: Vec<u8>,
    tables: TableHashes,
}

struct Pending {
    ticket: u64,
    invalidated: bool,
}

struct Baseline {
    base: Base,
    lit: bool,
    sections: Vec<Weak<Section>>,
    pending: Option<Pending>,
}

/// A reserved write that can be encoded without holding the tracker lock.
#[must_use]
pub struct SavePlan<'chunk> {
    codec: Arc<ChunkCodec>,
    context: BackendContext<'chunk>,
    tables: TableHashes,
    chunk: &'chunk Chunk,
    blending: Option<&'chunk BlendingData>,
    delta: Option<Base>,
    ticket: u64,
    issuer: Arc<()>,
}

impl SavePlan<'_> {
    /// Encode this write. On error, the backend must forget the failed position.
    pub fn encode(mut self) -> io::Result<PreparedSave> {
        let (record, base) = self.encode_record()?;
        Ok(PreparedSave {
            record,
            position: (self.chunk.x, self.chunk.z),
            ticket: self.ticket,
            issuer: self.issuer,
            base,
        })
    }

    fn encode_record(&mut self) -> io::Result<(SaveRecord, Base)> {
        if let Some(base) = self.delta.take() {
            let record = self.codec.encode_native(
                self.chunk,
                self.blending,
                base.stamp,
                Some(&base.mask),
                &self.context,
                self.tables,
            )?;
            if record.len() as u64 * 100 <= base.bytes as u64 * MAX_DELTA_PERCENT {
                return Ok((SaveRecord::Delta(record), base));
            }
        }
        let stamp = native::fresh_stamp()?;
        let record = self.codec.encode_native(
            self.chunk,
            self.blending,
            stamp,
            None,
            &self.context,
            self.tables,
        )?;
        let base = Base {
            stamp,
            bytes: record.len(),
            mask: vec![0; self.chunk.sections.len().div_ceil(8)],
            tables: self.tables,
        };
        Ok((SaveRecord::Full(record), base))
    }
}

/// A decoded record whose baseline can be installed after parallel decoding.
#[must_use]
pub struct DurableLoad {
    chunk: BackendChunk,
    baseline: Option<Baseline>,
    /// The store position the pair was read from.
    position: (i32, i32),
}

impl DurableLoad {
    /// Decode the pair stored at `position`, known to be durable, with the tracker's
    /// [`DeltaCodec::codec`] and the current save context. Serialize the pair read, decode
    /// and any subsequent installation with writes to the position.
    pub fn decode(
        codec: &ChunkCodec,
        position: (i32, i32),
        base: &[u8],
        delta: Option<&[u8]>,
        context: &BackendContext<'_>,
    ) -> io::Result<Self> {
        if !is_native_record(base) {
            return Ok(Self {
                chunk: BackendChunk::Tag(read_tag(base)?),
                baseline: None,
                position,
            });
        }
        let native::Decoded {
            chunk,
            stamp,
            mask,
            tables,
        } = codec.decode_native(base, delta, context)?;
        if (chunk.x, chunk.z) != position {
            return Err(crate::invalid(
                "native chunk does not match its store position",
            ));
        }
        let baseline = (stamp != 0).then(|| Baseline::new(&chunk, stamp, base.len(), mask, tables));
        Ok(Self {
            chunk: BackendChunk::Chunk(chunk),
            baseline,
            position,
        })
    }

    /// Coordinates from the native header, if this is a native chunk.
    pub fn native_position(&self) -> Option<(i32, i32)> {
        match &self.chunk {
            BackendChunk::Chunk(chunk) => Some((chunk.x, chunk.z)),
            BackendChunk::Tag(_) => None,
        }
    }
}

impl Baseline {
    fn new(
        chunk: &Chunk,
        stamp: u64,
        base_bytes: usize,
        mask: Vec<u8>,
        tables: TableHashes,
    ) -> Self {
        Self {
            base: Base {
                stamp,
                bytes: base_bytes,
                mask,
                tables,
            },
            lit: chunk.lit,
            sections: chunk.sections.iter().map(Arc::downgrade).collect(),
            pending: None,
        }
    }

    fn changed(&self, chunk: &Chunk) -> Vec<u8> {
        let mut mask = self.base.mask.clone();
        for (index, (previous, current)) in self.sections.iter().zip(&chunk.sections).enumerate() {
            if previous.as_ptr() != Arc::as_ptr(current) {
                mask[index / 8] |= 1 << (index % 8);
            }
        }
        mask
    }
}

/// Tracks saves for one dimension. See the storage ordering in the format docs.
pub struct DeltaCodec {
    codec: Arc<ChunkCodec>,
    entries: HashMap<(i32, i32), Baseline>,
    ticket: u64,
    issuer: Arc<()>,
    evicted_pending: bool,
}

impl DeltaCodec {
    pub fn new(codec: Codec) -> Self {
        Self::from_codec(ChunkCodec::new(codec))
    }

    pub fn with_resolver(codec: Codec, resolver: Arc<dyn TableResolver>) -> Self {
        Self::from_codec(ChunkCodec::with_resolver(codec, resolver))
    }

    fn from_codec(codec: ChunkCodec) -> Self {
        Self {
            codec: Arc::new(codec),
            entries: HashMap::new(),
            ticket: 0,
            issuer: Arc::new(()),
            evicted_pending: false,
        }
    }

    /// Share the codec with readers that decode before acquiring the tracker lock.
    /// Decode every [`DurableLoad`] for this tracker with it.
    pub fn codec(&self) -> Arc<ChunkCodec> {
        Arc::clone(&self.codec)
    }

    /// Prepare one write. Apply writes in preparation order for each position. Until confirmed,
    /// a prepared write cannot be used to make another delta. Forget the position on failure.
    pub fn encode(
        &mut self,
        chunk: &Chunk,
        blending: Option<&BlendingData>,
        context: &BackendContext<'_>,
    ) -> io::Result<PreparedSave> {
        let result = self
            .plan(chunk, blending, context)
            .and_then(SavePlan::encode);
        if result.is_err() {
            self.forget((chunk.x, chunk.z));
        }
        result
    }

    /// Reserve a write and capture any eligible durable delta base. Plan a batch in order,
    /// at most once per position, then encode the plans independently of this tracker.
    /// A reservation counts as outstanding until confirmed or forgotten, or superseded by
    /// another plan for the same position.
    pub fn plan<'chunk>(
        &mut self,
        chunk: &'chunk Chunk,
        blending: Option<&'chunk BlendingData>,
        context: &BackendContext<'chunk>,
    ) -> io::Result<SavePlan<'chunk>> {
        let tables = self.codec.tables(context)?;
        let position = (chunk.x, chunk.z);
        let delta = self.entries.get(&position).and_then(|old| {
            if old.pending.is_some()
                || old.base.stamp == 0
                || old.base.tables != tables
                || old.lit != chunk.lit
                || old.sections.len() != chunk.sections.len()
            {
                return None;
            }
            let mask = old.changed(chunk);
            (mask.iter().map(|byte| byte.count_ones()).sum::<u32>() <= MAX_DELTA_SECTIONS)
                .then_some(Base {
                    stamp: old.base.stamp,
                    bytes: old.base.bytes,
                    mask,
                    tables,
                })
        });
        self.ticket += 1;
        let mut next = Baseline::new(chunk, 0, 0, Vec::new(), tables);
        next.pending = Some(Pending {
            ticket: self.ticket,
            invalidated: false,
        });
        self.track(position, next);
        Ok(SavePlan {
            codec: Arc::clone(&self.codec),
            context: BackendContext { ..*context },
            tables,
            chunk,
            blending,
            delta,
            ticket: self.ticket,
            issuer: Arc::clone(&self.issuer),
        })
    }

    fn track(&mut self, position: (i32, i32), next: Baseline) {
        if self.entries.len() == MAX_TRACKED_POSITIONS && !self.entries.contains_key(&position) {
            let (&evicted, _) = self
                .entries
                .iter()
                .find(|(_, entry)| entry.pending.is_none())
                .or_else(|| self.entries.iter().next())
                .expect("tracker is at capacity");
            self.evicted_pending |= self.entries.remove(&evicted).unwrap().pending.is_some();
        }
        self.entries.insert(position, next);
    }

    /// Confirm only after this write is durable, using the receipt from this tracker.
    /// A receipt superseded by another plan or encode, forget, or eviction is ignored.
    pub fn confirm_durable(&mut self, mut prepared: PreparedSave) {
        if Arc::ptr_eq(&self.issuer, &prepared.issuer)
            && let Some(entry) = self.entries.get_mut(&prepared.position)
            && let Some(pending) = &entry.pending
            && pending.ticket == prepared.ticket
        {
            if pending.invalidated {
                prepared.base.stamp = 0;
            }
            entry.base = prepared.base;
            entry.pending = None;
        }
    }

    /// Allow durable loads to seed untracked positions again. Call only after the backend
    /// has drained all outstanding writes for this tracker, including evicted writes.
    /// This does not confirm any write receipts.
    pub fn writes_drained(&mut self) {
        self.evicted_pending = false;
    }

    /// Decode a pair known to be durable and track the returned sections for the next save.
    /// A load while a write is outstanding invalidates the baseline without confirming it.
    /// For reads that might include an unsynced base, use `ChunkCodec::decode_with_delta` instead.
    /// This method takes no store position. Callers must check the decoded coordinates against
    /// the key they read, or use [`DurableLoad::decode`] to check before tracking the load.
    pub fn decode_durable(
        &mut self,
        base: &[u8],
        delta: Option<&[u8]>,
        context: &BackendContext<'_>,
    ) -> io::Result<Box<Chunk>> {
        let native::Decoded {
            chunk,
            stamp,
            mask,
            tables,
        } = self.codec.decode_native(base, delta, context)?;
        if stamp != 0 {
            let baseline = Baseline::new(&chunk, stamp, base.len(), mask, tables);
            self.install_baseline((chunk.x, chunk.z), baseline);
        } else {
            let position = (chunk.x, chunk.z);
            match self.entries.get_mut(&position) {
                Some(Baseline {
                    pending: Some(pending),
                    ..
                }) => pending.invalidated = true,
                _ => self.forget(position),
            }
        }
        Ok(chunk)
    }

    /// Install a load from this dimension and codec context while still excluding writes.
    /// An NBT record leaves no baseline: a confirmed entry for its position is forgotten,
    /// and an outstanding plan for it is invalidated.
    pub fn finish_load(&mut self, load: DurableLoad) -> BackendChunk {
        match (&load.chunk, load.baseline) {
            (BackendChunk::Chunk(chunk), Some(baseline)) => {
                self.install_baseline((chunk.x, chunk.z), baseline);
            }
            _ => match self.entries.get_mut(&load.position) {
                Some(Baseline {
                    pending: Some(pending),
                    ..
                }) => pending.invalidated = true,
                _ => self.forget(load.position),
            },
        }
        load.chunk
    }

    fn install_baseline(&mut self, position: (i32, i32), baseline: Baseline) {
        match self.entries.get_mut(&position) {
            Some(Baseline {
                pending: Some(pending),
                ..
            }) => pending.invalidated = true,
            None if self.evicted_pending => {}
            _ => self.track(position, baseline),
        }
    }

    /// Drop tracking on unload or after a failed write or sync.
    pub fn forget(&mut self, position: (i32, i32)) {
        self.entries.remove(&position);
    }

    /// Drop all tracked positions after a permanent backend failure.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.evicted_pending = false;
    }

    /// Drop confirmed entries with no surviving section. Shared sections can outlive the chunk.
    pub fn sweep(&mut self) {
        self.entries.retain(|_, entry| {
            entry.pending.is_some()
                || entry
                    .sections
                    .iter()
                    .any(|section| section.strong_count() != 0)
        });
    }

    #[cfg(test)]
    pub(crate) fn tracked_positions(&self) -> usize {
        self.entries.len()
    }
}
