//! Startup registration and portable values for mod crafting recipe kinds.
use super::*;
use crate::wire::{Reader, Wire, WireError, Writer};

/// An owned, untrimmed crafting grid. Cells are row-major; empty cells are None.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct CraftingGrid {
    /// Grid width, from one through three.
    pub width: u32,
    /// Grid height, from one through three.
    pub height: u32,
    /// Exactly width times height cells.
    pub cells: Vec<Option<crate::ItemStack>>,
}
impl CraftingGrid {
    /// Validate dimensions and retain an owned snapshot.
    pub fn new(
        width: u32,
        height: u32,
        cells: Vec<Option<crate::ItemStack>>,
    ) -> Result<Self, String> {
        if !(1..=3).contains(&width)
            || !(1..=3).contains(&height)
            || cells.len() != (width * height) as usize
        {
            return Err("invalid crafting grid dimensions".into());
        }
        Ok(Self {
            width,
            height,
            cells,
        })
    }
}

/// A kind's opaque Wire-encoded value. Only its owning handler interprets these bytes.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct CraftingRecipeValue {
    /// The registered value's encoding; the loader admits at most 1 MiB.
    pub bytes: Vec<u8>,
}
impl CraftingRecipeValue {
    /// Retain an encoded value produced by its owning serializer.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
}

/// Explicit codec for a recipe kind's own value. Omit it to refuse registration.
// no wire: process-local typed codec functions; only their encoded values cross.
#[non_exhaustive]
pub struct CraftingRecipeCodec<T> {
    encode: fn(&T) -> Result<CraftingRecipeValue, String>,
    decode: fn(&CraftingRecipeValue) -> Result<T, String>,
}
impl<T: Wire> CraftingRecipeCodec<T> {
    /// Use the same Wire encoding on native and wasm targets.
    pub fn wire() -> Self {
        Self {
            encode: |value| {
                let mut out = Writer::new();
                out.limit(1024 * 1024);
                value.put(&mut out);
                if let Some(error) = out.error() {
                    return Err(error.to_string());
                }
                Ok(CraftingRecipeValue::new(out.into_bytes()))
            },
            decode: |value| Reader::decode(&value.bytes).map_err(|error| error.to_string()),
        }
    }
}

/// A mod's typed crafting serializer and pure matching callbacks.
/// Register through Hooks::register with its RegistrationContext. Callback failures refuse
/// the file or craft; do not panic. Values must have an explicit Wire codec.
pub trait CraftingRecipeKind: Send + Sync + 'static {
    /// Mod-owned decoded recipe data.
    type Value: Send + Sync + 'static;
    /// Portable codec; the default refuses registration by kind name.
    fn codec(&self) -> Option<CraftingRecipeCodec<Self::Value>> {
        None
    }
    /// Decode the JSON object with its type field removed.
    fn decode(&self, json: &str) -> Result<Self::Value, String>;
    /// Write the decoded value for Horizon client synchronization.
    fn write(&self, value: &Self::Value) -> Result<String, String>;
    /// Whether this value matches the owned grid snapshot.
    fn matches(&self, value: &Self::Value, grid: CraftingGrid) -> bool;
    /// Assemble the result after a successful match. Counts must be 1 through 99;
    /// unknown item keys and larger counts refuse the result.
    fn assemble(&self, value: &Self::Value, grid: CraftingGrid) -> Option<crate::ItemStack>;
    /// One remainder per input cell; None uses the default item remainders.
    /// Asked once per server take, with the grid before consumption. Each count must
    /// be 1 through 99. An invalid key, count or vector length uses defaults.
    fn remaining_items(
        &self,
        value: &Self::Value,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<crate::ItemStack>>> {
        let _ = (value, grid);
        None
    }
}

/// Portable dispatch to the sole owner of a registered kind.
// hidden: type erasure for generated native/wasm registration transport.
#[doc(hidden)]
pub trait CraftingRecipeHandler: Send + Sync {
    /// Decode one recipe object.
    fn decode(&self, json: &str) -> Result<CraftingRecipeValue, String>;
    /// Write one decoded value for sync.
    fn write(&self, value: &CraftingRecipeValue) -> Result<String, String>;
    /// Test this owner's recipe.
    fn matches(&self, value: &CraftingRecipeValue, grid: CraftingGrid) -> bool;
    /// Assemble this owner's recipe.
    fn assemble(&self, value: &CraftingRecipeValue, grid: CraftingGrid)
    -> Option<crate::ItemStack>;
    /// Return custom remainders or the default policy.
    fn remaining_items(
        &self,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<crate::ItemStack>>>;
}
crate::wire::wire_handlers::handler!(dyn CraftingRecipeHandler, "CraftingRecipeHandler");
struct TypedKind<K: CraftingRecipeKind> {
    kind: K,
    codec: CraftingRecipeCodec<K::Value>,
}
impl<K: CraftingRecipeKind> CraftingRecipeHandler for TypedKind<K> {
    fn decode(&self, json: &str) -> Result<CraftingRecipeValue, String> {
        (self.codec.encode)(&self.kind.decode(json)?)
    }
    fn write(&self, value: &CraftingRecipeValue) -> Result<String, String> {
        self.kind.write(&(self.codec.decode)(value)?)
    }
    fn matches(&self, value: &CraftingRecipeValue, grid: CraftingGrid) -> bool {
        (self.codec.decode)(value).is_ok_and(|value| self.kind.matches(&value, grid))
    }
    fn assemble(
        &self,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<crate::ItemStack> {
        self.kind.assemble(&(self.codec.decode)(value).ok()?, grid)
    }
    fn remaining_items(
        &self,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<crate::ItemStack>>> {
        self.kind
            .remaining_items(&(self.codec.decode)(value).ok()?, grid)
    }
}
impl dyn Registrar + '_ {
    /// Register a crafting kind once at startup. Duplicate names, foreign namespaces,
    /// and values without an explicit Wire codec refuse startup, naming the kind.
    pub fn register_crafting_recipe_serializer<K: CraftingRecipeKind>(
        &mut self,
        name: &str,
        kind: K,
    ) {
        let handler = typed_handler(kind);
        self.add_recipe_serializer(name, "minecraft:crafting", handler);
    }
}
/// Startup operations for registered crafting kinds.
pub trait RecipeSerializersRegistrar {
    /// Register one owner, or refuse a value without Wire support.
    fn add_recipe_serializer(
        &mut self,
        name: &str,
        recipe_type: &str,
        handler: Option<Arc<dyn CraftingRecipeHandler>>,
    );
    /// Register a special serializer without changing the existing registration call's Wire ABI.
    fn add_special_recipe_serializer(
        &mut self,
        name: &str,
        recipe_type: &str,
        handler: Option<Arc<dyn CraftingRecipeHandler>>,
    );
    /// Register a context-aware crafting serializer.
    fn add_recipe_serializer_v2(
        &mut self,
        name: &str,
        handler: Option<Arc<dyn CraftingRecipeHandlerV2>>,
    );
    /// Declare a namespaced read-only recipe type.
    fn register_recipe_type(&mut self, name: &str);
}
impl Parts {
    fn recipe_registration(&self, name: &str) -> Option<&RegisteredRecipeSerializer> {
        let registration = self.recipe_serializers.get(name)?;
        (crate::mod_index_on(registration.owner)
            && (registration.recipe_type == "minecraft:crafting"
                || self
                    .recipe_types
                    .contains_key(registration.recipe_type.as_str())))
        .then_some(registration)
    }
}

/// Resolve an installed owner without scanning mods.
pub(crate) fn installed_crafting_recipe(name: &str) -> Option<Arc<dyn CraftingRecipeHandler>> {
    let table = installed()?;
    let registration = table.keys.recipe_registration(name)?;
    let RecipeOwner::Legacy(handler) = &registration.handler else {
        return None;
    };
    (registration.recipe_type == "minecraft:crafting").then(|| handler.clone())
}

/// The book needs no callback or owned copy of the handler when numbering displays.
pub(crate) fn installed_recipe_special(name: &str) -> bool {
    installed()
        .as_ref()
        .and_then(|installed| installed.keys.recipe_registration(name))
        .is_some_and(|registration| registration.special)
}

/// Enumerate enabled kinds at the cold synchronization boundary, including empty kinds.
pub(crate) fn installed_crafting_recipe_kinds() -> Vec<String> {
    let Some(installed) = installed() else {
        return Vec::new();
    };
    let mut kinds: Vec<_> = installed
        .keys
        .recipe_serializers
        .iter()
        .filter(|(_, registration)| {
            crate::mod_index_on(registration.owner)
                && registration.recipe_type == "minecraft:crafting"
        })
        .map(|(kind, _)| kind.to_string())
        .collect();
    kinds.sort();
    kinds
}

/// Resolve a serializer and its separately registered recipe type.
pub(crate) fn installed_recipe_serializer(
    name: &str,
) -> Option<(String, Arc<dyn CraftingRecipeHandler>)> {
    let (kind, RecipeOwner::Legacy(handler)) = installed_recipe_owner(name)? else {
        return None;
    };
    Some((kind, handler))
}

/// Resolve either ABI at the engine boundary.
pub(crate) fn installed_recipe_owner(name: &str) -> Option<(String, RecipeOwner)> {
    let table = installed()?;
    let registration = table.keys.recipe_registration(name)?;
    Some((
        registration.recipe_type.clone(),
        registration.handler.clone(),
    ))
}

pub(super) fn typed_handler<K: CraftingRecipeKind>(
    kind: K,
) -> Option<Arc<dyn CraftingRecipeHandler>> {
    kind.codec()
        .map(|codec| Arc::new(TypedKind { kind, codec }) as Arc<dyn CraftingRecipeHandler>)
}

pub(crate) fn installed_recipe_serializers() -> Vec<(String, String)> {
    installed().map_or_else(Vec::new, |installed| {
        installed
            .keys
            .recipe_serializers
            .iter()
            .filter(|(_, registration)| crate::mod_index_on(registration.owner))
            .map(|(id, registration)| (id.to_string(), registration.recipe_type.clone()))
            .collect()
    })
}

/// Frozen loop metadata plus per-cell default remainders for custom crafting kinds.
pub trait CraftingRemainders: crate::LoopContext {
    /// Default crafting remainder for `cell` (row-major in the passed `CraftingGrid`),
    /// computed from the pre-consumption input stack with full component awareness.
    /// Returns `None` for empty or out-of-range cells, or when the item has no remainder.
    fn default_remainder(&self, cell: usize) -> Option<crate::ItemStack>;
}

/// A mod's typed crafting serializer and pure matching callbacks.
/// Register through Hooks::register with its RegistrationContext. Callback failures refuse
/// the file or craft; do not panic. Values must have an explicit Wire codec.
pub trait CraftingRecipeKindV2: Send + Sync + 'static {
    /// Mod-owned decoded recipe data.
    type Value: Send + Sync + 'static;
    /// Portable codec; the default refuses registration by kind name.
    fn codec(&self) -> Option<CraftingRecipeCodec<Self::Value>> {
        None
    }
    /// Decode the JSON object with its type field removed.
    fn decode(&self, json: &str) -> Result<Self::Value, String>;
    /// Write the decoded value for Horizon client synchronization.
    fn write(&self, value: &Self::Value) -> Result<String, String>;
    /// Whether this value matches the owned grid snapshot, using frozen loop metadata.
    fn matches(
        &self,
        context: &dyn crate::LoopContext,
        value: &Self::Value,
        grid: CraftingGrid,
    ) -> bool;
    /// Assemble the result after a successful match. Counts must be 1 through 99;
    /// unknown item keys and larger counts refuse the result.
    fn assemble(
        &self,
        context: &dyn crate::LoopContext,
        value: &Self::Value,
        grid: CraftingGrid,
    ) -> Option<crate::ItemStack>;
    /// One remainder per input cell; None uses the default item remainders.
    /// Asked once per server take, with the grid before consumption and a reader
    /// for frozen tags and per-cell default remainders. Each count must be 1 through 99.
    /// An invalid key, count or vector length uses defaults.
    fn remaining_items(
        &self,
        context: &dyn CraftingRemainders,
        value: &Self::Value,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<crate::ItemStack>>> {
        let _ = (context, value, grid);
        None
    }
}

/// Portable dispatch to the sole owner of a registered kind.
// hidden: type erasure for generated native/wasm registration transport.
#[doc(hidden)]
pub trait CraftingRecipeHandlerV2: Send + Sync {
    /// Decode one recipe object.
    fn decode(&self, json: &str) -> Result<CraftingRecipeValue, String>;
    /// Write one decoded value for sync.
    fn write(&self, value: &CraftingRecipeValue) -> Result<String, String>;
    /// Test this owner's recipe.
    fn matches(
        &self,
        context: &dyn crate::LoopContext,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> bool;
    /// Assemble this owner's recipe.
    fn assemble(
        &self,
        context: &dyn crate::LoopContext,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<crate::ItemStack>;
    /// Return custom remainders or the default policy.
    fn remaining_items(
        &self,
        context: &dyn CraftingRemainders,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<crate::ItemStack>>>;
}
crate::wire::wire_handlers::handler!(dyn CraftingRecipeHandlerV2, "CraftingRecipeHandlerV2");
struct TypedKindV2<K: CraftingRecipeKindV2> {
    kind: K,
    codec: CraftingRecipeCodec<K::Value>,
}
impl<K: CraftingRecipeKindV2> CraftingRecipeHandlerV2 for TypedKindV2<K> {
    fn decode(&self, json: &str) -> Result<CraftingRecipeValue, String> {
        (self.codec.encode)(&self.kind.decode(json)?)
    }
    fn write(&self, value: &CraftingRecipeValue) -> Result<String, String> {
        self.kind.write(&(self.codec.decode)(value)?)
    }
    fn matches(
        &self,
        context: &dyn crate::LoopContext,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> bool {
        (self.codec.decode)(value).is_ok_and(|value| self.kind.matches(context, &value, grid))
    }
    fn assemble(
        &self,
        context: &dyn crate::LoopContext,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<crate::ItemStack> {
        self.kind
            .assemble(context, &(self.codec.decode)(value).ok()?, grid)
    }
    fn remaining_items(
        &self,
        context: &dyn CraftingRemainders,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<crate::ItemStack>>> {
        self.kind
            .remaining_items(context, &(self.codec.decode)(value).ok()?, grid)
    }
}
impl dyn Registrar + '_ {
    /// Register a crafting kind once at startup. Duplicate names, foreign namespaces,
    /// and values without an explicit Wire codec refuse startup, naming the kind.
    pub fn register_crafting_recipe_serializer_v2<K: CraftingRecipeKindV2>(
        &mut self,
        name: &str,
        kind: K,
    ) {
        let handler = typed_handler_v2(kind);
        self.add_recipe_serializer_v2(name, handler);
    }
}
pub(super) fn typed_handler_v2<K: CraftingRecipeKindV2>(
    kind: K,
) -> Option<Arc<dyn CraftingRecipeHandlerV2>> {
    kind.codec()
        .map(|codec| Arc::new(TypedKindV2 { kind, codec }) as Arc<dyn CraftingRecipeHandlerV2>)
}

// no wire: engine-only storage; only the selected handler crosses the boundary.
/// Engine-side dispatch; a serializer has exactly one ABI and one owner.
// hidden: the engine selects the registered ABI; mods implement the corresponding recipe handler.
#[doc(hidden)]
#[derive(Clone)]
#[non_exhaustive]
pub enum RecipeOwner {
    Legacy(Arc<dyn CraftingRecipeHandler>),
    Context(Arc<dyn CraftingRecipeHandlerV2>),
}
impl RecipeOwner {
    pub fn decode(&self, json: &str) -> Result<CraftingRecipeValue, String> {
        match self {
            Self::Legacy(h) => h.decode(json),
            Self::Context(h) => h.decode(json),
        }
    }
    pub fn write(&self, value: &CraftingRecipeValue) -> Result<String, String> {
        match self {
            Self::Legacy(h) => h.write(value),
            Self::Context(h) => h.write(value),
        }
    }
    pub fn matches(
        &self,
        context: &dyn crate::LoopContext,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> bool {
        match self {
            Self::Legacy(h) => h.matches(value, grid),
            Self::Context(h) => h.matches(context, value, grid),
        }
    }
    pub fn assemble(
        &self,
        context: &dyn crate::LoopContext,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<crate::ItemStack> {
        match self {
            Self::Legacy(h) => h.assemble(value, grid),
            Self::Context(h) => h.assemble(context, value, grid),
        }
    }
    pub fn remaining_items(
        &self,
        context: &dyn CraftingRemainders,
        value: &CraftingRecipeValue,
        grid: CraftingGrid,
    ) -> Option<Vec<Option<crate::ItemStack>>> {
        match self {
            Self::Legacy(h) => h.remaining_items(value, grid),
            Self::Context(h) => h.remaining_items(context, value, grid),
        }
    }
}
