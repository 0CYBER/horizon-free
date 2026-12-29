//! One implementation of a library's interface for each server session.
use super::*;
use crate::WorldEpoch;
use crate::wire::{Reader, Wire, WireError, Writer};
use std::sync::{Weak, atomic::AtomicBool};

/// A server service a library publishes under a namespaced key.
///
/// Mark `T` with `#[mod_api::extension]`. The host checks the interface's name, methods
/// and Wire layouts across builds, including when a native mod calls a wasm service or
/// a wasm mod calls a native service. Only method arguments and answers cross.
///
/// Declare the key with `registrar.declare_service(&KEY)` during
/// registration. The provider and consumers can be separate mods.
// no wire: the key stays in the mod, which sends the name and the interface's Wire identity.
#[non_exhaustive]
pub struct ServiceKey<T: ?Sized> {
    name: &'static str,
    marker: PhantomData<fn() -> Box<T>>,
}

impl<T: ?Sized + Extension> ServiceKey<T> {
    /// A key such as `"power:grid"`, declared by the mod `power`.
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            marker: PhantomData,
        }
    }

    /// Require this service during registration. If no provider registers by the
    /// end of registration, loading fails with the key and the consumer's name.
    /// A consumer that leaves this out can still use the service when present.
    pub fn required(&self, registrar: &mut dyn Registrar) {
        registrar.require_service_type(self.name, T::NAME, T::identity());
    }

    /// Look up the service on this server. The first lookup creates the provider's
    /// instance. Calls through any copy reach that same instance until the server
    /// stops, including calls from its regions. A handle cannot keep the instance
    /// alive or follow the player into another world.
    ///
    /// Returns `None` if the interface differs, the service is absent or switched
    /// off, or this host has no active server. A call through an old handle follows
    /// the usual extension failure rules, including aborting an open transaction.
    pub fn get(&self, host: &dyn ServerHost) -> Option<Box<T>> {
        let handle = host.resolve_mod_service(self.name, T::identity())?;
        Some(T::proxy(Box::new(handle)))
    }
}

impl dyn Registrar + '_ {
    /// Declare a service in this mod's namespace. Each key has one declaration.
    /// The library can leave implementation to a dependent mod.
    pub fn declare_service<T: ?Sized + Extension>(&mut self, key: &ServiceKey<T>) {
        self.declare_service_type(key.name, T::NAME, T::identity());
    }

    /// Supply the server-scoped implementation of a declared service. A second
    /// provider refuses the load, naming both mods. The factory runs at most once
    /// per server when first asked. Put session state on the object it returns.
    pub fn provide_service<T: ?Sized + Extension>(
        &mut self,
        key: &ServiceKey<T>,
        factory: impl Fn() -> Box<T> + Send + Sync + 'static,
    ) {
        self.provide_service_type(
            key.name,
            T::NAME,
            T::identity(),
            Arc::new(CreateService(factory)),
        );
    }
}

/// A service factory called on the providing mod's target.
// hidden: callers register a typed closure with provide_service.
#[doc(hidden)]
pub trait ServerServiceFactory: Send + Sync {
    fn create(&self) -> Option<Box<dyn ExtensionHandler>>;
}

crate::wire::wire_handlers::handler!(dyn ServerServiceFactory, "ServerServiceFactory");

struct CreateService<F>(F);
impl<T, F> ServerServiceFactory for CreateService<F>
where
    T: ?Sized + Extension,
    F: Fn() -> Box<T> + Send + Sync,
{
    fn create(&self) -> Option<Box<dyn ExtensionHandler>> {
        Some(super::extension::served((self.0)()))
    }
}

/// Registration operations for the typed service helpers.
// hidden: these operations carry an interface's Wire identity across the registration boundary.
#[doc(hidden)]
pub trait ServerServicesRegistrar {
    fn declare_scoped_type(
        &mut self,
        name: &str,
        type_name: &str,
        factory: Arc<dyn ScopedStateFactory>,
    );
    fn require_scoped_type(&mut self, name: &str, type_name: &str);
    fn declare_service_type(&mut self, name: &str, interface: &str, identity: u64);
    fn require_service_type(&mut self, name: &str, interface: &str, identity: u64);
    fn provide_service_type(
        &mut self,
        name: &str,
        interface: &str,
        identity: u64,
        factory: Arc<dyn ServerServiceFactory>,
    );
}

#[derive(Clone)]
#[expect(
    dead_code,
    reason = "registration checks mod_id, interface and required_by on the generated DeclaredServiceInput before installation"
)]
pub(crate) struct DeclaredService {
    pub(crate) mod_id: &'static str,
    pub(crate) mod_index: usize,
    pub(crate) interface: Box<str>,
    pub(crate) identity: u64,
    pub(crate) required_by: Option<&'static str>,
    pub(crate) provider: Option<ServiceProvider>,
}

#[derive(Clone)]
pub(crate) struct ServiceProvider {
    pub(crate) mod_id: &'static str,
    pub(crate) mod_index: usize,
    pub(crate) factory: Arc<dyn crate::ServerServiceFactory>,
}

/// The server checks this handle again on every call, even on the same target.
// hidden: returned to the generated extension proxy by ServiceKey::get.
#[doc(hidden)]
#[derive(Clone, Copy, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ServerServiceRef {
    epoch: WorldEpoch,
    slot: usize,
    identity: u64,
}

impl ExtensionHandler for ServerServiceRef {
    fn call(&self, host: &mut dyn ServerHost, method: u32, args: &[u8]) -> Option<Vec<u8>> {
        host.invoke_mod_service(*self, method, args)
    }
}

struct LiveService {
    name: Box<str>,
    owner: usize,
    identity: u64,
    provider: ServiceProvider,
    instance: OnceLock<Option<Box<dyn ExtensionHandler>>>,
}

impl LiveService {
    fn enabled(&self) -> bool {
        crate::mod_index_on(self.owner) && crate::mod_index_on(self.provider.mod_index)
    }
}

struct ServiceSession {
    epoch: WorldEpoch,
    closed: AtomicBool,
    entries: Box<[LiveService]>,
    scoped: HashMap<Box<str>, LiveScopedState>,
}

/// The server owns the instances. Region games borrow the same table without
/// extending its lifetime when they stay in the pool across server stops.
// no wire: only the server keeps these sessions and their owned handler objects.
#[derive(Default)]
#[non_exhaustive]
pub struct ServerServices {
    owner: Option<Arc<ServiceSession>>,
    session: Weak<ServiceSession>,
}

impl Drop for ServerServices {
    fn drop(&mut self) {
        // An abandoned region can still hold an Arc inside an active call.
        // Its next lookup or nested call must see the end of the stop hooks.
        if let Some(session) = &self.owner {
            session.closed.store(true, Ordering::Release);
        }
    }
}

impl ServerServices {
    fn active(&self) -> Option<Arc<ServiceSession>> {
        self.session
            .upgrade()
            .filter(|s| !s.closed.load(Ordering::Acquire))
    }

    /// Open between configuration and `server_about_to_start`. The world's own
    /// epoch starts later and ends before `server_stopped`, so this scope needs
    /// its own fresh generation.
    pub fn open(fresh_epoch: fn() -> WorldEpoch) -> Self {
        let Some(installed) = installed() else {
            return Self::default();
        };
        let mut entries: Vec<_> = installed
            .keys
            .services
            .iter()
            .filter_map(|(name, service)| {
                Some(LiveService {
                    name: name.clone(),
                    owner: service.mod_index,
                    identity: service.identity,
                    provider: service.provider.clone()?,
                    instance: OnceLock::new(),
                })
            })
            .collect();
        if entries.is_empty() && installed.keys.scoped.is_empty() {
            return Self::default();
        }
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let session = Arc::new(ServiceSession {
            epoch: fresh_epoch(),
            closed: AtomicBool::new(false),
            entries: entries.into_boxed_slice(),
            scoped: installed
                .keys
                .scoped
                .iter()
                .map(|(name, declaration)| {
                    (
                        name.clone(),
                        LiveScopedState {
                            declaration: declaration.clone(),
                            cell: OnceLock::new(),
                        },
                    )
                })
                .collect(),
        });
        Self {
            session: Arc::downgrade(&session),
            owner: Some(session),
        }
    }

    /// Borrow the session for a region or one invocation with the host.
    pub fn for_region(&self) -> Self {
        Self {
            session: self.session.clone(),
            owner: None,
        }
    }

    /// Transfer ownership to a guard for the duration of the stop hooks.
    /// Dropping the guard closes the session even if a hook unwinds.
    #[must_use]
    pub fn stopping(&mut self) -> Self {
        Self {
            owner: self.owner.take(),
            session: self.session.clone(),
        }
    }

    /// Recover a local cell only for the current server and an enabled owner.
    pub fn scoped(&self, name: &str) -> Option<OwnProvider> {
        self.active()?.scoped.get(name)?.local()
    }

    /// Resolve a checked handle and initialize its instance on first use.
    pub fn resolve(&self, name: &str, identity: u64) -> Option<ServerServiceRef> {
        let session = self.active()?;
        let slot = session
            .entries
            .binary_search_by(|entry| entry.name.as_ref().cmp(name))
            .ok()?;
        let entry = &session.entries[slot];
        if identity != entry.identity || !entry.enabled() {
            return None;
        }
        let _guard = crate::runtime::mark_mod(entry.provider.mod_id, "create_service");
        entry
            .instance
            .get_or_init(|| entry.provider.factory.create())
            .as_ref()?;
        Some(ServerServiceRef {
            epoch: session.epoch,
            slot,
            identity,
        })
    }

    /// A service must still belong to this session and its owner and provider
    /// must both still be switched on.
    pub fn invoke(
        &self,
        host: &mut dyn ServerHost,
        handle: ServerServiceRef,
        method: u32,
        args: &[u8],
    ) -> Option<Vec<u8>> {
        let session = self.active()?;
        if session.epoch != handle.epoch {
            return None;
        }
        let entry = session.entries.get(handle.slot)?;
        if entry.identity != handle.identity || !entry.enabled() {
            return None;
        }
        let handler = entry.instance.get()?.as_ref()?;
        let _guard = crate::runtime::mark_mod(entry.provider.mod_id, "call_service");
        handler.call(host, method, args)
    }
}
