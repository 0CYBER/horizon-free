#![doc = include_str!("../README.md")]

pub mod convert;
mod factory;
mod gate;
mod registries;
mod structure_frontier;

use horizon_chunk_codec::{
    ChunkCodec, Codec, DeltaCodec, DurableLoad, PreparedSave, SavePlan, SaveRecord, TableResolver,
    encode_entity_tag, encode_tag, is_native_record, read_tag, read_tag_with_delta,
};
use horizon_chunk_store::{
    KIND_CHUNK, KIND_ENTITIES, KIND_PART, KIND_POI, Key, RecordStore, Write,
    sector::{SectorOptions, SectorStore, region::BufferedRecord},
    vfs::Vfs,
};
use horizon_client_lib::entity_nbt::EntityData;
use horizon_client_lib::{
    Result,
    save::{Backend, BackendChunk, BackendContext, BackendRecord, LevelShape},
};
use horizon_core::{nbt::NamedTag, provenance};
use horizon_threads::sizing::{self, Pool};
use rayon::{ThreadPool, ThreadPoolBuilder, prelude::*};
use registries::RegistryStore;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

pub use factory::{STORE_DIR, factory, install};

type Position = (i32, i32);
type RecordAt<'a> = (Position, BackendRecord<'a>);
type Pair = (BufferedRecord, Option<BufferedRecord>);
const MIN_PARALLEL_RECORDS: usize = 4;
const MAINTENANCE_BYTES: u64 = 1 << 20;

fn encode_pool() -> Option<&'static ThreadPool> {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    static SERIAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static START: Mutex<()> = Mutex::new(());
    if let Some(pool) = POOL.get() {
        return Some(pool);
    }
    if SERIAL.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    let _start = START.lock().unwrap();
    if let Some(pool) = POOL.get() {
        return Some(pool);
    }
    if SERIAL.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let workers = std::env::var("HORIZON_SAVE_THREADS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|&count| count > 0)
        .unwrap_or_else(|| sizing::for_pool(Pool::SaveCompression));
    if workers <= 1 {
        SERIAL.store(true, std::sync::atomic::Ordering::Release);
        return None;
    }
    let pool = ThreadPoolBuilder::new()
        .num_threads(workers)
        .thread_name(|index| format!("horizon-native-save-{index}"))
        .start_handler(|_| {
            horizon_threads::behind_server();
            horizon_threads::release_if_asked();
        })
        .build()
        .ok()?;
    let pool = POOL.get_or_init(|| pool);
    horizon_threads::register_release_helper(|| {
        if let Some(pool) = POOL.get()
            && pool.current_thread_index().is_none()
        {
            pool.spawn_broadcast(|_| {
                horizon_threads::release_if_asked();
            });
        }
    });
    Some(pool)
}

struct NativeBackend {
    store: SectorStore,
    root: PathBuf,
    shape: LevelShape,
    registries: Arc<RegistryStore>,
    decoder: Arc<ChunkCodec>,
    tracker: Mutex<DeltaCodec>,
    positions: gate::Positions,
    writer: Mutex<()>,
    health: Arc<WorldHealth>,
    lease: Option<factory::Lease>,
}

#[derive(Default)]
struct WorldHealth {
    publishing: Mutex<()>,
    failure: OnceLock<String>,
}

enum Planned<'a> {
    Chunk(SavePlan<'a>),
    Tag(&'a NamedTag),
    Entities(&'a NamedTag, Option<&'a EntityData>),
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
            Self::Entities(tag, None) => Staged::Tag(encode_entity_tag(tag, Codec::default())?),
            Self::Entities(tag, Some(data)) => Staged::Tag(
                horizon_chunk_codec::encode_entity_tag_with_data(tag, data, Codec::default())?,
            ),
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
    fn open(
        vfs: Arc<dyn Vfs>,
        root: &Path,
        shape: LevelShape,
        health: Arc<WorldHealth>,
    ) -> io::Result<Self> {
        let store = SectorStore::open(
            Arc::clone(&vfs),
            root,
            SectorOptions {
                commit_each_flush: true,
                recover_whole_regions: true,
                ..SectorOptions::default()
            },
        )?;
        Ok(Self::from_store(store, vfs, root, shape, health, false))
    }

    fn from_store(
        store: SectorStore,
        vfs: Arc<dyn Vfs>,
        root: &Path,
        shape: LevelShape,
        health: Arc<WorldHealth>,
        read_only: bool,
    ) -> Self {
        let registries = Arc::new(RegistryStore::new(vfs, root, read_only));
        let resolver: Arc<dyn TableResolver> = registries.clone();
        let tracker = DeltaCodec::with_resolver(Codec::default(), resolver);
        Self {
            store,
            root: root.into(),
            shape,
            registries,
            decoder: tracker.codec(),
            tracker: Mutex::new(tracker),
            positions: gate::Positions::default(),
            writer: Mutex::default(),
            health,
            lease: None,
        }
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
        if let Some(failure) = self.storage_failure() {
            return Err(io::Error::other(failure.to_owned()));
        }
        Ok(())
    }

    fn latch_failure(&self, operation: &str, error: &dyn std::fmt::Display) {
        self.health.failure.get_or_init(|| {
            let reason = format!("{}: {operation}: {error}", self.root.display());
            let message = horizon_client_lib::chunk_io::report_storage_failure(&reason);
            self.tracker.lock().unwrap().clear();
            message
        });
    }

    fn read<T>(
        &self,
        operation: impl FnOnce() -> String,
        read: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.check_failure()?;
        let result = read();
        if let Err(error) = &result {
            let _publishing = self.health.publishing.lock().unwrap();
            self.latch_failure(&operation(), error);
        }
        result
    }

    fn pair(&self, x: i32, z: i32) -> io::Result<Option<Pair>> {
        let Some(base) = self.store.read_buffered(Key::chunk(x, z))? else {
            return Ok(None);
        };
        let delta = if is_native_record(&base) {
            self.store.read_buffered(Key::new(KIND_PART, x, z))?
        } else {
            None
        };
        Ok(Some((base, delta)))
    }

    fn stage(
        &self,
        kind: u8,
        records: &BTreeMap<Position, &BackendRecord<'_>>,
        data: &HashMap<Position, EntityData>,
    ) -> Vec<io::Result<Staged>> {
        let plans = {
            let mut tracker = self.tracker.lock().unwrap();
            records
                .iter()
                .map(|(&position, record)| {
                    Ok(match record {
                        BackendRecord::Chunk(chunk, context, blending) => {
                            self.check_shape(context.shape)?;
                            if kind != KIND_CHUNK || position != (chunk.x, chunk.z) {
                                return Err(io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "native chunk does not match its save folder or coordinates",
                                ));
                            }
                            Planned::Chunk(tracker.plan(chunk, *blending, context)?)
                        }
                        BackendRecord::Tag(tag) if kind == KIND_ENTITIES => {
                            Planned::Entities(tag, data.get(&position))
                        }
                        BackendRecord::Tag(tag) => {
                            if kind == KIND_CHUNK {
                                check_tag_position(tag, position.0, position.1).map_err(|err| {
                                    io::Error::new(io::ErrorKind::InvalidInput, err.to_string())
                                })?;
                            }
                            Planned::Tag(tag)
                        }
                        BackendRecord::Delete => Planned::Delete,
                    })
                })
                .collect::<Vec<io::Result<_>>>()
        };
        let disk_codec = provenance::in_disk_codec();
        let encode = |plan: io::Result<Planned<'_>>| {
            let plan = plan?;
            // A mod can panic during encoding. Keep its failure local even
            // when rayon would otherwise unwind the entire batch.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if disk_codec {
                    provenance::with_disk_codec(|| plan.encode())
                } else {
                    plan.encode()
                }
            }))
            .unwrap_or_else(|_| Err(io::Error::other("native record encoder panicked")))
        };
        if plans.len() >= MIN_PARALLEL_RECORDS
            && let Some(encoders) = encode_pool()
        {
            encoders.install(|| {
                plans
                    .into_par_iter()
                    .map(|plan| {
                        horizon_threads::server_core::leave_reserved();
                        encode(plan)
                    })
                    .collect()
            })
        } else {
            plans.into_iter().map(encode).collect()
        }
    }

    fn publish(&self, mut writes: Vec<Write<'_>>) -> io::Result<()> {
        // A base and the removal of its old delta must share one region root.
        // Whole-region recovery keeps the old pair together if the new base tears.
        for i in 0..writes.len() {
            let key = writes[i].0;
            if key.kind == KIND_CHUNK {
                writes.push((Key::new(KIND_PART, key.x, key.z), None));
            }
        }
        self.store.write(&writes)?;
        self.store.sync()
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

impl NativeBackend {
    fn write_records(
        &self,
        folder: &str,
        data: &HashMap<Position, EntityData>,
        records: &[RecordAt<'_>],
        reject: &mut dyn FnMut(Position, &io::Error),
    ) -> Result<()> {
        let kind = kind(folder)?;
        let _writer = self.writer.lock().unwrap();
        self.check_failure()?;
        if records.is_empty() {
            return Ok(());
        }
        let records: BTreeMap<_, _> = records
            .iter()
            .map(|(position, record)| (*position, record))
            .collect();
        let _write = self.positions.write(records.keys().copied());
        let staged = self.stage(kind, &records, data);
        let writes: Vec<_> = records
            .keys()
            .zip(&staged)
            .filter_map(|(&(x, z), record)| match record {
                Ok(record) => Some(record.write(Key::new(kind, x, z))),
                Err(error) => {
                    reject((x, z), error);
                    None
                }
            })
            .collect();
        let published = !writes.is_empty();
        if published {
            let _publishing = self.health.publishing.lock().unwrap();
            self.check_failure()?;
            if kind == KIND_CHUNK {
                for (record, result) in records.values().zip(&staged) {
                    if result.is_ok()
                        && let BackendRecord::Chunk(_, context, _) = record
                        && let Err(err) = self.registries.ensure_saved(&self.decoder, context)
                    {
                        self.latch_failure(&format!("write {folder} registries"), &err);
                        return Err(err.into());
                    }
                }
            }
            if let Err(err) = self.publish(writes) {
                self.latch_failure(&format!("write {folder}"), &err);
                return Err(err.into());
            }
            if let Err(error) = self.store.maintain(MAINTENANCE_BYTES) {
                self.latch_failure("post-commit maintenance", &error);
                return Ok(());
            }
        }
        if kind == KIND_CHUNK {
            let mut tracker = self.tracker.lock().unwrap();
            for (&position, record) in records.keys().zip(staged) {
                match record {
                    Ok(Staged::Chunk(prepared)) => tracker.confirm_durable(prepared),
                    Ok(Staged::Tag(_) | Staged::Delete) | Err(_) => tracker.forget(position),
                }
            }
            tracker.writes_drained();
        }
        Ok(())
    }
}

impl Backend for NativeBackend {
    fn write_status(&self) -> Result<()> {
        self.check_failure().map_err(Into::into)
    }

    fn storage_failure(&self) -> Option<&str> {
        self.health.failure.get().map(String::as_str)
    }

    fn fail_read(&self, folder: &str, x: i32, z: i32, error: &dyn std::fmt::Display) {
        let _publishing = self.health.publishing.lock().unwrap();
        self.latch_failure(&format!("read {folder} {x},{z}"), error);
    }

    fn load_chunk(
        &self,
        x: i32,
        z: i32,
        context: &BackendContext<'_>,
    ) -> Result<Option<BackendChunk>> {
        self.check_shape(context.shape)?;
        let _read = self.positions.read((x, z));
        self.read(
            || format!("load chunk {x},{z}"),
            || {
                let Some((base, delta)) = self.pair(x, z)? else {
                    return Ok(None);
                };
                let load =
                    DurableLoad::decode(&self.decoder, (x, z), &base, delta.as_deref(), context)?;
                let mut tracker = self.tracker.lock().unwrap();
                self.check_failure()?;
                let chunk = tracker.finish_load(load);
                if let BackendChunk::Tag(tag) = &chunk {
                    check_tag_position(tag, x, z)?;
                }
                Ok(Some(chunk))
            },
        )
    }

    fn load_chunk_strict(
        &self,
        x: i32,
        z: i32,
        context: &BackendContext<'_>,
    ) -> Result<Option<BackendChunk>> {
        self.check_shape(context.shape)?;
        let _read = self.positions.read((x, z));
        self.read(
            || format!("strict load chunk {x},{z}"),
            || {
                let Some((base, delta)) = self.pair(x, z)? else {
                    return Ok(None);
                };
                if is_native_record(&base) {
                    let chunk =
                        self.decoder
                            .decode_with_delta_strict(&base, delta.as_deref(), context)?;
                    if (chunk.x, chunk.z) != (x, z) {
                        return Err("chunk coordinates disagree with the native key".into());
                    }
                    self.check_failure()?;
                    Ok(Some(BackendChunk::Chunk(chunk)))
                } else {
                    let tag = read_tag_with_delta(&base, delta.as_deref())?;
                    check_tag_position(&tag, x, z)?;
                    self.check_failure()?;
                    Ok(Some(BackendChunk::Tag(tag)))
                }
            },
        )
    }

    fn read_tag(&self, folder: &str, x: i32, z: i32) -> Result<Option<NamedTag>> {
        let kind = kind(folder)?;
        let _read = self.positions.read((x, z));
        self.read(
            || format!("read {folder} {x},{z}"),
            || {
                if kind == KIND_CHUNK {
                    let Some((base, delta)) = self.pair(x, z)? else {
                        return Ok(None);
                    };
                    let tag = read_tag_with_delta(&base, delta.as_deref())?;
                    check_tag_position(&tag, x, z)?;
                    return Ok(Some(tag));
                }
                Ok(self
                    .store
                    .read(Key::new(kind, x, z))?
                    .as_deref()
                    .map(read_tag)
                    .transpose()?)
            },
        )
    }

    fn read_entities(&self, x: i32, z: i32, data: &mut EntityData) -> Result<Option<NamedTag>> {
        let _read = self.positions.read((x, z));
        self.read(
            || format!("read entities {x},{z}"),
            || {
                Ok(self
                    .store
                    .read(Key::new(KIND_ENTITIES, x, z))?
                    .as_deref()
                    .map(|bytes| horizon_chunk_codec::read_entity_tag(bytes, data))
                    .transpose()?)
            },
        )
    }

    fn write_entity_batch(
        &self,
        records: &[RecordAt<'_>],
        data: &HashMap<Position, EntityData>,
        reject: &mut dyn FnMut(Position, &io::Error),
    ) -> Result<()> {
        self.write_records("entities", data, records, reject)
    }

    fn write_batch(
        &self,
        folder: &str,
        records: &[RecordAt<'_>],
        reject: &mut dyn FnMut(Position, &io::Error),
    ) -> Result<()> {
        self.write_records(folder, &HashMap::new(), records, reject)
    }

    fn saved_chunk_modified(&self, x: i32, z: i32) -> Option<i64> {
        let _read = self.positions.read((x, z));
        let modified = self
            .read(
                || format!("stat chunk {x},{z}"),
                || Ok(self.store.record_modified(Key::chunk(x, z))?),
            )
            .ok()??;
        let since_epoch = modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Some(since_epoch.as_secs() as i64)
    }

    fn region_chunks(&self, rx: i32, rz: i32) -> Result<Vec<Position>> {
        self.read(
            || format!("list region {rx},{rz}"),
            || {
                let keys = self.store.keys_in_region(KIND_CHUNK, rx, rz)?;
                self.check_failure()?;
                Ok(keys.into_iter().map(|key| (key.x, key.z)).collect())
            },
        )
    }

    fn saved_chunk_positions(&self) -> Result<Vec<Position>> {
        self.read(
            || "list all saved chunks".into(),
            || {
                let mut out = Vec::new();
                for (rx, rz) in self.store.region_keys()? {
                    for key in self.store.keys_in_region(KIND_CHUNK, rx, rz)? {
                        out.push((key.x, key.z));
                    }
                }
                self.check_failure()?;
                Ok(out)
            },
        )
    }
}

fn check_tag_position(tag: &NamedTag, x: i32, z: i32) -> Result<()> {
    use horizon_core::nbt::Tag;
    let column = if tag.tag.get("xPos").is_none() {
        tag.tag.get("Level").unwrap_or(&tag.tag)
    } else {
        &tag.tag
    };
    if column.get("xPos") != Some(&Tag::Int(x)) || column.get("zPos") != Some(&Tag::Int(z)) {
        return Err("native record coordinates disagree with its store key".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
