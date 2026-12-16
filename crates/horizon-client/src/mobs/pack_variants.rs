//! The mob variant registries a world loads from its packs
//! (`RegistryDataLoader.WORLDGEN_REGISTRIES`: `wolf_variant`, `pig_variant`, ...
//! and the `*_sound_variant` registries), and the index a mob keeps for an entry.
//!
//! A mob keeps its variant as a byte (`Extra.variant`, `Extra.sound_variant`). The
//! game's own entries keep the fixed indices the renderers and tables use. An entry
//! a data pack or a content mod adds takes the next free index of its registry, for
//! the rest of the process, so a name maps to the same index whichever world added
//! it. Saves, commands and the network carry the entry's name, never the index.
use horizon_world::loot::PackOverlay;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::{PoisonError, RwLock},
};

/// The variant registries `finalizeSpawn` picks from, by folder.
pub use crate::datapack::MOB_VARIANT_KINDS as REGISTRIES;

/// An entry's name as the game keeps it: the path alone in `minecraft`, else
/// `namespace:path`.
pub fn short(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// An entry's full id: `minecraft:` before a name that has no namespace.
pub fn qualified(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

/// The files of one variant registry, as `RegistryDataLoader` loads them: the
/// resource root's entries in every namespace (the game's and the content mods'),
/// less those a pack's `filter` hides, then the world's packs, the top pack's
/// file for each id (a pack replacement for a hidden root file still enters).
/// A file whose load conditions fail is left out. In registration order: by
/// the file's `Identifier` (`<path>.json`, then namespace;
/// `FileToIdConverter.listMatchingResources`).
pub fn entries(root: &Path, dir: &str, overlay: &PackOverlay) -> Vec<(String, Value)> {
    let mut found: BTreeMap<String, Value> = BTreeMap::new();
    let data = root.join("data");
    for ns in horizon_world::json_folder::namespaces(&data) {
        let Ok(folder) = horizon_world::json_folder::read(&data.join(&ns).join(dir)) else {
            continue;
        };
        for file in &folder.files {
            if overlay.hides(&ns, &format!("{dir}/{}.json", file.name)) {
                continue;
            }
            let Some(value) = file
                .bytes()
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            else {
                continue;
            };
            found.insert(format!("{ns}:{}", file.name), value);
        }
    }
    for (id, files) in overlay.kind(dir) {
        match serde_json::from_slice::<Value>(PackOverlay::top(files)) {
            Ok(value) => {
                found.insert(id.to_owned(), value);
            }
            Err(e) => log::warn!("Horizon: data pack {dir} {id} is not read: {e}"),
        }
    }
    let mut entries: Vec<(String, Value)> = found
        .into_iter()
        .filter(|(id, value)| overlay.conditions.allows_id(value, dir, id))
        .collect();
    entries.sort_by_cached_key(|(id, _)| {
        let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
        (format!("{path}.json"), ns.to_owned())
    });
    entries
}

/// The names each registry has beyond the game's own, in the order they were
/// first seen: an added entry's index is the game's count plus its place here.
static ADDED: RwLock<BTreeMap<&'static str, Vec<&'static str>>> = RwLock::new(BTreeMap::new());

/// The place of `name` among the entries `registry` gained after the game's own.
pub fn added_index(registry: &str, name: &str) -> Option<usize> {
    let name = short(name);
    let added = ADDED.read().unwrap_or_else(PoisonError::into_inner);
    added.get(registry)?.iter().position(|n| *n == name)
}

/// The added entry of `registry` at `index` (its place after the game's own).
pub fn added_name(registry: &str, index: usize) -> Option<&'static str> {
    let added = ADDED.read().unwrap_or_else(PoisonError::into_inner);
    added.get(registry)?.get(index).copied()
}

/// Gives `name` an index in `registry` when it is none of the game's own
/// (`builtin`) and has none yet; `room` is how many indices the registry has
/// left past the game's. The place among the added entries, or None when
/// it is the game's own or the registry is full.
pub fn add(
    registry: &'static str,
    name: &str,
    builtin: impl Fn(&str) -> bool,
    room: usize,
) -> Option<usize> {
    let name = short(name);
    if builtin(name) {
        return None;
    }
    if let Some(i) = added_index(registry, name) {
        return Some(i);
    }
    let mut added = ADDED.write().unwrap_or_else(PoisonError::into_inner);
    let names = added.entry(registry).or_default();
    if let Some(i) = names.iter().position(|n| *n == name) {
        return Some(i);
    }
    if names.len() >= room {
        log::warn!("Horizon: {registry} has too many entries; {name} is left out");
        return None;
    }
    names.push(Box::leak(name.to_owned().into_boxed_str()));
    Some(names.len() - 1)
}

/// A sound variant's sound events (`*SoundVariant.adult_sounds` and
/// `baby_sounds`; a cow's file holds one set), by field (`ambient_sound`...).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoundSet {
    adult: HashMap<String, String>,
    baby: Option<HashMap<String, String>>,
}
impl SoundSet {
    pub fn from_json(value: &Value) -> Self {
        let set = |v: &Value| -> HashMap<String, String> {
            v.as_object()
                .into_iter()
                .flatten()
                .filter_map(|(field, sound)| {
                    // A `SoundEvent` holder: its id, or the inline event's `sound_id`.
                    let id = sound.as_str().or_else(|| sound["sound_id"].as_str())?;
                    Some((field.clone(), short(id).to_owned()))
                })
                .collect()
        };
        match value.get("adult_sounds") {
            Some(adult) => Self {
                adult: set(adult),
                baby: value.get("baby_sounds").map(set),
            },
            None => Self {
                adult: set(value),
                baby: None,
            },
        }
    }
    /// The event for `kind` (`ambient`, `growl`...): the baby's set for a baby
    /// when the variant has one.
    pub fn sound(&self, kind: &str, baby: bool) -> Option<&str> {
        let set = self.baby.as_ref().filter(|_| baby).unwrap_or(&self.adult);
        set.get(&format!("{kind}_sound")).map(String::as_str)
    }
}

/// The open world's sound variant registries: the entry names in registration
/// order, and the sound sets a pack or a mod defines (an added entry, or one of
/// the game's a pack replaces), by entry name. The game's own files keep the
/// sounds the game derives from the name.
#[derive(Clone, Debug, Default)]
pub struct SoundRegistry {
    pub names: Vec<String>,
    pub sets: HashMap<String, SoundSet>,
}
static SOUND_REGISTRIES: RwLock<BTreeMap<&'static str, SoundRegistry>> =
    RwLock::new(BTreeMap::new());

/// Puts the open world's sound variant registry `registry` in place of the last world's.
pub fn install_sound_registry(registry: &'static str, sounds: SoundRegistry) {
    let mut all = SOUND_REGISTRIES
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    all.insert(registry, sounds);
}

/// The sound event `kind` of the entry `name` of `registry`, when the open world
/// defines that entry's sounds.
pub fn sound(registry: &str, name: &str, kind: &str, baby: bool) -> Option<String> {
    let all = SOUND_REGISTRIES
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    all.get(registry)?
        .sets
        .get(short(name))?
        .sound(kind, baby)
        .map(str::to_owned)
}

/// The open world's entry names of each variant registry: a save naming an
/// entry another world of this process added doesn't find it here.
static WORLD_NAMES: RwLock<BTreeMap<&'static str, HashSet<String>>> = RwLock::new(BTreeMap::new());

/// Puts the open world's entry names of `registry` in place of the last world's.
pub fn install_world_names(registry: &'static str, names: HashSet<String>) {
    let mut all = WORLD_NAMES.write().unwrap_or_else(PoisonError::into_inner);
    all.insert(registry, names);
}

/// Whether the open world's `registry` has the entry `name`; true before a
/// world installs its names (a client of another server, a tool).
pub fn world_has(registry: &str, name: &str) -> bool {
    let all = WORLD_NAMES.read().unwrap_or_else(PoisonError::into_inner);
    all.get(registry)
        .is_none_or(|names| names.contains(short(name)))
}

/// The open world's entries of the sound variant registry `registry`, in
/// registration order; None before a world installs it.
pub fn sound_names(registry: &str) -> Option<Vec<String>> {
    let all = SOUND_REGISTRIES
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    all.get(registry).map(|r| r.names.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pack_entries_join_and_replace_the_root_in_registration_order() {
        let root = std::env::temp_dir().join(format!(
            "horizon-pack-variants-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let dir = root.join("data/minecraft/wolf_variant");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("pale.json"),
            r#"{"spawn_conditions":[{"priority":0}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("woods.json"),
            r#"{"spawn_conditions":[{"priority":1}]}"#,
        )
        .unwrap();
        let file = |v: Value| vec![serde_json::to_vec(&v).unwrap()];
        let files = vec![
            (
                "wolf_variant/mypack:ghost".to_owned(),
                file(json!({"spawn_conditions":[{"priority":100}]})),
            ),
            (
                "wolf_variant/minecraft:woods".to_owned(),
                file(json!({"spawn_conditions":[{"priority":7}]})),
            ),
        ];
        let overlay = PackOverlay {
            files: &files,
            ..PackOverlay::NONE
        };
        let all = entries(&root, "wolf_variant", &overlay);
        let ids: Vec<&str> = all.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["mypack:ghost", "minecraft:pale", "minecraft:woods"]);
        assert_eq!(all[2].1["spawn_conditions"][0]["priority"], 7);
        // A pack filter hiding a root file takes it away where no pack
        // replaces it (`pale`); a replacement still enters (`woods`).
        let filter = horizon_world::pack_filter::PackFilter::from_meta(
            "file/test",
            &json!({"filter":{"block":[{"namespace":"minecraft","path":"wolf_variant/pale\\.json|wolf_variant/woods\\.json"}]}}),
        )
        .unwrap();
        let hidden = [filter];
        let overlay = PackOverlay {
            files: &files,
            hidden: &hidden,
            ..PackOverlay::NONE
        };
        let kept = entries(&root, "wolf_variant", &overlay);
        std::fs::remove_dir_all(&root).ok();
        let ids: Vec<&str> = kept.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["mypack:ghost", "minecraft:woods"]);
        assert_eq!(kept[1].1["spawn_conditions"][0]["priority"], 7);
    }

    #[test]
    fn an_added_name_keeps_its_index_and_a_full_registry_takes_no_more() {
        let builtin = |n: &str| n == "pale";
        assert_eq!(add("test_variant", "minecraft:pale", builtin, 2), None);
        assert_eq!(add("test_variant", "mypack:ghost", builtin, 2), Some(0));
        assert_eq!(add("test_variant", "minecraft:fog", builtin, 2), Some(1));
        assert_eq!(add("test_variant", "mypack:ghost", builtin, 2), Some(0));
        assert_eq!(add("test_variant", "mypack:third", builtin, 2), None);
        assert_eq!(added_name("test_variant", 1), Some("fog"));
        assert_eq!(added_index("test_variant", "minecraft:fog"), Some(1));
    }

    #[test]
    fn a_name_only_another_world_added_is_not_the_open_worlds() {
        const R: &str = "test_world_variant";
        // World A added `mypack:ghost`; world B, open now, has only the game's own.
        assert_eq!(add(R, "mypack:ghost", |_| false, 4), Some(0));
        assert!(world_has(R, "mypack:ghost"), "no world yet");
        install_world_names(R, HashSet::from(["pale".to_owned()]));
        assert!(!world_has(R, "mypack:ghost"));
        assert!(world_has(R, "minecraft:pale"));
        assert_eq!(added_index(R, "mypack:ghost"), Some(0));
    }
}
