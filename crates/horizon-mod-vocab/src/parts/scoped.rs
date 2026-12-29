//! Server-owned Rust values shared only within their native binary or wasm group.
use super::*;
use crate::wire::{Reader, Wire, WireError, Writer};
use std::sync::{Mutex, TryLockError};

/// A scope that ends after the server's stopped listeners return.
// no wire: compile-time scope of a Scoped key.
#[non_exhaustive]
pub enum Server {}

/// A key for a library's local, unsaved state. Declare it once with
/// `registrar.declare_scoped(&KEY)` and share the key with
/// dependent mods. The data needs no codec and stays on the declaring target.
/// To serve mods on other targets, publish a [`ServiceKey`] interface.
// no wire: the key stays on the declaring target. Only its name and factory handle cross.
#[non_exhaustive]
pub struct Scoped<S, T> {
    name: &'static str,
    init: fn() -> T,
    scope: PhantomData<fn() -> S>,
}

/// A failed attempt to borrow a library's scoped state. Every failure names the key.
// no wire: local access diagnostic with the caller's static key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ScopedError {
    /// No server is running, or the declaration is missing or switched off.
    Unavailable(&'static str),
    /// The caller is on another target or wasm group, or used another Rust type.
    NotLocal(&'static str),
    /// Another caller is using the value, including through a nested call.
    Busy(&'static str),
    /// The initializer or a previous borrower panicked.
    Poisoned(&'static str),
}

impl std::fmt::Display for ScopedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(key) => write!(f, "scoped state {key} is unavailable"),
            Self::NotLocal(key) => write!(
                f,
                "scoped state {key} requires the same target, wasm group and Rust type"
            ),
            Self::Busy(key) => write!(f, "scoped state {key} is already borrowed"),
            Self::Poisoned(key) => write!(f, "scoped state {key} was left by a panic"),
        }
    }
}

impl std::error::Error for ScopedError {}

impl<T: Send + 'static> Scoped<Server, T> {
    /// A namespaced key and an initializer that runs on first use in each server.
    pub const fn new(name: &'static str, init: fn() -> T) -> Self {
        Self {
            name,
            init,
            scope: PhantomData,
        }
    }

    /// Require the declaration during registration. A dependency across native
    /// and wasm then fails at load with the key and the names of both mods.
    pub fn required(&self, registrar: &mut dyn Registrar) {
        registrar.require_scoped_type(self.name, type_name::<T>());
    }

    /// Borrow the value exclusively for this call. The borrow cannot escape
    /// or use the host to reenter another mod. Regions share one instance.
    /// A concurrent borrow returns [`ScopedError::Busy`] without blocking.
    pub fn with_mut<R>(
        &self,
        host: &mut dyn ServerHost,
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R, ScopedError> {
        let local = host
            .scoped_server_state(self.name)
            .ok_or(ScopedError::Unavailable(self.name))?;
        // A foreign wasm proxy, an unsupported resource from another group, and
        // a different local Rust type all fail before the initializer can run.
        let cell = local
            .provider
            .downcast_ref::<ScopedCell<T>>()
            .ok_or(ScopedError::NotLocal(self.name))?;
        let mut slot = cell.value.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => ScopedError::Busy(self.name),
            TryLockError::Poisoned(_) => ScopedError::Poisoned(self.name),
        })?;
        let value = slot.get_or_insert_with(|| {
            let _guard = crate::runtime::mark_mod(cell.owner, "init_scoped");
            (cell.init)()
        });
        Ok(f(value))
    }
}

impl dyn Registrar + '_ {
    /// Declare server-local state under a key in this mod's namespace. Each
    /// server uses the declaring mod's initializer, including for addon reads.
    pub fn declare_scoped<T: Send + 'static>(&mut self, key: &Scoped<Server, T>) {
        self.declare_scoped_type(
            key.name,
            type_name::<T>(),
            Arc::new(LocalFactory {
                name: key.name,
                init: key.init,
            }),
        );
    }
}

/// Creates one target-local cell. The existing erased capability transport hands
/// its resource back only to a caller in the same address space.
// hidden: the registration helper supplies this callback.
#[doc(hidden)]
pub trait ScopedStateFactory: Send + Sync {
    fn open(&self) -> Option<OwnProvider>;
}

crate::wire::wire_handlers::handler!(dyn ScopedStateFactory, "ScopedStateFactory");

struct LocalFactory<T> {
    name: &'static str,
    init: fn() -> T,
}

struct ScopedCell<T> {
    owner: &'static str,
    init: fn() -> T,
    value: Mutex<Option<T>>,
}

impl<T: Send + 'static> ScopedStateFactory for LocalFactory<T> {
    fn open(&self) -> Option<OwnProvider> {
        Some(OwnProvider {
            handler: self.name.into(),
            provider: Arc::new(ScopedCell {
                owner: self.name.split_once(':')?.0,
                init: self.init,
                value: Mutex::new(None),
            }),
        })
    }
}

#[derive(Clone)]
#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "only the game validates scoped dependencies")
)]
pub(crate) struct DeclaredScopedState {
    pub(crate) mod_id: &'static str,
    pub(crate) mod_index: usize,
    pub(crate) wasm: bool,
    pub(crate) type_name: Box<str>,
    pub(crate) factory: Arc<dyn crate::ScopedStateFactory>,
}

pub(super) struct LiveScopedState {
    pub(super) declaration: DeclaredScopedState,
    pub(super) cell: OnceLock<Option<OwnProvider>>,
}

impl LiveScopedState {
    pub(super) fn local(&self) -> Option<OwnProvider> {
        if !crate::mod_index_on(self.declaration.mod_index) {
            return None;
        }
        self.cell
            .get_or_init(|| {
                let _guard = crate::runtime::mark_mod(self.declaration.mod_id, "open_scoped");
                self.declaration.factory.open()
            })
            .clone()
    }
}
