#![doc = include_str!("../format.md")]

use horizon_core::nbt::{self, Limits, NamedTag};
use std::{borrow::Cow, cell::RefCell, io};
use xxhash_rust::xxh3::xxh3_64;
use zrip::{CompressContext, DecompressContext};

#[cfg(feature = "chunk")]
mod delta;
#[cfg(feature = "chunk")]
mod native;
mod rest;
#[cfg(feature = "chunk")]
mod tables;

#[cfg(feature = "chunk")]
pub use delta::{DeltaCodec, DurableLoad, PreparedSave, SavePlan, SaveRecord};
#[cfg(feature = "chunk")]
pub use native::ChunkCodec;
#[cfg(feature = "chunk")]
pub use tables::{
    BlockMap, MAX_MAP_BYTES, NameMap, TableResolver, TableSnapshots, table_snapshots,
};

const NATIVE_NONE: u8 = 0x40;
const NATIVE_LZ4: u8 = 0x41;
const NATIVE_ZSTD: u8 = 0x42;
const NBT_ZSTD: u8 = 0x20;
const NBT_LZ4: u8 = 0x22;
const NBT_NONE: u8 = 0x23;
/// [`Limits::chunks`]'s byte cap: a record converted from Anvil keeps what Anvil held.
const MAX_BYTES: usize = 1 << 30;
const DEFAULT_ZSTD_LEVEL: i32 = 1;

/// Whether a record uses the native chunk frame rather than the NBT frame.
pub fn is_native_record(record: &[u8]) -> bool {
    matches!(
        record.first(),
        Some(&NATIVE_NONE | &NATIVE_LZ4 | &NATIVE_ZSTD)
    )
}

thread_local! {
    static ZSTD_ENCODER: RefCell<CompressContext> = RefCell::new(
        CompressContext::new(DEFAULT_ZSTD_LEVEL).expect("valid default zstd level")
    );
    static ZSTD_DECODER: RefCell<DecompressContext> = RefCell::new(DecompressContext::new());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    None,
    Lz4,
    Zstd { level: i32 },
}

impl Default for Codec {
    fn default() -> Self {
        Self::Zstd {
            level: DEFAULT_ZSTD_LEVEL,
        }
    }
}

impl Codec {
    fn frame(self, format: u8, bytes: &[u8]) -> io::Result<Vec<u8>> {
        let mut record = match self {
            Self::None => {
                let mut out = Vec::with_capacity(1 + bytes.len() + 8);
                out.push(format);
                out.extend_from_slice(bytes);
                out
            }
            Self::Lz4 => {
                let mut out = Vec::with_capacity(1 + bytes.len() + 8);
                out.push(format);
                out.extend((bytes.len() as u32).to_le_bytes());
                let start = out.len();
                out.resize(
                    start + lz4_flex::block::get_maximum_output_size(bytes.len()),
                    0,
                );
                let count = lz4_flex::block::compress_into(bytes, &mut out[start..])
                    .map_err(|err| invalid(err.to_string()))?;
                out.truncate(start + count);
                out
            }
            Self::Zstd { level } => ZSTD_ENCODER.with_borrow_mut(|encoder| -> io::Result<_> {
                encoder
                    .set_level(level)
                    .map_err(|err| invalid(err.to_string()))?;
                let frame = encoder
                    .compress(bytes)
                    .map_err(|err| invalid(err.to_string()))?;
                let mut out = Vec::with_capacity(1 + frame.len() + 8);
                out.push(format);
                out.extend_from_slice(&frame);
                Ok(out)
            })?,
        };
        record.extend(xxh3_64(&record).to_le_bytes());
        bounded(&record)?;
        Ok(record)
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// The Anvil path's chunk node and depth bounds under the record byte cap.
fn nbt_limits() -> Limits {
    Limits {
        max_bytes: MAX_BYTES,
        ..Limits::chunks()
    }
}

fn bounded(bytes: &[u8]) -> io::Result<&[u8]> {
    if bytes.len() > MAX_BYTES {
        return Err(invalid("chunk record exceeds the size limit"));
    }
    Ok(bytes)
}

fn inflate_lz4(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let (size, block) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(|| invalid("missing LZ4 size"))?;
    let size = u32::from_le_bytes(*size) as usize;
    if size > MAX_BYTES {
        return Err(invalid("LZ4 output exceeds the size limit"));
    }
    let out = lz4_flex::decompress(block, size).map_err(|err| invalid(err.to_string()))?;
    if out.len() != size {
        return Err(invalid("LZ4 output differs from its declared size"));
    }
    Ok(out)
}

fn inflate_zstd(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if !bytes.starts_with(&zrip::frame::ZSTD_MAGIC.to_le_bytes())
        || zrip::frame::find_frame_compressed_size(bytes).map_err(zstd_decode_error)? != bytes.len()
    {
        return Err(invalid("expected exactly one zstd frame"));
    }
    let mut out = Vec::new();
    ZSTD_DECODER
        .with_borrow_mut(|decoder| decoder.decompress_into_with_limit(bytes, &mut out, MAX_BYTES))
        .map_err(zstd_decode_error)?;
    Ok(out)
}

fn zstd_decode_error(err: zrip::DecompressError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, err)
}

pub(crate) fn parse_nbt(bytes: &[u8]) -> io::Result<NamedTag> {
    let (tag, used) =
        nbt::read_named(bytes, nbt_limits()).map_err(|err| invalid(err.to_string()))?;
    if used != bytes.len() {
        return Err(invalid("trailing bytes after record NBT"));
    }
    Ok(tag)
}

/// Write vanilla NBT, for a proto chunk or a record from entities or POI.
pub fn encode_tag(tag: &NamedTag, codec: Codec) -> io::Result<Vec<u8>> {
    let bytes = nbt::write_named(tag, nbt_limits()).map_err(|err| invalid(err.to_string()))?;
    frame_nbt(codec, &bytes)
}

/// A vanilla entity-region tag in the same frame as [`encode_tag`].
#[cfg(feature = "chunk")]
pub fn encode_entity_tag(tag: &NamedTag, codec: Codec) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    horizon_client_lib::entity_nbt::write_entity_chunk_into(tag, nbt_limits(), &mut bytes)
        .map_err(|err| invalid(err.to_string()))?;
    frame_nbt(codec, &bytes)
}

#[cfg(feature = "chunk")]
pub fn encode_entity_tag_with_data(
    tag: &NamedTag,
    data: &horizon_client_lib::entity_nbt::EntityData,
    codec: Codec,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    horizon_client_lib::entity_nbt::write_entity_chunk_with_data(
        tag,
        data,
        nbt_limits(),
        &mut bytes,
    )
    .map_err(|err| invalid(err.to_string()))?;
    frame_nbt(codec, &bytes)
}

#[cfg(feature = "chunk")]
pub fn read_entity_tag(
    record: &[u8],
    data: &mut horizon_client_lib::entity_nbt::EntityData,
) -> io::Result<NamedTag> {
    use horizon_client_lib::entity_nbt::{CUSTOM_DATA_NAME, EntityData};
    read_nbt_with(record, |bytes| {
        let (tag, order, used) =
            nbt::read_named_with_field_order(bytes, nbt_limits(), CUSTOM_DATA_NAME)
                .map_err(|err| invalid(err.to_string()))?;
        if used != bytes.len() {
            return Err(invalid("trailing bytes after record NBT"));
        }
        *data = EntityData::capture(&tag.tag, &order);
        Ok(tag)
    })
}

fn frame_nbt(codec: Codec, bytes: &[u8]) -> io::Result<Vec<u8>> {
    let format = match codec {
        Codec::None => NBT_NONE,
        Codec::Lz4 => NBT_LZ4,
        Codec::Zstd { .. } => NBT_ZSTD,
    };
    codec.frame(format, bytes)
}

/// Read a full record's tag without a delta. See [`read_tag_with_delta`].
pub fn read_tag(record: &[u8]) -> io::Result<NamedTag> {
    read_tag_with_delta(record, None)
}

/// The NBT for `Backend::read_tag`. Native pairs return the matching delta's rest NBT
/// or the base's rest if the delta is absent or stale. A vanilla NBT base returns its
/// entire tag and has no matching delta. No registry is needed.
pub fn read_tag_with_delta(base: &[u8], delta: Option<&[u8]>) -> io::Result<NamedTag> {
    match base.first() {
        Some(&NATIVE_NONE | &NATIVE_LZ4 | &NATIVE_ZSTD) => {
            let base = native_payload(base)?;
            let delta = delta.map(native_payload).transpose()?;
            rest::rest(&base, delta.as_deref())
        }
        _ => read_nbt_record(base),
    }
}

/// Like [`read_tag_with_delta`], and also verifies that the native header coordinates (when
/// native) and the NBT `xPos`/`zPos` integer tags match `(x, z)`.
pub fn read_tag_for_position(
    base: &[u8],
    delta: Option<&[u8]>,
    x: i32,
    z: i32,
) -> io::Result<NamedTag> {
    match base.first() {
        Some(&NATIVE_NONE | &NATIVE_LZ4 | &NATIVE_ZSTD) => {
            let base = native_payload(base)?;
            let delta = delta.map(native_payload).transpose()?;
            rest::rest_at(&base, delta.as_deref(), Some((x, z)))
        }
        _ => {
            let tag = read_nbt_record(base)?;
            if tag.tag.get("xPos") != Some(&horizon_core::nbt::Tag::Int(x))
                || tag.tag.get("zPos") != Some(&horizon_core::nbt::Tag::Int(z))
            {
                return Err(invalid("chunk NBT disagrees with the chunk position"));
            }
            Ok(tag)
        }
    }
}

fn read_nbt_record(record: &[u8]) -> io::Result<NamedTag> {
    read_nbt_with(record, parse_nbt)
}

fn read_nbt_with(
    record: &[u8],
    decode: impl FnOnce(&[u8]) -> io::Result<NamedTag>,
) -> io::Result<NamedTag> {
    match checked_frame(record)?.split_first() {
        Some((&NBT_NONE, bytes)) => decode(bytes),
        Some((&NBT_LZ4, bytes)) => decode(&inflate_lz4(bytes)?),
        Some((&NBT_ZSTD, bytes)) => decode(&inflate_zstd(bytes)?),
        _ => Err(invalid("unknown NBT chunk format")),
    }
}

fn checked_frame(record: &[u8]) -> io::Result<&[u8]> {
    let (frame, checksum) = bounded(record)?
        .split_last_chunk::<8>()
        .ok_or_else(|| invalid("missing chunk record checksum"))?;
    if xxh3_64(frame) != u64::from_le_bytes(*checksum) {
        return Err(invalid("chunk record checksum mismatch"));
    }
    Ok(frame)
}

fn native_payload(record: &[u8]) -> io::Result<Cow<'_, [u8]>> {
    match checked_frame(record)?.split_first() {
        Some((&NATIVE_NONE, bytes)) => Ok(Cow::Borrowed(bytes)),
        Some((&NATIVE_LZ4, bytes)) => Ok(Cow::Owned(inflate_lz4(bytes)?)),
        Some((&NATIVE_ZSTD, bytes)) => Ok(Cow::Owned(inflate_zstd(bytes)?)),
        _ => Err(invalid("unknown native chunk format")),
    }
}

#[cfg(all(test, feature = "chunk"))]
mod tests;
