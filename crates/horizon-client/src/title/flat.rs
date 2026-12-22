//! CreateFlatWorldScreen and PresetFlatWorldScreen: the Superflat layer list,
//! the preset chooser and the settings they hand back to Create New World.
use super::{Button, Title};
use crate::{
    hud::{HudAtlas, HudBatch, rgba},
    item_render::{self, ItemRenderState, ItemRenderer, NoHost},
    items::ItemStack,
    lang,
    text::{Text, format_translation},
    ui,
};
use horizon_assets::item_model::{DisplayContext, ItemEnv};
use horizon_core::nbt::Tag;
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

/// DimensionType.Y_SIZE: the most blocks a flat generator takes.
const Y_SIZE: i32 = 4064;
/// The list's row width (ObjectSelectionList.getRowWidth).
const ROW_WIDTH: f32 = 220.0;
/// The header row above the layers.
const HEADER: f32 = 14.0;
/// A layer or preset row.
const LAYER_ROW: f32 = 20.0;
const PRESET_ROW: f32 = 24.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatLayer {
    /// A block id such as `minecraft:dirt`.
    pub block: String,
    /// How many blocks tall this layer is (0..=4064).
    pub height: i32,
}

/// FlatLevelGeneratorSettings: the layers (bottom to top), the biome and the
/// decorations CreateFlatWorldScreen edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatSettings {
    pub biome: String,
    pub features: bool,
    pub lakes: bool,
    pub layers: Vec<FlatLayer>,
    /// None uses every structure set; an empty list disables all of them.
    pub structure_overrides: Option<Vec<String>>,
}
impl Default for FlatSettings {
    fn default() -> Self {
        // worldgen/world_preset/flat.json's overworld.
        Self {
            biome: "minecraft:plains".into(),
            features: false,
            lakes: false,
            layers: vec![
                FlatLayer {
                    block: "minecraft:bedrock".into(),
                    height: 1,
                },
                FlatLayer {
                    block: "minecraft:dirt".into(),
                    height: 2,
                },
                FlatLayer {
                    block: "minecraft:grass_block".into(),
                    height: 1,
                },
            ],
            structure_overrides: Some(vec![
                "minecraft:strongholds".into(),
                "minecraft:villages".into(),
            ]),
        }
    }
}
impl FlatSettings {
    /// A saved world's flat generator settings, for Re-Create.
    pub fn from_world(dir: &Path) -> Option<Self> {
        let settings = crate::save::world_gen_settings(dir)?;
        let generator = settings
            .get("dimensions")?
            .get("minecraft:overworld")?
            .get("generator")?;
        if crate::save::text(generator.get("type"))?.trim_start_matches("minecraft:") != "flat" {
            return None;
        }
        Self::from_tag(generator.get("settings")?)
    }
    pub fn from_tag(tag: &Tag) -> Option<Self> {
        let Some(Tag::List(list)) = tag.get("layers") else {
            return None;
        };
        let layers: Vec<FlatLayer> = list
            .iter()
            .filter_map(|layer| {
                Some(FlatLayer {
                    block: crate::save::text(layer.get("block"))?,
                    height: crate::save::number(layer.get("height"))?.clamp(0, Y_SIZE as i64)
                        as i32,
                })
            })
            .collect();
        // `layers: []` is a valid void flat world; a list whose entries all
        // fail to parse is not.
        if layers.is_empty() && !list.is_empty() {
            return None;
        }
        let flag = |key: &str, default: bool| {
            crate::save::number(tag.get(key)).map_or(default, |value| value != 0)
        };
        let structure_overrides = tag.get("structure_overrides").map(|value| match value {
            Tag::String(text) => vec![text.to_string_lossy()],
            Tag::List(list) => list
                .iter()
                .filter_map(|value| crate::save::text(Some(value)))
                .collect(),
            _ => Vec::new(),
        });
        Some(Self {
            biome: crate::save::text(tag.get("biome")).unwrap_or_else(|| "minecraft:plains".into()),
            features: flag("features", false),
            lakes: flag("lakes", false),
            layers,
            structure_overrides,
        })
    }
    /// FlatLevelGeneratorSettings.CODEC, as world_gen_settings stores it.
    pub fn to_tag(&self) -> Tag {
        let string = |text: &str| Tag::String(text.into());
        let fields = [
            ("biome", string(&self.biome)),
            ("features", Tag::Byte(i8::from(self.features))),
            ("lakes", Tag::Byte(i8::from(self.lakes))),
            (
                "layers",
                Tag::List(
                    self.layers
                        .iter()
                        .map(|layer| {
                            Tag::compound([
                                ("block", string(&layer.block)),
                                ("height", Tag::Int(layer.height)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ];
        Tag::compound(
            fields
                .into_iter()
                .chain(self.structure_overrides.as_ref().map(|ids| {
                    (
                        "structure_overrides",
                        Tag::List(ids.iter().map(|id| string(id)).collect()),
                    )
                })),
        )
    }
    /// `CreateFlatWorldScreen.save`: the text the preset screen shows.
    pub fn to_share(&self) -> String {
        let layers = self
            .layers
            .iter()
            .map(|layer| {
                if layer.height == 1 {
                    layer.block.clone()
                } else {
                    format!("{}*{}", layer.height, layer.block)
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("{layers};{}", self.biome)
    }
    /// `PresetFlatWorldScreen.fromString`: `layers;biome`, keeping the
    /// decorations the screen was opened with. `None` for a malformed list,
    /// as vanilla falls back to `FlatLevelGeneratorSettings.getDefault`.
    /// Nothing is trimmed: a space or an empty entry voids the whole list.
    pub fn parse(
        text: &str,
        blocks: &BTreeSet<String>,
        biomes: &BTreeSet<String>,
        base: &Self,
    ) -> Option<Self> {
        // Splitter.on(';'): the first part is the layers, the second the biome.
        let mut parts = text.split(';');
        let layers = parse_layers(blocks, parts.next()?);
        if layers.is_empty() {
            return None;
        }
        // `Identifier.tryParse`, then the biome registry; plains otherwise.
        // An empty registry (it failed to load) contains no biome, so the
        // biome is plains, as vanilla's empty registry get finds nothing.
        let biome = parts
            .next()
            .and_then(horizon_client_core::identifier::parse_identifier)
            .filter(|id| !id.ends_with(':') && biomes.contains(id))
            .unwrap_or_else(|| "minecraft:plains".into());
        Some(Self {
            biome,
            layers,
            ..base.clone()
        })
    }
}
/// `PresetFlatWorldScreen.getLayersInfoFromString`: one bad entry voids the
/// list; a zero-height layer is kept, and layers past `Y_SIZE` are dropped
/// (but still checked).
fn parse_layers(blocks: &BTreeSet<String>, text: &str) -> Vec<FlatLayer> {
    // String.split(","): trailing empty entries go, inner ones stay.
    let mut depths: Vec<&str> = text.split(',').collect();
    while depths.last() == Some(&"") {
        depths.pop();
    }
    let mut layers = Vec::new();
    let mut first_free = 0;
    for depth in depths {
        let Some(layer) = parse_layer(blocks, depth, first_free) else {
            return Vec::new();
        };
        let max_height = Y_SIZE - first_free;
        if max_height > 0 {
            first_free += layer.height;
            layers.push(layer);
        }
    }
    layers
}
/// `PresetFlatWorldScreen.getLayerInfoFromString`: `[height*]block`, the
/// height as `Integer.parseInt` reads it (at least 0) and cut to the room
/// left below `Y_SIZE`, the block as `Identifier.parse` reads it.
fn parse_layer(blocks: &BTreeSet<String>, text: &str, first_free: i32) -> Option<FlatLayer> {
    let (height, block) = match text.split_once('*') {
        Some((height, block)) => (
            horizon_core::text::parse_java_integer(height)?.max(0),
            block,
        ),
        None => (1, text),
    };
    let height = height.min(Y_SIZE - first_free);
    let block = horizon_client_core::identifier::parse_identifier(block)?;
    // No block has an empty name (`minecraft:`). An empty registry (the
    // registry file failed to load) contains no block either, so every id
    // is rejected, as vanilla's registry get finds nothing for it.
    if block.ends_with(':') || !blocks.contains(&block) {
        return None;
    }
    Some(FlatLayer { block, height })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Layers,
    Presets,
}

#[derive(Clone, Debug)]
pub struct State {
    pub(super) page: Page,
    pub(super) settings: FlatSettings,
    /// The preset screen's share box (`createWorld.customize.presets.share`).
    pub(super) share: String,
    pub(super) share_focused: bool,
    /// The selected layer, in the list's top-first order.
    pub(super) selected: Option<usize>,
    pub(super) scroll: ui::Scroll,
    preset_selected: Option<usize>,
    /// The preset last pressed (`PresetsList.Entry.select`): the focus only selects a row.
    preset_pressed: Option<usize>,
    preset_scroll: ui::Scroll,
    presets: Vec<Preset>,
    blocks: BTreeSet<String>,
    biomes: BTreeSet<String>,
}
#[derive(Clone, Debug)]
struct Preset {
    id: String,
    display: String,
    settings: FlatSettings,
}
impl State {
    /// The layers the editor holds, for the control socket's state.
    pub fn settings(&self) -> &FlatSettings {
        &self.settings
    }
    pub(super) fn new(
        root: &Path,
        packs: &[&crate::datapack::DataPack],
        current: Option<FlatSettings>,
    ) -> Self {
        let settings = current.unwrap_or_default();
        let (presets, blocks, biomes) = load(root, packs);
        Self {
            page: Page::Layers,
            share: settings.to_share(),
            settings,
            share_focused: false,
            selected: None,
            scroll: ui::Scroll::default(),
            preset_selected: None,
            preset_pressed: None,
            preset_scroll: ui::Scroll::default(),
            presets,
            blocks,
            biomes,
        }
    }
    pub(super) fn open_presets(&mut self) {
        self.page = Page::Presets;
        self.preset_selected = None;
        self.preset_pressed = None;
        self.preset_scroll = ui::Scroll::default();
        self.share = self.settings.to_share();
        self.share_focused = false;
    }
    pub(super) fn back_to_layers(&mut self) {
        self.page = Page::Layers;
        self.share_focused = false;
    }
    pub(super) fn remove_selected(&mut self) {
        let Some(row) = self.selected else {
            return;
        };
        let index = self.settings.layers.len().wrapping_sub(1 + row);
        if index < self.settings.layers.len() {
            self.settings.layers.remove(index);
        }
        self.selected = selection_after_removal(row, self.settings.layers.len());
    }
    /// PresetFlatWorldScreen's Select: parse the share text into the settings
    /// the Create New World screen keeps.
    pub(super) fn apply_share(&mut self) {
        // PresetFlatWorldScreen keeps the selected preset's decorations while
        // the share text supplies its layers and biome.
        let base = self
            .preset_pressed
            .and_then(|index| self.presets.get(index))
            .map(|preset| preset.settings.clone())
            .unwrap_or_else(|| self.settings.clone());
        // A malformed list falls back to FlatLevelGeneratorSettings.getDefault.
        let settings =
            FlatSettings::parse(&self.share, &self.blocks, &self.biomes, &base).unwrap_or_default();
        self.settings = settings;
        self.share = self.settings.to_share();
        self.page = Page::Layers;
        self.share_focused = false;
        self.selected = None;
    }
    fn select_preset(&mut self, index: usize) {
        let Some(preset) = self.presets.get(index) else {
            return;
        };
        self.preset_selected = Some(index);
        self.preset_pressed = Some(index);
        self.share = preset.settings.to_share();
        self.share_focused = false;
    }
    fn selecting(&self) -> Option<usize> {
        self.preset_selected
    }
}

/// Flat presets from `worldgen/flat_level_generator_preset` in selected packs
/// over `<root>/data/<namespace>/worldgen/flat_level_generator_preset/<path>.json`,
/// in the order of the merged `minecraft:visible` tag, plus the block and biome ids
/// the share text is checked against.
fn load(
    root: &Path,
    packs: &[&crate::datapack::DataPack],
) -> (Vec<Preset>, BTreeSet<String>, BTreeSet<String>) {
    let (files, filters) = crate::datapack::layered_pack_files(
        packs,
        &[
            "tags/worldgen/flat_level_generator_preset",
            "worldgen/flat_level_generator_preset",
        ],
    );
    let mut tags = horizon_world::worldgen::tags::TagDefinitions::default();
    load_builtin_flat_preset_tags(root, &filters, &mut tags);
    let mut pack_presets = std::collections::BTreeMap::<String, Value>::new();
    for (pack, file) in files {
        let Some((namespace, rest)) = file.strip_prefix("data/").and_then(|f| f.split_once('/'))
        else {
            continue;
        };
        if let Some(path) = rest
            .strip_prefix("worldgen/flat_level_generator_preset/")
            .and_then(|p| p.strip_suffix(".json"))
        {
            let Some(value) = pack
                .read(&file)
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            else {
                continue;
            };
            pack_presets.insert(format!("{namespace}:{path}"), value);
        } else if let Some(path) = rest
            .strip_prefix("tags/worldgen/flat_level_generator_preset/")
            .and_then(|p| p.strip_suffix(".json"))
        {
            let Some(json) = pack.read(&file).and_then(|b| String::from_utf8(b).ok()) else {
                continue;
            };
            if let Err(error) = tags.apply_json(&format!("{namespace}:{path}"), &pack.id, &json) {
                log::warn!("Invalid flat preset tag {file}: {error}");
            }
        }
    }
    let mut resolved = std::collections::BTreeMap::<String, Preset>::new();
    let visible = match tags.build(|id, _| {
        if resolved.contains_key(id) {
            return Some(id.to_owned());
        }
        let value = if let Some(v) = pack_presets.get(id) {
            v.clone()
        } else {
            if filters
                .iter()
                .any(|f| f.hides_resource("worldgen/flat_level_generator_preset", id, ".json"))
            {
                return None;
            }
            let (namespace, path) = id.split_once(':')?;
            let path = root.join(format!(
                "data/{namespace}/worldgen/flat_level_generator_preset/{path}.json"
            ));
            let text = std::fs::read_to_string(path).ok()?;
            serde_json::from_str::<Value>(&text).ok()?
        };
        let settings = preset_settings(&value)?;
        resolved.insert(
            id.to_owned(),
            Preset {
                id: id.to_owned(),
                display: value["display"]
                    .as_str()
                    .unwrap_or("minecraft:grass_block")
                    .to_owned(),
                settings,
            },
        );
        Some(id.to_owned())
    }) {
        Ok(mut built) => built.tags.remove("minecraft:visible").unwrap_or_default(),
        Err(error) => {
            log::warn!("Invalid flat preset tags: {error}");
            Vec::new()
        }
    };
    let presets = visible
        .into_iter()
        .filter_map(|id| resolved.get(&id).cloned())
        .collect();
    let blocks = registry_ids(root, "minecraft:block");
    let biomes = json_keys(&root.join("worldgen/biomes.json"));
    (presets, blocks, biomes)
}
fn load_builtin_flat_preset_tags(
    root: &Path,
    filters: &[horizon_world::pack_filter::PackFilter],
    tags: &mut horizon_world::worldgen::tags::TagDefinitions,
) {
    fn walk(
        dir: &Path,
        namespace: &str,
        prefix: &str,
        filters: &[horizon_world::pack_filter::PackFilter],
        tags: &mut horizon_world::worldgen::tags::TagDefinitions,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if path.is_dir() {
                let next = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                };
                walk(&path, namespace, &next, filters, tags);
            } else if let Some(stem) = name.strip_suffix(".json") {
                let rel_id = if prefix.is_empty() {
                    stem.to_owned()
                } else {
                    format!("{prefix}/{stem}")
                };
                let rel_path = format!("tags/worldgen/flat_level_generator_preset/{rel_id}.json");
                if horizon_world::pack_filter::any_hides(filters, namespace, &rel_path) {
                    continue;
                }
                if let Ok(json) = std::fs::read_to_string(&path)
                    && let Err(error) =
                        tags.apply_json(&format!("{namespace}:{rel_id}"), "vanilla", &json)
                {
                    log::warn!("Invalid built-in flat preset tag {rel_path}: {error}");
                }
            }
        }
    }
    let Ok(namespaces) = std::fs::read_dir(root.join("data")) else {
        return;
    };
    let mut namespaces: Vec<_> = namespaces.flatten().collect();
    namespaces.sort_by_key(|e| e.file_name());
    for entry in namespaces {
        let Some(namespace) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let tag_dir = entry
            .path()
            .join("tags/worldgen/flat_level_generator_preset");
        if tag_dir.is_dir() {
            walk(&tag_dir, &namespace, "", filters, tags);
        }
    }
}
fn preset_settings(value: &Value) -> Option<FlatSettings> {
    let settings = value.get("settings")?;
    let list = settings.get("layers")?.as_array()?;
    let layers = list
        .iter()
        .map(|layer| {
            Some(FlatLayer {
                block: layer.get("block")?.as_str()?.to_owned(),
                height: layer.get("height")?.as_i64()? as i32,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let structure_overrides = settings
        .get("structure_overrides")
        .map(|value| match value {
            Value::String(id) => vec![id.clone()],
            Value::Array(ids) => ids
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        });
    Some(FlatSettings {
        biome: settings
            .get("biome")
            .and_then(Value::as_str)
            .unwrap_or("minecraft:plains")
            .to_owned(),
        features: settings
            .get("features")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        lakes: settings
            .get("lakes")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        layers,
        structure_overrides,
    })
}
/// The ids of a registry in the prepared `registries.json`.
fn registry_ids(root: &Path, registry: &str) -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(root.join("registries.json")) else {
        return BTreeSet::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return BTreeSet::new();
    };
    value
        .get(registry)
        .and_then(|registry| registry.get("entries"))
        .and_then(Value::as_object)
        .map(|entries| entries.keys().cloned().collect())
        .unwrap_or_default()
}
fn json_keys(path: &Path) -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return BTreeSet::new();
    };
    value
        .as_object()
        .map(|entries| entries.keys().cloned().collect())
        .unwrap_or_default()
}

/// CreateFlatWorldScreen's list and the preset screen's list.
fn list_area(state: &State, size: (f32, f32)) -> (f32, f32, f32, f32) {
    let (w, h) = (size.0.ceil(), size.1.ceil());
    let (top, bottom) = match state.page {
        Page::Layers => (43.0, h - 60.0),
        Page::Presets => (80.0, h - 37.0),
    };
    let left = ((w - ROW_WIDTH) * 0.5).floor();
    let rows = match state.page {
        Page::Layers => HEADER + state.settings.layers.len() as f32 * LAYER_ROW + 4.0,
        Page::Presets => state.presets.len() as f32 * PRESET_ROW + 4.0,
    };
    (top, bottom, left, rows)
}

pub(super) fn buttons(w: f32, h: f32, state: &State) -> Vec<Button> {
    let b = |x: f32, y: f32, w: f32, key: &str, fallback: &str, enabled: bool, id: u8| Button {
        x,
        y,
        w,
        label: lang::get_or(key, fallback),
        label_key: None,
        enabled,
        id,
        agent_id: None,
        icon: None,
        trailing: None,
        action: None,
    };
    match state.page {
        Page::Layers => {
            let x = ((w - 308.0) * 0.5).trunc();
            vec![
                b(
                    x,
                    h - 52.0,
                    150.0,
                    "createWorld.customize.flat.removeLayer",
                    "Remove Layer",
                    state.selected.is_some(),
                    70,
                )
                .identified("remove-layer"),
                b(
                    x + 158.0,
                    h - 52.0,
                    150.0,
                    "createWorld.customize.presets",
                    "Presets",
                    true,
                    71,
                )
                .identified("presets"),
                b(x, h - 28.0, 150.0, "gui.done", "Done", true, 72)
                    .identified("done")
                    .does(crate::widgets::Action::Done),
                b(x + 158.0, h - 28.0, 150.0, "gui.cancel", "Cancel", true, 73)
                    .identified("cancel")
                    .does(crate::widgets::Action::Cancel),
            ]
        }
        Page::Presets => vec![
            b(
                w / 2.0 - 155.0,
                h - 28.0,
                150.0,
                "createWorld.customize.presets.select",
                "Select",
                state.selecting().is_some() || state.share.len() > 1,
                74,
            )
            .identified("use-preset"),
            b(
                w / 2.0 + 5.0,
                h - 28.0,
                150.0,
                "gui.cancel",
                "Cancel",
                true,
                75,
            )
            .identified("cancel")
            .does(crate::widgets::Action::Cancel),
        ],
    }
}

/// The layer under the pointer (top-first), and whether the pointer is on the
/// list at all.
fn layer_row(state: &State, cursor: (f32, f32), size: (f32, f32)) -> Option<usize> {
    let (top, bottom, _, _) = list_area(state, size);
    if cursor.1 < top || cursor.1 >= bottom {
        return None;
    }
    let y = cursor.1 - top - 2.0 + state.scroll.amount;
    if y < HEADER {
        return None;
    }
    let row = ((y - HEADER) / LAYER_ROW).floor() as usize;
    (row < state.settings.layers.len()).then_some(row)
}
fn preset_row(state: &State, cursor: (f32, f32), size: (f32, f32)) -> Option<usize> {
    let (top, bottom, _, _) = list_area(state, size);
    if cursor.1 < top || cursor.1 >= bottom {
        return None;
    }
    let row = ((cursor.1 - top - 2.0 + state.preset_scroll.amount) / PRESET_ROW).floor() as usize;
    (row < state.presets.len()).then_some(row)
}

/// A press on the list, the share box or its scrollbar.
pub(super) fn click(state: &mut State, cursor: (f32, f32), size: (f32, f32)) {
    let (top, bottom, left, content) = list_area(state, size);
    let bar = left + ROW_WIDTH + 6.0;
    match state.page {
        Page::Layers => {
            if state.scroll.press(cursor, bar, top, bottom, content) {
                return;
            }
            state.selected = layer_row(state, cursor, size);
        }
        Page::Presets => {
            let field = share_field(size);
            state.share_focused = ui::hovered(cursor, field[0], field[1], field[2], field[3]);
            if state.preset_scroll.press(cursor, bar, top, bottom, content) {
                return;
            }
            if let Some(row) = preset_row(state, cursor, size) {
                state.select_preset(row);
            }
        }
    }
}
/// The focus landed on the row at `cursor`: it is selected (`AbstractSelectionList.setFocused`),
/// and the share box keeps its text until the row is pressed. Whether a row was there.
pub(super) fn focus_row(state: &mut State, cursor: (f32, f32), size: (f32, f32)) -> bool {
    match state.page {
        Page::Layers => {
            let row = layer_row(state, cursor, size);
            if row.is_some() {
                state.selected = row;
            }
            row.is_some()
        }
        Page::Presets => {
            let row = preset_row(state, cursor, size);
            if row.is_some() {
                state.preset_selected = row;
                state.share_focused = false;
            }
            row.is_some()
        }
    }
}
fn share_field(size: (f32, f32)) -> [f32; 4] {
    [50.0, 40.0, (size.0.ceil() - 100.0).max(1.0), 20.0]
}

/// A list row the controller can focus and the control socket names, while its
/// middle is in the list's view.
pub(super) fn row_target(name: &str, rect: [f32; 4], top: f32, bottom: f32) {
    let mid = rect[1] + rect[3] / 2.0;
    if mid > top && mid < bottom {
        crate::widgets::record_as(name, rect, true, crate::widgets::Kind::Row);
        crate::widgets::target_as(rect, crate::widgets::Kind::Row);
    }
}
pub(super) fn wheel(state: &mut State, delta: f32, cursor: (f32, f32), size: (f32, f32)) {
    let (top, bottom, _, content) = list_area(state, size);
    if cursor.1 < top || cursor.1 >= bottom {
        return;
    }
    match state.page {
        Page::Layers => state.scroll.wheel(delta, LAYER_ROW, top, bottom, content),
        Page::Presets => state
            .preset_scroll
            .wheel(delta, PRESET_ROW, top, bottom, content),
    }
}
pub(super) fn drag(state: &mut State, cursor: (f32, f32), size: (f32, f32)) {
    let (top, bottom, _, content) = list_area(state, size);
    match state.page {
        Page::Layers => state.scroll.drag(cursor.1, top, bottom, content),
        Page::Presets => state.preset_scroll.drag(cursor.1, top, bottom, content),
    }
}
pub(super) fn release(state: &mut State) {
    state.scroll.release();
    state.preset_scroll.release();
}

pub(super) fn draw(
    title: &Title,
    atlas: &HudAtlas,
    items: Option<&ItemRenderer>,
    batch: &mut HudBatch,
    cursor: (f32, f32),
    state: &State,
    phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
) {
    let (w, h) = (batch.width.ceil(), batch.height.ceil());
    ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
    phases(crate::screen_draw::RenderPhase::Background, batch);
    match state.page {
        Page::Layers => draw_layers(title, atlas, items, batch, cursor, state, (w, h)),
        Page::Presets => draw_presets(title, atlas, items, batch, cursor, state, (w, h)),
    }
}

fn draw_layers(
    _title: &Title,
    atlas: &HudAtlas,
    items: Option<&ItemRenderer>,
    batch: &mut HudBatch,
    cursor: (f32, f32),
    state: &State,
    (w, h): (f32, f32),
) {
    super::centered(
        atlas,
        batch,
        &lang::get_or(
            "createWorld.customize.flat.title",
            "Superflat Customization",
        ),
        8.0,
        u32::MAX,
    );
    let (top, bottom, left, content) = list_area(state, (w, h));
    ui::list_background(batch, atlas, top, bottom, false);
    crate::ui::separators(batch, atlas, top, bottom, false);
    let first = batch.vertices.len();
    let mut pending = Vec::new();
    let right = left + ROW_WIDTH;
    batch.text_styled(
        atlas,
        &Text::translate("createWorld.customize.flat.tile", &[]).underlined(),
        left + 2.0,
        top + 3.0,
        u32::MAX,
        true,
    );
    let height_header = Text::translate("createWorld.customize.flat.height", &[]).underlined();
    let hw = HudBatch::text_width(atlas, &height_header.plain());
    batch.text_styled(
        atlas,
        &height_header,
        right - hw - 2.0,
        top + 3.0,
        u32::MAX,
        true,
    );
    let offset = state.scroll.amount.trunc();
    let selected = state.selected;
    // DetailsList: its header row ("Layer Material. Height"), then the layers
    // top first, each "Selected: <item>. Height. <height>".
    crate::widgets::narratable(|| {
        use crate::widgets::{ListKind, Narratable, Row, join_for_narration as join};
        let tr = |key: &str| Text::translate(key, &[]).plain();
        let height = tr("createWorld.customize.flat.height");
        let row = |i: usize| {
            let narration = match i.checked_sub(1) {
                None => join(&[&tr("createWorld.customize.flat.tile"), &height]),
                Some(layer) => {
                    let layer = &state.settings.layers[state.settings.layers.len() - 1 - layer];
                    let item = Text::translate(
                        "narrator.select",
                        &[Text::literal(item_name(&layer.block))],
                    )
                    .plain();
                    join(&[&item, &height, &layer.height.to_string()])
                }
            };
            Row::new(i, narration)
        };
        let over_header = cursor.1 >= top
            && cursor.1 < bottom
            && cursor.1 - top - 2.0 + state.scroll.amount < HEADER;
        let hovered = if over_header {
            Some(0)
        } else {
            layer_row(state, cursor, (w, h)).map(|r| r + 1)
        };
        Narratable::list(
            ListKind::Object,
            state.settings.layers.len() + 1,
            hovered.map(row),
            selected.map(|r| row(r + 1)),
            [0.0, top, w, bottom - top],
        )
        .key(crate::widgets::key_of(&"create_world/flat/layers"))
    });
    for (row, layer) in state.settings.layers.iter().rev().enumerate() {
        let y = top + 2.0 + HEADER + row as f32 * LAYER_ROW - offset;
        let target = [left - 2.0, y - 1.0, ROW_WIDTH + 4.0, LAYER_ROW];
        row_target(&item_name(&layer.block), target, top, bottom);
        let hovered = ui::hovered(cursor, target[0], target[1], target[2], target[3]);
        if selected == Some(row) {
            batch.fill(
                atlas,
                target[0],
                target[1],
                target[2],
                target[3],
                rgba(255, 255, 255, 70),
            );
        } else if hovered {
            batch.fill(
                atlas,
                target[0],
                target[1],
                target[2],
                target[3],
                rgba(255, 255, 255, 25),
            );
        }
        slot(
            atlas,
            items,
            &mut pending,
            batch,
            &layer.block,
            left + 2.0,
            y + 1.0,
        );
        batch.text(
            atlas,
            &item_name(&layer.block),
            left + 2.0 + 18.0 + 5.0,
            y + 5.0,
            u32::MAX,
            true,
        );
        let (key, fallback) = if row == 0 {
            ("createWorld.customize.flat.layer.top", "Top - %s")
        } else if row + 1 == state.settings.layers.len() {
            ("createWorld.customize.flat.layer.bottom", "Bottom - %s")
        } else {
            ("createWorld.customize.flat.layer", "%s")
        };
        let label = format_translation(
            &lang::get_or(key, fallback),
            &[Text::literal(layer.height.to_string())],
        )
        .plain();
        let text_width = HudBatch::text_width(atlas, &label);
        batch.text(
            atlas,
            &label,
            right - text_width - 2.0,
            y + 5.0,
            u32::MAX,
            true,
        );
    }
    batch.clip_since(first, 0.0, top, w, bottom);
    draw_items(atlas, items, batch, pending, [0.0, top, w, bottom]);
    ui::scrollbar(
        batch,
        atlas,
        left + ROW_WIDTH + 6.0,
        top,
        bottom,
        content,
        state.scroll.amount,
    );
}

fn draw_presets(
    title: &Title,
    atlas: &HudAtlas,
    items: Option<&ItemRenderer>,
    batch: &mut HudBatch,
    cursor: (f32, f32),
    state: &State,
    (w, h): (f32, f32),
) {
    super::centered(
        atlas,
        batch,
        &lang::get_or("createWorld.customize.presets.title", "Select a Preset"),
        8.0,
        u32::MAX,
    );
    batch.text(
        atlas,
        &lang::get_or(
            "createWorld.customize.presets.share",
            "Want to share your preset with someone? Use the box below!",
        ),
        51.0,
        30.0,
        rgba(160, 160, 160, 255),
        true,
    );
    // The share box: EditBox at 50,40, width - 100 by 20.
    let field = share_field((w, h));
    let hovered = ui::hovered(cursor, field[0], field[1], field[2], field[3]);
    title.caret.borrow_mut().draw_hovered(
        batch,
        atlas,
        (super::FLAT_SHARE, &state.share, 1230),
        field,
        state.share_focused,
        title.started,
        hovered,
    );
    crate::widgets::name_last_edit_box(|| {
        Text::translate("createWorld.customize.presets.share", &[]).plain()
    });
    batch.text(
        atlas,
        &lang::get_or(
            "createWorld.customize.presets.list",
            "Alternatively, here are some we made earlier!",
        ),
        51.0,
        68.0,
        rgba(160, 160, 160, 255),
        true,
    );
    let (top, bottom, left, content) = list_area(state, (w, h));
    ui::list_background(batch, atlas, top, bottom, false);
    crate::ui::separators(batch, atlas, top, bottom, false);
    let first = batch.vertices.len();
    let mut pending = Vec::new();
    let offset = state.preset_scroll.amount.trunc();
    // PresetsList: "Selected: <preset>".
    crate::widgets::narratable(|| {
        use crate::widgets::{ListKind, Narratable, Row};
        let row = |i: usize| {
            let name = Text::literal(preset_name(&state.presets[i].id));
            Row::new(i, Text::translate("narrator.select", &[name]).plain())
        };
        Narratable::list(
            ListKind::Object,
            state.presets.len(),
            preset_row(state, cursor, (w, h)).map(row),
            state.preset_selected.map(row),
            [0.0, top, w, bottom - top],
        )
        .key(crate::widgets::key_of(&"create_world/flat/presets"))
    });
    for (row, preset) in state.presets.iter().enumerate() {
        let y = top + 2.0 + row as f32 * PRESET_ROW - offset;
        let target = [left - 2.0, y - 1.0, ROW_WIDTH + 4.0, PRESET_ROW];
        row_target(&preset_name(&preset.id), target, top, bottom);
        let hovered = ui::hovered(cursor, target[0], target[1], target[2], target[3]);
        if state.preset_selected == Some(row) {
            batch.fill(
                atlas,
                target[0],
                target[1],
                target[2],
                target[3],
                rgba(255, 255, 255, 70),
            );
        } else if hovered {
            batch.fill(
                atlas,
                target[0],
                target[1],
                target[2],
                target[3],
                rgba(255, 255, 255, 25),
            );
        }
        slot(
            atlas,
            items,
            &mut pending,
            batch,
            &preset.display,
            left + 2.0,
            y + 2.0,
        );
        batch.text(
            atlas,
            &preset_name(&preset.id),
            left + 2.0 + 18.0 + 5.0,
            y + 7.0,
            u32::MAX,
            true,
        );
    }
    batch.clip_since(first, 0.0, top, w, bottom);
    draw_items(atlas, items, batch, pending, [0.0, top, w, bottom]);
    ui::scrollbar(
        batch,
        atlas,
        left + ROW_WIDTH + 6.0,
        top,
        bottom,
        content,
        state.preset_scroll.amount,
    );
}

/// The item environment of the layer icons: only the grass colormap is needed
/// (`minecraft:grass` tint of the grass block), as the inventory draws it.
struct GrassEnv<'a>(&'a ItemRenderer);
impl ItemEnv for GrassEnv<'_> {
    fn grass_color(&self, temperature: f64, downfall: f64) -> i32 {
        self.0.grass_color(temperature, downfall)
    }
}
/// A layer's item model for the GUI, with the grass colormap in its environment.
fn layer_state(renderer: &ItemRenderer, id: &str) -> ItemRenderState {
    let stack = ItemStack::new(&layer_item(id), 1);
    renderer.resolve(
        &item_render::stack_view(&stack),
        DisplayContext::Gui,
        None,
        None,
        0,
        &GrassEnv(renderer),
    )
}
/// The 18x18 slot behind a layer's item icon (`container/slot`), then the item
/// (`GuiGraphicsExtractor.item`): its GUI model, so a block shows as the isometric
/// block. Without item models, or for an id with none, the flat sprite stands in.
fn slot(
    atlas: &HudAtlas,
    items: Option<&ItemRenderer>,
    pending: &mut Vec<(ItemRenderState, f32, f32)>,
    batch: &mut HudBatch,
    id: &str,
    x: f32,
    y: f32,
) {
    if let Some(rect) = atlas.sprites.get("gui/sprites/container/slot").copied() {
        batch.rect_uv(x, y, 18.0, 18.0, rect, u32::MAX);
    } else {
        batch.fill(atlas, x, y, 18.0, 18.0, rgba(139, 139, 139, 255));
        batch.fill(atlas, x + 1.0, y + 1.0, 16.0, 16.0, rgba(55, 55, 55, 255));
    }
    if let Some(renderer) = items {
        let state = layer_state(renderer, id);
        if !state.is_empty() {
            pending.push((state, x + 1.0, y + 1.0));
            return;
        }
    }
    if let Some(icon) = layer_icon(atlas, id) {
        batch.sprite_scaled(atlas, &icon, x + 1.0, y + 1.0, 16.0, 16.0, u32::MAX);
    }
}
/// The item models of a list's rows, drawn after the list's own quads are cut
/// to its area (`clip_since` keeps or drops a slanted quad whole): each is
/// clipped exactly to the list, as vanilla's scissor does.
fn draw_items(
    atlas: &HudAtlas,
    renderer: Option<&ItemRenderer>,
    batch: &mut HudBatch,
    pending: Vec<(ItemRenderState, f32, f32)>,
    scissor: [f32; 4],
) {
    let Some(renderer) = renderer else { return };
    for (state, x, y) in &pending {
        item_render::gui::draw_scissored(
            state,
            renderer,
            &atlas.sprites,
            &NoHost,
            batch,
            *x,
            *y,
            scissor,
        );
    }
}
/// The item a layer shows: `FlatLayerInfo` draws `block.asItem()`, and the
/// fluids' items are their buckets.
fn layer_item(id: &str) -> String {
    match id.strip_prefix("minecraft:").unwrap_or(id) {
        "water" => "minecraft:water_bucket".into(),
        "lava" => "minecraft:lava_bucket".into(),
        name => format!("minecraft:{name}"),
    }
}
fn layer_icon(atlas: &HudAtlas, id: &str) -> Option<String> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    let candidates: Vec<String> = if name == "water" {
        vec!["item/water_bucket".into()]
    } else if name == "lava" {
        vec!["item/lava_bucket".into()]
    } else {
        vec![
            format!("item/{name}"),
            format!("block/{name}"),
            format!("block/{name}_side"),
            format!("block/{name}_top"),
        ]
    };
    candidates
        .into_iter()
        .find(|sprite| atlas.sprites.contains_key(sprite))
}
fn item_name(id: &str) -> String {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    if name == "water" {
        return lang::get_or("item.minecraft.water_bucket", "Water Bucket");
    }
    if name == "lava" {
        return lang::get_or("item.minecraft.lava_bucket", "Lava Bucket");
    }
    for key in [
        format!("block.minecraft.{name}"),
        format!("item.minecraft.{name}"),
    ] {
        if lang::has(&key) {
            return lang::get(&key);
        }
    }
    pretty(name)
}
fn preset_name(id: &str) -> String {
    let key = format!("flat_world_preset.{}", id.replace([':', '/'], "."));
    lang::get_or(&key, &pretty(id.strip_prefix("minecraft:").unwrap_or(id)))
}
fn pretty(name: &str) -> String {
    name.split('_')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `CreateFlatWorldScreen.DetailsList.deleteLayer`: after a row is removed the
/// same row stays selected, or the last one when the removed row was the last
/// of the list. An empty list selects nothing.
pub(super) fn selection_after_removal(row: usize, remaining: usize) -> Option<usize> {
    (remaining > 0).then(|| row.min(remaining - 1))
}

#[cfg(test)]
mod tests {
    use super::{
        FlatSettings, Page, Preset, State, click, focus_row, layer_item, list_area,
        selection_after_removal,
    };
    use crate::item_render::ItemRenderer;
    use std::path::Path;

    /// Vanilla keeps the deleted row's position selected: the layer that slid
    /// into it, or the new last row when the last one was deleted, and nothing
    /// when the list is empty.
    #[test]
    fn deleting_a_layer_keeps_the_selection_in_place() {
        assert_eq!(selection_after_removal(0, 3), Some(0));
        assert_eq!(selection_after_removal(2, 3), Some(2));
        assert_eq!(selection_after_removal(3, 3), Some(2), "the last row");
        assert_eq!(selection_after_removal(0, 0), None, "nothing left");
    }

    /// `PresetFlatWorldScreen.fromString` trims nothing: a space or an empty
    /// entry voids the list (Classic Flat), an untrimmed biome is plains, a
    /// zero-height layer stays and only layers past `Y_SIZE` are dropped.
    #[test]
    fn preset_text_is_read_as_vanilla_reads_it() {
        let set = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let blocks = set(&[
            "minecraft:bedrock",
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:stone",
        ]);
        let biomes = set(&["minecraft:plains", "minecraft:desert"]);
        let base = FlatSettings::default();
        let parse = |text: &str| FlatSettings::parse(text, &blocks, &biomes, &base);
        let layers = |text: &str| {
            parse(text).map(|settings| {
                settings
                    .layers
                    .iter()
                    .map(|layer| (layer.block.clone(), layer.height))
                    .collect::<Vec<_>>()
            })
        };
        let layer = |block: &str, height: i32| (format!("minecraft:{block}"), height);

        assert_eq!(
            parse("minecraft:bedrock, 2*minecraft:dirt, minecraft:grass_block;minecraft:plains"),
            None,
            "spaces after the commas"
        );
        assert_eq!(
            parse("minecraft:bedrock,,minecraft:stone"),
            None,
            "empty entry"
        );
        assert_eq!(parse(",minecraft:stone"), None, "leading empty entry");
        assert_eq!(parse(" 3*minecraft:stone"), None, "space before a height");
        assert_eq!(
            layers("minecraft:bedrock,minecraft:stone,"),
            Some(vec![layer("bedrock", 1), layer("stone", 1)]),
            "String.split drops trailing empty entries"
        );
        assert_eq!(
            parse("minecraft:stone;minecraft:desert ").map(|settings| settings.biome),
            Some("minecraft:plains".to_owned()),
            "untrimmed biome"
        );
        assert_eq!(
            parse("stone;desert;ignored").map(|settings| settings.biome),
            Some("minecraft:desert".to_owned()),
            "the second part is the biome"
        );
        assert_eq!(
            layers("0*minecraft:stone,-4*dirt,minecraft:grass_block"),
            Some(vec![
                layer("stone", 0),
                layer("dirt", 0),
                layer("grass_block", 1)
            ]),
            "zero-height layers stay"
        );
        assert_eq!(
            layers("4000*stone,100*dirt,grass_block"),
            Some(vec![layer("stone", 4000), layer("dirt", 64)]),
            "layers past Y_SIZE are dropped"
        );
        assert_eq!(
            parse("4064*stone,Stone"),
            None,
            "a dropped layer is still checked"
        );
    }

    /// An empty registry id set (the registry file failed to load) rejects
    /// every block, voiding the layer list, and finds no biome, so the
    /// biome is plains: vanilla's registry get returns nothing for an id
    /// it does not hold, loaded or not.
    #[test]
    fn an_empty_registry_rejects_blocks_and_defaults_the_biome_to_plains() {
        let none: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let base = FlatSettings::default();
        assert_eq!(
            FlatSettings::parse("minecraft:stone;minecraft:plains", &none, &none, &base),
            None,
            "no block is in an empty registry"
        );
        let blocks: std::collections::BTreeSet<String> =
            ["minecraft:stone".to_owned()].into_iter().collect();
        let settings =
            FlatSettings::parse("minecraft:stone;minecraft:desert", &blocks, &none, &base)
                .expect("a registered block parses");
        assert_eq!(
            settings.biome, "minecraft:plains",
            "no biome is in an empty registry"
        );
        assert_eq!(
            settings.layers[0].block, "minecraft:stone",
            "the registered block itself still parses"
        );
    }

    /// `PresetsList`: the focus selects a row and leaves the share box to a press
    /// (`Entry.select`), so stepping through the list keeps what was typed there.
    #[test]
    fn only_a_press_puts_a_preset_in_the_share_box() {
        let mut state = State::new(Path::new("missing"), &[], None);
        let mut settings = FlatSettings::default();
        settings.layers.clear();
        let share = settings.to_share();
        state.presets.push(Preset {
            id: "minecraft:test".to_owned(),
            display: "Test".to_owned(),
            settings,
        });
        state.page = Page::Presets;
        state.share = "typed".to_owned();
        let size = (480.0, 262.0);
        let (top, _, left, _) = list_area(&state, size);
        let row = (left + 1.0, top + 3.0);
        assert!(focus_row(&mut state, row, size));
        assert_eq!(state.selecting(), Some(0));
        assert_eq!(state.share, "typed");
        click(&mut state, row, size);
        assert_eq!(state.share, share);
    }

    /// The grass block icon of a Superflat layer is tinted by the grass
    /// colormap (`minecraft:grass` tint source), not the missing-tint magenta.
    #[test]
    fn the_grass_block_layer_icon_is_tinted_by_the_colormap() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("entity-models.json").exists() {
            return;
        }
        let data = crate::test_resources::item_data(
            &root,
            horizon_world::native_load_context::DataLoadOrigin::ClientPreload,
        )
        .unwrap();
        let renderer = ItemRenderer::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
            &data,
        )
        .unwrap();
        let tinted: Vec<i32> = super::layer_state(&renderer, "minecraft:grass_block")
            .layers
            .iter()
            .flat_map(|layer| layer.tints.clone())
            .collect();
        assert!(
            !tinted.is_empty() && !tinted.contains(&-65281),
            "{tinted:?}"
        );
    }

    #[test]
    fn a_layer_shows_the_item_of_its_block() {
        assert_eq!(layer_item("minecraft:grass_block"), "minecraft:grass_block");
        assert_eq!(layer_item("dirt"), "minecraft:dirt");
        assert_eq!(layer_item("minecraft:water"), "minecraft:water_bucket");
        assert_eq!(layer_item("minecraft:lava"), "minecraft:lava_bucket");
    }

    #[test]
    fn flat_presets_load_and_filter_from_selected_packs() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "root/data/minecraft/tags/worldgen/flat_level_generator_preset/visible.json",
            r#"{"values":["minecraft:classic_flat","minecraft:the_void"]}"#,
        );
        write(
            "root/data/minecraft/worldgen/flat_level_generator_preset/classic_flat.json",
            r#"{"display":"minecraft:grass_block","settings":{"biome":"minecraft:plains","layers":[{"block":"minecraft:bedrock","height":1}]}}"#,
        );
        write(
            "root/data/minecraft/worldgen/flat_level_generator_preset/the_void.json",
            r#"{"display":"minecraft:barrier","settings":{"biome":"minecraft:the_void","layers":[]}}"#,
        );
        write("pack_a/pack.mcmeta", r#"{"pack":{"description":"a"}}"#);
        write(
            "pack_a/data/minecraft/tags/worldgen/flat_level_generator_preset/visible.json",
            r#"{"values":["pack:glass",{"id":"pack:blocked","required":false}]}"#,
        );
        write(
            "pack_a/data/pack/worldgen/flat_level_generator_preset/glass.json",
            r#"{"display":"minecraft:glass","settings":{"biome":"minecraft:desert","layers":[{"block":"minecraft:glass","height":2}]}}"#,
        );
        write(
            "pack_a/data/pack/worldgen/flat_level_generator_preset/blocked.json",
            r#"{"display":"minecraft:stone","settings":{"biome":"minecraft:plains","layers":[{"block":"minecraft:stone","height":1}]}}"#,
        );
        write(
            "pack_a/data/minecraft/worldgen/flat_level_generator_preset/classic_flat.json",
            r#"{"display":"minecraft:sand","settings":{"biome":"minecraft:desert","layers":[{"block":"minecraft:sand","height":3}]}}"#,
        );
        write(
            "pack_b/pack.mcmeta",
            r#"{"pack":{"description":"b"},"filter":{"block":[{"namespace":"^pack$","path":"^worldgen/flat_level_generator_preset/blocked\\.json$"}]}}"#,
        );
        let pack_a = crate::datapack::DataPack::from_source(
            "file/a".into(),
            crate::resource_source::ResourceSource::directory(dir.path().join("pack_a")),
        );
        let pack_b = crate::datapack::DataPack::from_source(
            "file/b".into(),
            crate::resource_source::ResourceSource::directory(dir.path().join("pack_b")),
        );
        let state = State::new(&dir.path().join("root"), &[&pack_a, &pack_b], None);
        let ids: Vec<&str> = state.presets.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            ["minecraft:classic_flat", "minecraft:the_void", "pack:glass"]
        );
        assert_eq!(state.presets[0].display, "minecraft:sand");
        assert_eq!(state.presets[0].settings.biome, "minecraft:desert");
        assert_eq!(state.presets[2].display, "minecraft:glass");
        assert_eq!(state.presets[2].settings.layers[0].block, "minecraft:glass");
    }
}
