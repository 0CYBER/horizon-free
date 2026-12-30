//! Shared recipe resource merge, conditions and filters.
use crate::Result;
use horizon_world::{conditions::LoadConditions, loot::PackOverlay};
use serde_json::Value;
use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    path::Path,
};

/// The items and item tags of the root a recipe or advancement load reads, for
/// the `neoforge:item_exists` and `neoforge:tag_empty` conditions. Read on the
/// first condition that asks, so a load without them never reads them.
pub struct RootItems<'a> {
    root: &'a Path,
    overlay: PackOverlay<'a>,
    facts: OnceCell<Option<ItemsAndTags>>,
}

/// The ids of a root's items, and its item tags holding only those.
pub struct ItemsAndTags {
    items: HashSet<String>,
    tags: HashMap<String, HashSet<String>>,
}

impl ItemsAndTags {
    /// `None` when the root's items can't be read.
    pub fn read(root: &Path, overlay: &PackOverlay) -> Option<Self> {
        let bytes = std::fs::read(root.join("items.json")).ok()?;
        let items: HashMap<String, serde::de::IgnoredAny> = serde_json::from_slice(&bytes).ok()?;
        let items: HashSet<String> = items.into_keys().collect();
        // A tag lists entries for items that may not be there (optional ones);
        // vanilla's tag holds only the items that are, so `tag_empty` counts those.
        let mut tags = crate::items::load_tags(root, "item", overlay).ok()?;
        for members in tags.values_mut() {
            members.retain(|id| items.contains(id));
        }
        Some(Self { items, tags })
    }
}

impl horizon_world::conditions::ItemFacts for ItemsAndTags {
    fn item_exists(&self, id: &str) -> Option<bool> {
        Some(self.items.contains(id))
    }

    fn item_tag_empty(&self, tag: &str) -> Option<bool> {
        Some(self.tags.get(tag).is_none_or(HashSet::is_empty))
    }
}

impl<'a> RootItems<'a> {
    pub fn new(root: &'a Path, overlay: &PackOverlay<'a>) -> Self {
        Self {
            root,
            overlay: *overlay,
            facts: OnceCell::new(),
        }
    }

    /// Whether a condition has asked: only then can an answer depend on the items.
    pub fn asked(&self) -> bool {
        self.facts.get().is_some()
    }

    fn facts(&self) -> Option<&ItemsAndTags> {
        self.facts
            .get_or_init(|| ItemsAndTags::read(self.root, &self.overlay))
            .as_ref()
    }
}

impl horizon_world::conditions::ItemFacts for RootItems<'_> {
    fn item_exists(&self, id: &str) -> Option<bool> {
        self.facts()?.item_exists(id)
    }

    fn item_tag_empty(&self, tag: &str) -> Option<bool> {
        self.facts()?.item_tag_empty(tag)
    }
}

/// What reading one recipe file of a load takes.
struct Reader<'a> {
    conditions: LoadConditions,
    filters: crate::recipe_filters::RecipeFilters,
    items: RootItems<'a>,
}

impl<'a> Reader<'a> {
    fn new(root: &'a Path, overlay: &PackOverlay<'a>) -> Result<Self> {
        // Load conditions: `mod_loaded` asks which mods' data is
        // in this root (`minecraft`, always, and the content mods').
        // `mod_loaded` asks which mods are loaded, not which namespaces
        // they own: a mod that also owns a namespace doesn't make that
        // namespace another mod.
        let inventory = horizon_mod_package::enabled::EnabledMods::read(root)?;
        Ok(Self {
            conditions: overlay
                .conditions
                .with_mod_inventory(inventory.server_ids())
                .with_diagnostics(),
            filters: crate::recipe_filters::RecipeFilters::load(root, overlay),
            items: RootItems::new(root, overlay),
        })
    }

    /// The recipe `name` holds, `None` when its load conditions or a recipe
    /// filter leave it out.
    fn read(
        &self,
        conditions: &LoadConditions,
        name: &str,
        bytes: &[u8],
    ) -> std::result::Result<Option<Value>, String> {
        let mut v: Value = serde_json::from_slice(bytes)
            .map_err(|e| format!("recipe {}: {e}", source_path(name)))?;
        // A type without a namespace, or with an empty one, is vanilla's:
        // `Identifier.parse` reads `crafting_shaped` and `:crafting_shaped` as
        // `minecraft:crafting_shaped`.
        if let Some(kind) = v["type"].as_str() {
            let (namespace, path) = kind.split_once(':').unwrap_or(("", kind));
            if namespace.is_empty() {
                v["type"] = Value::String(format!("minecraft:{path}"));
            }
        }
        // A file whose load conditions don't hold is silently absent. The
        // data's recipe filters run over the final set.
        let id = qualified(name);
        let kept = conditions.allows_id_with_items(&v, "recipe", &id, Some(&self.items))
            && self.filters.apply(&id, &mut v);
        Ok(kept.then_some(v))
    }
}

/// Results for the selected mod files of one initial load. A valid file can
/// also be absent (a false condition or a filter). Invalid files never enter
/// this map, so a lower layer exposed by skipping one is read normally.
#[derive(Default)]
pub struct CheckedRecipes(HashMap<String, (Vec<u8>, Option<Value>)>);

/// The recipe files of `overlay` whose id `picked` names that can't be loaded,
/// with the reason of each: unreadable, a load condition that fails, or
/// refused by `check`. Nothing of them reaches the load's own diagnostics.
pub fn invalid_files(
    root: &Path,
    overlay: &PackOverlay,
    picked: impl Fn(&str) -> bool,
    check: impl Fn(&str, &Value) -> std::result::Result<(), String>,
) -> Result<Vec<(String, String)>> {
    check_files(root, overlay, picked, check, None)
}

/// As [`invalid_files`], retaining checked recipes for discovery in this load.
pub fn check_files(
    root: &Path,
    overlay: &PackOverlay,
    picked: impl Fn(&str) -> bool,
    check: impl Fn(&str, &Value) -> std::result::Result<(), String>,
    mut checked: Option<&mut CheckedRecipes>,
) -> Result<Vec<(String, String)>> {
    let files: Vec<_> = overlay
        .kind("recipe")
        .filter(|(id, _)| horizon_core::level_id::valid_level_id(id) && picked(id))
        .collect();
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let reader = Reader::new(root, overlay)?;
    let mut conditions = reader.conditions.with_own_diagnostics();
    let mut invalid = Vec::new();
    for (id, versions) in files {
        let mut result = reader
            .read(&conditions, id, PackOverlay::top(versions))
            .and_then(|file| {
                if let Some(value) = &file {
                    check(id, value)?;
                }
                Ok(file)
            });
        if let Err(error) = conditions.check_resource_errors("recipe") {
            result = Err(error);
            conditions = conditions.with_own_diagnostics();
        }
        match result {
            Err(reason) => invalid.push((id.to_owned(), reason)),
            Ok(file) => {
                if let Some(checked) = checked.as_deref_mut() {
                    let name = id.strip_prefix("minecraft:").unwrap_or(id);
                    checked
                        .0
                        .insert(name.to_owned(), (PackOverlay::top(versions).to_vec(), file));
                }
            }
        }
    }
    Ok(invalid)
}

/// A recipe's whole id from its name in the tables: vanilla's are kept bare
/// (`oak_planks`), everyone else's whole (`mymod:crusher/iron`). The book,
/// the network copy, the advancements' JSON and brewing know a recipe by
/// this id.
pub fn qualified(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// The recipe files the tables are built from, each id once: vanilla's by
/// bare name, then the content mods' as `<ns>:<name>`, the world's packs'
/// over them (`overlay`), parsed, and only those whose load conditions
/// hold. A server sends some of them to its clients (`recipe_content`).
pub fn sources(root: &Path, overlay: &PackOverlay) -> Result<Vec<(String, Value)>> {
    let mut errors = Vec::new();
    let files = collect_sources(root, overlay, &mut errors)?;
    if errors.is_empty() {
        Ok(files)
    } else {
        Err(errors.join("\n").into())
    }
}

pub fn source_path(name: &str) -> String {
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    format!("data/{namespace}/recipe/{path}.json")
}

/// `RegistryLoadTask.PendingRegistration.loadFromResource`: keep reading after a
/// failed file so the owning load can report it alongside its other codec errors.
pub fn collect_sources(
    root: &Path,
    overlay: &PackOverlay,
    errors: &mut Vec<String>,
) -> Result<Vec<(String, Value)>> {
    collect_checked(root, overlay, errors, CheckedRecipes::default())
}

/// Collect this load's sources after removing the invalid top layers.
pub fn collect_checked(
    root: &Path,
    overlay: &PackOverlay,
    errors: &mut Vec<String>,
    checked: CheckedRecipes,
) -> Result<Vec<(String, Value)>> {
    collect_checked_as(root, overlay, errors, checked, std::convert::identity)
}

/// Store each accepted file as soon as it is parsed. A second load can then
/// share live files without first collecting a second set of JSON trees.
pub fn collect_checked_as<T>(
    root: &Path,
    overlay: &PackOverlay,
    errors: &mut Vec<String>,
    mut checked: CheckedRecipes,
    store: impl Fn(Value) -> T,
) -> Result<Vec<(String, T)>> {
    // Vanilla's recipes by bare name, then content mods' as `<ns>:<name>`.
    let mut sources = Vec::new();
    let reader = Reader::new(root, overlay)?;
    // A pack's filter hides the root's own files (`FallbackResourceManager`).
    for file in &horizon_world::json_folder::read(&root.join("data/minecraft/recipe"))?.files {
        if horizon_core::level_id::valid_level_path(&file.name)
            && !overlay.hides_id("recipe", &file.name)
        {
            sources.push((file.name.clone(), file.bytes().map(<[u8]>::to_vec)));
        }
    }
    for namespace in crate::content_namespaces::namespaces(root) {
        let dir = root.join(format!("data/{namespace}/recipe"));
        if dir.is_dir() {
            for file in &horizon_world::json_folder::read(&dir)?.files {
                let id = format!("{namespace}:{}", file.name);
                if horizon_core::level_id::valid_level_id(&id) && !overlay.hides_id("recipe", &id) {
                    sources.push((id, file.bytes().map(<[u8]>::to_vec)));
                }
            }
        }
    }
    // The world's packs' recipes over the game's own: the top pack's
    // file for each id replaces it, including a lower read error.
    for (id, files) in overlay.kind("recipe") {
        if !horizon_core::level_id::valid_level_id(id) {
            continue;
        }
        let Some((ns, path)) = id.split_once(':') else {
            continue;
        };
        let name = if ns == "minecraft" {
            path.to_owned()
        } else {
            id.to_owned()
        };
        let bytes = Ok(PackOverlay::top(files).to_vec());
        match sources.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = bytes,
            None => sources.push((name, bytes)),
        }
    }
    let mut parsed = Vec::with_capacity(sources.len());
    for (name, bytes) in sources {
        let read = match bytes {
            Ok(bytes) => match checked.0.remove(&name) {
                Some((original, file)) if original == bytes => Ok(file),
                _ => reader.read(&reader.conditions, &name, &bytes),
            },
            Err(e) => Err(format!("recipe {}: {e}", source_path(&name))),
        };
        match read {
            Ok(Some(file)) => parsed.push((name, store(file))),
            Ok(None) => {}
            Err(error) => errors.push(error),
        }
    }
    if let Err(error) = reader.conditions.check_resource_errors("recipe") {
        errors.push(error);
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    /// A pack's `filter` hides the root's own recipes, and the pack's stay.
    #[test]
    fn a_pack_filter_hides_the_roots_recipes() {
        let root =
            std::env::temp_dir().join(format!("horizon-recipe-filter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        let recipe = json!({"type": "minecraft:crafting_shapeless",
            "ingredients": ["minecraft:stick"], "result": {"id": "minecraft:stick"}});
        for name in ["hidden", "kept"] {
            fs::write(
                root.join(format!("data/minecraft/recipe/{name}.json")),
                recipe.to_string(),
            )
            .unwrap();
        }
        let filter = horizon_world::pack_filter::PackFilter::from_meta(
            "file/test",
            &json!({"filter": {"block": [{"namespace": "minecraft", "path": "recipe/hidden"}]}}),
        )
        .unwrap();
        let files = [(
            "recipe/minecraft:own".to_owned(),
            vec![recipe.to_string().into_bytes()],
        )];
        let overlay = PackOverlay {
            files: &files,
            hidden: &[filter],
            ..PackOverlay::NONE
        };
        let mut loaded: Vec<String> = sources(&root, &overlay)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        loaded.sort();
        assert_eq!(loaded, ["kept", "own"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// A content mod's recipes guarded by NeoForge's item conditions are
    /// answered from the root's items and item tags, and the load goes on.
    #[test]
    fn recipes_with_item_conditions_load() {
        let root =
            std::env::temp_dir().join(format!("horizon-recipe-conditions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let write = |path: &str, v: &Value| {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, serde_json::to_vec(v).unwrap()).unwrap();
        };
        let enabled = horizon_mod_package::enabled::EnabledMods::new([(
            "gem".to_owned(),
            horizon_mod_package::manifest::Side::Both,
        )]);
        write(
            horizon_mod_package::enabled::MARKER,
            &serde_json::to_value(&enabled).unwrap(),
        );
        write(crate::content_namespaces::MARKER, &json!(["gem"]));
        write(
            "items.json",
            &json!({"minecraft:stick": {}, "gem:ruby": {}}),
        );
        write(
            "data/c/tags/item/ingots/copper.json",
            &json!({"values": ["minecraft:stick"]}),
        );
        write(
            "data/c/tags/item/ingots/silver.json",
            &json!({"values": [{"id": "gem:silver_ingot", "required": false}]}),
        );
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        for (name, condition) in [
            (
                "ruby",
                json!({"type": "neoforge:item_exists", "item": "gem:ruby"}),
            ),
            (
                "topaz",
                json!({"type": "neoforge:item_exists", "item": "gem:topaz"}),
            ),
            (
                "from_copper",
                json!({"type": "neoforge:not",
                "value": {"type": "neoforge:tag_empty", "tag": "c:ingots/copper"}}),
            ),
            (
                "copper_fallback",
                json!({"type": "neoforge:tag_empty", "tag": "c:ingots/copper"}),
            ),
            (
                "tin_fallback",
                json!({"type": "neoforge:tag_empty", "tag": "c:ingots/tin"}),
            ),
            (
                "silver_fallback",
                json!({"type": "neoforge:tag_empty", "tag": "c:ingots/silver"}),
            ),
            ("never", json!({"type": "neoforge:false"})),
        ] {
            let recipe = json!({"type": "minecraft:crafting_shapeless",
                "ingredients": ["minecraft:stick"], "result": {"id": "gem:ruby"},
                "neoforge:conditions": [condition]});
            write(&format!("data/gem/recipe/{name}.json"), &recipe);
        }
        let mut loaded: Vec<String> = sources(&root, &PackOverlay::NONE)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        loaded.sort();
        assert_eq!(
            loaded,
            [
                "gem:from_copper",
                "gem:ruby",
                "gem:silver_fallback",
                "gem:tin_fallback"
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }
}
