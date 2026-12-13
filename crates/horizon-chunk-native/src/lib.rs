#![doc = include_str!("../README.md")]

mod factory;
mod gate;

use horizon_chunk_codec::{
    ChunkCodec, Codec, DeltaCodec, DurableLoad, PreparedSave, SavePlan, SaveRecord, encode_tag,
    is_native_record, read_tag, read_tag_with_delta,
};
use horizon_chunk_store::{
    KIND_CHUNK, KIND_ENTITIES, KIND_PART, KIND_POI, Key, RecordStore, Write,
    sector::{SectorOptions, SectorStore},
    vfs::Vfs,
};
use horizon_client_lib::{
    Result,
    save::{Backend, BackendChunk, BackendContext, BackendRecord, LevelShape},
};
use horizon_core::{nbt::NamedTag, provenance};
use horizon_threads::sizing::{self, Pool};
use rayon::{ThreadPool, ThreadPoolBuilder, prelude::*};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

pub use factory::{NewWorlds, STORE_DIR, factory, install};

type Position = (i32, i32);
type RecordAt<'a> = (Position, BackendRecord<'a>);
type Pair = (Vec<u8>, Option<Vec<u8>>);
const MIN_PARALLEL_RECORDS: usize = 4;
const MAINTENANCE_BYTES: u64 = 1 << 20;

fn encode_pool() -> Option<&'static ThreadPool> {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    static START: Mutex<()> = Mutex::new(());
    if let Some(pool) = POOL.get() {
        return Some(pool);
    }
    let _start = START.lock().unwrap();
    if POOL.get().is_none() {
        let workers = std::env::var("HORIZON_SAVE_THREADS")
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .filter(|&count| count > 0)
            .unwrap_or_else(|| sizing::for_pool(Pool::SaveCompression));
        let pool = ThreadPoolBuilder::new()
            .num_threads(workers)
            .thread_name(|index| format!("horizon-native-save-{index}"))
            .build()
            .ok()?;
        return Some(POOL.get_or_init(|| pool));
    }
    POOL.get()
}

struct NativeBackend {
    store: SectorStore,
    shape: LevelShape,
    decoder: Arc<ChunkCodec>,
    tracker: Mutex<DeltaCodec>,
    positions: gate::Positions,
    writer: Mutex<BTreeSet<Key>>,
    failed: AtomicBool,
    lease: Option<factory::Lease>,
}

enum Planned<'a> {
    Chunk(SavePlan<'a>),
    Tag(&'a NamedTag),
    Delete,
}

enum Staged {
    Chunk(PreparedSave),
    Tag(Vec<u8>),
    Delete,
}

impl Planned<'_> {
    fn encode(self) -> io::Result<Staged> {
        Ok(match self {
            Self::Chunk(plan) => Staged::Chunk(plan.encode()?),
            Self::Tag(tag) => Staged::Tag(encode_tag(tag, Codec::default())?),
            Self::Delete => Staged::Delete,
        })
    }
}

impl Staged {
    fn write(&self, mut key: Key) -> Write<'_> {
        let bytes = match self {
            Self::Chunk(chunk) => match &chunk.record {
                SaveRecord::Full(bytes) => Some(bytes.as_slice()),
                SaveRecord::Delta(bytes) => {
                    key.kind = KIND_PART;
                    Some(bytes.as_slice())
                }
            },
            Self::Tag(bytes) => Some(bytes.as_slice()),
            Self::Delete => None,
        };
        (key, bytes)
    }
}

impl NativeBackend {
    fn open(vfs: Arc<dyn Vfs>, root: &Path, shape: LevelShape) -> io::Result<Self> {
        let tracker = DeltaCodec::new(Codec::default());
        Ok(Self {
            store: SectorStore::open(vfs, root, SectorOptions::default())?,
            shape,
            decoder: tracker.codec(),
            tracker: Mutex::new(tracker),
            positions: gate::Positions::default(),
            writer: Mutex::default(),
            failed: AtomicBool::new(false),
            lease: None,
        })
    }

    fn check_shape(&self, shape: LevelShape) -> io::Result<()> {
        if self.shape != shape {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native backend dimension shape mismatch",
            ));
        }
        Ok(())
    }

    fn check_failure(&self) -> io::Result<()> {
        if self.failed.load(Ordering::Acquire) {
            return Err(io::Error::other(
                "native backend stopped after a failed store operation; close all dimension handles and reopen",
            ));
        }
        Ok(())
    }

    fn pair(&self, x: i32, z: i32) -> io::Result<Option<Pair>> {
        let Some(base) = self.store.read(Key::chunk(x, z))? else {
            return Ok(None);
        };
        let delta = if is_native_record(&base) {
            self.store.read(Key::new(KIND_PART, x, z))?
        } else {
            None
        };
        Ok(Some((base, delta)))
    }

    fn stage(&self, records: &BTreeMap<Position, &BackendRecord<'_>>) -> io::Result<Vec<Staged>> {
        let plans = {
            let mut tracker = self.tracker.lock().unwrap();
            records
                .values()
                .map(|record| {
                    Ok(match record {
                        BackendRecord::Chunk(chunk, context, blending) => {
                            Planned::Chunk(tracker.plan(chunk, *blending, context)?)
                        }
                        BackendRecord::Tag(tag) => Planned::Tag(tag),
                        BackendRecord::Delete => Planned::Delete,
                    })
                })
                .collect::<io::Result<Vec<_>>>()?
        };
        if plans.len() >= MIN_PARALLEL_RECORDS
            && let Some(encoders) = encode_pool()
        {
            let disk_codec = provenance::in_disk_codec();
            encoders.install(|| {
                plans
                    .into_par_iter()
                    .map(|plan| {
                        if disk_codec {
                            provenance::with_disk_codec(|| plan.encode())
                        } else {
                            plan.encode()
                        }
                    })
                    .collect()
            })
        } else {
            plans.into_iter().map(Planned::encode).collect()
        }
    }

    fn publish(
        &self,
        pending_cleanup: &mut BTreeSet<Key>,
        mut writes: Vec<Write<'_>>,
    ) -> io::Result<()> {
        let mut cleanup_after_sync = BTreeSet::new();
        let mut cleanup_before_ack = Vec::new();
        for (key, bytes) in &writes {
            if key.kind == KIND_CHUNK {
                let part = Key::new(KIND_PART, key.x, key.z);
                if pending_cleanup.remove(&part) || self.store.contains_key(part)? {
                    if bytes.is_some_and(is_native_record) {
                        cleanup_before_ack.push((part, None));
                    } else {
                        cleanup_after_sync.insert(part);
                    }
                }
            } else if key.kind == KIND_PART {
                pending_cleanup.remove(key);
            }
        }
        writes.extend(
            std::mem::take(pending_cleanup)
                .into_iter()
                .map(|key| (key, None)),
        );
        self.store.write(&writes)?;
        self.store.sync()?;
        if !cleanup_before_ack.is_empty() {
            self.store.write(&cleanup_before_ack)?;
            self.store.sync()?;
        }
        *pending_cleanup = cleanup_after_sync;
        Ok(())
    }
}

fn kind(folder: &str) -> io::Result<u8> {
    match folder {
        "region" => Ok(KIND_CHUNK),
        "entities" => Ok(KIND_ENTITIES),
        "poi" => Ok(KIND_POI),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unknown save folder: {folder}"),
        )),
    }
}

impl Backend for NativeBackend {
    fn load_chunk(
        &self,
        x: i32,
        z: i32,
        context: &BackendContext<'_>,
    ) -> Result<Option<BackendChunk>> {
        self.check_shape(context.shape)?;
        let _read = self.positions.read((x, z));
        self.check_failure()?;
        let Some((base, delta)) = self.pair(x, z)? else {
            return Ok(None);
        };
        let load = DurableLoad::decode(&self.decoder, (x, z), &base, delta.as_deref(), context)?;
        let mut tracker = self.tracker.lock().unwrap();
        self.check_failure()?;
        Ok(Some(tracker.finish_load(load)))
    }

    fn read_tag(&self, folder: &str, x: i32, z: i32) -> Result<Option<NamedTag>> {
        let _read = self.positions.read((x, z));
        self.check_failure()?;
        let kind = kind(folder)?;
        if kind == KIND_CHUNK {
            return Ok(self
                .pair(x, z)?
                .map(|(base, delta)| read_tag_with_delta(&base, delta.as_deref()))
                .transpose()?);
        }
        Ok(self
            .store
            .read(Key::new(kind, x, z))?
            .as_deref()
            .map(read_tag)
            .transpose()?)
    }

    fn write(&self, folder: &str, records: &[RecordAt<'_>]) -> Result<()> {
        let kind = kind(folder)?;
        let mut pending_cleanup = self.writer.lock().unwrap();
        self.check_failure()?;
        if records.is_empty() {
            return Ok(());
        }
        let records: BTreeMap<_, _> = records
            .iter()
            .map(|(position, record)| (*position, record))
            .collect();
        for (&position, record) in &records {
            if let BackendRecord::Chunk(chunk, context, _) = record {
                self.check_shape(context.shape)?;
                if kind != KIND_CHUNK || position != (chunk.x, chunk.z) {
                    return Err("native chunk does not match its save folder or coordinates".into());
                }
            }
        }
        let _write = self.positions.write(records.keys().copied());
        let staged = match self.stage(&records) {
            Ok(staged) => staged,
            Err(err) => {
                if kind == KIND_CHUNK {
                    let mut tracker = self.tracker.lock().unwrap();
                    for &position in records.keys() {
                        tracker.forget(position);
                    }
                    tracker.writes_drained();
                }
                return Err(err.into());
            }
        };
        let writes: Vec<_> = records
            .keys()
            .zip(&staged)
            .map(|(&(x, z), record)| record.write(Key::new(kind, x, z)))
            .collect();
        if let Err(err) = self.publish(&mut pending_cleanup, writes) {
            let mut tracker = self.tracker.lock().unwrap();
            self.failed.store(true, Ordering::Release);
            tracker.clear();
            return Err(err.into());
        }
        if let Err(error) = self.store.maintain(MAINTENANCE_BYTES) {
            let mut tracker = self.tracker.lock().unwrap();
            self.failed.store(true, Ordering::Release);
            tracker.clear();
            eprintln!("Native chunk storage stopped after post-commit maintenance failed: {error}");
            return Ok(());
        }
        if kind == KIND_CHUNK {
            let mut tracker = self.tracker.lock().unwrap();
            for (&position, record) in records.keys().zip(staged) {
                match record {
                    Staged::Chunk(prepared) => tracker.confirm_durable(prepared),
                    Staged::Tag(_) | Staged::Delete => tracker.forget(position),
                }
            }
            tracker.writes_drained();
        }
        Ok(())
    }

    fn region_chunks(&self, rx: i32, rz: i32) -> Result<Vec<Position>> {
        self.check_failure()?;
        let keys = self.store.keys_in_region(KIND_CHUNK, rx, rz)?;
        self.check_failure()?;
        Ok(keys.into_iter().map(|key| (key.x, key.z)).collect())
    }
}

#[cfg(test)]
mod tests;
