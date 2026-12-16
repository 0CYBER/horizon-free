//! One mod-created property-set generation shared by Host and menu prediction.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

impl Game<'_> {
    /// Mod-created recipe input membership in the current owning generation.
    pub(in crate::game) fn mod_recipe_property_contains(
        &self,
        set: &str,
        item: mod_api::ItemKey,
    ) -> bool {
        mod_api::__private::item_key_id(item)
            .is_some_and(|name| self.loop_context.mod_recipe_property_contains(set, name))
    }

    /// Publish once per owning load or server update, never from a slot read.
    pub(super) fn refresh_recipe_property_context(&mut self) {
        let mut sets = HashMap::<String, HashSet<String>>::new();
        if let Some(server) = &self.recipe_ui.server_properties.sets {
            if let Some(remote) = &self.remote {
                for (key, ids) in server
                    .iter()
                    .filter(|(key, _)| !key.starts_with("minecraft:"))
                {
                    let items = ids
                        .iter()
                        .filter_map(|id| {
                            remote
                                .builtin
                                .get("minecraft:item")
                                .and_then(|ids| ids.name(*id))
                                .or_else(|| remote.registries.name("minecraft:item", *id))
                        })
                        .filter(|name| *name != "minecraft:air")
                        .map(str::to_owned)
                        .collect();
                    sets.insert(key.clone(), items);
                }
            }
        } else if self.world_tables.is_some() || self.res.rest.get().is_some() {
            for (key, names) in self.recipes().custom_property_sets() {
                let items = names
                    .iter()
                    .filter(|name| self.res.items().get(name).is_some())
                    .cloned()
                    .collect();
                sets.insert(key.to_owned(), items);
            }
        }
        let item_tags = if let Some(remote) = &self.remote {
            remote
                .tags
                .as_ref()
                .filter(|_| remote.has_item_tags)
                .map(|tags| {
                    filter_item_tags(
                        &tags.item_tag_order,
                        self.res.rest.get().map(|_| self.res.items()),
                    )
                })
        } else if self.session_lock.is_some() {
            let items = self.items();
            Some(filter_item_tags(
                &items.item_tag_order,
                self.res.rest.get().map(|_| self.res.items()),
            ))
        } else {
            None
        };
        let loop_context = Arc::make_mut(&mut self.loop_context);
        loop_context.set_recipe_properties(Arc::new(sets));
        loop_context.set_item_tags(item_tags);
        if let Some(host) = self.lan.as_mut() {
            host.hub.loop_context = self.loop_context.clone();
        }
    }
}

/// Filter each item tag's ordered members against the completed item registry
/// when available, so absent optional items cannot create index gaps or inflate counts.
fn filter_item_tags(
    tags: &HashMap<String, Vec<String>>,
    registry: Option<&horizon_client::items::Items>,
) -> HashMap<String, Vec<String>> {
    tags.iter()
        .map(|(tag, members)| {
            let filtered = match registry {
                Some(items) => members
                    .iter()
                    .filter(|name| items.get(name).is_some())
                    .cloned()
                    .collect(),
                None => members.clone(),
            };
            (tag.clone(), filtered)
        })
        .collect()
}
