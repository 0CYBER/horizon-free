//! Capabilities whose handler trait a mod defines, across native and wasm mods
//! (horizon-rust/horizon#27537; `docs/design/mod-api/mod-extensions.md`, "Capabilities across
//! targets"). A trait marked `#[mod_api::extension]` gets an [`Extension`] form, and a key made
//! with `CapabilityKey::extension` (or the item or entity form) keeps each provider twice: as
//! itself, which a mod on its own target and in its own wasm group calls directly, and as a
//! crossing provider ([`BlockExtensionProvider`] and its item and entity forms) whose handlers
//! answer encoded calls ([`ExtensionHandler`]). A mod on the other target, or in another wasm
//! group, takes the crossing form and calls the handler through the macro's proxy.
use super::*;
use crate::wire::{Reader, Wire, WireError, Writer};
use std::any::TypeId;

/// A capability handler trait marked `#[mod_api::extension]`, which a capability's providers
/// answer across native and wasm mods. The macro implements it for `dyn Trait`; a mod doesn't.
pub trait Extension: Send + Sync + 'static {
    /// The trait's name, for messages.
    const NAME: &'static str;
    /// Two copies agree on the protocol version, trait name, method names and the Wire layout
    /// of each argument and answer, in order.
    fn identity() -> u64;
    /// `handler`, a handler on the other side, as the trait: each method is an encoded call.
    fn proxy(handler: Box<dyn ExtensionHandler>) -> Box<Self>;
    /// Makes call `method`, with its encoded `args`, on `handler` and answers its encoded
    /// answer in `Some`, even for `()`. An unknown method or invalid arguments return `None`
    /// ([`extension_unanswered`]).
    fn serve(
        handler: &Self,
        host: &mut dyn ServerHost,
        method: u32,
        args: &[u8],
    ) -> Option<Vec<u8>>;
}

/// What a proxy's call answers when the transport returned no reply, `call` naming the
/// trait and method. The transport can't tell a stopped provider from an unhandled call.
///
/// Outside a transaction, the answer type's default: nothing the provider wrote can be undone
/// then, and the caller goes on as with a handler that did nothing. In an open transaction, a
/// panic: as a handler's own panic would on one side, it unwinds through `host.transaction`,
/// which aborts, so nothing the provider wrote before it stopped is committed by a caller that
/// took the default for a no-op.
// hidden: called by the code `#[mod_api::extension]` writes.
#[doc(hidden)]
#[track_caller]
pub fn extension_unanswered<T: Default>(host: &mut dyn ServerHost, call: &str) -> T {
    failed_call(host, call, CallFailure::NoReply)
}

enum CallFailure {
    NoReply,
    MalformedReply(WireError),
}

impl std::fmt::Display for CallFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoReply => f.write_str("the provider returned no reply"),
            Self::MalformedReply(error) => write!(f, "malformed reply: {error}"),
        }
    }
}

#[cold]
#[track_caller]
fn failed_call<T: Default>(host: &mut dyn ServerHost, call: &str, failure: CallFailure) -> T {
    if host.transaction_lifecycle() == crate::TransactionLifecycle::Open {
        panic!(
            "{call} wasn't answered: {failure}. The open transaction is \
             aborted, so nothing it wrote is kept"
        );
    }
    T::default()
}

/// A reply arrived but could not be decoded as the method's return type.
// hidden: called by the code `#[mod_api::extension]` writes.
#[doc(hidden)]
#[track_caller]
pub fn extension_malformed_reply<T: Default>(
    host: &mut dyn ServerHost,
    call: &str,
    error: WireError,
) -> T {
    failed_call(host, call, CallFailure::MalformedReply(error))
}

/// Diagnose invalid arguments on the serving side, before the wire's `None` loses the cause.
// hidden: called by the code `#[mod_api::extension]` writes.
#[doc(hidden)]
#[cold]
pub fn extension_invalid_arguments(call: &str, error: WireError) -> Option<Vec<u8>> {
    log::warn!("{call} wasn't served: malformed arguments: {error}");
    None
}

/// A handler of an [`Extension`] trait as it crosses between native and wasm mods: each call is
/// the method's index and its encoded arguments, and answers the encoded answer. Only the
/// generated proxies call it.
pub trait ExtensionHandler: Send + Sync {
    /// `Some` carries a completed call's bytes, which can be empty. A failed call returns `None`.
    fn call(&self, host: &mut dyn ServerHost, method: u32, args: &[u8]) -> Option<Vec<u8>>;
}

/// A block or block entity provider of an [`Extension`] capability as it crosses.
pub trait BlockExtensionProvider: Send + Sync {
    /// The handler for the block or block entity at `at`, or none.
    fn provide(
        &self,
        host: &mut dyn ServerHost,
        at: BlockSide,
    ) -> Option<Box<dyn ExtensionHandler>>;
}

/// An item provider of an [`Extension`] capability as it crosses.
pub trait ItemExtensionProvider: Send + Sync {
    /// The handler for the stack at `at`, or none.
    fn provide(
        &self,
        host: &mut dyn ServerHost,
        at: &ItemPlace,
    ) -> Option<Box<dyn ExtensionHandler>>;
}

/// An entity provider of an [`Extension`] capability as it crosses: the lookup's context comes
/// encoded.
pub trait EntityExtensionProvider: Send + Sync {
    /// The handler for `entity`, asked with the encoded `context`, or none.
    fn provide(
        &self,
        host: &mut dyn ServerHost,
        entity: EntityRef,
        context: &[u8],
    ) -> Option<Box<dyn ExtensionHandler>>;
}

/// How an extension key's provider `L` (`Arc<dyn BlockCapabilityProvider<T>>`) becomes its
/// crossing form `C` and back.
// hidden: kept by an extension capability key; built by its `extension` constructor
// exhaustive: its fields are private, so mods cannot build or destructure it
// no wire: process-local conversion functions of a capability key.
#[doc(hidden)]
pub struct Crossing<L, C: ?Sized + 'static> {
    pub(crate) name: &'static str,
    pub(crate) identity: fn() -> u64,
    pub(crate) out: fn(L) -> Arc<C>,
    pub(crate) back: fn(Arc<C>) -> L,
}

impl<L, C: ?Sized> Clone for Crossing<L, C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<L, C: ?Sized> Copy for Crossing<L, C> {}

/// A block key's crossing.
pub(crate) type BlockCrossing<T> =
    Crossing<Arc<dyn BlockCapabilityProvider<T>>, dyn BlockExtensionProvider>;
/// An item key's crossing.
pub(crate) type ItemCrossing<T> =
    Crossing<Arc<dyn crate::ItemCapabilityProvider<T>>, dyn ItemExtensionProvider>;
/// An entity key's crossing.
pub(crate) type EntityCrossing<T, C> =
    Crossing<Arc<dyn crate::EntityCapabilityProvider<T, C>>, dyn EntityExtensionProvider>;

/// A handler of `T` answering encoded calls.
struct Served<T: ?Sized>(Box<T>);
impl<T: ?Sized + Extension> ExtensionHandler for Served<T> {
    fn call(&self, host: &mut dyn ServerHost, method: u32, args: &[u8]) -> Option<Vec<u8>> {
        T::serve(&self.0, host, method, args)
    }
}
fn served<T: ?Sized + Extension>(handler: Box<T>) -> Box<dyn ExtensionHandler> {
    Box::new(Served(handler))
}

struct BlockOut<T: ?Sized>(Arc<dyn BlockCapabilityProvider<T>>);
impl<T: ?Sized + Extension> BlockExtensionProvider for BlockOut<T> {
    fn provide(
        &self,
        host: &mut dyn ServerHost,
        at: BlockSide,
    ) -> Option<Box<dyn ExtensionHandler>> {
        self.0.provide(host, at).map(served)
    }
}
struct BlockBack<T: ?Sized>(Arc<dyn BlockExtensionProvider>, PhantomData<fn() -> Box<T>>);
impl<T: ?Sized + Extension> BlockCapabilityProvider<T> for BlockBack<T> {
    fn provide(&self, host: &mut dyn ServerHost, at: BlockSide) -> Option<Box<T>> {
        self.0.provide(host, at).map(T::proxy)
    }
}

struct ItemOut<T: ?Sized>(Arc<dyn crate::ItemCapabilityProvider<T>>);
impl<T: ?Sized + Extension> ItemExtensionProvider for ItemOut<T> {
    fn provide(
        &self,
        host: &mut dyn ServerHost,
        at: &ItemPlace,
    ) -> Option<Box<dyn ExtensionHandler>> {
        self.0.provide(host, at).map(served)
    }
}
struct ItemBack<T: ?Sized>(Arc<dyn ItemExtensionProvider>, PhantomData<fn() -> Box<T>>);
impl<T: ?Sized + Extension> crate::ItemCapabilityProvider<T> for ItemBack<T> {
    fn provide(&self, host: &mut dyn ServerHost, at: &ItemPlace) -> Option<Box<T>> {
        self.0.provide(host, at).map(T::proxy)
    }
}

struct EntityOut<T: ?Sized, C>(Arc<dyn crate::EntityCapabilityProvider<T, C>>);
impl<T: ?Sized + Extension, C: Wire + 'static> EntityExtensionProvider for EntityOut<T, C> {
    fn provide(
        &self,
        host: &mut dyn ServerHost,
        entity: EntityRef,
        context: &[u8],
    ) -> Option<Box<dyn ExtensionHandler>> {
        let context = Reader::decode(context).ok()?;
        self.0.provide(host, entity, context).map(served)
    }
}
struct EntityBack<T: ?Sized, C>(
    Arc<dyn EntityExtensionProvider>,
    PhantomData<fn(C) -> Box<T>>,
);
impl<T: ?Sized + Extension, C: Wire + 'static> crate::EntityCapabilityProvider<T, C>
    for EntityBack<T, C>
{
    fn provide(&self, host: &mut dyn ServerHost, entity: EntityRef, context: C) -> Option<Box<T>> {
        let mut args = Writer::new();
        args.put_owned(context);
        self.0.provide(host, entity, args.bytes()).map(T::proxy)
    }
}

impl<T: ?Sized + Extension> BlockCrossing<T> {
    pub(crate) const fn block() -> Self {
        Self {
            name: T::NAME,
            identity: T::identity,
            out: |provider| Arc::new(BlockOut(provider)),
            back: |provider| Arc::new(BlockBack(provider, PhantomData)),
        }
    }
}
impl<T: ?Sized + Extension> ItemCrossing<T> {
    pub(crate) const fn item() -> Self {
        Self {
            name: T::NAME,
            identity: T::identity,
            out: |provider| Arc::new(ItemOut(provider)),
            back: |provider| Arc::new(ItemBack(provider, PhantomData)),
        }
    }
}
/// An entity extension key's identity: its trait's, with its context's layout, so two keys whose
/// contexts encode differently (`i32` and `u32`) are two capabilities.
fn entity_identity<T: ?Sized + Extension, C: Wire>() -> u64 {
    crate::wire::layout_mix(T::identity(), C::layout(&mut Vec::new()))
}

impl<T: ?Sized + Extension, C: Wire + 'static> EntityCrossing<T, C> {
    pub(crate) const fn entity() -> Self {
        Self {
            name: T::NAME,
            identity: entity_identity::<T, C>,
            out: |provider| Arc::new(EntityOut(provider)),
            back: |provider| Arc::new(EntityBack(provider, PhantomData)),
        }
    }
}

/// The crossing form adapted to each asker's provider type, made at its first lookup: one per
/// concrete type, since two copies of the trait are two Rust types of one identity. It crosses as
/// [`NoAdapters`]: each side adapts for itself.
#[derive(Clone, Default, horizon_mod_api_macros::Wire)]
#[wire(via = NoAdapters)]
pub(crate) struct Adapted(Arc<Adapters>);
/// What [`Adapted`] crosses as: nothing. A type of its own, as a `From<()>` impl would make
/// `?` on a `Result<_, ()>` ambiguous in callers' closures.
#[derive(horizon_mod_api_macros::Wire)]
pub(crate) struct NoAdapters;
impl From<&Adapted> for NoAdapters {
    fn from(_: &Adapted) -> Self {
        Self
    }
}
impl From<NoAdapters> for Adapted {
    fn from(_: NoAdapters) -> Self {
        Self::default()
    }
}

/// An append-only chain of adapters, so a lookup borrows its adapter for as long as the provider
/// lives, and a new type is added without a lock.
#[derive(Default)]
pub(crate) struct Adapters(OnceLock<Box<Adapter>>);
struct Adapter {
    kind: TypeId,
    value: Box<dyn Any + Send + Sync>,
    next: Adapters,
}

impl Adapters {
    /// The adapter of type `L`, made with `make` if none is yet.
    fn get_or_make<L: Send + Sync + 'static>(&self, make: impl FnOnce() -> L) -> Option<&L> {
        let mut make = Some(make);
        let mut slot = self;
        loop {
            let adapter = slot.0.get_or_init(|| {
                Box::new(Adapter {
                    kind: TypeId::of::<L>(),
                    value: Box::new(make.take().expect("made once")()),
                    next: Adapters::default(),
                })
            });
            if adapter.kind == TypeId::of::<L>() {
                return adapter.value.downcast_ref();
            }
            slot = &adapter.next;
        }
    }
}

/// A block capability's provider registered with an extension key, as the providers table keeps
/// it: its trait's name and identity, the provider as itself (`local`: for mods on its own side;
/// on the other target, or in another wasm group, the
/// [`Unsupported`](crate::wire::Unsupported) marker), and its crossing form, for the others.
// hidden: the registrar's provider of an extension capability, not part of the mod surface
// exhaustive: its fields are private, so mods cannot build or destructure it
#[doc(hidden)]
#[derive(Clone, horizon_mod_api_macros::Wire)]
pub struct BlockExtension {
    pub(crate) name: String,
    pub(crate) identity: u64,
    pub(crate) local: Arc<dyn Any + Send + Sync>,
    pub(crate) crossing: Arc<dyn BlockExtensionProvider>,
    pub(crate) adapted: Adapted,
}

/// [`BlockExtension`], for an item capability's provider.
// hidden: the registrar's provider of an extension capability, not part of the mod surface
// exhaustive: its fields are private, so mods cannot build or destructure it
#[doc(hidden)]
#[derive(Clone, horizon_mod_api_macros::Wire)]
pub struct ItemExtension {
    pub(crate) name: String,
    pub(crate) identity: u64,
    pub(crate) local: Arc<dyn Any + Send + Sync>,
    pub(crate) crossing: Arc<dyn ItemExtensionProvider>,
    pub(crate) adapted: Adapted,
}

/// [`BlockExtension`], for an entity capability's provider.
// hidden: the registrar's provider of an extension capability, not part of the mod surface
// exhaustive: its fields are private, so mods cannot build or destructure it
#[doc(hidden)]
#[derive(Clone, horizon_mod_api_macros::Wire)]
pub struct EntityExtension {
    pub(crate) name: String,
    pub(crate) identity: u64,
    pub(crate) local: Arc<dyn Any + Send + Sync>,
    pub(crate) crossing: Arc<dyn EntityExtensionProvider>,
    pub(crate) adapted: Adapted,
}

/// What a provider of each kind does with its two forms.
macro_rules! extension_form {
    ($form:ident, $provider:ident) => {
        impl $form {
            fn new<L: Clone + Send + Sync + 'static>(
                local: &L,
                crossing: &Crossing<L, dyn $provider>,
            ) -> Self {
                Self {
                    name: crossing.name.into(),
                    identity: (crossing.identity)(),
                    local: Arc::new(local.clone()),
                    crossing: (crossing.out)(local.clone()),
                    adapted: Adapted::default(),
                }
            }
            /// The handler type it answers with, as the registrar compares them: two copies of
            /// one trait are one, by identity.
            pub(crate) fn handler(&self) -> Arc<str> {
                format!("extension {}#{:016x}", self.name, self.identity).into()
            }
            /// It as the asker's provider `L`: itself on its own side, else, when the asker's key
            /// is an extension key of the same identity, its crossing form adapted.
            pub(crate) fn get<L: Send + Sync + 'static>(
                &self,
                crossing: Option<&Crossing<L, dyn $provider>>,
            ) -> Option<&L> {
                if let Some(local) = self.local.downcast_ref::<L>() {
                    return Some(local);
                }
                let crossing = crossing?;
                if (crossing.identity)() != self.identity {
                    warn_identity(&self.name, crossing.name);
                    return None;
                }
                (self.adapted.0).get_or_make(|| (crossing.back)(self.crossing.clone()))
            }
        }
    };
}
extension_form!(BlockExtension, BlockExtensionProvider);
extension_form!(ItemExtension, ItemExtensionProvider);
extension_form!(EntityExtension, EntityExtensionProvider);

/// A lookup passed over a provider of another version of its extension trait: warned once per
/// pair of names.
#[cold]
fn warn_identity(provider: &str, asked: &str) {
    static WARNED: std::sync::Mutex<Option<HashSet<(String, String)>>> =
        std::sync::Mutex::new(None);
    let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
    if warned
        .get_or_insert_with(HashSet::new)
        .insert((provider.to_owned(), asked.to_owned()))
    {
        log::warn!(
            "a lookup of extension capability trait {asked} passed over a provider of {provider}: \
             the two mods were built with different versions of the trait (rebuild both)"
        );
    }
}

/// The provider `of` as an extension key with `crossing` keeps it: in both forms. Any other
/// key's, as it is. And a lookup of a provider by its key.
macro_rules! crossing_of {
    ($of:ident, $form:ident, $provider:ty, [$($params:tt)*], $crossing:ty, $key:ty) => {
        impl $of {
            // hidden: registration plumbing the registrar methods and the boundary tests call
            /// It as a provider registered with an extension key's `crossing` is kept.
            #[doc(hidden)]
            pub fn crossing<$($params)*>(self, crossing: Option<&$crossing>) -> Self {
                let (Some(crossing), Self::Own(own)) = (crossing, &self) else {
                    return self;
                };
                match own.provider.downcast_ref::<Arc<$provider>>() {
                    Some(local) => Self::Extension($form::new(local, crossing)),
                    None => self,
                }
            }
            // hidden: registration plumbing the boundary tests call
            /// It as a provider registered with `key` is kept.
            #[doc(hidden)]
            pub fn registered<$($params)*>(self, key: &$key) -> Self {
                self.crossing(key.crossing.as_ref())
            }
            // hidden: lookup plumbing the boundary tests call
            /// The provider, as a lookup of `key` takes it.
            #[doc(hidden)]
            pub fn lookup<$($params)*>(&self, key: &$key) -> Option<&Arc<$provider>> {
                self.get(key.crossing.as_ref())
            }
        }
    };
}
crossing_of!(
    BlockProviderOf,
    BlockExtension,
    dyn BlockCapabilityProvider<T>,
    [T: ?Sized + 'static],
    BlockCrossing<T>,
    CapabilityKey<T>
);
crossing_of!(
    ItemProviderOf,
    ItemExtension,
    dyn crate::ItemCapabilityProvider<T>,
    [T: ?Sized + 'static],
    ItemCrossing<T>,
    ItemCapabilityKey<T>
);
crossing_of!(
    EntityProviderOf,
    EntityExtension,
    dyn crate::EntityCapabilityProvider<T, C>,
    [T: ?Sized + 'static, C: 'static],
    EntityCrossing<T, C>,
    EntityCapabilityKey<T, C>
);
