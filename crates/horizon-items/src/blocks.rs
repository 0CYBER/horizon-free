//! Per-state gameplay facts exported from vanilla's own block-state accessors
//! (`gameplay-facts.json`), indexed by registry state ID.
pub mod contact;
mod decode;
mod snapshot;
mod state_table;
use crate::Result;
use horizon_world::level::removal::BreakExperience;
use horizon_world::{
    gameplay_facts,
    level::{Behaviours, GameplayStateSource},
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::Value;
pub use state_table::{StateTable, StateTableBuilder};
use std::{collections::HashMap, path::Path, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderShape {
    Model,
    Invisible,
    Animated,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fluid {
    None,
    Water,
    Lava,
    /// A mod's world fluid: a fluid to a bucket's ray, neither water nor lava to anything else.
    Modded,
}
#[derive(Clone, Debug)]
pub struct Sounds {
    pub volume: f32,
    pub pitch: f32,
    pub break_sound: Arc<str>,
    pub step: Arc<str>,
    pub place: Arc<str>,
    pub hit: Arc<str>,
    pub fall: Arc<str>,
}
/// `SignBlockEntity.createDefaultSignText` of a content sign: the `DyeColor` id and glow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SignTextDefaults {
    pub color: u8,
    pub glowing: bool,
}
#[derive(Clone, Debug)]
pub struct StateFacts {
    pub name: Arc<str>,
    pub emission: u8,
    /// The block declares `dynamic_light`: its parts' `light_emission` answers what a cell emits
    /// (`IBlockExtension.hasDynamicLightEmission`); `emission` is the light of a cell without one.
    pub dynamic_light: bool,
    pub dampening: u8,
    pub skylight_down: bool,
    pub shape_occlusion: bool,
    pub can_occlude: bool,
    pub solid_render: bool,
    pub hardness: f32,
    pub requires_tool: bool,
    pub replaceable: bool,
    pub random_ticks: bool,
    pub block_entity: bool,
    pub render_shape: RenderShape,
    /// Whether the breaking crack is drawn on the block (`false`: a content
    /// block declared `destroy_overlay: false`).
    pub destroy_overlay: bool,
    pub full_collision: bool,
    pub friction: f32,
    pub explosion_resistance: f32,
    pub item: Arc<str>,
    /// The item pick-block takes (`BlockState.getCloneItemStack`): `item` unless the block
    /// declares its own, as a crop picks its seed.
    pub pick_item: Arc<str>,
    pub sounds: Sounds,
    pub fluid: Fluid,
    /// Fluid amount 1..=8 (8 = source/falling surface), 0 when there is no fluid.
    pub fluid_level: u8,
    pub fluid_falling: bool,
    pub waterlogged: bool,
    /// `hasOffsetFunction`: the model is jittered per column.
    pub random_offset: bool,
    /// Whether the outline, not just the model, follows BlockState.getOffset.
    pub outline_offset: bool,
    /// `BlockState.shouldSpawnTerrainParticles`: false only for the blocks
    /// `Blocks` builds with `noTerrainParticles` (the barrier, the structure void).
    pub spawn_terrain_particles: bool,
    /// `BlockState.isSolid()` (legacy solidity; fluid surfaces read it).
    pub legacy_solid: bool,
    /// `isFaceSturdy(.., SupportType.FULL)` by Direction ordinal.
    pub sturdy_full: u8,
    /// The block's class chain (`TransparentBlock`, `LeavesBlock`, ...), most specific first.
    pub classes: Arc<[Arc<str>]>,
    /// `getShape` (the outline used for picking) as boxes in block space,
    /// without the random offset; and its edges as LevelRenderer draws them.
    pub outline: Arc<[[f64; 6]]>,
    pub outline_edges: Arc<[[f64; 6]]>,
    /// `getMapColor(..).id` (0 = NONE).
    pub map_color: u8,
}
/// `MapColor.col` by id.
pub const MAP_COLORS: [u32; 62] = [
    0, 8368696, 16247203, 13092807, 16711680, 10526975, 10987431, 31744, 16777215, 10791096,
    9923917, 7368816, 4210943, 9402184, 16776437, 14188339, 11685080, 6724056, 15066419, 8375321,
    15892389, 5000268, 10066329, 5013401, 8339378, 3361970, 6704179, 6717235, 10040115, 1644825,
    16445005, 6085589, 4882687, 55610, 8476209, 7340544, 13742497, 10441252, 9787244, 7367818,
    12223780, 6780213, 10505550, 3746083, 8874850, 5725276, 8014168, 4996700, 4993571, 5001770,
    9321518, 2430480, 12398641, 9715553, 6035741, 1474182, 3837580, 5647422, 1356933, 6579300,
    14200723, 8365974,
];
/// `MapColor.getColorFromPackedId` as RGBA bytes (`[r, g, b, a]`), matching vanilla
/// `MapColor.calculateARGBColor`. The upper 6 bits are the palette ID and the lower 2 bits are
/// the shade index (180, 220, 255, or 135 out of 255). Palette ID 0 (`MapColor.NONE`) and
/// undefined IDs decode to transparent black `[0, 0, 0, 0]`.
pub fn map_color_rgba(packed: u8) -> [u8; 4] {
    let id = usize::from(packed >> 2);
    if id == 0 || id >= MAP_COLORS.len() {
        return [0; 4];
    }
    let modifier = [180u32, 220, 255, 135][usize::from(packed & 3)];
    let col = MAP_COLORS[id];
    let ch = |s: u32| ((col >> s & 255) * modifier / 255) as u8;
    [ch(16), ch(8), ch(0), 255]
}
/// The 12 edges of the unit cube (outline data predating the export).
pub fn cube_edges() -> Vec<[f64; 6]> {
    let mut edges = Vec::new();
    for a in 0..3 {
        for (u, v) in [(0., 0.), (1., 0.), (0., 1.), (1., 1.)] {
            let mut from = [0.0f64; 3];
            let (b, c) = ((a + 1) % 3, (a + 2) % 3);
            from[b] = u;
            from[c] = v;
            let mut to = from;
            to[a] = 1.0;
            edges.push([from[0], from[1], from[2], to[0], to[1], to[2]]);
        }
    }
    edges
}
/// Which of the four `SignBlock` subclasses a block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignForm {
    /// `CeilingHangingSignBlock` or `WallHangingSignBlock`.
    pub hanging: bool,
    /// `WallSignBlock` or `WallHangingSignBlock`.
    pub wall: bool,
}
impl SignForm {
    /// The block entity type its `newBlockEntity` makes.
    pub fn block_entity_type(self) -> &'static str {
        if self.hanging {
            "minecraft:hanging_sign"
        } else {
            "minecraft:sign"
        }
    }
}
impl StateFacts {
    pub fn has_class(&self, name: &str) -> bool {
        self.classes.iter().any(|c| &**c == name)
    }
    /// `OffsetType.XZ`/`XYZ` with `getMaxHorizontalOffset` and
    /// `getMaxVerticalOffset`, as (max horizontal, max vertical): vertical 0
    /// for XZ. None without an offset function.
    pub fn max_offset(&self) -> Option<(f32, f32)> {
        self.random_offset.then(|| {
            let horizontal = if self.has_class("SpeleothemBlock") {
                0.125
            } else {
                0.25
            };
            let vertical = match self.name.strip_prefix("minecraft:").unwrap_or(&self.name) {
                "small_dripleaf" => 0.1,
                "short_grass" | "fern" | "short_dry_grass" | "tall_dry_grass" => 0.2,
                _ => 0.0,
            };
            (horizontal, vertical)
        })
    }
    /// `BlockState.getOffset(pos)`: the column's jitter, zero without an
    /// offset function.
    pub fn offset_at(&self, x: i32, z: i32) -> [f64; 3] {
        self.max_offset()
            .map_or([0.0; 3], |max| column_offset(max, x, z))
    }
}
/// The `OffsetType.XZ`/`XYZ` jitter of column (x, z) from `Mth.getSeed(x, 0, z)`,
/// for a block with `max` = (max horizontal, max vertical) offset.
pub fn column_offset((horizontal, vertical): (f32, f32), x: i32, z: i32) -> [f64; 3] {
    let seed = horizon_core::random::position_seed(horizon_core::position::BlockPos::new(x, 0, z));
    let nibble = |shift: u32| ((seed >> shift) & 15) as f32 / 15.0;
    let h = f64::from(horizontal);
    [
        ((f64::from(nibble(0)) - 0.5) * 0.5).clamp(-h, h),
        (f64::from(nibble(4)) - 1.0) * f64::from(vertical),
        ((f64::from(nibble(8)) - 0.5) * 0.5).clamp(-h, h),
    ]
}
impl StateFacts {
    /// A `SignBlock`'s form, by class: a mod's sign has its template's,
    /// whatever its name.
    pub fn sign_form(&self) -> Option<SignForm> {
        self.has_class("SignBlock").then(|| SignForm {
            hanging: self.has_class("CeilingHangingSignBlock")
                || self.has_class("WallHangingSignBlock"),
            wall: self.has_class("WallSignBlock") || self.has_class("WallHangingSignBlock"),
        })
    }
}
/// Compact, owned behaviour inputs retained until the normal behaviour startup stage.
/// No borrowed gameplay JSON or process-wide cache survives the fact loader.
pub struct GameplayProjection {
    flags: u32,
    emission: u64,
    dampening: u64,
    hardness: f64,
    push: Arc<str>,
    volume: f64,
    pitch: f64,
    place: Arc<str>,
    break_sound: Arc<str>,
    fall: Arc<str>,
}

impl GameplayProjection {
    fn from_entry(
        entry: &gameplay_facts::Entry<'_>,
        strings: &mut HashMap<String, Arc<str>>,
    ) -> Self {
        fn intern(strings: &mut HashMap<String, Arc<str>>, value: &str) -> Arc<str> {
            if let Some(existing) = strings.get(value) {
                return Arc::clone(existing);
            }
            let value_arc: Arc<str> = Arc::from(value);
            strings.insert(value.to_owned(), Arc::clone(&value_arc));
            value_arc
        }
        Self {
            flags: entry.gameplay_flags(),
            emission: entry.unsigned("emission"),
            dampening: entry.unsigned("dampening"),
            hardness: entry.number("hardness"),
            push: intern(strings, entry.text("push")),
            volume: entry.sound_number("volume"),
            pitch: entry.sound_number("pitch"),
            place: intern(strings, entry.sound_id("place")),
            break_sound: intern(strings, entry.sound_id("break")),
            fall: intern(strings, entry.sound_id("fall")),
        }
    }
}

impl GameplayStateSource for GameplayProjection {
    fn flag(&self, name: &str) -> bool {
        horizon_world::level::data::state_flags::GAMEPLAY
            .iter()
            .any(|&(field, bit)| field == name && self.flags & bit != 0)
    }
    fn gameplay_flags(&self) -> u32 {
        self.flags
    }
    fn unsigned(&self, name: &str) -> u64 {
        match name {
            "emission" => self.emission,
            "dampening" => self.dampening,
            _ => 0,
        }
    }
    fn number(&self, name: &str) -> f64 {
        if name == "hardness" {
            self.hardness
        } else {
            0.0
        }
    }
    fn text(&self, name: &str) -> &str {
        if name == "push" { &self.push } else { "" }
    }
    fn sound_number(&self, name: &str) -> f64 {
        match name {
            "volume" => self.volume,
            "pitch" => self.pitch,
            _ => 1.0,
        }
    }
    fn sound_id(&self, name: &str) -> &str {
        match name {
            "place" => &self.place,
            "break" => &self.break_sound,
            "fall" => &self.fall,
            _ => "",
        }
    }
}

// Test only: the records the source loader makes, one per state as they were
// before they were deduplicated, when a test asks for them.
#[cfg(test)]
thread_local! {
    static FLAT: std::cell::RefCell<Option<Vec<StateFacts>>> = const { std::cell::RefCell::new(None) };
}

pub struct BlockFacts {
    /// Per registry state, deduplicated: see [`StateTable`].
    pub states: StateTable,
    /// Each state's [`contact`] bits by id, worked out from `states` on first use
    /// ([`Self::contacts`]): build it as `Default::default()`.
    pub contacts: std::sync::OnceLock<contact::Table>,
    pub air: BlockStateId,
    /// Each sign block's `SignBlock.getWoodType` name.
    pub woods: HashMap<Arc<str>, Arc<str>>,
    /// The text a new sign of a content block starts with, for the signs that declare it.
    pub sign_texts: HashMap<Arc<str>, SignTextDefaults>,
    /// The experience each block drops when broken (`spawnAfterBreak`), from its class
    /// chain and `xpRange`: a content block copying a template carries the template's.
    pub experience: HashMap<Arc<str>, BreakExperience>,
}
impl BlockFacts {
    pub fn load(root: &Path, registry: &BlockRegistry) -> Result<Self> {
        let behaviours: Value =
            horizon_world::json_file::read(&root.join("block-behaviours.json"))?;
        Self::load_with_behaviour_json(root, registry, &behaviours)
    }

    /// The facts from the game folder's snapshot (`Behaviours::set_cache_dir`)
    /// when one matches this build, the block sources under `root` and
    /// `registry`; `None` otherwise, and the caller loads them from the sources.
    pub fn load_snapshot(root: &Path, registry: &BlockRegistry) -> Option<Self> {
        snapshot::load_in(
            horizon_world::level::data::snapshots::dir()?,
            root,
            registry,
        )
    }

    /// Keep these facts, loaded from `root` and `registry`, for
    /// [`Self::load_snapshot`]: the copy now, the key, the compression and
    /// the write on a thread of their own. `stamps_before` is
    /// `snapshots::source_stamps(root)` taken before the facts were loaded;
    /// if the sources changed since, nothing is written, so the snapshot's
    /// key cannot describe other bytes than these facts came from. Without
    /// a cache folder, or on any error, nothing is written either.
    pub fn store_snapshot(
        &self,
        root: &Path,
        registry: &'static BlockRegistry,
        stamps_before: &horizon_world::level::data::snapshots::SourceStamps,
    ) {
        if let Some(dir) = horizon_world::level::data::snapshots::dir()
            && let Err(error) =
                snapshot::store_in_background(dir, root, registry, self, stamps_before)
        {
            log::debug!("block facts snapshot not written: {error}");
        }
    }

    /// Block until every background snapshot write from [`Self::store_snapshot`]
    /// has finished. The game never needs this (a later start either finds the
    /// snapshot or loads from the sources); a short-lived tool warming the
    /// cache does, so its exit cannot abandon the write.
    pub fn wait_for_snapshot_writes() {
        snapshot::wait_for_writes();
    }

    /// Load both tables from one resource root, sharing each JSON decode.
    /// No data is cached across calls: changes to prepared packs or mods are read again.
    pub fn load_pair(root: &Path, registry: &BlockRegistry) -> Result<(Self, Behaviours)> {
        let behaviours: Value =
            horizon_world::json_file::read(&root.join("block-behaviours.json"))?;
        Self::load_with_behaviours(root, registry, &behaviours)
    }

    /// Decode state facts once, retaining only the small owned fields needed later.
    /// `parallel`: the JSON validation pass may run on a thread of its own.
    pub fn load_with_projection(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
        parallel: bool,
    ) -> Result<(Self, Vec<GameplayProjection>)> {
        Self::load_with_callback(root, registry, behaviours, parallel, |entries| {
            let mut strings = HashMap::new();
            Ok(entries
                .iter()
                .map(|entry| GameplayProjection::from_entry(entry, &mut strings))
                .collect())
        })
    }

    pub fn load_with_behaviour_json(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
    ) -> Result<Self> {
        Ok(Self::load_with_callback(root, registry, behaviours, true, |_| Ok(()))?.0)
    }

    /// Build both tables from the same behaviour document and gameplay decoder.
    pub fn load_with_behaviours(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
    ) -> Result<(Self, Behaviours)> {
        Self::load_with_callback(root, registry, behaviours, true, |entries| {
            Ok(Behaviours::load_with_gameplay(
                registry, root, behaviours, entries,
            )?)
        })
    }

    fn load_with_callback<T>(
        root: &Path,
        registry: &BlockRegistry,
        behaviours: &Value,
        parallel: bool,
        callback: impl FnOnce(&[gameplay_facts::Entry<'_>]) -> Result<T>,
    ) -> Result<(Self, T)> {
        gameplay_facts::with_states(root, parallel, |entries| {
            Self::decode_with_callback(entries, registry, behaviours, callback)
        })
    }

    fn decode_with_callback<T>(
        entries: &[gameplay_facts::Entry<'_>],
        registry: &BlockRegistry,
        behaviours: &Value,
        callback: impl FnOnce(&[gameplay_facts::Entry<'_>]) -> Result<T>,
    ) -> Result<(Self, T)> {
        if entries.len() != registry.len() {
            return Err("gameplay facts do not match the block registry".into());
        }
        // Class chains and per-state behaviour flags exported from the actual block objects.
        let behaviour_states = behaviours["states"]
            .as_array()
            .filter(|s| s.len() == registry.len())
            .ok_or("block behaviour facts do not match the block registry")?;
        let mut class_names: HashMap<String, Arc<str>> = HashMap::new();
        // One walk builds all four block-keyed tables from the same objects;
        // each used to re-index this array (and every block's `class` chain)
        // on its own.
        let mut classes: HashMap<&str, Arc<[Arc<str>]>> = HashMap::new();
        let mut experience: HashMap<Arc<str>, BreakExperience> = HashMap::new();
        let mut woods: HashMap<Arc<str>, Arc<str>> = HashMap::new();
        let mut sign_texts: HashMap<Arc<str>, SignTextDefaults> = HashMap::new();
        for b in behaviours["blocks"]
            .as_array()
            .ok_or("missing block behaviour classes")?
        {
            let name = b["name"].as_str();
            let chain: Option<Vec<&str>> = b["class"]
                .as_array()
                .map(|chain| chain.iter().filter_map(Value::as_str).collect());
            if let (Some(name), Some(chain)) = (name, chain.as_deref()) {
                let interned: Arc<[Arc<str>]> = chain
                    .iter()
                    .map(|c| {
                        if let Some(existing) = class_names.get(*c) {
                            existing.clone()
                        } else {
                            let existing: Arc<str> = Arc::from(*c);
                            class_names.insert((*c).to_owned(), existing.clone());
                            existing
                        }
                    })
                    .collect();
                classes.insert(name, interned);
            }
            if let (Some(name), Some(chain)) = (name, chain.as_deref()) {
                let range = &b["fields"]["xpRange"];
                let uniform = range["minInclusive"]
                    .as_i64()
                    .zip(range["maxInclusive"].as_i64())
                    .map(|(min, max)| (min as i32, max as i32));
                let constant = range["value"].as_i64().map(|v| v as i32);
                if let Some(kind) = BreakExperience::from_behaviour(chain, uniform, constant) {
                    experience.insert(Arc::from(name), kind);
                }
            }
            if let (Some(name), Some(chain)) = (name, chain.as_deref())
                && chain.contains(&"SignBlock")
                && let Some(wood) = b["fields"]["type"]["name"].as_str()
            {
                woods.insert(Arc::from(name), Arc::from(wood));
            }
            if let Some(name) = name {
                let fields = &b["fields"];
                if let (Some(color), Some(glowing)) = (
                    fields["sign_text_color"]
                        .as_u64()
                        .and_then(|v| u8::try_from(v).ok()),
                    fields["sign_text_glow"].as_bool(),
                ) {
                    sign_texts.insert(Arc::from(name), SignTextDefaults { color, glowing });
                }
            }
        }
        let mut names: HashMap<String, Arc<str>> = HashMap::new();
        let mut intern = |s: &str| -> Arc<str> {
            if let Some(name) = names.get(s) {
                return name.clone();
            }
            let name: Arc<str> = Arc::from(s);
            names.insert(s.to_owned(), name.clone());
            name
        };
        let mut shapes = decode::Shapes::default();
        let mut states = StateTableBuilder::with_capacity(entries.len());
        // Consecutive states are usually variants of one block, so the name,
        // item, pick item, sounds and class chain repeat verbatim, as do the
        // raw outline shapes. Reuse the previous state's interned values when
        // the strings match instead of re-hashing them; a mismatch interns.
        let mut last_name: Option<Arc<str>> = None;
        let mut last_classes: Option<Arc<[Arc<str>]>> = None;
        let mut last_item: Option<Arc<str>> = None;
        let mut last_pick: Option<Arc<str>> = None;
        let mut last_sounds: Option<[Arc<str>; 5]> = None;
        let mut last_outline: Option<(&str, bool, Arc<[[f64; 6]]>)> = None;
        let mut last_edges: Option<(&str, bool, Arc<[[f64; 6]]>)> = None;
        // MapColor.col -> palette id, sorted for binary search; the sort puts
        // a duplicated colour's smallest id first and dedup keeps it, as the
        // old linear position scan returned the first match.
        let mut map_color_ids: Vec<(u32, u8)> = MAP_COLORS
            .iter()
            .enumerate()
            .skip(1)
            .map(|(id, col)| (*col, id as u8))
            .collect();
        map_color_ids.sort_unstable();
        map_color_ids.dedup_by(|a, b| a.0 == b.0);
        for (index, entry) in entries.iter().enumerate() {
            let id = BlockStateId(index as u32);
            if entry.id != Some(index as u64) {
                return Err("gameplay facts are not in registry order".into());
            }
            let state = registry.state(id).ok_or("missing registry state")?;
            let sound = &entry.sound;
            let (fluid, fluid_level, fluid_falling) = fluid_of(state);
            let air = matches!(
                state.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            );
            let cube = move || {
                if air {
                    Vec::new()
                } else {
                    vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
                }
            };
            let edges = move || if air { Vec::new() } else { cube_edges() };
            let outline_reuse = match (entry.outline, &last_outline) {
                (Some(raw), Some((last_raw, last_air, shape)))
                    if *last_raw == raw.get() && *last_air == air =>
                {
                    Some(shape.clone())
                }
                _ => None,
            };
            let outline = if let Some(shape) = outline_reuse {
                shape
            } else {
                let shape = shapes.intern(entry.outline, cube)?;
                last_outline = entry.outline.map(|raw| (raw.get(), air, shape.clone()));
                shape
            };
            let edges_reuse = match (entry.outline_edges, &last_edges) {
                (Some(raw), Some((last_raw, last_air, shape)))
                    if *last_raw == raw.get() && *last_air == air =>
                {
                    Some(shape.clone())
                }
                _ => None,
            };
            let outline_edges = if let Some(shape) = edges_reuse {
                shape
            } else {
                let shape = shapes.intern(entry.outline_edges, edges)?;
                last_edges = entry
                    .outline_edges
                    .map(|raw| (raw.get(), air, shape.clone()));
                shape
            };
            // The export holds MapColor.col; ids are positions in MAP_COLORS.
            let col = entry.map_color.unwrap_or(0) as u32;
            let map_color = if col == 0 {
                0
            } else {
                map_color_ids
                    .binary_search_by_key(&col, |e| e.0)
                    .map(|i| map_color_ids[i].1)
                    .unwrap_or(0)
            };
            let prev = index.checked_sub(1).map(|i| &entries[i]);
            let same_block = last_name.as_deref() == Some(state.name.as_str());
            let name = if same_block {
                last_name.clone().expect("same block interned its name")
            } else {
                let name = intern(&state.name);
                last_name = Some(name.clone());
                last_classes = None;
                name
            };
            let state_classes = if same_block {
                last_classes
                    .clone()
                    .expect("same block resolved its class chain")
            } else {
                let chain = classes
                    .get(state.name.as_str())
                    .cloned()
                    .ok_or("missing block behaviour class chain")?;
                last_classes = Some(chain.clone());
                chain
            };
            let item_str = entry.item.as_deref().unwrap_or("minecraft:air");
            let item =
                if prev.is_some_and(|p| p.item.as_deref().unwrap_or("minecraft:air") == item_str) {
                    last_item.clone().expect("previous state interned its item")
                } else {
                    let item = intern(item_str);
                    last_item = Some(item.clone());
                    item
                };
            let pick_str = entry
                .pick_item
                .as_deref()
                .or(entry.item.as_deref())
                .unwrap_or("minecraft:air");
            let pick_item = if prev.is_some_and(|p| {
                p.pick_item
                    .as_deref()
                    .or(p.item.as_deref())
                    .unwrap_or("minecraft:air")
                    == pick_str
            }) {
                last_pick
                    .clone()
                    .expect("previous state interned its pick item")
            } else {
                let pick_item = intern(pick_str);
                last_pick = Some(pick_item.clone());
                pick_item
            };
            let sound_strs = [
                sound.on_break.id.as_deref().unwrap_or(""),
                sound.step.id.as_deref().unwrap_or(""),
                sound.place.id.as_deref().unwrap_or(""),
                sound.hit.id.as_deref().unwrap_or(""),
                sound.fall.id.as_deref().unwrap_or(""),
            ];
            let sound_names: [Arc<str>; 5] = if prev.is_some_and(|p| {
                [
                    p.sound.on_break.id.as_deref().unwrap_or(""),
                    p.sound.step.id.as_deref().unwrap_or(""),
                    p.sound.place.id.as_deref().unwrap_or(""),
                    p.sound.hit.id.as_deref().unwrap_or(""),
                    p.sound.fall.id.as_deref().unwrap_or(""),
                ] == sound_strs
            }) {
                last_sounds
                    .clone()
                    .expect("previous state interned its sounds")
            } else {
                let names = std::array::from_fn(|i| intern(sound_strs[i]));
                last_sounds = Some(names.clone());
                names
            };
            let [break_sound, step, place, hit, fall] = sound_names;
            let facts = StateFacts {
                map_color,
                outline,
                outline_edges,
                name,
                emission: entry.emission.as_f64().unwrap_or(0.0) as u8,
                dynamic_light: entry.dynamic_light,
                dampening: entry.dampening.as_f64().unwrap_or(0.0) as u8,
                skylight_down: entry.skylight_down,
                shape_occlusion: entry.shape_occlusion,
                can_occlude: entry.can_occlude,
                solid_render: entry.solid_render,
                hardness: entry.hardness.as_f64().unwrap_or(0.0) as f32,
                requires_tool: entry.requires_tool,
                replaceable: entry.replaceable,
                random_ticks: entry.random_ticks,
                block_entity: entry.block_entity,
                render_shape: match entry.render_shape.as_deref() {
                    Some("INVISIBLE") => RenderShape::Invisible,
                    Some("ENTITYBLOCK_ANIMATED") => RenderShape::Animated,
                    _ => RenderShape::Model,
                },
                destroy_overlay: !entry.no_destroy_overlay,
                full_collision: entry.full_collision,
                friction: entry.friction as f32,
                explosion_resistance: entry.explosion_resistance as f32,
                item,
                pick_item,
                sounds: Sounds {
                    volume: sound.volume as f32,
                    pitch: sound.pitch as f32,
                    break_sound,
                    step,
                    place,
                    hit,
                    fall,
                },
                fluid,
                fluid_level,
                fluid_falling,
                waterlogged: is_waterlogged(state),
                random_offset: entry.offset,
                outline_offset: entry.outline_offset.unwrap_or(entry.offset),
                spawn_terrain_particles: entry.spawn_terrain_particles.unwrap_or(true),
                legacy_solid: behaviour_states[index][1].as_u64().unwrap_or(0) & 1 != 0,
                sturdy_full: (behaviour_states[index][0].as_u64().unwrap_or(0) & 63) as u8,
                classes: state_classes,
            };
            #[cfg(test)]
            FLAT.with(|flat| {
                if let Some(flat) = flat.borrow_mut().as_mut() {
                    flat.push(facts.clone());
                }
            });
            states.push(facts);
        }
        let extra = callback(entries)?;
        Ok((
            Self {
                states: states.finish(),
                contacts: Default::default(),
                air: registry
                    .default_state("minecraft:air")
                    .ok_or("missing air")?,
                woods,
                sign_texts,
                experience,
            },
            extra,
        ))
    }
    /// A state the registry doesn't have (a server with mods we lack sent it)
    /// has air's facts.
    #[inline]
    pub fn get(&self, id: BlockStateId) -> &StateFacts {
        self.states
            .get(id.0 as usize)
            .unwrap_or_else(|| &self.states[self.air.0 as usize])
    }
    /// Each state's [`contact`] bits, by id.
    #[inline]
    pub fn contacts(&self) -> &[u16] {
        &self.contact_table().bits
    }
    /// The [`contact::Table`] itself, with the id a cache of its answers keys on.
    #[inline]
    pub fn contact_table(&self) -> &contact::Table {
        self.contacts.get_or_init(|| contact::table(&self.states))
    }
    /// The state's [`contact`] bits; none for a state the registry doesn't have.
    #[inline]
    pub fn contact(&self, id: BlockStateId) -> u16 {
        self.contacts().get(id.0 as usize).copied().unwrap_or(0)
    }
    /// `SignBlock.getWoodType`'s name for a sign block.
    pub fn wood_type(&self, block: &str) -> Option<&str> {
        self.woods.get(block).map(|wood| &**wood)
    }
    /// What `block` drops as experience when broken, if anything.
    pub fn experience(&self, block: &str) -> Option<BreakExperience> {
        self.experience.get(block).copied()
    }
    /// A content sign's default text, when it declares one.
    pub fn sign_text(&self, block: &str) -> Option<SignTextDefaults> {
        self.sign_texts.get(block).copied()
    }
    pub fn is_air(&self, id: BlockStateId) -> bool {
        matches!(
            &*self.get(id).name,
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    }
}

/// A state's fluid, its amount and whether it falls. Read from the state
/// and the mod fluids registered now, never kept in the facts snapshot.
fn fluid_of(state: &horizon_world::chunk::BlockState) -> (Fluid, u8, bool) {
    let prop = |k: &str| state.properties.get(k).map(String::as_str);
    match state.name.as_str() {
        "minecraft:water" | "minecraft:lava" => {
            let level: u8 = prop("level").and_then(|v| v.parse().ok()).unwrap_or(0);
            let kind = if state.name == "minecraft:water" {
                Fluid::Water
            } else {
                Fluid::Lava
            };
            // LiquidBlock: level 0 is the source; 1..7 flowing; >=8 falling.
            if level == 0 {
                (kind, 8, false)
            } else if level >= 8 {
                (kind, 8, true)
            } else {
                (kind, 8 - level, false)
            }
        }
        "minecraft:bubble_column"
        | "minecraft:kelp"
        | "minecraft:kelp_plant"
        | "minecraft:seagrass"
        | "minecraft:tall_seagrass" => (Fluid::Water, 8, false),
        _ if prop("waterlogged") == Some("true") => (Fluid::Water, 8, false),
        name if horizon_world::fluid::mod_fluid_named(name).is_some() => {
            let level: u8 = prop("level").and_then(|v| v.parse().ok()).unwrap_or(0);
            match level {
                0 => (Fluid::Modded, 8, false),
                1..=7 => (Fluid::Modded, 8 - level, false),
                _ => (Fluid::Modded, 8, true),
            }
        }
        _ => (Fluid::None, 0, false),
    }
}

fn is_waterlogged(state: &horizon_world::chunk::BlockState) -> bool {
    state.properties.get("waterlogged").map(String::as_str) == Some("true")
}

#[cfg(test)]
mod tests {
    use super::{BlockFacts, FLAT, map_color_rgba};

    /// The whole pack (`HORIZON_TEST_RESOURCES`: a prepared resource root):
    /// every state of the deduplicated table reads exactly the record the
    /// loader made for it, from the sources and from the snapshot.
    #[test]
    #[ignore = "daily"]
    fn the_deduplicated_table_reads_the_record_of_every_state_of_the_pack() {
        let root = std::path::PathBuf::from(
            std::env::var("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
        );
        let (registry, _) =
            horizon_world::level::data::load_registry_with_flags(&root).expect("registry");
        let registry: &'static _ = Box::leak(Box::new(registry));
        FLAT.with(|flat| *flat.borrow_mut() = Some(Vec::new()));
        let facts = BlockFacts::load(&root, registry).expect("facts");
        let flat = FLAT.with(|flat| flat.borrow_mut().take()).expect("flat");
        assert_eq!(flat.len(), registry.len());
        assert_eq!(facts.states.len(), flat.len());
        for (i, old) in flat.iter().enumerate() {
            assert_eq!(
                format!("{:?}", facts.states[i]),
                format!("{old:?}"),
                "state {i}"
            );
            assert_eq!(
                format!(
                    "{:?}",
                    facts.get(horizon_world::registry::BlockStateId(i as u32))
                ),
                format!("{old:?}")
            );
        }
        assert!(
            facts
                .states
                .iter()
                .zip(&flat)
                .all(|(a, b)| format!("{a:?}") == format!("{b:?}"))
        );
        // Lookup cost, the flat table against the deduplicated one: a world
        // reads a few thousand states over and over, in no order.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for hot in [3_000usize, 100_000, flat.len()] {
            let ids: Vec<usize> = (0..hot).map(|_| next() as usize % flat.len()).collect();
            let walk: Vec<usize> = (0..4_000_000).map(|_| ids[next() as usize % hot]).collect();
            let time = |read: &dyn Fn(usize) -> f32| {
                let start = std::time::Instant::now();
                let mut sum = 0.0;
                for _ in 0..5 {
                    for &id in &walk {
                        sum += read(id);
                    }
                }
                (start.elapsed().as_secs_f64() * 1e9 / 20_000_000.0, sum)
            };
            let (flat_ns, a) = time(&|id| flat[id].hardness + f32::from(flat[id].emission));
            let (table_ns, b) =
                time(&|id| facts.states[id].hardness + f32::from(facts.states[id].emission));
            assert_eq!(a, b);
            println!(
                "{hot} hot states: flat {flat_ns:.2} ns/lookup, deduplicated {table_ns:.2} ns/lookup"
            );
        }
        println!(
            "{} states, {} distinct records, {} MB of table (the flat table was {} MB)",
            flat.len(),
            facts.states.distinct(),
            facts.states.heap_bytes() >> 20,
            (flat.len() * std::mem::size_of::<super::StateFacts>()) >> 20,
        );
    }

    #[test]
    fn map_color_rgba_decodes_palette_and_shades() {
        // Palette ID 0 (MapColor.NONE): transparent black for all four shades.
        for shade in 0..4u8 {
            assert_eq!(map_color_rgba(shade), [0, 0, 0, 0]);
        }
        // Palette ID 1 (MapColor.GRASS, 0x7FB238 = 127, 178, 56).
        assert_eq!(map_color_rgba(1 << 2), [89, 125, 39, 255]);
        assert_eq!(map_color_rgba((1 << 2) | 1), [109, 153, 48, 255]);
        assert_eq!(map_color_rgba((1 << 2) | 2), [127, 178, 56, 255]);
        assert_eq!(map_color_rgba((1 << 2) | 3), [67, 94, 29, 255]);
        // Palette ID 12 (MapColor.WATER, 0x4040FF = 64, 64, 255).
        assert_eq!(map_color_rgba(12 << 2), [45, 45, 180, 255]);
        assert_eq!(map_color_rgba((12 << 2) | 1), [55, 55, 220, 255]);
        assert_eq!(map_color_rgba((12 << 2) | 2), [64, 64, 255, 255]);
        assert_eq!(map_color_rgba((12 << 2) | 3), [33, 33, 135, 255]);
        // Palette ID 61 (MapColor.GLOW_LICHEN, last defined entry, 0x7FA796 = 127, 167, 150).
        assert_eq!(map_color_rgba(61 << 2), [89, 117, 105, 255]);
        assert_eq!(map_color_rgba((61 << 2) | 1), [109, 144, 129, 255]);
        assert_eq!(map_color_rgba((61 << 2) | 2), [127, 167, 150, 255]);
        assert_eq!(map_color_rgba((61 << 2) | 3), [67, 88, 79, 255]);
        // Reserved/undefined palette IDs 62 and 63: transparent black for all four shades.
        for id in [62u8, 63u8] {
            for shade in 0..4u8 {
                assert_eq!(map_color_rgba((id << 2) | shade), [0, 0, 0, 0]);
            }
        }
    }
}
