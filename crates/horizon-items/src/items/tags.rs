use crate::Result;
use horizon_world::{loot::PackOverlay, worldgen::tags::TagDefinitions};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use super::loader::load_instruments;

pub fn load_tags(
    root: &Path,
    kind: &str,
    overlay: &PackOverlay,
) -> Result<HashMap<String, HashSet<String>>> {
    Ok(tag_sets(&load_tag_lists(root, kind, overlay)?))
}
/// The same tags as sets, for membership reads over an ordered tag map.
pub(crate) fn tag_sets(lists: &HashMap<String, Vec<String>>) -> HashMap<String, HashSet<String>> {
    lists
        .iter()
        .map(|(name, members)| (name.clone(), members.iter().cloned().collect()))
        .collect()
}
/// The fluid tags of `root` and `overlay` (`data/<ns>/tags/fluid`): each tag
/// id to the fluids it names, in the sources' order. What a recipe load puts
/// into its context, for the fluid ingredients' `#tags`.
pub fn fluid_tag_list(root: &Path, overlay: &PackOverlay) -> Result<HashMap<String, Vec<String>>> {
    load_tag_lists(root, "fluid", overlay)
}
/// Every tag's contents in `TagLoader.tryBuildTag` order (a `LinkedHashSet`).
/// `overlay` adds a world's data packs over the game's own tag files.
pub fn load_tag_lists(
    root: &Path,
    kind: &str,
    overlay: &PackOverlay,
) -> Result<HashMap<String, Vec<String>>> {
    let known = match kind {
        // The instrument registry is data-driven, so its members are the
        // instruments the packs define (`load_instruments`), not a frozen
        // export's: a tag element naming no loaded instrument is missing like
        // any other registry's (`ElementLookup.fromFrozenRegistry` over the
        // registry being built). A root carrying no instrument files at all
        // keeps every element, as a root without the export does above.
        "instrument" => {
            let ids: HashSet<String> = load_instruments(root, overlay).into_keys().collect();
            (!ids.is_empty()).then_some(ids)
        }
        "block" | "item" | "fluid" | "entity_type" | "block_entity_type" | "potion"
        | "game_event" => {
            horizon_world::tag_layers::frozen_registry_ids(root, &[kind]).remove(kind)
        }
        _ => None,
    };
    Ok(load_tag_lists_matching(root, kind, overlay, |id| {
        known.as_ref().is_none_or(|ids| ids.contains(id))
    }))
}

/// `TagLoader.ElementLookup.fromFrozenRegistry`: validate each reference
/// while building the tag, so required and optional entries behave differently.
pub(crate) fn load_tag_lists_matching(
    root: &Path,
    kind: &str,
    overlay: &PackOverlay,
    known: impl Fn(&str) -> bool,
) -> HashMap<String, Vec<String>> {
    let namespaces = if kind == "enchantment" {
        // Enchantment registries also load loose definitions in unmarked roots.
        horizon_world::json_folder::namespaces(&root.join("data"))
    } else {
        crate::content_namespaces::tag_namespaces(root)
    };
    let definitions = load_tag_definitions(root, &namespaces, kind, overlay);
    definitions
        .build_resources(|id| known(id).then(|| id.to_owned()))
        .into_iter()
        .collect()
}

/// The same resource stack for gameplay and network binding. Resolve only
/// after all layers have been visited: a higher file can change a nested tag.
pub fn load_tag_definitions(
    root: &Path,
    namespaces: &[String],
    kind: &str,
    overlay: &PackOverlay,
) -> TagDefinitions {
    load_tag_definitions_with(root, namespaces, kind, overlay, true)
}

/// [`load_tag_definitions`], with the built-in convention layer (`c:` names no
/// vanilla data file defines) left out when `conventions` is false.
pub fn load_tag_definitions_with(
    root: &Path,
    namespaces: &[String],
    kind: &str,
    overlay: &PackOverlay,
    conventions: bool,
) -> TagDefinitions {
    let mut definitions = TagDefinitions::default();
    let folder = format!("tags/{kind}");
    for (id, entries) in horizon_core::convention_tags::defaults(kind).filter(|_| conventions) {
        if !overlay.hides_id(&folder, id)
            && let Err(e) = definitions.add_convention(id, entries)
        {
            log::warn!("Horizon: convention tag {id} skipped: {e}");
        }
    }
    let mut apply = |id: &str, bytes: &[u8], source: &str| {
        let result = std::str::from_utf8(bytes)
            .map_err(|e| e.to_string())
            .and_then(|json| {
                definitions
                    .apply_json(id, source, json)
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = result {
            log::warn!("Horizon: tag {id} from {source} skipped: {e}");
        }
    };
    // Vanilla 26.4's `#jukebox_containers`: the pinned 26.3 data has no such
    // tag, so seed the blocks a jukebox plays a playlist from before any file
    // loads: data and packs extend, replace or remove it like any vanilla tag.
    if kind == "block" && !overlay.hides("minecraft", "tags/block/jukebox_containers.json") {
        let values = [
            "minecraft:chest",
            "minecraft:trapped_chest",
            "minecraft:copper_chest",
            "minecraft:exposed_copper_chest",
            "minecraft:weathered_copper_chest",
            "minecraft:oxidized_copper_chest",
            "minecraft:waxed_copper_chest",
            "minecraft:waxed_exposed_copper_chest",
            "minecraft:waxed_weathered_copper_chest",
            "minecraft:waxed_oxidized_copper_chest",
        ];
        apply(
            "minecraft:jukebox_containers",
            serde_json::json!({ "values": values })
                .to_string()
                .as_bytes(),
            "minecraft",
        );
    }
    for namespace in namespaces {
        let dir = root.join("data").join(namespace).join(&folder);
        let files = match horizon_world::json_folder::read(&dir) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                log::warn!("Horizon: tag directory {} skipped: {e}", dir.display());
                continue;
            }
        };
        for file in &files.files {
            if !overlay.hidden.is_empty()
                && overlay.hides(namespace, &format!("{folder}/{}.json", file.name))
            {
                continue;
            }
            // One malformed prepared file is skipped with a warning naming
            // its tag, as in vanilla's `TagLoader.load`; the remaining
            // files still load.
            let tag = format!("{namespace}:{}", file.name);
            let bytes = match file.bytes() {
                Ok(bytes) => bytes,
                Err(e) => {
                    log::warn!(
                        "Horizon: tag {tag} from {} skipped: {e}",
                        file.path.display()
                    );
                    continue;
                }
            };
            apply(&tag, bytes, namespace);
        }
    }
    // The packs' entries join the game's own, in pack order; a `replace`
    // file drops what the lower sources put in and `remove` takes entries
    // out (`TagLoader.load` walks the resource stack the same way).
    // `tag_kind` reads the packs' keys
    // (`tags/<ns>:<registry>/<path>`) and yields the `ns:path` ids the raw
    // map is keyed by.
    for (id, files) in overlay.tag_kind(kind) {
        for bytes in files {
            apply(&id, bytes, "data pack");
        }
    }
    definitions
}
