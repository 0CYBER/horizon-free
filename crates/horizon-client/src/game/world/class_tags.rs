//! World-local generated class membership, shared by attachment and typed reads.
use horizon_client::blocks::BlockFacts;
use horizon_client::crafting::ResolvedSources;
use horizon_gameplay::class_tags::{add_memberships, refers_to_class};
use std::collections::{HashMap, HashSet};

const PREFIX: &str = "horizon:class/";

/// A recipe can read generated membership through a block-tag ingredient.
/// Keep any such recipe on the world build path, including nested ingredients.
pub(super) fn used_by_recipes(sources: &ResolvedSources) -> bool {
    sources
        .recipes
        .iter()
        .any(|recipe| refers_to_class(&recipe.resolved, PREFIX))
}

pub(super) fn prepare(
    datapack: &HashMap<String, HashSet<String>>,
    facts: &BlockFacts,
) -> HashMap<String, HashSet<String>> {
    merge(
        datapack,
        facts.states.iter().map(|state| {
            (
                state.name.as_ref(),
                state.classes.iter().map(|name| name.as_ref()),
            )
        }),
    )
}

pub(super) fn merge<'a>(
    datapack: &HashMap<String, HashSet<String>>,
    states: impl IntoIterator<Item = (&'a str, impl IntoIterator<Item = &'a str>)>,
) -> HashMap<String, HashSet<String>> {
    let mut tags = datapack.clone();
    tags.retain(|tag, _| {
        if tag.starts_with(PREFIX) {
            log::warn!("Ignoring reserved generated block tag {tag}");
            false
        } else {
            true
        }
    });
    add_memberships(&mut tags, states);
    tags
}

/// Install generated membership into both views of the same tag table.
pub(super) fn install(items: &mut horizon_items::items::Items, facts: &BlockFacts) {
    let generated = prepare(&items.block_tags, facts);
    items
        .block_tag_order
        .retain(|tag, _| !tag.starts_with(PREFIX));
    for (tag, members) in &generated {
        if tag.starts_with(PREFIX) {
            let mut members: Vec<_> = members.iter().cloned().collect();
            members.sort_unstable();
            items.block_tag_order.insert(tag.clone(), members);
        }
    }
    items.block_tags = generated;
}
