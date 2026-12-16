//! Java Edition NBT with lossless UTF-16 strings and 26.3 mixed-list wrappers.
use std::collections::BTreeMap;

/// Java strings can contain unpaired surrogates, which Rust UTF-8 strings cannot.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JavaString(pub Vec<u16>);

/// `value`'s UTF-16 units appended to `units`: an ASCII byte is its own unit, so the ids, keys
/// and names nearly every string is skip the char decoder entirely.
fn push_units(units: &mut Vec<u16>, value: &str) {
    if value.is_ascii() {
        units.extend(value.bytes().map(u16::from));
    } else {
        units.extend(value.encode_utf16());
    }
}

/// Whether `units` is [`key`](str)'s UTF-16: for an ASCII key, compared byte by byte against the
/// units instead of encoding the key first.
fn units_are(units: &[u16], key: &str) -> bool {
    if key.is_ascii() {
        units.len() == key.len()
            && units
                .iter()
                .zip(key.bytes())
                .all(|(&unit, byte)| unit == u16::from(byte))
    } else {
        units.iter().copied().eq(key.encode_utf16())
    }
}

impl From<&str> for JavaString {
    fn from(value: &str) -> Self {
        let mut units = Vec::with_capacity(value.len());
        push_units(&mut units, value);
        Self(units)
    }
}
/// `key` in UTF-16 in a buffer kept per thread, to search a compound
/// without allocating a key every time.
fn with_key<R>(key: &str, f: impl FnOnce(&JavaString) -> R) -> R {
    thread_local! {
        static KEY: std::cell::RefCell<JavaString> = Default::default();
    }
    KEY.with_borrow_mut(|units| {
        units.0.clear();
        push_units(&mut units.0, key);
        f(units)
    })
}

impl JavaString {
    pub fn to_string(&self) -> Result<String, std::string::FromUtf16Error> {
        String::from_utf16(&self.0)
    }
    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }
}
impl Tag {
    /// `String.hashCode` of a string tag (its UTF-16 units); 0 for any other.
    pub fn string_hash(&self) -> i32 {
        match self {
            Self::String(s) => {
                s.0.iter()
                    .fold(0i32, |h, &c| h.wrapping_mul(31).wrapping_add(i32::from(c)))
            }
            _ => 0,
        }
    }
}

pub type Compound = BTreeMap<JavaString, Tag>;

/// Float and double variants hold their IEEE bit patterns. Java's disk output
/// canonicalizes NaNs (`DataOutputStream.writeFloat`); its network output
/// keeps their bits (Netty's `ByteBuf.writeFloat`). Loading, like vanilla's
/// valueOf factories, normalizes negative zero to positive zero.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    End,
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(u32),
    Double(u64),
    ByteArray(Vec<u8>),
    String(JavaString),
    List(Vec<Tag>),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    pub fn id(&self) -> u8 {
        match self {
            Self::End => 0,
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) => 8,
            Self::List(_) => 9,
            Self::Compound(_) => 10,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }
    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Self::Compound(map) => with_key(key, |key| map.get(key)),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Tag> {
        match self {
            Self::Compound(map) => with_key(key, |key| map.get_mut(key)),
            _ => None,
        }
    }
    pub fn compound(entries: impl IntoIterator<Item = (impl Into<JavaString>, Tag)>) -> Self {
        Self::Compound(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }
}

/// The field `key` of a compound, without the temporary key a `BTreeMap` lookup would make.
pub fn compound_field<'a>(compound: &'a Compound, key: &str) -> Option<&'a Tag> {
    with_key(key, |key| compound.get(key))
}

/// The string-valued entries of a compound field, lossily decoded: a
/// missing or non-compound field reads as no entries, and a non-string
/// value is skipped (an invalid value for its property).
pub fn string_properties(compound: &Compound, key: &str) -> Vec<(String, String)> {
    let Some(Tag::Compound(map)) = compound_field(compound, key) else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(k, v)| match v {
            Tag::String(v) => Some((k.to_string_lossy(), v.to_string_lossy())),
            _ => None,
        })
        .collect()
}

/// Clone opaque NBT with an explicit work list, without recursive cloning.
/// The returned tree retains ordinary Tag ownership and drop behavior.
pub fn clone_tag(root: &Tag) -> Tag {
    match root {
        Tag::List(values) if values.is_empty() => return root.clone(),
        Tag::Compound(values) if values.is_empty() => return root.clone(),
        Tag::List(_) | Tag::Compound(_) => {}
        _ => return root.clone(),
    }
    enum Work<'a> {
        Enter(&'a Tag),
        List(usize),
        // The source compound, kept so its keys can be cloned in order at
        // the end instead of in a temporary key vector per compound.
        Compound(&'a Compound),
    }
    let mut work = vec![Work::Enter(root)];
    let mut done = Vec::new();
    while let Some(step) = work.pop() {
        match step {
            Work::Enter(Tag::List(values)) => {
                work.push(Work::List(values.len()));
                work.extend(values.iter().rev().map(Work::Enter));
            }
            Work::Enter(Tag::Compound(values)) => {
                work.push(Work::Compound(values));
                work.extend(values.values().rev().map(Work::Enter));
            }
            Work::Enter(
                value @ (Tag::End
                | Tag::Byte(_)
                | Tag::Short(_)
                | Tag::Int(_)
                | Tag::Long(_)
                | Tag::Float(_)
                | Tag::Double(_)
                | Tag::String(_)
                | Tag::ByteArray(_)
                | Tag::IntArray(_)
                | Tag::LongArray(_)),
            ) => done.push(value.clone()),
            Work::List(len) => {
                let values = done.split_off(done.len() - len);
                done.push(Tag::List(values));
            }
            Work::Compound(source) => {
                // Drain the finished values straight into the map built over
                // the source's keys (the same order they were entered in):
                // no temporary values vector per compound.
                let start = done.len() - source.len();
                let map: Compound = source.keys().cloned().zip(done.drain(start..)).collect();
                done.push(Tag::Compound(map));
            }
        }
    }
    done.pop().expect("one opaque root")
}

/// Release a boundary-owned tag without recursive list/compound drops.
pub fn discard_tag(root: Tag) {
    let mut pending = vec![root];
    while let Some(tag) = pending.pop() {
        match tag {
            Tag::List(values) => pending.extend(values),
            Tag::Compound(values) => pending.extend(values.into_values()),
            _ => {}
        }
    }
}

/// Whether recursive lists/compounds fit the supplied NBT container bound.
/// Scalars and primitive arrays consume no recursive nesting.
pub fn within_depth(root: &Tag, limit: usize) -> bool {
    match root {
        Tag::List(values) if values.is_empty() => return limit > 0,
        Tag::Compound(values) if values.is_empty() => return limit > 0,
        Tag::List(_) | Tag::Compound(_) => {}
        _ => return true,
    }
    let mut work = vec![(root, 0)];
    while let Some((tag, depth)) = work.pop() {
        match tag {
            Tag::List(values) => {
                if depth >= limit {
                    return false;
                }
                work.extend(values.iter().map(|v| (v, depth + 1)));
            }
            Tag::Compound(values) => {
                if depth >= limit {
                    return false;
                }
                work.extend(values.values().map(|v| (v, depth + 1)));
            }
            _ => {}
        }
    }
    true
}

/// Whether [`write_named`] writes `root` inside the supplied NBT container bound: the same walk
/// as [`within_depth`], with the writer's own accounting. A mixed-type list writes every element
/// that is not a compound (and every one-key compound with an empty name) inside a synthetic
/// compound layer, which costs two writer levels where [`within_depth`] counts one, so a tag that
/// fits that bound can still be one the writer refuses.
pub fn within_writer_depth(root: &Tag, limit: usize) -> bool {
    let mut work = vec![(root, 0)];
    while let Some((tag, depth)) = work.pop() {
        match tag {
            Tag::List(values) => {
                if depth >= limit {
                    return false;
                }
                let first = values.first().map_or(0, Tag::id);
                let id = if values.iter().any(|v| v.id() != first) {
                    10
                } else {
                    first
                };
                for value in values {
                    let wrapper = matches!(value, Tag::Compound(c) if c.len() == 1 && c.contains_key(&JavaString::default()));
                    if id == 10 && (value.id() != 10 || wrapper) {
                        // The synthetic layer itself, then the value one level below it.
                        if depth + 1 >= limit {
                            return false;
                        }
                        work.push((value, depth + 2));
                    } else {
                        work.push((value, depth + 1));
                    }
                }
            }
            Tag::Compound(values) => {
                if depth >= limit {
                    return false;
                }
                work.extend(values.values().map(|v| (v, depth + 1)));
            }
            _ => {}
        }
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedTag {
    pub name: JavaString,
    pub tag: Tag,
}

/// The most tags a saved file may hold: 4M nodes, four times the default cap that chunks
/// with a few thousand full containers already pass, and a tree of at most roughly 128 MiB
/// of [`Tag`]s. An element can take one byte of the file (an empty compound in a list) and
/// deflate to a thousandth of that, while its [`Tag`] takes 32 bytes: at the old 2^25 cap a
/// crafted chunk asked for about a gigabyte and the process aborted.
pub const MAX_SAVED_NODES: usize = 1 << 22;
/// The most tags a structure template may hold. Big mod templates (YUNG's monument start,
/// 115x64x126 blocks) legitimately hold millions of tags, past [`MAX_SAVED_NODES`]; they are
/// installed mod files, read by the streaming template reader, not world chunks.
pub const MAX_TEMPLATE_NODES: usize = 1 << 25;
/// Most list slots reserved before the elements are read.
const LIST_PREALLOCATION: usize = 1 << 12;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_nodes: usize,
    pub max_depth: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_nodes: 1_000_000,
            max_depth: 512,
        }
    }
}
impl Limits {
    /// Vanilla's bounded network NBT policy (`NbtAccounter.defaultQuota()`), read with
    /// [`read_network_accounted`] under [`NETWORK_NBT_QUOTA`]. That quota is vanilla's bound;
    /// neither cap here refuses a tag within it. A tag takes at most 1.5 input bytes per
    /// accounted byte (a modified UTF-8 char takes up to three and is charged two; every other
    /// input byte is charged at least one), and every tag is charged at least 8 bytes.
    pub const fn network() -> Self {
        Self {
            max_bytes: NETWORK_NBT_QUOTA as usize / 2 * 3,
            max_nodes: NETWORK_NBT_QUOTA as usize / 8,
            max_depth: 512,
        }
    }

    /// Vanilla's trusted network NBT policy (`NbtAccounter.unlimitedHeap()`:
    /// quota `Long.MAX_VALUE`, depth 512): no heap, byte or node cap, so a
    /// field is bounded only by the bytes actually received (the connection's
    /// frame limits) and the reader's retained-heap charge. Depth stays 512,
    /// exactly as vanilla keeps it for unlimited accounter.
    pub const fn network_trusted() -> Self {
        Self {
            max_bytes: usize::MAX,
            max_nodes: usize::MAX,
            max_depth: 512,
        }
    }

    /// The prepared per-state block tables (`cached-collision.nbt`,
    /// `block-properties.nbt`, ...): trusted files with a row per block
    /// state, which content mods' states grow past the default caps
    /// (vanilla's 35,723 states fill about a tenth of these; ATM10's ported
    /// mods, 193,762 states, about half).
    pub fn tables() -> Self {
        Self {
            max_bytes: 1 << 30,
            max_nodes: 128_000_000,
            max_depth: 512,
        }
    }

    /// Chunks, entities, POI and the world's `.dat` files: vanilla reads and
    /// writes them with `NbtAccounter.unlimitedHeap()` (`NbtIo.read`), so a
    /// chunk past the default node cap (a few thousand full containers) still
    /// loads. The byte cap is the launcher's level.dat cap (32 MiB): real
    /// `.dat` files are kilobytes, a full-height chunk's sections are well
    /// under a megabyte decoded, and even an entity- or block-entity-dense
    /// chunk (tens of thousands of entries at tens of tags each) stays far
    /// inside both caps. Past them, [`MAX_SAVED_NODES`] bounds what the tree
    /// takes in memory, so a crafted chunk that expands ~1000:1 is refused
    /// after a bounded allocation instead of exhausting the process.
    pub fn saved() -> Self {
        Self {
            max_bytes: 32 << 20,
            max_nodes: MAX_SAVED_NODES,
            max_depth: 512,
        }
    }

    /// Chunk records an eager world upgrade reads and writes again: vanilla's `RegionFileStorage` reads
    /// them with `NbtAccounter.unlimitedHeap()`, and a world can hold a chunk well past [`Limits::saved`]'s
    /// 32 MiB (seen: 147 MB unpacked, an oversized `c.X.Z.mcc` record) that opens in vanilla. These are the
    /// server's own world files, not network or mod input: 1 GiB of decoded bytes and 2^27 tags bound what
    /// a damaged or crafted record takes in memory.
    pub fn chunks() -> Self {
        Self {
            max_bytes: 1 << 30,
            max_nodes: 1 << 27,
            max_depth: 512,
        }
    }

    /// Structure templates (`structure/*.nbt`): vanilla reads them with
    /// `NbtAccounter.unlimitedHeap()` (TemplateSource.readStructure), and
    /// mods ship templates past the default node cap (YUNG's Better Ocean
    /// Monuments' start piece, 115x64x126 blocks, holds millions of tags).
    /// [`MAX_TEMPLATE_NODES`] is far past those and bounds the memory of the tree.
    pub fn templates() -> Self {
        Self {
            max_bytes: 1 << 28,
            max_nodes: MAX_TEMPLATE_NODES,
            max_depth: 512,
        }
    }

    /// The largest stored (still compressed) size a file can have whose
    /// decoded form fits [`Limits::max_bytes`]: gzip expands incompressible
    /// data by one stored-block header (5 bytes) per 65535 bytes plus its
    /// 18-byte header and trailer, so a writer that caps the decoded bytes
    /// can legitimately store a few KiB past the decoded cap. Readers that
    /// bound the file read itself use this, keeping the read bounded while
    /// never refusing a file the matching writer produced; the decoded cap
    /// still applies to the inflated bytes.
    pub fn max_stored_bytes(&self) -> usize {
        self.max_bytes + self.max_bytes.div_ceil(65535) * 5 + 1024
    }
}

/// A compound entry that [`read_named_bounded`] reads under a budget of its own, without
/// changing the limits of the rest of the file: the entry keyed `key` directly inside a
/// compound reached from the root by one of the key paths in `parents`.
#[derive(Clone, Copy, Debug)]
pub struct Bounded {
    /// The key paths from the root to each compound that holds the entry, at most
    /// [`MAX_BOUNDED_PARENTS`]. `&["a", "b"]` is the root's `a`, then its `b`.
    pub parents: &'static [&'static [&'static str]],
    /// The entry's key.
    pub key: &'static str,
    /// The most bytes its payload may take.
    pub max_bytes: usize,
    /// The most compound and list levels its payload may hold, itself included.
    pub max_depth: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub offset: usize,
    pub reason: &'static str,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NBT at byte {}: {}", self.offset, self.reason)
    }
}
impl std::error::Error for Error {}

/// Hands a streamed list's elements to the caller one at a time (see
/// [`read_named_streaming`]).
type Visit<'s> = &'s mut dyn FnMut(&mut ListElements<'_, '_, '_>) -> Result<(), Error>;

struct Reader<'a, 's> {
    bytes: &'a [u8],
    offset: usize,
    limits: Limits,
    nodes: usize,
    heap: Option<(u64, u64)>,
    /// Lists with this key in the root compound or in a compound directly
    /// under it are streamed to the visitor instead of kept.
    stream: Option<(&'s str, Visit<'s>)>,
    /// Entries read under their own budget (see [`read_named_bounded`]).
    bounded: Option<Bounded>,
    /// Inside a bounded entry, where a repeated key is an error.
    strict: bool,
    /// The [`Bounded::parents`] paths (one bit each) that lead to the compound about to be
    /// read, at its depth.
    entering: u32,
    /// Bounded entries left out.
    rejected: usize,
}
impl<'a> Reader<'a, '_> {
    // Vanilla 26.3 NbtAccounter.accountBytes; disabled for existing disk readers.
    fn charge(&mut self, bytes: u64) -> Result<(), Error> {
        if let Some((used, quota)) = self.heap {
            let next = used
                .checked_add(bytes)
                .filter(|&n| n <= quota)
                .ok_or_else(|| self.error("heap quota exceeded"))?;
            self.heap = Some((next, quota));
        }
        Ok(())
    }
    fn error(&self, reason: &'static str) -> Error {
        Error {
            offset: self.offset,
            reason,
        }
    }
    fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| self.error("length overflow"))?;
        if end > self.limits.max_bytes {
            return Err(self.error("byte limit exceeded"));
        }
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| self.error("truncated input"))?;
        self.offset = end;
        Ok(value)
    }
    fn number<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn count(&mut self, element_bytes: usize) -> Result<usize, Error> {
        let count = i32::from_be_bytes(self.number()?);
        if count < 0 {
            return Err(self.error("negative collection length"));
        }
        let count = count as usize;
        let size = count
            .checked_mul(element_bytes)
            .ok_or_else(|| self.error("length overflow"))?;
        if size > self.bytes.len().saturating_sub(self.offset)
            || size > self.limits.max_bytes.saturating_sub(self.offset)
        {
            return Err(self.error("collection exceeds available bytes"));
        }
        Ok(count)
    }
    fn string(&mut self) -> Result<JavaString, Error> {
        let len = u16::from_be_bytes(self.number()?) as usize;
        let bytes = self.take(len)?;
        modified_utf8(bytes).ok_or_else(|| self.error("invalid Java modified UTF-8"))
    }
    /// `StringTag.skipString`: vanilla skips a file root's name unread, so a
    /// name that isn't modified UTF-8 is read as empty rather than refused.
    fn root_name(&mut self) -> Result<JavaString, Error> {
        let len = u16::from_be_bytes(self.number()?) as usize;
        Ok(modified_utf8(self.take(len)?).unwrap_or_default())
    }
    fn entry(&mut self, id: u8, depth: usize) -> Result<(), Error> {
        if self.nodes >= self.limits.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if matches!(id, 9 | 10) && depth >= self.limits.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        // `charge` is a no-op without a heap quota (every disk reader), so
        // skip the per-tag size match there instead of computing it only to
        // discard it; with a quota the charge, and its error, are unchanged.
        if self.heap.is_some() {
            self.charge(match id {
                0 => 8,
                1 => 9,
                2 => 10,
                3 | 5 => 12,
                4 | 6 => 16,
                7 | 11 | 12 => 24,
                8 | 9 => 36,
                10 => 48,
                _ => 0,
            })?;
        }
        Ok(())
    }
    fn list_header(&mut self) -> Result<(u8, usize), Error> {
        let element_id = self.byte()?;
        let len = self.count(0)?;
        if len > 0 && (element_id == 0 || element_id > 12) {
            return Err(self.error("invalid list element type"));
        }
        if len > self.limits.max_nodes.saturating_sub(self.nodes) {
            return Err(self.error("node limit exceeded"));
        }
        self.list_fits(element_id, len)?;
        Ok((element_id, len))
    }
    fn payload(&mut self, id: u8, depth: usize) -> Result<Tag, Error> {
        self.entry(id, depth)?;
        match id {
            9 => self.list_payload(depth),
            10 => self.compound_payload(depth),
            _ => self.scalar_payload(id),
        }
    }
    // Scalar temporaries must not occupy every recursive container frame.
    fn scalar_payload(&mut self, id: u8) -> Result<Tag, Error> {
        Ok(match id {
            0 => Tag::End,
            1 => Tag::Byte(self.byte()? as i8),
            2 => Tag::Short(i16::from_be_bytes(self.number()?)),
            3 => Tag::Int(i32::from_be_bytes(self.number()?)),
            4 => Tag::Long(i64::from_be_bytes(self.number()?)),
            5 => {
                let bits = u32::from_be_bytes(self.number()?);
                Tag::Float(if f32::from_bits(bits) == 0.0 { 0 } else { bits })
            }
            6 => {
                let bits = u64::from_be_bytes(self.number()?);
                Tag::Double(if f64::from_bits(bits) == 0.0 { 0 } else { bits })
            }
            7 => {
                let len = self.count(1)?;
                self.charge(len as u64)?;
                Tag::ByteArray(self.take(len)?.to_vec())
            }
            8 => {
                let value = self.string()?;
                self.charge(2 * value.0.len() as u64)?;
                Tag::String(value)
            }

            // `count` has already shown the whole array fits the input and the byte
            // limit, so one bulk take replaces a bounds-checked take per element; the
            // heap charge stays before any element is read, as before.
            11 => {
                let len = self.count(4)?;
                self.charge(4 * len as u64)?;
                let bytes = self.take(len * 4)?;
                let mut values = Vec::with_capacity(len);
                for chunk in bytes.as_chunks::<4>().0 {
                    values.push(i32::from_be_bytes(*chunk));
                }
                Tag::IntArray(values)
            }
            12 => {
                let len = self.count(8)?;
                self.charge(8 * len as u64)?;
                let bytes = self.take(len * 8)?;
                let mut values = Vec::with_capacity(len);
                for chunk in bytes.as_chunks::<8>().0 {
                    values.push(i64::from_be_bytes(*chunk));
                }
                Tag::LongArray(values)
            }
            _ => return Err(self.error("unknown tag type")),
        })
    }
    fn list_payload(&mut self, depth: usize) -> Result<Tag, Error> {
        let (element_id, len) = self.list_header()?;
        self.charge(4 * len as u64)?;
        // The declared length is only checked against the budget, so nested lists could each
        // reserve all of it before reading an element: reserve a bounded share and let the
        // vector grow with the elements actually read.
        let mut values = Vec::with_capacity(len.min(LIST_PREALLOCATION));
        for _ in 0..len {
            let mut value = self.payload(element_id, depth + 1)?;
            if let Tag::Compound(map) = &mut value
                && map.len() == 1
                && map.contains_key(&JavaString::default())
            {
                value = map.remove(&JavaString::default()).unwrap();
            }
            values.push(value);
        }
        Ok(Tag::List(values))
    }
    fn compound_payload(&mut self, depth: usize) -> Result<Tag, Error> {
        let paths = std::mem::take(&mut self.entering);
        let parent = self.holds_bounded(paths, depth);
        let mut map = Compound::new();
        loop {
            let id = self.byte()?;
            if id == 0 {
                break;
            }
            let name = self.string()?;
            self.charge(28 + 2 * name.0.len() as u64)?;
            if self.strict && map.contains_key(&name) {
                return Err(self.error("duplicate key"));
            }
            let value = if id == 9 && depth <= 1 && self.streams(&name) {
                self.stream_list(depth + 1)?
            } else if parent && !self.strict && self.bounds(&name) {
                match self.bounded_payload(id, depth + 1)? {
                    Some(value) => value,
                    None => continue,
                }
            } else {
                self.entering = if id == 10 && !self.strict {
                    self.descend(paths, depth, &name)
                } else {
                    0
                };
                self.payload(id, depth + 1)?
            };
            // Java maps retain the last duplicate key and charge new entries only.
            if map.insert(name, value).is_none() {
                self.charge(36)?;
            }
        }
        Ok(Tag::Compound(map))
    }
    fn bounds(&self, name: &JavaString) -> bool {
        self.bounded.is_some_and(|b| is_key(name, b.key))
    }
    /// The `paths` that end at the compound at `depth`, so its [`Bounded::key`] is bounded.
    fn holds_bounded(&self, paths: u32, depth: usize) -> bool {
        self.parent_paths(paths)
            .any(|(_, path)| path.len() == depth)
    }
    /// The `paths` that lead on from the compound at `depth` through its child `name`.
    fn descend(&self, paths: u32, depth: usize, name: &JavaString) -> u32 {
        self.parent_paths(paths)
            .filter(|(_, path)| path.get(depth).is_some_and(|key| is_key(name, key)))
            .fold(0, |next, (i, _)| next | 1 << i)
    }
    /// The [`Bounded::parents`] paths whose bits are set in `paths`, with their indices.
    fn parent_paths(&self, paths: u32) -> impl Iterator<Item = (usize, &'static [&'static str])> {
        let parents = self.bounded.map_or(&[][..], |b| b.parents);
        let parents = &parents[..parents.len().min(MAX_BOUNDED_PARENTS)];
        (0..parents.len())
            .filter(move |i| paths & (1 << i) != 0)
            .map(move |i| (i, parents[i]))
    }
    /// Whether `len` elements of type `element_id` can fit in what is left of the input and of
    /// the byte limit, each taking at least its type's smallest payload.
    fn list_fits(&self, element_id: u8, len: usize) -> Result<(), Error> {
        let least = match element_id {
            1 | 10 => 1,
            2 | 8 => 2,
            3 | 5 | 7 | 11 | 12 => 4,
            4 | 6 => 8,
            9 => 5,
            _ => 0,
        };
        let needs = len.saturating_mul(least);
        if needs > self.bytes.len().saturating_sub(self.offset) {
            return Err(self.error("truncated list"));
        }
        if needs > self.limits.max_bytes.saturating_sub(self.offset) {
            return Err(self.error("byte limit exceeded"));
        }
        Ok(())
    }
    /// A bounded entry's payload, or `None` when it passes its budget or repeats a key: it is
    /// then read past without being built, under the file's own limits, so input the plain
    /// reader refuses is still refused.
    fn bounded_payload(&mut self, id: u8, depth: usize) -> Result<Option<Tag>, Error> {
        let bounded = self.bounded.expect("bounds() checked it");
        let (start, nodes, outer) = (self.offset, self.nodes, self.limits);
        self.limits.max_bytes = outer.max_bytes.min(start.saturating_add(bounded.max_bytes));
        self.limits.max_depth = outer.max_depth.min(depth.saturating_add(bounded.max_depth));
        self.strict = true;
        let read = self.payload(id, depth);
        (self.limits, self.strict) = (outer, false);
        if let Ok(tag) = read {
            return Ok(Some(tag));
        }
        (self.offset, self.nodes) = (start, nodes);
        self.skip(id, depth)?;
        self.rejected += 1;
        Ok(None)
    }
    /// Reads past a payload without building it, with the checks [`Self::payload`] makes.
    fn skip(&mut self, id: u8, depth: usize) -> Result<(), Error> {
        if self.nodes >= self.limits.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if matches!(id, 9 | 10) && depth >= self.limits.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        match id {
            0 => {}
            1 => drop(self.take(1)?),
            2 => drop(self.take(2)?),
            3 | 5 => drop(self.take(4)?),
            4 | 6 => drop(self.take(8)?),
            7 | 11 | 12 => {
                let width = match id {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let len = self.count(width)?;
                self.take(len * width)?;
            }
            8 => drop(self.string()?),
            9 => {
                let element_id = self.byte()?;
                let len = self.count(0)?;
                if len > 0 && (element_id == 0 || element_id > 12) {
                    return Err(self.error("invalid list element type"));
                }
                self.list_fits(element_id, len)?;
                for _ in 0..len {
                    self.skip(element_id, depth + 1)?;
                }
            }
            10 => loop {
                let id = self.byte()?;
                if id == 0 {
                    break;
                }
                self.string()?;
                self.skip(id, depth + 1)?;
            },
            _ => return Err(self.error("unknown tag type")),
        }
        Ok(())
    }
    fn streams(&self, name: &JavaString) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|(key, _)| units_are(&name.0, key))
    }
    /// A list's payload handed to the visitor element by element; the tree
    /// keeps it empty. Elements the visitor leaves are read and dropped.
    fn stream_list(&mut self, depth: usize) -> Result<Tag, Error> {
        if self.nodes >= self.limits.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if depth >= self.limits.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        let element_id = self.byte()?;
        let len = self.count(0)?;
        if len > 0 && (element_id == 0 || element_id > 12) {
            return Err(self.error("invalid list element type"));
        }
        if len > self.bytes.len().saturating_sub(self.offset) {
            return Err(self.error("truncated list"));
        }
        let (key, visit) = self.stream.take().expect("streams() checked the visitor");
        let mut elements = ListElements {
            reader: self,
            element_id,
            depth: depth + 1,
            len,
            left: len,
        };
        let rest = visit(&mut elements).and_then(|()| {
            while elements.next_element()?.is_some() {}
            Ok(())
        });
        self.stream = Some((key, visit));
        rest.map(|()| Tag::List(Vec::new()))
    }
}

/// The elements of a list [`read_named_streaming`] streams, read one at a
/// time.
pub struct ListElements<'r, 'a, 's> {
    reader: &'r mut Reader<'a, 's>,
    element_id: u8,
    depth: usize,
    len: usize,
    left: usize,
}
impl ListElements<'_, '_, '_> {
    /// The list's length, as its header gives it.
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// The next element, unwrapped as [`read_named`] unwraps mixed-list
    /// elements; `None` past the last.
    pub fn next_element(&mut self) -> Result<Option<Tag>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let mut value = self.reader.payload(self.element_id, self.depth)?;
        if let Tag::Compound(map) = &mut value
            && map.len() == 1
            && map.contains_key(&JavaString::default())
        {
            value = map.remove(&JavaString::default()).unwrap();
        }
        Ok(Some(value))
    }
    /// An error at the current position in the input.
    pub fn error(&self, reason: &'static str) -> Error {
        self.reader.error(reason)
    }
}

fn is_key(name: &JavaString, key: &str) -> bool {
    units_are(&name.0, key)
}

/// `DataInput.readUTF`'s decoding, accepting its overlong sequences; `None`
/// for bytes that aren't modified UTF-8.
fn modified_utf8(bytes: &[u8]) -> Option<JavaString> {
    if bytes.is_ascii() {
        return Some(JavaString(bytes.iter().map(|&b| u16::from(b)).collect()));
    }
    let len = bytes.len();
    let mut units = Vec::with_capacity(len);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let (unit, size) = match b {
            0..=127 => (u16::from(b), 1),
            192..=223 if i + 1 < len && bytes[i + 1] & 0xc0 == 0x80 => {
                ((u16::from(b & 31) << 6) | u16::from(bytes[i + 1] & 63), 2)
            }
            224..=239
                if i + 2 < len && bytes[i + 1] & 0xc0 == 0x80 && bytes[i + 2] & 0xc0 == 0x80 =>
            {
                (
                    (u16::from(b & 15) << 12)
                        | (u16::from(bytes[i + 1] & 63) << 6)
                        | u16::from(bytes[i + 2] & 63),
                    3,
                )
            }
            _ => return None,
        };
        // Match DataInput.readUTF, including accepted overlong sequences.
        units.push(unit);
        i += size;
    }
    Some(JavaString(units))
}

/// Read a file root (type, modified-UTF name, payload), returning bytes consumed.
pub fn read_named(bytes: &[u8], limits: Limits) -> Result<(NamedTag, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap: None,
        stream: None,
        bounded: None,
        strict: false,
        entering: 0,
        rejected: 0,
    };
    let id = reader.byte()?;
    let name = if id == 0 {
        JavaString::default()
    } else {
        reader.root_name()?
    };
    let tag = reader.payload(id, 0)?;
    Ok((NamedTag { name, tag }, reader.offset))
}

/// [`read_named`], except that the entry keyed `bounded.key` in each of the compounds
/// `bounded.parents` names is read under that budget and may repeat no key inside it. An
/// entry that passes its budget or repeats a key is read past without being built and left
/// out of its compound; the third value counts those. The rest of the file reads as
/// [`read_named`] reads it.
/// The most [`Bounded::parents`] paths; later ones are ignored.
pub const MAX_BOUNDED_PARENTS: usize = 31;

pub fn read_named_bounded(
    bytes: &[u8],
    limits: Limits,
    bounded: Bounded,
) -> Result<(NamedTag, usize, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap: None,
        stream: None,
        bounded: Some(bounded),
        strict: false,
        entering: (1u32 << bounded.parents.len().min(MAX_BOUNDED_PARENTS)) - 1,
        rejected: 0,
    };
    let id = reader.byte()?;
    let name = if id == 0 {
        JavaString::default()
    } else {
        reader.root_name()?
    };
    let tag = reader.payload(id, 0)?;
    Ok((NamedTag { name, tag }, reader.offset, reader.rejected))
}

/// [`read_named`], except that lists keyed `key` in the root compound or in
/// a compound directly under it are not kept: `visit` reads each one's
/// elements as they come, and the tree holds it as an empty list. Per-state
/// tables check hundreds of thousands of state identities this way without
/// holding them as a tree (crate::registry::BlockTableFile).
pub fn read_named_streaming(
    bytes: &[u8],
    limits: Limits,
    key: &str,
    visit: &mut dyn FnMut(&mut ListElements<'_, '_, '_>) -> Result<(), Error>,
) -> Result<(NamedTag, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap: None,
        stream: Some((key, visit)),
        bounded: None,
        strict: false,
        entering: 0,
        rejected: 0,
    };
    let id = reader.byte()?;
    let name = if id == 0 {
        JavaString::default()
    } else {
        reader.root_name()?
    };
    let tag = reader.payload(id, 0)?;
    Ok((NamedTag { name, tag }, reader.offset))
}

/// Read a network root (type and payload, without the file name field).
pub fn read_network(bytes: &[u8], limits: Limits) -> Result<(Tag, usize), Error> {
    read_network_heap(bytes, limits, None)
}

/// [`read_network`] under an `NbtAccounter` heap quota of `quota` accounted bytes (vanilla's
/// `NbtAccounter.accountBytes` charges, not encoded bytes): `FriendlyByteBuf.readNbt` with
/// `new NbtAccounter(quota, ..)`. A tag charged past it is refused.
pub fn read_network_accounted(
    bytes: &[u8],
    limits: Limits,
    quota: u64,
) -> Result<(Tag, usize), Error> {
    read_network_heap(bytes, limits, Some((0, quota)))
}

/// `NbtIo.readAnyTag`, charging `heap` as its `NbtAccounter` does when it is set.
fn read_network_heap(
    bytes: &[u8],
    limits: Limits,
    heap: Option<(u64, u64)>,
) -> Result<(Tag, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap,
        stream: None,
        bounded: None,
        strict: false,
        entering: 0,
        rejected: 0,
    };
    read_network_with_reader(&mut reader)
}

fn read_network_with_reader(reader: &mut Reader<'_, '_>) -> Result<(Tag, usize), Error> {
    let id = reader.byte()?;
    // NbtIo.readAnyTag returns End directly without loading its payload.
    let tag = if id == 0 {
        Tag::End
    } else {
        reader.payload(id, 0)?
    };
    Ok((tag, reader.offset))
}

struct Writer<'a> {
    bytes: &'a mut Vec<u8>,
    start: usize,
    max_len: usize,
    max_nodes: usize,
    max_depth: usize,
    nodes: usize,
    /// `NbtIo.StringFallbackDataOutput`, the disk writer's: a string too long
    /// for modified UTF-8 is written empty and the rest of the tree goes on.
    /// shortcut: vanilla also logs "Failed to write NBT String"; this crate has no logger.
    empty_long_strings: bool,
    /// `DataOutputStream.writeFloat`/`writeDouble` (`floatToIntBits`): a NaN
    /// is written as the canonical one. The network writer keeps its bits.
    canonical_nan: bool,
}
impl Writer<'_> {
    fn root(&mut self, name: Option<&JavaString>, tag: &Tag) -> Result<(), Error> {
        let id = tag.id();
        self.put(&[id])?;
        if id != 0
            && let Some(name) = name
        {
            self.string(name)?;
        }
        self.payload(tag, 0)
    }

    fn error(&self, reason: &'static str) -> Error {
        Error {
            offset: self.bytes.len() - self.start,
            reason,
        }
    }
    fn put(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > self.max_len - self.bytes.len() {
            return Err(self.error("byte limit exceeded"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn count(&mut self, len: usize) -> Result<(), Error> {
        let len = i32::try_from(len).map_err(|_| self.error("collection too long"))?;
        self.put(&len.to_be_bytes())
    }
    fn string(&mut self, string: &JavaString) -> Result<(), Error> {
        // Single-pass ASCII fast path: most strings are one byte per unit, so reserve the
        // length prefix, convert in 64-byte chunks straight into the output, then backpatch
        // the prefix. This skips the separate length pre-sum and the per-unit iterator
        // extend. A non-ASCII unit, a length that cannot fit the prefix, or bytes that
        // cannot fit the remaining limit fall back to the general path below with the
        // output truncated to before the prefix, so lengths, limits and error offsets
        // stay exactly as the general path reports them.
        let units = &string.0;
        if let Ok(len) = u16::try_from(units.len())
            && units.len() + 2 <= self.max_len - self.bytes.len()
        {
            let prefix = self.bytes.len();
            self.bytes.extend_from_slice(&[0, 0]);
            let mut buf = [0u8; 64];
            for chunk in units.chunks(buf.len()) {
                for (slot, &c) in buf.iter_mut().zip(chunk.iter()) {
                    if c == 0 || c > 127 {
                        self.bytes.truncate(prefix);
                        return self.string_general(string);
                    }
                    *slot = c as u8;
                }
                self.bytes.extend_from_slice(&buf[..chunk.len()]);
            }
            self.bytes[prefix..prefix + 2].copy_from_slice(&len.to_be_bytes());
            return Ok(());
        }
        self.string_general(string)
    }
    fn string_general(&mut self, string: &JavaString) -> Result<(), Error> {
        let len: usize = string
            .0
            .iter()
            .map(|&c| match c {
                1..=127 => 1,
                0..=2047 => 2,
                _ => 3,
            })
            .sum();
        let Ok(len) = u16::try_from(len) else {
            if self.empty_long_strings {
                return self.put(&0u16.to_be_bytes());
            }
            return Err(self.error("modified UTF-8 exceeds 65535 bytes"));
        };
        self.put(&len.to_be_bytes())?;
        // One byte per unit (most strings): written at once while they fit.
        if usize::from(len) == string.0.len() && usize::from(len) <= self.max_len - self.bytes.len()
        {
            self.bytes.extend(string.0.iter().map(|&c| c as u8));
            return Ok(());
        }
        for &c in &string.0 {
            match c {
                1..=127 => self.put(&[c as u8])?,
                0..=2047 => self.put(&[0xc0 | (c >> 6) as u8, 0x80 | (c & 63) as u8])?,
                _ => self.put(&[
                    0xe0 | (c >> 12) as u8,
                    0x80 | ((c >> 6) & 63) as u8,
                    0x80 | (c & 63) as u8,
                ])?,
            }
        }
        Ok(())
    }
    fn payload(&mut self, tag: &Tag, depth: usize) -> Result<(), Error> {
        if self.nodes >= self.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if matches!(tag, Tag::List(_) | Tag::Compound(_)) && depth >= self.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        match tag {
            Tag::End => {}
            Tag::Byte(v) => self.put(&[*v as u8])?,
            Tag::Short(v) => self.put(&v.to_be_bytes())?,
            Tag::Int(v) => self.put(&v.to_be_bytes())?,
            Tag::Long(v) => self.put(&v.to_be_bytes())?,
            Tag::Float(v) => self.put(
                &if self.canonical_nan && f32::from_bits(*v).is_nan() {
                    0x7fc0_0000_u32
                } else {
                    *v
                }
                .to_be_bytes(),
            )?,
            Tag::Double(v) => self.put(
                &if self.canonical_nan && f64::from_bits(*v).is_nan() {
                    0x7ff8_0000_0000_0000_u64
                } else {
                    *v
                }
                .to_be_bytes(),
            )?,
            Tag::ByteArray(v) => {
                self.count(v.len())?;
                self.put(v)?;
            }
            Tag::String(v) => self.string(v)?,
            Tag::List(values) => {
                if values.iter().any(|v| matches!(v, Tag::End)) {
                    return Err(self.error("End cannot be a list element"));
                }
                let first = values.first().map_or(0, Tag::id);
                let id = if values.iter().any(|v| v.id() != first) {
                    10
                } else {
                    first
                };
                self.put(&[id])?;
                self.count(values.len())?;
                for value in values {
                    let wrapper = matches!(value, Tag::Compound(c) if c.len() == 1 && c.contains_key(&JavaString::default()));
                    if id == 10 && (value.id() != 10 || wrapper) {
                        // Emit one synthetic compound layer without cloning the tree.
                        if depth + 1 >= self.max_depth {
                            return Err(self.error("depth limit exceeded"));
                        }
                        if self.nodes >= self.max_nodes {
                            return Err(self.error("node limit exceeded"));
                        }
                        self.nodes += 1;
                        self.put(&[value.id()])?;
                        self.string(&JavaString::default())?;
                        self.payload(value, depth + 2)?;
                        self.put(&[0])?;
                    } else {
                        self.payload(value, depth + 1)?;
                    }
                }
            }
            Tag::Compound(values) => {
                for (name, value) in values {
                    if matches!(value, Tag::End) {
                        return Err(self.error("End cannot be a named value"));
                    }
                    self.put(&[value.id()])?;
                    self.string(name)?;
                    self.payload(value, depth + 1)?;
                }
                self.put(&[0])?;
            }
            Tag::IntArray(v) => {
                self.count(v.len())?;
                for item in v {
                    self.put(&item.to_be_bytes())?;
                }
            }
            Tag::LongArray(v) => {
                self.count(v.len())?;
                for item in v {
                    self.put(&item.to_be_bytes())?;
                }
            }
        }
        Ok(())
    }
}

/// `NbtIo.write`: a file root. A string too long for modified UTF-8 is
/// written empty, as vanilla's disk writer does; [`write_network`] refuses it.
pub fn write_named(root: &NamedTag, limits: Limits) -> Result<Vec<u8>, Error> {
    write_named_parts(&root.name, &root.tag, limits)
}

fn write_named_parts(name: &JavaString, tag: &Tag, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    write_into(Some(name), tag, limits, &mut out)?;
    Ok(out)
}

pub fn write_network(tag: &Tag, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    write_network_into(tag, limits, &mut out)?;
    Ok(out)
}

/// Append a file root with the same encoding as [`write_named`].
/// Limits and error offsets are relative to the root; on error, `out`'s contents are unchanged.
pub fn write_named_into(root: &NamedTag, limits: Limits, out: &mut Vec<u8>) -> Result<(), Error> {
    write_into(Some(&root.name), &root.tag, limits, out)
}

/// Append network NBT with the same encoding as [`write_network`].
/// Limits and error offsets are relative to the tag; on error, `out`'s contents are unchanged.
pub fn write_network_into(tag: &Tag, limits: Limits, out: &mut Vec<u8>) -> Result<(), Error> {
    write_into(None, tag, limits, out)
}

/// A string's lower-bound encoded size (length prefix plus one byte per unit, capped):
/// every UTF-16 unit takes at least one modified-UTF-8 byte.
fn string_size_estimate(string: &JavaString) -> usize {
    2 + string.0.len().min(65535)
}

fn size_take(budget: &mut usize, n: usize) -> usize {
    let n = n.min(*budget);
    *budget -= n;
    n
}

/// A lower bound on `tag`'s encoded payload size, saturating at `budget`: exact except
/// strings (see [`string_size_estimate`]), so reserving it makes the common ASCII write
/// allocate the output buffer once instead of doubling to it. Descending stops at the
/// depth the writer refuses anyway, and once the budget is spent, so a tag the writer
/// will reject neither walks nor reserves in full.
fn size_estimate(tag: &Tag, depth: usize, max_depth: usize, budget: &mut usize) -> usize {
    match tag {
        Tag::End => 0,
        Tag::Byte(_) => size_take(budget, 1),
        Tag::Short(_) => size_take(budget, 2),
        Tag::Int(_) | Tag::Float(_) => size_take(budget, 4),
        Tag::Long(_) | Tag::Double(_) => size_take(budget, 8),
        Tag::ByteArray(v) => size_take(budget, 4).saturating_add(size_take(budget, v.len())),
        Tag::String(v) => size_take(budget, string_size_estimate(v)),
        Tag::IntArray(v) => {
            size_take(budget, 4).saturating_add(size_take(budget, v.len().saturating_mul(4)))
        }
        Tag::LongArray(v) => {
            size_take(budget, 4).saturating_add(size_take(budget, v.len().saturating_mul(8)))
        }
        Tag::List(values) => {
            let mut size = size_take(budget, 5);
            if depth <= max_depth {
                let first = values.first().map_or(0, Tag::id);
                let id = if values.iter().any(|v| v.id() != first) {
                    10
                } else {
                    first
                };
                for value in values {
                    if *budget == 0 {
                        break;
                    }
                    let wrapper = matches!(value, Tag::Compound(c) if c.len() == 1 && c.contains_key(&JavaString::default()));
                    size += if id == 10 && (value.id() != 10 || wrapper) {
                        // The synthetic compound layer the writer emits.
                        size_take(budget, 3)
                            + size_estimate(value, depth + 2, max_depth, budget)
                            + size_take(budget, 1)
                    } else {
                        size_estimate(value, depth + 1, max_depth, budget)
                    };
                }
            }
            size
        }
        Tag::Compound(values) => {
            let mut size = size_take(budget, 1);
            if depth <= max_depth {
                for (name, value) in values {
                    if *budget == 0 {
                        break;
                    }
                    size += size_take(budget, 1 + string_size_estimate(name));
                    size += size_estimate(value, depth + 1, max_depth, budget);
                }
            }
            size
        }
    }
}

fn write_into(
    name: Option<&JavaString>,
    tag: &Tag,
    limits: Limits,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let start = out.len();
    // Reserve the encoded size up front (bounded by the byte limit) so a fresh or
    // freshly-grown buffer reaches its final capacity in one allocation instead of
    // doubling to it; on error below the length is truncated as before.
    let mut budget = limits.max_bytes;
    let mut estimate = size_take(&mut budget, 1);
    if tag.id() != 0
        && let Some(name) = name
    {
        estimate += size_take(&mut budget, string_size_estimate(name));
    }
    estimate += size_estimate(tag, 0, limits.max_depth, &mut budget);
    if estimate > 0 {
        out.reserve(estimate);
    }
    let result = Writer {
        bytes: out,
        start,
        // This absolute limit is never less than the length of the borrowed buffer.
        max_len: start.saturating_add(limits.max_bytes),
        max_nodes: limits.max_nodes,
        max_depth: limits.max_depth,
        nodes: 0,
        empty_long_strings: name.is_some(),
        canonical_nan: name.is_some(),
    }
    .root(name, tag);
    if result.is_err() {
        out.truncate(start);
    }
    result
}

/// Validate an opaque native component against network limits and a stable disk round trip.
pub fn validate_component_value(value: &Tag) -> Result<(), String> {
    if matches!(value, Tag::End) {
        return Err("a component value cannot be NBT End".into());
    }
    let network = Limits::network();
    let bytes = write_network(
        value,
        Limits {
            max_bytes: network.max_bytes,
            ..Limits::default()
        },
    )
    .map_err(|error| format!("NBT: {error}"))?;
    read_network_accounted(&bytes, network, NETWORK_NBT_QUOTA)
        .map_err(|error| format!("NBT: {error}"))?;
    let limits = Limits {
        max_bytes: network.max_bytes + 2,
        ..Limits::default()
    };
    // Disk NBT canonicalizes NaNs and normalizes negative zero when read.
    let saved = write_named_parts(&JavaString::default(), value, limits)
        .map_err(|error| error.to_string())?;
    let (loaded, _) = read_named(&saved, limits).map_err(|error| error.to_string())?;
    if loaded.tag != *value {
        return Err("component value changes on save and reload".into());
    }
    Ok(())
}

/// `NbtUtils.compareNbt(expected, actual, true)`.
pub fn compare_nbt(expected: &Tag, actual: Option<&Tag>) -> bool {
    let Some(actual) = actual else { return false };
    if std::mem::discriminant(expected) != std::mem::discriminant(actual) {
        return false;
    }
    match (expected, actual) {
        (Tag::Compound(e), Tag::Compound(a)) => {
            a.len() >= e.len() && e.iter().all(|(k, v)| compare_nbt(v, a.get(k)))
        }
        (Tag::List(e), Tag::List(a)) => {
            if e.is_empty() {
                return a.is_empty();
            }
            a.len() >= e.len() && e.iter().all(|x| a.iter().any(|y| compare_nbt(x, Some(y))))
        }
        _ => expected == actual,
    }
}

#[path = "nbt_diag.rs"]
mod diag;
pub use diag::{largest_parts, path_at};

#[path = "nbt_snbt.rs"]
mod snbt;
pub use snbt::{
    SnbtError, parse_snbt, parse_snbt_argument, parse_snbt_utf16, snbt_suggestions, snbt_whitespace,
};

/// A tag as its network NBT bytes (`write_network`), the form it crosses to a wasm mod in; a
/// tag past the default limits is refused, with the reason.
impl TryFrom<&Tag> for Vec<u8> {
    type Error = Error;
    fn try_from(tag: &Tag) -> Result<Self, Error> {
        write_network(tag, Limits::default())
    }
}

/// A tag read from its network NBT bytes (`read_network`).
impl TryFrom<Vec<u8>> for Tag {
    type Error = Error;
    fn try_from(bytes: Vec<u8>) -> Result<Self, Error> {
        read_network(&bytes, Limits::default()).map(|(tag, _)| tag)
    }
}

impl From<&Compound> for Tag {
    fn from(compound: &Compound) -> Self {
        Tag::Compound(compound.clone())
    }
}

/// The compound a compound tag holds; any other tag is refused as itself.
impl TryFrom<Tag> for Compound {
    type Error = Tag;
    fn try_from(tag: Tag) -> Result<Self, Tag> {
        match tag {
            Tag::Compound(compound) => Ok(compound),
            tag => Err(tag),
        }
    }
}

/// Vanilla 26.3 NbtAccounter.defaultQuota, used by ByteBufCodecs.TAG.
pub const NETWORK_NBT_QUOTA: u64 = 2_097_152;

impl Tag {
    /// Encode a nameless network root. End (also vanilla's null marker) is `[0]`.
    /// Uses the engine's network writer, preserving NaN bits; refuses depth over
    /// 512 and strings whose modified UTF-8 exceeds 65535 bytes.
    /// Vanilla applies heap quotas when reading, not writing.
    pub fn to_network_bytes(&self) -> Result<Vec<u8>, Error> {
        write_network(
            self,
            Limits {
                max_bytes: usize::MAX,
                max_nodes: usize::MAX,
                max_depth: 512,
            },
        )
    }

    /// Decode one nameless network root and return its consumed byte count.
    /// Trailing bytes remain unread. `None` uses vanilla's 2 MiB heap quota;
    /// `Some(quota)` supplies a caller quota in NbtAccounter bytes, not encoded
    /// bytes. Container nesting is limited to 512. End represents vanilla null.
    /// Malformed input, quota exhaustion and excessive depth return an Error.
    pub fn from_network_bytes(bytes: &[u8], quota: Option<u64>) -> Result<(Self, usize), Error> {
        read_network_accounted(
            bytes,
            Limits {
                max_bytes: usize::MAX,
                max_nodes: usize::MAX,
                max_depth: 512,
            },
            quota.unwrap_or(NETWORK_NBT_QUOTA),
        )
    }
}

#[cfg(test)]
#[path = "nbt_network_tests.rs"]
mod network_tests;

/// A read position in a file's bytes for readers that decode a known layout
/// without building a `Tag` tree (structure templates). Each method runs what
/// the tree reader runs for the tags it reads, so a streamed read accepts
/// and rejects the same bytes as [`read_named`]; the caller walks the root
/// compound key by key and reads each value's payload in file order.
pub struct Cursor<'a> {
    reader: Reader<'a, 'static>,
}

/// A compound key read by [`Cursor::next_key`]. ASCII names (every name a
/// template uses) are compared as the file's bytes, so no key allocates;
/// other names go through the decoded string, so an overlong-encoded name
/// matches the keys [`read_named`] would match.
pub struct Key<'a> {
    bytes: &'a [u8],
    decoded: Option<JavaString>,
}
impl Key<'_> {
    pub fn is(&self, name: &str) -> bool {
        match &self.decoded {
            None => self.bytes == name.as_bytes(),
            Some(key) => with_key(name, |wanted| key == wanted),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl<'a> Cursor<'a> {
    /// The root of a file; `None` when it is not a compound (its payload is
    /// still read and checked, as [`read_named`] does).
    pub fn file(bytes: &'a [u8], limits: Limits) -> Result<Option<Self>, Error> {
        let mut reader = Reader {
            bytes,
            offset: 0,
            limits,
            nodes: 0,
            stream: None,
            heap: None,
            bounded: None,
            strict: false,
            entering: 0,
            rejected: 0,
        };
        let id = reader.byte()?;
        if id == 0 {
            reader.payload(id, 0)?;
            return Ok(None);
        }
        reader.root_name()?;
        if id != 10 {
            reader.payload(id, 0)?;
            return Ok(None);
        }
        let mut cursor = Self { reader };
        cursor.reader.entry(10, 0)?;
        Ok(Some(cursor))
    }
    /// The next key of the open compound and its value's tag type, `None` at
    /// the compound's end; the payload that follows is the caller's to read.
    pub fn next_key(&mut self) -> Result<Option<(Key<'a>, u8)>, Error> {
        let id = self.reader.byte()?;
        if id == 0 {
            return Ok(None);
        }
        let len = u16::from_be_bytes(self.reader.number()?) as usize;
        let bytes = self.reader.take(len)?;
        let decoded = if bytes.is_ascii() {
            None
        } else {
            Some(
                modified_utf8(bytes)
                    .ok_or_else(|| self.reader.error("invalid Java modified UTF-8"))?,
            )
        };
        Ok(Some((Key { bytes, decoded }, id)))
    }
    /// A whole tag payload, using the tree reader.
    pub fn tag(&mut self, id: u8, depth: usize) -> Result<Tag, Error> {
        self.reader.payload(id, depth)
    }
    /// A list element, unwrapped as `ListTag.addAndUnwrap` unwraps
    /// it: a compound with a single empty-named member is that member.
    pub fn element(&mut self, id: u8, depth: usize) -> Result<Tag, Error> {
        let mut value = self.reader.payload(id, depth)?;
        if let Tag::Compound(map) = &mut value
            && map.len() == 1
            && map.contains_key(&JavaString::default())
        {
            value = map.remove(&JavaString::default()).unwrap();
        }
        Ok(value)
    }
    /// A compound tag's entry checks (the caller saw type 10), then its keys.
    pub fn compound(&mut self, depth: usize) -> Result<(), Error> {
        self.reader.entry(10, depth)
    }
    /// A list tag's entry and header (the caller saw type 9).
    pub fn list(&mut self, depth: usize) -> Result<(u8, usize), Error> {
        self.reader.entry(9, depth)?;
        self.reader.list_header()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// SnbtGrammar: a compound, list or typed array may end with one comma; a
    /// comma alone or two in a row are errors.
    #[test]
    fn snbt_takes_one_trailing_comma() {
        let parse = |s: &str| parse_snbt(s).map(|(t, _)| t);
        assert_eq!(parse("{a:1b,}"), parse("{a:1b}"));
        assert_eq!(parse("[1, 2 ,]"), parse("[1,2]"));
        assert_eq!(parse("[I;1,2,]"), parse("[I;1,2]"));
        assert_eq!(parse("{a:[{},],}"), parse("{a:[{}]}"));
        for bad in ["{,}", "[,]", "[I;,]", "{a:1b,,}", "[1,,2]", "[1,,]"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
    /// `NbtIo.write` (`StringFallbackDataOutput`) writes a string too long for
    /// modified UTF-8 empty and goes on (#5064); the network writer refuses
    /// it. Vanilla 26.3's bytes for `{s: 32768 x U+0000}` (65536 encoded).
    #[test]
    fn the_disk_writer_empties_a_string_too_long_for_modified_utf8() {
        let long = Tag::String(JavaString(vec![0; 32768]));
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([("s", long.clone())]),
        };
        assert_eq!(
            write_named(&root, Limits::saved()).unwrap(),
            [0x0a, 0, 0, 0x08, 0, 1, b's', 0, 0, 0]
        );
        assert!(write_network(&root.tag, Limits::saved()).is_err());
        // The rest of the tree is kept.
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("before", Tag::String("kept".into())),
                ("long", long),
                ("after", Tag::Int(7)),
            ]),
        };
        let bytes = write_named(&root, Limits::saved()).unwrap();
        let back = read_named(&bytes, Limits::saved()).unwrap().0.tag;
        assert_eq!(back.get("before"), Some(&Tag::String("kept".into())));
        assert_eq!(back.get("long"), Some(&Tag::String("".into())));
        assert_eq!(back.get("after"), Some(&Tag::Int(7)));
    }
    /// `NbtIo.readUnnamedTag` skips the root's name unread
    /// (`StringTag.skipString`), so a name that isn't modified UTF-8 still
    /// loads (#5064). Vanilla 26.3 reads these bytes the same way.
    #[test]
    fn a_root_name_that_is_not_modified_utf8_is_skipped() {
        let hex = |s: &str| -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        };
        let (root, used) = read_named(&hex("0a0002ffff00"), Limits::saved()).unwrap();
        assert_eq!((root.tag, used), (Tag::Compound(Compound::new()), 6));
        let (root, _) = read_named(&hex("0a0002ffff030001780000000700"), Limits::saved()).unwrap();
        assert_eq!(root.tag, Tag::compound([("x", Tag::Int(7))]));
        assert_eq!(
            read_named(&hex("0a00047465737400"), Limits::saved())
                .unwrap()
                .0
                .name,
            "test".into()
        );
        // A name cut short, or a key inside that isn't modified UTF-8, still fails.
        assert!(read_named(&hex("0a0009ff"), Limits::saved()).is_err());
        assert!(read_named(&hex("0a000003000278ff0000000700"), Limits::saved()).is_err());
    }
    #[test]
    fn streamed_lists_reach_the_visitor_and_stay_empty_in_the_tree() {
        let list = |n: i32| Tag::List((0..n).map(Tag::Int).collect());
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("states", list(3)),
                ("inner", Tag::compound([("states", list(2))])),
                (
                    "deep",
                    Tag::compound([("inner", Tag::compound([("states", list(1))]))]),
                ),
                ("other", list(4)),
            ]),
        };
        let bytes = write_named(&root, Limits::default()).unwrap();
        let mut seen = Vec::new();
        let (read, used) = read_named_streaming(&bytes, Limits::default(), "states", &mut |l| {
            let mut values = vec![l.len() as i32];
            // Elements left unread are skipped.
            if let Some(Tag::Int(v)) = l.next_element()? {
                values.push(v);
            }
            seen.push(values);
            Ok(())
        })
        .unwrap();
        assert_eq!(used, bytes.len());
        // Compounds are written in key order: `inner` before `states`.
        assert_eq!(seen, [vec![2, 0], vec![3, 0]]);
        assert_eq!(read.tag.get("states"), Some(&Tag::List(Vec::new())));
        assert_eq!(
            read.tag.get("inner").unwrap().get("states"),
            Some(&Tag::List(Vec::new()))
        );
        // Only the root and its direct children stream.
        assert_eq!(read.tag.get("deep"), root.tag.get("deep"));
        assert_eq!(read.tag.get("other"), root.tag.get("other"));
        // A visitor's error stops the read.
        let failed = read_named_streaming(&bytes, Limits::default(), "states", &mut |l| {
            Err(l.error("refused"))
        });
        assert_eq!(failed.unwrap_err().reason, "refused");
    }
    #[test]
    fn wire_node_budget_includes_mixed_list_wrappers() {
        let tag = Tag::List(vec![Tag::Int(1), Tag::Byte(2)]);
        let limits = Limits {
            max_nodes: 5,
            ..Limits::default()
        };
        let bytes = write_network(&tag, limits).unwrap();
        assert_eq!(read_network(&bytes, limits).unwrap().0, tag);
        let limits = Limits {
            max_nodes: 4,
            ..limits
        };
        assert!(write_network(&tag, limits).is_err());
        assert!(read_network(&bytes, limits).is_err());
    }
    #[test]
    fn templates_read_past_the_default_node_cap() {
        // A big mod template (YUNG's monument start) holds more tags than the
        // default cap; vanilla reads templates with an unlimited accounter.
        let root = NamedTag {
            name: JavaString::default(),
            tag: Tag::compound([("blocks", Tag::List(vec![Tag::Byte(1); 1_000_001]))]),
        };
        let bytes = write_named(&root, Limits::templates()).unwrap();
        assert!(read_named(&bytes, Limits::default()).is_err());
        assert_eq!(read_named(&bytes, Limits::templates()).unwrap().0, root);
    }
    #[test]
    fn a_saved_list_of_more_tags_than_the_cap_is_refused() {
        // `{a: [{}, {}, ...]}`: each empty compound is one byte of the file.
        let bytes = |count: usize| {
            let mut bytes = vec![10, 0, 0, 9, 0, 1, b'a', 10];
            bytes.extend_from_slice(&(count as u32).to_be_bytes());
            bytes.resize(bytes.len() + count + 1, 0);
            bytes
        };
        let error = read_named(&bytes(MAX_SAVED_NODES), Limits::saved()).unwrap_err();
        assert_eq!(error.reason, "node limit exceeded");
        let error = read_named(&bytes(MAX_TEMPLATE_NODES), Limits::templates()).unwrap_err();
        assert_eq!(error.reason, "node limit exceeded");
        // Chunks past the default node cap still load, on both saved caps.
        assert!(read_named(&bytes(1_000_001), Limits::saved()).is_ok());
        assert!(read_named(&bytes(MAX_SAVED_NODES + 1), Limits::templates()).is_ok());
        // A saved payload past the byte cap is refused even with few nodes.
        let big = Tag::ByteArray(vec![0; Limits::saved().max_bytes + 1]);
        let root = NamedTag {
            name: JavaString::default(),
            tag: Tag::compound([("data", big)]),
        };
        let error = write_named(&root, Limits::saved()).unwrap_err();
        assert_eq!(error.reason, "byte limit exceeded");
    }
    #[test]
    fn depth_boundary_and_every_truncated_prefix() {
        let mut tag = Tag::Int(1);
        for _ in 0..512 {
            tag = Tag::List(vec![tag]);
        }
        let bytes = write_network(&tag, Limits::default()).unwrap();
        assert_eq!(read_network(&bytes, Limits::default()).unwrap().0, tag);
        tag = Tag::List(vec![tag]);
        assert!(write_network(&tag, Limits::default()).is_err());
        let deeper = write_network(
            &tag,
            Limits {
                max_depth: 513,
                ..Limits::default()
            },
        )
        .unwrap();
        assert!(read_network(&deeper, Limits::default()).is_err());
        let short = Tag::compound([(
            "list",
            Tag::List(vec![Tag::Long(42), Tag::ByteArray(vec![1, 2, 3])]),
        )]);
        let bytes = write_network(&short, Limits::default()).unwrap();
        for end in 0..bytes.len() {
            assert!(read_network(&bytes[..end], Limits::default()).is_err());
        }
    }
    #[test]
    fn modified_utf_and_mixed_lists_preserve_java_values() {
        let tag = Tag::List(vec![
            Tag::Int(3),
            Tag::String(JavaString(vec![0, 0xd800, 0xdc00, 0xdfff])),
            Tag::compound([("", Tag::Int(9))]),
            Tag::compound([("x", Tag::Byte(1))]),
        ]);
        let data = write_network(&tag, Limits::default()).unwrap();
        assert_eq!(data[1], 10);
        assert_eq!(
            read_network(&data, Limits::default()).unwrap(),
            (tag, data.len())
        );
    }
    /// Modified UTF-8 one unit at a time, as `DataOutputStream.writeUTF` does.
    fn utf_units(units: &[u16]) -> Vec<u8> {
        let mut out = Vec::new();
        for &c in units {
            match c {
                1..=127 => out.push(c as u8),
                0..=2047 => out.extend([0xc0 | (c >> 6) as u8, 0x80 | (c & 63) as u8]),
                _ => out.extend([
                    0xe0 | (c >> 12) as u8,
                    0x80 | ((c >> 6) & 63) as u8,
                    0x80 | (c & 63) as u8,
                ]),
            }
        }
        out
    }
    /// The one-byte strings read and written whole come out as the others:
    /// ASCII, a zero unit (two bytes), units past ASCII, alone and mixed; and
    /// a string one byte over the byte limit fails where it always failed.
    #[test]
    fn ascii_strings_read_and_write_as_every_other_string() {
        let strings: Vec<Vec<u16>> = vec![
            vec![],
            "minecraft:stone".encode_utf16().collect(),
            vec![0],
            vec![b'a'.into(), 0, b'b'.into()],
            vec![127, 128, 0x7ff, 0x800, 0xffff],
            "caf\u{e9}".encode_utf16().collect(),
            vec![0xd800, b'x'.into()],
            (0..3000).map(|i| 1 + (i % 127) as u16).collect(),
        ];
        for units in strings {
            let string = JavaString(units.clone());
            let encoded = utf_units(&units);
            assert_eq!(modified_utf8(&encoded), Some(string.clone()));
            let mut expected = vec![8, 0, 0];
            expected.extend((encoded.len() as u16).to_be_bytes());
            expected.extend(&encoded);
            let root = NamedTag {
                name: JavaString::default(),
                tag: Tag::String(string),
            };
            assert_eq!(write_named(&root, Limits::default()).unwrap(), expected);
            assert_eq!(read_named(&expected, Limits::default()).unwrap().0, root);
            // One byte short: the error is at the last write, a unit (or the
            // length of an empty string) that no longer fits.
            let last = units.last().map_or(2, |&c| utf_units(&[c]).len());
            let limits = Limits {
                max_bytes: expected.len() - 1,
                ..Limits::default()
            };
            let e = write_named(&root, limits).unwrap_err();
            assert_eq!(e.offset, expected.len() - last, "{units:?}");
        }
    }
    #[test]
    fn writer_depth_counts_the_synthetic_layer_a_mixed_list_adds() {
        // A mixed-type list writes every element that is not a compound inside a
        // synthetic compound layer, one writer level deeper than `within_depth` counts.
        let mixed = |levels: usize| {
            let mut tag = Tag::List(vec![Tag::Int(1), Tag::Int(2)]);
            for _ in 0..levels {
                tag = Tag::List(vec![tag, Tag::Int(0)]);
            }
            tag
        };
        assert!(within_depth(&mixed(1), 2));
        assert!(!within_writer_depth(&mixed(1), 2));
        for levels in 0..8 {
            let tag = mixed(levels);
            for max_depth in 1..12 {
                let written = write_named(
                    &NamedTag {
                        name: JavaString::default(),
                        tag: tag.clone(),
                    },
                    Limits {
                        max_depth,
                        ..Limits::default()
                    },
                )
                .is_ok();
                assert_eq!(
                    within_writer_depth(&tag, max_depth),
                    written,
                    "levels {levels}, max_depth {max_depth}"
                );
            }
        }
    }
    #[test]
    fn malformed_lengths_truncation_limits_and_utf_are_rejected() {
        for data in [
            &[7, 0xff, 0xff, 0xff, 0xff][..],
            &[9, 0, 0, 0, 0, 1],
            &[8, 0, 1, 0xc0],
            &[13],
            &[4, 0],
        ] {
            assert!(read_network(data, Limits::default()).is_err());
        }
        let tag = Tag::List(vec![Tag::List(vec![Tag::Int(1)])]);
        let bytes = write_network(&tag, Limits::default()).unwrap();
        assert!(
            read_network(
                &bytes,
                Limits {
                    max_depth: 1,
                    ..Limits::default()
                }
            )
            .is_err()
        );
        assert!(
            read_network(
                &bytes,
                Limits {
                    max_nodes: 2,
                    ..Limits::default()
                }
            )
            .is_err()
        );
        assert!(
            read_network(
                &bytes,
                Limits {
                    max_bytes: bytes.len() - 1,
                    ..Limits::default()
                }
            )
            .is_err()
        );
        assert!(
            write_network(&Tag::String(JavaString(vec![0; 32768])), Limits::default()).is_err()
        );
    }
    #[test]
    fn duplicate_keys_last_wins_and_nan_output_is_canonical_on_disk() {
        let bytes = [10, 1, 0, 1, b'x', 1, 1, 0, 1, b'x', 2, 0];
        assert_eq!(
            read_network(&bytes, Limits::default()).unwrap().0.get("x"),
            Some(&Tag::Byte(2))
        );
        // Vanilla 26.3 (#5064): `FriendlyByteBuf.writeNbt` keeps a NaN's bits,
        // `NbtIo.write` writes the canonical NaN.
        let nan = |bits: u32| NamedTag {
            name: "".into(),
            tag: Tag::compound([("v", Tag::Float(bits))]),
        };
        assert_eq!(
            write_network(&Tag::Float(0xff80_0001), Limits::default()).unwrap(),
            [5, 0xff, 0x80, 0, 1]
        );
        assert_eq!(
            write_network(&Tag::Double(0x7ff0_0000_0000_0001), Limits::default()).unwrap(),
            [6, 0x7f, 0xf0, 0, 0, 0, 0, 0, 1]
        );
        assert_eq!(
            write_named(&nan(0x7f80_0001), Limits::default()).unwrap(),
            [10, 0, 0, 5, 0, 1, b'v', 0x7f, 0xc0, 0, 0, 0]
        );
        assert_eq!(
            write_network(&Tag::Double((-0.0_f64).to_bits()), Limits::default()).unwrap()[1],
            0x80
        );
    }

    fn assert_append_encodings(root: &NamedTag, network: &[u8], named: &[u8]) {
        let limits = Limits::default();
        let prefix = [0xe5, 0x12, 0x36];
        let mut out = prefix.to_vec();
        write_network_into(&root.tag, limits, &mut out).unwrap();
        assert_eq!(out, [prefix.as_slice(), network].concat());
        write_named_into(root, limits, &mut out).unwrap();
        assert_eq!(out, [prefix.as_slice(), network, named].concat());
        assert_eq!(write_network(&root.tag, limits).unwrap(), network);
        assert_eq!(write_named(root, limits).unwrap(), named);
    }

    #[test]
    fn append_writers_keep_network_nan_bits_and_canonicalize_named_nans() {
        let root = NamedTag {
            name: "r".into(),
            tag: Tag::compound([
                ("d", Tag::Double(0x7ff0_0000_0000_0001)),
                ("f", Tag::Float(0xff80_0001)),
            ]),
        };
        assert_append_encodings(
            &root,
            &[
                10, 6, 0, 1, b'd', 0x7f, 0xf0, 0, 0, 0, 0, 0, 1, 5, 0, 1, b'f', 0xff, 0x80, 0, 1, 0,
            ],
            &[
                10, 0, 1, b'r', 6, 0, 1, b'd', 0x7f, 0xf8, 0, 0, 0, 0, 0, 0, 5, 0, 1, b'f', 0x7f,
                0xc0, 0, 0, 0,
            ],
        );
    }

    #[test]
    fn append_writers_keep_the_modified_utf8_boundary() {
        // A NUL costs two bytes and a lone surrogate costs three.
        let mut units = vec![0; 32_766];
        units.push(0xd800);
        let mut network = vec![8, 0xff, 0xff];
        network.extend([0xc0, 0x80].repeat(32_766));
        network.extend([0xed, 0xa0, 0x80]);
        let mut named = vec![8, 0, 1, b's'];
        named.extend_from_slice(&network[1..]);
        assert_append_encodings(
            &NamedTag {
                name: "s".into(),
                tag: Tag::String(JavaString(units.clone())),
            },
            &network,
            &named,
        );

        units.push(u16::from(b'x'));
        let root = NamedTag {
            name: "r".into(),
            tag: Tag::compound([("a", Tag::String(JavaString(units))), ("z", Tag::Byte(7))]),
        };
        let limits = Limits::default();
        let mut out = vec![0xe5];
        let error = Error {
            offset: 5,
            reason: "modified UTF-8 exceeds 65535 bytes",
        };
        assert_eq!(
            write_network_into(&root.tag, limits, &mut out),
            Err(error.clone())
        );
        assert_eq!(out, [0xe5]);
        assert_eq!(write_network(&root.tag, limits), Err(error));

        let named = [10, 0, 1, b'r', 8, 0, 1, b'a', 0, 0, 1, 0, 1, b'z', 7, 0];
        write_named_into(&root, limits, &mut out).unwrap();
        assert_eq!(out, [&[0xe5][..], &named].concat());
        assert_eq!(write_named(&root, limits).unwrap(), named);
    }

    #[test]
    fn append_writers_enforce_fresh_limits_and_roll_back_partial_writes() {
        let root = NamedTag {
            name: "r".into(),
            tag: Tag::List(vec![Tag::compound([("k", Tag::String("hi".into()))])]),
        };
        let check = |write: fn(&NamedTag, Limits, &mut Vec<u8>) -> Result<(), Error>,
                     expected: &[u8],
                     list_header_len| {
            let limits = Limits {
                max_bytes: expected.len(),
                max_nodes: 3,
                max_depth: 2,
            };
            let prefix = [0xe5; 32];
            let mut out = prefix.to_vec();
            for (limited, offset, reason) in [
                (
                    Limits {
                        max_bytes: expected.len() - 2,
                        ..limits
                    },
                    expected.len() - 2,
                    "byte limit exceeded",
                ),
                (
                    Limits {
                        max_nodes: 1,
                        ..limits
                    },
                    list_header_len,
                    "node limit exceeded",
                ),
                (
                    Limits {
                        max_depth: 1,
                        ..limits
                    },
                    list_header_len,
                    "depth limit exceeded",
                ),
            ] {
                assert_eq!(
                    write(&root, limited, &mut out),
                    Err(Error { offset, reason })
                );
                assert_eq!(out, prefix);
            }
            write(&root, limits, &mut out).unwrap();
            write(&root, limits, &mut out).unwrap();
            assert_eq!(out, [prefix.as_slice(), expected, expected].concat());
        };
        check(
            |root, limits, out| write_network_into(&root.tag, limits, out),
            &[9, 10, 0, 0, 0, 1, 8, 0, 1, b'k', 0, 2, b'h', b'i', 0],
            6,
        );
        check(
            write_named_into,
            &[
                9, 0, 1, b'r', 10, 0, 0, 0, 1, 8, 0, 1, b'k', 0, 2, b'h', b'i', 0,
            ],
            9,
        );
    }

    #[test]
    fn snbt_parses_typed_values() {
        let text = "{a:1b,b:[I;1,2],c:'x y',d:[{e:2.5f}],f:true,g:id}";
        let (tag, used) = parse_snbt(&format!("{text}rest")).unwrap();
        assert_eq!(used, text.len());
        assert_eq!(tag.get("a"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("b"), Some(&Tag::IntArray(vec![1, 2])));
        assert_eq!(tag.get("c"), Some(&Tag::String("x y".into())));
        assert_eq!(tag.get("f"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("g"), Some(&Tag::String("id".into())));
        let Some(Tag::List(d)) = tag.get("d") else {
            panic!()
        };
        assert_eq!(d[0].get("e"), Some(&Tag::Float(2.5f32.to_bits())));
    }
    #[test]
    fn snbt_nesting_is_bounded() {
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(parse_snbt(&nest(512)).is_ok());
        assert!(parse_snbt(&nest(513)).is_err());
        // Far past any limit it errs instead of overflowing the stack.
        assert!(parse_snbt(&nest(100_000)).is_err());
    }
    #[test]
    fn snbt_bare_words_stay_strings() {
        for word in ["nan", "NaN", "inf", "infd", "NaNf", "Infinityd", "nand"] {
            assert_eq!(
                parse_snbt(word).unwrap().0,
                Tag::String(JavaString::from(word)),
                "{word}"
            );
        }
        assert_eq!(
            parse_snbt("1e5").unwrap().0,
            Tag::Double(100000f64.to_bits())
        );
        assert_eq!(parse_snbt("1.5f").unwrap().0, Tag::Float(1.5f32.to_bits()));
        assert_eq!(parse_snbt("3b").unwrap().0, Tag::Byte(3));
        assert_eq!(parse_snbt("-2L").unwrap().0, Tag::Long(-2));
    }

    /// A bounded entry with a key twice or past its budget is left out unbuilt; the rest of
    /// the file, the same key under another parent or a parent of the same name deeper down,
    /// and the input read plainly are as before.
    #[test]
    fn a_bounded_entry_over_its_budget_or_with_a_repeated_key_is_left_out() {
        let budget = Bounded {
            parents: &[&["p"]],
            key: "b",
            max_bytes: 16,
            max_depth: 1,
        };
        let key = |out: &mut Vec<u8>, id: u8, name: &str| {
            out.push(id);
            out.extend((name.len() as u16).to_be_bytes());
            out.extend(name.as_bytes());
        };
        // {<parent>:{a:1b, b:<b>, c:3b}}
        let file = |parent: &str, b: &dyn Fn(&mut Vec<u8>)| {
            let mut out = vec![10, 0, 0];
            key(&mut out, 10, parent);
            key(&mut out, 1, "a");
            out.push(1);
            b(&mut out);
            key(&mut out, 1, "c");
            out.extend([3, 0, 0]);
            out
        };
        let twice = |out: &mut Vec<u8>| {
            key(out, 10, "b");
            out.extend([1, 0, 1, b'x', 1, 1, 0, 1, b'x', 2, 0]);
        };
        let big = |out: &mut Vec<u8>| {
            key(out, 7, "b");
            out.extend(20i32.to_be_bytes());
            out.extend([0; 20]);
        };
        // A list whose count the whole file could hold, but its budget cannot.
        let long_list = |out: &mut Vec<u8>| {
            key(out, 9, "b");
            out.push(1);
            out.extend(64i32.to_be_bytes());
            out.extend([0; 64]);
        };
        for b in [&twice as &dyn Fn(&mut Vec<u8>), &big, &long_list] {
            let raw = file("p", b);
            let (named, used, rejected) =
                read_named_bounded(&raw, Limits::default(), budget).unwrap();
            assert_eq!((used, rejected), (raw.len(), 1));
            let p = named.tag.get("p").unwrap();
            assert_eq!(p.get("b"), None);
            assert_eq!(
                (p.get("a"), p.get("c")),
                (Some(&Tag::Byte(1)), Some(&Tag::Byte(3)))
            );
            assert!(read_named_bounded(&raw[..raw.len() - 3], Limits::default(), budget).is_err());
        }
        let elsewhere = file("q", &twice);
        let (named, _, rejected) =
            read_named_bounded(&elsewhere, Limits::default(), budget).unwrap();
        let (plain, _) = read_named(&elsewhere, Limits::default()).unwrap();
        assert_eq!(
            (named, rejected),
            (plain.clone(), 0),
            "another parent's `b` reads as before"
        );
        let x = plain
            .tag
            .get("q")
            .and_then(|q| q.get("b"))
            .and_then(|b| b.get("x"));
        assert_eq!(x, Some(&Tag::Byte(2)), "Java keeps the last");
        // {q:{p:{b:{x:1b, x:2b}}}}: a `p` below the root is not the path's `p`.
        let mut nested = vec![10, 0, 0];
        key(&mut nested, 10, "q");
        nested.extend(&file("p", &twice)[3..]);
        nested.push(0);
        let (named, _, rejected) = read_named_bounded(&nested, Limits::default(), budget).unwrap();
        let (plain, _) = read_named(&nested, Limits::default()).unwrap();
        assert_eq!(
            (named, rejected),
            (plain, 0),
            "only the root's `p` is bounded"
        );
    }
}

#[cfg(test)]
mod ascii_string_tests {
    use super::*;

    /// A non-ASCII id, a modified-UTF NUL and an astral character survive `JavaString` and a
    /// compound key lookup: the ASCII widening is a shortcut for ASCII, not a replacement.
    #[test]
    fn non_ascii_nul_and_astral_strings_round_trip_through_keys() {
        for id in [
            "caf\u{e9}",
            "minecraft:\u{1F600}",
            "\u{4e16}\u{754c}",
            "a\u{0}b",
            "",
        ] {
            let string = JavaString::from(id);
            assert_eq!(string.to_string().unwrap(), id);

            // A compound keyed by the id answers to it, and to nothing else.
            let mut tag = Tag::compound([(string.clone(), Tag::Int(7))]);
            assert_eq!(tag.get(id), Some(&Tag::Int(7)), "{id}");
            assert_eq!(tag.get_mut(id), Some(&mut Tag::Int(7)), "{id}");
            assert_eq!(tag.get("minecraft:stone"), None);
        }
        // The NUL a modified-UTF stream writes as two bytes is one unit, as Java reads it.
        assert_eq!(modified_utf8(&[0xc0, 0x80]), Some(JavaString(vec![0])));
        // An unpaired surrogate is kept as the unit it is.
        let lone = JavaString(vec![0xd800]);
        assert!(lone.to_string().is_err());
        assert_eq!(lone.to_string_lossy(), "\u{fffd}");
    }
}

#[cfg(test)]
mod modified_utf8_ascii_tests {
    use super::*;

    /// The ASCII widening and the modified-UTF decoder agree with Java's `readUTF` on the shapes
    /// that are not plain ASCII: a two-byte NUL, a two-byte Latin-1 unit and a three-byte pair.
    #[test]
    fn non_ascii_modified_utf8_text_decodes_as_java_reads_it() {
        // NUL is written as two bytes, and is one unit.
        assert_eq!(modified_utf8(&[0xc0, 0x80]), Some(JavaString(vec![0])));
        // 'é' (U+00E9) as UTF-8 and as Java's modified UTF-8 are the same two bytes.
        assert_eq!(modified_utf8(&[0xc3, 0xa9]), Some(JavaString(vec![0xe9])));
        // U+1F600 is a surrogate pair, each unit written as three bytes.
        assert_eq!(
            modified_utf8(&[0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80]),
            Some(JavaString(vec![0xd83d, 0xde00]))
        );
        // Mixed ASCII and wide units keep their order.
        assert_eq!(
            modified_utf8(&[b'a', 0xc3, 0xa9, 0xc0, 0x80]),
            Some(JavaString(vec![0x61, 0xe9, 0]))
        );
        // A truncated sequence is not modified UTF-8, as `readUTF` refuses it.
        assert_eq!(modified_utf8(&[0xc3]), None);
        assert_eq!(modified_utf8(&[0xed, 0xa0]), None);
    }
}
