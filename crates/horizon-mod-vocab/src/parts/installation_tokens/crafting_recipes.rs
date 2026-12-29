//! Cold engine lookup of registered crafting recipe owners.
/// Resolve only the enabled owner of this namespaced kind.
pub fn crafting_recipe(name: &str) -> Option<std::sync::Arc<dyn crate::CraftingRecipeHandler>> {
    crate::parts::installed_crafting_recipe(name)
}
/// Enabled kind IDs, including kinds whose last recipe disappeared on reload.
pub fn crafting_recipe_kinds() -> Vec<String> {
    crate::parts::installed_crafting_recipe_kinds()
}

/// A registered serializer's produced recipe type and retained owner.
pub fn recipe_serializer(
    name: &str,
) -> Option<(String, std::sync::Arc<dyn crate::CraftingRecipeHandler>)> {
    crate::parts::installed_recipe_serializer(name)
}

/// All enabled serializers and the independently registered types they produce.
pub fn recipe_serializers() -> Vec<(String, String)> {
    crate::parts::installed_recipe_serializers()
}

/// Whether this enabled serializer opts out of vanilla recipe-book learning and numbering.
pub fn recipe_special(name: &str) -> bool {
    crate::parts::installed_recipe_special(name)
}

/// Either supported serializer ABI, for engine dispatch.
pub fn recipe_owner(name: &str) -> Option<(String, crate::RecipeOwner)> {
    crate::parts::installed_recipe_owner(name)
}
