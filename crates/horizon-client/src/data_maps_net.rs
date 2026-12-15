//! Synced mod data maps on the wire (`horizon:data_maps`): at the join (configuration phase)
//! and after every `/reload` (play phase), the server sends Horizon clients a bounded snapshot
//! of all data maps registered with [`mod_api::DataMapSync::Optional`] or
//! [`mod_api::DataMapSync::Required`]. Clients without Horizon support are refused only when
//! at least one map is `Required`.
use crate::lan::conn::PlayerSender;
use horizon_core::nbt::{Limits, Tag};
use horizon_protocol::buf::{Reader, Writer};
use horizon_protocol::packets::{configuration as cfg, play};
use mod_api::DataMapEntryKey;
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

/// The snapshot channel, server to client.
pub const CHANNEL: &str = "horizon:data_maps";
const MAGIC: &[u8; 4] = b"DMS1";
const HEADER: usize = 12;
const WIRE_VERSION: u8 = 1;
const MAX_KEY: usize = 32767;
pub const CHUNK_DATA: usize = 512 << 10;

/// One synced data map's entries and entry-key policy.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncedDataMap {
    pub entry_key: DataMapEntryKey,
    pub entries: BTreeMap<String, Tag>,
}

/// A generation of synced data maps published by a server or received by a client.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncedDataMaps {
    pub generation: u64,
    pub has_required: bool,
    pub maps: BTreeMap<String, BTreeMap<String, SyncedDataMap>>,
}

fn entry_key_to_u8(key: DataMapEntryKey) -> u8 {
    match key {
        DataMapEntryKey::RegistryId => 0,
        DataMapEntryKey::UncheckedId => 1,
        DataMapEntryKey::Literal => 2,
        _ => 0,
    }
}

fn entry_key_from_u8(raw: u8) -> Result<DataMapEntryKey, String> {
    match raw {
        0 => Ok(DataMapEntryKey::RegistryId),
        1 => Ok(DataMapEntryKey::UncheckedId),
        2 => Ok(DataMapEntryKey::Literal),
        _ => Err(format!("Unknown data map entry key mode: {raw}")),
    }
}

fn write_key(w: &mut Writer, key: &str) -> Option<()> {
    if key.encode_utf16().count() > MAX_KEY {
        return None;
    }
    w.string(key);
    Some(())
}

impl SyncedDataMaps {
    /// Encode this snapshot for transport; returns `None` if it exceeds the 64 MiB limit or
    /// an entry tag cannot be encoded for network NBT.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut w = Writer::new();
        w.u8(WIRE_VERSION);
        w.i64(self.generation as i64);
        w.u32(u32::try_from(self.maps.len()).ok()?);
        for (registry, maps) in &self.maps {
            write_key(&mut w, registry)?;
            w.u32(u32::try_from(maps.len()).ok()?);
            for (map_id, map) in maps {
                write_key(&mut w, map_id)?;
                w.u8(entry_key_to_u8(map.entry_key));
                w.u32(u32::try_from(map.entries.len()).ok()?);
                for (entry, tag) in &map.entries {
                    write_key(&mut w, entry)?;
                    let start = w.data.len();
                    w.u32(0);
                    // Network NBT rejects overlong strings instead of silently writing "".
                    horizon_core::nbt::write_network_into(tag, Limits::network(), &mut w.data)
                        .ok()?;
                    let len = (w.data.len() - start - 4) as u32;
                    w.data[start..start + 4].copy_from_slice(&len.to_be_bytes());
                    if w.data.len() > mod_api::MAX_SNAPSHOT_BYTES {
                        return None;
                    }
                }
            }
        }
        (w.data.len() <= mod_api::MAX_SNAPSHOT_BYTES).then_some(w.data)
    }

    /// Decode a snapshot received from the server.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() > mod_api::MAX_SNAPSHOT_BYTES {
            return Err("Data map snapshot size is out of bounds.".into());
        }
        let mut r = Reader::new(bytes);
        let version = r.u8().map_err(|e| format!("data map snapshot: {e}"))?;
        if version != WIRE_VERSION {
            return Err(format!("Unsupported data map snapshot version {version}."));
        }
        let generation = r.i64().map_err(|e| format!("data map snapshot: {e}"))? as u64;
        let registry_count = r.u32().map_err(|e| format!("data map snapshot: {e}"))? as usize;
        let mut maps = BTreeMap::new();
        for _ in 0..registry_count {
            let registry = r
                .string(MAX_KEY)
                .map_err(|e| format!("data map snapshot: {e}"))?;
            let map_count = r.u32().map_err(|e| format!("data map snapshot: {e}"))? as usize;
            let mut reg_maps = BTreeMap::new();
            for _ in 0..map_count {
                let map_id = r
                    .string(MAX_KEY)
                    .map_err(|e| format!("data map snapshot: {e}"))?;
                let entry_key =
                    entry_key_from_u8(r.u8().map_err(|e| format!("data map snapshot: {e}"))?)?;
                let entry_count = r.u32().map_err(|e| format!("data map snapshot: {e}"))? as usize;
                let mut entries = BTreeMap::new();
                for _ in 0..entry_count {
                    let entry = r
                        .string(MAX_KEY)
                        .map_err(|e| format!("data map snapshot: {e}"))?;
                    let nbt_len = r.u32().map_err(|e| format!("data map snapshot: {e}"))? as usize;
                    let nbt_bytes = r
                        .bytes(nbt_len)
                        .map_err(|e| format!("data map snapshot: {e}"))?;
                    let (tag, used) = horizon_core::nbt::read_network(nbt_bytes, Limits::network())
                        .map_err(|e| format!("data map snapshot NBT: {e}"))?;
                    if used != nbt_len {
                        return Err("Trailing bytes in data map entry.".into());
                    }
                    entries.insert(entry, tag);
                }
                reg_maps.insert(map_id, SyncedDataMap { entry_key, entries });
            }
            maps.insert(registry, reg_maps);
        }
        if r.remaining() != 0 {
            return Err("Trailing bytes in data map snapshot.".into());
        }
        Ok(Self {
            generation,
            has_required: false,
            maps,
        })
    }

    /// Stage the entire wire image before committing the new world tables.
    pub fn prepare(&self) -> Result<Arc<Publication>, String> {
        let bytes = self.encode().ok_or_else(|| {
            "Data maps exceed the snapshot, key length or network NBT limits.".to_owned()
        })?;
        Ok(Arc::new(Publication {
            generation: self.generation,
            has_required: self.has_required,
            bytes,
        }))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Publication {
    pub(crate) generation: u64,
    has_required: bool,
    pub(crate) bytes: Vec<u8>,
}

type Held = Mutex<Option<Arc<Publication>>>;
static SERVED: Held = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "test-publication-scope")]
thread_local! {
    static SCOPED_SERVED: std::cell::RefCell<Option<Option<Arc<Publication>>>> = const { std::cell::RefCell::new(None) };
}

/// Isolates this thread's server publication for resource-backed game fixtures.
#[cfg(feature = "test-publication-scope")]
pub fn isolate_server_publication() -> impl Drop {
    struct Scope(
        Option<Option<Arc<Publication>>>,
        std::marker::PhantomData<std::rc::Rc<()>>,
    );
    impl Drop for Scope {
        fn drop(&mut self) {
            SCOPED_SERVED.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    Scope(
        SCOPED_SERVED.with(|slot| slot.replace(Some(None))),
        std::marker::PhantomData,
    )
}

/// Monotonic generation id for published data map snapshots.
pub fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// Keeps the synced data maps a server just published, for joining and reloading clients.
pub fn serve(snapshot: Option<Arc<Publication>>) {
    #[cfg(feature = "test-publication-scope")]
    if SCOPED_SERVED.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(local) = slot.as_mut() {
            *local = snapshot.clone();
            true
        } else {
            false
        }
    }) {
        return;
    }
    *SERVED.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
}

/// The synced data maps this process's server last published.
pub fn served() -> Option<Arc<Publication>> {
    #[cfg(feature = "test-publication-scope")]
    if let Some(local) = SCOPED_SERVED.with(|slot| slot.borrow().clone()) {
        return local;
    }
    SERVED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What the server does for a joining or reloading client.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Send(Arc<Publication>),
    Refuse(String),
}

/// The server's step for a client of the given brand.
pub fn server_step(horizon_client: bool) -> Step {
    step_for(served(), horizon_client, 0)
}

fn step_for(snapshot: Option<Arc<Publication>>, horizon_client: bool, generation: u64) -> Step {
    let Some(snapshot) = snapshot else {
        if generation == 0 {
            return Step::Nothing;
        }
        // The last synced registration disappeared. Generation zero clears the store.
        return Step::Send(
            SyncedDataMaps {
                generation: 0,
                has_required: false,
                maps: BTreeMap::new(),
            }
            .prepare()
            .expect("an empty snapshot fits"),
        );
    };
    if !horizon_client {
        return if snapshot.has_required {
            Step::Refuse("This server requires Horizon to sync its mod data maps.".into())
        } else {
            Step::Nothing
        };
    }
    if generation == snapshot.generation {
        Step::Nothing
    } else {
        Step::Send(snapshot)
    }
}

/// Split an encoded snapshot into bounded custom-payload fragments.
pub fn chunks(bytes: &[u8]) -> Result<impl Iterator<Item = Vec<u8>> + '_, String> {
    if bytes.is_empty() || bytes.len() > mod_api::MAX_SNAPSHOT_BYTES {
        return Err("Data map snapshot exceeds the 64 MiB transport limit.".into());
    }
    let total = bytes.len() as u32;
    Ok(bytes.chunks(CHUNK_DATA).enumerate().map(move |(i, part)| {
        let mut packet = Vec::with_capacity(HEADER + part.len());
        packet.extend_from_slice(MAGIC);
        packet.extend_from_slice(&total.to_le_bytes());
        packet.extend_from_slice(&((i * CHUNK_DATA) as u32).to_le_bytes());
        packet.extend_from_slice(part);
        packet
    }))
}

#[derive(Default)]
pub struct Assembly {
    pending: Option<(usize, Vec<u8>)>,
}

impl Assembly {
    pub fn push(&mut self, packet: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let previous = self.pending.take();
        let bad = || "Invalid or out-of-order data map snapshot fragment.".to_string();
        if packet.len() < HEADER || &packet[..4] != MAGIC {
            return Err(bad());
        }
        let total = u32::from_le_bytes(packet[4..8].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(packet[8..12].try_into().unwrap()) as usize;
        if total == 0 || total > mod_api::MAX_SNAPSHOT_BYTES {
            return Err("Data map snapshot exceeds the 64 MiB transport limit.".into());
        }
        if offset >= total || packet.len() - HEADER != CHUNK_DATA.min(total - offset) {
            return Err(bad());
        }
        let mut bytes = if offset == 0 {
            if previous.is_some() {
                return Err(bad());
            }
            Vec::with_capacity(total)
        } else {
            let (expected, bytes) = previous.ok_or_else(bad)?;
            if total != expected || bytes.len() != offset {
                return Err(bad());
            }
            bytes
        };
        bytes.extend_from_slice(&packet[HEADER..]);
        if bytes.len() == total {
            Ok(Some(bytes))
        } else {
            self.pending = Some((total, bytes));
            Ok(None)
        }
    }

    pub fn finish(self) -> Result<(), String> {
        if self.pending.is_some() {
            Err("Incomplete data map snapshot at the end of configuration.".into())
        } else {
            Ok(())
        }
    }
}

/// Catch up at placement or reload, including a reload during resource-pack negotiation.
pub fn reload_connection(sender: &PlayerSender, horizon_client: bool) {
    let generation = sender.data_map_generation.load(Ordering::Relaxed);
    match step_for(served(), horizon_client, generation) {
        Step::Nothing => {}
        Step::Send(data) => {
            sender
                .data_map_generation
                .store(data.generation, Ordering::Relaxed);
            match chunks(&data.bytes) {
                Ok(packets) => sender.send_many(packets.map(|data| {
                    play::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: CHANNEL.into(),
                        data,
                    })
                    .encode()
                })),
                Err(reason) => {
                    sender.disconnect(horizon_core::nbt::Tag::String(reason.as_str().into()))
                }
            }
        }
        Step::Refuse(reason) => {
            sender.disconnect(horizon_core::nbt::Tag::String(reason.as_str().into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot(has_required: bool) -> SyncedDataMaps {
        SyncedDataMaps {
            generation: 42,
            has_required,
            maps: BTreeMap::from([(
                "minecraft:item".to_owned(),
                BTreeMap::from([(
                    "test:emc".to_owned(),
                    SyncedDataMap {
                        entry_key: DataMapEntryKey::RegistryId,
                        entries: BTreeMap::from([
                            ("minecraft:coal".to_owned(), Tag::Int(128)),
                            ("minecraft:stick".to_owned(), Tag::String("bad".into())),
                        ]),
                    },
                )]),
            )]),
        }
    }

    #[test]
    fn round_trips_snapshot_and_enforces_required_on_non_horizon_clients() {
        let required = sample_snapshot(true);
        let image = required.prepare().unwrap();
        assert!(matches!(
            step_for(Some(image.clone()), false, 0),
            Step::Refuse(_)
        ));
        let Step::Send(image) = step_for(Some(image), true, 0) else {
            panic!("horizon client receives snapshot");
        };
        let decoded = SyncedDataMaps::decode(&image.bytes).expect("valid snapshot");
        assert_eq!(decoded.generation, 42);
        assert_eq!(decoded.maps, required.maps);

        let optional = sample_snapshot(false);
        assert_eq!(
            step_for(Some(optional.prepare().unwrap()), false, 0),
            Step::Nothing
        );
    }

    #[test]
    fn configuration_catches_up_to_a_reload_or_removal() {
        let image = sample_snapshot(false).prepare().unwrap();
        assert_eq!(step_for(Some(image.clone()), true, 42), Step::Nothing);
        assert!(matches!(step_for(Some(image), true, 41), Step::Send(_)));
        let Step::Send(empty) = step_for(None, true, 42) else {
            panic!("a previously synced client needs an explicit replacement");
        };
        assert!(
            SyncedDataMaps::decode(&empty.bytes)
                .unwrap()
                .maps
                .is_empty()
        );
    }

    #[test]
    fn independent_transfers_do_not_interrupt_each_other() {
        let mut first = Assembly::default();
        let other = Assembly::default();
        let data = vec![7; CHUNK_DATA + 1];
        let mut parts = chunks(&data).unwrap();
        assert!(first.push(&parts.next().unwrap()).unwrap().is_none());
        other.finish().unwrap();
        assert_eq!(first.push(&parts.next().unwrap()).unwrap().unwrap(), data);
    }

    #[test]
    fn publication_rejects_unrepresentable_keys_and_values() {
        let mut snapshot = sample_snapshot(false);
        let map = snapshot
            .maps
            .get_mut("minecraft:item")
            .unwrap()
            .get_mut("test:emc")
            .unwrap();
        map.entry_key = DataMapEntryKey::Literal;
        map.entries = BTreeMap::from([("a".repeat(MAX_KEY + 1), Tag::Int(1))]);
        assert!(snapshot.prepare().is_err());
        let map = snapshot
            .maps
            .get_mut("minecraft:item")
            .unwrap()
            .get_mut("test:emc")
            .unwrap();
        map.entries =
            BTreeMap::from([("key".into(), Tag::String("x".repeat(65536).as_str().into()))]);
        assert!(snapshot.prepare().is_err());
    }
}
