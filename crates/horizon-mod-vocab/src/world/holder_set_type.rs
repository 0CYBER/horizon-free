//! Mod-registered custom holder-set kinds (`neoforge:holder_set_type`).
//!
//! Registered once during [`Hooks::register`](crate::Hooks::register) via
//! [`Registrar::register_holder_set_type`](crate::Registrar::register_holder_set_type).
//! Data packs and other mods can then write `{"type": "<ns>:<name>", ...}`
//! wherever the game decodes a holder set (loot, enchantments, biomes, blocks,
//! fluids, structures).
use crate::world::datapack_registry::DatapackValue;
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::{
    any::Any,
    panic::{AssertUnwindSafe, catch_unwind},
};

/// The synced registry identifier for mod-registered custom holder-set kinds
/// (NeoForge's `NeoForgeRegistries.Keys.HOLDER_SET_TYPES`).
pub const HOLDER_SET_TYPES_REGISTRY: &str = "neoforge:holder_set_type";

/// Why decoding or resolving a custom holder set failed.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
// exhaustive: mods build it directly as a custom holder set's error answer
pub struct HolderSetError(pub String);

impl std::fmt::Display for HolderSetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HolderSetError {}

impl From<String> for HolderSetError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl From<&str> for HolderSetError {
    fn from(message: &str) -> Self {
        Self(message.to_owned())
    }
}

/// Read-only registry and tag lookup passed to [`HolderSetKind::resolve`].
pub trait HolderSetLookup {
    /// Canonical registry identifier being resolved (for example `"minecraft:worldgen/biome"`,
    /// `"minecraft:item"`, `"minecraft:block"`, `"minecraft:fluid"`).
    fn registry(&self) -> &str;

    /// Every entry identifier in this registry, in registry order.
    fn all(&self) -> Result<Vec<String>, HolderSetError>;

    /// The entry identifiers in `tag` (with or without leading `#`), in tag order.
    ///
    /// A missing tag returns `Err` (`"Missing tag: '...' in '...'"`); a defined
    /// empty tag returns `Ok(vec![])`. Structure processors also treat undefined
    /// block tags as empty.
    fn tag(&self, tag: &str) -> Result<Vec<String>, HolderSetError>;

    /// Resolve a nested holder-set value through the same decoder as top-level
    /// sets, with cycle detection and a limit of 32 active custom callbacks.
    fn resolve_nested(&self, value: &DatapackValue) -> Result<Vec<String>, HolderSetError>;
}

/// A mod-registered custom holder-set kind (`neoforge:holder_set_type`).
///
/// Implemented once, registered during [`Hooks::register`](crate::Hooks::register)
/// via [`Registrar::register_holder_set_type`](crate::Registrar::register_holder_set_type),
/// and called whenever a data pack or mod names `{"type": "<ns>:<name>", ...}`
/// in a holder-set field.
pub trait HolderSetKind: Send + Sync + 'static {
    /// Typed configuration decoded from the holder-set object.
    type Config: crate::wire::Wire + Send + Sync + 'static;

    /// Decode `data` (the holder-set object as a [`DatapackValue::Object`]) into
    /// `Self::Config`.
    fn decode(&self, data: &DatapackValue) -> Result<Self::Config, HolderSetError>;

    /// Resolve `config` against `lookup`, returning canonical entry identifiers in
    /// observable iteration order.
    fn resolve(
        &self,
        config: &Self::Config,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<String>, HolderSetError>;
}

/// Type-erased custom holder-set kind stored in the registrar and invoked by the
/// game's engine adapter.
// hidden: type-erased adapter behind `Registrar::register_holder_set_type`, not a mod-facing trait.
#[doc(hidden)]
pub trait ErasedHolderSetKind: Send + Sync + 'static {
    /// Decode `data` and resolve against `lookup`, isolating any panic from the kind.
    fn resolve_value(
        &self,
        data: &DatapackValue,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<String>, HolderSetError>;
}

#[cfg(not(target_arch = "wasm32"))]
struct TypedHolderSetKind<K>(K);

#[cfg(not(target_arch = "wasm32"))]
fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<K: HolderSetKind> ErasedHolderSetKind for TypedHolderSetKind<K> {
    fn resolve_value(
        &self,
        data: &DatapackValue,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<String>, HolderSetError> {
        let config = match catch_unwind(AssertUnwindSafe(|| self.0.decode(data))) {
            Ok(Ok(config)) => config,
            Ok(Err(err)) => return Err(err),
            Err(payload) => {
                return Err(HolderSetError(format!(
                    "holder set kind panicked during decode: {}",
                    panic_message(payload)
                )));
            }
        };
        match catch_unwind(AssertUnwindSafe(|| self.0.resolve(&config, lookup))) {
            Ok(result) => result,
            Err(payload) => Err(HolderSetError(format!(
                "holder set kind panicked during resolve: {}",
                panic_message(payload)
            ))),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn erase_holder_set_kind<K: HolderSetKind>(kind: K) -> Arc<dyn ErasedHolderSetKind> {
    Arc::new(TypedHolderSetKind(kind))
}

/// One registered custom holder-set kind, kept in the installed table.
// hidden: game-side registration record, not a mod-facing type.
#[doc(hidden)]
// no wire: native callback and its owning mod, shared only with the engine.
pub type HolderSetTypeInfo = (Box<str>, &'static str, Arc<dyn ErasedHolderSetKind>);

/// The custom holder-set kinds registered at startup, as a borrowed slice.
// hidden: read by the executable's engine adapter and registry exposure.
#[doc(hidden)]
pub fn holder_set_type_declarations() -> crate::parts::Lookup<[HolderSetTypeInfo]> {
    crate::parts::installed_holder_set_type_list()
}
