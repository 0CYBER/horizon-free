//! Named events that a code mod declares for other mods. The name belongs to the
//! declaring mod. A listener keeps its own copy of the event type on either target.
use super::*;
use crate::wire::{Reader, Wire, WireError, Writer};
use crate::{ClientHost, Flow, HostSide};

/// A server event. Its listeners and posters always have a server host.
// no wire: compile-time side of a ModHook key.
#[non_exhaustive]
pub enum HookServer {}
/// A client event. Its listeners and posters always have a client host.
// no wire: compile-time side of a ModHook key.
#[non_exhaustive]
pub enum HookClient {}
/// An event posted on either side. Its listeners match on [`HostSide`].
// no wire: compile-time side of a ModHook key.
#[non_exhaustive]
pub enum HookBoth {}

/// The host a [`ModHook`] lends to both the poster and the listeners. Its three
/// constructors choose [`HookServer`], [`HookClient`] or [`HookBoth`].
pub trait HookSite: 'static {
    /// The side-specific borrow for one call.
    type Host<'a>;
    // hidden: typed-to-erased conversion at a post.
    #[doc(hidden)]
    fn wrap<'a>(host: Self::Host<'a>) -> HostSide<'a>;
    // hidden: erased-to-typed conversion inside one listener.
    #[doc(hidden)]
    fn on_side<'a>(host: HostSide<'a>) -> Option<Self::Host<'a>>;
}

impl HookSite for HookServer {
    type Host<'a> = &'a mut dyn ServerHost;

    fn wrap<'a>(host: Self::Host<'a>) -> HostSide<'a> {
        HostSide::Server(host)
    }

    fn on_side<'a>(host: HostSide<'a>) -> Option<Self::Host<'a>> {
        match host {
            HostSide::Server(h) => Some(h),
            HostSide::Client(_) => None,
        }
    }
}

impl HookSite for HookClient {
    type Host<'a> = &'a mut dyn ClientHost;

    fn wrap<'a>(host: Self::Host<'a>) -> HostSide<'a> {
        HostSide::Client(host)
    }

    fn on_side<'a>(host: HostSide<'a>) -> Option<Self::Host<'a>> {
        match host {
            HostSide::Server(_) => None,
            HostSide::Client(h) => Some(h),
        }
    }
}

impl HookSite for HookBoth {
    type Host<'a> = HostSide<'a>;

    fn wrap<'a>(host: Self::Host<'a>) -> HostSide<'a> {
        host
    }

    fn on_side<'a>(host: HostSide<'a>) -> Option<Self::Host<'a>> {
        Some(host)
    }
}

/// Listener order and cancellation rules, like `#[listener]` on catalog hooks.
/// The default is priority zero and to skip an already cancelled event.
#[derive(Clone, Copy, Default, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct Listen {
    /// Higher priorities run first. Ties follow dependency order, then registration order.
    pub priority: i32,
    /// Whether this listener may see and clear cancellation.
    pub receive_cancelled: bool,
}

impl Listen {
    /// Start with this priority.
    pub const fn priority(priority: i32) -> Self {
        Self {
            priority,
            receive_cancelled: false,
        }
    }

    /// Run even when an earlier listener cancelled the event.
    pub const fn receive_cancelled(mut self) -> Self {
        self.receive_cancelled = true;
        self
    }
}

/// Why a [`ModHook`] could not be posted. The caller's event stays unchanged on error.
#[derive(Clone, Copy, Debug, Eq, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ModHookError {
    /// No loaded mod declared this name.
    Undeclared,
    /// The side, contract or event layout differs from the declaration.
    Incompatible,
    /// The event could not be encoded or the reply could not be decoded.
    InvalidEvent,
    /// A listener did not complete, or a chain of posts exceeded the depth limit.
    Unanswered,
}

/// The side both copies of a key agree on.
// hidden: the signature checked at load, chosen by the key's constructor.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ModHookSide {
    Server,
    Client,
    Both,
}

/// How a mod describes changes to its event.
// hidden: the signature checked at load, chosen by the key's constructor.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum ModHookContract {
    Listen,
    Cancel,
    Collect,
    Replace,
}

/// The part of a declaration that all posters and listeners must agree on.
// hidden: the registrar's checked wire identity.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ModHookSignature {
    pub side: ModHookSide,
    pub contract: ModHookContract,
    pub layout: u64,
    pub resource: bool,
}

impl ModHookSignature {
    /// The identity checked for each registration and lookup.
    pub fn of<E: Wire, S>(key: &ModHook<E, S>) -> Self {
        let (layout, resource) = *key.layout.get_or_init(crate::wire::resource_layout::<E>);
        Self {
            side: key.side,
            contract: key.contract,
            layout,
            resource,
        }
    }
}

/// A named hook declared by a mod. Use a static key such as
/// `static FILL: ModHook<Fill> = ModHook::<Fill>::server("tanks:fill").cancellable(|e| e.cancelled);`.
/// `Fill` derives [`Wire`]. A mod on the other target writes the same key and event type
/// in its own crate. The game checks their side, contract and wire layout at load.
///
/// Register with [`declare_hook`](Self::declare_hook). Each listener sees the changes of
/// all earlier listeners in [`Listen`] order and the host of the poster. On success
/// the poster receives the final event and decides what to do with it.
// no wire: process-local key and event accessor. Only its name, signature and event cross.
#[non_exhaustive]
pub struct ModHook<E, S = HookServer> {
    name: &'static str,
    side: ModHookSide,
    contract: ModHookContract,
    cancelled: fn(&E) -> bool,
    layout: OnceLock<(u64, bool)>,
    marker: PhantomData<fn() -> S>,
}

impl<E, S> ModHook<E, S> {
    const fn new(name: &'static str, side: ModHookSide) -> Self {
        Self {
            name,
            side,
            contract: ModHookContract::Listen,
            cancelled: |_| false,
            layout: OnceLock::new(),
            marker: PhantomData,
        }
    }

    /// Read the event's `cancelled` field before and after each listener. Listeners
    /// that receive cancelled events can clear it to resume ordinary delivery.
    pub const fn cancellable(mut self, cancelled: fn(&E) -> bool) -> Self {
        self.contract = ModHookContract::Cancel;
        self.cancelled = cancelled;
        self
    }

    /// Listeners append their contributions to a vector in the event.
    pub const fn collecting(mut self) -> Self {
        self.contract = ModHookContract::Collect;
        self.cancelled = |_| false;
        self
    }

    /// Listeners may set the event's optional answer. The last writer wins.
    pub const fn replacing(mut self) -> Self {
        self.contract = ModHookContract::Replace;
        self.cancelled = |_| false;
        self
    }
}

impl<E: Wire + 'static, S: HookSite> ModHook<E, S> {
    /// Declare the name once, in its owner's [`Hooks::register`](crate::Hooks::register).
    /// The namespace must be the owner's mod id.
    pub fn declare_hook(&self, registrar: &mut dyn Registrar) {
        registrar.register_mod_hook(
            self.name,
            ModHookSignature::of(self),
            type_name::<E>(),
            Listen::default(),
            None,
        );
    }

    /// Whether this key has a currently enabled listener. Check before constructing
    /// an expensive event. On wasm this is a lookup through the game.
    pub fn listened(&self, host: &dyn Host) -> bool {
        matches!(
            host.capability_providers()
                .mod_hook(self.name, ModHookSignature::of(self)),
            Ok(Some(_))
        )
    }

    /// Subscribe during registration. More than one listener per mod is allowed.
    /// The callback receives the same side of the host as the poster.
    pub fn listen(
        &self,
        registrar: &mut dyn Registrar,
        options: Listen,
        callback: impl Fn(S::Host<'_>, &mut E) + Send + Sync + 'static,
    ) {
        registrar.register_mod_hook(
            self.name,
            ModHookSignature::of(self),
            type_name::<E>(),
            options,
            Some(Arc::new(TypedListener {
                callback: move |host: HostSide<'_>, event: &mut E| {
                    callback(S::on_side(host)?, event);
                    Some(())
                },
                cancelled: self.cancelled,
            })),
        );
    }

    /// Run all enabled listeners on the poster's host. The last cancellation
    /// value wins. A listener that clears it lets later ordinary listeners run.
    pub fn post(&self, host: S::Host<'_>, event: &mut E) -> Result<Flow, ModHookError> {
        let mut host = S::wrap(host);
        let providers = match &host {
            HostSide::Server(h) => h.capability_providers(),
            HostSide::Client(h) => h.capability_providers(),
        };
        let cancelled = (self.cancelled)(event);
        if let Some(handler) = providers.mod_hook(self.name, ModHookSignature::of(self))? {
            let bytes = encode(event).ok_or(ModHookError::InvalidEvent)?;
            let reply = match host.reborrow() {
                HostSide::Server(h) => handler.server(h, &bytes, cancelled),
                HostSide::Client(h) => handler.client(h, &bytes, cancelled),
            };
            let (bytes, _) = reply.ok_or(ModHookError::Unanswered)?;
            *event = Reader::decode(&bytes).map_err(|error| {
                if let HostSide::Server(h) = host {
                    crate::extension_malformed_reply::<()>(h, self.name, error);
                }
                ModHookError::InvalidEvent
            })?;
        }
        Ok(if (self.cancelled)(event) {
            Flow::Cancel
        } else {
            Flow::Continue
        })
    }
}

impl<E: Wire + 'static> ModHook<E, HookServer> {
    /// A hook for server code. Use a full name such as `"tanks:fill"`.
    pub const fn server(name: &'static str) -> Self {
        Self::new(name, ModHookSide::Server)
    }
}

impl<E: Wire + 'static> ModHook<E, HookClient> {
    /// A hook for client code, with a full namespaced name.
    pub const fn client(name: &'static str) -> Self {
        Self::new(name, ModHookSide::Client)
    }
}

impl<E: Wire + 'static> ModHook<E, HookBoth> {
    /// A hook for either side. Each post runs only on the side of the poster.
    pub const fn both(name: &'static str) -> Self {
        Self::new(name, ModHookSide::Both)
    }
}

fn encode<E: Wire>(event: &E) -> Option<Vec<u8>> {
    let mut writer = Writer::new();
    writer.put(event);
    writer.error().is_none().then(|| writer.into_bytes())
}

/// The registrar supplies the owner and installation order. Only a declaration has no listener.
// hidden: typed keys call this erased operation.
#[doc(hidden)]
pub trait ModHooksRegistrar {
    /// Register a named event or one of its listeners.
    fn register_mod_hook(
        &mut self,
        name: &'static str,
        signature: ModHookSignature,
        event: &str,
        options: Listen,
        listener: Option<Arc<dyn ModHookCall>>,
    );
}

/// A single typed listener, or the game's ordered list of them, as a cross-target call.
// hidden: the game sends this to the posting mod, which supplies the original host.
#[doc(hidden)]
pub trait ModHookCall: Send + Sync + 'static {
    /// The updated event and whether its remaining listeners see a cancellation.
    fn server(
        &self,
        host: &mut dyn ServerHost,
        event: &[u8],
        cancelled: bool,
    ) -> Option<(Vec<u8>, bool)>;
    /// As on the server, with a client host.
    fn client(
        &self,
        host: &mut dyn ClientHost,
        event: &[u8],
        cancelled: bool,
    ) -> Option<(Vec<u8>, bool)>;
}
crate::wire::wire_handlers::handler!(dyn ModHookCall, "ModHookCall");

struct TypedListener<E, F> {
    callback: F,
    cancelled: fn(&E) -> bool,
}

impl<E: Wire, F: Fn(HostSide<'_>, &mut E) -> Option<()>> TypedListener<E, F> {
    fn call(&self, host: HostSide<'_>, bytes: &[u8]) -> Option<(Vec<u8>, bool)> {
        let mut event = Reader::decode::<E>(bytes).ok()?;
        (self.callback)(host, &mut event)?;
        Some((encode(&event)?, (self.cancelled)(&event)))
    }
}

impl<E: Wire + 'static, F> ModHookCall for TypedListener<E, F>
where
    F: Fn(HostSide<'_>, &mut E) -> Option<()> + Send + Sync + 'static,
{
    fn server(&self, host: &mut dyn ServerHost, event: &[u8], _: bool) -> Option<(Vec<u8>, bool)> {
        self.call(HostSide::Server(host), event)
    }
    fn client(&self, host: &mut dyn ClientHost, event: &[u8], _: bool) -> Option<(Vec<u8>, bool)> {
        self.call(HostSide::Client(host), event)
    }
}

pub(crate) struct ModHookRoute {
    pub(crate) signature: ModHookSignature,
    pub(crate) owners: Vec<usize>,
    pub(crate) dispatch: Arc<dyn crate::ModHookCall>,
}

pub(super) fn lookup(
    name: &str,
    signature: ModHookSignature,
) -> Result<Option<Arc<dyn ModHookCall>>, ModHookError> {
    let table = installed().ok_or(ModHookError::Undeclared)?;
    let route = table.mod_hooks.get(name).ok_or(ModHookError::Undeclared)?;
    if route.signature != signature {
        return Err(ModHookError::Incompatible);
    }
    Ok(route
        .owners
        .iter()
        .any(|&i| crate::mod_index_on(i))
        .then(|| route.dispatch.clone()))
}
