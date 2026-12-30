use super::*;

impl Game<'_> {
    /// Minecraft.disconnect's `ClientPlayerNetworkEvent.LoggingOut`: on
    /// leaving a world, and on quitting the game from one. Once per
    /// connection, whichever way out runs first.
    pub(in crate::game) fn client_logging_out(&mut self) {
        let Some(remote) = self.remote.as_mut().filter(|r| !r.logged_out) else {
            return;
        };
        remote.logged_out = true;
        let player = self
            .player
            .as_ref()
            .map(|_| (remote.entity_id, remote.profile));
        self.native_client_player_logging_out(player.map(|p| p.0), player.map(|p| p.1));
        // The level's entities, while a mod can still read them.
        self.tell_client_level_entities_leave();
        self.native_lifecycle.begin_close();
        self.native_lifecycle_world_closed();
        self.recipe_ui.server_properties = Default::default();
        self.recipe_ui.integrated_stations = None;
        self.refresh_recipe_property_context();
    }

    pub(super) fn remote_recipe_properties(
        &mut self,
        packet: horizon_protocol::packets::recipes::UpdateRecipes,
    ) {
        self.recipe_ui.server_properties.replace(packet);
        self.refresh_server_stonecutting();
        self.refresh_recipe_property_context();
    }

    /// The server's stonecutter choices with the connection's names and the
    /// server's item tags, again whenever either changes; an open stonecutter
    /// listed before the table was complete lists again from it. A client of
    /// its own world lists its server's recipes, its world's packs included.
    pub(in crate::game) fn refresh_server_stonecutting(&mut self) {
        let properties = &self.recipe_ui.server_properties;
        let table = match self.remote.as_ref() {
            Some(r) if self.integrated.is_none() => {
                let items = self.items();
                let item = |id: i32| {
                    r.builtin
                        .get("minecraft:item")
                        .and_then(|ids| ids.name(id))
                        .or_else(|| r.registries.name("minecraft:item", id))
                        .map(str::to_owned)
                };
                let tag = |name: &str| items.item_tag_order.get(name).cloned().unwrap_or_default();
                let dye = |id: &str| items.get(id).and_then(|i| i.dye.as_deref());
                let stack =
                    |sent: &horizon_protocol::item::Stack| self.to_stack(&Some(sent.clone()));
                let names = horizon_client::recipe_book::PacketNames {
                    item: &item,
                    category: &|_| None,
                    tag: &tag,
                    dye: Some(&dye),
                    stack: Some(&stack),
                };
                properties.stonecutting_table(&r.registries, &names, &stack)
            }
            _ => None,
        };
        self.recipe_ui.server_properties.stonecutting = table;
        // The packet follows the server's install of the tables it was made
        // from, so they are published by now.
        self.recipe_ui.integrated_stations = self.integrated.as_ref().and_then(|i| i.stations());
        self.relist_stonecutter();
    }
}
