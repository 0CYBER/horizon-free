/// Encode an owned value with the shared native and wasm Wire contract.
///
/// Fields are encoded in declaration order. Enum tags are zero-based declaration
/// indices, independent of explicit discriminants. Use `#[wire(via = Type)]` to
/// encode through `From<&Self>` and validate decoding with `TryFrom<Type>`.
/// Borrowed call arguments are not owned Wire values.
///
/// ```compile_fail
/// #[derive(mod_api::Wire)]
/// struct Borrowed<'a> { bytes: &'a [u8] }
/// ```
///
/// ```compile_fail
/// struct NoWire;
/// #[derive(mod_api::Wire)]
/// struct MissingFieldForm { value: NoWire }
/// ```
///
/// ```compile_fail
/// #[derive(mod_api::Wire)]
/// #[wire(via = String)]
/// struct MissingConversions(u32);
/// ```
pub use horizon_mod_api_macros::Wire;

/// Internal test-fixture attribute for modules with multiple hook sets; mods use `#[mod_api::horizon_mod]`.
#[doc(hidden)]
pub use horizon_mod_api_macros::__subscriptions;
/// Mark a hook implementation and derive its subscriptions.
///
/// On `impl Hooks`, also exports `pub fn hooks()` using the mod's `Default`
/// implementation. Put that impl at the crate root so the launcher finds it.
///
/// An implementation without the attribute does not compile:
/// ```compile_fail
/// use mod_api::Hooks;
/// struct Mod;
/// impl Hooks for Mod {}
/// ```
/// Rustc rejects a misspelled trait method (E0407):
/// ```compile_fail,E0407
/// use mod_api::{self, Hooks};
/// #[derive(Default)]
/// struct Mod;
/// #[mod_api::horizon_mod]
/// impl Hooks for Mod {
///     fn baby_entity_spwan(&self) {}
/// }
/// ```
/// Two mod markers in one module define the same export:
/// ```compile_fail,E0428
/// use mod_api::{self, Hooks};
/// #[derive(Default)] struct A;
/// #[derive(Default)] struct B;
/// #[mod_api::horizon_mod] impl Hooks for A {}
/// #[mod_api::horizon_mod] impl Hooks for B {}
/// ```
pub use horizon_mod_api_macros::{horizon_mod, horizon_part, if_installed};

/// Mark a mod's Part, service or capability interface for calls across native and wasm mods.
/// A library declares a [`PartKind`](crate::PartKind) with this trait. An add-on attaches a
/// concrete implementation with `registrar.attach_part`. A server service uses a
/// [`ServiceKey`](crate::ServiceKey) and a factory registered with `registrar.provide_service`.
///
/// For capabilities, a mod's own handler can answer across native
/// and wasm mods: a wasm mod looks up a native mod's handler, and the reverse
/// (`docs/modding/src/concepts/capabilities/own-capability.md`).
///
/// Make the capability's key with `CapabilityKey::extension` (or `ItemCapabilityKey::extension`,
/// `EntityCapabilityKey::extension`). Each method takes `&self`, then
/// `host: &mut dyn ServerHost`, then Wire values (by value, `&T`, `&str`, `&[T]` or an `Option`
/// of one of those borrows), and answers a Wire value that is also `Default`: the answer when the
/// other side can't complete the call (its mod stopped).
///
/// ```ignore
/// #[mod_api::extension]
/// pub trait ChemicalHandler: Send + Sync {
///     fn tanks(&self, host: &mut dyn mod_api::ServerHost) -> usize;
///     fn insert(&self, host: &mut dyn mod_api::ServerHost, tx: &mod_api::Transaction, chemical: &str, amount: u64) -> u64;
/// }
/// pub const CHEMICAL: mod_api::CapabilityKey<dyn ChemicalHandler> =
///     mod_api::CapabilityKey::extension("mekanism:chemical");
/// ```
///
/// A `&mut` argument does not compile:
/// ```compile_fail
/// #[mod_api::extension]
/// pub trait Bad: Send + Sync {
///     fn fill(&self, host: &mut dyn mod_api::ServerHost, into: &mut Vec<u8>);
/// }
/// ```
pub use horizon_mod_api_macros::extension;
