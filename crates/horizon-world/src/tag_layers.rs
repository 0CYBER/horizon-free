//! One tag's files over the resource stack, folded as NeoForge 26.3's
//! `TagLoader` folds them: each file's `values` are added, then its `remove`
//! entries (NeoForge's `TagFile.remove`) are removed, in pack order, and a
//! `replace` file drops what the lower files gave, removals included. The
//! readers that resolve tags from JSON build each tag from these layers.
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

mod resolve;

#[cfg(test)]
pub(crate) mod work_budget {
    use std::cell::Cell;

    thread_local! { static REMAINING: Cell<Option<usize>> = const { Cell::new(None) }; }

    pub(crate) fn check_step() {
        REMAINING.with(|budget| {
            if let Some(remaining) = budget.get() {
                budget.set(Some(
                    remaining
                        .checked_sub(1)
                        .expect("tag traversal exceeded its work budget"),
                ));
            }
        });
    }

    pub(crate) fn with_limit<T>(limit: usize, run: impl FnOnce() -> T) -> T {
        REMAINING.with(|budget| budget.set(Some(limit)));
        let result = run();
        REMAINING.with(|budget| budget.set(None));
        result
    }
}

/// A tag's entries over its layers, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagLayers(Vec<Entry>);

/// One tag file entry: an id or `#tag`, whether it removes
/// (`TagLoader.EntryWithSource.remove`), and whether it is `required`
/// (`TagEntry.required`, true unless the entry says `"required": false`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    id: String,
    remove: bool,
    required: bool,
}

/// A tag file entry's id: a string, or an object's `id` (`TagEntry.CODEC`).
pub fn entry_id(entry: &Value) -> Option<&str> {
    entry.as_str().or_else(|| entry.get("id")?.as_str())
}

impl TagLayers {
    /// One flat layer of successfully bound members, in registry tag order.
    /// The ids are already qualified, deduplicated and free of tag references.
    pub(crate) fn bound(members: Vec<String>) -> Self {
        Self(
            members
                .into_iter()
                .map(|id| Entry {
                    id,
                    remove: false,
                    required: true,
                })
                .collect(),
        )
    }

    /// Read a normalized loot layer without rebuilding it or cloning its members.
    /// Only use this for [`crate::loot::BoundTag::Layer`]. An unresolved file
    /// may still contain nested tags, removals and missing references.
    pub fn bound_ids(&self) -> impl ExactSizeIterator<Item = &String> {
        self.0.iter().map(|entry| &entry.id)
    }

    /// The layers of one file.
    pub fn from_file(file: &Value) -> Self {
        let mut layers = Self::default();
        layers.push(file);
        layers
    }

    /// One more file, over the layers below it (conditions already
    /// checked): `replace` drops them, then its `values` and `remove` follow.
    /// Inside `values`, an entry of `{"id": ..., "remove": true}`
    /// (`TagLoader.EntryWithSource.remove`) removes like a `remove` entry,
    /// so one merged file can carry adds and removals in file order.
    pub fn push(&mut self, file: &Value) {
        if file.get("replace").and_then(Value::as_bool) == Some(true) {
            self.0.clear();
        }
        let push_entry = |entry: &Value, remove: bool, out: &mut Vec<Entry>| {
            let Some(id) = entry_id(entry) else {
                return;
            };
            let removes = remove || (entry.get("remove").and_then(Value::as_bool) == Some(true));
            let required = entry.get("required").and_then(Value::as_bool) != Some(false);
            let (prefix, name) = id.strip_prefix('#').map_or(("", id), |name| ("#", name));
            let id = if name.contains(':') {
                format!("{prefix}{name}")
            } else {
                format!("{prefix}minecraft:{name}")
            };
            out.push(Entry {
                id,
                remove: removes,
                required,
            });
        };
        let mut next = Vec::new();
        if let Some(values) = file.get("values").and_then(Value::as_array) {
            values
                .iter()
                .for_each(|entry| push_entry(entry, false, &mut next));
        }
        if let Some(entries) = file.get("remove").and_then(Value::as_array) {
            entries
                .iter()
                .for_each(|entry| push_entry(entry, true, &mut next));
        }
        self.0.extend(next);
    }

    /// The `#tags` the entries name, adding or removing: what building
    /// the tag needs built first.
    pub fn tags(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|entry| entry.id.strip_prefix('#'))
    }

    /// The tag's members (`TagLoader.tryBuildTag`): each entry in order adds
    /// to or removes from an insertion-ordered set; a `#tag` adds or removes
    /// every member `members` gives for it. A removal never fails the tag.
    pub fn build(&self, mut members: impl FnMut(&str) -> Vec<String>) -> Vec<String> {
        self.build_ordered(|tag| members(tag).into_iter().map(Cow::Owned), |_| true)
    }

    /// As [`Self::build`], an element `known` doesn't have adding nothing
    /// (`TagEntry.build`: `lookup.element` gives no value for it).
    fn build_ordered<'a, I: IntoIterator<Item = Cow<'a, str>>>(
        &'a self,
        mut members: impl FnMut(&str) -> I,
        known: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let mut positions = HashMap::new();
        let mut next_position = 0;
        for Entry {
            id: entry, remove, ..
        } in &self.0
        {
            let mut apply = |id: Cow<'a, str>| {
                if *remove {
                    positions.remove(id.as_ref());
                } else if let std::collections::hash_map::Entry::Vacant(slot) = positions.entry(id)
                {
                    slot.insert(next_position);
                    next_position += 1;
                }
            };
            if let Some(tag) = entry.strip_prefix('#') {
                members(tag).into_iter().for_each(apply);
            } else if known(entry) {
                apply(Cow::Borrowed(entry));
            }
        }
        // Removed positions stay empty. Re-adding a value gives it a new position.
        let mut ordered = vec![None; next_position];
        for (id, position) in positions {
            ordered[position] = Some(id.into_owned());
        }
        ordered.into_iter().flatten().collect()
    }
}

/// Tank-only fluids declared by loaded mods have no registry export.
static DECLARED_FLUIDS: OnceLock<fn() -> Vec<String>> = OnceLock::new();

pub fn install_declared_fluids(source: fn() -> Vec<String>) {
    let _ = DECLARED_FLUIDS.set(source);
}

/// `TagLoader.ElementLookup.fromFrozenRegistry`: read just the registries
/// requested by this load. A missing export is distinct from an empty one.
pub fn frozen_registry_ids<'a>(
    root: &Path,
    kinds: &[&'a str],
) -> HashMap<&'a str, HashSet<String>> {
    #[derive(serde::Deserialize)]
    struct Export<'a> {
        #[serde(borrow, default)]
        by_registry: HashMap<String, &'a serde_json::value::RawValue>,
    }
    #[derive(serde::Deserialize)]
    struct Registry {
        #[serde(default)]
        entries: HashMap<String, serde::de::IgnoredAny>,
    }
    #[derive(serde::Deserialize)]
    struct Ids {
        ids: Vec<String>,
    }
    fn qualify(id: String) -> String {
        if id.contains(':') {
            id
        } else {
            format!("minecraft:{id}")
        }
    }
    let mut result = HashMap::new();
    if kinds.contains(&"potion") {
        // The potion registry is frozen at bootstrap (`Potions.bootstrap`):
        // a tag entry naming no registered potion is omitted when optional
        // and fails its tag when required, as for the other frozen kinds.
        result.insert(
            "potion",
            crate::loot::VANILLA_POTIONS
                .iter()
                .copied()
                .map(str::to_owned)
                .collect(),
        );
    }
    if kinds.contains(&"entity_type")
        && let Ok(bytes) = fs::read(root.join("entity-types.json"))
        && let Ok(rows) = serde_json::from_slice::<HashMap<String, serde::de::IgnoredAny>>(&bytes)
            .inspect_err(|e| log::warn!("Horizon: entity-types.json is unreadable: {e}"))
    {
        result.insert("entity_type", rows.into_keys().map(qualify).collect());
    }
    // `registries.json` holds content mods' block entity types too.
    if let Ok(bytes) = fs::read(root.join("registries.json"))
        && let Ok(mut rows) = serde_json::from_slice::<HashMap<String, Registry>>(&bytes)
            .inspect_err(|e| log::warn!("Horizon: registries.json is unreadable: {e}"))
    {
        for &kind in kinds {
            if matches!(kind, "entity_type" | "block_entity_type")
                && !result.contains_key(kind)
                && let Some(registry) = rows.remove(&format!("minecraft:{kind}"))
            {
                result.insert(kind, registry.entries.into_keys().map(qualify).collect());
            }
        }
    }
    if result.len() == kinds.len() {
        return result;
    }
    let Ok(bytes) = fs::read(root.join("command-registries.json")) else {
        return result;
    };
    let Ok(export) = serde_json::from_slice::<Export>(&bytes)
        .inspect_err(|e| log::warn!("Horizon: command-registries.json is unreadable: {e}"))
    else {
        return result;
    };
    for &kind in kinds {
        if result.contains_key(kind) {
            continue;
        }
        let Some(row) = export.by_registry.get(&format!("minecraft:{kind}")) else {
            continue;
        };
        if let Ok(Ids { ids }) = serde_json::from_str(row.get()) {
            let mut ids: HashSet<_> = ids.into_iter().map(qualify).collect();
            if kind == "fluid"
                && let Some(declared) = DECLARED_FLUIDS.get()
            {
                ids.extend(declared());
            }
            result.insert(kind, ids);
        }
    }
    result
}

/// Every loose `.json` tag file of `kind` across every namespace under
/// `root/data/<ns>/tags/<kind>` (including nested paths), in sorted path order.
pub fn paths(root: &Path, kind: &str) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let data_dir = root.join("data");
    if data_dir.is_dir() {
        for namespace in crate::json_folder::namespaces(&data_dir) {
            let dir = data_dir.join(namespace).join("tags").join(kind);
            if dir.is_dir() {
                out.extend(
                    crate::json_folder::list(&dir)?
                        .into_iter()
                        .map(|(_, path)| path),
                );
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Load and resolve every tag file of `kind` (`"fluid"`, `"block"`, ...) across
/// every namespace under `root/data/<ns>/tags/<kind>`, including nested paths
/// and prepared `horizon-data.bin` entries. Unreadable or malformed tag files
/// are logged and skipped instead of aborting the load (`TagLoader.load`).
pub fn load(
    root: &Path,
    kind: &str,
    known: impl Fn(&str) -> bool,
) -> io::Result<HashMap<String, Vec<String>>> {
    load_with_overlay(root, kind, &crate::loot::PackOverlay::NONE, known)
}

/// `TagLoader.loadTagsForRegistry`: the prepared files and the world's
/// resource stacks, bound against the registry of this load.
pub fn load_with_overlay(
    root: &Path,
    kind: &str,
    overlay: &crate::loot::PackOverlay,
    known: impl Fn(&str) -> bool,
) -> io::Result<HashMap<String, Vec<String>>> {
    let mut raw: HashMap<String, TagLayers> = HashMap::new();
    for namespace in crate::json_folder::namespaces(&root.join("data")) {
        let dir = root.join("data").join(&namespace).join("tags").join(kind);
        let folder = match crate::json_folder::read(&dir) {
            Ok(folder) => folder,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for file in &folder.files {
            if !overlay.hidden.is_empty()
                && overlay.hides(&namespace, &format!("tags/{kind}/{}.json", file.name))
            {
                continue;
            }
            let bytes = match file.bytes() {
                Ok(bytes) => bytes,
                Err(e) => {
                    log::warn!(
                        "Horizon: skipping unreadable {kind} tag {namespace}:{}: {e}",
                        file.name
                    );
                    continue;
                }
            };
            let v: Value = match serde_json::from_slice(bytes) {
                Ok(v) => v,
                Err(e) => {
                    log::warn!(
                        "Horizon: skipping malformed {kind} tag {namespace}:{}: {e}",
                        file.name
                    );
                    continue;
                }
            };
            raw.entry(format!("{namespace}:{}", file.name))
                .or_default()
                .push(&v);
        }
    }
    Ok(resolve_with_overlay(raw, kind, overlay, known))
}

/// `TagLoader.load`: append the selected packs in priority order before
/// resolving dependencies. Callers with their own source supply the lower
/// layers after applying the stack's filters.
pub fn resolve_with_overlay(
    mut raw: HashMap<String, TagLayers>,
    kind: &str,
    overlay: &crate::loot::PackOverlay,
    known: impl Fn(&str) -> bool,
) -> HashMap<String, Vec<String>> {
    for (id, files) in overlay.tag_kind(kind) {
        for bytes in files {
            match serde_json::from_slice::<Value>(bytes) {
                Ok(v) => raw.entry(id.clone()).or_default().push(&v),
                Err(e) => log::warn!("Horizon: tag {id} from a data pack skipped: {e}"),
            }
        }
    }
    TagLayers::resolve_all(raw, known)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn one_file_adds_and_removes_the_same_entry_and_remove_objects_apply_in_order() {
        let things = TagLayers::from_file(&json!({
            "values": [
                "minecraft:stone",
                {"id": "minecraft:stone", "remove": true},
                "minecraft:dirt",
                {"id": "minecraft:gravel", "remove": true, "required": false}
            ]
        }));
        assert_eq!(things.build(|_| Vec::new()), ["minecraft:dirt"]);
    }

    #[test]
    fn removals_apply_in_layer_order_and_replace_drops_them() {
        let mut things =
            TagLayers::from_file(&json!({"values": ["minecraft:stone", "minecraft:dirt"]}));
        things.push(&json!({"values": [], "remove": ["minecraft:dirt", "#test:other"]}));
        let other =
            TagLayers::from_file(&json!({"values": [{"id": "minecraft:sand", "required": false}]}));
        let tags = HashMap::from([("test:other", other.clone())]);
        let members = |tag: &str| {
            tags.get(tag)
                .map(|t| t.build(|_| Vec::new()))
                .unwrap_or_default()
        };
        things.push(&json!({"values": ["minecraft:sand", "minecraft:gravel"]}));
        // The sand the removal of `#test:other` took out is added back above it.
        assert_eq!(
            things.build(members),
            ["minecraft:stone", "minecraft:sand", "minecraft:gravel"]
        );
        let mut removed = things.clone();
        removed.push(&json!({"values": [], "remove": ["#test:other", "minecraft:missing"]}));
        assert_eq!(
            removed.build(members),
            ["minecraft:stone", "minecraft:gravel"]
        );
        assert_eq!(
            removed.tags().collect::<Vec<_>>(),
            ["test:other", "test:other"]
        );
        things.push(&json!({"replace": true, "values": ["minecraft:dirt"]}));
        assert_eq!(things.build(members), ["minecraft:dirt"]);
    }
}
