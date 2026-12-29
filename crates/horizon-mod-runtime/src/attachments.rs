//! Typed native-mod data attached to server-owned holders.
#[doc(hidden)]
pub mod index;
#[doc(hidden)]
mod index_key;
mod lifetime;
#[doc(hidden)]
pub mod observer;
mod owner;
mod query;
mod resident;

pub use owner::OwnerAttachmentType;
pub use query::{
    AttachmentBatch, AttachmentIter, AttachmentQuery, AttachmentRowError, AttachmentRowRef,
};

#[doc(hidden)]
pub use lifetime::{AttachmentLifetime, HasAttachmentLifetime};
#[doc(hidden)]
pub use resident::ResidentAttachments;

use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    fmt,
    hash::Hash,
    sync::{Arc, Mutex, OnceLock, Weak},
};

use horizon_core::nbt::{Compound, JavaString, Tag};

// A borrowed comparison view preserves Java's UTF-16 ordering without building keys.
trait AttachmentKeyView {
    fn namespace(&self) -> Utf16Units<'_>;
    fn name(&self) -> Utf16Units<'_>;
}
enum Utf16Units<'a> {
    Owned(std::iter::Copied<std::slice::Iter<'a, u16>>),
    Borrowed(std::str::EncodeUtf16<'a>),
}
impl Utf16Units<'_> {
    fn cmp(self, other: Self) -> std::cmp::Ordering {
        // Select the concrete iterators once, not for every UTF-16 unit.
        match (self, other) {
            (Self::Owned(left), Self::Owned(right)) => left.cmp(right),
            (Self::Owned(left), Self::Borrowed(right)) => left.cmp(right),
            (Self::Borrowed(left), Self::Owned(right)) => left.cmp(right),
            (Self::Borrowed(left), Self::Borrowed(right)) => left.cmp(right),
        }
    }
}
impl AttachmentKeyView for (JavaString, JavaString) {
    fn namespace(&self) -> Utf16Units<'_> {
        Utf16Units::Owned(self.0.0.iter().copied())
    }
    fn name(&self) -> Utf16Units<'_> {
        Utf16Units::Owned(self.1.0.iter().copied())
    }
}
impl AttachmentKeyView for (&str, &str) {
    fn namespace(&self) -> Utf16Units<'_> {
        Utf16Units::Borrowed(self.0.encode_utf16())
    }
    fn name(&self) -> Utf16Units<'_> {
        Utf16Units::Borrowed(self.1.encode_utf16())
    }
}
impl PartialEq for dyn AttachmentKeyView + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for dyn AttachmentKeyView + '_ {}
impl PartialOrd for dyn AttachmentKeyView + '_ {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for dyn AttachmentKeyView + '_ {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.namespace()
            .cmp(other.namespace())
            .then_with(|| self.name().cmp(other.name()))
    }
}
impl<'a> std::borrow::Borrow<dyn AttachmentKeyView + 'a> for (JavaString, JavaString) {
    fn borrow(&self) -> &(dyn AttachmentKeyView + 'a) {
        self
    }
}

// no wire: owned by the lower runtime crate, which cannot depend on mod_api's derive;
// mod_api supplies the explicit tagged Wire implementation, including bounded static text.
/// An attachment operation could not be completed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttachmentError {
    /// The holder does not exist or is unavailable on this side.
    MissingHolder,
    /// The key was used with a different Rust type.
    TypeMismatch,
    /// The saved value could not be decoded.
    Decode,
    /// The value could not be encoded.
    Encode,
    /// A namespace in the saved compound is not a compound.
    InvalidNamespace,
    /// Copy-on-death requires a serializer.
    InvalidCopyPolicy,
    /// Syncing to clients requires a serializer.
    InvalidSyncPolicy,
    /// The holder's physical storage is temporarily extracted or lifted.
    /// Retry after the current pass; the refused store writes no value.
    HolderBusy,
    /// This physical holder family has no attachment lifetime storage; retrying cannot help.
    /// Stable lowercase family names: mob, item, orb, projectile, armorstand,
    /// itemframe, painting, boat, minecart, other, fangs, crystal, dragon, tnt,
    /// falling, rocket, trident, spawner, cloud, cushion, knot, player, hook,
    /// dragonpart.
    UnsupportedHolder(&'static str),
    /// The holder is lent read-only (for example a hit's victim or causing entity);
    /// reads succeed, while writes and default insertion are refused without running callbacks.
    ReadOnlyHolder,
}

/// NBT key reserved for server-owned attachment maps.
pub const ATTACHMENTS_KEY: &str = "horizon:attachments";

/// Read the reserved compound without replacing an invalid saved value.
pub fn attachment_compound(tag: Option<&Tag>) -> Result<Option<&Compound>, AttachmentError> {
    match tag {
        None => Ok(None),
        Some(Tag::Compound(compound)) => Ok(Some(compound)),
        Some(_) => Err(AttachmentError::InvalidNamespace),
    }
}

/// A server holder in the host's current dimension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
// no wire: runtime-owned selector; mod_api supplies its explicit tagged Wire codec.
pub enum Holder {
    Entity(u32),
    Player(u128),
    BlockEntity([i32; 3]),
    Chunk([i32; 2]),
    Level,
    /// A detached player's map, available only during its clone hook.
    OriginalPlayer(u64),
}

/// Whether borrowing a map may create publication authority for a new value.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
// no wire: host-local storage access intent, never a cross-target payload.
pub enum AttachmentAccess {
    /// Inspection, removal or sync: never create a registration.
    Existing,
    /// A validated value is about to be stored, including an inserted default.
    Store,
}

/// The game's access to each holder's map: every [`AttachmentStore`] answers through it.
pub trait AttachmentHost {
    fn attachments(
        &mut self,
        holder: Holder,
        access: AttachmentAccess,
    ) -> Result<&mut Attachments, AttachmentError>;
    /// A read-only borrow of `holder`'s map, for holders lent only for inspection (such as a
    /// hit's victim or causing entity). Default `None`.
    fn read_only_attachments(&self, holder: Holder) -> Option<&Attachments> {
        let _ = holder;
        None
    }
    /// Resolve a subscribed owner on a live server. Detached maps and local client
    /// writes have no listener. Never call mod code while storage is borrowed.
    fn attachment_listener(&self, _namespace: &str) -> Option<&'static str> {
        None
    }
}

/// A value of a mod's own type, as the holder keeps it: shared, so a copy of the holder's map
/// copies no value.
// no wire: host-local erased Arc value; attachment values cross through their registered codec.
pub type AttachmentValue = Arc<dyn Any + Send + Sync>;

/// How a policy-checked type declared its value: what saving, respawning and syncing do with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// no wire: runtime-owned policy; mod_api supplies its explicit field-wise Wire codec.
pub struct AttachmentPolicy {
    pub copy_on_death: bool,
    pub sync: bool,
}

/// What comes with a stored value: its saved form (`None` for a type with no codec), its type's
/// policy, and why it is stored.
#[derive(Clone, Debug, PartialEq)]
// no wire: runtime-owned saved form; mod_api supplies its explicit NBT-aware Wire codec.
pub struct AttachmentForm {
    pub encoded: Option<Compound>,
    pub policy: AttachmentPolicy,
    pub write: AttachmentWrite,
}

/// Why a value is stored, which decides what else changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
// no wire: runtime-owned write intent; mod_api supplies its explicit tagged Wire codec.
pub enum AttachmentWrite {
    /// A saved value just decoded: nothing else changes.
    Decoded,
    /// The type's default, inserted by a read: clients hear of it if the type syncs.
    Default,
    /// A value a mod set: clients hear of it if the type syncs, and the saved form it replaces
    /// is dropped.
    Set,
}

/// The current server's holders' values, erased to what crosses any boundary: the typed
/// [`AttachmentType`] methods are built on it, for a native mod and a wasm mod alike.
pub trait AttachmentStore {
    /// Whether `holder` keeps a value under `namespace:name`, saved or decoded.
    fn holds(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<bool, AttachmentError>;
    /// The value under `namespace:name` if it has been decoded.
    fn decoded(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<Option<AttachmentValue>, AttachmentError>;
    /// The saved form under `namespace:name` if it hasn't been decoded yet.
    fn saved(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<Option<Compound>, AttachmentError>;
    /// Keep `value` under `namespace:name`, with what comes with it.
    fn store(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
        value: AttachmentValue,
        form: AttachmentForm,
    ) -> Result<(), AttachmentError>;
    /// Drop the value under `namespace:name`, saved or decoded; clients hear of it if `sync`.
    fn discard(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
        sync: bool,
    ) -> Result<(), AttachmentError>;
    /// Send the value under `namespace:name` to the clients that see the holder again.
    fn queue_sync(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<(), AttachmentError>;
    /// Send the value under `namespace:name`, now and on every later change, to the holder
    /// player's own client and to nobody else ([`OwnerAttachmentType`]). A value that is
    /// already the owner's is sent again only if `resend`. A store without sync sends nothing.
    fn sync_to_owner(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
        resend: bool,
    ) -> Result<(), AttachmentError> {
        let _ = (holder, namespace, name, resend);
        Ok(())
    }
    /// Whether `holder` is lent read-only: reads succeed without caching decoded values, while
    /// writes refuse with [`AttachmentError::ReadOnlyHolder`].
    fn read_only(&mut self, holder: Holder) -> bool {
        let _ = holder;
        false
    }
}

impl<H: AttachmentHost + ?Sized> AttachmentStore for H {
    fn read_only(&mut self, holder: Holder) -> bool {
        self.read_only_attachments(holder).is_some()
    }
    fn holds(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<bool, AttachmentError> {
        if let Some(map) = self.read_only_attachments(holder) {
            return Ok(Attachments::holds(map, namespace, name));
        }
        Ok(Attachments::holds(
            self.attachments(holder, AttachmentAccess::Existing)?,
            namespace,
            name,
        ))
    }
    fn decoded(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<Option<AttachmentValue>, AttachmentError> {
        if let Some(map) = self.read_only_attachments(holder) {
            return Attachments::decoded(map, namespace, name);
        }
        Attachments::decoded(
            self.attachments(holder, AttachmentAccess::Existing)?,
            namespace,
            name,
        )
    }
    fn saved(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<Option<Compound>, AttachmentError> {
        if let Some(map) = self.read_only_attachments(holder) {
            return Attachments::saved(map, namespace, name);
        }
        Attachments::saved(
            self.attachments(holder, AttachmentAccess::Existing)?,
            namespace,
            name,
        )
    }
    fn store(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
        value: AttachmentValue,
        form: AttachmentForm,
    ) -> Result<(), AttachmentError> {
        if self.read_only_attachments(holder).is_some() {
            return Err(AttachmentError::ReadOnlyHolder);
        }
        let AttachmentForm {
            encoded,
            policy,
            write,
        } = form;
        if matches!(holder, Holder::OriginalPlayer(_)) {
            return Err(AttachmentError::MissingHolder);
        }
        let listener = match write {
            AttachmentWrite::Decoded => None,
            _ => self.attachment_listener(namespace),
        };
        let map = self.attachments(holder, AttachmentAccess::Store)?;
        Attachments::store(
            map,
            namespace,
            name,
            Decoded {
                value,
                encoded,
                policy,
                owner_sync: false,
            },
            write,
        );
        if let Some(owner) = listener {
            map.queue_notice(owner, namespace, name);
        }
        Ok(())
    }
    fn discard(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
        sync: bool,
    ) -> Result<(), AttachmentError> {
        if self.read_only_attachments(holder).is_some() {
            return Err(AttachmentError::ReadOnlyHolder);
        }
        if matches!(holder, Holder::OriginalPlayer(_)) {
            return Err(AttachmentError::MissingHolder);
        }
        let listener = self.attachment_listener(namespace);
        let map = self.attachments(holder, AttachmentAccess::Existing)?;
        if let Some(owner) = listener
            && Attachments::holds(map, namespace, name)
        {
            map.queue_notice(owner, namespace, name);
        }
        Attachments::discard(map, namespace, name, sync);
        Ok(())
    }
    fn queue_sync(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
    ) -> Result<(), AttachmentError> {
        if self.read_only_attachments(holder).is_some() {
            return Err(AttachmentError::ReadOnlyHolder);
        }
        Attachments::queue_sync(
            self.attachments(holder, AttachmentAccess::Existing)?,
            namespace,
            name,
        );
        Ok(())
    }
    fn sync_to_owner(
        &mut self,
        holder: Holder,
        namespace: &str,
        name: &str,
        resend: bool,
    ) -> Result<(), AttachmentError> {
        if self.read_only_attachments(holder).is_some() {
            return Err(AttachmentError::ReadOnlyHolder);
        }
        if matches!(holder, Holder::OriginalPlayer(_)) {
            return Err(AttachmentError::MissingHolder);
        }
        Attachments::sync_to_owner(
            self.attachments(holder, AttachmentAccess::Existing)?,
            namespace,
            name,
            resend,
        );
        Ok(())
    }
}

/// The optional on-disk representation of an attachment.
// no wire: host-local encoder/decoder function pointers, not cross-target values.
pub struct AttachmentCodec<T> {
    pub encode: fn(&T) -> Result<Compound, AttachmentError>,
    pub decode: fn(&Compound) -> Result<T, AttachmentError>,
}

/// A mod-defined attachment key and its value's behavior.
// no wire: host-local key with callback pointers; attachment calls cross by namespace/name and codec.
pub struct AttachmentType<T: 'static> {
    pub namespace: &'static str,
    pub name: &'static str,
    pub default: fn() -> T,
    pub codec: Option<AttachmentCodec<T>>,
    pub copy_on_death: bool,
    /// Send the value to the clients that see the holder; needs a codec.
    pub sync: bool,
}

impl<T> AttachmentType<T> {
    fn policy(&self) -> AttachmentPolicy {
        AttachmentPolicy {
            copy_on_death: self.copy_on_death,
            sync: self.sync,
        }
    }
    fn decode(&self, saved: &Compound) -> Result<T, AttachmentError> {
        (self.codec.as_ref().ok_or(AttachmentError::Decode)?.decode)(saved)
    }
    fn validate_policy(&self) -> Result<(), AttachmentError> {
        if self.copy_on_death && self.codec.is_none() {
            return Err(AttachmentError::InvalidCopyPolicy);
        }
        if self.sync && self.codec.is_none() {
            return Err(AttachmentError::InvalidSyncPolicy);
        }
        Ok(())
    }
}

/// One attachment's new state for a client; `None` means removed.
#[derive(Clone, Debug, PartialEq)]
pub struct AttachmentSync {
    pub namespace: JavaString,
    pub name: JavaString,
    pub value: Option<Compound>,
}

impl<T: Clone + Send + Sync + 'static> AttachmentType<T> {
    /// Read a value, inserting its default if absent except on an original-player snapshot;
    /// see `get_existing`.
    pub fn get<S: AttachmentStore + ?Sized>(
        &self,
        store: &mut S,
        holder: Holder,
    ) -> Result<T, AttachmentError> {
        if let Some(value) = self.get_existing(store, holder)? {
            return Ok(value);
        }
        if store.read_only(holder) {
            return Err(AttachmentError::ReadOnlyHolder);
        }
        let value = (self.default)();
        if !matches!(holder, Holder::OriginalPlayer(_)) {
            self.keep(store, holder, value.clone(), AttachmentWrite::Default)?;
        }
        Ok(value)
    }
    /// Whether a holder carries a value, like NeoForge's `hasData`; never inserts the default.
    pub fn has<S: AttachmentStore + ?Sized>(
        &self,
        store: &mut S,
        holder: Holder,
    ) -> Result<bool, AttachmentError> {
        store.holds(holder, self.namespace, self.name)
    }
    /// Read a value only if present, like `getExistingData`; a saved value decodes once.
    pub fn get_existing<S: AttachmentStore + ?Sized>(
        &self,
        store: &mut S,
        holder: Holder,
    ) -> Result<Option<T>, AttachmentError> {
        self.validate_policy()?;
        if let Some(value) = store.decoded(holder, self.namespace, self.name)? {
            return value
                .downcast_ref::<T>()
                .cloned()
                .map(Some)
                .ok_or(AttachmentError::TypeMismatch);
        }
        let Some(saved) = store.saved(holder, self.namespace, self.name)? else {
            return Ok(None);
        };
        let value = self.decode(&saved)?;
        if !matches!(holder, Holder::OriginalPlayer(_)) && !store.read_only(holder) {
            self.keep(store, holder, value.clone(), AttachmentWrite::Decoded)?;
        }
        Ok(Some(value))
    }
    /// Read the decoded value through `read` without cloning it: what a read of one part of a
    /// large value costs. A saved value that has not decoded yet is not decoded, so `read` sees
    /// none where `get_existing` would decode one.
    pub fn with_decoded<S: AttachmentStore + ?Sized, R>(
        &self,
        store: &mut S,
        holder: Holder,
        read: impl FnOnce(Option<&T>) -> R,
    ) -> Result<R, AttachmentError> {
        self.validate_policy()?;
        let value = store.decoded(holder, self.namespace, self.name)?;
        Ok(read(value.as_ref().and_then(|v| v.downcast_ref::<T>())))
    }
    /// Replace a value on an existing holder. A key already decoded as a different type is
    /// rejected.
    pub fn set<S: AttachmentStore + ?Sized>(
        &self,
        store: &mut S,
        holder: Holder,
        value: T,
    ) -> Result<(), AttachmentError> {
        if store.read_only(holder) {
            return Err(AttachmentError::ReadOnlyHolder);
        }
        self.validate_policy()?;
        if let Some(old) = store.decoded(holder, self.namespace, self.name)?
            && !old.is::<T>()
        {
            return Err(AttachmentError::TypeMismatch);
        }
        self.keep(store, holder, value, AttachmentWrite::Set)
    }
    /// Remove a value from an existing holder. A saved value that does not decode is removed
    /// too, and its error returned.
    pub fn remove<S: AttachmentStore + ?Sized>(
        &self,
        store: &mut S,
        holder: Holder,
    ) -> Result<Option<T>, AttachmentError> {
        if !self.has(store, holder)? {
            return Ok(None);
        }
        if store.read_only(holder) {
            return Err(AttachmentError::ReadOnlyHolder);
        }
        let value = self.get_existing(store, holder);
        store.discard(holder, self.namespace, self.name, self.sync)?;
        value
    }
    /// Send the current value to the clients that see the holder.
    pub fn sync_data<S: AttachmentStore + ?Sized>(
        &self,
        store: &mut S,
        holder: Holder,
    ) -> Result<(), AttachmentError> {
        self.validate_policy()?;
        if self.sync {
            if store.read_only(holder) {
                return Err(AttachmentError::ReadOnlyHolder);
            }
            store.queue_sync(holder, self.namespace, self.name)?;
        }
        Ok(())
    }
    fn keep<S: AttachmentStore + ?Sized>(
        &self,
        store: &mut S,
        holder: Holder,
        value: T,
        write: AttachmentWrite,
    ) -> Result<(), AttachmentError> {
        let encoded = self
            .codec
            .as_ref()
            .map(|codec| (codec.encode)(&value))
            .transpose()?;
        let value: AttachmentValue = Arc::new(value);
        let form = AttachmentForm {
            encoded,
            policy: self.policy(),
            write,
        };
        store.store(holder, self.namespace, self.name, value, form)
    }
}

/// A decoded value with its saved form and its type's policy.
struct Decoded {
    value: AttachmentValue,
    encoded: Option<Compound>,
    policy: AttachmentPolicy,
    /// Synced to the holder player's own client only; never set beside `policy.sync`.
    owner_sync: bool,
}

/// The saved flag of an owner-only value. Beside `sync`, it keeps the value from the others.
const OWNER_SYNC: &str = "owner_sync";

/// The saved form of a decoded value: its encoding and the policies it was
/// declared with. `None` when the type has no codec.
fn envelope(value: &Decoded) -> Option<Compound> {
    value.encoded.as_ref().map(|encoded| {
        let mut envelope = Compound::new();
        envelope.insert("value".into(), Tag::Compound(encoded.clone()));
        if value.policy.copy_on_death {
            envelope.insert("copy_on_death".into(), Tag::Byte(1));
        }
        if value.policy.sync {
            envelope.insert("sync".into(), Tag::Byte(1));
        }
        if value.owner_sync {
            envelope.insert(OWNER_SYNC.into(), Tag::Byte(1));
        }
        envelope
    })
}
fn raw_value(raw: &Compound) -> Option<&Compound> {
    match raw.get(&"value".into()) {
        Some(Tag::Compound(value)) => Some(value),
        _ => None,
    }
}

enum Entry {
    Raw { saved: Compound, reads: ReadCache },
    Decoded(Decoded),
}

/// An immutable attachment binding shared by a holder and its snapshots.
/// Query reads may cache decoded values, but never change the canonical raw/decoded state.
#[doc(hidden)]
#[non_exhaustive]
// no wire: host-local retained binding with erased decoded state, not a wire payload.
pub struct AttachmentEntry {
    state: Entry,
}

// Separate Rust types can read the same raw binding without claiming its canonical type.
// Each successful type gets a stable borrowed value; failed decodes are not cached.
#[derive(Default)]
struct ReadCache {
    value: OnceLock<AttachmentValue>,
    next: OnceLock<Box<ReadCache>>,
}

impl AttachmentEntry {
    /// Rebuild a transferred saved binding for lazy typed reads.
    #[doc(hidden)]
    pub fn from_saved(saved: Compound) -> Self {
        Self::raw(saved)
    }

    /// Capture the saved envelope, if this binding has a codec.
    #[doc(hidden)]
    pub fn saved(&self) -> Option<Compound> {
        match &self.state {
            Entry::Raw { saved, .. } => Some(saved.clone()),
            Entry::Decoded(value) => envelope(value),
        }
    }

    fn raw(saved: Compound) -> Self {
        Self {
            state: Entry::Raw {
                saved,
                reads: ReadCache::default(),
            },
        }
    }
    /// Borrow a value for a query without inserting a default, storing a decoded value,
    /// or changing saved policies or sync state. Decoded bindings never fall back to NBT.
    pub fn read<T: Send + Sync + 'static>(
        &self,
        key: &AttachmentType<T>,
    ) -> Result<&T, AttachmentError> {
        key.validate_policy()?;
        self.read_validated(key)
    }

    fn read_validated<T: Send + Sync + 'static>(
        &self,
        key: &AttachmentType<T>,
    ) -> Result<&T, AttachmentError> {
        match &self.state {
            Entry::Decoded(value) => value
                .value
                .downcast_ref()
                .ok_or(AttachmentError::TypeMismatch),
            Entry::Raw { saved, reads } => {
                let mut cache = reads;
                loop {
                    let value = match cache.value.get() {
                        Some(value) => value,
                        None => {
                            let value = Arc::new(
                                key.decode(raw_value(saved).ok_or(AttachmentError::Decode)?)?,
                            );
                            // Another reader may have initialized this slot with its type.
                            let _ = cache.value.set(value);
                            cache.value.get().expect("cache initialized")
                        }
                    };
                    if let Some(value) = value.downcast_ref() {
                        return Ok(value);
                    }
                    cache = cache.next.get_or_init(Default::default);
                }
            }
        }
    }
    /// The encoded value, as clients receive it.
    fn synced_value(&self) -> Option<&Compound> {
        match &self.state {
            Entry::Raw { saved, .. } => raw_value(saved),
            Entry::Decoded(value) => value.encoded.as_ref(),
        }
    }
    fn is_synced(&self) -> bool {
        match &self.state {
            Entry::Raw { saved, .. } => {
                matches!(saved.get(&"sync".into()), Some(Tag::Byte(1))) && !self.is_owner_synced()
            }
            Entry::Decoded(value) => value.policy.sync,
        }
    }
    fn is_owner_synced(&self) -> bool {
        match &self.state {
            Entry::Raw { saved, .. } => matches!(saved.get(&OWNER_SYNC.into()), Some(Tag::Byte(1))),
            Entry::Decoded(value) => value.owner_sync,
        }
    }
    /// This binding with the same value, synced to its owner only.
    fn owner_synced(&self) -> Self {
        match &self.state {
            Entry::Raw { saved, .. } => {
                let mut saved = saved.clone();
                saved.insert(OWNER_SYNC.into(), Tag::Byte(1));
                Self::raw(saved)
            }
            Entry::Decoded(value) => Self {
                state: Entry::Decoded(Decoded {
                    value: value.value.clone(),
                    encoded: value.encoded.clone(),
                    policy: AttachmentPolicy {
                        sync: false,
                        ..value.policy
                    },
                    owner_sync: true,
                }),
            },
        }
    }
}

struct AttachmentChange<'a> {
    key: &'a index::AttachmentKey,
    entry: Option<&'a Arc<AttachmentEntry>>,
}

trait AttachmentPublisher: Send + Sync {
    fn publish(&self, changes: &[AttachmentChange<'_>]);
    fn unregister(&self) -> bool;
}

struct IndexedAttachments<H> {
    index: Weak<Mutex<index::AttachmentIndex<H>>>,
    owner: index::AttachmentOwner<H>,
}

impl<H: Copy + Eq + Hash + Send + Sync> AttachmentPublisher for IndexedAttachments<H> {
    fn publish(&self, changes: &[AttachmentChange<'_>]) {
        if let Some(index) = self.index.upgrade() {
            let retired = {
                let mut index = index.lock().unwrap();
                let mut retired = index::AttachmentChange::new(());
                for change in changes {
                    retired.merge(match change.entry {
                        Some(entry) => index.set(&self.owner, change.key, entry.clone()),
                        None => index.remove(&self.owner, change.key),
                    });
                }
                retired
            };
            retired.into_result();
        }
    }

    fn unregister(&self) -> bool {
        self.index.upgrade().is_some_and(|index| {
            let change = {
                let mut index = index.lock().unwrap();
                index.unregister(&self.owner)
            };
            change.into_result()
        })
    }
}

/// Shared authority for one indexed map registration. Cloning or dropping the handle
/// has no effect; authoritative lifetime owners must explicitly unregister it.
#[doc(hidden)]
#[derive(Clone)]
#[non_exhaustive]
pub struct AttachmentRegistration {
    publisher: Arc<dyn AttachmentPublisher>,
}

impl AttachmentRegistration {
    /// Retire only this registration. A stale handle cannot unload its replacement,
    /// and subsequent writes through the retired map cannot restore membership.
    pub fn unregister(&self) -> bool {
        self.publisher.unregister()
    }

    /// Whether two handles refer to the same registration.
    pub fn same_registration(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.publisher, &other.publisher)
    }
}

// The recipient's mod ID and the two parts of the attachment key. Kept in
// the map so transaction rollback restores queued notices along with values.
type Notice = (&'static str, String, String);

/// The data held by one entity, block entity, chunk or level.
#[derive(Default)]
// no wire: host-local canonical map and publication authority; only saved values cross the boundary.
pub struct Attachments {
    entries: BTreeMap<index::AttachmentKey, Arc<AttachmentEntry>>,
    // Keep malformed or otherwise unrecognized NBT exactly as it was read.
    // Empty holders need no shared allocation.
    raw: Option<Arc<Compound>>,
    // Keys to send to clients at the next flush; never saved.
    pending: BTreeSet<(JavaString, JavaString)>,
    // The same for the holder player's own client.
    owner_pending: BTreeSet<(JavaString, JavaString)>,
    // Only a subscribed write allocates the set.
    #[expect(
        clippy::box_collection,
        reason = "Boxing the optional notice set keeps the cost per idle holder to one pointer"
    )]
    notices: Option<Box<BTreeSet<Notice>>>,
    registration: Option<AttachmentRegistration>,
}

// Save/journal/COW copies are detached. Moves alone preserve publication authority.
impl Clone for Attachments {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            raw: self.raw.clone(),
            pending: self.pending.clone(),
            owner_pending: self.owner_pending.clone(),
            notices: self.notices.clone(),
            registration: None,
        }
    }
}

impl fmt::Debug for Attachments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachments")
            .field("keys", &self.entries.keys())
            .finish()
    }
}

/// A lone map answers for any holder.
impl AttachmentHost for Attachments {
    fn attachments(
        &mut self,
        _: Holder,
        _: AttachmentAccess,
    ) -> Result<&mut Attachments, AttachmentError> {
        Ok(self)
    }
}

impl Attachments {
    fn queue_notice(&mut self, owner: &'static str, namespace: &str, name: &str) {
        self.notices
            .get_or_insert_default()
            .insert((owner, namespace.into(), name.into()));
    }

    /// Server-side notices to deliver once all storage borrows have ended.
    #[doc(hidden)]
    pub fn take_notices(&mut self) -> impl Iterator<Item = Notice> + use<> {
        self.notices.take().into_iter().flat_map(|set| *set)
    }

    /// Names a client's next replacement snapshot can retire, without decoding values.
    #[doc(hidden)]
    pub fn keys(&self) -> impl Iterator<Item = &(JavaString, JavaString)> {
        self.entries.keys()
    }

    /// Whether stored attachment memberships exist, excluding preserved unknown NBT.
    #[doc(hidden)]
    pub fn has_index_entries(&self) -> bool {
        !self.entries.is_empty()
    }

    /// Whether this map retains an index publisher. Detached clones do not.
    /// This is not a residency check: storage must rebind on installation or scope
    /// changes, and retire membership explicitly on unload.
    #[doc(hidden)]
    pub fn has_index_binding(&self) -> bool {
        self.registration.is_some()
    }

    /// Detach and retire a publisher when its owning boundary rolls back a binding.
    #[doc(hidden)]
    pub fn unbind_index(&mut self) {
        if let Some(registration) = self.registration.take() {
            registration.unregister();
        }
    }

    /// Detach the publisher without retiring it, for a caller that retires it later: the
    /// index keeps the map's rows as they are now, and later writes no longer reach them.
    #[doc(hidden)]
    pub fn take_index_binding(&mut self) -> Option<AttachmentRegistration> {
        self.registration.take()
    }

    /// Install this authoritative map in key order, invalidating any prior binding
    /// for the holder. Rebind a detached COW map before its first attachment write.
    /// The weak publisher does not keep the dimension alive. Map Drop never unloads;
    /// storage must retire the returned handle or use trusted index `unload`.
    #[doc(hidden)]
    pub fn bind_index<H: Copy + Eq + Hash + Send + Sync + 'static>(
        &mut self,
        index: &Arc<Mutex<index::AttachmentIndex<H>>>,
        holder: H,
    ) -> AttachmentRegistration {
        let change = {
            let mut index = index.lock().unwrap();
            index.register(
                holder,
                self.entries
                    .iter()
                    .map(|(key, entry)| (key.clone(), entry.clone())),
            )
        };
        let owner = change.into_result();
        let registration = AttachmentRegistration {
            publisher: Arc::new(IndexedAttachments {
                index: Arc::downgrade(index),
                owner,
            }),
        };
        self.registration = Some(registration.clone());
        registration
    }

    /// Restore content (including saved data and queued sync) without detaching the
    /// current live registration. Any binding on `replacement` is discarded, not
    /// retired. Unchanged entries keep their index slots and shared row backing.
    #[doc(hidden)]
    pub fn replace_contents(&mut self, mut replacement: Self) {
        replacement.registration = self.registration.take();
        let previous = std::mem::replace(self, replacement);
        if let Some(registration) = &self.registration {
            let changes: Vec<_> = previous
                .entries
                .keys()
                .filter(|key| !self.entries.contains_key(*key))
                .map(|key| AttachmentChange { key, entry: None })
                .chain(self.entries.iter().map(|(key, entry)| AttachmentChange {
                    key,
                    entry: Some(entry),
                }))
                .collect();
            registration.publisher.publish(&changes);
        }
    }

    // All canonical entry mutations publish the same Arc the map keeps. Retain the
    // replaced entry until after publication releases the index lock.
    fn write_entry(&mut self, key: index::AttachmentKey, entry: Arc<AttachmentEntry>) {
        use std::collections::btree_map::Entry;
        let (slot, previous) = match self.entries.entry(key) {
            Entry::Occupied(mut slot) => {
                let previous = slot.insert(entry);
                (slot, Some(previous))
            }
            Entry::Vacant(slot) => (slot.insert_entry(entry), None),
        };
        if let Some(registration) = &self.registration {
            registration.publisher.publish(&[AttachmentChange {
                key: slot.key(),
                entry: Some(slot.get()),
            }]);
        }
        drop(previous);
    }

    fn remove_entry(&mut self, key: &index::AttachmentKey) {
        let previous = self.entries.remove(key);
        if let Some(registration) = &self.registration {
            let change = AttachmentChange { key, entry: None };
            registration.publisher.publish(&[change]);
        }
        drop(previous);
    }

    /// Read the namespaced attachment compound, leaving unknown data intact.
    pub fn from_nbt(raw: Compound) -> Self {
        let mut result = Self::default();
        for (namespace, tag) in &raw {
            if let Tag::Compound(names) = tag {
                for (name, value) in names {
                    if let Tag::Compound(value) = value {
                        result.entries.insert(
                            (namespace.clone(), name.clone()),
                            Arc::new(AttachmentEntry::raw(value.clone())),
                        );
                    }
                }
            }
        }
        result.raw = (!raw.is_empty()).then(|| Arc::new(raw));
        result
    }
    /// `Entity.load` on an entity whose constructing listeners already set values: each saved
    /// attachment replaces the value there and the others stay, so saved data wins. Unknown
    /// saved data is kept as `from_nbt` keeps it.
    #[doc(hidden)]
    pub fn read_saved_over(&mut self, raw: Compound) {
        let saved = Self::from_nbt(raw);
        for (key, entry) in saved.entries {
            self.write_entry(key, entry);
        }
        let Some(saved_raw) = saved.raw else {
            return;
        };
        let Some(own) = &mut self.raw else {
            self.raw = Some(saved_raw);
            return;
        };
        let own = Arc::make_mut(own);
        for (namespace, tag) in saved_raw.iter() {
            match (own.get_mut(namespace), tag) {
                (Some(Tag::Compound(names)), Tag::Compound(saved_names)) => {
                    for (name, value) in saved_names {
                        names.insert(name.clone(), value.clone());
                    }
                }
                _ => {
                    own.insert(namespace.clone(), tag.clone());
                }
            }
        }
    }
    /// Encode changed values, preserving raw entries and unrecognized tags.
    pub fn to_nbt(&self) -> Compound {
        let mut raw = self.raw.as_deref().cloned().unwrap_or_default();
        for ((namespace, name), entry) in &self.entries {
            let value = match &entry.state {
                Entry::Raw { saved, .. } => Some(saved.clone()),
                Entry::Decoded(value) => envelope(value),
            };
            if let Some(value) = value {
                let tag = raw
                    .entry(namespace.clone())
                    .or_insert_with(|| Tag::Compound(Compound::new()));
                let Tag::Compound(names) = tag else {
                    unreachable!("attachment namespace checked before mutation");
                };
                names.insert(name.clone(), Tag::Compound(value));
            }
        }
        raw
    }
    /// Copy opted-in values through their disk encoding for a player respawn.
    pub fn copy_on_death(&self) -> Result<Self, AttachmentError> {
        let mut copy = Self::default();
        for (key, entry) in &self.entries {
            let encoded = match &entry.state {
                Entry::Raw { saved, .. }
                    if matches!(saved.get(&"copy_on_death".into()), Some(Tag::Byte(1))) =>
                {
                    Some(saved.clone())
                }
                Entry::Decoded(value) if value.policy.copy_on_death => {
                    Some(envelope(value).ok_or(AttachmentError::InvalidCopyPolicy)?)
                }
                _ => None,
            };
            if let Some(encoded) = encoded {
                copy.entries
                    .insert(key.clone(), Arc::new(AttachmentEntry::raw(encoded)));
            }
        }
        Ok(copy)
    }
    /// The shared immutable binding, without decoding or inserting a value.
    #[doc(hidden)]
    pub fn entry(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<Option<&Arc<AttachmentEntry>>, AttachmentError> {
        self.check_namespace(namespace)?;
        Ok(self
            .entries
            .get(&(namespace, name) as &dyn AttachmentKeyView))
    }
    /// Whether a value is stored, saved or set, without decoding or inserting it.
    fn holds(&self, namespace: &str, name: &str) -> bool {
        self.entries
            .contains_key(&(namespace, name) as &dyn AttachmentKeyView)
    }
    /// Refuse a namespace whose saved form isn't a compound: nothing under it can be read or
    /// written without losing it.
    fn check_namespace(&self, namespace: &str) -> Result<(), AttachmentError> {
        thread_local! {
            static NAMESPACE: std::cell::RefCell<JavaString> = Default::default();
        }
        let invalid = self.raw.as_ref().is_some_and(|raw| {
            NAMESPACE.with_borrow_mut(|key| {
                key.0.clear();
                key.0.extend(namespace.encode_utf16());
                raw.get(key)
                    .is_some_and(|tag| !matches!(tag, Tag::Compound(_)))
            })
        });
        match invalid {
            true => Err(AttachmentError::InvalidNamespace),
            _ => Ok(()),
        }
    }
    fn decoded(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<Option<AttachmentValue>, AttachmentError> {
        Ok(
            match self.entry(namespace, name)?.map(|entry| &entry.state) {
                Some(Entry::Decoded(value)) => Some(value.value.clone()),
                _ => None,
            },
        )
    }
    fn saved(&self, namespace: &str, name: &str) -> Result<Option<Compound>, AttachmentError> {
        match self.entry(namespace, name)?.map(|entry| &entry.state) {
            Some(Entry::Raw { saved, .. }) => raw_value(saved)
                .cloned()
                .map(Some)
                .ok_or(AttachmentError::Decode),
            _ => Ok(None),
        }
    }
    fn store(&mut self, namespace: &str, name: &str, mut value: Decoded, write: AttachmentWrite) {
        // UTF-8 byte length is an upper bound on UTF-16 units. Reserve once
        // instead of repeatedly growing the short key buffers during encoding.
        let [owned_namespace, owned_name] = [namespace, name].map(|text| {
            let mut units = Vec::with_capacity(text.len());
            if text.is_ascii() {
                units.extend(text.bytes().map(u16::from));
            } else {
                units.extend(text.encode_utf16());
            }
            JavaString(units)
        });
        let key = (owned_namespace, owned_name);
        // An owner-only value stays the owner's, unless a type that syncs to everyone writes
        // it. Reading it through such a type changes nothing.
        let owned = self.entries.get(&key).is_some_and(|e| e.is_owner_synced());
        value.policy.sync &= !(owned && write == AttachmentWrite::Decoded);
        let sync = value.policy.sync;
        let owner_sync = owned && !sync;
        value.owner_sync = owner_sync;
        let pending =
            (write != AttachmentWrite::Decoded && (sync || owner_sync)).then(|| key.clone());
        self.write_entry(
            key,
            Arc::new(AttachmentEntry {
                state: Entry::Decoded(value),
            }),
        );
        if let Some(key) = pending {
            if sync {
                self.pending.insert(key);
            } else {
                self.owner_pending.insert(key);
            }
        }
        if write == AttachmentWrite::Set {
            self.remove_saved(namespace, name);
        }
    }
    fn discard(&mut self, namespace: &str, name: &str, sync: bool) {
        let key: (JavaString, JavaString) = (namespace.into(), name.into());
        if self.entries.get(&key).is_some_and(|e| e.is_owner_synced()) {
            self.owner_pending.insert(key.clone());
        }
        self.remove_entry(&key);
        if sync {
            self.pending.insert(key);
        }
        self.remove_saved(namespace, name);
    }
    fn remove_saved(&mut self, namespace: &str, name: &str) {
        if let Some(raw) = &mut self.raw
            && let Some(Tag::Compound(names)) = Arc::make_mut(raw).get_mut(&namespace.into())
        {
            names.remove(&name.into());
        }
    }
    fn queue_sync(&mut self, namespace: &str, name: &str) {
        let key = (namespace.into(), name.into());
        if self.entries.get(&key).is_some_and(|e| e.is_owner_synced()) {
            self.owner_pending.insert(key);
        } else {
            self.pending.insert(key);
        }
    }
    fn sync_to_owner(&mut self, namespace: &str, name: &str, resend: bool) {
        // Every owner-only read asks: look the key up without building it.
        let marked = self
            .entries
            .get(&(namespace, name) as &dyn AttachmentKeyView)
            .filter(|entry| !entry.is_owner_synced())
            .map(|entry| (entry.is_synced(), Arc::new(entry.owner_synced())));
        if marked.is_none() && !resend {
            return;
        }
        let key: (JavaString, JavaString) = (namespace.into(), name.into());
        if let Some((was_synced, entry)) = marked {
            if was_synced {
                // The others drop the value they were sent.
                self.pending.insert(key.clone());
            }
            self.write_entry(key.clone(), entry);
        }
        self.owner_pending.insert(key);
    }
    /// The changes to send to every client that sees the holder since the last call: the
    /// current value of each queued key, or `None` for one that is gone or is its owner's only.
    pub fn take_sync_changes(&mut self) -> Vec<AttachmentSync> {
        let pending = std::mem::take(&mut self.pending);
        self.changes(pending, |entry| !entry.is_owner_synced())
    }
    /// The same for the holder player's own client only, sent after those.
    pub fn take_owner_sync_changes(&mut self) -> Vec<AttachmentSync> {
        let pending = std::mem::take(&mut self.owner_pending);
        self.changes(pending, |_| true)
    }
    fn changes(
        &self,
        pending: BTreeSet<(JavaString, JavaString)>,
        sent: impl Fn(&AttachmentEntry) -> bool,
    ) -> Vec<AttachmentSync> {
        pending
            .into_iter()
            .map(|key| {
                let value = self
                    .entries
                    .get(&key)
                    .filter(|entry| sent(entry))
                    .and_then(|entry| entry.synced_value())
                    .cloned();
                AttachmentSync {
                    namespace: key.0,
                    name: key.1,
                    value,
                }
            })
            .collect()
    }
    /// Every value synced to all, for a client that starts seeing the holder.
    pub fn synced(&self) -> Vec<AttachmentSync> {
        self.values(AttachmentEntry::is_synced)
    }
    /// Every value synced to the holder player's own client only.
    pub fn owner_synced(&self) -> Vec<AttachmentSync> {
        self.values(AttachmentEntry::is_owner_synced)
    }
    fn values(&self, sent: impl Fn(&AttachmentEntry) -> bool) -> Vec<AttachmentSync> {
        self.entries
            .iter()
            .filter(|(_, entry)| sent(entry))
            .filter_map(|((namespace, name), entry)| {
                Some(AttachmentSync {
                    namespace: namespace.clone(),
                    name: name.clone(),
                    value: Some(entry.synced_value()?.clone()),
                })
            })
            .collect()
    }
    /// Client side: keep what the server sent, decoded by the next `get`.
    pub fn apply_sync(&mut self, change: AttachmentSync) {
        let key = (change.namespace, change.name);
        let entry = change.value.map(|value| {
            let raw = [("value".into(), Tag::Compound(value))].into();
            Arc::new(AttachmentEntry::raw(raw))
        });
        match entry {
            Some(entry) => self.write_entry(key, entry),
            None => self.remove_entry(&key),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod borrowed_key_tests;
