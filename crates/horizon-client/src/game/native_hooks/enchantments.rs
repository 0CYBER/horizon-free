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
    /// `ItemStack.getHoverName()` as a text component: the custom name, a
    /// part's `item_name`, else vanilla's hover name (see
    /// `stations::hover_name_text` for the vanilla order).
    pub(in crate::game) fn hover_name_text(&self, stack: &ItemStack) -> horizon_client::text::Text {
        if stack
            .data()
            .and_then(|data| data.custom_name.as_ref())
            .is_none()
            && let Some(name) = self.part_item_name(stack)
        {
            return name;
        }
        horizon_client::stations::hover_name_text(&self.pack.names, stack)
    }
    /// Whether enchantment `id` can go on `item` (`Enchantment.isSupportedItem`).
    pub(in crate::game) fn enchantment_supports(&self, id: &str, item: mod_api::ItemKey) -> bool {
        let Some(item) = mod_api::__private::item_key_id(item) else {
            return false;
        };
        self.item_enchantments()
            .is_supported_item(self.items(), id, item)
    }
}

#[cfg(test)]
mod tests {
    use mod_api::{ClientHost, ServerHost, Text, text::TextContent};

    /// `ItemsHost::hover_name_text` works on the server host, returns components
    /// in vanilla order (keeping translatable keys unresolved so each viewer
    /// sees their own language), and leaves `ItemsClientHost::hover_name` intact.
    #[test]
    #[ignore = "daily"]
    fn server_hover_name_text_returns_vanilla_components_and_client_string_stays_intact() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let server: &dyn ServerHost = game;
            let client: &dyn ClientHost = game;
            let stack = |snbt: &str| server.item_from_snbt(snbt).unwrap();

            let renamed = stack(
                r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:custom_name":"Blade"}}"#,
            );
            let renamed_name = server.hover_name_text(&renamed).unwrap();
            assert_eq!(renamed_name, Text::literal("Blade"));
            assert_eq!(renamed_name.style.italic, None);
            assert_eq!(client.hover_name(&renamed), "Blade");

            let potion = stack(
                r#"{id:"minecraft:potion",count:1,components:{"minecraft:potion_contents":{potion:"minecraft:strong_healing"}}}"#,
            );
            assert_eq!(
                server.hover_name_text(&potion).unwrap(),
                Text::translate("item.minecraft.potion.effect.healing", vec![])
            );

            let book = stack(
                r#"{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:{raw:"Log"},author:"A",pages:[{raw:"p"}]}}}"#,
            );
            assert_eq!(server.hover_name_text(&book).unwrap(), Text::literal("Log"));

            let stone = stack(r#"{id:"minecraft:stone",count:1}"#);
            let stone_name = server.hover_name_text(&stone).unwrap();
            assert_eq!(
                stone_name.content,
                TextContent::Translatable {
                    key: "block.minecraft.stone".into(),
                    fallback: None,
                    arguments: vec![],
                }
            );

            let diamond = stack(r#"{id:"minecraft:diamond",count:1}"#);
            assert_eq!(
                server.hover_name_text(&diamond).unwrap().content,
                TextContent::Translatable {
                    key: "item.minecraft.diamond".into(),
                    fallback: None,
                    arguments: vec![],
                }
            );

            horizon_client::lang::scoped(
                horizon_client::lang::Language::of(
                    "es_es",
                    [("block.minecraft.stone".into(), "Piedra".into())],
                ),
                || {
                    assert_eq!(server.text_string(&stone_name).unwrap(), "Piedra");
                    assert_eq!(server.text_string(&renamed_name).unwrap(), "Blade");
                },
            );
        });
    }
}
