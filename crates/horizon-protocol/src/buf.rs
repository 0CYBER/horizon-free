//! Byte buffers with vanilla's primitive encodings (FriendlyByteBuf, VarInt,
//! VarLong, ByteBufCodecs) and the `Codec` building blocks packets are
//! composed from, mirroring `StreamCodec.composite`.
use crate::{Error, Result};
use horizon_core::{identifier::Identifier, nbt, nbt::Tag};
use std::marker::PhantomData;

/// Vanilla's default NBT quota for network tags (NbtAccounter.defaultQuota), in accounted
/// (`NbtAccounter.accountBytes`) bytes, not encoded ones.
pub const NBT_QUOTA: usize = nbt::NETWORK_NBT_QUOTA as usize;
/// The most tags one network NBT value can hold within [`NBT_QUOTA`], using
/// vanilla's minimum eight-byte per-tag heap charge.
pub const NBT_MAX_TAGS: usize = nbt::Limits::network().max_nodes;

/// Whether a peer can read `tag` as network NBT: written within the network byte cap, then read
/// back as the receiver reads it ([`Nbt`], under `NbtAccounter.defaultQuota`).
pub fn check_network_nbt(tag: &Tag) -> Result<()> {
    let limits = nbt::Limits {
        max_bytes: nbt::Limits::network().max_bytes,
        ..nbt::Limits::default()
    };
    let bytes = nbt::write_network(tag, limits).map_err(|e| Error::new(format!("NBT: {e}")))?;
    Reader::new(&bytes).nbt().map(drop)
}

/// How an NBT read error's text starts ([`Reader::nbt_read`]).
pub const NBT_ERROR: &str = "NBT: ";

/// Network NBT past this many bytes is reported when written (three quarters of [`NBT_QUOTA`]):
/// vanilla writes it anyway and its reader, ours too, refuses a value past the quota, which
/// ends the connection with no word of what was in it.
pub const NBT_REPORT_BYTES: usize = NBT_QUOTA / 4 * 3;

/// [`Writer::nbt`] wrote `tag` in `bytes` (past [`NBT_REPORT_BYTES`]): log its largest parts
/// now, and keep its size on the writer for the packet's own report. The sizes live on the
/// writer, not a thread-local, so a value written through a bare `Writer` (an adapter body,
/// say) is dropped with that writer instead of being attributed to the next packet encoded
/// on this thread.
#[cold]
fn note_large_nbt(tag: &Tag, bytes: usize, sizes: &mut Vec<usize>) {
    let parts = nbt::largest_parts(tag, 5)
        .into_iter()
        .map(|(path, size)| format!("{path} {size} B"))
        .collect::<Vec<_>>()
        .join(", ");
    let verdict = if bytes > NBT_QUOTA {
        "past the 2 MiB a client reads"
    } else {
        "near the 2 MiB a client reads"
    };
    log::warn!("network NBT of {bytes} bytes written, {verdict}; largest parts: {parts}");
    if sizes.len() >= 16 {
        sizes.remove(0);
    }
    sizes.push(bytes);
}

/// A packet body of `len` bytes was encoded: name the packet of any large NBT values
/// written through its writer (`sizes`). The verdict is size-dependent: a value near the
/// quota is not one a client refuses.
#[cold]
pub fn report_large_nbt(ids: &str, variant: &str, len: usize, sizes: &[usize]) {
    if sizes.is_empty() {
        return;
    }
    let packet = packet_label(ids, variant);
    let verdict = if sizes.iter().any(|&size| size > NBT_QUOTA) {
        format!("a client refuses a value past {NBT_QUOTA}")
    } else {
        format!("near the {NBT_QUOTA} a client reads")
    };
    log::warn!("packet '{packet}' ({len} bytes) carries network NBT of {sizes:?} bytes: {verdict}");
}

/// `configuration/clientbound/RegistryData` for a packet enum's ids path
/// (`crate::ids::configuration::clientbound`) and variant.
pub(crate) fn packet_label(ids: &str, variant: &str) -> String {
    let path: Vec<&str> = ids.split("::").map(str::trim).collect();
    let mut label = path[path.len().saturating_sub(2)..].join("/");
    label.push('/');
    label.push_str(variant);
    label
}

/// The most retained heap one decoded packet may own: the incoming byte budget both the
/// client's play queue and the integrated server's event queue charge a packet against
/// (`owned_heap_bytes()` plus its inline size). A packet decoding to more could never be
/// queued, so [`Reader`] refuses it while decoding, before allocating past it.
pub const MAX_PACKET_HEAP: usize = 96 << 20;

/// A cursor over a received packet body.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    payload_codecs: Option<&'a crate::packets::custom_payload::PayloadCodecs>,
    /// What is left of [`MAX_PACKET_HEAP`] for the values decoded so far.
    heap_left: usize,
}
impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            payload_codecs: None,
            heap_left: MAX_PACKET_HEAP,
        }
    }
    /// Read using this connection's frozen custom-payload codecs.
    pub fn with_payload_codecs(
        data: &'a [u8],
        codecs: &'a crate::packets::custom_payload::PayloadCodecs,
    ) -> Self {
        Self {
            data,
            pos: 0,
            payload_codecs: Some(codecs),
            heap_left: MAX_PACKET_HEAP,
        }
    }
    pub(crate) fn payload_codecs(&self) -> Option<&crate::packets::custom_payload::PayloadCodecs> {
        self.payload_codecs
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn position(&self) -> usize {
        self.pos
    }
    /// The bytes read since `start` (a `position()`).
    pub fn since(&self, start: usize) -> &'a [u8] {
        &self.data[start.min(self.pos)..self.pos]
    }
    pub fn rest(&mut self) -> &'a [u8] {
        let rest = &self.data[self.pos..];
        self.pos = self.data.len();
        rest
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(Error::new(format!(
                "needed {n} bytes, {} left",
                self.remaining()
            )));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into().expect("length checked"))
    }
    /// Read one byte for the variable-width primitive codecs.
    ///
    /// `u8` goes through the fixed-width array path, which is useful for the
    /// public primitive API but needlessly builds a one-byte slice for every
    /// group in a VarInt. Keeping this tiny cursor operation separate lets
    /// the hot codecs do one bounds check and one cursor increment per byte.
    #[inline]
    fn next_byte(&mut self) -> Result<u8> {
        let Some(&byte) = self.data.get(self.pos) else {
            return Err(Error::new(format!(
                "needed 1 bytes, {} left",
                self.remaining()
            )));
        };
        self.pos += 1;
        Ok(byte)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }
    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.array()?))
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.array()?))
    }
    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.array()?))
    }
    /// VarInt.read: at most five 7-bit groups, least significant first.
    pub fn varint(&mut self) -> Result<i32> {
        // Packet ids and counts are overwhelmingly one byte. Handle that
        // shape directly, then use the same cursor operation for the less
        // common continuation groups.
        let first = self.next_byte()?;
        if first & 0x80 == 0 {
            return Ok(i32::from(first));
        }
        let mut value = u32::from(first & 0x7F);
        for i in 1..5 {
            let b = self.next_byte()?;
            value |= u32::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(Error::new("VarInt too big"))
    }
    /// VarLong.read: at most ten 7-bit groups.
    pub fn varlong(&mut self) -> Result<i64> {
        let first = self.next_byte()?;
        if first & 0x80 == 0 {
            return Ok(i64::from(first));
        }
        let mut value = u64::from(first & 0x7F);
        for i in 1..10 {
            let b = self.next_byte()?;
            value |= u64::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i64);
            }
        }
        Err(Error::new("VarLong too big"))
    }
    /// A VarInt count that must fit in what is left (ByteBufCodecs.readCount).
    pub fn count(&mut self, max: usize) -> Result<usize> {
        let n = self.varint()?;
        let n = usize::try_from(n).map_err(|_| Error::new(format!("negative count {n}")))?;
        if n > max {
            return Err(Error::new(format!(
                "{n} elements is more than allowed {max}"
            )));
        }
        Ok(n)
    }
    /// Charge `bytes` of decoded heap against [`MAX_PACKET_HEAP`]. Decoders call it before
    /// allocating, so a small compressed packet cannot expand into more than the budget.
    pub fn charge(&mut self, bytes: usize) -> Result<()> {
        match self.heap_left.checked_sub(bytes) {
            Some(left) => {
                self.heap_left = left;
                Ok(())
            }
            None => Err(Error::new(format!(
                "packet decodes to more than {MAX_PACKET_HEAP} bytes"
            ))),
        }
    }
    /// [`Self::count`] for a collection of `T`, charging its element storage up front.
    pub fn count_of<T>(&mut self, max: usize) -> Result<usize> {
        let n = self.count(max)?;
        self.charge(n.saturating_mul(size_of::<T>()))?;
        Ok(n)
    }
    /// An empty Vec for `n` counted elements, their storage charged up front: for decoders
    /// that push elements themselves (calling [`Self::grow_charged`] before each push, so
    /// the capacity never passes the charge).
    pub fn vec_for<T>(&mut self, n: usize) -> Result<Vec<T>> {
        self.charge(n.saturating_mul(size_of::<T>()))?;
        Ok(Vec::with_capacity(self.initial_capacity(n)))
    }
    /// Grow `out` towards the `n` elements it was charged for, as they arrive: a `push`
    /// after [`Self::vec_for`] (or a `count_of` charge) would otherwise double the capacity
    /// past the charge (a Vec that ends at 65 elements holds 128), so the retained heap
    /// could reach twice the accounted bytes. Growing only as elements are read keeps a
    /// truncated packet from reserving for its whole claim, like [`Self::collect`] does.
    /// Call it before each `push` into a counted Vec.
    pub fn grow_charged<T>(out: &mut Vec<T>, n: usize) {
        if out.len() == out.capacity() && out.len() < n {
            out.reserve_exact(out.len().min(n - out.len()));
        }
    }
    /// A counted collection (ByteBufCodecs.collection): at most `max` elements, charged
    /// up front, grown as elements arrive but never past the count.
    pub fn collect<T>(
        &mut self,
        max: usize,
        mut read: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let n = self.count(max)?;
        // Not `(0..n).map(..).collect()`: that reserves for all `n` up front.
        let mut out = self.vec_for(n)?;
        for _ in 0..n {
            Self::grow_charged(&mut out, n);
            out.push(read(self)?);
        }
        Ok(out)
    }
    /// Read the next `len` bytes with their own reader, as `Reader::new` would, but still
    /// within this packet's heap budget (a length-prefixed field, e.g. a delimited component).
    pub fn within<T>(
        &mut self,
        len: usize,
        read: impl FnOnce(&mut Reader<'a>) -> Result<T>,
    ) -> Result<T> {
        let mut inner = Reader::new(self.bytes(len)?);
        inner.heap_left = self.heap_left;
        let out = read(&mut inner);
        self.heap_left = inner.heap_left;
        out
    }
    /// [`Self::within`] for bytes already taken from this reader (a component that was
    /// skipped once to find its extent, then read again from the slice): the sub-reader
    /// still charges this packet's remaining budget, and what it charges is kept.
    pub fn within_slice<T>(
        &mut self,
        bytes: &'a [u8],
        read: impl FnOnce(&mut Reader<'a>) -> Result<T>,
    ) -> Result<T> {
        let mut inner = Reader::new(bytes);
        inner.heap_left = self.heap_left;
        inner.payload_codecs = self.payload_codecs;
        let out = read(&mut inner);
        self.heap_left = inner.heap_left;
        out
    }
    /// The capacity to reserve up front for a Vec that will hold `n` elements
    /// read from the wire: at most 64, however large the claimed count is.
    /// A truncated packet can claim many elements while holding almost none
    /// of them, so reserving for all `n` would allocate far beyond the bytes
    /// received (and repeatably so, one packet at a time). The Vec grows as
    /// elements are actually read and validated, which costs at most a few
    /// doublings for a legitimately long list.
    pub fn initial_capacity(&self, n: usize) -> usize {
        n.min(64)
    }
    /// Utf8String.read: VarInt byte length, UTF-8, at most `max` chars of Java's
    /// String (UTF-16 units: a character outside the BMP counts twice).
    pub fn string(&mut self, max: usize) -> Result<String> {
        let len = self.count(max.saturating_mul(3))?;
        let s = java_utf8(self.bytes(len)?);
        if s.encode_utf16().count() > max {
            return Err(Error::new(format!("string longer than {max} chars")));
        }
        self.charge(s.capacity())?;
        Ok(s)
    }
    pub fn byte_array(&mut self, max: usize) -> Result<Vec<u8>> {
        let len = self.count_of::<u8>(max)?;
        Ok(self.bytes(len)?.to_vec())
    }
    pub fn uuid(&mut self) -> Result<u128> {
        Ok(u128::from_be_bytes(self.array()?))
    }
    /// A network NBT tag (NbtIo.readAnyTag without a root name); `End` means none. Read under
    /// `NbtAccounter.defaultQuota()` (`ByteBufCodecs.TAG`, `FriendlyByteBuf.readNbt`).
    pub fn nbt(&mut self) -> Result<Tag> {
        self.nbt_accounted(nbt::Limits::network(), nbt::NETWORK_NBT_QUOTA)
    }
    /// A trusted network NBT tag: vanilla's `unlimitedHeap` codecs
    /// (`ByteBufCodecs.TRUSTED_TAG`/`TRUSTED_COMPOUND_TAG`,
    /// `ComponentSerialization.TRUSTED_*`, `Dialog` trusted codecs). Depth
    /// stays 512 and the packet heap charge every NBT read makes still
    /// bounds the decoded value; everything else is bounded only by the
    /// bytes actually received.
    pub fn nbt_trusted(&mut self) -> Result<Tag> {
        self.nbt_within(nbt::Limits::network_trusted())
    }
    /// [`Self::nbt`] within `limits` and no heap quota, for a codec whose writer uses the same
    /// limits.
    pub fn nbt_within(&mut self, limits: nbt::Limits) -> Result<Tag> {
        self.nbt_read(limits, None)
    }
    /// [`Self::nbt`] within `limits` and a heap quota of `quota` accounted bytes
    /// (`FriendlyByteBuf.readNbt(input, new NbtAccounter(quota, ..))`).
    pub fn nbt_accounted(&mut self, limits: nbt::Limits, quota: u64) -> Result<Tag> {
        self.nbt_read(limits, Some(quota))
    }
    fn nbt_read(&mut self, limits: nbt::Limits, quota: Option<u64>) -> Result<Tag> {
        let bytes = &self.data[self.pos..];
        let (tag, used) = match quota {
            Some(quota) => nbt::read_network_accounted(bytes, limits, quota),
            None => nbt::read_network(bytes, limits),
        }
        .map_err(|e| {
            let path = nbt::path_at(bytes, e.offset);
            Error::new(format!("{NBT_ERROR}{e} (reading {path})"))
        })?;
        // One tag is bounded by its limits; this keeps a list of them within the packet's.
        self.charge(crate::retained::OwnedHeap::owned_heap_bytes(&tag))?;
        self.pos += used;
        Ok(tag)
    }
    pub fn long_array(&mut self) -> Result<Vec<i64>> {
        self.collect(self.remaining() / 8, Self::i64)
    }
    pub fn fixed_longs(&mut self, n: usize) -> Result<Vec<i64>> {
        if self.remaining() / 8 < n {
            return Err(Error::new("fixed long array past the end"));
        }
        self.charge(n * 8)?;
        (0..n).map(|_| self.i64()).collect()
    }
}

/// Java's UTF-8 replacement decoder, as used by Utf8String.read and by a reader
/// opened on a UTF-8 file (Guava's `Files.newReader`). Most malformed
/// sequences have Rust's maximal-subpart grouping, but Java consumes an encoded
/// surrogate (including its truncated two-byte prefix) as one replacement.
pub fn java_utf8(mut bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len());
    loop {
        match std::str::from_utf8(bytes) {
            Ok(valid) => {
                output.push_str(valid);
                return output;
            }
            Err(error) => {
                let (valid, rest) = bytes.split_at(error.valid_up_to());
                output.push_str(std::str::from_utf8(valid).expect("validated UTF-8 prefix"));
                bytes = rest;
                let surrogate = bytes[0] == 0xed
                    && bytes
                        .get(1)
                        .is_some_and(|byte| (0xa0..=0xbf).contains(byte));
                let consumed = if surrogate {
                    if bytes.get(2).is_some_and(|byte| byte & 0xc0 == 0x80) {
                        3
                    } else {
                        2
                    }
                } else {
                    error.error_len().unwrap_or(bytes.len())
                };
                output.push('\u{fffd}');
                bytes = &bytes[consumed..];
            }
        }
    }
}

/// An outgoing packet body.
#[derive(Default)]
pub struct Writer {
    pub data: Vec<u8>,
    /// Bytes of the large NBT values [`Writer::nbt`] wrote into this body, for
    /// [`report_large_nbt`] to name their packet. Scoped to the writer so a bare
    /// writer's values are never attributed to a later packet.
    pub(crate) large_nbt: Vec<usize>,
}
impl Writer {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn u8(&mut self, v: u8) {
        self.data.push(v);
    }
    pub fn i8(&mut self, v: i8) {
        self.data.push(v as u8);
    }
    pub fn bool(&mut self, v: bool) {
        self.data.push(u8::from(v));
    }
    pub fn i16(&mut self, v: i16) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn u16(&mut self, v: u16) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn i64(&mut self, v: i64) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn f64(&mut self, v: f64) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn varint(&mut self, v: i32) {
        write_varint(&mut self.data, v);
    }
    pub fn varlong(&mut self, v: i64) {
        let mut v = v as u64;
        loop {
            if v & !0x7F == 0 {
                self.data.push(v as u8);
                return;
            }
            self.data.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }
    pub fn string(&mut self, s: &str) {
        self.varint(s.len() as i32);
        self.data.extend_from_slice(s.as_bytes());
    }
    pub fn byte_array(&mut self, b: &[u8]) {
        self.varint(b.len() as i32);
        self.data.extend_from_slice(b);
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.data.extend_from_slice(b);
    }
    pub fn uuid(&mut self, v: u128) {
        self.data.extend_from_slice(&v.to_be_bytes());
    }
    pub fn nbt(&mut self, tag: &Tag) {
        // An unencodable tag is rolled back and sent as "no tag".
        let start = self.data.len();
        if nbt::write_network_into(tag, nbt::Limits::default(), &mut self.data).is_err() {
            self.data.push(0);
        }
        let written = self.data.len() - start;
        if written > NBT_REPORT_BYTES {
            note_large_nbt(tag, written, &mut self.large_nbt);
        }
    }
    pub fn long_array(&mut self, v: &[i64]) {
        self.varint(v.len() as i32);
        for &l in v {
            self.i64(l);
        }
    }
}
pub fn write_varint(out: &mut Vec<u8>, v: i32) {
    let mut v = v as u32;
    loop {
        if v & !0x7F == 0 {
            out.push(v as u8);
            return;
        }
        out.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
}
pub fn varint_size(v: i32) -> usize {
    let v = v as u32;
    (1..5).find(|i| v >> (7 * i) == 0).unwrap_or(5)
}

/// A wire encoding for values of type `T` (vanilla's StreamCodec).
pub trait Codec<T> {
    fn read(r: &mut Reader) -> Result<T>;
    fn write(v: &T, w: &mut Writer);
    /// Validate a value before allocating its encoded body.
    fn validate(_v: &T) -> Result<()> {
        Ok(())
    }
    /// Validate using this connection's frozen custom-payload codecs.
    fn validate_with_payload_codecs(
        v: &T,
        _codecs: &crate::packets::custom_payload::PayloadCodecs,
    ) -> Result<()> {
        Self::validate(v)
    }
}
macro_rules! primitive {
    ($name:ident, $ty:ty, $read:ident, $write:ident) => {
        pub struct $name;
        impl Codec<$ty> for $name {
            fn read(r: &mut Reader) -> Result<$ty> {
                r.$read()
            }
            fn write(v: &$ty, w: &mut Writer) {
                w.$write(*v)
            }
        }
    };
}
primitive!(Bool, bool, bool, bool);
primitive!(Byte, i8, i8, i8);
primitive!(UByte, u8, u8, u8);
primitive!(Short, i16, i16, i16);
primitive!(UShort, u16, u16, u16);
primitive!(Int, i32, i32, i32);
primitive!(Long, i64, i64, i64);
primitive!(Float, f32, f32, f32);
primitive!(Double, f64, f64, f64);
primitive!(VarInt, i32, varint, varint);
primitive!(VarLong, i64, varlong, varlong);
primitive!(Uuid, u128, uuid, uuid);

/// ByteBufCodecs.STRING_UTF8 (32767 chars).
pub struct Str;
impl Codec<String> for Str {
    fn read(r: &mut Reader) -> Result<String> {
        r.string(32767)
    }
    fn write(v: &String, w: &mut Writer) {
        w.string(v)
    }
}
/// A string with a smaller vanilla limit, e.g. player names (16).
pub struct StrN<const N: usize>;
impl<const N: usize> Codec<String> for StrN<N> {
    fn read(r: &mut Reader) -> Result<String> {
        r.string(N)
    }
    fn write(v: &String, w: &mut Writer) {
        w.string(v)
    }
}
/// Identifier.STREAM_CODEC: a validated resource location, with the default namespace.
pub struct Ident;
impl Codec<String> for Ident {
    fn read(r: &mut Reader) -> Result<String> {
        let value = r.string(32767)?;
        // A namespaced identifier (what vanilla writes) goes back as read.
        let qualified = value.find(':').is_some_and(|i| i > 0);
        let (namespace, path) = value.split_once(':').unwrap_or(("", &value));
        let namespace = if namespace.is_empty() {
            "minecraft"
        } else {
            namespace
        };
        if !namespace
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-".contains(&c))
            || !path
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"/_.-".contains(&c))
        {
            return Err(Error::new("invalid resource identifier"));
        }
        if qualified {
            return Ok(value);
        }
        let value = format!("{namespace}:{path}");
        r.charge(value.capacity())?;
        Ok(value)
    }
    fn write(v: &String, w: &mut Writer) {
        w.string(v)
    }
}
/// `Identifier.STREAM_CODEC` for packets that keep the parsed resource key.
impl Codec<Identifier> for Identifier {
    fn read(r: &mut Reader) -> Result<Self> {
        // Valid identifiers are ASCII: one byte per UTF-16 unit. Borrow the
        // packet text so only the retained identifier is allocated and charged.
        let len = r.count(32767)?;
        let id = std::str::from_utf8(r.bytes(len)?)
            .ok()
            .and_then(|text| Self::parse(text).ok())
            .ok_or_else(|| Error::new("invalid resource identifier"))?;
        r.charge(id.heap_bytes())?;
        Ok(id)
    }
    fn write(v: &Self, w: &mut Writer) {
        let ns = v.namespace();
        let path = v.path();
        w.varint((ns.len() + 1 + path.len()) as i32);
        w.bytes(ns.as_bytes());
        w.u8(b':');
        w.bytes(path.as_bytes());
    }
}
/// VarInt-prefixed bytes.
pub struct Bytes;
impl Codec<Vec<u8>> for Bytes {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        r.byte_array(r.remaining())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.byte_array(v)
    }
}
/// ByteBufCodecs.byteArray(N): VarInt-prefixed bytes, at most N.
pub struct BytesN<const N: usize>;
impl<const N: usize> Codec<Vec<u8>> for BytesN<N> {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        r.byte_array(N)
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.byte_array(v)
    }
}
/// Everything left in the packet (custom payloads).
pub struct Rest;
impl Codec<Vec<u8>> for Rest {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        Ok(r.rest().to_vec())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.bytes(v)
    }
}
/// Everything left in the packet, at most N bytes: vanilla's unknown login query payloads
/// (`readableBytes()` outside `0..=N` throws "Payload may not be larger than N bytes").
pub struct RestN<const N: usize>;
impl<const N: usize> Codec<Vec<u8>> for RestN<N> {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        if r.remaining() > N {
            return Err(Error::new(format!(
                "Payload may not be larger than {N} bytes"
            )));
        }
        Ok(r.rest().to_vec())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.bytes(v)
    }
}
/// Any network NBT tag (`Tag::End` when absent).
pub struct Nbt;
impl Codec<Tag> for Nbt {
    fn read(r: &mut Reader) -> Result<Tag> {
        r.nbt()
    }
    fn write(v: &Tag, w: &mut Writer) {
        w.nbt(v)
    }
}
/// A trusted network NBT tag (`ByteBufCodecs.TRUSTED_TAG`): read under
/// [`nbt::Limits::network_trusted`]; written exactly like [`Nbt`].
pub struct TrustedNbt;
impl Codec<Tag> for TrustedNbt {
    fn read(r: &mut Reader) -> Result<Tag> {
        r.nbt_trusted()
    }
    fn write(v: &Tag, w: &mut Writer) {
        w.nbt(v)
    }
}
/// ByteBufCodecs.LONG_ARRAY.
pub struct Longs;
impl Codec<Vec<i64>> for Longs {
    fn read(r: &mut Reader) -> Result<Vec<i64>> {
        r.long_array()
    }
    fn write(v: &Vec<i64>, w: &mut Writer) {
        w.long_array(v)
    }
}
/// ByteBufCodecs.list(): VarInt count then elements.
pub struct List<C>(PhantomData<C>);
impl<T, C: Codec<T>> Codec<Vec<T>> for List<C> {
    fn read(r: &mut Reader) -> Result<Vec<T>> {
        r.collect(r.remaining(), C::read)
    }
    fn write(v: &Vec<T>, w: &mut Writer) {
        w.varint(v.len() as i32);
        for e in v {
            C::write(e, w);
        }
    }
    fn validate(v: &Vec<T>) -> Result<()> {
        for e in v {
            C::validate(e)?;
        }
        Ok(())
    }
}
/// ByteBufCodecs.list(N): as [`List`], at most N elements.
pub struct ListN<C, const N: usize>(PhantomData<C>);
impl<T, C: Codec<T>, const N: usize> Codec<Vec<T>> for ListN<C, N> {
    fn read(r: &mut Reader) -> Result<Vec<T>> {
        r.collect(N, C::read)
    }
    fn write(v: &Vec<T>, w: &mut Writer) {
        List::<C>::write(v, w)
    }
    fn validate(v: &Vec<T>) -> Result<()> {
        if v.len() > N {
            return Err(Error::new(format!(
                "{} elements is more than allowed {N}",
                v.len()
            )));
        }
        List::<C>::validate(v)
    }
}
/// ByteBufCodecs.optional(): a boolean presence flag.
pub struct Opt<C>(PhantomData<C>);
impl<T, C: Codec<T>> Codec<Option<T>> for Opt<C> {
    fn read(r: &mut Reader) -> Result<Option<T>> {
        if r.bool()? {
            Ok(Some(C::read(r)?))
        } else {
            Ok(None)
        }
    }
    fn write(v: &Option<T>, w: &mut Writer) {
        w.bool(v.is_some());
        if let Some(v) = v {
            C::write(v, w);
        }
    }
    fn validate(v: &Option<T>) -> Result<()> {
        if let Some(v) = v {
            C::validate(v)?;
        }
        Ok(())
    }
}
/// ByteBufCodecs.OPTIONAL_VAR_INT: 0 = empty, otherwise value + 1.
pub struct OptVarInt;
impl Codec<Option<i32>> for OptVarInt {
    fn read(r: &mut Reader) -> Result<Option<i32>> {
        let v = r.varint()?;
        Ok(if v == 0 {
            None
        } else {
            Some(v.wrapping_sub(1))
        })
    }
    fn write(v: &Option<i32>, w: &mut Writer) {
        w.varint(v.map_or(0, |v| v.wrapping_add(1)))
    }
}
/// Vec3i.STREAM_CODEC: three var ints.
pub struct VarVec3i;
impl Codec<[i32; 3]> for VarVec3i {
    fn read(r: &mut Reader) -> Result<[i32; 3]> {
        Ok([r.varint()?, r.varint()?, r.varint()?])
    }
    fn write(v: &[i32; 3], w: &mut Writer) {
        for n in v {
            w.varint(*n);
        }
    }
}
/// Vec3.STREAM_CODEC: three doubles.
pub struct Vec3d;
impl Codec<[f64; 3]> for Vec3d {
    fn read(r: &mut Reader) -> Result<[f64; 3]> {
        Ok([r.f64()?, r.f64()?, r.f64()?])
    }
    fn write(v: &[f64; 3], w: &mut Writer) {
        for c in v {
            w.f64(*c);
        }
    }
}
/// BlockPos.STREAM_CODEC: x (26 bits), z (26 bits), y (12 bits) in one long.
pub struct Pos;
impl Codec<[i32; 3]> for Pos {
    fn read(r: &mut Reader) -> Result<[i32; 3]> {
        Ok(unpack_block_pos(r.i64()?))
    }
    fn write(v: &[i32; 3], w: &mut Writer) {
        w.i64(pack_block_pos(*v))
    }
}
pub fn pack_block_pos(p: [i32; 3]) -> i64 {
    ((i64::from(p[0]) & 0x3FF_FFFF) << 38)
        | ((i64::from(p[2]) & 0x3FF_FFFF) << 12)
        | (i64::from(p[1]) & 0xFFF)
}
pub fn unpack_block_pos(v: i64) -> [i32; 3] {
    [
        (v >> 38) as i32,
        (v << 52 >> 52) as i32,
        (v << 26 >> 38) as i32,
    ]
}
/// ChunkPos packed as x in the low and z in the high 32 bits.
pub struct ChunkPos;
impl Codec<[i32; 2]> for ChunkPos {
    fn read(r: &mut Reader) -> Result<[i32; 2]> {
        let v = r.i64()?;
        Ok([v as i32, (v >> 32) as i32])
    }
    fn write(v: &[i32; 2], w: &mut Writer) {
        w.i64((i64::from(v[0]) & 0xFFFF_FFFF) | (i64::from(v[1]) << 32))
    }
}
/// SectionPos: x (22 bits), z (22 bits), y (20 bits).
pub struct SectionPos;
impl Codec<[i32; 3]> for SectionPos {
    fn read(r: &mut Reader) -> Result<[i32; 3]> {
        let v = r.i64()?;
        Ok([
            (v >> 42) as i32,
            (v << 44 >> 44) as i32,
            (v << 22 >> 42) as i32,
        ])
    }
    fn write(v: &[i32; 3], w: &mut Writer) {
        w.i64(
            ((i64::from(v[0]) & 0x3F_FFFF) << 42)
                | ((i64::from(v[2]) & 0x3F_FFFF) << 20)
                | (i64::from(v[1]) & 0xF_FFFF),
        )
    }
}
/// ByteBufCodecs.BIT_SET: java.util.BitSet as a VarInt-prefixed byte array.
pub struct BitSet;
impl Codec<Vec<u8>> for BitSet {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        r.byte_array(r.remaining())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        // BitSet.toByteArray drops trailing zero bytes.
        let len = v.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        w.byte_array(&v[..len])
    }
}
pub fn bit(set: &[u8], i: usize) -> bool {
    set.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 != 0)
}
pub fn set_bit(set: &mut Vec<u8>, i: usize) {
    if set.len() <= i / 8 {
        set.resize(i / 8 + 1, 0);
    }
    set[i / 8] |= 1 << (i % 8);
}
/// LpVec3: a low-precision velocity (Vec3.LP_STREAM_CODEC).
pub struct LpVec3;
impl LpVec3 {
    fn unpack(v: u64) -> f64 {
        ((v & 32767) as f64).min(32766.0) * 2.0 / 32766.0 - 1.0
    }
    fn pack(v: f64) -> u64 {
        ((v * 0.5 + 0.5) * 32766.0).round() as u64
    }
    /// `v` as a reader decodes it after it was written.
    pub fn quantize(v: [f64; 3]) -> [f64; 3] {
        let mut w = Writer::new();
        Self::write(&v, &mut w);
        Self::read(&mut Reader::new(&w.data)).unwrap_or([0.0; 3])
    }
    fn sanitize(v: f64) -> f64 {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(-1.717_986_918_3e10, 1.717_986_918_3e10)
        }
    }
}
impl Codec<[f64; 3]> for LpVec3 {
    fn read(r: &mut Reader) -> Result<[f64; 3]> {
        let lowest = u64::from(r.u8()?);
        if lowest == 0 {
            return Ok([0.0; 3]);
        }
        let middle = u64::from(r.u8()?);
        let highest = u64::from(r.u32()?);
        let buffer = highest << 16 | middle << 8 | lowest;
        let mut scale = lowest & 3;
        if lowest & 4 == 4 {
            scale |= (u64::from(r.varint()? as u32)) << 2;
        }
        let s = scale as f64;
        Ok([
            Self::unpack(buffer >> 3) * s,
            Self::unpack(buffer >> 18) * s,
            Self::unpack(buffer >> 33) * s,
        ])
    }
    fn write(v: &[f64; 3], w: &mut Writer) {
        let [x, y, z] = v.map(Self::sanitize);
        let length = x.abs().max(y.abs()).max(z.abs());
        if length < 3.051_944_088_384_301e-5 {
            w.u8(0);
            return;
        }
        let scale = length.ceil() as u64;
        let partial = scale & 3 != scale;
        let markers = if partial { scale & 3 | 4 } else { scale };
        let s = scale as f64;
        let buffer =
            markers | Self::pack(x / s) << 3 | Self::pack(y / s) << 18 | Self::pack(z / s) << 33;
        w.u8(buffer as u8);
        w.u8((buffer >> 8) as u8);
        w.i32((buffer >> 16) as i32);
        if partial {
            w.varint((scale >> 2) as i32);
        }
    }
}
/// A degree angle sent as a byte (Mth.packDegrees / unpackDegrees).
pub fn pack_degrees(deg: f32) -> i8 {
    (deg * 256.0 / 360.0).floor() as i32 as i8
}
pub fn unpack_degrees(b: i8) -> f32 {
    f32::from(b) * 360.0 / 256.0
}

/// Define a packet struct and its codec from (field: type => codec) triples,
/// like vanilla's `StreamCodec.composite`.
#[macro_export]
macro_rules! packet {
    ($(#[$meta:meta])* $name:ident { $($field:ident : $ty:ty => $codec:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name {
            $(pub $field: $ty),*
        }
        impl $crate::retained::OwnedHeap for $name {
            fn owned_heap_bytes(&self) -> usize { 0usize $(.saturating_add($crate::retained::OwnedHeap::owned_heap_bytes(&self.$field)))* }
        }
        impl $crate::buf::Codec<$name> for $name {
            #[allow(unused_variables)]
            fn read(r: &mut $crate::buf::Reader) -> $crate::Result<$name> {
                Ok($name { $($field: <$codec as $crate::buf::Codec<$ty>>::read(r)?),* })
            }
            #[allow(unused_variables)]
            fn write(v: &$name, w: &mut $crate::buf::Writer) {
                $(<$codec as $crate::buf::Codec<$ty>>::write(&v.$field, w);)*
            }
            #[allow(unused_variables)]
            fn validate(v: &$name) -> $crate::Result<()> {
                $(<$codec as $crate::buf::Codec<$ty>>::validate(&v.$field)?;)*
                Ok(())
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_optional_var_int_wraps_as_java_does() {
        let mut w = Writer::new();
        w.varint(i32::MIN);
        assert_eq!(
            OptVarInt::read(&mut Reader::new(&w.data)).unwrap(),
            Some(i32::MAX)
        );
        let mut w = Writer::new();
        OptVarInt::write(&Some(i32::MAX), &mut w);
        assert_eq!(Reader::new(&w.data).varint().unwrap(), i32::MIN);
    }

    #[test]
    fn a_capped_list_refuses_one_more() {
        let mut w = Writer::new();
        List::<VarInt>::write(&(0..17).collect(), &mut w);
        assert!(ListN::<VarInt, 16>::read(&mut Reader::new(&w.data)).is_err());
        let mut w = Writer::new();
        List::<VarInt>::write(&(0..16).collect(), &mut w);
        assert_eq!(
            ListN::<VarInt, 16>::read(&mut Reader::new(&w.data))
                .unwrap()
                .len(),
            16
        );
    }

    #[test]
    fn a_huge_count_on_a_truncated_list_is_refused_without_reserving_for_it() {
        // The reserve for a wire count is capped however large the claim is.
        assert_eq!(Reader::new(&[]).initial_capacity(usize::MAX), 64);
        assert_eq!(Reader::new(&[]).initial_capacity(3), 3);
        // The count fits what is left (more padding bytes than the claimed
        // count, so `count` accepts it), but the first element is cut
        // mid-VarInt -- every remaining byte has the continuation bit set, so
        // its length VarInt never terminates: refused at once when the bytes
        // run out, not after reserving for 10M Strings.
        let mut w = Writer::new();
        w.varint(10_000_000);
        w.data.resize(w.data.len() + 10_000_001, 0xff);
        assert!(List::<Str>::read(&mut Reader::new(&w.data)).is_err());
        // A list that really holds its elements still reads whole.
        let mut w = Writer::new();
        List::<Str>::write(&vec!["a".to_string(), "bb".to_string()], &mut w);
        assert_eq!(
            List::<Str>::read(&mut Reader::new(&w.data)).unwrap(),
            [String::from("a"), String::from("bb")]
        );
    }

    /// A network NBT root list of `n` empty compounds.
    fn empty_compounds(n: usize) -> Vec<u8> {
        let mut data = vec![9, 10];
        data.extend_from_slice(&(n as i32).to_be_bytes());
        data.resize(data.len() + n, 0);
        data
    }

    #[test]
    fn network_nbt_is_refused_past_vanillas_accounted_quota() {
        // NbtAccounter.defaultQuota (2,097,152): a list charges 36 plus 4 per element and an
        // empty compound 48, so n of them cost 36 + 52n. 40,329 cost 2,097,144 and vanilla reads
        // them; 40,330 cost 2,097,196 and vanilla refuses them, though they are only 40 KB.
        let fits = empty_compounds(40_329);
        let mut r = Reader::new(&fits);
        match r.nbt().unwrap() {
            Tag::List(values) => assert_eq!(values.len(), 40_329),
            other => panic!("{other:?}"),
        }
        assert_eq!(r.remaining(), 0);
        let refused = Reader::new(&empty_compounds(40_330))
            .nbt()
            .unwrap_err()
            .to_string();
        assert!(refused.contains("heap quota"), "{refused}");
    }

    #[test]
    fn network_nbt_quota_counts_string_chars_not_encoded_bytes() {
        // 40 strings of 21,845 CJK chars: 2,621,486 bytes on the wire (three per char), but
        // 36 + 40 * (4 + 36 + 2 * 21,845) = 1,749,236 accounted bytes, which vanilla reads.
        let mut bytes = vec![9, 8, 0, 0, 0, 40];
        for _ in 0..40 {
            bytes.extend_from_slice(&65_535u16.to_be_bytes());
            for _ in 0..21_845 {
                bytes.extend_from_slice("\u{4e2d}".as_bytes());
            }
        }
        assert_eq!(bytes.len(), 2_621_486);
        let mut r = Reader::new(&bytes);
        match r.nbt().unwrap() {
            Tag::List(values) => assert_eq!(values.len(), 40),
            other => panic!("{other:?}"),
        }
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn trusted_network_nbt_accepts_past_the_bounded_quota() {
        // Vanilla's trusted codecs (`unlimitedHeap`) accept a value past the
        // 2 MiB bounded quota; the bounded reader and codec refuse the same
        // bytes.
        let tag = Tag::ByteArray(vec![0; NBT_QUOTA + 1024]);
        let bytes = tag.to_network_bytes().unwrap();
        assert!(bytes.len() > NBT_QUOTA);
        assert!(Reader::new(&bytes).nbt().is_err());
        assert!(Nbt::read(&mut Reader::new(&bytes)).is_err());
        let mut r = Reader::new(&bytes);
        assert_eq!(r.nbt_trusted().unwrap(), tag);
        assert_eq!(r.remaining(), 0);
        assert_eq!(TrustedNbt::read(&mut Reader::new(&bytes)).unwrap(), tag);
        // Packet fields: the trusted block-entity-data packet round-trips the
        // value, while the bounded chunk block-entity tag refuses it.
        let packet = crate::packets::play::BlockEntityData {
            pos: [0, 0, 0],
            kind: 0,
            tag: tag.clone(),
        };
        round::<crate::packets::play::BlockEntityData, crate::packets::play::BlockEntityData>(
            packet,
        );
        let bounded = crate::chunk::BlockEntityInfo {
            packed_xz: 0,
            y: 0,
            kind: 0,
            tag,
        };
        let mut w = Writer::new();
        <crate::chunk::BlockEntityInfo as Codec<crate::chunk::BlockEntityInfo>>::write(
            &bounded, &mut w,
        );
        assert!(
            <crate::chunk::BlockEntityInfo as Codec<crate::chunk::BlockEntityInfo>>::read(
                &mut Reader::new(&w.data)
            )
            .is_err()
        );
    }

    #[test]
    fn trusted_network_nbt_still_refuses_excess_depth() {
        // 600 nested one-element lists around a byte: past the 512 depth both
        // policies keep (vanilla's `unlimitedHeap` still caps depth at 512).
        // A list element's payload carries no type byte of its own (the
        // header's element type governs), hence the bare headers below.
        let mut bytes = vec![9, 9, 0, 0, 0, 1];
        for _ in 0..598 {
            bytes.extend_from_slice(&[9, 0, 0, 0, 1]);
        }
        bytes.extend_from_slice(&[1, 0, 0, 0, 1, 7]);
        assert!(Reader::new(&bytes).nbt().is_err());
        let refused = Reader::new(&bytes).nbt_trusted().unwrap_err().to_string();
        assert!(refused.contains("depth"), "{refused}");
        assert!(TrustedNbt::read(&mut Reader::new(&bytes)).is_err());
    }

    #[test]
    fn nbt_past_the_quota_names_its_packet_and_path() {
        use crate::packets::play::{Clientbound, TagQuery};
        // Written as vanilla writes it; the bounded reader refuses it, saying
        // where. (A packet on the trusted codec would accept past the quota.)
        let content = Tag::compound([(
            "extra",
            Tag::List(vec![Tag::compound([(
                "big",
                Tag::ByteArray(vec![0; NBT_QUOTA + 1024]),
            )])]),
        )]);
        let packet = Clientbound::TagQuery(TagQuery {
            transaction: 7,
            tag: content,
        });
        let body = packet.encode();
        let mut r = Reader::new(&body);
        let id = r.varint().unwrap();
        let error = Clientbound::decode(id, r.rest()).unwrap_err().to_string();
        assert!(
            error.starts_with("Failed to decode packet 'play/clientbound/TagQuery': NBT: "),
            "{error}"
        );
        assert!(error.ends_with("(reading extra[0].big)"), "{error}");
    }

    #[test]
    fn a_crafted_end_element_list_is_refused_promptly_with_its_path() {
        // Six bytes claiming `i32::MAX` End elements: the read fails at the header
        // and the diagnostic walk over it must return, not loop over the count.
        let error = Reader::new(&[9, 0, 0x7f, 0xff, 0xff, 0xff])
            .nbt()
            .unwrap_err()
            .to_string();
        assert!(error.ends_with("(reading <root>)"), "{error}");
    }

    #[test]
    fn large_nbt_sizes_stay_with_the_writer_that_wrote_them() {
        // A bare writer (an adapter body) keeps its own sizes; the next packet's
        // writer starts empty, so nothing stale is reported under its name.
        let mut bare = Writer::new();
        bare.nbt(&Tag::ByteArray(vec![0; NBT_REPORT_BYTES + 1]));
        assert_eq!(bare.large_nbt.len(), 1);
        let mut packet = Writer::new();
        packet.nbt(&Tag::Byte(1));
        assert!(packet.large_nbt.is_empty());
        report_large_nbt("a::b", "Small", packet.data.len(), &packet.large_nbt);
    }

    #[test]
    fn over_limit_writer_nbt_is_one_end_byte_between_packet_fields() {
        let mut tag = Tag::List(Vec::new());
        for _ in 0..nbt::Limits::default().max_depth {
            tag = Tag::List(vec![tag]);
        }
        let mut w = Writer::new();
        w.varint(300);
        w.nbt(&tag);
        w.nbt(&Tag::Byte(5));
        w.i16(0x1234);
        assert_eq!(w.data, [0xac, 0x02, 0, 1, 5, 0x12, 0x34]);
    }

    fn round<T: PartialEq + std::fmt::Debug, C: Codec<T>>(v: T) -> Vec<u8> {
        let mut w = Writer::new();
        C::write(&v, &mut w);
        let mut r = Reader::new(&w.data);
        assert_eq!(C::read(&mut r).unwrap(), v);
        assert_eq!(r.remaining(), 0);
        w.data
    }

    #[test]
    fn varint_matches_vanilla_examples() {
        // wiki.vg / VarInt.java examples.
        assert_eq!(round::<i32, VarInt>(0), [0x00]);
        assert_eq!(round::<i32, VarInt>(1), [0x01]);
        assert_eq!(round::<i32, VarInt>(127), [0x7f]);
        assert_eq!(round::<i32, VarInt>(128), [0x80, 0x01]);
        assert_eq!(round::<i32, VarInt>(255), [0xff, 0x01]);
        assert_eq!(round::<i32, VarInt>(25565), [0xdd, 0xc7, 0x01]);
        assert_eq!(round::<i32, VarInt>(2097151), [0xff, 0xff, 0x7f]);
        assert_eq!(
            round::<i32, VarInt>(i32::MAX),
            [0xff, 0xff, 0xff, 0xff, 0x07]
        );
        assert_eq!(round::<i32, VarInt>(-1), [0xff, 0xff, 0xff, 0xff, 0x0f]);
        assert_eq!(
            round::<i32, VarInt>(i32::MIN),
            [0x80, 0x80, 0x80, 0x80, 0x08]
        );
        for v in [0, 1, 127, 128, 16383, 16384, 2097151, 2097152, i32::MAX, -1] {
            assert_eq!(varint_size(v), round::<i32, VarInt>(v).len());
        }
        assert!(Reader::new(&[0xff; 6]).varint().is_err());
    }

    #[test]
    fn varlong_matches_vanilla_examples() {
        assert_eq!(round::<i64, VarLong>(0), [0x00]);
        assert_eq!(
            round::<i64, VarLong>(2147483647),
            [0xff, 0xff, 0xff, 0xff, 0x07]
        );
        assert_eq!(
            round::<i64, VarLong>(i64::MAX),
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]
        );
        assert_eq!(
            round::<i64, VarLong>(-1),
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]
        );
        assert_eq!(
            round::<i64, VarLong>(i64::MIN),
            [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01]
        );
    }

    #[test]
    fn strings_positions_and_options() {
        assert_eq!(round::<String, Str>("héllo".into()), b"\x06h\xc3\xa9llo");
        let mut w = Writer::new();
        w.string("seventeen chars!!");
        assert!(Reader::new(&w.data).string(16).is_err());
        // Java counts UTF-16 units: 8 emoji are 16 of them, more than 15.
        let mut w = Writer::new();
        w.string(&"😀".repeat(8));
        assert!(Reader::new(&w.data).string(16).is_ok());
        assert!(Reader::new(&w.data).string(15).is_err());
        for p in [
            [0, 0, 0],
            [-1, -64, -1],
            [33_554_431, 2047, -33_554_432],
            [123, -2048, -456],
        ] {
            round::<[i32; 3], Pos>(p);
            assert_eq!(unpack_block_pos(pack_block_pos(p)), p);
        }
        // BlockPos.asLong(1, 2, 3)
        assert_eq!(pack_block_pos([1, 2, 3]), (1 << 38) | (3 << 12) | 2);
        round::<[i32; 3], SectionPos>([-5, -4, 1_000]);
        round::<[i32; 2], ChunkPos>([-7, 12]);
        round::<Option<String>, Opt<Str>>(Some("x".into()));
        round::<Option<String>, Opt<Str>>(None);
        round::<Option<i32>, OptVarInt>(Some(0));
        round::<Vec<i32>, List<VarInt>>(vec![1, 300, -1]);
        round::<u128, Uuid>(0x0123_4567_89ab_cdef_0011_2233_4455_6677);
    }

    #[test]
    fn packet_strings_replace_malformed_utf8_like_java() {
        // Captured from the pinned Utf8String.read, including Java's grouping
        // of encoded surrogates (different from String::from_utf8_lossy).
        for (bytes, expected) in [
            (&b"\xff"[..], "\u{fffd}"),
            (&b"\xed\xa0\x80"[..], "\u{fffd}"),
            (&b"\xed\xa0"[..], "\u{fffd}"),
            (&b"\xe0\x80\x80"[..], "\u{fffd}\u{fffd}\u{fffd}"),
            (&b"\xe2\x82A"[..], "\u{fffd}A"),
            (&b"\xf0\x9f\x98"[..], "\u{fffd}"),
        ] {
            let mut packet = Writer::new();
            packet.byte_array(bytes);
            packet.u8(42);
            let mut reader = Reader::new(&packet.data);
            assert_eq!(reader.string(16).unwrap(), expected, "{bytes:x?}");
            assert_eq!(reader.u8().unwrap(), 42);
        }
    }

    #[test]
    fn replacement_strings_keep_the_length_limits_and_cursor() {
        // Three bytes decode to one replacement, so they fit a one-unit limit.
        let mut reader = Reader::new(b"\x03\xed\xa0\x80");
        assert_eq!(reader.string(1).unwrap(), "\u{fffd}");
        assert_eq!(reader.position(), 4);
        // Two invalid bytes produce two replacements: the decoded limit fails
        // after consuming the string, as Utf8String.read does.
        let mut reader = Reader::new(b"\x02\xff\xff*");
        assert!(reader.string(1).is_err());
        assert_eq!(reader.position(), 3);
        assert_eq!(reader.u8().unwrap(), 42);
        // Encoded length and truncation failures leave the body unread.
        for bytes in [&b"\x04\xff\xff\xff\xff"[..], &b"\x02\xff"[..]] {
            let mut reader = Reader::new(bytes);
            assert!(reader.string(1).is_err());
            assert_eq!(reader.position(), 1);
        }
    }

    #[test]
    fn bitset_drops_trailing_zero_bytes() {
        let mut set = vec![0u8; 4];
        set_bit(&mut set, 3);
        set_bit(&mut set, 9);
        let mut w = Writer::new();
        BitSet::write(&set, &mut w);
        assert_eq!(w.data, [2, 0b1000, 0b10]);
        let read = BitSet::read(&mut Reader::new(&w.data)).unwrap();
        assert!(bit(&read, 3) && bit(&read, 9) && !bit(&read, 4) && !bit(&read, 100));
    }

    #[test]
    fn lp_vec3_round_trips_within_precision() {
        for v in [
            [0.0, 0.0, 0.0],
            [0.1, -0.2, 0.3],
            [1.5, -3.25, 0.0],
            [12.0, 0.0, -40.5],
            [0.0, -3.92, 0.0],
        ] {
            let mut w = Writer::new();
            LpVec3::write(&v, &mut w);
            let back = LpVec3::read(&mut Reader::new(&w.data)).unwrap();
            let scale = v.iter().fold(0.0f64, |m, c| m.max(c.abs())).ceil().max(1.0);
            for i in 0..3 {
                assert!(
                    (back[i] - v[i]).abs() <= scale / 32766.0 * 1.01,
                    "{v:?} -> {back:?}"
                );
            }
        }
        // Zero is a single byte.
        let mut w = Writer::new();
        LpVec3::write(&[0.0, 1e-9, 0.0], &mut w);
        assert_eq!(w.data, [0]);
    }

    #[test]
    fn angles_pack_like_mth() {
        assert_eq!(pack_degrees(90.0), 64);
        assert_eq!(pack_degrees(-90.0), -64);
        assert_eq!(pack_degrees(180.0), -128);
        assert_eq!(unpack_degrees(64), 90.0);
    }
}
