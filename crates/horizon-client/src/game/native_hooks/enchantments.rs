use super::*;
use crate::game::api_values::TryIntoApi;
use horizon_protocol::item::Names;
use horizon_protocol::registry::SyncedNames;

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// Registered enchantments, in registry order.
    pub(in crate::game) fn enchantments(&self) -> Vec<EnchantmentInfo> {
        let enchantments = self.item_enchantments();
        // A server-only enchantment's curse membership comes from the synced
        // `minecraft:curse` tag: the remote table `with_entries` built clones
        // this client's tags, which never held the new entry. No synced tag
        // (not connected, or none sent yet) keeps the table's own tags.
        let synced_curses = self.remote.as_ref().and_then(|r| {
            let ids = r
                .registries
                .tag("minecraft:enchantment", "minecraft:curse")?;
            let names = SyncedNames {
                builtin: &r.builtin,
                dynamic: &r.registries,
            };
            Some(
                ids.iter()
                    .filter_map(|&id| names.name("minecraft:enchantment", id))
                    .collect::<Vec<_>>(),
            )
        });
        enchantments
            .list
            .iter()
            .map(|e| {
                let description = e.description_text.try_into_api().unwrap_or_else(|error| {
                    log::debug!(
                        "Using a plain description for enchantment {} in the mod API: {error:?}",
                        e.id
                    );
                    mod_api::Text::literal(e.description.clone())
                });
                let curse = match &synced_curses {
                    Some(curses) => curses.iter().any(|c| c.as_str() == &*e.id),
                    None => enchantments.is_curse(&e.id),
                };
                mod_api::EnchantmentInfo::new(
                    e.id.to_string(),
                    e.max_level,
                    e.weight,
                    e.anvil_cost,
                    curse,
                    description,
                )
            })
            .collect()
    }
    /// `Enchantment.getMinCost(level)`: the enchanting power needed, or None for an unknown id.
    pub(in crate::game) fn enchantment_min_cost(&self, id: &str, level: u32) -> Option<i32> {
        self.item_enchantments()
            .get(id)
            .map(|e| e.min_cost.calculate(level))
    }
    /// `ItemStack.getHoverName()` as plain text, in the client's language.
    pub(in crate::game) fn hover_name(&self, stack: &ItemStack) -> String {
        self.stack_hover_name(stack)
    }
    /// Whether enchantment `id` can go on `item` (`Enchantment.isSupportedItem`).
    pub(in crate::game) fn enchantment_supports(&self, id: &str, item: mod_api::ItemKey) -> bool {
        let Some(item) = mod_api::__private::item_key_id(item) else {
            return false;
        };
        self.item_enchantments().can_enchant(self.items(), id, item)
    }
}
