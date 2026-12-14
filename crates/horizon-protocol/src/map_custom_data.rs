//! Per-map mod data synced alongside `ClientboundMapItemDataPacket`.
//!
//! Vanilla's map packet carries pixels and decorations, not mod-owned per-map
//! key/value compounds. A Horizon server sends this custom payload whenever a
//! map's mod store is dirty for a holder (alongside or independently of pixel
//! and decoration updates), and a Horizon client applies it into its cached
//! `MapData` so client-side hooks (such as `map_decorations`) can read it.
//! Clientbound only.
use crate::{
    Error, Result,
    buf::{Reader, Writer},
};
use horizon_core::nbt::{Compound, Tag};

/// The custom payload channel.
pub const CHANNEL: &str = "horizon:map_custom_data";

/// Maximum number of per-mod entries accepted in one payload.
pub const MAX_ENTRIES: usize = 256;

/// Maximum encoded payload size: the clientbound custom-payload cap. A larger
/// snapshot is refused at write time so a holder never receives a stale store.
pub const MAX_PAYLOAD_BYTES: usize = crate::packets::custom_payload::CLIENTBOUND_LIMIT;

/// One map's synced mod store snapshot: map id and `(key, compound)` entries.
#[derive(Clone, Debug, PartialEq)]
pub struct MapCustomData {
    pub map_id: i32,
    pub entries: Vec<(String, Compound)>,
}

/// Encodes `data` for `Clientbound::CustomPayload`.
pub fn encode(data: &MapCustomData) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(data.map_id);
    w.varint(data.entries.len() as i32);
    for (key, compound) in &data.entries {
        w.string(key);
        w.nbt(&Tag::Compound(compound.clone()));
    }
    w.data
}

/// Decodes a `MapCustomData` payload, rejecting trailing bytes, non-compound
/// values, and oversized entry counts.
pub fn decode(bytes: &[u8]) -> Result<MapCustomData> {
    let mut r = Reader::new(bytes);
    let map_id = r.varint()?;
    let count = r.varint()?;
    if count < 0 || count as usize > MAX_ENTRIES {
        return Err(Error(
            format!("map custom data count out of range: {count}"),
            None,
        ));
    }
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let key = r.string(32767)?;
        let Tag::Compound(compound) = r.nbt()? else {
            return Err(Error(
                "map custom data entry value must be an NBT compound".into(),
                None,
            ));
        };
        entries.push((key, compound));
    }
    if r.remaining() != 0 {
        return Err(Error("trailing bytes in map custom data".into(), None));
    }
    Ok(MapCustomData { map_id, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_map_custom_data() {
        let mut entry = Compound::new();
        entry.insert(
            horizon_core::nbt::JavaString::from("station"),
            Tag::String("Central".into()),
        );
        entry.insert(horizon_core::nbt::JavaString::from("track"), Tag::Int(4));
        let original = MapCustomData {
            map_id: 17,
            entries: vec![("create:stations".to_owned(), entry)],
        };
        let bytes = encode(&original);
        assert_eq!(decode(&bytes).unwrap(), original);
    }

    #[test]
    fn rejects_trailing_bytes_and_excessive_count() {
        let original = MapCustomData {
            map_id: 1,
            entries: Vec::new(),
        };
        let mut bytes = encode(&original);
        bytes.push(0xFF);
        assert!(decode(&bytes).is_err());

        let mut bad = Writer::new();
        bad.varint(1);
        bad.varint((MAX_ENTRIES + 1) as i32);
        assert!(decode(&bad.data).is_err());
    }
}
