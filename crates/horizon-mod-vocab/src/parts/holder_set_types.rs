use super::*;

/// The custom holder-set kinds registered at startup, as a borrowed slice.
pub(crate) fn installed_holder_set_type_list()
-> &'static [crate::world::holder_set_type::HolderSetTypeInfo] {
    installed().map_or(&[], |installed| installed.holder_set_types.as_slice())
}

impl dyn Registrar + '_ {
    /// Register custom holder-set kind `name` (`filtered` or `mymod:filtered`)
    /// once at startup (NeoForge's `neoforge:holder_set_type`).
    ///
    /// Data packs and other mods can then write `{"type": "mymod:filtered", ...}`
    /// wherever the game decodes a holder set. The identifier must be in a
    /// namespace owned by the calling mod's manifest; reserved namespaces
    /// (`minecraft:`, `neoforge:`), foreign namespaces, malformed names,
    /// duplicates, and non-both-side packages are refused at startup, naming
    /// the mod.
    ///
    /// For example, implement `HolderSetKind` for `Filtered`, then call
    /// `registrar.register_holder_set_type("filtered", Filtered)` in `Hooks::register`.
    /// Its `decode` reads the object fields and `resolve` can filter `lookup.all()?`.
    ///
    /// Not on wasm: the registry lookup is borrowed by the native callback.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn register_holder_set_type<K: crate::HolderSetKind>(&mut self, name: &str, kind: K) {
        self.add_holder_set_type(
            name,
            crate::world::holder_set_type::erase_holder_set_kind(kind),
        );
    }
}

/// Registrar operations for custom holder-set kinds.
pub trait HolderSetTypesRegistrar {
    /// Register custom holder-set kind `name` with `kind`; mods reach it through
    /// `register_holder_set_type`.
    ///
    /// Not on wasm: the registry lookup is borrowed by the native callback.
    #[cfg(not(target_arch = "wasm32"))]
    fn add_holder_set_type(
        &mut self,
        name: &str,
        kind: Arc<dyn crate::__private::ErasedHolderSetKind>,
    );
}
