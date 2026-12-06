//! Authoritative server recipe properties, replaced as one resource generation.
use horizon_protocol::packets::recipes::{HolderSet, SlotDisplay, UpdateRecipes};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// The client's current server generation. None is distinct from an empty
/// generation: before the first packet local preload data may be used, but
/// after an empty replacement no previous set may survive.
#[derive(Default)]
pub struct ServerRecipeProperties {
    pub sets: Option<Arc<HashMap<String, HashSet<i32>>>>,
    pub stonecutter: Arc<[(HolderSet, SlotDisplay)]>,
    /// `stonecutter` resolved with the connection's names and tags, which a
    /// remote client's stonecutter lists instead of its own recipes. None on
    /// a client of its own world, or before the first packet.
    pub stonecutting: Option<Arc<[crate::stations::Stonecutting]>>,
}
impl ServerRecipeProperties {
    /// Replace, never merge, including on data-pack reload.
    pub fn replace(&mut self, packet: UpdateRecipes) {
        self.sets = Some(Arc::new(
            packet
                .properties
                .into_iter()
                .map(|(key, items)| (key, items.into_iter().collect()))
                .collect(),
        ));
        self.stonecutter = packet.stonecutter.into();
    }
    /// The stonecutter's table from `stonecutter` (`PacketNames::stonecutting`)
    /// once the packet came, an empty list being an answer too. A choice
    /// naming an item tag waits until the connection received the server's
    /// item tags (`received`, see [`item_tags_received`]); the rest list now.
    pub fn stonecutting_table(
        &self,
        received: &horizon_protocol::registry::Dynamic,
        names: &super::PacketNames,
        stack: &dyn Fn(&horizon_protocol::item::Stack) -> Option<crate::items::ItemStack>,
    ) -> Option<Arc<[crate::stations::Stonecutting]>> {
        self.sets.is_some().then(|| {
            names
                .stonecutting(&self.stonecutter, item_tags_received(received), stack)
                .into()
        })
    }
}

/// Whether the connection received the server's item tags, from
/// `ClientboundUpdateTagsPacket` in configuration or play: an item registry
/// it named counts even with no tags, another registry's tags don't.
pub fn item_tags_received(received: &horizon_protocol::registry::Dynamic) -> bool {
    received.tags.contains_key("minecraft:item")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reload_replaces_sets_and_choices_without_mutating_captured_generation() {
        let mut state = ServerRecipeProperties::default();
        assert!(state.sets.is_none());
        state.replace(UpdateRecipes {
            properties: vec![("mod:input".into(), vec![4, 7, 4])],
            stonecutter: vec![(HolderSet::Items(vec![4]), SlotDisplay::Empty)],
        });
        let captured = state.sets.clone().unwrap();
        assert_eq!(captured["mod:input"], HashSet::from([4, 7]));
        state.replace(UpdateRecipes::default());
        assert!(state.sets.as_ref().unwrap().is_empty());
        assert!(state.stonecutter.is_empty());
        assert!(captured["mod:input"].contains(&7));
    }
}
