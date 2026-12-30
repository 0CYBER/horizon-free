//! The wire form of the API's plain data, for the wasm boundary: values written into and read
//! from one buffer. Native and wasm mods share the same encoding and layout identity.
//!
//! Everything is little-endian and self-delimiting: a length is a `u32` before its items, an
//! `Option` is a tag byte, an enum is a `u32` case then its fields, a record is its fields in
//! order. A reader trusts nothing: it checks every length against the bytes left and against the
//! smallest encoding of the items it promises, every tag against the cases the type has, strings
//! as UTF-8, and nesting against [`MAX_DEPTH`]. A bad input is a [`WireError`], never a panic and
//! never an allocation larger than the input can back.
//!
//! Derive [`Wire`](crate::Wire) on types that cross a target boundary. The derive encodes
//! fields in declaration order; checked constructors can use `#[wire(via = T)]`.
//! Hand-written implementations must keep their layout identity consistent with their encoding.
//!
//! A type that a published SDK has grows without refusing the mods built before: mark the new
//! field or enum case `#[wire(since = N, absent = value)]` with the next [`REVISION`]. The game
//! then speaks to each mod in the revision it was built with.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::Arc;

// hidden: transport plumbing used by generated boundary code.
#[doc(hidden)]
pub use crate::wire::wire_slots::{Id, Slots, Stale};
// hidden: resource transport implementation, not a mod-facing codec API.
#[doc(hidden)]
#[path = "wire_resources.rs"]
mod resources;
// hidden: transport plumbing used by generated boundary code.
#[doc(hidden)]
pub use resources::{ResourceAccess, Unsupported, install_resource_access};

/// Declares the transport's values and [`PROTOCOL`] from one list, so a value can't be added
/// or changed without changing the core layout.
macro_rules! protocol {
    ($($(#[doc = $doc:literal])* $name:ident: $ty:ty = $value:expr;)*) => {
        $(
            $(#[doc = $doc])*
            // hidden: transport plumbing used by generated boundary code.
            #[doc(hidden)]
            pub const $name: $ty = $value;
        )*
        /// Every value above, by name: mixed into the core layout, so that a change to one
        /// refuses every mod built before it.
        // hidden: transport plumbing used by generated boundary code.
        #[doc(hidden)]
        pub const PROTOCOL: &[(&str, u64)] = &[$((stringify!($name), $name as u64)),*];
    };
}

protocol! {
    /// The transport's version, bumped by hand when it changes in a way no value here shows:
    /// every mod built before is refused.
    CORE_VERSION: u32 = 1;
    /// The guest's start-up call: its input is the package list ([`InitInput`]).
    INIT: u32 = 0xFFFF_FF00;
    /// The guest's call to drop the handlers the game let go of: its input is their ids.
    RELEASE: u32 = 0xFFFF_FF01;
    /// The game's import freeing an object the mod held: its input is the id.
    HOST_RELEASE: u32 = 0xFFFF_FF02;
    /// The game's import taking a message from the mod (a panic's text): its input is a string.
    HOST_LOG: u32 = 0xFFFF_FF03;
    /// The game's question to a mod, when it loads, for every call the mod was built with
    /// (`call_layouts`): the answer is a [`CallsAnswer`].
    CALLS: u32 = 0xFFFF_FF04;
    /// The game's call preparing a prepared hook's stack.
    PREPARE: u32 = 0xFFFF_FF10;
    /// The game's call releasing a prepared stack.
    RELEASE_PREPARED: u32 = 0xFFFF_FF11;
    /// Prepared slots a mod holds at once; the game hands out slots below it.
    MAX_PREPARED_SLOTS: usize = 4096;
    /// The first point listener id: a mod's listener at its own point index `place` is
    /// `POINTS + place`, below [`POINT_SUBSCRIPTIONS`].
    POINTS: u32 = 0x8000_0000;
    /// The call answering a mod's point subscriptions.
    POINT_SUBSCRIPTIONS: u32 = 0xBFFF_FFFF;
    /// The end of the ids the points answer.
    POINTS_END: u32 = 0xC000_0000;
    /// A reply length saying the call was refused: its reason, a string, is at the pointer.
    REFUSED: u32 = u32::MAX;
    /// Words in a link group's shared state, the std member's `horizon_group_state`. The
    /// build tool writes the std member's array from this value, and the std member answers
    /// it (`horizon_group_words`), which the game checks.
    GROUP_WORDS: usize = 32;
    /// The group-state word pointing at the group's handler table.
    GROUP_WORD_HANDLERS: usize = 0;
    /// The group-state word counting the group's cache budget.
    GROUP_WORD_BUDGET: usize = 1;
    /// The group-state word that is non-zero while eviction callbacks run.
    GROUP_WORD_EVICTING: usize = 2;
    /// The first group-state word holding an eviction callback.
    GROUP_WORD_EVICT: usize = 3;
    /// The memory budget shared by every member's guest-side caches.
    GROUP_BUDGET_BYTES: usize = 256 << 20;
    /// Maximum static strings retained by either transport string table.
    MAX_STATIC_STRINGS: usize = 4096;
    /// Maximum bytes in one static API string (the existing interning bound).
    MAX_STATIC_STRING_BYTES: usize = 256;
    /// An absent `Option`'s tag, which generated code also writes for a borrowed shape.
    OPTION_NONE: u8 = 0;
    /// A present `Option`'s tag, before its value.
    OPTION_SOME: u8 = 1;
    /// A static string reply: the id of a string the guest already has.
    STATIC_KNOWN: u8 = 0;
    /// A static string reply: an id and the string it now stands for.
    STATIC_DEFINITION: u8 = 1;
    /// A static string reply: a string with no id ([`NO_STATIC_ID`]), the table being full.
    STATIC_UNCACHED: u8 = 2;
    /// The static string id meaning none: an uncached reply's id, and a guest's
    /// acknowledgement before it has decoded one.
    NO_STATIC_ID: u32 = u32::MAX;
}

/// The wire form's revision, one more with each SDK that has new `#[wire(since)]` marks. A mark
/// takes the number after the last published SDK's:
///
/// 1. `11cd4438` (2026-12-06), 2. `7ec3f5b4` (2026-12-13), 3. `c666da0c` (2026-12-19),
/// 4. `fe2aeab5` (2026-12-23), 5. `0342a42b` (2026-12-25), 6. `050b3041` (2026-12-27),
/// 7. `a397caea` (2026-12-28), 8. `fbf1ec3b` (2026-12-29), 9. the next one
///
/// No mod says which one it was built with: the game finds the revision whose call hashes are the
/// mod's own (`horizon-mod-wasm`'s `calls`), so a wrong mark refuses a mod instead of misreading it.
// hidden: transport plumbing used by the Wire derive.
#[doc(hidden)]
pub const REVISION: u32 = 9;

/// [`INIT`]'s input.
// hidden: transport plumbing used by generated boundary code.
// no wire: an alias; the type it names has its codec.
#[doc(hidden)]
pub type InitInput = Vec<crate::PackageInfo>;
/// [`RELEASE`]'s input.
// hidden: transport plumbing used by generated boundary code.
// no wire: an alias; the type it names has its codec.
#[doc(hidden)]
pub type ReleaseInput = Vec<Id>;
/// `Hooks::subscribed`'s answer as it crosses: each hook's name, priority and whether it
/// receives cancelled events.
// hidden: transport plumbing used by generated boundary code.
// no wire: an alias; the type it names has its codec.
#[doc(hidden)]
pub type SubscribedAnswer = Vec<(String, i32, bool)>;
/// A part's subscriptions (`BlockPart::block_subscribed`, …) as they cross: hook names.
// hidden: transport plumbing used by generated boundary code.
// no wire: an alias; the type it names has its codec.
#[doc(hidden)]
pub type SubscriptionAnswer = Vec<String>;
/// [`CALLS`]'s answer: each call's key, hash and whether it is an export.
// hidden: transport plumbing used by generated boundary code.
// no wire: an alias; the type it names has its codec.
#[doc(hidden)]
pub type CallsAnswer = Vec<(String, u64, bool)>;

/// What a mod and the game must agree on exactly, a hash the generator writes: the transport's
/// rules, its own payloads and the hand-written codecs. Each call is checked on its own, by
/// name (`call_layouts`), so a mod built before a call was added still loads.
// hidden: transport plumbing used by generated boundary code.
#[doc(hidden)]
pub use crate::WIRE_LAYOUT as LAYOUT;

/// Intern a static API string using the platform's bounded process-lifetime storage.
/// Refuses clearly when the platform resource socket has not been installed.
// hidden: transport plumbing used by generated boundary code.
#[doc(hidden)]
pub fn intern(value: &str) -> Result<&'static str, WireError> {
    resources::intern(value)
}

/// The deepest nesting of one value (a component of a component of…) a reader accepts.
///
/// Structural codecs refuse before entering level 33. `Tag` and `Text` use
/// stack-independent tree codecs to preserve their vanilla depth of 512.
/// Container iteration does not itself consume reader depth.
pub const MAX_DEPTH: u16 = 32;

/// Why a buffer is not a value of the type it was read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
// no wire: decoder and encoder diagnostics are returned locally, not encoded as values.
pub enum WireError {
    /// The buffer ends inside a value.
    Eof,
    /// A string is not UTF-8.
    Utf8,
    /// An enum case or option tag the type does not have.
    Tag(u32),
    /// A length longer than the rest of the buffer could hold.
    Length,
    /// Values nested deeper than [`MAX_DEPTH`].
    Depth,
    /// A value its type refuses (an unknown key, a count out of range), and why.
    Invalid(&'static str),
    /// Bytes left over after the value.
    Trailing,
    /// An enum case (`Type::Case`) added after the mod it is meant for was built.
    Newer(&'static str),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Eof => f.write_str("the data ends inside a value"),
            Self::Utf8 => f.write_str("a string is not UTF-8"),
            Self::Tag(tag) => write!(f, "case {tag} does not exist"),
            Self::Length => f.write_str("a length is longer than the data"),
            Self::Depth => f.write_str("values are nested too deeply"),
            Self::Invalid(why) => f.write_str(why),
            Self::Trailing => f.write_str("data left over after the value"),
            Self::Newer(what) => write!(f, "`{what}` is newer than the mod"),
        }
    }
}

impl std::error::Error for WireError {}

// exhaustive: wasm boundary plumbing that generated code builds field by field
/// A buffer values are written to. Reuse one to keep the allocation.
// no wire: owns a live encoding buffer and resource context.
pub struct Writer {
    bytes: Vec<u8>,
    error: Option<WireError>,
    limit: Option<usize>,
    depth: u16,
    /// The [`REVISION`] its reader has.
    revision: u32,
    /// The last value left out of a list because its reader has no such case.
    left_out: Option<&'static str>,
}

impl Default for Writer {
    fn default() -> Self {
        Self::for_revision(REVISION)
    }
}

impl Writer {
    /// Creates an empty writer with no byte limit.
    pub fn new() -> Self {
        Self::default()
    }
    /// Creates an empty writer for a reader built with `revision` of the wire form.
    // hidden: transport plumbing used by the wasm runtime.
    #[doc(hidden)]
    pub fn for_revision(revision: u32) -> Self {
        Self {
            bytes: Vec::new(),
            error: None,
            limit: None,
            depth: 0,
            revision,
            left_out: None,
        }
    }
    /// The revision its reader was built with; `clear` and `replace` keep it.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    pub fn revision(&self) -> u32 {
        self.revision
    }
    /// Whether its reader has what `revision` added.
    // hidden: transport plumbing used by the Wire derive.
    #[doc(hidden)]
    #[inline(always)]
    pub fn knows(&self, revision: u32) -> bool {
        self.revision >= revision
    }
    /// Case `index`'s number to its reader: less the cases before it that the reader lacks.
    /// `added` lists the cases with the revision that added each, in order.
    // hidden: transport plumbing used by the Wire derive.
    #[doc(hidden)]
    #[inline]
    pub fn case(&self, index: u32, added: &[(u32, u32)]) -> u32 {
        if self.knows(REVISION) {
            return index;
        }
        let missing = (added.iter())
            .filter(|(case, since)| *case < index && !self.knows(*since))
            .count();
        index - missing as u32
    }
    /// The last value it left out of a list since the last call, as [`WireError::Newer`] names it.
    // hidden: transport plumbing used by the wasm runtime.
    #[doc(hidden)]
    pub fn take_left_out(&mut self) -> Option<&'static str> {
        self.left_out.take()
    }
    /// A list for an older reader: a value it has no case for is left out, as its own SDK's game
    /// would have.
    #[cold]
    fn put_known<T>(&mut self, items: impl ExactSizeIterator<Item = T>, put: fn(T, &mut Self)) {
        if self.error.is_some() {
            return;
        }
        let count = self.bytes.len();
        self.put_len(items.len());
        let mut kept = 0u32;
        for item in items {
            let start = self.bytes.len();
            put(item, self);
            match self.error {
                Some(WireError::Newer(what)) => {
                    self.error = None;
                    self.left_out = Some(what);
                    self.bytes.truncate(start);
                }
                Some(_) => return,
                None => kept += 1,
            }
        }
        if let Some(count) = self.bytes.get_mut(count..count + 4) {
            count.copy_from_slice(&kept.to_le_bytes());
        }
    }
    /// Empties it, keeping its allocation and resetting any per-call error and byte limit.
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.error = None;
        self.limit = None;
    }
    /// Takes `buffer` as its storage, emptied, resetting the error and byte limit.
    pub fn replace(&mut self, mut buffer: Vec<u8>) {
        buffer.clear();
        self.bytes = buffer;
        self.error = None;
        self.limit = None;
    }
    /// The bytes written, leaving the writer's storage to the caller.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
    /// Borrows the bytes written so far; check `error` before sending them.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// Bound this call's encoded bytes. A refusal is recorded before any growth or copy.
    /// A new writer has no limit; `clear` and `replace` remove it.
    pub fn limit(&mut self, max_bytes: usize) {
        self.limit = Some(max_bytes);
        self.can_fit(0);
    }
    fn can_fit(&mut self, bytes: usize) -> bool {
        if self.error.is_some() {
            return false;
        }
        let fits = self.bytes.len().checked_add(bytes).is_some_and(|total| {
            total <= self.limit.unwrap_or(isize::MAX as usize) && total <= isize::MAX as usize
        });
        if !fits {
            self.fail(WireError::Length);
        }
        fits
    }
    /// Appends raw bytes without a length prefix.
    pub fn put_bytes(&mut self, bytes: &[u8]) {
        if self.can_fit(bytes.len()) {
            self.bytes.extend_from_slice(bytes);
        }
    }
    /// A string: its length, then its bytes.
    pub fn put_str(&mut self, text: &str) {
        let Some(bytes) = text.len().checked_add(4) else {
            self.fail(WireError::Length);
            return;
        };
        if !self.can_fit(bytes) {
            return;
        }
        self.put_len(text.len());
        self.put_bytes(text.as_bytes());
    }
    /// A list of `u16`: its count, then each item, in one pass (the bytes of `Vec<u16>`'s own form).
    pub(crate) fn put_u16s(&mut self, items: &[u16]) {
        u16::put_list(items, self);
    }
    /// A length or count.
    pub fn put_len(&mut self, len: usize) {
        match u32::try_from(len) {
            Ok(len) => self.put(&len),
            Err(_) => self.fail(WireError::Length),
        }
    }
    /// An optional borrowed value, written as the `Option` it stands for.
    pub fn put_opt<T: Put + ?Sized>(&mut self, value: Option<&T>) {
        match value {
            Some(value) => {
                self.put(&OPTION_SOME);
                self.put(value);
            }
            None => self.put(&OPTION_NONE),
        }
    }
    /// Encodes a borrowed value unless an earlier write failed.
    pub fn put<T: Put + ?Sized>(&mut self, value: &T) {
        if self.error.is_none() {
            value.put_to(self);
        }
    }
    /// Transfers owned resources while leaving plain data on the normal zero-copy path.
    pub fn put_owned<T: Wire>(&mut self, value: T) {
        if self.error.is_none() {
            value.put_owned(self);
        }
    }
    /// Writes one structural level, refusing before recursing past [`MAX_DEPTH`].
    pub fn nested(&mut self, write: impl FnOnce(&mut Self)) {
        if self.error.is_some() {
            return;
        }
        if self.depth >= MAX_DEPTH {
            self.fail(WireError::Depth);
            return;
        }
        self.depth += 1;
        write(self);
        self.depth -= 1;
    }
    /// The first encoding failure; callers refuse the call rather than sending partial bytes.
    pub fn error(&self) -> Option<WireError> {
        self.error
    }
    /// Records the first failure, preventing subsequent writes.
    pub fn fail(&mut self, error: WireError) {
        self.error.get_or_insert(error);
    }
    /// Resolves one resource, reserving its wire width before registry mutation.
    /// Any failure is recorded before returning, so partial messages are never sent.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    pub fn resource(&mut self, value: Box<dyn std::any::Any>) -> Result<Id, WireError> {
        self.can_fit(<Id as Wire>::MIN);
        if let Some(error) = self.error {
            return Err(error);
        }
        let result = resources::store(value);
        if let Err(error) = result {
            self.fail(error)
        }
        result
    }
    /// Reports a deliberate erased-view refusal without changing the native Option contract.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    pub fn refused(&self, handler: &str) {
        resources::refused(handler);
    }
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    pub fn put_resource(&mut self, value: Box<dyn std::any::Any>) {
        if let Ok(id) = self.resource(value) {
            self.put(&id)
        }
    }
}

/// A mutable hook argument, erased without changing its wire representation.
/// Replies are decoded completely before any field is assigned.
pub trait Record {
    /// Writes the argument into a hook call.
    fn encode(&self, out: &mut Writer);
    /// Applies one complete reply, refusing malformed or trailing bytes atomically.
    fn apply(&mut self, bytes: &[u8]) -> Result<(), WireError>;
}

// exhaustive: wasm boundary plumbing that generated code builds field by field
/// A call record refused before it can be encoded, such as an oversized owned snapshot.
/// It follows the normal Writer error path instead of sending a truncated call.
// no wire: borrows names from an encoding diagnostic.
pub struct Refused(pub WireError);
impl Record for Refused {
    fn encode(&self, out: &mut Writer) {
        out.fail(self.0);
    }
    fn apply(&mut self, _: &[u8]) -> Result<(), WireError> {
        Err(self.0)
    }
}

impl<T: Wire> Record for T {
    fn encode(&self, out: &mut Writer) {
        out.put(self);
    }
    fn apply(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        let mut input = Reader::new(bytes);
        let value = input.take()?;
        if !input.rest().is_empty() {
            return Err(WireError::Trailing);
        }
        *self = value;
        Ok(())
    }
}

// exhaustive: wasm boundary plumbing that generated code builds field by field
/// A hook record's writable fields, in declaration order. Sharing these tuple codecs avoids
/// generating and compiling a separate native codec for every named point record.
// no wire: borrowed call-field projection, encoded only by the call table.
pub struct Fields<T>(pub T);

// exhaustive: wasm boundary plumbing that generated code builds field by field
/// A field which crosses with a record but is not a declared writeback destination.
// no wire: borrowed call-field projection, not an owned value.
pub struct ReadOnly<T>(pub T);

// hidden: wasm boundary plumbing used by generated code, not a mod's API
#[doc(hidden)]
pub trait FieldSet {
    type Value;
    fn encode(&self, out: &mut Writer);
    fn take(input: &mut Reader<'_>) -> Result<Self::Value, WireError>;
    fn commit(&mut self, value: Self::Value);
}

impl FieldSet for () {
    type Value = ();
    fn encode(&self, _: &mut Writer) {}
    fn take(_: &mut Reader<'_>) -> Result<(), WireError> {
        Ok(())
    }
    fn commit(&mut self, _: ()) {}
}

impl<H: Wire, T: FieldSet> FieldSet for (&mut H, T) {
    type Value = (H, T::Value);
    fn encode(&self, out: &mut Writer) {
        out.put(&*self.0);
        self.1.encode(out);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self::Value, WireError> {
        Ok((input.take()?, T::take(input)?))
    }
    fn commit(&mut self, (head, tail): Self::Value) {
        *self.0 = head;
        self.1.commit(tail);
    }
}

impl<H: Wire, T: FieldSet> FieldSet for (ReadOnly<&H>, T) {
    type Value = (H, T::Value);
    fn encode(&self, out: &mut Writer) {
        out.put(self.0.0);
        self.1.encode(out);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self::Value, WireError> {
        Ok((input.take()?, T::take(input)?))
    }
    fn commit(&mut self, (_, tail): Self::Value) {
        self.1.commit(tail);
    }
}

impl<T: FieldSet> Record for Fields<T> {
    fn encode(&self, out: &mut Writer) {
        self.0.encode(out);
    }
    fn apply(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        let mut input = Reader::new(bytes);
        let value = T::take(&mut input)?;
        if !input.rest().is_empty() {
            return Err(WireError::Trailing);
        }
        self.0.commit(value);
        Ok(())
    }
}

// exhaustive: wasm boundary plumbing that generated code builds field by field
// hidden: wasm boundary plumbing used by generated code, not a mod's API
/// A checked append-only delta. Only the API's type-owned validation can create it.
#[doc(hidden)]
// no wire: writeback delta envelope, consumed by call-table validation rather than standalone decoding.
pub struct Append<T>(Vec<T>);
impl<T> Append<T> {
    pub(crate) fn new(values: Vec<T>) -> Self {
        Self(values)
    }
    pub(crate) fn into_vec(self) -> Vec<T> {
        self.0
    }
}
/// What can be written: every [`Wire`] value, and the borrowed forms a call passes
/// (`&str`, `&[T]`, `Option<&T>`), which are written as the owned value they stand for.
pub trait Put {
    /// Writes it.
    fn put_to(&self, out: &mut Writer);
}

impl<T: Wire> Put for T {
    fn put_to(&self, out: &mut Writer) {
        self.put(out);
    }
}

impl Put for str {
    fn put_to(&self, out: &mut Writer) {
        out.put_str(self);
    }
}

impl Wire for &str {
    const LAYOUT_SEED: u64 = layout_name("str");
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        out.put_str(self);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        intern(&input.take::<String>()?)
    }
}

impl<T: Put> Put for [T] {
    fn put_to(&self, out: &mut Writer) {
        if !out.knows(REVISION) {
            return out.put_known(self.iter(), |item, out| out.put(item));
        }
        out.put_len(self.len());
        for item in self {
            out.put(item);
        }
    }
}

// exhaustive: wasm boundary plumbing that generated code builds field by field
/// A buffer values are read from.
// no wire: borrows a live decoding buffer and resource context.
pub struct Reader<'a> {
    data: &'a [u8],
    depth: u16,
    /// The [`REVISION`] its writer has.
    revision: u32,
}

impl<'a> Reader<'a> {
    /// Reads values from a borrowed buffer without copying it.
    pub fn new(data: &'a [u8]) -> Self {
        Self::for_revision(data, REVISION)
    }
    /// Reads values that a side built with `revision` of the wire form wrote.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    pub fn for_revision(data: &'a [u8], revision: u32) -> Self {
        Self {
            data,
            depth: 0,
            revision,
        }
    }
    /// Whether its writer has what `revision` added.
    // hidden: transport plumbing used by the Wire derive.
    #[doc(hidden)]
    #[inline(always)]
    pub fn knows(&self, revision: u32) -> bool {
        self.revision >= revision
    }
    /// The case its writer's number stands for: the reverse of [`Writer::case`].
    // hidden: transport plumbing used by the Wire derive.
    #[doc(hidden)]
    #[inline]
    pub fn case(&mut self, added: &[(u32, u32)]) -> Result<u32, WireError> {
        let mut case = self.take::<u32>()?;
        if !self.knows(REVISION) {
            for (index, since) in added {
                if !self.knows(*since) && case >= *index {
                    case = case.checked_add(1).ok_or(WireError::Tag(case))?;
                }
            }
        }
        Ok(case)
    }
    /// The value a call gives back for `held`, which it was sent. A mod built before `T` grew
    /// knows only part of it: when `held` has more than that, its answer would lose the rest, so
    /// `held` stays as it is.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    #[inline]
    pub fn take_back<T: Wire>(&mut self, held: &T) -> Result<T, WireError> {
        if self.knows(REVISION) {
            return self.take();
        }
        self.take_back_older(held)
    }
    /// [`take_back`](Self::take_back) for a `held` that is written as a `T`.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    #[inline]
    pub fn take_back_as<T: Wire>(&mut self, held: &impl Put) -> Result<T, WireError> {
        if self.knows(REVISION) {
            return self.take();
        }
        self.take_back_older(held)
    }
    /// [`take_back`](Self::take_back) for an optional value: the answer has one when `held` does.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    pub fn take_back_opt<T: Wire>(
        &mut self,
        held: Option<&impl Put>,
    ) -> Result<Option<T>, WireError> {
        match (self.take::<bool>()?, held) {
            (true, Some(held)) => self.take_back_as(held).map(Some),
            (false, None) => Ok(None),
            _ => Err(WireError::Tag(u32::MAX)),
        }
    }
    /// What a mod built before `T` grew was sent of the list `held`; `None` when that was all of
    /// it. A mod that adds to a list hands these back before its own entries.
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    #[inline]
    pub fn known_of<T: Wire>(&self, held: &[T]) -> Result<Option<Vec<T>>, WireError> {
        if self.knows(REVISION) || held.is_empty() || !grown::<T>(self.revision)? {
            return Ok(None);
        }
        let mut sent = Writer::for_revision(self.revision);
        sent.put(held);
        if let Some(error) = sent.error {
            return Err(error);
        }
        Reader::for_revision(sent.bytes(), self.revision)
            .take()
            .map(Some)
    }
    #[cold]
    fn take_back_older<T: Wire>(&mut self, held: &(impl Put + ?Sized)) -> Result<T, WireError> {
        let answer = self.take()?;
        if !grown::<T>(self.revision)? {
            return Ok(answer);
        }
        let (mut whole, mut sent) = (Writer::new(), Writer::for_revision(self.revision));
        whole.put(held);
        sent.put(held);
        if let Some(error) = whole.error.or(sent.error) {
            return Err(error);
        }
        // What the mod knew of `held`, written out again: the same bytes when that was all of it.
        let mut known = Writer::new();
        known.put(&Reader::for_revision(sent.bytes(), self.revision).take::<T>()?);
        if known.bytes == whole.bytes {
            return Ok(answer);
        }
        Reader::decode(&whole.bytes)
    }
    /// The bytes not yet read.
    pub fn rest(&self) -> &'a [u8] {
        self.data
    }
    /// Takes exactly `len` bytes, refusing a length beyond the remaining buffer.
    pub fn take_bytes(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let (head, tail) = self.data.split_at_checked(len).ok_or(WireError::Eof)?;
        self.data = tail;
        Ok(head)
    }
    /// A length read before `items` values of at least `min` bytes each: refused when the rest
    /// of the buffer could not hold them, so no allocation outruns its input.
    pub fn take_len(&mut self, min: usize) -> Result<usize, WireError> {
        let len = u32::take(self)? as usize;
        match len.checked_mul(min.max(1)) {
            Some(needed) if needed <= self.data.len() || min == 0 && len <= self.data.len() => {
                Ok(len)
            }
            _ => Err(WireError::Length),
        }
    }
    /// Decodes one value from the current position.
    pub fn take<T: Wire>(&mut self) -> Result<T, WireError> {
        T::take(self)
    }
    /// Read one value from at most `max_bytes`, preserving the enclosing reader's depth and
    /// leaving the following value untouched. No nested allocation can outrun this byte window.
    pub fn bounded<T>(
        &mut self,
        max_bytes: usize,
        read: impl FnOnce(&mut Self) -> Result<T, WireError>,
    ) -> Result<T, WireError> {
        let data = self.data;
        let len = data.len().min(max_bytes);
        let mut inner = Self {
            data: &data[..len],
            depth: self.depth,
            revision: self.revision,
        };
        let value = read(&mut inner);
        self.data = &data[len - inner.data.len()..];
        value
    }
    /// A list of `u16` written by [`Writer::put_u16s`], read in one pass: the length is checked
    /// against the bytes left before anything is allocated.
    pub(crate) fn take_u16s(&mut self) -> Result<Vec<u16>, WireError> {
        let len = self.take_len(2)?;
        let bytes = self.take_bytes(len * 2)?;
        Ok(bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect())
    }
    /// A normal Wire list, with its element cap checked before allocating storage. `read`
    /// may impose a shared payload budget across its elements without a second list codec.
    pub fn list_with<T: Wire>(
        &mut self,
        max_items: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, WireError>,
    ) -> Result<Vec<T>, WireError> {
        let len = self.take_len(T::MIN)?;
        if len > max_items {
            return Err(WireError::Length);
        }
        let mut items = Vec::with_capacity(len);
        for _ in 0..len {
            items.push(read(self)?);
        }
        Ok(items)
    }
    // hidden: transport plumbing used by generated boundary code.
    #[doc(hidden)]
    pub fn take_resource<T: 'static>(&mut self) -> Result<T, WireError> {
        resources::load(self.take()?)
    }
    /// Reads one level down: the depth the value may nest to is [`MAX_DEPTH`].
    pub fn nested<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, WireError>,
    ) -> Result<T, WireError> {
        if self.depth >= MAX_DEPTH {
            return Err(WireError::Depth);
        }
        self.depth += 1;
        let value = read(self);
        self.depth -= 1;
        value
    }
    /// The whole of `data` as one `T`.
    pub fn decode<T: Wire>(data: &'a [u8]) -> Result<T, WireError> {
        let mut reader = Self::new(data);
        let value = T::take(&mut reader)?;
        match reader.data.is_empty() {
            true => Ok(value),
            false => Err(WireError::Trailing),
        }
    }
}

/// FNV-1a hash of an encoding name, independent of its source module.
// hidden: shared stable encoding hash primitive used by Wire derives.
#[doc(hidden)]
pub const fn layout_name(name: &str) -> u64 {
    let bytes = name.as_bytes();
    let mut hash = 0xcbf29ce484222325u64;
    let mut i = 0;
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u64).wrapping_mul(0x100000001b3);
        i += 1;
    }
    hash
}

/// Hash a handwritten leaf type's unqualified name.
// hidden: normalizes macro type arguments without tying encodings to source paths.
#[doc(hidden)]
pub const fn layout_seed(name: &str) -> u64 {
    let bytes = name.as_bytes();
    let mut start = 0;
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i - 1] == b':' && bytes[i] == b':' {
            start = i + 1;
        }
        i += 1;
    }
    let mut hash = 0xcbf29ce484222325u64;
    i = start;
    while i < bytes.len() {
        if bytes[i] != b' ' {
            hash = (hash ^ bytes[i] as u64).wrapping_mul(0x100000001b3);
        }
        i += 1;
    }
    hash
}

/// Compose a layout hash with a child encoding.
// hidden: shared stable encoding hash composition used by Wire derives.
#[doc(hidden)]
pub const fn layout_mix(mut hash: u64, child: u64) -> u64 {
    let bytes = child.to_le_bytes();
    let mut i = 0;
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u64).wrapping_mul(0x100000001b3);
        i += 1;
    }
    hash
}

thread_local! {
    /// The revision [`layout`](Wire::layout) describes.
    static LAYOUT_REVISION: std::cell::Cell<u32> = const { std::cell::Cell::new(REVISION) };
}

/// Whether the layout being described has what `revision` added.
// hidden: the Wire derive's and the hand-written codecs' side of `layouts_of`.
#[doc(hidden)]
pub fn layout_knows(revision: u32) -> bool {
    LAYOUT_REVISION.get() >= revision
}

/// Runs `describe`, in which every [`layout`](Wire::layout) is as `revision` had it.
// hidden: load-time compatibility identity of the mods built before.
#[doc(hidden)]
pub fn layouts_of<R>(revision: u32, describe: impl FnOnce() -> R) -> R {
    struct Restore(u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            LAYOUT_REVISION.set(self.0);
        }
    }
    let _restore = Restore(LAYOUT_REVISION.replace(revision));
    describe()
}

/// Whether `T` has parts that `revision` lacks; an error for one that holds a resource too, whose
/// bytes can't be compared.
fn grown<T: Wire>(revision: u32) -> Result<bool, WireError> {
    thread_local! {
        static GROWN: std::cell::RefCell<HashMap<(&'static str, u32), Result<bool, WireError>>> =
            std::cell::RefCell::default();
    }
    let name = std::any::type_name::<T>();
    if let Some(known) = GROWN.with_borrow(|grown| grown.get(&(name, revision)).copied()) {
        return known;
    }
    let (now, resource) = resource_layout::<T>();
    let then = layouts_of(revision, || T::layout(&mut Vec::new()));
    let grown = match now == then {
        true => Ok(false),
        false if resource => Err(WireError::Newer(name)),
        false => Ok(true),
    };
    GROWN.with_borrow_mut(|known| known.insert((name, revision), grown));
    grown
}

thread_local! {
    /// Set while a layout walk (`resource_layout`) reaches a resource handle's encoding.
    static RESOURCE_REACHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks the running layout walk as reaching a resource handle: what a handler's codec says
/// from its `layout`.
// hidden: the shared handler codec's side of `resource_layout`.
#[doc(hidden)]
pub fn reached_resource() {
    RESOURCE_REACHED.set(true);
}

/// `T`'s Wire layout, and whether any part of it is a resource handle (an erased handler such
/// as `Arc<dyn BlockPart>`): such a value crosses only as a handle into the resource scope of
/// one link group, never as data both targets read.
// hidden: the Part state declaration's capability check.
#[doc(hidden)]
pub fn resource_layout<T: Wire>() -> (u64, bool) {
    let outer = RESOURCE_REACHED.replace(false);
    let layout = T::layout(&mut Vec::new());
    (layout, RESOURCE_REACHED.replace(outer))
}

/// A type with a wire form.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no Wire form",
    label = "add #[derive(mod_api::Wire)] to it"
)]
pub trait Wire: Sized {
    /// Leaf seed only; composed encoding identity comes from `layout`.
    // hidden: leaf seed for handwritten encodings; not the composed layout identity.
    #[doc(hidden)]
    const LAYOUT_SEED: u64;
    /// Compose this encoding with its children, marking recursive visits.
    // hidden: load-time compatibility identity, including transitive fields and recursion.
    #[doc(hidden)]
    fn layout(_visiting: &mut Vec<&'static str>) -> u64 {
        Self::LAYOUT_SEED
    }
    /// The fewest bytes a value takes, so a length can be checked before anything is allocated.
    /// Test-only schema introspection for the handwritten codec regression cases.
    #[cfg(test)]
    fn __field_layouts() -> Option<Vec<(&'static str, u64)>> {
        None
    }
    /// Test-only tuple grouping, without adding encoding or framing.
    #[cfg(test)]
    fn __tuple_layouts() -> Option<Vec<u64>> {
        None
    }
    /// Minimum encoded size, used to reject impossible collection lengths.
    const MIN: usize;
    /// Encodes this value, recording failures on the writer.
    fn put(&self, out: &mut Writer);
    /// Consumes owned data when a resource's ownership must cross the boundary.
    fn put_owned(self, out: &mut Writer) {
        self.put(out);
    }
    /// Decodes one value, leaving any following bytes for the caller.
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError>;
    // hidden: internal Vec encoding specialization, not a mod-facing API
    /// Internal list codec; primitive numbers override this with a contiguous codec.
    #[doc(hidden)]
    fn put_list(items: &[Self], out: &mut Writer) {
        if !out.knows(REVISION) {
            return out.put_known(items.iter(), |item, out| item.put(out));
        }
        out.put_len(items.len());
        for item in items {
            item.put(out);
        }
    }
    // hidden: internal list encoding preserves per-item resource ownership transfer
    #[doc(hidden)]
    fn put_owned_list(items: Vec<Self>, out: &mut Writer) {
        if !out.knows(REVISION) {
            return out.put_known(items.into_iter(), |item, out| out.put_owned(item));
        }
        out.put_len(items.len());
        for item in items {
            out.put_owned(item);
        }
    }
    // hidden: internal Vec decoding specialization for contiguous numeric payloads
    #[doc(hidden)]
    fn take_list(input: &mut Reader<'_>) -> Result<Vec<Self>, WireError> {
        input.list_with(usize::MAX, Self::take)
    }
}

macro_rules! numbers {
    ($($ty:ty),*) => {$(
        impl Wire for $ty {
            const LAYOUT_SEED: u64 = crate::wire::layout_seed(stringify!($ty));
    const MIN: usize = std::mem::size_of::<$ty>();
            fn put(&self, out: &mut Writer) {
                out.put_bytes(&self.to_le_bytes());
            }
            fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
                let bytes = input.take_bytes(std::mem::size_of::<$ty>())?;
                Ok(<$ty>::from_le_bytes(bytes.try_into().expect("a fixed-size slice")))
            }
            fn put_list(items: &[Self], out: &mut Writer) {
                let Some(size) = items.len().checked_mul(<Self as Wire>::MIN).and_then(|n| n.checked_add(4)) else {
                    out.fail(WireError::Length);
                    return;
                };
                if !out.can_fit(size) { return; }
                out.put_len(items.len());
                #[cfg(target_endian = "little")]
                out.put_bytes(bytemuck::cast_slice(items));
                #[cfg(target_endian = "big")]
                for item in items { out.put_bytes(&item.to_le_bytes()); }
            }
            fn put_owned_list(items: Vec<Self>, out: &mut Writer) {
                Self::put_list(&items, out);
            }
            fn take_list(input: &mut Reader<'_>) -> Result<Vec<Self>, WireError> {
                let len = input.take_len(<Self as Wire>::MIN)?;
                let size = len.checked_mul(<Self as Wire>::MIN).ok_or(WireError::Length)?;
                let bytes = input.take_bytes(size)?;
                Ok(bytes.chunks_exact(<Self as Wire>::MIN).map(|chunk| {
                    Self::from_le_bytes(chunk.try_into().expect("a fixed-size chunk"))
                }).collect())
            }
        }
    )*};
}
numbers!(u8, i8, u16, i16, u32, i32, u64, i64, u128, i128, f32, f64);

/// A `usize` crosses as 64 bits: a guest's is 32.
impl Wire for usize {
    const LAYOUT_SEED: u64 = crate::wire::layout_seed(stringify!(usize));
    const MIN: usize = 8;
    fn put(&self, out: &mut Writer) {
        out.put(&(*self as u64));
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        usize::try_from(u64::take(input)?).map_err(|_| WireError::Invalid("a size too large"))
    }
}

impl Wire for bool {
    const LAYOUT_SEED: u64 = crate::wire::layout_seed(stringify!(bool));
    const MIN: usize = 1;
    fn put(&self, out: &mut Writer) {
        out.put(&u8::from(*self));
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        match u8::take(input)? {
            0 => Ok(false),
            1 => Ok(true),
            tag => Err(WireError::Tag(tag.into())),
        }
    }
}

impl Wire for char {
    const LAYOUT_SEED: u64 = crate::wire::layout_seed(stringify!(char));
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        out.put(&u32::from(*self));
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        char::from_u32(u32::take(input)?).ok_or(WireError::Invalid("not a character"))
    }
}

impl Wire for () {
    const LAYOUT_SEED: u64 = crate::wire::layout_seed(stringify!(()));
    const MIN: usize = 0;
    fn put(&self, _: &mut Writer) {}
    fn take(_: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(())
    }
}

impl Wire for String {
    const LAYOUT_SEED: u64 = layout_name("str");
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        out.put_str(self);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        let len = input.take_len(1)?;
        let bytes = input.take_bytes(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| WireError::Utf8)
    }
}

/// A mod's own text, owned once read: a `Cow<'static, str>` field is how the API takes either.
impl Wire for std::borrow::Cow<'_, str> {
    const LAYOUT_SEED: u64 = layout_name("str");
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        out.put_str(self);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        String::take(input).map(Self::Owned)
    }
}

impl Wire for Box<str> {
    const LAYOUT_SEED: u64 = layout_name("str");
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        out.put_str(self);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        String::take(input).map(String::into_boxed_str)
    }
}

impl Wire for Arc<str> {
    const LAYOUT_SEED: u64 = layout_name("str");
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        out.put_str(self);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        String::take(input).map(Arc::from)
    }
}

impl<T: Wire> Wire for Option<T> {
    const LAYOUT_SEED: u64 = layout_name("option");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        layout_mix(Self::LAYOUT_SEED, T::layout(visiting))
    }
    const MIN: usize = 1;
    fn put(&self, out: &mut Writer) {
        match self {
            None => out.put(&OPTION_NONE),
            Some(value) => {
                out.put(&OPTION_SOME);
                out.put(value);
            }
        }
    }
    fn put_owned(self, out: &mut Writer) {
        match self {
            Some(value) => {
                out.put(&OPTION_SOME);
                out.put_owned(value);
            }
            None => out.put(&OPTION_NONE),
        }
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        match u8::take(input)? {
            OPTION_NONE => Ok(None),
            OPTION_SOME => T::take(input).map(Some),
            tag => Err(WireError::Tag(tag.into())),
        }
    }
}

impl<T: Wire, E: Wire> Wire for Result<T, E> {
    const LAYOUT_SEED: u64 = layout_name("result");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        layout_mix(
            layout_mix(Self::LAYOUT_SEED, T::layout(visiting)),
            E::layout(visiting),
        )
    }
    const MIN: usize = 1;
    fn put(&self, out: &mut Writer) {
        match self {
            Ok(value) => {
                out.put(&0u8);
                out.put(value);
            }
            Err(error) => {
                out.put(&1u8);
                out.put(error);
            }
        }
    }
    fn put_owned(self, out: &mut Writer) {
        match self {
            Ok(value) => {
                out.put(&0u8);
                out.put_owned(value);
            }
            Err(error) => {
                out.put(&1u8);
                out.put_owned(error);
            }
        }
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        match u8::take(input)? {
            0 => T::take(input).map(Ok),
            1 => E::take(input).map(Err),
            tag => Err(WireError::Tag(tag.into())),
        }
    }
}

impl<T: Wire> Wire for Arc<[T]> {
    const LAYOUT_SEED: u64 = layout_name("list");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        layout_mix(Self::LAYOUT_SEED, T::layout(visiting))
    }
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        T::put_list(self, out);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        Vec::<T>::take(input).map(Into::into)
    }
}

impl<T: Wire> Wire for Box<[T]> {
    const LAYOUT_SEED: u64 = layout_name("list");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        layout_mix(Self::LAYOUT_SEED, T::layout(visiting))
    }
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        T::put_list(self, out);
    }
    fn put_owned(self, out: &mut Writer) {
        T::put_owned_list(self.into_vec(), out);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        Vec::<T>::take(input).map(Into::into)
    }
}

impl<T: Wire> Wire for Box<T> {
    const LAYOUT_SEED: u64 = layout_name("transparent");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        T::layout(visiting)
    }
    const MIN: usize = T::MIN;
    fn put(&self, out: &mut Writer) {
        out.nested(|out| (**self).put(out));
    }
    fn put_owned(self, out: &mut Writer) {
        out.nested(|out| out.put_owned(*self));
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        input.nested(T::take).map(Box::new)
    }
}

impl<T: Wire> Wire for Arc<T> {
    const LAYOUT_SEED: u64 = layout_name("transparent");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        T::layout(visiting)
    }
    const MIN: usize = T::MIN;
    fn put(&self, out: &mut Writer) {
        out.nested(|out| (**self).put(out));
    }
    fn put_owned(self, out: &mut Writer) {
        match Arc::try_unwrap(self) {
            Ok(value) => out.nested(|out| out.put_owned(value)),
            Err(shared) => shared.put(out),
        }
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        input.nested(T::take).map(Arc::new)
    }
}

impl<T: Wire> Wire for Vec<T> {
    const LAYOUT_SEED: u64 = layout_name("list");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        layout_mix(Self::LAYOUT_SEED, T::layout(visiting))
    }
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        T::put_list(self, out);
    }
    fn put_owned(self, out: &mut Writer) {
        T::put_owned_list(self, out);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        T::take_list(input)
    }
}

impl<T: Wire> Wire for VecDeque<T> {
    const LAYOUT_SEED: u64 = layout_name("list");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        layout_mix(Self::LAYOUT_SEED, T::layout(visiting))
    }
    const MIN: usize = 4;
    fn put(&self, out: &mut Writer) {
        if !out.knows(REVISION) {
            return out.put_known(self.iter(), |item, out| out.put(item));
        }
        out.put_len(self.len());
        for item in self {
            item.put(out);
        }
    }
    fn put_owned(self, out: &mut Writer) {
        if !out.knows(REVISION) {
            return out.put_known(self.into_iter(), |item, out| out.put_owned(item));
        }
        out.put_len(self.len());
        for item in self {
            out.put_owned(item);
        }
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        Vec::take(input).map(Into::into)
    }
}

impl<T: Wire, const N: usize> Wire for [T; N] {
    const LAYOUT_SEED: u64 = layout_name("array");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        layout_mix(layout_mix(Self::LAYOUT_SEED, T::layout(visiting)), N as u64)
    }
    const MIN: usize = T::MIN * N;
    fn put(&self, out: &mut Writer) {
        for item in self {
            item.put(out);
        }
    }
    fn put_owned(self, out: &mut Writer) {
        for item in self {
            out.put_owned(item);
        }
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        let mut items = Vec::with_capacity(N);
        for _ in 0..N {
            items.push(T::take(input)?);
        }
        items
            .try_into()
            .map_err(|_| WireError::Invalid("an array of the wrong length"))
    }
}

/// Sets and maps cross as a list of their entries; a key that repeats keeps the last.
macro_rules! sets {
    ($($ty:ident [$($bound:tt)+]),*) => {$(
        impl<T: Wire + $($bound)+> Wire for $ty<T> {
            const LAYOUT_SEED: u64 = layout_name("set");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 { layout_mix(Self::LAYOUT_SEED, T::layout(visiting)) }
    const MIN: usize = 4;
            fn put(&self, out: &mut Writer) {
                if !out.knows(REVISION) {
                    return out.put_known(self.iter(), |item, out| out.put(item));
                }
                out.put_len(self.len());
                for item in self {
                    item.put(out);
                }
            }
            fn put_owned(self, out: &mut Writer) {
                if !out.knows(REVISION) {
                    return out.put_known(self.into_iter(), |item, out| out.put_owned(item));
                }
                out.put_len(self.len());
                for item in self {
                    out.put_owned(item);
                }
            }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
                let len = input.take_len(T::MIN)?;
                let mut set = Self::default();
                for _ in 0..len {
                    set.insert(T::take(input)?);
                }
                Ok(set)
            }
        }
    )*};
}
sets!(BTreeSet[Ord], HashSet[Eq + Hash]);

macro_rules! maps {
    ($($ty:ident [$($bound:tt)+]),*) => {$(
        impl<K: Wire + $($bound)+, V: Wire> Wire for $ty<K, V> {
            const LAYOUT_SEED: u64 = layout_name("map");
    fn layout(visiting: &mut Vec<&'static str>) -> u64 { layout_mix(layout_mix(Self::LAYOUT_SEED, K::layout(visiting)), V::layout(visiting)) }
    const MIN: usize = 4;
            fn put(&self, out: &mut Writer) {
                if !out.knows(REVISION) {
                    return out.put_known(self.iter(), |(key, value), out| {
                        out.put(key);
                        out.put(value);
                    });
                }
                out.put_len(self.len());
                for (key, value) in self {
                    key.put(out);
                    value.put(out);
                }
            }
            fn put_owned(self, out: &mut Writer) {
                if !out.knows(REVISION) {
                    return out.put_known(self.into_iter(), |(key, value), out| {
                        out.put_owned(key);
                        out.put_owned(value);
                    });
                }
                out.put_len(self.len());
                for (key, value) in self {
                    out.put_owned(key);
                    out.put_owned(value);
                }
            }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
                let len = input.take_len(K::MIN + V::MIN)?;
                let mut map = Self::default();
                for _ in 0..len {
                    let key = K::take(input)?;
                    map.insert(key, V::take(input)?);
                }
                Ok(map)
            }
        }
    )*};
}
maps!(BTreeMap[Ord], HashMap[Eq + Hash]);

macro_rules! tuples {
    ($(($($name:ident),+)),*) => {$(
        #[allow(non_snake_case)]
        impl<$($name: Wire),+> Wire for ($($name,)+) {
            const LAYOUT_SEED: u64 = layout_name("tuple");
            #[cfg(test)]
            fn __tuple_layouts() -> Option<Vec<u64>> {
                let mut fields = Vec::new();
                $(if let Some(nested) = $name::__tuple_layouts() {
                    fields.extend(nested);
                } else { fields.push($name::layout(&mut vec![])); })+
                Some(fields)
            }

    fn layout(visiting: &mut Vec<&'static str>) -> u64 { { let h = Self::LAYOUT_SEED; $(let h = layout_mix(h, $name::layout(visiting));)+ h } }
    const MIN: usize = 0 $(+ $name::MIN)+;
            fn put(&self, out: &mut Writer) {
                let ($($name,)+) = self;
                $($name.put(out);)+
            }
            fn put_owned(self,out:&mut Writer) { let ($($name,)+)=self; $($name.put_owned(out);)+ }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
                Ok(($($name::take(input)?,)+))
            }
        }
    )*};
}
tuples!(
    (A),
    (A, B),
    (A, B, C),
    (A, B, C, D),
    (A, B, C, D, E),
    (A, B, C, D, E, F)
);

/// A duration as seconds and nanoseconds.
impl Wire for std::time::Duration {
    crate::wire::layout_fields!("secs" => u64, "nanos" => u32);
    const LAYOUT_SEED: u64 = crate::wire::layout_seed(stringify!(std::time::Duration));
    const MIN: usize = 12;
    fn put(&self, out: &mut Writer) {
        out.put(&self.as_secs());
        out.put(&self.subsec_nanos());
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        let secs = u64::take(input)?;
        let nanos = u32::take(input)?;
        match nanos < 1_000_000_000 {
            true => Ok(Self::new(secs, nanos)),
            false => Err(WireError::Invalid("nanoseconds past a second")),
        }
    }
}

// Checked encodings declare their written fields here rather than relying on the
// Rust representation (which may contain caches or validated constructor state).
macro_rules! layout_fields {
    // `=> since N` marks a case the wire form's revision N added.
    ($($field:literal => $ty:ty $(=> since $since:literal)?),* $(,)?) => {
        #[cfg(test)]
        fn __field_layouts() -> Option<Vec<(&'static str, u64)>> {
            Some(vec![$(($field, <$ty as $crate::wire::Wire>::layout(&mut vec![]))),*])
        }
        fn layout(visiting: &mut Vec<&'static str>) -> u64 {
            let identity = std::any::type_name::<Self>();
            if visiting.contains(&identity) { return crate::wire::layout_name("recursive"); }
            visiting.push(identity);
            let hash = Self::LAYOUT_SEED;
            $($(const { assert!($since <= crate::wire::REVISION) };)?)*
            $(let hash = if true $(&& crate::wire::layout_knows($since))? {
                crate::wire::layout_mix(crate::wire::layout_mix(hash, crate::wire::layout_name($field)), <$ty as $crate::wire::Wire>::layout(visiting))
            } else {
                hash
            };)*
            visiting.pop();
            hash
        }
    };
}

pub(crate) use layout_fields;

#[cfg(test)]
fn hook_id_runtime_reference() -> u64 {
    let names: &[&str] = &include!(concat!(env!("OUT_DIR"), "/hook_id_variant_names.rs"));
    let mut hash = layout_name("HookId");
    // Keep the independent reference as a runtime loop even in optimized tests.
    for name in std::hint::black_box(names) {
        hash = layout_mix(hash, layout_name(name));
    }
    layout_mix(layout_name("enum"), hash)
}

#[cfg(test)]
mod fieldless_enum_goldens;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod revision_tests;

#[cfg(test)]
mod depth_tests;
mod json_tree;
// hidden: the generated host glue calls it.
#[doc(hidden)]
pub mod published {
    pub use crate::published_forms::*;
}
mod tag_tree;
mod text_tree;
pub(crate) mod wire_handlers;
pub(crate) mod wire_slots;
pub(crate) mod wire_types;
