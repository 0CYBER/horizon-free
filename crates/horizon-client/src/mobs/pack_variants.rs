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
    sync::{
        PoisonError, RwLock,
        atomic::{AtomicU64, Ordering},
    },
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
/// then the world's packs, the top pack's file for each id. A file whose load
/// conditions fail is left out. In registration order: by the file's
/// `Identifier` (`<path>.json`, then namespace; `FileToIdConverter.listMatchingResources`).
pub fn entries(root: &Path, dir: &str, overlay: &PackOverlay) -> Vec<(String, Value)> {
    let mut found: BTreeMap<String, Value> = BTreeMap::new();
    let data = root.join("data");
    for ns in horizon_world::json_folder::namespaces(&data) {
        let Ok(folder) = horizon_world::json_folder::read(&data.join(&ns).join(dir)) else {
            continue;
        };
        for file in &folder.files {
            let Some(value) = file
                .bytes()
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            else {
                continue;
            };
            let id = format!("{ns}:{}", file.name);
            // A pack filter hides the root's own entry (the packs' files merge
            // below, so an explicit higher-pack replacement still lands).
            if overlay.hides_id(dir, &id) {
                continue;
            }
            found.insert(id, value);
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

/// Bumped after every change to [`ADDED`] or [`LOOKS`], so a reader may keep
/// what it resolved until the number moves.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The current [`GENERATION`]: a look resolved after reading it stays right
/// while it is unchanged.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

fn changed() {
    GENERATION.fetch_add(1, Ordering::Release);
}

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
        log::warn!("Horizon: {registry} has too many entries; {name} is drawn as the default");
        return None;
    }
    names.push(Box::leak(name.to_owned().into_boxed_str()));
    changed();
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
/// order, and the sound sets the winning entry files give, by entry name. The
/// game's own files name the sounds the game derives from the name, so a mod
/// that replaces one of them in the root is heard the same way.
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

/// The variant registries whose entries name the textures and model a mob is
/// drawn with (`*Variant.NETWORK_CODEC`).
pub const LOOK_REGISTRIES: [&str; 7] = [
    "pig_variant",
    "cow_variant",
    "chicken_variant",
    "cat_variant",
    "wolf_variant",
    "frog_variant",
    "zombie_nautilus_variant",
];

/// What a variant entry tells its renderer (`PigRenderer`, `WolfRenderer`...): its
/// textures (`ClientAsset.ResourceTexture`, as atlas names: the path alone in
/// `minecraft`, else `namespace:path`) and its model type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VariantLook {
    /// `asset_id`, or a wolf's `assets`: wild, tame, angry.
    pub adult: [&'static str; 3],
    /// `baby_asset_id`, or a wolf's `baby_assets`; None for a variant that has
    /// none (the frog's, the zombie nautilus's).
    pub baby: Option<[&'static str; 3]>,
    /// `ModelAndTexture.model`: `normal` when the entry names none.
    pub model: &'static str,
}
impl VariantLook {
    /// Wild, in [`Self::texture`].
    pub const WILD: usize = 0;
    /// Tame, in [`Self::texture`].
    pub const TAME: usize = 1;
    /// Angry, in [`Self::texture`].
    pub const ANGRY: usize = 2;
    /// An entry's data as its codec reads it; None when it names no texture.
    pub fn from_json(value: &Value) -> Option<Self> {
        let id = |v: &Value| v.as_str().and_then(|s| intern(short(s)));
        let wolf = |v: &Value| Some([id(&v["wild"])?, id(&v["tame"])?, id(&v["angry"])?]);
        if let Some(assets) = value.get("assets") {
            return Some(Self {
                adult: wolf(assets)?,
                baby: value.get("baby_assets").and_then(wolf),
                model: "normal",
            });
        }
        let adult = id(value.get("asset_id")?)?;
        Some(Self {
            adult: [adult; 3],
            baby: value.get("baby_asset_id").and_then(id).map(|b| [b; 3]),
            model: match value.get("model").and_then(Value::as_str) {
                Some(model) => intern(model)?,
                None => "normal",
            },
        })
    }
    /// The texture of an adult or a baby: `kind` is [`Self::WILD`], [`Self::TAME`]
    /// or [`Self::ANGRY`] (`Wolf.getTexture`); the others have one. An entry
    /// without baby textures draws its babies with the adult's.
    pub fn texture(&self, baby: bool, kind: usize) -> &'static str {
        let set = self.baby.filter(|_| baby).unwrap_or(self.adult);
        set[kind.min(2)]
    }
}

/// How many texture and model names the intern pool tracks at once. A server
/// names them, so the pool is bounded: past it an entry has no look. The pool
/// is process-wide and a name already in it is reused as the very same copy
/// by the next session (see [`intern`]), so repeated configurations of the
/// same names allocate nothing; it resets at a session boundary when that
/// session's new names don't fit alongside the pooled ones (see
/// [`install_synced_looks`]), so one server filling it cannot starve the
/// next.
///
/// The copies are leaked (a look hands out `&'static str`), so a reset frees
/// pool slots, not memory: the same names can be leaked again afterwards.
/// Retained memory therefore grows by at most one pool's worth per reset,
/// and a reset happens only when a session's own new names don't fit;
/// while a name is in the pool it is never re-leaked. Resets are capped
/// ([`MAX_INTERN_RESETS`]) so repeated sessions to servers supplying fresh
/// names cannot leak a pool's worth per session without bound: past the
/// cap a session whose names don't fit gets no look for them and draws
/// the built-in tables instead.
const MAX_INTERNED: usize = 8192;

/// How many times the intern pool may reset over the process's life. Each
/// reset can leak up to another pool's worth of copies, so the cap bounds
/// the total retained memory at the first pool plus this many more.
const MAX_INTERN_RESETS: usize = 4;

static INTERN_RESETS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// One copy of each tracked name; None when the pool is full. The copies are
/// leaked, so a reference a look handed out stays valid after the pool is
/// reset for a later session. Reuse is what bounds the leaking: a name is
/// copied only when it is not already interned.
static INTERNED: RwLock<std::collections::BTreeSet<&'static str>> =
    RwLock::new(std::collections::BTreeSet::new());

fn intern(name: &str) -> Option<&'static str> {
    if let Some(n) = INTERNED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(name)
    {
        return Some(n);
    }
    let mut names = INTERNED.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(n) = names.get(name) {
        return Some(n);
    }
    if names.len() >= MAX_INTERNED {
        return None;
    }
    let n: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(n);
    Some(n)
}

/// Drops every tracked name, so the next session starts with a full pool.
/// References already handed out still point at their (leaked) copies; this
/// frees pool slots, not those copies.
fn clear_interned() {
    INTERNED
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// Whether `value` is an entry of `registry` as its `NETWORK_CODEC` (and
/// `DIRECT_CODEC`) reads it: the baby textures a record requires are there,
/// and a `model` is one of the registry's `ModelType` names. An entry a
/// vanilla server could not sync has no look, rather than the adult's
/// textures standing in for a baby's. The frog and the zombie nautilus have
/// no baby field.
fn codec_valid(registry: &str, value: &Value) -> bool {
    let text = |k: &str| value.get(k).and_then(Value::as_str);
    let model = |allowed: &[&str]| text("model").is_none_or(|m| allowed.contains(&m));
    let wolf_set = |k: &str| {
        value.get(k).is_some_and(|v| {
            ["wild", "tame", "angry"]
                .iter()
                .all(|f| v.get(f).and_then(Value::as_str).is_some())
        })
    };
    match registry {
        "wolf_variant" => wolf_set("assets") && wolf_set("baby_assets"),
        "pig_variant" | "chicken_variant" => {
            text("asset_id").is_some()
                && text("baby_asset_id").is_some()
                && model(&["normal", "cold"])
        }
        "cow_variant" => {
            text("asset_id").is_some()
                && text("baby_asset_id").is_some()
                && model(&["normal", "cold", "warm"])
        }
        "cat_variant" => text("asset_id").is_some() && text("baby_asset_id").is_some(),
        "zombie_nautilus_variant" => text("asset_id").is_some() && model(&["normal", "warm"]),
        "frog_variant" => text("asset_id").is_some(),
        _ => false,
    }
}

/// The looks of the registries the client last received, by registry, then entry name.
static LOOKS: RwLock<BTreeMap<&'static str, HashMap<String, VariantLook>>> =
    RwLock::new(BTreeMap::new());

/// The names [`VariantLook::from_json`] interns for a codec-valid entry:
/// its textures (`short`ed, as `from_json` reads them), and its model as
/// written, when one is named.
fn interned_names(value: &Value) -> Vec<&str> {
    fn push<'a>(names: &mut Vec<&'a str>, v: Option<&'a Value>) {
        if let Some(s) = v.and_then(Value::as_str) {
            names.push(short(s));
        }
    }
    let mut names = Vec::new();
    if let Some(assets) = value.get("assets") {
        for field in ["wild", "tame", "angry"] {
            push(&mut names, assets.get(field));
        }
        if let Some(baby) = value.get("baby_assets") {
            for field in ["wild", "tame", "angry"] {
                push(&mut names, baby.get(field));
            }
        }
        return names;
    }
    push(&mut names, value.get("asset_id"));
    push(&mut names, value.get("baby_asset_id"));
    if let Some(model) = value.get("model").and_then(Value::as_str) {
        names.push(model);
    }
    names
}

/// Puts the looks of `registry`'s entries in place of the last server's.
pub fn install_looks(registry: &'static str, looks: HashMap<String, VariantLook>) {
    let mut all = LOOKS.write().unwrap_or_else(PoisonError::into_inner);
    all.insert(registry, looks);
    changed();
}

/// The looks of the variant registries a server synchronized
/// (`ClientboundRegistryDataPacket`): every codec-valid entry with data (the
/// client fills a known pack's from its own resources), by name. One server's
/// looks replace the last one's outright: a registry it didn't send has none,
/// so no look outlives the session that named it.
pub fn install_synced_looks(registries: &horizon_protocol::registry::Dynamic) {
    LOOKS
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    changed();
    // The entries this session brings, and every name they would intern,
    // counted before anything is interned.
    let mut session: Vec<(&'static str, Vec<(String, Value)>)> = Vec::new();
    let mut needed: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for dir in LOOK_REGISTRIES {
        let registry = format!("minecraft:{dir}");
        if !registries.registries.contains_key(&registry) {
            continue;
        }
        let mut entries = Vec::new();
        for i in 0..registries.len(&registry) {
            let Some(id) = i32::try_from(i).ok() else {
                continue;
            };
            let Some(name) = registries.name(&registry, id) else {
                continue;
            };
            let Some(value) = registries.entry_json(&registry, id) else {
                continue;
            };
            if !codec_valid(dir, &value) {
                continue;
            }
            needed.extend(interned_names(&value).into_iter().map(str::to_owned));
            entries.push((short(name).to_owned(), value));
        }
        session.push((dir, entries));
    }
    // The pool survives the session (the copies are leaked either way, so
    // clearing it would only re-copy the same names next time), except when
    // this session's new names don't all fit under the cap alongside the
    // pooled ones: then it resets before anything is interned, so the new
    // session gets room for its own looks (up to the cap) instead of only
    // the names that happen to fit. Resets are capped ([`MAX_INTERN_RESETS`]):
    // a session past the cap keeps only the names that fit the pooled
    // copies, so servers supplying fresh names every session cannot grow
    // the leaked copies without bound.
    let pooled = INTERNED.read().unwrap_or_else(PoisonError::into_inner);
    let new_names = needed
        .iter()
        .filter(|n| !pooled.contains(n.as_str()))
        .count();
    let reset = pooled.len() + new_names > MAX_INTERNED;
    drop(pooled);
    if reset && INTERN_RESETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < MAX_INTERN_RESETS
    {
        clear_interned();
    }
    for (dir, entries) in session {
        let looks = entries
            .into_iter()
            .filter_map(|(name, value)| {
                let look = VariantLook::from_json(&value)?;
                Some((name, look))
            })
            .collect();
        install_looks(dir, looks);
    }
}

/// The look of the entry `name` of `registry`, when the server's registry has its data.
pub fn look(registry: &str, name: &str) -> Option<VariantLook> {
    let all = LOOKS.read().unwrap_or_else(PoisonError::into_inner);
    all.get(registry)?.get(short(name)).copied()
}

/// Serializes the tests that install or read the process-global looks: one
/// test's `install_synced_looks` would otherwise clear another's looks (and
/// the intern pool) mid-assertion. Hold it for the whole state-dependent part.
#[cfg(test)]
pub(crate) fn looks_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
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
        // A root entry the pack filter below hides.
        std::fs::write(
            dir.join("ghost.json"),
            r#"{"spawn_conditions":[{"priority":50}]}"#,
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
        // The pack filter hides the root's ghost; the overlay's own ghost (a
        // higher pack's file) still joins.
        let hidden = vec![
            horizon_world::pack_filter::PackFilter::from_meta(
                "test",
                &json!({"filter": {"block": [{"path": "wolf_variant/ghost"}]}}),
            )
            .unwrap(),
        ];
        let overlay = PackOverlay {
            files: &files,
            hidden: &hidden,
            ..PackOverlay::NONE
        };
        let entries = entries(&root, "wolf_variant", &overlay);
        std::fs::remove_dir_all(&root).ok();
        let ids: Vec<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["mypack:ghost", "minecraft:pale", "minecraft:woods"]);
        assert_eq!(entries[2].1["spawn_conditions"][0]["priority"], 7);
    }

    #[test]
    fn only_codec_valid_entries_have_looks() {
        // `PigVariant.NETWORK_CODEC` requires `baby_asset_id` and a known model.
        assert!(!codec_valid(
            "pig_variant",
            &json!({"asset_id": "minecraft:entity/pig/pig_cold", "model": "cold"})
        ));
        assert!(!codec_valid(
            "pig_variant",
            &json!({"asset_id": "minecraft:entity/pig/pig_cold",
                "baby_asset_id": "minecraft:entity/pig/pig_cold_baby", "model": "warm"})
        ));
        assert!(codec_valid(
            "pig_variant",
            &json!({"asset_id": "minecraft:entity/pig/pig_cold",
                "baby_asset_id": "minecraft:entity/pig/pig_cold_baby", "model": "cold"})
        ));
        // The cow's model type also knows `warm`.
        assert!(codec_valid(
            "cow_variant",
            &json!({"asset_id": "minecraft:entity/cow/cow_warm",
                "baby_asset_id": "minecraft:entity/cow/cow_warm_baby", "model": "warm"})
        ));
        // A wolf needs both texture sets complete.
        let wolf = json!({"wild": "minecraft:entity/wolf/a", "tame": "minecraft:entity/wolf/b",
            "angry": "minecraft:entity/wolf/c"});
        assert!(!codec_valid("wolf_variant", &json!({"assets": wolf})));
        assert!(codec_valid(
            "wolf_variant",
            &json!({"assets": wolf, "baby_assets": wolf})
        ));
        // The frog has no baby field to require.
        assert!(codec_valid(
            "frog_variant",
            &json!({"asset_id": "minecraft:entity/frog/frog_temperate"})
        ));
        assert!(!codec_valid("frog_variant", &json!({})));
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

    /// One session exhausting the intern pool must not starve the next: the
    /// replacement session's entry keeps its look instead of falling back to
    /// the built-in texture.
    #[test]
    fn a_new_session_reclaims_the_intern_pool() {
        let _guard = looks_test_guard();
        INTERN_RESETS.store(0, std::sync::atomic::Ordering::Relaxed);
        for i in 0..MAX_INTERNED {
            intern(&format!("looks:entity/frog/filler{i}"));
        }
        assert_eq!(intern("looks:entity/frog/replacement"), None);
        let mut registries = horizon_protocol::registry::Dynamic::default();
        registries.registries.insert(
            "minecraft:frog_variant".to_owned(),
            vec![(
                "looks:replacement".to_owned(),
                Some(
                    horizon_core::json_nbt::json_to_tag(
                        &json!({"asset_id": "looks:entity/frog/replacement"}),
                    )
                    .unwrap(),
                ),
            )],
        );
        install_synced_looks(&registries);
        let got =
            look("frog_variant", "looks:replacement").expect("the next session keeps its look");
        assert_eq!(got.texture(false, 0), "looks:entity/frog/replacement");
        install_synced_looks(&horizon_protocol::registry::Dynamic::default());
    }

    /// A pool left one name short of full must not starve the next session
    /// down to that one name: when the session's new names don't all fit,
    /// the pool resets first and every one of them keeps its look.
    #[test]
    fn a_session_with_several_new_names_reclaims_a_nearly_full_pool() {
        let _guard = looks_test_guard();
        INTERN_RESETS.store(0, std::sync::atomic::Ordering::Relaxed);
        clear_interned();
        for i in 0..MAX_INTERNED - 1 {
            intern(&format!("looks:entity/frog/filler{i}"));
        }
        let mut registries = horizon_protocol::registry::Dynamic::default();
        registries.registries.insert(
            "minecraft:frog_variant".to_owned(),
            (0..3)
                .map(|i| {
                    (
                        format!("looks:new{i}"),
                        Some(
                            horizon_core::json_nbt::json_to_tag(
                                &json!({"asset_id": format!("looks:entity/frog/new{i}")}),
                            )
                            .unwrap(),
                        ),
                    )
                })
                .collect(),
        );
        install_synced_looks(&registries);
        for i in 0..3 {
            let expected = format!("looks:entity/frog/new{i}");
            let got = look("frog_variant", &format!("looks:new{i}"))
                .expect("every new name of the session keeps its look");
            assert_eq!(got.texture(false, 0), expected);
        }
        install_synced_looks(&horizon_protocol::registry::Dynamic::default());
    }

    /// Past the reset cap, a session whose names don't fit the full pool
    /// gets no look instead of leaking another pool's worth of copies: the
    /// bounded-memory trade is falling back to the built-in tables.
    #[test]
    fn a_session_past_the_intern_reset_cap_gets_no_look() {
        let _guard = looks_test_guard();
        INTERN_RESETS.store(MAX_INTERN_RESETS, std::sync::atomic::Ordering::Relaxed);
        clear_interned();
        for i in 0..MAX_INTERNED {
            intern(&format!("looks:entity/frog/filler{i}"));
        }
        let mut registries = horizon_protocol::registry::Dynamic::default();
        registries.registries.insert(
            "minecraft:frog_variant".to_owned(),
            vec![(
                "looks:replacement".to_owned(),
                Some(
                    horizon_core::json_nbt::json_to_tag(
                        &json!({"asset_id": "looks:entity/frog/replacement"}),
                    )
                    .unwrap(),
                ),
            )],
        );
        install_synced_looks(&registries);
        assert!(
            look("frog_variant", "looks:replacement").is_none(),
            "past the reset cap the entry draws the built-in table instead"
        );
        INTERN_RESETS.store(0, std::sync::atomic::Ordering::Relaxed);
        clear_interned();
        install_synced_looks(&horizon_protocol::registry::Dynamic::default());
    }

    /// Repeated configurations of the same names reuse the copies already
    /// interned instead of leaking a fresh one per session.
    #[test]
    fn repeated_configurations_reuse_interned_names() {
        let _guard = looks_test_guard();
        clear_interned();
        let mut registries = horizon_protocol::registry::Dynamic::default();
        registries.registries.insert(
            "minecraft:frog_variant".to_owned(),
            vec![(
                "looks:pond".to_owned(),
                Some(
                    horizon_core::json_nbt::json_to_tag(
                        &json!({"asset_id": "looks:entity/frog/pond"}),
                    )
                    .unwrap(),
                ),
            )],
        );
        install_synced_looks(&registries);
        let first = look("frog_variant", "looks:pond").expect("the frog keeps its look");
        let pooled = INTERNED
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        install_synced_looks(&registries);
        let second = look("frog_variant", "looks:pond").expect("the frog keeps its look");
        assert_eq!(
            first.texture(false, 0).as_ptr(),
            second.texture(false, 0).as_ptr(),
            "the second configuration reuses the first's copy"
        );
        assert_eq!(
            INTERNED
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            pooled,
            "no name was copied again"
        );
        install_synced_looks(&horizon_protocol::registry::Dynamic::default());
    }
}
