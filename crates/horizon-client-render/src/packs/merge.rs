/// Files vanilla loads from every pack in turn (`getResourceStack`) rather
/// than from the top pack only.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Merge {
    /// `ClientLanguage.appendFrom`: later packs override keys.
    Lang,
    Deprecated,
    /// `SoundManager.Preparations.handleRegistration`: sounds add up unless
    /// an event says `replace`.
    Sounds,
    /// `FontManager.loadResourceStack`: the top pack's providers come first.
    Font,
    /// `SpriteSourceList.load`: sources from the bottom pack up.
    Atlas,
    /// `BlockStateModelLoader.loadBlockStateDefinitionStack`: every pack's
    /// definition binds on its own, and a higher one replaces only the states
    /// it binds. Kept as its layers ([`BLOCKSTATE_LAYERS`]) for the catalog.
    BlockStates,
}
/// The key of a stacked blockstate file: its definitions, bottom first, each
/// as the pack wrote it.
pub const BLOCKSTATE_LAYERS: &str = "horizon:layers";
/// Whether the packs merger stacks this file's every layer (atlases, lang,
/// sounds, blockstates) instead of letting the topmost one win.
pub fn merge_stacks(name: &str) -> bool {
    merge_kind(name).is_some()
}

fn merge_kind(name: &str) -> Option<Merge> {
    let (_, rest) = name.strip_prefix("assets/")?.split_once('/')?;
    if name == "assets/minecraft/lang/deprecated.json" {
        return Some(Merge::Deprecated);
    }
    if rest == "sounds.json" {
        return Some(Merge::Sounds);
    }
    let dir = rest.strip_suffix(".json")?.split_once('/')?.0;
    match dir {
        "lang" => Some(Merge::Lang),
        "font" => Some(Merge::Font),
        "atlases" => Some(Merge::Atlas),
        "blockstates" => Some(Merge::BlockStates),
        _ => None,
    }
}
/// One file with the effect of loading `layers` (bottom first) as vanilla
/// does. Layers that do not parse are skipped, as vanilla logs and skips them.
fn merge(kind: Merge, layers: &[Vec<u8>]) -> Option<Vec<u8>> {
    if kind == Merge::Lang {
        return horizon_client_core::lang::merge_lang_file(layers);
    }
    use serde_json::{Map, Value};
    let mut parsed: Vec<Map<String, Value>> = layers
        .iter()
        // SoundManager skips a sounds.json Gson rejects, whole.
        .filter(|b| kind != Merge::Sounds || crate::sound_events::is_valid_file(b))
        .filter_map(|b| match serde_json::from_slice(b) {
            Ok(Value::Object(m)) => Some(m),
            _ => None,
        })
        .collect();
    let list = |key: &str, layers: &mut dyn Iterator<Item = &Map<String, Value>>| {
        let items: Vec<Value> = layers
            .filter_map(|l| l.get(key).and_then(Value::as_array))
            .flatten()
            .cloned()
            .collect();
        Value::Object(Map::from_iter([(key.to_owned(), Value::Array(items))]))
    };
    let out = match kind {
        Merge::Lang => unreachable!("handled above"),
        Merge::Deprecated => Value::Object(parsed.into_iter().flatten().collect()),
        Merge::Sounds => {
            let mut events = Map::new();
            for (event, def) in parsed.into_iter().flatten() {
                if !events.contains_key(&event)
                    || crate::sound_events::json_bool(&def["replace"], false)
                {
                    let mut fresh = Map::new();
                    if let Some(subtitle) = def.get("subtitle") {
                        fresh.insert("subtitle".into(), subtitle.clone());
                    }
                    fresh.insert("sounds".into(), Value::Array(Vec::new()));
                    events.insert(event.clone(), Value::Object(fresh));
                }
                if let (Some(Value::Array(sounds)), Some(Value::Array(more))) = (
                    events.get_mut(&event).and_then(|e| e.get_mut("sounds")),
                    def.get("sounds"),
                ) {
                    sounds.extend(more.iter().cloned());
                }
            }
            Value::Object(events)
        }
        // A pack's file with a provider vanilla refuses is dropped whole; the
        // other packs' files still load.
        Merge::Font => list(
            "providers",
            &mut parsed.iter().rev().filter(|l| {
                let error =
                    crate::font::font_file_error(l.get("providers").unwrap_or(&Value::Null));
                if let Some(error) = &error {
                    log::error!("a pack's font file skipped: {error}");
                }
                error.is_none()
            }),
        ),
        // SpriteSourceList: the bottom file whole, each layer's sources
        // appended to its own, from the bottom up. A layer the codec refuses
        // (sources not a list, a malformed source or one of a type nobody
        // registered) is skipped, as vanilla logs and skips that pack's file;
        // the other packs' sources stay. When every pack's file is refused
        // (an atlas only mods define, such as 1.21's mob_effects), the list is
        // empty rather than the top file as it was, which would fail whole.
        Merge::Atlas => {
            let mut layers = parsed.into_iter().filter(|l| {
                let error = crate::atlas_sources::decode_file(l).err();
                if let Some(error) = &error {
                    log::error!("a pack's atlas file skipped: {error}");
                }
                error.is_none()
            });
            let mut doc = layers.next().unwrap_or_default();
            let added = layers
                .filter_map(|l| l.get("sources").and_then(Value::as_array).cloned())
                .flatten()
                .collect();
            atlas_append(&mut doc, added)?;
            Value::Object(doc)
        }
        // One definition is the file as it is.
        Merge::BlockStates if parsed.len() < 2 => Value::Object(parsed.pop()?),
        Merge::BlockStates => Value::Object(Map::from_iter([(
            BLOCKSTATE_LAYERS.to_owned(),
            Value::Array(parsed.into_iter().map(Value::Object).collect()),
        )])),
    };
    serde_json::to_vec(&out).ok()
}
/// `SpriteSourceList.load` on one document: it keeps its own fields, and
/// `sources` gains `added` after its own entries. None when `sources` is
/// not a list.
fn atlas_append(
    doc: &mut serde_json::Map<String, serde_json::Value>,
    added: Vec<serde_json::Value>,
) -> Option<()> {
    let sources = doc
        .entry("sources".to_owned())
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    sources.as_array_mut()?.extend(added);
    Some(())
}
/// The atlas file `base` (vanilla's own) plus `added` sources make, as a
/// stack of them loads: the base document whole with the added sources
/// after its own. `what` names the file in errors.
pub fn append_atlas_sources(
    base: Option<&str>,
    added: &[serde_json::Value],
    what: &str,
) -> Result<Vec<u8>, String> {
    let mut doc: serde_json::Map<String, serde_json::Value> = match base {
        Some(text) => serde_json::from_str(text).map_err(|e| format!("{what}: {e}"))?,
        None => serde_json::Map::new(),
    };
    atlas_append(&mut doc, added.to_vec()).ok_or_else(|| format!("{what}: no sources"))?;
    serde_json::to_vec(&doc).map_err(|e| format!("{what}: {e}"))
}
