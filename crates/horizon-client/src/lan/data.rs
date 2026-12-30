//! What the configuration phase sends: the synchronized registries (names in
//! network order, with their data for clients that do not know the vanilla
//! pack) and the tags of every registry, loaded from the prepared resources
//! (`data/minecraft/...`) and the registries report.
pub mod world;
use crate::chunk::LevelShapes;
use horizon_core::nbt::{JavaString, Tag};
use horizon_protocol::{
    entity_data,
    packets::configuration::{RegistryData, RegistryEntry, RegistryTags, TagEntry, UpdateTags},
    packets::play::ChatTypeBound,
    registry::{Builtin, Dynamic},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

/// RegistryDataLoader.SYNCHRONIZED_REGISTRIES, in vanilla's order.
pub const SYNCHRONIZED: &[&str] = &[
    "minecraft:worldgen/biome",
    "minecraft:chat_type",
    "minecraft:trim_pattern",
    "minecraft:trim_material",
    "minecraft:wolf_variant",
    "minecraft:wolf_sound_variant",
    "minecraft:pig_variant",
    "minecraft:pig_sound_variant",
    "minecraft:frog_variant",
    "minecraft:cat_variant",
    "minecraft:cat_sound_variant",
    "minecraft:cow_variant",
    "minecraft:cow_sound_variant",
    "minecraft:chicken_variant",
    "minecraft:chicken_sound_variant",
    "minecraft:zombie_nautilus_variant",
    "minecraft:painting_variant",
    "minecraft:sulfur_cube_archetype",
    "minecraft:dimension_type",
    "minecraft:damage_type",
    "minecraft:banner_pattern",
    "minecraft:enchantment",
    "minecraft:jukebox_song",
    "minecraft:instrument",
    "minecraft:test_environment",
    "minecraft:test_instance",
    "minecraft:dialog",
    "minecraft:world_clock",
    "minecraft:timeline",
    "minecraft:decorated_pot_pattern",
    "minecraft:block_transformer",
    "minecraft:worldgen/block_state_provider",
    "minecraft:block_sound_set",
    "minecraft:dispense_behavior",
];

/// Append validated load declarations after vanilla, preserving its numeric IDs.
/// Both the LAN server and a client's prepared built-ins use this same ordering.
pub fn with_custom_stats(mut builtin: Builtin) -> Builtin {
    let custom = mod_api::__private::custom_stat_declarations();
    if !custom.is_empty() {
        let ids = builtin
            .registries
            .entry("minecraft:custom_stat".into())
            .or_default();
        let mut names = std::mem::take(&mut ids.names);
        for id in custom.iter() {
            if !names.contains(id) {
                names.push(id.clone());
            }
        }
        *ids = horizon_protocol::registry::Ids::from_names(names);
    }
    builtin
}
pub const BIOME_REGISTRY: &str = "minecraft:worldgen/biome";
/// The table a client plays a server with: `known`, the biomes of the
/// server's biome registry that it lacks built from their data, and the ones
/// it has whose data differs from its own file (a pack's or a mod's
/// replacement) replaced, keeping their ids; None when there are none.
pub fn client_biomes(
    known: &crate::biome::Biomes,
    registry: &[(String, Option<Tag>)],
) -> Option<crate::biome::Biomes> {
    let files: Vec<(&str, Value)> = registry
        .iter()
        .filter_map(|(name, data)| {
            let json = crate::scoreboard::tag_to_json(data.as_ref()?);
            // Both sides through the NBT form: it turns 0.8 into the float it is sent as.
            let same = known
                .builtin_file(name)
                .is_some_and(|own| crate::scoreboard::tag_to_json(&json_to_nbt(&own)) == json);
            (!same).then_some((name.as_str(), json))
        })
        .collect();
    if files.is_empty() {
        return None;
    }
    log::info!(
        "Horizon: the server has {} biomes the game lacks or changes",
        files.len()
    );
    Some(known.with_packs(files.iter().map(|(n, v)| (*n, v))))
}
/// KnownPack.vanilla("core") for this version.
pub const CORE_PACK: (&str, &str, &str) = ("minecraft", "core", horizon_protocol::GAME_VERSION);

/// Synchronized registries a world's data packs add entries to (or replace
/// them in), loaded directly for the wire in addition to the gameplay snapshot
/// in `world::Definitions` and the damage catalog. Item stacks carry banner
/// patterns, enchantments, and trim holders by the ids in these registries,
/// and mobs their variants (`pack_variants`).
const PACK_REGISTRIES: &[&str] = &[
    "minecraft:banner_pattern",
    "minecraft:chat_type",
    "minecraft:dialog",
    "minecraft:dimension_type",
    "minecraft:enchantment",
    "minecraft:instrument",
    "minecraft:painting_variant",
    "minecraft:trim_material",
    "minecraft:trim_pattern",
    "minecraft:pig_variant",
    "minecraft:cow_variant",
    "minecraft:chicken_variant",
    "minecraft:cat_variant",
    "minecraft:wolf_variant",
    "minecraft:frog_variant",
    "minecraft:zombie_nautilus_variant",
    "minecraft:pig_sound_variant",
    "minecraft:cow_sound_variant",
    "minecraft:chicken_sound_variant",
    "minecraft:cat_sound_variant",
    "minecraft:wolf_sound_variant",
];

/// A registry's entries from the resource root's namespaces other than
/// `minecraft` (`data/<ns>/<dir>/`): content mods' own, marked as no client's.
fn mod_entries(
    resources: &Path,
    dir: &str,
    entries: &mut Vec<((String, String), Value, bool)>,
    overlay: &horizon_world::loot::PackOverlay,
    errors: &mut Vec<String>,
) {
    let namespaces = horizon_world::json_folder::namespaces(&resources.join("data"));
    for ns in namespaces.into_iter().filter(|ns| ns != "minecraft") {
        let mut found = BTreeMap::new();
        walk(
            &resources.join("data").join(&ns).join(dir),
            &mut found,
            |name, error| registry_error(overlay, dir, &ns, name, error, errors),
        );
        entries.extend(found.into_iter().map(|(p, v)| ((ns.clone(), p), v, true)));
    }
}

/// A data-driven registry: entry names in network order and their NBT.
#[derive(Clone)]
struct Entries {
    names: Vec<String>,
    data: Vec<Tag>,
    /// The entry comes from a world's data pack, which no client knows, so
    /// its data is always sent.
    from_pack: Vec<bool>,
}

/// `Style.Serializer.MAP_CODEC` ignores unknown keys. In particular, component
/// content like `text` or `extra` cannot replace or extend the translation.
fn chat_style_field(key: &str) -> bool {
    matches!(
        key,
        "color"
            | "shadow_color"
            | "bold"
            | "italic"
            | "underlined"
            | "strikethrough"
            | "obfuscated"
            | "click_event"
            | "hover_event"
            | "insertion"
            | "font"
    )
}

/// `ChatTypeDecoration.resolveParameters`: apply one decoration's style and
/// ordered parameters identically on the server and receiving clients.
pub fn decorate_chat_component(
    decoration: Option<&Tag>,
    default_key: &str,
    bound: &ChatTypeBound,
    content: &Value,
) -> Value {
    use crate::scoreboard::tag_to_json;
    let key = match decoration.and_then(|d| d.get("translation_key")) {
        Some(Tag::String(s)) => s.to_string_lossy(),
        _ => default_key.into(),
    };
    let parameter = |name: &str| match name {
        "sender" => tag_to_json(&bound.name),
        "target" => bound
            .target
            .as_ref()
            .map_or_else(|| Value::from(""), tag_to_json),
        _ => content.clone(),
    };
    let with: Vec<Value> = match decoration.and_then(|d| d.get("parameters")) {
        Some(Tag::List(list)) => list
            .iter()
            .map(|p| match p {
                Tag::String(s) => parameter(&s.to_string_lossy()),
                _ => Value::from(""),
            })
            .collect(),
        _ => vec![parameter("sender"), parameter("content")],
    };
    let mut component = serde_json::Map::new();
    if let Some(Tag::Compound(style)) = decoration.and_then(|d| d.get("style")) {
        for (name, value) in style {
            let name = name.to_string_lossy();
            if chat_style_field(&name) {
                component.insert(name, tag_to_json(value));
            }
        }
    }
    component.insert("translate".into(), key.into());
    component.insert("with".into(), with.into());
    Value::Object(component)
}

/// Damage IDs and the world definitions bound against that same catalog.
/// Keep them together even if the first guest joins only after a reload.
pub struct FrozenDamage {
    damage: Entries,
    world: Option<std::sync::Arc<world::Definitions>>,
}

impl FrozenDamage {
    pub fn new(
        catalog: &horizon_world::damage_source::Catalog,
        overlay: &horizon_world::loot::PackOverlay<'_>,
        world: Option<std::sync::Arc<world::Definitions>>,
    ) -> Self {
        let packed: HashSet<_> = overlay.kind("damage_type").map(|(id, _)| id).collect();
        let mut definitions: Vec<_> = catalog.entries().map(|(_, d)| d).collect();
        definitions.sort_by_cached_key(|d| {
            let (ns, path) = d.name.split_once(':').expect("canonical damage identifier");
            (format!("{path}.json"), ns.to_owned())
        });
        Self {
            damage: Entries {
                names: definitions.iter().map(|d| d.name.clone()).collect(),
                data: definitions.iter().map(|d| d.to_nbt()).collect(),
                from_pack: definitions
                    .iter()
                    .map(|d| !d.name.starts_with("minecraft:") || packed.contains(d.name.as_str()))
                    .collect(),
            },
            world,
        }
    }
}

pub struct SyncData {
    pub content_identity: Option<[u8; 32]>,
    pub builtin: Builtin,
    /// Entry names per synchronized registry (for id lookups).
    pub dynamic: Dynamic,
    registries: Vec<(String, Entries)>,
    pub tags: UpdateTags,
    /// The tags made for synced enchantments' resolved sets too large to send as lists
    /// (`holder_sets::expand_enchantments`): sent with `tags`, kept with `registries`.
    bound_tags: Vec<holder_sets::BoundTag>,
    pub features: Vec<String>,
    /// Vanilla's command tree (the commands report), when found.
    pub commands: Option<super::commands::CommandTree>,
    /// ClientboundUpdateRecipesPacket's payload.
    pub recipes: Vec<u8>,
    /// A remote player's stonecutter table, made with `recipes`
    /// (`recipes::remote_stonecutting`).
    pub stonecutting: std::sync::Arc<[crate::stations::Stonecutting]>,
    pub advancements: super::advancements::ServerAdvancements,
    /// The registry ids of the particle types effects show, looked up once (`effect_meta`).
    effect_particle_ids: std::sync::Mutex<super::effect_meta::ParticleTypeIds>,
}

/// `ResourceManagerRegistryLoadTask.load`: only the winning resource is
/// decoded. Invalid filenames never make it through the resource lister.
fn registry_error(
    overlay: &horizon_world::loot::PackOverlay,
    dir: &str,
    ns: &str,
    name: &str,
    error: std::io::Error,
    errors: &mut Vec<String>,
) {
    let id = format!("{ns}:{name}");
    if !overlay.hides_id(dir, &id) && !overlay.kind(dir).any(|(key, _)| key == id) {
        errors.push(format!("data/{ns}/{dir}/{name}.json: {error}"));
    }
}

/// Read the prepared data folder once. Tag files have their own nonfatal
/// parsing policy, unlike registry definitions.
fn walk(
    dir: &Path,
    out: &mut BTreeMap<String, Value>,
    mut refused: impl FnMut(&str, std::io::Error),
) {
    let Ok(folder) = horizon_world::json_folder::read(dir) else {
        return;
    };
    for file in &folder.files {
        if !horizon_core::level_id::valid_level_path(&file.name) {
            continue;
        }
        match file
            .bytes()
            .and_then(|bytes| serde_json::from_slice(bytes).map_err(Into::into))
        {
            Ok(value) => {
                out.insert(file.name.clone(), value);
            }
            Err(error) => refused(&file.name, error),
        }
    }
}

fn valid_resource_id(s: &str) -> bool {
    match s.split_once(':') {
        Some((ns, path)) => {
            horizon_core::level_id::valid_level_namespace(ns)
                && horizon_core::level_id::valid_level_path(path)
        }
        None => horizon_core::level_id::valid_level_path(s),
    }
}

fn valid_text_component(value: &Value) -> bool {
    // Vanilla `ComponentSerialization.CODEC`: a string, a non-empty list of
    // components, or a contents record (never an empty list or object).
    match value {
        Value::String(_) => true,
        Value::Array(items) => !items.is_empty() && items.iter().all(valid_text_component),
        Value::Object(map) => !map.is_empty(),
        _ => false,
    }
}

/// A JSON number vanilla's `Codec.INT` accepts: an integer, or a float with
/// no fractional part (`2.0`).
fn json_int(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|u| i64::try_from(u).ok()))
        .or_else(|| match value.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 9.0e18 => Some(f as i64),
            _ => None,
        })
}

fn validate_painting_variant(value: &Value) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "painting_variant must be a JSON object".to_owned())?;
    if !obj
        .get("asset_id")
        .and_then(Value::as_str)
        .is_some_and(valid_resource_id)
    {
        return Err("painting_variant requires a valid asset_id".to_owned());
    }
    let width = json_int(obj.get("width"))
        .ok_or_else(|| "painting_variant requires an integer width".to_owned())?;
    if !(1..=16).contains(&width) {
        return Err(format!(
            "painting_variant width {width} out of range 1..=16"
        ));
    }
    let height = json_int(obj.get("height"))
        .ok_or_else(|| "painting_variant requires an integer height".to_owned())?;
    if !(1..=16).contains(&height) {
        return Err(format!(
            "painting_variant height {height} out of range 1..=16"
        ));
    }
    if let Some(title) = obj.get("title")
        && !valid_text_component(title)
    {
        return Err("painting_variant title must be a text component".to_owned());
    }
    if let Some(author) = obj.get("author")
        && !valid_text_component(author)
    {
        return Err("painting_variant author must be a text component".to_owned());
    }
    Ok(())
}

fn validate_instrument(value: &Value) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "instrument must be a JSON object".to_owned())?;
    match obj.get("sound_event") {
        Some(Value::String(s)) if valid_resource_id(s) => {}
        Some(Value::Object(sound)) => {
            if !sound
                .get("sound_id")
                .and_then(Value::as_str)
                .is_some_and(valid_resource_id)
            {
                return Err("instrument sound_event requires a valid sound_id".to_owned());
            }
            // Vanilla `SoundEvent.DIRECT_CODEC`: `range` is a lenient optional
            // float with no positivity bound.
            if let Some(range) = sound.get("range")
                && !range.as_f64().is_some_and(|r| r.is_finite())
            {
                return Err("instrument sound_event range must be a number".to_owned());
            }
        }
        _ => return Err("instrument requires a valid sound_event".to_owned()),
    }
    // Vanilla `Instrument.DIRECT_CODEC`: `use_duration` is NON_NEGATIVE_FLOAT.
    if !obj
        .get("use_duration")
        .and_then(Value::as_f64)
        .is_some_and(|d| d.is_finite() && d >= 0.0)
    {
        return Err("instrument requires a non-negative use_duration".to_owned());
    }
    if let Some(damage) = obj.get("durability_damage")
        && !json_int(Some(damage)).is_some_and(|d| d >= 0)
    {
        return Err("instrument durability_damage must be a non-negative integer".to_owned());
    }
    if !obj
        .get("range")
        .and_then(Value::as_f64)
        .is_some_and(|r| r.is_finite() && r > 0.0)
    {
        return Err("instrument requires a positive range".to_owned());
    }
    if !obj.get("description").is_some_and(valid_text_component) {
        return Err("instrument requires a description text component".to_owned());
    }
    Ok(())
}

fn validate_banner_pattern(value: &Value) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "banner_pattern must be a JSON object".to_owned())?;
    if !obj
        .get("asset_id")
        .and_then(Value::as_str)
        .is_some_and(valid_resource_id)
    {
        return Err("banner_pattern requires a valid asset_id".to_owned());
    }
    // Vanilla `BannerPattern.DIRECT_CODEC`: plain `Codec.STRING`, so an
    // empty translation key is loaded.
    if obj.get("translation_key").and_then(Value::as_str).is_none() {
        return Err("banner_pattern requires a translation_key".to_owned());
    }
    Ok(())
}

fn valid_argb_color(value: &Value) -> bool {
    json_int(Some(value)).is_some_and(|n| i32::try_from(n).is_ok())
        || value.as_array().is_some_and(|a| {
            a.len() == 4 && a.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))
        })
}

fn valid_chat_string(s: &str) -> bool {
    s.chars().all(|c| c != '§' && c >= ' ' && c != '\x7f')
}

/// Vanilla `Util.parseAndValidateUntrustedUri`: `http` or `https` URI with no
/// whitespace or control characters.
fn valid_untrusted_uri(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !rest.is_empty()
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Vanilla `UUIDUtil.LENIENT_CODEC`: 4-int array or hyphenated UUID string.
fn valid_lenient_uuid(value: &Value) -> bool {
    if let Some(arr) = value.as_array() {
        return arr.len() == 4
            && arr
                .iter()
                .all(|v| json_int(Some(v)).is_some_and(|n| i32::try_from(n).is_ok()));
    }
    let Some(s) = value.as_str() else {
        return false;
    };
    let mut parts = s.split('-');
    let lens = [8, 4, 4, 4, 12];
    lens.into_iter().all(|len| {
        parts
            .next()
            .is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
    }) && parts.next().is_none()
}

/// Vanilla `ClickEvent.CODEC`: `open_file` is rejected from server data.
fn valid_click_event(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    match obj.get("action").and_then(Value::as_str) {
        Some("open_url") => obj
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(valid_untrusted_uri),
        Some("run_command" | "suggest_command") => obj
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(valid_chat_string),
        Some("change_page") => {
            json_int(obj.get("page")).is_some_and(|n| (1..=i32::MAX as i64).contains(&n))
        }
        Some("copy_to_clipboard") => obj.get("value").is_some_and(Value::is_string),
        Some("show_dialog") => obj
            .get("dialog")
            .is_some_and(|d| d.as_str().is_some_and(valid_resource_id) || d.is_object()),
        Some("custom") => {
            obj.get("id")
                .and_then(Value::as_str)
                .is_some_and(valid_resource_id)
                && obj.get("payload").is_none_or(|p| !p.is_null())
        }
        _ => false,
    }
}

/// Vanilla `HoverEvent.CODEC`.
fn valid_hover_event(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    match obj.get("action").and_then(Value::as_str) {
        Some("show_text") => obj.get("value").is_some_and(valid_text_component),
        Some("show_item") => {
            obj.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| valid_resource_id(id) && id != "air" && id != "minecraft:air")
                && obj
                    .get("count")
                    .is_none_or(|c| json_int(Some(c)).is_some_and(|n| (1..=99).contains(&n)))
                && obj.get("components").is_none_or(Value::is_object)
        }
        Some("show_entity") => {
            obj.get("id")
                .and_then(Value::as_str)
                .is_some_and(valid_resource_id)
                && obj.get("uuid").is_some_and(valid_lenient_uuid)
                && obj.get("name").is_none_or(valid_text_component)
        }
        _ => false,
    }
}

/// Validate every field retained by `Style.Serializer.MAP_CODEC` so a pack
/// cannot publish a style that vanilla clients fail to decode during
/// configuration.
fn validate_chat_style(
    field: &str,
    style: &mut serde_json::Map<String, Value>,
) -> Result<(), String> {
    style.retain(|name, _| chat_style_field(name));
    for (name, value) in style.iter() {
        let ok = match name.as_str() {
            "color" => value.as_str().is_some_and(crate::component::is_color),
            "shadow_color" => valid_argb_color(value),
            "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated" => value.is_boolean(),
            "click_event" => valid_click_event(value),
            "hover_event" => valid_hover_event(value),
            "insertion" => value.is_string(),
            "font" => value.as_str().is_some_and(valid_resource_id),
            _ => false,
        };
        if !ok {
            return Err(format!("invalid {field} style {name}"));
        }
    }
    Ok(())
}

/// `ChatType.DIRECT_CODEC` and `ChatTypeDecoration.CODEC`: both decorations
/// are required, and their parameter lists are ordered (possibly empty).
fn validate_chat_type(value: &mut Value) -> Result<(), String> {
    for field in ["chat", "narration"] {
        let decoration = value
            .get_mut(field)
            .ok_or_else(|| format!("missing {field} decoration"))?;
        if !decoration["translation_key"].is_string() {
            return Err(format!("{field} requires a translation_key"));
        }
        let parameters = decoration["parameters"]
            .as_array()
            .ok_or_else(|| format!("{field} requires a parameter list"))?;
        if !parameters
            .iter()
            .all(|p| matches!(p.as_str(), Some("sender" | "target" | "content")))
        {
            return Err(format!("invalid {field} parameter"));
        }
        if let Some(style) = decoration.get_mut("style") {
            let style = style
                .as_object_mut()
                .ok_or_else(|| format!("{field} style must be an object"))?;
            validate_chat_style(field, style)?;
        }
    }
    Ok(())
}

fn validate_pack_entry(dir: &str, value: &mut Value) -> Result<(), String> {
    match dir {
        "painting_variant" => validate_painting_variant(value),
        "instrument" => validate_instrument(value),
        "banner_pattern" => validate_banner_pattern(value),
        "block_transformer" => crate::block_transform::validate(value),
        "dispense_behavior" => crate::dispense_behavior::decode(value).map(|_| ()),
        "decorated_pot_pattern" => value["asset_id"]
            .as_str()
            .and_then(horizon_client_core::identifier::parse_identifier)
            .map(|_| ())
            .ok_or_else(|| "invalid asset_id".to_owned()),
        "chat_type" => validate_chat_type(value),
        _ => {
            if !value.is_object() {
                return Err(format!("{dir} must be a JSON object"));
            }
            Ok(())
        }
    }
}

/// Whether [`check_alone`] knows the registry folder `dir`.
pub(crate) fn checked_alone(dir: &str) -> bool {
    matches!(dir, "damage_type" | "worldgen/biome")
        || world::KINDS.contains(&dir)
        || (PACK_REGISTRIES.iter()).any(|key| key.strip_prefix("minecraft:") == Some(dir))
}

/// Why the load of the registry folder `dir` refuses the definition in `bytes` whatever else is
/// loaded.
pub(crate) fn check_alone(dir: &str, id: &str, bytes: &[u8]) -> Result<(), String> {
    if dir == "damage_type" {
        // Its parser takes numbers a `Value` can't hold.
        return match horizon_world::damage_source::Definition::from_json(id, bytes) {
            Ok(_) => Ok(()),
            Err(error) => Err(error.to_string()),
        };
    }
    let mut value = serde_json::from_slice::<Value>(bytes).map_err(|error| error.to_string())?;
    validate_pack_entry(dir, &mut value)
}

/// A synchronized registry's entries from the world's data packs (`<dir>/`
/// files, the top pack's for each id) over the game's own. Each entry is
/// ((namespace, path), JSON, from a pack); `file_order` sorts them.
/// Broken pack files are collected in `refusals` so callers can report all
/// registry decode failures together.
fn pack_entries(
    dir: &str,
    overlay: &horizon_world::loot::PackOverlay,
    entries: &mut Vec<((String, String), Value, bool)>,
    refusals: &mut Vec<String>,
) {
    for (id, files) in overlay.kind(dir) {
        let Some((ns, path)) = id.split_once(':').filter(|_| valid_resource_id(id)) else {
            continue;
        };
        let top = horizon_world::loot::PackOverlay::top(files);
        let mut value = match serde_json::from_slice::<Value>(top) {
            Ok(value) => value,
            Err(e) => {
                refusals.push(format!("{dir} {id}: {e}"));
                continue;
            }
        };
        let key = (ns.to_owned(), path.to_owned());
        if !overlay.conditions.allows_id(&value, dir, id) {
            // The winning pack file is disabled, so the lower definition it
            // overrides must not resurface.
            entries.retain(|(k, ..)| *k != key);
            continue;
        }
        if let Err(e) = validate_pack_entry(dir, &mut value) {
            refusals.push(format!("{dir} {id}: {e}"));
            continue;
        }
        match entries.iter_mut().find(|(k, ..)| *k == key) {
            Some(entry) => {
                entry.1 = value;
                entry.2 = true;
            }
            None => entries.push((key, value, true)),
        }
    }
}

/// A mod's level with a held time runs on a clock of its own, named after it (or by the type's
/// `default_clock`): no client has that clock, so its empty data (`WorldClock.DIRECT_CODEC`)
/// is always sent.
fn mod_world_clocks(
    mods: &[horizon_world::worldgen::overrides::ModDimension],
    entries: &mut Vec<((String, String), Value, bool)>,
) {
    for dimension in mods {
        let Ok(fields) = serde_json::from_str::<Value>(&dimension.dimension_type) else {
            continue;
        };
        if fields["horizon"]["fixed_time"].as_i64().is_none() {
            continue;
        }
        let named = match &fields["default_clock"] {
            Value::String(id) => Some(id.as_str()),
            Value::Object(o) => o.get("id").and_then(Value::as_str),
            _ => None,
        };
        let Some((ns, path)) = named.unwrap_or(&dimension.id).split_once(':') else {
            continue;
        };
        if entries.iter().any(|((n, p), ..)| n == ns && p == path) {
            continue;
        }
        entries.push((
            (ns.to_owned(), path.to_owned()),
            Value::Object(Default::default()),
            true,
        ));
    }
}

/// The mods' dimension types, below the packs': the overworld's with the
/// mod's fields over it. No client knows them, so their data is always sent.
fn mod_dimension_types(
    mods: &[horizon_world::worldgen::overrides::ModDimension],
    entries: &mut Vec<((String, String), Value, bool)>,
) {
    let overworld = entries
        .iter()
        .find(|((ns, path), ..)| ns == "minecraft" && path == "overworld")
        .map(|(_, value, _)| value.clone());
    for dimension in mods {
        let Some((ns, path)) = dimension.id.split_once(':') else {
            continue;
        };
        let mut value = overworld
            .clone()
            .unwrap_or_else(|| Value::Object(<_>::default()));
        let fields = serde_json::from_str::<Value>(&dimension.dimension_type);
        if let (Some(value), Ok(Value::Object(mut fields))) = (value.as_object_mut(), fields) {
            // The mod's attributes go over the Overworld's one by one, not in place of its sky
            // and fog attributes.
            let own = fields.remove("attributes");
            value.extend(fields);
            match (value.get_mut("attributes"), own) {
                (Some(Value::Object(base)), Some(Value::Object(own))) => base.extend(own),
                (_, Some(own)) => {
                    value.insert("attributes".into(), own);
                }
                _ => {}
            }
        }
        entries.push(((ns.to_owned(), path.to_owned()), value, true));
    }
}

/// ResourceManagerRegistryLoadTask.load: the entries register sorted by the
/// file `Identifier` FileToIdConverter.listMatchingResources keys them by
/// (`<dir>/<path>.json`), path first, then namespace (Identifier.compareTo).
/// The `.json` counts: `x-y` comes before `x`, as `-` sorts before `.`.
fn file_order<T>(entries: &mut [((String, String), T, bool)]) {
    entries.sort_by_cached_key(|((ns, path), ..)| (format!("{path}.json"), ns.clone()));
}

/// A biome file as clients are sent it (`Biome.NETWORK_CODEC`): its climate,
/// the attributes clients get (`EnvironmentAttributeMap.NETWORK_CODEC`) and
/// its effects. Its features, carvers and the attributes of gameplay stay on
/// the server.
fn network_biome(biome: &Value) -> Value {
    let mut sent = serde_json::Map::new();
    let climate = [
        "has_precipitation",
        "temperature",
        "temperature_modifier",
        "downfall",
    ];
    for key in climate.into_iter().chain(["effects"]) {
        if let Some(value) = biome.get(key) {
            sent.insert(key.into(), value.clone());
        }
    }
    let attributes: serde_json::Map<String, Value> = biome
        .get("attributes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, _)| {
            horizon_world::environment_attributes::attribute(id).is_some_and(|a| a.synced())
        })
        .map(|(id, entry)| (id.clone(), entry.clone()))
        .collect();
    if !attributes.is_empty() {
        sent.insert("attributes".into(), Value::Object(attributes));
    }
    Value::Object(sent)
}

/// A JSON value as the NBT that vanilla's NbtOps would produce from the codec
/// (integers are ints, other numbers doubles, booleans bytes).
pub fn json_to_nbt(v: &Value) -> Tag {
    match v {
        Value::Null => Tag::compound(Vec::<(&str, Tag)>::new()),
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => match i32::try_from(i) {
                Ok(i) => Tag::Int(i),
                Err(_) => Tag::Long(i),
            },
            None => Tag::Double(n.as_f64().unwrap_or(0.0).to_bits()),
        },
        Value::String(s) => Tag::String(JavaString::from(s.as_str())),
        Value::Array(a) => Tag::List(a.iter().map(json_to_nbt).collect()),
        Value::Object(o) => Tag::compound(o.iter().map(|(k, v)| (k.as_str(), json_to_nbt(v)))),
    }
}

/// A component's JSON as NbtOps writes it. A list whose elements differ in type
/// (translation arguments mixing numbers and components) stays one list: the NBT
/// writer wraps each element that isn't a compound under the empty key, as
/// `ListTag.wrapIfNeeded` does, so wrapping it here too would leave the client a
/// `{"": 1}` argument it cannot read.
pub fn component_nbt(v: &Value) -> Tag {
    match v {
        Value::Array(a) => Tag::List(a.iter().map(component_nbt).collect()),
        Value::Object(o) => Tag::compound(o.iter().map(|(k, v)| (k.as_str(), component_nbt(v)))),
        other => json_to_nbt(other),
    }
}

impl SyncData {
    /// No registries, tags or recipes: enough for tests of the login phase.
    pub fn empty() -> Self {
        Self {
            effect_particle_ids: Default::default(),
            builtin: Builtin::default(),
            dynamic: Dynamic::default(),
            registries: Vec::new(),
            tags: UpdateTags {
                registries: Vec::new(),
            },
            bound_tags: Vec::new(),
            features: Vec::new(),
            commands: None,
            recipes: Vec::new(),
            stonecutting: Default::default(),
            advancements: super::advancements::ServerAdvancements::load(
                Path::new(""),
                &horizon_world::loot::PackOverlay::NONE,
                BTreeMap::new(),
                HashMap::new(),
            ),
            content_identity: None,
        }
    }
    pub fn load(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        sources: &crate::crafting::ResolvedSources,
    ) -> Result<Self, String> {
        Self::load_with(resources, overlay, None, defaults, sources)
    }

    /// `load` with the open world's biomes: when its data packs added or
    /// replaced some, the biome registry is that table's, in its order.
    pub fn load_with(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        biomes: Option<&crate::biome::Biomes>,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        sources: &crate::crafting::ResolvedSources,
    ) -> Result<Self, String> {
        Self::load_with_kept(resources, overlay, biomes, None, defaults, sources)
    }

    /// Reload tags and reloadable data against the registries frozen at open.
    pub fn reload(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        kept: &Self,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        sources: &crate::crafting::ResolvedSources,
    ) -> Result<Self, String> {
        Self::load_with_kept(resources, overlay, None, Some(kept), defaults, sources)
    }

    /// Load reloadable data with frozen synchronized registries; an explicit
    /// biome table supplies the world's already-loaded biome registry.
    pub fn load_with_kept(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        biomes: Option<&crate::biome::Biomes>,
        kept: Option<&Self>,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        sources: &crate::crafting::ResolvedSources,
    ) -> Result<Self, String> {
        Self::load_with_frozen(
            resources, overlay, biomes, kept, None, false, defaults, sources,
        )
    }

    /// [`Self::load_with_kept`] over the packs `kept` was itself loaded with (a world's own
    /// biomes or flags over the data its packs gave): the recipes and advancements, read
    /// from the same files, are `kept`'s rather than read again (~0.7 s with a large modpack).
    pub fn load_over(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        biomes: Option<&crate::biome::Biomes>,
        kept: &Self,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        sources: &crate::crafting::ResolvedSources,
    ) -> Result<Self, String> {
        Self::load_with_frozen(
            resources,
            overlay,
            biomes,
            Some(kept),
            None,
            true,
            defaults,
            sources,
        )
    }

    /// First lazy load after world entry: damage definitions are the same
    /// snapshot gameplay uses, even if `/reload` happened before the first hub,
    /// and the biome registry is the world's (`biomes`, when its packs add some).
    pub fn load_with_frozen_damage(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        biomes: Option<&crate::biome::Biomes>,
        frozen: &FrozenDamage,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        sources: &crate::crafting::ResolvedSources,
    ) -> Result<Self, String> {
        Self::load_with_frozen(
            resources,
            overlay,
            biomes,
            None,
            Some(frozen),
            false,
            defaults,
            sources,
        )
    }

    fn load_with_frozen(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        biomes: Option<&crate::biome::Biomes>,
        kept: Option<&Self>,
        frozen: Option<&FrozenDamage>,
        same_files: bool,
        defaults: &horizon_world::item_defaults::ItemDefaults,
        sources: &crate::crafting::ResolvedSources,
    ) -> Result<Self, String> {
        use crate::spans::startup;
        let registries_step = startup::step("sync.registries");
        let builtin = with_custom_stats(
            Builtin::load(&Builtin::require(resources).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
        );
        let root: PathBuf = resources.join("data/minecraft");
        let mut registries = Vec::new();
        let mut pack_refusals = Vec::new();
        let mut dynamic = Dynamic {
            custom_components: horizon_protocol::item::custom::entries().next().is_some(),
            ..Default::default()
        };
        let loaded;
        let world = if let Some(definitions) = frozen.and_then(|f| f.world.as_deref()) {
            Some(definitions)
        } else if kept.is_none() {
            loaded = world::Definitions::load(resources, overlay)?;
            Some(&loaded)
        } else {
            None
        };
        // The tags made for enchantments' resolved sets: kept with the registries they name.
        let mut bound_tags = kept.map(|kept| kept.bound_tags.clone()).unwrap_or_default();
        for key in SYNCHRONIZED {
            if let Some(kept) = kept.filter(|_| *key != BIOME_REGISTRY || biomes.is_none()) {
                if let Some((_, entries)) = kept.registries.iter().find(|(name, _)| name == key) {
                    dynamic
                        .registries
                        .insert((*key).into(), kept.dynamic.registries[*key].clone());
                    registries.push(((*key).into(), entries.clone()));
                }
                continue;
            }
            if *key == "minecraft:damage_type"
                && let Some(frozen) = frozen
            {
                dynamic.registries.insert(
                    (*key).into(),
                    frozen
                        .damage
                        .names
                        .iter()
                        .map(|name| (name.clone(), None))
                        .collect(),
                );
                registries.push(((*key).into(), frozen.damage.clone()));
                continue;
            }
            let path = key.trim_start_matches("minecraft:");
            if let Some(entries) = world.and_then(|world| world.synchronized(path)) {
                dynamic.registries.insert(
                    (*key).into(),
                    entries
                        .names
                        .iter()
                        .map(|name| (name.clone(), None))
                        .collect(),
                );
                registries.push(((*key).into(), entries));
                continue;
            }
            let mut found = BTreeMap::new();
            // The damage codec consumes raw bytes (including 1e400) below.
            if path != "damage_type" {
                walk(&root.join(path), &mut found, |name, error| {
                    registry_error(overlay, path, "minecraft", name, error, &mut pack_refusals)
                });
            }
            let mut entries: Vec<_> = found
                .into_iter()
                .map(|(p, v)| (("minecraft".to_owned(), p), v, false))
                .collect();
            // Content mods' own entries: the enchantments, and the mob variants their
            // mobs spawn with (`SpawnRegistries::load_with` reads every namespace).
            if *key == "minecraft:enchantment"
                || crate::mobs::pack_variants::REGISTRIES.contains(&path)
            {
                mod_entries(resources, path, &mut entries, overlay, &mut pack_refusals);
            }
            let mut damage_entries = None;
            if *key == "minecraft:damage_type" {
                // Validate the actual resource bytes before publishing any
                // registry data. Small tools can supply just these files,
                // without the gameplay-only exported damage catalog.
                let mut files = horizon_world::damage_source::resource_files(resources, path)
                    .map_err(|e| e.to_string())?;
                let mut packed = HashSet::new();
                for (id, versions) in overlay.kind(path) {
                    packed.insert(id);
                    let top = horizon_world::loot::PackOverlay::top(versions);
                    files.insert(id.into(), top.to_vec());
                }
                let mut decoded = Vec::new();
                for (id, bytes) in files {
                    // Only the load conditions are decoded as a `Value`: the definition's own
                    // parser accepts numbers `Value` refuses (an exhaustion of `1e400` is
                    // infinity, as in vanilla), so the whole file must not go through it.
                    let top: BTreeMap<String, &serde_json::value::RawValue> =
                        match serde_json::from_slice(&bytes) {
                            Ok(top) => top,
                            Err(e) => {
                                pack_refusals.push(format!("damage type {id}: {e}"));
                                continue;
                            }
                        };
                    // Those the file has: `null` for a missing key would refuse the file.
                    let conditions: serde_json::Result<serde_json::Map<String, Value>> =
                        ["neoforge:conditions", "fabric:load_conditions"]
                            .into_iter()
                            .filter_map(|key| Some((key, top.get(key)?)))
                            .map(|(key, raw)| Ok((key.into(), serde_json::from_str(raw.get())?)))
                            .collect();
                    let conditions = match conditions {
                        Ok(conditions) => Value::Object(conditions),
                        Err(e) => {
                            pack_refusals.push(format!("damage type {id}: {e}"));
                            continue;
                        }
                    };
                    if !overlay.conditions.allows_id(&conditions, path, &id) {
                        continue;
                    }
                    let definition =
                        match horizon_world::damage_source::Definition::from_json(&id, &bytes) {
                            Ok(definition) => definition,
                            Err(e) => {
                                pack_refusals.push(format!("damage type {id}: {e}"));
                                continue;
                            }
                        };
                    let Some((ns, p)) = id.split_once(':') else {
                        pack_refusals.push(format!("damage type {id}: invalid damage identifier"));
                        continue;
                    };
                    decoded.push((
                        (ns.into(), p.into()),
                        definition.to_nbt(),
                        ns != "minecraft" || packed.contains(id.as_str()),
                    ));
                }
                damage_entries = Some(decoded);
            } else if PACK_REGISTRIES.contains(key) {
                // A pack's filter hides the root's own entries.
                entries.retain(|((ns, p), _, _)| !overlay.hides(ns, &format!("{path}/{p}.json")));
                if *key == "minecraft:dimension_type" {
                    mod_dimension_types(
                        horizon_world::worldgen::overrides::mod_dimensions(),
                        &mut entries,
                    );
                }
                pack_entries(path, overlay, &mut entries, &mut pack_refusals);
            }
            if *key == BIOME_REGISTRY {
                // A content mod's own biomes: no client has their files, so their data is sent.
                for (id, v) in crate::biome::mod_biome_files(resources) {
                    let (ns, p) = id.split_once(':').unwrap_or(("minecraft", &id));
                    entries.push(((ns.to_owned(), p.to_owned()), v, true));
                }
            }
            condition_filter::filter(
                &mut entries,
                damage_entries.is_some(),
                overlay.conditions,
                path,
            );
            if *key == "minecraft:enchantment" {
                bound_tags =
                    holder_sets::expand_enchantments(&mut entries, resources, overlay, defaults)?;
            }
            // A biome the mods' modifiers changed is not the client's own file any more:
            // its data is sent, as a pack's biome is.
            let modified = match *key == BIOME_REGISTRY {
                true => crate::mod_content::biomes::modified(resources),
                false => Default::default(),
            };
            for ((ns, p), _, from_pack) in entries.iter_mut() {
                *from_pack |= modified.contains(&format!("{ns}:{p}"));
            }
            if *key == BIOME_REGISTRY
                && let Some(table) = biomes.filter(|b| b.has_packs())
            {
                // A pack's biome goes with its data: no client knows it.
                let found: HashMap<_, _> = entries
                    .drain(..)
                    .map(|((ns, p), v, _)| (format!("{ns}:{p}"), v))
                    .collect();
                for name in table.registry_order() {
                    let (ns, p) = name.split_once(':').unwrap_or(("minecraft", name));
                    let pack = table.pack_file(name);
                    let json = pack.or_else(|| found.get(name)).cloned();
                    let json = json.unwrap_or_else(|| Value::Object(Default::default()));
                    let packed = pack.is_some() || modified.contains(name);
                    entries.push(((ns.to_owned(), p.to_owned()), json, packed));
                }
            }
            let biomes = *key == BIOME_REGISTRY;
            let mut entries = damage_entries.unwrap_or_else(|| {
                entries
                    .into_iter()
                    .map(|(key, value, packed)| {
                        let value = if biomes { network_biome(&value) } else { value };
                        (key, json_to_nbt(&value), packed)
                    })
                    .collect()
            });
            file_order(&mut entries);
            let mut e = Entries {
                names: Vec::new(),
                data: Vec::new(),
                from_pack: Vec::new(),
            };
            for ((ns, p), v, from_pack) in entries {
                e.names.push(format!("{ns}:{p}"));
                e.data.push(v);
                e.from_pack.push(from_pack);
            }
            dynamic.registries.insert(
                (*key).to_owned(),
                e.names.iter().map(|n| (n.clone(), None)).collect(),
            );
            registries.push(((*key).to_owned(), e));
        }
        // The world's packs' dialogs joined the registry above
        // (`pack_entries`); their tags join the root's here, the dialogs'
        // (the Quick Actions key and `show_dialog`) and every other
        // registry's a pack has tag files for (a block made climbable).
        drop(registries_step);
        let tags_step = startup::step("sync.tags");
        let mut tags = Self::load_tags(resources, &builtin, &dynamic, overlay);
        Self::merge_damage_tags(&mut tags, resources, overlay, &builtin, &dynamic)?;
        Self::merge_bound_tags(&mut tags, &builtin, &dynamic, &bound_tags);
        drop(tags_step);
        let content_identity = if resources.join(crate::content_identity::MARKER).exists()
            || crate::content_identity::requires_horizon()
        {
            Some(
                startup::time("sync.content_identity", || {
                    crate::content_identity::identity(resources, defaults)
                })
                .map_err(|error| error.to_string())?,
            )
        } else {
            None
        };
        let damage = horizon_client_core::registries::RegistryIds {
            ids: dynamic
                .registries
                .get("minecraft:damage_type")
                .into_iter()
                .flatten()
                .map(|(name, _)| name.clone())
                .collect(),
            tags: tags
                .registries
                .iter()
                .find(|registry| registry.registry == "minecraft:damage_type")
                .into_iter()
                .flat_map(|registry| &registry.tags)
                .map(|tag| tag.name.clone())
                .collect(),
        };
        let recipes = if same_files {
            None
        } else {
            match startup::time("sync.network_recipes", || {
                super::recipe_snapshot::network_recipes(
                    resources, overlay, defaults, sources, damage,
                )
            }) {
                Ok(recipes) => Some(recipes),
                Err(error) => {
                    pack_refusals.push(error.to_string());
                    None
                }
            }
        };
        if !pack_refusals.is_empty() {
            return Err(format!(
                "invalid data pack registry definitions:\n{}",
                pack_refusals.join("\n")
            ));
        }
        let mut sync = Self {
            effect_particle_ids: Default::default(),
            content_identity,
            builtin,
            dynamic,
            registries,
            tags,
            bound_tags,
            features: vec!["minecraft:vanilla".to_owned()],
            commands: startup::time("sync.commands", || {
                super::commands::CommandTree::load(resources)
            }),
            recipes: Vec::new(),
            stonecutting: Default::default(),
            advancements: match recipes {
                None => kept
                    .expect("same files as kept registries")
                    .advancements
                    .clone(),
                Some((recipes, groups)) => startup::time("sync.advancements", || {
                    super::advancements::ServerAdvancements::load(
                        resources, overlay, recipes, groups,
                    )
                }),
            },
        };
        sync.recipes = startup::time("sync.update_recipes", || {
            super::recipes::update_recipes(
                &sync.advancements.recipes,
                &sync,
                &sources.property_additions,
            )
        });
        sync.stonecutting =
            super::recipes::remote_stonecutting(&sync.advancements.recipes, &sync).into();
        Ok(sync)
    }

    /// MinecraftServer.reloadResources: `/reload` keeps the synchronized
    /// registries the server started with (`kept`'s, its
    /// LayeredRegistryAccess) and reads the tags against them
    /// (TagLoader.loadTagsForExistingRegistries), the world's packs' as well
    /// (`overlay`); the rest stays reloaded.
    pub fn keep_registries(
        &mut self,
        resources: &Path,
        kept: &SyncData,
        overlay: &horizon_world::loot::PackOverlay,
    ) {
        self.dynamic = kept.dynamic.clone();
        self.registries = kept.registries.clone();
        self.bound_tags = kept.bound_tags.clone();
        self.tags = Self::load_tags(resources, &self.builtin, &self.dynamic, overlay);
        Self::merge_bound_tags(
            &mut self.tags,
            &self.builtin,
            &self.dynamic,
            &self.bound_tags,
        );
    }

    /// Whether a synchronized registry holds an entry from a world's pack.
    pub fn has_pack_entries(&self) -> bool {
        self.registries
            .iter()
            .any(|(_, e)| e.from_pack.contains(&true))
    }

    /// `LivingEntity.updateSynchronizedMobEffectParticles`: DATA_EFFECT_PARTICLES
    /// (10) and DATA_EFFECT_AMBIENCE_ID (11) for the visible `effects`, as
    /// (effect, ambient). The entries are left out when there is nothing to
    /// show, which is their default.
    pub fn effect_meta<'a>(
        &self,
        effects: impl IntoIterator<Item = (&'a str, bool)>,
    ) -> Vec<(u8, i32, entity_data::Value)> {
        let mut ids = self
            .effect_particle_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut particles = Vec::new();
        let mut all_ambient = true;
        for (effect, ambient) in effects {
            let effect = effect.trim_start_matches("minecraft:");
            let particle = super::effect_meta::particle_of(effect, ambient, |name| {
                ids.get_or_insert_with(name, || self.id("minecraft:particle_type", name))
            });
            let Some(particle) = particle else {
                continue;
            };
            particles.push(particle);
            all_ambient &= ambient;
        }
        if particles.is_empty() {
            return Vec::new();
        }
        let mut meta = vec![(
            10,
            entity_data::serializer::PARTICLES,
            entity_data::Value::Particles(particles),
        )];
        if all_ambient {
            meta.push((
                11,
                entity_data::serializer::BOOLEAN,
                entity_data::Value::Bool(true),
            ));
        }
        meta
    }

    /// `ChatType.Bound.decorate` for a server-side copy of a line. Keep the
    /// ordinary formatting fast path unless a pack replaced this exact type.
    pub fn pack_chat(
        &self,
        bound: &ChatTypeBound,
        content: impl FnOnce() -> Value,
    ) -> Option<crate::text::Text> {
        let horizon_protocol::packets::play::ChatTypeHolder::Registry(id) = bound.chat_type else {
            return None;
        };
        let id = id as usize;
        let (_, types) = self
            .registries
            .iter()
            .find(|(k, _)| k == "minecraft:chat_type")?;
        if !*types.from_pack.get(id)? {
            return None;
        }
        Some(crate::scoreboard::comp_text(&decorate_chat_component(
            types.data[id].get("chat"),
            "chat.type.text",
            bound,
            &content(),
        )))
    }

    /// The id of a name in a built-in or synchronized registry.
    pub fn id(&self, registry: &str, name: &str) -> Option<i32> {
        if registry == "minecraft:data_component_type"
            && self.dynamic.custom_components
            && let Some(id) = horizon_protocol::item::custom::id(name)
        {
            return Some(id);
        }
        if let Some(ids) = self.builtin.get(registry)
            && let Some(id) = ids.id(name)
        {
            return Some(id);
        }
        self.dynamic
            .registries
            .get(registry)?
            .iter()
            .position(|(n, _)| n == name)
            .map(|i| i as i32)
    }

    /// ClientboundRegistryDataPacket per registry. With `known_pack` the
    /// client rebuilds the entries from its own data, so none is sent, the
    /// dialogs among them (`RegistrySynchronization.packRegistry`): only an
    /// entry a world's pack added or replaced (`from_pack`) carries its data.
    /// The registries for a client, with the data of a dimension type the
    /// world's data packs changed (`levels`) even when it knows the vanilla
    /// pack.
    pub fn registry_packets(&self, known_pack: bool, levels: &LevelShapes) -> Vec<RegistryData> {
        self.registries
            .iter()
            .map(|(key, e)| RegistryData {
                registry: key.clone(),
                entries: e
                    .names
                    .iter()
                    .zip(&e.data)
                    .zip(&e.from_pack)
                    .map(|((name, data), &from_pack)| {
                        let changed = (key == "minecraft:dimension_type")
                            .then(|| {
                                let own = written_out_type(name, levels);
                                changed_dimension_type(name, data, levels, own)
                            })
                            .flatten();
                        RegistryEntry {
                            id: name.clone(),
                            data: match changed {
                                Some(changed) => Some(changed),
                                None if known_pack && !from_pack => None,
                                None => Some(data.clone()),
                            },
                        }
                    })
                    .collect(),
            })
            .collect()
    }
    fn merge_damage_tags(
        tags: &mut UpdateTags,
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        builtin: &Builtin,
        dynamic: &Dynamic,
    ) -> Result<(), String> {
        let Some(names) = Self::registry_names(builtin, dynamic, "minecraft:damage_type") else {
            return Ok(());
        };
        let resolved = horizon_world::damage_source::resource_tags(resources, overlay, |id, _| {
            names.get(id).copied()
        })
        .map_err(|e| e.to_string())?;
        tags.registries
            .retain(|r| r.registry != "minecraft:damage_type");
        tags.registries.push(RegistryTags {
            registry: "minecraft:damage_type".into(),
            tags: resolved
                .into_iter()
                .map(|(name, ids)| TagEntry { name, ids })
                .collect(),
        });
        Ok(())
    }

    /// The tags made for synced enchantments' resolved sets join their registries' tags,
    /// each member by its network id (`TagNetworkSerialization.serializeTagsToNetwork`).
    fn merge_bound_tags(
        tags: &mut UpdateTags,
        builtin: &Builtin,
        dynamic: &Dynamic,
        bound: &[holder_sets::BoundTag],
    ) {
        for (registry, name, members) in bound {
            let Some(names) = Self::registry_names(builtin, dynamic, registry) else {
                continue;
            };
            let entry = TagEntry {
                name: name.clone(),
                ids: members
                    .iter()
                    .filter_map(|member| names.get(member.as_str()).copied())
                    .collect(),
            };
            match tags.registries.iter_mut().find(|r| &r.registry == registry) {
                Some(r) => {
                    r.tags.retain(|tag| tag.name != entry.name);
                    r.tags.push(entry);
                }
                None => tags.registries.push(RegistryTags {
                    registry: registry.clone(),
                    tags: vec![entry],
                }),
            }
        }
    }

    /// Whether the built-in convention tags (`c:` names no vanilla data file
    /// defines) go to clients. Vanilla sends exactly the tags its data files and
    /// packs define, so a root with no content mods sends none, and neither does
    /// a pack stack that never names a convention tag; the layer still binds on
    /// the server for its own queries. Content mods expect it. A pack that names
    /// one (a `#c:` ingredient or enchantment set, or a tag file of its own in
    /// `c:`) is resolved by the server through the layer, so the client needs the
    /// same layer to read that recipe or provider as the server does.
    fn sync_convention_tags(resources: &Path, overlay: &horizon_world::loot::PackOverlay) -> bool {
        const NEEDLES: [&[u8]; 3] = [b"\"c:", b"\"#c:", b"neoforge:enchanting_fuels"];
        // A `\u` escape can spell a name the raw bytes don't show; the tag reader
        // decodes it, so look at the decoded strings then.
        fn decoded(value: &serde_json::Value) -> bool {
            match value {
                serde_json::Value::String(s) => {
                    s.starts_with("c:")
                        || s.starts_with("#c:")
                        || s.contains("neoforge:enchanting_fuels")
                }
                serde_json::Value::Array(a) => a.iter().any(decoded),
                serde_json::Value::Object(o) => o.values().any(decoded),
                _ => false,
            }
        }
        let names = |bytes: &[u8]| {
            NEEDLES
                .iter()
                .any(|needle| bytes.windows(needle.len()).any(|w| w == *needle))
                || (bytes.windows(2).any(|w| w == b"\\u")
                    && serde_json::from_slice::<serde_json::Value>(bytes)
                        .is_ok_and(|v| decoded(&v)))
        };
        // The built-in `neoforge:enchanting_fuels` holds a `c:` reference too, so a
        // pack file extending it needs the layer below it.
        !horizon_items::content_namespaces::namespaces(resources).is_empty()
            || overlay.files.iter().any(|(key, files)| {
                key.contains("/c:")
                    || key == "tags/neoforge:item/enchanting_fuels"
                    || files.iter().any(|bytes| names(bytes))
            })
    }

    /// `TagNetworkSerialization.serializeTagsToNetwork`: bind each registry
    /// once, against the complete stack, both on world entry and on reload.
    fn load_tags(
        resources: &Path,
        builtin: &Builtin,
        dynamic: &Dynamic,
        overlay: &horizon_world::loot::PackOverlay,
    ) -> UpdateTags {
        let mut registries = Vec::new();
        let content = horizon_items::content_namespaces::tag_namespaces(resources);
        let enchantments = horizon_world::json_folder::namespaces(&resources.join("data"));
        let conventions = Self::sync_convention_tags(resources, overlay);
        let mut keys: Vec<&String> = builtin
            .registries
            .keys()
            .chain(dynamic.registries.keys())
            .collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            // Registries.tagsDirPath: `tags/<path>`, a mod's registry under
            // `tags/<namespace>/<path>`.
            let kind = match key.split_once(':') {
                Some(("minecraft", path)) => path.to_owned(),
                Some((ns, path)) => format!("{ns}/{path}"),
                None => key.clone(),
            };
            // Match the root namespaces gameplay and synced tags read:
            // vanilla, shared convention namespaces, and content mods' own
            // (and every data namespace for enchantments).
            let namespaces: &[String] = match kind.as_str() {
                "enchantment" => &enchantments,
                _ => &content,
            };
            let definitions = crate::items::load_tag_definitions_with(
                resources,
                namespaces,
                &kind,
                overlay,
                conventions,
            );
            let Some(names) = Self::registry_names(builtin, dynamic, key) else {
                continue;
            };
            let tags = definitions.build_resources(|id| names.get(id).copied());
            // `TagNetworkSerialization.serializeTagsToNetwork` leaves out a registry
            // without tags, also on a reload that removed its last one.
            if !tags.is_empty() {
                registries.push(RegistryTags {
                    registry: key.clone(),
                    tags: tags
                        .into_iter()
                        .map(|(name, ids)| TagEntry { name, ids })
                        .collect(),
                });
            }
        }
        UpdateTags { registries }
    }

    fn registry_names<'a>(
        builtin: &'a Builtin,
        dynamic: &'a Dynamic,
        key: &str,
    ) -> Option<HashMap<&'a str, i32>> {
        if let Some(ids) = builtin.get(key) {
            return Some(
                ids.names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.as_str(), i as i32))
                    .collect(),
            );
        }
        dynamic.registries.get(key).map(|v| {
            v.iter()
                .enumerate()
                .map(|(i, (n, _))| (n.as_str(), i as i32))
                .collect()
        })
    }
}

/// The type the stem of the built-in level `name` writes out, which has no id of its own to be sent
/// under and goes by the level's. None when the stem names a type.
fn written_out_type(name: &str, levels: &LevelShapes) -> Option<&'static Value> {
    if levels.dimension_type(name) != name {
        return None;
    }
    let types = crate::environment::Environment::level_types();
    types
        .into_iter()
        .find(|(level, _)| level == name)
        .map(|(_, json)| json)
}

/// The vanilla dimension type `name` (its NBT `data`) as the level of that
/// name has it, if the world's data packs changed it: its own type `own`
/// (`written_out_type`) and the level's shape.
fn changed_dimension_type(
    name: &str,
    data: &Tag,
    levels: &LevelShapes,
    own: Option<&Value>,
) -> Option<Tag> {
    if !matches!(
        name,
        "minecraft:overworld" | "minecraft:the_nether" | "minecraft:the_end"
    ) {
        return None;
    }
    let shape = levels.get(name);
    let own = own.map(json_to_nbt).filter(|own| own != data);
    if own.is_none() && shape == LevelShapes::VANILLA.get(name) {
        return None;
    }
    let mut data = own.unwrap_or_else(|| data.clone());
    let Tag::Compound(fields) = &mut data else {
        return None;
    };
    fields.insert("min_y".into(), Tag::Int(shape.min_y));
    fields.insert("height".into(), Tag::Int(shape.height));
    fields.insert("logical_height".into(), Tag::Int(shape.logical_height));
    fields.insert("has_skylight".into(), Tag::Byte(i8::from(shape.sky_light)));
    fields.insert("has_ceiling".into(), Tag::Byte(i8::from(shape.has_ceiling)));
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::loot::PackOverlay;

    #[test]
    fn unreadable_tag_directory_does_not_hide_world_pack_tags() {
        let root = tempfile::tempdir().unwrap();
        let tags = root.path().join("data/minecraft/tags");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::write(tags.join("dialog"), b"not a directory").unwrap();
        let dynamic = Dynamic {
            registries: HashMap::from([(
                "minecraft:dialog".into(),
                vec![("test:menu".into(), None)],
            )]),
            ..Default::default()
        };
        let files = [(
            "tags/test:dialog/menus".to_owned(),
            vec![br#"{"values":["test:menu"]}"#.to_vec()],
        )];
        let sent = SyncData::load_tags(
            root.path(),
            &Builtin::default(),
            &dynamic,
            &PackOverlay::new(&files),
        );
        let menus = &sent.registries[0].tags[0];
        assert_eq!(menus.name, "test:menus");
        assert_eq!(menus.ids, [0]);
    }

    /// Vanilla's `serializeTagsToNetwork` sends the tags its data files and packs
    /// define. Horizon's built-in `c:` layer is not among them: it reaches clients
    /// only with content mods or a pack that names a convention tag, while the
    /// server's own queries always keep it.
    #[test]
    fn convention_tags_are_not_sent_for_a_vanilla_root() {
        let root = tempfile::tempdir().unwrap();
        let names = ["minecraft:gold_ingot", "minecraft:stick"];
        std::fs::write(
            root.path().join("command-registries.json"),
            serde_json::json!({"by_registry": {"minecraft:item": {"ids": names}}}).to_string(),
        )
        .unwrap();
        let tags_dir = root.path().join("data/minecraft/tags/item");
        std::fs::create_dir_all(&tags_dir).unwrap();
        std::fs::write(
            tags_dir.join("sticks.json"),
            r#"{"values":["minecraft:stick"]}"#,
        )
        .unwrap();
        let builtin = Builtin {
            registries: HashMap::from([(
                "minecraft:item".to_owned(),
                horizon_protocol::registry::Ids::from_names(names.map(str::to_owned).to_vec()),
            )]),
        };
        let sent_names = |overlay: &PackOverlay| {
            let sent = SyncData::load_tags(root.path(), &builtin, &Dynamic::default(), overlay);
            sent.registries[0]
                .tags
                .iter()
                .map(|t| t.name.clone())
                .collect::<Vec<_>>()
        };

        let none = PackOverlay::NONE;
        assert_eq!(sent_names(&none), ["minecraft:sticks"]);
        // The server's own queries still bind the layer.
        let local = crate::items::load_tags(root.path(), "item", &none).unwrap();
        assert!(local["c:ingots/gold"].contains("minecraft:gold_ingot"));

        // A pack that defines tags and names no convention tag sends exactly its own.
        let files = [(
            "tags/test:item/extra".to_owned(),
            vec![br#"{"values":["minecraft:stick"]}"#.to_vec()],
        )];
        assert_eq!(
            sent_names(&horizon_world::loot::PackOverlay::new(&files)),
            ["minecraft:sticks", "test:extra"]
        );

        // Nor does a file of another `neoforge:` tag, which holds no convention reference.
        let files = [(
            "tags/neoforge:item/custom".to_owned(),
            vec![br#"{"values":["minecraft:stick"]}"#.to_vec()],
        )];
        assert_eq!(
            sent_names(&horizon_world::loot::PackOverlay::new(&files)),
            ["minecraft:sticks", "neoforge:custom"]
        );

        // A pack naming a convention tag (in a tag value, a recipe, or as a tag file of
        // its own in `c:`) brings the layer the server resolves it with.
        for (key, json) in [
            ("tags/test:item/extra", r##"{"values":["#c:ingots"]}"##),
            (
                "recipe/test:thing",
                r##"{"ingredient":"#c:ingots/gold","type":"x"}"##,
            ),
            (
                "tags/c:item/ingots/gold",
                r#"{"values":["minecraft:stick"]}"#,
            ),
            // An escaped name, as the tag reader decodes it.
            ("tags/test:item/extra", r##"{"values":["#\u0063:ingots"]}"##),
            // A file extending a built-in `neoforge:` tag, which holds `c:` references.
            (
                "tags/neoforge:item/enchanting_fuels",
                r#"{"values":["minecraft:stick"]}"#,
            ),
        ] {
            let files = [(key.to_owned(), vec![json.as_bytes().to_vec()])];
            let sent = sent_names(&PackOverlay::new(&files));
            assert!(
                sent.contains(&"c:ingots/gold".to_owned()),
                "{key}: {sent:?}"
            );
        }

        // So does a root built with content mods.
        std::fs::write(
            root.path().join(horizon_items::content_namespaces::MARKER),
            r#"["salvage"]"#,
        )
        .unwrap();
        let with_mods = sent_names(&none);
        assert!(
            with_mods.contains(&"c:ingots/gold".to_owned()),
            "{with_mods:?}"
        );
    }

    #[test]
    fn optional_convention_cycles_keep_explicit_members_locally_and_on_the_wire() {
        let root = tempfile::tempdir().unwrap();
        for (kind, tag, parent, seed, extra) in [
            ("item", "ingots/gold", "ingots", "gold_ingot", "gold_nugget"),
            ("block", "ores/iron", "ores", "iron_ore", "gold_block"),
        ] {
            let names = [format!("minecraft:{seed}"), format!("minecraft:{extra}")];
            let key = format!("minecraft:{kind}");
            std::fs::write(
                root.path().join("command-registries.json"),
                serde_json::json!({"by_registry": { &key: {"ids": &names} }}).to_string(),
            )
            .unwrap();
            let builtin = Builtin {
                registries: HashMap::from([(
                    key,
                    horizon_protocol::registry::Ids::from_names(names.to_vec()),
                )]),
            };
            let files = [(
                format!("tags/c:{kind}/{tag}"),
                vec![
                    serde_json::json!({"values": [
                        {"id": format!("#c:{parent}"), "required": false}, extra
                    ]})
                    .to_string()
                    .into_bytes(),
                ],
            )];
            let overlay = PackOverlay::new(&files);
            let local = crate::items::load_tags(root.path(), kind, &overlay).unwrap();
            let sent = SyncData::load_tags(root.path(), &builtin, &Dynamic::default(), &overlay);
            let child = format!("c:{tag}");
            let family = format!("c:{parent}");
            assert_eq!(local[&child], HashSet::from(names.clone()));
            for id in [child, family] {
                let wire = sent.registries[0]
                    .tags
                    .iter()
                    .find(|t| t.name == id)
                    .unwrap();
                let members: HashSet<_> = wire
                    .ids
                    .iter()
                    .map(|&i| names[i as usize].clone())
                    .collect();
                assert_eq!(local[&id], members, "{id}");
            }
        }
    }

    #[test]
    fn false_conditions_do_not_suppress_lan_tag_operations() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("data/minecraft/tags/dialog")).unwrap();
        std::fs::write(
            root.path()
                .join("data/minecraft/tags/dialog/conditional.json"),
            r#"{"neoforge:conditions":[{"type":"neoforge:false"}],"values":["minecraft:a"]}"#,
        )
        .unwrap();
        let files = vec![("tags/minecraft:dialog/conditional".into(), vec![br#"{"neoforge:conditions":[{"type":"neoforge:false"}],"values":["minecraft:b"],"remove":["minecraft:a"]}"#.to_vec()])];
        let dynamic = Dynamic {
            registries: HashMap::from([(
                "minecraft:dialog".into(),
                vec![("minecraft:a".into(), None), ("minecraft:b".into(), None)],
            )]),
            ..Default::default()
        };
        let tags = SyncData::load_tags(
            root.path(),
            &Builtin::default(),
            &dynamic,
            &PackOverlay::NONE,
        );
        assert_eq!(tags.registries[0].tags[0].ids, [0]);
        let tags = SyncData::load_tags(
            root.path(),
            &Builtin::default(),
            &dynamic,
            &PackOverlay::new(&files),
        );
        assert_eq!(tags.registries[0].tags[0].ids, [1]);
    }

    /// #20838 `TagLoader.build`: a pack's block tag naming a block the
    /// registry doesn't have fails to load and is absent from the synced
    /// tags, the root's stone included; a sibling tag still syncs, and an
    /// optional missing block adds nothing.
    #[test]
    fn pack_tag_missing_a_required_block_is_not_sent() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("data/minecraft/tags/block/mineable")).unwrap();
        std::fs::write(
            root.path()
                .join("data/minecraft/tags/block/mineable/pickaxe.json"),
            r#"{"values":["minecraft:stone"]}"#,
        )
        .unwrap();
        let files = vec![
            (
                "tags/minecraft:block/mineable/pickaxe".to_owned(),
                vec![br#"{"values":["minecraft:not_a_block"]}"#.to_vec()],
            ),
            (
                "tags/minecraft:block/climbable".to_owned(),
                vec![br#"{"values":["minecraft:dirt",{"id":"minecraft:not_a_block","required":false}]}"#.to_vec()],
            ),
        ];
        let builtin = Builtin {
            registries: HashMap::from([(
                "minecraft:block".to_owned(),
                horizon_protocol::registry::Ids::from_names(vec![
                    "minecraft:stone".into(),
                    "minecraft:dirt".into(),
                ]),
            )]),
        };
        let tags = SyncData::load_tags(
            root.path(),
            &builtin,
            &Dynamic::default(),
            &PackOverlay::new(&files),
        );
        let sent = |tag: &str| {
            tags.registries[0]
                .tags
                .iter()
                .find(|t| t.name == tag)
                .map(|t| t.ids.clone())
        };
        assert_eq!(sent("minecraft:mineable/pickaxe"), None);
        assert_eq!(sent("minecraft:climbable"), Some(vec![1]));
    }

    /// A registry with no tags is not in the packet, as in vanilla's
    /// `TagNetworkSerialization.serializeTagsToNetwork`.
    #[test]
    fn a_registry_without_tags_is_not_sent() {
        let root = tempfile::tempdir().unwrap();
        let entity = root.path().join("data/minecraft/tags/entity_type");
        std::fs::create_dir_all(&entity).unwrap();
        std::fs::write(
            entity.join("undead.json"),
            br#"{"values":["minecraft:zombie"]}"#,
        )
        .unwrap();
        let ids = |name: &str| horizon_protocol::registry::Ids::from_names(vec![name.into()]);
        let builtin = Builtin {
            registries: HashMap::from([
                ("minecraft:menu".to_owned(), ids("minecraft:furnace")),
                ("minecraft:entity_type".to_owned(), ids("minecraft:zombie")),
            ]),
        };
        let tags = SyncData::load_tags(
            root.path(),
            &builtin,
            &Dynamic::default(),
            &PackOverlay::NONE,
        );
        let sent: Vec<&str> = tags
            .registries
            .iter()
            .map(|r| r.registry.as_str())
            .collect();
        assert_eq!(sent, ["minecraft:entity_type"]);
    }

    #[test]
    fn included_child_can_be_removed_again() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![
            (
                "tags/test:dialog/parent".to_owned(),
                vec![
                    br##"{"values":["#test:child",{"id":"#test:child","remove":true}]}"##.to_vec(),
                ],
            ),
            (
                "tags/test:dialog/child".to_owned(),
                vec![br#"{"values":["test:one"]}"#.to_vec()],
            ),
        ];
        let dynamic = Dynamic {
            registries: HashMap::from([(
                "minecraft:dialog".into(),
                vec![("test:zero".into(), None), ("test:one".into(), None)],
            )]),
            ..Default::default()
        };
        let tags = SyncData::load_tags(
            root.path(),
            &Builtin::default(),
            &dynamic,
            &PackOverlay::new(&files),
        );
        let sent = |tag: &str| {
            tags.registries[0]
                .tags
                .iter()
                .find(|t| t.name == tag)
                .map(|t| t.ids.clone())
        };
        // The parent built empty (its child added, then removed), so it is
        // still sent; only a tag that failed to build is absent.
        assert_eq!(sent("test:parent"), Some(vec![]));
        assert_eq!(sent("test:child"), Some(vec![1]));
    }

    /// #24797: the synced tags read the namespaces content mods add, as the
    /// item tag loader does, so a vanilla tag extended with a mod's own tag
    /// keeps loading and keeps the mod's entries.
    #[test]
    fn a_vanilla_tag_referencing_a_mod_tag_loads() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir_all(data.join("minecraft/tags/item")).unwrap();
        std::fs::create_dir_all(data.join("farmersdelight/tags/item")).unwrap();
        std::fs::write(
            data.join("minecraft/tags/item/signs.json"),
            r##"{"values":["#farmersdelight:canvas_signs","minecraft:oak_sign"]}"##,
        )
        .unwrap();
        std::fs::write(
            data.join("farmersdelight/tags/item/canvas_signs.json"),
            r#"{"values":["farmersdelight:canvas_sign"]}"#,
        )
        .unwrap();
        // The root's marker lists the content mods' namespaces
        // (`tag_namespaces` reads it).
        std::fs::write(
            root.path().join(horizon_items::content_namespaces::MARKER),
            r#"["farmersdelight"]"#,
        )
        .unwrap();
        let builtin = Builtin {
            registries: HashMap::from([(
                "minecraft:item".to_owned(),
                horizon_protocol::registry::Ids::from_names(vec![
                    "minecraft:oak_sign".into(),
                    "farmersdelight:canvas_sign".into(),
                ]),
            )]),
        };
        let loaded = SyncData::load_tags(
            root.path(),
            &builtin,
            &Dynamic::default(),
            &PackOverlay::default(),
        );
        let signs = loaded
            .registries
            .iter()
            .find(|r| r.registry == "minecraft:item")
            .and_then(|r| r.tags.iter().find(|t| t.name == "minecraft:signs"))
            .expect("the vanilla tag loads with the mod's nested tag");
        let mut ids = signs.ids.clone();
        ids.sort();
        assert_eq!(ids, [0, 1], "the vanilla entry and the mod's");
    }

    #[test]
    #[ignore = "daily"]
    fn datapack_damage_registry_reload_keeps_wire_ids_and_reloads_tags_before_future_join() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let files = vec![
            ("damage_type/demo:heat".into(), vec![br#"{"message_id":"heat","scaling":"never","exhaustion":0.1,"effects":"burning"}"#.to_vec()]),
            ("damage_type/demo:infinite".into(), vec![br#"{"message_id":"infinite","scaling":"never","exhaustion":1e400}"#.to_vec()]),
            ("tags/minecraft:damage_type/is_fire".into(), vec![br#"{"values":["demo:heat"]}"#.to_vec()]),
        ];
        let open = SyncData::load(
            &root,
            &PackOverlay::new(&files),
            &horizon_world::item_defaults::read(&root).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        )
        .unwrap();
        let heat = open.id("minecraft:damage_type", "demo:heat").unwrap();
        let packet = open.registry_packets(true, &LevelShapes::VANILLA);
        let packet = packet
            .iter()
            .find(|p| p.registry == "minecraft:damage_type")
            .unwrap();
        assert!(
            packet.entries[heat as usize].data.is_some(),
            "custom definitions are sent even with known vanilla packs"
        );
        let infinite = open.id("minecraft:damage_type", "demo:infinite").unwrap();
        let data = packet.entries[infinite as usize].data.as_ref().unwrap();
        assert_eq!(
            data.get("exhaustion"),
            Some(&Tag::Float(f32::INFINITY.to_bits()))
        );
        assert!(data.get("effects").is_none() && data.get("death_message_type").is_none());
        let changed = vec![
            (
                "damage_type/demo:heat".into(),
                vec![br#"{"invalid":true}"#.to_vec()],
            ),
            (
                "damage_type/demo:unregistered".into(),
                vec![br#"{"invalid":true}"#.to_vec()],
            ),
            (
                "tags/demo:damage_type/current".into(),
                vec![
                    br#"{"values":["demo:heat",{"id":"demo:unregistered","required":false}]}"#
                        .to_vec(),
                ],
            ),
        ];
        let reloaded = SyncData::reload(
            &root,
            &PackOverlay::new(&changed),
            &open,
            &horizon_world::item_defaults::read(&root).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        )
        .unwrap();
        assert_eq!(
            reloaded.id("minecraft:damage_type", "demo:heat"),
            Some(heat)
        );
        assert!(
            reloaded
                .id("minecraft:damage_type", "demo:unregistered")
                .is_none()
        );
        let tags = reloaded
            .tags
            .registries
            .iter()
            .find(|r| r.registry == "minecraft:damage_type")
            .unwrap();
        assert_eq!(
            tags.tags
                .iter()
                .find(|t| t.name == "demo:current")
                .unwrap()
                .ids,
            [heat]
        );
        assert!(
            !tags
                .tags
                .iter()
                .find(|t| t.name == "minecraft:is_fire")
                .unwrap()
                .ids
                .contains(&heat)
        );
        // Another world performs registry loading again and refuses malformed definitions.
        assert!(
            SyncData::load(
                &root,
                &PackOverlay::new(&changed),
                &horizon_world::item_defaults::read(&root).unwrap(),
                &crate::crafting::ResolvedSources::default()
            )
            .is_err()
        );
        let fresh = SyncData::load(
            &root,
            &PackOverlay::NONE,
            &horizon_world::item_defaults::read(&root).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        )
        .unwrap();
        assert!(fresh.id("minecraft:damage_type", "demo:heat").is_none());
    }

    /// A content mod's enchantments (`data/<ns>/enchantment/`, in the resource
    /// root beside vanilla's) join the synchronized registry with their data,
    /// which no client knows; a world's pack still replaces one.
    #[test]
    fn mod_and_pack_enchantments_join_the_synchronized_registry() {
        let root = std::env::temp_dir().join(format!(
            "horizon-lan-mod-enchantments-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for (path, body) in [
            (
                "data/harvestmod/enchantment/scythe.json",
                r#"{"max_level":3}"#,
            ),
            (
                "data/harvestmod/enchantment/tools/sweep.json",
                r#"{"max_level":1}"#,
            ),
            ("data/harvestmod/recipe/x.json", r#"{}"#),
            ("data/harvestmod/enchantment/tools/broken.json", "{"),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        let mut found = vec![(
            ("minecraft".to_owned(), "mending".to_owned()),
            serde_json::json!({ "max_level": 1 }),
            false,
        )];
        let files = vec![(
            "enchantment/harvestmod:scythe".to_owned(),
            vec![br#"{"max_level":5}"#.to_vec()],
        )];
        let overlay = PackOverlay::new(&files);
        let mut refusals = Vec::new();
        mod_entries(&root, "enchantment", &mut found, &overlay, &mut refusals);
        pack_entries("enchantment", &overlay, &mut found, &mut refusals);
        assert!(
            matches!(&refusals[..], [error] if error.contains("tools/broken")),
            "{refusals:?}"
        );
        file_order(&mut found);
        let names: Vec<String> = found
            .iter()
            .map(|((ns, p), _, _)| format!("{ns}:{p}"))
            .collect();
        assert_eq!(
            names,
            [
                "minecraft:mending",
                "harvestmod:scythe",
                "harvestmod:tools/sweep"
            ]
        );
        assert!(!found[0].2, "vanilla's entry stays the known pack's");
        assert!(found[1].2 && found[2].2, "a mod's entries carry their data");
        assert_eq!(found[1].1["max_level"], 5, "a pack overrides a mod's entry");
        let mut sync = SyncData::empty();
        sync.registries.push((
            "minecraft:enchantment".into(),
            Entries {
                names: names.clone(),
                data: found
                    .iter()
                    .map(|(_, value, _)| json_to_nbt(value))
                    .collect(),
                from_pack: found.iter().map(|(_, _, packed)| *packed).collect(),
            },
        ));
        let packets = sync.registry_packets(true, &LevelShapes::VANILLA);
        assert_eq!(
            packets[0]
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            [
                "minecraft:mending",
                "harvestmod:scythe",
                "harvestmod:tools/sweep"
            ]
        );
        assert!(packets[0].entries[0].data.is_none());
        assert_eq!(
            packets[0].entries[1].data,
            Some(json_to_nbt(&serde_json::json!({"max_level": 5})))
        );
        assert!(packets[0].entries[2].data.is_some());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn world_packs_supply_dialog_entries_and_tags() {
        let vanilla = |p: &str| {
            (
                ("minecraft".to_owned(), p.to_owned()),
                serde_json::json!({ "type": "minecraft:dialog_list" }),
                false,
            )
        };
        let mut found = vec![vanilla("quick_actions"), vanilla("server_links")];
        let files = vec![
            (
                "dialog/test:menu".to_owned(),
                vec![br#"{"type":"minecraft:multi_action","title":"Menu"}"#.to_vec()],
            ),
            (
                "dialog/minecraft:quick_actions".to_owned(),
                vec![br#"{"type":"minecraft:dialog_list","title":"Quick"}"#.to_vec()],
            ),
            (
                "tags/minecraft:dialog/quick_actions".to_owned(),
                vec![br##"{"values":["test:menu","#minecraft:more"]}"##.to_vec()],
            ),
            (
                "tags/minecraft:dialog/more".to_owned(),
                vec![br#"{"values":["minecraft:server_links"]}"#.to_vec()],
            ),
        ];
        let overlay = PackOverlay::new(&files);
        let mut refusals = Vec::new();
        pack_entries("dialog", &overlay, &mut found, &mut refusals);
        assert!(refusals.is_empty(), "{refusals:?}");
        file_order(&mut found);
        let names: Vec<String> = found
            .iter()
            .map(|((ns, p), _, _)| format!("{ns}:{p}"))
            .collect();
        // Identifier order: by path, then namespace.
        assert_eq!(
            names,
            [
                "test:menu",
                "minecraft:quick_actions",
                "minecraft:server_links"
            ]
        );
        assert_eq!(found[1].1["title"], "Quick", "a pack overrides an entry");
        let dynamic = Dynamic {
            registries: HashMap::from([(
                "minecraft:dialog".to_owned(),
                names.iter().map(|n| (n.clone(), None)).collect(),
            )]),
            ..Default::default()
        };
        let tags = SyncData::load_tags(
            Path::new("a-resource-root-without-tags"),
            &Builtin::default(),
            &dynamic,
            &overlay,
        );
        let dialog = tags
            .registries
            .iter()
            .find(|r| r.registry == "minecraft:dialog")
            .expect("the dialog tags are sent");
        let quick = dialog
            .tags
            .iter()
            .find(|t| t.name == "minecraft:quick_actions")
            .unwrap();
        assert_eq!(
            quick.ids,
            [0, 2],
            "the pack's dialog, then the nested tag's"
        );
    }

    /// #7843: the server sends its tags as `TagLoader` merged them from the
    /// whole pack stack. A world pack that adds dirt to `climbable` and
    /// replaces `mineable/pickaxe` reaches the block tags sent, over the
    /// resource root's; a nested tag expands; a registry no pack has tag files
    /// for keeps what `load_tags` read.
    #[test]
    fn world_packs_tags_reach_every_synchronized_registry() {
        let root = std::env::temp_dir().join(format!("horizon-pack-tags-{}", std::process::id()));
        let block_tags = root.join("data/minecraft/tags/block");
        std::fs::create_dir_all(block_tags.join("mineable")).unwrap();
        std::fs::write(
            block_tags.join("climbable.json"),
            r#"{"values":["minecraft:ladder"]}"#,
        )
        .unwrap();
        std::fs::write(
            block_tags.join("mineable/pickaxe.json"),
            r#"{"values":["minecraft:stone"]}"#,
        )
        .unwrap();
        let names = |list: &[&str]| {
            horizon_protocol::registry::Ids::from_names(
                list.iter().map(|s| (*s).to_owned()).collect(),
            )
        };
        let builtin = Builtin {
            registries: HashMap::from([
                (
                    "minecraft:block".to_owned(),
                    names(&["minecraft:stone", "minecraft:dirt", "minecraft:ladder"]),
                ),
                ("minecraft:item".to_owned(), names(&["minecraft:stick"])),
            ]),
        };
        let dynamic = Dynamic::default();
        let item_dir = root.join("data/minecraft/tags/item");
        std::fs::create_dir_all(&item_dir).unwrap();
        std::fs::write(
            item_dir.join("sticks.json"),
            r#"{"values":["minecraft:stick"]}"#,
        )
        .unwrap();
        let initial = SyncData::load_tags(&root, &builtin, &dynamic, &PackOverlay::NONE);
        let files = vec![
            (
                "tags/minecraft:block/climbable".to_owned(),
                vec![br##"{"values":["minecraft:dirt","#test:more"]}"##.to_vec()],
            ),
            (
                "tags/test:block/more".to_owned(),
                vec![br#"{"values":["minecraft:stone"]}"#.to_vec()],
            ),
            (
                "tags/minecraft:block/mineable/pickaxe".to_owned(),
                vec![
                    br#"{"replace":true,"values":["minecraft:dirt"]}"#.to_vec(),
                    br#"{"neoforge:conditions":[{"type":"unsupported"}],"replace":true,"values":["minecraft:stone"]}"#.to_vec(),
                ],
            ),
        ];
        let overlay = PackOverlay::new(&files);
        let tags = SyncData::load_tags(&root, &builtin, &dynamic, &overlay);
        let _ = std::fs::remove_dir_all(&root);
        let sent = |registry: &str, tag: &str| -> Vec<i32> {
            tags.registries
                .iter()
                .find(|r| r.registry == registry)
                .and_then(|r| r.tags.iter().find(|t| t.name == tag))
                .map(|t| t.ids.clone())
                .unwrap_or_else(|| panic!("{registry} {tag} is sent"))
        };
        // The root's ladder, then the pack's dirt and its nested tag's stone.
        assert_eq!(sent("minecraft:block", "minecraft:climbable"), [2, 1, 0]);
        // Tag conditions are ignored: the final replace restores stone after dirt.
        assert_eq!(sent("minecraft:block", "minecraft:mineable/pickaxe"), [0]);
        assert_eq!(sent("minecraft:block", "test:more"), [0]);
        // No pack tags for items: the registry stays as it was read.
        let items = tags
            .registries
            .iter()
            .find(|r| r.registry == "minecraft:item")
            .unwrap();
        let original = initial
            .registries
            .iter()
            .find(|r| r.registry == "minecraft:item")
            .unwrap();
        assert_eq!(items.tags, original.tags);
        assert_eq!(sent("minecraft:item", "minecraft:sticks"), [0]);
        assert_eq!(
            tags.registries
                .iter()
                .filter(|r| r.registry == "minecraft:block")
                .count(),
            1,
            "one entry per registry"
        );
    }

    /// RegistrySynchronization.packRegistry: a client that knows the core
    /// pack gets the vanilla dialogs without data; a pack's dialog has it.
    #[test]
    fn known_pack_dialogs_are_sent_without_data() {
        let mut sync = SyncData::empty();
        sync.registries.push((
            "minecraft:dialog".to_owned(),
            Entries {
                names: vec!["minecraft:quick_actions".into(), "test:menu".into()],
                data: vec![json_to_nbt(&serde_json::json!({ "type": "minecraft:dialog_list" })); 2],
                from_pack: vec![false, true],
            },
        ));
        let data = |known_pack| -> Vec<bool> {
            sync.registry_packets(known_pack, &LevelShapes::VANILLA)[0]
                .entries
                .iter()
                .map(|e| e.data.is_some())
                .collect()
        };
        assert_eq!(data(true), [false, true]);
        assert_eq!(data(false), [true, true]);
    }

    /// RegistryDataLoader.SYNCHRONIZED_REGISTRIES holds `minecraft:enchantment`:
    /// a world pack's enchantment reaches the client with its data, and a stack
    /// carrying it keeps it.
    /// #20849: `RegistryDataLoader.SYNCHRONIZED_REGISTRIES` sends a world pack's
    /// wolf variant with its data, so a client draws the mobs that spawn with it.
    #[test]
    fn a_world_packs_wolf_variant_is_synchronized_with_its_data() {
        let root = std::env::temp_dir().join(format!("horizon-pack-wolf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data/minecraft/wolf_variant")).unwrap();
        std::fs::write(
            root.join("registries.json"),
            r#"{"minecraft:item":{"entries":{"minecraft:stick":{"protocol_id":0}}}}"#,
        )
        .unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let pale = r#"{"assets":{"wild":"minecraft:entity/wolf/wolf","tame":"minecraft:entity/wolf/wolf_tame","angry":"minecraft:entity/wolf/wolf_angry"},"spawn_conditions":[{"priority":0}]}"#;
        std::fs::write(root.join("data/minecraft/wolf_variant/pale.json"), pale).unwrap();
        let ghost = r#"{"assets":{"wild":"mypack:entity/wolf/ghost","tame":"mypack:entity/wolf/ghost_tame","angry":"mypack:entity/wolf/ghost_angry"},"spawn_conditions":[{"priority":100}]}"#;
        let files = vec![(
            "wolf_variant/mypack:ghost".to_owned(),
            vec![ghost.as_bytes().to_vec()],
        )];
        let loaded = SyncData::load(
            &root,
            &PackOverlay::new(&files),
            &horizon_world::item_defaults::read(&root).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        );
        let _ = std::fs::remove_dir_all(&root);
        let sync = loaded.unwrap();
        // By path: `ghost`, then `pale`.
        let ghost = sync.id("minecraft:wolf_variant", "mypack:ghost");
        let pale = sync.id("minecraft:wolf_variant", "minecraft:pale");
        assert_eq!((ghost, pale), (Some(0), Some(1)));
        let packets = sync.registry_packets(true, &LevelShapes::VANILLA);
        let sent = packets
            .iter()
            .find(|p| p.registry == "minecraft:wolf_variant")
            .expect("the wolf variants are sent");
        assert!(sent.entries[1].data.is_none(), "the game's own by name");
        assert!(sent.entries[0].data.is_some(), "the pack's with its data");
    }

    #[test]
    fn a_world_packs_enchantment_is_synchronized_and_kept_on_a_stack() {
        let root = std::env::temp_dir().join(format!("horizon-pack-ench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data/minecraft/enchantment")).unwrap();
        std::fs::write(
            root.join("registries.json"),
            r#"{"minecraft:item":{"entries":{"minecraft:iron_sword":{"protocol_id":0}}}}"#,
        )
        .unwrap();
        let json = r##"{"description":"x","supported_items":"#minecraft:enchantable/sword","weight":1,"max_level":1,"min_cost":{"base":1,"per_level_above_first":0},"max_cost":{"base":2,"per_level_above_first":0},"anvil_cost":1,"slots":["mainhand"]}"##;
        std::fs::write(root.join("data/minecraft/enchantment/sharpness.json"), json).unwrap();
        let files = vec![(
            "enchantment/test:vorpal".to_owned(),
            vec![json.as_bytes().to_vec()],
        )];
        // Item defaults are a separate input; this enchantment-only fixture has none.
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let loaded = SyncData::load(
            &root,
            &PackOverlay::new(&files),
            &horizon_world::item_defaults::read(&root).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        );
        let _ = std::fs::remove_dir_all(&root);
        let sync = loaded.unwrap();
        let vorpal = sync
            .id("minecraft:enchantment", "test:vorpal")
            .expect("the pack's enchantment has a network id");
        let sharpness = sync
            .id("minecraft:enchantment", "minecraft:sharpness")
            .unwrap();
        // The registry sorts by path: `sharpness`, then `vorpal`.
        assert_eq!((sharpness, vorpal), (0, 1));
        let packets = sync.registry_packets(true, &LevelShapes::VANILLA);
        let sent = packets
            .iter()
            .find(|p| p.registry == "minecraft:enchantment")
            .expect("the enchantment registry is sent");
        assert!(
            sent.entries[sharpness as usize].data.is_none(),
            "a known-pack entry is sent by name"
        );
        assert!(
            sent.entries[vorpal as usize].data.is_some(),
            "no client knows the pack's: its data is sent"
        );
        let mut sword = crate::items::ItemStack::new("minecraft:iron_sword", 1);
        sword
            .data_mut()
            .enchantments
            .push(("test:vorpal".into(), 1));
        let network =
            crate::lan::guest::stack_to_network(|_| 0, |r, n| sync.id(r, n), &Some(sword)).unwrap();
        assert_eq!(
            network.component(horizon_protocol::item::component::ENCHANTMENTS),
            Some(&horizon_protocol::item::Component::Enchantments(vec![(
                vorpal, 1
            )])),
        );
    }

    #[test]
    fn cached_dialog_nbt_keeps_the_existing_wire_payload() {
        let data = json_to_nbt(&serde_json::json!({"type":"minecraft:dialog_list"}));
        let mut sync = SyncData::empty();
        sync.registries.push((
            "minecraft:dialog".into(),
            Entries {
                names: vec!["minecraft:quick_actions".into()],
                data: vec![data],
                from_pack: vec![false],
            },
        ));
        let packets = sync.registry_packets(false, &LevelShapes::VANILLA);
        let data = packets[0].entries[0].data.as_ref().unwrap();
        let encoded =
            horizon_core::nbt::write_network(data, horizon_core::nbt::Limits::default()).unwrap();
        // Compound, string key/type, 21-byte value, compound end.
        let mut expected = vec![10, 8, 0, 4, b't', b'y', b'p', b'e', 0, 21];
        expected.extend_from_slice(b"minecraft:dialog_list");
        expected.push(0);
        assert_eq!(encoded, expected);
    }

    #[test]
    fn json_becomes_nbt() {
        let v: Value = serde_json::from_str(r#"{"a":1,"b":[true,2.5],"c":"x"}"#).unwrap();
        let t = json_to_nbt(&v);
        assert!(matches!(t.get("a"), Some(Tag::Int(1))));
        assert!(matches!(t.get("c"), Some(Tag::String(_))));
        assert!(matches!(t.get("b"), Some(Tag::List(l)) if l.len() == 2));
    }

    #[test]
    fn a_mods_dimension_type_is_the_overworlds_under_the_packs() {
        use horizon_world::worldgen::overrides::ModDimension;
        let overworld = serde_json::json!({
            "min_y":-64,"height":384,"ambient_light":0.0,
            "attributes":{"minecraft:visual/sky_color":"#78a7ff","minecraft:gameplay/fast_lava":false}
        });
        let mut entries = vec![(
            ("minecraft".to_owned(), "overworld".to_owned()),
            overworld,
            false,
        )];
        let dimension = |id: &str| {
            ModDimension {
                id: id.into(),
                stem: String::new(),
                dimension_type:
                    r#"{"min_y":-128,"height":448,"horizon":{"sky":{"hide_sun":true,"hide_moon":true,"hide_sunrise":true}},"attributes":{"minecraft:gameplay/fast_lava":true}}"#
                        .into(),
                sea_level: None,
            }
        };
        mod_dimension_types(
            &[dimension("test:pocket"), dimension("test:packed")],
            &mut entries,
        );
        let files = [(
            "dimension_type/test:packed".to_owned(),
            vec![br#"{"min_y":0,"height":64}"#.to_vec()],
        )];
        let mut refusals = Vec::new();
        pack_entries(
            "dimension_type",
            &PackOverlay::new(&files),
            &mut entries,
            &mut refusals,
        );
        assert!(refusals.is_empty(), "{refusals:?}");

        let entry = |path: &str| entries.iter().find(|((_, p), ..)| p == path).unwrap();
        let (_, pocket, sent) = entry("pocket");
        assert!(*sent, "no client knows a mod's type");
        assert_eq!(
            *pocket,
            serde_json::json!({
                "min_y":-128,"height":448,"ambient_light":0.0,
                "horizon":{"sky":{"hide_sun":true,"hide_moon":true,"hide_sunrise":true}},
                "attributes":{"minecraft:visual/sky_color":"#78a7ff","minecraft:gameplay/fast_lava":true}
            })
        );
        assert_eq!(
            entry("packed").1,
            serde_json::json!({"min_y":0,"height":64})
        );
        assert!(!entry("overworld").2);
    }

    #[test]
    fn a_held_time_levels_clock_is_sent() {
        use horizon_world::worldgen::overrides::ModDimension;
        let dimension = |id: &str, ty: &str| ModDimension {
            id: id.into(),
            stem: String::new(),
            dimension_type: ty.into(),
            sea_level: None,
        };
        let mut entries = vec![(
            ("minecraft".to_owned(), "overworld".to_owned()),
            Value::Object(Default::default()),
            false,
        )];
        mod_world_clocks(
            &[
                dimension(
                    "test:noon",
                    r#"{"horizon":{"fixed_time":6000},"default_clock":"test:noon"}"#,
                ),
                dimension("test:plain", r#"{"has_fixed_time":true}"#),
            ],
            &mut entries,
        );
        assert_eq!(entries.len(), 2);
        let (_, clock, sent) = entries.iter().find(|((_, p), ..)| p == "noon").unwrap();
        assert!(*sent, "no client knows a mod's clock");
        assert_eq!(*clock, Value::Object(Default::default()));
    }

    #[test]
    fn a_changed_dimension_type_is_sent_with_its_shape() {
        let vanilla: Value =
            serde_json::from_str(r#"{"min_y":-64,"height":384,"logical_height":384,"has_skylight":true,"ultrawarm":false}"#)
                .unwrap();
        let vanilla = json_to_nbt(&vanilla);
        let mut levels = LevelShapes::VANILLA;
        assert_eq!(
            changed_dimension_type("minecraft:overworld", &vanilla, &levels, None),
            None
        );
        levels.overworld = crate::chunk::LevelShape::new(-64, 2096, 2096, true, true).unwrap();
        let sent = changed_dimension_type("minecraft:overworld", &vanilla, &levels, None).unwrap();
        assert_eq!(
            (sent.get("min_y"), sent.get("height")),
            (Some(&Tag::Int(-64)), Some(&Tag::Int(2096)))
        );
        assert_eq!(sent.get("has_ceiling"), Some(&Tag::Byte(1)));
        assert_eq!(
            sent.get("ultrawarm"),
            Some(&Tag::Byte(0)),
            "the rest of the type is kept"
        );
        assert_eq!(
            changed_dimension_type("minecraft:the_nether", &vanilla, &levels, None),
            None
        );
        assert_eq!(
            changed_dimension_type("minecraft:overworld_caves", &vanilla, &levels, None),
            None
        );
    }

    /// Runtime levels use existing dimension types. Neither a retained login snapshot nor
    /// the next login after a close and reopen should send the level as a new type.
    #[test]
    fn reopening_a_level_keeps_dimension_registry_packets_in_type_order() {
        use crate::chunk::{ExtraLevel, LevelShape};

        let mut sync = SyncData::empty();
        let small = json_to_nbt(&serde_json::json!({"height": 256}));
        let caves = json_to_nbt(&serde_json::json!({"height": 384}));
        sync.registries.push((
            "minecraft:dimension_type".into(),
            Entries {
                names: vec!["test:small".into(), "minecraft:overworld_caves".into()],
                data: vec![small.clone(), caves.clone()],
                from_pack: vec![true, false],
            },
        ));
        let mut levels = LevelShapes::VANILLA;
        levels.push_extra(ExtraLevel {
            id: "test:arena",
            dimension_type: "test:small",
            shape: LevelShape::END,
        });
        let login = levels.clone();
        levels.remove_extra("test:arena");
        levels.push_extra(ExtraLevel {
            id: "test:arena",
            dimension_type: "minecraft:overworld_caves",
            shape: LevelShape::OVERWORLD.with_ceiling(true),
        });
        assert_eq!(login.dimension_type("test:arena"), "test:small");
        assert_eq!(
            levels.dimension_type("test:arena"),
            "minecraft:overworld_caves"
        );
        for snapshot in [&login, &levels] {
            for known_pack in [true, false] {
                let packets = sync.registry_packets(known_pack, snapshot);
                let entries = &packets[0].entries;
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].id, "test:small");
                assert_eq!(entries[0].data.as_ref(), Some(&small));
                assert_eq!(entries[1].id, "minecraft:overworld_caves");
                assert_eq!(entries[1].data.as_ref(), (!known_pack).then_some(&caves));
            }
        }
    }

    /// A built-in level whose stem writes its type out: the client gets that type's attributes under
    /// the level's name.
    #[test]
    fn a_built_in_levels_written_out_type_is_sent() {
        let json = |height: f32| serde_json::json!({"attributes": {"minecraft:visual/cloud_height": height}});
        let vanilla = json_to_nbt(&json(192.33));
        let sent = |own: &Value| {
            changed_dimension_type(
                "minecraft:overworld",
                &vanilla,
                &LevelShapes::VANILLA,
                Some(own),
            )
        };
        assert_eq!(sent(&json(192.33)), None, "the type every client has");
        let sent = sent(&json(480.0)).unwrap();
        assert_eq!(
            sent.get("attributes"),
            json_to_nbt(&json(480.0)).get("attributes")
        );
        assert_eq!(sent.get("min_y"), Some(&Tag::Int(-64)));
    }

    #[test]
    fn an_empty_dispense_override_is_sent_even_to_clients_with_the_core_pack() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("registries.json"), "{}").unwrap();
        std::fs::write(root.path().join("items.json"), "{}").unwrap();
        let dir = root.path().join("data/minecraft/dispense_behavior");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dropper.json"), r#"[{"type":"drop_item"}]"#).unwrap();
        let files = [(
            "dispense_behavior/minecraft:dropper".to_owned(),
            vec![b"[]".to_vec()],
        )];
        let sync = SyncData::load(
            root.path(),
            &PackOverlay::new(&files),
            &horizon_world::item_defaults::read(root.path()).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        )
        .unwrap();
        let packet = sync
            .registry_packets(true, &LevelShapes::VANILLA)
            .into_iter()
            .find(|p| p.registry == "minecraft:dispense_behavior")
            .unwrap();
        assert_eq!(packet.entries.len(), 1);
        assert_eq!(packet.entries[0].id, "minecraft:dropper");
        assert_eq!(packet.entries[0].data, Some(Tag::List(Vec::new())));
    }

    #[test]
    fn world_packs_sync_painting_variant_instrument_and_banner_pattern() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("registries.json"), "{}").unwrap();
        std::fs::write(root.path().join("items.json"), "{}").unwrap();
        for (rel, body) in [
            (
                "data/minecraft/painting_variant/kebab.json",
                r#"{"asset_id":"minecraft:kebab","width":1,"height":1}"#,
            ),
            (
                "data/minecraft/instrument/ponder_goat_horn.json",
                r#"{"sound_event":"minecraft:item.goat_horn.sound.0","use_duration":7.0,"range":256.0,"description":{"translate":"instrument.minecraft.ponder_goat_horn"}}"#,
            ),
            (
                "data/minecraft/banner_pattern/base.json",
                r#"{"asset_id":"minecraft:base","translation_key":"block.minecraft.banner.base"}"#,
            ),
        ] {
            let path = root.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        let files = vec![
            (
                "painting_variant/test:mural".to_owned(),
                vec![
                    br#"{"asset_id":"test:mural","width":2,"height":3,"title":"Mural"}"#.to_vec(),
                ],
            ),
            (
                "instrument/test:war_horn".to_owned(),
                vec![
                    br#"{"sound_event":{"sound_id":"test:horn.blast","range":32.0},"use_duration":5.0,"range":128.0,"description":"War Horn"}"#.to_vec(),
                ],
            ),
            (
                "banner_pattern/test:emblem".to_owned(),
                vec![
                    br#"{"asset_id":"test:emblem","translation_key":"block.test.banner.emblem"}"#
                        .to_vec(),
                ],
            ),
        ];
        let sync = SyncData::load(
            root.path(),
            &PackOverlay::new(&files),
            &horizon_world::item_defaults::read(root.path()).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        )
        .unwrap();
        let packets = sync.registry_packets(true, &LevelShapes::VANILLA);
        for (registry, vanilla_id, pack_id) in [
            (
                "minecraft:painting_variant",
                "minecraft:kebab",
                "test:mural",
            ),
            (
                "minecraft:instrument",
                "minecraft:ponder_goat_horn",
                "test:war_horn",
            ),
            ("minecraft:banner_pattern", "minecraft:base", "test:emblem"),
        ] {
            let vanilla_idx = sync.id(registry, vanilla_id).unwrap() as usize;
            let pack_idx = sync.id(registry, pack_id).unwrap() as usize;
            let packet = packets
                .iter()
                .find(|p| p.registry == registry)
                .unwrap_or_else(|| panic!("missing registry packet {registry}"));
            assert!(
                packet.entries[vanilla_idx].data.is_none(),
                "{registry}: known vanilla entry stays data-less"
            );
            assert!(
                packet.entries[pack_idx].data.is_some(),
                "{registry}: world pack entry sends its data"
            );
        }
    }

    #[test]
    fn pack_chat_types_bind_in_file_order_and_override_known_entries() {
        use crate::datapack::{DataPack, DataStore};
        use crate::resource_source::ResourceSource;
        use horizon_protocol::packets::play::ChatTypeHolder;

        let root = tempfile::tempdir().unwrap();
        let pack = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("registries.json"), "{}").unwrap();
        std::fs::write(root.path().join("items.json"), "{}").unwrap();
        for (dir, id, key) in [
            (root.path(), "minecraft/chat_type/chat", "chat.type.text"),
            (
                root.path(),
                "minecraft/chat_type/say_command",
                "chat.type.announcement",
            ),
            (pack.path(), "test/chat_type/nested/custom", "pack.custom"),
            (pack.path(), "minecraft/chat_type/say_command", "pack.say"),
        ] {
            let path = dir.join(format!("data/{id}.json"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let definition = serde_json::json!({
                "chat": {"translation_key": key, "parameters": ["content", "target", "sender"],
                    "style": {"text": "PREFIX", "extra": ["suffix"], "color": "gold"}},
                "narration": {"translation_key": "pack.narrate", "parameters": [],
                    "style": {"text": "not spoken", "color": "#ffffff"}}
            });
            std::fs::write(path, definition.to_string()).unwrap();
        }
        let pack = DataPack::from_source(
            "file/chat".into(),
            ResourceSource::directory(pack.path().to_owned()),
        );
        let files: Vec<_> = DataStore::load(&[&pack]).files.into_iter().collect();
        let sync = SyncData::load(
            root.path(),
            &PackOverlay::new(&files),
            &horizon_world::item_defaults::read(root.path()).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        )
        .unwrap();
        let packets = sync.registry_packets(true, &LevelShapes::VANILLA);
        let entries = &packets
            .iter()
            .find(|p| p.registry == "minecraft:chat_type")
            .unwrap()
            .entries;
        assert_eq!(entries[0].id, "minecraft:chat");
        assert!(entries[0].data.is_none());
        for (index, id, key) in [
            (1, "test:nested/custom", "pack.custom"),
            (2, "minecraft:say_command", "pack.say"),
        ] {
            assert_eq!(entries[index].id, id);
            let wire = entries[index].data.as_ref().unwrap();
            assert_eq!(
                wire.get("chat").unwrap().get("translation_key"),
                Some(&Tag::String(key.into()))
            );
            for field in ["chat", "narration"] {
                let style = wire.get(field).unwrap().get("style").unwrap();
                assert!(style.get("text").is_none() && style.get("extra").is_none());
                assert!(style.get("color").is_some());
            }
            let bound = ChatTypeBound {
                chat_type: ChatTypeHolder::Registry(sync.id("minecraft:chat_type", id).unwrap()),
                name: Tag::String("Alice".into()),
                target: Some(Tag::String("Red".into())),
            };
            let line = sync.pack_chat(&bound, || "hi".into()).unwrap();
            let component = line.component_view();
            assert_eq!(component["translate"], key);
            assert_eq!(component["color"], "gold");
            assert!(component.get("text").is_none() && component.get("extra").is_none());
            assert_eq!(
                component["with"],
                serde_json::json!([{"text":"hi"}, {"text":"Red"}, {"text":"Alice"}])
            );
        }
    }

    #[test]
    fn damage_types_are_sent_unless_their_load_conditions_refuse_them() {
        let root = tempfile::tempdir().unwrap();
        for (path, text) in [
            ("registries.json", "{}"),
            ("items.json", "{}"),
            (
                "data/minecraft/damage_type/plain.json",
                r#"{"message_id":"plain","scaling":"never","exhaustion":0.1}"#,
            ),
        ] {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        std::fs::create_dir_all(root.path().join("data/minecraft/recipe")).unwrap();
        let conditional = |name: &str, conditions: &str| {
            let file =
                format!(r#"{{"message_id":"m","scaling":"never","exhaustion":0,{conditions}}}"#);
            (format!("damage_type/test:{name}"), vec![file.into_bytes()])
        };
        let files = [
            conditional(
                "allowed",
                r#""neoforge:conditions":[{"type":"neoforge:true"}]"#,
            ),
            conditional(
                "refused",
                r#""neoforge:conditions":[{"type":"neoforge:false"}]"#,
            ),
            conditional(
                "refused_by_fabric",
                r#""fabric:load_conditions":[{"condition":"fabric:all_mods_loaded","values":["absent"]}]"#,
            ),
        ];
        let sync = SyncData::load(
            root.path(),
            &PackOverlay::new(&files),
            &horizon_world::item_defaults::read(root.path()).unwrap(),
            &crate::crafting::ResolvedSources::default(),
        )
        .unwrap();
        let sent = [
            "minecraft:plain",
            "test:allowed",
            "test:refused",
            "test:refused_by_fabric",
        ]
        .map(|name| sync.id("minecraft:damage_type", name).is_some());
        assert_eq!(sent, [true, true, false, false]);
    }

    #[test]
    fn broken_pack_registry_files_return_grouped_refusals() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("registries.json"), "{}").unwrap();
        std::fs::write(root.path().join("items.json"), "{}").unwrap();
        for path in [
            "minecraft/instrument/unreadable",
            "custom/enchantment/bad_mod",
        ] {
            let file = root.path().join(format!("data/{path}.json"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{").unwrap();
        }
        std::fs::create_dir_all(root.path().join("data/minecraft/recipe")).unwrap();
        let files = vec![
            ("recipe/test:unknown_item".to_owned(), vec![br#"{"type":"minecraft:crafting_shapeless","ingredients":["test:not_an_item"],"result":"stick"}"#.to_vec()]),
            (
                "painting_variant/test:bad_json".to_owned(),
                vec![b"{".to_vec()],
            ),
            (
                "painting_variant/test:bad_size".to_owned(),
                vec![br#"{"asset_id":"test:bad_size","width":0,"height":1}"#.to_vec()],
            ),
            (
                "instrument/test:no_desc".to_owned(),
                vec![
                    br#"{"sound_event":"minecraft:item.goat_horn.sound.0","use_duration":7.0,"range":256.0}"#.to_vec(),
                ],
            ),
            (
                "damage_type/test:bad_damage".to_owned(),
                vec![b"{".to_vec()],
            ),
            (
                "banner_pattern/test:no_key".to_owned(),
                vec![br#"{"asset_id":"test:no_key"}"#.to_vec()],
            ),
            (
                "chat_type/test:bad_parameter".to_owned(),
                vec![br#"{"chat":{"translation_key":"t","parameters":["sender"]},"narration":{"translation_key":"n","parameters":["unknown"]}}"#.to_vec()],
            ),
            (
                "chat_type/test:no_narration".to_owned(),
                vec![br#"{"chat":{"translation_key":"t","parameters":[]}}"#.to_vec()],
            ),
            (
                "chat_type/test:bad_color".to_owned(),
                vec![br#"{"chat":{"translation_key":"t","parameters":[],"style":{"color":"not_a_color"}},"narration":{"translation_key":"n","parameters":[]}}"#.to_vec()],
            ),
            (
                "chat_type/test:overflow".to_owned(),
                vec![br##"{"chat":{"translation_key":"t","parameters":[]},"narration":{"translation_key":"n","parameters":[],"style":{"color":"#1000000"}}}"##.to_vec()],
            ),
        ];
        let overlay = PackOverlay::new(&files);
        let sources = crate::crafting::ResolvedSources::load(
            root.path(),
            &overlay,
            &crate::test_resources::server_load(),
        )
        .unwrap();
        let err = SyncData::load(
            root.path(),
            &overlay,
            &horizon_world::item_defaults::read(root.path()).unwrap(),
            &sources,
        )
        .err()
        .expect("broken pack registry definitions must be refused");
        for expected in [
            "unknown_item.json",
            "test:not_an_item",
            "unreadable",
            "bad_mod",
            "painting_variant test:bad_json",
            "painting_variant test:bad_size",
            "damage type test:bad_damage",
            "instrument test:no_desc",
            "banner_pattern test:no_key",
            "chat_type test:bad_parameter",
            "chat_type test:no_narration",
            "chat_type test:bad_color: invalid chat style color",
            "chat_type test:overflow: invalid narration style color",
        ] {
            assert!(
                err.contains(expected),
                "grouped refusal should mention {expected}; got:\n{err}"
            );
        }
    }

    #[test]
    fn pack_validators_follow_vanilla_codec_bounds() {
        // Accepted by vanilla's codecs (`PaintingVariant`, `Instrument`,
        // `SoundEvent`, `BannerPattern` DIRECT_CODECs in 26.3).
        for (dir, body) in [
            (
                "painting_variant",
                r#"{"asset_id":"test:p","width":2.0,"height":16}"#,
            ),
            (
                "instrument",
                r#"{"sound_event":{"sound_id":"test:horn","range":0},"use_duration":0.0,"range":1.0,"durability_damage":0,"description":"Horn"}"#,
            ),
            (
                "instrument",
                r#"{"sound_event":{"sound_id":"test:horn","range":-2.5},"use_duration":0,"range":1,"description":["Horn"]}"#,
            ),
            (
                "banner_pattern",
                r#"{"asset_id":"test:b","translation_key":""}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":["sender","content"],"style":{"color":"gold","shadow_color":-16777216,"bold":true,"italic":false,"underlined":true,"strikethrough":false,"obfuscated":false,"insertion":"hi","font":"minecraft:default","click_event":{"action":"suggest_command","command":"/say hi"},"hover_event":{"action":"show_text","value":"tip"}}},"narration":{"translation_key":"n","parameters":[],"style":{"shadow_color":[1.0,0.5,0.25,1.0],"click_event":{"action":"open_url","url":"https://example.com"},"hover_event":{"action":"show_entity","id":"minecraft:pig","uuid":[1,2,3,4]}}}}"#,
            ),
        ] {
            let mut value: Value = serde_json::from_str(body).unwrap();
            assert!(
                validate_pack_entry(dir, &mut value).is_ok(),
                "{dir} should accept vanilla-valid {body}"
            );
        }
        // Refused by vanilla's codecs.
        for (dir, body) in [
            (
                "painting_variant",
                r#"{"asset_id":"test:p","width":2.5,"height":1}"#,
            ),
            (
                "instrument",
                r#"{"sound_event":"test:horn","use_duration":-1.0,"range":1.0,"description":"Horn"}"#,
            ),
            (
                "instrument",
                r#"{"sound_event":"test:horn","use_duration":1.0,"range":0.0,"description":"Horn"}"#,
            ),
            (
                "instrument",
                r#"{"sound_event":"test:horn","use_duration":1.0,"range":1.0,"durability_damage":-1,"description":"Horn"}"#,
            ),
            (
                "instrument",
                r#"{"sound_event":"test:horn","use_duration":1.0,"range":1.0,"description":[]}"#,
            ),
            (
                "instrument",
                r#"{"sound_event":"test:horn","use_duration":1.0,"range":1.0,"description":{}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"bold":"yes"}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"shadow_color":"red"}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"shadow_color":[1.0,0.0,0.0]}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"insertion":123}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"font":"NOT A VALID ID"}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"click_event":{"action":"open_file","path":"/etc/passwd"}}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"click_event":{"action":"open_url","url":"javascript:alert(1)"}}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"click_event":{"action":"change_page","page":0}}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"hover_event":{"action":"show_text","value":123}}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"hover_event":{"action":"show_entity","id":"minecraft:pig","uuid":"not-a-uuid"}}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
            (
                "chat_type",
                r#"{"chat":{"translation_key":"t","parameters":[],"style":{"hover_event":{"action":"show_item","id":"minecraft:air"}}},"narration":{"translation_key":"n","parameters":[]}}"#,
            ),
        ] {
            let mut value: Value = serde_json::from_str(body).unwrap();
            assert!(
                validate_pack_entry(dir, &mut value).is_err(),
                "{dir} should refuse vanilla-invalid {body}"
            );
        }
    }

    #[test]
    fn condition_disabled_pack_override_removes_lower_entry_without_refusal() {
        // A broken definition whose load conditions disable it: no refusal,
        // and the root entry it overrides does not resurface.
        let mut entries = vec![(
            ("minecraft".to_owned(), "kebab".to_owned()),
            serde_json::json!({"asset_id": "minecraft:kebab", "width": 1, "height": 1}),
            false,
        )];
        let files = vec![(
            "painting_variant/minecraft:kebab".to_owned(),
            vec![
                br#"{"asset_id":"minecraft:kebab","width":0,"height":1,"neoforge:conditions":[{"type":"neoforge:false"}]}"#
                    .to_vec(),
            ],
        )];
        let mut refusals = Vec::new();
        pack_entries(
            "painting_variant",
            &PackOverlay::new(&files),
            &mut entries,
            &mut refusals,
        );
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(entries.is_empty(), "{entries:?}");
    }
}

#[cfg(test)]
mod component_tests {
    use super::*;
    use horizon_core::nbt::{Limits, read_network, write_network};

    /// `/give`'s reply: a count, then components. On the wire each element is wrapped
    /// once, and read back (ListTag.addAndUnwrap) it is the number again.
    #[test]
    fn mixed_translation_arguments_are_wrapped_once() {
        let json = serde_json::json!({
            "translate": "commands.give.success.single",
            "with": [1, {"text": "Raw Iron"}, {"text": "Tester"}],
        });
        let tag = component_nbt(&json);
        let Some(Tag::List(args)) = tag.get("with") else {
            panic!("no arguments: {tag:?}");
        };
        assert_eq!(args[0], Tag::Int(1));
        // Read back as ListTag.addAndUnwrap does: a wrapper wrapped twice stays a compound.
        let bytes = write_network(&tag, Limits::default()).unwrap();
        assert_eq!(read_network(&bytes, Limits::default()).unwrap().0, tag);
    }
}

#[path = "data_condition_filter.rs"]
mod condition_filter;
#[path = "data_holder_sets.rs"]
mod holder_sets;
